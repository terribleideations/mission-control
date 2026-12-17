//! Step 4: the user's actions through `POST /events`, and `POST /presence`, against the real
//! hub. Nothing else runs: no adapter and no agent, so every action here is applied by the
//! hub alone.

mod common;

use std::path::Path;
use std::time::Duration;

use common::hub::*;
use common::*;
use mc::Store;
use mc::clock::Timestamp;
use mc::model::{Actor, ClientKind, Kind, State};
use mc::transitions;
use serde_json::{Value, json};

const GITHUB_PAT: &str = "ghp_R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";

/// Inserts items as given, ranking the ones that are not closed 1..n in order.
fn seed(dir: &Path, items: &[(&str, Kind, State)]) {
    let mut store = Store::open(dir).unwrap();
    store
        .write(|tx, _| {
            let mut rank = 0;
            for (id, kind, state) in items {
                if !state.is_closed() {
                    rank += 1;
                }
                let it = item(id, *kind, *state, rank.max(1), "2026-12-01T10:00:00Z");
                it.insert(tx)?;
            }
            // Ids handed out later continue after the seeded ones.
            let last = items
                .iter()
                .map(|(id, _, _)| id[2..].parse::<i64>().unwrap())
                .max()
                .unwrap_or(0);
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(last))?;
            Ok(())
        })
        .unwrap();
}

/// A `POST /events` body. A decide names revision 1, the revision of a question as seeded
/// (tests that change a question first use [`ev_seen`]).
fn ev(id: &str, t: &str, item: Option<&str>, payload: Value) -> Value {
    let mut v = json!({ "id": id, "type": t, "payload": payload });
    if let Some(i) = item {
        v["itemId"] = json!(i);
    }
    if t == "decide" {
        v["seenVersion"] = json!(1);
    }
    v
}

#[allow(dead_code)]
fn ev_seen(id: &str, item: &str, payload: Value, seen: i64) -> Value {
    let mut v = ev(id, "decide", Some(item), payload);
    v["seenVersion"] = json!(seen);
    v
}

fn uuid(n: u32) -> String {
    format!("6f1c2a3b-0000-4000-8000-{n:012}")
}

fn later_in(d: time::Duration) -> String {
    Timestamp::now().plus(d).to_string()
}

fn event_rows(dir: &Path) -> Vec<Value> {
    export(dir)["events"].as_array().unwrap().clone()
}

async fn hub_with(items: &[(&str, Kind, State)]) -> (TestHub, String) {
    let (tmp, dir) = fresh();
    seed(&dir, items);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    (hub, token)
}

// ---------------------------------------------------------------------------------------------
// Each action: its state change and its event row

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_action_changes_the_item_and_saves_its_event() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("R-2", Kind::Review, State::Open),
        ("D-3", Kind::Do, State::Open),
        ("Q-4", Kind::Question, State::Open),
        ("D-5", Kind::Do, State::Open),
    ])
    .await;
    let before = show(&hub.dir, "D-1")["version"].as_i64().unwrap();

    // start: open -> doing
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "start", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["item"]["state"], json!("doing"));
    assert_eq!(v["item"]["version"], json!(before + 1));
    assert_eq!(v["event"]["id"], json!(uuid(1)));
    assert_eq!(v["event"]["type"], json!("start"));
    assert_eq!(v["event"]["status"], json!("new"));
    assert_eq!(v["event"]["device"], json!("mac"));
    assert_eq!(v["event"]["itemId"], json!("D-1"));

    // putback: doing -> open
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(2), "putback", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["state"], json!("open"));

    // later: open -> deferred, the time given with an offset is stored in UTC
    let until = Timestamp::now().plus(time::Duration::hours(3));
    let offset = until
        .datetime()
        .to_offset(time::UtcOffset::from_hms(2, 0, 0).unwrap())
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(3), "later", Some("R-2"), json!({ "until": offset })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["item"]["state"], json!("deferred"));
    assert_eq!(v["item"]["deferUntil"], json!(until.to_string()));
    assert_eq!(v["event"]["payload"]["until"], json!(until.to_string()));

    // putback: deferred -> open, deferUntil cleared
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(4), "putback", Some("R-2"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["state"], json!("open"));
    assert!(r.json()["item"].get("deferUntil").is_none());

    // done: open -> done, closedAt set, no receipt until the agent adds one, ranks dense again
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(5), "done", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["item"]["state"], json!("done"));
    assert!(v["item"]["closedAt"].is_string());
    assert!(v["item"].get("receipt").is_none());
    assert_eq!(
        state_ranks(&hub.dir),
        [("R-2", 1), ("D-3", 2), ("Q-4", 3), ("D-5", 4)].map(|(i, r)| (i.to_string(), r))
    );

    // drop: open -> dropped
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(6), "drop", Some("Q-4"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["state"], json!("dropped"));

    // From doing: done, later and drop.
    for (n, t, payload, want) in [
        (7, "done", json!({}), "done"),
        (
            9,
            "later",
            json!({ "until": later_in(time::Duration::days(1)) }),
            "deferred",
        ),
        (11, "drop", json!({}), "dropped"),
    ] {
        let id = if t == "done" {
            "D-3"
        } else if t == "later" {
            "D-5"
        } else {
            "R-2"
        };
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(n), "start", Some(id), json!({})),
            )
            .await;
        assert_eq!(r.status, 200, "start {id}: {}", r.body);
        let r = hub
            .post("/events", &token, &ev(&uuid(n + 1), t, Some(id), payload))
            .await;
        assert_eq!(r.status, 200, "{t} from doing: {}", r.body);
        assert_eq!(r.json()["item"]["state"], json!(want));
    }

    // One event row per action, all new, all from the Mac.
    let rows = event_rows(&hub.dir);
    assert_eq!(rows.len(), 12);
    for e in &rows {
        assert_eq!(e["status"], json!("new"));
        assert_eq!(e["device"], json!("mac"));
    }
    // The agent sees them in its snapshot, with nobody having delivered them.
    let (_, snap) = mc(&hub.dir, &["snapshot"]);
    assert_eq!(snap["events"].as_array().unwrap().len(), 12);
    assert_sound(&hub.dir);
}

