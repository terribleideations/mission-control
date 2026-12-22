//! `mc check`: SQLite's integrity check plus the store's invariants.
//!
//! Reads every row as raw SQL values, so a row the Rust types would refuse to load (an unknown
//! enum value written around the CHECKs) is reported by name rather than failing the check.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension};

use crate::clock::Timestamp;
use crate::model::{
    AddedBy, ClientKind, DecisionVia, Device, EventStatus, EventType, ITEM_SELECT, Item, Kind,
    Link, MessageFrom, OutcomeKind, QuickOption, State, UrgencyLevel, payload_problem,
};
use crate::store::{self, Store};
use crate::validate;

/// Opens the store without migrating or creating anything and checks it, in one read
/// transaction. Problems opening it (a damaged file) are problems too. `Err` only for a
/// missing store.
///
/// Problems name rows by id and columns by name; they do not repeat stored text.
///
/// A sound store at an older schema version is migrated first (with its pre-migration backup,
/// [`Store::open`]), so `mc check` is also the upgrade step after a binary with a new schema
/// is installed. A store with no schema, a newer one, or one that will not open is only
/// inspected.
///
/// Item links are checked against `hosts`, the settings' link hosts.
pub fn check_dir(dir: &Path, hosts: &[String]) -> crate::Result<Vec<String>> {
    if let Ok(v) = Store::open_inspect(dir).and_then(|s| s.schema_version())
        && (1..crate::schema::current_version()).contains(&v)
        && let Err(e) = Store::open(dir)
    {
        return Ok(vec![format!("could not migrate the store: {e}")]);
    }
    let store = match Store::open_inspect(dir) {
        Ok(store) => store,
        Err(e @ crate::Error::NoStore(_)) => return Err(e),
        Err(e) => return Ok(vec![format!("cannot open store: {e}")]),
    };
    match store.read(|c| Ok(check(c, hosts))) {
        Ok(p) => Ok(p),
        Err(e) => Ok(vec![format!("cannot read store: {e}")]),
    }
}

/// Every problem found; empty means the store is sound.
pub fn check(conn: &Connection, hosts: &[String]) -> Vec<String> {
    let mut p = Vec::new();
    if let Err(e) = check_inner(conn, hosts, &mut p) {
        p.push(format!("check could not finish: {e}"));
    }
    p
}

struct Rec(HashMap<String, Sql>);

impl Rec {
    fn s(&self, c: &str) -> Option<String> {
        match self.0.get(c) {
            None | Some(Sql::Null) => None,
            Some(Sql::Text(t)) => Some(t.clone()),
            Some(Sql::Integer(i)) => Some(i.to_string()),
            Some(Sql::Real(r)) => Some(r.to_string()),
            Some(Sql::Blob(_)) => Some("<blob>".into()),
        }
    }
    fn has(&self, c: &str) -> bool {
        self.s(c).is_some()
    }
    fn i(&self, c: &str) -> Option<i64> {
        match self.0.get(c) {
            Some(Sql::Integer(i)) => Some(*i),
            _ => None,
        }
    }
}

fn load(conn: &Connection, table: &str) -> rusqlite::Result<Vec<Rec>> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table}"))?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let rows = stmt.query_map([], |row| {
        let mut m = HashMap::new();
        for (i, n) in names.iter().enumerate() {
            m.insert(n.clone(), row.get::<_, Sql>(i)?);
        }
        Ok(Rec(m))
    })?;
    rows.collect()
}

fn check_enum<T>(
    p: &mut Vec<String>,
    who: &str,
    rec: &Rec,
    col: &str,
    parse: fn(&str) -> Option<T>,
    required: bool,
) -> Option<T> {
    match rec.s(col) {
        None if required => {
            p.push(format!("{who}: {col} is missing"));
            None
        }
        None => None,
        Some(v) => {
            let parsed = parse(&v);
            if parsed.is_none() {
                p.push(format!("{who}: invalid {col}"));
            }
            parsed
        }
    }
}

