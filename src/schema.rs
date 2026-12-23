//! The SQLite schema, as an ordered list of migrations. `PRAGMA user_version` is the number of
//! migrations applied.
//!
//! CHECK constraints are generated from the Rust enums, so the two cannot drift. Row-local
//! invariants are CHECKs too; `mc check` re-verifies all of them plus the cross-row ones.

use crate::model::{ClientKind, DecisionVia, Device, EventStatus, Kind, OutcomeKind};

/// Settings keys (the `settings` table holds JSON values).
pub mod keys {
    /// When the user last did anything on a page.
    pub const LAST_PAGE_ACTIVITY: &str = "last_page_activity";
    /// The last number handed out for item ids (`Q-41`).
    pub const ITEM_SEQ: &str = "item_seq";
    /// The channel's end-to-end state, as the hub last saw it. Absent: unknown.
    pub const CHANNEL_STATE: &str = "channel_state";
    /// The agent's process as the status poller last saw it (`gilfoyle_state` before v6).
    pub const AGENT_STATE: &str = "agent_state";
    /// The events the agent asked to be sent again: `{<event id>: <when marked>}` (slice 21).
    pub const REPEAT_MARKS: &str = "repeat_marks";
}

/// v1 and v2: the item columns whose change bumps `content_rev`. Frozen: v1 is never changed.
const V1_CONTENT_COLUMNS: &[&str] = &[
    "kind",
    "title",
    "why",
    "urgency_level",
    "urgency_reason",
    "links",
    "deadline",
    "source_session",
    "source_ticket",
    "verified_at",
    "added_by",
    "blocks",
    "state",
    "defer_until",
    "receipt",
    "ask",
    "recommendation",
    "options",
    "unlocks",
    "decision_text",
    "decision_at",
    "decision_via",
    "closed_at",
    "note",
    "terminal",
];

/// The item columns whose change bumps `content_rev`: everything the user reads on the card,
/// and the state. Not rank, ranked (before v5), urgency_by_user (v5), version, updated_at,
/// alerted_at, settled_at, state_event.
/// v3 adds what a waiting item shows.
pub const CONTENT_COLUMNS: &[&str] = &[
    "kind",
    "title",
    "why",
    "urgency_level",
    "urgency_reason",
    "links",
    "deadline",
    "source_session",
    "source_ticket",
    "verified_at",
    "added_by",
    "blocks",
    "state",
    "defer_until",
    "receipt",
    "ask",
    "recommendation",
    "options",
    "unlocks",
    "decision_text",
    "decision_at",
    "decision_via",
    "closed_at",
    "note",
    "terminal",
    "waiting_on",
    "check_at",
    "waiting_since",
];

/// The item states each schema version's `items.state` CHECK allows, and the closed ones.
/// Frozen per version, like the event types: v3 adds `waiting`, which is not closed.
const V1_STATES: &[&str] = &[
    "open",
    "doing",
    "decided",
    "done",
    "deferred",
    "dropped",
    "withdrawn",
];
const V3_STATES: &[&str] = &[
    "open",
    "doing",
    "decided",
    "done",
    "deferred",
    "dropped",
    "withdrawn",
    "waiting",
];
const CLOSED_STATES: &[&str] = &["decided", "done", "dropped", "withdrawn"];

/// The levels each schema version's `items.urgency_level` CHECK allows. Frozen per version:
/// v5 adds `eventually` (slice 7).
const V1_LEVELS: &[&str] = &["now", "today", "whenever"];
const V5_LEVELS: &[&str] = &["now", "today", "whenever", "eventually"];

/// The levels the newest schema allows.
pub const LEVELS: &[&str] = V5_LEVELS;

/// Who added an item and who sent a message, as each schema version's CHECKs allow. Frozen per
/// version: v6 renames the agent's value `gilfoyle` to the role `chief-of-staff`. In the order
/// the CHECKs have always listed them.
const V1_ADDED_BY: &[&str] = &["gilfoyle", "user"];
const V1_SENDERS: &[&str] = &["user", "gilfoyle"];
const V6_ADDED_BY: &[&str] = &["chief-of-staff", "user"];
const V6_SENDERS: &[&str] = &["user", "chief-of-staff"];

/// The "added by" values the newest schema allows.
pub const ADDED_BY: &[&str] = V6_ADDED_BY;
/// The message senders the newest schema allows.
pub const SENDERS: &[&str] = V6_SENDERS;

/// The states the newest schema allows.
pub const STATES: &[&str] = V3_STATES;

/// A GLOB that matches exactly the stored time form `YYYY-MM-DDTHH:MM:SS.sssZ`.
const TS_GLOB: &str =
    "[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9].[0-9][0-9][0-9]Z";

fn ts(col: &str, required: bool) -> String {
    if required {
        format!("{col} TEXT NOT NULL CHECK ({col} GLOB '{TS_GLOB}')")
    } else {
        format!("{col} TEXT CHECK ({col} IS NULL OR {col} GLOB '{TS_GLOB}')")
    }
}

