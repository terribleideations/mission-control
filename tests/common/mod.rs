//! Shared fixtures. Every test uses its own TempDir as the state folder; nothing touches the
//! live path.
#![allow(dead_code)]

pub mod hub;

use std::path::{Path, PathBuf};
use std::process::Command;

use mc::Store;
use mc::clock::Timestamp;
use mc::model::*;
use mc::schema::keys;
use mc::store;
use serde_json::{Value, json};
use tempfile::TempDir;

/// A TempDir and a state folder inside it that does not exist yet.
pub fn tmp_state() -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path().join("state");
    (tmp, state)
}

pub fn ts(s: &str) -> Timestamp {
    Timestamp::parse_input(s).expect("valid time")
}

/// The environment `mc` runs with in a test: no settings file, the store at `dir`, the dates in
/// UTC, and `extra`.
pub fn run_env(dir: &Path, extra: &[(&str, &str)]) -> mc::cli::Env {
    let mut vars = vec![
        ("MC_CONFIG".to_string(), "none".to_string()),
        ("MC_STATE_DIR".to_string(), dir.display().to_string()),
    ];
    vars.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    mc::cli::Env::new(
        vars,
        std::env::current_dir().expect("cwd"),
        mc::clock::Zone::Fixed(time::UtcOffset::UTC),
    )
}

/// Runs `mc` in this process ([`mc::cli::run`]) with `env` and `stdin`. Returns the exit code,
/// stdout as JSON, and stdout and stderr as text.
pub fn mc_run(env: &mc::cli::Env, args: &[&str], stdin: &str) -> (i32, Value, String) {
    let argv = std::iter::once("mc")
        .chain(args.iter().copied())
        .map(String::from);
    let out = mc::cli::run(argv, env, stdin.as_bytes());
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let json = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!("mc {args:?} printed non-JSON ({e}): {stdout:?} stderr {stderr:?}")
    });
    (out.code, json, format!("{stdout}\n{stderr}"))
}

/// Runs `mc` (in this process) with `MC_STATE_DIR` set. Returns exit code and stdout JSON.
pub fn mc(dir: &Path, args: &[&str]) -> (i32, Value) {
    let (code, json, _) = mc_run(&run_env(dir, &[]), args, "");
    (code, json)
}

/// Runs the built `mc` binary with `MC_STATE_DIR` set, for what only a separate process
/// shows. Returns exit code and stdout JSON.
pub fn mc_bin(dir: &Path, args: &[&str]) -> (i32, Value) {
    let (code, json, _) = mc_bin_in(dir, args, "");
    (code, json)
}

/// A valid item with every field a sane value for its kind and state.
pub fn item(id: &str, kind: Kind, state: State, rank: i64, at: &str) -> Item {
    let t = ts(at);
    let question = kind == Kind::Question;
    Item {
        id: id.into(),
        kind,
        title: format!("FF-1 {id} title"),
        why: "unblocks the release".into(),
        urgency: Urgency {
            level: UrgencyLevel::Today,
            reason: Some("review requested".into()),
            set_by: None,
        },
        links: vec![Link {
            label: "PR".into(),
            url: "https://github.com/acme/app/pull/1".into(),
        }],
        deadline: None,
        source: Source {
            session: Some("worker-1".into()),
            ticket: Some("FF-1".into()),
        },
        verified_at: Some(t),
        added_by: AddedBy::Agent,
        version: 1,
        blocks: None,
        created_at: t,
        updated_at: t,
        state,
        defer_until: (state == State::Deferred).then(|| ts("2099-01-01T00:00:00Z")),
        receipt: matches!(state, State::Done | State::Withdrawn).then(|| "merged".to_string()),
        ask: question.then(|| "Delete the old table?".to_string()),
        recommendation: question.then(|| "Yes: nothing reads it".to_string()),
        options: question.then(|| {
            vec![
                QuickOption {
                    id: "yes".into(),
                    label: "Delete it".into(),
                },
                QuickOption {
                    id: "no".into(),
                    label: "Keep it".into(),
                },
            ]
        }),
        unlocks: question.then(|| "the migration".to_string()),
        decision: (question && matches!(state, State::Decided | State::Done)).then(|| Decision {
            text: "Delete it today.".into(),
            at: t,
            via: DecisionVia::Option,
        }),
        rank,
        closed_at: state.is_closed().then_some(t),
        note: None,
        alerted_at: None,
        terminal: None,
        state_event: None,
        settled_at: None,
        waiting_on: (state == State::Waiting).then(|| "the author".to_string()),
        check_at: None,
        waiting_since: (state == State::Waiting).then_some(t),
        content_rev: 1,
    }
}

