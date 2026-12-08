//! `mc check`: passes on sound stores, and names each broken invariant. Bad rows are written
//! with plain rusqlite, around the Store, with CHECK constraints and foreign keys switched off.

mod common;

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use common::*;
use mc::Store;

/// Applies `sql` to the store's database directly, bypassing every CHECK and foreign key.
fn corrupt(dir: &Path, sql: &str) {
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute_batch("PRAGMA ignore_check_constraints = ON; PRAGMA foreign_keys = OFF;")
        .unwrap();
    c.execute_batch(sql)
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn problems(dir: &Path) -> Vec<String> {
    mc::check::check_dir(dir, &mc::config::default_link_hosts()).unwrap()
}

#[test]
fn passes_on_fresh_and_populated_store() {
    let (_tmp, dir) = tmp_state();
    assert_eq!(mc(&dir, &["init"]).0, 0);
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(
        (code, out.clone()),
        (0, serde_json::json!({"ok": true})),
        "{out}"
    );

    let (_tmp2, dir2) = populated();
    let (code, out) = mc(&dir2, &["check"]);
    assert_eq!(
        (code, out.clone()),
        (0, serde_json::json!({"ok": true})),
        "{out}"
    );
}

const T: &str = "2026-12-02T09:00:00.000Z";

#[test]
fn names_each_broken_invariant() {
    let cases: Vec<(String, &str)> = vec![
        // Enum values.
        ("UPDATE items SET kind = 'task' WHERE id = 'Q-1'".into(), "item Q-1: invalid kind"),
        ("UPDATE items SET state = 'paused' WHERE id = 'R-2'".into(), "item R-2: invalid state"),
        ("UPDATE items SET urgency_level = 'asap' WHERE id = 'Q-1'".into(), "item Q-1: invalid urgency_level"),
        ("UPDATE items SET added_by = 'bot' WHERE id = 'Q-1'".into(), "item Q-1: invalid added_by"),
        ("UPDATE items SET decision_via = 'email' WHERE id = 'Q-6'".into(), "item Q-6: invalid decision_via"),
        ("UPDATE events SET type = 'nudge' WHERE id = 'e2'".into(), "event e2: invalid type"),
        ("UPDATE events SET status = 'lost' WHERE id = 'e1'".into(), "event e1: invalid status"),
        ("UPDATE events SET device = 'tv' WHERE id = 'e1'".into(), "event e1: invalid device"),
        ("UPDATE events SET outcome_kind = 'maybe' WHERE id = 'e5'".into(), "event e5: invalid outcome_kind"),
        ("UPDATE messages SET sender = 'bot' WHERE id = 'm1'".into(), "message m1: invalid sender"),
        ("UPDATE sessions SET client = 'tv' WHERE id = 's1'".into(), "session s1: invalid client"),
        // Rank.
        ("UPDATE items SET rank = 1 WHERE id = 'R-2'".into(), "rank 1 is shared by items Q-1 and R-2"),
        ("UPDATE items SET rank = 9 WHERE id = 'D-5'".into(), "expected 1..5 with no gaps"),
        // blocks.
        ("UPDATE items SET blocks = 'Q-99' WHERE id = 'D-5'".into(), "item D-5: blocks an item that does not exist"),
        ("UPDATE items SET blocks = 'D-5' WHERE id = 'D-5'".into(), "item D-5: blocks itself"),
        // Question-only fields.
        ("UPDATE items SET ask = 'why?' WHERE id = 'R-2'".into(), "item R-2: ask is set on a review"),
        ("UPDATE items SET options = '[]' WHERE id = 'D-4'".into(), "item D-4: options is set on a do"),
        ("UPDATE items SET ask = NULL WHERE id = 'Q-1'".into(), "item Q-1: question without ask"),
        // Decision.
        (format!("UPDATE items SET decision_text = 'y', decision_at = '{T}', decision_via = 'option' WHERE id = 'Q-1'"),
            "item Q-1: decision set while open"),
        ("UPDATE items SET decision_text = NULL, decision_at = NULL, decision_via = NULL WHERE id = 'Q-6'".into(),
            "item Q-6: decided without a decision"),
        ("UPDATE items SET decision_via = NULL WHERE id = 'Q-6'".into(), "item Q-6: decision is incomplete"),
        // closed_at iff closed.
        ("UPDATE items SET closed_at = NULL WHERE id = 'R-7'".into(), "item R-7: done but closed_at is not set"),
        (format!("UPDATE items SET closed_at = '{T}' WHERE id = 'Q-1'"), "item Q-1: open but closed_at is set"),
        ("UPDATE items SET defer_until = NULL WHERE id = 'D-3'".into(), "item D-3: deferred without defer_until"),
        // Times and JSON columns.
        ("UPDATE items SET updated_at = 'yesterday' WHERE id = 'Q-1'".into(), "item Q-1: updated_at is not a stored UTC time"),
        ("UPDATE events SET at = '2026-12-02T09:00:00Z' WHERE id = 'e1'".into(), "event e1: at is not a stored UTC time"),
        ("UPDATE items SET links = '{}' WHERE id = 'Q-1'".into(), "item Q-1: links is not a list"),
        ("UPDATE items SET options = '[{\"id\":\"a\",\"label\":\"a\"},{\"id\":\"b\",\"label\":\"b\"},{\"id\":\"c\",\"label\":\"c\"},{\"id\":\"d\",\"label\":\"d\"},{\"id\":\"e\",\"label\":\"e\"}]' WHERE id = 'Q-1'".into(),
            "item Q-1: 5 options, at most 4"),
        // Event status and outcome.
        ("UPDATE events SET outcome_kind = NULL, outcome_at = NULL, outcome_note = NULL WHERE id = 'e5'".into(),
            "event e5: closed without an outcome"),
        (format!("UPDATE events SET outcome_kind = 'applied', outcome_at = '{T}' WHERE id = 'e1'"),
            "event e1: new but has an outcome"),
        ("UPDATE events SET closed_at = NULL WHERE id = 'e5'".into(), "event e5: closed but closed_at is not set"),
        (format!("UPDATE events SET closed_at = '{T}' WHERE id = 'e2'"), "event e2: delivered but closed_at is set"),
        ("UPDATE events SET started_at = NULL WHERE id = 'e3'".into(), "event e3: started but started_at is not set"),
        (format!("UPDATE events SET started_at = '{T}' WHERE id = 'e1'"), "event e1: new but started_at is set"),
        // Event shape.
        ("UPDATE events SET item_id = NULL WHERE id = 'e2'".into(), "event e2: start without itemId"),
        ("UPDATE events SET item_id = 'Q-1' WHERE id = 'e7'".into(), "event e7: add event names Q-1, which the user did not add"),
        ("UPDATE events SET item_id = NULL WHERE id = 'e7'".into(), "event e7: add without itemId"),
        ("UPDATE events SET item_id = 'Q-99' WHERE id = 'e1'".into(), "event e1: itemId points to an item that does not exist"),
        ("UPDATE events SET payload = '{\"x\":1}' WHERE id = 'e1'".into(), "event e1: payload does not fit type message"),
        // A rank event's level must be a level (slice 7).
        ("UPDATE events SET type = 'rank', payload = '{\"level\":\"soon\",\"from\":1,\"to\":2}' WHERE id = 'e2'".into(), "event e2: payload does not fit type rank"),
        ("UPDATE events SET device = NULL WHERE id = 'e1'".into(), "event e1: message without device"),
        ("UPDATE events SET stuck = 7 WHERE id = 'e1'".into(), "event e1: stuck must be 0 or 1"),
        // Messages and settings.
        ("UPDATE messages SET item_id = 'Q-99' WHERE id = 'm1'".into(), "message m1: itemId points to an item that does not exist"),
        ("UPDATE messages SET answers = 'e99' WHERE id = 'm2'".into(), "message m2: answers event e99, which does not exist"),
        ("UPDATE settings SET value = 'not json' WHERE key = 'last_page_activity'".into(), "setting last_page_activity: value is not JSON"),
        // Item content, as a write validates it.
        ("UPDATE items SET links = '[{\"label\":\"x\",\"url\":\"https://github.com.evil.com/\"}]' WHERE id = 'Q-1'".into(),
            "item Q-1: links[0].url host is not allowed"),
        ("UPDATE items SET options = '[{\"id\":\"a\",\"label\":\"A\"},{\"id\":\"a\",\"label\":\"B\"}]' WHERE id = 'Q-1'".into(),
            "item Q-1: options[1].id repeats an earlier option id"),
        ("UPDATE items SET title = '   ' WHERE id = 'Q-1'".into(), "item Q-1: title is required"),
        ("UPDATE items SET why = 'a' || char(10) || 'b' WHERE id = 'Q-1'".into(), "item Q-1: why must be one line"),
        // By rank, the levels never go back up (slice 7): each rank is the item's queue place.
        ("UPDATE items SET urgency_level = 'now' WHERE id = 'D-5'".into(),
            "item D-5 (now) has rank 5, after item D-4 (today) at rank 4: a level is out of order"),
        // A reply answers an event in its own thread, and that event is closed.
        ("UPDATE messages SET item_id = 'R-2' WHERE id = 'm2'".into(), "message m2: answers event e8 from another thread"),
        ("UPDATE events SET status = 'delivered', outcome_kind = NULL, outcome_at = NULL, closed_at = NULL WHERE id = 'e8'".into(),
            "message m2: answers event e8, which is not closed"),
        // A user's message records its own message or decide event, in its thread.
        ("UPDATE messages SET event_id = 'e2' WHERE id = 'm1'".into(), "message m1: records event e2, which is not a message or decide"),
        ("UPDATE messages SET item_id = 'R-2' WHERE id = 'm4'".into(), "message m4: records event e8 from another thread"),
        ("DELETE FROM messages WHERE id = 'm5'".into(), "event e3: decide with no message in the thread"),
    ];
    for (sql, want) in cases {
        let (_tmp, dir) = populated();
        corrupt(&dir, &sql);
        let got = problems(&dir);
        assert!(
            got.iter().any(|p| p.contains(want)),
            "after {sql}\nwanted a problem containing {want:?}\ngot {got:#?}"
        );
    }
}

#[test]
fn cli_reports_problems_with_exit_1() {
    let (_tmp, dir) = populated();
    corrupt(&dir, "UPDATE items SET kind = 'task' WHERE id = 'Q-1'");
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1);
    assert_eq!(out["ok"], false);
    let problems = out["problems"].as_array().unwrap();
    assert!(
        problems.iter().any(|p| p == "item Q-1: invalid kind"),
        "{out}"
    );
}

