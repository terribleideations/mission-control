//! Regressions for review 1 of steps 1–2 (findings numbered as in the review).

mod common;

use std::fs;
use std::sync::{Arc, Barrier};

use common::*;
use mc::model::{Event, EventStatus, EventType, Kind, Message, MessageFrom, State};
use mc::{Error, Store, ops, store, validate};
use serde_json::json;

fn raw(dir: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.join("mc.db")).unwrap()
}

fn count(dir: &std::path::Path, table: &str) -> i64 {
    raw(dir)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

// 1. Structural damage is refused, never repaired into an empty store -------------------------

#[test]
fn zero_byte_db_is_refused_not_recreated() {
    let (_tmp, dir) = populated();
    let db = dir.join("mc.db");
    fs::write(&db, b"").unwrap();
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out["problems"][0]
            .as_str()
            .unwrap()
            .contains("store damaged"),
        "{out}"
    );
    for args in [&["snapshot"][..], &["export"], &["item", "show", "Q-1"]] {
        let (code, out) = mc(&dir, args);
        assert_eq!(code, 1, "{args:?}: {out}");
        assert!(
            out["error"].as_str().unwrap().contains("store damaged"),
            "{out}"
        );
    }
    let (code, out, _) = mc_in(&dir, &["item", "add"], &add_body("do", "x").to_string());
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        fs::metadata(&db).unwrap().len(),
        0,
        "the empty file was written to"
    );
    assert!(matches!(Store::open(&dir), Err(Error::Other(m)) if m.contains("store damaged")));
}

#[test]
fn missing_table_fails_closed() {
    let (_tmp, dir) = populated();
    raw(&dir)
        .execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE messages;")
        .unwrap();
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(
        out["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "store damaged: table messages is missing"),
        "{out}"
    );
    let items = count(&dir, "items");
    let (code, out, _) = mc_in(&dir, &["item", "add"], &add_body("do", "x").to_string());
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("table messages is missing")
    );
    assert_eq!(count(&dir, "items"), items);
}

#[test]
fn check_inspects_without_creating_a_schema() {
    let (_tmp, dir) = populated();
    raw(&dir).execute_batch("PRAGMA user_version = 0;").unwrap();
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(out.to_string().contains("it has no schema"), "{out}");
    let v: i64 = raw(&dir)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 0, "mc check migrated the store");
    assert!(Store::open(&dir).is_err());
}

// 3. Percent-encoded secrets in links ----------------------------------------------------------

const GITHUB_PAT_ENCODED: &str = "ghp%5FR7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";
const GITHUB_PAT: &str = "ghp_R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";

#[test]
fn percent_encoded_token_in_a_link_is_rejected() {
    assert_eq!(
        mc::secrets::scan_str(GITHUB_PAT_ENCODED),
        Some("github-pat")
    );
    let (_tmp, dir) = fresh();
    for url in [
        format!("https://github.com/acme/app/pull/1?t={GITHUB_PAT_ENCODED}"),
        format!("https://github.com/acme/app/pull/1#{GITHUB_PAT_ENCODED}"),
        format!("https://github.com/acme/{GITHUB_PAT_ENCODED}/pull/1"),
        // Double-encoded.
        "https://github.com/acme/app?t=ghp%255FR7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K".to_string(),
    ] {
        let mut body = add_body("review", "FF-1 review");
        body["links"] = json!([{"label": "PR", "url": url}]);
        let before = export(&dir);
        let (code, out, all) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!(code, 2, "{url}: {out}");
        assert_eq!(out["field"], "links[0].url");
        assert_eq!(export(&dir), before);
        assert!(!all.contains("R7bX2mQ9kLp4Zt8vWc3nYj6"), "echoed: {all}");
    }
    // `+` decodes to a space in a query: "api_key=+<value>" is still an assignment.
    assert_eq!(
        mc::secrets::scan_str("https://github.com/x?api%5Fkey%3DZk8Qm2Rx7Lp4Vt9Wn3Bc6Hd"),
        Some("generic-api-key")
    );
}

// 4. Errors never repeat what was sent ----------------------------------------------------------

