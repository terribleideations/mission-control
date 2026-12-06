//! Unread counts: each `/state` thread summary carries `agentAts`, the times of the thread's
//! newest 20 messages from the agent, newest first. The page counts those after the moment it
//! last showed the thread.

mod common;

use common::hub::*;
use common::*;
use mc::Store;
use mc::model::{EventStatus, EventType, Kind, Message, MessageFrom, State};
use serde_json::{Value, json};

/// Saves messages in order, one second apart from 08:00: (id, item, from the agent?).
/// User messages get an event of their own, as the hub saves them.
fn say(dir: &std::path::Path, msgs: &[(&str, Option<&str>, bool)]) {
    let t0 = ts("2026-12-02T08:00:00Z");
    Store::open(dir)
        .unwrap()
        .write(|tx, _| {
            for (i, (id, item, from_agent)) in msgs.iter().enumerate() {
                let at = t0.plus(time::Duration::seconds(i as i64));
                let event_id = if *from_agent {
                    None
                } else {
                    let mut e = event(
                        &format!("ev-{id}"),
                        EventType::Message,
                        *item,
                        EventStatus::Closed,
                        "2026-12-02T08:00:00Z",
                    );
                    e.at = at;
                    e.payload = json!({ "text": id });
                    e.insert(tx)?;
                    Some(e.id.clone())
                };
                Message {
                    id: id.to_string(),
                    at,
                    from: if *from_agent {
                        MessageFrom::Agent
                    } else {
                        MessageFrom::User
                    },
                    item_id: item.map(String::from),
                    text: id.to_string(),
                    answers: None,
                    relayed_from: None,
                    event_id,
                    images: Vec::new(),
                }
                .insert(tx)?;
            }
            Ok(())
        })
        .unwrap();
}

fn thread(s: &Value, item: Value) -> &Value {
    s["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["itemId"] == item)
        .unwrap_or_else(|| panic!("no thread {item}: {s}"))
}

fn ats(t: &Value) -> Vec<String> {
    t["agentAts"]
        .as_array()
        .unwrap_or_else(|| panic!("no agentAts: {t}"))
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

fn at(i: i64) -> String {
    ts("2026-12-02T08:00:00Z")
        .plus(time::Duration::seconds(i))
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thread_summaries_carry_the_newest_agent_times_and_never_the_users() {
    let (tmp, dir) = fresh();
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            item("D-2", Kind::Do, State::Open, 2, "2026-12-01T10:00:00Z").insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(2))
        })
        .unwrap();
    // 0: general g, 1: D-1 user, 2: D-1 g, 3: general user, 4: D-1 g, then 25 in D-2 (g),
    // then 30: D-2 user (its last message is the user's).
    let mut msgs: Vec<(String, Option<&str>, bool)> = vec![
        ("g0".into(), None, true),
        ("u1".into(), Some("D-1"), false),
        ("g2".into(), Some("D-1"), true),
        ("u3".into(), None, false),
        ("g4".into(), Some("D-1"), true),
    ];
    for i in 5..30 {
        msgs.push((format!("g{i}"), Some("D-2"), true));
    }
    msgs.push(("u30".into(), Some("D-2"), false));
    let refs: Vec<(&str, Option<&str>, bool)> =
        msgs.iter().map(|(a, b, c)| (a.as_str(), *b, *c)).collect();
    say(&dir, &refs);
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;

    let s = hub.get("/state", Some(&token)).await;
    assert_eq!(s.status, 200, "{}", s.body);
    let s = s.json();
    // Newest first, the agent's only.
    assert_eq!(ats(thread(&s, json!("D-1"))), [at(4), at(2)]);
    assert_eq!(ats(thread(&s, Value::Null)), [at(0)]);
    // Capped at the newest 20, and present even when the user spoke last.
    let d2 = thread(&s, json!("D-2"));
    assert_eq!(d2["lastFrom"], "user");
    assert_eq!(ats(d2), (10..30).rev().map(at).collect::<Vec<_>>());

    assert_eq!(thread(&s, json!("D-1"))["count"], 3);

    // Still behind the token.
    assert_eq!(hub.get("/state", None).await.status, 401);
    assert_eq!(hub.get("/state", Some(&"0".repeat(64))).await.status, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_with_only_the_users_messages_has_no_agent_times() {
    let (tmp, dir) = fresh();
    Store::open(&dir)
        .unwrap()
        .write(|tx, _| {
            item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z").insert(tx)?;
            mc::store::set_setting(tx, mc::schema::keys::ITEM_SEQ, &json!(1))
        })
        .unwrap();
    say(
        &dir,
        &[("u0", Some("D-1"), false), ("u1", Some("D-1"), false)],
    );
    let hub = start_with(tmp, dir, Opts::default()).await;
    let (token, _) = hub.pair().await;
    let s = hub.get("/state", Some(&token)).await.json();
    let t = thread(&s, json!("D-1"));
    assert_eq!(t["count"], 2);
    assert_eq!(ats(t), Vec::<String>::new());
}
