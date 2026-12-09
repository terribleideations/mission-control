//! The user's own move in the queue (`rank` events): `{before | after, level?}` or `{level}`,
//! the item it goes directly above or below and the level to set (slice 7: a drop under
//! another header, or the card's level menu). Applied by the hub at once, ranks kept dense, the
//! move's context (from, to, the ids above and below, the level it left) recorded for the
//! agent, no alert. The neighbour is judged as it stands when the move arrives.

mod common;

use std::path::Path;
use std::time::Duration;

use common::hub::*;
use common::*;
use mc::Store;
use mc::model::{Kind, State, UrgencyLevel};
use serde_json::{Value, json};

/// Items as given; the ones not closed are ranked 1..n in order. All are `today` but the ids in
/// `levels` (the caller keeps the levels in queue order).
fn seed(dir: &Path, items: &[(&str, Kind, State)], levels: &[(&str, UrgencyLevel)]) {
    Store::open(dir)
        .unwrap()
        .write(|tx, _| {
            let mut rank = 0;
            for (id, kind, state) in items {
                if !state.is_closed() {
                    rank += 1;
                }
                let mut it = item(id, *kind, *state, rank.max(1), "2026-12-01T10:00:00Z");
                if let Some((_, l)) = levels.iter().find(|(x, _)| x == id) {
                    it.urgency.level = *l;
                }
                it.insert(tx)?;
            }
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(items.len()))
        })
        .unwrap();
}

async fn hub_with(
    items: &[(&str, Kind, State)],
    levels: &[(&str, UrgencyLevel)],
) -> (TestHub, String) {
    let (tmp, dir) = fresh();
    seed(&dir, items, levels);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    (hub, token)
}

fn uuid(n: u32) -> String {
    format!("4d0c2a3b-0000-4000-8000-{n:012}")
}

fn mv(n: u32, item: &str, payload: Value) -> Value {
    json!({ "id": uuid(n), "type": "rank", "itemId": item, "payload": payload })
}

/// The queue as (id, rank), in queue order.
fn ranks(hub: &TestHub) -> Vec<(String, i64)> {
    mc::store::queue(hub.store().conn())
        .unwrap()
        .into_iter()
        .map(|it| (it.id, it.rank))
        .collect()
}

fn order(hub: &TestHub) -> Vec<String> {
    ranks(hub).into_iter().map(|(id, _)| id).collect()
}

fn saved_event(hub: &TestHub, id: &str) -> Value {
    export(&hub.dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("no event {id}"))
}