fn v1() -> String {
    let kinds = Kind::sql_list();
    let states = sql_list(V1_STATES);
    let closed = sql_list(CLOSED_STATES);
    let levels = sql_list(V1_LEVELS);
    let added_by = sql_list(V1_ADDED_BY);
    let vias = DecisionVia::sql_list();
    let events = events_table(&sql_list(V1_EVENT_TYPES));
    let senders = sql_list(V1_SENDERS);
    let clients = ClientKind::sql_list();

    let item_ts: Vec<String> = [
        ("deadline", false),
        ("verified_at", false),
        ("created_at", true),
        ("updated_at", true),
        ("defer_until", false),
        ("decision_at", false),
        ("closed_at", false),
        ("alerted_at", false),
        // When the agent last closed or reopened the item with `mc item close`. An outcome shown
        // on the item ("Outcome unknown") clears once this passes it.
        ("settled_at", false),
    ]
    .iter()
    .map(|(c, r)| ts(c, *r))
    .collect();
    let item_ts = item_ts.join(",\n    ");
    let content_changed = content_changed(V1_CONTENT_COLUMNS);

    format!(
        r#"
CREATE TABLE items (
    id              TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 32),
    kind            TEXT NOT NULL CHECK (kind IN ({kinds})),
    title           TEXT NOT NULL,
    why             TEXT NOT NULL,
    urgency_level   TEXT NOT NULL CHECK (urgency_level IN ({levels})),
    urgency_reason  TEXT,
    links           TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(links) AND json_type(links) = 'array'),
    source_session  TEXT,
    source_ticket   TEXT,
    added_by        TEXT NOT NULL CHECK (added_by IN ({added_by})),
    version         INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    blocks          TEXT REFERENCES items(id) CHECK (blocks IS NULL OR blocks <> id),
    state           TEXT NOT NULL CHECK (state IN ({states})),
    receipt         TEXT,
    ask             TEXT,
    recommendation  TEXT,
    options         TEXT CHECK (options IS NULL OR (json_valid(options) AND json_type(options) = 'array')),
    unlocks         TEXT,
    decision_text   TEXT,
    decision_via    TEXT CHECK (decision_via IS NULL OR decision_via IN ({vias})),
    rank            INTEGER NOT NULL CHECK (rank >= 1),
    ranked          INTEGER NOT NULL CHECK (ranked IN (0, 1)),
    note            TEXT,
    terminal        TEXT CHECK (terminal IS NULL OR (json_valid(terminal) AND json_type(terminal) = 'object')),
    -- The event that last set the state (a user action, or the event an mc write answered);
    -- null when the time or an mc write without --answers set it.
    state_event     TEXT REFERENCES events(id),
    -- Bumped by the trigger below on every change except rank and bookkeeping.
    content_rev     INTEGER NOT NULL DEFAULT 1 CHECK (content_rev >= 1),
    {item_ts},
    CHECK ((state IN ({closed})) = (closed_at IS NOT NULL)),
    CHECK (state <> 'deferred' OR defer_until IS NOT NULL),
    CHECK (kind = 'question' OR (ask IS NULL AND recommendation IS NULL AND options IS NULL
                                 AND unlocks IS NULL AND decision_text IS NULL)),
    CHECK (kind <> 'question' OR ask IS NOT NULL),
    CHECK (kind = 'do' OR terminal IS NULL),
    CHECK ((decision_text IS NULL) = (decision_at IS NULL) AND (decision_text IS NULL) = (decision_via IS NULL)),
    CHECK (decision_text IS NULL OR state IN ('decided', 'done', 'withdrawn')),
    CHECK (state <> 'decided' OR decision_text IS NOT NULL)
) STRICT;

CREATE INDEX items_state ON items(state);
CREATE INDEX items_blocks ON items(blocks);

-- What the user saw: every change to an item's content or state, by any writer, bumps
-- content_rev. Rank, version and bookkeeping columns do not. A decision names the revision
-- the user decided on.
CREATE TRIGGER items_content_rev AFTER UPDATE ON items
WHEN OLD.content_rev = NEW.content_rev AND ({content_changed})
BEGIN
    UPDATE items SET content_rev = content_rev + 1 WHERE id = NEW.id;
END;

{events}
CREATE TABLE messages (
    id            TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 128),
    at            TEXT NOT NULL CHECK (at GLOB '{TS_GLOB}'),
    sender        TEXT NOT NULL CHECK (sender IN ({senders})),
    item_id       TEXT REFERENCES items(id),
    text          TEXT NOT NULL,
    answers       TEXT REFERENCES events(id),
    relayed_from  TEXT,
    event_id      TEXT UNIQUE REFERENCES events(id),
    CHECK (event_id IS NULL OR sender = 'user')
) STRICT;

CREATE INDEX messages_thread ON messages(item_id, at);

CREATE TABLE sessions (
    id            TEXT PRIMARY KEY NOT NULL,
    client        TEXT NOT NULL CHECK (client IN ({clients})),
    label         TEXT,
    token_hash    TEXT NOT NULL UNIQUE,
    {sess_created},
    {sess_seen},
    {sess_revoked}
) STRICT;

