//! The secret scan: the rule file as loaded, hits on known secret shapes (with the field path
//! and without echoing the value), no hits on ordinary item text, and speed.
//!
//! The secrets below are fabricated to match each rule's shape. None is a real credential.

mod common;

use std::time::{Duration, Instant};

use common::*;
use mc::secrets::{self, Hit};
use serde_json::json;

const GITHUB_PAT: &str = "ghp_R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";
const AWS_KEY: &str = "AKIAQYLPMN5HHHFPZAM2";
const SLACK_BOT: &str = "xoxb-2847561930-4829163057-Gx7Kp2Lm9Qr4Ts8Vw3Yz6Bc1";
const PRIVATE_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA7bq9Xk2PzL4mQ8vR3tY6wN1cH5jF0gD2sA9eK7uI4oB3nM6lV8xZ1qW5rT2yE0pU9hG4fJ3kL7aS6dQ2wZ8xC5vB1nM4\n-----END RSA PRIVATE KEY-----";
const GENERIC: &str = "api_key=Zk8Qm2Rx7Lp4Vt9Wn3Bc6Hd";
/// The part of [`GENERIC`] that is the secret.
const GENERIC_VALUE: &str = "Zk8Qm2Rx7Lp4Vt9Wn3Bc6Hd";

#[test]
fn rule_file_as_loaded() {
    let s = secrets::stats();
    assert_eq!(s.total, 222);
    // Rules scoped to file paths cannot apply to a write.
    assert_eq!(
        s.path_scoped,
        [
            "freemius-secret-key",
            "hashicorp-tf-password",
            "kubernetes-secret-yaml",
            "nuget-config-password",
            "pkcs12-file"
        ]
    );
    // Pinned: a rule-file update that adds a regex the Rust engine rejects shows up here.
    assert_eq!(s.uncompilable, Vec::<String>::new());
    assert_eq!(s.active, 217);
}

#[test]
fn finds_each_kind_of_secret() {
    for (text, rule) in [
        (GITHUB_PAT, "github-pat"),
        (AWS_KEY, "aws-access-token"),
        (SLACK_BOT, "slack-bot-token"),
        (PRIVATE_KEY, "private-key"),
        (GENERIC, "generic-api-key"),
    ] {
        assert_eq!(secrets::scan_str(text), Some(rule), "{rule}");
        let in_prose = format!("context before {text} and after");
        assert!(secrets::scan_str(&in_prose).is_some(), "{rule} in prose");
    }
}

#[test]
fn json_paths() {
    let v = json!({
        "title": "fine",
        "source": {"session": "w-1", "ticket": AWS_KEY},
    });
    assert_eq!(
        secrets::scan_json(&v),
        Some(Hit {
            field: "source.ticket".into(),
            rule: "aws-access-token"
        })
    );
    let v = json!({"options": [{"id": "a", "label": "A"}, {"id": "b", "label": SLACK_BOT}]});
    assert_eq!(secrets::scan_json(&v).unwrap().field, "options[1].label");
    let v =
        json!({"links": [{"label": "x", "url": format!("https://github.com/?t={GITHUB_PAT}")}]});
    assert_eq!(secrets::scan_json(&v).unwrap().field, "links[0].url");
    // A secret used as a key is reported without repeating the key.
    let v = json!({"source": {GITHUB_PAT: "x"}});
    let hit = secrets::scan_json(&v).unwrap();
    assert_eq!(hit.field, "source");
    assert!(!format!("{hit:?}").contains(GITHUB_PAT));
    assert_eq!(
        secrets::scan_json(&json!(GITHUB_PAT)).unwrap().field,
        "(body)"
    );
}

