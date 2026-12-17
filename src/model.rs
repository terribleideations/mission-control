//! The data model (TDD section 5): enums for every closed set of values, and the record shapes.
//!
//! Every enum's wire and storage spelling is written once, in the `str_enum!` table below. The
//! same table produces serde, rusqlite and the SQL `CHECK` lists, so Rust, JSON and SQLite agree.

use std::fmt;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::clock::Timestamp;

macro_rules! str_enum {
    ($(#[$m:meta])* pub enum $name:ident { $($var:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($var),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$var),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$var => $s),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some($name::$var),)+ _ => None }
            }

            /// `'a','b','c'`, for a SQL `IN (...)` list.
            pub fn sql_list() -> String {
                Self::ALL.iter().map(|v| format!("'{}'", v.as_str())).collect::<Vec<_>>().join(",")
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                $name::parse(&s).ok_or_else(|| {
                    let all: Vec<&str> = $name::ALL.iter().map(|v| v.as_str()).collect();
                    serde::de::Error::custom(format!(
                        "unknown {}, expected one of {}", stringify!($name), all.join(", ")
                    ))
                })
            }
        }

        impl crate::validate::Expected for $name {
            fn expected() -> String {
                let all: Vec<&str> = $name::ALL.iter().map(|v| v.as_str()).collect();
                format!("one of {}", all.join(", "))
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::from(self.as_str()))
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                let s = value.as_str()?;
                $name::parse(s).ok_or_else(|| {
                    FromSqlError::Other(format!("invalid {}", stringify!($name)).into())
                })
            }
        }
    };
}

str_enum! {
    /// Decides which action a card shows.
    pub enum Kind { Question => "question", Review => "review", Do => "do" }
}

impl Kind {
    /// The id prefix: `Q-41`, `R-42`, `D-43`.
    pub fn id_prefix(self) -> &'static str {
        match self {
            Kind::Question => "Q",
            Kind::Review => "R",
            Kind::Do => "D",
        }
    }
}

str_enum! {
    pub enum State {
        Open => "open",
        Doing => "doing",
        Decided => "decided",
        Done => "done",
        Deferred => "deferred",
        Dropped => "dropped",
        Withdrawn => "withdrawn",
        Waiting => "waiting",
    }
}

impl State {
    /// Closed states: `closed_at` is set and the item is out of the ranked queue
    /// (impl-notes: done, dropped, withdrawn, and decided).
    pub const CLOSED: &'static [State] = &[
        State::Decided,
        State::Done,
        State::Dropped,
        State::Withdrawn,
    ];

    pub fn is_closed(self) -> bool {
        Self::CLOSED.contains(&self)
    }

    pub fn closed_sql_list() -> String {
        Self::CLOSED
            .iter()
            .map(|v| format!("'{}'", v.as_str()))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The states that hold a place in the ranked queue: open, doing and deferred (a deferred
    /// item keeps its rank). Waiting and closed items are out of it; their rank is
    /// meaningless.
    pub const QUEUED: &'static [State] = &[State::Open, State::Doing, State::Deferred];

    pub fn in_queue(self) -> bool {
        Self::QUEUED.contains(&self)
    }

    pub fn queued_sql_list() -> String {
        Self::QUEUED
            .iter()
            .map(|v| format!("'{}'", v.as_str()))
            .collect::<Vec<_>>()
            .join(",")
    }
}

str_enum! {
    /// The item's level. Up next is ordered by level first, then by rank inside the level
    /// (slice 7). Only `now` set by the agent interrupts the user.
    pub enum UrgencyLevel {
        Now => "now",
        Today => "today",
        Whenever => "whenever",
        Eventually => "eventually",
    }
}

impl UrgencyLevel {
    /// Its place in the queue order: now first, eventually last.
    pub fn order(self) -> i64 {
        match self {
            UrgencyLevel::Now => 0,
            UrgencyLevel::Today => 1,
            UrgencyLevel::Whenever => 2,
            UrgencyLevel::Eventually => 3,
        }
    }

    /// The SQL expression ordering `urgency_level` as [`UrgencyLevel::order`] does.
    pub fn order_sql() -> String {
        let arms: Vec<String> = UrgencyLevel::ALL
            .iter()
            .map(|l| format!("WHEN '{}' THEN {}", l.as_str(), l.order()))
            .collect();
        format!("CASE urgency_level {} END", arms.join(" "))
    }
}

/// Who set an item's level, when it was the user (slice 7): `setBy: "user"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetBy {
    User,
}

