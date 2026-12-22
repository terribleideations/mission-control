//! What each write command does to the store.
//!
//! Every operation takes the open write transaction and the transaction's time, and returns the
//! JSON to print. None of them commits: [`crate::Store::write`] does, once, after the closure.
//! That is how a later step adds `--answers <eventId>`: the CLI closure calls the operation and
//! then closes the event on the same transaction, so both happen or neither does.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::clock::{Timestamp, Zone};
use crate::error::{Error, Result};
use crate::model::{
    Actor, DecisionVia, Item, Kind, Message, MessageFrom, Source, State, UrgencyLevel,
};
use crate::schema::keys;
use crate::store;
use crate::transitions;
use crate::validate::{self, ItemPatch, NewItem, Obj};

// ---------------------------------------------------------------------------------------------
// The interruption rule (TDD 12, slice 7 "Alerts": now only)

/// No page activity for this long: the user is away, and the agent sends alerts on Telegram.
pub const AWAY_AFTER: time::Duration = time::Duration::minutes(5);

fn setting_time(conn: &Connection, key: &str) -> Result<Option<Timestamp>> {
    Ok(store::get_setting(conn, key)?
        .and_then(|v| v.as_str().and_then(|s| Timestamp::parse_stored(s).ok())))
}

/// The last page activity recorded, if any.
pub fn last_activity(conn: &Connection) -> Result<Option<Timestamp>> {
    setting_time(conn, keys::LAST_PAGE_ACTIVITY)
}

/// Whether the user is away: no page activity recorded, or none for [`AWAY_AFTER`].
pub fn user_away(conn: &Connection, now: Timestamp) -> Result<bool> {
    Ok(match last_activity(conn)? {
        None => true,
        Some(at) => at < now.minus(AWAY_AFTER),
    })
}

/// The rule: an item alerts when it becomes `now` by the agent's doing (added at `now`, raised
/// to `now` by `mc item update`, returned to the queue at `now` by `mc item promote`). The
/// caller names the item that just became `now`; it alerts if it is in the queue (open or
/// doing), still `now`, and never alerted (each item once; promote clears `alerted_at` first,
/// so a return can alert again). Where it lands and which card is open do not matter, and the
/// user's own actions never come here. Returns the `alert` part of the result:
/// `{raised, items, userAway}`.
pub fn raise_alerts(conn: &Connection, now: Timestamp, became_now: Option<&str>) -> Result<Value> {
    let mut items = Vec::new();
    if let Some(id) = became_now
        && let Some(it) = store::item(conn, id)?
        && matches!(it.state_at(now), State::Open | State::Doing)
        && it.urgency.level == UrgencyLevel::Now
        && it.alerted_at.is_none()
    {
        conn.execute(
            "UPDATE items SET alerted_at = ?1 WHERE id = ?2 AND alerted_at IS NULL",
            rusqlite::params![now, it.id],
        )?;
        items.push(it.id);
    }
    Ok(json!({
        "raised": !items.is_empty(),
        "items": items,
        "userAway": user_away(conn, now)?,
    }))
}

pub fn item_json(it: &Item) -> Value {
    serde_json::to_value(it).expect("item serializes")
}

/// Loads an item for a write; an unknown id is a rejected write naming `field`.
fn load(conn: &Connection, id: &str, field: &str) -> Result<Item> {
    store::item(conn, id)?.ok_or_else(|| Error::rejected(format!("no item {id}"), field))
}

/// Ranked items that are not closed, in rank order, as ids.
pub fn queue_ids(conn: &Connection) -> Result<Vec<String>> {
    Ok(store::queue(conn)?.into_iter().map(|it| it.id).collect())
}

/// The rank a new item at `level` gets at `position` ([`place`]'s rule), for an item not yet
/// in the queue. Inserting it with this rank lets [`place`] move only the others, so a new
/// item starts at version 1.
pub fn slot(conn: &Connection, level: UrgencyLevel, position: Option<i64>) -> Result<i64> {
    let items = store::queue(conn)?;
    let lv = level.order();
    let top = items
        .iter()
        .take_while(|x| x.urgency.level.order() < lv)
        .count();
    let bottom = items
        .iter()
        .take_while(|x| x.urgency.level.order() <= lv)
        .count();
    let at = position
        .map(|p| (p.max(1) - 1) as usize)
        .unwrap_or(top)
        .clamp(top, bottom);
    Ok(at as i64 + 1)
}

/// Puts `id` (saved, in the queue, at its level) at `position`, 1-based in the whole queue
/// order, kept inside its level: a position above the level puts it at the top of the level,
/// one below at the bottom. No position: the top of its level (slice 7). Renumbers the queue
/// and returns the item's rank.
pub fn place(conn: &Connection, now: Timestamp, id: &str, position: Option<i64>) -> Result<i64> {
    let items = store::queue(conn)?;
    let Some(me) = items.iter().find(|x| x.id == id) else {
        return Err(Error::other(format!("internal: {id} is not in the queue")));
    };
    let level = me.urgency.level.order();
    let others: Vec<&Item> = items.iter().filter(|x| x.id != id).collect();
    let top = others
        .iter()
        .take_while(|x| x.urgency.level.order() < level)
        .count();
    let bottom = others
        .iter()
        .take_while(|x| x.urgency.level.order() <= level)
        .count();
    let at = position
        .map(|p| (p.max(1) - 1) as usize)
        .unwrap_or(top)
        .clamp(top, bottom);
    let mut order: Vec<String> = others.iter().map(|x| x.id.clone()).collect();
    order.insert(at, id.to_string());
    store::renumber(conn, now, &order)?;
    Ok(at as i64 + 1)
}

/// Puts `id` (saved, in the queue) directly above `next_to`, or directly below it with
/// `below`, in the whole queue order. Both must be in the queue at the same level (the caller
/// checks). Renumbers the queue and returns the item's rank.
pub fn place_next_to(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    next_to: &str,
    below: bool,
) -> Result<i64> {
    let mut order: Vec<String> = queue_ids(conn)?.into_iter().filter(|x| x != id).collect();
    let Some(i) = order.iter().position(|x| x == next_to) else {
        return Err(Error::other(format!(
            "internal: {next_to} is not in the queue"
        )));
    };
    let at = if below { i + 1 } else { i };
    order.insert(at, id.to_string());
    store::renumber(conn, now, &order)?;
    Ok(at as i64 + 1)
}

// ---------------------------------------------------------------------------------------------
// mc item add

/// `hosts`: the settings' link hosts, which the item's links must be on.
pub fn add(conn: &Connection, now: Timestamp, input: NewItem, hosts: &[String]) -> Result<Value> {
    add_blocking(conn, now, input, false, hosts)
}