pub fn event(
    id: &str,
    t: EventType,
    item_id: Option<&str>,
    status: EventStatus,
    at: &str,
) -> Event {
    let at = ts(at);
    let payload = match t {
        EventType::Message => json!({"text": "what about staging?"}),
        EventType::Decide => json!({"text": "Delete it today."}),
        EventType::Later => json!({"until": "2026-12-03T09:00:00.000Z"}),
        EventType::Add => json!({"title": "Call the bank", "note": "before 5"}),
        _ => json!({}),
    };
    let started = matches!(status, EventStatus::Started | EventStatus::Closed);
    Event {
        id: id.into(),
        at,
        device: (t != EventType::Ping).then_some(Device::Mac),
        event_type: t,
        item_id: item_id.map(String::from),
        payload,
        status,
        outcome: (status == EventStatus::Closed).then(|| Outcome {
            kind: OutcomeKind::Applied,
            note: Some("done".into()),
            at,
        }),
        send_count: if status == EventStatus::New { 0 } else { 1 },
        last_sent_at: (status != EventStatus::New).then_some(at),
        stuck: false,
        started_at: started.then_some(at),
        closed_at: (status == EventStatus::Closed).then_some(at),
    }
}

pub const TOKEN_HASH: &str = "4f1c0ffee5ecret0hash0value0do0not0export";