#[test]
fn ordinary_item_text_is_not_a_secret() {
    for text in [
        "FF-1234 Drop the legacy invoices table",
        "Unblocks FF-1250 and FF-1251; Dana is waiting on the API key rotation runbook",
        "https://linear.app/acme/issue/FF-1234/drop-the-legacy-invoices-table",
        "https://github.com/acme/app/pull/8123#discussion_r1849302214",
        "https://github.com/acme/app/commit/3f9c2a7e5b1d4c8a9e0f6b2d7c1a5e3f9b8d4c2a",
        "Reverted in 3f9c2a7e5b1d4c8a9e0f6b2d7c1a5e3f9b8d4c2a; 9e0f6b2 is the fix on main",
        "Fix landed in 3f9c2a7 (merge 8b1d4c8a9e0f6b2d7c1a5e3f9b8d4c2a3f9c2a7e) after review",
        "The token refresh job failed twice overnight; the secret manager is fine",
        "Rotate the password for the staging database before Friday",
        "codex://threads/0193a4f2-7c1e-7b3d-9a2f-5e6d8c4b1a90",
        "Session worker-3 asks: keep the auth middleware or replace it with the gateway?",
        "Recommendation: yes, merge PR #812; the access logs show no reads in 30 days",
        "Deadline 2026-12-05T17:00:00Z; key metric is p95 latency under 300 ms",
    ] {
        assert_eq!(secrets::scan_str(text), None, "false positive on {text:?}");
    }
}

fn prose(len: usize) -> String {
    let base = "The agent checked FF-1234 against the live PR at https://github.com/acme/app/pull/812 \
                and the Linear issue; the review is approved, CI is green, and the release token \
                job is unrelated. The access logs show no reads of the old table in 30 days, so \
                the recommendation is to drop it today. ";
    base.repeat(len / base.len() + 1)[..len].to_string()
}

#[test]
fn scanning_is_fast_enough() {
    let text = prose(2048);
    // First scan: parses the rule file and compiles the rules whose keywords appear.
    let start = Instant::now();
    assert_eq!(secrets::scan_str(&text), None);
    let cold = start.elapsed();
    let start = Instant::now();
    for _ in 0..10 {
        assert_eq!(secrets::scan_str(&text), None);
    }
    let warm = start.elapsed() / 10;
    // Generous bounds for an unoptimized test build (the regex crates are built optimized).
    assert!(cold < Duration::from_secs(3), "cold scan took {cold:?}");
    assert!(warm < Duration::from_millis(200), "warm scan took {warm:?}");
    eprintln!("2 KB prose: cold {cold:?}, warm {warm:?}");
}

// ---------------------------------------------------------------------------------------------
// Through the binary

fn assert_not_echoed(all_output: &str, secret: &str) {
    assert!(!all_output.contains(secret), "secret echoed: {all_output}");
    // Nor a recognisable piece of it.
    let tail = &secret[secret.len() - 12..];
    assert!(
        !all_output.contains(tail),
        "secret fragment echoed: {all_output}"
    );
}