fn state_ranks(dir: &Path) -> Vec<(String, i64)> {
    let (_, snap) = mc(dir, &["export"]);
    let mut v: Vec<(String, i64)> = snap["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| {
            !matches!(
                i["state"].as_str().unwrap(),
                "done" | "dropped" | "withdrawn" | "decided"
            )
        })
        .map(|i| {
            (
                i["id"].as_str().unwrap().to_string(),
                i["rank"].as_i64().unwrap(),
            )
        })
        .collect();
    v.sort_by_key(|x| x.1);
    v
}

// ---------------------------------------------------------------------------------------------
// Refusals: every action in every state Appendix A does not allow

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actions_that_do_not_fit_the_state_are_refused_and_save_nothing() {
    let states = [
        ("D-1", State::Open),
        ("D-2", State::Doing),
        ("D-3", State::Deferred),
        ("Q-4", State::Decided),
        ("D-5", State::Done),
        ("D-6", State::Dropped),
        ("D-7", State::Withdrawn),
    ];
    let items: Vec<(&str, Kind, State)> = states
        .iter()
        .map(|(id, s)| {
            let kind = if id.starts_with('Q') {
                Kind::Question
            } else {
                Kind::Do
            };
            (*id, kind, *s)
        })
        .collect();
    let (hub, token) = hub_with(&items).await;
    let actions = [
        ("start", State::Doing),
        ("putback", State::Open),
        ("done", State::Done),
        ("later", State::Deferred),
        ("drop", State::Dropped),
        ("reopen", State::Open),
    ];
    let mut n = 100;
    let mut refused = 0;
    for (id, kind, state) in &items {
        for (t, to) in actions {
            // Put back and Reopen both end in open, each from its own rows.
            let own_rows = match t {
                "putback" => !state.is_closed(),
                "reopen" => state.is_closed(),
                _ => true,
            };
            if own_rows && transitions::allowed_for(*kind, *state, to, Actor::User) {
                continue;
            }
            n += 1;
            let payload = if t == "later" {
                json!({ "until": later_in(time::Duration::hours(2)) })
            } else {
                json!({})
            };
            let before = saved(&hub.dir);
            let r = hub
                .post("/events", &token, &ev(&uuid(n), t, Some(id), payload))
                .await;
            assert_eq!(r.status, 409, "{t} on {state} {id}: {}", r.body);
            let v = r.json();
            assert_eq!(v["refused"], json!(true));
            assert!(
                v["reason"].as_str().unwrap().contains(state.as_str()),
                "{v}"
            );
            assert_eq!(v["item"]["id"], json!(id), "the current item");
            assert_eq!(v["item"]["state"], json!(state.as_str()));
            assert_eq!(saved(&hub.dir), before, "{t} on {state} saved something");
            refused += 1;
        }
    }
    // open: putback, reopen; doing: start, reopen; deferred: start, done, later, drop, reopen;
    // decided, done, dropped and withdrawn: all but reopen.
    assert_eq!(refused, 2 + 2 + 5 + 4 * 5);

    // An unknown item: refused with no item.
    let before = saved(&hub.dir);
    let r = hub
        .post(
            "/events",
            &token,
            &json!({ "id": uuid(999), "type": "done", "itemId": "D-404", "seenVersion": 1 }),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["item"], Value::Null);
    assert_eq!(saved(&hub.dir), before);
}