CREATE TABLE pair_codes (
    code_hash     TEXT PRIMARY KEY NOT NULL,
    client        TEXT NOT NULL CHECK (client IN ('mac', 'phone')),
    {pc_created},
    {pc_expires},
    {pc_used}
) STRICT;

CREATE TABLE settings (
    key    TEXT PRIMARY KEY NOT NULL,
    value  TEXT NOT NULL CHECK (json_valid(value))
) STRICT;
"#,
        sess_created = ts("created_at", true),
        sess_seen = ts("last_seen_at", false),
        sess_revoked = ts("revoked_at", false),
        pc_created = ts("created_at", true),
        pc_expires = ts("expires_at", true),
        pc_used = ts("used_at", false),
    )
}

/// The event types each schema version's `events.type` CHECK allows. SQLite cannot change a
/// CHECK in place, so a new [`EventType`] needs a migration that rebuilds the events table
/// with the new list ([`rebuild_events`]); a test keeps the last list equal to the enum.
const V1_EVENT_TYPES: &[&str] = &[
    "message", "decide", "start", "putback", "done", "later", "drop", "add", "ping",
];
/// v2: the user's Reopen, and the user's own move in the queue (rank).
const V2_EVENT_TYPES: &[&str] = &[
    "message", "decide", "start", "putback", "done", "later", "drop", "add", "ping", "reopen",
    "rank",
];

/// v3: the user's Bring to queue, for a waiting item (slice 5).
const V3_EVENT_TYPES: &[&str] = &[
    "message", "decide", "start", "putback", "done", "later", "drop", "add", "ping", "reopen",
    "rank", "bring",
];

/// v7: focus mode's start and end (slice 18), made by the hub on its clock or by the user's End.
const V7_EVENT_TYPES: &[&str] = &[
    "message", "decide", "start", "putback", "done", "later", "drop", "add", "ping", "reopen",
    "rank", "bring", "focus",
];

/// The event types the newest schema allows.
pub const EVENT_TYPES: &[&str] = V7_EVENT_TYPES;

/// The types that may be saved without a device (the hub's own) and that never name an item,
/// per schema version: until v7 only the ping; v7 adds focus (no device on the clock, the
/// user's device on their End).
const V1_HUB_MADE: &[&str] = &["ping"];
const V7_HUB_MADE: &[&str] = &["ping", "focus"];