/// [`add`]. `closed_target_ok`: `blocks` may name a done, dropped or withdrawn item. Only for
/// `mc item add --answers` a Reply on that closed item: the user asked for something there,
/// and it needs their terminal OK.
pub fn add_blocking(
    conn: &Connection,
    now: Timestamp,
    input: NewItem,
    closed_target_ok: bool,
    hosts: &[String],
) -> Result<Value> {
    let last = store::queue(conn)?.len() as i64 + 1;
    // A waiting item has no place in the queue: its rank is a placeholder, like a closed
    // item's, and it never raises an alert. A queue item goes to the top of its level, or at
    // `position` kept inside its level ([`place`]).
    if let Some(p) = input.position
        && !(1..=last).contains(&p)
    {
        return Err(Error::rejected(
            format!("position must be from 1 to {last}"),
            "position",
        ));
    }
    let id = store::next_item_id(conn, input.kind)?;
    let mut it = Item {
        id: id.clone(),
        kind: input.kind,
        title: String::new(),
        why: String::new(),
        urgency: crate::model::Urgency {
            level: crate::model::UrgencyLevel::Whenever,
            reason: None,
            set_by: None,
        },
        links: vec![],
        deadline: None,
        source: Source::default(),
        verified_at: None,
        added_by: input.added_by,
        version: 1,
        blocks: None,
        created_at: now,
        updated_at: now,
        state: State::Open,
        defer_until: None,
        receipt: None,
        ask: None,
        recommendation: None,
        options: None,
        unlocks: None,
        decision: None,
        rank: last,
        closed_at: None,
        note: None,
        alerted_at: None,
        terminal: None,
        state_event: None,
        settled_at: None,
        waiting_on: None,
        check_at: None,
        waiting_since: None,
        content_rev: 1,
    };
    if let Some(target) = &input.blocks {
        let t = load(conn, target, "blocks")?;
        // A decided question can still be waiting: an approval refused after the user
        // decided is blocked on the terminal item being added here.
        if !closed_target_ok && matches!(t.state, State::Done | State::Dropped | State::Withdrawn) {
            return Err(Error::rejected(
                format!("{target} is {}; it cannot be blocked", t.state),
                "blocks",
            ));
        }
        it.blocks = Some(target.clone());
    }
    if input.waiting {
        it.state = State::Waiting;
        it.waiting_since = Some(now);
    }
    input.content.apply(&mut it);
    validate::finish_item(&mut it, hosts)?;
    if !input.waiting {
        it.rank = slot(conn, it.urgency.level, input.position)?;
    }
    it.insert(conn)?;
    if !input.waiting {
        place(conn, now, &id, Some(it.rank))?;
    }
    let alert = raise_alerts(conn, now, Some(&id))?;
    let it = load(conn, &id, "id")?;
    Ok(json!({ "item": item_json(&it), "alert": alert }))
}

// ---------------------------------------------------------------------------------------------
// mc queue rank

pub fn read_rank(v: Value) -> Result<Vec<String>> {
    let mut o = Obj::new(v, "")?;
    let ids: Vec<String> = o.required("ids")?;
    o.finish()?;
    let mut seen = HashSet::new();
    for (i, id) in ids.iter().enumerate() {
        let field = format!("ids[{i}]");
        validate::item_id(&field, id)?;
        if !seen.insert(id.as_str()) {
            return Err(Error::rejected(format!("{field} repeats {id}"), &field));
        }
    }
    Ok(ids)
}

/// Sets the order inside each level. Changes rank, nothing else. The levels come first
/// whatever the list says: inside each level the listed items go first, in the listed order,
/// and the level's other items keep their order after them; a level with none listed is left
/// as it was. Closed and waiting ids are skipped and reported; unknown ids reject the whole
/// write.
pub fn rank(conn: &Connection, now: Timestamp, ids: Vec<String>) -> Result<Value> {
    let mut listed = Vec::new();
    let mut skipped = Vec::new();
    for (i, id) in ids.into_iter().enumerate() {
        let it = load(conn, &id, &format!("ids[{i}]"))?;
        // Closed and waiting items have no place in the queue.
        if !it.state.in_queue() {
            skipped.push(id);
        } else {
            listed.push(id);
        }
    }
    let at: std::collections::HashMap<&str, usize> = listed
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut items = store::queue(conn)?;
    // Stable: the unlisted keep their order.
    items.sort_by_key(|it| {
        (
            it.urgency.level.order(),
            at.get(it.id.as_str()).map_or((1, 0), |i| (0, *i)),
        )
    });
    let order: Vec<String> = items.into_iter().map(|it| it.id).collect();
    let queue = store::renumber(conn, now, &order)?;
    // A move never alerts (only becoming `now` does); the result keeps its shape.
    let alert = raise_alerts(conn, now, None)?;
    Ok(json!({ "queue": queue, "skipped": skipped, "alert": alert }))
}

// ---------------------------------------------------------------------------------------------
// mc item update

pub fn update(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    version: i64,
    patch: ItemPatch,
    hosts: &[String],
) -> Result<Value> {
    let mut it = load(conn, id, "id")?;
    if it.version != version {
        return Err(Error::Conflict {
            error: format!(
                "{id} changed since you read it (you read version {version}, it is now {})",
                it.version
            ),
            current: item_json(&it),
        });
    }
    // Clearing the why is for a waiting item only (it may have none, slice 7).
    if patch.why.as_deref() == Some("") && it.state != State::Waiting {
        return Err(Error::Refused {
            error: format!(
                "{id} is {}; why is required (it can be cleared on a waiting item only)",
                it.state
            ),
            field: "why".into(),
            current: item_json(&it),
        });
    }
    if patch.touches_waiting() && it.state != State::Waiting {
        let field = if patch.waiting_on.is_some() {
            "waitingOn"
        } else {
            "checkAt"
        };
        return Err(Error::Refused {
            error: format!("{id} is {}; {field} is for a waiting item", it.state),
            field: field.into(),
            current: item_json(&it),
        });
    }
    let was_now = it.urgency.level == UrgencyLevel::Now;
    let was_level = it.urgency.level;
    // An urgency given here is the agent's: it replaces a level the user set (and its mark).
    patch.apply(&mut it);
    validate::finish_item(&mut it, hosts)?;
    it.version += 1;
    it.updated_at = now;
    it.save(conn)?;
    // A new level: the top of that level (slice 7).
    if it.urgency.level != was_level && it.state.in_queue() {
        place(conn, now, id, None)?;
    }
    // Raised to `now` by the agent: the alert rule.
    let raised = !was_now && it.urgency.level == UrgencyLevel::Now;
    let alert = raise_alerts(conn, now, raised.then_some(id))?;
    Ok(json!({ "item": item_json(&final_row(conn, now, id)?), "alert": alert }))
}

/// The item as it will commit: due deferrals released first (the write would release them
/// before COMMIT anyway), then read back.
fn final_row(conn: &Connection, now: Timestamp, id: &str) -> Result<Item> {
    store::release_due_deferrals(conn, now)?;
    load(conn, id, "id")
}

// ---------------------------------------------------------------------------------------------
// mc item close

#[derive(Debug)]
pub enum CloseInput {
    /// `done` or `withdrawn`, with a receipt.
    Close { state: State, receipt: String },
    /// Back to `open`, with the reason (written into the item's thread as the agent's line
    /// "Reopened: <reason>").
    Reopen { reason: String },
}

pub fn read_close(v: Value) -> Result<CloseInput> {
    let mut o = Obj::new(v, "")?;
    let state: State = o.required("state")?;
    let input = match state {
        State::Done | State::Withdrawn => {
            o.forbid(&["reason"], "is for a reopen (state open)")?;
            let receipt: String = o.required("receipt")?;
            validate::one_line("receipt", &receipt, validate::RECEIPT_MAX, true)?;
            CloseInput::Close { state, receipt }
        }
        State::Open => {
            o.forbid(&["receipt"], "is for closing (state done or withdrawn)")?;
            let reason: String = o.required("reason")?;
            validate::one_line("reason", &reason, validate::REASON_MAX, true)?;
            CloseInput::Reopen { reason }
        }
        other => {
            return Err(Error::rejected(
                format!("mc item close sets done, withdrawn or open, not {other}"),
                "state",
            ));
        }
    };
    o.finish()?;
    Ok(input)
}