/// High entropy, no prefix, no assignment: the scanner does not flag it on its own.
const OPAQUE: &str = "Zk8Qm2Rx7Lp4Vt9Wn3Bc6Hd";

#[test]
fn opaque_values_never_appear_in_errors() {
    assert_eq!(mc::secrets::scan_str(OPAQUE), None, "precondition");
    let (_tmp, dir) = fresh();
    let base = || add_body("question", "FF-1 q");
    let cases: Vec<(serde_json::Value, &str)> = vec![
        (
            {
                let mut v = base();
                v["kind"] = json!(OPAQUE);
                v
            },
            "kind",
        ),
        (
            {
                let mut v = base();
                v["urgency"]["level"] = json!(OPAQUE);
                v
            },
            "urgency.level",
        ),
        (
            {
                let mut v = base();
                v["position"] = json!(OPAQUE);
                v
            },
            "position",
        ),
        (
            {
                let mut v = base();
                v["title"] = json!([OPAQUE]);
                v
            },
            "title",
        ),
        (
            {
                let mut v = base();
                v["deadline"] = json!(OPAQUE);
                v
            },
            "deadline",
        ),
        (
            {
                let mut v = base();
                v["blocks"] = json!(OPAQUE);
                v
            },
            "blocks",
        ),
        (
            {
                let mut v = base();
                v[OPAQUE] = json!(1);
                v
            },
            "(body)",
        ),
        (
            {
                let mut v = base();
                v["links"][0][OPAQUE] = json!(1);
                v
            },
            "links[0]",
        ),
        (
            {
                let mut v = base();
                v["source"][OPAQUE] = json!("x");
                v
            },
            "source",
        ),
    ];
    for (body, field) in cases {
        let (code, out, all) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!(code, 2, "{field}: {out}");
        assert_eq!(out["field"], field, "{out}");
        assert!(!all.contains(OPAQUE), "{field}: echoed in {all}");
    }
    let (code, out, all) = mc_in(
        &dir,
        &["queue", "rank"],
        &json!({"ids": [OPAQUE]}).to_string(),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("ids[0]")), "{out}");
    assert!(!all.contains(OPAQUE), "{all}");
    let (code, out, all) = mc_in(&dir, &["item", "close", OPAQUE], "{}");
    assert_eq!(code, 2, "{out}");
    assert!(!all.contains(OPAQUE), "{all}");
    let (code, out, all) = mc_in(&dir, &["item", "show", OPAQUE], "");
    assert_eq!(code, 1, "{out}");
    assert!(!all.contains(OPAQUE), "{all}");
    let (code, _, all) = mc_in(&dir, &["item", "add", OPAQUE], "{}");
    assert_eq!(code, 1);
    assert!(!all.contains(OPAQUE), "usage error echoed: {all}");
    let (code, _, all) = mc_in(&dir, &["item", "update", "Q-1", "--version", OPAQUE], "{}");
    assert_eq!(code, 1);
    assert!(!all.contains(OPAQUE), "usage error echoed: {all}");
}

// 5. Deferral expiry and explicit commands ------------------------------------------------------

