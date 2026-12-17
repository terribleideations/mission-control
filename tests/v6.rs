//! Schema v6 (the second copy): the agent's stored value `gilfoyle` becomes the role
//! `chief-of-staff`, in `items.added_by` and `messages.sender`, and the settings key
//! `gilfoyle_state` becomes `agent_state`. Every row is kept, with its rowid and
//! `content_rev`, and no event is written.

mod common;

use std::path::Path;

use common::*;
use mc::model::{AddedBy, EventStatus, EventType, Kind, State};
use rusqlite::types::Value as V;
use serde_json::json;

/// A store built by schemas v1 to v5: the agent's items and the user's, one at content_rev 3,
/// a message from each (the agent's with a picture, answering the user's event), and the
/// agent's state in settings.
fn v5_store(dir: &Path) {
    for f in ["mc.db", "mc.db-wal", "mc.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let mut conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .unwrap();
    for m in &mc::schema::migrations()[..5] {
        conn.execute_batch(m).unwrap();
    }
    conn.pragma_update(None, "user_version", 5).unwrap();
    let c = conn.transaction().unwrap();
    insert_v5_item(
        &c,
        &item(
            "Q-1",
            Kind::Question,
            State::Open,
            1,
            "2026-12-01T10:00:00Z",
        ),
    );
    let mut mine = item("D-2", Kind::Do, State::Open, 2, "2026-12-01T11:00:00Z");
    mine.added_by = AddedBy::User;
    insert_v5_item(&c, &mine);
    insert_v5_item(
        &c,
        &item("D-3", Kind::Do, State::Done, 3, "2026-12-01T12:00:00Z"),
    );
    c.execute("UPDATE items SET content_rev = 3 WHERE id = 'Q-1'", [])
        .unwrap();
    event(
        "ev-1",
        EventType::Message,
        Some("Q-1"),
        EventStatus::Closed,
        "2026-12-01T10:05:00Z",
    )
    .insert(&c)
    .unwrap();
    c.execute_batch(
        "INSERT INTO messages (id, at, sender, item_id, text, event_id) \
         VALUES ('m-1', '2026-12-01T10:05:00.000Z', 'user', 'Q-1', 'Ask Gilfoyle', 'ev-1'); \
         INSERT INTO messages (id, at, sender, item_id, text, answers, images) \
         VALUES ('m-2', '2026-12-01T10:06:00.000Z', 'gilfoyle', 'Q-1', 'Gilfoyle here', 'ev-1', \
                 '[\"0123456789abcdef0123456789abcdef.png\"]'); \
         INSERT INTO messages (id, at, sender, text) \
         VALUES ('m-3', '2026-12-01T10:07:00.000Z', 'gilfoyle', 'general');",
    )
    .unwrap();
    mc::store::set_setting(&c, mc::schema::keys::ITEM_SEQ, &json!(3)).unwrap();
    mc::store::set_setting(
        &c,
        "gilfoyle_state",
        &json!({ "state": "idle", "known": true, "at": "2026-12-01T10:00:00.000Z" }),
    )
    .unwrap();
    // v5 has no chief-of-staff.
    assert!(
        c.execute(
            "UPDATE items SET added_by = 'chief-of-staff' WHERE id = 'Q-1'",
            []
        )
        .is_err()
    );
    c.commit().unwrap();
}

fn table(db: &Path, sql: &str) -> Vec<Vec<V>> {
    let c = rusqlite::Connection::open(db).unwrap();
    let mut stmt = c.prepare(sql).unwrap();
    let n = stmt.column_count();
    stmt.query_map([], |r| (0..n).map(|i| r.get::<_, V>(i)).collect())
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

const ITEMS: &str = "SELECT rowid, * FROM items ORDER BY rowid";
const MESSAGES: &str = "SELECT rowid, * FROM messages ORDER BY rowid";
const EVENTS: &str = "SELECT rowid, * FROM events ORDER BY rowid";
const SETTINGS: &str = "SELECT * FROM settings ORDER BY key";

#[test]
fn a_v5_store_migrates_to_v6_renaming_only_the_agents_value() {
    let (_t, dir) = fresh();
    v5_store(&dir);
    let db = dir.join("mc.db");
    let (items, messages, events, settings) = (
        table(&db, ITEMS),
        table(&db, MESSAGES),
        table(&db, EVENTS),
        table(&db, SETTINGS),
    );
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 0, "{out}");
    let version: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    // `mc check` migrates all the way; v7 (focus mode) changes none of these rows.
    assert_eq!(version, mc::schema::current_version());
    assert_eq!(
        table(&db, ITEMS),
        v6_renamed_values(&items),
        "items: only added_by"
    );
    assert_eq!(
        table(&db, MESSAGES),
        v6_renamed_values(&messages),
        "messages: only the sender; text and pictures kept"
    );
    assert_eq!(table(&db, EVENTS), events, "no event written or changed");
    assert_eq!(
        table(&db, SETTINGS),
        v6_renamed_values(&settings),
        "the agent's state under its new key"
    );
    // What changed, said plainly.
    assert_eq!(
        table(
            &db,
            "SELECT id, added_by, content_rev FROM items ORDER BY id"
        ),
        [
            ["D-2", "user"],
            ["D-3", "chief-of-staff"],
            ["Q-1", "chief-of-staff"],
        ]
        .iter()
        .zip([1, 1, 3])
        .map(|([id, by], rev)| vec![
            V::Text((*id).into()),
            V::Text((*by).into()),
            V::Integer(rev)
        ])
        .collect::<Vec<_>>()
    );
    assert_eq!(
        table(&db, "SELECT sender, text FROM messages ORDER BY rowid"),
        [
            ("user", "Ask Gilfoyle"),
            ("chief-of-staff", "Gilfoyle here"),
            ("chief-of-staff", "general"),
        ]
        .map(|(s, t)| vec![V::Text(s.into()), V::Text(t.into())])
    );
    // The backup is the v5 store as it was.
    let copies: Vec<_> = std::fs::read_dir(dir.join("backups"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("pre-v{}-", mc::schema::current_version()))
        })
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(table(&copies[0], ITEMS), items);
    assert_eq!(table(&copies[0], MESSAGES), messages);
    // References enforced and clean; the new CHECKs hold; the content trigger is back.
    let c = rusqlite::Connection::open(&db).unwrap();
    c.pragma_update(None, "foreign_keys", true).unwrap();
    let broken: i64 = c
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(broken, 0);
    assert!(
        c.execute("DELETE FROM events WHERE id = 'ev-1'", [])
            .is_err(),
        "messages still reference events"
    );
    assert!(
        c.execute(
            "UPDATE items SET added_by = 'gilfoyle' WHERE id = 'D-2'",
            []
        )
        .is_err()
    );
    assert!(
        c.execute(
            "UPDATE messages SET sender = 'gilfoyle' WHERE id = 'm-1'",
            []
        )
        .is_err()
    );
    assert!(
        c.execute("UPDATE messages SET images = 'x' WHERE id = 'm-1'", [])
            .is_err(),
        "the images CHECK is kept"
    );
    c.execute("UPDATE items SET title = 'Changed' WHERE id = 'Q-1'", [])
        .unwrap();
    let rev: i64 = c
        .query_row("SELECT content_rev FROM items WHERE id = 'Q-1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(rev, 4, "the content trigger counts changes again");
    drop(c);
    // The page and mc read the renamed values.
    let (code, out) = mc(&dir, &["item", "show", "Q-1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["addedBy"], "chief-of-staff");
    let (code, out) = mc(&dir, &["status", "--port", "1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["agent"]["state"], "idle");
    assert_sound(&dir);
}

#[test]
fn an_import_refuses_the_old_value() {
    let (_t, dir) = fresh();
    let mut body = add_body("do", "Old task");
    body["addedBy"] = json!("gilfoyle");
    let (code, out, _) = mc_in(&dir, &["item", "add", "--import"], &body.to_string());
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "addedBy");
    body["addedBy"] = json!("chief-of-staff");
    let (code, out, _) = mc_in(&dir, &["item", "add", "--import"], &body.to_string());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["addedBy"], "chief-of-staff");
}