str_enum! {
    pub enum EventType {
        Message => "message",
        Decide => "decide",
        Start => "start",
        Putback => "putback",
        Done => "done",
        Later => "later",
        Drop => "drop",
        Add => "add",
        Ping => "ping",
        Reopen => "reopen",
        Rank => "rank",
        Bring => "bring",
        Focus => "focus",
    }
}

impl EventType {
    /// Whether a stored event's `itemId` is required (true), forbidden (false), or optional
    /// (None). An add event records the item it created; the hub sets it, never the page.
    pub fn item_id_rule(self) -> Option<bool> {
        match self {
            EventType::Ping | EventType::Focus => Some(false),
            EventType::Message => None,
            _ => Some(true),
        }
    }

    /// Whether a stored event may have no device: the hub's own events. A ping never has one;
    /// a focus event has none when the clock made it, and the user's device for their End.
    pub fn device_optional(self) -> bool {
        matches!(self, EventType::Ping | EventType::Focus)
    }
}

str_enum! {
    pub enum EventStatus {
        New => "new",
        Delivered => "delivered",
        Started => "started",
        Closed => "closed",
    }
}

str_enum! {
    pub enum OutcomeKind {
        Replied => "replied",
        Applied => "applied",
        Declined => "declined",
        NeedsTerminal => "needs-terminal",
        Unknown => "unknown",
    }
}

str_enum! {
    pub enum DecisionVia {
        Option => "option",
        Decide => "decide",
        Telegram => "telegram",
        Session => "session",
    }
}

str_enum! {
    pub enum Device { Mac => "mac", Phone => "phone" }
}

str_enum! {
    pub enum AddedBy { Agent => "chief-of-staff", User => "user" }
}

str_enum! {
    pub enum MessageFrom { User => "user", Agent => "chief-of-staff" }
}

str_enum! {
    /// Who holds a session token: the Mac browser or the phone.
    pub enum ClientKind { Mac => "mac", Phone => "phone" }
}

str_enum! {
    /// Who makes a state change (Appendix A, column "By"). Not stored.
    pub enum Actor { User => "user", Agent => "agent", Time => "time" }
}

// ---------------------------------------------------------------------------------------------
// Records

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Urgency {
    pub level: UrgencyLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `user` when the user set the level (the card's menu, or a drop under another header);
    /// absent when the agent did. The agent setting the level clears it.
    #[serde(default, rename = "setBy", skip_serializing_if = "Option::is_none")]
    pub set_by: Option<SetBy>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
}

impl Source {
    pub fn is_empty(&self) -> bool {
        self.session.is_none() && self.ticket.is_none()
    }
}

/// A quick answer on a question.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuickOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub text: String,
    pub at: Timestamp,
    pub via: DecisionVia,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub why: String,
    pub urgency: Urgency,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Source::is_empty")]
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<Timestamp>,
    pub added_by: AddedBy,
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer_until: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    // question only
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<QuickOption>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    // impl-notes extras
    pub rank: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerted_at: Option<Timestamp>,
    /// `do` only: "Needs you in the terminal" (TDD 7, "A refusal is visible, not silent").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Terminal>,
    /// The event that last set the state: the user's action, or the event an `mc` write
    /// answered. None when the time or an `mc` write without `--answers` set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_event: Option<String>,
    /// When the agent last closed or reopened the item through `mc item close`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<Timestamp>,
    /// Waiting only (slice 5): who or what the item waits on, and what brings it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// The date to look again. Nothing happens by itself when it passes: the row says "check
    /// due" and `mc snapshot` lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_at: Option<Timestamp>,
    /// When the item last went to waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<Timestamp>,
    /// The content revision: bumped by the store on every change to what the card shows or to
    /// the state, never on rank. Read-only; a decision names the revision the user saw.
    #[serde(default = "first_rev")]
    pub content_rev: i64,
}

