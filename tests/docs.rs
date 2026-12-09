//! Shared docs (slice 3): `mc doc share`, `GET /docs`, `GET /docs/:name`, the renderer, and
//! `docs` in `/state`.
//!
//! The secrets below are fabricated to match a rule's shape. None is a real credential.

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::hub::*;
use common::*;
use mc::docs::{ALLOWED_TAGS, render};
use mc::model::{ClientKind, Kind, State};
use serde_json::{Value, json};

const GITHUB_PAT: &str = "ghp_R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";

/// Writes `text` to `<dir>/<name>` (outside the state folder) and returns the path.
fn source(dir: &Path, name: &str, text: &[u8]) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, text).unwrap();
    p
}

fn share(state: &Path, path: &Path, name: Option<&str>) -> (i32, Value) {
    let p = path.to_str().unwrap();
    match name {
        Some(n) => mc(state, &["doc", "share", p, "--name", n]),
        None => mc(state, &["doc", "share", p]),
    }
}

/// Every name in `docs/`, temp files included.
fn docs_files(state: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(state.join("docs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

// ---------------------------------------------------------------------------------------------
// mc doc share

#[test]
fn share_copies_the_file_and_prints_the_link() {
    let (tmp, state) = fresh();
    let text = "# Release plan\n\nShip on *Friday*.\n";
    let src = source(tmp.path(), "release-plan.md", text.as_bytes());
    let (code, out) = share(&state, &src, None);
    assert_eq!(code, 0, "{out}");
    let expires = out["expiresAt"].as_str().unwrap_or_default().to_string();
    assert!(expires.ends_with('Z'), "{out}");
    assert_eq!(
        out,
        json!({ "name": "release-plan.md", "link": "/docs/release-plan.md",
                "title": "Release plan", "replaced": false, "images": 0, "skipped": [],
                "expiresAt": expires })
    );
    let dest = state.join("docs/release-plan.md");
    assert_eq!(fs::read_to_string(&dest).unwrap(), text);
    assert_eq!(
        fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // The link is one an item may carry.
    assert_eq!(
        mc::validate::check_url(
            out["link"].as_str().unwrap(),
            &mc::config::default_link_hosts()
        ),
        Ok(())
    );
    let id = add(
        &state,
        &json!({ "kind": "do", "title": "Read the plan", "why": "it is shared",
                 "urgency": { "level": "whenever" },
                 "links": [{ "label": "Plan", "url": out["link"] }] }),
    );
    assert!(!id.is_empty());
    // No temp file is left behind.
    assert_eq!(docs_files(&state), ["release-plan.md"]);
}

#[test]
fn share_names_titles_and_replaces() {
    let (tmp, state) = fresh();
    // No level-1 heading: the title is the name. --name renames.
    let src = source(tmp.path(), "notes.md", b"## Only a subheading\n\ntext\n");
    let (code, out) = share(&state, &src, Some("Plan_v2-final.md"));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["name"], "Plan_v2-final.md");
    assert_eq!(out["link"], "/docs/Plan_v2-final.md");
    assert_eq!(out["title"], "Plan_v2-final.md");
    assert_eq!(out["replaced"], false);
    // The first # heading is the title, wherever it is, on one line.
    let src2 = source(
        tmp.path(),
        "v2.md",
        b"intro\n\n# The `new`   *plan*\n\n# Second\n",
    );
    let (code, out) = share(&state, &src2, Some("Plan_v2-final.md"));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["replaced"], true);
    assert_eq!(out["title"], "The new plan");
    assert_eq!(
        fs::read(state.join("docs/Plan_v2-final.md")).unwrap(),
        fs::read(&src2).unwrap()
    );
    assert_eq!(
        fs::metadata(state.join("docs/Plan_v2-final.md"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(docs_files(&state), ["Plan_v2-final.md"]);
}

#[test]
fn a_secret_refuses_the_share_and_is_never_echoed() {
    let (tmp, state) = fresh();
    let text = format!("# Setup\n\nStep one.\n\nThe CI step uses {GITHUB_PAT} for now.\n\nDone.\n");
    let src = source(tmp.path(), "setup.md", text.as_bytes());
    let (code, out, raw) = mc_in(&state, &["doc", "share", src.to_str().unwrap()], "");
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "path");
    let err = out["error"].as_str().unwrap();
    assert!(err.contains("rule github-pat"), "{err}");
    assert!(err.contains("line 5"), "{err}");
    assert!(
        !raw.contains(GITHUB_PAT) && !raw.contains("R7bX2mQ9"),
        "{raw}"
    );
    assert!(docs_files(&state).is_empty(), "nothing written");
    // A secret over several lines (a private key) names the line it starts on.
    let key = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA7bq9Xk2PzL4mQ8vR3tY6wN1cH5jF0gD2sA9eK7uI4oB3nM6lV8xZ1qW5rT2yE0pU9hG4fJ3kL7aS6dQ2wZ8xC5vB1nM4\n-----END RSA PRIVATE KEY-----";
    let text = format!("# Keys\n\n```\n{key}\n```\n");
    let src = source(tmp.path(), "keys.md", text.as_bytes());
    let (code, out, raw) = mc_in(&state, &["doc", "share", src.to_str().unwrap()], "");
    assert_eq!(code, 2, "{out}");
    let err = out["error"].as_str().unwrap();
    assert!(
        err.contains("rule private-key") && err.contains("line 4"),
        "{err}"
    );
    assert!(!raw.contains("MIIEowIBAAKCAQEA"), "{raw}");
    assert!(docs_files(&state).is_empty(), "nothing written");
    // Re-sharing over an existing doc with a secret leaves the old one as it was.
    let ok = source(tmp.path(), "setup2.md", b"# Fine\n");
    assert_eq!(share(&state, &ok, Some("setup.md")).0, 0);
    let (code, _) = share(&state, &src, Some("setup.md"));
    assert_eq!(code, 2);
    assert_eq!(
        fs::read_to_string(state.join("docs/setup.md")).unwrap(),
        "# Fine\n"
    );
    assert_eq!(docs_files(&state), ["setup.md"]);
}

#[test]
fn share_refuses_what_is_not_a_small_markdown_file() {
    let (tmp, state) = fresh();
    let refused = |path: &Path, name: Option<&str>, field: &str| {
        let (code, out) = share(&state, path, name);
        assert_eq!(code, 2, "{path:?} {name:?}: {out}");
        assert_eq!(out["field"], field, "{path:?} {name:?}: {out}");
    };
    // Not .md.
    refused(&source(tmp.path(), "notes.txt", b"# x\n"), None, "name");
    refused(
        &source(tmp.path(), "notes.txt", b"# x\n"),
        Some("notes.md"),
        "path",
    );
    refused(&source(tmp.path(), "NOTES.MD", b"# x\n"), None, "name");
    // Not a regular file.
    let d = tmp.path().join("folder.md");
    fs::create_dir(&d).unwrap();
    refused(&d, None, "path");
    refused(&tmp.path().join("missing.md"), None, "path");
    // Over 1 MiB; exactly 1 MiB is fine.
    let big = vec![b'a'; 1024 * 1024 + 1];
    refused(&source(tmp.path(), "big.md", &big), None, "path");
    let edge = vec![b'a'; 1024 * 1024];
    assert_eq!(
        share(&state, &source(tmp.path(), "edge.md", &edge), None).0,
        0
    );
    // Not UTF-8.
    refused(&source(tmp.path(), "latin1.md", b"caf\xe9\n"), None, "path");
    // Bad names.
    let ok = source(tmp.path(), "ok.md", b"# ok\n");
    for name in [
        "../x.md",
        "sub/x.md",
        ".hidden.md",
        "a..b.md",
        ".md",
        "x.MD",
        "x.md.txt",
        "x y.md",
        "x%2e.md",
        "x\\y.md",
        "/etc/x.md",
        "caf\u{e9}.md",
        &format!("{}.md", "a".repeat(126)),
    ] {
        refused(&ok, Some(name), "name");
    }
    assert_eq!(docs_files(&state), ["edge.md"]);
    // No store: exit 1, and no folder is made.
    let (tmp2, nostore) = tmp_state();
    let (code, out) = share(&nostore, &ok, None);
    assert_eq!(code, 1, "{out}");
    assert!(!nostore.exists());
    drop(tmp2);
}

/// The scan over ordinary write-ups full of hashes: commit SHAs, SHA-256 sums, UUIDs, build
/// ids. Whatever hits is reported, not hidden; the rules are not loosened.
#[test]
fn ordinary_write_ups_with_hashes_share() {
    let (tmp, state) = fresh();
    let writeups = [
        (
            "deploy-notes.md",
            "# Deploy notes\n\n\
             Deployed 5552a13 (merge d74461b, PR #3). Full SHA: \
             9554448a1f3c2e7b6d5f4a3e2c1b0a9f8e7d6c5b.\n\n\
             | Build | SHA-256 |\n|---|---|\n\
             | mc 0.1.0 | e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 |\n\n\
             Rolled back to `git checkout 4541737` once, then forward again.\n",
        ),
        (
            "incident.md",
            "# Incident 2026-12-03\n\n\
             Request id 7f9c2ba4-e88f-4a2d-9c7e-1b2d3e4f5a6b failed with 403.\n\
             Trace: 4bf92f3577b34da6a3ce929d0e0e4736, span 00f067aa0ba902b7.\n\
             Image digest sha256:a3ed95caeb02ffe68cdd9fd84406680ae93d633cb16422d00e8a7c22955b46d4.\n\
             The fix is in commit 6a80e4c5d2b1f0e9a8c7b6d5e4f3a2b1c0d9e8f7.\n",
        ),
        (
            "review.md",
            "# Review of the billing PR\n\n\
             - `abc123def4567890abc123def4567890abc12345` changes the retry loop.\n\
             - Checksums: md5 9e107d9d372bb6826bd81d3542a419d6.\n\
             - The cache key is the SHA-1 of the path, e.g. 2fd4e1c67a2d28fced849ee1bb76e7391b93eb12.\n\
             - Token rotation is documented in the runbook; no values here.\n",
        ),
    ];
    let mut hits = Vec::new();
    for (name, text) in writeups {
        let src = source(tmp.path(), name, text.as_bytes());
        let (code, out) = share(&state, &src, None);
        if code != 0 {
            hits.push(format!("{name}: {}", out["error"]));
        }
    }
    assert!(hits.is_empty(), "false positives: {hits:?}");
}

// ---------------------------------------------------------------------------------------------
// The renderer

/// Every tag in `html` with its attributes, as `(name, [(attr, value)])`. The renderer escapes
/// every `<` in text, so each `<` here opens a tag.
fn tags(html: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        let after = &rest[i + 1..];
        let end = after.find('>').expect("every tag closes");
        let inner = &after[..end];
        rest = &after[end + 1..];
        let inner = inner.strip_prefix('/').unwrap_or(inner);
        let name_end = inner.find(' ').unwrap_or(inner.len());
        let name = inner[..name_end].to_string();
        let mut attrs = Vec::new();
        let mut a = inner[name_end..].trim_start();
        while !a.is_empty() {
            let eq = a.find("=\"").expect("attributes are quoted");
            let key = a[..eq].to_string();
            let v = &a[eq + 2..];
            let close = v.find('"').expect("attribute closes");
            attrs.push((key, v[..close].to_string()));
            a = v[close + 1..].trim_start();
        }
        out.push((name, attrs));
    }
    out
}

/// Fails unless every tag and attribute in `html` is in [`ALLOWED_TAGS`], and every href is
/// an allowed link.
fn assert_safe(html: &str) {
    for (name, attrs) in tags(html) {
        let allowed = ALLOWED_TAGS
            .iter()
            .find(|(t, _)| *t == name)
            .unwrap_or_else(|| panic!("tag <{name}> in {html}"));
        for (k, v) in attrs {
            assert!(allowed.1.contains(&k.as_str()), "<{name} {k}> in {html}");
            if k == "class" {
                let lang = v
                    .strip_prefix("language-")
                    .unwrap_or_else(|| panic!("class {v}"));
                assert_eq!(
                    mc::docs::code_language(lang).as_deref(),
                    Some(lang),
                    "{html}"
                );
            }
            if k == "href" {
                let v = v.replace("&amp;", "&");
                assert!(
                    v.starts_with('#')
                        || mc::validate::check_url(&v, &mc::config::default_link_hosts()).is_ok(),
                    "href {v} in {html}"
                );
            }
        }
    }
}

#[test]
fn raw_html_and_scripts_render_as_text() {
    for (md, must_have) in [
        (
            "<script>alert(1)</script>",
            "&lt;script&gt;alert(1)&lt;/script&gt;",
        ),
        ("hi <script>alert(1)</script> there", "&lt;script&gt;"),
        (
            "<img src=x onerror=alert(1)>",
            "&lt;img src=x onerror=alert(1)&gt;",
        ),
        (
            "x <img src=x onerror=alert(1)> y",
            "&lt;img src=x onerror=alert(1)&gt;",
        ),
        ("<iframe src=\"https://github.com\"></iframe>", "&lt;iframe"),
        ("<svg onload=alert(1)>", "&lt;svg onload=alert(1)&gt;"),
        (
            "| a | b |\n|---|---|\n| <script>x</script> | <b onclick=y>z</b> |",
            "&lt;b onclick=y&gt;",
        ),
        (
            "- one <img src=x onerror=alert(1)>\n- <div>two</div>",
            "&lt;div&gt;two&lt;/div&gt;",
        ),
        (
            "<!-- comment --><style>body{}</style>",
            "&lt;!-- comment --&gt;",
        ),
        (
            "```html\n<script>alert(1)</script>\n```",
            "<pre><code class=\"language-html\">&lt;script&gt;",
        ),
        ("`<script>`", "<code>&lt;script&gt;</code>"),
        (
            "&lt;script&gt; and &#60;script&#62;",
            "&lt;script&gt; and &lt;script&gt;",
        ),
    ] {
        let html = render(md, &mc::config::default_link_hosts());
        assert_safe(&html);
        assert!(html.contains(must_have), "{md:?} -> {html}");
        let lower = html.to_ascii_lowercase();
        for bad in [
            "<script", "<img", "<iframe", "<svg", "<div", "<style", "<b ", "<!--",
        ] {
            assert!(!lower.contains(bad), "{md:?} -> {html}");
        }
    }
}

#[test]
fn only_allowed_links_become_anchors() {
    for (md, href) in [
        ("[x](javascript:alert(1))", None),
        ("[x](JaVaScRiPt:alert(1))", None),
        ("[x](&#106;avascript:alert(1))", None),
        ("[x](java%0ascript:alert(1))", None),
        ("[x](data:text/html;base64,PHNjcmlwdD4=)", None),
        ("[x](vbscript:msgbox(1))", None),
        ("[x](http://github.com/a)", None),
        ("[x](https://evil.example/a)", None),
        ("[x](https://github.com.evil.example/a)", None),
        ("[x](//github.com/a)", None),
        ("[x](/state)", None),
        ("[x](/docs/../mc.db)", None),
        ("[x](file:///etc/passwd)", None),
        ("<javascript:alert(1)>", None),
        ("<mailto:a@example.com>", None),
        ("<a@example.com>", None),
        ("[x][r]\n\n[r]: javascript:alert(1)", None),
        ("![alt](javascript:alert(1))", None),
        (
            "[x](https://github.com/acme/app)",
            Some("https://github.com/acme/app"),
        ),
        (
            "<https://linear.app/t/FF-1>",
            Some("https://linear.app/t/FF-1"),
        ),
        (
            "[x][r]\n\n[r]: https://claude.ai/x",
            Some("https://claude.ai/x"),
        ),
        ("[x](codex://thread/1)", Some("codex://thread/1")),
        ("[x](/docs/other-plan.md)", Some("/docs/other-plan.md")),
        ("[x](#setup)", Some("#setup")),
        ("[x](#a\"onclick=\"y)", None),
    ] {
        let html = render(md, &mc::config::default_link_hosts());
        assert_safe(&html);
        let anchors: Vec<_> = tags(&html)
            .into_iter()
            .filter(|(n, a)| n == "a" && !a.is_empty())
            .collect();
        match href {
            None => {
                assert!(anchors.is_empty(), "{md:?} -> {html}");
                assert!(
                    !html.to_ascii_lowercase().contains("href"),
                    "{md:?} -> {html}"
                );
            }
            Some(h) => {
                assert_eq!(anchors.len(), 1, "{md:?} -> {html}");
                let attrs = &anchors[0].1;
                assert_eq!(attrs[0], ("href".into(), h.into()), "{md:?} -> {html}");
                let external = h.starts_with("https://") || h.starts_with("codex://");
                if external {
                    assert_eq!(
                        &attrs[1..],
                        [
                            ("rel".to_string(), "noopener noreferrer".to_string()),
                            ("target".to_string(), "_blank".to_string())
                        ],
                        "{md:?} -> {html}"
                    );
                } else {
                    assert_eq!(attrs.len(), 1, "{md:?} -> {html}");
                }
            }
        }
    }
    // A refused link keeps its text; a title with quotes is dropped, not written.
    assert_eq!(
        render(
            "[click me](javascript:x)",
            &mc::config::default_link_hosts()
        ),
        "<p>click me</p>"
    );
    let html = render(
        "[x](https://github.com/a \"t\\\" onmouseover=\\\"alert(1)\")",
        &mc::config::default_link_hosts(),
    );
    assert_safe(&html);
    assert!(
        !html.contains("onmouseover") && !html.contains("title"),
        "{html}"
    );
    // Images are their alt text, never an <img>.
    let html = render(
        "![a <b> diagram](https://github.com/x.png)",
        &mc::config::default_link_hosts(),
    );
    assert_safe(&html);
    assert_eq!(html, "<p>[a &lt;b&gt; diagram]</p>");
}

#[test]
fn a_fenced_blocks_language_is_its_codes_class_and_nothing_else_is() {
    // A fenced block with a language: its name, lower-cased, as the code's one class.
    for (md, want) in [
        (
            "```rust\nfn main() {}\n```",
            "<pre><code class=\"language-rust\">fn main() {}\n",
        ),
        (
            "```TS extra words\nlet a = 1;\n```",
            "<pre><code class=\"language-ts\">",
        ),
        ("```c++\nint a;\n```", "<pre><code class=\"language-c++\">"),
        ("```c#\nint a;\n```", "<pre><code class=\"language-c#\">"),
        (
            "~~~objective-c_2\nx\n~~~",
            "<pre><code class=\"language-objective-c_2\">",
        ),
    ] {
        let html = render(md, &mc::config::default_link_hosts());
        assert_safe(&html);
        assert!(html.contains(want), "{md:?} -> {html}");
    }
    // No language, or a name outside [a-z0-9_+#-]{1,32}: plain code, no class at all.
    for md in [
        "```\nplain\n```",
        "```\"><script>alert(1)</script>\nx\n```",
        "```rust\"onmouseover=\"x\nx\n```",
        "```a.b\nx\n```",
        "```{rust}\nx\n```",
        "```l\u{e1}ng extra\nx\n```",
        "```\u{e9}t\u{e9}\nx\n```",
        "```aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nx\n```",
    ] {
        let html = render(md, &mc::config::default_link_hosts());
        assert_safe(&html);
        assert!(html.starts_with("<pre><code>"), "{md:?} -> {html}");
        assert!(!html.contains("class"), "{md:?} -> {html}");
    }
    assert_eq!(
        mc::docs::code_language(&"a".repeat(32)),
        Some("a".repeat(32))
    );
    // An indented block and raw HTML stay plain <pre><code>.
    let html = render(
        "text\n\n    indented code\n",
        &mc::config::default_link_hosts(),
    );
    assert!(html.contains("<pre><code>indented code"), "{html}");
    assert!(!html.contains("class"), "{html}");
    let html = render(
        "<div class=\"language-rust\">\nx\n</div>\n",
        &mc::config::default_link_hosts(),
    );
    assert_safe(&html);
    assert!(html.starts_with("<pre><code>&lt;div class="), "{html}");
    assert!(!html.contains("<code class"), "{html}");
}

#[test]
fn markdown_renders_with_tables_strikethrough_and_tasks() {
    let md = "# Title\n\n## Sub\n\nSome *em*, **strong**, ~~gone~~ and `code`.  \nNext line.\n\n\
              > quoted\n\n3. three\n4. four\n\n- [ ] open\n- [x] done\n\n\
              | a | b |\n|:--|--:|\n| 1 | 2 |\n\n---\n\n```rust\nfn main() {}\n```\n";
    let html = render(md, &mc::config::default_link_hosts());
    assert_safe(&html);
    for want in [
        "<h1>Title</h1>",
        "<h2>Sub</h2>",
        "<em>em</em>",
        "<strong>strong</strong>",
        "<del>gone</del>",
        "<code>code</code>",
        "<br>",
        "<blockquote>",
        "<ol start=\"3\"><li>three</li>",
        "<li>[ ] open</li>",
        "<li>[x] done</li>",
        "<table><thead><tr><th>a</th><th>b</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table>",
        "<hr>",
        "<pre><code class=\"language-rust\">fn main() {}\n</code></pre>",
    ] {
        assert!(html.contains(want), "{want} not in {html}");
    }
    // Every allowed tag shows up somewhere in these, so the list is not wider than needed.
    let seen: Vec<String> = tags(
        &(html
            + &render(
                "[a](#b)\n\n###### h6\n\n##### h5\n\n#### h4\n\n### h3",
                &mc::config::default_link_hosts(),
            )
            + &mc::docs::render_doc(
                "![x](a.png)",
                "d.md",
                &[("a.png".to_string(), "0123456789abcdef-0.png".to_string())].into(),
                &mc::config::default_link_hosts(),
            )),
    )
    .into_iter()
    .map(|t| t.0)
    .collect();
    for (t, _) in ALLOWED_TAGS {
        assert!(seen.iter().any(|s| s == t), "<{t}> never written");
    }
}

// ---------------------------------------------------------------------------------------------
// The hub

async fn hub_with_item_linking(doc: &str) -> TestHub {
    let (tmp, dir) = fresh();
    {
        let mut store = mc::Store::open(&dir).unwrap();
        store
            .write(|tx, _| {
                let mut it = item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z");
                it.links = vec![mc::model::Link {
                    label: "Plan".into(),
                    url: format!("/docs/{doc}"),
                }];
                it.insert(tx)?;
                item("D-2", Kind::Do, State::Open, 2, "2026-12-01T10:00:00Z").insert(tx)?;
                mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(2))?;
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

#[tokio::test]
async fn docs_list_and_open_rendered_on_the_mac_and_the_phone() {
    let hub = hub_with_item_linking("plan.md").await;
    let (mac, _) = hub.pair().await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let src_dir = tempfile::tempdir().unwrap();
    // Nothing shared yet.
    let r = hub.get("/docs", Some(&mac)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json(), json!({ "docs": [] }));
    let plan = "# The plan\n\n<script>alert(1)</script>\n\n[repo](https://github.com/acme/app)\n";
    let p = source(src_dir.path(), "plan.md", plan.as_bytes());
    assert_eq!(share(&hub.dir, &p, None).0, 0);
    // A second, newer doc.
    std::thread::sleep(Duration::from_millis(20));
    let o = source(src_dir.path(), "other.md", b"no heading\n");
    assert_eq!(share(&hub.dir, &o, None).0, 0);
    let mtime = |n: &str| {
        let t = fs::metadata(hub.dir.join("docs").join(n))
            .unwrap()
            .modified()
            .unwrap();
        mc::clock::Timestamp::from_datetime(time::OffsetDateTime::from(t))
            .unwrap()
            .to_string()
    };
    // 7 days after the share.
    let expiry = |n: &str| {
        mtime(n)
            .parse::<mc::clock::Timestamp>()
            .unwrap()
            .plus(time::Duration::days(7))
            .to_string()
    };

    for (port, req) in [
        (hub.port, Req::new("GET", "/docs", &hub.host()).token(&mac)),
        (hub.phone_port, hub.phone_req("GET", "/docs").token(&phone)),
    ] {
        let r = send(port, req).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(
            r.json(),
            json!({ "docs": [
                { "name": "other.md", "title": "other.md", "sharedAt": mtime("other.md"),
                  "expiresAt": expiry("other.md"), "bytes": 11, "linkedFrom": [] },
                { "name": "plan.md", "title": "The plan", "sharedAt": mtime("plan.md"),
                  "expiresAt": expiry("plan.md"), "bytes": plan.len(), "linkedFrom": ["D-1"] },
            ]})
        );
    }
    for (port, req) in [
        (
            hub.port,
            Req::new("GET", "/docs/plan.md", &hub.host()).token(&mac),
        ),
        (
            hub.phone_port,
            hub.phone_req("GET", "/docs/plan.md").token(&phone),
        ),
    ] {
        let r = send(port, req).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.header("content-security-policy"), Some(CSP));
        let v = r.json();
        assert_eq!(v["name"], "plan.md");
        assert_eq!(v["title"], "The plan");
        assert_eq!(v["sharedAt"], mtime("plan.md"));
        assert_eq!(v["expiresAt"], expiry("plan.md"));
        assert_eq!(v["linkedFrom"], json!(["D-1"]));
        let html = v["html"].as_str().unwrap();
        assert_safe(html);
        assert!(
            html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{html}"
        );
        assert!(
            html.contains(
                "<a href=\"https://github.com/acme/app\" rel=\"noopener noreferrer\" target=\"_blank\">repo</a>"
            ),
            "{html}"
        );
    }
    // Without a token, or with the other device's token: refused as every data route is.
    assert_eq!(hub.get("/docs/plan.md", None).await.status, 401);
    assert_eq!(hub.get("/docs", None).await.status, 401);
    assert_eq!(hub.get("/docs/plan.md", Some(&phone)).await.status, 403);
    assert_eq!(hub.phone_get("/docs/plan.md", Some(&mac)).await.status, 403);
    // A valid name with no doc.
    assert_eq!(hub.get("/docs/nope.md", Some(&mac)).await.status, 404);
}

#[tokio::test]
async fn no_path_outside_docs_is_served() {
    let hub = hub_with_item_linking("plan.md").await;
    let (mac, _) = hub.pair().await;
    let docs = hub.dir.join("docs");
    fs::write(docs.join("real.md"), "# Real\n").unwrap();
    // Outside docs/: the state folder's own files, and a file beside it.
    let outside = hub.dir.parent().unwrap().join("outside.md");
    fs::write(&outside, "# Outside\n").unwrap();
    fs::write(hub.dir.join("x.md"), "# In the state folder\n").unwrap();
    // A symlink pointing outside, one to a file inside, and one to the database.
    symlink(&outside, docs.join("evil.md")).unwrap();
    symlink(docs.join("real.md"), docs.join("alias.md")).unwrap();
    symlink(hub.dir.join("mc.db"), docs.join("db.md")).unwrap();
    // A folder with a doc's name, and a file with a name the viewer never serves.
    fs::create_dir(docs.join("dir.md")).unwrap();
    fs::write(docs.join(".hidden.md"), "# hidden\n").unwrap();

    for path in [
        "/docs/../x.md",
        "/docs/..%2fx.md",
        "/docs/..%2Fx.md",
        "/docs/%2e%2e/x.md",
        "/docs/%2e%2e%2fx.md",
        "/docs/%2E%2E%2Fmc.db",
        "/docs/..%5cx.md",
        "/docs/..\\x.md",
        "/docs/real.md%00.md",
        "/docs/real%2emd",
        "/docs//etc/passwd.md",
        "/docs/%2fetc%2fpasswd.md",
        "/docs/sub/real.md",
        "/docs/.hidden.md",
        "/docs/",
        "/docs/real.md/",
        "/docs/mc.db",
    ] {
        let r = hub.get(path, Some(&mac)).await;
        assert_eq!(r.status, 400, "{path}: {}", r.body);
        assert!(
            !r.body.contains("Outside") && !r.body.contains("state folder"),
            "{path}"
        );
    }
    for path in [
        "/docs/evil.md",
        "/docs/alias.md",
        "/docs/db.md",
        "/docs/dir.md",
    ] {
        let r = hub.get(path, Some(&mac)).await;
        assert_eq!(r.status, 404, "{path}: {}", r.body);
        assert!(!r.body.contains("Outside"), "{path}");
    }
    // The list shows the one real doc only.
    let r = hub.get("/docs", Some(&mac)).await;
    let names: Vec<_> = r.json()["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["real.md"]);
    let r = hub.get("/docs/real.md", Some(&mac)).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["title"], "Real");
}

#[tokio::test]
async fn state_carries_the_docs_count_and_newest_time() {
    let hub = hub_with_item_linking("plan.md").await;
    let (mac, _) = hub.pair().await;
    let r = hub.get("/state", Some(&mac)).await;
    assert_eq!(r.json()["docs"], json!({ "count": 0, "newestAt": null }));
    let mut st = Stream::open(hub.port, stream_req(&hub, &mac)).await;
    st.state_where(Duration::from_secs(5), |v| v["docs"]["count"] == 0)
        .await;
    // Once the hub's own startup writes have settled (the status poller's first result, then
    // two polls that see it), a doc written straight into the folder, with no store connection
    // at all: the live view follows the folder itself within a poll or two, not only a commit.
    hub.reach(Loop::Status, 1).await;
    hub.after_passes(Loop::Poll, 2).await;
    st.drain();
    fs::write(hub.dir.join("docs/plan.md"), "# Plan\n").unwrap();
    let v = st
        .state_where(Duration::from_secs(3), |v| v["docs"]["count"] == 1)
        .await;
    let t = fs::metadata(hub.dir.join("docs/plan.md"))
        .unwrap()
        .modified()
        .unwrap();
    let want = mc::clock::Timestamp::from_datetime(time::OffsetDateTime::from(t))
        .unwrap()
        .to_string();
    assert_eq!(v["docs"]["newestAt"], want);
    let r = hub.get("/state", Some(&mac)).await;
    assert_eq!(r.json()["docs"], json!({ "count": 1, "newestAt": want }));
}

/// The page checks a doc's HTML once more: with the link hosts of the settings, which the hub
/// writes into the page (no list of its own), and its own copy of the hub's tags less `a` and
/// `img`, which have rules of their own (they must match).
#[test]
fn the_page_keeps_the_hubs_lists() {
    let js = include_str!("../page/app.js");
    let list = |name: &str| -> Vec<String> {
        let rest = &js[js.find(&format!("const {name} = ")).expect(name)..];
        let (open, close) = (rest.find('[').unwrap(), rest.find(']').unwrap());
        rest[open + 1..close]
            .split(',')
            .map(|s| s.trim().trim_matches('\'').to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    assert!(
        js.contains("const LINK_HOSTS = meta('mc-link-hosts')"),
        "the page takes the link hosts from the settings"
    );
    for h in mc::config::DEFAULT_LINK_HOSTS {
        assert!(!js.contains(h), "the page names {h} itself");
    }
    let mut page = list("DOC_TAGS");
    page.extend(["a".to_string(), "img".to_string()]);
    page.sort();
    let mut hub: Vec<String> = ALLOWED_TAGS.iter().map(|(t, _)| t.to_string()).collect();
    hub.sort();
    assert_eq!(page, hub);
}

/// The secret scan sees what the viewer shows: the file's name (the list shows it) and the
/// text after the parser decodes entities and backslash escapes, not only the raw source.
#[test]
fn a_secret_in_the_name_or_hidden_by_escapes_refuses_the_share() {
    let (tmp, state) = fresh();
    let (code, out, raw) = mc_in(
        &state,
        &[
            "doc",
            "share",
            source(tmp.path(), &format!("{GITHUB_PAT}.md"), b"# Fine\n")
                .to_str()
                .unwrap(),
        ],
        "",
    );
    assert_eq!(code, 2, "{out}");
    let err = out["error"].as_str().unwrap();
    assert!(
        err.contains("rule github-pat") && err.contains("file name"),
        "{err}"
    );
    assert!(!raw.contains("R7bX2mQ9"), "{raw}");
    let fine = source(tmp.path(), "fine.md", b"# Fine\n");
    let (code, out) = share(&state, &fine, Some(&format!("{GITHUB_PAT}.md")));
    assert_eq!(code, 2, "{out}");
    // The file's own name, under a clean --name: refused too.
    let named = tmp.path().join(format!("{GITHUB_PAT}.md"));
    let (code, out) = share(&state, &named, Some("clean.md"));
    assert_eq!(code, 2, "{out}");
    let hidden = GITHUB_PAT.replacen('_', "&#95;", 1);
    let escaped = GITHUB_PAT.replacen('_', "\\_", 1);
    let split = format!(
        "{}&#x{:X};{}",
        &GITHUB_PAT[..10],
        GITHUB_PAT.as_bytes()[10],
        &GITHUB_PAT[11..]
    );
    for (i, token) in [hidden, escaped, split].into_iter().enumerate() {
        assert!(!token.contains(GITHUB_PAT));
        let text = format!("# Setup\n\nThe CI step uses {token} for now.\n");
        let src = source(tmp.path(), &format!("s{i}.md"), text.as_bytes());
        let (code, out, raw) = mc_in(&state, &["doc", "share", src.to_str().unwrap()], "");
        assert_eq!(code, 2, "{token}: {out}");
        let err = out["error"].as_str().unwrap();
        assert!(
            err.contains("rule github-pat") && err.contains("as shown"),
            "{err}"
        );
        assert!(!raw.contains("R7bX2mQ9"), "{raw}");
        // What the viewer would have shown is the token itself.
        assert!(
            render(&text, &mc::config::default_link_hosts()).contains(GITHUB_PAT),
            "{}",
            render(&text, &mc::config::default_link_hosts())
        );
    }
    // A link's target is scanned too.
    let src = source(
        tmp.path(),
        "link.md",
        format!(
            "[ci](https://github.com/x?t={})\n",
            GITHUB_PAT.replacen('_', "&#95;", 1)
        )
        .as_bytes(),
    );
    assert_eq!(share(&state, &src, None).0, 2);
    assert!(docs_files(&state).is_empty(), "nothing written");
}