fn deferred_until(dir: &std::path::Path, id: &str, until: &str) {
    let mut s = Store::open(dir).unwrap();
    s.write_at(ts("2026-12-01T00:00:00Z"), |tx, _| {
        let mut it = item(id, Kind::Do, State::Deferred, 1, "2026-12-01T00:00:00Z");
        it.defer_until = Some(ts(until));
        it.insert(tx)?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn update_at_deferral_expiry_succeeds_and_conflicts_are_retryable() {
    let (_tmp, dir) = fresh();
    let t = "2026-12-02T10:00:00Z";
    deferred_until(&dir, "D-1", t);
    let mut s = Store::open(&dir).unwrap();

    // Exactly at deferUntil, with the version the caller could read (1).
    let patch = validate::read_update(json!({"title": "renamed"})).unwrap();
    let out = s
        .write_at(ts(t), |tx, now| {
            ops::update(tx, now, "D-1", 1, patch, &mc::config::default_link_hosts())
        })
        .unwrap();
    assert_eq!(out["item"]["state"], "open");
    assert_eq!(out["item"]["title"], "renamed");
    let committed = store::item(s.conn(), "D-1").unwrap().unwrap();
    assert_eq!(out["item"], serde_json::to_value(&committed).unwrap());
    assert_eq!(committed.version, 3, "update, then the release");

    // A stale version: exit 3 with the committed row, and retrying with it succeeds.
    let patch = validate::read_update(json!({"title": "again"})).unwrap();
    let err = s
        .write_at(ts(t), |tx, now| {
            ops::update(tx, now, "D-1", 1, patch, &mc::config::default_link_hosts())
        })
        .unwrap_err();
    let Error::Conflict { current, .. } = err else {
        panic!("{err:?}")
    };
    assert_eq!(current["version"], 3);
    let patch = validate::read_update(json!({"title": "again"})).unwrap();
    s.write_at(ts(t), |tx, now| {
        ops::update(tx, now, "D-1", 3, patch, &mc::config::default_link_hosts())
    })
    .unwrap();
}

#[test]
fn update_of_a_deferral_that_expired_while_nothing_wrote() {
    // Through the binary: the deferral is long past and no write has released it yet.
    let (_tmp, dir) = fresh();
    deferred_until(&dir, "D-1", "2026-12-01T12:00:00Z");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", "D-1", "--version", "1"],
        r#"{"title":"x"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["state"], "open");
    assert_eq!(out["item"], show(&dir, "D-1"));
    // And the version it reported is the one that works next.
    let v = out["item"]["version"].as_i64().unwrap().to_string();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", "D-1", "--version", &v],
        r#"{"title":"y"}"#,
    );
    assert_eq!(code, 0, "{out}");
}

#[test]
fn reopen_at_deferral_expiry_succeeds() {
    let (_tmp, dir) = fresh();
    let t = "2026-12-02T10:00:00Z";
    deferred_until(&dir, "D-1", t);
    let mut s = Store::open(&dir).unwrap();
    let input = ops::read_close(json!({"state": "open", "reason": "needed now"})).unwrap();
    let out = s
        .write_at(ts(t), |tx, now| {
            ops::close(
                tx,
                now,
                "D-1",
                input,
                None,
                &mc::config::default_link_hosts(),
            )
        })
        .unwrap();
    assert_eq!(out["item"]["state"], "open");
    assert!(out["item"].get("note").is_none());
    let thread = store::thread(s.conn(), "D-1").unwrap();
    assert_eq!(thread.last().unwrap().text, "Reopened: needed now");
    assert_eq!(
        out["item"],
        serde_json::to_value(store::item(s.conn(), "D-1").unwrap().unwrap()).unwrap()
    );
    drop(s);
    // Through the binary, long after expiry.
    let (_tmp2, dir2) = fresh();
    deferred_until(&dir2, "D-1", "2026-12-01T12:00:00Z");
    let (code, out, _) = mc_in(
        &dir2,
        &["item", "close", "D-1"],
        r#"{"state":"open","reason":"back"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["state"], "open");
    assert_sound(&dir2);
}

// 6. Backups: two first writers of the day ------------------------------------------------------

#[test]
fn two_first_writers_share_one_backup_and_prune_cleanly() {
    for round in 0..8 {
        let (_tmp, dir) = fresh();
        let backups = dir.join("backups");
        for d in 17..=30 {
            fs::write(backups.join(format!("mc-2026-11-{d:02}.db")), b"old").unwrap();
        }
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = ["D-1", "D-2"]
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                let dir = dir.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let mut s = Store::open(&dir).unwrap();
                    barrier.wait();
                    s.write_at(ts("2026-12-02T09:00:00Z"), |tx, _| {
                        item(
                            id,
                            Kind::Do,
                            State::Open,
                            i as i64 + 1,
                            "2026-12-02T09:00:00Z",
                        )
                        .insert(tx)?;
                        Ok(())
                    })
                })
            })
            .collect();
        for h in handles {
            h.join()
                .unwrap()
                .unwrap_or_else(|e| panic!("round {round}: {e}"));
        }
        let mut names: Vec<String> = fs::read_dir(&backups)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("mc-"))
            .collect();
        names.sort();
        // The last 7 days: 2026-11-26 to 2026-12-02 (no copy on 12-01).
        assert_eq!(names.len(), 6, "round {round}: {names:?}");
        assert_eq!(names.last().unwrap(), "mc-2026-12-02.db");
        assert_eq!(names[0], "mc-2026-11-26.db");
        // The day's copy predates both writes.
        let copy = rusqlite::Connection::open(backups.join("mc-2026-12-02.db")).unwrap();
        let n: i64 = copy
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "round {round}: the copy was replaced after a write");
    }
}