fn first_rev() -> i64 {
    1
}

/// Where the user must act in a terminal: the session to open, the command that opens it, and
/// the exact sentence to type there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terminal {
    pub session: String,
    pub command: String,
    pub sentence: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub kind: OutcomeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub at: Timestamp,
    /// Absent only on the hub's own events: a `ping`, and a `focus` event made by the clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    #[serde(rename = "type")]
    pub event_type: EventType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// message `{text}`, later `{until}`, decide `{optionId}`, `{text}` or neither (pictures may go with words or alone), add `{title, note?}`,
    /// rank as `move_in_queue` saves it, otherwise `{}`. A reopen, putback, start or later
    /// that undoes a user action (⌘Z) also carries `undoes`, that action's event id.
    #[serde(default = "empty_object")]
    pub payload: Value,
    pub status: EventStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    // delivery bookkeeping
    #[serde(default)]
    pub send_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sent_at: Option<Timestamp>,
    #[serde(default)]
    pub stuck: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<Timestamp>,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub at: Timestamp,
    pub from: MessageFrom,
    /// None: the general thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relayed_from: Option<String>,
    /// The user's message or decide event this message records (user messages only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    /// The pictures it carries: names in `uploads/` ([`crate::uploads`]), in order. Stored as a
    /// JSON array, NULL when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

/// A paired device. The token hash is never part of this shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub client: ClientKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<Timestamp>,
}

// ---------------------------------------------------------------------------------------------
// Event payload shapes

