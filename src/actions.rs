//! The user's actions, as the hub saves them (TDD section 7 "Flow" steps 1-2, Appendix A).
//!
//! `POST /events` and `POST /presence` parse their bodies here and run [`apply_event`] /
//! [`set_presence`] inside one write transaction. An action that does not fit the item's
//! current state is refused and saves nothing, not even the event. The same event id sent
//! twice is saved once.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use time::Duration;

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::model::{
    Actor, AddedBy, ClientKind, Decision, DecisionVia, Device, EVENT_COLUMNS, Event, EventStatus,
    EventType, Item, Kind, Message, MessageFrom, SetBy, Source, State, Urgency, UrgencyLevel,
};
use crate::schema::keys;
use crate::validate::{self, Obj};
use crate::{ops, store, transitions, uploads};

/// How far ahead Later may defer an item.
pub const LATER_MAX_DAYS: i64 = 90;
/// The why line of an item the user added without a note.
pub const ADDED_BY_YOU: &str = "Added by you";

/// A parsed `POST /events` body.
#[derive(Debug, Clone)]
pub struct EventInput {
    pub id: String,
    pub event_type: EventType,
    pub item_id: Option<String>,
    pub payload: Value,
    /// Decide and the state actions (start, putback, done, later, drop, reopen): the content revision
    /// of the item the user saw (`seenVersion`).
    pub seen_version: Option<i64>,
}

/// `{id, type, itemId?, payload?, seenVersion?}`. Checks shape and types only; [`apply_event`]
/// does the rest. Decide and every state action must carry `seenVersion`, the `contentRev` of
/// the item the user saw ([`needs_seen_version`]); message and add take none.
/// A Later `until` is normalized to the stored time form here, so a repeat compares equal.
pub fn read_event(v: Value) -> Result<EventInput> {
    let mut o = Obj::new(v, "")?;
    let id: String = o.required("id")?;
    let event_type: EventType = o.required("type")?;
    let item_id = match o.take::<String>("itemId")? {
        // The hub records the item an add creates; the page never names one.
        Some(_) if event_type == EventType::Add => {
            return Err(Error::rejected("add has no itemId", "itemId"));
        }
        Some(i) => Some(validate::item_id("itemId", &i)?),
        None => None,
    };
    let mut payload = o.take_value("payload").unwrap_or_else(|| json!({}));
    let seen_version: Option<i64> = o.take("seenVersion")?;
    o.finish()?;
    match (needs_seen_version(event_type), seen_version) {
        (true, None) => {
            return Err(Error::rejected(
                format!("{event_type} needs seenVersion (the contentRev the user saw)"),
                "seenVersion",
            ));
        }
        (true, Some(_)) | (false, None) => {}
        (false, Some(_)) => {
            return Err(Error::rejected(
                "seenVersion is for decide and the state actions",
                "seenVersion",
            ));
        }
    }
    validate::record_id(&id)?;
    // ⌘Z: the user action this one undoes (`undo_of` checks the pair).
    if let Some(u) = payload.get("undoes") {
        let fits = matches!(
            event_type,
            EventType::Reopen | EventType::Putback | EventType::Start | EventType::Later
        );
        let id_ok = u.as_str().is_some_and(|u| validate::record_id(u).is_ok());
        if !fits || !id_ok {
            return Err(Error::rejected(
                "payload.undoes is the event id of the user action a reopen, putback, start \
                 or later undoes",
                "payload",
            ));
        }
    }
    // A move names its new neighbour, the item it goes directly above (`before`) or below
    // (`after`), and the level when it changes it (a drop under another header); the card's
    // level menu names only the level (the top of it). The hub records where it came from and
    // its neighbours. A page from before moves by neighbour sends a number: it is told to reload.
    if event_type == EventType::Rank {
        if payload.get("position").is_some() {
            return Err(Error::rejected(
                "This page is older than the app. Reload it.",
                "payload.position",
            ));
        }
        let o = payload.as_object();
        let known = o.is_some_and(|o| {
            o.keys()
                .all(|k| k == "before" || k == "after" || k == "level")
        });
        let before = payload.get("before");
        let after = payload.get("after");
        let id_ok = |v: Option<&Value>| {
            v.is_none_or(|v| {
                v.as_str()
                    .is_some_and(|s| validate::item_id("payload", s).is_ok())
            })
        };
        let level_ok = payload
            .get("level")
            .is_none_or(|l| l.as_str().and_then(UrgencyLevel::parse).is_some());
        let some = before.is_some() || after.is_some() || payload.get("level").is_some();
        if !known || !id_ok(before) || !id_ok(after) || !level_ok || !some {
            return Err(Error::rejected(
                "payload is {before | after, level?} or {level}: the item it goes directly above \
                 or below, and the level (now, today, whenever or eventually)",
                "payload",
            ));
        }
        if before.is_some() && after.is_some() {
            return Err(Error::rejected(
                "payload names before or after, not both",
                "payload",
            ));
        }
        let neighbour = before.or(after).and_then(Value::as_str);
        if neighbour.is_some() && neighbour == item_id.as_deref() {
            return Err(Error::rejected(
                "an item cannot move next to itself",
                "payload",
            ));
        }
    }
    // Focus mode (slice 18): the page's End `{end: <block>}`, with no item; its add and drop
    // on a card `{add: <block>}` or `{drop: <block>}`, with the item.
    if event_type == EventType::Focus {
        let o = payload.as_object();
        let op = o.and_then(|o| {
            if o.len() != 1 {
                return None;
            }
            let (k, v) = o.iter().next()?;
            let block = v.as_str().filter(|b| is_block_id(b))?;
            matches!(k.as_str(), "end" | "add" | "drop").then(|| (k.clone(), block.to_string()))
        });
        match op {
            None => {
                return Err(Error::rejected(
                    "payload is {end}, {add} or {drop}, naming a focus block like F-3",
                    "payload",
                ));
            }
            Some((k, _)) if (k == "end") == item_id.is_some() => {
                return Err(Error::rejected(
                    "End names no item; add and drop name the item",
                    "itemId",
                ));
            }
            Some(_) => {}
        }
    }
    if event_type == EventType::Later
        && let Some(until) = payload.get("until").and_then(Value::as_str)
    {
        let t = Timestamp::parse_input(until).map_err(|_| {
            Error::rejected("payload.until is not an RFC 3339 time", "payload.until")
        })?;
        payload["until"] = json!(t.to_string());
    }
    Ok(EventInput {
        id,
        event_type,
        item_id,
        payload,
        seen_version,
    })
}

