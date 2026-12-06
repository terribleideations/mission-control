//! The user's Reopen (`reopen` events): a closed item back to open, first in the queue, applied
//! by the hub at once and delivered to the agent like the other state actions. And schema v2,
//! which lets the events table hold it.

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::Store;
use mc::model::{EventStatus, EventType, Kind, State};
use serde_json::{Value, json};

/// Items as given; the ones not closed are ranked 1..n in order.
fn seed(dir: &Path, items: &[(&str, Kind, State)]) {
    Store::open(dir)
        .unwrap()
        .write(|tx, _| {
            let mut rank = 0;
            for (id, kind, state) in items {
                if !state.is_closed() {
                    rank += 1;
                }
                item(id, *kind, *state, rank.max(1), "2026-12-01T10:00:00Z").insert(tx)?;
            }
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(items.len()))
        })
        .unwrap();
}

async fn hub_with(items: &[(&str, Kind, State)]) -> (TestHub, String) {
    let (tmp, dir) = fresh();
    seed(&dir, items);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    (hub, token)
}

fn uuid(n: u32) -> String {
    format!("5e0c2a3b-0000-4000-8000-{n:012}")
}

fn ev(n: u32, t: &str, item: &str) -> Value {
    json!({ "id": uuid(n), "type": t, "itemId": item, "payload": {} })
}

/// The queue as (id, rank, level).
fn queue(hub: &TestHub) -> Vec<(String, i64, &'static str)> {
    mc::store::queue(hub.store().conn())
        .unwrap()
        .into_iter()
        .map(|it| (it.id, it.rank, it.urgency.level.as_str()))
        .collect()
}