/// Fills a store with one of most things:
///
/// queue (not closed): Q-1 rank 1, R-2 rank 2 (doing), D-3 rank 3 (deferred to 2099),
///   D-4 the user's created 08:00 (rank 4), D-5 created 10:00 (rank 5, blocks Q-1); all today;
/// closed: Q-6 decided, R-7 done.
/// events (by time): e2 08:30 delivered, e3 08:45 started, e1 09:00 new, e6 09:10 ping,
///   e7 09:20 add, e4 09:30 stuck, e5 07:00 closed, e8 09:04 closed by the agent's reply m2.
///   Messages: m1 (e1), m4 (e8), m5 (e3) are the user's; m2 answers e8; m3 is general.
pub fn populate(store: &mut Store) {
    store
        .write_at(ts("2026-12-02T12:00:00Z"), |tx, _| {
            item(
                "Q-1",
                Kind::Question,
                State::Open,
                1,
                "2026-12-02T09:00:00Z",
            )
            .insert(tx)?;
            item("R-2", Kind::Review, State::Doing, 2, "2026-12-02T09:01:00Z").insert(tx)?;
            item("D-3", Kind::Do, State::Deferred, 3, "2026-12-02T09:02:00Z").insert(tx)?;
            let mut d4 = item("D-4", Kind::Do, State::Open, 4, "2026-12-02T08:00:00Z");
            d4.added_by = AddedBy::User;
            d4.insert(tx)?;
            let mut d5 = item("D-5", Kind::Do, State::Open, 5, "2026-12-02T10:00:00Z");
            d5.blocks = Some("Q-1".into());
            d5.insert(tx)?;
            item(
                "Q-6",
                Kind::Question,
                State::Decided,
                6,
                "2026-12-01T09:00:00Z",
            )
            .insert(tx)?;
            item("R-7", Kind::Review, State::Done, 7, "2026-12-01T10:00:00Z").insert(tx)?;

            use EventStatus as S;
            use EventType as T;
            event(
                "e1",
                T::Message,
                Some("Q-1"),
                S::New,
                "2026-12-02T09:00:00Z",
            )
            .insert(tx)?;
            event(
                "e2",
                T::Start,
                Some("R-2"),
                S::Delivered,
                "2026-12-02T08:30:00Z",
            )
            .insert(tx)?;
            event(
                "e3",
                T::Decide,
                Some("Q-6"),
                S::Started,
                "2026-12-02T08:45:00Z",
            )
            .insert(tx)?;
            let mut e4 = event(
                "e4",
                T::Later,
                Some("D-3"),
                S::Delivered,
                "2026-12-02T09:30:00Z",
            );
            e4.stuck = true;
            e4.send_count = 3;
            e4.insert(tx)?;
            event(
                "e5",
                T::Done,
                Some("R-7"),
                S::Closed,
                "2026-12-02T07:00:00Z",
            )
            .insert(tx)?;
            event("e6", T::Ping, None, S::Delivered, "2026-12-02T09:10:00Z").insert(tx)?;
            event("e7", T::Add, Some("D-4"), S::New, "2026-12-02T09:20:00Z").insert(tx)?;
            // Answered by m2 below, which closes it.
            event(
                "e8",
                T::Message,
                Some("Q-1"),
                S::Delivered,
                "2026-12-02T09:04:00Z",
            )
            .insert(tx)?;

            let msg =
                |id: &str, from, item: Option<&str>, answers: Option<&str>, at: &str| Message {
                    id: id.into(),
                    at: ts(at),
                    from,
                    item_id: item.map(String::from),
                    text: format!("text of {id}"),
                    answers: answers.map(String::from),
                    relayed_from: None,
                    event_id: None,
                    images: Vec::new(),
                };
            msg(
                "m2",
                MessageFrom::Agent,
                Some("Q-1"),
                Some("e8"),
                "2026-12-02T09:05:00Z",
            )
            .insert(tx)?;
            // The user's messages record the message and decide events they came from.
            let user = |id: &str, item: &str, event: &str, at: &str| {
                let mut m = msg(id, MessageFrom::User, Some(item), None, at);
                m.event_id = Some(event.into());
                m
            };
            user("m1", "Q-1", "e1", "2026-12-02T09:00:00Z").insert(tx)?;
            user("m4", "Q-1", "e8", "2026-12-02T09:04:00Z").insert(tx)?;
            user("m5", "Q-6", "e3", "2026-12-02T08:45:00Z").insert(tx)?;
            let mut m3 = msg("m3", MessageFrom::Agent, None, None, "2026-12-02T09:06:00Z");
            m3.relayed_from = Some("worker-1".into());
            m3.insert(tx)?;

            Session {
                id: "s1".into(),
                client: ClientKind::Mac,
                label: Some("Mac browser".into()),
                created_at: ts("2026-12-02T08:00:00Z"),
                last_seen_at: Some(ts("2026-12-02T09:00:00Z")),
                revoked_at: None,
            }
            .insert(tx, TOKEN_HASH)?;
            Session {
                id: "s2".into(),
                client: ClientKind::Phone,
                label: None,
                created_at: ts("2026-12-02T08:00:00Z"),
                last_seen_at: None,
                revoked_at: None,
            }
            .insert(tx, "another-hash")?;

            store::set_setting(tx, keys::ITEM_SEQ, &json!(7))?;
            store::set_setting(
                tx,
                keys::LAST_PAGE_ACTIVITY,
                &json!("2026-12-02T08:30:00.000Z"),
            )?;
            store::set_setting(
                tx,
                keys::CHANNEL_STATE,
                &json!({"adapter": true, "pingId": null, "since": "2026-12-02T08:00:00.000Z"}),
            )?;
            Ok(())
        })
        .expect("populate");
}

/// A fresh, populated store in its own TempDir.
pub fn populated() -> (TempDir, PathBuf) {
    let (tmp, dir) = tmp_state();
    let mut store = Store::init(&dir).expect("init");
    populate(&mut store);
    (tmp, dir)
}

/// Runs `mc` (in this process) with `stdin`. Returns exit code, stdout JSON, and raw stdout +
/// stderr text.
pub fn mc_in(dir: &Path, args: &[&str], stdin: &str) -> (i32, Value, String) {
    mc_run(&run_env(dir, &[]), args, stdin)
}