// ---------------------------------------------------------------------------------------------
// Repeats

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_event_id_is_saved_once_and_a_conflicting_repeat_is_refused() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    let body = ev(&uuid(1), "start", Some("D-1"), json!({}));
    let first = hub.post("/events", &token, &body).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let after_first = saved(&hub.dir);
    let again = hub.post("/events", &token, &body).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(
        again.json()["event"],
        first.json()["event"],
        "the original event"
    );
    assert_eq!(
        again.json()["item"],
        first.json()["item"],
        "the current item"
    );
    assert_eq!(saved(&hub.dir), after_first, "nothing new saved");

    // Same id, another action or item: refused, nothing saved.
    for other in [
        ev(&uuid(1), "done", Some("D-1"), json!({})),
        ev(&uuid(1), "putback", Some("D-1"), json!({})),
    ] {
        let r = hub.post("/events", &token, &other).await;
        assert_eq!(r.status, 409, "{}", r.body);
        assert_eq!(r.json()["refused"], json!(true));
        assert_eq!(r.json()["item"]["state"], json!("doing"));
        assert_eq!(saved(&hub.dir), after_first);
    }

    // Add, twice: one item.
    let add = ev(&uuid(2), "add", None, json!({ "title": "Call the bank" }));
    let a = hub.post("/events", &token, &add).await;
    let b = hub.post("/events", &token, &add).await;
    assert_eq!((a.status, b.status), (200, 200), "{} / {}", a.body, b.body);
    assert_eq!(a.json()["item"]["id"], b.json()["item"]["id"]);
    let users: Vec<Value> = export(&hub.dir)["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["addedBy"] == json!("user"))
        .cloned()
        .collect();
    assert_eq!(users.len(), 1);
    let other = ev(
        &uuid(2),
        "add",
        None,
        json!({ "title": "Call the other bank" }),
    );
    assert_eq!(hub.post("/events", &token, &other).await.status, 409);
}

// ---------------------------------------------------------------------------------------------
// Device

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_comes_from_the_session() {
    let (tmp, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Open),
            ("D-2", Kind::Do, State::Open),
        ],
    );
    let hub = start_with(
        tmp,
        dir,
        Opts {
            phone: Some(test_phone()),
            ..Opts::default()
        },
    )
    .await;
    let (mac, _) = hub.pair().await;
    // The phone acts on the phone host (through tailscale serve), as only it may.
    let (phone, _) = hub.pair_as(ClientKind::Phone).await;
    let mut body = ev(&uuid(1), "start", Some("D-1"), json!({}));
    body["seenVersion"] = json!(
        mc::store::item(hub.store().conn(), "D-1")
            .unwrap()
            .unwrap()
            .content_rev
    );
    let r = hub.phone_post("/events", &phone, &body).await;
    assert_eq!(r.json()["event"]["device"], json!("phone"), "{}", r.body);
    let r = hub
        .post(
            "/events",
            &mac,
            &ev(&uuid(2), "start", Some("D-2"), json!({})),
        )
        .await;
    assert_eq!(r.json()["event"]["device"], json!("mac"), "{}", r.body);
    // The body cannot name a device.
    let mut body = ev(&uuid(3), "done", Some("D-2"), json!({}));
    body["device"] = json!("phone");
    let before = saved(&hub.dir);
    assert_eq!(hub.post("/events", &mac, &body).await.status, 400);
    assert_eq!(saved(&hub.dir), before);
}