/// Checks an event's payload against its type. Returns the problem, if any.
/// The picture names a message or decide event's payload carries (`images`), in order; none
/// for any other payload.
pub fn payload_images(payload: &Value) -> Vec<String> {
    payload
        .get("images")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn payload_problem(t: EventType, payload: &Value) -> Option<String> {
    let Some(obj) = payload.as_object() else {
        return Some("payload is not an object".into());
    };
    let is_str = |k: &str| obj.get(k).is_some_and(Value::is_string);
    let only = |keys: &[&str]| obj.keys().all(|k| keys.contains(&k.as_str()));
    // Pictures (slice 6): a list of names, absent for none.
    let images_ok = obj.get("images").is_none_or(|v| {
        v.as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string))
    });
    // Voice (slice 15): a message or decide sent while the device's Voice switch was on says
    // so with `voice: true`; absent when off, and never false.
    let voice_ok = obj.get("voice").is_none_or(|v| v == &Value::Bool(true));
    // ⌘Z (focus-undo part B): the event a reopen, putback, start or later undoes.
    let undoes_ok = obj.get("undoes").is_none_or(Value::is_string);
    let ok = match t {
        EventType::Message => {
            is_str("text") && only(&["text", "images", "voice"]) && images_ok && voice_ok
        }
        EventType::Later => {
            only(&["until", "undoes"])
                && undoes_ok
                && obj
                    .get("until")
                    .and_then(Value::as_str)
                    .is_some_and(|s| Timestamp::parse_stored(s).is_ok())
        }
        // An option, words (with pictures), or neither (Decide on an empty box: the user's
        // latest messages are the decision), pictures alone included.
        EventType::Decide => {
            voice_ok
                && ((is_str("optionId") && only(&["optionId", "voice"]))
                    || (is_str("text") && only(&["text", "images", "voice"]) && images_ok)
                    || (only(&["images", "voice"]) && images_ok))
        }
        EventType::Add => {
            is_str("title")
                && only(&["title", "note"])
                && obj.get("note").is_none_or(Value::is_string)
        }
        // As the page sends it ({before | after, level?} or {level}), or as saved with where it
        // came from (slice 7 adds the level and the level it left). Moves saved before moves
        // by neighbour name a `position` instead; they stay valid.
        EventType::Rank => {
            let pos = |k: &str| obj.get(k).and_then(Value::as_i64).is_some_and(|n| n >= 1);
            let level = |k: &str| {
                obj.get(k)
                    .is_none_or(|v| v.as_str().and_then(UrgencyLevel::parse).is_some())
            };
            let id_or_null = |k: &str| obj.get(k).is_none_or(|v| v.is_null() || v.is_string());
            let place = ["position", "before", "after"]
                .iter()
                .filter(|k| obj.contains_key(**k))
                .count();
            (place == 1 || (place == 0 && obj.contains_key("level")))
                && only(&[
                    "position",
                    "before",
                    "after",
                    "level",
                    "levelFrom",
                    "from",
                    "to",
                    "above",
                    "below",
                ])
                && obj.get("position").is_none_or(|_| pos("position"))
                && ["before", "after"]
                    .iter()
                    .all(|k| obj.get(*k).is_none_or(Value::is_string))
                && level("level")
                && level("levelFrom")
                && obj.get("from").is_none_or(|_| pos("from"))
                && obj.get("to").is_none_or(|_| pos("to"))
                && id_or_null("above")
                && id_or_null("below")
        }
        EventType::Start | EventType::Putback | EventType::Reopen => only(&["undoes"]) && undoes_ok,
        // As saved (slice 18): a start `{phase, block, start, end, items}`, an end
        // `{phase, block, by, items, left}`. The page's own forms ({end}, {add}, {drop}) are
        // read by `actions::read_event` and never saved as they come.
        EventType::Focus => {
            let ids = |k: &str| {
                obj.get(k)
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().all(Value::is_string))
            };
            let time = |k: &str| {
                obj.get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| Timestamp::parse_stored(s).is_ok())
            };
            is_str("block")
                && ids("items")
                && match obj.get("phase").and_then(Value::as_str) {
                    Some("start") => {
                        only(&["phase", "block", "start", "end", "items"])
                            && time("start")
                            && time("end")
                    }
                    Some("end") => {
                        only(&["phase", "block", "by", "items", "left"])
                            && ids("left")
                            && matches!(
                                obj.get("by").and_then(Value::as_str),
                                Some("clock" | "user" | "agent")
                            )
                    }
                    _ => false,
                }
        }
        _ => obj.is_empty(),
    };
    (!ok).then(|| format!("payload does not fit type {t}"))
}

// ---------------------------------------------------------------------------------------------
// Rows

pub const ITEM_COLUMNS: &str = "id, kind, title, why, urgency_level, urgency_reason, links, \
    deadline, source_session, source_ticket, verified_at, added_by, version, blocks, created_at, \
    updated_at, state, defer_until, receipt, ask, recommendation, options, unlocks, \
    decision_text, decision_at, decision_via, rank, urgency_by_user, closed_at, note, alerted_at, terminal, \
    state_event, settled_at, waiting_on, check_at, waiting_since";

/// [`ITEM_COLUMNS`] plus the columns only the store writes. Every item read selects these.
pub const ITEM_SELECT: &str = "id, kind, title, why, urgency_level, urgency_reason, links, \
    deadline, source_session, source_ticket, verified_at, added_by, version, blocks, created_at, \
    updated_at, state, defer_until, receipt, ask, recommendation, options, unlocks, \
    decision_text, decision_at, decision_via, rank, urgency_by_user, closed_at, note, alerted_at, terminal, \
    state_event, settled_at, waiting_on, check_at, waiting_since, content_rev";