// 7. Composite reads see one state ---------------------------------------------------------------

#[test]
fn a_read_sees_one_snapshot_while_others_commit() {
    let (_tmp, dir) = populated();
    let reader = Store::open(&dir).unwrap();
    let (first, second) = reader
        .read(|c| {
            let first = store::queue(c)?.len();
            // Another connection commits a new item between the two queries.
            let mut writer = Store::open(&dir).unwrap();
            writer.write(|tx, now| {
                item("D-9", Kind::Do, State::Open, 6, &now.to_string()).insert(tx)?;
                Ok(())
            })?;
            Ok((first, store::queue(c)?.len()))
        })
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(store::queue(reader.conn()).unwrap().len(), first + 1);
}

// 9. Events and replies on the shared write path -------------------------------------------------

fn try_write(
    dir: &std::path::Path,
    f: impl FnOnce(&rusqlite::Transaction<'_>) -> mc::Result<()>,
) -> mc::Result<()> {
    let mut s = Store::open(dir).unwrap();
    s.write(|tx, _| f(tx))
}

fn rejected_field(r: mc::Result<()>) -> String {
    match r {
        Err(Error::Rejected { field, .. }) => field,
        other => panic!("expected a rejection, got {other:?}"),
    }
}

#[test]
fn event_insert_validates_payload_and_scans_it() {
    let (_tmp, dir) = populated();
    let before = export(&dir);
    let ev = |t, item: Option<&str>, payload| {
        let mut e = event("e100", t, item, EventStatus::New, "2026-12-02T11:00:00Z");
        e.payload = payload;
        e
    };
    let cases: Vec<(Event, &str)> = vec![
        (
            ev(EventType::Message, Some("Q-1"), json!({"text": "  "})),
            "payload.text",
        ),
        (
            ev(
                EventType::Message,
                Some("Q-1"),
                json!({"text": "x".repeat(8001)}),
            ),
            "payload.text",
        ),
        (
            ev(
                EventType::Message,
                Some("Q-1"),
                json!({"text": format!("here {GITHUB_PAT}")}),
            ),
            "payload.text",
        ),
        (ev(EventType::Message, Some("Q-1"), json!({})), "payload"),
        (
            ev(EventType::Add, Some("D-4"), json!({"title": "a\nb"})),
            "payload.title",
        ),
        (
            ev(
                EventType::Add,
                Some("D-4"),
                json!({"title": "ok", "note": "x".repeat(2001)}),
            ),
            "payload.note",
        ),
        (
            ev(
                EventType::Decide,
                Some("Q-1"),
                json!({"optionId": "Not An Id"}),
            ),
            "payload.optionId",
        ),
        (ev(EventType::Start, None, json!({})), "itemId"),
        (ev(EventType::Add, None, json!({"title": "x"})), "itemId"),
    ];
    for (e, field) in cases {
        assert_eq!(rejected_field(try_write(&dir, |tx| e.insert(tx))), field);
    }
    let mut no_device = ev(EventType::Start, Some("R-2"), json!({}));
    no_device.device = None;
    assert_eq!(
        rejected_field(try_write(&dir, |tx| no_device.insert(tx))),
        "device"
    );
    assert_eq!(export(&dir), before);
}

fn reply(id: &str, item: Option<&str>, answers: &str) -> Message {
    Message {
        id: id.into(),
        at: ts("2026-12-02T11:00:00Z"),
        from: MessageFrom::Agent,
        item_id: item.map(String::from),
        text: "done, merged".into(),
        answers: Some(answers.into()),
        relayed_from: None,
        event_id: None,
        images: Vec::new(),
    }
}

#[test]
fn a_reply_closes_its_event_in_the_same_write() {
    let (_tmp, dir) = populated();
    try_write(&dir, |tx| reply("m9", Some("Q-1"), "e1").insert(tx)).unwrap();
    let s = Store::open(&dir).unwrap();
    let e1 = store::all_events(s.conn())
        .unwrap()
        .into_iter()
        .find(|e| e.id == "e1")
        .unwrap();
    assert_eq!(e1.status, EventStatus::Closed);
    assert_eq!(e1.outcome.unwrap().kind, mc::model::OutcomeKind::Replied);
    assert_eq!(e1.closed_at, Some(ts("2026-12-02T11:00:00Z")));
    assert_sound(&dir);
}

#[test]
fn a_reply_to_another_thread_or_a_closed_event_rolls_back() {
    let (_tmp, dir) = populated();
    let before = export(&dir);
    // e1 is in Q-1's thread; e7 (add) is general.
    for (m, why) in [
        (reply("m9", Some("R-2"), "e1"), "other item's thread"),
        (
            reply("m9", None, "e1"),
            "general thread answering an item event",
        ),
        (
            reply("m9", Some("Q-1"), "e7"),
            "item thread answering a general event",
        ),
        (reply("m9", Some("R-7"), "e5"), "already closed"),
        (reply("m9", Some("Q-1"), "e404"), "no such event"),
    ] {
        let r = try_write(&dir, |tx| {
            // Something else in the same write, which must roll back with it.
            item("D-77", Kind::Do, State::Open, 6, "2026-12-02T11:00:00Z").insert(tx)?;
            m.insert(tx)
        });
        assert_eq!(rejected_field(r), "answers", "{why}");
        assert_eq!(export(&dir), before, "{why}: the write was not rolled back");
    }
    // A user's message cannot answer an event.
    let mut m = reply("m9", Some("Q-1"), "e1");
    m.from = MessageFrom::User;
    assert_eq!(
        rejected_field(try_write(&dir, |tx| m.insert(tx))),
        "answers"
    );
    // Nor can a message carry a secret.
    let mut m = reply("m9", Some("Q-1"), "e1");
    m.text = format!("token {GITHUB_PAT}");
    assert_eq!(rejected_field(try_write(&dir, |tx| m.insert(tx))), "text");
    assert_eq!(export(&dir), before);
}

// 10. add with blocks ----------------------------------------------------------------------------

#[test]
fn add_with_blocks_is_one_write() {
    let (_tmp, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-1 merge?"));
    let mut b = add_body("do", "Needs you in the terminal: approve the push");
    b["blocks"] = json!(q);
    b["position"] = json!(1);
    let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 0, "{out}");
    let d = out["item"]["id"].as_str().unwrap().to_string();
    assert_eq!(out["item"]["blocks"], q.as_str());
    assert_eq!(out["item"]["version"], 1);
    let (_, snap) = mc(&dir, &["snapshot"]);
    assert_eq!(snap["queue"][0]["id"], d.as_str());
    assert_eq!(snap["queue"][1]["blockedBy"], json!([d]));
    assert_sound(&dir);

    // The target must exist and be open.
    assert_eq!(
        mc_in(
            &dir,
            &["item", "close", &q],
            r#"{"state":"withdrawn","receipt":"gone"}"#
        )
        .0,
        0
    );
    for (target, why) in [
        (q.as_str(), "closed"),
        ("Q-99", "missing"),
        ("nope", "not an id"),
    ] {
        let mut b = add_body("do", "x");
        b["blocks"] = json!(target);
        let before = export(&dir);
        let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
        assert_eq!(
            (code, out["field"].as_str()),
            (2, Some("blocks")),
            "{why}: {out}"
        );
        assert_eq!(export(&dir), before);
    }
}

// 11. Out-of-range times -------------------------------------------------------------------------

#[test]
fn out_of_range_deadline_is_exit_2_not_a_panic() {
    let (_tmp, dir) = fresh();
    for t in ["9999-12-31T23:59:59-01:00", "0000-01-01T00:00:00+00:01"] {
        let mut b = add_body("do", "x");
        b["deadline"] = json!(t);
        let (code, out, all) = mc_in(&dir, &["item", "add"], &b.to_string());
        assert_eq!(code, 2, "{t}: {out}");
        assert_eq!(out["field"], "deadline");
        assert!(!all.contains("panicked"), "{all}");
    }
}

// Verification of review 1 ------------------------------------------------------------------------

#[test]
fn a_missing_or_extra_column_fails_closed() {
    let (_tmp, dir) = populated();
    raw(&dir)
        .execute_batch("ALTER TABLE messages DROP COLUMN relayed_from;")
        .unwrap();
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1);
    assert!(
        out["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "store damaged: table messages: column relayed_from is missing"),
        "{out}"
    );
    let (code, out, _) = mc_in(&dir, &["item", "add"], &add_body("do", "x").to_string());
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("column relayed_from is missing")
    );
    let (code, _) = mc(&dir, &["item", "show", "Q-1"]);
    assert_eq!(code, 1);

    let (_tmp2, dir2) = populated();
    raw(&dir2)
        .execute_batch("ALTER TABLE items ADD COLUMN colour TEXT;")
        .unwrap();
    let (code, out) = mc(&dir2, &["check"]);
    assert_eq!(code, 1);
    assert!(
        out.to_string()
            .contains("table items: unexpected column colour"),
        "{out}"
    );
    assert!(Store::open(&dir2).is_err());
}

