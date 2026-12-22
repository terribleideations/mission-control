//! Step 6: threads. Message and Decide through `POST /events`, `mc say`, `mc item decide`, the
//! receipt after a decision, and the thread summaries in `/state`.

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::Store;
use mc::actions::{Applied, EventInput, apply_event};
use mc::model::{Device, EventType, Kind, State};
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
            Ok(())
        })
        .unwrap();
}

fn seeded(items: &[(&str, Kind, State)]) -> (tempfile::TempDir, std::path::PathBuf) {
    let (tmp, dir) = fresh();
    seed(&dir, items);
    (tmp, dir)
}

async fn hub_with(items: &[(&str, Kind, State)]) -> (TestHub, String) {
    let (tmp, dir) = seeded(items);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    (hub, token)
}

fn uuid(n: u32) -> String {
    format!("5e0d1c2b-0000-4000-8000-{n:012}")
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

/// A user action saved on the hub's own path, without a hub.
fn user_action(dir: &Path, n: u32, t: EventType, item: Option<&str>, payload: Value) -> String {
    let id = uuid(n);
    let mut input = EventInput {
        id: id.clone(),
        event_type: t,
        item_id: item.map(String::from),
        payload,
        seen_version: None,
    };
    let mut store = Store::open(dir).unwrap();
    let a = store
        .write(|tx, now| {
            // Decide and the state actions name the revision they were made on: the current one.
            if mc::actions::needs_seen_version(input.event_type)
                && let Some(i) = &input.item_id
            {
                input.seen_version = mc::store::item(tx, i)?.map(|it| it.content_rev);
            }
            apply_event(
                tx,
                now,
                Device::Phone,
                input,
                std::path::Path::new("/nonexistent"),
                &mc::config::default_link_hosts(),
            )
        })
        .unwrap();
    assert!(matches!(a, Applied::Saved { .. }), "{a:?}");
    id
}

fn thread_of(dir: &Path, id: &str) -> Vec<Value> {
    let (code, out) = mc(dir, &["item", "show", id]);
    assert_eq!(code, 0, "{out}");
    out["thread"].as_array().unwrap().clone()
}

fn texts(thread: &[Value]) -> Vec<String> {
    thread
        .iter()
        .map(|m| m["text"].as_str().unwrap().to_string())
        .collect()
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

// ---------------------------------------------------------------------------------------------
// Message

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_is_saved_in_every_state_and_never_changes_the_item() {
    let items = [
        ("Q-1", Kind::Question, State::Open),
        ("D-2", Kind::Do, State::Doing),
        ("D-3", Kind::Do, State::Deferred),
        ("Q-4", Kind::Question, State::Decided),
        ("R-5", Kind::Review, State::Done),
        ("D-6", Kind::Do, State::Dropped),
        ("Q-7", Kind::Question, State::Withdrawn),
    ];
    let (hub, token) = hub_with(&items).await;
    for (n, (id, _, state)) in items.iter().enumerate() {
        let before = show(&hub.dir, id);
        let eid = uuid(n as u32 + 1);
        let text = format!("about {id}\nsecond line");
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&eid, "message", Some(id), json!({ "text": text })),
            )
            .await;
        assert_eq!(r.status, 200, "{id}: {}", r.body);
        let body = r.json();
        assert_eq!(body["event"]["type"], "message");
        assert_eq!(body["item"]["state"], json!(state), "{id}");
        // A message never changes the item, closed or not.
        assert_eq!(show(&hub.dir, id), before, "{id}");
        let thread = thread_of(&hub.dir, id);
        assert_eq!(thread.len(), 1, "{id}");
        assert_eq!(thread[0]["from"], "user");
        assert_eq!(thread[0]["text"], json!(text));
        assert_eq!(thread[0]["eventId"], json!(eid));
        assert_eq!(thread[0]["delivery"], "saved");
        // The page's view of the card returns the same thread.
        let r = hub.get(&format!("/items/{id}"), Some(&token)).await;
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["thread"], json!(thread));
    }
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_without_an_item_goes_to_the_general_thread_and_a_repeat_is_saved_once() {
    let (hub, token) = hub_with(&[("D-1", Kind::Do, State::Open)]).await;
    let body = ev(
        &uuid(1),
        "message",
        None,
        json!({ "text": "anything new?" }),
    );
    let r = hub.post("/events", &token, &body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"], Value::Null);
    let once = saved(&hub.dir);

    // The same event again (a lost response, retried): saved once.
    let r = hub.post("/events", &token, &body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(saved(&hub.dir), once);

    let r = hub.get("/general", Some(&token)).await;
    assert_eq!(r.status, 200);
    let thread = r.json()["thread"].as_array().unwrap().clone();
    assert_eq!(texts(&thread), ["anything new?"]);
    assert_eq!(thread[0]["eventId"], json!(uuid(1)));
    assert!(thread[0].get("itemId").is_none());

    // The same id with other words is refused.
    let other = ev(
        &uuid(1),
        "message",
        None,
        json!({ "text": "something else" }),
    );
    let r = hub.post("/events", &token, &other).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(saved(&hub.dir), once);

    // An unknown item: refused, nothing saved.
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(2), "message", Some("D-9"), json!({ "text": "x" })),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(saved(&hub.dir), once);
    assert_sound(&hub.dir);
}

// ---------------------------------------------------------------------------------------------
// Decide

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decide_with_an_option_or_with_text_decides_the_question() {
    let (hub, token) = hub_with(&[
        ("Q-1", Kind::Question, State::Open),
        ("Q-2", Kind::Question, State::Doing),
    ])
    .await;
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(1),
                "decide",
                Some("Q-1"),
                json!({ "optionId": "yes" }),
            ),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = r.json()["item"].clone();
    assert_eq!(it["state"], "decided");
    assert_eq!(it["decision"]["text"], "Delete it");
    assert_eq!(it["decision"]["via"], "option");
    assert_eq!(it["version"], 2);
    let thread = thread_of(&hub.dir, "Q-1");
    assert_eq!(texts(&thread), ["Decided: Delete it"]);
    assert_eq!(thread[0]["from"], "user");
    assert_eq!(thread[0]["eventId"], json!(uuid(1)));

    let words = "Ship it Friday, after the demo";
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(2), "decide", Some("Q-2"), json!({ "text": words })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = r.json()["item"].clone();
    assert_eq!(it["state"], "decided");
    assert_eq!(it["decision"]["text"], words);
    assert_eq!(it["decision"]["via"], "decide");
    assert_eq!(
        texts(&thread_of(&hub.dir, "Q-2")),
        [format!("Decided: {words}")]
    );

    // Both wait for the agent in the snapshot.
    let (code, snap) = mc(&hub.dir, &["snapshot"]);
    assert_eq!(code, 0);
    let decided: Vec<&str> = snap["decided"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(decided, ["Q-1", "Q-2"]);
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decide_is_refused_off_a_question_or_once_decided_and_the_first_stands() {
    let (hub, token) = hub_with(&[
        ("Q-1", Kind::Question, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("Q-3", Kind::Question, State::Deferred),
        ("Q-4", Kind::Question, State::Done),
    ])
    .await;
    let before = saved(&hub.dir);
    for (n, id) in [(1, "D-2"), (2, "Q-3"), (3, "Q-4")] {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(n), "decide", Some(id), json!({ "text": "yes" })),
            )
            .await;
        assert_eq!(r.status, 409, "{id}: {}", r.body);
        assert_eq!(r.json()["item"]["id"], id, "the current item comes back");
    }
    // An option the question does not have.
    let r = hub
        .post(
            "/events",
            &token,
            &ev(
                &uuid(4),
                "decide",
                Some("Q-1"),
                json!({ "optionId": "maybe" }),
            ),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(saved(&hub.dir), before, "nothing saved");

    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(5), "decide", Some("Q-1"), json!({ "text": "first" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let after_first = saved(&hub.dir);
    let r = hub
        .post(
            "/events",
            &token,
            &ev(&uuid(6), "decide", Some("Q-1"), json!({ "optionId": "no" })),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.body);
    let cur = r.json()["item"].clone();
    assert_eq!(cur["state"], "decided");
    assert_eq!(cur["decision"]["text"], "first");
    assert_eq!(saved(&hub.dir), after_first);
    assert_eq!(texts(&thread_of(&hub.dir, "Q-1")), ["Decided: first"]);
    assert_sound(&hub.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_decides_at_once_one_wins() {
    for round in 0..5u32 {
        let (hub, token) = hub_with(&[("Q-1", Kind::Question, State::Open)]).await;
        let a = ev(
            &uuid(round * 2 + 1),
            "decide",
            Some("Q-1"),
            json!({ "text": "A" }),
        );
        let b = ev(
            &uuid(round * 2 + 2),
            "decide",
            Some("Q-1"),
            json!({ "optionId": "no" }),
        );
        let (ra, rb) = tokio::join!(
            hub.post("/events", &token, &a),
            hub.post("/events", &token, &b)
        );
        let mut statuses = [ra.status, rb.status];
        statuses.sort();
        assert_eq!(statuses, [200, 409], "{} / {}", ra.body, rb.body);
        let winner = if ra.status == 200 { "A" } else { "Keep it" };
        let it = show(&hub.dir, "Q-1");
        assert_eq!(it["decision"]["text"], winner);
        assert_eq!(
            texts(&thread_of(&hub.dir, "Q-1")),
            [format!("Decided: {winner}")]
        );
        let decides = export(&hub.dir)["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "decide")
            .count();
        assert_eq!(decides, 1);
        assert_sound(&hub.dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_or_decide_with_a_secret_is_refused_and_not_echoed() {
    let (hub, token) = hub_with(&[("Q-1", Kind::Question, State::Open)]).await;
    let before = saved(&hub.dir);
    let text = format!("the token is {GITHUB_PAT}");
    for (n, (t, item)) in [
        ("message", Some("Q-1")),
        ("message", None),
        ("decide", Some("Q-1")),
    ]
    .into_iter()
    .enumerate()
    {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(n as u32 + 1), t, item, json!({ "text": text })),
            )
            .await;
        assert_eq!(r.status, 400, "{t}: {}", r.body);
        assert!(r.body.contains("secret detected"), "{}", r.body);
        assert!(!r.body.contains(GITHUB_PAT), "echoed: {}", r.body);
    }
    assert_eq!(saved(&hub.dir), before, "nothing saved");
}

// ---------------------------------------------------------------------------------------------
// mc say

#[test]
fn say_answers_a_message_in_one_transaction() {
    let (_t, dir) = seeded(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
    ]);
    let m = user_action(
        &dir,
        1,
        EventType::Message,
        Some("D-1"),
        json!({ "text": "rename it?" }),
    );

    // Another thread's event: refused, nothing saved.
    let before = saved(&dir);
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({ "itemId": "D-2", "text": "done" }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "answers");
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({ "text": "general" }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    // A reply that fails validation leaves the event open too.
    let (code, out, raw) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({ "itemId": "D-1", "text": format!("key {GITHUB_PAT}") }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert!(!raw.contains(GITHUB_PAT));
    assert_eq!(saved(&dir), before);

    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({ "itemId": "D-1", "text": "Renamed to FF-2.", "relayedFrom": "worker-3" })
            .to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["message"]["from"], "chief-of-staff");
    assert_eq!(out["message"]["answers"], json!(m));
    assert_eq!(out["message"]["relayedFrom"], "worker-3");
    assert_eq!(out["answered"]["status"], "closed");
    assert_eq!(out["answered"]["outcome"]["kind"], "replied");
    let thread = thread_of(&dir, "D-1");
    assert_eq!(texts(&thread), ["rename it?", "Renamed to FF-2."]);
    assert_eq!(thread[0]["delivery"], "answered");

    // Closed now: a second answer is exit 4, nothing saved.
    let before = saved(&dir);
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({ "itemId": "D-1", "text": "again" }).to_string(),
    );
    assert_eq!(code, 4, "{out}");
    assert_eq!(saved(&dir), before);

    // The general thread, with and without --answers.
    let g = user_action(
        &dir,
        2,
        EventType::Message,
        None,
        json!({ "text": "hello" }),
    );
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &g],
        &json!({ "text": "hi" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = mc_in(
        &dir,
        &["say"],
        &json!({ "text": "FYI: deploy is green" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.get("answered").is_none());
    // Unknown item.
    let (code, _, _) = mc_in(
        &dir,
        &["say"],
        &json!({ "itemId": "D-9", "text": "x" }).to_string(),
    );
    assert_eq!(code, 2);
    assert_sound(&dir);
}

/// Slice 19's refusal of a plain `mc say` in a non-queue thread.
fn unseen(id: &str, state: &str) -> String {
    format!(
        "{id} is {state}: a plain message here can go unseen. Either bring it back first (mc item \
         close {id} with {{state:\"open\",reason}}, or mc item promote {id} with {{reason}} (and \
         {{why}} if it has none) for waiting and {{ask}} for decided), or send it as a note (mc \
         say --note): a note asks nothing of him, so no question mark."
    )
}

#[test]
fn say_out_of_the_queue_needs_it_back_or_a_note() {
    let (_t, dir) = seeded(&[
        ("D-1", Kind::Do, State::Done),
        ("D-2", Kind::Do, State::Withdrawn),
        ("D-3", Kind::Do, State::Dropped),
        ("Q-5", Kind::Question, State::Decided),
        ("D-6", Kind::Do, State::Open),
        ("D-7", Kind::Do, State::Doing),
        ("D-8", Kind::Do, State::Deferred),
        // Last, so the queue's ranks run 1..3 (a waiting item's rank is not the queue's).
        ("D-4", Kind::Do, State::Waiting),
    ]);
    let out_of_queue = [
        ("D-1", "done"),
        ("D-2", "withdrawn"),
        ("D-3", "dropped"),
        ("D-4", "waiting"),
        ("Q-5", "decided"),
    ];
    // A plain say is refused, nothing written (a relayed one too).
    for (id, state) in out_of_queue {
        let before = saved(&dir);
        for body in [
            json!({ "itemId": id, "text": "Merged." }),
            json!({ "itemId": id, "text": "Merged.", "relayedFrom": "worker-3" }),
        ] {
            let (code, out, _) = mc_in(&dir, &["say"], &body.to_string());
            assert_eq!(code, 2, "{out}");
            assert_eq!(out["field"], "itemId");
            assert_eq!(out["error"], unseen(id, state));
            assert_eq!(out["current"]["state"], state);
        }
        assert_eq!(saved(&dir), before);
    }
    // A note that asks something is refused, nothing written; a link's query is no question.
    for text in [
        "why?",
        "Merged. Anything else? Thanks",
        "Ask \"ok?\"",
        "(done?)",
    ] {
        let before = saved(&dir);
        let (code, out, _) = mc_in(
            &dir,
            &["say", "--note"],
            &json!({ "itemId": "D-1", "text": text }).to_string(),
        );
        assert_eq!(code, 2, "{text}: {out}");
        assert_eq!(out["field"], "text");
        assert!(
            out["error"].as_str().unwrap().contains("mc item close D-1"),
            "{out}"
        );
        assert_eq!(saved(&dir), before);
    }
    // A note goes in, in each non-queue state, and leaves the item as it was.
    for (id, state) in out_of_queue {
        let text = format!("FYI: https://github.com/acme/app/pull/12?tab=files for {id}.");
        let (code, out, _) = mc_in(
            &dir,
            &["say", "--note"],
            &json!({ "itemId": id, "text": text }).to_string(),
        );
        assert_eq!(code, 0, "{id}: {out}");
        assert_eq!(show(&dir, id)["state"], state);
        assert_eq!(texts(&thread_of(&dir, id)).last().unwrap(), &text);
    }

    // The queue and General: a plain say as before, a note refused.
    for id in [Some("D-6"), Some("D-7"), Some("D-8"), None] {
        let mut body = json!({ "text": "still on it?" });
        if let Some(i) = id {
            body["itemId"] = json!(i);
        }
        let before = saved(&dir);
        let (code, out, _) = mc_in(&dir, &["say", "--note"], &body.to_string());
        assert_eq!(code, 2, "{id:?}: {out}");
        assert_eq!(out["field"], "note");
        assert_eq!(
            out["error"],
            format!(
                "{} is in the queue; send it plain.",
                id.unwrap_or("General")
            )
        );
        assert_eq!(saved(&dir), before);
        let (code, out, _) = mc_in(&dir, &["say"], &body.to_string());
        assert_eq!(code, 0, "{id:?}: {out}");
    }

    // After a reopen, and after a promote, a plain say works again.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", "D-1"],
        &json!({ "state": "open", "reason": "one more question" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "promote", "D-4"],
        &json!({ "reason": "the author replied" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "promote", "Q-5"],
        &json!({ "ask": "Delete the new table too?" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    for id in ["D-1", "D-4", "Q-5"] {
        let (code, out, _) = mc_in(
            &dir,
            &["say"],
            &json!({ "itemId": id, "text": "one more question?" }).to_string(),
        );
        assert_eq!(code, 0, "{id}: {out}");
        assert_eq!(
            texts(&thread_of(&dir, id)).last().unwrap(),
            "one more question?"
        );
    }
    assert_sound(&dir);
}

#[test]
fn say_answers_in_a_done_thread_needs_a_note_and_writes_nothing_without_one() {
    let (_t, dir) = seeded(&[("D-1", Kind::Do, State::Open)]);
    let m = user_action(
        &dir,
        1,
        EventType::Message,
        Some("D-1"),
        json!({ "text": "is it merged" }),
    );
    let done = user_action(&dir, 2, EventType::Done, Some("D-1"), json!({}));
    mc(&dir, &["inbox", "close", &done, "--outcome", "applied"]);
    assert_eq!(show(&dir, "D-1")["state"], "done");
    let thread = thread_of(&dir, "D-1");
    let before = saved(&dir);
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({ "itemId": "D-1", "text": "Merged at 10:02." }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "itemId");
    assert_eq!(out["error"], unseen("D-1", "done"));
    // Nothing written: no message, no answer, the event still open.
    assert_eq!(saved(&dir), before);
    assert_eq!(event_row(&dir, &m)["status"], "new");
    assert_eq!(thread_of(&dir, "D-1"), thread);
    // With --note, the answer goes in and closes the event.
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m, "--note"],
        &json!({ "itemId": "D-1", "text": "Merged at 10:02." }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["answered"]["outcome"]["kind"], "replied");
    assert_eq!(show(&dir, "D-1")["state"], "done");
    assert_sound(&dir);
}

#[test]
fn a_note_is_refused_only_for_a_question_mark_outside_code_that_ends_a_word() {
    let (_t, dir) = seeded(&[("D-1", Kind::Do, State::Done)]);
    let note = |text: &str| {
        mc_in(
            &dir,
            &["say", "--note"],
            &json!({ "itemId": "D-1", "text": text }).to_string(),
        )
    };
    for text in [
        // Only what the page shows as code is dropped: a fence opens a line, a span is on one
        // line, and a run of backticks pairs with a run as long.
        "The delimiter is ``` here. Revert it?",
        "First `example\nRevert it?\nanother` example",
        "Replaced `` ``` `` with tildes. Should I revert?",
        "````md\n```\n````\nShould I revert?",
        // A "?" right before or after code.
        "Should I revert?`abc123`",
        "Done?```sh\nls\n```",
        "Should I revert `abc123`?",
        "Merge it (after CI)?",
        "Is that the \"fast path\"?",
        "revert that?!",
        "deployed?...",
        "deployed?\u{2026}",
        "merge?, or",
        "now?\u{2014}",
        "**Should I revert that?**",
        "why?",
    ] {
        let before = saved(&dir);
        let (code, out, _) = note(text);
        assert_eq!(
            (code, out["field"].as_str()),
            (2, Some("text")),
            "{text}: {out}"
        );
        assert!(
            out["error"].as_str().unwrap().contains("mc item close D-1"),
            "{out}"
        );
        assert_eq!(saved(&dir), before, "{text}");
    }
    for text in [
        "`user?.name` is null-safe now.",
        "Fixed ``user?.name`` handling.",
        "`write(...)?` returns early.",
        "x ? a : b",
        "WHERE id = ?",
        "See https://github.com/acme/app/pull/12?tab=files",
        "Fenced:\n```rust\nlet n = user?.name?;\n```\nDone.",
    ] {
        let (code, out, _) = note(text);
        assert_eq!(code, 0, "{text}: {out}");
    }
    assert_sound(&dir);
}

#[test]
fn the_answered_event_is_checked_before_the_queue_rule() {
    let (_t, dir) = seeded(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
        ("D-3", Kind::Do, State::Done),
    ]);
    let say = |args: &[&str], body: Value| mc_in(&dir, args, &body.to_string());
    // A closed event: exit 4, on a done item without a note, and on an open item with one.
    let m1 = user_action(
        &dir,
        1,
        EventType::Message,
        Some("D-1"),
        json!({ "text": "a" }),
    );
    let (code, out, _) = say(
        &["say", "--answers", &m1],
        json!({ "itemId": "D-1", "text": "ok" }),
    );
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", "D-1"],
        &json!({ "state": "done", "receipt": "merged" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let before = saved(&dir);
    let (code, out, _) = say(
        &["say", "--answers", &m1],
        json!({ "itemId": "D-1", "text": "again" }),
    );
    assert_eq!(code, 4, "{out}");
    assert_eq!(saved(&dir), before);
    let m2 = user_action(
        &dir,
        2,
        EventType::Message,
        Some("D-2"),
        json!({ "text": "b" }),
    );
    let (code, out, _) = say(
        &["say", "--answers", &m2],
        json!({ "itemId": "D-2", "text": "ok" }),
    );
    assert_eq!(code, 0, "{out}");
    let before2 = saved(&dir);
    let (code, out, _) = say(
        &["say", "--answers", &m2, "--note"],
        json!({ "itemId": "D-2", "text": "again" }),
    );
    assert_eq!(code, 4, "{out}");
    assert_eq!(saved(&dir), before2);
    // Another item's event: exit 2, field answers, though D-1 is done and this is no note.
    let m3 = user_action(
        &dir,
        3,
        EventType::Message,
        Some("D-2"),
        json!({ "text": "c" }),
    );
    let before3 = saved(&dir);
    let (code, out, _) = say(
        &["say", "--answers", &m3],
        json!({ "itemId": "D-1", "text": "x" }),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("answers")), "{out}");
    assert_eq!(saved(&dir), before3);
    // --answers with --note and a question: refused, the event stays open.
    let m4 = user_action(
        &dir,
        4,
        EventType::Message,
        Some("D-3"),
        json!({ "text": "d" }),
    );
    let before4 = saved(&dir);
    let (code, out, _) = say(
        &["say", "--answers", &m4, "--note"],
        json!({ "itemId": "D-3", "text": "Merged. Revert it?" }),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("text")), "{out}");
    assert_eq!(saved(&dir), before4);
    assert_eq!(event_row(&dir, &m4)["status"], "new");
    assert_sound(&dir);
}

#[test]
fn a_due_deferral_is_in_the_queue() {
    let (_t, dir) = fresh();
    let mut store = Store::open(&dir).unwrap();
    // Written before its time comes (a write releases the deferrals due at its own time), so
    // the store still holds it deferred, with defer_until passed.
    store
        .write_at(ts("2026-12-01T10:00:00Z"), |tx, _| {
            let mut it = item("D-1", Kind::Do, State::Deferred, 1, "2026-12-01T10:00:00Z");
            it.defer_until = Some(ts("2026-12-02T09:00:00Z"));
            it.insert(tx)?;
            Ok(())
        })
        .unwrap();
    let stored = store.read(|c| mc::store::item(c, "D-1")).unwrap().unwrap();
    assert_eq!(stored.state, State::Deferred);
    drop(store);
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--note"],
        &json!({ "itemId": "D-1", "text": "Back." }).to_string(),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("note")), "{out}");
    assert_eq!(out["error"], "D-1 is in the queue; send it plain.");
    let (code, out, _) = mc_in(
        &dir,
        &["say"],
        &json!({ "itemId": "D-1", "text": "Back." }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// mc item decide, and the receipt after a decision

#[test]
fn item_decide_records_the_users_words_via_telegram_or_the_session() {
    let (_t, dir) = seeded(&[
        ("Q-1", Kind::Question, State::Open),
        ("Q-2", Kind::Question, State::Doing),
        ("D-3", Kind::Do, State::Open),
    ]);
    let words = "go with option B, but wait for Dana";
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "Q-1", "--via", "telegram"],
        &json!({ "text": words }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["state"], "decided");
    assert_eq!(out["item"]["decision"]["text"], words);
    assert_eq!(out["item"]["decision"]["via"], "telegram");
    let thread = thread_of(&dir, "Q-1");
    assert_eq!(texts(&thread), [format!("Decided (via telegram): {words}")]);
    assert_eq!(thread[0]["from"], "user");

    // In the session, answering the user's message on the item.
    let m = user_action(
        &dir,
        1,
        EventType::Message,
        Some("Q-2"),
        json!({ "text": "see the session" }),
    );
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "Q-2", "--via", "session", "--answers", &m],
        &json!({ "text": "keep it" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["decision"]["via"], "session");
    assert_eq!(out["answered"]["outcome"]["kind"], "applied");
    assert_eq!(
        texts(&thread_of(&dir, "Q-2")),
        ["see the session", "Decided (in the session): keep it"]
    );

    // Already decided, or not a question: exit 2 with the current item, nothing saved.
    let before = saved(&dir);
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "Q-1", "--via", "session"],
        &json!({ "text": "changed my mind" }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["current"]["decision"]["text"], words);
    let (code, out, _) = mc_in(
        &dir,
        &["item", "decide", "D-3", "--via", "telegram"],
        &json!({ "text": "yes" }).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["current"]["id"], "D-3");
    // A secret in the words: exit 2, not echoed.
    let (code, _, raw) = mc_in(
        &dir,
        &["item", "decide", "Q-1", "--via", "telegram"],
        &json!({ "text": GITHUB_PAT }).to_string(),
    );
    assert_eq!(code, 2);
    assert!(!raw.contains(GITHUB_PAT));
    assert_eq!(saved(&dir), before);
    assert_sound(&dir);
}

#[test]
fn the_receipt_after_a_decision_closes_the_decide_event() {
    let (_t, dir) = seeded(&[("Q-1", Kind::Question, State::Open)]);
    let d = user_action(
        &dir,
        1,
        EventType::Decide,
        Some("Q-1"),
        json!({ "optionId": "yes" }),
    );
    assert_eq!(show(&dir, "Q-1")["state"], "decided");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", "Q-1", "--answers", &d],
        &json!({ "state": "done", "receipt": "Dropped the table; backup kept 30 days" })
            .to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let it = show(&dir, "Q-1");
    assert_eq!(it["state"], "done");
    assert_eq!(it["receipt"], "Dropped the table; backup kept 30 days");
    assert_eq!(it["decision"]["text"], "Delete it", "the decision stays");
    let e = event_row(&dir, &d);
    assert_eq!(e["status"], "closed");
    assert_eq!(e["outcome"]["kind"], "applied");
    let (_, snap) = mc(&dir, &["snapshot"]);
    assert_eq!(snap["decided"], json!([]));
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// /state

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_carries_a_summary_of_each_thread() {
    let (hub, token) = hub_with(&[
        ("D-1", Kind::Do, State::Open),
        ("D-2", Kind::Do, State::Open),
    ])
    .await;
    let r = hub.get("/state", Some(&token)).await;
    assert_eq!(r.json()["threads"], json!([]));
    assert_eq!(r.json()["general"], Value::Null);

    for (n, item, text) in [
        (1, Some("D-1"), "one"),
        (2, None, "general"),
        (3, Some("D-2"), "two"),
    ] {
        let r = hub
            .post(
                "/events",
                &token,
                &ev(&uuid(n), "message", item, json!({ "text": text })),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let (code, out, _) = mc_in(
        &hub.dir,
        &["say", "--answers", &uuid(1)],
        &json!({ "itemId": "D-1", "text": "reply" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");

    let s = hub.get("/state", Some(&token)).await.json();
    let threads = s["threads"].as_array().unwrap();
    let ids: Vec<Value> = threads.iter().map(|t| t["itemId"].clone()).collect();
    assert_eq!(
        ids,
        [json!("D-1"), json!("D-2"), Value::Null],
        "most recent first"
    );
    assert_eq!(threads[0]["count"], 2);
    assert_eq!(threads[0]["lastFrom"], "chief-of-staff");
    assert_eq!(threads[0]["title"], show(&hub.dir, "D-1")["title"]);
    assert_eq!(threads[0]["state"], "open");
    assert_eq!(threads[1]["count"], 1);
    assert_eq!(threads[1]["lastFrom"], "user");
    assert_eq!(threads[2]["count"], 1);
    assert_eq!(s["general"]["text"], "general");
    // The last message's time, as the thread shows it.
    let t1 = thread_of(&hub.dir, "D-1");
    assert_eq!(threads[0]["lastAt"], t1[1]["at"]);
}
