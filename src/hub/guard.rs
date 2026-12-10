//! The checks every request on the TCP port passes before any handler runs (TDD section 9,
//! impl-notes "Hub"). The Unix socket has none of them; see `hub::socket_router`.
//!
//! The place a request is for comes from the listener it arrived on, never from its headers:
//! `tailscale serve` passes a client's `Host` through unchanged, so a tailnet client could
//! otherwise name `127.0.0.1` and be taken for the Mac. The Mac's port ([`Place::Local`]) never
//! serves the phone; the phone port ([`Place::Phone`], `MC_PHONE_PORT`, the one `tailscale
//! serve` forwards to) never serves the Mac.
//!
//! 1. Host: exactly one `Host` header. On the Mac's port, `127.0.0.1:<port>` or
//!    `localhost:<port>`; on the phone port, the phone host alone or with `:443`. Stops DNS
//!    rebinding. An absolute-form request line must name the same authority as `Host`.
//!    Refused with 421 on every route, the page shell and `/pair` included.
//! 2. Origin: `Sec-Fetch-Site`, when present, must be `same-origin` or `none`. On every
//!    non-GET request (`/pair` and the live stream, `POST /stream`, included), `Origin` must be
//!    present; whenever it is present it must be exactly `http://<the request's Host>` on
//!    127.0.0.1, not merely one of the two loopback names, and `https://<phone host>` on the
//!    phone host. Refused with 403.
//! 3. Tailnet identity, phone host only: exactly one `Tailscale-User-Login` header, equal to
//!    the user's login, on every request, the page shell and `/pair` included. Refused with
//!    403. The header is never enough on its own: step 4 still applies.
//! 4. Token: `Authorization: Bearer <token>` of a session that is not revoked, on everything
//!    except [`is_public`]. A value that is not 64 lowercase hex is refused with 401 before the
//!    store is touched. The session's kind must be the place's: a `mac` token only on
//!    127.0.0.1, a `phone` token only on the phone host; otherwise 403. The adapter's routes
//!    and `/healthz` are not on this port at all: past the guard they are 404.
//!
//! The place goes into the request's extensions: `/pair` makes a session of the place's kind.
//!
//! [`read_body`] then reads the body within the size limit of its route and `body_timeout`.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::json;

use super::{Hub, authenticate, json_response};
use crate::auth;
use crate::model::ClientKind;
use crate::phone::{LOGIN_HEADER, Phone};

/// Where a request arrived: the Mac's own address, or the phone host through `tailscale serve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Local,
    Phone,
}

impl Place {
    /// The only kind of session that may act here.
    pub(crate) fn client(self) -> ClientKind {
        match self {
            Place::Local => ClientKind::Mac,
            Place::Phone => ClientKind::Phone,
        }
    }
}

/// Body limits: `POST /events` may carry an add's note; nothing else needs much.
pub const EVENTS_BODY_MAX: usize = 64 * 1024;
pub const BODY_MAX: usize = 16 * 1024;
/// `POST /uploads`: one picture, at most [`crate::uploads::MAX_BYTES`].
pub const UPLOAD_BODY_MAX: usize = crate::uploads::MAX_BYTES as usize;
/// How long a picture's body may take to arrive: a phone on a slow connection sends 10 MB.
/// Never less than the hub's own `body_timeout`.
pub const UPLOAD_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
connect-src 'self'; img-src 'self' data:; font-src 'self'; manifest-src 'self'; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The CSP on the Unix socket's page responses: [`CSP`] with the Mac window's IPC added to
/// `connect-src` (Tauri's `ipc://localhost`; the `mc:` scheme the window loads the page from is
/// already `'self'`). Only the window reaches the page over the socket; the TCP ports keep
/// [`CSP`].
pub const SOCKET_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
connect-src 'self' ipc: http://ipc.localhost; img-src 'self' data:; font-src 'self'; \
manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The requests that need no token: the page shell, which carries no work data and must load
/// before pairing, and the pairing exchange. Everything else, including paths no route
/// matches, needs a token.
pub fn is_public(method: &Method, path: &str) -> bool {
    let read = method == Method::GET || method == Method::HEAD;
    (read && (path == "/" || super::page::PATHS.contains(&path)))
        || (method == Method::POST && path == "/pair")
}