/// A focus block's id, `F-<n>`.
pub fn is_block_id(s: &str) -> bool {
    s.len() <= 24
        && s.strip_prefix("F-").is_some_and(|n| {
            !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
        })
}

/// The actions that change an item's state, and so bind to the content the user saw.
pub fn needs_seen_version(t: EventType) -> bool {
    matches!(
        t,
        EventType::Decide
            | EventType::Start
            | EventType::Putback
            | EventType::Done
            | EventType::Later
            | EventType::Drop
            | EventType::Reopen
            | EventType::Rank
            | EventType::Bring
    )
}

/// The refusal for an action on an item whose content changed since the user saw it.
fn changed_since_seen(it: Item, t: EventType) -> Applied {
    Applied::Refused {
        reason: format!(
            "{} changed since you saw it; review it before {}",
            it.id,
            if t == EventType::Decide {
                "deciding"
            } else {
                "acting on it"
            }
        ),
        item: Some(it),
        changed: true,
    }
}

/// The device an action came from: the session's client.
pub fn device_for(client: ClientKind) -> Device {
    match client {
        ClientKind::Mac => Device::Mac,
        ClientKind::Phone => Device::Phone,
    }
}

/// The device a session's actions are recorded from: its kind's ([`device_for`]), except that
/// a tailnet session labelled [`crate::auth::MAC_APP_LABEL`] (made from an `mc pair --mac`
/// code; the label comes from the code, not the client) is the Mac window app on another Mac.
/// This only names the device: nothing may ever grant or widen anything by the label. A proper
/// kind needs a migration of `sessions` and `pair_codes`.
pub fn device_for_session(session: &crate::model::Session) -> Device {
    if session.client == ClientKind::Phone
        && session.label.as_deref() == Some(crate::auth::MAC_APP_LABEL)
    {
        return Device::Mac;
    }
    device_for(session.client)
}

/// What became of one `POST /events`.
#[derive(Debug)]
pub enum Applied {
    /// Saved now, or saved before under the same id with the same content.
    Saved {
        event: Event,
        item: Option<Item>,
        repeat: bool,
    },
    /// Nothing saved. `item` is the item as it is stored, if there is one. `changed`: a
    /// decision on a question whose content changed since the user saw it.
    Refused {
        reason: String,
        item: Option<Item>,
        changed: bool,
    },
    /// A move to where the item already is: nothing saved and nothing sent to the agent.
    /// Answered 200, unlike a refusal; `item` is the item as it is stored.
    Unchanged { item: Item },
    /// Focus mode (slice 18): the user's End (`event` is the end event saved, or saved before
    /// under the same id), or their add or drop of an item (no event: nothing is sent to the
    /// agent). `focus` is the block as `/state` carries it after the change.
    Focus {
        event: Option<Event>,
        item: Option<Item>,
        focus: Option<Value>,
    },
}

impl Applied {
    pub fn to_json(&self) -> Value {
        match self {
            Applied::Saved { event, item, .. } => json!({ "event": event, "item": item }),
            Applied::Unchanged { item } => json!({ "unchanged": true, "item": item }),
            Applied::Focus { event, item, focus } => {
                let mut v = json!({ "item": item, "focus": focus });
                if let Some(e) = event {
                    v["event"] = json!(e);
                }
                v
            }
            Applied::Refused {
                reason,
                item,
                changed,
            } => {
                let mut v = json!({ "refused": true, "reason": reason, "item": item });
                if *changed {
                    v["changed"] = json!(true);
                }
                v
            }
        }
    }
}

