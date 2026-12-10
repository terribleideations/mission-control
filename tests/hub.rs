//! The hub, run for real on an ephemeral 127.0.0.1 port against a TempDir store, spoken to with
//! raw HTTP/1.1 over a TcpStream.

mod common;

use std::process::{Command, Stdio};
use std::time::Duration;

use common::hub::*;
use common::*;
use mc::Store;
use mc::auth;
use mc::clock::Timestamp;
use mc::hub;
use mc::model::{Kind, State};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// 1. Tokens

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_data_route_needs_a_valid_token() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let wrong = "ab".repeat(32);
    for (m, p) in DATA_ROUTES {
        let (status, body) = status_of(hub.port, data_req(&hub, m, p)).await;
        assert_eq!(status, 401, "{m} {p} without a token: {body}");
        assert!(!body.contains("queue"), "{body}");
        for bad in [wrong.as_str(), "x", ""] {
            let (status, _) = status_of(hub.port, data_req(&hub, m, p).token(bad)).await;
            assert_eq!(status, 401, "{m} {p} with token {bad:?}");
        }
        let (status, _) = status_of(
            hub.port,
            data_req(&hub, m, p).header("Authorization", &format!("Basic {token}")),
        )
        .await;
        assert_eq!(status, 401, "{m} {p} with a non-bearer scheme");
    }
    // Unknown paths and wrong methods are behind the token too.
    for (m, p) in [("GET", "/nope"), ("GET", "/pair"), ("GET", "/docs/a.md")] {
        let r = data_req(&hub, m, p).header("Origin", &hub.origin());
        let (status, _) = status_of(hub.port, r).await;
        assert_eq!(status, 401, "{m} {p}");
    }
    // With the token, the routes answer: an empty event is a bad request, an empty presence
    // (activeAt is optional) is fine, and the adapter's routes and the health check do not
    // exist on this port.
    let r = hub.get("/state", Some(&token)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    for (m, p, want) in [
        ("POST", "/events", 400),
        ("POST", "/presence", 200),
        ("GET", "/adapter", 404),
        ("GET", "/healthz", 404),
    ] {
        let (status, _) = status_of(hub.port, data_req(&hub, m, p).token(&token)).await;
        assert_eq!(status, want, "{m} {p}");
    }
    let r = hub.get("/nope", Some(&token)).await;
    assert_eq!(r.status, 404);
    // The pairing exchange needs no token, and the shell loads without one.
    let r = hub.post_pair(&hub.code()).await;
    assert_eq!(r.status, 200, "{}", r.body);
    for p in ["/", "/app.js", "/app.css", "/theme.css", "/img/avatar"] {
        assert_eq!(hub.get(p, None).await.status, 200, "{p}");
    }
}

/// The page's font is a tokenless GET of the vendored file, as `font/woff2`, and the CSP lets
/// the page load fonts from the hub and nowhere else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_font_is_served_as_woff2_and_the_csp_allows_only_its_own_fonts() {
    let hub = start().await;
    let path = "/fonts/InterVariable.woff2";
    assert!(mc::hub::is_public(&axum::http::Method::GET, path));
    let r = hub.get(path, None).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("font/woff2"));
    assert_eq!(r.bytes, mc::hub::page::INTER_WOFF2);
    assert_eq!(r.header("content-security-policy"), Some(CSP));
    // The hub's header, not only the test's copy of it (the window's is in tests/window.rs).
    let font: Vec<&str> = r
        .header("content-security-policy")
        .unwrap()
        .split(';')
        .map(str::trim)
        .filter(|d| d.starts_with("font-src"))
        .collect();
    assert_eq!(font, ["font-src 'self'"]);
}

