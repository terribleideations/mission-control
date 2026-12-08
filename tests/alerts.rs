//! The interruption rule (TDD 12, slice 7 "Alerts": an item alerts when it becomes `now` by
//! The agent's doing), terminal items, and what needs the user's attention on an item (outcome
//! unknown, needs-terminal).

mod common;

use std::path::Path;

use common::hub::*;
use common::*;
use mc::Store;
use mc::actions::{Applied, EventInput, apply_event};
use mc::clock::Timestamp;
use mc::model::{Device, EventType};
use mc::schema::keys;
use serde_json::{Value, json};
use time::Duration;

const GITHUB_PAT: &str = "ghp_R7bX2mQ9kLp4Zt8vWc3nYj6Hs1Fd5Ga0Ue2K";

fn do_body(title: &str, position: Option<i64>) -> Value {
    let mut v =
        json!({ "kind": "do", "title": title, "why": "w", "urgency": { "level": "today" } });
    if let Some(p) = position {
        v["position"] = json!(p);
    }
    v
}

fn question_body(title: &str, position: Option<i64>) -> Value {
    let mut v = add_body("question", title);
    if let Some(p) = position {
        v["position"] = json!(p);
    }
    v
}

/// `mc item add`; returns (id, alert).
fn add_alert(dir: &Path, body: &Value) -> (String, Value) {
    let (code, out, _) = mc_in(dir, &["item", "add"], &body.to_string());
    assert_eq!(code, 0, "{out}");
    (
        out["item"]["id"].as_str().unwrap().to_string(),
        out["alert"].clone(),
    )
}

fn rank(dir: &Path, ids: &[&str]) -> Value {
    let (code, out, _) = mc_in(dir, &["queue", "rank"], &json!({ "ids": ids }).to_string());
    assert_eq!(code, 0, "{out}");
    out["alert"].clone()
}

fn alerted(alert: &Value) -> Vec<String> {
    assert!(alert["raised"].is_boolean(), "{alert}");
    assert!(alert["userAway"].is_boolean(), "{alert}");
    let items: Vec<String> = alert["items"]
        .as_array()
        .unwrap_or_else(|| panic!("items missing: {alert}"))
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(alert["raised"], json!(!items.is_empty()), "{alert}");
    items
}

fn now_body(title: &str, position: Option<i64>) -> Value {
    let mut v = do_body(title, position);
    v["urgency"] = json!({ "level": "now" });
    v
}

/// `mc item update <id>` with `patch`, at the item's current version; returns the output.
fn update(dir: &Path, id: &str, patch: Value) -> Value {
    let v = show(dir, id)["version"].to_string();
    let (code, out, _) = mc_in(
        dir,
        &["item", "update", id, "--version", &v],
        &patch.to_string(),
    );
    assert_eq!(code, 0, "{out}");
    out
}

/// A page loaded before the change reports `card` as its open card. The hub ignores it.
fn old_page_reports_card(dir: &Path, card: &str) {
    let mut s = Store::open(dir).unwrap();
    s.write(|tx, now| {
        let input = mc::actions::read_presence(
            json!({ "openItemId": card, "sentAt": now.to_string(), "activeAt": now.to_string() }),
        )?;
        mc::actions::set_presence(tx, now, input).map(|_| ())
    })
    .unwrap();
}

