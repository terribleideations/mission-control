//! The way to a remote hub (slice 16): HTTPS inside the tailnet, through the other Mac's
//! `tailscale serve`, exactly as the phone reaches it. The app is the client the hub's checks
//! expect on its tailnet port; nothing on the hub is loosened for it:
//!
//! - `Host` is the hub's tailnet name (the client's own, which `tailscale serve` passes on);
//! - `Origin: https://<host>` on every request that is not a GET (the hub requires it there,
//!   and refuses any other origin);
//! - `Tailscale-User-Login` is added by `tailscale serve` itself, from the tailnet identity of
//!   this Mac's user;
//! - `Authorization: Bearer <token>`: the device token from pairing, read from the Keychain
//!   ([`crate::keychain`]) for each request and never written anywhere else.
//!
//! TLS is verified normally: the server's chain by macOS's own trust evaluation (the platform
//! verifier), for the hub's tailnet name. There is no way to skip it. The requests and answers
//! go through the same HTTP/1.1 code as the socket's ([`crate::http`]), with its limits.
//!
//! Test seam, in debug builds and probe mode only (never in the release app):
//! `MCW_TEST_CA` (a PEM file) is the only root trusted, instead of the system's, and
//! `MCW_TEST_CONNECT` (`127.0.0.1:<port>`) is where every hub's name connects, so a test can
//! put a TLS front for a scratch hub there (`mac/examples/tls_front.rs`).

use std::io;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::http::{self, Body, Reply};

/// How long connecting (TCP and the TLS handshake) may take.
const CONNECT_DEADLINE: Duration = Duration::from_secs(10);

/// The label a pairing sends. The hub takes its session's label from the `mc pair --mac` code
/// itself, not from this; it is sent only so the session reads the same either way.
pub const PAIR_LABEL: &str = "Mac";

/// The open connection to a hub.
pub type Stream = TlsStream<TcpStream>;

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// The TLS settings, made once: the platform verifier, or in the test seam the test root.
fn config() -> io::Result<Arc<rustls::ClientConfig>> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| make_config().map(Arc::new).map_err(|e| e.to_string()))
        .clone()
        .map_err(io::Error::other)
}

fn make_config() -> io::Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?;
    #[cfg(debug_assertions)]
    if let Some(roots) = test_roots()? {
        return Ok(builder.with_root_certificates(roots).with_no_client_auth());
    }
    let verifier = rustls_platform_verifier::Verifier::new(provider).map_err(io::Error::other)?;
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

/// The test seam's root: `MCW_TEST_CA` in probe mode, the only root trusted.
#[cfg(debug_assertions)]
fn test_roots() -> io::Result<Option<rustls::RootCertStore>> {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    if !crate::probe::on() {
        return Ok(None);
    }
    let Some(file) = std::env::var_os("MCW_TEST_CA").filter(|f| !f.is_empty()) else {
        return Ok(None);
    };
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(&file).map_err(io::Error::other)? {
        roots
            .add(cert.map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
    }
    Ok(Some(roots))
}

/// Where a hub's name connects: port 443 of the name, or in the test seam `MCW_TEST_CONNECT`
/// (one address for every name, or `name=address,...`).
fn address(host: &str) -> String {
    #[cfg(debug_assertions)]
    if crate::probe::on()
        && let Some(a) = std::env::var("MCW_TEST_CONNECT")
            .ok()
            .and_then(|v| test_address(&v, host))
    {
        return a;
    }
    format!("{host}:443")
}

#[cfg(debug_assertions)]
fn test_address(seam: &str, host: &str) -> Option<String> {
    if !seam.contains('=') {
        return (!seam.is_empty()).then(|| seam.to_string());
    }
    seam.split(',')
        .find_map(|e| e.split_once('=').filter(|(n, _)| *n == host))
        .map(|(_, a)| a.to_string())
}

/// Connects to the hub `host` (a tailnet name: [`crate::hubs::is_tailnet_name`]) and does the
/// TLS handshake, verified for that name.
pub async fn connect(host: &str) -> io::Result<Stream> {
    if !crate::hubs::is_tailnet_name(host) {
        return Err(bad("not a tailnet name"));
    }
    let name = ServerName::try_from(host.to_string()).map_err(|_| bad("not a server name"))?;
    let tls = TlsConnector::from(config()?);
    let go = async {
        let tcp = TcpStream::connect(address(host)).await?;
        tcp.set_nodelay(true)?;
        tls.connect(name, tcp).await
    };
    tokio::time::timeout(CONNECT_DEADLINE, go)
        .await
        .unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no connection in time",
            ))
        })
}

