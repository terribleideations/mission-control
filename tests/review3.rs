//! Codex review 3: regression tests for the store, `mc` and the hub's HTTP routes. The adapter's
//! side (setup failures, the ping before replay) is in `channel.rs`; the page is checked in a
//! browser.

mod common;

use std::path::Path;
use std::time::Duration;

use common::hub::*;
use common::*;
use mc::Store;
use mc::actions::{Applied, EventInput, apply_event};
use mc::clock::Timestamp;
use mc::model::{Device, EventType, Kind, State};
use mc::schema::keys;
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
                item(id, *kind, *state, rank.max(1), "2026-12-01T10:00:00Z").insert(tx)?;
            }
            let last = items
                .iter()
                .map(|(id, _, _)| id[2..].parse::<i64>().unwrap())
                .max()
                .unwrap_or(0);
            mc::store::set_setting(tx, keys::ITEM_SEQ, &json!(last))?;
            Ok(())
        })
        .unwrap();
}

async fn hub_with(items: &[(&str, Kind, State)], opts: Opts) -> (TestHub, String) {
    let (tmp, dir) = fresh();
    seed(&dir, items);
    let hub = start_with(tmp, dir, opts).await;
    let (token, _) = hub.pair().await;
    (hub, token)
}

fn uuid(n: u32) -> String {
    format!("3c9e1f00-0000-4000-8000-{n:012}")
}

fn ev(id: &str, t: &str, item: Option<&str>, payload: Value) -> Value {
    let mut v = json!({ "id": id, "type": t, "payload": payload });
    if let Some(i) = item {
        v["itemId"] = json!(i);
    }
    v
}

fn decide_body(id: &str, item: &str, payload: Value, seen: i64) -> Value {
    let mut v = ev(id, "decide", Some(item), payload);
    v["seenVersion"] = json!(seen);
    v
}

/// Items, events and messages: what a refused write must leave as it was.
fn saved(dir: &Path) -> Value {
    let mut v = export(dir);
    v.as_object_mut().unwrap().remove("sessions");
    v.as_object_mut().unwrap().remove("settings");
    v
}

fn rev(dir: &Path, id: &str) -> i64 {
    show(dir, id)["contentRev"].as_i64().unwrap()
}

/// A user action on the hub's own path, without a hub, at `now`.
fn act_at(dir: &Path, now: Timestamp, id: &str, t: EventType, item: Option<&str>) -> Applied {
    let mut s = Store::open(dir).unwrap();
    let payload = match t {
        EventType::Message => json!({ "text": "and staging?" }),
        _ => json!({}),
    };
    s.write_at(now, |tx, now| {
        // Made on the item as it is stored now.
        let seen_version = match item {
            Some(i) if mc::actions::needs_seen_version(t) => {
                mc::store::item(tx, i)?.map(|it| it.content_rev)
            }
            _ => None,
        };
        apply_event(
            tx,
            now,
            Device::Mac,
            EventInput {
                id: id.into(),
                event_type: t,
                item_id: item.map(String::from),
                payload,
                seen_version,
            },
            std::path::Path::new("/nonexistent"),
        )
    })
    .unwrap()
}

fn close_item(dir: &Path, id: &str, body: Value, answers: Option<&str>) -> (i32, Value) {
    let mut args = vec!["item", "close", id];
    if let Some(a) = answers {
        args.extend(["--answers", a]);
    }
    let (code, out, _) = mc_in(dir, &args, &body.to_string());
    (code, out)
}

// ---------------------------------------------------------------------------------------------
// 1. A decision binds to the content the user saw

