//! `mc export` and `mc snapshot` through the built binary.

mod common;

use common::*;
use mc::Store;
use mc::model::{Event, Item, Message, Session};
use mc::store;
use serde_json::{Value, json};

fn count(s: &Store, table: &str) -> usize {
    s.conn()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap() as usize
}

#[test]
fn export_round_trips_every_row() {
    let (_tmp, dir) = populated();
    let (code, out) = mc(&dir, &["export"]);
    assert_eq!(code, 0, "{out}");
    let s = Store::open(&dir).unwrap();
    let c = s.conn();

    let items: Vec<Item> = serde_json::from_value(out["items"].clone()).unwrap();
    assert_eq!(items.len(), count(&s, "items"));
    assert_eq!(items, store::all_items(c).unwrap());

    let events: Vec<Event> = serde_json::from_value(out["events"].clone()).unwrap();
    assert_eq!(events.len(), count(&s, "events"));
    assert_eq!(events, store::all_events(c).unwrap());

    let messages: Vec<Message> = serde_json::from_value(out["messages"].clone()).unwrap();
    assert_eq!(messages.len(), count(&s, "messages"));
    assert_eq!(messages, store::all_messages(c).unwrap());

    let sessions: Vec<Session> = serde_json::from_value(out["sessions"].clone()).unwrap();
    assert_eq!(sessions.len(), count(&s, "sessions"));
    assert_eq!(sessions[0].id, "s1");

    assert_eq!(
        out["settings"],
        json!({
            "channel_state": {"adapter": true, "pingId": null, "since": "2026-12-02T08:00:00.000Z"},
            "last_page_activity": "2026-12-02T08:30:00.000Z",
            "item_seq": 7,
        })
    );
    assert_eq!(out["schemaVersion"], mc::schema::current_version());

    // Token hashes never leave the store.
    let text = out.to_string();
    assert!(!text.contains(TOKEN_HASH));
    assert!(!text.contains("another-hash"));
    assert!(!text.contains("token"));

    // camelCase field names on the wire.
    let q1 = out["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "Q-1")
        .unwrap();
    for k in ["verifiedAt", "addedBy", "createdAt", "updatedAt"] {
        assert!(q1.get(k).is_some(), "{k} missing");
    }
    assert_eq!(
        out["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "D-3")
            .unwrap()["deferUntil"],
        "2099-01-01T00:00:00.000Z"
    );
    assert_eq!(out["events"][0]["itemId"], "R-7");
}

#[test]
fn export_of_a_fresh_store() {
    let (_tmp, dir) = tmp_state();
    assert_eq!(mc(&dir, &["init"]).0, 0);
    let (code, out) = mc(&dir, &["export"]);
    assert_eq!(code, 0);
    for k in ["items", "events", "messages", "sessions"] {
        assert_eq!(out[k], json!([]), "{k}");
    }
    assert_eq!(out["settings"], json!({}));
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn snapshot_lists_queue_events_started_and_stuck() {
    let (_tmp, dir) = populated();
    let (code, out) = mc(&dir, &["snapshot"]);
    assert_eq!(code, 0, "{out}");

    // By level, then rank (all today here).
    assert_eq!(ids(&out["queue"]), ["Q-1", "R-2", "D-3", "D-4", "D-5"]);
    let q = out["queue"].as_array().unwrap();
    assert_eq!(
        q[0],
        json!({
            "id": "Q-1", "kind": "question", "state": "open", "title": "FF-1 Q-1 title",
            "urgencyLevel": "today", "verifiedAt": "2026-12-02T09:00:00.000Z",
            "blockedBy": ["D-5"],
        })
    );
    assert_eq!(q[1]["state"], "doing");
    assert_eq!(q[2]["state"], "deferred");
    assert_eq!(
        q[3].get("levelSetBy"),
        None,
        "only a level the user set is marked"
    );
    assert_eq!(q[4]["blockedBy"], json!([]));

    // Every event that is not closed, oldest first; e5 is closed.
    assert_eq!(ids(&out["events"]), ["e2", "e3", "e1", "e6", "e7", "e4"]);
    assert_eq!(out["events"][0]["status"], "delivered");
    assert_eq!(ids(&out["started"]), ["e3"]);
    assert_eq!(out["started"][0]["startedAt"], "2026-12-02T08:45:00.000Z");
    assert_eq!(ids(&out["stuck"]), ["e4"]);
    assert_eq!(out["stuck"][0]["sendCount"], 3);
    assert_eq!(
        out["channel"],
        json!({"state": "unconfirmed", "adapter": true, "pingId": null})
    );

    // Decided questions wait for the agent, listed apart from the queue.
    assert_eq!(
        out["decided"],
        json!([{
            "id": "Q-6",
            "title": "FF-1 Q-6 title",
            "decision": {"text": "Delete it today.", "at": "2026-12-01T09:00:00.000Z", "via": "option"},
        }])
    );
}

#[test]
fn snapshot_of_a_fresh_store() {
    let (_tmp, dir) = tmp_state();
    assert_eq!(mc(&dir, &["init"]).0, 0);
    let (code, out) = mc(&dir, &["snapshot"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        json!({"queue": [], "events": [], "started": [], "stuck": [], "decided": [], "waiting": [], "due": [], "focus": null, "channel": {"state": "off", "adapter": false, "pingId": null}})
    );
}

/// Every exit code through the built binary, so the process's own code is the one `mc::cli`
/// returns: 0 success, 1 a usage error or anything operational, 2 a rejected write, 3 a version
/// conflict, 4 an event already claimed. Stdout is the JSON alone in each case.
#[test]
fn every_exit_code_through_the_binary() {
    let (_tmp, dir) = populated();
    let (code, out) = mc_bin(&dir, &["export"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = mc_bin(&dir, &["frobnicate"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"].as_str().unwrap().starts_with("usage error"),
        "{out}"
    );
    let (code, out, _) = mc_bin_in(&dir, &["item", "add"], "{}");
    assert_eq!(code, 2, "{out}");
    assert!(out["field"].is_string(), "{out}");
    let (code, out, _) = mc_bin_in(
        &dir,
        &["item", "update", "D-4", "--version", "99"],
        r#"{"title": "A new title"}"#,
    );
    assert_eq!(code, 3, "{out}");
    assert_eq!(out["current"]["id"], "D-4", "{out}");
    let (code, out) = mc_bin(&dir, &["inbox", "start", "e3"]);
    assert_eq!(code, 4, "{out}");
    assert_eq!(out["status"], "started", "{out}");
    let (tmp2, _) = tmp_state();
    let (code, out) = mc_bin(&tmp2.path().join("none"), &["export"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"].as_str().unwrap().starts_with("no store at"),
        "{out}"
    );
}