/// Overwrites `len` bytes at `offset` with 0xA5.
fn smash(file: &Path, offset: u64, len: usize) {
    let mut f = OpenOptions::new().write(true).open(file).unwrap();
    f.seek(SeekFrom::Start(offset)).unwrap();
    f.write_all(&vec![0xA5; len]).unwrap();
}

#[test]
fn fails_on_a_damaged_page() {
    let (_tmp, dir) = populated();
    // All handles are closed, so the WAL has been checkpointed into mc.db.
    assert!(!dir.join("mc.db-wal").exists());
    let db = dir.join("mc.db");
    let len = std::fs::metadata(&db).unwrap().len();
    assert!(len >= 3 * 4096, "db is {len} bytes");
    // Damage the items table's first page (v5 rebuilt the table, so look its page up).
    let root: u64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE type = 'table' AND name = 'items'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    smash(&db, (root - 1) * 4096 + 16, 2048);
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(out["ok"], false);
    assert!(!out["problems"].as_array().unwrap().is_empty());
}

#[test]
fn fails_on_a_damaged_header() {
    let (_tmp, dir) = populated();
    smash(&dir.join("mc.db"), 0, 100);
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(out["ok"], false);
    let first = out["problems"][0].as_str().unwrap();
    assert!(first.starts_with("cannot open store"), "{out}");
    // Opening a damaged store for anything else is refused too.
    assert!(Store::open(&dir).is_err());
}
