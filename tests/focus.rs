//! Focus mode (slice 18): the block in the store, `mc focus`, the start and end events, the
//! user's End, add and drop through `POST /events`, and what `/state`, `mc status` and
//! `mc snapshot` carry. The page's quiet rule is in the browser check (FM); the events through
//! a real adapter are in tests/channel.rs ("focus").

mod common;

use std::time::Duration;

use common::hub::*;
use common::*;
use mc::Store;
use mc::clock::Timestamp;
use serde_json::{Value, json};

fn at(mins: i64) -> String {
    Timestamp::now()
        .plus(time::Duration::minutes(mins))
        .to_string()
}

fn focus_set(dir: &std::path::Path, id: Option<&str>, body: Value) -> (i32, Value) {
    let mut args = vec!["focus", "set"];
    if let Some(i) = id {
        args.push(i);
    }
    let (code, out, _) = mc_in(dir, &args, &body.to_string());
    (code, out)
}

/// A store with three items: D-1, Q-2, D-3.
fn three() -> (tempfile::TempDir, std::path::PathBuf) {
    let (t, dir) = fresh();
    add(&dir, &add_body("do", "one"));
    add(&dir, &add_body("question", "two"));
    add(&dir, &add_body("do", "three"));
    (t, dir)
}

fn focus_events(dir: &std::path::Path) -> Vec<Value> {
    export(dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "focus")
        .cloned()
        .collect()
}

