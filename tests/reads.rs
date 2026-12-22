//! Read marks kept by the hub (slice 19, piece 2): `POST /events` type `read` moves a thread's
//! mark forward, `/state` carries it as `readAt`, nothing reaches the agent, and schema v8
//! starts every thread as read.

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::Store;
use mc::model::{ClientKind, Kind, Message, MessageFrom, State};
use serde_json::{Value, json};

fn at(i: i64) -> String {
    ts("2026-12-02T08:00:00Z")
        .plus(time::Duration::seconds(i))
        .to_string()
}

/// Inserts messages: (id, item, from the agent?, second after 08:00).
fn say(conn: &rusqlite::Connection, msgs: &[(&str, Option<&str>, bool, i64)]) {
    for (id, item, agent, s) in msgs {
        Message {
            id: id.to_string(),
            at: ts(&at(*s)),
            from: if *agent {
                MessageFrom::Agent
            } else {
                MessageFrom::User
            },
            item_id: item.map(String::from),
            text: id.to_string(),
            answers: None,
            relayed_from: None,
            event_id: None,
            images: Vec::new(),
        }
        .insert(conn)
        .unwrap();
    }
}

/// A fresh store with D-1 and D-2, the agent's messages in General (0) and D-1 (1, 2).
fn store_with_threads() -> (tempfile::TempDir, std::path::PathBuf) {
    let (tmp, dir) = fresh();
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            item("D-2", Kind::Do, State::Done, 2, "2026-12-01T10:00:00Z").insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(2))?;
            say(
                tx,
                &[
                    ("g0", None, true, 0),
                    ("g1", Some("D-1"), true, 1),
                    ("g2", Some("D-1"), true, 2),
                ],
            );
            Ok(())
        })
        .unwrap();
    (tmp, dir)
}

fn read_body(item: Option<&str>, at: &str) -> Value {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let mut b = json!({ "id": format!("r-{n}"), "type": "read", "payload": { "at": at } });
    if let Some(i) = item {
        b["itemId"] = json!(i);
    }
    b
}