// ---------------------------------------------------------------------------------------------
// Add

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_goes_to_the_top_of_whenever_and_the_agent_ranks_it_inside_its_level() {
    let (hub, token) = hub_with(&[
        ("R-1", Kind::Review, State::Open),
        ("D-2", Kind::Do, State::Open),
    ])
    .await;
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(1),
                "add",
                None,
                json!({ "title": "  Call the bank  " }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = r.json()["item"].clone();
    let id = it["id"].as_str().unwrap().to_string();
    assert_eq!(id, "D-3");
    assert_eq!(it["kind"], json!("do"));
    assert_eq!(it["title"], json!("Call the bank"));
    assert_eq!(it["why"], json!("Added by you"));
    assert_eq!(it["addedBy"], json!("user"));
    assert_eq!(
        it.get("ranked"),
        None,
        "slice 7: every queued item is ranked"
    );
    assert_eq!(it["urgency"]["level"], json!("whenever"));
    assert_eq!(
        it["urgency"].get("setBy"),
        None,
        "Add sets the level, not the user's menu"
    );
    assert_eq!(
        it["rank"],
        json!(3),
        "after the today items, at the top of whenever"
    );
    assert_eq!(
        it["version"],
        json!(1),
        "placed when inserted: the others move"
    );
    assert_eq!(
        r.json()["event"]["itemId"],
        json!("D-3"),
        "the add records its item"
    );

    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(2),
                "add",
                None,
                json!({ "title": "Book flights", "note": "for the offsite\n\nbefore Friday" }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let second = r.json()["item"].clone();
    assert_eq!(
        second["version"],
        json!(1),
        "placed above D-3 when inserted"
    );
    assert_eq!(second["why"], json!("for the offsite before Friday"));
    assert_eq!(
        r.json()["event"]["payload"]["note"],
        json!("for the offsite\n\nbefore Friday"),
        "the whole note stays in the event"
    );
    // The second goes to the top of whenever too, above the first.
    assert_eq!(
        queue_ids(&hub.dir),
        ["R-1", "D-2", "D-4", "D-3"].map(String::from)
    );
    // An agent today item without a position goes to the top of today.
    let g = add(&hub.dir, &add_body("review", "FF-9 Review"));
    assert_eq!(
        queue_ids(&hub.dir),
        [g.as_str(), "R-1", "D-2", "D-4", "D-3"].map(String::from)
    );

    // The agent ranks it: inside each level, the listed ones first; the levels stay in order.
    let (code, out, _) = mc_in(
        &hub.dir,
        &["queue", "rank"],
        &json!({ "ids": ["D-3", "R-1"] }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        queue_ids(&hub.dir),
        ["R-1", g.as_str(), "D-2", "D-3", "D-4"].map(String::from)
    );
    assert_eq!(show(&hub.dir, "D-3")["rank"], json!(4));
    assert_sound(&hub.dir);

    // The page sees it in /state.
    let s = hub.get("/state", Some(&token)).await.json();
    assert_eq!(state_queue_ids(&s)[3], "D-3");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_an_add_is_rejected_and_not_echoed() {
    let (hub, token) = hub_with(&[]).await;
    let before = saved(&hub.dir);
    for payload in [
        json!({ "title": format!("token {GITHUB_PAT}") }),
        json!({ "title": "ok", "note": format!("use {GITHUB_PAT}") }),
    ] {
        let r = hub
            .post("/events", &token, &ev(&uuid(1), "add", None, payload))
            .await;
        assert_eq!(r.status, 400, "{}", r.body);
        assert!(r.body.contains("secret detected"), "{}", r.body);
        assert!(!r.body.contains(GITHUB_PAT), "echoed: {}", r.body);
        assert_eq!(saved(&hub.dir), before);
    }
    // Other bad adds.
    for payload in [
        json!({}),
        json!({ "title": "" }),
        json!({ "title": "two\nlines" }),
        json!({ "title": "x".repeat(201) }),
        json!({ "title": "ok", "extra": 1 }),
    ] {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(2), "add", None, payload.clone()),
            )
            .await;
        assert_eq!(r.status, 400, "{payload}: {}", r.body);
    }
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(3), "add", Some("D-1"), json!({ "title": "x" })),
        )
        .await;
    assert_eq!(r.status, 400, "add with an itemId");
    assert_eq!(saved(&hub.dir), before);
}

// ---------------------------------------------------------------------------------------------
// Later

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn later_needs_a_time_in_the_next_90_days() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    let before = saved(&hub.dir);
    let bad = [
        json!({}),
        json!({ "until": "tomorrow" }),
        json!({ "until": "2026-12-03" }),
        json!({ "until": later_in(-time::Duration::minutes(1)) }),
        json!({ "until": later_in(time::Duration::days(91)) }),
        json!({ "until": later_in(time::Duration::hours(1)), "why": "x" }),
        json!({ "until": 12 }),
    ];
    for (i, payload) in bad.iter().enumerate() {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(i as u32), "later", Some("D-1"), payload.clone()),
            )
            .await;
        assert_eq!(r.status, 400, "{payload}: {}", r.body);
        assert_eq!(saved(&hub.dir), before, "{payload}");
    }
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(50),
                "later",
                Some("D-1"),
                json!({ "until": later_in(time::Duration::days(89)) }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
}

