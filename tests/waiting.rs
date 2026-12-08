//! Slice 5: tracked work moves into the store. The `waiting` state, `mc item wait`,
//! `mc item promote`, `mc item list`, `mc item show` with several ids, `mc find`, the snapshot's
//! waiting brief and due list, the user's Bring to queue, Done and Not mine on a waiting item,
//! the Waiting list in `/state`, the 90-day prune, and the v2 to v3 migration.
//!
//! The TDD's "Accepted when" list for slice 5 is here, one test (or more) per line; each says
//! which line it covers. The throwaway-session check is a manual step.

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::Store;
use mc::actions::{Applied, EventInput, apply_event};
use mc::clock::Timestamp;
use mc::model::{Device, EventType, Kind, State};
use mc::ops;
use serde_json::{Value, json};

fn waiting_body(kind: &str, title: &str, on: &str) -> Value {
    let mut v = add_body(kind, title);
    v["state"] = json!("waiting");
    v["waitingOn"] = json!(on);
    v
}

/// `mc item add`; returns (item, alert).
fn add_out(dir: &Path, body: &Value) -> (Value, Value) {
    let (code, out, _) = mc_in(dir, &["item", "add"], &body.to_string());
    assert_eq!(code, 0, "{out}");
    (out["item"].clone(), out["alert"].clone())
}

fn wait(dir: &Path, id: &str, body: Value) -> (i32, Value) {
    let version = show(dir, id)["version"].as_i64().unwrap().to_string();
    let (code, out, _) = mc_in(
        dir,
        &["item", "wait", id, "--version", &version],
        &body.to_string(),
    );
    (code, out)
}

fn promote(dir: &Path, args: &[&str], body: Value) -> (i32, Value) {
    let mut a = vec!["item", "promote"];
    a.extend_from_slice(args);
    let (code, out, _) = mc_in(dir, &a, &body.to_string());
    (code, out)
}

fn state_at(dir: &Path, now: Timestamp) -> Value {
    let s = Store::open(dir).unwrap();
    s.read(|c| Ok(serde_json::to_value(mc::view::state(c, now)?)?))
        .unwrap()
}

fn state_now(dir: &Path) -> Value {
    state_at(dir, Timestamp::now())
}

