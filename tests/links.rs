//! The link allowlist (impl-notes, "Links"), including bypass attempts.

use mc::validate::check_url;

#[test]
fn allowed() {
    for url in [
        "https://github.com",
        "https://github.com/acme/app/pull/812",
        "https://github.com/acme/app/pull/812#discussion_r1",
        "https://github.com?tab=repositories",
        "https://linear.app/acme/issue/FF-1234/title-slug",
        "https://acme.slack.com/archives/C024BE91L/p1700000000000100",
        "https://docs.google.com/document/d/1AbC/edit",
        "https://claude.ai/code/session_01Abcd",
        "https://gist.github.com/acme/1",
        "https://github.com/acme/app/blob/main/README.md?plain=1#L10",
        "https://github.com/@acme",
        // The host is compared lowercased.
        "https://GitHub.com/acme",
        "https://LINEAR.APP/x",
        "codex://threads/0193a4f2-7c1e-7b3d-9a2f-5e6d8c4b1a90",
        "codex://x",
        "/docs/plan.md",
        "/docs/Plan_v2-final.md",
        "/docs/a.b.md",
    ] {
        assert_eq!(
            check_url(url, &mc::config::default_link_hosts()),
            Ok(()),
            "{url}"
        );
    }
}

#[test]
fn rejected() {
    for url in [
        "",
        // Scheme.
        "http://github.com/acme",
        "HTTPS://github.com/acme",
        "Https://github.com/acme",
        "https:/github.com",
        "https:github.com",
        "//github.com/acme",
        "github.com/acme",
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "file:///etc/passwd",
        "ftp://github.com",
        "codex:/x",
        "codex://",
        "codex://a b",
        "codex://\u{7f}",
        // Host lookalikes.
        "https://github.com.evil.com",
        "https://github.com.evil.com/acme",
        "https://evilgithub.com",
        "https://evil-github.com",
        "https://githubXcom",
        "https://github.co",
        "https://github.com.",
        "https://.github.com",
        "https://a..github.com",
        "https://",
        "https:///github.com",
        "https://evil.com/github.com",
        "https://evil.com?github.com",
        "https://evil.com#github.com",
        // Userinfo and ports.
        "https://github.com@evil.com",
        "https://github.com:443@evil.com",
        "https://user:pass@github.com/acme",
        "https://user@github.com",
        "https://github.com:443/acme",
        "https://github.com:8080",
        // Backslashes, escapes, whitespace and control characters.
        "https://evil.com\\@github.com",
        "https://github.com\\evil.com",
        "https://github.com/\\evil",
        "https://evil.com%2f@github.com",
        "https://github%2ecom",
        "https://evil%2Ecom.github.com.evil.com",
        " https://github.com",
        "https://github.com ",
        "https://git hub.com",
        "https://github.com/a b",
        "https://github.com/\tx",
        "https://github.com/\nx",
        "https://github.com\r\n/x",
        "https://github.com/\u{0}",
        // IDN and Unicode.
        "https://gíthub.com",
        "https://github.com/ünïcode",
        "https://xn--gthub-zsa.com",
        "https://github\u{2024}com",
        "https://github\u{ff0e}com",
        "https://\u{200b}github.com",
        // Shared docs.
        "/docs/",
        "/docs/.md",
        "/docs/.hidden.md",
        "/docs/plan.txt",
        "/docs/../secrets.md",
        "/docs/..md",
        "/docs/a..b.md",
        "/docs/sub/plan.md",
        "/docs/plan.md?x=1",
        "/docs/plan%2e.md",
        "/docsplan.md",
        "/etc/passwd",
        "docs/plan.md",
    ] {
        assert!(
            check_url(url, &mc::config::default_link_hosts()).is_err(),
            "accepted {url:?}"
        );
    }
}

#[test]
fn length_limit() {
    let base = "https://github.com/";
    let ok = format!("{base}{}", "a".repeat(2000 - base.len()));
    assert_eq!(check_url(&ok, &mc::config::default_link_hosts()), Ok(()));
    let long = format!("{ok}a");
    assert!(check_url(&long, &mc::config::default_link_hosts()).is_err());
}

#[test]
fn reasons_never_repeat_the_url() {
    let url = "https://evil.example/ghp_secretlookingthing";
    let why = check_url(url, &mc::config::default_link_hosts()).unwrap_err();
    assert!(!why.contains("evil.example"), "{why}");
}