fn sql_list(values: &[&str]) -> String {
    values
        .iter()
        .map(|v| format!("'{v}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The events table and its indexes, with `types` (an SQL list) in the type CHECK.
fn events_table(types: &str) -> String {
    events_table_with(types, V1_HUB_MADE)
}

/// [`events_table`] with the types that may go without a device and never name an item
/// (`hub_made`). With the ping alone the SQL is exactly the released v1 to v3 text.
fn events_table_with(types: &str, hub_made: &[&str]) -> String {
    let (no_device, no_item, item_optional) = if hub_made == V1_HUB_MADE {
        (
            "type = 'ping' OR device IS NOT NULL".to_string(),
            "type <> 'ping' OR item_id IS NULL".to_string(),
            "type IN ('ping', 'message') OR item_id IS NOT NULL".to_string(),
        )
    } else {
        let list = sql_list(hub_made);
        (
            format!("type IN ({list}) OR device IS NOT NULL"),
            format!("type NOT IN ({list}) OR item_id IS NULL"),
            format!("type IN ({list},'message') OR item_id IS NOT NULL"),
        )
    };
    let statuses = EventStatus::sql_list();
    let outcomes = OutcomeKind::sql_list();
    let devices = Device::sql_list();
    let event_ts: Vec<String> = [
        ("at", true),
        ("outcome_at", false),
        ("last_sent_at", false),
        ("started_at", false),
        ("closed_at", false),
    ]
    .iter()
    .map(|(c, r)| ts(c, *r))
    .collect();
    let event_ts = event_ts.join(",\n    ");
    format!(
        r#"
CREATE TABLE events (
    id            TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 128),
    device        TEXT CHECK (device IS NULL OR device IN ({devices})),
    type          TEXT NOT NULL CHECK (type IN ({types})),
    item_id       TEXT REFERENCES items(id),
    payload       TEXT NOT NULL DEFAULT '{{}}' CHECK (json_valid(payload) AND json_type(payload) = 'object'),
    status        TEXT NOT NULL CHECK (status IN ({statuses})),
    outcome_kind  TEXT CHECK (outcome_kind IS NULL OR outcome_kind IN ({outcomes})),
    outcome_note  TEXT,
    send_count    INTEGER NOT NULL DEFAULT 0 CHECK (send_count >= 0),
    stuck         INTEGER NOT NULL DEFAULT 0 CHECK (stuck IN (0, 1)),
    {event_ts},
    CHECK ({no_device}),
    CHECK ({no_item}),
    CHECK ({item_optional}),
    CHECK ((status = 'closed') = (outcome_kind IS NOT NULL)),
    CHECK ((outcome_kind IS NULL) = (outcome_at IS NULL)),
    CHECK (outcome_kind IS NOT NULL OR outcome_note IS NULL),
    CHECK ((status = 'closed') = (closed_at IS NOT NULL)),
    CHECK (status <> 'started' OR started_at IS NOT NULL),
    CHECK (status NOT IN ('new', 'delivered') OR started_at IS NULL)
) STRICT;

CREATE INDEX events_open ON events(status, at);
CREATE INDEX events_item ON events(item_id);
"#
    )
}

/// Rebuilds the events table with a new type list, keeping every row and every reference to
/// it (items.state_event, messages.answers, messages.event_id). The SQLite table-rebuild
/// procedure: [`crate::store`] runs migrations with foreign keys off and checks them before
/// commit, so dropping the old table neither cascades nor rewrites the references.
fn rebuild_events(types: &[&str]) -> String {
    rebuild_events_with(types, V1_HUB_MADE)
}

/// [`rebuild_events`] with the types that may go without a device ([`events_table_with`]).
fn rebuild_events_with(types: &[&str], hub_made: &[&str]) -> String {
    format!(
        "{}
INSERT INTO events_new SELECT * FROM events;
DROP TABLE events;
         ALTER TABLE events_new RENAME TO events;
{}",
        events_table_with(&sql_list(types), hub_made)
            .split("CREATE INDEX")
            .next()
            .expect("the table comes first")
            .replacen("CREATE TABLE events (", "CREATE TABLE events_new (", 1),
        "CREATE INDEX events_open ON events(status, at);
CREATE INDEX events_item ON events(item_id);
",
    )
}

/// v4 (slice 6): a thread message's pictures, as a JSON array of names in `uploads/`; NULL for none.
/// Additive only: no row changes, so no rebuild.
const MESSAGE_IMAGES: &str = "
ALTER TABLE messages ADD COLUMN images TEXT
    CHECK (images IS NULL OR (json_valid(images) AND json_type(images) = 'array'));
";

/// Every migration in order. Migration `i` (0-based) brings `user_version` from `i` to `i + 1`.
/// A migration is never changed once released: stores in use were built by it.
pub fn migrations() -> Vec<String> {
    vec![
        v1(),
        rebuild_events(V2_EVENT_TYPES),
        v3(),
        MESSAGE_IMAGES.to_string(),
        v5(),
        v6(),
        v7(),
        v8(),
    ]
}

/// v8 (slice 19, piece 2): the hub's read marks, one per thread: read up to `at`. `thread` is
/// an item's id, or `general` for the general thread (so it cannot reference items; `mc check`
/// flags a mark whose item is missing). Additive: no row changes. At the upgrade every thread
/// starts as read: each thread with messages is marked at its newest message.
fn v8() -> String {
    let at = ts("at", true);
    let updated = ts("updated_at", true);
    format!(
        r#"
CREATE TABLE read_marks (
    thread        TEXT PRIMARY KEY NOT NULL CHECK (thread = 'general' OR (thread GLOB '[A-Z]-[1-9]*' AND length(thread) <= 32)),
    {at},
    {updated}
) STRICT;
INSERT INTO read_marks (thread, at, updated_at)
    SELECT coalesce(item_id, 'general'), max(at), max(at) FROM messages GROUP BY item_id;
"#
    )
}

/// v7 (slice 18, focus mode): the focus blocks, and the event type `focus`.
///
/// A block is its start, its end and the items in it (a JSON array of ids, in the order given).
/// Whether it is on is worked out from the clock, never stored: it is on from its start until
/// its end, unless it was ended. `ended_at` and `ended_by` record when and by whom it ended
/// (`clock` at its end, `user` by the End button, `agent` by `mc focus clear`), set with the
/// end event. `start_event` and
/// `end_event` are the events sent to the agent, set in the same transaction that saves each,
/// so each is sent once. The events table is rebuilt (a CHECK cannot change in place): `focus`
/// joins the types, and like the ping it may have no device and never names an item.
fn v7() -> String {
    let start = ts("start_at", true);
    let end = ts("end_at", true);
    let ended = ts("ended_at", false);
    let created = ts("created_at", true);
    let updated = ts("updated_at", true);
    format!(
        r#"{events}
CREATE TABLE focus_blocks (
    id            TEXT PRIMARY KEY NOT NULL CHECK (id GLOB 'F-[1-9]*' AND length(id) <= 24),
    {start},
    {end},
    items         TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(items) AND json_type(items) = 'array'),
    {ended},
    ended_by      TEXT CHECK (ended_by IS NULL OR ended_by IN ('clock', 'user', 'agent')),
    start_event   TEXT REFERENCES events(id),
    end_event     TEXT REFERENCES events(id),
    {created},
    {updated},
    CHECK (end_at > start_at),
    CHECK ((ended_at IS NULL) = (ended_by IS NULL)),
    CHECK (end_event IS NULL OR (ended_at IS NOT NULL AND start_event IS NOT NULL))
) STRICT;
CREATE INDEX focus_blocks_start ON focus_blocks(start_at);
"#,
        events = rebuild_events_with(V7_EVENT_TYPES, V7_HUB_MADE),
    )
}

fn content_changed(columns: &[&str]) -> String {
    columns
        .iter()
        .map(|c| format!("OLD.{c} IS NOT NEW.{c}"))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// v3 (slice 5, tracked work): the `waiting` state and its three columns (`waiting_on`,
/// `check_at`, `waiting_since`), a decision allowed on a waiting question (a decided question
/// whose follow-through is now someone else's keeps it), and the event type `bring`.
///
/// SQLite cannot change a CHECK in place, so the items table is rebuilt like the events table
/// in v2: create `items_new`, copy every row (the new columns null), drop, rename, then the
/// indexes and the content trigger again, with the new content columns. Foreign keys are off
/// around the migration ([`crate::store`]), so the references other tables hold to `items`
/// stay as they are, and `foreign_key_check` must pass before the commit.
fn v3() -> String {
    let kinds = Kind::sql_list();
    let states = sql_list(V3_STATES);
    let closed = sql_list(CLOSED_STATES);
    let levels = sql_list(V1_LEVELS);
    let added_by = sql_list(V1_ADDED_BY);
    let vias = DecisionVia::sql_list();
    let item_ts: Vec<String> = [
        ("deadline", false),
        ("verified_at", false),
        ("created_at", true),
        ("updated_at", true),
        ("defer_until", false),
        ("decision_at", false),
        ("closed_at", false),
        ("alerted_at", false),
        ("settled_at", false),
        ("check_at", false),
        ("waiting_since", false),
    ]
    .iter()
    .map(|(c, r)| ts(c, *r))
    .collect();
    let item_ts = item_ts.join(",\n    ");
    let changed = content_changed(CONTENT_COLUMNS);
    // Every v2 column, in the v2 order; the new ones start null.
    let v2_columns = "id, kind, title, why, urgency_level, urgency_reason, links, source_session, \
        source_ticket, added_by, version, blocks, state, receipt, ask, recommendation, options, \
        unlocks, decision_text, decision_via, rank, ranked, note, terminal, state_event, \
        content_rev, deadline, verified_at, created_at, updated_at, defer_until, decision_at, \
        closed_at, alerted_at, settled_at";
    format!(
        r#"
CREATE TABLE items_new (
    id              TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 32),
    kind            TEXT NOT NULL CHECK (kind IN ({kinds})),
    title           TEXT NOT NULL,
    why             TEXT NOT NULL,
    urgency_level   TEXT NOT NULL CHECK (urgency_level IN ({levels})),
    urgency_reason  TEXT,
    links           TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(links) AND json_type(links) = 'array'),
    source_session  TEXT,
    source_ticket   TEXT,
    added_by        TEXT NOT NULL CHECK (added_by IN ({added_by})),
    version         INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    blocks          TEXT REFERENCES items(id) CHECK (blocks IS NULL OR blocks <> id),
    state           TEXT NOT NULL CHECK (state IN ({states})),
    receipt         TEXT,
    ask             TEXT,
    recommendation  TEXT,
    options         TEXT CHECK (options IS NULL OR (json_valid(options) AND json_type(options) = 'array')),
    unlocks         TEXT,
    decision_text   TEXT,
    decision_via    TEXT CHECK (decision_via IS NULL OR decision_via IN ({vias})),
    rank            INTEGER NOT NULL CHECK (rank >= 1),
    ranked          INTEGER NOT NULL CHECK (ranked IN (0, 1)),
    note            TEXT,
    terminal        TEXT CHECK (terminal IS NULL OR (json_valid(terminal) AND json_type(terminal) = 'object')),
    state_event     TEXT REFERENCES events(id),
    content_rev     INTEGER NOT NULL DEFAULT 1 CHECK (content_rev >= 1),
    -- Waiting (v3): who or what it waits on, and what brings it back. Required while waiting.
    waiting_on      TEXT,
    {item_ts},
    CHECK ((state IN ({closed})) = (closed_at IS NOT NULL)),
    CHECK (state <> 'deferred' OR defer_until IS NOT NULL),
    CHECK (state <> 'waiting' OR (waiting_on IS NOT NULL AND waiting_since IS NOT NULL)),
    CHECK (kind = 'question' OR (ask IS NULL AND recommendation IS NULL AND options IS NULL
                                 AND unlocks IS NULL AND decision_text IS NULL)),
    CHECK (kind <> 'question' OR ask IS NOT NULL),
    CHECK (kind = 'do' OR terminal IS NULL),
    CHECK ((decision_text IS NULL) = (decision_at IS NULL) AND (decision_text IS NULL) = (decision_via IS NULL)),
    CHECK (decision_text IS NULL OR state IN ('decided', 'done', 'withdrawn', 'waiting')),
    CHECK (state <> 'decided' OR decision_text IS NOT NULL)
) STRICT;

INSERT INTO items_new ({v2_columns}) SELECT {v2_columns} FROM items;
DROP TABLE items;
ALTER TABLE items_new RENAME TO items;

CREATE INDEX items_state ON items(state);
CREATE INDEX items_blocks ON items(blocks);

CREATE TRIGGER items_content_rev AFTER UPDATE ON items
WHEN OLD.content_rev = NEW.content_rev AND ({changed})
BEGIN
    UPDATE items SET content_rev = content_rev + 1 WHERE id = NEW.id;
END;
{events}"#,
        events = rebuild_events(V3_EVENT_TYPES),
    )
}

