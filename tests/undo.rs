//! ⌘Z (focus-undo part B): a reopen, putback, start, later or rank that names the user action
//! it undoes (`payload.undoes`). The hub checks the pair itself and the item's state instead of
//! `seenVersion`: an undo goes through after the agent's receipt, a `verifiedAt` update or new
//! wording, and is refused (409 `changed`) once the item has moved on. Without `undoes` nothing
//! changes.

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
    format!("7a0c2a3b-0000-4000-8000-{n:012}")
}

fn stored(hub: &TestHub, id: &str) -> mc::model::Item {
    mc::store::item(hub.store().conn(), id).unwrap().unwrap()
}

/// The queue as (id, rank, level).
fn queue(hub: &TestHub) -> Vec<(String, i64, String)> {
    mc::store::queue(hub.store().conn())
        .unwrap()
        .into_iter()
        .map(|it| (it.id, it.rank, it.urgency.level.as_str().to_string()))
        .collect()
}

/// An ordinary action, with the item's current contentRev. Returns the saved event.
async fn act(hub: &TestHub, token: &str, n: u32, t: &str, item: &str, payload: Value) -> Value {
    let body = json!({ "id": uuid(n), "type": t, "itemId": item, "payload": payload });
    let r = hub.post("/events", token, &body).await;
    assert_eq!(r.status, 200, "{t} {item}: {}", r.body);
    r.json()["event"].clone()
}

/// An undo: `payload` plus `undoes`, with a stale seenVersion (1), as a page whose /state is
/// behind would send it. The hub must not look at it.
async fn undo(
    hub: &TestHub,
    token: &str,
    n: u32,
    t: &str,
    item: &str,
    mut payload: Value,
    undoes: &str,
) -> Resp {
    payload["undoes"] = json!(undoes);
    let body = json!({ "id": uuid(n), "type": t, "itemId": item, "payload": payload,
                       "seenVersion": 1 });
    hub.post_raw("/events", token, &body).await
}

/// The agent's touches that change contentRev but not the state: the answer to the event
/// (a same-state receipt for a Done, else the event closed as applied), a verifiedAt update
/// and new wording.
fn agent_touches(hub: &TestHub, item: &str, ev: &str, done: bool) {
    let before = stored(hub, item).content_rev;
    if done {
        let (code, out, _) = mc_in(
            &hub.dir,
            &["item", "close", item, "--answers", ev],
            r#"{"state":"done","receipt":"shipped"}"#,
        );
        assert_eq!(code, 0, "{out}");
        assert_eq!(stored(hub, item).receipt.as_deref(), Some("shipped"));
    } else {
        let (code, out) = mc(&hub.dir, &["inbox", "close", ev, "--outcome", "applied"]);
        assert_eq!(code, 0, "{out}");
    }
    let v = stored(hub, item).version.to_string();
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", item, "--version", &v],
        r#"{"verifiedAt":"2026-12-02T12:30:00Z"}"#,
    );
    assert_eq!(code, 0, "{out}");
    let v = stored(hub, item).version.to_string();
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", item, "--version", &v],
        r#"{"title":"New wording since"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert!(stored(hub, item).content_rev > before, "contentRev moved");
}

fn assert_changed(r: &Resp, what: &str) {
    assert_eq!(r.status, 409, "{what}: {}", r.body);
    let v = r.json();
    assert_eq!(v["changed"], json!(true), "{what}: {v}");
    assert!(
        v["reason"]
            .as_str()
            .unwrap()
            .ends_with("changed since; not undone"),
        "{what}: {v}"
    );
}

