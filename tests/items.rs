//! `mc item add|update|close|block|show` and `mc queue rank`, through the built binary.

mod common;

use common::*;
use mc::Store;
use mc::model::{AddedBy, Kind, State, UrgencyLevel};
use serde_json::{Value, json};

/// Expects exit 2 naming `field`, and the store exactly as before.
fn assert_rejected(dir: &std::path::Path, args: &[&str], body: &str, field: &str) -> Value {
    let before = export(dir);
    let (code, out, _) = mc_in(dir, args, body);
    assert_eq!(code, 2, "{args:?} {body} -> {out}");
    assert_eq!(out["field"], field, "{args:?} {body} -> {out}");
    assert!(out["error"].is_string());
    assert_eq!(
        export(dir),
        before,
        "a rejected write changed the store: {body}"
    );
    out
}

// ---------------------------------------------------------------------------------------------
// add

#[test]
fn add_assigns_id_version_and_rank() {
    let (_tmp, dir) = fresh();
    let (code, out, _) = mc_in(
        &dir,
        &["item", "add"],
        &add_body("question", "FF-1 drop table?").to_string(),
    );
    assert_eq!(code, 0, "{out}");
    // Added at today: no alert (only `now` alerts); no page has reported activity (away).
    assert_eq!(
        out["alert"],
        json!({"raised": false, "items": [], "userAway": true})
    );
    let q = &out["item"];
    assert_eq!(q["id"], "Q-1");
    assert_eq!(q["version"], 1);
    assert_eq!(q["rank"], 1);
    assert_eq!(q.get("ranked"), None);
    assert_eq!(q["state"], "open");
    assert_eq!(q["addedBy"], "chief-of-staff");
    assert_eq!(
        q["verifiedAt"], "2026-12-02T09:00:00.000Z",
        "offset normalized to UTC"
    );
    assert_eq!(q["options"][1]["id"], "no");

    // Default: the top of its level (slice 7). One sequence across kinds.
    assert_eq!(add(&dir, &add_body("review", "FF-2 review")), "R-2");
    assert_eq!(queue_ids(&dir), ["R-2", "Q-1"]);
    // A position pushes the others down and bumps only their versions.
    let mut b = add_body("do", "FF-3 call the bank");
    b["position"] = json!(3);
    assert_eq!(add(&dir, &b), "D-3");
    assert_eq!(queue_ids(&dir), ["R-2", "Q-1", "D-3"]);
    assert_eq!(show(&dir, "D-3")["version"], 1);
    assert_eq!(show(&dir, "R-2")["version"], 1);
    assert_eq!(show(&dir, "Q-1")["version"], 2, "moved down once, by R-2");
    // Position in the middle.
    let mut b = add_body("do", "FF-4 middle");
    b["position"] = json!(2);
    add(&dir, &b);
    assert_eq!(queue_ids(&dir), ["R-2", "D-4", "Q-1", "D-3"]);
    assert_eq!(show(&dir, "Q-1")["version"], 3);
    assert_eq!(show(&dir, "R-2")["version"], 1);
    assert_sound(&dir);
}

/// Adds a `do` item at `level`, with `position` when given; returns its id.
fn add_at(dir: &std::path::Path, title: &str, level: &str, position: Option<i64>) -> String {
    let mut b = add_body("do", title);
    b["urgency"] = json!({ "level": level, "reason": "test" });
    if let Some(p) = position {
        b["position"] = json!(p);
    }
    add(dir, &b)
}

/// Two now, one today, three whenever and two eventually items, in that order:
/// D-1 D-2 | D-3 | D-4 D-5 D-6 | D-7 D-8.
fn by_level(dir: &std::path::Path) {
    let levels = [
        "now",
        "now",
        "today",
        "whenever",
        "whenever",
        "whenever",
        "eventually",
        "eventually",
    ];
    for (i, l) in levels.iter().enumerate() {
        add_at(dir, &format!("FF-{i} item"), l, Some(i as i64 + 1));
    }
    let want: Vec<String> = (1..=8).map(|n| format!("D-{n}")).collect();
    assert_eq!(queue_ids(dir), want);
}