/// The shell's made files are tokenless GETs with their own content type and the security
/// headers: with no settings, the mark in the default accent and its stylesheet. Their
/// neighbours are not public.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shell_files_load_without_a_token_with_their_content_type() {
    let hub = start().await;
    for (path, want) in [
        ("/theme.css", "text/css; charset=utf-8"),
        ("/img/avatar", "image/svg+xml"),
        ("/img/empty", "image/svg+xml"),
        ("/img/icon-192.png", "image/png"),
        ("/img/icon-512.png", "image/png"),
        ("/img/icon-maskable-512.png", "image/png"),
        ("/manifest.webmanifest", "application/manifest+json"),
    ] {
        assert!(mc::hub::is_public(&axum::http::Method::GET, path), "{path}");
        let r = hub.get(path, None).await;
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.header("content-type"), Some(want), "{path}");
        assert_eq!(r.header("content-security-policy"), Some(CSP), "{path}");
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
    }
    let css = hub.get("/theme.css", None).await.body;
    assert!(
        css.contains("--accent: #3ee08f;") && css.contains("--accent-tint: #11382e;"),
        "{css}"
    );
    let mark = hub.get("/img/avatar", None).await.body;
    assert!(mark.contains("stroke=\"#3ee08f\""), "{mark}");
    // The page names the app and the agent, and links the theme after app.css.
    let index = hub.get("/", None).await.body;
    assert!(index.contains("<title>Mission Control</title>"), "{index}");
    assert!(index.contains("Chief of Staff: unknown"), "{index}");
    assert!(
        index.contains("<link rel=\"stylesheet\" href=\"/app.css\">\n<link rel=\"stylesheet\" href=\"/theme.css\">"),
        "{index}"
    );
    // Only those: another path under /img/ is not public, and needs a token like any other.
    for path in [
        "/img/",
        "/img/other.png",
        "/img/avatar.bak",
        "/img/../app.js",
        "/icon.svg",
        "/img/g-face-24.png",
    ] {
        assert!(
            !mc::hub::is_public(&axum::http::Method::GET, path),
            "{path}"
        );
    }
    assert_eq!(hub.get("/img/other.png", None).await.status, 401);
    // POST is not a read.
    assert!(!mc::hub::is_public(
        &axum::http::Method::POST,
        "/img/avatar"
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn item_route_returns_the_item_with_its_thread() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let id = add(&hub.dir, &add_body("question", "FF-1 Drop the table?"));
    let r = hub.get(&format!("/items/{id}"), Some(&token)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["item"]["id"], json!(id));
    assert_eq!(v["item"]["ask"], json!("Drop the old table today?"));
    assert!(v["thread"].as_array().unwrap().is_empty());
    assert_eq!(hub.get("/items/Q-999", Some(&token)).await.status, 404);
    assert_eq!(hub.get("/items/nonsense", Some(&token)).await.status, 404);
}

// ---------------------------------------------------------------------------------------------
// 2. Pairing codes

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pair_code_works_once_and_expires_after_a_minute() {
    let hub = start().await;
    let code = hub.code();
    let first = hub.post_pair(&code).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let token = first.json()["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64);
    assert_eq!(hub.get("/state", Some(&token)).await.status, 200);

    let again = hub.post_pair(&code).await;
    assert_eq!(again.status, 401);

    let unknown = hub.post_pair(&"0".repeat(32)).await;
    assert_eq!(unknown.status, 401);
    assert_eq!(unknown.body, again.body, "same body for used and unknown");

    // Two codes written now; the hub's clock moves 59 s, then 61 s.
    let early = hub.code();
    let late = hub.code();
    hub.advance(Duration::from_secs(59));
    assert_eq!(hub.post_pair(&early).await.status, 200);
    hub.advance(Duration::from_secs(2));
    let expired = hub.post_pair(&late).await;
    assert_eq!(expired.status, 401);
    assert_eq!(expired.body, again.body, "same body for expired");

    // A malformed body or code gets the same answer.
    for body in ["{}", "not json", r#"{"code":"XYZ"}"#] {
        let r = send(
            hub.port,
            Req::new("POST", "/pair", &hub.host())
                .header("Origin", &hub.origin())
                .body(body),
        )
        .await;
        assert_eq!(r.status, 401, "{body}");
        assert_eq!(r.body, again.body);
    }
    // The store keeps only hashes.
    let dump = Command::new("sqlite3")
        .arg(hub.dir.join("mc.db"))
        .arg(".dump")
        .output();
    if let Ok(out) = dump {
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(!text.contains(&token), "token stored in the clear");
        assert!(!text.contains(&code), "code stored in the clear");
    }
}

// ---------------------------------------------------------------------------------------------
// 3. Host

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_host_is_refused_on_every_route() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let other = if hub.port == 65535 { 1 } else { hub.port + 1 };
    let bad_hosts = [
        format!("evil.example:{}", hub.port),
        format!("127.0.0.1:{other}"),
        format!("localhost:{other}"),
        "127.0.0.1".to_string(),
        format!("127.0.0.1.evil.example:{}", hub.port),
        String::new(), // no Host header
    ];
    let mut routes: Vec<(&str, &str)> = vec![
        ("GET", "/"),
        ("GET", "/app.js"),
        ("GET", "/app.css"),
        ("GET", "/theme.css"),
        ("GET", "/img/avatar"),
        ("GET", "/img/empty"),
        ("POST", "/pair"),
    ];
    routes.extend_from_slice(DATA_ROUTES);
    for host in &bad_hosts {
        for (m, p) in &routes {
            let mut r = Req::new(m, p, host).token(&token);
            if *m == "POST" {
                r = r.header("Origin", &hub.origin()).body("{}");
            }
            let (status, body) = status_of(hub.port, r).await;
            assert!(
                matches!(status, 400 | 403 | 421),
                "{m} {p} with Host {host:?}: {status} {body}"
            );
            assert!(!body.contains("<html") && !body.contains("queue"), "{body}");
        }
    }
    // Two Host headers.
    let r = Req::new("GET", "/state", &hub.host())
        .header("Host", "evil.example")
        .token(&token);
    let (status, _) = status_of(hub.port, r).await;
    assert!(matches!(status, 400 | 421), "{status}");
    // localhost:<port> is this hub.
    let r = send(
        hub.port,
        Req::new("GET", "/state", &format!("localhost:{}", hub.port)).token(&token),
    )
    .await;
    assert_eq!(r.status, 200); // An absolute-form request line must name the Host's own authority, not just any of the
    // hub's names.
    let p = hub.port;
    let abs = |authority: &str| format!("http://{authority}/state");
    let r = Req::new(
        "GET",
        &abs(&format!("localhost:{p}")),
        &format!("127.0.0.1:{p}"),
    )
    .token(&token);
    let (status, _) = status_of(p, r).await;
    assert_eq!(status, 421, "absolute-form authority differs from Host");
    let r = Req::new(
        "GET",
        &abs(&format!("127.0.0.1:{p}")),
        &format!("127.0.0.1:{p}"),
    )
    .token(&token);
    assert_eq!(status_of(p, r).await.0, 200);
}

// ---------------------------------------------------------------------------------------------
// 4. Origin and Sec-Fetch-Site

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_origin_requests_are_refused() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let code = hub.code();
    let pair_body = json!({ "code": code }).to_string();

    // POST /pair from another origin, or with no Origin: refused, and the code is not spent.
    for origin in [
        Some("http://evil.example"),
        Some("null"),
        Some(&*format!("http://127.0.0.1:{}", hub.port + 1)),
        Some(&*format!("https://127.0.0.1:{}", hub.port)),
        None,
    ] {
        let mut r = Req::new("POST", "/pair", &hub.host()).body(&pair_body);
        if let Some(o) = origin {
            r = r.header("Origin", o);
        }
        let resp = send(hub.port, r).await;
        assert_eq!(resp.status, 403, "Origin {origin:?}: {}", resp.body);
    }
    assert_eq!(hub.post_pair(&code).await.status, 200, "code still unused");

    // Missing Origin on every POST, even with a token; the live stream is a POST too.
    for p in ["/events", "/presence", "/stream"] {
        let (status, _) = status_of(
            hub.port,
            Req::new("POST", p, &hub.host()).token(&token).body("{}"),
        )
        .await;
        assert_eq!(status, 403, "POST {p} without Origin");
    }

    // The live stream from another origin, or from the other loopback name than its Host.
    for o in [
        "http://evil.example".to_string(),
        format!("http://localhost:{}", hub.port),
    ] {
        let r = Req::new("POST", "/stream", &hub.host())
            .header("Origin", &o)
            .token(&token)
            .body("{}");
        let (status, body) = status_of(hub.port, r).await;
        assert_eq!(status, 403, "POST /stream Origin {o}: {body}");
    }
    // GET /stream is gone: the stream is POST only.
    let (status, _) = status_of(
        hub.port,
        Req::new("GET", "/stream", &hub.host()).token(&token),
    )
    .await;
    assert_eq!(status, 405);
    // GETs from another origin.
    for p in ["/state", "/items/Q-1"] {
        let r = Req::new("GET", p, &hub.host())
            .token(&token)
            .header("Origin", "http://evil.example");
        let (status, body) = status_of(hub.port, r).await;
        assert_eq!(status, 403, "GET {p}: {body}");
    }
    // Sec-Fetch-Site other than same-origin or none, on GETs (shell included).
    for p in ["/", "/app.js", "/state"] {
        for site in ["cross-site", "same-site"] {
            let r = Req::new("GET", p, &hub.host())
                .token(&token)
                .header("Sec-Fetch-Site", site);
            let (status, _) = status_of(hub.port, r).await;
            assert_eq!(status, 403, "GET {p} Sec-Fetch-Site {site}");
        }
    }
    // Same-origin browser reads pass.
    for site in ["same-origin", "none"] {
        let r = send(
            hub.port,
            Req::new("GET", "/state", &hub.host())
                .token(&token)
                .header("Sec-Fetch-Site", site)
                .header("Origin", &hub.origin()),
        )
        .await;
        assert_eq!(r.status, 200, "{site}");
    }
}