/// Whether `e` is a certificate that did not verify for the hub's name.
pub fn is_not_verified(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|x| x.downcast_ref::<rustls::Error>())
        .is_some_and(|x| matches!(x, rustls::Error::InvalidCertificate(_)))
}

/// The headers the hub's tailnet port expects of the app: the token when there is one, and
/// the hub's own origin on anything but a GET.
fn headers<'a>(origin: &'a str, auth: Option<&'a str>, method: &str) -> Vec<(&'a str, &'a str)> {
    let mut h = Vec::new();
    if let Some(a) = auth {
        h.push(("Authorization", a));
    }
    if method != "GET" {
        h.push(("Origin", origin));
    }
    h
}

/// One request to the hub `host`, with `token` if given; the whole answer.
pub async fn request(
    host: &str,
    token: Option<&str>,
    method: &str,
    path: &str,
    ctype: Option<&str>,
    body: &[u8],
) -> io::Result<Reply> {
    let mut s = connect(host).await?;
    let origin = format!("https://{host}");
    let auth = token.map(|t| format!("Bearer {t}"));
    let h = headers(&origin, auth.as_deref(), method);
    http::write_request(&mut s, host, &h, method, path, ctype, body).await?;
    http::read_reply(s).await
}

/// `POST /stream` on the hub `host` with `token`; the status, and the body as it arrives.
pub async fn open_stream(host: &str, token: &str) -> io::Result<(u16, Body<Stream>)> {
    let mut s = connect(host).await?;
    let origin = format!("https://{host}");
    let auth = format!("Bearer {token}");
    let h = headers(&origin, Some(&auth), "POST");
    http::write_request(
        &mut s,
        host,
        &h,
        "POST",
        "/stream",
        Some("application/json"),
        b"{}",
    )
    .await?;
    http::read_stream(s).await
}

/// A session token's shape, as the hub makes them: 64 lowercase hex digits.
pub fn is_token(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Why a pairing did not happen, in words for the user. Never holds the code or a token.
#[derive(Debug, PartialEq, Eq)]
pub enum PairError {
    /// The hub could not be reached (asleep, off the tailnet, TLS not verified...).
    Unreachable(String),
    /// The hub refused the code: used, expired or not a code.
    Refused,
    /// The hub answered something else.
    Odd(String),
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairError::Unreachable(e) => write!(f, "the hub could not be reached: {e}"),
            PairError::Refused => f.write_str(
                "the hub refused the link (it lasts 5 minutes and works once); run mc pair --mac again",
            ),
            PairError::Odd(e) => write!(f, "the hub's answer was not a pairing: {e}"),
        }
    }
}

/// Exchanges the one-time `code` for a device token at the hub `host`.
pub async fn pair(host: &str, code: &str) -> Result<String, PairError> {
    let body = serde_json::json!({ "code": code, "label": PAIR_LABEL }).to_string();
    let r = request(
        host,
        None,
        "POST",
        "/pair",
        Some("application/json"),
        body.as_bytes(),
    )
    .await
    .map_err(|e| PairError::Unreachable(e.to_string()))?;
    match r.status {
        200 => {
            let v: serde_json::Value =
                serde_json::from_slice(&r.body).map_err(|_| PairError::Odd("not JSON".into()))?;
            match v["token"].as_str() {
                Some(t) if is_token(t) => Ok(t.to_string()),
                _ => Err(PairError::Odd("no token".into())),
            }
        }
        401 => Err(PairError::Refused),
        s => Err(PairError::Odd(format!("status {s}"))),
    }
}

/// What the app takes from a hub's own page shell: its name (the hub's label) and its link
/// hosts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shell {
    pub name: Option<String>,
    pub link_hosts: Vec<String>,
}