#[test]
fn add_goes_to_the_top_of_its_level_and_a_position_stays_inside_it() {
    // Slice 7 acceptance: without a position, whenever is 4th, eventually 7th, now 1st.
    for (level, place) in [("whenever", 4), ("eventually", 7), ("now", 1), ("today", 3)] {
        let (_tmp, dir) = fresh();
        by_level(&dir);
        let id = add_at(&dir, "FF-9 new", level, None);
        let q = queue_ids(&dir);
        assert_eq!(q[place - 1], id, "{level}: {q:?}");
        assert_eq!(show(&dir, &id)["rank"], json!(place));
        assert_sound(&dir);
    }
    // A position above the level: the top of the level; below it: the bottom; inside: kept.
    for (level, position, place) in [
        ("whenever", 1, 4),
        ("whenever", 9, 7),
        ("whenever", 5, 5),
        ("now", 8, 3),
        ("eventually", 2, 7),
        ("eventually", 9, 9),
        ("today", 4, 4),
    ] {
        let (_tmp, dir) = fresh();
        by_level(&dir);
        let id = add_at(&dir, "FF-9 new", level, Some(position));
        let q = queue_ids(&dir);
        assert_eq!(q[place - 1], id, "{level} at {position}: {q:?}");
        assert_eq!(show(&dir, &id)["version"], 1, "{level} at {position}");
        assert_sound(&dir);
    }
    // A position past the end of the whole queue is still rejected.
    let (_tmp, dir) = fresh();
    by_level(&dir);
    let mut b = add_body("do", "FF-9 far");
    b["position"] = json!(10);
    assert_rejected(&dir, &["item", "add"], &b.to_string(), "position");
}

