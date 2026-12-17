//! Validation shared by `mc` and the hub: JSON input reading with exact field paths, length
//! and one-line limits, the per-kind schema, options and the link allowlist (impl-notes,
//! "Validation limits" and "Links").
//!
//! Every failure is `Error::Rejected { error, field }` (exit 2). Messages never repeat a field's
//! value, only its name, so nothing a writer sent is echoed back.

use std::collections::HashSet;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::model::{
    AddedBy, Item, Kind, Link, QuickOption, Source, Terminal, Urgency, UrgencyLevel,
};

pub const TITLE_MAX: usize = 200;
pub const WHY_MAX: usize = 300;
pub const URGENCY_REASON_MAX: usize = 200;
pub const ASK_MAX: usize = 300;
pub const RECOMMENDATION_MAX: usize = 300;
pub const UNLOCKS_MAX: usize = 300;
pub const RECEIPT_MAX: usize = 300;
/// The agent's working note on an item (slice 5): free text, newlines allowed.
pub const NOTE_MAX: usize = 800;
/// A reopen's reason, a promote's reason, and an event outcome's note: one line.
pub const REASON_MAX: usize = 300;
/// What a waiting item waits on: one line.
pub const WAITING_ON_MAX: usize = 300;
pub const OPTIONS_MAX: usize = 4;
pub const OPTION_ID_MAX: usize = 32;
pub const OPTION_LABEL_MAX: usize = 80;
pub const LINKS_MAX: usize = 10;
pub const LINK_LABEL_MAX: usize = 80;
pub const URL_MAX: usize = 2000;
pub const SOURCE_MAX: usize = 100;
/// Each part of a `do` item's `terminal`.
pub const TERMINAL_MAX: usize = 200;
/// Thread messages and event text.
pub const TEXT_MAX: usize = 8000;
/// A thread message: the user's text, plus room for a prefix such as "Decided (via telegram): ".
pub const MESSAGE_MAX: usize = TEXT_MAX + 32;
/// The user's own `add`.
pub const ADD_TITLE_MAX: usize = 200;
pub const ADD_NOTE_MAX: usize = 2000;

/// Every field name the input schemas use (items, close, rank, events, messages). Error
/// paths are built from these only; any other key is the sender's text and is never repeated.
pub const FIELD_NAMES: &[&str] = &[
    "addedBy",
    "alertedAt",
    "answers",
    "ask",
    "at",
    "blocks",
    "checkAt",
    "closedAt",
    "command",
    "createdAt",
    "deadline",
    "decision",
    "deferUntil",
    "device",
    "id",
    "ids",
    "itemId",
    "kind",
    "label",
    "level",
    "links",
    "note",
    "optionId",
    "options",
    "outcome",
    "payload",
    "position",
    "rank",
    "reason",
    "receipt",
    "recommendation",
    "relayedFrom",
    "sentence",
    "setBy",
    "session",
    "source",
    "state",
    "terminal",
    "text",
    "ticket",
    "title",
    "type",
    "unlocks",
    "until",
    "updatedAt",
    "url",
    "urgency",
    "verifiedAt",
    "version",
    "via",
    "waitingOn",
    "waitingSince",
    "why",
];

pub fn is_field_name(k: &str) -> bool {
    FIELD_NAMES.contains(&k)
}

fn reject(error: impl Into<String>, field: &str) -> Error {
    Error::rejected(error, field)
}

// ---------------------------------------------------------------------------------------------
// Strings

/// One line (no `\n` or `\r`), at most `max` characters, and not blank when `required`.
pub fn one_line(field: &str, s: &str, max: usize, required: bool) -> Result<()> {
    if s.contains(['\n', '\r']) {
        return Err(reject(format!("{field} must be one line"), field));
    }
    text(field, s, max, required)
}

/// At most `max` characters, and not blank when `required`. Newlines allowed.
pub fn text(field: &str, s: &str, max: usize, required: bool) -> Result<()> {
    if required && s.trim().is_empty() {
        return Err(reject(format!("{field} is required"), field));
    }
    let n = s.chars().count();
    if n > max {
        return Err(reject(
            format!("{field} is {n} characters, at most {max}"),
            field,
        ));
    }
    Ok(())
}

