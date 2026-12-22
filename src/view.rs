//! What the page sees: the body of `GET /state` and of every `state` event on `/stream`.
//! Defined once here; the page renders it and validates nothing (TDD section 5).
//!
//! ```text
//! {
//!   "header":   { "open", "urgent", "questions", "reviews", "todo", "doing", "unknown" }
//!               counts; unknown: outcomes the agent could not check, wherever they are
//!   "agent": { "state": "working"|"waiting"|"idle"|"down", "known", "at" } | null   from the status poller
//!   "channel":  { "state": "off"|"unconfirmed"|"working", "adapter", "pingId" }
//!   "degraded": string | null   the hub found the store damaged; writes are refused
//!   "phone":    bool            phone access is set up on this hub (the Mac page offers Pair phone)
//!   "unknown":  [Unknown]       every unresolved "Outcome unknown", item or general thread
//!   "stuck":    [EventSummary]  open events sent 3 times and never started, however old
//!   "events":   [EventSummary]  open events, and events closed in the last day, newest first
//!   "queue":    [Item]          open and doing items, in queue order (level, then rank)
//!   "deferred": [Item]          deferred items, soonest deferUntil first
//!   "waiting":  [Item]          waiting items and decided questions (waiting on the agent), one
//!                               list: check due first, then the longest in their state
//!                               (waitingSince, or the decision time). Never counted.
//!   "recentlyClosed": [Item]    closed in the last 7 days, newest first; decided questions are
//!                               in waiting instead
//!   "threads":  [ThreadSummary] every thread with messages, most recent first; the general
//!                               thread has itemId null
//!   "general":  Message | null  the general thread's last message
//!   "focus":    Focus | null    the focus block on, else the one that ended last within 12
//!                               hours (slice 18; crate::focus::view)
//! }
//!
//! ThreadSummary: { itemId, title, kind, state (null for the general thread), count, lastAt,
//! lastFrom, agentAts, readAt }. `agentAts` holds the times of the thread's newest
//! [`UNREAD_WINDOW`] messages from the agent, newest first; `readAt` is the thread's read mark
//! ([`crate::reads`]), or null: every device counts the `agentAts` after it. The page fetches a whole thread with `GET /items/:id` or
//! `GET /general`.
//! ```
//!
//! `Item` is [`crate::model::Item`] as `mc item show` prints it (`alertedAt`, `contentRev`
//! included), plus `attention`: null, `"outcome-unknown"` or `"needs-terminal"`, and
//! `attentionNote`, from the item's latest closed event ([`attention`]).
//!
//! Unknown: { itemId (null: the general thread), eventId, note, at }.

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use time::Duration;

use crate::channel::{self, EventSummary};
use crate::clock::Timestamp;
use crate::error::Result;
use crate::model::{Item, Kind, Message, MessageFrom, State, UrgencyLevel};
use crate::store;

/// How far back "Recently closed" reaches.
pub const RECENT_DAYS: i64 = 7;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Header {
    /// Items in the queue: open and doing (deferred items are not counted).
    pub open: usize,
    /// Queue items with urgency `now`.
    pub urgent: usize,
    pub questions: usize,
    pub reviews: usize,
    /// Queue items of kind `do` ("To do").
    pub todo: usize,
    pub doing: usize,
    /// Unresolved unknown outcomes ([`unknown_outcomes`]), on any item or the general thread.
    pub unknown: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateView {
    pub header: Header,
    pub agent: Option<Value>,
    pub channel: Option<Value>,
    /// Set by the hub when the store failed its integrity check: writes are refused.
    pub degraded: Option<String>,
    /// Set by the hub: phone access is set up ([`crate::phone`]).
    pub phone: bool,
    /// Set by the hub: how many shared docs, and the newest one's time ([`crate::docs`]).
    pub docs: Option<crate::docs::Summary>,
    pub unknown: Vec<Unknown>,
    pub stuck: Vec<EventSummary>,
    pub events: Vec<EventSummary>,
    pub queue: Vec<ItemView>,
    pub deferred: Vec<ItemView>,
    pub waiting: Vec<ItemView>,
    pub recently_closed: Vec<ItemView>,
    pub threads: Vec<ThreadSummary>,
    pub general: Option<Message>,
    /// Focus mode (slice 18): the block on, or the one that ended last within 12 hours, with
    /// `quiet` once it is over ([`crate::focus::view`]); null when neither.
    pub focus: Option<Value>,
}

/// An item as the page gets it: the item, and what needs the user's attention on it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    #[serde(flatten)]
    pub item: Item,
    pub attention: Option<&'static str>,
    pub attention_note: Option<String>,
    /// The pictures sent with the decision on the card ([`decision_images`]); absent for none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub decision_images: Vec<String>,
}