// ---------------------------------------------------------------------------------------------
// Other types, other bodies

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ping_message_decide_and_bad_bodies() {
    let (hub, token) = hub_with(&[("Q-1", Kind::Question, State::Open)]).await;
    let before = saved(&hub.dir);
    let r = hub
        .post("/events", &token, &ev(&uuid(1), "ping", None, json!({})))
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    // Message and decide bodies that do not fit their type (step 6 saves the ones that do).
    for (t, payload) in [
        ("message", json!({ "text": "" })),
        ("message", json!({ "text": "hi", "x": 1 })),
        ("decide", json!({ "images": [] })),
        ("decide", json!({ "text": "" })),
        ("decide", json!({ "text": "yes", "optionId": "yes" })),
        ("decide", json!({ "optionId": "Not An Id" })),
    ] {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(2), t, Some("Q-1"), payload.clone()),
            )
            .await;
        assert_eq!(r.status, 400, "{t} {payload}: {}", r.body);
    }
    for body in [
        json!([]),
        json!({ "type": "start", "itemId": "Q-1" }),
        json!({ "id": "", "type": "start", "itemId": "Q-1" }),
        json!({ "id": uuid(3), "type": "jump", "itemId": "Q-1" }),
        json!({ "id": uuid(3), "type": "start", "itemId": "nonsense" }),
        json!({ "id": uuid(3), "type": "start" }),
        json!({ "id": uuid(3), "type": "start", "itemId": "Q-1", "payload": { "x": 1 } }),
    ] {
        let r = hub.post("/events", &token, &body).await;
        assert_eq!(r.status, 400, "{body}: {}", r.body);
    }
    let r = send(
        hub.port,
        Req::new("POST", "/events", &hub.host())
            .header("Origin", &hub.origin())
            .token(&token)
            .body("{not json"),
    )
    .await;
    assert_eq!(r.status, 400);
    assert_eq!(saved(&hub.dir), before);
}