/// A base64-style token: its `+` matters (as a space it cuts the token under 32 characters).
const GRAFANA: &str = "glc_Qm8Rx2Lp4V+t9Wn3Bc6HdZk8Qm2Rx7Lp4Vt9Wn3Bc6HdJy5Ts1";

#[test]
fn an_encoded_plus_in_a_base64_secret_is_still_found() {
    assert_eq!(
        mc::secrets::scan_str(GRAFANA),
        Some("grafana-cloud-api-token")
    );
    assert_eq!(
        mc::secrets::scan_str(&GRAFANA.replace('+', " ")),
        None,
        "precondition: with a space the token is too short"
    );
    for encoded in [GRAFANA.replace('+', "%2B"), GRAFANA.replace('+', "%252B")] {
        assert_eq!(
            mc::secrets::scan_str(&encoded),
            Some("grafana-cloud-api-token"),
            "{encoded}"
        );
        let (_tmp, dir) = fresh();
        let mut body = add_body("review", "FF-1 review");
        body["links"] =
            json!([{"label": "PR", "url": format!("https://github.com/acme/app?t={encoded}")}]);
        let before = export(&dir);
        let (code, out, all) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!(
            (code, out["field"].as_str()),
            (2, Some("links[0].url")),
            "{out}"
        );
        assert_eq!(export(&dir), before);
        assert!(!all.contains("Qm8Rx2Lp4V"), "echoed: {all}");
    }
}

