//! Slice 7: the queue grouped by level. Schema v5 (the `eventually` level, `ranked` dropped,
//! `urgency_by_user` added, ranks renumbered into level order) and where items land on
//! promote, Bring and Reopen.

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::model::{AddedBy, EventStatus, EventType, Kind, State, UrgencyLevel};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// The migration from v4

/// A store built by schemas v1 to v4 with the queue of the live store before slice 7: ranked
/// items in rank order, then unranked ones (the user's adds) oldest first, levels mixed.
///
/// v4 order, levels out of order: D-2 whenever (doing), D-1 today, D-3 now, D-6 whenever
/// (deferred) | unranked, oldest first whatever their rank: D-5 whenever (07:00, rank 6), D-4
/// today (08:00, rank 7), D-9 whenever (09:00, rank 5). Closed D-7 at rank 8, waiting W-8 at
/// rank 2.
fn v4_store(dir: &Path) {
    for f in ["mc.db", "mc.db-wal", "mc.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let mut conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .unwrap();
    for m in &mc::schema::migrations()[..4] {
        conn.execute_batch(m).unwrap();
    }
    conn.pragma_update(None, "user_version", 4).unwrap();
    let c = conn.transaction().unwrap();
    use UrgencyLevel as L;
    #[rustfmt::skip]
    let rows: [(&str, L, State, i64, bool, &str); 9] = [
        ("D-1", L::Today, State::Open, 2, true, "2026-12-01T10:00:00Z"),
        ("D-2", L::Whenever, State::Doing, 1, true, "2026-12-01T10:00:00Z"),
        ("D-3", L::Now, State::Open, 3, true, "2026-12-01T10:00:00Z"),
        ("D-6", L::Whenever, State::Deferred, 4, true, "2026-12-01T10:00:00Z"),
        ("D-4", L::Today, State::Open, 7, false, "2026-12-02T08:00:00Z"),
        ("D-5", L::Whenever, State::Open, 6, false, "2026-12-02T07:00:00Z"),
        ("D-9", L::Whenever, State::Open, 5, false, "2026-12-02T09:00:00Z"),
        ("D-7", L::Today, State::Done, 8, true, "2026-12-01T10:00:00Z"),
        ("W-8", L::Today, State::Waiting, 2, true, "2026-12-01T10:00:00Z"),
    ];
    for (id, level, state, rank, ranked, at) in rows {
        let mut it = item(id, Kind::Do, state, rank, at);
        it.urgency.level = level;
        if !ranked {
            it.added_by = AddedBy::User;
            it.urgency.reason = None;
        }
        insert_v4_item(&c, &it, ranked);
    }
    event(
        "ev-1",
        EventType::Add,
        Some("D-4"),
        EventStatus::Closed,
        "2026-12-02T08:00:00Z",
    )
    .insert(&c)
    .unwrap();
    // D-1 was alerted when it was now (since lowered to today); D-3 is now and never alerted.
    c.execute(
        "UPDATE items SET alerted_at = '2026-12-01T11:00:00.000Z' WHERE id = 'D-1'",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO messages (id, at, sender, item_id, text) \
         VALUES ('m-1', '2026-12-01T11:00:00.000Z', 'user', 'D-2', 'on it')",
        [],
    )
    .unwrap();
    mc::store::set_setting(&c, mc::schema::keys::ITEM_SEQ, &json!(9)).unwrap();
    // v4 has no eventually.
    assert!(
        c.execute(
            "UPDATE items SET urgency_level = 'eventually' WHERE id = 'D-1'",
            []
        )
        .is_err()
    );
    c.commit().unwrap();
}

fn table(db: &Path, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let c = rusqlite::Connection::open(db).unwrap();
    let mut stmt = c.prepare(sql).unwrap();
    let n = stmt.column_count();
    stmt.query_map([], |r| {
        (0..n)
            .map(|i| r.get::<_, rusqlite::types::Value>(i))
            .collect::<rusqlite::Result<Vec<_>>>()
    })
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

#[test]
fn a_v4_store_migrates_to_v5_in_level_order_keeping_each_levels_order() {
    let (_t, dir) = fresh();
    v4_store(&dir);
    let db = dir.join("mc.db");
    // Every column but rank and ranked, before and after.
    let kept = V4_ITEM_COLUMNS.replace("rank, ranked, ", "");
    let before = table(&db, &format!("SELECT {kept} FROM items ORDER BY rowid"));
    // The v4 queue order (ranked by rank, then unranked oldest first), with each item's level.
    let v4_order = table(
        &db,
        "SELECT id, urgency_level FROM items WHERE state IN ('open', 'doing', 'deferred') \
         ORDER BY ranked DESC, CASE WHEN ranked = 1 THEN rank END, created_at, id",
    );
    let events = table(&db, "SELECT * FROM events ORDER BY rowid");
    let messages = table(&db, "SELECT * FROM messages ORDER BY rowid");
    let alerted = table(&db, "SELECT id, alerted_at FROM items ORDER BY id");
    // mc check is the upgrade step (packaging/launchd/README.md).
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 0, "{out}");
    let version: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, mc::schema::current_version());
    assert_eq!(
        table(&db, &format!("SELECT {kept} FROM items ORDER BY rowid")),
        v6_renamed_values(&before),
        "every row kept, versions and times unchanged (v6: the agent's value renamed)"
    );
    assert_eq!(
        table(&db, "SELECT * FROM events ORDER BY rowid"),
        events,
        "no events written"
    );
    assert_eq!(
        table(&db, "SELECT * FROM messages ORDER BY rowid"),
        messages,
        "messages unchanged"
    );
    // No alert raised: D-3 at now stays unalerted, D-1 keeps its old alert time.
    let alerted_after = table(&db, "SELECT id, alerted_at FROM items ORDER BY id");
    assert_eq!(alerted_after, alerted, "no alerted_at changed");
    assert_eq!(
        alerted_after
            .iter()
            .filter(|r| r[1] != rusqlite::types::Value::Null)
            .count(),
        1,
        "only D-1's old alert"
    );
    // Ranks renumbered into level order; inside a level, the order they had (ranked by rank,
    // then unranked oldest first). Closed and waiting items keep theirs.
    let ranks: Vec<(String, i64)> = table(&db, "SELECT id, rank FROM items ORDER BY id")
        .into_iter()
        .map(|r| match (&r[0], &r[1]) {
            (rusqlite::types::Value::Text(id), rusqlite::types::Value::Integer(n)) => {
                (id.clone(), *n)
            }
            other => panic!("{other:?}"),
        })
        .collect();
    let want = [
        ("D-1", 2),
        ("D-2", 4),
        ("D-3", 1),
        ("D-4", 3),
        ("D-5", 6),
        ("D-6", 5),
        ("D-7", 8),
        ("D-9", 7),
        ("W-8", 2),
    ];
    assert_eq!(
        ranks,
        want.map(|(id, n)| (id.to_string(), n)).to_vec(),
        "now D-3 | today D-1 D-4 | whenever D-2 D-6 D-5 D-9"
    );
    assert_eq!(
        queue_ids(&dir),
        ["D-3", "D-1", "D-4", "D-2", "D-6", "D-5", "D-9"]
    );
    // Inside each level the order is the one v4 had, doing and deferred items included.
    let level_of = |r: &Vec<rusqlite::types::Value>| format!("{:?}", r[1]);
    let v5_order = table(
        &db,
        "SELECT id, urgency_level FROM items WHERE state IN ('open', 'doing', 'deferred') \
         ORDER BY rank",
    );
    for l in ["now", "today", "whenever", "eventually"] {
        let want = format!("{:?}", rusqlite::types::Value::Text(l.into()));
        let ids = |rows: &Vec<Vec<rusqlite::types::Value>>| {
            rows.iter()
                .filter(|r| level_of(r) == want)
                .map(|r| format!("{:?}", r[0]))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&v5_order), ids(&v4_order), "{l} keeps its order");
    }
    // No level is marked as the user's; the column `ranked` is gone; eventually is allowed.
    let c = rusqlite::Connection::open(&db).unwrap();
    let marked: i64 = c
        .query_row(
            "SELECT count(*) FROM items WHERE urgency_by_user <> 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(marked, 0);
    assert!(c.prepare("SELECT ranked FROM items").is_err());
    c.pragma_update(None, "foreign_keys", true).unwrap();
    let broken: i64 = c
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(broken, 0);
    drop(c);
    // The content trigger is back.
    let rev = |id: &str| show(&dir, id)["contentRev"].as_i64().unwrap();
    let before = rev("D-1");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", "D-1", "--version", "1"],
        r#"{"title":"FF-1 D-1 retitled"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(rev("D-1"), before + 1);
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// mc: add at eventually, promote, update

fn add_at(dir: &Path, title: &str, level: &str, position: Option<i64>) -> (String, Value) {
    let mut b = add_body("do", title);
    b["urgency"] = json!({ "level": level, "reason": "test" });
    if let Some(p) = position {
        b["position"] = json!(p);
    }
    let (code, out, _) = mc_in(dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 0, "{out}");
    (out["item"]["id"].as_str().unwrap().to_string(), out)
}

#[test]
fn eventually_is_the_last_group_and_never_alerts() {
    let (_t, dir) = fresh();
    let (e, out) = add_at(&dir, "back burner", "eventually", None);
    assert_eq!(out["alert"]["raised"], false, "{out}");
    let (w, _) = add_at(&dir, "some day", "whenever", None);
    let (n, out) = add_at(&dir, "on fire", "now", Some(3));
    assert_eq!(out["alert"]["raised"], true, "{out}");
    assert_eq!(queue_ids(&dir), [n.as_str(), w.as_str(), e.as_str()]);
    // Raised to eventually by the agent: the top of the eventually group, no alert.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &w, "--version", "2"],
        r#"{"urgency":{"level":"eventually"}}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["alert"]["raised"], false, "{out}");
    assert_eq!(queue_ids(&dir), [n.as_str(), w.as_str(), e.as_str()]);
    assert_eq!(show(&dir, &w)["urgency"]["level"], "eventually");
    // Raised to now: the top of now, and it alerts.
    let v = show(&dir, &e)["version"].as_i64().unwrap().to_string();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &e, "--version", &v],
        r#"{"urgency":{"level":"now","reason":"prod down"}}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["alert"]["items"], json!([e]), "{out}");
    assert_eq!(queue_ids(&dir), [e.as_str(), n.as_str(), w.as_str()]);
    // The snapshot names the level, so the agent can read the groups.
    let (_, snap) = mc(&dir, &["snapshot"]);
    let levels: Vec<&str> = snap["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["urgencyLevel"].as_str().unwrap())
        .collect();
    assert_eq!(levels, ["now", "now", "eventually"]);
    assert_sound(&dir);
}

#[test]
fn promote_without_a_position_goes_to_the_top_of_its_level() {
    let (_t, dir) = fresh();
    let (n, _) = add_at(&dir, "red", "now", None);
    let (t1, _) = add_at(&dir, "amber", "today", None);
    let mut b = add_body("do", "FF-9 later");
    b["state"] = json!("waiting");
    b["waitingOn"] = json!("Dana");
    b["urgency"] = json!({ "level": "today", "reason": "due" });
    let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 0, "{out}");
    let w = out["item"]["id"].as_str().unwrap().to_string();
    assert_eq!(out["item"]["state"], "waiting");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "promote", &w],
        r#"{"reason":"Dana replied"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(queue_ids(&dir), [n.as_str(), w.as_str(), t1.as_str()]);
    assert_eq!(out["item"]["rank"], 2);
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// The hub: Bring and Reopen land at the top of the item's level