#[test]
fn rejected_with_field_and_rule_never_echoed() {
    let (_tmp, dir) = fresh();
    let q = || add_body("question", "FF-1 q");
    let cases: Vec<(serde_json::Value, &str, &str, &str)> = vec![
        (
            {
                let mut v = q();
                v["title"] = json!(format!("leaked {GITHUB_PAT}"));
                v
            },
            "title",
            "github-pat",
            GITHUB_PAT,
        ),
        (
            {
                let mut v = q();
                v["source"]["ticket"] = json!(AWS_KEY);
                v
            },
            "source.ticket",
            "aws-access-token",
            AWS_KEY,
        ),
        (
            {
                let mut v = q();
                v["options"][1]["label"] = json!(SLACK_BOT);
                v
            },
            "options[1].label",
            "slack-bot-token",
            SLACK_BOT,
        ),
        (
            {
                let mut v = q();
                v["recommendation"] = json!(PRIVATE_KEY);
                v
            },
            "recommendation",
            "private-key",
            "MIIEowIBAAKCAQEA7bq9Xk2PzL4mQ8vR3tY6",
        ),
        (
            {
                let mut v = q();
                v["why"] = json!(format!("config has {GENERIC}"));
                v
            },
            "why",
            "generic-api-key",
            GENERIC_VALUE,
        ),
    ];
    let before = export(&dir);
    for (body, field, rule, secret) in cases {
        let (code, out, all) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!(code, 2, "{field}: {out}");
        assert_eq!(out["field"], field);
        assert_eq!(out["error"], format!("secret detected (rule {rule})"));
        assert_not_echoed(&all, secret);
    }
    assert_eq!(export(&dir), before);

    // Update and close scan too.
    let id = add(&dir, &q());
    let (code, out, all) = mc_in(
        &dir,
        &["item", "update", &id, "--version", "1"],
        &json!({"why": format!("token {GITHUB_PAT}")}).to_string(),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("why")), "{out}");
    assert_not_echoed(&all, GITHUB_PAT);
    let (code, out, all) = mc_in(
        &dir,
        &["item", "close", &id],
        &json!({"state": "done", "receipt": format!("rotated {AWS_KEY}")}).to_string(),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("receipt")), "{out}");
    assert_not_echoed(&all, AWS_KEY);

    // A secret where a bad type would make serde quote the value: still never echoed.
    let mut v = q();
    v["kind"] = json!(GITHUB_PAT);
    let (code, out, all) = mc_in(&dir, &["item", "add"], &v.to_string());
    assert_eq!((code, out["field"].as_str()), (2, Some("kind")), "{out}");
    assert_not_echoed(&all, GITHUB_PAT);
    // An unknown field whose name is a secret.
    let mut v = q();
    v[GITHUB_PAT] = json!(1);
    let (code, out, all) = mc_in(&dir, &["item", "add"], &v.to_string());
    assert_eq!((code, out["field"].as_str()), (2, Some("(body)")), "{out}");
    assert_not_echoed(&all, GITHUB_PAT);
    // On the command line.
    let (code, out, all) = mc_in(&dir, &["item", "add", GITHUB_PAT], "{}");
    assert_eq!(code, 1, "{out}");
    assert_not_echoed(&all, GITHUB_PAT);
}

#[test]
fn ordinary_items_pass_through_the_binary() {
    let (_tmp, dir) = fresh();
    let mut v = add_body("question", "FF-1234 Drop the legacy invoices table?");
    v["why"] = json!("Reverted in 3f9c2a7e5b1d4c8a9e0f6b2d7c1a5e3f9b8d4c2a; unblocks FF-1250");
    v["links"] = json!([
        {"label": "FF-1234", "url": "https://linear.app/acme/issue/FF-1234/drop-the-legacy-invoices-table"},
        {"label": "PR #8123", "url": "https://github.com/acme/app/pull/8123"},
        {"label": "Codex", "url": "codex://threads/0193a4f2-7c1e-7b3d-9a2f-5e6d8c4b1a90"},
        {"label": "Plan", "url": "/docs/drop-invoices.md"},
    ]);
    v["recommendation"] = json!(
        "Yes: the access logs show no reads in 30 days, and the API key rotation is unrelated"
    );
    let (code, out, _) = mc_in(&dir, &["item", "add"], &v.to_string());
    assert_eq!(code, 0, "{out}");
}

#[test]
fn secret_split_across_key_and_value_is_caught_in_the_text() {
    let raw = format!(r#"{{"source": {{"api_key": "{GENERIC_VALUE}"}}}}"#);
    // Neither the key nor the value is a secret on its own...
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(secrets::scan_json(&v), None);
    // ...but the body as a whole is, and nothing is echoed.
    let err = mc::cli::parse_input(&raw).unwrap_err();
    let json = err.to_json();
    assert_eq!(json["field"], "(body)");
    assert_eq!(json["error"], "secret detected (rule generic-api-key)");
    assert!(!json.to_string().contains(GENERIC_VALUE));
}