#[test]
fn mc_focus_registers_changes_lists_and_clears_a_block() {
    let (_t, dir) = three();
    let (code, out) = focus_set(
        &dir,
        None,
        json!({ "start": at(60), "end": at(120), "items": ["D-1", "Q-2"] }),
    );
    assert_eq!(code, 0, "{out}");
    let b = &out["focus"];
    assert_eq!(b["id"], "F-1");
    assert_eq!(b["state"], "upcoming");
    assert_eq!(b["items"], json!(["D-1", "Q-2"]));
    assert_eq!(b["endedAt"], Value::Null);
    assert_eq!(b["endedBy"], Value::Null);
    for k in ["start", "end", "createdAt", "updatedAt"] {
        assert!(b[k].is_string(), "{k}: {b}");
    }
    // Change: the end and the items (the list is replaced).
    let (code, out) = focus_set(
        &dir,
        Some("F-1"),
        json!({ "end": at(90), "items": ["D-3"] }),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["focus"]["items"], json!(["D-3"]));
    // Add and remove go to the next block when none is on.
    let (code, out) = mc(&dir, &["focus", "add", "D-1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["focus"]["items"], json!(["D-3", "D-1"]));
    assert_eq!(out["changed"], true);
    let (code, out) = mc(&dir, &["focus", "add", "D-1"]);
    assert_eq!((code, &out["changed"]), (0, &json!(false)), "{out}");
    let (code, out) = mc(&dir, &["focus", "remove", "D-3", "--block", "F-1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["focus"]["items"], json!(["D-1"]));
    // List, status and snapshot carry it.
    let (code, out) = mc(&dir, &["focus", "list"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(ids(&out, "blocks"), ["F-1"]);
    let (_, st) = mc(&dir, &["status"]);
    assert_eq!(st["focus"]["id"], "F-1", "{st}");
    let (_, snap) = mc(&dir, &["snapshot"]);
    assert_eq!(snap["focus"]["id"], "F-1", "{snap}");
    // A block not started clears; nothing is left, and no event was ever sent.
    let (code, out) = mc(&dir, &["focus", "clear", "F-1"]);
    assert_eq!((code, out), (0, json!({ "cleared": "F-1" })));
    let (_, out) = mc(&dir, &["focus", "list"]);
    assert_eq!(out, json!({ "blocks": [] }));
    let (_, st) = mc(&dir, &["status"]);
    assert_eq!(st["focus"], Value::Null);
    assert!(focus_events(&dir).is_empty());
    assert_sound(&dir);
}

#[test]
fn mc_focus_refusals() {
    let (_t, dir) = three();
    let refused = |body: Value, id: Option<&str>, field: &str| {
        let before = export(&dir);
        let (code, out) = focus_set(&dir, id, body.clone());
        assert_eq!(code, 2, "{body}: {out}");
        assert_eq!(out["field"], field, "{body}: {out}");
        assert_eq!(export(&dir), before, "{body}: nothing changed");
        out
    };
    refused(json!({ "end": at(60) }), None, "start");
    refused(json!({ "start": at(60) }), None, "end");
    refused(json!({ "start": at(60), "end": at(60) }), None, "end");
    refused(json!({ "start": at(-60), "end": at(-1) }), None, "end");
    refused(json!({ "start": "soon", "end": at(60) }), None, "start");
    // Times need an offset or Z: a bare local time is refused.
    let bare = |m: i64| at(m).trim_end_matches('Z').to_string();
    refused(json!({ "start": bare(1), "end": at(60) }), None, "start");
    refused(json!({ "start": at(1), "end": bare(60) }), None, "end");
    refused(
        json!({ "start": at(1), "end": at(60), "items": ["D-9"] }),
        None,
        "items",
    );
    refused(
        json!({ "start": at(1), "end": at(60), "items": ["D-1", "D-1"] }),
        None,
        "items",
    );
    refused(
        json!({ "start": at(1), "end": at(60), "extra": 1 }),
        None,
        "(body)",
    );
    // One on now; another that overlaps it is refused, naming it.
    let (code, out) = focus_set(&dir, None, json!({ "start": at(-10), "end": at(50) }));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["focus"]["state"], "on");
    let out = refused(json!({ "start": at(40), "end": at(90) }), None, "start");
    assert_eq!(out["current"]["id"], "F-1");
    // A block after it is fine, and may not then grow into it.
    let (code, _) = focus_set(&dir, None, json!({ "start": at(60), "end": at(90) }));
    assert_eq!(code, 0);
    let out = refused(json!({ "start": at(49) }), Some("F-2"), "start");
    assert_eq!(out["current"]["id"], "F-1");
    // The on block's end moves later, up to the next block and not into it.
    let (code, out) = focus_set(&dir, Some("F-1"), json!({ "end": at(55) }));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["focus"]["state"], "on");
    let out = refused(json!({ "end": at(70) }), Some("F-1"), "start");
    assert_eq!(out["current"]["id"], "F-2");
    // A started block keeps its start, and a change never ends it: an end at or before now
    // is refused, on block or not.
    refused(json!({ "start": at(-5) }), Some("F-1"), "start");
    refused(json!({ "end": at(0) }), Some("F-1"), "end");
    refused(json!({ "end": at(-1) }), Some("F-1"), "end");
    // Unknown block, unknown item.
    refused(json!({ "end": at(70) }), Some("F-9"), "id");
    let (code, out) = mc(&dir, &["focus", "add", "D-9"]);
    assert_eq!((code, &out["field"]), (2, &json!("itemId")), "{out}");
    // Clear on the on block ends it, by the agent, with one end event by the agent.
    let (code, out) = mc(&dir, &["focus", "clear", "F-1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["focus"]["state"], "over");
    assert_eq!(out["focus"]["endedBy"], "agent");
    let ends: Vec<Value> = focus_events(&dir)
        .into_iter()
        .filter(|e| e["payload"]["phase"] == "end")
        .collect();
    assert_eq!(ends.len(), 1, "{ends:#?}");
    assert_eq!(ends[0]["payload"]["by"], "agent");
    assert!(ends[0].get("device").is_none(), "{}", ends[0]);
    // Over now: it does not change, clear, or take items.
    refused(json!({ "end": at(30) }), Some("F-1"), "state");
    let (code, out) = mc(&dir, &["focus", "clear", "F-1"]);
    assert_eq!((code, &out["field"]), (2, &json!("state")), "{out}");
    let (code, out) = mc(&dir, &["focus", "add", "D-1", "--block", "F-1"]);
    assert_eq!((code, &out["field"]), (2, &json!("state")), "{out}");
    assert_sound(&dir);
}

#[test]
fn the_start_and_end_events_are_saved_once_each() {
    let (_t, dir) = three();
    let mut store = Store::open(&dir).unwrap();
    let t0 = Timestamp::now();
    let min = |m: i64| t0.plus(time::Duration::minutes(m));
    store
        .write_at(t0, |tx, now| {
            mc::focus::set(
                tx,
                now,
                None,
                json!({ "start": min(10).to_string(), "end": min(20).to_string(),
                        "items": ["D-1", "Q-2"] }),
            )
        })
        .unwrap();
    // Before its start: nothing, however often the store is written.
    store.write_at(min(5), |_, _| Ok(())).unwrap();
    assert!(focus_events(&dir).is_empty());
    // At its start, one start event; more writes add none.
    for m in [10, 11, 15] {
        store.write_at(min(m), |_, _| Ok(())).unwrap();
    }
    let evs = focus_events(&dir);
    assert_eq!(evs.len(), 1, "{evs:#?}");
    assert_eq!(evs[0]["payload"]["phase"], "start");
    assert_eq!(evs[0]["payload"]["block"], "F-1");
    assert_eq!(evs[0]["payload"]["items"], json!(["D-1", "Q-2"]));
    assert!(evs[0].get("device").is_none(), "the clock's: {}", evs[0]);
    // D-1 done before the end: only Q-2 is left.
    store
        .write_at(min(16), |tx, now| {
            mc::ops::close(
                tx,
                now,
                "D-1",
                mc::ops::read_close(json!({ "state": "done", "receipt": "done" }))?,
                None,
                &mc::config::default_link_hosts(),
            )
        })
        .unwrap();
    for m in [20, 21, 30] {
        store.write_at(min(m), |_, _| Ok(())).unwrap();
    }
    let evs = focus_events(&dir);
    assert_eq!(evs.len(), 2, "{evs:#?}");
    assert_eq!(
        evs[1]["payload"],
        json!({ "phase": "end", "block": "F-1", "by": "clock", "items": ["D-1", "Q-2"],
                "left": ["Q-2"] })
    );
    let b = mc::focus::get(store.conn(), "F-1").unwrap().unwrap();
    assert_eq!(b.ended_at, Some(min(20)));
    assert_eq!(b.ended_by.as_deref(), Some("clock"));
    assert_sound(&dir);
}

#[test]
fn a_block_whose_time_passed_unseen_sends_nothing() {
    let (_t, dir) = three();
    let mut store = Store::open(&dir).unwrap();
    let t0 = Timestamp::now();
    let min = |m: i64| t0.plus(time::Duration::minutes(m));
    store
        .write_at(t0, |tx, now| {
            mc::focus::set(
                tx,
                now,
                None,
                json!({ "start": min(10).to_string(), "end": min(20).to_string() }),
            )
        })
        .unwrap();
    store.write_at(min(25), |_, _| Ok(())).unwrap();
    assert!(focus_events(&dir).is_empty());
    let v = store.read(|c| mc::focus::view(c, min(25))).unwrap();
    assert_eq!(v, None, "no end strip for a block that never started");
}

async fn hub_with_block(start_min: i64, end_min: i64) -> (TestHub, String) {
    let (tmp, dir) = three();
    let (code, out) = focus_set(
        &dir,
        None,
        json!({ "start": at(start_min), "end": at(end_min), "items": ["D-1", "Q-2"] }),
    );
    assert_eq!(code, 0, "{out}");
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    (hub, token)
}

fn end_body(id: &str, block: &str) -> Value {
    json!({ "id": id, "type": "focus", "payload": { "end": block } })
}

#[tokio::test]
async fn the_users_end_ends_it_once_and_it_does_not_start_again() {
    let (hub, token) = hub_with_block(-5, 55).await;
    let st = hub.get("/state", Some(&token)).await.json();
    assert_eq!(st["focus"]["state"], "on", "{}", st["focus"]);
    assert_eq!(st["focus"]["items"], json!(["D-1", "Q-2"]));
    let r = hub.post("/events", &token, &end_body("end-1", "F-1")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["event"]["id"], "end-1");
    assert_eq!(v["event"]["device"], "mac");
    assert_eq!(v["event"]["payload"]["by"], "user");
    assert_eq!(v["focus"]["state"], "over");
    assert_eq!(v["focus"]["endedBy"], "user");
    // The same event again answers as before; another End is refused.
    let r = hub.post("/events", &token, &end_body("end-1", "F-1")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["event"]["id"], "end-1");
    let r = hub.post("/events", &token, &end_body("end-2", "F-1")).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["reason"], "F-1 is not on");
    // Still inside its time, the block stays over: nothing starts it again, across a
    // restart of the clock's loop too.
    hub.after_passes(Loop::Focus, 3).await;
    let st = hub.get("/state", Some(&token)).await.json();
    assert_eq!(st["focus"]["state"], "over", "{}", st["focus"]);
    let evs = focus_events(&hub.dir);
    let phases: Vec<&str> = evs
        .iter()
        .map(|e| e["payload"]["phase"].as_str().unwrap())
        .collect();
    assert_eq!(phases, ["start", "end"], "{evs:#?}");
    // Past its end nothing more is sent either.
    hub.advance(Duration::from_secs(3600));
    hub.after_passes(Loop::Focus, 3).await;
    assert_eq!(focus_events(&hub.dir).len(), 2);
    assert_sound(&hub.dir);
}

#[tokio::test]
async fn add_and_drop_from_the_page_save_no_event() {
    let (hub, token) = hub_with_block(-5, 55).await;
    let events_before = export(&hub.dir)["events"].as_array().unwrap().len();
    let r = hub
        .post(
            "/events",
            &token,
            &json!({ "id": "a-1", "type": "focus", "itemId": "D-3", "payload": { "add": "F-1" } }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["focus"]["items"], json!(["D-1", "Q-2", "D-3"]));
    assert_eq!(v["item"]["id"], "D-3");
    assert!(v.get("event").is_none(), "{v}");
    let r = hub
        .post(
            "/events",
            &token,
            &json!({ "id": "d-1", "type": "focus", "itemId": "D-1", "payload": { "drop": "F-1" } }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["focus"]["items"], json!(["Q-2", "D-3"]));
    assert_eq!(
        export(&hub.dir)["events"].as_array().unwrap().len(),
        events_before
    );
    // Bad shapes are 400.
    for body in [
        json!({ "id": "x-1", "type": "focus", "payload": { "add": "F-1" } }),
        json!({ "id": "x-2", "type": "focus", "itemId": "D-1", "payload": { "end": "F-1" } }),
        json!({ "id": "x-3", "type": "focus", "payload": { "end": "F-1", "add": "F-1" } }),
        json!({ "id": "x-4", "type": "focus", "payload": { "end": "block" } }),
        json!({ "id": "x-5", "type": "focus", "payload": {} }),
    ] {
        let r = hub.post("/events", &token, &body).await;
        assert_eq!(r.status, 400, "{body}: {}", r.body);
    }
    // Once the block is over, the card's add is refused.
    let r = hub.post("/events", &token, &end_body("end-1", "F-1")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = hub
        .post(
            "/events",
            &token,
            &json!({ "id": "a-2", "type": "focus", "itemId": "D-1", "payload": { "add": "F-1" } }),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["reason"], "F-1 is not on");
}

#[tokio::test]
async fn the_hub_pushes_a_frame_at_the_start_and_at_the_end() {
    let (hub, token) = hub_with_block(10, 20).await;
    let mut s = Stream::open(hub.port, stream_req(&hub, &token)).await;
    let first = s.state_where(PATIENT, |_| true).await;
    assert_eq!(
        first["focus"],
        Value::Null,
        "upcoming blocks are not on the page"
    );
    // Nothing else writes: the clock's own write pushes the frame.
    hub.advance(Duration::from_secs(10 * 60 + 1));
    let on = s
        .state_where(PATIENT, |v| v["focus"]["state"] == "on")
        .await;
    assert_eq!(on["focus"]["id"], "F-1");
    hub.advance(Duration::from_secs(10 * 60));
    let over = s
        .state_where(PATIENT, |v| v["focus"]["state"] == "over")
        .await;
    assert_eq!(over["focus"]["endedBy"], "clock");
    assert_eq!(over["focus"]["quiet"], json!({ "items": 0, "messages": 0 }));
}

#[tokio::test]
async fn the_end_strip_counts_what_came_in_outside_the_block() {
    let (hub, token) = hub_with_block(-5, 55).await;
    // During the block: one new item, two agent messages outside the block, one in a block
    // thread, one in General.
    let d4 = add(&hub.dir, &add_body("do", "four"));
    for (item, text) in [
        (Some(d4.as_str()), "a"),
        (Some("D-3"), "b"),
        (Some("D-1"), "in the block"),
        (None, "general"),
    ] {
        let mut body = json!({ "text": text });
        if let Some(i) = item {
            body["itemId"] = json!(i);
        }
        let (code, out, _) = mc_in(&hub.dir, &["say"], &body.to_string());
        assert_eq!(code, 0, "{out}");
    }
    let r = hub.post("/events", &token, &end_body("end-1", "F-1")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let st = hub.get("/state", Some(&token)).await.json();
    // D-3 (added after the block's start, five minutes back) and D-4.
    assert_eq!(st["focus"]["quiet"], json!({ "items": 2, "messages": 2 }));
    // Twelve hours on, /state no longer carries it.
    hub.advance(Duration::from_secs(13 * 3600));
    let st = hub.get("/state", Some(&token)).await.json();
    assert_eq!(st["focus"], Value::Null);
}

#[test]
fn a_v6_store_migrates_to_v7_keeping_its_events() {
    let (_t, dir) = fresh();
    for f in ["mc.db", "mc.db-wal", "mc.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let mut conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .unwrap();
    for m in &mc::schema::migrations()[..6] {
        conn.execute_batch(m).unwrap();
    }
    conn.pragma_update(None, "user_version", 6).unwrap();
    let c = conn.transaction().unwrap();
    // The items table is as v6 left it.
    item(
        "D-1",
        mc::model::Kind::Do,
        mc::model::State::Open,
        1,
        "2026-12-01T10:00:00Z",
    )
    .insert(&c)
    .unwrap();
    event(
        "ev-1",
        mc::model::EventType::Done,
        Some("D-1"),
        mc::model::EventStatus::Closed,
        "2026-12-01T10:05:00Z",
    )
    .insert(&c)
    .unwrap();
    // v6 has no focus type.
    assert!(
        c.execute(
            "INSERT INTO events (id, type, payload, status, at) VALUES \
             ('f', 'focus', '{}', 'new', '2026-12-01T10:00:00.000Z')",
            []
        )
        .is_err()
    );
    c.commit().unwrap();
    let events: Vec<String> = {
        let mut s = conn
            .prepare("SELECT rowid || ' ' || id || ' ' || payload FROM events ORDER BY rowid")
            .unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    drop(conn);
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 0, "{out}");
    let conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    let v: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, mc::schema::current_version());
    let after: Vec<String> = {
        let mut s = conn
            .prepare("SELECT rowid || ' ' || id || ' ' || payload FROM events ORDER BY rowid")
            .unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(after, events);
    // A clock's focus event (no device, no item) now fits; a message still needs a device.
    conn.execute(
        "INSERT INTO events (id, type, payload, status, at) VALUES \
         ('f', 'focus', '{}', 'new', '2026-12-01T10:00:00.000Z')",
        [],
    )
    .unwrap();
    assert!(
        conn.execute(
            "INSERT INTO events (id, type, payload, status, at) VALUES \
             ('m', 'message', '{}', 'new', '2026-12-01T10:00:00.000Z')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO events (id, type, item_id, payload, status, at) VALUES \
             ('g', 'focus', 'D-1', '{}', 'new', '2026-12-01T10:00:00.000Z')",
            []
        )
        .is_err(),
        "a focus event names no item"
    );
}