/// Saves one user action and applies it, in the caller's write transaction. Handles every
/// user action (start, putback, done, later, drop, reopen, add, message, decide); pings are the
/// hub's.
/// A message or decide also adds the user's message to the thread, linked by `event_id`.
/// `state` is the state folder: the pictures a message or decision names must be live in its
/// `uploads/` ([`live_pictures`]). `hosts`: the settings' link hosts, which an item's links
/// must be on.
pub fn apply_event(
    conn: &Connection,
    now: Timestamp,
    device: Device,
    input: EventInput,
    state: &Path,
    hosts: &[String],
) -> Result<Applied> {
    if input.event_type == EventType::Focus {
        return focus_action(conn, now, device, &input);
    }
    let mut event = Event {
        id: input.id.clone(),
        at: now,
        device: Some(device),
        event_type: input.event_type,
        item_id: input.item_id.clone(),
        payload: input.payload.clone(),
        status: EventStatus::New,
        outcome: None,
        send_count: 0,
        last_sent_at: None,
        stuck: false,
        started_at: None,
        closed_at: None,
    };
    // Shape, limits and the secret scan, before anything is compared or saved. (An add's
    // itemId is the item it creates, so it is set below.)
    validate::event_content(&event)?;
    // A deferral that is due counts as open (`transitions::allowed_now`). Nothing is released
    // before the action is judged, so a refusal leaves the stored item as it was and reports
    // it as stored; a saved action reports the item as it commits (`settled`).

    if let Some(prev) = event_by_id(conn, &event.id)? {
        let same = prev.event_type == event.event_type
            // An add's itemId is the item it created; the incoming add never has one.
            && (event.event_type == EventType::Add || prev.item_id == event.item_id)
            // A move's saved payload adds where it came from: the neighbour and the level are
            // what was asked.
            && if event.event_type == EventType::Rank {
                ["before", "after", "level"]
                    .iter()
                    .all(|k| prev.payload.get(k) == event.payload.get(k))
            } else {
                prev.payload == event.payload
            };
        // As the transaction commits it (a due deferral released), like a first save.
        let item = match &prev.item_id {
            Some(id) => match store::item(conn, id)? {
                Some(_) => Some(settled(conn, now, id)?),
                None => None,
            },
            None => None,
        };
        if !same {
            return Ok(refused(
                format!("event id {} was already used for another action", prev.id),
                item,
            ));
        }
        return Ok(Applied::Saved {
            event: prev,
            item,
            repeat: true,
        });
    }

    // ⌘Z: checked against the event it undoes and the item's state, not seenVersion.
    let undo = match event.payload.get("undoes").and_then(Value::as_str) {
        Some(u) => Some(undo_of(conn, &event, u)?),
        None => None,
    };

    let item = match input.event_type {
        EventType::Message => {
            // Any state, closed included; no item is the general thread.
            let it = match input.item_id.as_deref() {
                Some(id) => match store::item(conn, id)? {
                    Some(it) => Some(it),
                    None => {
                        return Ok(refused(format!("there is no item {id}"), None));
                    }
                },
                None => None,
            };
            let pictures = live_pictures(state, &event.payload, now)?;
            event.insert(conn)?;
            let text = event.payload["text"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            user_message(conn, now, &event, text, pictures)?;
            let item = match it {
                Some(it) => Some(settled(conn, now, &it.id)?),
                None => None,
            };
            return Ok(Applied::Saved {
                event,
                item,
                repeat: false,
            });
        }
        EventType::Decide => {
            let id = input
                .item_id
                .as_deref()
                .ok_or_else(|| Error::rejected("decide needs an itemId", "itemId"))?;
            let Some(mut it) = store::item(conn, id)? else {
                return Ok(refused(format!("there is no item {id}"), None));
            };
            if let Err(reason) = fits(&it, now, EventType::Decide, State::Decided) {
                return Ok(refused(reason, Some(it)));
            }
            // The decision binds to the wording the user saw.
            if input.seen_version != Some(it.content_rev) {
                return Ok(changed_since_seen(it, EventType::Decide));
            }
            let (text, via) = match event.payload.get("optionId").and_then(Value::as_str) {
                Some(opt) => {
                    let label = it
                        .options
                        .iter()
                        .flatten()
                        .find(|o| o.id == opt)
                        .map(|o| o.label.clone())
                        .ok_or_else(|| {
                            Error::rejected(
                                format!("{} has no such option", it.id),
                                "payload.optionId",
                            )
                        })?;
                    (label, DecisionVia::Option)
                }
                None => (
                    event.payload["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    DecisionVia::Decide,
                ),
            };
            // The pictures: the same names in the event's payload (the card shows them under
            // the decision while it is current, `view::decision_images`) and on the "Decided"
            // message (the thread shows them as any reply's). One file each: never copied, so
            // the 7-day sweep and "picture expired" apply once.
            let pictures = live_pictures(state, &event.payload, now)?;
            event.insert(conn)?;
            decide(
                conn,
                now,
                &mut it,
                text.clone(),
                via,
                Some(&event.id),
                hosts,
            )?;
            // An empty Decide: the thread's marker is "Decided", with no words.
            let marker = if text.is_empty() {
                "Decided".to_string()
            } else {
                format!("Decided: {text}")
            };
            user_message(conn, now, &event, marker, pictures)?;
            it
        }
        EventType::Rank => {
            let id = input
                .item_id
                .as_deref()
                .ok_or_else(|| Error::rejected("rank needs an itemId", "itemId"))?;
            let Some(it) = store::item(conn, id)? else {
                return Ok(refused(format!("there is no item {id}"), None));
            };
            // Only what the user sees in Doing and Up next moves.
            let state = it.state_at(now);
            if !matches!(state, State::Open | State::Doing) {
                return Err(Error::rejected(
                    format!("{id} is {state}; only an open or doing item moves in the queue"),
                    "itemId",
                ));
            }
            if input.seen_version != Some(it.content_rev) {
                return Ok(changed_since_seen(it, EventType::Rank));
            }
            let level = event
                .payload
                .get("level")
                .and_then(Value::as_str)
                .and_then(UrgencyLevel::parse);
            let neighbour = match (
                event.payload.get("before").and_then(Value::as_str),
                event.payload.get("after").and_then(Value::as_str),
            ) {
                (Some(b), _) => Some(Neighbour::Before(b)),
                (None, Some(a)) => Some(Neighbour::After(a)),
                (None, None) => None,
            };
            event.payload = match move_in_queue(conn, now, &it, neighbour, level, hosts)? {
                Moved::To(p) => p,
                Moved::Refused(reason) => {
                    return Ok(Applied::Refused {
                        reason,
                        item: Some(it),
                        changed: true,
                    });
                }
                Moved::Unchanged => return Ok(Applied::Unchanged { item: it }),
            };
            event.insert(conn)?;
            it
        }
        EventType::Add => {
            let it = add_user_item(conn, now, &event, hosts)?;
            event.item_id = Some(it.id.clone());
            event.insert(conn)?;
            it
        }
        t => {
            let id = input
                .item_id
                .as_deref()
                .ok_or_else(|| Error::rejected(format!("{t} needs an itemId"), "itemId"))?;
            let Some(mut it) = store::item(conn, id)? else {
                return Ok(refused(format!("there is no item {id}"), None));
            };
            // An undo: the item is still as the undone action left it (its state, and that
            // action still the one that set it), whatever has changed its contentRev since.
            if let Some(orig) = &undo
                && (Some(it.state) != left_by(orig.event_type)
                    || it.state_event.as_deref() != Some(orig.id.as_str()))
            {
                return Ok(not_undone(it));
            }
            let (to, until) = match target(t, &event.payload, now)? {
                Ok(x) => x,
                Err(reason) => {
                    return Ok(refused(reason, Some(it)));
                }
            };
            if let Err(reason) = fits(&it, now, t, to) {
                return Ok(refused(reason, Some(it)));
            }
            // The action binds to the item as the user saw it: a reopen, a new state or new
            // wording since then refuses it. (An undo was checked above instead.)
            if undo.is_none() && input.seen_version != Some(it.content_rev) {
                return Ok(changed_since_seen(it, t));
            }
            event.insert(conn)?;
            if matches!(t, EventType::Reopen | EventType::Bring) {
                reopen(conn, now, &mut it, &event.id, hosts)?;
            } else {
                change_state(conn, now, &mut it, to, until, Some(&event.id), hosts)?;
            }
            it
        }
    };
    Ok(Applied::Saved {
        item: Some(settled(conn, now, &item.id)?),
        event,
        repeat: false,
    })
}

/// The page's End, add and drop (slice 18; the payload's shape was checked by [`read_event`]).
/// End saves the block's end event with this event's id (the same id again answers as before);
/// add and drop change the block's items and save no event.
fn focus_action(
    conn: &Connection,
    now: Timestamp,
    device: Device,
    input: &EventInput,
) -> Result<Applied> {
    use crate::focus;
    validate::record_id(&input.id)?;
    let (op, block) = input
        .payload
        .as_object()
        .and_then(|o| o.iter().next())
        .and_then(|(k, v)| Some((k.as_str(), v.as_str()?)))
        .ok_or_else(|| Error::rejected("payload names a focus block", "payload"))?;
    let item = match input.item_id.as_deref() {
        Some(id) => match store::item(conn, id)? {
            Some(_) => Some(settled(conn, now, id)?),
            None => return Ok(refused(format!("there is no item {id}"), None)),
        },
        None => None,
    };
    if op == "end" {
        if let Some(prev) = event_by_id(conn, &input.id)? {
            if prev.event_type == EventType::Focus
                && prev.payload.get("phase").and_then(Value::as_str) == Some("end")
                && prev.payload.get("block").and_then(Value::as_str) == Some(block)
            {
                return Ok(Applied::Focus {
                    event: Some(prev),
                    item: None,
                    focus: focus::view(conn, now)?,
                });
            }
            return Ok(refused(
                format!("event id {} was already used for another action", prev.id),
                None,
            ));
        }
        return Ok(
            match focus::end_by_user(conn, now, device, &input.id, block)? {
                Ok(ev) => Applied::Focus {
                    event: Some(ev),
                    item: None,
                    focus: focus::view(conn, now)?,
                },
                Err(reason) => refused(reason, None),
            },
        );
    }
    let item_id = input
        .item_id
        .as_deref()
        .ok_or_else(|| Error::rejected("add and drop name the item", "itemId"))?;
    // The card's add and drop are offered only while the block is on.
    if !focus::get(conn, block)?.is_some_and(|b| b.state(now) == focus::Phase::On) {
        return Ok(refused(format!("{block} is not on"), item));
    }
    let r = if op == "add" {
        focus::add_item(conn, now, item_id, Some(block))
    } else {
        focus::remove_item(conn, now, item_id, Some(block))
    };
    match r {
        Ok(_) => Ok(Applied::Focus {
            event: None,
            item,
            focus: focus::view(conn, now)?,
        }),
        // An over block, or one gone: refused, as an action that no longer fits.
        Err(Error::Refused { error, .. }) => Ok(refused(error, item)),
        Err(Error::Rejected { error, field }) if field == "block" => Ok(refused(error, item)),
        Err(e) => Err(e),
    }
}

/// The state an action moves an item to, and Later's time. `Ok(Err(reason))` refuses it.
type Target = std::result::Result<(State, Option<Timestamp>), String>;

fn target(t: EventType, payload: &Value, now: Timestamp) -> Result<Target> {
    Ok(Ok(match t {
        EventType::Start => (State::Doing, None),
        EventType::Putback => (State::Open, None),
        EventType::Done => (State::Done, None),
        EventType::Drop => (State::Dropped, None),
        EventType::Reopen => (State::Open, None),
        EventType::Bring => (State::Open, None),
        EventType::Later => {
            let until = payload
                .get("until")
                .and_then(Value::as_str)
                .and_then(|s| Timestamp::parse_stored(s).ok())
                .ok_or_else(|| Error::rejected("payload.until is required", "payload.until"))?;
            if until <= now {
                return Err(Error::rejected(
                    "payload.until must be in the future",
                    "payload.until",
                ));
            }
            if until > now.plus(Duration::days(LATER_MAX_DAYS)) {
                return Err(Error::rejected(
                    format!("payload.until must be within {LATER_MAX_DAYS} days"),
                    "payload.until",
                ));
            }
            (State::Deferred, Some(until))
        }
        other => {
            return Err(Error::other(format!(
                "internal: {other} is not applied by apply_event"
            )));
        }
    }))
}

fn refused(reason: String, item: Option<Item>) -> Applied {
    Applied::Refused {
        reason,
        item,
        changed: false,
    }
}

/// The refusal for an undo whose item has changed since the action it undoes.
fn not_undone(it: Item) -> Applied {
    Applied::Refused {
        reason: format!("{} changed since; not undone", it.id),
        item: Some(it),
        changed: true,
    }
}

/// The state a user action leaves its item in, for the actions ⌘Z undoes by state.
fn left_by(t: EventType) -> Option<State> {
    match t {
        EventType::Done => Some(State::Done),
        EventType::Drop => Some(State::Dropped),
        EventType::Decide => Some(State::Decided),
        EventType::Later => Some(State::Deferred),
        EventType::Start => Some(State::Doing),
        EventType::Putback => Some(State::Open),
        _ => None,
    }
}

/// ⌘Z: the user action `undoes` names, checked against the undo itself. It must exist, be a
/// user action (not a hub ping) on the same item, and this event must be its inverse: reopen
/// for done, drop or decide; putback for later or start; start or later for putback. Anything else is a 400 on `payload`: the hub never takes the page's word for the pair.
fn undo_of(conn: &Connection, event: &Event, undoes: &str) -> Result<Event> {
    let bad = |why: &str| Error::rejected(format!("payload.undoes: {why}"), "payload");
    let Some(orig) = event_by_id(conn, undoes)? else {
        return Err(bad("no such event"));
    };
    if orig.device.is_none() || orig.event_type == EventType::Ping {
        return Err(bad("not a user action"));
    }
    if orig.item_id.is_none() || orig.item_id != event.item_id {
        return Err(bad("an action on another item"));
    }
    let inverse = match event.event_type {
        EventType::Reopen => matches!(
            orig.event_type,
            EventType::Done | EventType::Drop | EventType::Decide
        ),
        EventType::Putback => matches!(orig.event_type, EventType::Later | EventType::Start),
        EventType::Start | EventType::Later => orig.event_type == EventType::Putback,
        _ => false,
    };
    if !inverse {
        return Err(bad(&format!(
            "{} does not undo {}",
            event.event_type, orig.event_type
        )));
    }
    Ok(orig)
}

/// The item as the transaction will commit it: due deferrals released, then read back.
fn settled(conn: &Connection, now: Timestamp, id: &str) -> Result<Item> {
    store::release_due_deferrals(conn, now)?;
    store::item(conn, id)?.ok_or_else(|| Error::other(format!("internal: {id} vanished")))
}

/// Whether the user may move `it` to `to` now (Appendix A, actor user, the item's kind, a due
/// deferral counting as open).
/// Put back, Reopen and Bring to queue all end in open, each from its own rows: Put back only
/// from doing or deferred, Reopen only from a closed state, Bring to queue only from waiting.
fn fits(it: &Item, now: Timestamp, t: EventType, to: State) -> std::result::Result<(), String> {
    let due = it.deferral_due(now);
    let state = it.state_at(now);
    let own_rows = match t {
        EventType::Putback => matches!(it.state, State::Doing | State::Deferred),
        EventType::Reopen => state.is_closed(),
        EventType::Bring => state == State::Waiting,
        _ => true,
    };
    if own_rows && transitions::allowed_now(it.kind, it.state, due, to, Actor::User) {
        Ok(())
    } else {
        Err(format!(
            "{} is {}; {t} does not apply",
            it.id,
            it.state_at(now)
        ))
    }
}

/// Moves an item to `to`, recording `state_event` as the event that did it (None: the time,
/// or an `mc` write that answered no event).
pub fn change_state(
    conn: &Connection,
    now: Timestamp,
    it: &mut Item,
    to: State,
    until: Option<Timestamp>,
    state_event: Option<&str>,
    hosts: &[String],
) -> Result<()> {
    it.state = to;
    it.state_event = state_event.map(str::to_string);
    it.version += 1;
    it.updated_at = now;
    it.defer_until = until;
    if to.is_closed() {
        it.closed_at = Some(now);
    }
    validate::check_item(it, hosts)?;
    it.save(conn)?;
    if to.is_closed() {
        // Close the gap it left.
        store::renumber(conn, now, &ops::queue_ids(conn)?)?;
        *it = store::item(conn, &it.id)?.expect("item still there");
    }
    Ok(())
}

/// The user's Reopen (a closed item) or Bring to queue (a waiting one): back to open, at the
/// top of its level (slice 7), where the user expects it; the agent may re-rank. Its decision and receipt are cleared, as the agent's reopen does (an open question
/// has no decision; the thread keeps both), and so is what it waited on. `state_event` becomes
/// this event, so a late receipt or decision for an older action on the item is refused as
/// superseded. `alerted_at` stays: the user's own move interrupts nobody.
fn reopen(
    conn: &Connection,
    now: Timestamp,
    it: &mut Item,
    event_id: &str,
    hosts: &[String],
) -> Result<()> {
    it.state = State::Open;
    it.state_event = Some(event_id.to_string());
    it.version += 1;
    it.updated_at = now;
    it.defer_until = None;
    it.closed_at = None;
    it.decision = None;
    it.receipt = None;
    ops::clear_waiting(it);
    validate::check_item(it, hosts)?;
    it.save(conn)?;
    ops::place(conn, now, &it.id, None)?;
    *it = store::item(conn, &it.id)?.expect("item still there");
    Ok(())
}

/// Where a move puts its item: directly above (`before`) or directly below (`after`) the
/// named item.
#[derive(Debug, Clone, Copy)]
enum Neighbour<'a> {
    Before(&'a str),
    After(&'a str),
}

impl Neighbour<'_> {
    fn id(&self) -> &str {
        match self {
            Neighbour::Before(id) | Neighbour::After(id) => id,
        }
    }
}

/// A level as the page names it: "Today".
fn level_name(l: UrgencyLevel) -> &'static str {
    match l {
        UrgencyLevel::Now => "Now",
        UrgencyLevel::Today => "Today",
        UrgencyLevel::Whenever => "Whenever",
        UrgencyLevel::Eventually => "Eventually",
    }
}

/// What [`move_in_queue`] made of a move.
enum Moved {
    /// Saved; the payload the event records.
    To(Value),
    /// The neighbour is no longer where the user saw it: nothing saved.
    Refused(String),
    /// The item is already there: nothing saved.
    Unchanged,
}

/// The user's move: `it` directly above or below `neighbour`, and to `level` when given and
/// different (slice 7). A new level is the user's: marked set by the user, the agent's reason
/// cleared. With no neighbour (the card's level menu) the item goes to the top of its level.
///
/// The neighbour is judged as it stands now (a due deferral counts as open): it must be open
/// or doing, and in the level the item ends in (its own, or the given one); otherwise the move
/// is refused, naming it. The item never takes the neighbour's level. A move to where the item
/// already is, among the open and doing items, is [`Moved::Unchanged`].
///
/// Returns the payload the event records: `{before?|after?, level?, levelFrom?, from, to,
/// above, below}`, where before/after and level are as asked, from and to the stored ranks,
/// and above and below the open or doing items directly above and below it afterwards (null at
/// either end). No alert: the user's own move interrupts nobody, `now` included.
fn move_in_queue(
    conn: &Connection,
    now: Timestamp,
    it: &Item,
    neighbour: Option<Neighbour>,
    level: Option<UrgencyLevel>,
    hosts: &[String],
) -> Result<Moved> {
    let target = level.unwrap_or(it.urgency.level);
    let new_level = (target != it.urgency.level).then_some(target);
    let shown: Vec<Item> = store::queue(conn)?
        .into_iter()
        .filter(|q| matches!(q.state_at(now), State::Open | State::Doing))
        .collect();
    if let Some(n) = neighbour {
        let Some(other) = shown.iter().find(|q| q.id == n.id()) else {
            return Ok(Moved::Refused(format!(
                "{} is no longer in the queue",
                n.id()
            )));
        };
        if other.urgency.level != target {
            return Ok(Moved::Refused(format!(
                "{} is no longer in {}",
                n.id(),
                level_name(target)
            )));
        }
    }
    if new_level.is_none() {
        let at = shown.iter().position(|q| q.id == it.id);
        let id_at = |i: Option<usize>| i.and_then(|i| shown.get(i)).map(|q| q.id.as_str());
        let there = match neighbour {
            Some(Neighbour::Before(b)) => id_at(at.map(|i| i + 1)) == Some(b),
            Some(Neighbour::After(a)) => id_at(at.and_then(|i| i.checked_sub(1))) == Some(a),
            // The card's menu with the level it already has.
            None => true,
        };
        if there {
            return Ok(Moved::Unchanged);
        }
    }
    if let Some(l) = new_level {
        let mut moved = it.clone();
        moved.urgency = Urgency {
            level: l,
            reason: None,
            set_by: Some(SetBy::User),
        };
        moved.version += 1;
        moved.updated_at = now;
        validate::check_item(&moved, hosts)?;
        moved.save(conn)?;
    }
    let to = match neighbour {
        Some(n) => ops::place_next_to(conn, now, &it.id, n.id(), matches!(n, Neighbour::After(_)))?,
        None => ops::place(conn, now, &it.id, None)?,
    };
    let shown: Vec<String> = store::queue(conn)?
        .into_iter()
        .filter(|q| matches!(q.state_at(now), State::Open | State::Doing))
        .map(|q| q.id)
        .collect();
    let at = shown.iter().position(|id| id == &it.id);
    let above = at.and_then(|i| i.checked_sub(1)).map(|i| shown[i].clone());
    let below = at.and_then(|i| shown.get(i + 1).cloned());
    let mut out = json!({
        "from": it.rank,
        "to": to,
        "above": above,
        "below": below,
    });
    match neighbour {
        Some(Neighbour::Before(b)) => out["before"] = json!(b),
        Some(Neighbour::After(a)) => out["after"] = json!(a),
        None => {}
    }
    if let Some(l) = level {
        out["level"] = json!(l);
    }
    if new_level.is_some() {
        out["levelFrom"] = json!(it.urgency.level);
    }
    Ok(Moved::To(out))
}

/// The user's message in the thread the event belongs to, linked to the event.
fn user_message(
    conn: &Connection,
    now: Timestamp,
    event: &Event,
    text: String,
    images: Vec<String>,
) -> Result<()> {
    Message {
        id: ops::new_message_id(),
        at: now,
        from: MessageFrom::User,
        item_id: event.item_id.clone(),
        text,
        answers: None,
        relayed_from: None,
        event_id: Some(event.id.clone()),
        images,
    }
    .insert(conn)
}

/// The pictures a message or decide event names (`payload.images`), each checked live in
/// `uploads/` now, then kept [`uploads::TTL_DAYS`] from this send ([`uploads::mark_sent`]).
/// One that is gone (expired, removed, never uploaded) refuses the whole action: nothing is
/// saved.
fn live_pictures(state: &Path, payload: &Value, now: Timestamp) -> Result<Vec<String>> {
    let names = crate::model::payload_images(payload);
    let n = names.len();
    for (i, name) in names.iter().enumerate() {
        if !uploads::is_live(state, name, now) {
            return Err(Error::rejected(
                format!(
                    "picture {} of {n} is no longer on the hub; attach it again",
                    i + 1
                ),
                "payload.images",
            ));
        }
    }
    uploads::mark_sent(state, &names, now);
    Ok(names)
}

/// Records the decision on a question and moves it to decided. The caller has checked that
/// the move is allowed.
pub fn decide(
    conn: &Connection,
    now: Timestamp,
    it: &mut Item,
    text: String,
    via: DecisionVia,
    state_event: Option<&str>,
    hosts: &[String],
) -> Result<()> {
    it.decision = Some(Decision { text, at: now, via });
    change_state(conn, now, it, State::Decided, None, state_event, hosts)
}

/// The user's own item: kind do, an ordinary ranked item at the top of the `whenever` level
/// (slice 7: there is no unranked item any more). The agent receives the add event and may
/// move it; the user can move it at once.
fn add_user_item(
    conn: &Connection,
    now: Timestamp,
    event: &Event,
    hosts: &[String],
) -> Result<Item> {
    let s = |k: &str| event.payload.get(k).and_then(Value::as_str);
    let title = s("title").unwrap_or_default().trim().to_string();
    let why = s("note").map(why_from_note).filter(|w| !w.is_empty());
    let id = store::next_item_id(conn, Kind::Do)?;
    let mut it = Item {
        id: id.clone(),
        kind: Kind::Do,
        title,
        why: why.unwrap_or_else(|| ADDED_BY_YOU.to_string()),
        urgency: Urgency {
            level: UrgencyLevel::Whenever,
            reason: None,
            set_by: None,
        },
        links: vec![],
        deadline: None,
        source: Source::default(),
        verified_at: None,
        added_by: AddedBy::User,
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
        rank: store::queue(conn)?.len() as i64 + 1,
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
    validate::finish_item(&mut it, hosts)?;
    // The scan saw the note as typed; the why is that note re-spaced and cut, which can turn
    // text the scan let pass into a match. Scan what will be shown, before either record.
    for (field, text) in [("payload.title", &it.title), ("payload.note", &it.why)] {
        if let Some(rule) = crate::secrets::scan_str(text) {
            return Err(Error::rejected(
                format!("secret detected (rule {rule})"),
                field,
            ));
        }
    }
    it.rank = ops::slot(conn, it.urgency.level, None)?;
    it.insert(conn)?;
    ops::place(conn, now, &id, Some(it.rank))?;
    Ok(store::item(conn, &id)?.expect("just added"))
}

/// The why line from an add's note: one line, at most [`validate::WHY_MAX`] characters. The
/// whole note stays in the event's payload for the agent.
pub fn why_from_note(note: &str) -> String {
    let one: String = note.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= validate::WHY_MAX {
        one
    } else {
        let mut s: String = one.chars().take(validate::WHY_MAX - 1).collect();
        s.push('\u{2026}');
        s
    }
}

fn event_by_id(conn: &Connection, id: &str) -> Result<Option<Event>> {
    let sql = format!("SELECT {EVENT_COLUMNS} FROM events WHERE id = ?1");
    Ok(conn.query_row(&sql, [id], Event::from_row).optional()?)
}

// ---------------------------------------------------------------------------------------------
// Presence

/// A parsed `POST /presence` body.
#[derive(Debug, Clone)]
pub struct PresenceInput {
    /// When the user last did anything on the page.
    pub active_at: Option<Timestamp>,
}

/// `{activeAt?: RFC 3339}`. The open card is no longer reported (the alert rule does not use
/// it): `openItemId` and `sentAt` from a page loaded before that change are read and ignored,
/// so an old page keeps reporting its activity until it reloads.
pub fn read_presence(v: Value) -> Result<PresenceInput> {
    let mut o = Obj::new(v, "")?;
    let _ = o.take_value("openItemId");
    let _ = o.take_value("sentAt");
    let active_at = match o.take::<String>("activeAt")? {
        Some(s) => Some(
            Timestamp::parse_input(&s)
                .map_err(|_| Error::rejected("activeAt is not an RFC 3339 time", "activeAt"))?,
        ),
        None => None,
    };
    o.finish()?;
    Ok(PresenceInput { active_at })
}

/// Stores the last activity (`last_page_activity`: never later than now, and never earlier
/// than what is stored, so a request that arrives late cannot move it back). It is what says
/// the user is away (no activity for five minutes), when the agent sends alerts on Telegram.
pub fn set_presence(conn: &Connection, now: Timestamp, p: PresenceInput) -> Result<Value> {
    if let Some(at) = p.active_at {
        let at = at.min(now);
        let stored = ops::last_activity(conn)?;
        if stored.is_none_or(|s| at > s) {
            store::set_setting(conn, keys::LAST_PAGE_ACTIVITY, &json!(at))?;
        }
    }
    Ok(json!({
        "lastPageActivity":
            store::get_setting(conn, keys::LAST_PAGE_ACTIVITY)?.unwrap_or(Value::Null),
    }))
}