/// A decide or done event on `it` that no longer set its state (`state_event` names another
/// event, or none).
pub fn superseded(it: &Item, ev: &crate::model::Event) -> bool {
    matches!(
        ev.event_type,
        crate::model::EventType::Decide | crate::model::EventType::Done
    ) && ev.item_id.as_deref() == Some(it.id.as_str())
        && it.state_event.as_deref() != Some(ev.id.as_str())
}

/// `answering`: the open event a `--answers` close will close (checked by the caller).
///
/// A decide or done event (the user's actions that set a state) can only be answered while it
/// is still the item's `state_event`: once a newer action or an agent write replaced it, it
/// is refused (exit 2, field `answers`), so a late answer to an older action cannot finish a
/// newer one. Any other event on the item (a fresh Reply) may close it: a decided question to
/// done, or the receipt for an item already done (the one same-state close).
///
/// The close is judged on the state the item is in now: a due deferral counts as open.
/// Records `state_event` (the answered event, or none) and `settled_at`.
pub fn close(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    input: CloseInput,
    answering: Option<&crate::model::Event>,
    hosts: &[String],
) -> Result<Value> {
    let mut it = load(conn, id, "id")?;
    let from = it.state_at(now);
    let to = match &input {
        CloseInput::Close { state, .. } => *state,
        CloseInput::Reopen { .. } => State::Open,
    };
    let same_state_receipt = from == State::Done
        && matches!(
            input,
            CloseInput::Close {
                state: State::Done,
                ..
            }
        )
        && answering.is_some_and(|ev| {
            matches!(
                ev.event_type,
                crate::model::EventType::Done | crate::model::EventType::Message
            ) && ev.item_id.as_deref() == Some(id)
        });
    if let Some(ev) = answering
        && superseded(&it, ev)
    {
        let by = match &it.state_event {
            Some(e) => format!("event {e}"),
            None => "no event of yours".to_string(),
        };
        return Err(Error::Refused {
            error: format!(
                "{id} was made {from} by {by}; --answers {} does not finish it",
                ev.id
            ),
            field: "answers".into(),
            current: item_json(&it),
        });
    }
    if let (true, CloseInput::Close { receipt, .. }) = (same_state_receipt, &input) {
        // The receipt for the user's Done.
        it.receipt = Some(receipt.clone());
        it.version += 1;
        it.updated_at = now;
        it.settled_at = Some(now);
        validate::check_item(&it, hosts)?;
        it.save(conn)?;
        return Ok(json!({ "item": item_json(&final_row(conn, now, id)?) }));
    }
    if from == State::Waiting && to == State::Open {
        return Err(Error::rejected(
            format!("{id} is waiting; mc item promote returns it to the queue"),
            "state",
        ));
    }
    if !transitions::allowed_now(it.kind, it.state, it.deferral_due(now), to, Actor::Agent) {
        return Err(Error::rejected(
            format!("{id} cannot go from {from} to {to}"),
            "state",
        ));
    }
    it.version += 1;
    it.updated_at = now;
    it.defer_until = None;
    it.state_event = answering.map(|ev| ev.id.clone());
    it.settled_at = Some(now);
    match input {
        CloseInput::Close { state, receipt } => {
            it.state = state;
            it.receipt = Some(receipt);
            it.closed_at = Some(now);
            validate::check_item(&it, hosts)?;
            it.save(conn)?;
            // Close the gap it left.
            store::renumber(conn, now, &queue_ids(conn)?)?;
        }
        CloseInput::Reopen { reason } => {
            let was_closed = it.state.is_closed();
            it.state = State::Open;
            it.closed_at = None;
            it.decision = None;
            it.receipt = None;
            clear_waiting(&mut it);
            agent_line(conn, now, id, format!("Reopened: {reason}"))?;
            if was_closed {
                // Back at its old rank among the items that are open now, kept inside its
                // level.
                let old_rank = it.rank;
                validate::check_item(&it, hosts)?;
                it.save(conn)?;
                place(conn, now, id, Some(old_rank))?;
            } else {
                validate::check_item(&it, hosts)?;
                it.save(conn)?;
            }
        }
    }
    Ok(json!({ "item": item_json(&final_row(conn, now, id)?) }))
}

/// What only a waiting item carries, cleared when it goes back to the queue.
pub fn clear_waiting(it: &mut Item) {
    it.waiting_on = None;
    it.check_at = None;
    it.waiting_since = None;
}

/// A line from the agent in an item's thread, written by `mc` for it (a reopen's reason, a
/// promote's reason, an earlier ask and its decision).
fn agent_line(conn: &Connection, now: Timestamp, id: &str, text: String) -> Result<()> {
    Message {
        id: new_message_id(),
        at: now,
        from: MessageFrom::Agent,
        item_id: Some(id.to_string()),
        text,
        answers: None,
        relayed_from: None,
        event_id: None,
        images: Vec::new(),
    }
    .insert(conn)
}