/// The content of `<meta name="<name>" content="...">` in `html`, unescaped.
fn meta(html: &str, name: &str) -> Option<String> {
    let start = format!("<meta name=\"{name}\" content=\"");
    let i = html.find(&start)? + start.len();
    let end = html[i..].find('"')?;
    Some(unescape(&html[i..i + end]))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// A link host as `mc` keeps them: lowercase letters, digits, dots and dashes, no empty label.
fn host_ok(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && !h.split('.').any(str::is_empty)
}

/// Reads the shell's name and link hosts from the page's HTML (`/`). A name that is not one
/// (empty, over 40 characters, control characters) is none; a host that is not one is left
/// out; at most 32 hosts, as `mc` allows.
pub fn read_shell(html: &str) -> Shell {
    let name = meta(html, "mc-app-name")
        .map(|n| n.trim().to_string())
        .filter(|n| crate::hubs::label_ok(n));
    let link_hosts = meta(html, "mc-link-hosts")
        .unwrap_or_default()
        .split(' ')
        .filter(|h| host_ok(h))
        .take(32)
        .map(str::to_string)
        .collect();
    Shell { name, link_hosts }
}

/// The hub's page shell (`GET /`, which needs no token).
pub async fn shell(host: &str) -> io::Result<Shell> {
    let r = request(host, None, "GET", "/", None, &[]).await?;
    if r.status != 200 {
        return Err(io::Error::other(format!(
            "the hub's page: status {}",
            r.status
        )));
    }
    Ok(read_shell(&String::from_utf8_lossy(&r.body)))
}

/// The page's CSP as the app serves it under `mc://<key>/`: the hub's own, with only its
/// `connect-src 'self'` widened to the window's IPC, exactly as the hub's socket CSP does for
/// the local page (src/hub/guard.rs `SOCKET_CSP`). Any other CSP is passed on as it came.
pub fn window_csp(csp: &str) -> String {
    csp.replacen(
        "connect-src 'self';",
        "connect-src 'self' ipc: http://ipc.localhost;",
        1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_gives_the_name_and_the_link_hosts() {
        let html = "<!doctype html><meta name=\"mc-app-name\" content=\"Work &amp; Play\">\
            <meta name=\"mc-agent-name\" content=\"Ada\">\
            <meta name=\"mc-link-hosts\" content=\"github.com example.org Bad.Host a..b x_y.com\">";
        assert_eq!(
            read_shell(html),
            Shell {
                name: Some("Work & Play".into()),
                link_hosts: vec!["github.com".into(), "example.org".into()],
            }
        );
        assert_eq!(read_shell("nothing"), Shell::default());
        let long = format!("<meta name=\"mc-app-name\" content=\"{}\">", "x".repeat(41));
        assert_eq!(read_shell(&long).name, None);
    }

    #[test]
    fn the_test_seam_connects_one_address_or_one_per_name() {
        assert_eq!(
            test_address("127.0.0.1:9", "a.t.ts.net").as_deref(),
            Some("127.0.0.1:9")
        );
        assert_eq!(test_address("", "a.t.ts.net"), None);
        let two = "a.t.ts.net=127.0.0.1:1,b.t.ts.net=127.0.0.1:2";
        assert_eq!(
            test_address(two, "b.t.ts.net").as_deref(),
            Some("127.0.0.1:2")
        );
        assert_eq!(test_address(two, "c.t.ts.net"), None);
    }

    #[test]
    fn the_window_csp_widens_only_connect_src() {
        let hub = "default-src 'none'; script-src 'self'; style-src 'self'; \
connect-src 'self'; img-src 'self' data:; font-src 'self'; manifest-src 'self'; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
        // The hub's socket CSP, character for character.
        let socket = "default-src 'none'; script-src 'self'; style-src 'self'; \
connect-src 'self' ipc: http://ipc.localhost; img-src 'self' data:; font-src 'self'; \
manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
        assert_eq!(window_csp(hub), socket);
        let guard = include_str!("../../src/hub/guard.rs");
        let flat = |s: &str| s.replace("\\\n", "").replace('\n', "");
        assert!(flat(guard).contains(&flat(&format!("pub const CSP: &str = \"{hub}\";"))));
        assert!(flat(guard).contains(&flat(&format!(
            "pub const SOCKET_CSP: &str = \"{socket}\";"
        ))));
        assert_eq!(window_csp("default-src 'none'"), "default-src 'none'");
    }

    #[test]
    fn the_app_sends_the_token_and_the_hubs_own_origin_on_writes() {
        let o = "https://work.tail1234.ts.net";
        assert_eq!(
            headers(o, Some("Bearer t"), "POST"),
            vec![("Authorization", "Bearer t"), ("Origin", o)]
        );
        assert_eq!(
            headers(o, Some("Bearer t"), "GET"),
            vec![("Authorization", "Bearer t")]
        );
        assert_eq!(headers(o, None, "GET"), Vec::<(&str, &str)>::new());
        assert_eq!(headers(o, None, "POST"), vec![("Origin", o)]);
        // Any write, not only POST: the hub checks the Origin on every method but GET.
        assert_eq!(headers(o, None, "DELETE"), vec![("Origin", o)]);
    }

    #[test]
    fn tokens_have_the_hubs_shape() {
        assert!(is_token(&"a1".repeat(32)));
        assert!(!is_token(&"A1".repeat(32)));
        assert!(!is_token(&"a1".repeat(31)));
        assert!(!is_token(""));
    }

    #[tokio::test]
    async fn only_a_tailnet_name_is_connected_to() {
        for host in ["example.com", "127.0.0.1", "localhost", "work.ts.net"] {
            let e = connect(host).await.err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{host}");
        }
    }
}