// ---------------------------------------------------------------------------------------------
// 5. Security headers and the shell

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn security_headers_on_every_response_and_no_inline_code() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let responses = vec![
        ("shell", hub.get("/", None).await),
        ("js", hub.get("/app.js", None).await),
        ("css", hub.get("/app.css", None).await),
        ("hl", hub.get("/hl.js", None).await),
        ("state", hub.get("/state", Some(&token)).await),
        ("401", hub.get("/state", None).await),
        (
            "421",
            send(hub.port, Req::new("GET", "/", "evil.example")).await,
        ),
        ("pair", hub.post_pair(&hub.code()).await),
    ];
    for (what, r) in &responses {
        assert_eq!(r.header("content-security-policy"), Some(CSP), "{what}");
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{what}"
        );
        assert_eq!(r.header("referrer-policy"), Some("same-origin"), "{what}");
        assert_eq!(r.header("cache-control"), Some("no-store"), "{what}");
        assert!(r.header("set-cookie").is_none(), "{what}");
    }
    let (status, _) = status_of(hub.port, stream_req(&hub, &token)).await;
    assert_eq!(status, 200);
    let st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    assert_eq!(st.status, 200);
    let h = |n: &str| {
        st.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(n))
            .map(|(_, v)| v.clone())
    };
    assert_eq!(h("content-security-policy").as_deref(), Some(CSP));
    assert_eq!(h("content-type").as_deref(), Some("text/event-stream"));

    let shell = &responses[0].1;
    assert!(
        shell
            .header("content-type")
            .unwrap()
            .starts_with("text/html")
    );
    let html = shell.body.to_ascii_lowercase();
    let scripts: Vec<&str> = html.split("<script").skip(1).collect();
    assert!(!scripts.is_empty());
    for s in &scripts {
        let tag = &s[..s.find('>').unwrap()];
        assert!(tag.contains("src="), "inline script: <script{tag}>");
        let after = &s[s.find('>').unwrap() + 1..];
        assert!(
            after.trim_start().starts_with("</script>"),
            "script with a body"
        );
    }
    assert!(!html.contains("<style"), "inline <style>");
    assert!(!html.contains("style="), "style attribute");
    let on_attr = regex::Regex::new(r"\son[a-z]+\s*=").unwrap();
    assert!(!on_attr.is_match(&html), "inline event handler");
    assert!(!html.contains("javascript:"));
    // The page never parses hub data as HTML. The one innerHTML is highlight.js's own output,
    // set on a code element from text the page gave it (code blocks).
    let js = &responses[1].1.body;
    assert_eq!(js.matches("innerHTML").count(), 1, "app.js uses innerHTML");
    assert!(
        js.contains("code.innerHTML = window.hljs.highlight(text, { language: name, ignoreIllegals: true }).value;"),
        "the one innerHTML is not hljs's output"
    );
    for bad in ["outerHTML", "insertAdjacentHTML", "document.write", "eval("] {
        assert!(!js.contains(bad), "app.js uses {bad}");
    }
}