// ---------------------------------------------------------------------------------------------
// Decide without words (focus-undo part C)

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_decide_closes_the_question_with_no_words() {
    let (hub, token) = hub_with(&[("Q-1", Kind::Question, State::Open)]).await;
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "decide", Some("Q-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = mc::store::item(hub.store().conn(), "Q-1").unwrap().unwrap();
    assert_eq!(it.state, State::Decided);
    let d = it.decision.expect("a decision");
    assert_eq!((d.text.as_str(), d.via.as_str()), ("", "decide"));
    // The thread's marker says "Decided", with no words.
    let thread = mc_show_thread(&hub.dir, "Q-1");
    let last = thread.last().unwrap();
    assert_eq!(
        (&last["from"], &last["text"]),
        (&json!("user"), &json!("Decided"))
    );
    // What the agent is sent: the type and the item, nothing else.
    let row = event_rows(&hub.dir)
        .into_iter()
        .find(|e| e["id"] == json!(uuid(1)))
        .unwrap();
    let ev: mc::model::Event = serde_json::from_value(row).unwrap();
    let (content, _) = mc::channel::channel_message(&ev, &hub.dir);
    assert_eq!(content, r#"{"type":"decide","item":"Q-1"}"#);
    let parsed: Value = serde_json::from_str(&content).unwrap();
    assert_eq!(parsed["type"], "decide");
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// Voice (slice 15)

/// A message or decide sent with Voice on carries `voice: true`: saved on the event, passed to
/// the agent, and not on the message itself. `voice: false` or any other value is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_rides_on_a_message_and_a_decide_to_the_agent() {
    let (hub, token) = hub_with(&[
        ("Q-1", Kind::Question, State::Open),
        ("D-2", Kind::Do, State::Open),
    ])
    .await;
    for bad in [json!(false), json!("yes"), json!(1)] {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(
                    &uuid(9),
                    "message",
                    Some("D-2"),
                    json!({ "text": "hi", "voice": bad }),
                ),
            )
            .await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(1),
                "message",
                Some("D-2"),
                json!({ "text": "Read it to me", "voice": true }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(2),
                "decide",
                Some("Q-1"),
                json!({ "text": "Ship it", "voice": true }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let rows = event_rows(&hub.dir);
    for (id, want) in [
        (
            uuid(1),
            r#"{"type":"message","item":"D-2","text":"Read it to me","voice":true}"#,
        ),
        (
            uuid(2),
            r#"{"type":"decide","item":"Q-1","text":"Ship it","voice":true}"#,
        ),
    ] {
        let row = rows.iter().find(|e| e["id"] == json!(id)).unwrap().clone();
        let ev: mc::model::Event = serde_json::from_value(row).unwrap();
        assert_eq!(mc::channel::channel_message(&ev, &hub.dir).0, want);
    }
    // The messages are as any other: nothing about the voice on them.
    for m in mc_show_thread(&hub.dir, "D-2")
        .into_iter()
        .chain(mc_show_thread(&hub.dir, "Q-1"))
    {
        assert!(m.get("voice").is_none(), "{m}");
    }
}

// ---------------------------------------------------------------------------------------------
// Token, Host and Origin on POST /events

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_still_need_token_host_and_origin() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    let body = ev(&uuid(1), "done", Some("D-1"), json!({})).to_string();
    let before = saved(&hub.dir);
    let base = |host: &str| Req::new("POST", "/events", host).body(&body);
    let cases = [
        (
            "no token",
            base(&hub.host()).header("Origin", &hub.origin()),
            401,
        ),
        (
            "bad token",
            base(&hub.host())
                .header("Origin", &hub.origin())
                .token(&"0".repeat(64)),
            401,
        ),
        (
            "wrong host",
            base(&format!("evil.example:{}", hub.port))
                .header("Origin", &hub.origin())
                .token(&token),
            421,
        ),
        ("no origin", base(&hub.host()).token(&token), 403),
        (
            "cross origin",
            base(&hub.host())
                .header("Origin", "http://evil.example")
                .token(&token),
            403,
        ),
        (
            "cross site",
            base(&hub.host())
                .header("Origin", &hub.origin())
                .header("Sec-Fetch-Site", "cross-site")
                .token(&token),
            403,
        ),
    ];
    for (what, req, want) in cases {
        let r = send(hub.port, req).await;
        assert_eq!(r.status, want, "{what}: {}", r.body);
        assert_eq!(saved(&hub.dir), before, "{what}");
    }
    // A revoked session.
    let (t2, sid) = hub.pair().await;
    mc(&hub.dir, &["auth", "revoke", &sid]);
    let r = hub
        .post(
            "/events",
            &t2,
            &ev(&uuid(2), "done", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 401);
    assert_eq!(saved(&hub.dir), before);
}

// ---------------------------------------------------------------------------------------------
// Presence

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn presence_is_stored() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    let setting = |k: &str| {
        let s = Store::open(&hub.dir).unwrap();
        mc::store::get_setting(s.conn(), k)
            .unwrap()
            .unwrap_or(Value::Null)
    };
    let at = Timestamp::now().minus(time::Duration::seconds(5));
    let r = hub
        .post("/presence", &token, &json!({ "activeAt": at.to_string() }))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // Only the last activity: the open card is no longer reported or answered.
    assert_eq!(r.json(), json!({ "lastPageActivity": at.to_string() }));
    assert_eq!(setting("last_page_activity"), json!(at.to_string()));

    // No activity time keeps the last one. An older time does not move it back.
    let r = hub.post("/presence", &token, &json!({})).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let older = at.minus(time::Duration::minutes(1));
    hub.post(
        "/presence",
        &token,
        &json!({ "activeAt": older.to_string() }),
    )
    .await;
    assert_eq!(setting("last_page_activity"), json!(at.to_string()));

    // A page loaded before the change still sends the open card and sentAt: read, ignored.
    let r = hub
        .post(
            "/presence",
            &token,
            &json!({ "openItemId": "D-1", "sentAt": Timestamp::now().to_string() }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(setting("current_item"), Value::Null);
    assert_eq!(setting("current_item_at"), Value::Null);

    // A time in the future is recorded as now.
    let future = Timestamp::now().plus(time::Duration::hours(1));
    hub.post(
        "/presence",
        &token,
        &json!({ "activeAt": future.to_string() }),
    )
    .await;
    let stored = Timestamp::parse_stored(setting("last_page_activity").as_str().unwrap()).unwrap();
    assert!(stored <= Timestamp::now());

    for body in [
        json!([]),
        json!({ "activeAt": "soon" }),
        json!({ "other": 1 }),
    ] {
        let r = hub.post("/presence", &token, &body).await;
        assert_eq!(r.status, 400, "{body}: {}", r.body);
    }
    // Presence still needs token and Origin.
    let r = send(
        hub.port,
        Req::new("POST", "/presence", &hub.host())
            .token(&token)
            .body(r#"{}"#),
    )
    .await;
    assert_eq!(r.status, 403);
}

// ---------------------------------------------------------------------------------------------
// The stream confirms an action

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stream_shows_an_applied_action() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("R-2", Kind::Review, State::Open),
    ])
    .await;
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    st.state_where(Duration::from_secs(2), |_| true).await;
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "done", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = st
        .state_where(Duration::from_secs(2), |v| state_queue_ids(v) == ["R-2"])
        .await;
    assert_eq!(v["recentlyClosed"][0]["id"], json!("D-1"));
    assert_eq!(v["queue"][0]["rank"], json!(1));
}

// ---------------------------------------------------------------------------------------------
// An add records the item it created

#[test]
fn two_adds_with_one_title_in_one_millisecond_stay_apart() {
    use mc::actions::{self, Applied};
    use mc::model::Device;
    let (_tmp, dir) = fresh();
    let mut store = Store::open(&dir).unwrap();
    let now = Timestamp::parse_input("2026-12-02T12:00:00.123Z").unwrap();
    let add = |id: &str| {
        actions::read_event(json!({
            "id": id, "type": "add", "payload": { "title": "Call the bank" }
        }))
        .unwrap()
    };
    let mut run = |id: &str| -> (bool, String, String) {
        let input = add(id);
        match store
            .write_at(now, |tx, now| {
                actions::apply_event(
                    tx,
                    now,
                    Device::Mac,
                    input,
                    std::path::Path::new("/nonexistent"),
                    &mc::config::default_link_hosts(),
                )
            })
            .unwrap()
        {
            Applied::Saved {
                event,
                item,
                repeat,
            } => (
                repeat,
                event.item_id.expect("add records its item"),
                item.expect("the item").id,
            ),
            Applied::Refused { reason, .. } => panic!("refused: {reason}"),
            Applied::Unchanged { .. } => panic!("an add is never unchanged"),
            Applied::Focus { .. } => panic!("an add is not a focus action"),
        }
    };
    let (r1, ev1, it1) = run(&uuid(1));
    let (r2, ev2, it2) = run(&uuid(2));
    assert!(!r1 && !r2);
    assert_eq!((ev1.as_str(), ev2.as_str()), (it1.as_str(), it2.as_str()));
    assert_ne!(it1, it2, "two adds, two items");
    // Each repeat returns its own item and saves nothing.
    let before = saved(&dir);
    assert_eq!(run(&uuid(2)), (true, it2.clone(), it2.clone()));
    assert_eq!(run(&uuid(1)), (true, it1.clone(), it1.clone()));
    assert_eq!(saved(&dir), before);
    let items = export(&dir)["items"].as_array().unwrap().len();
    assert_eq!(items, 2);
    assert_sound(&dir);

    // mc check flags an add event that names an item the user did not add.
    let g = add_item_by_the_agent(&dir);
    Store::open(&dir)
        .unwrap()
        .conn()
        .execute(
            "UPDATE events SET item_id = ?1 WHERE id = ?2",
            [g.as_str(), uuid(1).as_str()],
        )
        .unwrap();
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.to_string().contains("which the user did not add"),
        "{out}"
    );
}

fn add_item_by_the_agent(dir: &Path) -> String {
    add(dir, &add_body("review", "FF-2 Review"))
}

// ---------------------------------------------------------------------------------------------
// Review 2: a note whose why, once re-spaced, would show a secret

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_add_whose_derived_why_matches_the_scan_is_rejected() {
    let (hub, token) = hub_with(&[]).await;
    let value = "R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd";
    let note = format!("api_token ={}{value}", " ".repeat(9));
    // The premise: as typed it passes the scan; as the why line it does not.
    assert_eq!(mc::secrets::scan_str(&note), None, "the typed note passes");
    let why = mc::actions::why_from_note(&note);
    assert!(
        mc::secrets::scan_str(&why).is_some(),
        "the derived why matches: {why}"
    );

    let before = saved(&hub.dir);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(1),
                "add",
                None,
                json!({ "title": "Call the bank", "note": note }),
            ),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("secret detected"), "{}", r.body);
    assert!(!r.body.contains(value), "echoed: {}", r.body);
    assert_eq!(saved(&hub.dir), before, "neither the item nor the event");
}