fn ids(v: &Value, list: &str) -> Vec<String> {
    v[list]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// A user action, applied as the hub applies it, on the item's current revision.
fn user_action(dir: &Path, n: u32, t: EventType, item: &str, payload: Value) -> (String, Applied) {
    let id = format!("5a17e0aa-0000-4000-8000-{n:012}");
    let mut input = EventInput {
        id: id.clone(),
        event_type: t,
        item_id: Some(item.to_string()),
        payload,
        seen_version: None,
    };
    let mut s = Store::open(dir).unwrap();
    let a = s
        .write(|tx, now| {
            if mc::actions::needs_seen_version(input.event_type) {
                input.seen_version = mc::store::item(tx, item)?.map(|it| it.content_rev);
            }
            apply_event(
                tx,
                now,
                Device::Mac,
                input,
                std::path::Path::new("/nonexistent"),
                &mc::config::default_link_hosts(),
            )
        })
        .unwrap();
    (id, a)
}

fn saved(a: &Applied) -> bool {
    matches!(a, Applied::Saved { .. })
}

/// Makes `alerted_at` a time in the past, as if the item had alerted when it first arrived.
fn mark_alerted(dir: &Path, id: &str) {
    let s = Store::open(dir).unwrap();
    s.conn()
        .execute(
            "UPDATE items SET alerted_at = '2026-12-01T09:00:00.000Z' WHERE id = ?1",
            [id],
        )
        .unwrap();
}

// ---------------------------------------------------------------------------------------------
// Accepted: a waiting item is absent from Up next, the counts, the Dock badge and alerts.

#[test]
fn a_waiting_item_is_not_in_the_queue_the_counts_or_alerts() {
    let (_t, dir) = fresh();
    // Even at now (where an open item always alerts).
    let mut body = waiting_body("review", "FF-9 PR waiting on Dana", "Dana: pushes the fix");
    body["urgency"] = json!({"level": "now", "reason": "release"});
    let (it, alert) = add_out(&dir, &body);
    assert_eq!(it["state"], "waiting");
    assert_eq!(it["waitingOn"], "Dana: pushes the fix");
    assert!(it["waitingSince"].is_string());
    assert_eq!(alert["raised"], false, "{alert}");
    assert_eq!(alert["items"], json!([]));
    assert!(it.get("alertedAt").is_none());

    let st = state_now(&dir);
    assert!(ids(&st, "queue").is_empty(), "not in Up next");
    assert_eq!(ids(&st, "waiting"), [it["id"].as_str().unwrap()]);
    // The header is what the counts line, the Dock badge (`urgent`) and the menu bar read.
    assert_eq!(
        st["header"],
        json!({"open": 0, "urgent": 0, "questions": 0, "reviews": 0, "todo": 0, "doing": 0,
               "unknown": 0})
    );
    assert!(queue_ids(&dir).is_empty(), "nor in the snapshot's queue");

    // An open item may have alerted; a waiting one never does.
    let (open, _) = add_out(&dir, &add_body("do", "FF-10 open"));
    mark_alerted(&dir, open["id"].as_str().unwrap());
    let (_, alert) = add_out(&dir, &waiting_body("do", "FF-11 waiting", "the vendor"));
    assert_eq!(alert["raised"], false);
    assert_eq!(state_now(&dir)["header"]["open"], 1);
    assert_sound(&dir);
}

#[test]
fn mc_item_add_waiting_is_checked() {
    let (_t, dir) = fresh();
    let before = export(&dir);
    let refuse = |body: Value, field: &str| {
        let (code, out, _) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!(code, 2, "{body} -> {out}");
        assert_eq!(out["field"], field, "{out}");
    };
    // No waitingOn.
    let mut b = add_body("do", "x");
    b["state"] = json!("waiting");
    refuse(b, "waitingOn");
    // A position: waiting has none.
    let mut b = waiting_body("do", "x", "Dana");
    b["position"] = json!(1);
    refuse(b, "position");
    // waitingOn or checkAt on an item that does not wait.
    let mut b = add_body("do", "x");
    b["waitingOn"] = json!("Dana");
    refuse(b, "waitingOn");
    let mut b = add_body("do", "x");
    b["checkAt"] = json!("2026-12-10T09:00:00Z");
    refuse(b, "checkAt");
    // Any other state.
    for s in ["doing", "done", "decided", "deferred"] {
        let mut b = add_body("do", "x");
        b["state"] = json!(s);
        refuse(b, "state");
    }
    // waitingOn is one line.
    refuse(waiting_body("do", "x", "Dana\nthen Bob"), "waitingOn");
    // A bad checkAt.
    let mut b = waiting_body("do", "x", "Dana");
    b["checkAt"] = json!("next week");
    refuse(b, "checkAt");
    assert_eq!(export(&dir), before, "nothing saved");
    // `state: open` is the default and may be said.
    let mut b = add_body("do", "x");
    b["state"] = json!("open");
    assert_eq!(add_out(&dir, &b).0["state"], "open");
}

/// Slice 7 (the agent's cutover): a waiting add needs neither why nor urgency; an open add
/// still needs both.
#[test]
fn a_waiting_add_may_leave_out_why_and_urgency() {
    let (_t, dir) = fresh();
    let bare =
        json!({ "kind": "do", "title": "Legal sign-off", "state": "waiting", "waitingOn": "Dana" });
    let (it, alert) = add_out(&dir, &bare);
    assert_eq!(it["state"], "waiting");
    assert_eq!(it["why"], "", "{it}");
    assert_eq!(it["urgency"], json!({ "level": "whenever" }), "{it}");
    assert_eq!(alert["raised"], false);
    // The same add, open: refused, why first, then urgency.
    for (body, field) in [
        (json!({ "kind": "do", "title": "x" }), "why"),
        (
            json!({ "kind": "do", "title": "x", "state": "open" }),
            "why",
        ),
        (json!({ "kind": "do", "title": "x", "why": "w" }), "urgency"),
        (
            json!({ "kind": "do", "title": "x", "why": "w", "urgency": null }),
            "urgency",
        ),
        (
            json!({ "kind": "do", "title": "x", "urgency": { "level": "now" } }),
            "why",
        ),
    ] {
        let (code, out, _) = mc_in(&dir, &["item", "add"], &body.to_string());
        assert_eq!(code, 2, "{body} {out}");
        assert_eq!(out["field"], field, "{body} {out}");
    }
    // A why given on add is never blank, waiting or not.
    for why in [json!(""), json!("   ")] {
        let mut b = bare.clone();
        b["why"] = why.clone();
        let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
        assert_eq!((code, out["field"].clone()), (2, json!("why")), "{out}");
    }
    // Given on a waiting add, they are kept.
    let mut full = bare.clone();
    full["why"] = json!("procurement needs it");
    full["urgency"] = json!({ "level": "today", "reason": "PO on Friday" });
    let (it2, _) = add_out(&dir, &full);
    assert_eq!(it2["why"], "procurement needs it");
    assert_eq!(
        it2["urgency"],
        json!({ "level": "today", "reason": "PO on Friday" })
    );
    assert_sound(&dir);
}

/// `mc item update` may clear the why of a waiting item (`null`, `""` or blank, stored as
/// ""), as a waiting add may leave it out; on an open, doing or deferred item it is still
/// refused, and nothing changes. Promote still needs a why then.
#[test]
fn update_clears_the_why_on_a_waiting_item_only() {
    let (_t, dir) = fresh();
    let upd = |id: &str, patch: Value| -> (i32, Value) {
        let v = show(&dir, id)["version"].as_i64().unwrap().to_string();
        let (code, out, _) = mc_in(
            &dir,
            &["item", "update", id, "--version", &v],
            &patch.to_string(),
        );
        (code, out)
    };
    for (n, clear) in [json!(null), json!(""), json!("   ")]
        .into_iter()
        .enumerate()
    {
        let (w, _) = add_out(&dir, &waiting_body("do", &format!("imported {n}"), "Dana"));
        let id = w["id"].as_str().unwrap();
        assert_ne!(w["why"], "");
        let (code, out) = upd(id, json!({ "why": clear }));
        assert_eq!(code, 0, "{clear}: {out}");
        assert_eq!(out["item"]["why"], "", "{out}");
        assert_eq!(show(&dir, id)["why"], "");
        assert_eq!(show(&dir, id)["state"], "waiting");
        // And a why can be set again.
        let (code, out) = upd(id, json!({ "why": "back again" }));
        assert_eq!(code, 0, "{out}");
        assert_eq!(show(&dir, id)["why"], "back again");
    }
    // Cleared, it cannot be promoted without a why.
    let (w, _) = add_out(&dir, &waiting_body("do", "imported, cleared", "Sam"));
    let wid = w["id"].as_str().unwrap().to_string();
    assert_eq!(upd(&wid, json!({ "why": null })).0, 0);
    let (code, out) = promote(&dir, &[&wid], json!({ "reason": "back", "position": 1 }));
    assert_eq!((code, out["field"].clone()), (2, json!("why")), "{out}");
    // Open, doing and deferred items: refused (exit 2, field why), nothing changed.
    let open = add(&dir, &add_body("do", "open one"));
    let doing = add(&dir, &add_body("do", "doing one"));
    user_action(&dir, 1, EventType::Start, &doing, json!({}));
    let deferred = add(&dir, &add_body("do", "deferred one"));
    let until = Timestamp::now().plus(time::Duration::days(1)).to_string();
    user_action(
        &dir,
        2,
        EventType::Later,
        &deferred,
        json!({ "until": until }),
    );
    for (id, state) in [(&open, "open"), (&doing, "doing"), (&deferred, "deferred")] {
        assert_eq!(show(&dir, id)["state"], state);
        let before = show(&dir, id);
        for clear in [json!(null), json!(""), json!("  ")] {
            let (code, out) = upd(id, json!({ "why": clear }));
            assert_eq!(code, 2, "{state} {clear}: {out}");
            assert_eq!(out["field"], "why", "{out}");
        }
        assert_eq!(show(&dir, id), before, "{state}: nothing changed");
    }
    assert_sound(&dir);
}

/// Promote takes why and urgency; an item with no why cannot return without one, and the
/// refusal changes nothing. The user's Bring to queue needs no why.
#[test]
fn promote_needs_a_why_when_the_item_has_none_and_bring_does_not() {
    let (_t, dir) = fresh();
    let bare =
        json!({ "kind": "do", "title": "Legal sign-off", "state": "waiting", "waitingOn": "Dana" });
    let (it, _) = add_out(&dir, &bare);
    let id = it["id"].as_str().unwrap().to_string();
    let before = mc(&dir, &["item", "show", &id, "--all"]);
    let events_before = export(&dir)["events"].clone();
    let (code, out) = promote(
        &dir,
        &[&id],
        json!({ "reason": "she signed", "position": 1 }),
    );
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "why", "{out}");
    let (code, out) = promote(
        &dir,
        &[&id],
        json!({ "reason": "she signed", "position": 1, "urgency": { "level": "now" } }),
    );
    assert_eq!(
        (code, out["field"].clone()),
        (2, json!("why")),
        "urgency alone is not enough: {out}"
    );
    assert_eq!(
        mc(&dir, &["item", "show", &id, "--all"]),
        before,
        "nothing changed"
    );
    assert_eq!(export(&dir)["events"], events_before);
    // A blank why is refused too.
    let (code, out) = promote(
        &dir,
        &[&id],
        json!({ "reason": "r", "position": 1, "why": " " }),
    );
    assert_eq!((code, out["field"].clone()), (2, json!("why")), "{out}");
    // With a why (and an urgency) it returns, carrying both; at now it alerts.
    let (code, out) = promote(
        &dir,
        &[&id],
        json!({ "reason": "she signed", "position": 1, "why": "send the PDF to procurement",
                "urgency": { "level": "now", "reason": "PO today" } }),
    );
    assert_eq!(code, 0, "{out}");
    let back = show(&dir, &id);
    assert_eq!(back["state"], "open");
    assert_eq!(back["rank"], 1);
    assert_eq!(back["why"], "send the PDF to procurement");
    assert_eq!(
        back["urgency"],
        json!({ "level": "now", "reason": "PO today" })
    );
    assert_eq!(out["alert"]["items"], json!([id]), "{out}");
    // An item that has a why returns without one, keeping it and its urgency.
    let (w, _) = add_out(&dir, &waiting_body("do", "CI on PR 88", "CI"));
    let wid = w["id"].as_str().unwrap();
    let (code, out) = promote(&dir, &[wid], json!({ "reason": "green", "position": 1 }));
    assert_eq!(code, 0, "{out}");
    assert_eq!(show(&dir, wid)["why"], w["why"]);
    assert_eq!(show(&dir, wid)["urgency"], w["urgency"]);
    // Bring to queue on an item with no why: allowed, and it stays without one.
    let (b, _) = add_out(&dir, &bare);
    let bid = b["id"].as_str().unwrap();
    let (_, a) = user_action(&dir, 1, EventType::Bring, bid, json!({}));
    assert!(saved(&a), "{a:?}");
    let it = show(&dir, bid);
    assert_eq!(it["state"], "open");
    assert_eq!(it["why"], "");
    assert_sound(&dir);
}