// ---------------------------------------------------------------------------------------------
// 6. Live updates

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_pushes_an_item_added_by_mc_within_two_seconds() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    assert_eq!(st.status, 200);
    let first = st.state_where(Duration::from_secs(2), |_| true).await;
    assert!(state_queue_ids(&first).is_empty());

    // Another process, the real `mc`, writes while the hub holds the store.
    let dir = hub.dir.clone();
    let id = tokio::task::spawn_blocking(move || {
        let body = add_body("review", "FF-9 Review the gateway").to_string();
        let (code, out, _) = mc_bin_in(&dir, &["item", "add"], &body);
        assert_eq!(code, 0, "{out}");
        out["item"]["id"].as_str().unwrap().to_string()
    })
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let v = st
        .state_where(Duration::from_secs(2), |v| state_queue_ids(v).contains(&id))
        .await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(v["queue"][0]["title"], json!("FF-9 Review the gateway"));
    assert_eq!(v["header"]["open"], json!(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_sends_heartbeats_and_ends_when_the_session_is_revoked() {
    let (tmp, dir) = fresh();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            heartbeat: Duration::from_millis(200),
            ..Opts::default()
        },
    )
    .await;
    let (token, sid) = hub.pair().await;
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    st.state_where(Duration::from_secs(2), |_| true).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let frame = st.next_frame(deadline).await.expect("a heartbeat");
    assert!(frame.starts_with(':'), "{frame:?}");

    let (code, out) = mc(&hub.dir, &["auth", "revoke", &sid]);
    assert_eq!(code, 0, "{out}");
    assert!(
        st.ends_within(Duration::from_secs(2)).await,
        "stream still open"
    );
}

