//! `mc snapshot`: what the agent reads after a compaction.
//!
//! - `queue`: items in the queue (open, doing, deferred), in queue order (level first, then
//!   rank inside the level), with who blocks them and `levelSetBy: "user"` when the user set
//!   the level (the agent does not change it back).
//! - `events`: every event that is not closed, oldest first, with its status.
//! - `started`: events claimed but never closed (the agent was cut off mid-action). Settle these
//!   first.
//! - `stuck`: events the hub stopped resending.
//! - `decided`: questions the user decided that wait for the agent, oldest decision first.
//! - `waiting`: waiting items in the brief form, one line each, without notes
//!   (`<id> | <title> | on: <waitingOn> | check: <date> (<left>) | <age>`; [`crate::ops::brief`]),
//!   due first, then the longest waiting. The date is the user's, and `<left>` is `due`, `today`,
//!   `1 day` or `N days` in his zone.
//! - `tz`: only when the user's zone could not be read (`UTC (local zone unknown)`).
//! - `due`: the ids of waiting items whose `checkAt` has passed. Check each live.
//! - `channel`: `{state: off|unconfirmed|working, adapter, pingId}`.

use std::collections::HashMap;

use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::clock::{Timestamp, Zone};
use crate::error::Result;
use crate::model::{Decision, Event, EventStatus, EventType, Kind, State, UrgencyLevel};
use crate::store;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntry {
    pub id: String,
    pub kind: Kind,
    pub state: State,
    pub title: String,
    pub urgency_level: UrgencyLevel,
    pub verified_at: Option<Timestamp>,
    /// Open items whose `blocks` points here.
    pub blocked_by: Vec<String>,
    /// `user` when the user set the level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_set_by: Option<crate::model::SetBy>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventEntry {
    pub id: String,
    pub at: Timestamp,
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub item_id: Option<String>,
    pub status: EventStatus,
    pub send_count: i64,
    pub stuck: bool,
    pub started_at: Option<Timestamp>,
}

impl From<&Event> for EventEntry {
    fn from(e: &Event) -> Self {
        EventEntry {
            id: e.id.clone(),
            at: e.at,
            event_type: e.event_type,
            item_id: e.item_id.clone(),
            status: e.status,
            send_count: e.send_count,
            stuck: e.stuck,
            started_at: e.started_at,
        }
    }
}

/// A decided question, waiting for the agent to act on the decision.
#[derive(Debug, Serialize)]
pub struct DecidedEntry {
    pub id: String,
    pub title: String,
    pub decision: Option<Decision>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub queue: Vec<QueueEntry>,
    pub events: Vec<EventEntry>,
    pub started: Vec<EventEntry>,
    pub stuck: Vec<EventEntry>,
    pub decided: Vec<DecidedEntry>,
    pub waiting: Vec<String>,
    pub due: Vec<String>,
    pub channel: Value,
    /// Focus mode (slice 18): the block on, else the next, else null.
    pub focus: Value,
    /// Only when the user's zone could not be read: the dates in `waiting` are UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
}

/// The snapshot at `now`, its dates in `zone` (the user's, which only a single-threaded
/// process can read: `mc` reads it at start).
pub fn snapshot_at(conn: &Connection, now: Timestamp, zone: Zone) -> Result<Snapshot> {
    let waiting_items = crate::ops::items_in_state(conn, State::Waiting, now)?;
    let items = store::queue(conn)?;
    let mut blocked_by: HashMap<String, Vec<String>> = HashMap::new();
    for it in &items {
        if let Some(target) = &it.blocks {
            blocked_by
                .entry(target.clone())
                .or_default()
                .push(it.id.clone());
        }
    }
    let queue = items
        .iter()
        .map(|it| QueueEntry {
            id: it.id.clone(),
            kind: it.kind,
            state: it.state,
            title: it.title.clone(),
            urgency_level: it.urgency.level,
            verified_at: it.verified_at,
            blocked_by: blocked_by.remove(&it.id).unwrap_or_default(),
            level_set_by: it.urgency.set_by,
        })
        .collect();

    let events = store::open_events(conn)?;
    Ok(Snapshot {
        queue,
        started: events
            .iter()
            .filter(|e| e.status == EventStatus::Started)
            .map(EventEntry::from)
            .collect(),
        stuck: events
            .iter()
            .filter(|e| e.stuck)
            .map(EventEntry::from)
            .collect(),
        events: events.iter().map(EventEntry::from).collect(),
        decided: store::decided(conn)?
            .into_iter()
            .map(|it| DecidedEntry {
                id: it.id,
                title: it.title,
                decision: it.decision,
            })
            .collect(),
        focus: crate::focus::status_block(conn, now)?,
        waiting: waiting_items
            .iter()
            .map(|it| crate::ops::brief(it, now, zone))
            .collect(),
        due: waiting_items
            .iter()
            .filter(|it| crate::ops::check_due(it, now))
            .map(|it| it.id.clone())
            .collect(),
        channel: serde_json::to_value(crate::channel::channel_view(conn)?)?,
        tz: (zone == Zone::Unknown).then(|| "UTC (local zone unknown)".to_string()),
    })
}