/// [`mc_in`] through the built binary.
pub fn mc_bin_in(dir: &Path, args: &[&str], stdin: &str) -> (i32, Value, String) {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_mc"))
        .env("MC_CONFIG", "none")
        .args(args)
        .env("MC_STATE_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run mc");
    // mc may refuse and exit before it reads its input (a damaged store, say): a closed pipe
    // is then expected, and the exit code and output say what happened.
    match child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        r => r.unwrap(),
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let json = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!("mc {args:?} printed non-JSON ({e}): {stdout:?} stderr {stderr:?}")
    });
    (
        out.status.code().expect("exit code"),
        json,
        format!("{stdout}\n{stderr}"),
    )
}

/// A fresh, empty store in its own TempDir.
pub fn fresh() -> (TempDir, PathBuf) {
    let (tmp, dir) = tmp_state();
    Store::init(&dir).expect("init");
    (tmp, dir)
}

/// `mc export`, for asserting a rejected write changed nothing.
pub fn export(dir: &Path) -> Value {
    let (code, out) = mc(dir, &["export"]);
    assert_eq!(code, 0, "{out}");
    out
}

/// Everything a user action could change, from `mc export`: items, events, messages and
/// settings. Not the sessions, and not `agent_state`, which the hub's status poller writes on
/// its own schedule (a comparison that kept it would race the poller).
#[allow(dead_code)]
pub fn saved(dir: &Path) -> Value {
    let mut v = export(dir);
    v.as_object_mut().unwrap().remove("sessions");
    if let Some(s) = v["settings"].as_object_mut() {
        s.remove("agent_state");
    }
    v
}

/// A complete, valid `mc item add` body for each kind.
pub fn add_body(kind: &str, title: &str) -> Value {
    let mut v = json!({
        "kind": kind,
        "title": title,
        "why": "unblocks the release; Dana is waiting",
        "urgency": {"level": "today", "reason": "release is Thursday"},
        "links": [{"label": "PR", "url": "https://github.com/acme/app/pull/812"}],
        "source": {"session": "worker-3", "ticket": "FF-1234"},
        "verifiedAt": "2026-12-02T10:00:00+01:00",
    });
    if kind == "question" {
        v["ask"] = json!("Drop the old table today?");
        v["recommendation"] = json!("Yes: nothing has read it for 30 days");
        v["options"] = json!([{"id": "yes", "label": "Drop it"}, {"id": "no", "label": "Keep it"}]);
        v["unlocks"] = json!("the schema cleanup");
    }
    v
}

/// Adds an item through the binary; returns its id.
pub fn add(dir: &Path, body: &Value) -> String {
    let (code, out, _) = mc_in(dir, &["item", "add"], &body.to_string());
    assert_eq!(code, 0, "{out}");
    out["item"]["id"].as_str().unwrap().to_string()
}

/// The item as `mc item show` prints it.
pub fn show(dir: &Path, id: &str) -> Value {
    let (code, out) = mc(dir, &["item", "show", id]);
    assert_eq!(code, 0, "{out}");
    out["item"].clone()
}