fn json_col<T: serde::de::DeserializeOwned>(row: &Row<'_>, col: &str) -> rusqlite::Result<T> {
    let s: String = row.get(col)?;
    serde_json::from_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

impl Item {
    /// A deferral whose time has come: it is open now, even before a write stores that.
    pub fn deferral_due(&self, now: Timestamp) -> bool {
        self.state == State::Deferred && self.defer_until.is_some_and(|d| d <= now)
    }

    /// The state as every rule judges it at `now` ([`Item::deferral_due`] items are open).
    pub fn state_at(&self, now: Timestamp) -> State {
        if self.deferral_due(now) {
            State::Open
        } else {
            self.state
        }
    }

    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Item> {
        let decision = match (
            row.get::<_, Option<String>>("decision_text")?,
            row.get::<_, Option<Timestamp>>("decision_at")?,
            row.get::<_, Option<DecisionVia>>("decision_via")?,
        ) {
            (Some(text), Some(at), Some(via)) => Some(Decision { text, at, via }),
            _ => None,
        };
        let options: Option<String> = row.get("options")?;
        let options = options
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
        Ok(Item {
            id: row.get("id")?,
            kind: row.get("kind")?,
            title: row.get("title")?,
            why: row.get("why")?,
            urgency: Urgency {
                level: row.get("urgency_level")?,
                reason: row.get("urgency_reason")?,
                set_by: row
                    .get::<_, bool>("urgency_by_user")?
                    .then_some(SetBy::User),
            },
            links: json_col(row, "links")?,
            deadline: row.get("deadline")?,
            source: Source {
                session: row.get("source_session")?,
                ticket: row.get("source_ticket")?,
            },
            verified_at: row.get("verified_at")?,
            added_by: row.get("added_by")?,
            version: row.get("version")?,
            blocks: row.get("blocks")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            state: row.get("state")?,
            defer_until: row.get("defer_until")?,
            receipt: row.get("receipt")?,
            ask: row.get("ask")?,
            recommendation: row.get("recommendation")?,
            options,
            unlocks: row.get("unlocks")?,
            decision,
            rank: row.get("rank")?,
            closed_at: row.get("closed_at")?,
            note: row.get("note")?,
            alerted_at: row.get("alerted_at")?,
            terminal: row
                .get::<_, Option<String>>("terminal")?
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
            state_event: row.get("state_event")?,
            settled_at: row.get("settled_at")?,
            waiting_on: row.get("waiting_on")?,
            check_at: row.get("check_at")?,
            waiting_since: row.get("waiting_since")?,
            content_rev: row.get("content_rev")?,
        })
    }

    /// Inserts this item as is. Validation is the caller's job; the schema's CHECK constraints
    /// still apply.
    pub fn insert(&self, conn: &Connection) -> rusqlite::Result<()> {
        self.write_row(conn, "")
    }

    /// Writes every column of this item over the stored row with the same id (an upsert, so
    /// the row is updated in place and nothing that references it is touched).
    pub fn save(&self, conn: &Connection) -> rusqlite::Result<()> {
        let set: Vec<String> = ITEM_COLUMNS
            .split(',')
            .map(str::trim)
            .filter(|c| *c != "id")
            .map(|c| format!("{c} = excluded.{c}"))
            .collect();
        self.write_row(
            conn,
            &format!(" ON CONFLICT(id) DO UPDATE SET {}", set.join(", ")),
        )
    }

    fn write_row(&self, conn: &Connection, tail: &str) -> rusqlite::Result<()> {
        let links = serde_json::to_string(&self.links).expect("links serialize");
        let options = self
            .options
            .as_ref()
            .map(|o| serde_json::to_string(o).expect("options serialize"));
        let terminal = self
            .terminal
            .as_ref()
            .map(|t| serde_json::to_string(t).expect("terminal serializes"));
        let d = self.decision.as_ref();
        conn.execute(
            &format!(
                "INSERT INTO items ({ITEM_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, \
                 ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, \
                 ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37){tail}"
            ),
            params![
                self.id,
                self.kind,
                self.title,
                self.why,
                self.urgency.level,
                self.urgency.reason,
                links,
                self.deadline,
                self.source.session,
                self.source.ticket,
                self.verified_at,
                self.added_by,
                self.version,
                self.blocks,
                self.created_at,
                self.updated_at,
                self.state,
                self.defer_until,
                self.receipt,
                self.ask,
                self.recommendation,
                options,
                self.unlocks,
                d.map(|d| d.text.clone()),
                d.map(|d| d.at),
                d.map(|d| d.via),
                self.rank,
                self.urgency.set_by.is_some(),
                self.closed_at,
                self.note,
                self.alerted_at,
                terminal,
                self.state_event,
                self.settled_at,
                self.waiting_on,
                self.check_at,
                self.waiting_since,
            ],
        )?;
        Ok(())
    }
}

pub const EVENT_COLUMNS: &str = "id, at, device, type, item_id, payload, status, outcome_kind, \
    outcome_note, outcome_at, send_count, last_sent_at, stuck, started_at, closed_at";

impl Event {
    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Event> {
        let outcome = match (
            row.get::<_, Option<OutcomeKind>>("outcome_kind")?,
            row.get::<_, Option<Timestamp>>("outcome_at")?,
        ) {
            (Some(kind), Some(at)) => Some(Outcome {
                kind,
                note: row.get("outcome_note")?,
                at,
            }),
            _ => None,
        };
        Ok(Event {
            id: row.get("id")?,
            at: row.get("at")?,
            device: row.get("device")?,
            event_type: row.get("type")?,
            item_id: row.get("item_id")?,
            payload: json_col(row, "payload")?,
            status: row.get("status")?,
            outcome,
            send_count: row.get("send_count")?,
            last_sent_at: row.get("last_sent_at")?,
            stuck: row.get("stuck")?,
            started_at: row.get("started_at")?,
            closed_at: row.get("closed_at")?,
        })
    }

    /// Validates the event ([`crate::validate::event`]: payload per type, limits, secret
    /// scan) and stores it. Every writer of events (the hub, `mc`) goes through here.
    pub fn insert(&self, conn: &Connection) -> crate::Result<()> {
        crate::validate::event(self)?;
        let o = self.outcome.as_ref();
        conn.execute(
            &format!(
                "INSERT INTO events ({EVENT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, \
                 ?9, ?10, ?11, ?12, ?13, ?14, ?15)"
            ),
            params![
                self.id,
                self.at,
                self.device,
                self.event_type,
                self.item_id,
                self.payload.to_string(),
                self.status,
                o.map(|o| o.kind),
                o.and_then(|o| o.note.clone()),
                o.map(|o| o.at),
                self.send_count,
                self.last_sent_at,
                self.stuck,
                self.started_at,
                self.closed_at,
            ],
        )?;
        Ok(())
    }
}

pub const MESSAGE_COLUMNS: &str =
    "id, at, sender, item_id, text, answers, relayed_from, event_id, images";

impl Message {
    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Message> {
        Ok(Message {
            id: row.get("id")?,
            at: row.get("at")?,
            from: row.get("sender")?,
            item_id: row.get("item_id")?,
            text: row.get("text")?,
            answers: row.get("answers")?,
            relayed_from: row.get("relayed_from")?,
            event_id: row.get("event_id")?,
            images: images_from_sql(row.get("images")?)?,
        })
    }

    /// Validates the message ([`crate::validate::message`]) and stores it.
    ///
    /// A message with `answers` is the agent's reply to an event: the event must exist, belong
    /// to the same thread (the same item, or both the general thread), and not be closed yet.
    /// The event is closed as `replied` right after the insert. Answering requires an open
    /// transaction (refused in autocommit mode), so the reply and the close commit together or
    /// not at all.
    pub fn insert(&self, conn: &Connection) -> crate::Result<()> {
        use crate::Error;
        crate::validate::message(self)?;
        if let Some(ev) = &self.answers {
            // The reply and the event's close are two statements; only a transaction makes
            // them one change. Outside one, the reply could commit and the close fail.
            if conn.is_autocommit() {
                return Err(Error::other(
                    "internal: a reply that answers an event must be written in a transaction",
                ));
            }
            if self.from != MessageFrom::Agent {
                return Err(Error::rejected(
                    "only the agent's replies answer an event",
                    "answers",
                ));
            }
            let found: Option<(Option<String>, String)> = conn
                .query_row(
                    "SELECT item_id, status FROM events WHERE id = ?1",
                    [ev],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((item_id, status)) = found else {
                return Err(Error::rejected(
                    "answers an event that does not exist",
                    "answers",
                ));
            };
            if item_id != self.item_id {
                return Err(Error::rejected(
                    "answers an event from another thread",
                    "answers",
                ));
            }
            if status == "closed" {
                return Err(Error::rejected(
                    "answers an event that is already closed",
                    "answers",
                ));
            }
        }
        conn.execute(
            &format!(
                "INSERT INTO messages ({MESSAGE_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
            ),
            params![
                self.id,
                self.at,
                self.from,
                self.item_id,
                self.text,
                self.answers,
                self.relayed_from,
                self.event_id,
                images_to_sql(&self.images),
            ],
        )?;
        if let Some(ev) = &self.answers {
            let closed = crate::channel::finish(conn, self.at, ev, OutcomeKind::Replied, None)?;
            if !closed {
                return Err(crate::Error::other(
                    "internal: the answered event did not close",
                ));
            }
        }
        Ok(())
    }
}

/// `messages.images`: NULL for none, else a JSON array of names.
fn images_to_sql(images: &[String]) -> Option<String> {
    (!images.is_empty()).then(|| serde_json::to_string(images).expect("strings serialize"))
}

fn images_from_sql(v: Option<String>) -> rusqlite::Result<Vec<String>> {
    match v {
        None => Ok(Vec::new()),
        Some(s) => serde_json::from_str(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        }),
    }
}

/// Never includes `token_hash`.
pub const SESSION_COLUMNS: &str = "id, client, label, created_at, last_seen_at, revoked_at";

impl Session {
    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Session> {
        Ok(Session {
            id: row.get("id")?,
            client: row.get("client")?,
            label: row.get("label")?,
            created_at: row.get("created_at")?,
            last_seen_at: row.get("last_seen_at")?,
            revoked_at: row.get("revoked_at")?,
        })
    }

    pub fn insert(&self, conn: &Connection, token_hash: &str) -> rusqlite::Result<()> {
        conn.execute(
            &format!("INSERT INTO sessions ({SESSION_COLUMNS}, token_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![
                self.id,
                self.client,
                self.label,
                self.created_at,
                self.last_seen_at,
                self.revoked_at,
                token_hash,
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enums_round_trip_by_their_tdd_spelling() {
        assert_eq!(
            serde_json::to_value(OutcomeKind::NeedsTerminal).unwrap(),
            json!("needs-terminal")
        );
        assert_eq!(
            serde_json::to_value(EventType::Putback).unwrap(),
            json!("putback")
        );
        assert_eq!(serde_json::to_value(Kind::Do).unwrap(), json!("do"));
        for k in State::ALL {
            let v = serde_json::to_value(k).unwrap();
            assert_eq!(serde_json::from_value::<State>(v).unwrap(), *k);
        }
        assert!(serde_json::from_value::<State>(json!("Open")).is_err());
        assert!(serde_json::from_value::<Kind>(json!("task")).is_err());
    }

    #[test]
    fn item_fields_are_camel_case() {
        let t = Timestamp::parse_input("2026-12-02T10:00:00Z").unwrap();
        let item = Item {
            id: "Q-1".into(),
            kind: Kind::Question,
            title: "t".into(),
            why: "w".into(),
            urgency: Urgency {
                level: UrgencyLevel::Now,
                reason: None,
                set_by: None,
            },
            links: vec![],
            deadline: None,
            source: Source::default(),
            verified_at: Some(t),
            added_by: AddedBy::Agent,
            version: 1,
            blocks: None,
            created_at: t,
            updated_at: t,
            state: State::Deferred,
            defer_until: Some(t),
            receipt: None,
            ask: Some("a".into()),
            recommendation: None,
            options: None,
            unlocks: None,
            decision: None,
            rank: 1,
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
        let v = serde_json::to_value(&item).unwrap();
        for k in [
            "verifiedAt",
            "addedBy",
            "deferUntil",
            "createdAt",
            "updatedAt",
        ] {
            assert!(v.get(k).is_some(), "{k} missing in {v}");
        }
        assert_eq!(serde_json::from_value::<Item>(v).unwrap(), item);
    }

    #[test]
    fn payload_shapes() {
        assert!(payload_problem(EventType::Message, &json!({"text": "hi"})).is_none());
        assert!(payload_problem(EventType::Message, &json!({})).is_some());
        assert!(payload_problem(EventType::Decide, &json!({"optionId": "a"})).is_none());
        assert!(payload_problem(EventType::Decide, &json!({"text": "yes"})).is_none());
        assert!(payload_problem(EventType::Decide, &json!({})).is_none());
        assert!(payload_problem(EventType::Decide, &json!({"images": []})).is_some());
        assert!(
            payload_problem(EventType::Decide, &json!({"text": "y", "optionId": "a"})).is_some()
        );
        assert!(
            payload_problem(
                EventType::Later,
                &json!({"until": "2026-12-03T09:00:00.000Z"})
            )
            .is_none()
        );
        assert!(payload_problem(EventType::Later, &json!({"until": "tomorrow"})).is_some());
        assert!(payload_problem(EventType::Add, &json!({"title": "x", "note": "n"})).is_none());
        assert!(payload_problem(EventType::Add, &json!({"note": "n"})).is_some());
        assert!(payload_problem(EventType::Start, &json!({})).is_none());
        assert!(payload_problem(EventType::Ping, &json!({"x": 1})).is_some());
        assert!(payload_problem(EventType::Start, &json!([])).is_some());
    }

    /// Voice (slice 15): `voice: true` rides on a message or decide in each of its shapes; false,
    /// a non-boolean, or voice on any other event is refused.
    #[test]
    fn voice_rides_on_a_message_or_decide_only_as_true() {
        let m = EventType::Message;
        let d = EventType::Decide;
        assert!(payload_problem(m, &json!({"text": "hi", "voice": true})).is_none());
        assert!(payload_problem(m, &json!({"text": "", "images": ["a"], "voice": true})).is_none());
        assert!(payload_problem(d, &json!({"text": "yes", "voice": true})).is_none());
        assert!(payload_problem(d, &json!({"optionId": "a", "voice": true})).is_none());
        assert!(payload_problem(d, &json!({"voice": true})).is_none());
        assert!(payload_problem(d, &json!({"images": ["a"], "voice": true})).is_none());
        for bad in [json!(false), json!("true"), json!(1), json!(null)] {
            assert!(
                payload_problem(m, &json!({"text": "hi", "voice": bad})).is_some(),
                "{bad}"
            );
            assert!(
                payload_problem(d, &json!({"optionId": "a", "voice": bad})).is_some(),
                "{bad}"
            );
            assert!(
                payload_problem(d, &json!({"voice": bad})).is_some(),
                "{bad}"
            );
        }
        assert!(payload_problem(EventType::Start, &json!({"voice": true})).is_some());
        assert!(payload_problem(EventType::Add, &json!({"title": "x", "voice": true})).is_some());
    }
}
