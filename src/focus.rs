//! Focus mode (TDD section 12, slice 18): the agent registers a block of time and the items in
//! it, and the page keeps everything outside the block quiet while it is on.
//!
//! - A block is a row of `focus_blocks` ([`Block`]): its start, its end, its items, and when and
//!   by whom it was ended. It is on from its start until its end unless it was ended
//!   ([`Block::state`]); that is worked out from the clock on every read, never stored.
//! - The agent hears of each start and end once, as a `focus` event ([`due`]). The check runs at
//!   the end of every write transaction (as due deferrals are released) and on the hub's timer,
//!   and the block records each event's id in the transaction that saves it, so a restart of
//!   the hub or the agent sends nothing twice, and a block ended by hand never starts again.
//! - `mc focus set|clear|add|remove|list` ([`set`], [`clear`], [`add_item`], [`remove_item`],
//!   [`list`]); the page's End, add and drop ([`end_by_user`], and `actions`).
//! - `/state` carries the block on, or the one that ended last within [`SHOW_ENDED_FOR`]
//!   ([`view`]); `mc status` and `mc snapshot` the block on or the next ([`status_block`]).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use time::Duration;

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::model::{Device, Event, EventStatus, EventType};
use crate::store;
use crate::validate::{self, Obj};

/// The most items one block holds.
pub const MAX_ITEMS: usize = 50;
/// How long after it ends `/state` still carries a block, for the page's end strip.
pub const SHOW_ENDED_FOR: Duration = Duration::hours(12);
/// The settings key of the last number handed out for block ids (`F-3`).
pub const SEQ_KEY: &str = "focus_seq";

const COLUMNS: &str = "id, start_at, end_at, items, ended_at, ended_by, start_event, end_event, created_at, updated_at";

/// One focus block as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: String,
    pub start: Timestamp,
    pub end: Timestamp,
    pub items: Vec<String>,
    pub ended_at: Option<Timestamp>,
    /// `clock` or `user`.
    pub ended_by: Option<String>,
    pub start_event: Option<String>,
    pub end_event: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Where a block is at a given time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Upcoming,
    On,
    Over,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Upcoming => "upcoming",
            Phase::On => "on",
            Phase::Over => "over",
        }
    }
}

impl Block {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Block> {
        let items: String = r.get("items")?;
        let items = serde_json::from_str(&items).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
        Ok(Block {
            id: r.get("id")?,
            start: r.get("start_at")?,
            end: r.get("end_at")?,
            items,
            ended_at: r.get("ended_at")?,
            ended_by: r.get("ended_by")?,
            start_event: r.get("start_event")?,
            end_event: r.get("end_event")?,
            created_at: r.get("created_at")?,
            updated_at: r.get("updated_at")?,
        })
    }

    /// On from its start until its end, unless it was ended; over after either.
    pub fn state(&self, now: Timestamp) -> Phase {
        if self.ended_at.is_some() || now >= self.end {
            Phase::Over
        } else if now >= self.start {
            Phase::On
        } else {
            Phase::Upcoming
        }
    }

    /// When it ended or will end: by hand, or its end.
    pub fn ends(&self) -> Timestamp {
        self.ended_at.unwrap_or(self.end)
    }