/// v5 (slice 7, the queue grouped by level): the level `eventually`, `urgency_by_user` (the
/// user set the level), and no `ranked` column (every queue item is ranked: an unranked one
/// takes the place it had, inside its level).
///
/// Rebuilt as in v3. The ranks of the items in the queue (open, doing, deferred) are made
/// their place in the new order, level first and then the order they had (ranked by rank,
/// then unranked oldest first), so each level keeps its order and a rank stays the item's
/// place in the queue. Other items keep their rank.
fn v5() -> String {
    let kinds = Kind::sql_list();
    let states = sql_list(V3_STATES);
    let closed = sql_list(CLOSED_STATES);
    let levels = sql_list(V5_LEVELS);
    let added_by = sql_list(V1_ADDED_BY);
    let vias = DecisionVia::sql_list();
    let queued = sql_list(&["open", "doing", "deferred"]);
    let order = {
        let arms: Vec<String> = V5_LEVELS
            .iter()
            .enumerate()
            .map(|(i, l)| format!("WHEN '{l}' THEN {i}"))
            .collect();
        format!("CASE urgency_level {} END", arms.join(" "))
    };
    let item_ts: Vec<String> = [
        ("deadline", false),
        ("verified_at", false),
        ("created_at", true),
        ("updated_at", true),
        ("defer_until", false),
        ("decision_at", false),
        ("closed_at", false),
        ("alerted_at", false),
        ("settled_at", false),
        ("check_at", false),
        ("waiting_since", false),
    ]
    .iter()
    .map(|(c, r)| ts(c, *r))
    .collect();
    let item_ts = item_ts.join(",\n    ");
    let changed = content_changed(CONTENT_COLUMNS);
    // Every v4 column but rank and ranked, which the copy below sets.
    let kept = "id, kind, title, why, urgency_level, urgency_reason, links, source_session, \
        source_ticket, added_by, version, blocks, state, receipt, ask, recommendation, options, \
        unlocks, decision_text, decision_via, note, terminal, state_event, content_rev, \
        waiting_on, deadline, verified_at, created_at, updated_at, defer_until, decision_at, \
        closed_at, alerted_at, settled_at, check_at, waiting_since";
    format!(
        r#"
CREATE TABLE items_new (
    id              TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 32),
    kind            TEXT NOT NULL CHECK (kind IN ({kinds})),
    title           TEXT NOT NULL,
    why             TEXT NOT NULL,
    urgency_level   TEXT NOT NULL CHECK (urgency_level IN ({levels})),
    urgency_reason  TEXT,
    -- The user set the level (slice 7); the agent setting it clears this.
    urgency_by_user INTEGER NOT NULL DEFAULT 0 CHECK (urgency_by_user IN (0, 1)),
    links           TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(links) AND json_type(links) = 'array'),
    source_session  TEXT,
    source_ticket   TEXT,
    added_by        TEXT NOT NULL CHECK (added_by IN ({added_by})),
    version         INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    blocks          TEXT REFERENCES items(id) CHECK (blocks IS NULL OR blocks <> id),
    state           TEXT NOT NULL CHECK (state IN ({states})),
    receipt         TEXT,
    ask             TEXT,
    recommendation  TEXT,
    options         TEXT CHECK (options IS NULL OR (json_valid(options) AND json_type(options) = 'array')),
    unlocks         TEXT,
    decision_text   TEXT,
    decision_via    TEXT CHECK (decision_via IS NULL OR decision_via IN ({vias})),
    rank            INTEGER NOT NULL CHECK (rank >= 1),
    note            TEXT,
    terminal        TEXT CHECK (terminal IS NULL OR (json_valid(terminal) AND json_type(terminal) = 'object')),
    state_event     TEXT REFERENCES events(id),
    content_rev     INTEGER NOT NULL DEFAULT 1 CHECK (content_rev >= 1),
    waiting_on      TEXT,
    {item_ts},
    CHECK ((state IN ({closed})) = (closed_at IS NOT NULL)),
    CHECK (state <> 'deferred' OR defer_until IS NOT NULL),
    CHECK (state <> 'waiting' OR (waiting_on IS NOT NULL AND waiting_since IS NOT NULL)),
    CHECK (kind = 'question' OR (ask IS NULL AND recommendation IS NULL AND options IS NULL
                                 AND unlocks IS NULL AND decision_text IS NULL)),
    CHECK (kind <> 'question' OR ask IS NOT NULL),
    CHECK (kind = 'do' OR terminal IS NULL),
    CHECK ((decision_text IS NULL) = (decision_at IS NULL) AND (decision_text IS NULL) = (decision_via IS NULL)),
    CHECK (decision_text IS NULL OR state IN ('decided', 'done', 'withdrawn', 'waiting')),
    CHECK (state <> 'decided' OR decision_text IS NOT NULL)
) STRICT;