#[test]
fn an_opaque_key_above_a_secret_is_not_in_the_path() {
    let (_tmp, dir) = fresh();
    let cases: Vec<(serde_json::Value, &str)> = vec![
        (
            {
                let mut v = add_body("do", "x");
                v["source"][OPAQUE] = json!({"x": GITHUB_PAT});
                v
            },
            "source",
        ),
        (
            {
                let mut v = add_body("do", "x");
                v[OPAQUE] = json!([GITHUB_PAT]);
                v
            },
            "(body)",
        ),
        (
            {
                let mut v = add_body("do", "x");
                v["links"][0][OPAQUE] = json!(GITHUB_PAT);
                v
            },
            "links[0]",
        ),
        (
            {
                let mut v = add_body("do", "x");
                v["urgency"][OPAQUE] = json!({"title": GITHUB_PAT});
                v
            },
            "urgency",
        ),
    ];
    for (body, field) in cases {
        let hit = mc::secrets::scan_json(&body).unwrap();
        assert_eq!(hit.field, field);
        let (code, out, all) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!((code, out["field"].as_str()), (2, Some(field)), "{out}");
        assert!(!all.contains(OPAQUE), "{field}: echoed in {all}");
        assert!(!all.contains("R7bX2mQ9kLp4Zt8vWc3nYj6"), "{all}");
    }
}