pub(super) async fn guard(
    State((hub, place)): State<(Arc<Hub>, Place)>,
    mut req: Request,
    next: Next,
) -> Response {
    if !host_ok(place, hub.port, hub.phone.as_ref(), &req) {
        return refuse(StatusCode::MISDIRECTED_REQUEST, "wrong host");
    }
    if !origin_ok(
        place,
        hub.phone.as_ref(),
        req.method(),
        req.uri().path(),
        req.headers(),
    ) {
        return refuse(StatusCode::FORBIDDEN, "cross-origin request refused");
    }
    if place == Place::Phone && !login_ok(hub.phone.as_ref(), req.headers()) {
        // The page itself is refused too: a browser opening it gets plain words, not JSON.
        if req.method() == Method::GET && req.uri().path() == "/" {
            return super::page::forbidden_page(&hub);
        }
        return refuse(StatusCode::FORBIDDEN, "not the user's tailnet identity");
    }
    req.extensions_mut().insert(place);
    if !is_public(req.method(), req.uri().path()) {
        let Some(token) = bearer(req.headers()) else {
            return unauthorized();
        };
        match authenticate(&hub, token, place.client()).await {
            Ok(Some(session)) if session.client != place.client() => {
                return refuse(
                    StatusCode::FORBIDDEN,
                    "this device's token is not for this address",
                );
            }
            Ok(Some(session)) => {
                req.extensions_mut()
                    .insert(super::Caller::Session(session.clone()));
                req.extensions_mut().insert(session);
            }
            Ok(None) => return unauthorized(),
            Err(e) => {
                return json_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_json());
            }
        }
    }
    super::Passes::done(&hub.passes.admitted);
    next.run(req).await
}

/// Reads the request body within its route's limit and the hub's body deadline, so a slow or
/// endless body cannot hold a handler (or the store) waiting. 413 over the limit, 408 too slow.
pub(super) async fn read_body(State(hub): State<Arc<Hub>>, req: Request, next: Next) -> Response {
    let upload = req.method() == Method::POST && req.uri().path() == "/uploads";
    let (limit, wait, too_large) = if upload {
        (
            UPLOAD_BODY_MAX,
            hub.body_timeout.max(UPLOAD_BODY_TIMEOUT),
            "picture refused: over 10 MB",
        )
    } else if req.uri().path() == "/events" {
        (
            EVENTS_BODY_MAX,
            hub.body_timeout,
            "the request body is too large",
        )
    } else {
        (BODY_MAX, hub.body_timeout, "the request body is too large")
    };
    let (parts, body) = req.into_parts();
    let bytes = match tokio::time::timeout(wait, axum::body::to_bytes(body, limit)).await {
        Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT, "the request body was too slow"),
        Ok(Err(_)) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, too_large),
        Ok(Ok(b)) => b,
    };
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

fn refuse(status: StatusCode, why: &str) -> Response {
    json_response(status, &json!({ "error": why }))
}

fn unauthorized() -> Response {
    refuse(StatusCode::UNAUTHORIZED, "not paired; run mc open")
}

fn own_hosts(port: u16) -> [String; 2] {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
}

/// The single value of a header, or `None` if it is absent. `Err` if it appears more than once
/// or is not visible ASCII.
fn single<'a>(headers: &'a HeaderMap, name: &header::HeaderName) -> Result<Option<&'a str>, ()> {
    let mut all = headers.get_all(name).iter();
    let Some(first) = all.next() else {
        return Ok(None);
    };
    if all.next().is_some() {
        return Err(());
    }
    first.to_str().map(Some).map_err(|_| ())
}