// ---------------------------------------------------------------------------------------------
// Review 2: a refused action changes nothing, a due deferral's release included

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_action_rolls_back_everything() {
    // Nothing else may write while D-2 is due: any write transaction releases due deferrals, so
    // the hub's own writers (the deferral timer, the status poller) are slowed to once an hour,
    // and the poller's first write is let through before D-2 is made due.
    let (tmp, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Done),
            ("D-2", Kind::Do, State::Deferred),
        ],
    );
    let hub = start_with(
        tmp,
        dir,
        Opts {
            deferral: Duration::from_secs(3600),
            status_interval: Duration::from_secs(3600),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    let polled = std::time::Instant::now();
    while export(&hub.dir)["settings"].get("agent_state").is_none() {
        assert!(
            polled.elapsed() < Duration::from_secs(10),
            "the first status poll"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // D-2's deferral is already due when the action comes: written as of a minute ago, due a
    // second ago, so this write's own release (as of its `now`) leaves it deferred.
    let real = mc::clock::Timestamp::now();
    let mut store = Store::open(&hub.dir).unwrap();
    store
        .write_at(real.plus(time::Duration::minutes(-1)), |tx, _| {
            let mut it = mc::store::item(tx, "D-2")?.unwrap();
            it.defer_until = Some(real.plus(time::Duration::seconds(-1)));
            it.save(tx)?;
            Ok(())
        })
        .unwrap();
    drop(store);
    let before = show(&hub.dir, "D-2");
    assert_eq!(before["state"], json!("deferred"), "due, not yet released");

    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "start", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    let after = show(&hub.dir, "D-2");
    assert_eq!(
        after["state"],
        json!("deferred"),
        "not released by a refused action"
    );
    assert_eq!(after["version"], before["version"]);
    assert!(event_rows(&hub.dir).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Review 2: a revoke that lands while the body is arriving wins

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_during_the_request_body_means_nothing_is_saved() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tmp, dir) = fresh();
    seed(&dir, &[("D-1", Kind::Do, State::Open)]);
    // The body waits for `mc auth revoke`, a process spawn that has stalled ~10 s under load.
    // This test is about the revoke, not the body timeout: give the body a minute.
    let opts = Opts {
        body_timeout: Duration::from_secs(60),
        ..Opts::default()
    };
    let hub = start_with(tmp, dir, opts).await;
    let (token, sid) = hub.pair().await;
    let before = saved(&hub.dir);
    let mut body = ev(&uuid(1), "start", Some("D-1"), json!({}));
    body["seenVersion"] = json!(1);
    let body = body.to_string();
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", hub.port))
        .await
        .unwrap();
    let head = format!(
        "POST /events HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        hub.host(),
        hub.origin(),
        body.len()
    );
    let admitted = hub.passes(Loop::Admitted);
    sock.write_all(head.as_bytes()).await.unwrap();
    // The guard has let it in; now the session is revoked; then the body arrives.
    hub.reach(Loop::Admitted, admitted + 1).await;
    assert_eq!(mc(&hub.dir, &["auth", "revoke", &sid]).0, 0);
    sock.write_all(body.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    sock.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 401"), "{text}");
    assert_eq!(saved(&hub.dir), before);
    assert_eq!(show(&hub.dir, "D-1")["state"], json!("open"));
}

// ---------------------------------------------------------------------------------------------
// Review 2: the page's retry after a lost answer is the same event, so it is one action

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_add_after_a_lost_answer_makes_one_item() {
    use tokio::io::AsyncWriteExt;
    let (hub, token) = hub_with(&[]).await;
    let body = ev(&uuid(1), "add", None, json!({ "title": "Call the bank" }));
    // The first attempt: sent, then the connection is dropped before the answer is read.
    let raw = body.to_string();
    let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", hub.port))
        .await
        .unwrap();
    let head = format!(
        "POST /events HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{raw}",
        hub.host(),
        hub.origin(),
        raw.len()
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    // Saved before the answer is lost.
    let deadline = std::time::Instant::now() + PATIENT;
    while !export(&hub.dir)["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["addedBy"] == json!("user"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the first attempt was not saved"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(sock);
    // The retry, as the page sends it: the same id and payload.
    let r = hub.post("/events", &token, &body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let users = export(&hub.dir)["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["addedBy"] == json!("user"))
        .count();
    assert_eq!(users, 1);
    assert_eq!(event_rows(&hub.dir).len(), 1);
    // And the page does send the same body again: one id per action, retried while unknown.
    let js = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/page/app.js")).unwrap();
    // `act` takes where the view is, then `actSend` makes and sends the event.
    let act = &js[js.find("async function actSend(").unwrap()..];
    let act = &act[..act.find("\n  }\n").unwrap()];
    assert_eq!(act.matches("newEventId()").count(), 1, "one id per action");
    assert!(act.contains("api.post('/events', body)"));
    assert!(act.contains("unknown, retrying"));
    assert!(
        !act.contains("Try again"),
        "no invitation to make a second action"
    );
}