// ---------------------------------------------------------------------------------------------
// 7. /state content

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_has_the_queue_filters_deferred_closed_and_counts() {
    let (tmp, dir) = fresh();
    let now = Timestamp::now();
    let ago = |d: time::Duration| now.minus(d).to_string();
    {
        let mut store = Store::open(&dir).unwrap();
        store
            .write(|tx, _| {
                let put = |id: &str, kind, state, rank, at: &str| {
                    let it = item(id, kind, state, rank, at);
                    it.insert(tx).map_err(mc::Error::from)?;
                    Ok::<_, mc::Error>(it)
                };
                let h1 = time::Duration::hours(1);
                put("R-2", Kind::Review, State::Open, 2, &ago(h1))?;
                put("Q-1", Kind::Question, State::Open, 1, &ago(h1))?;
                put("D-3", Kind::Do, State::Doing, 3, &ago(h1))?;
                put("Q-4", Kind::Question, State::Open, 4, &ago(h1))?;
                put("D-5", Kind::Do, State::Deferred, 5, &ago(h1))?;
                put(
                    "Q-6",
                    Kind::Question,
                    State::Decided,
                    6,
                    &ago(time::Duration::days(2)),
                )?;
                put(
                    "R-7",
                    Kind::Review,
                    State::Done,
                    7,
                    &ago(time::Duration::days(6)),
                )?;
                put(
                    "D-8",
                    Kind::Do,
                    State::Done,
                    8,
                    &ago(time::Duration::days(8)),
                )?;
                put(
                    "R-9",
                    Kind::Review,
                    State::Withdrawn,
                    9,
                    &ago(time::Duration::hours(3)),
                )?;
                Ok(())
            })
            .unwrap();
        // One urgent item.
        let mut it = mc::store::item(store.conn(), "Q-1").unwrap().unwrap();
        it.urgency.level = mc::model::UrgencyLevel::Now;
        store.write(|tx, _| Ok(it.save(tx)?)).unwrap();
    }
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    // The status poller's first report (the fake command fails: down, not known), so the
    // stream's body below is the same as this one.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while hub.get("/state", Some(&token)).await.json()["agent"].is_null() {
        assert!(std::time::Instant::now() < deadline, "no status report");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let r = hub.get("/state", Some(&token)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.header("content-type"), Some("application/json"));
    let v = r.json();

    assert_eq!(
        state_queue_ids(&v),
        ["Q-1", "R-2", "D-3", "Q-4"],
        "rank order"
    );
    let kinds: Vec<&str> = v["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["question", "review", "do", "question"]);
    assert_eq!(v["queue"][2]["state"], json!("doing"));
    assert_eq!(ids(&v, "deferred"), ["D-5"]);
    assert!(v["deferred"][0]["deferUntil"].is_string());
    assert_eq!(
        ids(&v, "recentlyClosed"),
        ["R-9", "R-7"],
        "newest first, 7 days; a decided question is in waiting"
    );
    assert_eq!(ids(&v, "waiting"), ["Q-6"], "decided: waiting on the agent");
    assert_eq!(
        v["waiting"][0]["decision"]["text"],
        json!("Delete it today.")
    );
    assert_eq!(v["recentlyClosed"][1]["receipt"], json!("merged"));
    assert_eq!(
        v["header"],
        json!({"open": 4, "urgent": 1, "questions": 2, "reviews": 1, "todo": 1, "doing": 1, "unknown": 0})
    );
    assert_eq!(v["agent"]["state"], json!("down"));
    assert_eq!(v["agent"]["known"], json!(false));
    assert_eq!(
        v["channel"],
        json!({"state": "off", "adapter": false, "pingId": null})
    );
    assert_eq!((&v["stuck"], &v["events"]), (&json!([]), &json!([])));
    assert_eq!(v["threads"], json!([]));
    // Every queue item carries what the card shows.
    let q1 = &v["queue"][0];
    for k in [
        "id",
        "title",
        "why",
        "urgency",
        "links",
        "verifiedAt",
        "ask",
        "recommendation",
        "options",
    ] {
        assert!(!q1[k].is_null(), "{k} missing in {q1}");
    }

    // The stream carries the same body (once the poller has published the status report).
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    // Each body has its own seq (the order of bodies); the rest is the same.
    let bare = |v: &Value| {
        let mut v = v.clone();
        assert!(v["seq"].is_u64(), "no seq: {v}");
        v.as_object_mut().unwrap().remove("seq");
        v
    };
    let want = bare(&v);
    let s = st
        .state_where(Duration::from_secs(3), |s| bare(s) == want)
        .await;
    assert_eq!(bare(&s), want);
}

// ---------------------------------------------------------------------------------------------
// 8. mc auth

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_list_shows_sessions_without_hashes_and_revoke_is_immediate() {
    let hub = start().await;
    let (token, sid) = hub.pair().await;
    let (token2, _) = hub.pair().await;
    let (code, out) = mc(&hub.dir, &["auth", "list"]);
    assert_eq!(code, 0, "{out}");
    let sessions = out["sessions"].as_array().unwrap();
    // The two browsers; the adapter has no session.
    assert_eq!(sessions.len(), 2);
    let s = sessions.iter().find(|s| s["id"] == json!(sid)).unwrap();
    assert_eq!(s["client"], json!("mac"));
    assert_eq!(s["label"], json!("test browser"));
    assert!(s["createdAt"].is_string());
    assert!(s["lastSeenAt"].is_string());
    assert!(s["revokedAt"].is_null());
    let text = out.to_string();
    assert!(!text.contains("hash"), "{text}");
    assert!(!text.contains(&token) && !text.contains(&auth::sha256_hex(&token)));

    assert_eq!(hub.get("/state", Some(&token)).await.status, 200);
    let (code, out) = mc(&hub.dir, &["auth", "revoke", &sid]);
    assert_eq!(code, 0, "{out}");
    assert!(out["session"]["revokedAt"].is_string());
    assert_eq!(hub.get("/state", Some(&token)).await.status, 401);
    assert_eq!(
        hub.get("/state", Some(&token2)).await.status,
        200,
        "other session unaffected"
    );
    let (_, out) = mc(&hub.dir, &["auth", "list"]);
    let s = out["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(sid))
        .unwrap()
        .clone();
    assert!(s["revokedAt"].is_string());

    let (code, out) = mc(&hub.dir, &["auth", "revoke", "s-nope"]);
    assert_eq!(code, 2, "{out}");
}

// ---------------------------------------------------------------------------------------------
// 9. mc open --print, and mc serve listens on 127.0.0.1 only

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mc_open_print_gives_a_working_pair_url() {
    let hub = start().await;
    let (code, out) = mc_with_port(&hub.dir, hub.port, &["open", "--print"]);
    assert_eq!(code, 0, "{out}");
    let url = out["url"].as_str().unwrap();
    let prefix = format!("http://127.0.0.1:{}/#pair=", hub.port);
    let pair_code = url.strip_prefix(&prefix).unwrap_or_else(|| panic!("{url}"));
    assert_eq!(pair_code.len(), 32);
    assert!(out["expiresAt"].is_string());
    assert_eq!(hub.post_pair(pair_code).await.status, 200);
    // --port wins over MC_PORT.
    let (_, out) = mc_with_port(&hub.dir, hub.port, &["open", "--print", "--port", "9999"]);
    assert!(
        out["url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:9999/#pair=")
    );
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// This machine's address on its default route, if it has one.
fn non_loopback_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

#[test]
fn mc_serve_listens_on_loopback_only() {
    use std::io::BufRead;
    assert_eq!(hub::bind_addr(8740).to_string(), "127.0.0.1:8740");
    let (_tmp, dir) = fresh();
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mc"))
        .env("MC_CONFIG", "none")
        .arg("serve")
        .env("MC_STATE_DIR", &dir)
        .env("MC_PORT", port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let result = std::panic::catch_unwind(|| {
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["listening"], json!(format!("127.0.0.1:{port}")));
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        if let Some(ip) = non_loopback_ip() {
            let r = std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::new(ip, port),
                Duration::from_secs(1),
            );
            assert!(r.is_err(), "reachable on {ip}");
        }
        assert!(std::net::TcpStream::connect(("::1", port)).is_err());
    });
    let _ = child.kill();
    let _ = child.wait();
    result.unwrap();

    // No store, no hub.
    let (_tmp2, missing) = tmp_state();
    let (code, out) = mc_with_port(&missing, free_port(), &["serve"]);
    assert_eq!(code, 1);
    assert!(out["error"].as_str().unwrap().contains("no store"), "{out}");
}

// ---------------------------------------------------------------------------------------------
// 10. The deferral timer

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferral_timer_releases_a_due_item_and_the_stream_pushes_it() {
    let (tmp, dir) = fresh();
    let id = add(&dir, &add_body("do", "FF-3 Call the bank"));
    {
        let mut store = Store::open(&dir).unwrap();
        let mut it = mc::store::item(store.conn(), &id).unwrap().unwrap();
        it.state = State::Deferred;
        it.defer_until = Some(Timestamp::now().plus(time::Duration::minutes(10)));
        store.write(|tx, _| Ok(it.save(tx)?)).unwrap();
    }
    let hub = start_with(
        tmp,
        dir,
        Opts {
            poll: Duration::from_millis(100),
            deferral: Duration::from_millis(200),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    let first = st.state_where(Duration::from_secs(2), |_| true).await;
    assert_eq!(ids(&first, "deferred"), std::slice::from_ref(&id));
    assert!(state_queue_ids(&first).is_empty());

    // Nobody writes; only the timer can release it.
    hub.advance(Duration::from_secs(11 * 60));
    let v = st
        .state_where(Duration::from_secs(3), |v| {
            state_queue_ids(v) == [id.clone()]
        })
        .await;
    assert!(ids(&v, "deferred").is_empty());
    assert_eq!(v["queue"][0]["state"], json!("open"));
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// Review 2: revocation ends the live stream within a poll interval, not a heartbeat

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_ends_the_stream_promptly_and_sends_nothing_more() {
    let hub = start().await; // heartbeat 15 s
    let (token, sid) = hub.pair().await;
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    // After the status poller's first result: its view, published while `mc auth revoke` runs
    // but before the revoke commits, is rightly sent, and would read as one sent after it.
    st.state_where(Duration::from_secs(5), |v| v["agent"].is_object())
        .await;
    assert_eq!(mc(&hub.dir, &["auth", "revoke", &sid]).0, 0);
    // Timed from the revoke's return, when it has committed: launching `mc` itself can take
    // a few tenths of a second on a busy machine, and that is not the hub's to answer for.
    let t = std::time::Instant::now();
    // A change right after the revoke must not reach the revoked stream.
    let mut store = hub.store();
    store
        .write(|tx, now| {
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(99))?;
            let _ = now;
            Ok(())
        })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut after = Vec::new();
    while let Some(f) = st.next_frame(deadline).await {
        after.push(f);
    }
    assert!(st.ended, "stream still open");
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(
        after.iter().all(|f| !f.starts_with("event: state")),
        "{after:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Review 2: resource limits

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bodies_are_limited_in_size_and_time_and_bad_bearers_fail_fast() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tmp, dir) = fresh();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            body_timeout: Duration::from_millis(300),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    let big = |n: usize| json!({ "pad": "x".repeat(n) }).to_string();
    for (path, n, want) in [
        ("/events", 70 * 1024, 413),
        ("/events", 40 * 1024, 400), // within the limit; just not an event
        ("/presence", 20 * 1024, 413),
        ("/pair", 20 * 1024, 413),
    ] {
        let r = Req::new("POST", path, &hub.host())
            .header("Origin", &hub.origin())
            .header("Content-Type", "application/json")
            .token(&token)
            .body(&big(n));
        let (status, _) = status_of(hub.port, r).await;
        assert_eq!(status, want, "{path} with {n} bytes");
    }
    // A body that never arrives: 408 at the deadline.
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", hub.port))
        .await
        .unwrap();
    let head = format!(
        "POST /pair HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nContent-Type: application/json\r\n\
         Content-Length: 100\r\nConnection: close\r\n\r\n{{",
        hub.host(),
        hub.origin()
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), sock.read_to_end(&mut out))
        .await
        .expect("answered in time")
        .unwrap();
    assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 408"));
    assert!(t.elapsed() < Duration::from_secs(2));
    // Malformed bearer values: 401, whatever their shape.
    for bad in [
        "x".to_string(),
        token.to_uppercase(),
        format!("{token}0"),
        token[..63].to_string(),
        format!("{} ", &token[..63]),
    ] {
        let r = hub.get("/state", Some(&bad)).await;
        assert_eq!(r.status, 401, "{bad:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_beyond_the_cap_wait_for_a_free_slot() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tmp, dir) = fresh();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            max_connections: 3,
            ..Opts::default()
        },
    )
    .await;
    // Make sure the hub is up, on a connection that then closes and frees its slot.
    assert_eq!(hub.get("/", None).await.status, 200);
    hub.reach(Loop::Closed, 1).await;
    let mut idle = Vec::new();
    for _ in 0..3 {
        let s = tokio::net::TcpStream::connect(("127.0.0.1", hub.port))
            .await
            .unwrap();
        idle.push(s);
    }
    hub.reach(Loop::Served, 4).await;
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", hub.port))
        .await
        .unwrap();
    let req = format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        hub.host()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    // Accepted, and waiting for a slot: not served, and nothing written back.
    hub.reach(Loop::Accepted, 5).await;
    assert_eq!(
        hub.passes(Loop::Served),
        4,
        "the 4th connection was served while 3 were open"
    );
    let mut buf = [0u8; 64];
    assert!(
        matches!(s.try_read(&mut buf), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "the 4th connection got an answer while 3 were open"
    );
    idle.pop();
    let n = tokio::time::timeout(PATIENT, s.read(&mut buf))
        .await
        .expect("served once a slot is free")
        .unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
}

// ---------------------------------------------------------------------------------------------
// Review 2: a pairing code is judged at the time the redemption runs

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_that_expires_while_waiting_for_the_write_lock_is_refused() {
    // The status loop writes once, at its first pass, then not for an hour: the only write
    // begun while the lock is held is the redemption's.
    let (tmp, dir) = fresh();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            status_interval: Duration::from_secs(3600),
            ..Opts::default()
        },
    )
    .await;
    hub.reach(Loop::Status, 1).await;
    let code = hub.code();
    // Another process holds the write lock.
    let blocker = rusqlite::Connection::open(hub.dir.join("mc.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let port = hub.port;
    let writes = hub.passes(Loop::Writes);
    let pending = {
        let host = hub.host();
        let origin = hub.origin();
        let body = json!({ "code": code }).to_string();
        tokio::spawn(async move {
            send(
                port,
                Req::new("POST", "/pair", &host)
                    .header("Origin", &origin)
                    .header("Content-Type", "application/json")
                    .body(&body),
            )
            .await
        })
    };
    hub.reach(Loop::Writes, writes + 1).await;
    // While it waits, the code's minute passes.
    hub.advance(Duration::from_secs(61));
    blocker.execute_batch("COMMIT").unwrap();
    let r = pending.await.unwrap();
    assert_eq!(r.status, 401, "{}", r.body);
}

// ---------------------------------------------------------------------------------------------
// Codex verify 2: stream revocation, and the referrer policy

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_while_the_stream_request_arrives_gets_no_snapshot() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let hub = start().await;
    let (token, sid) = hub.pair().await;
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", hub.port))
        .await
        .unwrap();
    let head = format!(
        "POST /stream HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n",
        hub.host(),
        hub.origin(),
    );
    let admitted = hub.passes(Loop::Admitted);
    sock.write_all(head.as_bytes()).await.unwrap();
    // The guard has let it in; the session is revoked; then the body arrives.
    hub.reach(Loop::Admitted, admitted + 1).await;
    assert_eq!(mc(&hub.dir, &["auth", "revoke", &sid]).0, 0);
    sock.write_all(b"{}").await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut out))
        .await
        .expect("an answer")
        .unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 401"), "{text}");
    assert!(!text.contains("event: state"), "{text}");
}

/// Items `D-from` to `D-(from+n-1)`, ranked by number, written straight into the store: `mc
/// item add`'s checks and secret scan cost about 40 ms an item in a debug build. Each is as
/// large as an item may be in one place: ten links of about 1950 characters (the limit is
/// 2000), so a few items make a large snapshot.
fn seed_items(dir: &std::path::Path, n: usize, from: usize) {
    let mut store = Store::open(dir).unwrap();
    store
        .write(|tx, _| {
            for i in from..from + n {
                let mut it = item(
                    &format!("D-{i}"),
                    Kind::Do,
                    State::Open,
                    i as i64,
                    "2026-12-01T10:00:00Z",
                );
                it.title = format!("Filler item {i} to make the queue long");
                it.links = (0..10)
                    .map(|k| mc::model::Link {
                        label: format!("Link {k}"),
                        url: format!(
                            "https://github.com/acme/app/pull/{i}?page={}",
                            "x".repeat(1900)
                        ),
                    })
                    .collect();
                it.insert(tx)?;
            }
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(from + n - 1))?;
            Ok(())
        })
        .unwrap();
}