/// Whether the request's `Host` is one the listener's place serves: the Mac's own names on its
/// port, the phone host on the phone port.
fn host_ok(place: Place, port: u16, phone: Option<&Phone>, req: &Request) -> bool {
    let Ok(Some(host)) = single(req.headers(), &header::HOST) else {
        return false;
    };
    let ours = match place {
        Place::Local => own_hosts(port).iter().any(|o| o.eq_ignore_ascii_case(host)),
        Place::Phone => phone.is_some_and(|p| p.is_host(host)),
    };
    // An absolute-form request line names its own authority; it must be the Host's.
    ours && req
        .uri()
        .authority()
        .is_none_or(|a| a.as_str().eq_ignore_ascii_case(host))
}

/// Exactly one `Tailscale-User-Login`, and it is the user's.
fn login_ok(phone: Option<&Phone>, headers: &HeaderMap) -> bool {
    let name = HeaderName::from_static(LOGIN_HEADER);
    match (phone, single(headers, &name)) {
        (Some(p), Ok(Some(v))) => p.is_login(v),
        _ => false,
    }
}

fn origin_ok(
    place: Place,
    phone: Option<&Phone>,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> bool {
    let sec_fetch_site = HeaderName::from_static("sec-fetch-site");
    match single(headers, &sec_fetch_site) {
        Ok(None) => {}
        Ok(Some(v)) if v == "same-origin" || v == "none" => {}
        // Opening the page itself from another site (the phone's camera or Lens opens a pairing
        // QR through the Google app): the shell carries no data, the code stays in the
        // fragment, and the CSP's `frame-ancestors 'none'` keeps it out of frames.
        Ok(Some(_)) if method == Method::GET && path == "/" && is_navigation(headers) => {}
        _ => return false,
    }
    let must_have_origin = !(method == Method::GET || method == Method::HEAD) || path == "/pair";
    match single(headers, &header::ORIGIN) {
        // host_ok has already checked Host; the origin must be exactly that one.
        Ok(Some(o)) => match (place, single(headers, &header::HOST), phone) {
            (Place::Local, Ok(Some(host)), _) => o.eq_ignore_ascii_case(&format!("http://{host}")),
            (Place::Phone, _, Some(p)) => o.eq_ignore_ascii_case(&p.origin()),
            _ => false,
        },
        Ok(None) => !must_have_origin,
        Err(()) => false,
    }
}

/// A top-level document navigation: `Sec-Fetch-Mode: navigate`, and `Sec-Fetch-Dest: document`
/// when sent.
fn is_navigation(headers: &HeaderMap) -> bool {
    let mode = HeaderName::from_static("sec-fetch-mode");
    let dest = HeaderName::from_static("sec-fetch-dest");
    single(headers, &mode) == Ok(Some("navigate"))
        && matches!(single(headers, &dest), Ok(None | Some("document")))
}

/// The bearer token, if the header is there and the value has a token's shape. A malformed
/// value is treated as no token, before any store work.
fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = single(headers, &header::AUTHORIZATION).ok()??;
    let token = v.strip_prefix("Bearer ")?.trim();
    auth::is_token(token).then(|| token.to_string())
}

/// Adds the security headers to every response.
pub(super) async fn security_headers(res: Response) -> Response {
    with_headers(res, CSP)
}

/// [`security_headers`] for the Unix socket: the same, with [`SOCKET_CSP`].
pub(super) async fn socket_security_headers(res: Response) -> Response {
    with_headers(res, SOCKET_CSP)
}

fn with_headers(mut res: Response, csp: &'static str) -> Response {
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        // Not `no-referrer`: under it a browser may send `Origin: null` on the page's own
        // POSTs (Fetch's origin serialization), which the Origin check refuses.
        HeaderValue::from_static("same-origin"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}