/// The pictures sent with an item's decision, by name: those in the payload of the decide
/// event that made it (the item's own decide event at the decision's time). A quick answer, a
/// decision from Telegram or the session, and an item with no decision have none. The items
/// table holds no pictures (TDD section 12, slice 6).
pub fn decision_images(conn: &Connection, it: &Item) -> Result<Vec<String>> {
    let Some(d) = &it.decision else {
        return Ok(Vec::new());
    };
    if d.via != crate::model::DecisionVia::Decide {
        return Ok(Vec::new());
    }
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM events WHERE item_id = ?1 AND type = 'decide' AND at = ?2 \
             ORDER BY rowid DESC LIMIT 1",
            rusqlite::params![it.id, d.at],
            |r| r.get(0),
        )
        .optional()?;
    Ok(payload
        .and_then(|p| serde_json::from_str::<serde_json::Value>(&p).ok())
        .map(|p| crate::model::payload_images(&p))
        .unwrap_or_default())
}

/// An outcome the agent could not check, still waiting for the agent to resolve it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unknown {
    /// None: the general thread.
    pub item_id: Option<String>,
    pub event_id: String,
    pub note: Option<String>,
    pub at: Timestamp,
}

/// The clearing rule for an outcome shown on an item or a thread (TDD 7, design session
/// 2026-12-02): it is the thread's latest closed event (pings aside), and it stays until a
/// later event of the same thread closes another way, or the agent closes or reopens the item
/// through `mc` after it (`settled_at`). A Reply from the user, a state change by the time or
/// by the user, and the item leaving the queue do not clear it.
const STILL_SHOWN: &str = "e.status = 'closed' AND e.type <> 'ping' \
     AND NOT EXISTS (SELECT 1 FROM events l WHERE l.status = 'closed' AND l.type <> 'ping' \
       AND l.item_id IS e.item_id \
       AND (l.closed_at > e.closed_at OR (l.closed_at = e.closed_at AND l.rowid > e.rowid))) \
     AND NOT EXISTS (SELECT 1 FROM items i WHERE i.id = e.item_id AND i.settled_at > e.closed_at)";

