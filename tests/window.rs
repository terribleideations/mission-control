//! Slice 4: the page's routes on the hub's Unix socket, for the Mac window. The socket's peer
//! check is the credential: no token, Host or Origin, no pairing; actions are the Mac's. The
//! TCP ports are unchanged.

mod common;

use std::time::Duration;

use common::hub::*;
use common::*;
use mc::model::{Kind, State};
use serde_json::{Value, json};

/// The window's CSP: the TCP one with the IPC origins in `connect-src`.
const SOCKET_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
connect-src 'self' ipc: http://ipc.localhost; img-src 'self' data:; font-src 'self'; \
manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async fn hub_with_item() -> TestHub {
    let (tmp, dir) = fresh();
    {
        let mut store = mc::Store::open(&dir).unwrap();
        store
            .write(|tx, _| {
                item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
                mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(1))?;
                Ok(())
            })
            .unwrap();
    }
    start_with(tmp, dir, Opts::default()).await
}

/// A request as the window sends it over the socket: no token, no Origin.
fn sock_req(method: &str, path: &str, body: Option<&Value>) -> Req {
    let mut r = Req::new(method, path, "localhost");
    if let Some(b) = body {
        r = r
            .header("Content-Type", "application/json")
            .body(&b.to_string());
    }
    r
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_routes_answer_on_the_socket_without_a_token() {
    let hub = hub_with_item().await;
    let sock = hub.sock();
    // The page itself, its files and an image.
    for (path, ctype) in [
        ("/", "text/html"),
        ("/app.js", "javascript"),
        ("/app.css", "text/css"),
        ("/theme.css", "text/css"),
        ("/img/avatar", "image/svg+xml"),
        ("/manifest.webmanifest", "manifest"),
    ] {
        let r = send_unix(&sock, sock_req("GET", path, None)).await;
        assert_eq!(r.status, 200, "{path}: {}", r.body);
        assert!(r.header("content-type").unwrap().contains(ctype), "{path}");
        assert_eq!(
            r.header("content-security-policy"),
            Some(SOCKET_CSP),
            "{path}"
        );
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
    }
    // The data routes, with no token.
    let r = send_unix(&sock, sock_req("GET", "/state", None)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(state_queue_ids(&r.json()), ["D-1"]);
    assert_eq!(r.header("content-security-policy"), Some(SOCKET_CSP));
    let r = send_unix(&sock, sock_req("GET", "/general", None)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = send_unix(&sock, sock_req("GET", "/items/D-1", None)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["id"], "D-1");
    // The live stream: the state now, then a change.
    let mut st = Stream::open_unix(&sock, sock_req("POST", "/stream", None)).await;
    assert_eq!(st.status, 200);
    st.state_where(Duration::from_secs(5), |v| state_queue_ids(v) == ["D-1"])
        .await;
    // An action: saved, as the Mac.
    let rev = show(&hub.dir, "D-1")["contentRev"].clone();
    let body = json!({ "id": "0f8fad5b-d9cb-469f-a165-70867728950e", "type": "start",
                       "itemId": "D-1", "payload": {}, "seenVersion": rev });
    let r = send_unix(&sock, sock_req("POST", "/events", Some(&body))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["event"]["device"], "mac");
    assert_eq!(r.json()["item"]["state"], "doing");
    st.state_where(Duration::from_secs(5), |v| {
        v["queue"][0]["state"] == "doing"
    })
    .await;
    // A device field in the body is not the caller's to choose.
    let mut forged = json!({ "id": "1f8fad5b-d9cb-469f-a165-70867728950e", "type": "putback",
                             "itemId": "D-1", "payload": {},
                             "seenVersion": show(&hub.dir, "D-1")["contentRev"] });
    forged["device"] = json!("phone");
    let r = send_unix(&sock, sock_req("POST", "/events", Some(&forged))).await;
    assert_eq!(r.status, 400, "{}", r.body);
    let r = send_unix(&sock, sock_req("POST", "/presence", Some(&json!({})))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    // Pairing does not exist on the socket, nor the phone QR.
    let r = send_unix(
        &sock,
        sock_req("POST", "/pair", Some(&json!({ "code": "x" }))),
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
    let r = send_unix(&sock, sock_req("GET", "/pair/phone-qr", None)).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // The adapter's routes and the health check are still there.
    let r = send_unix(&sock, sock_req("GET", "/healthz", None)).await;
    assert_eq!((r.status, r.body.trim()), (200, "ok"));
}

/// Slice 7: the shared docs, their list and their images answer on the socket as on the port
/// (the window forwards GETs to them), with the same checks on the name and the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_docs_answer_on_the_socket() {
    let hub = hub_with_item().await;
    let sock = hub.sock();
    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir(src.path().join("img")).unwrap();
    std::fs::write(
        src.path().join("img/a.png"),
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRpng-bytes",
    )
    .unwrap();
    std::fs::write(src.path().join("plan.md"), "# Plan\n\n![a](img/a.png)\n").unwrap();
    mc::docs::share(&hub.dir, &src.path().join("plan.md"), None).unwrap();
    let r = send_unix(&sock, sock_req("GET", "/docs", None)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["docs"][0]["name"], "plan.md");
    let r = send_unix(&sock, sock_req("GET", "/docs/plan.md", None)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let html = r.json()["html"].as_str().unwrap().to_string();
    let src_at = html.find("src=\"").expect("an img") + 5;
    let img = &html[src_at..src_at + html[src_at..].find('"').unwrap()];
    assert!(img.starts_with("/docs/plan.md/img/"), "{html}");
    let r = send_unix(&sock, sock_req("GET", img, None)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.header("content-type"), Some("image/png"));
    assert!(r.bytes.starts_with(b"\x89PNG"));
    for (path, status) in [
        ("/docs/nope.md", 404),
        ("/docs/plan.md/img/0000000000000000-0.png", 404),
        ("/docs/plan.md/img/9.png", 400),
        ("/docs/plan.md/img/..%2Fplan.md", 400),
        ("/docs/%2E%2E%2Fmc.db", 400),
    ] {
        let r = send_unix(&sock, sock_req("GET", path, None)).await;
        assert_eq!(r.status, status, "{path}: {}", r.body);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tcp_port_is_unchanged() {
    let hub = hub_with_item().await;
    // No token: refused, as before; the CSP is the TCP one, with no IPC origins.
    for path in ["/state", "/general", "/items/D-1"] {
        let r = hub.get(path, None).await;
        assert_eq!(r.status, 401, "{path}");
        assert_eq!(r.header("content-security-policy"), Some(CSP), "{path}");
    }
    let r = hub.get("/", None).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-security-policy"), Some(CSP));
    let (token, _) = hub.pair().await;
    let r = hub.get("/state", Some(&token)).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-security-policy"), Some(CSP));
    // A same-origin stream without a token is refused.
    let r = send(
        hub.port,
        Req::new("POST", "/stream", &hub.host()).header("Origin", &hub.origin()),
    )
    .await;
    assert_eq!(r.status, 401);
}

#[test]
fn only_the_folders_owner_may_connect() {
    // A connection from another uid is closed before a byte is read (the listener asks
    // `peer_allowed`). A second account cannot be made in a test, so the rule is checked here.
    assert!(mc::socket::peer_allowed(501, 501));
    assert!(!mc::socket::peer_allowed(501, 502));
    assert!(!mc::socket::peer_allowed(501, 0));
}