INSERT INTO items_new (rowid, {kept}, rank)
SELECT rowid, {kept},
       CASE WHEN state IN ({queued}) THEN
           ROW_NUMBER() OVER (
               PARTITION BY state IN ({queued})
               ORDER BY {order}, ranked DESC, CASE WHEN ranked = 1 THEN rank END, created_at, id)
       ELSE rank END
FROM items;
DROP TABLE items;
ALTER TABLE items_new RENAME TO items;

CREATE INDEX items_state ON items(state);
CREATE INDEX items_blocks ON items(blocks);

CREATE TRIGGER items_content_rev AFTER UPDATE ON items
WHEN OLD.content_rev = NEW.content_rev AND ({changed})
BEGIN
    UPDATE items SET content_rev = content_rev + 1 WHERE id = NEW.id;
END;
"#
    )
}

/// v6 (the second copy): the agent's stored value `gilfoyle` becomes the role `chief-of-staff`,
/// in `items.added_by` and `messages.sender`, and the settings key `gilfoyle_state` becomes
/// `agent_state`. Nothing else changes: no event is written, and message text is kept as it
/// is.
///
/// Both tables are rebuilt as in v3 and v5 (a CHECK cannot change in place), the value mapped
/// in the copy. An UPDATE would not do: `added_by` is a content column, so the trigger would
/// bump `content_rev` on every one of the agent's items, and a decision made on the revision
/// the user saw would then be refused as changed. The copy keeps every row's rowid and
/// `content_rev`.
fn v6() -> String {
    let kinds = Kind::sql_list();
    let states = sql_list(V3_STATES);
    let closed = sql_list(CLOSED_STATES);
    let levels = sql_list(V5_LEVELS);
    let added_by = sql_list(V6_ADDED_BY);
    let senders = sql_list(V6_SENDERS);
    let vias = DecisionVia::sql_list();
    let item_ts: Vec<String> = [
        ("deadline", false),
        ("verified_at", false),
        ("created_at", true),
        ("updated_at", true),
        ("defer_until", false),
        ("decision_at", false),
        ("closed_at", false),
        ("alerted_at", false),
        ("settled_at", false),
        ("check_at", false),
        ("waiting_since", false),
    ]
    .iter()
    .map(|(c, r)| ts(c, *r))
    .collect();
    let item_ts = item_ts.join(",\n    ");
    let changed = content_changed(CONTENT_COLUMNS);
    let rename =
        |col: &str| format!("CASE {col} WHEN 'gilfoyle' THEN 'chief-of-staff' ELSE {col} END");
    // Every v5 column, in the v5 order.
    let columns = [
        "id",
        "kind",
        "title",
        "why",
        "urgency_level",
        "urgency_reason",
        "urgency_by_user",
        "links",
        "source_session",
        "source_ticket",
        "added_by",
        "version",
        "blocks",
        "state",
        "receipt",
        "ask",
        "recommendation",
        "options",
        "unlocks",
        "decision_text",
        "decision_via",
        "rank",
        "note",
        "terminal",
        "state_event",
        "content_rev",
        "waiting_on",
        "deadline",
        "verified_at",
        "created_at",
        "updated_at",
        "defer_until",
        "decision_at",
        "closed_at",
        "alerted_at",
        "settled_at",
        "check_at",
        "waiting_since",
    ];
    let item_cols = columns.join(", ");
    let item_vals = columns
        .iter()
        .map(|c| {
            if *c == "added_by" {
                rename(c)
            } else {
                c.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sender = rename("sender");
    format!(
        r#"
CREATE TABLE items_new (
    id              TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 32),
    kind            TEXT NOT NULL CHECK (kind IN ({kinds})),
    title           TEXT NOT NULL,
    why             TEXT NOT NULL,
    urgency_level   TEXT NOT NULL CHECK (urgency_level IN ({levels})),
    urgency_reason  TEXT,
    -- The user set the level (slice 7); the agent setting it clears this.
    urgency_by_user INTEGER NOT NULL DEFAULT 0 CHECK (urgency_by_user IN (0, 1)),
    links           TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(links) AND json_type(links) = 'array'),
    source_session  TEXT,
    source_ticket   TEXT,
    added_by        TEXT NOT NULL CHECK (added_by IN ({added_by})),
    version         INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    blocks          TEXT REFERENCES items(id) CHECK (blocks IS NULL OR blocks <> id),
    state           TEXT NOT NULL CHECK (state IN ({states})),
    receipt         TEXT,
    ask             TEXT,
    recommendation  TEXT,
    options         TEXT CHECK (options IS NULL OR (json_valid(options) AND json_type(options) = 'array')),
    unlocks         TEXT,
    decision_text   TEXT,
    decision_via    TEXT CHECK (decision_via IS NULL OR decision_via IN ({vias})),
    rank            INTEGER NOT NULL CHECK (rank >= 1),
    note            TEXT,
    terminal        TEXT CHECK (terminal IS NULL OR (json_valid(terminal) AND json_type(terminal) = 'object')),
    state_event     TEXT REFERENCES events(id),
    content_rev     INTEGER NOT NULL DEFAULT 1 CHECK (content_rev >= 1),
    waiting_on      TEXT,
    {item_ts},
    CHECK ((state IN ({closed})) = (closed_at IS NOT NULL)),
    CHECK (state <> 'deferred' OR defer_until IS NOT NULL),
    CHECK (state <> 'waiting' OR (waiting_on IS NOT NULL AND waiting_since IS NOT NULL)),
    CHECK (kind = 'question' OR (ask IS NULL AND recommendation IS NULL AND options IS NULL
                                 AND unlocks IS NULL AND decision_text IS NULL)),
    CHECK (kind <> 'question' OR ask IS NOT NULL),
    CHECK (kind = 'do' OR terminal IS NULL),
    CHECK ((decision_text IS NULL) = (decision_at IS NULL) AND (decision_text IS NULL) = (decision_via IS NULL)),
    CHECK (decision_text IS NULL OR state IN ('decided', 'done', 'withdrawn', 'waiting')),
    CHECK (state <> 'decided' OR decision_text IS NOT NULL)
) STRICT;
INSERT INTO items_new (rowid, {item_cols})
SELECT rowid, {item_vals} FROM items;
DROP TABLE items;
ALTER TABLE items_new RENAME TO items;
CREATE INDEX items_state ON items(state);
CREATE INDEX items_blocks ON items(blocks);
CREATE TRIGGER items_content_rev AFTER UPDATE ON items
WHEN OLD.content_rev = NEW.content_rev AND ({changed})
BEGIN
    UPDATE items SET content_rev = content_rev + 1 WHERE id = NEW.id;
END;

CREATE TABLE messages_new (
    id            TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 128),
    at            TEXT NOT NULL CHECK (at GLOB '{TS_GLOB}'),
    sender        TEXT NOT NULL CHECK (sender IN ({senders})),
    item_id       TEXT REFERENCES items(id),
    text          TEXT NOT NULL,
    answers       TEXT REFERENCES events(id),
    relayed_from  TEXT,
    event_id      TEXT UNIQUE REFERENCES events(id),
    images        TEXT CHECK (images IS NULL OR (json_valid(images) AND json_type(images) = 'array')),
    CHECK (event_id IS NULL OR sender = 'user')
) STRICT;
INSERT INTO messages_new (rowid, id, at, sender, item_id, text, answers, relayed_from, event_id, images)
SELECT rowid, id, at, {sender}, item_id, text, answers, relayed_from, event_id, images FROM messages;
DROP TABLE messages;
ALTER TABLE messages_new RENAME TO messages;
CREATE INDEX messages_thread ON messages(item_id, at);

UPDATE settings SET key = 'agent_state' WHERE key = 'gilfoyle_state';
"#
    )
}