#[test]
fn content_rev_moves_with_content_and_state_not_with_rank() {
    let (_t, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-1 deploy?"));
    let d = add(&dir, &add_body("do", "FF-2 other"));
    assert_eq!(rev(&dir, &q), 1);
    // Rank: the version moves, the content revision does not.
    let (code, out, _) = mc_in(
        &dir,
        &["queue", "rank"],
        &json!({ "ids": [d, q] }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(show(&dir, &q)["version"], 2);
    assert_eq!(rev(&dir, &q), 1, "rank is not content");
    // A content edit moves it.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &q, "--version", "2"],
        &json!({ "ask": "Deploy to production?" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(rev(&dir, &q), 2);
    // A state change moves it, whoever makes it.
    let (code, out) = close_item(
        &dir,
        &q,
        json!({ "state": "withdrawn", "receipt": "moot" }),
        None,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(rev(&dir, &q), 3);
    assert_sound(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_on_a_question_that_changed_is_refused_with_the_new_wording() {
    let (hub, token) = hub_with(&[("Q-1", Kind::Question, State::Open)], Opts::default()).await;
    // The agent rewords it after the page showed revision 1; option ids stay the same.
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", "Q-1", "--version", "1"],
        &json!({ "ask": "Deploy to production?" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let before = saved(&hub.dir);
    for (n, payload) in [
        (1, json!({ "optionId": "yes" })),
        (2, json!({ "text": "yes" })),
    ] {
        let r = hub
            .post("/events", &token, &decide_body(&uuid(n), "Q-1", payload, 1))
            .await;
        assert_eq!(r.status, 409, "{}", r.body);
        let v = r.json();
        assert_eq!(v["changed"], true, "{v}");
        assert_eq!(v["item"]["ask"], "Deploy to production?");
        assert_eq!(v["item"]["contentRev"], 2);
        assert_eq!(saved(&hub.dir), before, "nothing saved");
    }
    // Decided on what the user now sees.
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(&uuid(3), "Q-1", json!({ "optionId": "yes" }), 2),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // A retry of that same event after the decision moved the revision: still the saved one.
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(&uuid(3), "Q-1", json!({ "optionId": "yes" }), 2),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // A decide must say what it saw; a message may not.
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(4), "decide", Some("Q-1"), json!({ "text": "x" })),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "seenVersion");
    let mut msg = ev(&uuid(5), "message", Some("Q-1"), json!({ "text": "x" }));
    msg["seenVersion"] = json!(1);
    let r = hub.post("/events", &token, &msg).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// 2. A state-changing --answers names the event that made the state

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_decide_cannot_finish_a_newer_decision() {
    let (hub, token) = hub_with(&[("Q-1", Kind::Question, State::Open)], Opts::default()).await;
    let a = uuid(1);
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(&a, "Q-1", json!({ "text": "A" }), 1),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(show(&hub.dir, "Q-1")["stateEvent"], json!(a));
    // The agent reopens it; the user decides again.
    let (code, out) = close_item(
        &hub.dir,
        "Q-1",
        json!({ "state": "open", "reason": "the release moved" }),
        None,
    );
    assert_eq!(code, 0, "{out}");
    let b = uuid(2);
    let seen = rev(&hub.dir, "Q-1");
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(&b, "Q-1", json!({ "text": "B" }), seen),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);

    // A late close answering A: refused, nothing saved.
    let before = saved(&hub.dir);
    let (code, out) = close_item(
        &hub.dir,
        "Q-1",
        json!({ "state": "done", "receipt": "did A" }),
        Some(&a),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "answers");
    assert_eq!(out["current"]["decision"]["text"], "B");
    assert_eq!(saved(&hub.dir), before);
    // Answering B finishes it.
    let (code, out) = close_item(
        &hub.dir,
        "Q-1",
        json!({ "state": "done", "receipt": "did B" }),
        Some(&b),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["receipt"], "did B");
    assert_eq!(out["answered"]["id"], json!(b));
    // A Reply answered later is still fine: ordinary replies outlive state changes.
    let (code, out, _) = mc_in(
        &hub.dir,
        &["say", "--answers", &a],
        &json!({ "itemId": "Q-1", "text": "A was overtaken by B." }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_done_cannot_put_its_receipt_on_a_newer_done() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)], Opts::default()).await;
    let d1 = uuid(1);
    let r = hub
        .post("/events", &token, &ev(&d1, "done", Some("D-1"), json!({})))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let (code, out) = close_item(
        &hub.dir,
        "D-1",
        json!({ "state": "open", "reason": "not merged after all" }),
        None,
    );
    assert_eq!(code, 0, "{out}");
    let d2 = uuid(2);
    let r = hub
        .post("/events", &token, &ev(&d2, "done", Some("D-1"), json!({})))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let before = saved(&hub.dir);
    let (code, out) = close_item(
        &hub.dir,
        "D-1",
        json!({ "state": "done", "receipt": "merged #1" }),
        Some(&d1),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "answers");
    assert_eq!(saved(&hub.dir), before);
    let (code, out) = close_item(
        &hub.dir,
        "D-1",
        json!({ "state": "done", "receipt": "merged #2" }),
        Some(&d2),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["receipt"], "merged #2");
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// 4. mc item add --answers: the terminal item and needs-terminal in one transaction

fn terminal_body(blocks: &str) -> Value {
    json!({
        "kind": "do",
        "title": "Approve the push in worker-3",
        "why": "the push was refused from here",
        "urgency": { "level": "today", "reason": "the release waits on it" },
        "blocks": blocks,
        "terminal": {
            "session": "worker-3",
            "command": "tmux attach -t worker-3",
            "sentence": "Yes, push FF-1234.",
        },
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_answers_makes_the_terminal_item_and_closes_the_event_together() {
    let (hub, token) = hub_with(
        &[
            ("Q-1", Kind::Question, State::Open),
            ("Q-2", Kind::Question, State::Open),
        ],
        Opts::default(),
    )
    .await;
    let e = uuid(1);
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(&e, "Q-1", json!({ "optionId": "yes" }), 1),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);

    let before = saved(&hub.dir);
    // Not a terminal item, or blocking another item than the event's: refused, nothing saved.
    let mut plain = terminal_body("Q-1");
    plain.as_object_mut().unwrap().remove("terminal");
    for (body, field) in [(plain, "answers"), (terminal_body("Q-2"), "answers")] {
        let (code, out, _) = mc_in(
            &hub.dir,
            &["item", "add", "--answers", &e],
            &body.to_string(),
        );
        assert_eq!(code, 2, "{out}");
        assert_eq!(out["field"], field, "{out}");
        assert_eq!(saved(&hub.dir), before);
    }

    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "add", "--answers", &e],
        &terminal_body("Q-1").to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let id = out["item"]["id"].as_str().unwrap().to_string();
    assert_eq!(out["item"]["blocks"], "Q-1");
    assert_eq!(out["answered"]["outcome"]["kind"], "needs-terminal");

    // Again: the event is closed, exit 4, and no second item.
    let before = saved(&hub.dir);
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "add", "--answers", &e],
        &terminal_body("Q-1").to_string(),
    );
    assert_eq!(code, 4, "{out}");
    assert_eq!(saved(&hub.dir), before);
    assert_eq!(show(&hub.dir, &id)["terminal"]["session"], "worker-3");
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// 5. A damaged store refuses writes

/// The bad-row fixture of `mc check`: a row that breaks a CHECK, written around it.
fn corrupt(dir: &Path, sql: &str) {
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute_batch("PRAGMA ignore_check_constraints = ON; PRAGMA foreign_keys = OFF;")
        .unwrap();
    c.execute_batch(sql).unwrap();
}

#[test]
fn mc_refuses_writes_to_a_store_that_fails_quick_check() {
    let (_t, dir) = populated();
    corrupt(&dir, "UPDATE items SET version = 0 WHERE id = 'Q-1'");
    let before = std::fs::read(dir.join("mc.db")).unwrap();
    for (args, body) in [
        (vec!["item", "add"], add_body("do", "FF-9 x").to_string()),
        (vec!["say"], json!({ "text": "hello" }).to_string()),
        (vec!["queue", "rank"], json!({ "ids": [] }).to_string()),
    ] {
        let (code, out, _) = mc_in(&dir, &args, &body);
        assert_eq!(code, 1, "{args:?}: {out}");
        assert!(
            out["error"].as_str().unwrap().contains("integrity check"),
            "{out}"
        );
    }
    let (code, out) = mc(&dir, &["inbox", "start", "e1"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        std::fs::read(dir.join("mc.db")).unwrap(),
        before,
        "nothing written"
    );
    // Reads still work, and status carries the warning.
    let (code, out) = mc(&dir, &["status", "--port", "1"]);
    assert_eq!(code, 0, "{out}");
    assert!(out["degraded"].is_string(), "{out}");
    let (code, _) = mc(&dir, &["inbox", "read"]);
    assert_eq!(code, 0);
    // A sound store: no warning.
    let (_t2, dir2) = populated();
    let (_, out) = mc(&dir2, &["status", "--port", "1"]);
    assert_eq!(out["degraded"], Value::Null);
}

async fn wait_for(within: Duration, what: &str, mut f: impl AsyncFnMut() -> bool) {
    let deadline = std::time::Instant::now() + within;
    while !f().await {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hub_goes_degraded_on_its_timer_and_refuses_writes_with_503() {
    let (tmp, dir) = populated();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            integrity: Duration::from_millis(200),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    let s = hub.get("/state", Some(&token)).await.json();
    assert_eq!(s["degraded"], Value::Null);

    corrupt(&hub.dir, "UPDATE items SET version = 0 WHERE id = 'Q-1'");
    wait_for(Duration::from_secs(5), "degraded", async || {
        hub.get("/state", Some(&token)).await.json()["degraded"].is_string()
    })
    .await;
    let before = saved(&hub.dir);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "message", None, json!({ "text": "hi" })),
        )
        .await;
    assert_eq!(r.status, 503, "{}", r.body);
    let r = hub.post("/presence", &token, &json!({})).await;
    assert_eq!(r.status, 503, "{}", r.body);
    assert_eq!(saved(&hub.dir), before);
    // Reads go on.
    assert_eq!(hub.get("/general", Some(&token)).await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_poll_error_runs_the_check_at_once() {
    let (tmp, dir) = populated();
    // The timer is far off: only the poll error can find it.
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    // A row the view cannot load.
    corrupt(&hub.dir, "UPDATE items SET kind = 'task' WHERE id = 'Q-1'");
    let mut st = Stream::open(hub.port, stream_req(&hub, &token)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut warned = false;
    while let Some(f) = st.next_frame(deadline).await {
        if let Some(d) = f.strip_prefix("event: state\ndata: ") {
            let v: Value = serde_json::from_str(d).unwrap();
            if v["degraded"].is_string() {
                warned = true;
                break;
            }
        }
    }
    assert!(warned, "the stream carries the warning");
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "message", None, json!({ "text": "hi" })),
        )
        .await;
    assert_eq!(r.status, 503, "{}", r.body);
}

// ---------------------------------------------------------------------------------------------
// 7. Deferral expiry: one view of the item everywhere

/// `id` deferred until `until`, written a second before then (so the write itself does not
/// release it).
fn deferred_until(dir: &Path, id: &str, until: Timestamp) {
    let mut s = Store::open(dir).unwrap();
    s.write_at(until.minus(time::Duration::seconds(1)), |tx, _| {
        let mut it = mc::store::item(tx, id)?.unwrap();
        it.defer_until = Some(until);
        it.save(tx)?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_put_back_of_a_due_deferral_applies_and_reports_what_commits() {
    let (_t, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Deferred),
            ("D-2", Kind::Do, State::Deferred),
        ],
    );
    let now = Timestamp::now();
    deferred_until(&dir, "D-1", now.minus(time::Duration::seconds(1)));
    // Due, still stored deferred (nothing has written since).
    assert_eq!(show(&dir, "D-1")["state"], "deferred");
    let a = act_at(&dir, now, &uuid(1), EventType::Putback, Some("D-1"));
    let Applied::Saved { item, .. } = a else {
        panic!("refused: {a:?}");
    };
    assert_eq!(item.unwrap().state, State::Open);
    let stored = show(&dir, "D-1");
    assert_eq!(
        stored["state"], "open",
        "what was returned is what is stored"
    );
    assert_eq!(stored["stateEvent"], json!(uuid(1)));
    // Start on a due deferral: it is open now, so it starts.
    deferred_until(&dir, "D-2", now.minus(time::Duration::seconds(1)));
    let a = act_at(&dir, now, &uuid(2), EventType::Start, Some("D-2"));
    assert!(matches!(a, Applied::Saved { .. }), "{a:?}");
    assert_eq!(show(&dir, "D-2")["state"], "doing");
    assert_sound(&dir);
}

#[test]
fn the_agent_closes_and_decides_on_the_state_the_item_is_in_now() {
    let (_t, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Deferred),
            ("Q-2", Kind::Question, State::Deferred),
            ("Q-3", Kind::Question, State::Deferred),
        ],
    );
    // Not due: deferred → done with a receipt (verified merged before the deferral ends).
    let (code, out) = close_item(
        &dir,
        "D-1",
        json!({ "state": "done", "receipt": "merged early" }),
        None,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["state"], "done");
    assert!(out["item"].get("deferUntil").is_none());
    // Due: open now, so it can be decided.
    deferred_until(
        &dir,
        "Q-2",
        Timestamp::now().minus(time::Duration::seconds(1)),
    );
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "Q-2", "--via", "telegram"],
        &json!({ "text": "yes" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["state"], "decided");
    // Not due: a deferred question cannot be decided; exit 2 naming the state.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "Q-3", "--via", "telegram"],
        &json!({ "text": "yes" }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "state");
    assert_eq!(out["current"]["id"], "Q-3");
    assert_eq!(out["current"]["state"], "deferred");
    assert_sound(&dir);
}

#[test]
fn the_alert_rule_counts_a_due_deferral_as_open() {
    let (_t, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Deferred),
            ("D-2", Kind::Do, State::Open),
        ],
    );
    deferred_until(
        &dir,
        "D-1",
        Timestamp::now().minus(time::Duration::seconds(1)),
    );
    // D-1 returns in this very write; an arrival at today never alerts, wherever it lands.
    let mut b = add_body("do", "FF-3 between");
    b["position"] = json!(2);
    let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["alert"]["raised"], false, "{out}");
    assert_eq!(show(&dir, "D-1")["state"], "open");
}

// ---------------------------------------------------------------------------------------------
// 8. Presence

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activity_never_moves_back() {
    let (hub, token) = hub_with(
        &[
            ("D-1", Kind::Do, State::Open),
            ("D-2", Kind::Do, State::Open),
        ],
        Opts::default(),
    )
    .await;
    let now = Timestamp::now();
    let r = hub
        .post("/presence", &token, &json!({ "activeAt": now.to_string() }))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // A delayed request with an older activity time does not move it back.
    let old = now.minus(time::Duration::minutes(3));
    let r = hub
        .post("/presence", &token, &json!({ "activeAt": old.to_string() }))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["lastPageActivity"], json!(now.to_string()));
}

// ---------------------------------------------------------------------------------------------
// 11. One close path; replied needs the reply; unknown needs a note

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_close_refuses_replied_and_a_bare_unknown_and_say_clears_stuck() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)], Opts::default()).await;
    let e = uuid(1);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&e, "message", Some("D-1"), json!({ "text": "and?" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let before = saved(&hub.dir);
    let (code, out) = mc(&hub.dir, &["inbox", "close", &e, "--outcome", "replied"]);
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "outcome");
    assert!(out["error"].as_str().unwrap().contains("mc say --answers"));
    for args in [
        vec!["inbox", "close", e.as_str(), "--outcome", "unknown"],
        vec![
            "inbox",
            "close",
            e.as_str(),
            "--outcome",
            "unknown",
            "--note",
            "  ",
        ],
    ] {
        let (code, out) = mc(&hub.dir, &args);
        assert_eq!(code, 2, "{args:?}: {out}");
        assert_eq!(out["field"], "note");
    }
    assert_eq!(saved(&hub.dir), before);

    // A stuck event answered with mc say: closed, and no longer stuck.
    let mut s = Store::open(&hub.dir).unwrap();
    s.write(|tx, _| {
        tx.execute(
            "UPDATE events SET status = 'delivered', send_count = 3, stuck = 1, \
             last_sent_at = at WHERE id = ?1",
            [&e],
        )?;
        Ok(())
    })
    .unwrap();
    let (code, out, _) = mc_in(
        &hub.dir,
        &["say", "--answers", &e],
        &json!({ "itemId": "D-1", "text": "Done." }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["answered"]["outcome"]["kind"], "replied");
    assert_eq!(out["answered"]["stuck"], false);
    let s = hub.get("/state", Some(&token)).await.json();
    assert_eq!(s["stuck"], json!([]));
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// 12. Ordering

#[test]
fn events_saved_in_one_millisecond_keep_their_saved_order() {
    let (_t, dir) = fresh();
    seed(&dir, &[("D-1", Kind::Do, State::Open)]);
    let at = Timestamp::now();
    // Start, then Put back, in the same millisecond, with ids that sort the other way.
    let start = "ffff0000-0000-4000-8000-000000000001";
    let putback = "0000ffff-0000-4000-8000-000000000002";
    assert!(matches!(
        act_at(&dir, at, start, EventType::Start, Some("D-1")),
        Applied::Saved { .. }
    ));
    assert!(matches!(
        act_at(&dir, at, putback, EventType::Putback, Some("D-1")),
        Applied::Saved { .. }
    ));
    let (_, inbox) = mc(&dir, &["inbox", "read"]);
    let ids: Vec<&str> = inbox["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [start, putback], "inbox");
    let (_, snap) = mc(&dir, &["snapshot"]);
    let ids: Vec<&str> = snap["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [start, putback], "snapshot");
    let s = Store::open(&dir).unwrap();
    let replay = s.read(mc::channel::replay).unwrap();
    let ids: Vec<&str> = replay.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, [start, putback], "replay");
    let due = s
        .read(|c| {
            mc::channel::due(
                c,
                at.plus(time::Duration::seconds(10)),
                mc::channel::Timing::default(),
                false,
            )
        })
        .unwrap();
    let ids: Vec<&str> = due.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, [start, putback], "delivery");
}

#[test]
fn a_stuck_event_shows_however_much_traffic_follows() {
    let (_t, dir) = fresh();
    let mut s = Store::open(&dir).unwrap();
    let t0 = Timestamp::now().minus(time::Duration::hours(2));
    let stuck = uuid(1);
    s.write(|tx, _| {
        let mut e = event(
            &stuck,
            EventType::Message,
            None,
            mc::model::EventStatus::Delivered,
            "2026-12-02T10:00:00Z",
        );
        e.at = t0;
        e.last_sent_at = Some(t0);
        e.send_count = 3;
        e.stuck = true;
        e.insert(tx)?;
        // 250 newer events, closed in the last day.
        for n in 0..250 {
            let mut e = event(
                &uuid(100 + n),
                EventType::Message,
                None,
                mc::model::EventStatus::Closed,
                "2026-12-02T10:00:00Z",
            );
            let at = t0.plus(time::Duration::seconds(n as i64 + 1));
            e.at = at;
            e.last_sent_at = Some(at);
            e.started_at = Some(at);
            e.closed_at = Some(at);
            e.outcome.as_mut().unwrap().at = at;
            e.insert(tx)?;
        }
        Ok(())
    })
    .unwrap();
    let v = s
        .read(|c| Ok(serde_json::to_value(mc::view::state(c, Timestamp::now())?)?))
        .unwrap();
    assert_eq!(
        v["events"].as_array().unwrap().len(),
        200,
        "the history is capped"
    );
    let ids: Vec<&Value> = v["stuck"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert_eq!(ids, [&json!(stuck)]);
}

// ---------------------------------------------------------------------------------------------
// 13. mc auth revoke

#[test]
fn revoke_checks_the_id_shape_and_never_echoes_it() {
    let (_t, dir) = populated();
    let before = export(&dir);
    let long = "a".repeat(64);
    for bad in [GITHUB_PAT, "s-zzzzzzzz", "s-1234", long.as_str()] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mc"))
            .env("MC_CONFIG", "none")
            .args(["auth", "revoke", bad])
            .env("MC_STATE_DIR", &dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{text}");
        assert!(!text.contains(bad), "echoed: {text}");
    }
    // The right shape, but no such session: refused without the id either.
    let (code, out) = mc(&dir, &["auth", "revoke", "s-0badf00d"]);
    assert_eq!(code, 2, "{out}");
    assert!(!out.to_string().contains("0badf00d"), "{out}");
    assert_eq!(export(&dir), before);
}

// ---------------------------------------------------------------------------------------------
// 15. Import: the user's own tasks, with no event

#[test]
fn import_keeps_added_by_user_and_makes_no_event() {
    let (_t, dir) = fresh();
    let mut b = add_body("do", "Call the bank");
    b["addedBy"] = json!("user");
    // Only an import may say who added it.
    let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "addedBy");
    let (code, out, _) = mc_in(&dir, &["item", "add", "--import"], &b.to_string());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["addedBy"], "user");
    assert_eq!(export(&dir)["events"], json!([]), "no event");
    // An import without addedBy is the agent's.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "add", "--import"],
        &add_body("do", "FF-2 x").to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["addedBy"], "chief-of-staff");
    // --import and --answers do not go together.
    let (code, _, _) = mc_in(
        &dir,
        &["item", "add", "--import", "--answers", "e1"],
        &b.to_string(),
    );
    assert_eq!(code, 1);
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// 16. mc item decide: exit codes and rollback

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decide_answers_rolls_back_on_a_wrong_thread_or_a_closed_event() {
    let (hub, token) = hub_with(
        &[
            ("Q-1", Kind::Question, State::Open),
            ("Q-2", Kind::Question, State::Open),
        ],
        Opts::default(),
    )
    .await;
    let m = uuid(1);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&m, "message", Some("Q-2"), json!({ "text": "yes on Q-1" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let decide = |answers: &str| {
        mc_in(
            &hub.dir,
            &[
                "item",
                "decide",
                "Q-1",
                "--via",
                "telegram",
                "--answers",
                answers,
            ],
            &json!({ "text": "yes" }).to_string(),
        )
    };
    // An event from another thread: exit 2, nothing saved.
    let before = saved(&hub.dir);
    let (code, out, _) = decide(&m);
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "answers");
    assert_eq!(saved(&hub.dir), before);
    // A closed event: exit 4, nothing saved.
    let (code, out) = mc(&hub.dir, &["inbox", "close", &m, "--outcome", "declined"]);
    assert_eq!(code, 0, "{out}");
    let before = saved(&hub.dir);
    let (code, out, _) = decide(&m);
    assert_eq!(code, 4, "{out}");
    assert_eq!(saved(&hub.dir), before);
    assert_eq!(show(&hub.dir, "Q-1")["state"], "open");
}

// =============================================================================================
// Codex's verification of the review 3 fixes

/// `mc item show`'s thread: (eventId, delivery) of each user message.
fn deliveries(dir: &Path, id: &str) -> Vec<(Value, Value)> {
    let (code, out) = mc(dir, &["item", "show", id]);
    assert_eq!(code, 0, "{out}");
    out["thread"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["from"] == "user")
        .map(|m| (m["eventId"].clone(), m["delivery"].clone()))
        .collect()
}

// B. The receipt guard is for superseded decide and done events only: a fresh Reply on the
// item may finish it, decided → done or the receipt on an item already done.
#[test]
fn a_fresh_reply_may_close_the_item_with_a_receipt() {
    let (_t, dir) = fresh();
    seed(
        &dir,
        &[
            ("Q-1", Kind::Question, State::Open),
            ("D-2", Kind::Do, State::Open),
        ],
    );
    // Decided on Telegram (no event), then a Reply in the app says the work is finished.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "Q-1", "--via", "telegram"],
        &json!({ "text": "yes, ship it" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let now = Timestamp::now();
    let reply = uuid(1);
    act_at(&dir, now, &reply, EventType::Message, Some("Q-1"));
    let (code, out) = close_item(
        &dir,
        "Q-1",
        json!({ "state": "done", "receipt": "shipped in v2.3" }),
        Some(&reply),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(show(&dir, "Q-1")["state"], "done");
    assert_eq!(event_row(&dir, &reply)["outcome"]["kind"], "applied");

    // Done by the user; a later Reply carries the receipt (the same-state close).
    let done = uuid(2);
    act_at(&dir, now, &done, EventType::Done, Some("D-2"));
    let reply = uuid(3);
    act_at(&dir, now, &reply, EventType::Message, Some("D-2"));
    let (code, out) = close_item(
        &dir,
        "D-2",
        json!({ "state": "done", "receipt": "PR 9 merged" }),
        Some(&reply),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(show(&dir, "D-2")["receipt"], "PR 9 merged");
    assert_sound(&dir);
}

fn event_row(dir: &Path, id: &str) -> Value {
    export(dir)["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == json!(id))
        .cloned()
        .unwrap_or_else(|| panic!("no event {id}"))
}

// 1. Every state action binds to the item as the user saw it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_state_action_on_an_item_that_changed_is_refused() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)], Opts::default()).await;
    // Without seenVersion: 400.
    let r = hub
        .post_raw(
            "/events",
            &token,
            &ev(&uuid(1), "done", Some("D-1"), json!({})),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["field"], "seenVersion");

    // The agent rewrites why after the page showed revision 1.
    let (code, out, _) = mc_in(
        &hub.dir,
        &["item", "update", "D-1", "--version", "1"],
        &json!({ "why": "the customer asked again" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let before = saved(&hub.dir);
    for (n, t, payload) in [
        (2, "done", json!({})),
        (3, "start", json!({})),
        (4, "drop", json!({})),
        (
            5,
            "later",
            json!({ "until": Timestamp::now().plus(time::Duration::hours(1)).to_string() }),
        ),
    ] {
        let mut body = ev(&uuid(n), t, Some("D-1"), payload);
        body["seenVersion"] = json!(1);
        let r = hub.post("/events", &token, &body).await;
        assert_eq!(r.status, 409, "{t}: {}", r.body);
        assert_eq!(r.json()["changed"], true);
        assert_eq!(r.json()["item"]["contentRev"], 2);
        assert_eq!(saved(&hub.dir), before, "{t}: nothing saved");
    }
    // Done on what the page now shows. The agent then reopens it; a Done the page made on the
    // revision before the reopen arrives late and is refused.
    let mut done = ev(&uuid(6), "done", Some("D-1"), json!({}));
    done["seenVersion"] = json!(2);
    let r = hub.post("/events", &token, &done).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let (code, out) = close_item(
        &hub.dir,
        "D-1",
        json!({ "state": "open", "reason": "the fix did not hold" }),
        None,
    );
    assert_eq!(code, 0, "{out}");
    let mut late = ev(&uuid(7), "done", Some("D-1"), json!({}));
    late["seenVersion"] = json!(2);
    let r = hub.post("/events", &token, &late).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(show(&hub.dir, "D-1")["state"], "open");
    assert_sound(&hub.dir);
}

// 2. `mc inbox start` refuses a decide or done that is no longer what set the item's state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_start_refuses_a_superseded_decide_or_done() {
    let (hub, token) = hub_with(
        &[
            ("Q-1", Kind::Question, State::Open),
            ("D-2", Kind::Do, State::Open),
        ],
        Opts::default(),
    )
    .await;
    let first = uuid(1);
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(&first, "Q-1", json!({ "optionId": "yes" }), 1),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let done = uuid(2);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&done, "done", Some("D-2"), json!({})),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    // The agent reopens both; the user decides Q-1 again.
    for id in ["Q-1", "D-2"] {
        let (code, out) = close_item(
            &hub.dir,
            id,
            json!({ "state": "open", "reason": "asked again" }),
            None,
        );
        assert_eq!(code, 0, "{out}");
    }
    let second = uuid(3);
    let r = hub
        .post(
            "/events",
            &token,
            &decide_body(
                &second,
                "Q-1",
                json!({ "optionId": "no" }),
                rev(&hub.dir, "Q-1"),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);

    for old in [&first, &done] {
        let before = saved(&hub.dir);
        let (code, out) = mc(&hub.dir, &["inbox", "start", old]);
        assert_eq!(code, 4, "{out}");
        assert_eq!(out["status"], "superseded", "{out}");
        assert_eq!(saved(&hub.dir), before, "nothing claimed");
    }
    let (code, out) = mc(&hub.dir, &["inbox", "start", &second]);
    assert_eq!(code, 0, "{out}");
}

// 3. A resolved unknown outcome no longer reads "unknown" on its message, and the item route
// carries the warning for an item /state no longer lists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resolved_unknown_shows_what_resolved_it_and_the_item_route_carries_attention() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)], Opts::default()).await;
    let first = uuid(1);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &first,
                "message",
                Some("D-1"),
                json!({ "text": "is the key rotated?" }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let (code, out) = mc(
        &hub.dir,
        &[
            "inbox",
            "close",
            &first,
            "--outcome",
            "unknown",
            "--note",
            "no access",
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        deliveries(&hub.dir, "D-1"),
        [(json!(first), json!("unknown"))]
    );
    let item = hub.get("/items/D-1", Some(&token)).await.json()["item"].clone();
    assert_eq!(item["attention"], "outcome-unknown", "{item}");
    assert_eq!(item["attentionNote"], "no access");

    // A later Reply, answered by the agent: the first message now shows that outcome.
    let second = uuid(2);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &second,
                "message",
                Some("D-1"),
                json!({ "text": "and now?" }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    pause();
    let (code, out, _) = mc_in(
        &hub.dir,
        &["say", "--answers", &second],
        &json!({ "itemId": "D-1", "text": "Rotated at 10:02." }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        deliveries(&hub.dir, "D-1"),
        [
            (json!(first), json!("answered")),
            (json!(second), json!("answered"))
        ]
    );
    let item = hub.get("/items/D-1", Some(&token)).await.json()["item"].clone();
    assert_eq!(item["attention"], Value::Null, "{item}");

    // Resolved by the agent closing the item instead: "closed" (shown as handled).
    let third = uuid(3);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &third,
                "message",
                Some("D-1"),
                json!({ "text": "one more" }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let (code, out) = mc(
        &hub.dir,
        &[
            "inbox",
            "close",
            &third,
            "--outcome",
            "unknown",
            "--note",
            "cut off",
        ],
    );
    assert_eq!(code, 0, "{out}");
    pause();
    let (code, out) = close_item(
        &hub.dir,
        "D-1",
        json!({ "state": "done", "receipt": "rotated" }),
        None,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        deliveries(&hub.dir, "D-1")[2],
        (json!(third), json!("closed"))
    );
}

fn pause() {
    std::thread::sleep(Duration::from_millis(5));
}

// 4. A refused request sent as a Reply on a closed item can get its terminal item.
#[test]
fn add_answers_a_reply_on_a_closed_item_with_a_terminal_item_that_blocks_it() {
    let (_t, dir) = fresh();
    seed(
        &dir,
        &[
            ("D-1", Kind::Do, State::Open),
            ("D-2", Kind::Do, State::Dropped),
            ("D-3", Kind::Do, State::Withdrawn),
        ],
    );
    let now = Timestamp::now();
    act_at(&dir, now, &uuid(1), EventType::Done, Some("D-1"));
    // Blocking a closed item: refused without a Reply to answer, and for the Done itself.
    for answers in [None, Some(uuid(1))] {
        let mut args = vec!["item", "add"];
        if let Some(a) = &answers {
            args.extend(["--answers", a.as_str()]);
        }
        let before = saved(&dir);
        let (code, out, _) = mc_in(&dir, &args, &terminal_body("D-1").to_string());
        assert_eq!(code, 2, "{out}");
        assert_eq!(out["field"], "blocks", "{out}");
        assert_eq!(saved(&dir), before);
    }
    for (n, closed) in [(2, "D-1"), (3, "D-2"), (4, "D-3")] {
        let reply = uuid(n);
        act_at(&dir, now, &reply, EventType::Message, Some(closed));
        let (code, out, _) = mc_in(
            &dir,
            &["item", "add", "--answers", &reply],
            &terminal_body(closed).to_string(),
        );
        assert_eq!(code, 0, "{closed}: {out}");
        assert_eq!(out["item"]["blocks"], closed);
        assert_eq!(out["answered"]["outcome"]["kind"], "needs-terminal");
    }
    assert_sound(&dir);
}

// 5. The write gate also holds the cheap row invariants; the hub's timer runs all of mc check.
#[test]
fn mc_refuses_writes_when_the_ranks_are_not_dense() {
    let (_t, dir) = populated();
    corrupt(&dir, "UPDATE items SET rank = 40 WHERE id = 'D-4'");
    let before = saved(&dir);
    let (code, out, _) = mc_in(
        &dir,
        &["item", "add"],
        &json!({ "kind": "do", "title": "x", "why": "y", "urgency": { "level": "today" } })
            .to_string(),
    );
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"].as_str().unwrap().contains("integrity check"),
        "{out}"
    );
    assert_eq!(saved(&dir), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hubs_timer_runs_all_of_mc_check() {
    let (tmp, dir) = populated();
    let hub = start_with(
        tmp,
        dir,
        Opts {
            integrity: Duration::from_millis(200),
            ..Opts::default()
        },
    )
    .await;
    let (token, _) = hub.pair().await;
    // Only `mc check` sees this one (a blocks that names no item); the write gate does not.
    corrupt(
        &hub.dir,
        "UPDATE items SET blocks = 'D-99' WHERE id = 'D-5'",
    );
    wait_for(Duration::from_secs(5), "degraded", async || {
        hub.get("/state", Some(&token)).await.json()["degraded"].is_string()
    })
    .await;
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "message", None, json!({ "text": "hi" })),
        )
        .await;
    assert_eq!(r.status, 503, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hub_started_on_a_store_with_an_undecodable_row_serves_the_warning() {
    let (tmp, dir) = populated();
    // Paired while the store was sound (a damaged hub refuses pairing: it is a write).
    let token = Store::open(&dir)
        .unwrap()
        .write(|tx, now| {
            let code = mc::auth::create_pair_code(tx, now, mc::model::ClientKind::Mac)?;
            Ok(
                mc::auth::redeem_pair_code(tx, now, &code.code, mc::model::ClientKind::Mac, None)?
                    .expect("paired")
                    .token,
            )
        })
        .unwrap();
    corrupt(&dir, "UPDATE items SET kind = 'task' WHERE id = 'Q-1'");
    let hub = start_with(tmp, dir, Opts::default()).await;
    let r = hub.get("/state", Some(&token)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let s = r.json();
    assert!(s["degraded"].is_string(), "{s}");
    assert_eq!(s["queue"], json!([]));
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(1), "message", None, json!({ "text": "hi" })),
        )
        .await;
    assert_eq!(r.status, 503, "{}", r.body);
}

// 7. A repeated Later answers with the item as the transaction commits it.
#[test]
fn a_repeated_later_returns_the_item_as_committed() {
    let (_t, dir) = fresh();
    seed(&dir, &[("D-1", Kind::Do, State::Open)]);
    let t0 = Timestamp::parse_input("2026-12-02T09:00:00Z").unwrap();
    let input = |seen: i64| EventInput {
        id: uuid(1),
        event_type: EventType::Later,
        item_id: Some("D-1".into()),
        payload: json!({ "until": t0.plus(time::Duration::hours(1)).to_string() }),
        seen_version: Some(seen),
    };
    let mut s = Store::open(&dir).unwrap();
    let a = s
        .write_at(t0, |tx, now| {
            apply_event(
                tx,
                now,
                Device::Mac,
                input(1),
                std::path::Path::new("/nonexistent"),
            )
        })
        .unwrap();
    assert!(matches!(a, Applied::Saved { repeat: false, .. }), "{a:?}");
    // The same event again, after its time passed: the release commits with it.
    let a = s
        .write_at(t0.plus(time::Duration::hours(2)), |tx, now| {
            apply_event(
                tx,
                now,
                Device::Mac,
                input(1),
                std::path::Path::new("/nonexistent"),
            )
        })
        .unwrap();
    match a {
        Applied::Saved {
            repeat: true,
            item: Some(it),
            ..
        } => {
            assert_eq!(it.state, State::Open);
            assert_eq!(it.defer_until, None);
            assert_eq!(serde_json::to_value(&it).unwrap(), show(&dir, "D-1"));
        }
        other => panic!("{other:?}"),
    }
}

// 8. (A delayed presence report and the open card: retired with the old alert rule; the
// open card is no longer reported.)