/// Whitespace collapsed to single spaces: one line.
fn one_line_of(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------------------------
// mc item wait (slice 5)

/// `mc item wait` input: `{waitingOn, checkAt?, note?}`.
#[derive(Debug)]
pub struct WaitInput {
    pub waiting_on: String,
    pub check_at: Option<Timestamp>,
    /// None: leave the note as it is; Some(None): clear it.
    pub note: Option<Option<String>>,
}

pub fn read_wait(v: Value) -> Result<WaitInput> {
    let mut o = Obj::new(v, "")?;
    let waiting_on: String = o.required("waitingOn")?;
    let check_at = match o.take::<String>("checkAt")? {
        Some(s) => Some(
            Timestamp::parse_input(&s)
                .map_err(|_| Error::rejected("checkAt must be an RFC 3339 time", "checkAt"))?,
        ),
        None => None,
    };
    let note = o.take_nullable::<String>("note")?;
    o.finish()?;
    validate::one_line("waitingOn", &waiting_on, validate::WAITING_ON_MAX, true)?;
    Ok(WaitInput {
        waiting_on,
        check_at,
        note,
    })
}

/// `mc item wait <id> --version N`: an item in the queue (open, doing, deferred), or a decided
/// question, moves to waiting: the next move is someone else's. It leaves the queue (no rank,
/// not counted, no alert). A decided question keeps its decision. `answering`: the event this
/// answers, recorded as `state_event`.
pub fn wait(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    version: i64,
    input: WaitInput,
    answering: Option<&str>,
    hosts: &[String],
) -> Result<Value> {
    let mut it = load(conn, id, "id")?;
    if it.version != version {
        return Err(Error::Conflict {
            error: format!(
                "{id} changed since you read it (you read version {version}, it is now {})",
                it.version
            ),
            current: item_json(&it),
        });
    }
    let due = it.deferral_due(now);
    if !transitions::allowed_now(it.kind, it.state, due, State::Waiting, Actor::Agent) {
        return Err(Error::Refused {
            error: format!(
                "{id} is {}; only an item in the queue or a decided question can wait",
                it.state_at(now)
            ),
            field: "state".into(),
            current: item_json(&it),
        });
    }
    it.state = State::Waiting;
    it.waiting_on = Some(input.waiting_on);
    it.check_at = input.check_at;
    it.waiting_since = Some(now);
    if let Some(n) = input.note {
        it.note = n;
    }
    it.defer_until = None;
    it.closed_at = None;
    it.state_event = answering.map(str::to_string);
    it.settled_at = Some(now);
    it.version += 1;
    it.updated_at = now;
    validate::finish_item(&mut it, hosts)?;
    it.save(conn)?;
    // Close the gap it left in the queue.
    store::renumber(conn, now, &queue_ids(conn)?)?;
    Ok(json!({ "item": item_json(&final_row(conn, now, id)?) }))
}

// ---------------------------------------------------------------------------------------------
// mc item promote (slice 5)

/// `mc item promote` input: `{reason?, position?, ask?, recommendation?, options?, unlocks?}`.
#[derive(Debug)]
pub struct PromoteInput {
    pub reason: Option<String>,
    /// A new why, and urgency, for the item's return. The why is required when the item has
    /// none (a waiting item added without one).
    pub why: Option<String>,
    pub urgency: Option<crate::model::Urgency>,
    /// Where it goes back, 1 to the end of the queue (last + 1), kept inside its level; none:
    /// the top of its level (slice 7).
    pub position: Option<i64>,
    /// The new ask, and with it the recommendation, options and unlocks, replacing the old.
    pub ask: Option<String>,
    pub recommendation: Option<String>,
    pub options: Option<Vec<crate::model::QuickOption>>,
    pub unlocks: Option<String>,
}

pub fn read_promote(v: Value) -> Result<PromoteInput> {
    let mut o = Obj::new(v, "")?;
    let reason: Option<String> = o.take("reason")?;
    let position: Option<i64> = o.take("position")?;
    let why: Option<String> = o.take("why")?;
    if let Some(w) = &why {
        validate::one_line("why", w, validate::WHY_MAX, true)?;
    }
    let urgency = match o.take_value("urgency") {
        None | Some(Value::Null) => None,
        Some(v) => Some(validate::read_urgency(v, "urgency")?),
    };
    let mut content = validate::read_question(&mut o)?;
    o.finish()?;
    if let Some(r) = &reason {
        validate::one_line("reason", r, validate::REASON_MAX, true)?;
    }
    if content.ask.is_none()
        && (content.recommendation.is_some()
            || content.options.is_some()
            || content.unlocks.is_some())
    {
        return Err(Error::rejected(
            "recommendation, options and unlocks come with a new ask",
            "ask",
        ));
    }
    Ok(PromoteInput {
        reason,
        why,
        urgency,
        position,
        ask: content.ask.take(),
        recommendation: content.recommendation.take(),
        options: content.options.take(),
        unlocks: content.unlocks.take(),
    })
}

/// `mc item promote <id>`: a waiting item, or a decided question, back into the queue at
/// `position` (optional: 1 to the end of the queue, last + 1, kept inside the item's level;
/// none: the top of its level, slice 7). It keeps its id and its thread. The
/// interruption rule applies as for a new item: `alerted_at` is cleared first, so the return
/// can alert.
///
/// - From waiting it needs a `reason`, written into the thread as the agent's line "Back in the
///   queue: <reason>"; `waitingOn`, `checkAt` and `waitingSince` are cleared.
/// - A question that carries a decision (decided, or waiting after one) needs a new `ask`:
///   the recommendation, options and unlocks are replaced by the ones given (or none), the
///   earlier ask and decision are written into the thread as one line, and the decision is
///   cleared, so an open question never shows an old decision as current.
/// - It may carry a new `why` and `urgency`. An item with no why (added waiting without one)
///   needs a `why`: without one the promote is refused, exit 2, and nothing changes.
/// - Anything else (neither waiting nor decided) is refused, exit 2, with the item.
///
/// `answering`: the event this answers (a decide event, for a second yes), recorded as
/// `state_event`; the caller closes it in the same transaction.
pub fn promote(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    input: PromoteInput,
    answering: Option<&str>,
    hosts: &[String],
) -> Result<Value> {
    let mut it = load(conn, id, "id")?;
    let from = it.state_at(now);
    if !matches!(from, State::Waiting | State::Decided) {
        return Err(Error::Refused {
            error: format!("{id} is {from}; mc item promote takes a waiting or decided item"),
            field: "state".into(),
            current: item_json(&it),
        });
    }
    if from == State::Waiting && input.reason.is_none() {
        return Err(Error::rejected(
            "reason is required: why it is back in the queue",
            "reason",
        ));
    }
    if it.why.is_empty() && input.why.is_none() {
        return Err(Error::rejected(
            format!("{id} has no why; promote it with one"),
            "why",
        ));
    }
    if input.ask.is_some() && it.kind != Kind::Question {
        return Err(Error::rejected("ask is for questions only", "ask"));
    }
    if it.decision.is_some() && input.ask.is_none() {
        return Err(Error::rejected(
            format!("{id} was decided; it returns with a new ask"),
            "ask",
        ));
    }
    let last = store::queue(conn)?.len() as i64 + 1;
    if let Some(p) = input.position
        && !(1..=last).contains(&p)
    {
        return Err(Error::rejected(
            format!("position must be from 1 to {last}"),
            "position",
        ));
    }
    // The decision's pictures stay in its decide event; the line says how many.
    let pictures = crate::view::decision_images(conn, &it)?.len();
    if let Some(d) = it.decision.take() {
        let ask = one_line_of(it.ask.as_deref().unwrap_or_default());
        let count = match pictures {
            0 => String::new(),
            1 => " | 1 picture".to_string(),
            n => format!(" | {n} pictures"),
        };
        agent_line(
            conn,
            now,
            id,
            if d.text.is_empty() {
                format!(
                    "Earlier ask: {ask} | Decided ({}) with no words{count}",
                    d.via
                )
            } else {
                format!(
                    "Earlier ask: {ask} | Decided ({}): {}{count}",
                    d.via,
                    one_line_of(&d.text)
                )
            },
        )?;
    }
    if let Some(r) = &input.reason {
        agent_line(conn, now, id, format!("Back in the queue: {r}"))?;
    }
    if let Some(ask) = input.ask {
        it.ask = Some(ask);
        it.recommendation = input.recommendation;
        it.options = input.options;
        it.unlocks = input.unlocks;
    }
    if let Some(w) = input.why {
        it.why = w;
    }
    if let Some(u) = input.urgency {
        it.urgency = u;
    }
    it.state = State::Open;
    it.closed_at = None;
    it.receipt = None;
    it.defer_until = None;
    clear_waiting(&mut it);
    it.alerted_at = None;
    it.state_event = answering.map(str::to_string);
    it.settled_at = Some(now);
    it.version += 1;
    it.updated_at = now;
    it.rank = last;
    validate::finish_item(&mut it, hosts)?;
    it.save(conn)?;
    place(conn, now, id, input.position)?;
    let alert = raise_alerts(conn, now, Some(id))?;
    Ok(json!({ "item": item_json(&final_row(conn, now, id)?), "alert": alert }))
}

// ---------------------------------------------------------------------------------------------
// mc item list (slice 5)

/// How long ago, short: `45m`, `5h`, `3d`.
fn age(since: Timestamp, now: Timestamp) -> String {
    let mins = (now.datetime() - since.datetime()).whole_minutes().max(0);
    if mins < 60 {
        format!("{mins}m")
    } else if mins < 48 * 60 {
        format!("{}h", mins / 60)
    } else {
        format!("{}d", mins / (24 * 60))
    }
}

/// Whether a waiting item's `checkAt` has come.
pub fn check_due(it: &Item, now: Timestamp) -> bool {
    it.state == State::Waiting && it.check_at.is_some_and(|c| c <= now)
}

/// One line per item: `<id> | <title> | on: <waitingOn> | check: <date> (<left>) | <age>`. The
/// parts a waiting item does not have are left out; the age is since it went to waiting (else
/// since it last changed). The check's date is the user's (`zone`), and `<left>` is `due` once
/// `checkAt` has passed, else the calendar days left in his zone: `today`, `1 day`, `N days`.
pub fn brief(it: &Item, now: Timestamp, zone: Zone) -> String {
    let mut parts = vec![it.id.clone(), it.title.clone()];
    if let Some(w) = &it.waiting_on {
        parts.push(format!("on: {w}"));
    }
    if let Some(c) = it.check_at {
        parts.push(format!(
            "check: {} ({})",
            zone.date(c),
            check_left(c, now, zone)
        ));
    }
    parts.push(age(it.waiting_since.unwrap_or(it.updated_at), now));
    parts.join(" | ")
}

/// `due`, `today`, `1 day` or `N days`: what is left before a waiting item's check, in calendar
/// days in the user's zone.
/// `due` agrees with [`check_due`] and the snapshot's `due` list.
pub fn check_left(check_at: Timestamp, now: Timestamp, zone: Zone) -> String {
    if check_at <= now {
        return "due".into();
    }
    match (zone.date(check_at) - zone.date(now)).whole_days() {
        d if d <= 0 => "today".into(),
        1 => "1 day".into(),
        d => format!("{d} days"),
    }
}

/// Items in one state, in the order the app shows them: waiting items due first (soonest
/// `checkAt`), then the longest waiting; others most recently changed first.
pub fn items_in_state(conn: &Connection, state: State, now: Timestamp) -> Result<Vec<Item>> {
    let mut items: Vec<Item> = store::all_items(conn)?
        .into_iter()
        .filter(|it| it.state == state)
        .collect();
    if state == State::Waiting {
        sort_waiting(&mut items, now);
    } else {
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
    }
    Ok(items)
}

/// Since when an item has been in its current state, for the Waiting order: a waiting item's
/// `waitingSince`, a decided question's decision time (else when it closed).
pub fn waiting_since(it: &Item) -> Option<Timestamp> {
    if it.state == State::Decided {
        it.decision.as_ref().map(|d| d.at).or(it.closed_at)
    } else {
        it.waiting_since
    }
}

/// Waiting order, one list (waiting items and decided questions together): those whose check
/// is due first (soonest `checkAt` first), then by how long they have been in their state,
/// longest first.
pub fn sort_waiting(items: &mut [Item], now: Timestamp) {
    items.sort_by(|a, b| {
        let (da, db) = (check_due(a, now), check_due(b, now));
        db.cmp(&da)
            .then_with(|| {
                if da {
                    a.check_at.cmp(&b.check_at)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| waiting_since(a).cmp(&waiting_since(b)))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// `mc item list --state <state> [--brief]`: `{items: [Item]}`, or `{items: [line]}` brief.
pub fn list(
    conn: &Connection,
    now: Timestamp,
    state: State,
    brief_form: bool,
    zone: Zone,
) -> Result<Value> {
    let items = items_in_state(conn, state, now)?;
    if brief_form {
        let lines: Vec<String> = items.iter().map(|it| brief(it, now, zone)).collect();
        return Ok(json!({ "items": lines }));
    }
    let items: Vec<Value> = items.iter().map(item_json).collect();
    Ok(json!({ "items": items }))
}

// ---------------------------------------------------------------------------------------------
// mc find (slice 5)

/// How many items `mc find` prints at most.
pub const FIND_MAX: usize = 50;

/// `mc find <text>`: every item, open, waiting or closed, whose title, note, receipt or thread
/// holds every word of `text` (case ignored; the words may be in different places). Newest
/// change first, at most [`FIND_MAX`]. Each hit says where the words were (`in`).
pub fn find(conn: &Connection, text: &str) -> Result<Value> {
    let words: Vec<String> = text.split_whitespace().map(|w| w.to_lowercase()).collect();
    if words.is_empty() {
        return Err(Error::rejected("give some text to find", "text"));
    }
    let mut threads: std::collections::HashMap<String, String> = Default::default();
    for m in store::all_messages(conn)? {
        if let Some(id) = m.item_id {
            let t = threads.entry(id).or_default();
            t.push('\n');
            t.push_str(&m.text.to_lowercase());
        }
    }
    let mut hits: Vec<(Item, Vec<&'static str>)> = Vec::new();
    for it in store::all_items(conn)? {
        let fields: [(&'static str, String); 4] = [
            ("title", it.title.to_lowercase()),
            (
                "note",
                it.note.as_deref().unwrap_or_default().to_lowercase(),
            ),
            (
                "receipt",
                it.receipt.as_deref().unwrap_or_default().to_lowercase(),
            ),
            ("thread", threads.get(&it.id).cloned().unwrap_or_default()),
        ];
        let all = words
            .iter()
            .all(|w| fields.iter().any(|(_, f)| f.contains(w.as_str())));
        if !all {
            continue;
        }
        let places: Vec<&'static str> = fields
            .iter()
            .filter(|(_, f)| words.iter().any(|w| f.contains(w.as_str())))
            .map(|(name, _)| *name)
            .collect();
        hits.push((it, places));
    }
    hits.sort_by(|a, b| {
        b.0.updated_at
            .cmp(&a.0.updated_at)
            .then(a.0.id.cmp(&b.0.id))
    });
    let total = hits.len();
    let items: Vec<Value> = hits
        .into_iter()
        .take(FIND_MAX)
        .map(|(it, places)| {
            let mut v = json!({
                "id": it.id,
                "kind": it.kind,
                "state": it.state,
                "title": it.title,
                "updatedAt": it.updated_at,
                "in": places,
            });
            if let Some(c) = it.closed_at {
                v["closedAt"] = json!(c);
            }
            if let Some(r) = &it.receipt {
                v["receipt"] = json!(r);
            }
            v
        })
        .collect();
    Ok(json!({ "items": items, "total": total }))
}

// ---------------------------------------------------------------------------------------------
// mc prune (slice 5)

/// Closed items, with their threads and events, and general-thread messages are deleted this
/// long after they closed or were written.
pub const PRUNE_DAYS: i64 = 90;

/// Settings keys no longer used, deleted by the prune (`current_item`, `current_item_at`: the
/// open card, which the alert rule no longer compares with).
pub const RETIRED_SETTINGS: &[&str] = &["current_item", "current_item_at"];

/// `mc prune` and the hub's daily run. Deletes:
///
/// - each item done, dropped or withdrawn more than [`PRUNE_DAYS`] ago, with its thread and
///   its events. Open, doing, deferred, waiting and decided items are never pruned, whatever
///   their age (a decided question still waits for the agent). An item is kept, and listed in
///   `kept` with the reason, while one of its events is not closed, or while an item that is
///   kept names it in `blocks`.
/// - general-thread messages older than [`PRUNE_DAYS`] whose event (if any) is closed, then the
///   general-thread events those messages recorded once nothing refers to them any more.
///
/// Pings are left alone. With `apply` false (`--dry-run`) nothing is deleted and the result
/// says what would go.
pub fn prune(conn: &Connection, now: Timestamp, apply: bool) -> Result<Value> {
    use std::collections::BTreeSet;
    let cutoff = now.minus(time::Duration::days(PRUNE_DAYS));
    let mut kept: Vec<Value> = Vec::new();
    let old: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT id FROM items WHERE state IN ('done', 'dropped', 'withdrawn') \
             AND closed_at < ?1 ORDER BY closed_at, id",
        )?;
        let rows = stmt.query_map([cutoff], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut doomed: BTreeSet<String> = BTreeSet::new();
    for id in old {
        let open: i64 = conn.query_row(
            "SELECT count(*) FROM events WHERE item_id = ?1 AND status <> 'closed'",
            [&id],
            |r| r.get(0),
        )?;
        if open > 0 {
            kept.push(json!({ "id": id, "reason": "an event about it is not closed" }));
        } else {
            doomed.insert(id);
        }
    }
    // An item still named in a kept item's `blocks` stays, until nothing kept points to it.
    loop {
        let mut stmt = conn.prepare("SELECT id, blocks FROM items WHERE blocks IS NOT NULL")?;
        let pairs: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let held: Vec<(String, String)> = pairs
            .into_iter()
            .filter(|(by, target)| doomed.contains(target) && !doomed.contains(by))
            .collect();
        if held.is_empty() {
            break;
        }
        for (by, target) in held {
            if doomed.remove(&target) {
                kept.push(json!({ "id": target, "reason": format!("{by} blocks it") }));
            }
        }
    }
    let count =
        |sql: &str, id: &str| -> Result<i64> { Ok(conn.query_row(sql, [id], |r| r.get(0))?) };
    let mut item_messages = 0;
    let mut item_events = 0;
    for id in &doomed {
        item_messages += count("SELECT count(*) FROM messages WHERE item_id = ?1", id)?;
        item_events += count("SELECT count(*) FROM events WHERE item_id = ?1", id)?;
    }
    // General-thread messages past the cutoff whose event, if any, is closed.
    let general: Vec<(String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT m.id, m.event_id FROM messages m LEFT JOIN events e ON e.id = m.event_id \
             WHERE m.item_id IS NULL AND m.at < ?1 AND (m.event_id IS NULL OR e.status = 'closed') \
             ORDER BY m.at, m.rowid",
        )?;
        let rows = stmt.query_map([cutoff], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let general_ids: BTreeSet<&str> = general.iter().map(|(m, _)| m.as_str()).collect();
    // Their events go once no message that stays refers to them.
    let mut general_events: BTreeSet<String> = BTreeSet::new();
    for (_, ev) in &general {
        if let Some(ev) = ev {
            let mut stmt =
                conn.prepare_cached("SELECT id FROM messages WHERE event_id = ?1 OR answers = ?1")?;
            let refs: Vec<String> = stmt
                .query_map([ev], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if refs.iter().all(|m| general_ids.contains(m.as_str())) {
                general_events.insert(ev.clone());
            }
        }
    }
    if apply {
        // Settings no code reads any more: the open card the page used to report (retired
        // with the old alert rule).
        for key in RETIRED_SETTINGS {
            conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        }
        for id in &doomed {
            // The item names its own last event; clear that first so the events can go.
            conn.execute("UPDATE items SET state_event = NULL WHERE id = ?1", [id])?;
            conn.execute("DELETE FROM messages WHERE item_id = ?1", [id])?;
            // Its thread's read mark (slice 19) goes with its messages.
            conn.execute("DELETE FROM read_marks WHERE thread = ?1", [id])?;
        }
        for id in &doomed {
            conn.execute("DELETE FROM events WHERE item_id = ?1", [id])?;
        }
        for id in &doomed {
            conn.execute("DELETE FROM items WHERE id = ?1", [id])?;
        }
        for (m, _) in &general {
            conn.execute("DELETE FROM messages WHERE id = ?1", [m])?;
        }
        for ev in &general_events {
            conn.execute("DELETE FROM events WHERE id = ?1", [ev])?;
        }
    }
    Ok(json!({
        "dryRun": !apply,
        "before": cutoff,
        "items": doomed.iter().collect::<Vec<_>>(),
        "itemMessages": item_messages,
        "itemEvents": item_events,
        "generalMessages": general.len(),
        "generalEvents": general_events.len(),
        "kept": kept,
    }))
}

// ---------------------------------------------------------------------------------------------
// mc item block

/// Marks `id` as blocked by `by`: sets `by.blocks = id`.
pub fn block(conn: &Connection, now: Timestamp, id: &str, by: &str) -> Result<Value> {
    if id == by {
        return Err(Error::rejected("an item cannot block itself", "by"));
    }
    load(conn, id, "id")?;
    let mut blocker = load(conn, by, "by")?;
    if blocker.state.is_closed() {
        return Err(Error::rejected(
            format!("{by} is {}; a closed item cannot block", blocker.state),
            "by",
        ));
    }
    if blocker.blocks.as_deref() != Some(id) {
        blocker.blocks = Some(id.to_string());
        blocker.version += 1;
        blocker.updated_at = now;
        blocker.save(conn)?;
    }
    Ok(json!({ "item": item_json(&final_row(conn, now, by)?) }))
}

// ---------------------------------------------------------------------------------------------
// mc item show (a read)

/// One item with its whole thread and its events that are not closed.
/// `mc say` input: `{itemId?, text, relayedFrom?}`, the pictures `mc say --image` stored
/// (names in `uploads/`; never read from the JSON: only `mc` makes them), and `--note`.
#[derive(Debug, Clone)]
pub struct SayInput {
    pub item_id: Option<String>,
    pub text: String,
    pub relayed_from: Option<String>,
    pub images: Vec<String>,
    /// `--note`: the message asks nothing of the user.
    pub note: bool,
}

pub fn read_say(v: Value) -> Result<SayInput> {
    let mut o = Obj::new(v, "")?;
    let item_id = match o.take::<String>("itemId")? {
        Some(i) => Some(validate::item_id("itemId", &i)?),
        None => None,
    };
    let text: String = o.required("text")?;
    let relayed_from: Option<String> = o.take("relayedFrom")?;
    o.finish()?;
    validate::text("text", &text, validate::TEXT_MAX, true)?;
    // As `validate::message` checks it, but here, before any picture is copied.
    if let Some(r) = &relayed_from {
        validate::one_line("relayedFrom", r, validate::SOURCE_MAX, true)?;
    }
    Ok(SayInput {
        item_id,
        text,
        relayed_from,
        images: Vec::new(),
        note: false,
    })
}

/// Non-queue states (done, dropped, withdrawn, decided, waiting): a plain message in the
/// thread can go unseen, so `mc say` there needs the item back first or `--note`. The queue
/// (open, doing, deferred) and General take a plain message and refuse `--note`.
fn say_needs_return(s: State) -> bool {
    matches!(
        s,
        State::Done | State::Dropped | State::Withdrawn | State::Decided | State::Waiting
    )
}

/// How to bring `id` back to the queue, as the refusals name it.
fn bring_back(id: &str) -> String {
    format!(
        "mc item close {id} with {{state:\"open\",reason}}, or mc item promote {id} with \
         {{reason}} (and {{why}} if it has none) for waiting and {{ask}} for decided"
    )
}

/// The refusal of a plain `mc say` into `id`, which is in non-queue `state`.
fn say_refusal(id: &str, state: State) -> String {
    format!(
        "{id} is {state}: a plain message here can go unseen. Either bring it back first ({}), \
         or send it as a note (mc say --note): a note asks nothing of him, so no question mark.",
        bring_back(id)
    )
}

/// What may follow a "?" in a URL without making it a question.
fn continues_a_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '=' | '&' | '%' | '_' | '/' | '-' | '+' | '#')
}

/// What code becomes before the question check: edges that are not word characters, so a
/// "?" right before or after code still counts.
const CODE_WORD: &str = "[code]";

/// `text` with its code replaced by [`CODE_WORD`], so nothing inside code is read as a
/// question. Code is what the page shows as code (page/app.js `messageParts`, `inlineParts`),
/// with CommonMark's run-length rule where the page has none:
/// - A fence is a line of 3 or more backticks (up to 3 spaces before, then an info string with
///   no backtick); it closes at a line of at least as many backticks alone, or runs to the end.
/// - Outside fences, a run of n backticks opens an inline span that closes at the next run of
///   exactly n on the same line; a run with no partner stays as typed.
fn without_code(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<usize> = None;
    for line in text.split('\n') {
        let indent = line.len() - line.trim_start_matches(' ').len();
        let rest = &line[indent..];
        let run = rest.bytes().take_while(|&b| b == b'`').count();
        if let Some(n) = fence {
            if indent <= 3 && run >= n && rest[run..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if indent <= 3 && run >= 3 && !rest[run..].contains('`') {
            fence = Some(run);
            out.push(CODE_WORD.to_string());
            continue;
        }
        out.push(spans_without_code(line));
    }
    out.join("\n")
}

/// One line with each inline code span replaced by [`CODE_WORD`]: a run of n backticks up
/// to the next run of exactly n.
fn spans_without_code(line: &str) -> String {
    // The run of backticks starting at `i`, as its end.
    let run_end = |i: usize| i + line[i..].bytes().take_while(|&b| b == b'`').count();
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    let mut i = 0;
    while let Some(k) = line[i..].find('`') {
        let start = i + k;
        let end = run_end(start);
        let n = end - start;
        let mut j = end;
        let mut close = None;
        while let Some(k) = line[j..].find('`') {
            let s = j + k;
            let e = run_end(s);
            if e - s == n {
                close = Some(e);
                break;
            }
            j = e;
        }
        match close {
            Some(e) => {
                out.push_str(&line[last..start]);
                out.push_str(CODE_WORD);
                last = e;
                i = e;
            }
            None => i = end,
        }
    }
    out.push_str(&line[last..]);
    out
}

/// Whether `text` asks something. Code is dropped first ([`without_code`]); then a "?" counts
/// when the character before it is anything but whitespace or an opening bracket `( [ {` (so
/// not at the very start), and the character after it is not a letter, digit or URL character
/// (`= & % _ / - + #`), or there is none. So "why?", "revert that?!", "Merge it (after CI)?"
/// and "Should I revert `abc123`?" ask; `x ? a : b`, `WHERE id = ?`, "`user?.name`" and a
/// link's query (`/pull/12?tab=files`) do not.
pub fn asks_a_question(text: &str) -> bool {
    let chars: Vec<char> = without_code(text).chars().collect();
    chars.iter().enumerate().any(|(i, &c)| {
        c == '?'
            && i > 0
            && !chars[i - 1].is_whitespace()
            && !matches!(chars[i - 1], '(' | '[' | '{')
            && chars.get(i + 1).is_none_or(|&n| !continues_a_word(n))
    })
}

/// `mc say`'s checks, read-only, in order, so `mc say` can run them before it copies any
/// picture (and again in its write): the item exists (exit 2, field `itemId`); the answered
/// event is open (exit 4) and in this thread (exit 2, field `answers`); then slice 19, with no
/// exception for `--answers` or relayed messages. In a non-queue thread ([`say_needs_return`])
/// a plain message is refused (exit 2, field `itemId`, the item as it is; [`say_refusal`]) and
/// a `--note` that asks something ([`asks_a_question`]) is exit 2, field `text`. In the queue
/// or General, `--note` is refused (exit 2, field `note`).
pub fn say_check(
    conn: &Connection,
    now: Timestamp,
    input: &SayInput,
    answers: Option<&str>,
) -> Result<()> {
    let item = match &input.item_id {
        Some(id) => Some(load(conn, id, "itemId")?),
        None => None,
    };
    if let Some(e) = answers {
        crate::channel::open_answer_in(conn, e, input.item_id.as_deref())?;
    }
    let out_of_queue = item
        .as_ref()
        .map(|it| (it, it.state_at(now)))
        .filter(|(_, s)| say_needs_return(*s));
    match (out_of_queue, input.note) {
        (Some((it, state)), false) => Err(Error::Refused {
            error: say_refusal(&it.id, state),
            field: "itemId".into(),
            current: item_json(it),
        }),
        (Some((it, _)), true) if asks_a_question(&input.text) => Err(Error::rejected(
            format!(
                "a note asks nothing of him, so no question mark; to ask, bring {} back first \
                 ({})",
                it.id,
                bring_back(&it.id)
            ),
            "text",
        )),
        (None, true) => {
            let id = input.item_id.as_deref().unwrap_or("General");
            Err(Error::rejected(
                format!("{id} is in the queue; send it plain."),
                "note",
            ))
        }
        _ => Ok(()),
    }
}

/// `mc say`: appends the agent's message to an item's thread or the general thread, after
/// [`say_check`]. With `answers`, the event closes as `replied` in the same transaction.
pub fn say(
    conn: &Connection,
    now: Timestamp,
    input: SayInput,
    answers: Option<&str>,
) -> Result<Value> {
    say_check(conn, now, &input, answers)?;
    let m = Message {
        id: new_message_id(),
        at: now,
        from: MessageFrom::Agent,
        item_id: input.item_id,
        text: input.text,
        answers: answers.map(str::to_string),
        relayed_from: input.relayed_from,
        event_id: None,
        images: input.images,
    };
    m.insert(conn)?;
    let mut out = json!({ "message": m });
    if let Some(e) = answers {
        out["answered"] = serde_json::to_value(crate::channel::load_event(conn, e, "answers")?)?;
    }
    Ok(out)
}

/// A fresh thread message id.
pub fn new_message_id() -> String {
    format!("msg-{}", crate::auth::random_hex(8))
}

/// `mc item decide` input: `{text}`, the user's exact words.
pub fn read_decide(v: Value) -> Result<String> {
    let mut o = Obj::new(v, "")?;
    let text: String = o.required("text")?;
    o.finish()?;
    validate::text("text", &text, validate::TEXT_MAX, true)?;
    Ok(text)
}

/// `mc item decide`: records a decision the user gave on Telegram or in the session, with
/// their exact words: open|doing → decided (a due deferral counts as open), plus the user's
/// message "Decided (via telegram): …" in the thread. Any other state (already decided
/// included) is refused, exit 2, `{error, field: "state", current}` with the item as it is.
/// `answers`: the event this answers, recorded as the item's `state_event`.
pub fn decide(
    conn: &Connection,
    now: Timestamp,
    id: &str,
    text: String,
    via: DecisionVia,
    answers: Option<&str>,
    hosts: &[String],
) -> Result<Value> {
    let mut it = load(conn, id, "id")?;
    let due = it.deferral_due(now);
    if !transitions::allowed_now(it.kind, it.state, due, State::Decided, Actor::Agent) {
        return Err(Error::Refused {
            error: format!(
                "{id} is a {} in state {}; it cannot be decided",
                it.kind,
                it.state_at(now)
            ),
            field: "state".into(),
            current: item_json(&it),
        });
    }
    let said = match via {
        DecisionVia::Telegram => "via telegram",
        DecisionVia::Session => "in the session",
        DecisionVia::Option | DecisionVia::Decide => {
            return Err(Error::other(
                "internal: mc item decide is telegram or session",
            ));
        }
    };
    crate::actions::decide(conn, now, &mut it, text.clone(), via, answers, hosts)?;
    let m = Message {
        id: new_message_id(),
        at: now,
        from: MessageFrom::User,
        item_id: Some(id.to_string()),
        text: format!("Decided ({said}): {text}"),
        answers: None,
        relayed_from: None,
        event_id: None,
        images: Vec::new(),
    };
    m.insert(conn)?;
    Ok(json!({ "item": item_json(&final_row(conn, now, id)?), "message": m }))
}

/// Messages `mc item show` prints without `--all`.
pub const SHOW_MESSAGES: usize = 20;

/// `mc item show`: the item, the last [`SHOW_MESSAGES`] messages of its thread (oldest first;
/// `all`: the whole thread), and its open events. `earlier` counts the messages left out; when
/// there are any, `more` says so and names `--all`.
pub fn show(conn: &Connection, id: &str, all: bool) -> Result<Value> {
    let it = store::item(conn, id)?.ok_or_else(|| Error::other(format!("no item {id}")))?;
    let mut thread = store::thread(conn, id)?;
    let earlier = if all {
        0
    } else {
        thread.len().saturating_sub(SHOW_MESSAGES)
    };
    thread.drain(..earlier);
    let mut out = json!({
        "item": item_json(&it),
        "thread": thread_json(conn, thread)?,
        "earlier": earlier,
        "events": store::open_events_for(conn, id)?,
    });
    if earlier > 0 {
        out["more"] = json!(format!(
            "{earlier} earlier message{} not shown: mc item show {id} --all for the whole thread",
            if earlier == 1 { "" } else { "s" }
        ));
    }
    Ok(out)
}

/// `mc item show`'s pictures, for the agent to read: each thread message's `images` becomes
/// `[{path, expired}]`, the full path in `<state>/uploads/` and whether the picture is gone
/// (expired, or removed by hand) at `now`; a decision's pictures are added the same way as
/// `item.decisionImages`. `mc export` keeps the names only.
pub fn show_pictures(conn: &Connection, v: &mut Value, state: &Path, now: Timestamp) -> Result<()> {
    let listed = |names: Vec<String>| -> Value {
        names
            .iter()
            .filter(|n| crate::uploads::is_name(n))
            .map(|n| {
                json!({
                    "path": crate::uploads::path(state, n).to_string_lossy(),
                    "expired": !crate::uploads::is_live(state, n, now),
                })
            })
            .collect()
    };
    if let Some(msgs) = v["thread"].as_array_mut() {
        for m in msgs {
            if m.get("images").is_some() {
                let names: Vec<String> =
                    serde_json::from_value(m["images"].take()).unwrap_or_default();
                m["images"] = listed(names);
            }
        }
    }
    let id = v["item"]["id"].as_str().unwrap_or_default().to_string();
    if let Some(it) = store::item(conn, &id)? {
        let names = crate::view::decision_images(conn, &it)?;
        if !names.is_empty() {
            v["item"]["decisionImages"] = listed(names);
        }
    }
    Ok(())
}

/// The general thread, oldest first, whole (`mc`; tests).
pub fn general(conn: &Connection) -> Result<Value> {
    Ok(json!({ "thread": thread_json(conn, store::general_thread(conn)?)? }))
}

/// Messages per thread page when the request names no `limit`, and the most it may name.
pub const PAGE_DEFAULT: usize = 50;
pub const PAGE_MAX: usize = 200;

/// Which page of a thread to send: `limit` messages older than `before` (None: the newest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageQuery {
    pub limit: usize,
    pub before: Option<String>,
}

/// Reads `limit` and `before` from a URL query string. `limit` is 1 to [`PAGE_MAX`] (default
/// [`PAGE_DEFAULT`]); `before` has a message id's shape (1 to 64 of `[A-Za-z0-9_-]`). Any other
/// key, a repeated key or a bad value is rejected with its field; no value is ever echoed.
pub fn read_page_query(query: Option<&str>) -> Result<PageQuery> {
    let mut page = PageQuery {
        limit: PAGE_DEFAULT,
        before: None,
    };
    let mut seen = HashSet::new();
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if !seen.insert(key.to_string()) {
            let field = if key == "limit" || key == "before" {
                key
            } else {
                "query"
            };
            return Err(Error::rejected("a query parameter is repeated", field));
        }
        match key {
            "limit" => {
                page.limit = value
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=PAGE_MAX).contains(n))
                    .ok_or_else(|| {
                        Error::rejected(format!("limit must be 1 to {PAGE_MAX}"), "limit")
                    })?;
            }
            "before" => {
                let ok = (1..=64).contains(&value.len())
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                if !ok {
                    return Err(Error::rejected("before is not a message id", "before"));
                }
                page.before = Some(value.to_string());
            }
            _ => {
                return Err(Error::rejected(
                    "the only query parameters are limit and before",
                    "query",
                ));
            }
        }
    }
    Ok(page)
}

/// One page of a thread as the hub sends it: `{thread, more}`, `thread` oldest first with each
/// user message's delivery, `more` true when older messages exist.
pub fn thread_page_json(
    conn: &Connection,
    item_id: Option<&str>,
    page: &PageQuery,
) -> Result<Value> {
    let (messages, more) = store::thread_page(conn, item_id, page.before.as_deref(), page.limit)?;
    Ok(json!({ "thread": thread_json(conn, messages)?, "more": more }))
}

/// A thread's messages, each user message with the delivery of the event it came from:
/// `saved` (not sent yet), `delivered` (sent or being worked on), `answered` (closed by a
/// reply), `unknown` (the agent could not check what became of it, and has not resolved it
/// since; once resolved, what resolved it: `answered` or `closed`) or `closed` (closed another
/// way).
fn thread_json(conn: &Connection, messages: Vec<Message>) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached("SELECT status, outcome_kind FROM events WHERE id = ?1")?;
    let mut out = Vec::with_capacity(messages.len());
    for m in messages {
        let delivery = match &m.event_id {
            Some(ev) => {
                let (status, outcome): (String, Option<String>) =
                    stmt.query_row([ev], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Some(match (status.as_str(), outcome.as_deref()) {
                    ("new", _) => "saved",
                    ("closed", Some("replied")) => "answered",
                    // Unknown until resolved; then what resolved it.
                    ("closed", Some("unknown")) => {
                        crate::view::unknown_resolved(conn, ev)?.unwrap_or("unknown")
                    }
                    ("closed", _) => "closed",
                    _ => "delivered",
                })
            }
            None => None,
        };
        let mut v = serde_json::to_value(&m)?;
        if let Some(d) = delivery {
            v["delivery"] = json!(d);
        }
        out.push(v);
    }
    Ok(out)
}