fn read_at(s: &Value, item: Value) -> Value {
    s["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["itemId"] == item)
        .unwrap_or_else(|| panic!("no thread {item}: {s}"))["readAt"]
        .clone()
}

fn events_count(dir: &Path) -> usize {
    export(dir)["events"].as_array().unwrap().len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_mark_moves_forward_only_and_every_page_sees_it() {
    let (tmp, dir) = store_with_threads();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let s = hub.get("/state", Some(&token)).await.json();
    // Threads that started after the upgrade have no mark: all their messages count.
    assert_eq!(read_at(&s, json!("D-1")), Value::Null);
    assert_eq!(read_at(&s, Value::Null), Value::Null);
    let before = events_count(&hub.dir);

    let r = hub
        .post("/events", &token, &read_body(Some("D-1"), &at(1)))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.json(),
        json!({ "read": { "itemId": "D-1", "at": at(1) } })
    );
    let s = hub.get("/state", Some(&token)).await.json();
    assert_eq!(read_at(&s, json!("D-1")), json!(at(1)));
    assert_eq!(read_at(&s, Value::Null), Value::Null);

    // An older time leaves it where it is, and answers the stored mark.
    let r = hub
        .post("/events", &token, &read_body(Some("D-1"), &at(0)))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["read"]["at"], json!(at(1)));

    // No itemId: the general thread. Any offset, stored as UTC.
    let r = hub
        .post(
            "/events",
            &token,
            &read_body(None, "2026-12-02T09:00:02+01:00"),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json(), json!({ "read": { "itemId": null, "at": at(2) } }));

    // A later device's stream carries the new mark.
    let (other, _) = hub.pair().await;
    let mut st = Stream::open(hub.port, stream_req(&hub, &other)).await;
    st.state_where(PATIENT, |_| true).await;
    let r = hub
        .post("/events", &token, &read_body(Some("D-1"), &at(2)))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    st.state_where(PATIENT, |v| read_at(v, json!("D-1")) == json!(at(2)))
        .await;

    // Never later than now: a wrong clock cannot mark future messages read.
    let future = mc::clock::Timestamp::now()
        .plus(time::Duration::days(1))
        .to_string();
    let r = hub
        .post("/events", &token, &read_body(Some("D-1"), &future))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let stored = r.json()["read"]["at"].as_str().unwrap().to_string();
    assert!(stored < future, "{stored}");
    assert!(
        stored <= mc::clock::Timestamp::now().to_string(),
        "{stored}"
    );

    // Not an event: nothing saved for the agent.
    assert_eq!(events_count(&hub.dir), before);
    assert_eq!(
        export(&hub.dir)["readMarks"],
        json!([{ "thread": "D-1", "at": stored }, { "thread": "general", "at": at(2) }])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mark_that_would_not_move_writes_nothing() {
    let (tmp, dir) = store_with_threads();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let updated = |hub: &TestHub| -> String {
        hub.store()
            .conn()
            .query_row(
                "SELECT updated_at FROM read_marks WHERE thread = 'D-1'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let r = hub
        .post("/events", &token, &read_body(Some("D-1"), &at(2)))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let first = updated(&hub);
    hub.advance(std::time::Duration::from_secs(5));
    for t in [at(2), at(1)] {
        let r = hub
            .post("/events", &token, &read_body(Some("D-1"), &t))
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json()["read"]["at"], json!(at(2)));
    }
    assert_eq!(updated(&hub), first);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_reads_are_refused_and_save_nothing() {
    let (tmp, dir) = store_with_threads();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, sid) = hub.pair().await;

    let r = hub
        .post("/events", &token, &read_body(Some("D-9"), &at(1)))
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["refused"], true);
    assert_eq!(r.json()["item"], Value::Null);

    for (why, body) in [
        (
            "no payload",
            json!({ "id": "r1", "type": "read", "itemId": "D-1" }),
        ),
        (
            "a payload key besides at",
            json!({ "id": "r1", "type": "read", "payload": { "at": at(1), "x": 1 } }),
        ),
        (
            "not a time",
            json!({ "id": "r1", "type": "read", "payload": { "at": "yesterday" } }),
        ),
        (
            "an unknown key",
            json!({ "id": "r1", "type": "read", "device": "mac", "payload": { "at": at(1) } }),
        ),
        (
            "not an item id",
            json!({ "id": "r1", "type": "read", "itemId": "general", "payload": { "at": at(1) } }),
        ),
        (
            "no id",
            json!({ "type": "read", "payload": { "at": at(1) } }),
        ),
    ] {
        let r = hub.post("/events", &token, &body).await;
        assert_eq!(r.status, 400, "{why}: {}", r.body);
    }
    assert_eq!(export(&hub.dir)["readMarks"], json!([]));

    assert_eq!(mc(&hub.dir, &["auth", "revoke", &sid]).0, 0);
    let r = hub
        .post("/events", &token, &read_body(Some("D-1"), &at(1)))
        .await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(export(&hub.dir)["readMarks"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_on_the_phone_clears_the_thread_on_the_mac() {
    let (tmp, dir) = store_with_threads();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            phone: Some(test_phone()),
            ..Opts::default()
        },
    )
    .await;
    let (mac, _) = hub.pair_as(ClientKind::Mac).await;
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let r = hub
        .phone_post("/events", &phone, &read_body(Some("D-1"), &at(2)))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let s = hub.get("/state", Some(&mac)).await.json();
    assert_eq!(read_at(&s, json!("D-1")), json!(at(2)));
}

/// A v7 store, as the live one is before this ships.
fn v7_store() -> (tempfile::TempDir, std::path::PathBuf, rusqlite::Connection) {
    let (t, dir) = fresh();
    for f in ["mc.db", "mc.db-wal", "mc.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .unwrap();
    for m in &mc::schema::migrations()[..7] {
        conn.execute_batch(m).unwrap();
    }
    conn.pragma_update(None, "user_version", 7).unwrap();
    (t, dir, conn)
}

#[test]
fn the_upgrade_starts_every_thread_as_read() {
    let (_t, dir, conn) = v7_store();
    for (id, state, rank) in [
        ("D-1", State::Open, 1),
        ("D-2", State::Done, 3),
        ("D-3", State::Open, 2),
    ] {
        item(id, Kind::Do, state, rank, "2026-12-01T10:00:00Z")
            .insert(&conn)
            .unwrap();
    }
    // General: the agent last. D-1: the user last. D-2: the agent only. D-3: no messages.
    say(
        &conn,
        &[
            ("a", None, true, 0),
            ("b", Some("D-1"), true, 1),
            ("c", Some("D-2"), true, 2),
            ("d", None, true, 3),
            ("e", Some("D-1"), false, 4),
        ],
    );
    drop(conn);
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 0, "{out}");
    let backups: Vec<String> = std::fs::read_dir(dir.join("backups"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        backups.iter().any(|n| n.starts_with("pre-v8-")),
        "{backups:?}"
    );
    let e = export(&dir);
    assert_eq!(e["schemaVersion"], 8);
    assert_eq!(
        e["readMarks"],
        json!([
            { "thread": "D-1", "at": at(4) },
            { "thread": "D-2", "at": at(2) },
            { "thread": "general", "at": at(3) },
        ])
    );
    // So no old message counts, and the agent's next one does.
    let s = Store::open(&dir).unwrap().read(mc::view::threads).unwrap();
    for t in &s {
        assert!(t.agent_ats.iter().all(|a| Some(*a) <= t.read_at), "{t:?}");
    }
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            say(
                tx,
                &[("f", Some("D-3"), true, 10), ("g", Some("D-2"), true, 11)],
            );
            Ok(())
        })
        .unwrap();
    let s = Store::open(&dir).unwrap().read(mc::view::threads).unwrap();
    let d3 = s
        .iter()
        .find(|t| t.item_id.as_deref() == Some("D-3"))
        .unwrap();
    assert_eq!(d3.read_at, None);
    let d2 = s
        .iter()
        .find(|t| t.item_id.as_deref() == Some("D-2"))
        .unwrap();
    assert_eq!(
        d2.agent_ats
            .iter()
            .filter(|a| Some(**a) > d2.read_at)
            .count(),
        1
    );
}

#[test]
fn check_names_a_mark_whose_item_is_missing() {
    let (_t, dir) = fresh();
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute(
        "INSERT INTO read_marks (thread, at, updated_at) VALUES ('D-77', ?1, ?1)",
        [at(0)],
    )
    .unwrap();
    drop(c);
    let (code, out) = mc(&dir, &["check"]);
    assert_ne!(code, 0, "{out}");
    assert!(
        out["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "read mark D-77: no such item"),
        "{out}"
    );
}

#[test]
fn prune_takes_a_pruned_items_read_mark_with_it() {
    let (_t, dir) = fresh();
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Done, 1, "2026-01-01T10:00:00Z").insert(tx)?;
            item("D-2", Kind::Do, State::Open, 1, "2026-01-01T10:00:00Z").insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(2))?;
            say(
                tx,
                &[("a", Some("D-1"), true, 0), ("b", Some("D-2"), true, 1)],
            );
            Ok(())
        })
        .unwrap();
    let old = mc::clock::Timestamp::now()
        .minus(time::Duration::days(mc::ops::PRUNE_DAYS + 10))
        .to_string();
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute("UPDATE items SET closed_at = ?1 WHERE id = 'D-1'", [&old])
        .unwrap();
    for t in ["D-1", "D-2"] {
        c.execute(
            "INSERT INTO read_marks (thread, at, updated_at) VALUES (?1, ?2, ?2)",
            [t, &at(1)],
        )
        .unwrap();
    }
    drop(c);
    let (code, out) = mc(&dir, &["prune"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["items"], json!(["D-1"]));
    assert_eq!(
        export(&dir)["readMarks"],
        json!([{ "thread": "D-2", "at": at(1) }])
    );
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!((code, out.clone()), (0, json!({ "ok": true })), "{out}");
}

#[test]
fn check_names_a_mark_whose_times_are_not_stored_utc() {
    let (_t, dir) = fresh();
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute_batch("PRAGMA ignore_check_constraints = ON;")
        .unwrap();
    c.execute(
        "INSERT INTO read_marks (thread, at, updated_at) VALUES ('general', 'yesterday', ?1)",
        [at(0)],
    )
    .unwrap();
    drop(c);
    let (code, out) = mc(&dir, &["check"]);
    assert_ne!(code, 0, "{out}");
    assert!(
        out["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "read mark general: at is not a stored UTC time"),
        "{out}"
    );
}
