//! What the page may ask the hub for through the `mc://` scheme: exactly the requests the page
//! makes, nothing else. The socket also serves the adapter (`/adapter*`, the agent's channel)
//! and `/healthz`, which a page must never reach; and the live stream goes over IPC, never
//! through the scheme.

/// The page's own files, by exact path: `/` and the hub's shell files (src/hub/page.rs PATHS;
/// a test keeps the two the same).
const FILES: &[&str] = &[
    "/",
    "/app.js",
    "/app.css",
    "/hl.js",
    "/fonts/InterVariable.woff2",
    "/theme.css",
    "/manifest.webmanifest",
    // The avatar (also the favicon), the empty-screen picture and the manifest's icons.
    "/img/avatar",
    "/img/empty",
    "/img/icon-192.png",
    "/img/icon-512.png",
    "/img/icon-maskable-512.png",
];

/// Letters, digits and dashes (an item id).
fn word(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A shared doc's name, by the hub's rule (`validate::is_doc_name`): `[A-Za-z0-9._-]+.md`, at
/// most 128 characters, no leading dot, no `..`.
fn doc_name(s: &str) -> bool {
    s.len() > 3
        && s.len() <= 128
        && s.ends_with(".md")
        && !s.starts_with('.')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A doc's copied image, as the hub names them (`docs::is_image_file`):
/// `<16 lowercase hex>-<1-6 digits>.<ext>`.
fn doc_image(s: &str) -> bool {
    let Some((stamp, copy)) = s.split_once('-') else {
        return false;
    };
    stamp.len() == 16
        && stamp
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && copy.split_once('.').is_some_and(|(n, ext)| {
            !n.is_empty()
                && n.len() <= 6
                && n.bytes().all(|b| b.is_ascii_digit())
                && ["png", "jpg", "jpeg", "gif", "webp"].contains(&ext)
        })
}

/// The docs routes: `/docs`, `/docs/<name>`, `/docs/<name>/img/<file>`.
fn docs_path(path: &str) -> bool {
    if path == "/docs" {
        return true;
    }
    let Some(rest) = path.strip_prefix("/docs/") else {
        return false;
    };
    match rest.split_once("/img/") {
        Some((name, file)) => doc_name(name) && doc_image(file),
        None => doc_name(rest),
    }
}

/// A message's picture, as the hub names them (`uploads::is_name`): `/uploads/<32 lowercase
/// hex>.<png|jpg|gif|webp>`.
fn upload_path(path: &str) -> bool {
    let Some((stem, ext)) = path
        .strip_prefix("/uploads/")
        .and_then(|n| n.split_once('.'))
    else {
        return false;
    };
    stem.len() == 32
        && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && ["png", "jpg", "gif", "webp"].contains(&ext)
}

/// A thread's query: `before=<message id>` and `limit=<n>`, each at most once, in any order.
fn thread_query(q: &str) -> bool {
    let mut before = false;
    let mut limit = false;
    for kv in q.split('&') {
        match kv.split_once('=') {
            Some(("before", v)) if !before => {
                before = true;
                if v.is_empty()
                    || v.len() > 128
                    || !v
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._:%".contains(&b))
                {
                    return false;
                }
            }
            Some(("limit", v)) if !limit => {
                limit = true;
                if v.is_empty() || v.len() > 4 || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// The request may go to the local hub: `host` is `localhost`, and (`method`, `path?query`) is
/// one the page makes.
pub fn allowed(method: &str, host: Option<&str>, path_and_query: &str) -> bool {
    host == Some("localhost") && page_request(method, path_and_query, &|p| FILES.contains(&p))
}

/// The request may go to a remote hub (slice 16): the page's API routes by the same shapes as
/// for the local hub, and its static files by the shape of the path ([`static_shape`]) instead
/// of [`FILES`], since a remote hub may run another version. The adapter's routes, `/healthz`,
/// pairing and the stream are never forwarded. Which hub it goes to is the app's to decide (the
/// webview's hub), never the request's.
pub fn allowed_remote(method: &str, path_and_query: &str) -> bool {
    page_request(method, path_and_query, &static_shape)
}

/// The paths a page may never reach, on any hub: the adapter's routes, the socket's health
/// check, pairing (the app pairs, not the page) and the stream (it goes over IPC).
fn never(path: &str) -> bool {
    let first = path[1..].split('/').next().unwrap_or("");
    matches!(first, "adapter" | "healthz" | "pair" | "stream")
}

/// A static file's path by its shape: `/`, or 1 to 4 parts of letters, digits, `.`, `_` and
/// `-` (1 to 100 each), none starting with a dot (so no `..`), and none of [`never`].
fn static_shape(path: &str) -> bool {
    if path == "/" {
        return true;
    }
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    (1..=4).contains(&parts.len())
        && parts.iter().all(|p| {
            (1..=100).contains(&p.len())
                && !p.starts_with('.')
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
        && !never(path)
}

/// (`method`, `path?query`) is one the page makes, with `file` deciding the static files.
fn page_request(method: &str, path_and_query: &str, file: &dyn Fn(&str) -> bool) -> bool {
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    if !path.starts_with('/') || never(path) {
        return false;
    }
    match method {
        "GET" => {
            if query.is_none()
                && (file(path) || path == "/state" || docs_path(path) || upload_path(path))
            {
                return true;
            }
            let thread = path == "/general" || path.strip_prefix("/items/").is_some_and(word);
            thread && query.is_none_or(thread_query)
        }
        // `/uploads`: one picture the user attached; the hub checks and names it.
        "POST" => {
            query.is_none() && (path == "/events" || path == "/presence" || path == "/uploads")
        }
        _ => false,
    }
}

/// Printable ASCII only, no backslash, 1 to 2048 characters: it goes to `open` as one argument,
/// never through a shell.
fn plain(url: &str) -> bool {
    !url.is_empty()
        && url.len() <= 2048
        && !url.contains('\\')
        && url.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// The host of an `https://` URL in any case, if the authority is a plain ASCII host (letters,
/// digits, dots and dashes, no empty label), optionally with a port, and no user name.
fn https_host(url: &str) -> Option<&str> {
    // ASCII only (checked first), so byte slicing is safe.
    if url.len() < 8 || !url[..8].eq_ignore_ascii_case("https://") {
        return None;
    }
    let after = &url[8..];
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..end];
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            let ok = (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit());
            if !ok {
                return None;
            }
            h
        }
        None => authority,
    };
    let ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !host.split('.').any(str::is_empty);
    ok.then_some(host)
}

fn codex(url: &str) -> bool {
    url.strip_prefix("codex://").is_some_and(|r| !r.is_empty())
}

/// An item's labelled link, by the page's rule (`safeHref`): `https://` to a host on the
/// settings' `link_hosts` (or a subdomain of one), with no port, or a `codex://` URL. A label
/// could hide where a link goes, so only these hosts. The hub and the page take the same list
/// from the same file.
pub fn link_allowed(url: &str) -> bool {
    link_allowed_in(url, &crate::settings::get().0.link_hosts)
}

fn link_allowed_in(url: &str, hosts: &[String]) -> bool {
    if !plain(url) {
        return false;
    }
    if let Some(host) = https_host(url) {
        let host = host.to_ascii_lowercase();
        let authority_has_port = url[8..]
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|a| a.contains(':'));
        return !authority_has_port
            && hosts
                .iter()
                .any(|h| host == *h || host.ends_with(&format!(".{h}")));
    }
    codex(url)
}

/// A link from a remote hub's page (slice 16), item or message alike: `https://` to a host on
/// that hub's own list (or a subdomain of one), with no port. Nothing else: no `codex://` (the
/// thread is on the other Mac), no other host.
pub fn remote_link_allowed(url: &str, hosts: &[String]) -> bool {
    https_host(url).is_some() && link_allowed_in(url, hosts)
}

/// A link in a message, by the page's rule (`messageLinks`): `https://` with a plain ASCII host
/// and no user name, any host (the message shows the whole URL, so nothing hides where it
/// goes), or `codex://`. `http://` and everything else are refused.
pub fn message_link_allowed(url: &str) -> bool {
    plain(url) && (https_host(url).is_some() || codex(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<String> {
        crate::settings::DEFAULT_LINK_HOSTS
            .iter()
            .map(|h| h.to_string())
            .collect()
    }

    #[test]
    fn item_links_keep_the_allowlist() {
        let link_allowed = |u: &str| link_allowed_in(u, &defaults());
        for u in [
            "https://github.com/acme/app/pull/3",
            "HTTPS://GitHub.COM",
            "https://docs.google.com/a?x=1#y",
            "https://linear.app/ff/issue/FF-1",
            "codex://threads/abc-123",
        ] {
            assert!(link_allowed(u), "{u}");
        }
        for u in [
            "https://example.com/",
            "https://github.com.evil.example/",
            "https://evilgithub.com/",
            "https://github.com:8443/x",
            "https://user@github.com/",
            "https://github..com/",
        ] {
            assert!(!link_allowed(u), "{u}");
        }
    }

    #[test]
    fn item_links_go_to_the_configured_hosts() {
        let hosts = vec!["example.org".to_string()];
        assert!(link_allowed_in("https://docs.example.org/a", &hosts));
        assert!(link_allowed_in("https://example.org", &hosts));
        assert!(!link_allowed_in("https://github.com/acme/app", &hosts));
        assert!(!link_allowed_in("https://example.org.evil.test/", &hosts));
        assert!(!link_allowed_in("https://github.com/acme/app", &[]));
        assert!(link_allowed_in("codex://threads/abc", &[]));
    }

    #[test]
    fn message_links_take_any_plain_https_host_or_codex() {
        for u in [
            "https://github.com/acme/app/pull/3",
            "HTTPS://Example.COM",
            "https://a.b-c.d?x=1#y",
            "https://localhost:8443/x",
            "https://example.com/a(b)c",
            "codex://threads/abc-123",
        ] {
            assert!(message_link_allowed(u), "{u}");
        }
        for u in [
            "https://github.com@evil.example",
            "https://user:pw@host/",
            "https://exam_ple.com/",
            "https://example..com/",
            "https://.example.com/",
            "https://example.com:/",
            "https://example.com:123456/",
            "https://example.com:8a/",
            "http://example.com",
            "https://ex\u{e4}mple.com/",
            "https://xn--exmple-cua.com/\u{e4}",
            "ftp://example.com",
        ] {
            assert!(!message_link_allowed(u), "{u}");
        }
    }

    #[test]
    fn links_follow_the_pages_rule() {
        for u in [
            "https://github.com/acme/app/pull/3",
            "HTTPS://GitHub.COM",
            "https://github.com?x=1#y",
            "codex://threads/abc-123",
        ] {
            assert!(link_allowed(u), "{u}");
        }
        for u in [
            "",
            "http://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "https://user:pw@host/",
            "https://exa mple.com",
            "https://example.com/a b",
            "https://example.com/\n",
            "-a https://x",
            "https://example.com/a\\b",
            "codex://a\\b",
            "codex://",
            "Codex://x",
            "/docs/x.md",
            "mc://localhost/state",
            &format!("https://e.com/{}", "a".repeat(2048)),
        ] {
            assert!(!link_allowed(u), "{u:?}");
            assert!(!message_link_allowed(u), "{u:?}");
        }
    }

    fn ok(method: &str, path: &str) -> bool {
        allowed(method, Some("localhost"), path)
    }

    #[test]
    fn the_page_requests_are_allowed() {
        for p in FILES {
            assert!(ok("GET", p), "{p}");
        }
        assert!(ok("GET", "/img/avatar"));
        assert!(ok("GET", "/state"));
        assert!(ok("GET", "/general"));
        assert!(ok("GET", "/general?before=m-12&limit=200"));
        assert!(ok("GET", "/items/Q-2"));
        assert!(ok("GET", "/items/Q-2?before=2026-12-04T06%3A00%3A00.000Z"));
        assert!(ok("GET", "/items/D-1?limit=200&before=m-3"));
        assert!(ok("POST", "/events"));
        assert!(ok("POST", "/presence"));
        assert!(ok("POST", "/uploads"));
    }

    #[test]
    fn everything_else_is_refused() {
        for (m, p) in [
            ("GET", "/adapter?session=ada"),
            ("GET", "/adapter"),
            ("POST", "/adapter/ack"),
            ("POST", "/adapter/heartbeat"),
            ("GET", "/healthz"),
            ("POST", "/stream"),
            ("GET", "/stream"),
            ("GET", "/pair"),
            ("POST", "/pair"),
            ("POST", "/docs/x.md"),
            ("GET", "/state?x=1"),
            ("GET", "/app.js?v=2"),
            ("POST", "/events?x=1"),
            ("POST", "/uploads?x=1"),
            ("GET", "/uploads"),
            ("PUT", "/uploads"),
            ("POST", "/uploads/"),
            ("GET", "/events"),
            ("POST", "/state"),
            ("PUT", "/events"),
            ("DELETE", "/items/Q-2"),
            ("GET", "/items/"),
            ("GET", "/items/Q-2/x"),
            ("GET", "/items/../adapter"),
            ("GET", "/items/Q-2?session=ada"),
            ("GET", "/items/Q-2?limit=1&limit=2"),
            ("GET", "/items/Q-2?limit=abc"),
            ("GET", "/items/Q-2?before="),
            ("GET", "/general?before=a b"),
            ("GET", "/img/../state.png"),
            ("GET", "/img/x.svg"),
            ("GET", "/img/other.png"),
            ("GET", "/img/avatar?x=1"),
            ("GET", "/img/g-face-32.png"),
            ("GET", "/icon.svg"),
            ("GET", "//state"),
            ("GET", "/State"),
        ] {
            assert!(!ok(m, p), "{m} {p}");
        }
    }

    /// The `"/..."` paths in `src` that start with `prefix` and end with one of `exts`.
    fn paths_in(src: &str, prefix: &str, exts: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        for (i, _) in src.match_indices(prefix) {
            let p: String = src[i..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || "/._-".contains(*c))
                .collect();
            if exts.iter().any(|e| p.ends_with(e)) && !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }

    #[test]
    fn the_files_are_the_hubs_shell_and_every_one_the_page_uses_is_allowed() {
        // The hub's shell paths (src/hub/page.rs PATHS), in order: the files are `/` and those.
        let src = include_str!("../../src/hub/page.rs");
        let start = "pub const PATHS: &[&str] = &[";
        let i = src.find(start).expect(start) + start.len();
        let served: Vec<&str> = src[i..i + src[i..].find("];").unwrap()]
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with('"'))
            .map(|l| l.trim_end_matches(',').trim_matches('"'))
            .collect();
        assert!(served.len() >= 9, "{served:?}");
        assert_eq!(FILES[0], "/");
        assert_eq!(&FILES[1..], served.as_slice());
        // Every /img/ path the page names is one of them.
        let mut used = Vec::new();
        for src in [
            include_str!("../../page/index.html"),
            include_str!("../../page/app.js"),
            include_str!("../../page/app.css"),
        ] {
            used.extend(
                paths_in(src, "/img/", &[""])
                    .into_iter()
                    .filter(|p| p.len() > 5),
            );
        }
        assert!(used.iter().any(|p| p == "/img/avatar"), "{used:?}");
        assert!(used.iter().any(|p| p == "/img/empty"), "{used:?}");
        for p in &used {
            assert!(ok("GET", p), "{p} is not allowed");
        }
    }

    #[test]
    fn the_docs_routes_get_only() {
        for p in [
            "/docs",
            "/docs/plan.md",
            "/docs/release-notes_v2.md",
            "/docs/plan.md/img/0123456789abcdef-0.png",
            "/docs/plan.md/img/0123456789abcdef-12.jpeg",
            "/docs/plan.md/img/0123456789abcdef-3.webp",
        ] {
            assert!(ok("GET", p), "{p}");
            assert!(!ok("POST", p), "POST {p}");
            assert!(!ok("GET", &format!("{p}?x=1")), "{p}?x=1");
        }
        for p in [
            "/docs/",
            "/docs/plan",
            "/docs/.plan.md",
            "/docs/a..md",
            "/docs/a..b.md",
            "/docs/plan.md..md/img/0.png",
            "/docs/../state.md",
            "/docs/..%2fmc.db",
            "/docs/%2e%2e/x.md",
            "/docs/a/b.md",
            "/docs/plan.md/",
            "/docs/plan.md/img/",
            "/docs/plan.md/img/manifest.json",
            "/docs/plan.md/img/0.png",
            "/docs/plan.md/img/0123456789abcdef-manifest.json",
            "/docs/plan.md/img/0123456789ABCDEF-0.png",
            "/docs/plan.md/img/0123456789abcde-0.png",
            "/docs/plan.md/img/0123456789abcdef0-0.png",
            "/docs/plan.md/img/0123456789abcdef-0.svg",
            "/docs/plan.md/img/0123456789abcdef/0.png",
            "/docs/plan.md/img/a.png",
            "/docs/plan.md/img/0.svg",
            "/docs/plan.md/img/0.PNG",
            "/docs/plan.md/img/../0.png",
            "/docs/plan.md/img/0.png/x",
            "/docs/plan.md/x/0.png",
            "/docs/plan.md.img/0.png",
            "/docsx",
            "/docs/plan.md\\x",
        ] {
            assert!(!ok("GET", p), "{p}");
        }
    }

    #[test]
    fn the_pictures_route_get_only() {
        let hex = "0123456789abcdef0123456789abcdef";
        for ext in ["png", "jpg", "gif", "webp"] {
            let p = format!("/uploads/{hex}.{ext}");
            assert!(ok("GET", &p), "{p}");
            assert!(!ok("POST", &p), "POST {p}");
            assert!(!ok("HEAD", &p), "HEAD {p}");
            assert!(!ok("GET", &format!("{p}?x=1")), "{p}?x=1");
        }
        for p in [
            "/uploads",
            "/uploads/",
            "/uploads/0123456789abcdef0123456789abcdef",
            "/uploads/0123456789abcdef0123456789abcdef.",
            "/uploads/0123456789abcdef0123456789abcdef.jpeg",
            "/uploads/0123456789abcdef0123456789abcdef.svg",
            "/uploads/0123456789abcdef0123456789abcdef.PNG",
            "/uploads/0123456789abcdef0123456789abcdef.png.png",
            "/uploads/0123456789abcdef0123456789abcdef.png/x",
            "/uploads/0123456789ABCDEF0123456789abcdef.png",
            "/uploads/0123456789abcdef0123456789abcde.png",
            "/uploads/0123456789abcdef0123456789abcdef0.png",
            "/uploads/0123456789abcdef0123456789abcdeg.png",
            "/uploads/../mc.db",
            "/uploads/..%2fmc.db",
            "/uploads/%2e%2e/0123456789abcdef0123456789abcdef.png",
            "/uploads/x/0123456789abcdef0123456789abcdef.png",
            "/uploads/.up-0123456789abcdef",
            "/uploadsx/0123456789abcdef0123456789abcdef.png",
            "/uploads/0123456789abcdef0123456789abcdef.png\\x",
        ] {
            assert!(!ok("GET", p), "{p}");
        }
    }

    #[test]
    fn a_remote_hub_gets_the_api_by_its_shapes_and_files_by_shape() {
        for p in FILES {
            assert!(allowed_remote("GET", p), "{p}");
        }
        for (m, p) in [
            ("GET", "/state"),
            ("GET", "/general?before=m-12&limit=200"),
            ("GET", "/items/Q-2?limit=1"),
            ("POST", "/events"),
            ("POST", "/presence"),
            ("POST", "/uploads"),
            ("GET", "/docs/plan.md/img/0123456789abcdef-0.png"),
            ("GET", "/uploads/0123456789abcdef0123456789abcdef.png"),
            // Files a newer hub may serve, by shape.
            ("GET", "/app2.js"),
            ("GET", "/fonts/Other-1.2.woff2"),
            ("GET", "/vendor/x_y/z.js"),
            ("GET", "/img/new-picture"),
        ] {
            assert!(allowed_remote(m, p), "{m} {p}");
        }
        for (m, p) in [
            ("GET", "/adapter"),
            ("GET", "/adapter?session=ada"),
            ("GET", "/adapter/ack"),
            ("POST", "/adapter/ack"),
            ("POST", "/adapter/heartbeat"),
            ("GET", "/healthz"),
            ("GET", "/healthz/x"),
            ("GET", "/pair"),
            ("POST", "/pair"),
            ("GET", "/pair/phone-qr"),
            ("POST", "/stream"),
            ("GET", "/stream"),
            ("GET", "/app.js?v=2"),
            ("GET", "/../state"),
            ("GET", "/img/../adapter"),
            ("GET", "/.hidden"),
            ("GET", "//state"),
            ("GET", "/a/b/c/d/e"),
            ("GET", "/a b"),
            ("GET", "/a%2fb"),
            ("GET", "/a\\b"),
            ("GET", "relative"),
            ("GET", ""),
            ("POST", "/app.js"),
            ("PUT", "/events"),
            ("DELETE", "/items/Q-2"),
            ("HEAD", "/"),
        ] {
            assert!(!allowed_remote(m, p), "{m} {p}");
        }
        // The local hub keeps its fixed list.
        assert!(!ok("GET", "/app2.js"));
    }

    #[test]
    fn a_remote_hubs_links_go_only_to_its_own_hosts() {
        let hosts = vec!["github.com".to_string(), "example.org".to_string()];
        for u in [
            "https://github.com/acme/app/pull/3",
            "https://docs.example.org/a?x=1#y",
            "HTTPS://GitHub.COM",
        ] {
            assert!(remote_link_allowed(u, &hosts), "{u}");
        }
        for u in [
            "codex://threads/abc-123",
            "https://example.com/",
            "https://github.com:8443/x",
            "https://user@github.com/",
            "https://github.com.evil.example/",
            "http://github.com/",
            "/docs/x.md",
            "/Users/me/secret.txt",
            "file:///etc/passwd",
        ] {
            assert!(!remote_link_allowed(u, &hosts), "{u}");
        }
        assert!(!remote_link_allowed("https://github.com/", &[]));
    }

    #[test]
    fn only_host_localhost() {
        assert!(!allowed("GET", Some("evil.example"), "/state"));
        assert!(!allowed("GET", Some("localhost.evil"), "/state"));
        assert!(!allowed("GET", None, "/state"));
        assert!(!allowed("GET", Some("LOCALHOST"), "/state"));
    }
}
