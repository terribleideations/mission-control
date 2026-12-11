//! Phone access (TDD section 9 and section 12 "Slice 2: phone"; impl-notes "Phone access").
//!
//! `tailscale serve` is not needed: it is an HTTPS reverse proxy to 127.0.0.1 that keeps the
//! phone host in `Host` and adds `Tailscale-User-Login`, so these tests send exactly that to
//! the hub's port.

mod common;

use std::process::Command;
use std::time::Duration;

use common::hub::*;
use common::*;
use mc::model::{ClientKind, Kind, State};
use serde_json::{Value, json};

const LOGIN: &str = "Tailscale-User-Login";

async fn phone_hub() -> TestHub {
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
    start_with(
        tmp,
        dir,
        Opts {
            phone: Some(test_phone()),
            ..Opts::default()
        },
    )
    .await
}

/// A phone pairing code, as `mc pair --phone` or the Mac page makes it.
fn phone_code(hub: &TestHub) -> String {
    hub.store()
        .write(|tx, now| mc::auth::create_pair_code(tx, now, ClientKind::Phone))
        .unwrap()
        .code
}

/// Runs `mc` (in this process) with the phone settings given (and nothing else of the phone in
/// its env). Returns the exit code, stdout as JSON and stderr.
fn mc_env(dir: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> (i32, Value, String) {
    let argv = std::iter::once("mc")
        .chain(args.iter().copied())
        .map(String::from);
    let out = mc::cli::run(argv, &run_env(dir, env), b"");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let json = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    (
        out.code,
        json,
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// [`mc_env`] through the built binary: what a real process prints on stdout (one JSON object)
/// and on stderr.
fn mc_env_bin(dir: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> (i32, Value, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mc"));
    cmd.env("MC_CONFIG", "none")
        .args(args)
        .env("MC_STATE_DIR", dir)
        .env_remove("MC_PHONE_HOST")
        .env_remove("MC_TAILSCALE_LOGIN");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run mc");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let json = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    (
        out.status.code().unwrap(),
        json,
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const PHONE_ENV: &[(&str, &str)] = &[
    ("MC_PHONE_HOST", "mac.tail0000.ts.net"),
    ("MC_TAILSCALE_LOGIN", "user@example.com"),
];

// ---------------------------------------------------------------------------------------------
// The rule: phone host + the user's tailnet login + a phone token

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_phone_host_with_the_login_and_a_phone_token_is_served() {
    let hub = phone_hub().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let r = hub.phone_get("/state", Some(&phone)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(hub.phone_get("/items/D-1", Some(&phone)).await.status, 200);
    assert_eq!(hub.phone_get("/general", Some(&phone)).await.status, 200);
    // The Host may carry the HTTPS port.
    let r = send(
        hub.phone_port,
        Req::new("GET", "/state", "mac.tail0000.ts.net:443")
            .header(LOGIN, "user@example.com")
            .token(&phone),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The login is compared without regard to case, like the host.
    let r = send(
        hub.phone_port,
        Req::new("GET", "/state", "MAC.tail0000.ts.net")
            .header(LOGIN, "User@Example.com")
            .token(&phone),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);

    // The live stream, from the phone page's origin.
    let (status, body) = status_of(
        hub.phone_port,
        hub.phone_req("POST", "/stream").token(&phone).body("{}"),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    // An action: saved with device=phone.
    let body = json!({ "id": "7a2d4e5f-0000-4000-8000-000000000001", "type": "message",
                       "itemId": "D-1", "payload": { "text": "from the phone" } });
    let r = hub.phone_post("/events", &phone, &body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["event"]["device"], json!("phone"), "{}", r.body);
    let (_, inbox) = mc(&hub.dir, &["inbox", "read"]);
    assert_eq!(inbox["events"][0]["device"], json!("phone"), "{inbox}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_login_header_without_a_phone_token_is_refused() {
    let hub = phone_hub().await;
    for (m, p) in DATA_ROUTES {
        let mut r = hub.phone_req(m, p);
        if *m == "POST" {
            r = r.body("{}");
        }
        let (status, body) = status_of(hub.phone_port, r).await;
        assert_eq!(status, 401, "{m} {p}: {body}");
    }
    // Nor with a token that is no session's.
    let r = hub.phone_get("/state", Some(&"a".repeat(64))).await;
    assert_eq!(r.status, 401, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_token_without_the_users_login_is_refused() {
    let hub = phone_hub().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let host = "mac.tail0000.ts.net";
    let cases: Vec<(&str, Req)> = vec![
        ("no login", Req::new("GET", "/state", host).token(&phone)),
        (
            "another login",
            Req::new("GET", "/state", host)
                .header(LOGIN, "someone@example.com")
                .token(&phone),
        ),
        (
            "an empty login",
            Req::new("GET", "/state", host)
                .header(LOGIN, "")
                .token(&phone),
        ),
        (
            "two logins",
            Req::new("GET", "/state", host)
                .header(LOGIN, "user@example.com")
                .header(LOGIN, "user@example.com")
                .token(&phone),
        ),
    ];
    for (what, req) in cases {
        let r = send(hub.phone_port, req).await;
        assert_eq!(r.status, 403, "{what}: {}", r.body);
    }
    // The page shell and the pairing exchange need the login too.
    for path in ["/", "/app.js", "/manifest.webmanifest"] {
        let r = send(hub.phone_port, Req::new("GET", path, host)).await;
        assert_eq!(r.status, 403, "{path}: {}", r.body);
        assert_eq!(hub.phone_get(path, None).await.status, 200, "{path}");
    }
    // A browser opening the page under another login gets plain words, with the page's CSP.
    let r = send(
        hub.phone_port,
        Req::new("GET", "/", host).header(LOGIN, "someone@example.com"),
    )
    .await;
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    assert!(r.body.contains("Not this account"), "{}", r.body);
    assert!(
        !r.body.contains("<script") && !r.body.contains("<style"),
        "{}",
        r.body
    );
    assert!(r.header("content-security-policy").is_some());
    let code = phone_code(&hub);
    let body = json!({ "code": code }).to_string();
    let r = send(
        hub.phone_port,
        Req::new("POST", "/pair", host)
            .header("Origin", "https://mac.tail0000.ts.net")
            .body(&body),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    // ...and that refusal did not use the code.
    assert_eq!(
        send(hub.phone_port, hub.phone_pair_req(&code)).await.status,
        200
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_token_on_localhost_and_a_mac_token_on_the_phone_host_are_refused() {
    let hub = phone_hub().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let (mac, _) = hub.pair().await;
    // A phone token on 127.0.0.1, even with the login header.
    assert_eq!(hub.get("/state", Some(&phone)).await.status, 403);
    let r = send(
        hub.port,
        Req::new("GET", "/state", &hub.host())
            .header(LOGIN, "user@example.com")
            .token(&phone),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    let r = hub.post("/presence", &phone, &json!({})).await;
    assert_eq!(r.status, 403, "{}", r.body);
    // A Mac token on the phone host.
    assert_eq!(hub.phone_get("/state", Some(&mac)).await.status, 403);
    let r = hub.phone_post("/presence", &mac, &json!({})).await;
    assert_eq!(r.status, 403, "{}", r.body);
    // Each still works where it belongs.
    assert_eq!(hub.get("/state", Some(&mac)).await.status, 200);
    assert_eq!(hub.phone_get("/state", Some(&phone)).await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_phone_port_never_serves_the_mac_whatever_the_host_says() {
    // tailscale serve passes a client's Host through as sent, so a tailnet client can name
    // 127.0.0.1. On the phone port that is still a phone request: wrong host, refused.
    let hub = phone_hub().await;
    let (mac, _) = hub.pair().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let local = hub.host();
    let local_origin = hub.origin();
    for host in [local.as_str(), "localhost", "127.0.0.1"] {
        for token in [&mac, &phone] {
            let r = send(
                hub.phone_port,
                Req::new("GET", "/state", host)
                    .header(LOGIN, "user@example.com")
                    .token(token),
            )
            .await;
            assert_eq!(r.status, 421, "Host {host}: {}", r.body);
        }
        // The Mac's pairing exchange, with a Mac code: refused, and the code stays unused.
        let code = hub.code();
        let body = json!({ "code": code }).to_string();
        let r = send(
            hub.phone_port,
            Req::new("POST", "/pair", host)
                .header(LOGIN, "user@example.com")
                .header("Origin", &local_origin)
                .body(&body),
        )
        .await;
        assert_eq!(r.status, 421, "Host {host}: {}", r.body);
        assert_eq!(hub.post_pair(&code).await.status, 200, "Host {host}");
    }
    // With the phone host, a Mac token is still refused there, and a Mac code does not pair.
    assert_eq!(hub.phone_get("/state", Some(&mac)).await.status, 403);
    let code = hub.code();
    let r = send(hub.phone_port, hub.phone_pair_req(&code)).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(hub.post_pair(&code).await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mac_port_never_serves_the_phone() {
    // The phone host on the Mac's port: 421, even with the login and a phone token, so a
    // request that skips tailscale serve gets nowhere either.
    let hub = phone_hub().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let code = phone_code(&hub);
    for host in ["mac.tail0000.ts.net", "mac.tail0000.ts.net:443"] {
        let r = send(
            hub.port,
            Req::new("GET", "/state", host)
                .header(LOGIN, "user@example.com")
                .token(&phone),
        )
        .await;
        assert_eq!(r.status, 421, "{host}: {}", r.body);
        let r = send(
            hub.port,
            Req::new("GET", "/", host).header(LOGIN, "user@example.com"),
        )
        .await;
        assert_eq!(r.status, 421, "{host}: {}", r.body);
        let body = json!({ "code": code }).to_string();
        let r = send(
            hub.port,
            Req::new("POST", "/pair", host)
                .header(LOGIN, "user@example.com")
                .header("Origin", "https://mac.tail0000.ts.net")
                .body(&body),
        )
        .await;
        assert_eq!(r.status, 421, "{host}: {}", r.body);
    }
    assert_eq!(
        send(hub.phone_port, hub.phone_pair_req(&code)).await.status,
        200
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_phone_host_keeps_the_host_and_origin_rules() {
    let hub = phone_hub().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    // Another port, or a name that only ends like the phone host.
    for host in [
        "mac.tail0000.ts.net:8740",
        "evil.mac.tail0000.ts.net",
        "mac.tail0000.ts.net.evil.com",
    ] {
        let r = send(
            hub.phone_port,
            Req::new("GET", "/state", host)
                .header(LOGIN, "user@example.com")
                .token(&phone),
        )
        .await;
        assert_eq!(r.status, 421, "{host}: {}", r.body);
    }
    // Writes and the stream need the phone page's own origin: https, the phone host.
    let local = hub.origin();
    for origin in [
        Some("http://mac.tail0000.ts.net"),
        Some("https://mac.tail0000.ts.net:8443"),
        Some(local.as_str()),
        Some("https://evil.example"),
        None,
    ] {
        for path in ["/stream", "/presence"] {
            let mut r = Req::new("POST", path, "mac.tail0000.ts.net")
                .header(LOGIN, "user@example.com")
                .token(&phone)
                .body(r#"{}"#);
            if let Some(o) = origin {
                r = r.header("Origin", o);
            }
            let (status, body) = status_of(hub.phone_port, r).await;
            assert_eq!(status, 403, "{path} Origin {origin:?}: {body}");
        }
    }
    let r = hub.phone_post("/presence", &phone, &json!({})).await;
    assert_eq!(r.status, 200, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_phone_settings_the_phone_host_is_refused_everywhere() {
    let hub = start().await;
    let (mac, _) = hub.pair().await;
    for (m, p) in [
        ("GET", "/"),
        ("GET", "/manifest.webmanifest"),
        ("GET", "/state"),
        ("POST", "/pair"),
        ("GET", "/pair/phone-qr"),
    ] {
        let mut r = Req::new(m, p, "mac.tail0000.ts.net")
            .header(LOGIN, "user@example.com")
            .header("Origin", "https://mac.tail0000.ts.net")
            .token(&mac);
        if m == "POST" {
            r = r.body("{}");
        }
        let r = send(hub.port, r).await;
        assert_eq!(r.status, 421, "{m} {p}: {}", r.body);
    }
    // No phone pairing on the Mac either.
    let r = hub.get("/pair/phone-qr", Some(&mac)).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // A phone code (written by hand) never pairs on 127.0.0.1.
    let code = phone_code(&hub);
    assert_eq!(hub.post_pair(&code).await.status, 401);
}

/// `/state` says whether phone access is set up, so the Mac page offers Pair phone only then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_says_whether_phone_access_is_set_up() {
    let plain = start().await;
    let (mac, _) = plain.pair().await;
    assert_eq!(
        plain.get("/state", Some(&mac)).await.json()["phone"],
        json!(false)
    );
    let hub = phone_hub().await;
    let (mac, _) = hub.pair().await;
    assert_eq!(
        hub.get("/state", Some(&mac)).await.json()["phone"],
        json!(true)
    );
}

// ---------------------------------------------------------------------------------------------
// Pairing

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_code_pairs_once_within_a_minute_and_only_on_the_phone_host() {
    let hub = phone_hub().await;
    let code = phone_code(&hub);
    // On 127.0.0.1 it is not accepted, and stays unused.
    let r = hub.post_pair(&code).await;
    assert_eq!(r.status, 401, "{}", r.body);
    let first = send(hub.phone_port, hub.phone_pair_req(&code)).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let v = first.json();
    assert_eq!(v["session"]["client"], json!("phone"));
    assert_eq!(v["session"]["label"], json!("Phone"));
    let token = v["token"].as_str().unwrap().to_string();
    assert_eq!(hub.phone_get("/state", Some(&token)).await.status, 200);
    // Once.
    let again = send(hub.phone_port, hub.phone_pair_req(&code)).await;
    assert_eq!(again.status, 401, "{}", again.body);
    // A Mac code does not pair on the phone host.
    let mac_code = hub.code();
    let r = send(hub.phone_port, hub.phone_pair_req(&mac_code)).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(hub.post_pair(&mac_code).await.status, 200);
    // 60 s.
    let early = phone_code(&hub);
    let late = phone_code(&hub);
    hub.advance(Duration::from_secs(59));
    assert_eq!(
        send(hub.phone_port, hub.phone_pair_req(&early))
            .await
            .status,
        200
    );
    hub.advance(Duration::from_secs(2));
    let r = send(hub.phone_port, hub.phone_pair_req(&late)).await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(r.body, again.body, "the same answer for used and expired");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mac_page_gets_a_phone_qr_and_nobody_else_does() {
    let hub = phone_hub().await;
    let (mac, _) = hub.pair().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let codes = |hub: &TestHub| -> i64 {
        hub.store()
            .read(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM pair_codes WHERE client = 'phone' AND used_at IS NULL",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap()
    };
    assert_eq!(codes(&hub), 0);
    let r = hub.get("/pair/phone-qr", Some(&mac)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.header("content-type"), Some("image/svg+xml"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert!(
        r.body.starts_with("<?xml") || r.body.starts_with("<svg"),
        "{}",
        r.body
    );
    assert!(r.body.contains("<svg") && !r.body.contains("<script"));
    let expires =
        mc::clock::Timestamp::parse_input(r.header("x-pair-expires-at").unwrap()).unwrap();
    let left = expires.datetime() - mc::clock::Timestamp::now().datetime();
    assert!(
        left > time::Duration::seconds(55) && left <= time::Duration::seconds(60),
        "{left}"
    );
    assert_eq!(codes(&hub), 1, "one phone code made");

    // No token, a phone token (on its own host), or a phone token on 127.0.0.1: no code.
    assert_eq!(hub.get("/pair/phone-qr", None).await.status, 401);
    assert_eq!(
        hub.phone_get("/pair/phone-qr", Some(&phone)).await.status,
        403
    );
    assert_eq!(hub.get("/pair/phone-qr", Some(&phone)).await.status, 403);
    assert_eq!(hub.phone_get("/pair/phone-qr", None).await.status, 401);
    assert_eq!(codes(&hub), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mc_pair_phone_prints_a_working_url_and_a_qr() {
    let hub = phone_hub().await;
    // The real process: stdout is the JSON alone, the QR goes to stderr.
    let (code, out, qr) = mc_env_bin(&hub.dir, &["pair", "--phone"], PHONE_ENV);
    assert_eq!(code, 0, "{out}");
    let url = out["url"].as_str().unwrap();
    let pair_code = url
        .strip_prefix("https://mac.tail0000.ts.net/#pair=")
        .unwrap_or_else(|| panic!("{url}"));
    assert_eq!(pair_code.len(), 32);
    assert!(out["expiresAt"].is_string());
    // The QR on stderr: Unicode half blocks, many rows.
    assert!(qr.contains('▀') || qr.contains('▄'), "{qr}");
    assert!(qr.lines().count() > 15, "{qr}");
    let r = send(hub.phone_port, hub.phone_pair_req(pair_code)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["session"]["client"], json!("phone"));

    // Without --phone, or without the settings, or with half of them: nothing is made.
    let (code, out, _) = mc_env(&hub.dir, &["pair"], PHONE_ENV);
    assert_ne!(code, 0, "{out}");
    let (code, out, _) = mc_env(&hub.dir, &["pair", "--phone"], &[]);
    assert_ne!(code, 0, "{out}");
    assert!(
        out["error"].as_str().unwrap().contains("MC_PHONE_HOST"),
        "{out}"
    );
    let (code, out, _) = mc_env(&hub.dir, &["pair", "--phone"], &PHONE_ENV[..1]);
    assert_ne!(code, 0, "{out}");
    let (code, out, _) = mc_env(
        &hub.dir,
        &["pair", "--phone"],
        &[
            ("MC_PHONE_HOST", "https://mac.tail0000.ts.net"),
            ("MC_TAILSCALE_LOGIN", "user@example.com"),
        ],
    );
    assert_ne!(code, 0, "{out}");
}

#[test]
fn mc_serve_refuses_half_the_phone_settings() {
    let (_tmp, dir) = fresh();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let port = port.to_string();
    for env in [&PHONE_ENV[..1], &PHONE_ENV[1..]] {
        let (code, out, _) = mc_env(&dir, &["serve", "--port", &port], env);
        assert_ne!(code, 0, "{out}");
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("MC_PHONE_HOST and MC_TAILSCALE_LOGIN"),
            "{out}"
        );
    }
    // Only a tailnet name: another domain, a scheme or a port is refused, at serve as at pair.
    for host in [
        "macbook.example.com",
        "https://mac.tail0000.ts.net",
        "mac.tail0000.ts.net:443",
        "localhost",
    ] {
        let env = [
            ("MC_PHONE_HOST", host),
            ("MC_TAILSCALE_LOGIN", "user@example.com"),
        ];
        let (code, out, _) = mc_env(&dir, &["serve", "--port", &port], &env);
        assert_ne!(code, 0, "{host}: {out}");
        assert!(
            out["error"].as_str().unwrap().contains(".ts.net"),
            "{host}: {out}"
        );
        let (code, out, _) = mc_env(&dir, &["pair", "--phone"], &env);
        assert_ne!(code, 0, "{host}: {out}");
    }
    // The phone's port is never the Mac's.
    let mut env = PHONE_ENV.to_vec();
    env.push(("MC_PHONE_PORT", &port));
    let (code, out, _) = mc_env(&dir, &["serve", "--port", &port], &env);
    assert_ne!(code, 0, "{out}");
    assert!(
        out["error"].as_str().unwrap().contains("MC_PHONE_PORT"),
        "{out}"
    );
}

#[test]
fn mc_serve_listens_for_the_phone_on_its_own_port() {
    use std::io::BufRead;
    let (_tmp, dir) = fresh();
    let free = || {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (port, phone_port) = (free(), free());
    let mut child = Command::new(env!("CARGO_BIN_EXE_mc"))
        .env("MC_CONFIG", "none")
        .args(["serve", "--port", &port.to_string()])
        .env("MC_STATE_DIR", &dir)
        .env("MC_PHONE_HOST", "mac.tail0000.ts.net")
        .env("MC_TAILSCALE_LOGIN", "user@example.com")
        .env("MC_PHONE_PORT", phone_port.to_string())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let result = std::panic::catch_unwind(|| {
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["listening"], json!(format!("127.0.0.1:{port}")), "{v}");
        assert_eq!(v["phone"], json!(format!("127.0.0.1:{phone_port}")), "{v}");
        assert!(std::net::TcpStream::connect(("127.0.0.1", phone_port)).is_ok());
    });
    let _ = child.kill();
    let _ = child.wait();
    result.unwrap();
}

// ---------------------------------------------------------------------------------------------
// Activity, and a HEAD that would make a code

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_request_is_not_activity() {
    let hub = phone_hub().await;
    let (mac, mac_id) = hub.pair().await;
    let (phone, phone_id) = hub.pair_as(ClientKind::Phone).await;
    let seen = |id: &str| -> Value {
        let (_, out) = mc(&hub.dir, &["auth", "list"]);
        out["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == json!(id))
            .unwrap()["lastSeenAt"]
            .clone()
    };
    let (mac_before, phone_before) = (seen(&mac_id), seen(&phone_id));
    // Past the once-a-minute limit, so any accepted use would be written.
    hub.advance(Duration::from_secs(120));
    // Each token where it is refused (403): not recorded.
    assert_eq!(hub.phone_get("/state", Some(&mac)).await.status, 403);
    assert_eq!(hub.get("/state", Some(&phone)).await.status, 403);
    assert_eq!(seen(&mac_id), mac_before);
    assert_eq!(seen(&phone_id), phone_before);
    // And where it is served: recorded.
    assert_eq!(hub.get("/state", Some(&mac)).await.status, 200);
    assert_eq!(hub.phone_get("/state", Some(&phone)).await.status, 200);
    assert_ne!(seen(&mac_id), mac_before);
    assert_ne!(seen(&phone_id), phone_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn head_on_the_phone_qr_is_refused_and_makes_no_code() {
    let hub = phone_hub().await;
    let (mac, _) = hub.pair().await;
    let codes = || -> i64 {
        hub.store()
            .read(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM pair_codes WHERE client = 'phone'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap()
    };
    let before = codes();
    let r = send(
        hub.port,
        Req::new("HEAD", "/pair/phone-qr", &hub.host()).token(&mac),
    )
    .await;
    assert_eq!(r.status, 405, "{r:?}");
    assert_eq!(r.header("allow"), Some("GET"));
    assert_eq!(codes(), before, "a HEAD made a code");
    // Every other method but GET: the same 405, `Allow: GET` (never "GET,HEAD"), no code.
    for m in ["POST", "PUT", "DELETE", "PATCH"] {
        let r = send(
            hub.port,
            Req::new(m, "/pair/phone-qr", &hub.host())
                .header("Origin", &hub.origin())
                .token(&mac)
                .body("{}"),
        )
        .await;
        assert_eq!(r.status, 405, "{m}: {r:?}");
        assert_eq!(r.header("allow"), Some("GET"), "{m}");
    }
    assert_eq!(codes(), before, "another method made a code");
    assert_eq!(hub.get("/pair/phone-qr", Some(&mac)).await.status, 200);
    assert_eq!(codes(), before + 1);
}

/// One cap for both ports, taken after the accept: with room for one connection, an idle
/// listener holds nothing, so each port serves while the other waits for a connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_one_connection_allowed_each_port_serves_while_the_other_is_idle() {
    let (tmp, dir) = fresh();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            phone: Some(test_phone()),
            max_connections: 1,
            ..Opts::default()
        },
    )
    .await;
    let within = Duration::from_secs(3);
    // Two in a row on one port, then on the other: a permit held by the idle listener would
    // leave the second request waiting (alternating would hide it: the semaphore hands the
    // freed permit to the waiting listener in turn).
    for (i, phone) in [false, false, false, true, true, true, false, false]
        .into_iter()
        .enumerate()
    {
        let r = if phone {
            tokio::time::timeout(within, hub.phone_get("/", None)).await
        } else {
            tokio::time::timeout(within, hub.get("/", None)).await
        };
        let r = r.unwrap_or_else(|_| panic!("request {i} (phone: {phone}) was not served"));
        assert_eq!(r.status, 200, "request {i} (phone: {phone})");
    }
}

// ---------------------------------------------------------------------------------------------
// auth list, revoke

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_list_shows_the_phone_and_a_revoke_ends_its_access_and_its_stream() {
    let (tmp, dir) = fresh();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            phone: Some(test_phone()),
            heartbeat: Duration::from_millis(200),
            ..Opts::default()
        },
    )
    .await;
    let (mac, _) = hub.pair().await;
    let (phone, sid) = hub.pair_as(ClientKind::Phone).await;
    assert_eq!(hub.phone_get("/state", Some(&phone)).await.status, 200);

    let (code, out) = mc(&hub.dir, &["auth", "list"]);
    assert_eq!(code, 0, "{out}");
    let s = out["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(sid))
        .unwrap()
        .clone();
    assert_eq!(s["client"], json!("phone"), "{out}");
    assert_eq!(s["label"], json!("Phone"));
    assert!(s["lastSeenAt"].is_string(), "{out}");

    let mut st = Stream::open(
        hub.phone_port,
        hub.phone_req("POST", "/stream").token(&phone).body("{}"),
    )
    .await;
    st.state_where(Duration::from_secs(2), |_| true).await;

    let (code, out) = mc(&hub.dir, &["auth", "revoke", &sid]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["session"]["client"], json!("phone"));
    assert!(
        st.ends_within(Duration::from_secs(2)).await,
        "the phone's stream is still open"
    );
    assert_eq!(hub.phone_get("/state", Some(&phone)).await.status, 401);
    let r = hub.phone_post("/presence", &phone, &json!({})).await;
    assert_eq!(r.status, 401, "{}", r.body);
    // The Mac is unaffected.
    assert_eq!(hub.get("/state", Some(&mac)).await.status, 200);
}

// ---------------------------------------------------------------------------------------------
// The home-screen install: manifest and icons

/// A PNG's width and height, from its IHDR chunk.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&bytes[12..16], b"IHDR");
    let n = |i: usize| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap());
    (n(16), n(20))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manifest_and_the_icons_are_served_without_a_token() {
    let hub = phone_hub().await;
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("page");
    for r in [
        hub.get("/manifest.webmanifest", None).await,
        hub.phone_get("/manifest.webmanifest", None).await,
    ] {
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.header("content-type"), Some("application/manifest+json"));
        assert_eq!(r.header("content-security-policy"), Some(CSP));
        let m = r.json();
        assert_eq!(m["name"], json!("Mission Control"));
        assert_eq!(m["display"], json!("standalone"));
        assert_eq!(m["theme_color"], json!("#08161a"));
        assert_eq!(m["background_color"], json!("#08161a"));
        assert_eq!(m["start_url"], json!("/"));
        let icons = m["icons"].as_array().unwrap();
        let got: Vec<(&str, &str, &str)> = icons
            .iter()
            .map(|i| {
                (
                    i["src"].as_str().unwrap(),
                    i["sizes"].as_str().unwrap(),
                    i["purpose"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("/img/icon-192.png", "192x192", "any"),
                ("/img/icon-512.png", "512x512", "any"),
                ("/img/icon-maskable-512.png", "512x512", "maskable"),
            ]
        );
        for i in icons {
            assert_eq!(i["type"], json!("image/png"));
            let path = i["src"].as_str().unwrap();
            assert!(mc::hub::is_public(&axum::http::Method::GET, path), "{path}");
        }
    }
    for (name, file, n) in [
        ("icon-192", "mark-192", 192u32),
        ("icon-512", "mark-512", 512),
        ("icon-maskable-512", "mark-maskable-512", 512),
    ] {
        let path = format!("/img/{name}.png");
        let bytes = std::fs::read(page.join(format!("img/{file}.png"))).unwrap();
        assert_eq!(png_size(&bytes), (n, n), "{path}");
        for r in [hub.get(&path, None).await, hub.phone_get(&path, None).await] {
            assert_eq!(r.status, 200, "{path}");
            assert_eq!(r.header("content-type"), Some("image/png"), "{path}");
            assert_eq!(
                r.header("content-length"),
                Some(bytes.len().to_string().as_str()),
                "{path}"
            );
        }
    }
    // The page links the manifest (home-screen install from Chrome); no service worker.
    let index = hub.get("/", None).await.body;
    assert!(
        index.contains(r#"<link rel="manifest" href="/manifest.webmanifest">"#),
        "{index}"
    );
    assert!(!index.contains("apple-touch-icon"), "{index}");
    assert_eq!(hub.get("/img/icon-180.png", None).await.status, 401);
    let js = hub.get("/app.js", None).await.body;
    assert!(!js.contains("serviceWorker"), "no service worker");
}

/// The pairing QR, opened by the phone's camera or Lens, arrives as a navigation from another
/// site (`Sec-Fetch-Site: cross-site`): the page itself is served, on both ports; nothing else
/// from another site is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_navigation_from_another_site_opens_the_page_and_nothing_else() {
    let hub = phone_hub().await;
    let (mac, _) = hub.pair().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let nav = |r: Req, site: &str, dest: Option<&str>| {
        let r = r
            .header("Sec-Fetch-Site", site)
            .header("Sec-Fetch-Mode", "navigate");
        match dest {
            Some(d) => r.header("Sec-Fetch-Dest", d),
            None => r,
        }
    };
    for site in ["cross-site", "same-site"] {
        for dest in [Some("document"), None] {
            let r = send(hub.port, nav(Req::new("GET", "/", &hub.host()), site, dest)).await;
            assert_eq!(r.status, 200, "Mac {site} {dest:?}: {}", r.body);
            let r = send(hub.phone_port, nav(hub.phone_req("GET", "/"), site, dest)).await;
            assert_eq!(r.status, 200, "phone {site} {dest:?}: {}", r.body);
        }
    }
    // Not a document navigation, or not the page: refused as before.
    let refused = [
        (
            "/ without navigate",
            hub.phone_req("GET", "/")
                .header("Sec-Fetch-Site", "cross-site"),
        ),
        (
            "/ into a frame",
            nav(hub.phone_req("GET", "/"), "cross-site", Some("iframe")),
        ),
        (
            "/state navigated",
            nav(
                hub.phone_req("GET", "/state"),
                "cross-site",
                Some("document"),
            )
            .token(&phone),
        ),
        (
            "/app.js",
            nav(
                hub.phone_req("GET", "/app.js"),
                "cross-site",
                Some("document"),
            ),
        ),
        (
            "/state fetched",
            hub.phone_req("GET", "/state")
                .header("Sec-Fetch-Site", "cross-site")
                .header("Sec-Fetch-Mode", "cors")
                .token(&phone),
        ),
    ];
    for (what, r) in refused {
        let r = send(hub.phone_port, r).await;
        assert_eq!(r.status, 403, "{what}: {}", r.body);
    }
    let r = send(
        hub.port,
        nav(
            Req::new("GET", "/state", &hub.host()),
            "cross-site",
            Some("document"),
        )
        .token(&mac),
    )
    .await;
    assert_eq!(r.status, 403, "Mac /state: {}", r.body);
    // POST /pair from another site: refused, and the code stays unused.
    let code = phone_code(&hub);
    let r = send(
        hub.phone_port,
        nav(hub.phone_pair_req(&code), "cross-site", Some("document")),
    )
    .await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert_eq!(
        send(hub.phone_port, hub.phone_pair_req(&code)).await.status,
        200
    );
    // The page still may not be framed.
    let r = send(
        hub.phone_port,
        nav(hub.phone_req("GET", "/"), "cross-site", Some("document")),
    )
    .await;
    assert!(
        r.header("content-security-policy")
            .is_some_and(|c| c.contains("frame-ancestors 'none'")),
        "{:?}",
        r.header("content-security-policy")
    );
}

// ---------------------------------------------------------------------------------------------
// Another Mac's window app (slice 16): it pairs on the tailnet port like the phone, with the
// label "Mac", and its actions are the Mac's.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mc_pair_mac_prints_the_link_alone_and_the_app_acts_as_the_mac() {
    let hub = phone_hub().await;
    let (code, out, hint) = mc_env_bin(&hub.dir, &["pair", "--mac"], PHONE_ENV);
    assert_eq!(code, 0, "{out}");
    let url = out["url"].as_str().unwrap();
    let pair_code = url
        .strip_prefix("https://mac.tail0000.ts.net/#pair=")
        .unwrap_or_else(|| panic!("{url}"));
    assert_eq!(pair_code.len(), 32);
    assert!(out["expiresAt"].is_string());
    // Its life is printed, in the JSON and in words; no QR: the link is copied.
    assert_eq!(out["validSeconds"], json!(300), "{out}");
    assert!(hint.contains("lasts 5 minutes"), "{hint}");
    assert!(!hint.contains('▀') && !hint.contains('▄'), "{hint}");
    assert!(hint.contains("Add hub from copied link"), "{hint}");
    // Both kinds at once is a usage error; without phone access it refuses.
    let (code, _, _) = mc_env(&hub.dir, &["pair", "--mac", "--phone"], PHONE_ENV);
    assert_ne!(code, 0);
    let (code, out, _) = mc_env(&hub.dir, &["pair", "--mac"], &[]);
    assert_ne!(code, 0, "{out}");

    // The app pairs on the tailnet port. The label comes from the code, whatever it sends.
    let body = json!({ "code": pair_code, "label": "Anything" }).to_string();
    let r = send(hub.phone_port, hub.phone_req("POST", "/pair").body(&body)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["session"]["client"], json!("phone"));
    assert_eq!(r.json()["session"]["label"], json!("Mac"));
    let token = r.json()["token"].as_str().unwrap().to_string();
    // Its token is still only for the tailnet port: the label grants nothing.
    assert_eq!(hub.get("/state", Some(&token)).await.status, 403);
    let ev = json!({ "id": "7a2d4e5f-0000-4000-8000-0000000000a1", "type": "message",
                     "itemId": "D-1", "payload": { "text": "from the other Mac" } });
    let r = hub.phone_post("/events", &token, &ev).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["event"]["device"], json!("mac"), "{}", r.body);

    // A phone code whose client claims "Mac" is still the phone, with no label.
    let body = json!({ "code": phone_code(&hub), "label": "Mac" }).to_string();
    let r = send(hub.phone_port, hub.phone_req("POST", "/pair").body(&body)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.json()["session"].get("label").is_none(), "{}", r.body);
    let phone = r.json()["token"].as_str().unwrap().to_string();
    let ev = json!({ "id": "7a2d4e5f-0000-4000-8000-0000000000a2", "type": "message",
                     "itemId": "D-1", "payload": { "text": "from the phone" } });
    let r = hub.phone_post("/events", &phone, &ev).await;
    assert_eq!(r.json()["event"]["device"], json!("phone"), "{}", r.body);
    let (_, inbox) = mc(&hub.dir, &["inbox", "read"]);
    let devices: Vec<&Value> = inbox["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["device"])
        .collect();
    assert_eq!(devices, [&json!("mac"), &json!("phone")], "{inbox}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mac_app_code_lives_five_minutes_and_a_phone_code_one() {
    let hub = phone_hub().await;
    let mac_code = |hub: &TestHub| {
        hub.store()
            .write(|tx, now| mc::auth::create_mac_app_code(tx, now))
            .unwrap()
            .code
    };
    let pair = |code: String| {
        let body = json!({ "code": code }).to_string();
        send(hub.phone_port, hub.phone_req("POST", "/pair").body(&body))
    };
    // The codes are written at real time; the hub's clock moves on.
    let (phone, mac, mac_mid, mac_late) = (
        phone_code(&hub),
        mac_code(&hub),
        mac_code(&hub),
        mac_code(&hub),
    );
    hub.advance(Duration::from_secs(61));
    assert_eq!(pair(phone).await.status, 401, "a phone code after 61 s");
    let r = pair(mac.clone()).await;
    assert_eq!(r.status, 200, "a --mac code after 61 s: {}", r.body);
    assert_eq!(r.json()["session"]["label"], json!("Mac"));
    assert_eq!(pair(mac).await.status, 401, "a --mac code works once");
    hub.advance(Duration::from_secs(237));
    assert_eq!(pair(mac_mid).await.status, 200, "a --mac code after 298 s");
    hub.advance(Duration::from_secs(3));
    assert_eq!(pair(mac_late).await.status, 401, "a --mac code after 301 s");
}