/// Queue ids in order, from `mc snapshot`.
pub fn queue_ids(dir: &Path) -> Vec<String> {
    let (code, out) = mc(dir, &["snapshot"]);
    assert_eq!(code, 0, "{out}");
    out["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

/// `mc check` passes.
pub fn assert_sound(dir: &Path) {
    let (code, out) = mc(dir, &["check"]);
    assert_eq!(code, 0, "store unsound: {out}");
}

/// The item columns of schema v1 and v2 (before the waiting columns of v3). `ranked` went in
/// v5: [`V2_KEPT_ITEM_COLUMNS`] are the ones a v5 store still has.
pub const V2_ITEM_COLUMNS: &str = "id, kind, title, why, urgency_level, urgency_reason, links, \
    source_session, source_ticket, added_by, version, blocks, state, receipt, ask, \
    recommendation, options, unlocks, decision_text, decision_via, rank, ranked, note, terminal, \
    state_event, content_rev, deadline, verified_at, created_at, updated_at, defer_until, \
    decision_at, closed_at, alerted_at, settled_at";

/// [`V2_ITEM_COLUMNS`] without `ranked`, which v5 dropped.
pub const V2_KEPT_ITEM_COLUMNS: &str = "id, kind, title, why, urgency_level, urgency_reason, \
    links, source_session, source_ticket, added_by, version, blocks, state, receipt, ask, \
    recommendation, options, unlocks, decision_text, decision_via, rank, note, terminal, \
    state_event, content_rev, deadline, verified_at, created_at, updated_at, defer_until, \
    decision_at, closed_at, alerted_at, settled_at";

/// Inserts `it` into a store built by an older schema (v1 or v2), whose items table lacks the
/// columns added since.
pub fn insert_old_item(conn: &rusqlite::Connection, it: &Item) {
    insert_item_as(conn, it, true, V2_ITEM_COLUMNS);
}

/// The item columns of schema v3 and v4 (before slice 7's v5 dropped `ranked`).
pub const V4_ITEM_COLUMNS: &str = "id, kind, title, why, urgency_level, urgency_reason, links, \
    source_session, source_ticket, added_by, version, blocks, state, receipt, ask, \
    recommendation, options, unlocks, decision_text, decision_via, rank, ranked, note, terminal, \
    state_event, content_rev, waiting_on, deadline, verified_at, created_at, updated_at, \
    defer_until, decision_at, closed_at, alerted_at, settled_at, check_at, waiting_since";

/// Inserts `it` into a store built by schema v4, with `ranked` as given.
pub fn insert_v4_item(conn: &rusqlite::Connection, it: &Item, ranked: bool) {
    insert_item_as(conn, it, ranked, V4_ITEM_COLUMNS);
}

/// Inserts `it` into a store built by schema v5 (the agent's value still `gilfoyle`).
pub fn insert_v5_item(conn: &rusqlite::Connection, it: &Item) {
    insert_item_as(conn, it, true, mc::model::ITEM_COLUMNS);
}

/// Inserts `it` into an older store's items table with the given columns: the row goes through
/// a temporary table with today's columns plus `ranked` (which shadows `items` while it
/// exists), and only the given columns are copied over.
fn insert_item_as(conn: &rusqlite::Connection, it: &Item, ranked: bool, columns: &str) {
    let cols: Vec<&str> = mc::model::ITEM_COLUMNS.split(',').map(str::trim).collect();
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE items ({}, content_rev INTEGER NOT NULL DEFAULT 1, \
         ranked INTEGER NOT NULL DEFAULT {})",
        cols.join(", "),
        i64::from(ranked)
    ))
    .unwrap();
    it.insert(conn).unwrap();
    // Before v6 the agent's value was `gilfoyle`.
    let values = columns.replace(
        "added_by",
        "CASE added_by WHEN 'chief-of-staff' THEN 'gilfoyle' ELSE added_by END",
    );
    conn.execute_batch(&format!(
        "INSERT INTO main.items ({columns}) SELECT {values} FROM temp.items; \
         DROP TABLE temp.items;"
    ))
    .unwrap();
}

/// Rows read from a store before v6, as v6 keeps them: the agent's value `gilfoyle` is the
/// role `chief-of-staff`, and the settings key `gilfoyle_state` is `agent_state`.
pub fn v6_renamed(rows: &[String]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            r.replace("Text(\"gilfoyle\")", "Text(\"chief-of-staff\")")
                .replace("Text(\"gilfoyle_state\")", "Text(\"agent_state\")")
        })
        .collect()
}

/// [`v6_renamed`] for rows of raw values.
pub fn v6_renamed_values(rows: &[Vec<rusqlite::types::Value>]) -> Vec<Vec<rusqlite::types::Value>> {
    use rusqlite::types::Value as V;
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|v| match v {
                    V::Text(t) if t == "gilfoyle" => V::Text("chief-of-staff".into()),
                    V::Text(t) if t == "gilfoyle_state" => V::Text("agent_state".into()),
                    other => other.clone(),
                })
                .collect()
        })
        .collect()
}

/// An item's thread as `mc item show --all` prints it.
pub fn mc_show_thread(dir: &Path, id: &str) -> Vec<Value> {
    let (code, out) = mc(dir, &["item", "show", id, "--all"]);
    assert_eq!(code, 0, "{out}");
    out["thread"].as_array().unwrap().clone()
}