fn assert_invalid(r: &Resp, what: &str) {
    assert_eq!(r.status, 400, "{what}: {}", r.body);
    assert_eq!(r.json()["field"], json!("payload"), "{what}: {}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_close_is_undone_by_reopen_after_the_agents_touches() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("Q-3", Kind::Question, State::Open),
    ])
    .await;
    let done = act(&hub, &token, 1, "done", "D-1", json!({})).await;
    let drop = act(&hub, &token, 2, "drop", "D-2", json!({})).await;
    let rev = stored(&hub, "Q-3").content_rev;
    let body = json!({ "id": uuid(3), "type": "decide", "itemId": "Q-3",
                       "payload": { "text": "Ship it" }, "seenVersion": rev });
    let r = hub.post_raw("/events", &token, &body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let decide = r.json()["event"].clone();
    for (n, (id, ev)) in [("D-1", &done), ("D-2", &drop), ("Q-3", &decide)]
        .into_iter()
        .enumerate()
    {
        let ev_id = ev["id"].as_str().unwrap();
        agent_touches(&hub, id, ev_id, id == "D-1");
        let r = undo(&hub, &token, 10 + n as u32, "reopen", id, json!({}), ev_id).await;
        assert_eq!(r.status, 200, "reopen {id}: {}", r.body);
        let it = stored(&hub, id);
        assert_eq!(it.state, State::Open, "{id}");
        assert_eq!(
            it.state_event.as_deref(),
            Some(uuid(10 + n as u32).as_str())
        );
    }
    // The stored undo keeps `undoes`; what the agent is sent is an ordinary reopen.
    let row = export(&hub.dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == json!(uuid(10)))
        .cloned()
        .unwrap();
    assert_eq!(row["payload"]["undoes"], json!(uuid(1)));
    let ev: mc::model::Event = serde_json::from_value(row).unwrap();
    let (content, _) = mc::channel::channel_message(&ev, &hub.dir);
    assert!(!content.contains("undoes"), "{content}");
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn later_start_and_both_putbacks_are_undone_after_the_agents_touches() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Doing),
        ("D-4", Kind::Do, State::Open),
    ])
    .await;
    let until = mc::clock::Timestamp::now()
        .plus(time::Duration::days(2))
        .to_string();
    // Later, undone by putback.
    let later = act(&hub, &token, 1, "later", "D-1", json!({ "until": until })).await;
    agent_touches(&hub, "D-1", later["id"].as_str().unwrap(), false);
    let r = undo(&hub, &token, 11, "putback", "D-1", json!({}), &uuid(1)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(stored(&hub, "D-1").state, State::Open);
    // Start, undone by putback.
    act(&hub, &token, 2, "start", "D-2", json!({})).await;
    agent_touches(&hub, "D-2", &uuid(2), false);
    let r = undo(&hub, &token, 12, "putback", "D-2", json!({}), &uuid(2)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(stored(&hub, "D-2").state, State::Open);
    // Put back from doing, undone by start.
    act(&hub, &token, 3, "putback", "D-3", json!({})).await;
    agent_touches(&hub, "D-3", &uuid(3), false);
    let r = undo(&hub, &token, 13, "start", "D-3", json!({}), &uuid(3)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(stored(&hub, "D-3").state, State::Doing);
    // Put back from deferred, undone by later with the same until.
    act(&hub, &token, 4, "later", "D-4", json!({ "until": until })).await;
    act(&hub, &token, 5, "putback", "D-4", json!({})).await;
    agent_touches(&hub, "D-4", &uuid(5), false);
    let r = undo(
        &hub,
        &token,
        15,
        "later",
        "D-4",
        json!({ "until": until }),
        &uuid(5),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = stored(&hub, "D-4");
    assert_eq!(it.state, State::Deferred);
    assert_eq!(it.defer_until.map(|t| t.to_string()), Some(until.clone()));
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_and_a_level_change_are_undone_by_a_rank_back() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Open),
        ("D-4", Kind::Do, State::Open),
    ])
    .await;
    let start = queue(&hub);
    // A move inside the level: D-3 to the top.
    let mv = act(&hub, &token, 1, "rank", "D-3", json!({ "position": 1 })).await;
    assert_eq!(mv["payload"]["levelTo"], json!("today"), "{mv}");
    assert_eq!(mv["payload"]["from"], json!(3), "{mv}");
    agent_touches(&hub, "D-3", &uuid(1), false);
    let r = undo(
        &hub,
        &token,
        11,
        "rank",
        "D-3",
        json!({ "position": 3 }),
        &uuid(1),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(queue(&hub), start);
    // Its place may have drifted since: the undo still puts it back where it was.
    act(&hub, &token, 2, "rank", "D-4", json!({ "position": 1 })).await;
    act(&hub, &token, 3, "rank", "D-1", json!({ "position": 4 })).await;
    let r = undo(
        &hub,
        &token,
        13,
        "rank",
        "D-1",
        json!({ "position": 1 }),
        &uuid(3),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(stored(&hub, "D-1").rank, 1);
    // A level change: back to the old place and the old level.
    let was = stored(&hub, "D-2");
    let lv = act(&hub, &token, 4, "rank", "D-2", json!({ "level": "now" })).await;
    assert_eq!(lv["payload"]["levelTo"], json!("now"), "{lv}");
    agent_touches(&hub, "D-2", &uuid(4), false);
    // The agent's wording update keeps the level the move left.
    assert_eq!(stored(&hub, "D-2").urgency.level.as_str(), "now");
    let r = undo(
        &hub,
        &token,
        14,
        "rank",
        "D-2",
        json!({ "position": was.rank, "level": "today" }),
        &uuid(4),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = stored(&hub, "D-2");
    assert_eq!((it.rank, it.urgency.level.as_str()), (was.rank, "today"));
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undo_after_a_later_state_change_is_refused_as_changed() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Open),
        ("Q-4", Kind::Question, State::Open),
        ("D-5", Kind::Do, State::Open),
        ("D-6", Kind::Do, State::Doing),
        ("D-7", Kind::Do, State::Open),
        ("D-8", Kind::Do, State::Open),
    ])
    .await;
    let until = mc::clock::Timestamp::now()
        .plus(time::Duration::days(2))
        .to_string();
    // Done, then reopened and done again: the same state, but set by a newer action.
    act(&hub, &token, 1, "done", "D-1", json!({})).await;
    act(&hub, &token, 2, "reopen", "D-1", json!({})).await;
    act(&hub, &token, 3, "done", "D-1", json!({})).await;
    let before = saved(&hub.dir);
    assert_changed(
        &undo(&hub, &token, 20, "reopen", "D-1", json!({}), &uuid(1)).await,
        "done again since",
    );
    assert_eq!(saved(&hub.dir), before, "nothing saved");
    // Drop, then the agent reopened it.
    act(&hub, &token, 4, "drop", "D-2", json!({})).await;
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "close", "D-2"],
        r#"{"state":"open","reason":"still needed"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_changed(
        &undo(&hub, &token, 21, "reopen", "D-2", json!({}), &uuid(4)).await,
        "reopened by the agent",
    );
    // Decide, then the agent closed it done.
    let rev = stored(&hub, "Q-4").content_rev;
    let body = json!({ "id": uuid(5), "type": "decide", "itemId": "Q-4",
                       "payload": { "text": "Yes" }, "seenVersion": rev });
    assert_eq!(hub.post_raw("/events", &token, &body).await.status, 200);
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "close", "Q-4", "--answers", &uuid(5)],
        r#"{"state":"done","receipt":"did it"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_changed(
        &undo(&hub, &token, 22, "reopen", "Q-4", json!({}), &uuid(5)).await,
        "decided, then done",
    );
    // Later, then put back by the user.
    act(&hub, &token, 6, "later", "D-3", json!({ "until": until })).await;
    act(&hub, &token, 7, "putback", "D-3", json!({})).await;
    assert_changed(
        &undo(&hub, &token, 23, "putback", "D-3", json!({}), &uuid(6)).await,
        "later, then put back",
    );
    // Start, then done.
    act(&hub, &token, 8, "start", "D-5", json!({})).await;
    act(&hub, &token, 9, "done", "D-5", json!({})).await;
    assert_changed(
        &undo(&hub, &token, 24, "putback", "D-5", json!({}), &uuid(8)).await,
        "started, then done",
    );
    // Put back from doing, then started again.
    act(&hub, &token, 10, "putback", "D-6", json!({})).await;
    act(&hub, &token, 11, "start", "D-6", json!({})).await;
    assert_changed(
        &undo(&hub, &token, 25, "start", "D-6", json!({}), &uuid(10)).await,
        "put back, then started",
    );
    // A move, then the agent changed its level.
    act(&hub, &token, 12, "rank", "D-7", json!({ "position": 1 })).await;
    let v = stored(&hub, "D-7").version.to_string();
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", "D-7", "--version", &v],
        r#"{"urgency":{"level":"whenever"}}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_changed(
        &undo(
            &hub,
            &token,
            26,
            "rank",
            "D-7",
            json!({ "position": 7 }),
            &uuid(12),
        )
        .await,
        "moved, then a new level",
    );
    // A move, then closed.
    act(&hub, &token, 13, "rank", "D-8", json!({ "position": 1 })).await;
    act(&hub, &token, 14, "done", "D-8", json!({})).await;
    assert_changed(
        &undo(
            &hub,
            &token,
            27,
            "rank",
            "D-8",
            json!({ "position": 3 }),
            &uuid(13),
        )
        .await,
        "moved, then done",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pair_the_hub_cannot_verify_is_invalid() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Open),
    ])
    .await;
    act(&hub, &token, 1, "done", "D-1", json!({})).await;
    act(&hub, &token, 2, "start", "D-2", json!({})).await;
    // A hub ping, straight into the store.
    Store::open(&hub.dir)
        .unwrap()
        .write(|tx, _| {
            event(
                &uuid(3),
                EventType::Ping,
                None,
                EventStatus::Closed,
                "2026-12-01T10:00:00Z",
            )
            .insert(tx)
        })
        .unwrap();
    let before = saved(&hub.dir);
    // Not the inverse: putback does not undo a done; reopen does not undo a start.
    assert_invalid(
        &undo(&hub, &token, 10, "putback", "D-1", json!({}), &uuid(1)).await,
        "putback for done",
    );
    assert_invalid(
        &undo(&hub, &token, 11, "reopen", "D-2", json!({}), &uuid(2)).await,
        "reopen for start",
    );
    // An event on another item.
    assert_invalid(
        &undo(&hub, &token, 12, "reopen", "D-3", json!({}), &uuid(1)).await,
        "another item's done",
    );
    // An agent (hub) event, and one that does not exist.
    assert_invalid(
        &undo(&hub, &token, 13, "reopen", "D-1", json!({}), &uuid(3)).await,
        "a ping",
    );
    assert_invalid(
        &undo(&hub, &token, 14, "reopen", "D-1", json!({}), &uuid(99)).await,
        "no such event",
    );
    // `undoes` on an action that is never an undo, or not an event id.
    let body = json!({ "id": uuid(15), "type": "done", "itemId": "D-3",
                       "payload": { "undoes": uuid(1) }, "seenVersion": 1 });
    assert_invalid(&hub.post_raw("/events", &token, &body).await, "done");
    assert_invalid(
        &undo(&hub, &token, 16, "reopen", "D-1", json!({}), "not an id").await,
        "a bad id",
    );
    assert_eq!(saved(&hub.dir), before, "nothing saved");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_undoes_the_actions_are_as_before() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    act(&hub, &token, 1, "done", "D-1", json!({})).await;
    agent_touches(&hub, "D-1", &uuid(1), true);
    // An ordinary reopen with the revision the user saw before the agent's touches: refused.
    let body = json!({ "id": uuid(2), "type": "reopen", "itemId": "D-1", "payload": {},
                       "seenVersion": 1 });
    let r = hub.post_raw("/events", &token, &body).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["changed"], json!(true));
    assert!(
        r.json()["reason"]
            .as_str()
            .unwrap()
            .contains("changed since you saw it"),
        "{}",
        r.body
    );
    // With the current one: through, and its saved payload stays empty.
    let ev = act(&hub, &token, 3, "reopen", "D-1", json!({})).await;
    assert_eq!(ev["payload"], json!({}));
    // A move's payload gains only levelTo.
    let ev = act(&hub, &token, 4, "rank", "D-1", json!({ "level": "now" })).await;
    let keys: Vec<&String> = ev["payload"].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "above",
            "below",
            "from",
            "level",
            "levelFrom",
            "levelTo",
            "to"
        ],
        "{ev}"
    );
}