    /// Every column, for `mc export`.
    pub fn to_export(&self) -> Value {
        json!({
            "id": self.id,
            "start": self.start,
            "end": self.end,
            "items": self.items,
            "endedAt": self.ended_at,
            "endedBy": self.ended_by,
            "startEvent": self.start_event,
            "endEvent": self.end_event,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }

    /// The block as `mc` prints it and `/state` carries it.
    pub fn to_json(&self, now: Timestamp) -> Value {
        json!({
            "id": self.id,
            "start": self.start,
            "end": self.end,
            "items": self.items,
            "state": self.state(now).as_str(),
            "endedAt": self.ended_at,
            "endedBy": self.ended_by,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

fn select(conn: &Connection, cond: &str, args: impl rusqlite::Params) -> Result<Vec<Block>> {
    let sql = format!("SELECT {COLUMNS} FROM focus_blocks WHERE {cond}");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(args, Block::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Every block, by start.
pub fn all(conn: &Connection) -> Result<Vec<Block>> {
    select(conn, "1 ORDER BY start_at, id", [])
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Block>> {
    Ok(select(conn, "id = ?1", [id])?.into_iter().next())
}

/// The block that is on, if any.
pub fn current(conn: &Connection, now: Timestamp) -> Result<Option<Block>> {
    Ok(select(
        conn,
        "ended_at IS NULL AND start_at <= ?1 AND end_at > ?1 ORDER BY start_at LIMIT 1",
        [now],
    )?
    .into_iter()
    .next())
}

/// The next block to start, if any.
pub fn next(conn: &Connection, now: Timestamp) -> Result<Option<Block>> {
    Ok(select(
        conn,
        "ended_at IS NULL AND start_at > ?1 ORDER BY start_at LIMIT 1",
        [now],
    )?
    .into_iter()
    .next())
}

/// Every block not over, soonest first (`mc focus list`).
pub fn list(conn: &Connection, now: Timestamp) -> Result<Value> {
    let blocks: Vec<Value> = select(
        conn,
        "ended_at IS NULL AND end_at > ?1 ORDER BY start_at",
        [now],
    )?
    .iter()
    .map(|b| b.to_json(now))
    .collect();
    Ok(json!({ "blocks": blocks }))
}

/// What `mc status` and `mc snapshot` show: the block on, else the next, else null.
pub fn status_block(conn: &Connection, now: Timestamp) -> Result<Value> {
    Ok(match current(conn, now)?.or(next(conn, now)?) {
        Some(b) => b.to_json(now),
        None => Value::Null,
    })
}

/// What `/state` carries: the block on, else the block that ended last if it started (its
/// start event was saved) and ended within [`SHOW_ENDED_FOR`], else null. An ended block adds
/// `quiet` ([`quiet`]), the page's end strip.
pub fn view(conn: &Connection, now: Timestamp) -> Result<Option<Value>> {
    if let Some(b) = current(conn, now)? {
        return Ok(Some(b.to_json(now)));
    }
    let since = now.minus(SHOW_ENDED_FOR);
    let ended = select(
        conn,
        "start_event IS NOT NULL AND coalesce(ended_at, end_at) <= ?1 \
         AND coalesce(ended_at, end_at) > ?2 ORDER BY coalesce(ended_at, end_at) DESC LIMIT 1",
        params![now, since],
    )?;
    Ok(match ended.into_iter().next() {
        Some(b) => {
            let mut v = b.to_json(now);
            v["quiet"] = quiet(conn, &b)?;
            Some(v)
        }
        None => None,
    })
}

/// What came in while a block was on and the page kept quiet: the items the agent added in
/// that time that are not block items, and the agent's messages in that time in the threads of
/// items that are not block items (General sounds during a block, so it is not counted).
pub fn quiet(conn: &Connection, b: &Block) -> Result<Value> {
    let items = serde_json::to_string(&b.items)?;
    let new_items: i64 = conn.query_row(
        "SELECT count(*) FROM items WHERE added_by = 'chief-of-staff' AND created_at >= ?1 \
         AND created_at < ?2 AND id NOT IN (SELECT value FROM json_each(?3))",
        params![b.start, b.ends(), items],
        |r| r.get(0),
    )?;
    let messages: i64 = conn.query_row(
        "SELECT count(*) FROM messages WHERE sender = 'chief-of-staff' AND item_id IS NOT NULL \
         AND at >= ?1 AND at < ?2 AND item_id NOT IN (SELECT value FROM json_each(?3))",
        params![b.start, b.ends(), items],
        |r| r.get(0),
    )?;
    Ok(json!({ "items": new_items, "messages": messages }))
}

// ---------------------------------------------------------------------------------------------
// The clock: the start and end events

/// Whether [`due`] has anything to do at `now`: a block that is on with no start event, or a
/// started block past its end with no end event.
pub fn any_due(conn: &Connection, now: Timestamp) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM focus_blocks WHERE ended_at IS NULL AND ( \
               (start_event IS NULL AND start_at <= ?1 AND end_at > ?1) \
               OR (start_event IS NOT NULL AND end_event IS NULL AND end_at <= ?1)) LIMIT 1",
            [now],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Saves the start event of a block that is on and has none, and the end event of a started
/// block whose end has passed (ended by the clock, at its end). Runs at the end of every write
/// transaction, after due deferrals are released, so an end event's `left` is what commits.
/// A block whose whole time passed with no write sends neither. Returns the events saved.
pub fn due(conn: &Connection, now: Timestamp) -> Result<Vec<Event>> {
    let mut saved = Vec::new();
    for b in select(
        conn,
        "ended_at IS NULL AND start_event IS NULL AND start_at <= ?1 AND end_at > ?1",
        [now],
    )? {
        let ev = hub_event(
            now,
            json!({
                "phase": "start",
                "block": b.id,
                "start": b.start,
                "end": b.end,
                "items": b.items,
            }),
        );
        ev.insert(conn)?;
        conn.execute(
            "UPDATE focus_blocks SET start_event = ?1 WHERE id = ?2",
            params![ev.id, b.id],
        )?;
        saved.push(ev);
    }
    for b in select(
        conn,
        "ended_at IS NULL AND start_event IS NOT NULL AND end_event IS NULL AND end_at <= ?1",
        [now],
    )? {
        let ev = hub_event(now, end_payload(conn, now, &b, "clock")?);
        ev.insert(conn)?;
        conn.execute(
            "UPDATE focus_blocks SET ended_at = end_at, ended_by = 'clock', end_event = ?1 \
             WHERE id = ?2",
            params![ev.id, b.id],
        )?;
        saved.push(ev);
    }
    Ok(saved)
}

fn hub_event(now: Timestamp, payload: Value) -> Event {
    Event {
        id: format!("focus-{}", crate::auth::random_hex(8)),
        at: now,
        device: None,
        event_type: EventType::Focus,
        item_id: None,
        payload,
        status: EventStatus::New,
        outcome: None,
        send_count: 0,
        last_sent_at: None,
        stuck: false,
        started_at: None,
        closed_at: None,
    }
}

/// An end event's payload: `{phase: "end", block, by, items, left}`, `left` being the block's
/// items still in Doing or Up next.
fn end_payload(conn: &Connection, now: Timestamp, b: &Block, by: &str) -> Result<Value> {
    let mut left = Vec::new();
    for id in &b.items {
        if let Some(it) = store::item(conn, id)?
            && matches!(
                it.state_at(now),
                crate::model::State::Open | crate::model::State::Doing
            )
        {
            left.push(id.clone());
        }
    }
    Ok(json!({
        "phase": "end",
        "block": b.id,
        "by": by,
        "items": b.items,
        "left": left,
    }))
}

/// The user's End (the page's `focus` event `{end: <block>}`): the block must be on. It ends
/// now, by the user, and the event saved is its end event, with the page's id and device. A
/// block on whose start event the clock has not saved yet gets it first, so the agent hears of
/// the start before the end. `Ok(Err(reason))`: not on, nothing saved.
pub fn end_by_user(
    conn: &Connection,
    now: Timestamp,
    device: Device,
    event_id: &str,
    block_id: &str,
) -> Result<std::result::Result<Event, String>> {
    let Some(b) = get(conn, block_id)? else {
        return Ok(Err(format!("there is no focus block {block_id}")));
    };
    if b.state(now) != Phase::On {
        return Ok(Err(format!("{block_id} is not on")));
    }
    end_now(conn, now, &b, "user", Some((event_id, device))).map(Ok)
}

/// Ends a block that is on, now, by `by` (`user` or `agent`), saving its end event: the
/// page's id and device for the user's End, the hub's own for the agent's clear. Its start
/// event is saved first if the clock has not yet, so the agent hears of the start before the end.
fn end_now(
    conn: &Connection,
    now: Timestamp,
    b: &Block,
    by: &str,
    from: Option<(&str, Device)>,
) -> Result<Event> {
    due(conn, now)?;
    let mut ev = hub_event(now, end_payload(conn, now, b, by)?);
    if let Some((id, device)) = from {
        ev.id = id.to_string();
        ev.device = Some(device);
    }
    ev.insert(conn)?;
    conn.execute(
        "UPDATE focus_blocks SET ended_at = ?1, ended_by = ?2, end_event = ?3, \
         updated_at = ?1 WHERE id = ?4",
        params![now, by, ev.id, b.id],
    )?;
    Ok(ev)
}

// ---------------------------------------------------------------------------------------------
// mc focus

fn refused(error: String, field: &str, b: &Block, now: Timestamp) -> Error {
    Error::Refused {
        error,
        field: field.into(),
        current: b.to_json(now),
    }
}

fn time_field(o: &mut Obj, key: &str) -> Result<Option<Timestamp>> {
    match o.take::<String>(key)? {
        Some(s) => Timestamp::parse_input(&s)
            .map(Some)
            .map_err(|_| Error::rejected(format!("{key} is not an RFC 3339 time"), key)),
        None => Ok(None),
    }
}

/// Item ids that exist, none twice, at most [`MAX_ITEMS`].
fn check_items(conn: &Connection, items: &[String]) -> Result<()> {
    if items.len() > MAX_ITEMS {
        return Err(Error::rejected(
            format!("items has {}, at most {MAX_ITEMS}", items.len()),
            "items",
        ));
    }
    for (i, id) in items.iter().enumerate() {
        validate::item_id("items", id)?;
        if items[..i].contains(id) {
            return Err(Error::rejected(
                format!("items[{i}] is there twice"),
                "items",
            ));
        }
        if store::item(conn, id)?.is_none() {
            return Err(Error::rejected(format!("there is no item {id}"), "items"));
        }
    }
    Ok(())
}

/// The block id given on the command line, which must exist.
fn existing(conn: &Connection, id: &str, field: &str) -> Result<Block> {
    get(conn, id)?.ok_or_else(|| Error::rejected(format!("there is no focus block {id}"), field))
}

/// `mc focus set [<id>]`: registers a block from `{start, end, items?}`, or changes one from
/// `{start?, end?, items?}` (items replaces the list). Times need an offset or `Z`. The end must
/// be after the start and after now: a change never ends a block (`mc focus clear` does). A
/// started block keeps its start; an over block does not change. A block may not overlap
/// another that is not over, so an on block's end moves later only up to the next block.
pub fn set(conn: &Connection, now: Timestamp, id: Option<&str>, input: Value) -> Result<Value> {
    let mut o = Obj::new(input, "")?;
    let start = time_field(&mut o, "start")?;
    let end = time_field(&mut o, "end")?;
    let items: Option<Vec<String>> = o.take("items")?;
    o.finish()?;
    if let Some(items) = &items {
        check_items(conn, items)?;
    }
    let old = match id {
        Some(id) => Some(existing(conn, id, "id")?),
        None => None,
    };
    let phase = old.as_ref().map(|b| b.state(now));
    if let (Some(b), Some(Phase::Over)) = (&old, phase) {
        return Err(refused(format!("{} is over", b.id), "state", b, now));
    }
    let (start, end) = match &old {
        None => (
            start.ok_or_else(|| Error::rejected("start is required", "start"))?,
            end.ok_or_else(|| Error::rejected("end is required", "end"))?,
        ),
        Some(b) => {
            if phase == Some(Phase::On) && start.is_some_and(|s| s != b.start) {
                return Err(refused(
                    format!("{} has started; its start cannot change", b.id),
                    "start",
                    b,
                    now,
                ));
            }
            (start.unwrap_or(b.start), end.unwrap_or(b.end))
        }
    };
    if end <= start {
        return Err(Error::rejected("end must be after start", "end"));
    }
    if end <= now {
        return Err(Error::rejected("end has passed", "end"));
    }
    let own = id.unwrap_or("");
    let others = select(
        conn,
        "ended_at IS NULL AND end_at > ?1 AND id <> ?2 AND start_at < ?3 AND end_at > ?4 \
         ORDER BY start_at LIMIT 1",
        params![now, own, end, start],
    )?;
    if let Some(other) = others.first() {
        return Err(refused(
            format!("it overlaps {}, which is not over", other.id),
            "start",
            other,
            now,
        ));
    }
    let id = match old {
        Some(b) => {
            let items = items.unwrap_or(b.items);
            conn.execute(
                "UPDATE focus_blocks SET start_at = ?1, end_at = ?2, items = ?3, updated_at = ?4 \
                 WHERE id = ?5",
                params![start, end, serde_json::to_string(&items)?, now, b.id],
            )?;
            b.id
        }
        None => {
            let n = store::get_setting(conn, SEQ_KEY)?
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                + 1;
            store::set_setting(conn, SEQ_KEY, &Value::from(n))?;
            let id = format!("F-{n}");
            conn.execute(
                "INSERT INTO focus_blocks (id, start_at, end_at, items, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![
                    id,
                    start,
                    end,
                    serde_json::to_string(&items.unwrap_or_default())?,
                    now
                ],
            )?;
            id
        }
    };
    settled(conn, now, &id)
}

/// The block as this transaction commits it (its start or end event saved, if due).
fn settled(conn: &Connection, now: Timestamp, id: &str) -> Result<Value> {
    due(conn, now)?;
    let b = existing(conn, id, "id")?;
    Ok(json!({ "focus": b.to_json(now) }))
}

/// `mc focus clear <id>`: deletes a block that has not started (`{cleared: id}`), or ends the
/// block that is on, now, by the agent, with its end event (`{focus: block}`). An over block
/// is refused.
pub fn clear(conn: &Connection, now: Timestamp, id: &str) -> Result<Value> {
    let b = existing(conn, id, "id")?;
    match b.state(now) {
        Phase::Over => Err(refused(format!("{id} is over"), "state", &b, now)),
        Phase::On => {
            end_now(conn, now, &b, "agent", None)?;
            settled(conn, now, id)
        }
        Phase::Upcoming => {
            conn.execute("DELETE FROM focus_blocks WHERE id = ?1", [id])?;
            Ok(json!({ "cleared": id }))
        }
    }
}

/// The block `mc focus add|remove` and the page's add and drop act on: the one named (which
/// must not be over), else the one on, else the next.
fn target(conn: &Connection, now: Timestamp, block: Option<&str>) -> Result<Block> {
    let b = match block {
        Some(id) => existing(conn, id, "block")?,
        None => current(conn, now)?
            .or(next(conn, now)?)
            .ok_or_else(|| Error::rejected("no focus block is on or coming", "block"))?,
    };
    if b.state(now) == Phase::Over {
        return Err(refused(format!("{} is over", b.id), "state", &b, now));
    }
    Ok(b)
}

/// Adds an item to a block (last). Already in: unchanged.
pub fn add_item(
    conn: &Connection,
    now: Timestamp,
    item: &str,
    block: Option<&str>,
) -> Result<(Block, bool)> {
    validate::item_id("itemId", item)?;
    if store::item(conn, item)?.is_none() {
        return Err(Error::rejected(
            format!("there is no item {item}"),
            "itemId",
        ));
    }
    let mut b = target(conn, now, block)?;
    if b.items.iter().any(|i| i == item) {
        return Ok((b, false));
    }
    if b.items.len() >= MAX_ITEMS {
        return Err(Error::rejected(
            format!("{} has {MAX_ITEMS} items, the most a block holds", b.id),
            "itemId",
        ));
    }
    b.items.push(item.to_string());
    save_items(conn, now, &mut b)?;
    Ok((b, true))
}

/// Removes an item from a block. Not in it: unchanged.
pub fn remove_item(
    conn: &Connection,
    now: Timestamp,
    item: &str,
    block: Option<&str>,
) -> Result<(Block, bool)> {
    validate::item_id("itemId", item)?;
    let mut b = target(conn, now, block)?;
    let before = b.items.len();
    b.items.retain(|i| i != item);
    if b.items.len() == before {
        return Ok((b, false));
    }
    save_items(conn, now, &mut b)?;
    Ok((b, true))
}

fn save_items(conn: &Connection, now: Timestamp, b: &mut Block) -> Result<()> {
    conn.execute(
        "UPDATE focus_blocks SET items = ?1, updated_at = ?2 WHERE id = ?3",
        params![serde_json::to_string(&b.items)?, now, b.id],
    )?;
    b.updated_at = now;
    Ok(())
}

/// `mc focus add|remove`'s output: `{focus, changed}`.
pub fn changed_json(conn: &Connection, now: Timestamp, b: &Block, changed: bool) -> Result<Value> {
    let mut v = settled(conn, now, &b.id)?;
    v["changed"] = json!(changed);
    Ok(v)
}

/// What `mc check` finds wrong with the blocks that the schema's CHECKs cannot see: an item
/// list that does not read, a start or end event that is not a focus event.
pub fn problems(conn: &Connection) -> Result<Vec<String>> {
    let mut p = Vec::new();
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM focus_blocks ORDER BY start_at"
    ))?;
    let rows: Vec<rusqlite::Result<Block>> = stmt.query_map([], Block::from_row)?.collect();
    let mut blocks = Vec::new();
    for (i, r) in rows.into_iter().enumerate() {
        match r {
            Ok(b) => blocks.push(b),
            Err(_) => p.push(format!("focus block {}: does not read", i + 1)),
        }
    }
    for b in &blocks {
        for (col, ev) in [("start", &b.start_event), ("end", &b.end_event)] {
            if let Some(ev) = ev {
                let t: Option<String> = conn
                    .query_row("SELECT type FROM events WHERE id = ?1", [ev], |r| r.get(0))
                    .optional()?;
                if t.as_deref() != Some("focus") {
                    p.push(format!(
                        "focus block {}: its {col} event is not a focus event",
                        b.id
                    ));
                }
            }
        }
    }
    Ok(p)
}
