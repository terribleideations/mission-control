//! Read marks (slice 19, piece 2): one mark per thread, kept by the hub, "read up to this time".
//!
//! Any device sets a thread's mark through `POST /events` type `read` while the thread is on
//! screen in a focused window ([`read_input`], [`mark`]). The mark only moves forward and is
//! never later than now. It is not an event: nothing is saved in `events`, nothing reaches the
//! agent and no device is recorded. `/state` carries each thread's mark as `readAt`, and every
//! device counts unread from it. Schema v8 made the table and marked every thread read up to
//! its newest message ([`crate::schema`]).

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::store;
use crate::validate::{self, Obj};

/// The general thread's key in `read_marks.thread` (an item's thread is keyed by its id).
pub const GENERAL: &str = "general";

/// A parsed `POST /events` body of type `read`: `{id, type: "read", itemId?, payload: {at}}`.
/// No itemId: the general thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadInput {
    pub id: String,
    pub item_id: Option<String>,
    pub at: Timestamp,
}

/// Whether a `POST /events` body is a read mark (its type is `read`).
pub fn is_read(v: &Value) -> bool {
    v.get("type").and_then(Value::as_str) == Some("read")
}

/// Reads a `read` body. Unknown keys, in the body or the payload, are refused.
pub fn read_input(v: Value) -> Result<ReadInput> {
    let mut o = Obj::new(v, "")?;
    let id: String = o.required("id")?;
    let _: String = o.required("type")?;
    let item_id = match o.take::<String>("itemId")? {
        Some(i) => Some(validate::item_id("itemId", &i)?),
        None => None,
    };
    let payload = o.take_value("payload");
    o.finish()?;
    validate::record_id(&id)?;
    let bad = || {
        Error::rejected(
            "payload is {at}: the newest message time on screen",
            "payload",
        )
    };
    let p = payload
        .as_ref()
        .and_then(Value::as_object)
        .ok_or_else(bad)?;
    if p.len() != 1 {
        return Err(bad());
    }
    let at = p
        .get("at")
        .and_then(Value::as_str)
        .ok_or_else(bad)
        .and_then(|s| {
            Timestamp::parse_input(s)
                .map_err(|_| Error::rejected("payload.at is not an RFC 3339 time", "payload.at"))
        })?;
    Ok(ReadInput { id, item_id, at })
}

/// What became of one read mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marked {
    /// The thread's mark as stored after this: `moved` when this write moved it.
    Mark {
        item_id: Option<String>,
        at: Timestamp,
        moved: bool,
    },
    /// There is no such item; nothing saved.
    Unknown(String),
}

impl Marked {
    pub fn to_json(&self) -> Value {
        match self {
            Marked::Mark { item_id, at, .. } => json!({ "read": { "itemId": item_id, "at": at } }),
            Marked::Unknown(id) => json!({
                "refused": true,
                "reason": format!("there is no item {id}"),
                "item": null,
            }),
        }
    }
}

/// A thread's mark, or None.
pub fn get(conn: &Connection, item_id: Option<&str>) -> Result<Option<Timestamp>> {
    Ok(conn
        .query_row(
            "SELECT at FROM read_marks WHERE thread = ?1",
            [item_id.unwrap_or(GENERAL)],
            |r| r.get(0),
        )
        .optional()?)
}

/// Moves a thread's mark to `at` (clamped to `now`) if that is later than the stored one, in
/// the caller's write transaction. Writes nothing when the mark would not move.
pub fn mark(conn: &Connection, now: Timestamp, input: &ReadInput) -> Result<Marked> {
    if let Some(id) = input.item_id.as_deref()
        && store::item(conn, id)?.is_none()
    {
        return Ok(Marked::Unknown(id.to_string()));
    }
    let want = input.at.min(now);
    if let Some(have) = get(conn, input.item_id.as_deref())?
        && have >= want
    {
        return Ok(Marked::Mark {
            item_id: input.item_id.clone(),
            at: have,
            moved: false,
        });
    }
    conn.execute(
        "INSERT INTO read_marks (thread, at, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT (thread) DO UPDATE SET at = excluded.at, updated_at = excluded.updated_at",
        rusqlite::params![input.item_id.as_deref().unwrap_or(GENERAL), want, now],
    )?;
    Ok(Marked::Mark {
        item_id: input.item_id.clone(),
        at: want,
        moved: true,
    })
}

/// Every mark: (item id, or None for the general thread; the mark).
pub fn all(conn: &Connection) -> Result<Vec<(Option<String>, Timestamp)>> {
    let mut stmt = conn.prepare("SELECT thread, at FROM read_marks ORDER BY thread")?;
    let rows = stmt.query_map([], |r| {
        let t: String = r.get(0)?;
        Ok(((t != GENERAL).then_some(t), r.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `mc export`'s `readMarks`: `[{thread, at}]`, `thread` being an item id or `general`.
pub fn export(conn: &Connection) -> Result<Value> {
    Ok(Value::Array(
        all(conn)?
            .into_iter()
            .map(|(t, at)| json!({ "thread": t.as_deref().unwrap_or(GENERAL), "at": at }))
            .collect(),
    ))
}

/// `mc check`: a mark whose thread names no item.
pub fn problems(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT thread FROM read_marks WHERE thread <> ?1 \
         AND thread NOT IN (SELECT id FROM items) ORDER BY thread",
    )?;
    let rows = stmt.query_map([GENERAL], |r| r.get::<_, String>(0))?;
    rows.map(|t| Ok(format!("read mark {}: no such item", t?)))
        .collect()
}