/// The schema version this binary writes.
pub fn current_version() -> i64 {
    migrations().len() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventType;

    #[test]
    fn the_newest_levels_are_the_enum_in_queue_order() {
        use crate::model::UrgencyLevel;
        let want: Vec<&str> = UrgencyLevel::ALL.iter().map(|l| l.as_str()).collect();
        assert_eq!(LEVELS, want.as_slice());
        for (i, l) in UrgencyLevel::ALL.iter().enumerate() {
            assert_eq!(l.order(), i as i64);
        }
    }

    #[test]
    fn the_newest_senders_and_added_by_are_the_enums() {
        use crate::model::{AddedBy, MessageFrom};
        assert_eq!(sql_list(ADDED_BY), AddedBy::sql_list());
        assert_eq!(sql_list(SENDERS), MessageFrom::sql_list());
        // Released migrations keep the value they were built with.
        let v1 = &migrations()[0];
        assert!(v1.contains("added_by IN ('gilfoyle','user')"), "{v1}");
        assert!(v1.contains("sender IN ('user','gilfoyle')"), "{v1}");
    }

    #[test]
    fn the_newest_states_are_the_enum() {
        use crate::model::State;
        let mut want: Vec<&str> = State::ALL.iter().map(|t| t.as_str()).collect();
        let mut have = STATES.to_vec();
        want.sort_unstable();
        have.sort_unstable();
        assert_eq!(have, want);
        let mut closed: Vec<&str> = State::CLOSED.iter().map(|t| t.as_str()).collect();
        closed.sort_unstable();
        let mut frozen = CLOSED_STATES.to_vec();
        frozen.sort_unstable();
        assert_eq!(frozen, closed);
    }

    #[test]
    fn the_newest_event_types_are_the_enum() {
        let mut want: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        let mut have = EVENT_TYPES.to_vec();
        want.sort_unstable();
        have.sort_unstable();
        assert_eq!(have, want);
    }

    #[test]
    fn every_migration_builds_and_the_last_allows_every_type() {
        let mem = rusqlite::Connection::open_in_memory().unwrap();
        for sql in migrations() {
            mem.execute_batch(&sql).unwrap();
        }
        let sql: String = mem
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'events'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            sql.contains(&format!("type IN ({})", sql_list(EVENT_TYPES))),
            "{sql}"
        );
    }
}