#[test]
fn the_note_is_free_text_on_any_item_scanned_and_capped() {
    let (_t, dir) = fresh();
    let note = "session worker-3 (mine)\nnext: rerun the migration\nevidence: PR #812";
    let mut b = add_body("do", "FF-1 with a note");
    b["note"] = json!(note);
    let (it, _) = add_out(&dir, &b);
    assert_eq!(it["note"], note);
    let id = it["id"].as_str().unwrap();
    // 800 characters is fine; 801 is not.
    let up = |n: Value| {
        let v = show(&dir, id)["version"].as_i64().unwrap().to_string();
        mc_in(
            &dir,
            &["item", "update", id, "--version", &v],
            &json!({ "note": n }).to_string(),
        )
    };
    let (code, out, _) = up(json!("x".repeat(800)));
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = up(json!("x".repeat(801)));
    assert_eq!((code, out["field"].as_str()), (2, Some("note")), "{out}");
    // A secret in the note is refused, and never echoed.
    let pat = "ghp_R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";
    let (code, out, raw) = up(json!(format!("token {pat}")));
    assert_eq!(code, 2, "{out}");
    assert!(out["error"].as_str().unwrap().contains("secret"), "{out}");
    assert!(!raw.contains(pat));
    // null clears it.
    let (code, out, _) = up(Value::Null);
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("note").is_none());
    // A close keeps the note (so mc find still finds it).
    let (code, out, _) = up(json!("kept after the close"));
    assert_eq!(code, 0, "{out}");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", id],
        &json!({"state": "done", "receipt": "merged"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["note"], "kept after the close");
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// mc item wait

#[test]
fn wait_takes_queue_items_and_decided_questions_only() {
    let (_t, dir) = fresh();
    let at = |kind: &str, title: &str, p: i64| {
        let mut body = add_body(kind, title);
        body["position"] = json!(p);
        add(&dir, &body)
    };
    let a = at("do", "FF-1 a", 1);
    let b = at("review", "FF-2 b", 2);
    let c = at("do", "FF-3 c", 3);
    assert_eq!(queue_ids(&dir), [a.as_str(), b.as_str(), c.as_str()]);

    let (code, out) = wait(
        &dir,
        &b,
        json!({"waitingOn": "Dana: changes requested", "checkAt": "2026-12-10T09:00:00+01:00",
               "note": "worker-3 (mine) watches the PR"}),
    );
    assert_eq!(code, 0, "{out}");
    let it = &out["item"];
    assert_eq!(it["state"], "waiting");
    assert_eq!(it["waitingOn"], "Dana: changes requested");
    assert_eq!(it["checkAt"], "2026-12-10T08:00:00.000Z");
    assert_eq!(it["note"], "worker-3 (mine) watches the PR");
    assert!(it["waitingSince"].is_string());
    // It left the queue, and the gap closed.
    assert_eq!(queue_ids(&dir), [a.as_str(), c.as_str()]);
    assert_eq!(show(&dir, &c)["rank"], 2);
    assert_sound(&dir);

    // Doing and deferred wait too.
    let (_, ap) = user_action(&dir, 1, EventType::Start, &a, json!({}));
    assert!(saved(&ap));
    assert_eq!(wait(&dir, &a, json!({"waitingOn": "CI"})).0, 0);
    let until = Timestamp::now().plus(time::Duration::days(1)).to_string();
    let (_, ap) = user_action(&dir, 2, EventType::Later, &c, json!({ "until": until }));
    assert!(saved(&ap));
    let (code, out) = wait(&dir, &c, json!({"waitingOn": "the vendor"}));
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("deferUntil").is_none());
    assert!(queue_ids(&dir).is_empty());
    assert_sound(&dir);

    // Waiting already, done, dropped, withdrawn: refused with the item (exit 2, field state).
    let d = add(&dir, &add_body("do", "FF-4 d"));
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &d],
        &json!({"state": "done", "receipt": "ok"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    for id in [&a, &d] {
        let before = export(&dir);
        let (code, out) = wait(&dir, id, json!({"waitingOn": "x"}));
        assert_eq!(code, 2, "{out}");
        assert_eq!(out["field"], "state");
        assert_eq!(out["current"]["id"], json!(id));
        assert_eq!(export(&dir), before);
    }
    // A stale version is exit 3.
    let e = add(&dir, &add_body("do", "FF-5 e"));
    let (code, out, _) = mc_in(
        &dir,
        &["item", "wait", &e, "--version", "7"],
        &json!({"waitingOn": "x"}).to_string(),
    );
    assert_eq!(code, 3, "{out}");
    // waitingOn is required and one line.
    for body in [
        json!({}),
        json!({"waitingOn": " "}),
        json!({"waitingOn": "a\nb"}),
    ] {
        let (code, out) = wait(&dir, &e, body);
        assert_eq!(
            (code, out["field"].as_str()),
            (2, Some("waitingOn")),
            "{out}"
        );
    }
}

#[test]
fn update_changes_waiting_fields_on_a_waiting_item_only() {
    let (_t, dir) = fresh();
    let (w, _) = add_out(&dir, &waiting_body("do", "FF-1 w", "Dana"));
    let w = w["id"].as_str().unwrap().to_string();
    let o = add(&dir, &add_body("do", "FF-2 o"));
    let up = |id: &str, body: Value| {
        let v = show(&dir, id)["version"].as_i64().unwrap().to_string();
        mc_in(
            &dir,
            &["item", "update", id, "--version", &v],
            &body.to_string(),
        )
    };
    let (code, out, _) = up(
        &w,
        json!({"checkAt": "2026-12-20T09:00:00Z", "waitingOn": "Bob"}),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["waitingOn"], "Bob");
    assert_eq!(out["item"]["checkAt"], "2026-12-20T09:00:00.000Z");
    let (code, out, _) = up(&w, json!({"checkAt": null}));
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("checkAt").is_none());
    // A waiting item always says what it waits on.
    let (code, out, _) = up(&w, json!({"waitingOn": null}));
    assert_eq!(
        (code, out["field"].as_str()),
        (2, Some("waitingOn")),
        "{out}"
    );
    // Not on an item in the queue.
    for body in [
        json!({"waitingOn": "Bob"}),
        json!({"checkAt": "2026-12-20T09:00:00Z"}),
    ] {
        let (code, out, _) = up(&o, body);
        assert_eq!(code, 2, "{out}");
        assert_eq!(out["current"]["id"], json!(o));
    }
    // waitingSince is the store's.
    let (code, out, _) = up(&w, json!({"waitingSince": "2026-12-01T00:00:00Z"}));
    assert_eq!(
        (code, out["field"].as_str()),
        (2, Some("waitingSince")),
        "{out}"
    );
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// Accepted: an item sent to waiting and returned keeps its id and its thread, and the alert
// rule applies on its return.

#[test]
fn waiting_and_back_keeps_id_and_thread_and_alerts_on_return() {
    let (_t, dir) = fresh();
    let mut rb = add_body("review", "FF-7 review the PR");
    rb["urgency"] = json!({"level": "now"});
    let r = add(&dir, &rb);
    let other = add(&dir, &add_body("do", "FF-8 something else"));
    // The review alerted when it arrived (added at now).
    assert!(show(&dir, &r)["alertedAt"].is_string());
    let (code, out, _) = mc_in(
        &dir,
        &["say"],
        &json!({"itemId": r, "text": "Requested changes: the index is missing."}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let (code, out) = wait(&dir, &r, json!({"waitingOn": "Dana: next push"}));
    assert_eq!(code, 0, "{out}");
    assert_eq!(queue_ids(&dir), [other.as_str()]);

    // The next push: back at the top, with the reason. Same id, same thread plus the line.
    let (code, out) = promote(
        &dir,
        &[&r],
        json!({"reason": "Dana pushed the fix", "position": 1}),
    );
    assert_eq!(code, 0, "{out}");
    let it = &out["item"];
    assert_eq!(it["id"], json!(r));
    assert_eq!(it["state"], "open");
    assert_eq!(it["rank"], 1);
    for k in ["waitingOn", "checkAt", "waitingSince"] {
        assert!(it.get(k).is_none(), "{k}: {it}");
    }
    let thread = mc_show_thread(&dir, &r);
    let texts: Vec<&str> = thread.iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert_eq!(
        texts,
        [
            "Requested changes: the index is missing.",
            "Back in the queue: Dana pushed the fix"
        ]
    );
    assert_eq!(queue_ids(&dir), [r.as_str(), other.as_str()]);
    // The alert rule applies as for a new item: back at now, it alerts, even though it alerted
    // once before.
    assert_eq!(out["alert"]["raised"], true, "{out}");
    assert_eq!(out["alert"]["items"], json!([r]));
    assert!(out["alert"]["userAway"].is_boolean());
    assert_sound(&dir);

    // Returned with a position below its level, it lands at the bottom of now (still first,
    // slice 7) and alerts as well: where it lands does not matter.
    assert_eq!(wait(&dir, &r, json!({"waitingOn": "Dana"})).0, 0);
    let (code, out) = promote(
        &dir,
        &[&r],
        json!({"reason": "pushed again", "position": 2}),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["alert"]["raised"], true, "{out}");
    assert_eq!(queue_ids(&dir), [r.as_str(), other.as_str()]);
    // A today item returned at the top raises nothing.
    let t = add(&dir, &add_body("do", "FF-9 today"));
    assert_eq!(wait(&dir, &t, json!({"waitingOn": "Sam"})).0, 0);
    let (code, out) = promote(&dir, &[&t], json!({"reason": "Sam replied", "position": 1}));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["alert"]["raised"], false, "{out}");
}

#[test]
fn promote_is_for_waiting_or_decided_items_only() {
    let (_t, dir) = fresh();
    let open = add(&dir, &add_body("do", "FF-1 open"));
    let (w, _) = add_out(&dir, &waiting_body("do", "FF-2 waiting", "Dana"));
    let w = w["id"].as_str().unwrap().to_string();
    // Neither waiting nor decided: exit 2 with the item.
    let before = export(&dir);
    let (code, out) = promote(&dir, &[&open], json!({"reason": "x", "position": 1}));
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["field"], "state");
    assert_eq!(out["current"]["id"], json!(open));
    assert_eq!(export(&dir), before);
    // From waiting it needs a reason; a position in range when given (none: the top of its
    // level, slice 7); no ask on a do item.
    for (body, field) in [
        (json!({}), "reason"),
        (json!({"position": 1}), "reason"),
        (json!({"reason": " ", "position": 1}), "reason"),
        (json!({"reason": "x", "position": 3}), "position"),
        (json!({"reason": "x", "position": 0}), "position"),
        (json!({"reason": "x", "position": 1, "ask": "now?"}), "ask"),
        (json!({"reason": "x", "position": 1, "options": []}), "ask"),
        (json!({"reason": "x", "position": 1, "bogus": 1}), "(body)"),
    ] {
        let (code, out) = promote(&dir, &[&w], body.clone());
        assert_eq!(
            (code, out["field"].as_str()),
            (2, Some(field)),
            "{body} -> {out}"
        );
    }
    assert_eq!(export(&dir), before);
    // mc item close does not return a waiting item to the queue.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &w],
        &json!({"state": "open", "reason": "x"}).to_string(),
    );
    assert_eq!(code, 2, "{out}");
    assert!(out["error"].as_str().unwrap().contains("promote"), "{out}");
    // It closes it, with a receipt.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &w],
        &json!({"state": "withdrawn", "receipt": "no longer needed"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["waitingOn"], "Dana", "kept on the closed item");
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// Accepted: Done, Not mine and Bring to queue on a waiting item reach the agent as events.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn done_not_mine_and_bring_to_queue_reach_the_agent_as_events() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let mut ws = Vec::new();
    for n in 1..=3 {
        let (it, _) = add_out(&hub.dir, &waiting_body("do", &format!("FF-{n} w"), "Dana"));
        ws.push(it["id"].as_str().unwrap().to_string());
    }
    let open = add(&hub.dir, &add_body("do", "FF-9 open"));
    let uuid = |n: u32| format!("7b2e9c1d-0000-4000-8000-{n:012}");
    let send = |n: u32, t: &str, id: &str| json!({ "id": uuid(n), "type": t, "itemId": id, "payload": {} });
    let r = hub.post("/events", &token, &send(1, "done", &ws[0])).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["state"], "done");
    let r = hub.post("/events", &token, &send(2, "drop", &ws[1])).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["item"]["state"], "dropped");
    let r = hub.post("/events", &token, &send(3, "bring", &ws[2])).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = r.json()["item"].clone();
    assert_eq!(
        (it["state"].as_str(), it["rank"].as_i64()),
        (Some("open"), Some(1))
    );
    assert!(it.get("waitingOn").is_none());
    assert_eq!(
        queue_ids(&hub.dir),
        [ws[2].as_str(), open.as_str()],
        "to the top"
    );
    assert!(
        show(&hub.dir, &ws[2]).get("alertedAt").is_none(),
        "the user's own move"
    );

    // Each is saved for delivery, and mc inbox lists it.
    let (code, out) = mc(&hub.dir, &["inbox", "read"]);
    assert_eq!(code, 0, "{out}");
    let got: Vec<(String, String)> = out["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["type"].as_str().unwrap().to_string(),
                e["itemId"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("done".to_string(), ws[0].clone()),
            ("drop".to_string(), ws[1].clone()),
            ("bring".to_string(), ws[2].clone()),
        ]
    );
    // Bring goes with the other applied actions (a burst), and its content is ids only.
    assert!(mc::channel::is_burst(EventType::Bring));
    let ev = mc::store::open_events(hub.store().conn())
        .unwrap()
        .pop()
        .unwrap();
    let (content, meta) = mc::channel::channel_message(&ev, std::path::Path::new("/nonexistent"));
    assert_eq!(content, format!(r#"{{"type":"bring","item":"{}"}}"#, ws[2]));
    assert_eq!(meta["type"], "bring");

    // Bring needs seenVersion like every state action, and fits only a waiting item.
    let r = hub
        .post_raw(
            "/events",
            &token,
            &json!({ "id": uuid(4), "type": "bring", "itemId": open, "payload": {} }),
        )
        .await;
    assert_eq!(r.status, 400, "{}", r.body);
    let r = hub.post("/events", &token, &send(5, "bring", &open)).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_sound(&hub.dir);
}

#[test]
fn the_users_other_actions_do_not_fit_a_waiting_item() {
    let (_t, dir) = fresh();
    let (w, _) = add_out(&dir, &waiting_body("question", "FF-1 q", "Dana"));
    let w = w["id"].as_str().unwrap().to_string();
    let until = Timestamp::now().plus(time::Duration::days(1)).to_string();
    for (n, t, p) in [
        (1, EventType::Start, json!({})),
        (2, EventType::Putback, json!({})),
        (3, EventType::Reopen, json!({})),
        (4, EventType::Later, json!({ "until": until })),
        (5, EventType::Decide, json!({ "text": "yes" })),
    ] {
        let (_, a) = user_action(&dir, n, t, &w, p);
        assert!(matches!(a, Applied::Refused { .. }), "{t}: {a:?}");
    }
    // A Reply is fine in any state.
    let (_, a) = user_action(
        &dir,
        6,
        EventType::Message,
        &w,
        json!({"text": "any news?"}),
    );
    assert!(saved(&a));
    assert_eq!(show(&dir, &w)["state"], "waiting");
    // Rank does not move it: it has no place in the queue.
    let (code, out, _) = mc_in(&dir, &["queue", "rank"], &json!({"ids": [w]}).to_string());
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["skipped"], json!([w]));
    // Bring to queue is for a waiting item only.
    let open = add(&dir, &add_body("do", "FF-2 open"));
    let (_, a) = user_action(&dir, 7, EventType::Bring, &open, json!({}));
    assert!(matches!(a, Applied::Refused { .. }), "bring on open: {a:?}");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &open],
        &json!({"state": "done", "receipt": "done"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let (_, a) = user_action(&dir, 8, EventType::Bring, &open, json!({}));
    assert!(matches!(a, Applied::Refused { .. }), "bring on done: {a:?}");
    assert_eq!(show(&dir, &open)["state"], "done");
    assert_sound(&dir);
}

#[test]
fn a_closed_waiting_item_keeps_its_fields_and_reopening_clears_them() {
    let (_t, dir) = fresh();
    let (w, _) = add_out(&dir, &waiting_body("do", "FF-1 w", "Dana"));
    let w = w["id"].as_str().unwrap().to_string();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &w],
        &json!({"state": "done", "receipt": "Dana signed"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["waitingOn"], "Dana", "kept when it closes");
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &w],
        &json!({"state": "open", "reason": "she unsigned"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    for k in ["waitingOn", "checkAt", "waitingSince"] {
        assert!(out["item"].get(k).is_none(), "{k}: {out}");
    }
    assert_sound(&dir);
}

#[test]
fn the_store_refuses_a_waiting_row_without_its_fields() {
    let (_t, dir) = fresh();
    let (w, _) = add_out(&dir, &waiting_body("do", "FF-1 w", "Dana"));
    let w = w["id"].as_str().unwrap().to_string();
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    for col in ["waiting_on", "waiting_since"] {
        let r = c.execute(
            &format!("UPDATE items SET {col} = NULL WHERE id = ?1"),
            [&w],
        );
        assert!(r.is_err(), "{col}: the CHECK refuses it");
    }
}

// ---------------------------------------------------------------------------------------------
// Accepted: a decided question shows in Waiting, not in Recently closed, until its receipt is
// written. Returned with a new ask, it is in Up next with the earlier decision in its thread
// and none on its card.

#[test]
fn a_decided_question_waits_on_the_agent_then_returns_with_a_new_ask() {
    let (_t, dir) = fresh();
    let mut qb = add_body("question", "FF-3 drop the old table?");
    qb["urgency"] = json!({"level": "now"});
    let q = add(&dir, &qb);
    let (decide, a) = user_action(&dir, 1, EventType::Decide, &q, json!({"optionId": "yes"}));
    assert!(saved(&a));
    let st = state_now(&dir);
    assert_eq!(ids(&st, "waiting"), [q.as_str()], "in Waiting");
    assert!(
        ids(&st, "recentlyClosed").is_empty(),
        "not in Recently closed"
    );
    assert!(ids(&st, "queue").is_empty());
    assert_eq!(st["header"]["open"], 0);

    // The follow-through needs another yes: the same question, a new ask.
    let before = export(&dir);
    let (code, out) = promote(&dir, &[&q], json!({"reason": "next step", "position": 1}));
    assert_eq!(
        (code, out["field"].as_str()),
        (2, Some("ask")),
        "a new ask: {out}"
    );
    assert_eq!(export(&dir), before);
    let (code, out) = promote(
        &dir,
        &[&q, "--answers", &decide],
        json!({
            "ask": "Drop the archive copy too?",
            "recommendation": "Yes: it is a week old",
            "options": [{"id": "drop", "label": "Drop it"}],
            "position": 1,
        }),
    );
    assert_eq!(code, 0, "{out}");
    let it = &out["item"];
    assert_eq!(it["state"], "open");
    assert_eq!(it["ask"], "Drop the archive copy too?");
    assert_eq!(it["recommendation"], "Yes: it is a week old");
    assert_eq!(it["options"], json!([{"id": "drop", "label": "Drop it"}]));
    assert!(it.get("unlocks").is_none(), "replaced, and none given");
    assert!(it.get("decision").is_none(), "none on its card");
    assert_eq!(it["stateEvent"], json!(decide));
    // The decide event closed in the same write.
    assert_eq!(out["answered"]["id"], json!(decide));
    assert_eq!(out["answered"]["outcome"]["kind"], "applied");
    // The earlier ask and decision are one line in the thread.
    let thread = mc_show_thread(&dir, &q);
    let last = thread.last().unwrap();
    assert_eq!(last["from"], "chief-of-staff");
    assert_eq!(
        last["text"],
        "Earlier ask: Drop the old table today? | Decided (option): Drop it"
    );
    let st = state_now(&dir);
    assert_eq!(ids(&st, "queue"), [q.as_str()], "in Up next");
    assert!(ids(&st, "waiting").is_empty());
    assert_eq!(out["alert"]["raised"], true, "{out}");
    assert_sound(&dir);
}

#[test]
fn a_decided_question_leaves_waiting_with_its_receipt() {
    let (_t, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-4 merge?"));
    let (decide, _) = user_action(&dir, 1, EventType::Decide, &q, json!({"text": "merge it"}));
    assert_eq!(ids(&state_now(&dir), "waiting"), [q.as_str()]);
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &q, "--answers", &decide],
        &json!({"state": "done", "receipt": "merged in PR 812"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let st = state_now(&dir);
    assert!(ids(&st, "waiting").is_empty());
    assert_eq!(ids(&st, "recentlyClosed"), [q.as_str()]);
    assert_eq!(st["recentlyClosed"][0]["decision"]["text"], "merge it");
}

#[test]
fn a_decided_question_can_wait_on_someone_else_keeping_its_decision() {
    let (_t, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-5 ship it?"));
    let (_, _) = user_action(&dir, 1, EventType::Decide, &q, json!({"text": "ship it"}));
    let (code, out) = wait(&dir, &q, json!({"waitingOn": "Ops: the deploy window"}));
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["state"], "waiting");
    assert_eq!(out["item"]["decision"]["text"], "ship it");
    assert!(out["item"].get("closedAt").is_none());
    assert_sound(&dir);
    // Back to the queue, it still needs a new ask: the decision moves to the thread.
    let (code, out) = promote(
        &dir,
        &[&q],
        json!({"reason": "window moved", "position": 1}),
    );
    assert_eq!((code, out["field"].as_str()), (2, Some("ask")), "{out}");
    let (code, out) = promote(
        &dir,
        &[&q],
        json!({"reason": "window moved", "ask": "Ship on Friday instead?", "position": 1}),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("decision").is_none());
    let texts: Vec<String> = mc_show_thread(&dir, &q)
        .iter()
        .map(|m| m["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        texts[texts.len() - 2..],
        [
            "Earlier ask: Drop the old table today? | Decided (decide): ship it".to_string(),
            "Back in the queue: window moved".to_string()
        ]
    );
    // The user's Bring to queue on a waiting question with a decision clears it too.
    let (_, _) = user_action(&dir, 2, EventType::Decide, &q, json!({"text": "yes"}));
    assert_eq!(wait(&dir, &q, json!({"waitingOn": "Ops"})).0, 0);
    let (_, a) = user_action(&dir, 3, EventType::Bring, &q, json!({}));
    assert!(saved(&a), "{a:?}");
    assert!(show(&dir, &q).get("decision").is_none());
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// The Waiting list, mc item list, the snapshot

#[test]
fn waiting_order_brief_lines_and_the_due_list() {
    let (_t, dir) = fresh();
    let now = Timestamp::now();
    let past = now.minus(time::Duration::days(1)).to_string();
    let future = now.plus(time::Duration::days(3)).to_string();
    let mut a = waiting_body("do", "FF-1 not due", "Dana: the fix");
    a["checkAt"] = json!(future);
    let (a, _) = add_out(&dir, &a);
    let (b, _) = add_out(&dir, &waiting_body("review", "FF-2 no date", "CI"));
    let mut c = waiting_body("do", "FF-3 due", "the vendor | invoice");
    c["checkAt"] = json!(past);
    c["note"] = json!("secret plan: never in the brief");
    let (c, _) = add_out(&dir, &c);
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let (a, b, c) = (id(&a), id(&b), id(&c));
    let q = add(&dir, &add_body("question", "FF-4 decided"));
    user_action(&dir, 1, EventType::Decide, &q, json!({"text": "yes"}));
    // Waiting since after the decision: it comes after the decided question.
    let (d, _) = add_out(&dir, &waiting_body("do", "FF-5 newest", "Sam"));
    let d = id(&d);

    // The app, one list: due first, then the longest in its state (a decided question by its
    // decision time), waiting items and decided questions alike.
    let st = state_now(&dir);
    assert_eq!(
        ids(&st, "waiting"),
        [c.as_str(), a.as_str(), b.as_str(), q.as_str(), d.as_str()]
    );

    // mc item list --state waiting --brief: one line each (dates in TZ, here UTC).
    let (code, out) = mc_tz(
        &dir,
        &["item", "list", "--state", "waiting", "--brief"],
        "UTC",
    );
    assert_eq!(code, 0, "{out}");
    let lines: Vec<&str> = out["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 4, "{out}");
    let date = |t: &str| t.chars().take(10).collect::<String>();
    assert_eq!(
        lines[0],
        format!(
            "{c} | FF-3 due | on: the vendor | invoice | check: {} (due) | 0m",
            date(&past)
        )
    );
    assert_eq!(
        lines[1],
        format!(
            "{a} | FF-1 not due | on: Dana: the fix | check: {} (3 days) | 0m",
            date(&future)
        )
    );
    assert_eq!(lines[2], format!("{b} | FF-2 no date | on: CI | 0m"));
    assert_eq!(lines[3], format!("{d} | FF-5 newest | on: Sam | 0m"));
    // Without --brief: whole items.
    let (code, out) = mc(&dir, &["item", "list", "--state", "waiting"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["items"][0]["note"], "secret plan: never in the brief");
    let (code, out) = mc(&dir, &["item", "list", "--state", "decided", "--brief"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["items"].as_array().unwrap().len(), 1);
    let (code, out) = mc(&dir, &["item", "list", "--state", "sleeping"]);
    assert_eq!(code, 1, "{out}");

    // The snapshot: the brief lines without notes, and the due ids.
    let (code, snap) = mc_tz(&dir, &["snapshot"], "UTC");
    assert_eq!(code, 0, "{snap}");
    assert_eq!(snap["waiting"].as_array().unwrap().len(), 4);
    assert_eq!(snap["waiting"][0], json!(lines[0]));
    assert_eq!(snap["due"], json!([c]));
    assert!(!snap.to_string().contains("secret plan"));
    assert_eq!(
        snap["decided"][0]["id"],
        json!(q),
        "decided stays the agent's to-do"
    );
    assert!(snap["queue"].as_array().unwrap().is_empty());
    assert!(snap.get("tz").is_none(), "the zone was read: {snap}");
}

/// `mc` with the time zone `TZ` (the user's zone, as the Mac sets it).
fn mc_tz(dir: &Path, args: &[&str], tz: &str) -> (i32, Value) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mc"))
        .env("MC_CONFIG", "none")
        .args(args)
        .env("MC_STATE_DIR", dir)
        .env("TZ", tz)
        .output()
        .expect("run mc");
    let v = serde_json::from_slice(&out.stdout).expect("JSON");
    (out.status.code().unwrap(), v)
}

/// Slice 7: each waiting row with a check says what is left, `due` or the calendar days in the
/// user's zone, and shows the check's date in that zone; the `due` list agrees.
#[test]
fn the_snapshot_says_the_days_left_in_the_users_zone() {
    let (_t, dir) = fresh();
    let at = |s: &str| ts(s).to_string();
    let add_check = |title: &str, check: &str| {
        let mut b = waiting_body("do", title, "Dana");
        b["checkAt"] = json!(check);
        add_out(&dir, &b).0["id"].as_str().unwrap().to_string()
    };
    // Now: 05:30Z on Dec 5, which is 23:30 on Dec 4 in Chicago (UTC-6).
    let now = ts("2026-12-05T05:30:00Z");
    let yesterday = add_check("yesterday", &at("2026-12-04T05:30:00Z"));
    let just_passed = add_check("a minute ago", &at("2026-12-05T05:29:00Z"));
    let later_tonight = add_check("later tonight", &at("2026-12-05T05:50:00Z"));
    // 01:00 on Dec 5 in Chicago: his tomorrow, though the same UTC day as now.
    let after_midnight = add_check("after his midnight", &at("2026-12-05T07:00:00Z"));
    let two_days = add_check("two days out", &at("2026-12-06T18:00:00Z"));
    let ten_days = add_check("ten days out", &at("2026-12-14T18:00:00Z"));
    let snap = |zone| {
        let s = Store::open(&dir).unwrap();
        s.read(|c| {
            Ok(serde_json::to_value(mc::snapshot::snapshot_at(
                c, now, zone,
            )?)?)
        })
        .unwrap()
    };
    let check_of = |v: &Value, id: &str| -> String {
        let line = v["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .find(|l| l.starts_with(&format!("{id} |")))
            .unwrap_or_else(|| panic!("{id} not in {v}"));
        line.split(" | ")
            .find(|p| p.starts_with("check: "))
            .unwrap()
            .to_string()
    };
    let chicago = mc::clock::Zone::Fixed(time::UtcOffset::from_hms(-6, 0, 0).unwrap());
    let v = snap(chicago);
    assert_eq!(check_of(&v, &yesterday), "check: 2026-12-03 (due)");
    assert_eq!(check_of(&v, &just_passed), "check: 2026-12-04 (due)");
    assert_eq!(check_of(&v, &later_tonight), "check: 2026-12-04 (today)");
    assert_eq!(check_of(&v, &after_midnight), "check: 2026-12-05 (1 day)");
    assert_eq!(check_of(&v, &two_days), "check: 2026-12-06 (2 days)");
    assert_eq!(check_of(&v, &ten_days), "check: 2026-12-14 (10 days)");
    // The due list agrees: exactly the rows that say due.
    let mut due: Vec<String> = serde_json::from_value(v["due"].clone()).unwrap();
    due.sort();
    let mut want = vec![yesterday.clone(), just_passed.clone()];
    want.sort();
    assert_eq!(due, want);
    assert!(v.get("tz").is_none());
    // In UTC the same instants fall on other days: after his midnight is "today" there.
    let v = snap(mc::clock::Zone::Fixed(time::UtcOffset::UTC));
    assert_eq!(check_of(&v, &yesterday), "check: 2026-12-04 (due)");
    assert_eq!(check_of(&v, &later_tonight), "check: 2026-12-05 (today)");
    assert_eq!(check_of(&v, &after_midnight), "check: 2026-12-05 (today)");
    // An unknown zone is UTC, and the snapshot says so.
    let v = snap(mc::clock::Zone::Unknown);
    assert_eq!(check_of(&v, &after_midnight), "check: 2026-12-05 (today)");
    assert_eq!(v["tz"], "UTC (local zone unknown)");

    // Through the binary, on the real clock: the zone is read from TZ. Yesterday is due, two
    // days out is "2 days" wherever the user is (12:00 in his zone, two days on), and the
    // date shown is his.
    let (_t2, dir2) = fresh();
    for (tz, offset) in [("Etc/GMT+10", -10), ("Etc/GMT-13", 13)] {
        let off = time::UtcOffset::from_hms(offset, 0, 0).unwrap();
        let local_now = time::OffsetDateTime::now_utc().to_offset(off);
        let noon_in_two = local_now
            .date()
            .saturating_add(time::Duration::days(2))
            .with_hms(12, 0, 0)
            .unwrap()
            .assume_offset(off);
        let yesterday_local = local_now - time::Duration::days(1);
        let fmt = &time::format_description::well_known::Rfc3339;
        let mut b = waiting_body("do", &format!("two days {tz}"), "Sam");
        b["checkAt"] = json!(noon_in_two.format(fmt).unwrap());
        let two = add_out(&dir2, &b).0["id"].as_str().unwrap().to_string();
        let mut b = waiting_body("do", &format!("yesterday {tz}"), "Sam");
        b["checkAt"] = json!(yesterday_local.format(fmt).unwrap());
        let yd = add_out(&dir2, &b).0["id"].as_str().unwrap().to_string();
        let (code, v) = mc_tz(&dir2, &["snapshot"], tz);
        assert_eq!(code, 0, "{v}");
        // Unless his midnight passed between the two clocks: then skip this zone.
        if time::OffsetDateTime::now_utc().to_offset(off).date() != local_now.date() {
            continue;
        }
        assert_eq!(
            check_of(&v, &two),
            format!("check: {} (2 days)", noon_in_two.date()),
            "{tz}"
        );
        assert_eq!(
            check_of(&v, &yd),
            format!("check: {} (due)", yesterday_local.date()),
            "{tz}"
        );
        assert!(v["due"].as_array().unwrap().contains(&json!(yd)), "{v}");
        assert!(!v["due"].as_array().unwrap().contains(&json!(two)), "{v}");
        assert!(v.get("tz").is_none(), "{v}");
    }
}

#[test]
fn show_takes_several_ids() {
    let (_t, dir) = fresh();
    let a = add(&dir, &add_body("do", "FF-1 a"));
    let b = add(&dir, &add_body("review", "FF-2 b"));
    let (code, out) = mc(&dir, &["item", "show", &a, &b]);
    assert_eq!(code, 0, "{out}");
    let items = out["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["item"]["id"], json!(a));
    assert_eq!(items[1]["item"]["id"], json!(b));
    assert!(items[0]["thread"].is_array() && items[0]["events"].is_array());
    // One id prints as before.
    let (code, one) = mc(&dir, &["item", "show", &a]);
    assert_eq!(code, 0);
    assert_eq!(one["item"]["id"], json!(a));
    assert_eq!(one, items[0].clone());
    // A bad id or an unknown one fails the whole command.
    assert_eq!(mc(&dir, &["item", "show", &a, "nope"]).0, 1);
    assert_eq!(mc(&dir, &["item", "show", &a, "D-99"]).0, 1);
}

// ---------------------------------------------------------------------------------------------
// Accepted: mc find returns a closed item by a word in its receipt.

#[test]
fn find_searches_titles_notes_receipts_and_threads_of_every_item() {
    let (_t, dir) = fresh();
    let a = add(&dir, &add_body("do", "FF-1 rotate the staging keys"));
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &a],
        &json!({"state": "done", "receipt": "Rotated by Priya on Tuesday"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let mut b = waiting_body("do", "FF-2 vendor contract", "Legal");
    b["note"] = json!("Priya owns the redlines");
    let b = add_out(&dir, &b).0["id"].as_str().unwrap().to_string();
    let c = add(&dir, &add_body("review", "FF-3 another"));
    let (code, out, _) = mc_in(
        &dir,
        &["say"],
        &json!({"itemId": c, "text": "Asked PRIYA for a second look"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");

    // By a word in a closed item's receipt.
    let (code, out) = mc(&dir, &["find", "TUESDAY"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["items"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["items"][0]["id"], json!(a));
    assert_eq!(out["items"][0]["state"], "done");
    assert_eq!(out["items"][0]["receipt"], "Rotated by Priya on Tuesday");
    assert_eq!(out["items"][0]["in"], json!(["receipt"]));
    // Case ignored, in the receipt, the note and a thread: newest change first.
    let (code, out) = mc(&dir, &["find", "priya"]);
    assert_eq!(code, 0, "{out}");
    let found: Vec<&str> = out["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(found, [c.as_str(), b.as_str(), a.as_str()]);
    assert_eq!(out["items"][0]["in"], json!(["thread"]));
    assert_eq!(out["items"][1]["in"], json!(["note"]));
    // Every word must be in the item, in any of its places.
    let (_, out) = mc(&dir, &["find", "priya", "staging"]);
    assert_eq!(out["total"], 1);
    let (_, out) = mc(&dir, &["find", "nothing-like-this"]);
    assert_eq!(out["items"], json!([]));
    assert_eq!(mc(&dir, &["find"]).0, 1, "text is required");
}

// ---------------------------------------------------------------------------------------------
// Accepted: an item closed more than 90 days ago is gone with its thread. One closed 89 days
// ago is untouched, and so is a waiting item of any age.

#[test]
fn prune_after_90_days_never_open_waiting_or_decided() {
    let (_t, dir) = fresh();
    let old = add(&dir, &add_body("do", "FF-1 old"));
    let young = add(&dir, &add_body("do", "FF-2 young"));
    let w = add_out(&dir, &waiting_body("do", "FF-3 waiting", "Dana")).0["id"]
        .as_str()
        .unwrap()
        .to_string();
    let open = add(&dir, &add_body("do", "FF-4 open"));
    let q = add(&dir, &add_body("question", "FF-5 decided"));
    // A thread and events on the old item: a Reply answered, and the user's Done.
    let (m, _) = user_action(
        &dir,
        1,
        EventType::Message,
        &old,
        json!({"text": "status?"}),
    );
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", &m],
        &json!({"itemId": old, "text": "merged"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let (done, _) = user_action(&dir, 2, EventType::Done, &old, json!({}));
    mc(&dir, &["inbox", "close", &done, "--outcome", "applied"]);
    let (d2, _) = user_action(&dir, 3, EventType::Drop, &young, json!({}));
    mc(&dir, &["inbox", "close", &d2, "--outcome", "applied"]);
    let (dq, _) = user_action(&dir, 4, EventType::Decide, &q, json!({"text": "yes"}));
    mc(&dir, &["inbox", "close", &dq, "--outcome", "applied"]);
    // A general message and its event.
    let mut s = Store::open(&dir).unwrap();
    let gen_ev = "5a17e0aa-0000-4000-8000-000000000099";
    s.write(|tx, now| {
        apply_event(
            tx,
            now,
            Device::Mac,
            EventInput {
                id: gen_ev.into(),
                event_type: EventType::Message,
                item_id: None,
                payload: json!({"text": "morning"}),
                seen_version: None,
            },
            std::path::Path::new("/nonexistent"),
            &mc::config::default_link_hosts(),
        )
    })
    .unwrap();
    drop(s);
    let (code, out, _) = mc_in(
        &dir,
        &["say", "--answers", gen_ev],
        &json!({"text": "morning"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");

    // Make the old item closed 91 days ago, the young one 89 days ago; everything else (the
    // waiting item, the open one, the decided question, the general thread) is as old as can be.
    let now = Timestamp::now();
    let days = |n: i64| now.minus(time::Duration::days(n)).to_string();
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute(
        "UPDATE items SET closed_at = ?1 WHERE id = ?2",
        [&days(91), &old],
    )
    .unwrap();
    c.execute(
        "UPDATE items SET closed_at = ?1 WHERE id = ?2",
        [&days(89), &young],
    )
    .unwrap();
    c.execute(
        "UPDATE items SET closed_at = ?1 WHERE id = ?2",
        [&days(400), &q],
    )
    .unwrap();
    for id in [&w, &open, &q] {
        c.execute(
            "UPDATE items SET created_at = ?1, waiting_since = CASE WHEN state = 'waiting' \
             THEN ?1 END WHERE id = ?2",
            [&days(400), id],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE messages SET at = ?1 WHERE item_id IS NULL",
        [&days(120)],
    )
    .unwrap();
    drop(c);
    assert_sound(&dir);

    // The dry run says what would go and deletes nothing.
    let before = export(&dir);
    let (code, dry) = mc(&dir, &["prune", "--dry-run"]);
    assert_eq!(code, 0, "{dry}");
    assert_eq!(dry["dryRun"], true);
    assert_eq!(dry["items"], json!([old]));
    assert_eq!(dry["itemMessages"], 2);
    assert_eq!(dry["itemEvents"], 2);
    assert_eq!(dry["generalMessages"], 2);
    assert_eq!(dry["generalEvents"], 1);
    assert_eq!(export(&dir), before);

    let (code, out) = mc(&dir, &["prune"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["dryRun"], false);
    assert_eq!(out["items"], json!([old]));
    let all = export(&dir);
    let item_ids: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert!(!item_ids.contains(&old.as_str()), "gone");
    for id in [&young, &w, &open, &q] {
        assert!(item_ids.contains(&id.as_str()), "{id} kept");
    }
    let text = all.to_string();
    assert!(!text.contains(&m), "its events went");
    assert!(!text.contains(&done));
    assert!(!text.contains(gen_ev), "the general event went");
    assert_eq!(
        all["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["itemId"].is_null())
            .count(),
        0,
        "general messages 90 days old went"
    );
    assert!(text.contains(&d2), "the young item keeps its events");
    assert_sound(&dir);
    // Nothing more goes on a second run.
    let (_, again) = mc(&dir, &["prune"]);
    assert_eq!(again["items"], json!([]));
}

#[test]
fn prune_keeps_an_item_with_an_open_event_or_a_kept_blocker() {
    let (_t, dir) = fresh();
    let a = add(&dir, &add_body("do", "FF-1 open event"));
    let b = add(&dir, &add_body("do", "FF-2 blocked target"));
    let (_, _) = user_action(&dir, 1, EventType::Done, &a, json!({})); // never closed
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &b],
        &json!({"state": "done", "receipt": "x"}).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    // A terminal item that blocks b, open: it keeps b.
    let mut t = add_body("do", "FF-3 terminal");
    t["terminal"] = json!({"session": "w", "command": "c", "sentence": "s"});
    let t = add(&dir, &t);
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    c.execute(
        "UPDATE items SET blocks = ?1 WHERE id = ?2",
        [b.as_str(), t.as_str()],
    )
    .unwrap();
    let old = Timestamp::now()
        .minus(time::Duration::days(200))
        .to_string();
    c.execute(
        "UPDATE items SET closed_at = ?1 WHERE state = 'done'",
        [&old],
    )
    .unwrap();
    drop(c);
    let (code, out) = mc(&dir, &["prune"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["items"], json!([]));
    let kept: Vec<&str> = out["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["id"].as_str().unwrap())
        .collect();
    assert_eq!(kept, [a.as_str(), b.as_str()]);
    assert_sound(&dir);
}

#[test]
fn the_hub_prunes_when_it_starts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (tmp, dir) = fresh();
        let a = add(&dir, &add_body("do", "FF-1 old"));
        let (code, out, _) = mc_in(
            &dir,
            &["item", "close", &a],
            &json!({"state": "withdrawn", "receipt": "x"}).to_string(),
        );
        assert_eq!(code, 0, "{out}");
        let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
        let old = Timestamp::now().minus(time::Duration::days(91)).to_string();
        c.execute("UPDATE items SET closed_at = ?1", [old.as_str()])
            .unwrap();
        drop(c);
        let hub = start_with(tmp, dir, Opts::default()).await;
        let mut gone = false;
        for _ in 0..100 {
            if mc::store::item(hub.store().conn(), &a).unwrap().is_none() {
                gone = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(gone, "pruned at start");
    });
}

// ---------------------------------------------------------------------------------------------
// The migration from v2

/// A store built by schemas v1 and v2, with rows: an open item, a decided question whose
/// decide event is its state_event, a thread.
fn v2_store(dir: &Path) {
    for f in ["mc.db", "mc.db-wal", "mc.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let mut conn = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .unwrap();
    let m = mc::schema::migrations();
    conn.execute_batch(&m[0]).unwrap();
    conn.execute_batch(&m[1]).unwrap();
    conn.pragma_update(None, "user_version", 2).unwrap();
    let c = conn.transaction().unwrap();
    insert_old_item(
        &c,
        &item("D-1", Kind::Do, State::Open, 1, "2026-12-01T10:00:00Z"),
    );
    insert_old_item(
        &c,
        &item(
            "Q-2",
            Kind::Question,
            State::Decided,
            1,
            "2026-12-01T10:00:00Z",
        ),
    );
    event(
        "ev-1",
        EventType::Decide,
        Some("Q-2"),
        mc::model::EventStatus::Delivered,
        "2026-12-01T10:00:00Z",
    )
    .insert(&c)
    .unwrap();
    c.execute("UPDATE items SET state_event = 'ev-1' WHERE id = 'Q-2'", [])
        .unwrap();
    c.execute(
        "INSERT INTO messages (id, at, sender, item_id, text, event_id) \
         VALUES ('msg-0', '2026-12-01T10:00:00.000Z', 'user', 'Q-2', 'Decided: Delete it today.', \
         'ev-1')",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO messages (id, at, sender, item_id, text) \
         VALUES ('msg-1', '2026-12-01T10:02:00.000Z', 'gilfoyle', 'Q-2', 'on it')",
        [],
    )
    .unwrap();
    mc::store::set_setting(&c, mc::schema::keys::ITEM_SEQ, &json!(2)).unwrap();
    // v2 has no waiting and no bring.
    assert!(
        c.execute("UPDATE items SET state = 'waiting' WHERE id = 'D-1'", [])
            .is_err()
    );
    assert!(
        c.execute("UPDATE events SET type = 'bring' WHERE id = 'ev-1'", [])
            .is_err()
    );
    c.commit().unwrap();
}

fn rows(db: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(db).unwrap();
    let mut out = Vec::new();
    for (t, cols) in [
        ("items", V2_KEPT_ITEM_COLUMNS),
        ("events", "*"),
        // v2's message columns: a later version adds `images` (NULL on every old row).
        (
            "messages",
            "id, at, sender, item_id, text, answers, relayed_from, event_id",
        ),
        ("settings", "*"),
    ] {
        let mut stmt = c
            .prepare(&format!("SELECT {cols} FROM {t} ORDER BY rowid"))
            .unwrap();
        let n = stmt.column_count();
        let got = stmt
            .query_map([], |r| {
                (0..n)
                    .map(|i| r.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap();
        for r in got {
            out.push(format!("{t}: {:?}", r.unwrap()));
        }
    }
    out
}

#[test]
fn a_v2_store_migrates_to_v3_and_on_keeping_every_row() {
    let (_t, dir) = fresh();
    v2_store(&dir);
    let db = dir.join("mc.db");
    let before = rows(&db);
    // mc check is the upgrade step (packaging/launchd/README.md).
    let (code, out) = mc(&dir, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(rows(&db), v6_renamed(&before), "every row kept");
    let version: i64 = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, mc::schema::current_version());
    assert!(version >= 3);
    // One checked backup of the v2 store, named for the version it was taken for.
    let copies: Vec<_> = std::fs::read_dir(dir.join("backups"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(&format!("pre-v{version}-"))
        })
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(rows(&copies[0].path()), before);
    // References still enforced; the content trigger is back with the new columns.
    let c = rusqlite::Connection::open(&db).unwrap();
    c.pragma_update(None, "foreign_keys", true).unwrap();
    let broken: i64 = c
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(broken, 0);
    assert!(
        c.execute("DELETE FROM events WHERE id = 'ev-1'", [])
            .is_err(),
        "items.state_event still references events"
    );
    drop(c);
    // The new state and event type work on the migrated store.
    let (code, out) = wait(&dir, "Q-2", json!({"waitingOn": "Ops"}));
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        out["item"]["contentRev"], 2,
        "the trigger counts the change"
    );
    let (_, a) = user_action(&dir, 1, EventType::Bring, "Q-2", json!({}));
    assert!(saved(&a), "{a:?}");
    assert_sound(&dir);
}

#[test]
fn a_store_from_a_newer_mc_is_refused() {
    let (_t, dir) = fresh();
    let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
    let newer = mc::schema::current_version() + 1;
    c.pragma_update(None, "user_version", newer).unwrap();
    drop(c);
    let (code, out) = mc(&dir, &["snapshot"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains(&format!("schema version {newer}")),
        "{out}"
    );
}

#[test]
fn ops_prune_window_is_90_days() {
    assert_eq!(ops::PRUNE_DAYS, 90);
}