/// The `/state` snapshot is at least this large (bytes): what 300 items made with `mc item
/// add` gave (measured once), which filled the buffers. Nine items of [`seed_items`] give a
/// little more.
const BIG_SNAPSHOT: usize = 161_937;

/// A reader that stops reading lets the stream's queue fill. The stream is then cut, rather
/// than waiting for room, so its session checks never stop. (Were it waiting, this stream would
/// stay open: the session is live and heartbeats keep coming.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_whose_reader_stops_is_cut_instead_of_waiting() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tmp, dir) = fresh();
    seed_items(&dir, 9, 1);
    let hub = start_with(
        tmp,
        dir,
        Opts {
            poll: Duration::from_millis(10),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    let size = hub.get("/state", Some(&token)).await.body.len();
    assert!(size >= BIG_SNAPSHOT, "a snapshot of {size} bytes");
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(2048).unwrap();
    let mut sock = socket
        .connect(([127, 0, 0, 1], hub.port).into())
        .await
        .unwrap();
    sock.write_all(&stream_req(&hub, &token).bytes())
        .await
        .unwrap();
    // Many large snapshots, none read.
    // Each seen by a poll of its own.
    for i in 0..60 {
        seed_items(&hub.dir, 1, 10 + i);
        hub.after_passes(Loop::Poll, 2).await;
    }
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), sock.read_to_end(&mut raw))
        .await
        .expect("the stream was cut and ended")
        .unwrap();
    assert!(raw.starts_with(b"HTTP/1.1 200"));
    // It was cut, not revoked: the session still works.
    assert_eq!(hub.get("/state", Some(&token)).await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_and_its_requests_use_the_same_origin_referrer_policy() {
    let hub = start().await;
    let shell = hub.get("/", None).await;
    assert_eq!(shell.header("referrer-policy"), Some("same-origin"));
    assert!(
        shell
            .body
            .contains(r#"<meta name="referrer" content="same-origin">"#),
        "{}",
        shell.body
    );
    assert!(!shell.body.contains("no-referrer"));
    let js = hub.get("/app.js", None).await.body;
    let fetches = js.matches("fetch(").count();
    assert!(fetches >= 3, "{fetches}");
    assert_eq!(
        js.matches("referrerPolicy: 'same-origin'").count(),
        fetches,
        "every hub fetch sets referrerPolicy"
    );
    // The guard stays strict: an Origin of "null" is refused.
    let (token, _) = hub.pair().await;
    let r = Req::new("POST", "/stream", &hub.host())
        .header("Origin", "null")
        .header("Content-Type", "application/json")
        .token(&token)
        .body("{}");
    assert_eq!(status_of(hub.port, r).await.0, 403);
}
