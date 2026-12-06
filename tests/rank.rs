//! The user's own move in the queue (`rank` events): `{position?, level?}`, the place to move
//! to and the level to set (slice 7: a drop under another header, or the card's level menu).
//! Applied by the hub at once, ranks kept dense, the move's context (from, to, the ids above
//! and below, the level it left) recorded for the agent, no alert.

mod common;

use std::path::Path;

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

fn mv(n: u32, item: &str, position: Value) -> Value {
    json!({ "id": uuid(n), "type": "rank", "itemId": item, "payload": { "position": position } })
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
    // R-4 from 4 to 2: below D-1, above Q-2.
    let r = hub.post("/events", &token, &mv(1, "R-4", json!(2))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["rank"], 2);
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
        json!({ "position": 2, "from": 4, "to": 2, "above": "D-1", "below": "Q-2" })
    );
    // To the top, and to the bottom: no neighbour on that side.
    let r = hub.post("/events", &token, &mv(2, "D-5", json!(1))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        saved_event(&hub, &uuid(2))["payload"],
        json!({ "position": 1, "from": 5, "to": 1, "above": null, "below": "D-1" })
    );
    let r = hub.post("/events", &token, &mv(3, "D-5", json!(5))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        saved_event(&hub, &uuid(3))["payload"],
        json!({ "position": 5, "from": 1, "to": 5, "above": "D-3", "below": null })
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
    // D-3 is deferred and holds rank 3: positions count it, neighbours skip it.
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
    let r = hub.post("/events", &token, &mv(10, "D-1", json!(3))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-2", "D-3", "D-1", "D-4"]);
    assert_eq!(
        saved_event(&hub, &uuid(10))["payload"],
        json!({ "position": 3, "from": 1, "to": 3, "above": "D-2", "below": "D-4" })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_card_is_refused_and_a_repeat_moves_nothing() {
    let (hub, token) = hub_with(&five(), &[]).await;
    let before = order(&hub);
    let rev = mc::store::item(hub.store().conn(), "D-5")
        .unwrap()
        .unwrap()
        .content_rev;
    let mut stale = mv(20, "D-5", json!(1));
    stale["seenVersion"] = json!(rev + 1);
    let r = hub.post_raw("/events", &token, &stale).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["changed"], true);
    assert_eq!(order(&hub), before, "nothing moved");
    // Without seenVersion: 400.
    let r = hub
        .post_raw("/events", &token, &mv(21, "D-5", json!(1)))
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "seenVersion");

    let r = hub.post("/events", &token, &mv(22, "D-5", json!(1))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let moved = order(&hub);
    assert_eq!(moved[0], "D-5");
    // The same event again: saved once, nothing moves again, even though D-5 is at 1 now.
    let mut again = mv(22, "D-5", json!(1));
    again["seenVersion"] = json!(rev);
    let r = hub.post_raw("/events", &token, &again).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), moved);
    let n = export(&hub.dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["id"] == json!(uuid(22)))
        .count();
    assert_eq!(n, 1);
    // The same id for another position is another action: refused.
    let mut other = mv(22, "D-5", json!(3));
    other["seenVersion"] = json!(rev);
    let r = hub.post_raw("/events", &token, &other).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(order(&hub), moved);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_open_or_doing_items_move_and_only_to_a_real_place() {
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
    for (item, position, field, says) in [
        ("D-3", json!(1), "itemId", "deferred"),
        ("D-4", json!(1), "itemId", "done"),
        ("D-1", json!(0), "payload.position", ""),
        ("D-1", json!(-2), "payload.position", ""),
        ("D-1", json!(1.5), "payload.position", ""),
        ("D-1", json!("2"), "payload.position", ""),
        ("D-1", json!(5), "payload.position", "1 to 4"),
        ("D-1", json!(1), "payload.position", "already"),
    ] {
        n += 1;
        let r = hub
            .post("/events", &token, &mv(n, item, position.clone()))
            .await;
        assert_eq!(r.status, 400, "{item} to {position}: {}", r.body);
        let v = r.json();
        assert_eq!(v["field"], field, "{item} to {position}: {v}");
        assert!(v["error"].as_str().unwrap().contains(says), "{v}");
    }
    // A level that is not one, an empty payload, or the level it has already: refused.
    for (payload, field, says) in [
        (json!({ "level": "soon" }), "payload.position", "eventually"),
        (json!({ "level": 1 }), "payload.position", "eventually"),
        (json!({}), "payload.position", ""),
        (
            json!({ "level": "today" }),
            "payload.level",
            "already today",
        ),
    ] {
        n += 1;
        let mut body = mv(n, "D-1", json!(1));
        body["payload"] = payload.clone();
        let r = hub.post("/events", &token, &body).await;
        assert_eq!(r.status, 400, "{payload}: {}", r.body);
        let v = r.json();
        assert_eq!(v["field"], field, "{payload}: {v}");
        assert!(v["error"].as_str().unwrap().contains(says), "{v}");
    }
    // Other keys in the payload are refused too: the hub records the context itself.
    let mut extra = mv(50, "D-1", json!(2));
    extra["payload"]["from"] = json!(1);
    let r = hub.post("/events", &token, &extra).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "payload.position");
    assert_eq!(saved(&hub.dir), before, "a refusal saves nothing");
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
    let r = hub.post("/events", &token, &mv(60, "D-5", json!(1))).await;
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
            &level_move(1, "D-5", json!({ "position": 3, "level": "today" })),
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
            "position": 3, "level": "today", "levelFrom": "whenever",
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
            &level_move(2, "D-6", json!({ "position": 1, "level": "now" })),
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
            &level_move(1, "D-3", json!({ "position": 1, "level": "now" })),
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
            &level_move(1, "D-3", json!({ "position": 2, "level": "today" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-3", "D-2", "D-4", "D-5", "D-6"]);
    let it = stored(&hub, "D-3");
    assert_eq!(it.urgency, before.urgency, "not marked as set by the user");
    let e = saved_event(&hub, &uuid(1));
    assert!(e["payload"].get("levelFrom").is_none(), "{e}");
    // A position alone (an older page) stays inside the item's level.
    let r = hub.post("/events", &token, &mv(2, "D-5", json!(1))).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(order(&hub), ["D-1", "D-3", "D-2", "D-5", "D-4", "D-6"]);
    assert_eq!(stored(&hub, "D-5").urgency.level, UrgencyLevel::Whenever);
    // Already at the top of its level: no move.
    let r = hub.post("/events", &token, &mv(3, "D-5", json!(1))).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.json()["error"].as_str().unwrap().contains("already at"));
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