fn stored(hub: &TestHub, id: &str) -> mc::model::Item {
    mc::store::item(hub.store().conn(), id).unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopen_puts_a_closed_item_first_in_the_queue_and_clears_its_close() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Done),
        ("Q-4", Kind::Question, State::Decided),
        ("D-5", Kind::Do, State::Dropped),
        ("D-6", Kind::Do, State::Withdrawn),
    ])
    .await;
    let r = hub.post("/events", &token, &ev(1, "reopen", "D-3")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["item"]["state"], "open");
    assert_eq!(v["item"]["rank"], 1);
    let it = stored(&hub, "D-3");
    assert_eq!(it.state, State::Open);
    assert_eq!(it.closed_at, None);
    assert_eq!(
        it.receipt, None,
        "the receipt belongs to the close it undoes"
    );
    assert_eq!(it.state_event.as_deref(), Some(uuid(1).as_str()));
    assert_eq!(
        queue(&hub),
        [
            ("D-3".to_string(), 1, "today"),
            ("D-1".to_string(), 2, "today"),
            ("D-2".to_string(), 3, "today")
        ]
    );
    // A decided question loses its decision (an open question has none; the thread keeps it).
    let r = hub.post("/events", &token, &ev(2, "reopen", "Q-4")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let q = stored(&hub, "Q-4");
    assert_eq!(
        (q.state, q.rank, q.decision.is_none()),
        (State::Open, 1, true)
    );
    // Dropped and withdrawn reopen too.
    for (n, id) in [(3, "D-5"), (4, "D-6")] {
        let r = hub.post("/events", &token, &ev(n, "reopen", id)).await;
        assert_eq!(r.status, 200, "{id}: {}", r.body);
        assert_eq!(stored(&hub, id).rank, 1);
    }
    let ranks: Vec<i64> = queue(&hub).iter().map(|q| q.1).collect();
    assert_eq!(ranks, (1..=6).collect::<Vec<_>>(), "dense ranks");
    // The event is saved new, for delivery, and mc inbox lists it.
    let (code, out) = mc(&hub.dir, &["inbox", "read"]);
    assert_eq!(code, 0, "{out}");
    let listed: Vec<&Value> = out["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "reopen")
        .collect();
    assert_eq!(listed.len(), 4, "{out}");
    assert!(
        listed
            .iter()
            .any(|e| e["id"] == json!(uuid(1)) && e["itemId"] == "D-3")
    );
    assert_sound(&hub.dir);
    // A repeat of the same event is saved once.
    let r = hub
        .post_raw(
            "/events",
            &token,
            &json!({ "id": uuid(1), "type": "reopen", "itemId": "D-3", "payload": {},
                     "seenVersion": 1 }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(stored(&hub, "D-3").rank, 4, "a repeat moves nothing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopen_needs_a_closed_item_and_put_back_never_reopens() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Doing),
        ("D-3", Kind::Do, State::Deferred),
        ("D-4", Kind::Do, State::Done),
    ])
    .await;
    let before = saved(&hub.dir);
    let mut n = 10;
    for (t, id, state) in [
        ("reopen", "D-1", "open"),
        ("reopen", "D-2", "doing"),
        ("reopen", "D-3", "deferred"),
        ("putback", "D-4", "done"),
    ] {
        n += 1;
        let r = hub.post("/events", &token, &ev(n, t, id)).await;
        assert_eq!(r.status, 409, "{t} on {id}: {}", r.body);
        let v = r.json();
        assert_eq!(v["refused"], true);
        assert!(v["reason"].as_str().unwrap().contains(state), "{v}");
    }
    assert_eq!(saved(&hub.dir), before, "a refusal saves nothing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reopen_against_a_stale_card_is_refused_and_needs_seen_version() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Done)]).await;
    // The card the user saw was an older revision.
    let stale = stored(&hub, "D-1").content_rev + 1;
    let r = hub
        .post_raw(
            "/events",
            &token,
            &json!({ "id": uuid(20), "type": "reopen", "itemId": "D-1", "payload": {},
                     "seenVersion": stale }),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["changed"], true);
    assert_eq!(stored(&hub, "D-1").state, State::Done);
    // Without seenVersion: 400, field seenVersion.
    let r = hub
        .post_raw(
            "/events",
            &token,
            &json!({ "id": uuid(21), "type": "reopen", "itemId": "D-1", "payload": {} }),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "seenVersion");
    // A payload is not allowed.
    let r = hub
        .post(
            "/events",
            &token,
            &json!({ "id": uuid(22), "type": "reopen", "itemId": "D-1",
                     "payload": { "why": "x" } }),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "payload");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_reopen_an_older_done_is_superseded() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    let r = hub.post("/events", &token, &ev(30, "done", "D-1")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = hub.post("/events", &token, &ev(31, "reopen", "D-1")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The agent's late receipt for the Done does not close the reopened item.
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "close", "D-1", "--answers", &uuid(30)],
        &json!({ "state": "done", "receipt": "merged" }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "answers", "{out}");
    assert_eq!(stored(&hub, "D-1").state, State::Open);
    // Nor can the Done be started any more.
    let (code, out) = mc(&hub.dir, &["inbox", "start", &uuid(30)]);
    assert_eq!(code, 4, "{out}");
    assert_eq!(out["status"], "superseded", "{out}");
    // The reopen itself is the agent's to close, applied.
    let (code, out) = mc(
        &hub.dir,
        &["inbox", "close", &uuid(31), "--outcome", "applied"],
    );
    assert_eq!(code, 0, "{out}");
    assert_sound(&hub.dir);
}

/// Every row of every table, as raw SQLite values, read straight from a database file (no
/// migration). Only v1's columns: a later migration may add columns (v3: messages.images),
/// and what is checked here is that v1's rows are kept.
fn dump(db: &Path) -> Vec<String> {
    let v1 = rusqlite::Connection::open_in_memory().unwrap();
    v1.execute_batch(&mc::schema::migrations()[0]).unwrap();
    let c = rusqlite::Connection::open(db).unwrap();
    let mut out = Vec::new();
    for t in [
        "items",
        "events",
        "messages",
        "sessions",
        "pair_codes",
        "settings",
    ] {
        let cols: Vec<String> = v1
            .prepare(&format!("SELECT * FROM {t}"))
            .unwrap()
            .column_names()
            .iter()
            .map(|c| c.to_string())
            // v5 (slice 7) dropped items.ranked.
            .filter(|c| c != "ranked")
            .collect();
        let mut stmt = c
            .prepare(&format!(
                "SELECT {} FROM {t} ORDER BY rowid",
                cols.join(", ")
            ))
            .unwrap();
        let n = stmt.column_count();
        let rows = stmt
            .query_map([], |r| {
                (0..n)
                    .map(|i| r.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap();
        for row in rows {
            out.push(format!("{t}: {:?}", row.unwrap()));
        }
    }
    out
}

fn user_version(db: &Path) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

fn pre_migration_backups(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir.join("backups"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            // Named by the version it migrates to: this binary's.
            n.starts_with(&format!("pre-v{}-", mc::schema::current_version())) && n.ends_with(".db")
        })
        .collect()
}

/// Replaces a fresh store's database with one built by schema v1 (before reopen and rank) and
/// fills it: an item whose done event is its state_event, a message event with the user's
/// message and the agent's reply to it. Returns the connection that wrote it, still open, in
/// WAL mode with automatic checkpoints off, so the rows can be left as WAL frames.
fn v1_store(dir: &Path) -> rusqlite::Connection {
    for f in ["mc.db", "mc.db-wal", "mc.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let mut conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    conn.execute_batch(&mc::schema::migrations()[0]).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    let c = conn.transaction().unwrap();
    // The item and its done event name each other: the item first, then its state_event.
    insert_old_item(
        &c,
        &item("D-1", Kind::Do, State::Done, 1, "2026-12-01T10:00:00Z"),
    );
    event(
        "ev-1",
        EventType::Done,
        Some("D-1"),
        EventStatus::Closed,
        "2026-12-01T10:00:00Z",
    )
    .insert(&c)
    .unwrap();
    event(
        "ev-2",
        EventType::Message,
        Some("D-1"),
        EventStatus::Closed,
        "2026-12-01T10:01:00Z",
    )
    .insert(&c)
    .unwrap();
    c.execute("UPDATE items SET state_event = 'ev-1' WHERE id = 'D-1'", [])
        .unwrap();
    // The user's message, as v1 stored it (written by hand: the model writes the newest
    // schema's columns).
    c.execute(
        "INSERT INTO messages (id, at, sender, item_id, text, event_id) \
         VALUES ('msg-1', '2026-12-01T10:01:00.000Z', 'user', 'D-1', 'what about staging?', 'ev-2')",
        [],
    )
    .unwrap();
    // The agent's reply to it (answers references events too).
    c.execute(
        "INSERT INTO messages (id, at, sender, item_id, text, answers) \
         VALUES ('msg-2', '2026-12-01T10:02:00.000Z', 'gilfoyle', 'D-1', 'fine', 'ev-2')",
        [],
    )
    .unwrap();
    mc::store::set_setting(&c, mc::schema::keys::ITEM_SEQ, &json!(1)).unwrap();
    let broken: i64 = c
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(broken, 0);
    // v1 has no reopen and no rank.
    for t in ["reopen", "rank"] {
        assert!(
            c.execute(
                &format!("UPDATE events SET type = '{t}' WHERE id = 'ev-1'"),
                []
            )
            .is_err()
        );
    }
    c.commit().unwrap();
    conn
}

/// After migrating: references point at the new events table and are enforced, the indexes
/// are back, the new types are accepted.
fn assert_v2(dir: &Path) {
    assert_eq!(
        user_version(&dir.join("mc.db")),
        mc::schema::current_version()
    );
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.pragma_update(None, "foreign_keys", true).unwrap();
    let broken: i64 = c
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(broken, 0, "foreign_key_check is clean");
    let schema: String = c
        .query_row(
            "SELECT group_concat(sql, ' ') FROM sqlite_schema WHERE sql IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!schema.contains("events_new"), "{schema}");
    assert!(
        schema.contains("events_open") && schema.contains("events_item"),
        "{schema}"
    );
    assert!(
        c.execute(
            "UPDATE items SET state_event = 'no-such-event' WHERE id = 'D-1'",
            []
        )
        .is_err(),
        "items.state_event is still enforced"
    );
    assert!(
        c.execute("DELETE FROM events WHERE id = 'ev-2'", [])
            .is_err(),
        "messages still reference events"
    );
    c.execute("UPDATE events SET type = 'reopen' WHERE id = 'ev-1'", [])
        .unwrap();
    c.execute("UPDATE events SET type = 'rank' WHERE id = 'ev-1'", [])
        .unwrap();
}

/// A store built by schema v1 migrates to v2 on open: a checked backup first, then every row
/// and reference kept, foreign_key_check clean, reopen and rank accepted.
#[test]
fn a_v1_store_migrates_and_keeps_its_rows_and_references() {
    let (_tmp, dir) = fresh();
    drop(v1_store(&dir));
    let db = dir.join("mc.db");
    let before = dump(&db);
    assert_eq!(user_version(&db), 1);

    let store = Store::open(&dir).unwrap();
    let fk: bool = store
        .conn()
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert!(fk, "foreign keys are back on");
    drop(store);
    assert_eq!(dump(&db), v6_renamed(&before), "every row kept");
    assert_sound(&dir);

    // The backup: one copy of the v1 store, private, sound.
    let copies = pre_migration_backups(&dir);
    assert_eq!(copies.len(), 1, "{copies:?}");
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&copies[0]).unwrap().permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(user_version(&copies[0]), 1);
    assert_eq!(dump(&copies[0]), before, "the backup holds the v1 rows");
    assert_v2(&dir);
}

/// Rows still in the WAL (not checkpointed into mc.db) are migrated, and are in the backup.
#[test]
fn a_v1_store_with_wal_frames_pending_migrates_them() {
    let (_tmp, dir) = fresh();
    let writer = v1_store(&dir);
    let wal = std::fs::metadata(dir.join("mc.db-wal")).unwrap().len();
    assert!(wal > 0, "the rows are WAL frames");
    let before = dump(&dir.join("mc.db"));
    assert!(before.iter().any(|r| r.contains("msg-2")), "{before:?}");

    let store = Store::open(&dir).unwrap();
    drop(store);
    drop(writer);
    assert_eq!(dump(&dir.join("mc.db")), v6_renamed(&before));
    let copies = pre_migration_backups(&dir);
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(
        dump(&copies[0]),
        before,
        "the backup includes the WAL frames"
    );
    assert_sound(&dir);
    assert_v2(&dir);
}

/// A v2 store opens without migrating again: no second backup, the same schema. And mc check
/// is the upgrade step: on a v1 store it migrates, then checks.
#[test]
fn a_migrated_store_is_not_migrated_again_and_mc_check_migrates() {
    let (_tmp, dir) = fresh();
    drop(v1_store(&dir));
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        user_version(&dir.join("mc.db")),
        mc::schema::current_version()
    );
    assert_eq!(pre_migration_backups(&dir).len(), 1);
    let schema = |d: &Path| -> String {
        rusqlite::Connection::open(d.join("mc.db"))
            .unwrap()
            .query_row(
                "SELECT group_concat(sql, ' ') FROM sqlite_schema WHERE sql IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let once = schema(&dir);
    for _ in 0..2 {
        drop(Store::open(&dir).unwrap());
        let (code, out) = mc(&dir, &["check"]);
        assert_eq!(code, 0, "{out}");
    }
    assert_eq!(pre_migration_backups(&dir).len(), 1, "no second migration");
    assert_eq!(schema(&dir), once);
    assert_v2(&dir);
}

/// A fresh store is built at v2 directly, with no backup (there is nothing to keep).
#[test]
fn a_fresh_store_starts_at_v2_without_a_backup() {
    let (_tmp, dir) = fresh();
    assert_eq!(
        user_version(&dir.join("mc.db")),
        mc::schema::current_version()
    );
    assert!(pre_migration_backups(&dir).is_empty());
}