fn five() -> Vec<(&'static str, Kind, State)> {
    vec![
        ("D-1", Kind::Do, State::Open),
        ("Q-2", Kind::Question, State::Open),
        ("D-3", Kind::Do, State::Doing),
        ("R-4", Kind::Review, State::Open),
        ("D-5", Kind::Do, State::Open),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_applies_at_once_keeps_ranks_dense_and_records_its_context() {
    let (hub, token) = hub_with(&five(), &[]).await;
    // R-4 from 4 to 2: directly above Q-2.
    let r = hub
        .post("/events", &token, &mv(1, "R-4", json!({ "before": "Q-2" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["rank"], 2);
    // The answer carries the hub's order, as /state has it.
    let shown: Vec<Value> = r.json()["state"]["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["id"].clone())
        .collect();
    assert_eq!(
        shown,
        [
            json!("D-1"),
            json!("R-4"),
            json!("Q-2"),
            json!("D-3"),
            json!("D-5")
        ]
    );
    assert_eq!(
        ranks(&hub),
        [
            ("D-1".to_string(), 1),
            ("R-4".to_string(), 2),
            ("Q-2".to_string(), 3),
            ("D-3".to_string(), 4),
            ("D-5".to_string(), 5)
        ]
    );
    let e = saved_event(&hub, &uuid(1));
    assert_eq!(e["type"], "rank");
    assert_eq!(e["status"], "new", "waits for the agent");
    assert_eq!(
        e["payload"],
        json!({ "before": "Q-2", "from": 4, "to": 2, "above": "D-1", "below": "Q-2" })
    );
    // To the top, and to the bottom (below the last row): no neighbour on that side.
    let r = hub
        .post("/events", &token, &mv(2, "D-5", json!({ "before": "D-1" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        saved_event(&hub, &uuid(2))["payload"],
        json!({ "before": "D-1", "from": 5, "to": 1, "above": null, "below": "D-1" })
    );
    let r = hub
        .post("/events", &token, &mv(3, "D-5", json!({ "after": "D-3" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        saved_event(&hub, &uuid(3))["payload"],
        json!({ "after": "D-3", "from": 1, "to": 5, "above": "D-3", "below": null })
    );
    assert_eq!(order(&hub), ["D-1", "R-4", "Q-2", "D-3", "D-5"]);
    // mc inbox shows each move with its context.
    let (code, out) = mc(&hub.dir, &["inbox", "read"]);
    assert_eq!(code, 0, "{out}");
    let shown: Vec<&Value> = out["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "rank")
        .collect();
    assert_eq!(shown.len(), 3, "{out}");
    assert_eq!(shown[0]["itemId"], "R-4");
    assert_eq!(shown[0]["payload"]["from"], 4);
    assert_eq!(shown[0]["payload"]["to"], 2);
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn neighbours_are_what_the_user_sees_and_deferred_ranks_count() {
    // D-3 is deferred and holds rank 3: the page does not show it, so it is no neighbour.
    let (hub, token) = hub_with(
        &[
            ("D-1", Kind::Do, State::Open),
            ("D-2", Kind::Do, State::Open),
            ("D-3", Kind::Do, State::Deferred),
            ("D-4", Kind::Do, State::Open),
        ],
        &[],
    )
    .await;
    let r = hub
        .post("/events", &token, &mv(10, "D-1", json!({ "after": "D-2" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-2", "D-1", "D-3", "D-4"]);
    assert_eq!(
        saved_event(&hub, &uuid(10))["payload"],
        json!({ "after": "D-2", "from": 1, "to": 2, "above": "D-2", "below": "D-4" })
    );
    // Directly above D-4 as the user sees it already: no move, though D-3 sits between.
    let before = saved(&hub.dir);
    let r = hub
        .post(
            "/events",
            &token,
            &mv(11, "D-1", json!({ "before": "D-4" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["unchanged"], true, "{}", r.body);
    assert_eq!(saved(&hub.dir), before);
    // A deferred item that is not due is not in the queue the user sees.
    let r = hub
        .post(
            "/events",
            &token,
            &mv(12, "D-4", json!({ "before": "D-3" })),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["changed"], true);
    assert_eq!(saved(&hub.dir), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_due_deferral_is_a_neighbour_like_an_open_item() {
    let (tmp, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Open),
            ("D-2", Kind::Do, State::Deferred),
            ("D-3", Kind::Do, State::Open),
        ],
        &[],
    );
    // D-2's time has come; no write has released it yet.
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            tx.execute(
                "UPDATE items SET defer_until = '2026-01-01T00:00:00.000Z' WHERE id = 'D-2'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let r = hub
        .post("/events", &token, &mv(1, "D-3", json!({ "before": "D-2" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-3", "D-2"]);
    assert_eq!(
        saved_event(&hub, &uuid(1))["payload"],
        json!({ "before": "D-2", "from": 3, "to": 2, "above": "D-1", "below": "D-2" })
    );
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_neighbour_that_closed_or_changed_level_refuses_the_move_by_name() {
    let (hub, token) = hub_with(&levelled(), &levels()).await;
    // D-2 is done since the page drew it (the page's numbers would be stale too).
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "close", "D-2"],
        &json!({ "state": "done", "receipt": "shipped" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let before = saved(&hub.dir);
    let r = hub
        .post("/events", &token, &mv(1, "D-3", json!({ "before": "D-2" })))
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    let v = r.json();
    assert_eq!(v["changed"], true, "{v}");
    assert_eq!(v["reason"], "D-2 is no longer in the queue", "{v}");
    assert_eq!(v["item"]["id"], "D-3", "{v}");
    assert!(
        v["state"]["queue"]
            .as_array()
            .unwrap()
            .iter()
            .all(|it| it["id"] != "D-2"),
        "the refusal carries the hub's order: {v}"
    );
    assert_eq!(saved(&hub.dir), before, "a refusal saves nothing");
    // The agent moved D-5 to eventually: a drop next to it under Whenever is refused.
    let v = stored(&hub, "D-5").version;
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", "D-5", "--version", &v.to_string()],
        r#"{"urgency":{"level":"eventually","reason":"no date"}}"#,
    );
    assert_eq!(code, 0, "{out}");
    let before = saved(&hub.dir);
    let r = hub
        .post(
            "/events",
            &token,
            &mv(2, "D-3", json!({ "after": "D-5", "level": "whenever" })),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["reason"], "D-5 is no longer in Whenever");
    // Without a level the item stays in its own: a neighbour in another level is refused,
    // and the item never takes the neighbour's level.
    let r = hub
        .post("/events", &token, &mv(3, "D-3", json!({ "before": "D-6" })))
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["reason"], "D-6 is no longer in Today");
    assert_eq!(saved(&hub.dir), before);
    assert_eq!(stored(&hub, "D-3").urgency.level, UrgencyLevel::Today);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_card_is_refused_and_a_repeat_moves_nothing() {
    let (hub, token) = hub_with(&five(), &[]).await;
    let before = order(&hub);
    let rev = mc::store::item(hub.store().conn(), "D-5")
        .unwrap()
        .unwrap()
        .content_rev;
    // seenVersion is judged first, before the neighbour or a no-op.
    let mut stale = mv(20, "D-5", json!({ "before": "D-1" }));
    stale["seenVersion"] = json!(rev + 1);
    let r = hub.post_raw("/events", &token, &stale).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["changed"], true);
    // D-5 is directly below R-4 already: a no-op, but stale, so refused.
    let mut stale = mv(18, "D-5", json!({ "after": "R-4" }));
    stale["seenVersion"] = json!(rev + 1);
    let r = hub.post_raw("/events", &token, &stale).await;
    assert_eq!(r.status, 409, "a stale no-op is still refused: {}", r.body);
    assert!(
        r.json()["reason"]
            .as_str()
            .unwrap()
            .contains("changed since")
    );
    assert_eq!(order(&hub), before, "nothing moved");
    // Without seenVersion: 400.
    let r = hub
        .post_raw(
            "/events",
            &token,
            &mv(21, "D-5", json!({ "before": "D-1" })),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "seenVersion");

    let r = hub
        .post(
            "/events",
            &token,
            &mv(22, "D-5", json!({ "before": "D-1" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let moved = order(&hub);
    assert_eq!(moved[0], "D-5");
    // The same event again: saved once, nothing moves again.
    let mut again = mv(22, "D-5", json!({ "before": "D-1" }));
    again["seenVersion"] = json!(rev);
    let r = hub.post_raw("/events", &token, &again).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.json().get("unchanged").is_none(), "{}", r.body);
    assert_eq!(order(&hub), moved);
    let n = export(&hub.dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["id"] == json!(uuid(22)))
        .count();
    assert_eq!(n, 1);
    // The same id for another neighbour, or after for before, is another action: refused.
    for payload in [json!({ "before": "Q-2" }), json!({ "after": "D-1" })] {
        let mut other = mv(22, "D-5", payload);
        other["seenVersion"] = json!(rev);
        let r = hub.post_raw("/events", &token, &other).await;
        assert_eq!(r.status, 409, "{}", r.body);
        assert_eq!(order(&hub), moved);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_to_where_the_item_is_saves_and_sends_nothing() {
    let (hub, token) = hub_with(&levelled(), &levels()).await;
    let before = saved(&hub.dir);
    for (n, item, payload) in [
        // Directly above its own next row, below its own previous one.
        (1, "D-2", json!({ "before": "D-3" })),
        (2, "D-3", json!({ "after": "D-2" })),
        (3, "D-3", json!({ "after": "D-2", "level": "today" })),
        // Across Doing: D-5 is directly below D-4 already.
        (4, "D-5", json!({ "after": "D-4" })),
        // The card's menu with the level it has.
        (5, "D-1", json!({ "level": "now" })),
    ] {
        for _ in 0..2 {
            // The same event id twice: a no-op both times, nothing saved either time.
            let r = hub
                .post("/events", &token, &mv(n, item, payload.clone()))
                .await;
            assert_eq!(r.status, 200, "{item} {payload}: {}", r.body);
            let v = r.json();
            assert_eq!(v["unchanged"], true, "{v}");
            assert_eq!(v["item"]["id"], item, "{v}");
            assert!(v.get("event").is_none(), "{v}");
            assert!(v["state"]["queue"].is_array(), "{v}");
            assert_eq!(saved(&hub.dir), before, "{item} {payload}");
        }
    }
    let (code, out) = mc(&hub.dir, &["inbox", "read"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["events"], json!([]), "nothing for the agent: {out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_open_or_doing_items_move_and_only_by_a_well_formed_neighbour() {
    let (hub, token) = hub_with(
        &[
            ("D-1", Kind::Do, State::Open),
            ("D-2", Kind::Do, State::Doing),
            ("D-3", Kind::Do, State::Deferred),
            ("D-4", Kind::Do, State::Done),
            ("D-5", Kind::Do, State::Open),
        ],
        &[],
    )
    .await;
    let before = saved(&hub.dir);
    let mut n = 30;
    for (item, payload, field, says) in [
        ("D-3", json!({ "before": "D-1" }), "itemId", "deferred"),
        ("D-4", json!({ "before": "D-1" }), "itemId", "done"),
        // A page from before moves by neighbour.
        (
            "D-1",
            json!({ "position": 2 }),
            "payload.position",
            "This page is older than the app. Reload it.",
        ),
        (
            "D-1",
            json!({ "position": 1, "level": "now" }),
            "payload.position",
            "This page is older than the app. Reload it.",
        ),
        (
            "D-1",
            json!({ "before": "D-5", "position": 2 }),
            "payload.position",
            "This page is older than the app. Reload it.",
        ),
        (
            "D-1",
            json!({ "before": "D-5", "after": "D-2" }),
            "payload",
            "not both",
        ),
        ("D-1", json!({ "before": "D-1" }), "payload", "itself"),
        (
            "D-1",
            json!({ "after": "D-1", "level": "now" }),
            "payload",
            "itself",
        ),
        ("D-1", json!({}), "payload", "before"),
        ("D-1", json!({ "before": 5 }), "payload", "before"),
        ("D-1", json!({ "after": null }), "payload", "before"),
        ("D-1", json!({ "before": "nope" }), "payload", "before"),
        ("D-1", json!({ "level": "soon" }), "payload", "eventually"),
        ("D-1", json!({ "level": 1 }), "payload", "eventually"),
        // Other keys are refused too: the hub records the context itself.
        (
            "D-1",
            json!({ "before": "D-5", "from": 1 }),
            "payload",
            "before",
        ),
    ] {
        n += 1;
        let r = hub
            .post("/events", &token, &mv(n, item, payload.clone()))
            .await;
        assert_eq!(r.status, 400, "{item} {payload}: {}", r.body);
        let v = r.json();
        assert_eq!(v["field"], field, "{item} {payload}: {v}");
        assert!(v["error"].as_str().unwrap().contains(says), "{v}");
    }
    assert_eq!(saved(&hub.dir), before, "a refusal saves nothing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_saved_by_number_before_moves_by_neighbour_still_checks_and_exports() {
    let (tmp, dir) = fresh();
    seed(&dir, &five(), &[]);
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            let mut e = event(
                "4d0c2a3b-0000-4000-8000-000000000999",
                mc::model::EventType::Rank,
                Some("R-4"),
                mc::model::EventStatus::New,
                "2026-12-01T11:00:00Z",
            );
            e.payload = json!({
                "position": 2, "level": "today", "from": 4, "to": 2,
                "above": "D-1", "below": "Q-2",
            });
            e.insert(tx)
        })
        .unwrap();
    assert_sound(&dir);
    let out = export(&dir);
    let e = out["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "rank")
        .cloned()
        .unwrap();
    assert_eq!(e["payload"]["position"], 2, "{e}");
    drop(tmp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_users_own_move_raises_no_alert() {
    let (hub, token) = hub_with(&five(), &[]).await;
    // The user is active now.
    let r = hub
        .post(
            "/presence",
            &token,
            &json!({ "activeAt": mc::clock::Timestamp::now().to_string() }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // D-5 above it, to the top.
    let r = hub
        .post(
            "/events",
            &token,
            &mv(60, "D-5", json!({ "before": "D-1" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let alerted: Vec<String> = mc::store::queue(hub.store().conn())
        .unwrap()
        .into_iter()
        .filter(|it| it.alerted_at.is_some())
        .map(|it| it.id)
        .collect();
    assert!(alerted.is_empty(), "{alerted:?}");
    let s = hub.get("/state", Some(&token)).await.json();
    assert!(
        s["queue"]
            .as_array()
            .unwrap()
            .iter()
            .all(|it| it["alertedAt"].is_null()),
        "{s}"
    );
}

// ---------------------------------------------------------------------------------------------
// Slice 7: levels

fn levelled() -> Vec<(&'static str, Kind, State)> {
    vec![
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Open),
        ("D-4", Kind::Do, State::Doing),
        ("D-5", Kind::Do, State::Open),
        ("D-6", Kind::Do, State::Open),
    ]
}

/// D-1 now | D-2 D-3 today | D-4 (doing) D-5 whenever | D-6 eventually.
fn levels() -> Vec<(&'static str, UrgencyLevel)> {
    use UrgencyLevel as L;
    vec![
        ("D-1", L::Now),
        ("D-4", L::Whenever),
        ("D-5", L::Whenever),
        ("D-6", L::Eventually),
    ]
}

fn level_move(n: u32, item: &str, payload: Value) -> Value {
    json!({ "id": uuid(n), "type": "rank", "itemId": item, "payload": payload })
}

fn stored(hub: &TestHub, id: &str) -> mc::model::Item {
    mc::store::item(hub.store().conn(), id).unwrap().unwrap()
}

/// The user is active now, so any alert would be raised in front of them.
async fn active(hub: &TestHub, token: &str) {
    let r = hub
        .post(
            "/presence",
            token,
            &json!({ "activeAt": mc::clock::Timestamp::now().to_string() }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
}

fn no_alerts(hub: &TestHub) {
    let alerted: Vec<String> = mc::store::queue(hub.store().conn())
        .unwrap()
        .into_iter()
        .filter(|it| it.alerted_at.is_some())
        .map(|it| it.id)
        .collect();
    assert!(alerted.is_empty(), "{alerted:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_under_another_header_sets_the_level_at_that_place_once_and_quietly() {
    let (hub, token) = hub_with(&levelled(), &levels()).await;
    active(&hub, &token).await;
    // D-5 (whenever) dropped under Today, between D-2 and D-3.
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(1, "D-5", json!({ "before": "D-3", "level": "today" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-2", "D-5", "D-3", "D-4", "D-6"]);
    let it = stored(&hub, "D-5");
    assert_eq!(it.urgency.level, UrgencyLevel::Today);
    assert_eq!(it.urgency.set_by, Some(mc::model::SetBy::User));
    assert_eq!(
        it.urgency.reason, None,
        "\"set by you\" shows in place of the reason"
    );
    // The page and the agent see the mark.
    assert_eq!(r.json()["item"]["urgency"]["setBy"], "user");
    let (code, out) = mc(&hub.dir, &["item", "show", "D-5"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        out["item"]["urgency"],
        json!({ "level": "today", "setBy": "user" })
    );
    let (code, out) = mc(&hub.dir, &["snapshot"]);
    assert_eq!(code, 0, "{out}");
    let q = out["queue"].as_array().unwrap();
    let d5 = q.iter().find(|e| e["id"] == "D-5").unwrap();
    assert_eq!(d5["levelSetBy"], "user");
    assert_eq!(d5["urgencyLevel"], "today");
    assert!(
        q.iter()
            .filter(|e| e["id"] != "D-5")
            .all(|e| e.get("levelSetBy").is_none())
    );
    // One event, with the new level and place.
    let events: Vec<Value> = export(&hub.dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["itemId"] == "D-5")
        .cloned()
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0]["payload"],
        json!({
            "before": "D-3", "level": "today", "levelFrom": "whenever",
            "from": 5, "to": 3, "above": "D-2", "below": "D-3",
        })
    );
    assert_eq!(events[0]["status"], "new");
    no_alerts(&hub);
    assert_sound(&hub.dir);

    // Set to now by the user: still no alert.
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(2, "D-6", json!({ "before": "D-1", "level": "now" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub)[0], "D-6");
    no_alerts(&hub);
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_at_the_very_top_takes_the_top_groups_level() {
    let (hub, token) = hub_with(&levelled(), &levels()).await;
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(1, "D-3", json!({ "before": "D-1", "level": "now" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-3", "D-1", "D-2", "D-4", "D-5", "D-6"]);
    assert_eq!(stored(&hub, "D-3").urgency.level, UrgencyLevel::Now);
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_inside_its_group_changes_place_only() {
    let (hub, token) = hub_with(&levelled(), &levels()).await;
    let before = stored(&hub, "D-3");
    // The page sends the group's own level with a drop under the same header.
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(1, "D-3", json!({ "before": "D-2", "level": "today" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-3", "D-2", "D-4", "D-5", "D-6"]);
    let it = stored(&hub, "D-3");
    assert_eq!(it.urgency, before.urgency, "not marked as set by the user");
    let e = saved_event(&hub, &uuid(1));
    assert!(e["payload"].get("levelFrom").is_none(), "{e}");
    // A neighbour alone stays inside the item's level, a Doing item between or not.
    let r = hub
        .post("/events", &token, &mv(2, "D-5", json!({ "before": "D-4" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-3", "D-2", "D-5", "D-4", "D-6"]);
    assert_eq!(stored(&hub, "D-5").urgency.level, UrgencyLevel::Whenever);
    // The end of a group: below its last row, with that group's level.
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(3, "D-1", json!({ "after": "D-2", "level": "today" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-3", "D-2", "D-1", "D-5", "D-4", "D-6"]);
    assert_eq!(
        saved_event(&hub, &uuid(3))["payload"],
        json!({
            "after": "D-2", "level": "today", "levelFrom": "now",
            "from": 1, "to": 3, "above": "D-2", "below": "D-5",
        })
    );
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_level_menu_moves_the_item_to_the_top_of_its_new_level() {
    let (hub, token) = hub_with(&levelled(), &levels()).await;
    active(&hub, &token).await;
    // D-6 (eventually) to today from the card: the top of Today.
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(1, "D-6", json!({ "level": "today" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-6", "D-2", "D-3", "D-4", "D-5"]);
    let it = stored(&hub, "D-6");
    assert_eq!(
        (it.urgency.level, it.urgency.set_by),
        (UrgencyLevel::Today, Some(mc::model::SetBy::User))
    );
    assert_eq!(
        saved_event(&hub, &uuid(1))["payload"],
        json!({
            "level": "today", "levelFrom": "eventually",
            "from": 6, "to": 2, "above": "D-1", "below": "D-2",
        })
    );
    // A doing item's level too; down to eventually, the last group.
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(2, "D-4", json!({ "level": "eventually" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-6", "D-2", "D-3", "D-5", "D-4"]);
    no_alerts(&hub);

    // The agent setting the level clears the mark and moves it to the top of the new level.
    let v = stored(&hub, "D-6").version;
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", "D-6", "--version", &v.to_string()],
        r#"{"urgency":{"level":"whenever","reason":"no date"}}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(order(&hub), ["D-1", "D-2", "D-3", "D-6", "D-5", "D-4"]);
    let it = stored(&hub, "D-6");
    assert_eq!(it.urgency.set_by, None);
    assert_eq!(it.urgency.reason.as_deref(), Some("no date"));
    // The agent may not set the mark itself.
    let v = stored(&hub, "D-6").version;
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", "D-6", "--version", &v.to_string()],
        r#"{"urgency":{"level":"today","setBy":"user"}}"#,
    );
    assert_ne!(code, 0, "{out}");
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_into_an_empty_level_takes_its_top() {
    // All five are today: Now and Eventually are empty.
    let (hub, token) = hub_with(&five(), &[]).await;
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(1, "D-1", json!({ "level": "eventually" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["Q-2", "D-3", "R-4", "D-5", "D-1"]);
    let r = hub
        .post(
            "/events",
            &token,
            &level_move(2, "R-4", json!({ "level": "now" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["R-4", "Q-2", "D-3", "D-5", "D-1"]);
    assert_eq!(
        saved_event(&hub, &uuid(2))["payload"],
        json!({
            "level": "now", "levelFrom": "today",
            "from": 3, "to": 1, "above": null, "below": "Q-2",
        })
    );
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_state_body_carries_a_seq_that_orders_it() {
    let (hub, token) = hub_with(&five(), &[]).await;
    let seq = |v: &Value| v["seq"].as_u64().unwrap_or_else(|| panic!("no seq: {v}"));
    let s1 = seq(&hub.get("/state", Some(&token)).await.json());
    // A move's answer is taken after its write: later than any body read before it.
    let r = hub
        .post("/events", &token, &mv(1, "R-4", json!({ "before": "Q-2" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let s2 = seq(&r.json()["state"]);
    assert!(s2 > s1, "{s1} then {s2}");
    // Unchanged and refused answers carry one too, each later again.
    let r = hub
        .post("/events", &token, &mv(2, "R-4", json!({ "before": "Q-2" })))
        .await;
    assert_eq!(r.json()["unchanged"], true, "{}", r.body);
    let s3 = seq(&r.json()["state"]);
    let r = hub
        .post("/events", &token, &mv(3, "R-4", json!({ "before": "Q-9" })))
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    let s4 = seq(&r.json()["state"]);
    let s5 = seq(&hub.get("/state", Some(&token)).await.json());
    assert!(s2 < s3 && s3 < s4 && s4 < s5, "{s2} {s3} {s4} {s5}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_moves_answer_the_stream_sends_a_newer_state_even_if_unchanged() {
    // A page that took a move's answer drops any frame older than it. Even when the move changed
    // nothing (a no-op here), the stream follows with a frame newer than the answer, so a frame
    // the page dropped is never the last one it could get.
    let (hub, token) = hub_with(&five(), &[]).await;
    // The status poller's first report changes the view once; wait for it.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while hub.get("/state", Some(&token)).await.json()["agent"].is_null() {
        assert!(std::time::Instant::now() < deadline, "no status report");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    st.state_where(Duration::from_secs(3), |v| v["seq"].is_u64())
        .await;
    // A saved move first, and its frames; then the stream is quiet.
    let r = hub
        .post("/events", &token, &mv(1, "R-4", json!({ "before": "Q-2" })))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    hub.after_passes(Loop::Poll, 2).await;
    assert!(!st.ends_within(Duration::ZERO).await);
    let r = hub
        .post("/events", &token, &mv(2, "R-4", json!({ "before": "Q-2" })))
        .await;
    assert_eq!(r.json()["unchanged"], true, "{}", r.body);
    let a = r.json()["state"]["seq"].as_u64().unwrap();
    st.state_where(Duration::from_secs(3), |v| v["seq"].as_u64().unwrap() > a)
        .await;
}