/// The user's own item (as the hub adds it), inserted directly at `level`.
fn user_item(dir: &std::path::Path, id: &str, rank: i64, at: &str, level: UrgencyLevel) {
    let mut s = Store::open(dir).unwrap();
    s.write(|tx, _| {
        let mut it = item(id, Kind::Do, State::Open, rank, at);
        it.added_by = AddedBy::User;
        it.urgency.level = level;
        it.insert(tx)?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn add_rejections() {
    let (_tmp, dir) = fresh();
    add(&dir, &add_body("do", "FF-1 existing"));
    let q = || add_body("question", "FF-9 q");
    let r = || add_body("review", "FF-9 r");
    let with = |mut v: Value, path: &[&str], x: Value| {
        let mut cur = &mut v;
        for p in &path[..path.len() - 1] {
            cur = match p.parse::<usize>() {
                Ok(i) => &mut cur[i],
                Err(_) => &mut cur[*p],
            };
        }
        cur[*path.last().unwrap()] = x;
        v
    };
    let without = |mut v: Value, key: &str| {
        v.as_object_mut().unwrap().remove(key);
        v
    };
    let long = |n: usize| json!("x".repeat(n));
    let cases: Vec<(Value, &str)> = vec![
        // Shape and unknown fields.
        (json!([]), "(body)"),
        (without(q(), "kind"), "kind"),
        (with(q(), &["kind"], json!("task")), "kind"),
        (with(q(), &["colour"], json!("red")), "(body)"),
        (with(q(), &["urgency", "extra"], json!(1)), "urgency"),
        (
            with(
                q(),
                &["links"],
                json!([{"label": "x", "url": "https://github.com", "extra": 1}]),
            ),
            "links[0]",
        ),
        (
            with(
                q(),
                &["options"],
                json!([{"id": "a", "label": "A", "x": 1}]),
            ),
            "options[0]",
        ),
        (with(q(), &["source", "repo"], json!("app")), "source"),
        // Not content.
        (with(q(), &["state"], json!("done")), "state"),
        (with(q(), &["id"], json!("Q-7")), "id"),
        (with(q(), &["rank"], json!(1)), "rank"),
        (with(q(), &["version"], json!(3)), "version"),
        (with(q(), &["addedBy"], json!("user")), "addedBy"),
        (with(q(), &["decision"], json!({"text": "y"})), "decision"),
        (with(q(), &["blocks"], json!("D-99")), "blocks"),
        // Required per kind.
        (without(q(), "title"), "title"),
        (without(q(), "why"), "why"),
        (without(q(), "urgency"), "urgency"),
        (
            with(q(), &["urgency"], json!({"reason": "x"})),
            "urgency.level",
        ),
        (
            with(q(), &["urgency", "level"], json!("asap")),
            "urgency.level",
        ),
        (without(q(), "ask"), "ask"),
        (with(q(), &["title"], json!("   ")), "title"),
        // Questions only.
        (with(r(), &["ask"], json!("why?")), "ask"),
        (
            with(r(), &["options"], json!([{"id": "a", "label": "A"}])),
            "options",
        ),
        (
            with(r(), &["recommendation"], json!("yes")),
            "recommendation",
        ),
        (with(r(), &["unlocks"], json!("x")), "unlocks"),
        // Types.
        (with(q(), &["title"], json!(5)), "title"),
        (with(q(), &["links"], json!("https://github.com")), "links"),
        (with(q(), &["deadline"], json!("tomorrow")), "deadline"),
        (with(q(), &["position"], json!("first")), "position"),
        // One line and lengths.
        (with(q(), &["title"], json!("two\nlines")), "title"),
        (with(q(), &["why"], json!("two\rlines")), "why"),
        (with(q(), &["title"], long(201)), "title"),
        (with(q(), &["why"], long(301)), "why"),
        (
            with(q(), &["urgency", "reason"], long(201)),
            "urgency.reason",
        ),
        (with(q(), &["ask"], long(301)), "ask"),
        (with(q(), &["recommendation"], long(301)), "recommendation"),
        (with(q(), &["unlocks"], long(301)), "unlocks"),
        (with(q(), &["source", "ticket"], long(101)), "source.ticket"),
        (
            with(q(), &["source", "session"], json!("a\nb")),
            "source.session",
        ),
        // Options.
        (
            with(
                q(),
                &["options"],
                json!([
            {"id": "a", "label": "A"}, {"id": "b", "label": "B"}, {"id": "c", "label": "C"},
            {"id": "d", "label": "D"}, {"id": "e", "label": "E"}]),
            ),
            "options",
        ),
        (
            with(
                q(),
                &["options"],
                json!([{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]),
            ),
            "options[1].id",
        ),
        (
            with(q(), &["options"], json!([{"id": "Yes", "label": "A"}])),
            "options[0].id",
        ),
        (
            with(q(), &["options"], json!([{"id": "", "label": "A"}])),
            "options[0].id",
        ),
        (
            with(
                q(),
                &["options"],
                json!([{"id": "x".repeat(33), "label": "A"}]),
            ),
            "options[0].id",
        ),
        (
            with(
                q(),
                &["options"],
                json!([{"id": "a", "label": "x".repeat(81)}]),
            ),
            "options[0].label",
        ),
        (
            with(q(), &["options"], json!([{"id": "a", "label": "a\nb"}])),
            "options[0].label",
        ),
        // Links.
        (
            with(
                q(),
                &["links"],
                json!(vec![json!({"label": "x", "url": "https://github.com"}); 11]),
            ),
            "links",
        ),
        (
            with(q(), &["links", "0", "label"], json!("")),
            "links[0].label",
        ),
        (
            with(q(), &["links", "0", "label"], long(81)),
            "links[0].label",
        ),
        (
            with(q(), &["links", "0", "url"], json!("http://github.com/x")),
            "links[0].url",
        ),
        (
            with(
                q(),
                &["links", "0", "url"],
                json!(format!("https://github.com/{}", "x".repeat(2000))),
            ),
            "links[0].url",
        ),
        // Position.
        (with(q(), &["position"], json!(0)), "position"),
        (with(q(), &["position"], json!(3)), "position"),
    ];
    for (body, field) in cases {
        assert_rejected(&dir, &["item", "add"], &body.to_string(), field);
    }
    // Not JSON / empty.
    assert_rejected(&dir, &["item", "add"], "{not json", "(body)");
    assert_rejected(&dir, &["item", "add"], "", "(body)");
}

#[test]
fn add_accepts_limits_exactly() {
    let (_tmp, dir) = fresh();
    let mut b = add_body("question", &"t".repeat(200));
    b["why"] = json!("w".repeat(300));
    b["options"] = json!([
        {"id": "a", "label": "x".repeat(80)}, {"id": "b-2", "label": "B"},
        {"id": "c", "label": "C"}, {"id": "x".repeat(32), "label": "D"}]);
    b["links"] = json!(vec![json!({"label": "doc", "url": "/docs/plan.md"}); 10]);
    b["deadline"] = json!("2026-12-05T17:00:00-08:00");
    let id = add(&dir, &b);
    assert_eq!(show(&dir, &id)["deadline"], "2026-12-06T01:00:00.000Z");
    // An empty options list is stored as none.
    let mut b = add_body("question", "no options");
    b["options"] = json!([]);
    let id = add(&dir, &b);
    assert!(show(&dir, &id).get("options").is_none());
    assert_sound(&dir);
}

// ---------------------------------------------------------------------------------------------
// queue rank

#[test]
fn rank_orders_inside_each_level_skips_closed_and_keeps_the_rest() {
    let (_tmp, dir) = fresh();
    for (i, t) in ["a", "b", "c"].iter().enumerate() {
        add_at(&dir, t, "today", Some(i as i64 + 1)); // D-1, D-2, D-3
    }
    let w = UrgencyLevel::Whenever;
    user_item(&dir, "D-60", 4, "2026-12-01T09:00:00Z", w);
    user_item(&dir, "D-61", 5, "2026-12-02T09:00:00Z", w);
    assert_eq!(queue_ids(&dir), ["D-1", "D-2", "D-3", "D-60", "D-61"]);
    let (code, out, _) = mc_in(
        &dir,
        &["item", "close", "D-2"],
        r#"{"state":"done","receipt":"paid"}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(queue_ids(&dir), ["D-1", "D-3", "D-60", "D-61"]);
    assert_eq!(
        show(&dir, "D-60")["rank"],
        3,
        "ranks re-densified after close"
    );

    let v_before = |id: &str| show(&dir, id)["version"].as_i64().unwrap();
    let (d1, d3, d60, d61) = (
        v_before("D-1"),
        v_before("D-3"),
        v_before("D-60"),
        v_before("D-61"),
    );

    // D-2 closed since the agent read the queue: skipped. A whenever item listed before a today
    // one stays below it: the list orders inside each level.
    let (code, out, _) = mc_in(&dir, &["queue", "rank"], r#"{"ids":["D-61","D-3","D-2"]}"#);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["skipped"], json!(["D-2"]));
    assert_eq!(
        out["alert"],
        json!({"raised": false, "items": [], "userAway": true})
    );
    assert_eq!(out["queue"], json!(["D-3", "D-1", "D-61", "D-60"]));
    assert_eq!(queue_ids(&dir), ["D-3", "D-1", "D-61", "D-60"]);
    // Version moves only where the rank changed.
    assert_eq!(v_before("D-1"), d1 + 1);
    assert_eq!(v_before("D-3"), d3 + 1);
    assert_eq!(v_before("D-61"), d61 + 1);
    assert_eq!(v_before("D-60"), d60 + 1);
    // The closed item is untouched.
    assert_eq!(show(&dir, "D-2")["state"], "done");

    // Ranking only the whenever items reorders that group and leaves the others as they were.
    let today = (v_before("D-3"), v_before("D-1"));
    let (code, out, _) = mc_in(&dir, &["queue", "rank"], r#"{"ids":["D-60"]}"#);
    assert_eq!(code, 0, "{out}");
    assert_eq!(queue_ids(&dir), ["D-3", "D-1", "D-60", "D-61"]);
    assert_eq!((v_before("D-3"), v_before("D-1")), today);

    // Ranking the same order again changes nothing.
    let before = export(&dir);
    let (code, _, _) = mc_in(
        &dir,
        &["queue", "rank"],
        r#"{"ids":["D-3","D-1","D-60","D-61"]}"#,
    );
    assert_eq!(code, 0);
    assert_eq!(export(&dir), before);
    assert_sound(&dir);
}

#[test]
fn rank_keeps_a_now_item_first_whatever_the_list_says() {
    let (_tmp, dir) = fresh();
    let red = add_at(&dir, "red", "now", None);
    let w1 = add_at(&dir, "w1", "whenever", None);
    let w2 = add_at(&dir, "w2", "whenever", Some(3));
    let (code, out, _) = mc_in(
        &dir,
        &["queue", "rank"],
        &json!({ "ids": [w2, w1, red] }).to_string(),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(queue_ids(&dir), [red, w2, w1]);
    assert_sound(&dir);
}

#[test]
fn rank_rejections() {
    let (_tmp, dir) = fresh();
    add(&dir, &add_body("do", "a"));
    add(&dir, &add_body("do", "b"));
    assert_rejected(
        &dir,
        &["queue", "rank"],
        r#"{"ids":["D-1","D-99"]}"#,
        "ids[1]",
    );
    assert_rejected(
        &dir,
        &["queue", "rank"],
        r#"{"ids":["D-1","D-1"]}"#,
        "ids[1]",
    );
    assert_rejected(
        &dir,
        &["queue", "rank"],
        r#"{"ids":["D-1","bogus"]}"#,
        "ids[1]",
    );
    assert_rejected(&dir, &["queue", "rank"], r#"{"ids":"D-1"}"#, "ids");
    assert_rejected(&dir, &["queue", "rank"], r#"{}"#, "ids");
    assert_rejected(
        &dir,
        &["queue", "rank"],
        r#"{"ids":[],"order":1}"#,
        "(body)",
    );
}

// ---------------------------------------------------------------------------------------------
// update

#[test]
fn update_changes_content_and_bumps_version() {
    let (_tmp, dir) = fresh();
    let id = add(&dir, &add_body("question", "FF-1 drop?"));
    let body = json!({
        "title": "FF-1 drop the old table?",
        "verifiedAt": "2026-12-02T12:30:00-05:00",
        "recommendation": null,
        "links": null,
        "urgency": {"level": "now"},
        "source": {"ticket": "FF-2"},
    });
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &id, "--version", "1"],
        &body.to_string(),
    );
    assert_eq!(code, 0, "{out}");
    let it = &out["item"];
    assert_eq!(it["version"], 2);
    assert_eq!(it["title"], "FF-1 drop the old table?");
    assert_eq!(it["verifiedAt"], "2026-12-02T17:30:00.000Z");
    assert!(it.get("recommendation").is_none());
    assert_eq!(it["links"], json!([]));
    assert_eq!(it["urgency"], json!({"level": "now"}));
    assert_eq!(it["source"], json!({"ticket": "FF-2"}));
    // Untouched fields stay.
    assert_eq!(it["ask"], "Drop the old table today?");
    assert_eq!(it["rank"], 1);
    assert_eq!(show(&dir, &id), *it);
    assert_sound(&dir);
}

#[test]
fn update_version_conflict_is_exit_3_with_current_item() {
    let (_tmp, dir) = fresh();
    let id = add(&dir, &add_body("review", "FF-1 review"));
    let before = export(&dir);
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &id, "--version", "7"],
        r#"{"title":"x"}"#,
    );
    assert_eq!(code, 3, "{out}");
    assert_eq!(out["current"]["id"], id.as_str());
    assert_eq!(out["current"]["version"], 1);
    assert_eq!(out["current"]["title"], "FF-1 review");
    assert_eq!(export(&dir), before);
}

#[test]
fn update_rejections() {
    let (_tmp, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-1 q"));
    // Below Q-1, so both stay at version 1.
    let mut rb = add_body("review", "FF-2 r");
    rb["position"] = json!(2);
    let r = add(&dir, &rb);
    let up = |id: &str| {
        vec![
            "item".to_string(),
            "update".into(),
            id.to_string(),
            "--version".into(),
            "1".into(),
        ]
    };
    let run = |id: &str, body: &str, field: &str| {
        let args = up(id);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_rejected(&dir, &args, body, field);
    };
    for field in [
        "state",
        "rank",
        "id",
        "version",
        "addedBy",
        "decision",
        "kind",
        "createdAt",
        "closedAt",
        "deferUntil",
        "receipt",
        "waitingSince",
        "position",
    ] {
        let out = {
            let args = up(&q);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            assert_rejected(&dir, &args, &json!({ field: "x" }).to_string(), field)
        };
        assert!(
            out["error"].as_str().unwrap().contains("cannot be changed"),
            "{out}"
        );
    }
    run(&q, r#"{"title":null}"#, "title");
    run(&q, r#"{"why":null}"#, "why");
    run(&q, r#"{"urgency":null}"#, "urgency");
    run(&q, r#"{"ask":null}"#, "ask");
    run(&q, r#"{"title":"a\nb"}"#, "title");
    run(
        &q,
        r#"{"options":[{"id":"a","label":"A"},{"id":"a","label":"B"}]}"#,
        "options[1].id",
    );
    run(
        &q,
        r#"{"links":[{"label":"x","url":"https://github.com.evil.com/"}]}"#,
        "links[0].url",
    );
    run(&q, r#"{"blocks":"R-2"}"#, "blocks");
    run(&q, r#"{"colour":"red"}"#, "(body)");
    run(&q, r#"{}"#, "(body)");
    run(&r, r#"{"ask":"why?"}"#, "ask");
    run(&r, r#"{"options":[]}"#, "options");
    run("Q-99", r#"{"title":"x"}"#, "id");
    run("nonsense", r#"{"title":"x"}"#, "id");
}

#[test]
fn update_blocks_null_clears_it() {
    let (_tmp, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-1 q"));
    let d = add(&dir, &add_body("do", "FF-2 d"));
    assert_eq!(mc(&dir, &["item", "block", &q, "--by", &d]).0, 0);
    assert_eq!(show(&dir, &d)["blocks"], q.as_str());
    let (code, out, _) = mc_in(
        &dir,
        &["item", "update", &d, "--version", "2"],
        r#"{"blocks":null}"#,
    );
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("blocks").is_none());
}

// ---------------------------------------------------------------------------------------------
// close

fn close(dir: &std::path::Path, id: &str, body: Value) -> (i32, Value) {
    let (code, out, _) = mc_in(dir, &["item", "close", id], &body.to_string());
    (code, out)
}

#[test]
fn close_done_and_reopen_at_old_rank() {
    let (_tmp, dir) = fresh();
    for (i, t) in ["a", "b", "c", "d"].iter().enumerate() {
        add_at(&dir, t, "today", Some(i as i64 + 1));
    }
    let (code, out) = close(
        &dir,
        "D-2",
        json!({"state": "done", "receipt": "merged as #812"}),
    );
    assert_eq!(code, 0, "{out}");
    let it = &out["item"];
    assert_eq!(it["state"], "done");
    assert_eq!(it["receipt"], "merged as #812");
    assert!(it["closedAt"].is_string());
    assert_eq!(queue_ids(&dir), ["D-1", "D-3", "D-4"]);
    assert_eq!(show(&dir, "D-4")["rank"], 3);
    assert_sound(&dir);

    let (code, out) = close(
        &dir,
        "D-2",
        json!({"state": "open", "reason": "PR was reverted"}),
    );
    assert_eq!(code, 0, "{out}");
    let it = &out["item"];
    assert_eq!(it["state"], "open");
    // The reason goes into the thread as the agent's line; the note is the agent's working note
    // and is not touched.
    assert!(it.get("note").is_none());
    let thread = mc_show_thread(&dir, "D-2");
    assert_eq!(thread.last().unwrap()["text"], "Reopened: PR was reverted");
    assert_eq!(thread.last().unwrap()["from"], "chief-of-staff");
    assert!(it.get("closedAt").is_none());
    assert!(it.get("receipt").is_none());
    assert_eq!(it["rank"], 2);
    assert_eq!(queue_ids(&dir), ["D-1", "D-2", "D-3", "D-4"]);
    assert_sound(&dir);

    // A later close keeps the thread as it was.
    let (code, out) = close(
        &dir,
        "D-2",
        json!({"state": "withdrawn", "receipt": "no longer needed"}),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("note").is_none());
    assert_sound(&dir);
}

#[test]
fn reopen_of_a_low_item_when_the_queue_shrank() {
    let (_tmp, dir) = fresh();
    for (i, t) in ["a", "b", "c"].iter().enumerate() {
        add_at(&dir, t, "today", Some(i as i64 + 1));
    }
    assert_eq!(
        close(&dir, "D-3", json!({"state": "done", "receipt": "r"})).0,
        0
    );
    assert_eq!(
        close(&dir, "D-1", json!({"state": "done", "receipt": "r"})).0,
        0
    );
    // D-3's old rank (3) is past the end now: it goes last in its level.
    assert_eq!(
        close(&dir, "D-3", json!({"state": "open", "reason": "not done"})).0,
        0
    );
    assert_eq!(queue_ids(&dir), ["D-2", "D-3"]);
    assert_sound(&dir);
}

/// Puts a question in `state` directly, as the hub or earlier commands would leave it.
fn question_in(dir: &std::path::Path, id: &str, state: State) {
    let mut s = Store::open(dir).unwrap();
    s.write(|tx, _| {
        let open = mc::store::queue(tx)?.len() as i64;
        item(id, Kind::Question, state, open + 1, "2026-12-02T09:00:00Z").insert(tx)?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn close_follows_appendix_a_for_the_agent() {
    // Appendix A, the rows the agent may take with mc item close.
    let allowed = |from: State, to: &str| match to {
        "done" => matches!(
            from,
            State::Open | State::Doing | State::Deferred | State::Decided | State::Waiting
        ),
        "withdrawn" => matches!(
            from,
            State::Open | State::Doing | State::Deferred | State::Decided | State::Waiting
        ),
        "open" => matches!(
            from,
            State::Deferred | State::Done | State::Dropped | State::Withdrawn | State::Decided
        ),
        _ => unreachable!(),
    };
    for &from in State::ALL {
        for to in ["done", "withdrawn", "open"] {
            let (_tmp, dir) = fresh();
            question_in(&dir, "Q-1", from);
            let body = if to == "open" {
                json!({"state": "open", "reason": "it came back"})
            } else {
                json!({"state": to, "receipt": "handled"})
            };
            if allowed(from, to) {
                let (code, out) = close(&dir, "Q-1", body);
                assert_eq!(code, 0, "{from} -> {to}: {out}");
                assert_eq!(out["item"]["state"], to);
                assert_sound(&dir);
            } else {
                let out =
                    assert_rejected(&dir, &["item", "close", "Q-1"], &body.to_string(), "state");
                // A waiting item goes back to the queue with mc item promote.
                let want = if from == State::Waiting {
                    "mc item promote".to_string()
                } else {
                    format!("from {from} to {to}")
                };
                assert!(out["error"].as_str().unwrap().contains(&want), "{out}");
            }
        }
    }
}

#[test]
fn decision_kept_on_withdrawn_cleared_on_reopen() {
    let (_tmp, dir) = fresh();
    question_in(&dir, "Q-1", State::Decided);
    question_in(&dir, "Q-2", State::Decided);
    let (code, out) = close(
        &dir,
        "Q-1",
        json!({"state": "withdrawn", "receipt": "overtaken"}),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["decision"]["text"], "Delete it today.");
    let (code, out) = close(&dir, "Q-1", json!({"state": "open", "reason": "back"}));
    assert_eq!(code, 0, "{out}");
    assert!(out["item"].get("decision").is_none());
    let (code, out) = close(
        &dir,
        "Q-2",
        json!({"state": "done", "receipt": "dropped the table"}),
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["decision"]["via"], "option");
    assert_sound(&dir);
}

#[test]
fn close_rejections() {
    let (_tmp, dir) = fresh();
    add(&dir, &add_body("do", "a"));
    let c = |body: &str, field: &str| {
        assert_rejected(&dir, &["item", "close", "D-1"], body, field);
    };
    c(r#"{"state":"done"}"#, "receipt");
    c(r#"{"state":"done","receipt":"  "}"#, "receipt");
    c(r#"{"state":"done","receipt":"a\nb"}"#, "receipt");
    c(
        &json!({"state": "done", "receipt": "x".repeat(301)}).to_string(),
        "receipt",
    );
    c(r#"{"state":"done","receipt":"r","reason":"x"}"#, "reason");
    c(r#"{"state":"open"}"#, "reason");
    c(r#"{"state":"open","reason":"x","receipt":"r"}"#, "receipt");
    c(r#"{"state":"dropped","receipt":"r"}"#, "state");
    c(r#"{"state":"decided","receipt":"r"}"#, "state");
    c(r#"{"state":"finished","receipt":"r"}"#, "state");
    c(r#"{"receipt":"r"}"#, "state");
    c(r#"{"state":"done","receipt":"r","extra":1}"#, "(body)");
    assert_rejected(
        &dir,
        &["item", "close", "D-9"],
        r#"{"state":"done","receipt":"r"}"#,
        "id",
    );
}

// ---------------------------------------------------------------------------------------------
// block and show

#[test]
fn block_marks_the_blocker() {
    let (_tmp, dir) = fresh();
    let q = add(&dir, &add_body("question", "FF-1 q"));
    let d = add(&dir, &add_body("do", "FF-2 terminal OK"));
    let (code, out) = mc(&dir, &["item", "block", &q, "--by", &d]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["id"], d.as_str());
    assert_eq!(out["item"]["blocks"], q.as_str());
    assert_eq!(out["item"]["version"], 2);
    let (_, snap) = mc(&dir, &["snapshot"]);
    // D-2 went to the top of today, above Q-1.
    assert_eq!(snap["queue"][1]["id"], q.as_str());
    assert_eq!(snap["queue"][1]["blockedBy"], json!([d]));
    assert_sound(&dir);
}

#[test]
fn block_rejections() {
    let (_tmp, dir) = fresh();
    add(&dir, &add_body("do", "a"));
    add(&dir, &add_body("do", "b"));
    add(&dir, &add_body("do", "c"));
    assert_eq!(
        close(&dir, "D-3", json!({"state": "done", "receipt": "r"})).0,
        0
    );
    assert_rejected(&dir, &["item", "block", "D-1", "--by", "D-1"], "", "by");
    assert_rejected(&dir, &["item", "block", "D-9", "--by", "D-1"], "", "id");
    assert_rejected(&dir, &["item", "block", "D-1", "--by", "D-9"], "", "by");
    assert_rejected(&dir, &["item", "block", "D-1", "--by", "D-3"], "", "by");
    assert_rejected(&dir, &["item", "block", "D-1", "--by", "x"], "", "by");
}

#[test]
fn show_prints_item_thread_and_open_events() {
    let (_tmp, dir) = populated();
    let (code, out) = mc(&dir, &["item", "show", "Q-1"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["item"]["id"], "Q-1");
    let thread: Vec<&str> = out["thread"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(thread, ["m1", "m4", "m2"]);
    // A short thread is whole: nothing left out, and no note.
    assert_eq!(out["earlier"], 0);
    assert!(out.get("more").is_none(), "{out}");
    let events: Vec<&str> = out["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(events, ["e1"]);
    // R-7's only event is closed.
    let (_, out) = mc(&dir, &["item", "show", "R-7"]);
    assert_eq!(out["events"], json!([]));
    let (code, out) = mc(&dir, &["item", "show", "Q-99"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(out["error"], "no item Q-99");
}

#[test]
fn write_commands_need_a_store() {
    let (_tmp, dir) = tmp_state();
    let (code, out, _) = mc_in(&dir, &["item", "add"], &add_body("do", "a").to_string());
    assert_eq!(code, 1, "{out}");
    assert!(!dir.exists());
    let (code, _, _) = mc_in(&dir, &["queue", "rank"], r#"{"ids":[]}"#);
    assert_eq!(code, 1);
    assert!(!dir.exists());
}