fn uuid(n: u32) -> String {
    format!("7e7e1e5e-0000-4000-8000-{n:012}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bring_and_reopen_put_the_item_at_the_top_of_its_level_without_an_alert() {
    let (tmp, dir) = fresh();
    let (n, _) = add_at(&dir, "red", "now", None);
    let (t1, _) = add_at(&dir, "amber", "today", None);
    let (w, _) = add_at(&dir, "whenever", "whenever", None);
    let (r, _) = add_at(&dir, "red to reopen", "now", Some(2));
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &r],
        r#"{"state":"done","receipt":"done"}"#,
    );
    assert_eq!(code, 0, "{out}");
    let (b, _) = add_at(&dir, "whenever to bring", "whenever", Some(4));
    let v = show(&dir, &b)["version"].as_i64().unwrap().to_string();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "wait", &b, "--version", &v],
        r#"{"waitingOn":"Sam"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(queue_ids(&dir), [n.as_str(), t1.as_str(), w.as_str()]);
    let alerted_before = show(&dir, &r)["alertedAt"].clone();

    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let r1 = hub
        .post(
            "/presence",
            &token,
            &json!({ "activeAt": mc::clock::Timestamp::now().to_string() }),
        )
        .await;
    assert_eq!(r1.status, 200, "{}", r1.body);
    let res = hub
        .post(
            "/events",
            &token,
            &json!({ "id": uuid(1), "type": "bring", "itemId": b, "payload": {} }),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(
        queue_ids(&hub.dir),
        [n.as_str(), t1.as_str(), b.as_str(), w.as_str()]
    );
    let res = hub
        .post(
            "/events",
            &token,
            &json!({ "id": uuid(2), "type": "reopen", "itemId": r, "payload": {} }),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(
        queue_ids(&hub.dir),
        [r.as_str(), n.as_str(), t1.as_str(), b.as_str(), w.as_str()]
    );
    // Reopened at now by the user: no new alert.
    assert_eq!(show(&hub.dir, &r)["alertedAt"], alerted_before);
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// The order is level first: renumber refuses one that is not

#[test]
fn renumber_refuses_an_order_whose_levels_go_back_up() {
    let (_t, dir) = fresh();
    let (n, _) = add_at(&dir, "red", "now", None);
    let (w, _) = add_at(&dir, "later", "whenever", None);
    let mut store = mc::Store::open(&dir).unwrap();
    let r = store.write(|tx, now| {
        mc::store::renumber(tx, now, &[w.clone(), n.clone()])?;
        Ok(())
    });
    let e = r.expect_err("a whenever item above a now item");
    assert!(e.to_string().contains("below a lower level"), "{e}");
    drop(store);
    assert_eq!(queue_ids(&dir), [n, w]);
}