fn user_action(dir: &Path, n: u32, t: EventType, item: &str, payload: Value) -> String {
    let id = format!("4d0c1b2a-0000-4000-8000-{n:012}");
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
            // Decide and the state actions name the revision they were made on: the current one.
            if mc::actions::needs_seen_version(input.event_type)
                && let Some(i) = &input.item_id
            {
                input.seen_version = mc::store::item(tx, i)?.map(|it| it.content_rev);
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
    assert!(matches!(a, Applied::Saved { .. }), "{a:?}");
    id
}

// ---------------------------------------------------------------------------------------------
// The rule

#[test]
fn added_at_now_alerts_once_wherever_it_lands() {
    let (_t, dir) = fresh();
    let (a, alert) = add_alert(&dir, &do_body("a today", None));
    assert_eq!(alerted(&alert), Vec::<String>::new(), "today never alerts");
    add_alert(&dir, &do_body("b today", None));
    // At now, at the end of the queue (below everything): it alerts.
    let (c, alert) = add_alert(&dir, &now_body("c now", None));
    assert_eq!(alerted(&alert), std::slice::from_ref(&c));
    let at = show(&dir, &c)["alertedAt"].clone();
    assert!(at.is_string());
    // At now, at the top: it alerts too.
    let (d, alert) = add_alert(&dir, &now_body("d now", Some(1)));
    assert_eq!(alerted(&alert), std::slice::from_ref(&d));
    // Moving it never alerts again, and the first alert's time stays.
    assert_eq!(alerted(&rank(&dir, &[&c, &a])), Vec::<String>::new());
    assert_eq!(show(&dir, &c)["alertedAt"], at);
    assert_sound(&dir);
}

#[test]
fn an_item_added_or_raised_to_today_above_the_open_card_raises_nothing() {
    let (_t, dir) = fresh();
    let (_a, _) = add_alert(&dir, &do_body("a", None));
    let (b, _) = add_alert(&dir, &do_body("b", None));
    // The user has B open (a page from before the change still says so): nothing reads it.
    old_page_reports_card(&dir, &b);
    // Added at today, at the top, above the open card: no alert.
    let (c, alert) = add_alert(&dir, &do_body("c today", Some(1)));
    assert_eq!(alerted(&alert), Vec::<String>::new());
    assert!(show(&dir, &c).get("alertedAt").is_none());
    // A whenever item raised to today by the agent, and moved above the open card: nothing.
    let mut w = do_body("w whenever", None);
    w["urgency"] = json!({ "level": "whenever" });
    let (w, _) = add_alert(&dir, &w);
    let out = update(&dir, &w, json!({ "urgency": { "level": "today" } }));
    assert_eq!(alerted(&out["alert"]), Vec::<String>::new());
    assert_eq!(alerted(&rank(&dir, &[&w, &b])), Vec::<String>::new());
    assert!(show(&dir, &w).get("alertedAt").is_none());
    assert_sound(&dir);
}

#[test]
fn raised_to_now_by_the_agent_alerts_once() {
    let (_t, dir) = fresh();
    let (a, _) = add_alert(&dir, &do_body("a", None));
    // Another change on a today item: nothing.
    let out = update(&dir, &a, json!({ "why": "still today" }));
    assert_eq!(alerted(&out["alert"]), Vec::<String>::new());
    // Raised to now: one alert, wherever it is.
    let out = update(&dir, &a, json!({ "urgency": { "level": "now" } }));
    assert_eq!(alerted(&out["alert"]), std::slice::from_ref(&a));
    assert!(out["item"]["alertedAt"].is_string());
    // A change while it is now: no second alert.
    let out = update(&dir, &a, json!({ "why": "worse" }));
    assert_eq!(alerted(&out["alert"]), Vec::<String>::new());
    // Down to today and back to now: each item alerts once (only a return can alert again).
    update(&dir, &a, json!({ "urgency": { "level": "today" } }));
    let out = update(&dir, &a, json!({ "urgency": { "level": "now" } }));
    assert_eq!(alerted(&out["alert"]), Vec::<String>::new());
    assert_sound(&dir);
}

#[test]
fn a_promote_at_now_alerts_again_after_alerted_at_was_cleared() {
    let (_t, dir) = fresh();
    add_alert(&dir, &do_body("a", None));
    let (n, alert) = add_alert(&dir, &now_body("n", None));
    assert_eq!(alerted(&alert), std::slice::from_ref(&n));
    let first = show(&dir, &n)["alertedAt"].clone();
    let v = show(&dir, &n)["version"].to_string();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "wait", &n, "--version", &v],
        &json!({ "waitingOn": "Dana" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    pause();
    // Back at the bottom of the queue, at now: the earlier alert is forgotten and it alerts again.
    let (code, out, _) = mc_in(
        &dir,
        &["item", "promote", &n],
        &json!({ "reason": "Dana is back", "position": 2 }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(alerted(&out["alert"]), std::slice::from_ref(&n));
    let second = show(&dir, &n)["alertedAt"].clone();
    assert!(second.is_string());
    assert_ne!(second, first, "a new alert time");
    // Returned at today: the old alert is cleared and nothing is raised.
    let (t, _) = add_alert(&dir, &do_body("t", None));
    let v = show(&dir, &t)["version"].to_string();
    mc_in(
        &dir,
        &["item", "wait", &t, "--version", &v],
        &json!({ "waitingOn": "Sam" }).to_string(),
    );
    let (code, out, _) = mc_in(
        &dir,
        &["item", "promote", &t],
        &json!({ "reason": "Sam is back", "position": 1 }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(alerted(&out["alert"]), Vec::<String>::new());
    assert_sound(&dir);
}

#[test]
fn the_users_own_actions_never_alert() {
    let (_t, dir) = fresh();
    // Waiting at now: not in the queue, no alert. The user brings it back: rank 1, no alert.
    let mut w = now_body("w", None);
    w["state"] = json!("waiting");
    w["waitingOn"] = json!("Dana");
    let (w, alert) = add_alert(&dir, &w);
    assert_eq!(alerted(&alert), Vec::<String>::new());
    user_action(&dir, 1, EventType::Bring, &w, json!({}));
    let it = show(&dir, &w);
    assert_eq!(it["rank"], 1);
    assert!(it.get("alertedAt").is_none(), "{it}");
    // That item is now `now` in the queue and has never alerted. The agent moving it, or
    // updating it without raising its level, still raises nothing: only becoming `now` does.
    let (o, _) = add_alert(&dir, &do_body("o", None));
    let out = rank(&dir, &[&o, &w]);
    assert_eq!(alerted(&out), Vec::<String>::new(), "{out}");
    let out = rank(&dir, &[&w, &o]);
    assert_eq!(alerted(&out), Vec::<String>::new(), "{out}");
    let out = update(&dir, &w, json!({ "title": "w, renamed" }));
    assert_eq!(alerted(&out["alert"]), Vec::<String>::new(), "{out}");
    assert!(show(&dir, &w).get("alertedAt").is_none());
    // A now item closed before it ever alerted (it was deferred), reopened by the user.
    let (d, _) = add_alert(&dir, &do_body("d", None));
    let until = Timestamp::now().plus(Duration::days(1)).to_string();
    user_action(&dir, 2, EventType::Later, &d, json!({ "until": until }));
    let out = update(&dir, &d, json!({ "urgency": { "level": "now" } }));
    assert_eq!(
        alerted(&out["alert"]),
        Vec::<String>::new(),
        "deferred: not in the queue"
    );
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &d],
        &json!({ "state": "withdrawn", "receipt": "r" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    user_action(&dir, 3, EventType::Reopen, &d, json!({}));
    let it = show(&dir, &d);
    assert_eq!(it["state"], "open");
    assert!(it.get("alertedAt").is_none(), "{it}");
    assert_sound(&dir);
}

#[test]
fn after_five_minutes_without_activity_an_alert_says_the_user_is_away() {
    // The agent sends the item on Telegram when `mc` says userAway with a raised alert.
    let (_t, dir) = fresh();
    let mut s = Store::open(&dir).unwrap();
    let t0 = Timestamp::now();
    let add = |s: &mut Store, at: Timestamp, title: &str| -> Value {
        let input = mc::validate::read_new_item(now_body(title, Some(1)), false).unwrap();
        s.write_at(at, |tx, now| {
            mc::ops::add(tx, now, input, &mc::config::default_link_hosts())
        })
        .unwrap()["alert"]
            .clone()
    };
    // No activity ever recorded: away.
    let a = add(&mut s, t0, "one");
    assert_eq!(a["raised"], true);
    assert_eq!(a["userAway"], true);
    s.write(|tx, _| mc::store::set_setting(tx, keys::LAST_PAGE_ACTIVITY, &json!(t0)))
        .unwrap();
    let a = add(&mut s, t0.plus(Duration::seconds(60)), "two");
    assert_eq!(a["raised"], true);
    assert_eq!(a["userAway"], false, "active a minute ago");
    let a = add(&mut s, t0.plus(Duration::seconds(299)), "three");
    assert_eq!(a["userAway"], false, "just under five minutes");
    let a = add(&mut s, t0.plus(Duration::seconds(301)), "four");
    assert_eq!(a["raised"], true);
    assert_eq!(
        a["userAway"], true,
        "five minutes without activity: Telegram"
    );
    // The page's activity report keeps it from going to Telegram.
    s.write_at(t0.plus(Duration::seconds(302)), |tx, now| {
        let input = mc::actions::read_presence(json!({ "activeAt": now.to_string() }))?;
        mc::actions::set_presence(tx, now, input).map(|_| ())
    })
    .unwrap();
    let a = add(&mut s, t0.plus(Duration::seconds(303)), "five");
    assert_eq!(a["raised"], true);
    assert_eq!(a["userAway"], false);
    // The flag is there when nothing is raised too.
    let input = mc::validate::read_new_item(do_body("last", None), false).unwrap();
    let out = s
        .write_at(t0.plus(Duration::seconds(900)), |tx, now| {
            mc::ops::add(tx, now, input, &mc::config::default_link_hosts())
        })
        .unwrap();
    assert_eq!(
        out["alert"],
        json!({ "raised": false, "items": [], "userAway": true })
    );
}

#[test]
fn the_prune_deletes_the_retired_open_card_settings() {
    let (_t, dir) = fresh();
    let mut s = Store::open(&dir).unwrap();
    s.write(|tx, now| {
        mc::store::set_setting(tx, "current_item", &json!("D-1"))?;
        mc::store::set_setting(tx, "current_item_at", &json!(now))
    })
    .unwrap();
    drop(s);
    let (code, out) = mc(&dir, &["prune", "--dry-run"]);
    assert_eq!(code, 0, "{out}");
    let s = Store::open(&dir).unwrap();
    assert!(
        mc::store::get_setting(s.conn(), "current_item")
            .unwrap()
            .is_some()
    );
    drop(s);
    let (code, out) = mc(&dir, &["prune"]);
    assert_eq!(code, 0, "{out}");
    let s = Store::open(&dir).unwrap();
    for k in ["current_item", "current_item_at"] {
        assert!(
            mc::store::get_setting(s.conn(), k).unwrap().is_none(),
            "{k}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Terminal items

fn terminal() -> Value {
    json!({
        "session": "worker-3 (5f1c)",
        "command": "tmux attach -t worker-3",
        "sentence": "Yes, commit and push FF-1234.",
    })
}

#[test]
fn terminal_is_validated_and_for_do_items_only() {
    let (_t, dir) = fresh();
    let (blocked, _) = add_alert(&dir, &question_body("FF-1 approve the push?", None));
    let mut body = do_body("Needs you in the terminal", Some(1));
    body["terminal"] = terminal();
    body["blocks"] = json!(blocked);
    let (id, _) = add_alert(&dir, &body);
    let it = show(&dir, &id);
    assert_eq!(it["terminal"], terminal());
    assert_eq!(it["blocks"], json!(blocked));

    let before = export(&dir);
    let bad = |field: &str, v: Value| {
        let mut t = terminal();
        t[field] = v;
        t
    };
    let cases: Vec<(Value, &str)> = vec![
        (bad("session", json!("")), "terminal.session"),
        (bad("command", json!("a\nb")), "terminal.command"),
        (bad("sentence", json!("x".repeat(201))), "terminal.sentence"),
        (
            json!({ "session": "s", "command": "c" }),
            "terminal.sentence",
        ),
        (
            json!({ "session": "s", "command": "c", "sentence": "x", "extra": 1 }),
            "terminal",
        ),
        (json!("tmux attach"), "terminal"),
    ];
    for (t, field) in cases {
        let mut b = do_body("t", None);
        b["terminal"] = t.clone();
        let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
        assert_eq!(code, 2, "{t}: {out}");
        assert!(
            out["field"].as_str().unwrap().starts_with(field),
            "{t}: {out}"
        );
    }
    for kind in ["question", "review"] {
        let mut b = add_body(kind, "t");
        b["terminal"] = terminal();
        let (code, out, _) = mc_in(&dir, &["item", "add"], &b.to_string());
        assert_eq!(code, 2, "{kind}: {out}");
        assert_eq!(out["field"], "terminal");
    }
    // A secret in the command: refused, not echoed.
    let mut b = do_body("t", None);
    b["terminal"] = bad("command", json!(format!("export TOKEN={GITHUB_PAT}")));
    let (code, _, raw) = mc_in(&dir, &["item", "add"], &b.to_string());
    assert_eq!(code, 2);
    assert!(!raw.contains(GITHUB_PAT));
    assert_eq!(export(&dir), before, "nothing saved");

    // Update sets and clears it.
    let v = show(&dir, &id)["version"].as_i64().unwrap().to_string();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &id, "--version", &v],
        &json!({ "terminal": null }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(show(&dir, &id).get("terminal").is_none());
    assert_sound(&dir);
}

#[test]
fn check_finds_a_bad_terminal() {
    for (sql, want) in [
        (
            "UPDATE items SET terminal = '{\"session\":\"s\"}' WHERE id = 'D-1'",
            "terminal is not",
        ),
        (
            "UPDATE items SET terminal = '{\"session\":\"s\",\"command\":\"c\",\"sentence\":\"x\"}' WHERE id = 'Q-2'",
            "terminal is set on a non-do item",
        ),
        (
            "UPDATE items SET terminal = '{\"session\":\"s\",\"command\":\"a\\nb\",\"sentence\":\"x\"}' WHERE id = 'D-1'",
            "terminal.command must be one line",
        ),
    ] {
        let (_t, dir) = fresh();
        add_alert(&dir, &do_body("d", None));
        add_alert(&dir, &question_body("q", None));
        let c = rusqlite::Connection::open(dir.join("mc.db")).unwrap();
        c.execute_batch("PRAGMA ignore_check_constraints = ON;")
            .unwrap();
        c.execute_batch(sql).unwrap();
        drop(c);
        let got = mc::check::check_dir(&dir, &mc::config::default_link_hosts()).unwrap();
        assert!(got.iter().any(|p| p.contains(want)), "{sql}: {got:#?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Attention: outcome unknown, needs-terminal

fn attention(dir: &Path, id: &str) -> (Value, Value) {
    let s = Store::open(dir).unwrap();
    let v = s
        .read(|c| Ok(serde_json::to_value(mc::view::state(c, Timestamp::now())?)?))
        .unwrap();
    let all: Vec<Value> = ["queue", "deferred", "recentlyClosed"]
        .iter()
        .flat_map(|k| v[*k].as_array().unwrap().clone())
        .collect();
    let it = all
        .into_iter()
        .find(|i| i["id"] == json!(id))
        .unwrap_or_else(|| panic!("{id} not in /state"));
    (it["attention"].clone(), it["attentionNote"].clone())
}

fn close_event(dir: &Path, ev: &str, outcome: &str, note: &str) {
    let (code, out) = mc(
        dir,
        &["inbox", "close", ev, "--outcome", outcome, "--note", note],
    );
    assert_eq!(code, 0, "{out}");
}

fn say(dir: &Path, item: Option<&str>, text: &str, answers: &str) {
    let mut body = json!({ "text": text });
    if let Some(i) = item {
        body["itemId"] = json!(i);
    }
    let (code, out, _) = mc_in(dir, &["say", "--answers", answers], &body.to_string());
    assert_eq!(code, 0, "{out}");
}

fn state_now(dir: &Path) -> Value {
    let s = Store::open(dir).unwrap();
    s.read(|c| Ok(serde_json::to_value(mc::view::state(c, Timestamp::now())?)?))
        .unwrap()
}

/// The `unknown` list of `/state`: (itemId, eventId).
fn unknowns(dir: &Path) -> Vec<(Value, Value)> {
    let v = state_now(dir);
    assert_eq!(
        v["header"]["unknown"],
        json!(v["unknown"].as_array().unwrap().len())
    );
    v["unknown"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| (u["itemId"].clone(), u["eventId"].clone()))
        .collect()
}

fn pause() {
    std::thread::sleep(std::time::Duration::from_millis(5));
}

#[test]
fn outcome_unknown_stays_until_the_agent_resolves_it() {
    let (_t, dir) = fresh();
    let (d, _) = add_alert(&dir, &do_body("FF-3 post the comment", None));
    assert_eq!(attention(&dir, &d), (Value::Null, Value::Null));

    // Started, then the agent could not tell whether its action happened.
    let s = user_action(&dir, 1, EventType::Start, &d, json!({}));
    pause();
    let note = "comment may not have posted; check the PR";
    close_event(&dir, &s, "unknown", note);
    let shown = (json!("outcome-unknown"), json!(note));
    assert_eq!(attention(&dir, &d), shown);
    assert_eq!(unknowns(&dir), [(json!(d), json!(s))]);

    // The user's Reply alone does not clear it, nor does the user moving the item.
    let m = user_action(
        &dir,
        2,
        EventType::Message,
        &d,
        json!({ "text": "did it post?" }),
    );
    pause();
    user_action(&dir, 3, EventType::Putback, &d, json!({}));
    assert_eq!(
        attention(&dir, &d),
        shown,
        "a Reply or a Put back does not clear it"
    );
    // Nor a deferral that ends.
    let until = Timestamp::now().plus(Duration::seconds(1)).to_string();
    user_action(&dir, 4, EventType::Later, &d, json!({ "until": until }));
    let mut st = Store::open(&dir).unwrap();
    st.write_at(Timestamp::now().plus(Duration::seconds(2)), |_, _| Ok(()))
        .unwrap();
    assert_eq!(show(&dir, &d)["state"], "open", "released by the time");
    assert_eq!(
        attention(&dir, &d),
        shown,
        "the deferral ending does not clear it"
    );

    // The agent answering the Reply (a later event closing another way) resolves it.
    pause();
    say(&dir, Some(&d), "It posted: see the PR.", &m);
    assert_eq!(attention(&dir, &d).0, Value::Null);
    assert!(unknowns(&dir).is_empty());

    // Needs the terminal; the agent closing the item through mc clears it too.
    let m2 = user_action(
        &dir,
        5,
        EventType::Message,
        &d,
        json!({ "text": "push it" }),
    );
    pause();
    close_event(&dir, &m2, "needs-terminal", "worker-3 refused the push");
    assert_eq!(
        attention(&dir, &d),
        (json!("needs-terminal"), json!("worker-3 refused the push"))
    );
    pause();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &d],
        &json!({ "state": "done", "receipt": "pushed from the terminal" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(attention(&dir, &d).0, Value::Null);
    assert_sound(&dir);
}

#[test]
fn outcome_unknown_follows_a_decided_question_and_reopen_clears_it() {
    let (_t, dir) = fresh();
    let (q, _) = add_alert(&dir, &question_body("FF-4 merge the PR?", None));
    let e = user_action(
        &dir,
        1,
        EventType::Decide,
        &q,
        json!({ "text": "yes, merge it" }),
    );
    pause();
    close_event(&dir, &e, "unknown", "cut off after the merge call");
    // Decided: in Waiting (on the agent), with the warning, and in the header list.
    let st = state_now(&dir);
    let rc = st["waiting"].as_array().unwrap();
    let it = rc.iter().find(|i| i["id"] == json!(q)).expect("in Waiting");
    assert_eq!(it["attention"], "outcome-unknown");
    assert_eq!(unknowns(&dir), [(json!(q), json!(e))]);
    // The agent reopens it through mc: resolved.
    pause();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", &q],
        &json!({ "state": "open", "reason": "the merge did not happen" }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(attention(&dir, &q).0, Value::Null);
    assert!(unknowns(&dir).is_empty());
    assert_sound(&dir);
}

#[test]
fn a_general_thread_unknown_shows_on_its_message_and_in_the_header() {
    let (_t, dir) = fresh();
    let id = "4d0c1b2a-0000-4000-8000-000000000077".to_string();
    let mut s = Store::open(&dir).unwrap();
    s.write(|tx, now| {
        apply_event(
            tx,
            now,
            Device::Mac,
            EventInput {
                id: id.clone(),
                event_type: EventType::Message,
                item_id: None,
                payload: json!({ "text": "rotate the staging key" }),
                seen_version: None,
            },
            std::path::Path::new("/nonexistent"),
            &mc::config::default_link_hosts(),
        )
    })
    .unwrap();
    pause();
    close_event(&dir, &id, "unknown", "cut off mid-rotation");
    assert_eq!(unknowns(&dir), [(Value::Null, json!(id))]);
    let general = s.read(mc::ops::general).unwrap();
    let mine = general["thread"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["eventId"] == json!(id))
        .unwrap()
        .clone();
    assert_eq!(mine["delivery"], "unknown", "{mine}");
    // A ping closed as superseded is not the user's and never shows.
    s.write(|tx, now| {
        mc::channel::new_ping(tx, now)?;
        mc::channel::new_ping(tx, now)
    })
    .unwrap();
    assert_eq!(unknowns(&dir).len(), 1);
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// /state

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_carries_alerted_at_and_attention() {
    let hub = start().await;
    let (token, _) = hub.pair().await;
    let (a, _) = add_alert(&hub.dir, &do_body("a", None));
    let (b, _) = add_alert(&hub.dir, &now_body("b", Some(1)));
    let s = hub.get("/state", Some(&token)).await.json();
    let q = s["queue"].as_array().unwrap();
    assert_eq!(q[0]["id"], json!(b));
    assert!(q[0]["alertedAt"].is_string(), "{}", q[0]);
    assert_eq!(q[0]["attention"], Value::Null);
    assert!(q[0].as_object().unwrap().contains_key("attentionNote"));
    assert_eq!(q[1]["id"], json!(a));
    assert!(q[1]["alertedAt"].is_null(), "today never alerts: {}", q[1]);
}