/// Item ids as `mc` assigns them: `Q-41`, `R-42`, `D-43`.
pub fn is_item_id(s: &str) -> bool {
    let Some((prefix, n)) = s.split_once('-') else {
        return false;
    };
    matches!(prefix, "Q" | "R" | "D")
        && (1..=12).contains(&n.len())
        && n.bytes().all(|b| b.is_ascii_digit())
        && !n.starts_with('0')
}

pub fn item_id(field: &str, s: &str) -> Result<String> {
    if is_item_id(s) {
        Ok(s.to_string())
    } else {
        Err(reject(
            format!("{field} is not an item id like Q-41"),
            field,
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Links

/// A shared doc's name: `[A-Za-z0-9._-]+\.md`, with something before `.md`, no leading dot
/// and no `..`. So it is one path segment that can never name a parent, a hidden file or a
/// temp file (`mc doc share` writes its temp files with a leading dot).
pub fn is_doc_name(name: &str) -> bool {
    name.len() > 3
        && name.len() <= 128
        && name.ends_with(".md")
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Checks a link target against the allowlist. The reason names the rule, never the URL.
///
/// - `https://` (lowercase scheme) with a host equal to, or a subdomain of, one of the
///   settings' `link_hosts`, given as `hosts`.
///   The host runs to the end or to the first `/`, `?` or `#`; it is compared lowercased and
///   may only hold `[a-z0-9.-]`, with no empty labels. So userinfo (`@`), ports (`:`),
///   percent-escapes and any non-ASCII (IDN) host are rejected.
/// - `codex://` followed by printable non-space ASCII.
/// - `/docs/<name>` with a name [`is_doc_name`] accepts.
///
/// Anywhere in the URL: no whitespace, no control characters, no backslash, ASCII only.
pub fn check_url(url: &str, hosts: &[String]) -> std::result::Result<(), String> {
    if url.chars().count() > URL_MAX {
        return Err(format!("is longer than {URL_MAX} characters"));
    }
    if url.is_empty() {
        return Err("is empty".into());
    }
    if !url.is_ascii() {
        return Err("must be ASCII (no Unicode or IDN hosts)".into());
    }
    if url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err("contains whitespace or control characters".into());
    }
    if url.contains('\\') {
        return Err("contains a backslash".into());
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let host = rest[..end].to_ascii_lowercase();
        if host.is_empty() {
            return Err("has no host".into());
        }
        if !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        {
            return Err(
                "host may only hold letters, digits, dots and hyphens (no user, port or escapes)"
                    .into(),
            );
        }
        if host.split('.').any(str::is_empty) {
            return Err("host has an empty label".into());
        }
        let allowed = hosts
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")));
        if !allowed {
            return Err(if hosts.is_empty() {
                "host is not allowed (the settings allow no https:// link hosts)".to_string()
            } else {
                format!(
                    "host is not allowed (allowed: {} and their subdomains)",
                    hosts.join(", ")
                )
            });
        }
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("codex://") {
        if rest.is_empty() || !rest.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err("codex link must be followed by printable non-space ASCII".into());
        }
        return Ok(());
    }
    if let Some(name) = url.strip_prefix("/docs/") {
        if !is_doc_name(name) {
            return Err(
                "shared doc link must be /docs/<name>.md with [A-Za-z0-9._-] only, no leading \
                 dot and no .."
                    .into(),
            );
        }
        return Ok(());
    }
    Err("must be https:// on an allowed host, codex://, or /docs/<name>.md".into())
}

// ---------------------------------------------------------------------------------------------
// The whole item

/// Validates an item's content: required fields per kind, limits, options and links (on the
/// settings' link hosts, `hosts`).
pub fn check_item(it: &Item, hosts: &[String]) -> Result<()> {
    one_line("title", &it.title, TITLE_MAX, true)?;
    // Empty on a waiting item added without one (slice 7), and on such an item once the user
    // brought it back. A why that is given is never blank (read_content).
    one_line("why", &it.why, WHY_MAX, false)?;
    if let Some(r) = &it.urgency.reason {
        one_line("urgency.reason", r, URGENCY_REASON_MAX, false)?;
    }
    if let Some(s) = &it.source.session {
        one_line("source.session", s, SOURCE_MAX, false)?;
    }
    if let Some(s) = &it.source.ticket {
        one_line("source.ticket", s, SOURCE_MAX, false)?;
    }
    if let Some(r) = &it.receipt {
        one_line("receipt", r, RECEIPT_MAX, false)?;
    }
    if let Some(n) = &it.note {
        text("note", n, NOTE_MAX, false)?;
    }
    if let Some(w) = &it.waiting_on {
        one_line("waitingOn", w, WAITING_ON_MAX, true)?;
    }
    if it.state == crate::model::State::Waiting && it.waiting_on.is_none() {
        return Err(reject(
            "waitingOn is required on a waiting item",
            "waitingOn",
        ));
    }

    if it.links.len() > LINKS_MAX {
        return Err(reject(
            format!("{} links, at most {LINKS_MAX}", it.links.len()),
            "links",
        ));
    }
    for (i, l) in it.links.iter().enumerate() {
        one_line(&format!("links[{i}].label"), &l.label, LINK_LABEL_MAX, true)?;
        let field = format!("links[{i}].url");
        check_url(&l.url, hosts).map_err(|why| reject(format!("{field} {why}"), &field))?;
    }

    if let Some(t) = &it.terminal {
        if it.kind != Kind::Do {
            return Err(reject("terminal is for do items only", "terminal"));
        }
        for (field, v) in [
            ("terminal.session", &t.session),
            ("terminal.command", &t.command),
            ("terminal.sentence", &t.sentence),
        ] {
            one_line(field, v, TERMINAL_MAX, true)?;
            if let Some(rule) = crate::secrets::scan_str(v) {
                return Err(reject(format!("secret detected (rule {rule})"), field));
            }
        }
    }

    let question = it.kind == Kind::Question;
    if !question {
        for (field, set) in [
            ("ask", it.ask.is_some()),
            ("recommendation", it.recommendation.is_some()),
            ("options", it.options.is_some()),
            ("unlocks", it.unlocks.is_some()),
        ] {
            if set {
                return Err(reject(format!("{field} is for questions only"), field));
            }
        }
        return Ok(());
    }
    match &it.ask {
        Some(a) => one_line("ask", a, ASK_MAX, true)?,
        None => return Err(reject("ask is required on a question", "ask")),
    }
    if let Some(r) = &it.recommendation {
        one_line("recommendation", r, RECOMMENDATION_MAX, false)?;
    }
    if let Some(u) = &it.unlocks {
        one_line("unlocks", u, UNLOCKS_MAX, false)?;
    }
    if let Some(opts) = &it.options {
        if opts.len() > OPTIONS_MAX {
            return Err(reject(
                format!("{} options, at most {OPTIONS_MAX}", opts.len()),
                "options",
            ));
        }
        let mut seen = HashSet::new();
        for (i, o) in opts.iter().enumerate() {
            let field = format!("options[{i}].id");
            let id_ok = (1..=OPTION_ID_MAX).contains(&o.id.len())
                && o.id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !id_ok {
                return Err(reject(
                    format!("{field} must be 1 to {OPTION_ID_MAX} of [a-z0-9-]"),
                    &field,
                ));
            }
            if !seen.insert(o.id.as_str()) {
                return Err(reject(
                    format!("{field} repeats an earlier option id"),
                    &field,
                ));
            }
            one_line(
                &format!("options[{i}].label"),
                &o.label,
                OPTION_LABEL_MAX,
                true,
            )?;
        }
    }
    Ok(())
}

/// [`check_item`], then normal form: an empty options list (no quick answers) is stored as
/// none.
pub fn finish_item(it: &mut Item, hosts: &[String]) -> Result<()> {
    check_item(it, hosts)?;
    if it.options.as_ref().is_some_and(Vec::is_empty) {
        it.options = None;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Events and messages (the hub's writes, and the agent's replies)

/// Rejects a write whose strings hold a secret, naming the field under `prefix`.
fn no_secret(v: &Value, prefix: &str) -> Result<()> {
    if let Some(hit) = crate::secrets::scan_json(v) {
        let field = match hit.field.as_str() {
            "(body)" => prefix.to_string(),
            f => format!("{prefix}.{f}"),
        };
        return Err(reject(
            format!("secret detected (rule {})", hit.rule),
            &field,
        ));
    }
    Ok(())
}

/// Event and message ids (made by the page or by `mc`): 1 to 64 of `[A-Za-z0-9_-]`, and not
/// a secret (an id is echoed in delivery and in errors, so it is scanned like any text).
pub fn record_id(id: &str) -> Result<()> {
    let ok = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        return Err(reject("id must be 1 to 64 of [A-Za-z0-9_-]", "id"));
    }
    no_secret(&Value::String(id.to_string()), "id")
}

/// Validates an event before it is stored: payload shape per type, limits, which types carry
/// an item and a device, and the secret scan over the payload.
pub fn event(e: &crate::model::Event) -> Result<()> {
    match (e.event_type.item_id_rule(), e.item_id.is_some()) {
        (Some(true), false) => {
            return Err(reject(
                format!("{} needs an itemId", e.event_type),
                "itemId",
            ));
        }
        (Some(false), true) => {
            return Err(reject(format!("{} has no itemId", e.event_type), "itemId"));
        }
        _ => {}
    }
    event_content(e)
}

/// [`event`] without the itemId rule: for an add, checked before the item it creates exists.
pub fn event_content(e: &crate::model::Event) -> Result<()> {
    use crate::model::EventType as T;
    record_id(&e.id)?;
    if let Some(o) = &e.outcome
        && let Some(n) = &o.note
    {
        one_line("outcome.note", n, REASON_MAX, false)?;
        no_secret(&Value::String(n.clone()), "outcome.note")?;
    }
    if !e.event_type.device_optional() && e.device.is_none() {
        return Err(reject("device is required", "device"));
    }
    if let Some(problem) = crate::model::payload_problem(e.event_type, &e.payload) {
        return Err(reject(problem, "payload"));
    }
    no_secret(&e.payload, "payload")?;
    let s = |k: &str| e.payload.get(k).and_then(Value::as_str);
    let pictures = crate::model::payload_images(&e.payload);
    if matches!(e.event_type, T::Message | T::Decide) {
        images("payload.images", &pictures)?;
    }
    match e.event_type {
        // A message may be pictures only; a decision may have no words at all (an empty Decide).
        T::Message => text(
            "payload.text",
            s("text").unwrap_or(""),
            TEXT_MAX,
            pictures.is_empty(),
        )?,
        T::Decide => {
            if let Some(t) = s("text") {
                text("payload.text", t, TEXT_MAX, true)?;
            }
            if let Some(o) = s("optionId") {
                let ok = (1..=OPTION_ID_MAX).contains(&o.len())
                    && o.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !ok {
                    return Err(reject(
                        "payload.optionId is not an option id",
                        "payload.optionId",
                    ));
                }
            }
        }
        T::Add => {
            one_line(
                "payload.title",
                s("title").unwrap_or(""),
                ADD_TITLE_MAX,
                true,
            )?;
            if let Some(n) = s("note") {
                text("payload.note", n, ADD_NOTE_MAX, false)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validates a thread message's own fields. Whether `answers` fits is checked against the
/// store by `Message::insert`.
pub fn message(m: &crate::model::Message) -> Result<()> {
    record_id(&m.id)?;
    // A user message may be pictures only (slice 6); the agent's always has words.
    let words_needed = m.images.is_empty() || m.from != crate::model::MessageFrom::User;
    text("text", &m.text, MESSAGE_MAX, words_needed)?;
    no_secret(&Value::String(m.text.clone()), "text")?;
    if let Some(r) = &m.relayed_from {
        one_line("relayedFrom", r, SOURCE_MAX, true)?;
        no_secret(&Value::String(r.clone()), "relayedFrom")?;
    }
    images("images", &m.images)?;
    Ok(())
}

/// A message's pictures: at most [`crate::uploads::MAX_PER_MESSAGE`], each a name as
/// [`crate::uploads::save`] makes them, none twice.
pub fn images(field: &str, names: &[String]) -> Result<()> {
    use crate::uploads;
    if names.len() > uploads::MAX_PER_MESSAGE {
        return Err(reject(
            format!(
                "{field} has {}, at most {}",
                names.len(),
                uploads::MAX_PER_MESSAGE
            ),
            field,
        ));
    }
    for (i, n) in names.iter().enumerate() {
        if !uploads::is_name(n) {
            return Err(reject(format!("{field}[{i}] is not a picture name"), field));
        }
        if names[..i].contains(n) {
            return Err(reject(format!("{field}[{i}] is there twice"), field));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reading JSON input

/// A JSON object being read field by field. Every error names the field's full path; fields
/// left over at [`Obj::finish`] are unknown and rejected.
pub struct Obj {
    map: Map<String, Value>,
    path: String,
}

impl Obj {
    /// `path` is the object's own path ("" for the top level).
    pub fn new(v: Value, path: &str) -> Result<Obj> {
        match v {
            Value::Object(map) => Ok(Obj {
                map,
                path: path.to_string(),
            }),
            _ => {
                let field = if path.is_empty() { "(body)" } else { path };
                Err(reject(format!("{field} must be a JSON object"), field))
            }
        }
    }

    pub fn field(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_string()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    /// Absent or null: None.
    pub fn take<T: DeserializeOwned + Expected>(&mut self, key: &str) -> Result<Option<T>> {
        Ok(self.take_nullable(key)?.flatten())
    }

    /// Absent: None. Null: Some(None). A value: Some(Some(v)).
    pub fn take_nullable<T: DeserializeOwned + Expected>(
        &mut self,
        key: &str,
    ) -> Result<Option<Option<T>>> {
        match self.map.remove(key) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(v) => {
                let field = self.field(key);
                convert(v, &field).map(|t| Some(Some(t)))
            }
        }
    }

    /// Removes and returns the raw value, if present.
    pub fn take_value(&mut self, key: &str) -> Option<Value> {
        self.map.remove(key)
    }

    pub fn required<T: DeserializeOwned + Expected>(&mut self, key: &str) -> Result<T> {
        let field = self.field(key);
        self.take(key)?
            .ok_or_else(|| reject(format!("{field} is required"), &field))
    }

    /// Rejects the first of `keys` that is present, with `why` after the field name.
    pub fn forbid(&self, keys: &[&str], why: &str) -> Result<()> {
        if let Some(k) = keys.iter().find(|k| self.map.contains_key(**k)) {
            let field = self.field(k);
            return Err(reject(format!("{field} {why}"), &field));
        }
        Ok(())
    }

    /// Fails if any field was not taken. The error names the containing object, not the
    /// unknown key, which is the sender's text.
    pub fn finish(self) -> Result<()> {
        if !self.map.is_empty() {
            let field = if self.path.is_empty() {
                "(body)".to_string()
            } else {
                self.path.clone()
            };
            return Err(reject(format!("{field} has an unknown field"), &field));
        }
        Ok(())
    }
}

/// What a field accepts, for error messages. Messages say what was expected and never what
/// was sent, so an error cannot repeat a value (a secret the scanner missed included).
pub trait Expected {
    fn expected() -> String;
}

impl Expected for String {
    fn expected() -> String {
        "a string".into()
    }
}

impl Expected for i64 {
    fn expected() -> String {
        "an integer".into()
    }
}

impl Expected for Vec<String> {
    fn expected() -> String {
        "a list of strings".into()
    }
}

/// Deserializes one value, naming `field` and what it expects on failure. serde's own message
/// is dropped: it can quote the value.
fn convert<T: DeserializeOwned + Expected>(v: Value, field: &str) -> Result<T> {
    serde_json::from_value(v)
        .map_err(|_| reject(format!("{field} must be {}", T::expected()), field))
}

fn time_field(obj: &mut Obj, key: &str) -> Result<Option<Option<Timestamp>>> {
    let field = obj.field(key);
    match obj.take_nullable::<String>(key)? {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(s)) => Timestamp::parse_input(&s)
            .map(|t| Some(Some(t)))
            .map_err(|_| reject(format!("{field} must be an RFC 3339 time"), &field)),
    }
}

pub fn read_urgency(v: Value, path: &str) -> Result<Urgency> {
    let mut o = Obj::new(v, path)?;
    let level: UrgencyLevel = o.required("level")?;
    let reason: Option<String> = o.take("reason")?;
    o.finish()?;
    // A level set here is the agent's: never marked as the user's.
    Ok(Urgency {
        level,
        reason,
        set_by: None,
    })
}

fn read_source(v: Value, path: &str) -> Result<Source> {
    let mut o = Obj::new(v, path)?;
    let session = o.take("session")?;
    let ticket = o.take("ticket")?;
    o.finish()?;
    Ok(Source { session, ticket })
}

fn read_list(v: Value, path: &str) -> Result<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a),
        _ => Err(reject(format!("{path} must be a list"), path)),
    }
}

fn read_links(v: Value, path: &str) -> Result<Vec<Link>> {
    read_list(v, path)?
        .into_iter()
        .enumerate()
        .map(|(i, x)| {
            let mut o = Obj::new(x, &format!("{path}[{i}]"))?;
            let label = o.required("label")?;
            let url = o.required("url")?;
            o.finish()?;
            Ok(Link { label, url })
        })
        .collect()
}

fn read_options(v: Value, path: &str) -> Result<Vec<QuickOption>> {
    read_list(v, path)?
        .into_iter()
        .enumerate()
        .map(|(i, x)| {
            let mut o = Obj::new(x, &format!("{path}[{i}]"))?;
            let id = o.required("id")?;
            let label = o.required("label")?;
            o.finish()?;
            Ok(QuickOption { id, label })
        })
        .collect()
}

/// Content fields the agent owns. For each: None = not given (leave as is).
/// `Some(None)` on an optional field = clear it.
#[derive(Debug, Default)]
pub struct ItemPatch {
    pub title: Option<String>,
    pub why: Option<String>,
    pub urgency: Option<Urgency>,
    pub links: Option<Vec<Link>>,
    pub deadline: Option<Option<Timestamp>>,
    pub source: Option<Source>,
    pub verified_at: Option<Option<Timestamp>>,
    pub ask: Option<Option<String>>,
    pub recommendation: Option<Option<String>>,
    pub options: Option<Option<Vec<QuickOption>>>,
    pub unlocks: Option<Option<String>>,
    pub terminal: Option<Option<Terminal>>,
    /// The agent's working note, on any item.
    pub note: Option<Option<String>>,
    /// Waiting items only (checked by the operation, which knows the item's state).
    pub waiting_on: Option<Option<String>>,
    pub check_at: Option<Option<Timestamp>>,
    /// `"blocks": null` on update: this item no longer blocks anything.
    pub clear_blocks: bool,
}

impl ItemPatch {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.why.is_none()
            && self.urgency.is_none()
            && self.links.is_none()
            && self.deadline.is_none()
            && self.source.is_none()
            && self.verified_at.is_none()
            && self.ask.is_none()
            && self.recommendation.is_none()
            && self.options.is_none()
            && self.unlocks.is_none()
            && self.terminal.is_none()
            && self.note.is_none()
            && self.waiting_on.is_none()
            && self.check_at.is_none()
            && !self.clear_blocks
    }

    /// Whether the patch sets a field only a waiting item has.
    pub fn touches_waiting(&self) -> bool {
        self.waiting_on.is_some() || self.check_at.is_some()
    }

    /// Applies the patch. Kind rules and limits are checked afterwards by [`check_item`].
    pub fn apply(self, it: &mut Item) {
        if let Some(v) = self.title {
            it.title = v;
        }
        if let Some(v) = self.why {
            it.why = v;
        }
        if let Some(v) = self.urgency {
            it.urgency = v;
        }
        if let Some(v) = self.links {
            it.links = v;
        }
        if let Some(v) = self.deadline {
            it.deadline = v;
        }
        if let Some(v) = self.source {
            it.source = v;
        }
        if let Some(v) = self.verified_at {
            it.verified_at = v;
        }
        if let Some(v) = self.ask {
            it.ask = v;
        }
        if let Some(v) = self.recommendation {
            it.recommendation = v;
        }
        if let Some(v) = self.options {
            it.options = v;
        }
        if let Some(v) = self.unlocks {
            it.unlocks = v;
        }
        if let Some(v) = self.terminal {
            it.terminal = v;
        }
        if let Some(v) = self.note {
            it.note = v;
        }
        if let Some(v) = self.waiting_on {
            it.waiting_on = v;
        }
        if let Some(v) = self.check_at {
            it.check_at = v;
        }
        if self.clear_blocks {
            it.blocks = None;
        }
    }
}

/// Fields of an item that no write sets through content: the store and the user's actions
/// own them.
const NOT_CONTENT: &[&str] = &[
    "id",
    "state",
    "rank",
    "version",
    "addedBy",
    "decision",
    "createdAt",
    "updatedAt",
    "closedAt",
    "deferUntil",
    "receipt",
    "alertedAt",
    "waitingSince",
];

/// Reads content fields from `o`. On add (`update == false`) title is required and null means
/// absent; why and urgency are left to [`read_new_item`], which requires them except on a
/// waiting add. On update null clears an optional field and is refused on a required one. A
/// why given on add is never blank. On update, `why: null`, `""` or blank asks to clear it
/// (`Some("")`); ops::update allows that on a waiting item only.
pub fn read_content(o: &mut Obj, update: bool) -> Result<ItemPatch> {
    let mut p = ItemPatch::default();
    for key in ["title", "urgency"] {
        if update && matches!(o.map.get(key), Some(Value::Null)) {
            let field = o.field(key);
            return Err(reject(
                format!("{field} is required and cannot be cleared"),
                &field,
            ));
        }
    }
    if update {
        p.title = o.take("title")?;
    } else {
        p.title = Some(o.required("title")?);
    }
    if update && matches!(o.map.get("why"), Some(Value::Null)) {
        let _ = o.take_value("why");
        p.why = Some(String::new());
    } else {
        p.why = o.take("why")?;
    }
    if let Some(w) = &mut p.why {
        if update && w.trim().is_empty() {
            w.clear();
        } else {
            one_line(&o.field("why"), w, WHY_MAX, true)?;
        }
    }
    let urgency_field = o.field("urgency");
    p.urgency = match o.take_value("urgency") {
        None | Some(Value::Null) => None,
        Some(v) => Some(read_urgency(v, &urgency_field)?),
    };
    let links_field = o.field("links");
    p.links = match o.take_value("links") {
        None => None,
        Some(Value::Null) => Some(vec![]),
        Some(v) => Some(read_links(v, &links_field)?),
    };
    p.deadline = time_field(o, "deadline")?;
    p.verified_at = time_field(o, "verifiedAt")?;
    let source_field = o.field("source");
    p.source = match o.take_value("source") {
        None => None,
        Some(Value::Null) => Some(Source::default()),
        Some(v) => Some(read_source(v, &source_field)?),
    };
    p.ask = o.take_nullable("ask")?;
    p.recommendation = o.take_nullable("recommendation")?;
    p.unlocks = o.take_nullable("unlocks")?;
    let options_field = o.field("options");
    p.options = match o.take_value("options") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => Some(Some(read_options(v, &options_field)?)),
    };
    let terminal_field = o.field("terminal");
    p.terminal = match o.take_value("terminal") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => Some(Some(read_terminal(v, &terminal_field)?)),
    };
    p.note = o.take_nullable("note")?;
    p.waiting_on = o.take_nullable("waitingOn")?;
    p.check_at = time_field(o, "checkAt")?;
    if !update {
        // On add, null is the same as leaving the field out.
        for f in [&mut p.note, &mut p.waiting_on] {
            if *f == Some(None) {
                *f = None;
            }
        }
        if p.check_at == Some(None) {
            p.check_at = None;
        }
        for f in [&mut p.deadline, &mut p.verified_at] {
            if *f == Some(None) {
                *f = None;
            }
        }
        for f in [&mut p.ask, &mut p.recommendation, &mut p.unlocks] {
            if *f == Some(None) {
                *f = None;
            }
        }
        if matches!(p.options, Some(None)) {
            p.options = None;
        }
        if matches!(p.terminal, Some(None)) {
            p.terminal = None;
        }
    }
    Ok(p)
}

/// A question's new wording, as `mc item promote` takes it: `ask`, `recommendation`,
/// `options`, `unlocks`, each optional (null is the same as absent).
#[derive(Debug, Default)]
pub struct QuestionContent {
    pub ask: Option<String>,
    pub recommendation: Option<String>,
    pub options: Option<Vec<QuickOption>>,
    pub unlocks: Option<String>,
}

pub fn read_question(o: &mut Obj) -> Result<QuestionContent> {
    let ask = o.take("ask")?;
    let recommendation = o.take("recommendation")?;
    let unlocks = o.take("unlocks")?;
    let options_field = o.field("options");
    let options = match o.take_value("options") {
        None | Some(Value::Null) => None,
        Some(v) => Some(read_options(v, &options_field)?),
    };
    Ok(QuestionContent {
        ask,
        recommendation,
        options,
        unlocks,
    })
}

fn read_terminal(v: Value, path: &str) -> Result<Terminal> {
    let mut o = Obj::new(v, path)?;
    let session = o.required("session")?;
    let command = o.required("command")?;
    let sentence = o.required("sentence")?;
    o.finish()?;
    Ok(Terminal {
        session,
        command,
        sentence,
    })
}

/// `mc item add` input: kind, an optional 1-based position in the queue (kept inside the item's
/// level; none: the top of its level), an optional
/// item this one blocks, and content.
#[derive(Debug)]
pub struct NewItem {
    pub kind: Kind,
    pub position: Option<i64>,
    /// The item this new one unblocks; checked against the store when it is added.
    pub blocks: Option<String>,
    pub content: ItemPatch,
    /// The agent, except for an import (`mc item add --import`), which may say `user`.
    pub added_by: AddedBy,
    /// `state: "waiting"`: the item starts in Waiting, with no rank (slice 5).
    pub waiting: bool,
}

/// `mc item add` input. With `import` (the migration path for the user's own tasks), the
/// body may also carry `addedBy` (`user` or `chief-of-staff`); no event is made either way.
pub fn read_new_item(v: Value, import: bool) -> Result<NewItem> {
    let mut o = Obj::new(v, "")?;
    let added_by = if import {
        o.take::<AddedBy>("addedBy")?.unwrap_or(AddedBy::Agent)
    } else {
        AddedBy::Agent
    };
    // The one state an add may name: waiting. Open is the default and may be said too.
    let waiting = match o.take::<crate::model::State>("state")? {
        None | Some(crate::model::State::Open) => false,
        Some(crate::model::State::Waiting) => true,
        Some(_) => {
            return Err(reject(
                "state on mc item add is open (the default) or waiting",
                "state",
            ));
        }
    };
    o.forbid(NOT_CONTENT, "cannot be set by mc item add")?;
    let kind: Kind = o.required("kind")?;
    let position: Option<i64> = o.take("position")?;
    let blocks = match o.take::<String>("blocks")? {
        Some(b) => Some(item_id("blocks", &b)?),
        None => None,
    };
    let content = read_content(&mut o, false)?;
    o.finish()?;
    // An open add needs why and urgency. A waiting add may leave both out: no why (empty), and
    // urgency `whenever` with no reason (ops::add's defaults); promote then asks for the why.
    if !waiting {
        for (field, missing) in [
            ("why", content.why.is_none()),
            ("urgency", content.urgency.is_none()),
        ] {
            if missing {
                return Err(reject(format!("{field} is required"), field));
            }
        }
    }
    if waiting {
        if position.is_some() {
            return Err(reject(
                "a waiting item has no place in the queue (no position)",
                "position",
            ));
        }
        if content.waiting_on.is_none() {
            return Err(reject(
                "waitingOn is required on a waiting item",
                "waitingOn",
            ));
        }
    } else if content.touches_waiting() {
        let field = if content.waiting_on.is_some() {
            "waitingOn"
        } else {
            "checkAt"
        };
        return Err(reject(
            format!("{field} is for a waiting item (state: waiting)"),
            field,
        ));
    }
    Ok(NewItem {
        kind,
        position,
        blocks,
        content,
        added_by,
        waiting,
    })
}

/// `mc item update` input: content only.
pub fn read_update(v: Value) -> Result<ItemPatch> {
    let mut o = Obj::new(v, "")?;
    o.forbid(NOT_CONTENT, "cannot be changed by mc item update")?;
    o.forbid(&["kind", "position"], "cannot be changed by mc item update")?;
    let clear_blocks = match o.take_value("blocks") {
        None => false,
        Some(Value::Null) => true,
        Some(_) => {
            return Err(reject(
                "blocks is set with mc item block (only null, to clear it, is accepted here)",
                "blocks",
            ));
        }
    };
    let mut p = read_content(&mut o, true)?;
    o.finish()?;
    p.clear_blocks = clear_blocks;
    if p.is_empty() {
        return Err(reject("nothing to update", "(body)"));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_ids() {
        for ok in ["Q-1", "R-42", "D-999999"] {
            assert!(is_item_id(ok), "{ok}");
        }
        for bad in [
            "", "Q", "Q-", "Q-0", "Q-01", "X-1", "q-1", "Q-1a", "Q--1", "Q-1 ",
        ] {
            assert!(!is_item_id(bad), "{bad}");
        }
    }

    #[test]
    fn one_line_limits() {
        assert!(one_line("title", "fine", 10, true).is_ok());
        assert!(one_line("title", "a\nb", 10, true).is_err());
        assert!(one_line("title", "a\rb", 10, true).is_err());
        assert!(one_line("title", "   ", 10, true).is_err());
        assert!(one_line("title", "", 10, false).is_ok());
        assert!(one_line("title", &"é".repeat(10), 10, true).is_ok());
        assert!(one_line("title", &"é".repeat(11), 10, true).is_err());
    }
}