fn check_times(p: &mut Vec<String>, who: &str, rec: &Rec, cols: &[(&str, bool)]) {
    for (col, required) in cols {
        match rec.s(col) {
            None if *required => p.push(format!("{who}: {col} is missing")),
            Some(v) if Timestamp::parse_stored(&v).is_err() => {
                p.push(format!("{who}: {col} is not a stored UTC time"));
            }
            _ => {}
        }
    }
}

fn check_inner(conn: &Connection, hosts: &[String], p: &mut Vec<String>) -> crate::Result<()> {
    // File level.
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let lines: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    if lines != ["ok"] {
        // integrity_check also reports rows that break a CHECK or NOT NULL constraint. Those
        // are judged row by row below, with names; anything else is damage to the file, and
        // rows from a damaged file are not worth judging.
        let constraint_only = lines
            .iter()
            .all(|l| l.starts_with("CHECK constraint failed") || l.starts_with("NULL value in"));
        for l in lines {
            p.push(format!("integrity: {l}"));
        }
        if !constraint_only {
            return Ok(());
        }
    }
    let structural = store::structural_problems(conn)?;
    let tables_missing = structural.iter().any(|s| s.starts_with("table "));
    p.extend(
        structural
            .into_iter()
            .map(|s| format!("store damaged: {s}")),
    );
    if tables_missing {
        return Ok(());
    }

    // Items.
    let items = load(conn, "items")?;
    let ids: HashSet<String> = items.iter().filter_map(|r| r.s("id")).collect();
    let mut open_ranks: Vec<(i64, String)> = Vec::new();
    // (rank, level, id) of items in the queue, for the queue order.
    let mut open_rows: Vec<(i64, String, String)> = Vec::new();
    for r in &items {
        let id = r.s("id").unwrap_or_default();
        let who = format!("item {id}");
        let kind = check_enum(p, &who, r, "kind", Kind::parse, true);
        let state = check_enum(p, &who, r, "state", State::parse, true);
        check_enum(p, &who, r, "urgency_level", UrgencyLevel::parse, true);
        check_enum(p, &who, r, "added_by", AddedBy::parse, true);
        check_enum(p, &who, r, "decision_via", DecisionVia::parse, false);
        check_times(
            p,
            &who,
            r,
            &[
                ("created_at", true),
                ("updated_at", true),
                ("deadline", false),
                ("verified_at", false),
                ("defer_until", false),
                ("decision_at", false),
                ("closed_at", false),
                ("alerted_at", false),
                ("settled_at", false),
                ("check_at", false),
                ("waiting_since", false),
            ],
        );
        // The why may be empty (a waiting item added without one); the title never is.
        if r.s("title").is_none_or(|v| v.is_empty()) {
            p.push(format!("{who}: title is empty"));
        }
        if r.s("why").is_none() {
            p.push(format!("{who}: why is missing"));
        }
        if r.i("version").is_none_or(|v| v < 1) {
            p.push(format!("{who}: version must be a number >= 1"));
        }
        if !matches!(r.i("urgency_by_user"), Some(0 | 1)) {
            p.push(format!("{who}: urgency_by_user must be 0 or 1"));
        }
        match r.s("links") {
            Some(l) if serde_json::from_str::<Vec<Link>>(&l).is_ok() => {}
            _ => p.push(format!("{who}: links is not a list of {{label, url}}")),
        }
        if let Some(o) = r.s("options") {
            match serde_json::from_str::<Vec<QuickOption>>(&o) {
                Ok(v) if v.len() <= 4 => {}
                Ok(v) => p.push(format!("{who}: {} options, at most 4", v.len())),
                Err(_) => p.push(format!("{who}: options is not a list of {{id, label}}")),
            }
        }
        if let Some(t) = r.s("terminal") {
            if serde_json::from_str::<crate::model::Terminal>(&t).is_err() {
                p.push(format!(
                    "{who}: terminal is not {{session, command, sentence}}"
                ));
            }
            if kind.is_some_and(|k| k != Kind::Do) {
                p.push(format!("{who}: terminal is set on a non-do item"));
            }
        }
        if let Some(ev) = r.s("state_event") {
            let about: Option<Option<String>> = conn
                .query_row("SELECT item_id FROM events WHERE id = ?1", [&ev], |row| {
                    row.get(0)
                })
                .optional()?;
            match about {
                None => p.push(format!("{who}: stateEvent {ev} does not exist")),
                Some(i) if i.as_deref() != Some(id.as_str()) => {
                    p.push(format!("{who}: stateEvent {ev} is about another item"))
                }
                Some(_) => {}
            }
        }
        if r.i("content_rev").is_none_or(|v| v < 1) {
            p.push(format!("{who}: content_rev must be a number >= 1"));
        }
        if let Some(b) = r.s("blocks") {
            if b == id {
                p.push(format!("{who}: blocks itself"));
            } else if !ids.contains(&b) {
                p.push(format!("{who}: blocks an item that does not exist"));
            }
        }
        if let Some(kind) = kind {
            if kind != Kind::Question {
                for col in [
                    "ask",
                    "recommendation",
                    "options",
                    "unlocks",
                    "decision_text",
                ] {
                    if r.has(col) {
                        p.push(format!("{who}: {col} is set on a {kind} (questions only)"));
                    }
                }
            } else if !r.has("ask") {
                p.push(format!("{who}: question without ask"));
            }
        }
        let dec: Vec<bool> = ["decision_text", "decision_at", "decision_via"]
            .iter()
            .map(|c| r.has(c))
            .collect();
        if dec.iter().any(|b| *b) && !dec.iter().all(|b| *b) {
            p.push(format!(
                "{who}: decision is incomplete (text, at and via go together)"
            ));
        }
        if let Some(state) = state {
            let has_decision = r.has("decision_text");
            if has_decision
                && !matches!(
                    state,
                    State::Decided | State::Done | State::Withdrawn | State::Waiting
                )
            {
                p.push(format!(
                    "{who}: decision set while {state} (only decided, done, withdrawn or \
                     waiting)"
                ));
            }
            if state == State::Waiting && (!r.has("waiting_on") || !r.has("waiting_since")) {
                p.push(format!(
                    "{who}: waiting without waiting_on and waiting_since"
                ));
            }
            if state == State::Decided && !has_decision {
                p.push(format!("{who}: decided without a decision"));
            }
            if state.is_closed() != r.has("closed_at") {
                if state.is_closed() {
                    p.push(format!("{who}: {state} but closed_at is not set"));
                } else {
                    p.push(format!("{who}: {state} but closed_at is set"));
                }
            }
            if state == State::Deferred && !r.has("defer_until") {
                p.push(format!("{who}: deferred without defer_until"));
            }
            if state.in_queue() {
                match r.i("rank") {
                    Some(rank) => {
                        open_ranks.push((rank, id.clone()));
                        open_rows.push((
                            rank,
                            r.s("urgency_level").unwrap_or_default(),
                            id.clone(),
                        ));
                    }
                    None => p.push(format!("{who}: rank is missing")),
                }
            }
        }
    }
    open_ranks.sort();
    let mut seen: HashMap<i64, &str> = HashMap::new();
    for (rank, id) in &open_ranks {
        if let Some(other) = seen.insert(*rank, id) {
            p.push(format!("rank {rank} is shared by items {other} and {id}"));
        }
    }
    let ranks: Vec<i64> = open_ranks.iter().map(|(r, _)| *r).collect();
    let n = ranks.len() as i64;
    let mut distinct = ranks.clone();
    distinct.dedup();
    if distinct.len() == ranks.len() && ranks != (1..=n).collect::<Vec<_>>() {
        p.push(format!(
            "ranks of items in the queue are {ranks:?}, expected 1..{n} with no gaps"
        ));
    }
    // The queue order is level first, then rank (slice 7): by rank, the levels never go back
    // up, so each rank is the item's place in the queue.
    open_rows.sort();
    let order = |l: &str| UrgencyLevel::parse(l).map_or(0, |l| l.order());
    for w in open_rows.windows(2) {
        let ((ra, la, a), (rb, lb, b)) = (&w[0], &w[1]);
        if order(lb) < order(la) {
            p.push(format!(
                "item {b} ({lb}) has rank {rb}, after item {a} ({la}) at rank {ra}: a level is out of order"
            ));
        }
    }

    // Item content, as a write would validate it.
    let mut stmt = conn.prepare(&format!("SELECT {ITEM_SELECT} FROM items ORDER BY id"))?;
    let loaded: Vec<rusqlite::Result<Item>> = stmt.query_map([], Item::from_row)?.collect();
    for it in loaded.into_iter().flatten() {
        if let Err(e) = validate::check_item(&it, hosts) {
            p.push(format!("item {}: {e}", it.id));
        }
    }

    // Events.
    let events = load(conn, "events")?;
    for r in &events {
        let who = format!("event {}", r.s("id").unwrap_or_default());
        let t = check_enum(p, &who, r, "type", EventType::parse, true);
        let status = check_enum(p, &who, r, "status", EventStatus::parse, true);
        check_enum(p, &who, r, "device", Device::parse, false);
        check_enum(p, &who, r, "outcome_kind", OutcomeKind::parse, false);
        check_times(
            p,
            &who,
            r,
            &[
                ("at", true),
                ("outcome_at", false),
                ("last_sent_at", false),
                ("started_at", false),
                ("closed_at", false),
            ],
        );
        if let Some(t) = t {
            if !t.device_optional() && !r.has("device") {
                p.push(format!("{who}: {t} without device"));
            }
            match (t.item_id_rule(), r.has("item_id")) {
                (Some(true), false) => p.push(format!("{who}: {t} without itemId")),
                (Some(false), true) => p.push(format!("{who}: {t} must not have an itemId")),
                _ => {}
            }
            match r
                .s("payload")
                .map(|s| serde_json::from_str::<serde_json::Value>(&s))
            {
                Some(Ok(v)) => {
                    if let Some(prob) = payload_problem(t, &v) {
                        p.push(format!("{who}: {prob}"));
                    }
                }
                _ => p.push(format!("{who}: payload is not JSON")),
            }
        }
        if t == Some(EventType::Add)
            && let Some(item) = r.s("item_id")
            && let Some(added_by) = conn
                .query_row("SELECT added_by FROM items WHERE id = ?1", [&item], |row| {
                    row.get::<_, String>(0)
                })
                .optional()?
            && added_by != "user"
        {
            p.push(format!(
                "{who}: add event names {item}, which the user did not add"
            ));
        }
        if let Some(item) = r.s("item_id")
            && !ids.contains(&item)
        {
            p.push(format!(
                "{who}: itemId points to an item that does not exist"
            ));
        }
        if r.i("send_count").is_none_or(|n| n < 0) {
            p.push(format!("{who}: send_count must be a number >= 0"));
        }
        if !matches!(r.i("stuck"), Some(0 | 1)) {
            p.push(format!("{who}: stuck must be 0 or 1"));
        }
        if let Some(status) = status {
            let closed = status == EventStatus::Closed;
            let has_outcome = r.has("outcome_kind") && r.has("outcome_at");
            if closed && !has_outcome {
                p.push(format!("{who}: closed without an outcome"));
            }
            if !closed && (r.has("outcome_kind") || r.has("outcome_at") || r.has("outcome_note")) {
                p.push(format!("{who}: {status} but has an outcome"));
            }
            if closed && r.has("outcome_kind") != r.has("outcome_at") {
                p.push(format!(
                    "{who}: outcome is incomplete (kind and at go together)"
                ));
            }
            if closed != r.has("closed_at") {
                if closed {
                    p.push(format!("{who}: closed but closed_at is not set"));
                } else {
                    p.push(format!("{who}: {status} but closed_at is set"));
                }
            }
            match status {
                EventStatus::Started if !r.has("started_at") => {
                    p.push(format!("{who}: started but started_at is not set"));
                }
                EventStatus::New | EventStatus::Delivered if r.has("started_at") => {
                    p.push(format!("{who}: {status} but started_at is set"));
                }
                _ => {}
            }
        }
    }

    // Focus blocks (slice 18).
    p.extend(crate::focus::problems(conn)?);
    p.extend(crate::reads::problems(conn)?);

    // Messages.
    for r in &load(conn, "messages")? {
        let who = format!("message {}", r.s("id").unwrap_or_default());
        check_enum(p, &who, r, "sender", MessageFrom::parse, true);
        check_times(p, &who, r, &[("at", true)]);
        if let Some(item) = r.s("item_id")
            && !ids.contains(&item)
        {
            p.push(format!(
                "{who}: itemId points to an item that does not exist"
            ));
        }
        if let Some(raw) = r.s("images") {
            match serde_json::from_str::<Vec<String>>(&raw) {
                Err(_) => p.push(format!("{who}: images is not a list of names")),
                Ok(names) if names.is_empty() => {
                    p.push(format!("{who}: images is an empty list (none is NULL)"));
                }
                Ok(names) => {
                    if let Err(e) = crate::validate::images("images", &names) {
                        p.push(format!("{who}: {e}"));
                    }
                }
            }
        }
        if let Some(ev) = r.s("answers") {
            match events
                .iter()
                .find(|e| e.s("id").as_deref() == Some(ev.as_str()))
            {
                None => p.push(format!("{who}: answers event {ev}, which does not exist")),
                Some(e) => {
                    if e.s("item_id") != r.s("item_id") {
                        p.push(format!("{who}: answers event {ev} from another thread"));
                    }
                    if e.s("status").as_deref() != Some("closed") {
                        p.push(format!("{who}: answers event {ev}, which is not closed"));
                    }
                }
            }
        }
        if let Some(ev) = r.s("event_id") {
            if r.s("sender").as_deref() != Some("user") {
                p.push(format!("{who}: only the user's messages record an event"));
            }
            match events
                .iter()
                .find(|e| e.s("id").as_deref() == Some(ev.as_str()))
            {
                None => p.push(format!("{who}: records event {ev}, which does not exist")),
                Some(e) => {
                    if !matches!(e.s("type").as_deref(), Some("message" | "decide")) {
                        p.push(format!(
                            "{who}: records event {ev}, which is not a message or decide"
                        ));
                    }
                    if e.s("item_id") != r.s("item_id") {
                        p.push(format!("{who}: records event {ev} from another thread"));
                    }
                }
            }
        }
    }
    // Every message or decide event has its message in the thread.
    let recorded: HashSet<String> = load(conn, "messages")?
        .iter()
        .filter_map(|r| r.s("event_id"))
        .collect();
    for e in &events {
        if matches!(e.s("type").as_deref(), Some("message" | "decide"))
            && let Some(id) = e.s("id")
            && !recorded.contains(&id)
        {
            p.push(format!(
                "event {id}: {} with no message in the thread",
                e.s("type").unwrap_or_default()
            ));
        }
    }

    // Sessions and pairing codes.
    for r in &load(conn, "sessions")? {
        let who = format!("session {}", r.s("id").unwrap_or_default());
        check_enum(p, &who, r, "client", ClientKind::parse, true);
        check_times(
            p,
            &who,
            r,
            &[
                ("created_at", true),
                ("last_seen_at", false),
                ("revoked_at", false),
            ],
        );
    }
    for r in &load(conn, "pair_codes")? {
        let who = "pair code".to_string();
        match r.s("client").as_deref() {
            Some("mac" | "phone") => {}
            other => p.push(format!("{who}: invalid client {other:?}")),
        }
        check_times(
            p,
            &who,
            r,
            &[
                ("created_at", true),
                ("expires_at", true),
                ("used_at", false),
            ],
        );
    }

    // Read marks (slice 19); a mark whose item is missing is [`crate::reads::problems`]'.
    for r in &load(conn, "read_marks")? {
        let who = format!("read mark {}", r.s("thread").unwrap_or_default());
        check_times(p, &who, r, &[("at", true), ("updated_at", true)]);
    }

    // Settings.
    for r in &load(conn, "settings")? {
        let key = r.s("key").unwrap_or_default();
        if r.s("value")
            .is_none_or(|v| serde_json::from_str::<serde_json::Value>(&v).is_err())
        {
            p.push(format!("setting {key}: value is not JSON"));
        }
    }
    Ok(())
}