#[test]
fn event_ids_and_outcome_notes_are_validated() {
    let (_tmp, dir) = populated();
    let before = export(&dir);
    let base = || {
        event(
            "e-100",
            EventType::Start,
            Some("R-2"),
            EventStatus::New,
            "2026-12-02T11:00:00Z",
        )
    };
    let mut cases: Vec<(Event, &str)> = Vec::new();
    for bad_id in [
        GITHUB_PAT.to_string(),
        "has space".into(),
        "x".repeat(65),
        String::new(),
        "é".into(),
    ] {
        let mut e = base();
        e.id = bad_id;
        cases.push((e, "id"));
    }
    for note in [
        format!("posted with {GITHUB_PAT}"),
        "two\nlines".into(),
        "x".repeat(301),
    ] {
        let mut e = event(
            "e-101",
            EventType::Done,
            Some("R-7"),
            EventStatus::Closed,
            "2026-12-02T11:00:00Z",
        );
        e.outcome.as_mut().unwrap().note = Some(note);
        cases.push((e, "outcome.note"));
    }
    for (e, field) in cases {
        assert_eq!(rejected_field(try_write(&dir, |tx| e.insert(tx))), field);
    }
    let mut m = reply("m-1", Some("Q-1"), "e1");
    m.id = GITHUB_PAT.into();
    assert_eq!(rejected_field(try_write(&dir, |tx| m.insert(tx))), "id");
    assert_eq!(export(&dir), before);
}

#[test]
fn a_blocker_can_target_a_decided_question() {
    let (_tmp, dir) = fresh();
    let mut s = Store::open(&dir).unwrap();
    s.write(|tx, _| {
        item(
            "Q-1",
            Kind::Question,
            State::Decided,
            1,
            "2026-12-02T09:00:00Z",
        )
        .insert(tx)?;
        item("R-2", Kind::Review, State::Done, 2, "2026-12-02T09:00:00Z").insert(tx)?;
        Ok(())
    })
    .unwrap();
    drop(s);
    let mut b = add_body("do", "Needs you in the terminal: approve the push");
    b["blocks"] = json!("Q-1");
    let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["blocks"], "Q-1");
    assert_sound(&dir);
    b["blocks"] = json!("R-2");
    let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!((code, out["field"].as_str()), (2, Some("blocks")), "{out}");
}

#[test]
fn a_reply_outside_a_transaction_is_refused() {
    let (_tmp, dir) = populated();
    let before = export(&dir);
    let s = Store::open(&dir).unwrap();
    let r = reply("m9", Some("Q-1"), "e1").insert(s.conn());
    assert!(
        matches!(r, Err(Error::Other(ref m)) if m.contains("transaction")),
        "{r:?}"
    );
    assert_eq!(export(&dir), before);
}

#[test]
fn a_failed_event_close_after_the_reply_saves_nothing() {
    let (_tmp, dir) = populated();
    // Make the close itself fail, after the reply row is inserted.
    raw(&dir)
        .execute_batch(
            "CREATE TRIGGER refuse_close BEFORE UPDATE OF status ON events \
             WHEN NEW.id = 'e1' BEGIN SELECT RAISE(ABORT, 'close refused'); END;",
        )
        .unwrap();
    let before = export(&dir);
    let r = try_write(&dir, |tx| reply("m9", Some("Q-1"), "e1").insert(tx));
    assert!(r.is_err(), "{r:?}");
    assert_eq!(
        export(&dir),
        before,
        "the reply was kept without its event close"
    );
    let n: i64 = raw(&dir)
        .query_row("SELECT count(*) FROM messages WHERE id = 'm9'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0);
}