/// For a thread message whose event closed `unknown`: `None` while the warning still shows
/// ([`STILL_SHOWN`]); once it is resolved, what resolved it, as a message delivery: `answered`
/// when the next event of the thread to close was a reply, else `closed` (closed another way,
/// or the agent closed or reopened the item).
pub fn unknown_resolved(conn: &Connection, event_id: &str) -> Result<Option<&'static str>> {
    let still: bool = conn.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM events e WHERE e.id = ?1 AND {STILL_SHOWN})"),
        [event_id],
        |r| r.get(0),
    )?;
    if still {
        return Ok(None);
    }
    let next: Option<Option<String>> = conn
        .query_row(
            "SELECT l.outcome_kind FROM events e JOIN events l \
               ON l.item_id IS e.item_id AND l.status = 'closed' AND l.type <> 'ping' \
              AND (l.closed_at > e.closed_at OR (l.closed_at = e.closed_at AND l.rowid > e.rowid)) \
             WHERE e.id = ?1 ORDER BY l.closed_at, l.rowid LIMIT 1",
            [event_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(Some(match next.flatten().as_deref() {
        Some("replied") => "answered",
        _ => "closed",
    }))
}

/// `outcome-unknown` or `needs-terminal`, with the event's note, while [`STILL_SHOWN`] holds.
pub fn attention(conn: &Connection, it: &Item) -> Result<(Option<&'static str>, Option<String>)> {
    let sql = format!(
        "SELECT e.outcome_kind, e.outcome_note FROM events e WHERE e.item_id = ?1 \
         AND e.outcome_kind IN ('unknown', 'needs-terminal') AND {STILL_SHOWN}"
    );
    let found: Option<(String, Option<String>)> = conn
        .query_row(&sql, [&it.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match found {
        Some((k, note)) if k == "unknown" => (Some("outcome-unknown"), note),
        Some((_, note)) => (Some("needs-terminal"), note),
        None => (None, None),
    })
}

/// Every unknown outcome still shown, on any item (closed long ago included) or the general
/// thread, oldest first.
pub fn unknown_outcomes(conn: &Connection) -> Result<Vec<Unknown>> {
    let sql = format!(
        "SELECT e.item_id, e.id, e.outcome_note, e.closed_at FROM events e \
         WHERE e.outcome_kind = 'unknown' AND {STILL_SHOWN} ORDER BY e.closed_at, e.rowid"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(Unknown {
            item_id: r.get(0)?,
            event_id: r.get(1)?,
            note: r.get(2)?,
            at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn views(conn: &Connection, items: Vec<Item>) -> Result<Vec<ItemView>> {
    items
        .into_iter()
        .map(|item| {
            let (attention, attention_note) = attention(conn, &item)?;
            let decision_images = decision_images(conn, &item)?;
            Ok(ItemView {
                item,
                attention,
                attention_note,
                decision_images,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    pub item_id: Option<String>,
    pub title: Option<String>,
    pub kind: Option<Kind>,
    pub state: Option<State>,
    pub count: i64,
    pub last_at: Timestamp,
    pub last_from: MessageFrom,
    pub agent_ats: Vec<Timestamp>,
    /// The thread's read mark, kept by the hub (slice 19); null when it has none.
    pub read_at: Option<Timestamp>,
}

/// How many of a thread's newest the agent message times `/state` carries. An unread count
/// that reaches it reads as "20+".
pub const UNREAD_WINDOW: i64 = 20;

/// Every thread with messages, most recent first.
pub fn threads(conn: &Connection) -> Result<Vec<ThreadSummary>> {
    let mut stmt = conn.prepare(
        "SELECT t.item_id, i.title, i.kind, i.state, t.n, t.at, t.sender FROM ( \
           SELECT item_id, at, sender, rowid AS seq, \
             COUNT(*) OVER (PARTITION BY item_id) AS n, \
             ROW_NUMBER() OVER (PARTITION BY item_id ORDER BY at DESC, rowid DESC) AS r \
           FROM messages) t \
         LEFT JOIN items i ON i.id = t.item_id \
         WHERE t.r = 1 ORDER BY t.at DESC, t.seq DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ThreadSummary {
            item_id: r.get(0)?,
            title: r.get(1)?,
            kind: r.get(2)?,
            state: r.get(3)?,
            count: r.get(4)?,
            last_at: r.get(5)?,
            last_from: r.get(6)?,
            agent_ats: Vec::new(),
            read_at: None,
        })
    })?;
    let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stmt = conn.prepare(
        "SELECT item_id, at FROM ( \
           SELECT item_id, at, rowid AS seq, \
             ROW_NUMBER() OVER (PARTITION BY item_id ORDER BY at DESC, rowid DESC) AS r \
           FROM messages WHERE sender = 'chief-of-staff') \
         WHERE r <= ?1 ORDER BY item_id, at DESC, seq DESC",
    )?;
    let mut recent: std::collections::HashMap<Option<String>, Vec<Timestamp>> =
        std::collections::HashMap::new();
    for row in stmt.query_map([UNREAD_WINDOW], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (item, at): (Option<String>, Timestamp) = row?;
        recent.entry(item).or_default().push(at);
    }
    let mut marks: std::collections::HashMap<Option<String>, Timestamp> =
        crate::reads::all(conn)?.into_iter().collect();
    for t in &mut out {
        t.agent_ats = recent.remove(&t.item_id).unwrap_or_default();
        t.read_at = marks.remove(&t.item_id);
    }
    Ok(out)
}

/// Builds the view. Call inside one read transaction ([`crate::Store::read`]).
pub fn state(conn: &Connection, now: Timestamp) -> Result<StateView> {
    let (mut deferred, queue): (Vec<Item>, Vec<Item>) = store::queue(conn)?
        .into_iter()
        .partition(|it| it.state == State::Deferred);
    deferred.sort_by(|a, b| a.defer_until.cmp(&b.defer_until).then(a.id.cmp(&b.id)));
    let count = |f: &dyn Fn(&Item) -> bool| queue.iter().filter(|it| f(it)).count();
    let unknown = unknown_outcomes(conn)?;
    let header = Header {
        open: queue.len(),
        urgent: count(&|it| it.urgency.level == UrgencyLevel::Now),
        questions: count(&|it| it.kind == Kind::Question),
        reviews: count(&|it| it.kind == Kind::Review),
        todo: count(&|it| it.kind == Kind::Do),
        doing: count(&|it| it.state == State::Doing),
        unknown: unknown.len(),
    };
    // A decided question waits on the agent: it is in Waiting, not Recently closed, until he
    // closes it with a receipt.
    let recently_closed: Vec<Item> =
        store::closed_since(conn, now.minus(Duration::days(RECENT_DAYS)))?
            .into_iter()
            .filter(|it| it.state != State::Decided)
            .collect();
    let mut waiting = crate::ops::items_in_state(conn, State::Waiting, now)?;
    waiting.extend(store::decided(conn)?);
    crate::ops::sort_waiting(&mut waiting, now);
    let events = channel::recent_events(conn, now)?;
    let stuck = channel::stuck_events(conn)?
        .into_iter()
        .map(EventSummary::from)
        .collect();
    Ok(StateView {
        header,
        agent: channel::agent_view(conn)?,
        channel: Some(serde_json::to_value(channel::channel_view(conn)?)?),
        degraded: None,
        phone: false,
        docs: None,
        unknown,
        stuck,
        events,
        queue: views(conn, queue)?,
        deferred: views(conn, deferred)?,
        waiting: views(conn, waiting)?,
        recently_closed: views(conn, recently_closed)?,
        threads: threads(conn)?,
        general: store::general_thread(conn)?.pop(),
        focus: crate::focus::view(conn, now)?,
    })
}
