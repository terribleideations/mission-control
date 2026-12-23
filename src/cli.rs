//! The `mc` command line (TDD section 6).
//!
//! Every command prints JSON on stdout, errors included. Exit codes:
//! - 0 success;
//! - 1 usage errors, a missing or damaged store (a write to a store that fails its integrity
//!   check included), and anything else operational;
//! - 2 a rejected write `{error, field}`, or a change the item's state does not allow
//!   `{error, field, current}`;
//! - 3 a version conflict `{error, current}`;
//! - 4 an event already claimed or closed `{error, status}` (`mc inbox start|close`,
//!   `--answers`).
//!
//! Every command that writes opens the store with [`Store::open_for_write`].

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};

use crate::clock::{Timestamp, Zone};
use crate::config::Settings;
use crate::error::{Error, Result};
use crate::model::{ClientKind, DecisionVia, OutcomeKind};
use crate::store::Store;
use crate::{auth, channel, check, export, hub, ops, secrets, snapshot, validate};

#[derive(Debug, Parser)]
#[command(
    name = "mc",
    version,
    about = "Mission Control: the queue the agent keeps for the user"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create the state folder and the database. The only command that creates a store.
    Init,
    /// Validate the store: SQLite's integrity check plus the store's invariants.
    Check,
    /// Print the whole store as JSON.
    Export,
    /// Print the queue, open events and their status. What the agent reads after a compaction.
    Snapshot,
    /// Items: add, update, close, block, show, decide.
    #[command(subcommand)]
    Item(ItemCommand),
    /// The queue's order.
    #[command(subcommand)]
    Queue(QueueCommand),
    /// Run the hub on 127.0.0.1:<port> (the settings' port, default 8740) until the process is
    /// stopped.
    Serve(PortArg),
    /// Make a one-time pairing code (valid 60 s) and open the page with it.
    Open(OpenArgs),
    /// Pair the phone (--phone: a one-time pairing URL on the phone host, valid 60 s, printed
    /// with a QR code to scan), or another Mac's window app (--mac: the same link alone, to copy
    /// into that app's "Add hub from copied link").
    Pair(PairArgs),
    /// Paired devices.
    #[command(subcommand)]
    Auth(AuthCommand),
    /// The user's events: read, claim, close.
    #[command(subcommand)]
    Inbox(InboxCommand),
    /// The hub, the adapter, the channel, the agent's state and the open event count.
    Status(PortArg),
    /// Run the channel adapter for one session (an MCP server on stdio). Claude Code starts it.
    Channel(ChannelArgs),
    /// Append the agent's message ({itemId?, text, relayedFrom?} on stdin) to an item's thread
    /// or the general thread.
    Say(SayArgs),
    /// Shared documents.
    #[command(subcommand)]
    Doc(DocCommand),
    /// Focus blocks (focus mode): register, change, clear, add or remove an item, list.
    #[command(subcommand)]
    Focus(FocusCommand),
    /// Print every setting with its value and where it came from (flag, env, file or
    /// default), and the settings file read.
    Config,
    /// Search every item, open, waiting or closed: titles, notes, receipts and threads. Every
    /// word must appear (case ignored).
    Find(FindArgs),
    /// Delete items closed more than 90 days ago with their threads and events, and general
    /// messages older than 90 days. Open, waiting and decided items are never pruned. The hub
    /// runs this daily.
    Prune(PruneArgs),
}

#[derive(Debug, Args)]
pub struct FindArgs {
    /// The words to find.
    #[arg(required = true, num_args = 1..)]
    pub text: Vec<String>,
}

#[derive(Debug, Args)]
pub struct PruneArgs {
    /// Print what would go, and delete nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Subcommand)]
pub enum DocCommand {
    /// Copy a markdown file (.md, UTF-8, at most 1 MiB) into docs/ and print the link to use in
    /// an item. The text is scanned for secrets; a hit refuses the share. Re-sharing a name
    /// replaces it.
    Share(DocShareArgs),
}

#[derive(Debug, Args)]
pub struct DocShareArgs {
    pub path: PathBuf,
    /// The name in docs/ (default: the file's own name): [A-Za-z0-9._-]+.md, no leading dot,
    /// no "..".
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum FocusCommand {
    /// Register a block from {start, end, items?} on stdin, or change block <ID> from
    /// {start?, end?, items?} (items replaces the list). A block may not overlap another that is
    /// not over. Moving the end of a block that is on to now or before ends it at once.
    Set(FocusSetArgs),
    /// Delete a block that has not started.
    Clear(FocusIdArg),
    /// Add an item to the block on, else the next one (or the one named with --block).
    Add(FocusItemArgs),
    /// Remove an item from the block on, else the next one (or the one named with --block).
    Remove(FocusItemArgs),
    /// Every block that is not over, soonest first.
    List,
}

#[derive(Debug, Args)]
pub struct FocusSetArgs {
    /// The block to change; none registers a new one.
    pub id: Option<String>,
}

#[derive(Debug, Args)]
pub struct FocusIdArg {
    pub id: String,
}

#[derive(Debug, Args)]
pub struct FocusItemArgs {
    pub item_id: String,
    /// The block (F-3); default the block on, else the next.
    #[arg(long, value_name = "BLOCK")]
    pub block: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum InboxCommand {
    /// Every event that is not closed, oldest first. Changes nothing.
    Read,
    /// Claim an event before acting outside the store. Exit 4 if already claimed or closed.
    Start(EventArg),
    /// Record an event's outcome. Exit 4 if already closed.
    Close(InboxCloseArgs),
    /// Have the hub send one of the user's events to the agent once more, when it is free:
    /// unchanged, flagged `repeat`, with the thread as it is then. Run it last in the turn.
    Again(EventArg),
}

#[derive(Debug, Args)]
pub struct EventArg {
    pub event_id: String,
}

#[derive(Debug, Args)]
pub struct InboxCloseArgs {
    pub event_id: String,
    /// applied | declined | needs-terminal | unknown (replied is mc say --answers)
    #[arg(long, value_name = "KIND")]
    pub outcome: String,
    /// One line on what happened. Required with unknown.
    #[arg(long, value_name = "TEXT")]
    pub note: Option<String>,
}

#[derive(Debug, Args)]
pub struct ChannelArgs {
    /// The Claude Code session this adapter serves.
    #[arg(long, value_name = "NAME")]
    pub session: String,
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Every session: id, client, label, created, last seen, revoked. Never a hash.
    List,
    /// Revoke a session (an id like s-1a2b3c4d from mc auth list); its token stops working at
    /// once.
    Revoke(SessionArg),
}

#[derive(Debug, Args)]
pub struct SessionArg {
    pub id: String,
}

#[derive(Debug, Args)]
pub struct PortArg {
    /// The hub's port. Default: $MC_PORT, else the settings file's port, else 8740.
    #[arg(long, value_name = "PORT")]
    pub port: Option<u16>,
}

#[derive(Debug, Args)]
pub struct OpenArgs {
    /// Print the pairing URL instead of opening it.
    #[arg(long)]
    pub print: bool,
    #[command(flatten)]
    pub port: PortArg,
}

#[derive(Debug, Args)]
pub struct PairArgs {
    /// Pair the phone (the Mac's own browser pairs with mc open).
    #[arg(long, conflicts_with = "mac")]
    pub phone: bool,
    /// Pair another Mac's window app with this hub, as a remote hub: prints the link to copy.
    #[arg(long)]
    pub mac: bool,
}

impl PortArg {
    fn resolve(&self, settings: &Settings) -> Result<u16> {
        match self.port {
            Some(0) => Err(Error::other("port must be from 1 to 65535")),
            Some(p) => Ok(p),
            None => Ok(settings.port),
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ItemCommand {
    /// Add one item (JSON on stdin), at the top of its level, or at `position` kept inside
    /// its level. A waiting
    /// add (`state: waiting`) may leave out why and urgency (`whenever`).
    Add(AddArgs),
    /// Change content fields (JSON on stdin; null clears an optional field).
    Update(UpdateArgs),
    /// Set done or withdrawn with a receipt, or reopen with a reason (JSON on stdin).
    Close(CloseArgs),
    /// Mark <ID> as blocked by another item.
    Block(BlockArgs),
    /// Print one item with the last 20 messages of its thread (`--all`: the whole thread) and
    /// its open events. Several ids: {"items": [...]}, one of those each.
    Show(ShowArgs),
    /// Move an item in the queue (open, doing, deferred), or a decided question, to waiting
    /// ({waitingOn, checkAt?, note?} on stdin): the next move is someone else's.
    Wait(WaitArgs),
    /// Return a waiting item or a decided question to the queue ({reason, position?, why?,
    /// urgency?, ask?, recommendation?, options?, unlocks?} on stdin). A decided question needs
    /// a new ask; an item with no why needs a why. No position: the top of its level.
    Promote(PromoteArgs),
    /// Items in one state. `--brief`: one line each.
    List(ListArgs),
    /// Record the user's decision given on Telegram or in the session ({text} on stdin, their
    /// exact words): open or doing to decided. Questions only.
    Decide(DecideArgs),
}

#[derive(Debug, Args)]
pub struct AddArgs {
    /// Import an existing task (the migration path): the body may carry `addedBy` (`user` for
    /// the user's own tasks). No event is made.
    #[arg(long)]
    pub import: bool,
    /// The user's action that this terminal item answers (a refused approval): close it as
    /// needs-terminal in the same transaction. The item must have `terminal`, and block the
    /// item the event is about (or nothing, for a general-thread event).
    #[arg(long, value_name = "EVENT_ID", conflicts_with = "import")]
    pub answers: Option<String>,
}

#[derive(Debug, Args)]
pub struct SayArgs {
    /// Close this event as replied in the same transaction.
    #[arg(long, value_name = "EVENT_ID")]
    pub answers: Option<String>,
    /// A picture to show with the message (PNG, JPEG, GIF or WebP by its content, at most
    /// 10 MB), copied into uploads/ and kept 7 days. Up to 4. The text must say what it shows.
    /// A refused file fails the whole command and nothing is written.
    #[arg(long, value_name = "PATH")]
    pub image: Vec<PathBuf>,
    /// A note: the message asks nothing of the user. Outside code, no "?" that ends a word
    /// (one not after a space or an opening bracket, and not followed by a letter, digit or
    /// URL character). Required in the
    /// thread of an item that is done, dropped, withdrawn, decided or waiting, unless it is
    /// brought back first; refused in the queue and General.
    #[arg(long)]
    pub note: bool,
}

#[derive(Debug, Args)]
pub struct DecideArgs {
    pub id: String,
    /// Where the user said it.
    #[arg(long, value_enum)]
    pub via: DecideVia,
    /// Close this event as applied in the same transaction.
    #[arg(long, value_name = "EVENT_ID")]
    pub answers: Option<String>,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum DecideVia {
    Telegram,
    Session,
}

#[derive(Debug, Subcommand)]
pub enum QueueCommand {
    /// Set the order inside each level from {"ids": [...]} on stdin: the levels come first
    /// whatever the list says; inside a level the listed items go first, in order, and the
    /// others keep their order. One level's items alone may be listed.
    Rank,
}

#[derive(Debug, Args)]
pub struct IdArg {
    pub id: String,
}

#[derive(Debug, Args)]
pub struct WaitArgs {
    pub id: String,
    /// The item version you read. If the item changed since, exit 3 with the current item.
    #[arg(long = "version", value_name = "N")]
    pub version: i64,
    /// Close this event as applied in the same transaction.
    #[arg(long, value_name = "EVENT_ID")]
    pub answers: Option<String>,
}

#[derive(Debug, Args)]
pub struct PromoteArgs {
    pub id: String,
    /// Close this event (the decide event, for a second yes) as applied in the same
    /// transaction.
    #[arg(long, value_name = "EVENT_ID")]
    pub answers: Option<String>,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// open, doing, deferred, waiting, decided, done, dropped or withdrawn.
    #[arg(long, value_name = "STATE")]
    pub state: String,
    /// One line per item: id | title | on: waitingOn | check: date (due, today, N days) | age,
    /// the date in the user's time zone.
    #[arg(long)]
    pub brief: bool,
}

#[derive(Debug, Args)]
pub struct ShowArgs {
    #[arg(required = true, num_args = 1..)]
    pub ids: Vec<String>,
    /// Print the whole thread, not only its last 20 messages.
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    pub id: String,
    /// The item version you read. If the item changed since, exit 3 with the current item.
    #[arg(long = "version", value_name = "N")]
    pub version: i64,
    /// Close this event as applied in the same transaction.
    #[arg(long, value_name = "EVENT_ID")]
    pub answers: Option<String>,
}

#[derive(Debug, Args)]
pub struct CloseArgs {
    pub id: String,
    /// Close this event as applied in the same transaction.
    #[arg(long, value_name = "EVENT_ID")]
    pub answers: Option<String>,
}

#[derive(Debug, Args)]
pub struct BlockArgs {
    /// The item that is blocked.
    pub id: String,
    /// The item blocking it.
    #[arg(long, value_name = "ID")]
    pub by: String,
}

/// What a command produced: the JSON for stdout and the exit code.
pub struct Output {
    pub json: Value,
    pub code: i32,
}

impl Output {
    fn ok(json: Value) -> Self {
        Output { json, code: 0 }
    }
}

impl From<Error> for Output {
    fn from(e: Error) -> Self {
        Output {
            json: e.to_json(),
            code: e.exit_code(),
        }
    }
}

/// What `mc` runs with besides its arguments: the environment, the working folder and the
/// user's time zone. [`run`] reads these and nothing of the process's own; `main` fills them
/// in from the process.
#[derive(Debug, Clone)]
pub struct Env {
    vars: BTreeMap<String, String>,
    cwd: PathBuf,
    zone: Zone,
}

impl Env {
    /// `vars`: the environment variables; `cwd`: the folder relative paths are taken from;
    /// `zone`: the user's time zone (`mc snapshot`, `mc item list --brief`).
    pub fn new(vars: impl IntoIterator<Item = (String, String)>, cwd: PathBuf, zone: Zone) -> Env {
        Env {
            vars: vars.into_iter().collect(),
            cwd,
            zone,
        }
    }

    pub fn var(&self, k: &str) -> Option<String> {
        self.vars.get(k).cloned()
    }

    /// `path` made absolute against the working folder, as [`std::path::absolute`] does
    /// against the process's.
    fn absolute(&self, path: &Path) -> Result<PathBuf> {
        Ok(std::path::absolute(self.cwd.join(path))?)
    }
}

/// What one `mc` run printed, and its exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs `mc` with `args` (the program name first), `env` and `stdin`, and returns its exit
/// code and what it wrote to stdout and stderr: [`run_with`], with the output collected.
///
/// `mc serve` and `mc channel` run until they are stopped, and the adapter (`mc channel`)
/// talks MCP on the process's own stdin and stdout: those two are for `main`.
pub fn run(args: impl IntoIterator<Item = String>, env: &Env, stdin: &[u8]) -> Outcome {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let code = run_with(args, env, &mut &stdin[..], &mut stdout, &mut stderr);
    Outcome {
        code,
        stdout,
        stderr,
    }
}

/// Parses arguments and runs the command, reading `stdin` only if the command takes input and
/// writing to `stdout` and `stderr`. Never panics on bad input; returns the exit code. Reads
/// nothing of the process's: the environment, the working folder and the zone are `env`'s.
pub fn run_with(
    args: impl IntoIterator<Item = String>,
    env: &Env,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    // Output that cannot be written (a closed pipe) does not change the exit code, as with
    // the print macros before.
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let _ = write!(stdout, "{e}");
                return 0;
            }
            // Usage errors are exit 1 with JSON, so they are not mistaken for a rejected write.
            // clap's own message quotes the offending argument, so only its kind is printed.
            let kind = e.kind().as_str().unwrap_or("invalid arguments");
            let _ = writeln!(
                stdout,
                "{}",
                json!({ "error": format!("usage error: {kind}; see mc --help") })
            );
            return 1;
        }
    };
    // The channel adapter's stdout is the MCP stream: its own result goes to stderr.
    let is_channel = matches!(cli.command, Command::Channel(_));
    // The settings first: a settings file with a mistake stops every command.
    let out = match Settings::load_with(&|k: &str| env.var(k)) {
        Ok(settings) => {
            let mut io = Io {
                env,
                stdin,
                stdout: &mut *stdout,
                stderr: &mut *stderr,
            };
            dispatch(cli.command, &settings, &mut io)
        }
        Err(e) => e.into(),
    };
    let _ = if is_channel {
        writeln!(stderr, "{}", out.json)
    } else {
        writeln!(stdout, "{}", out.json)
    };
    out.code
}

/// A run's surroundings, for the commands: its [`Env`] and its streams.
struct Io<'a> {
    env: &'a Env,
    stdin: &'a mut dyn Read,
    stdout: &'a mut dyn Write,
    stderr: &'a mut dyn Write,
}

impl Io<'_> {
    /// Stdin as JSON ([`read_input`]).
    fn input(&mut self) -> Result<Value> {
        read_input(&mut *self.stdin)
    }
}

fn dispatch(command: Command, settings: &Settings, io: &mut Io) -> Output {
    match run_command(command, settings, io) {
        Ok(out) => out,
        Err(e) => e.into(),
    }
}

fn run_command(command: Command, settings: &Settings, io: &mut Io) -> Result<Output> {
    let dir = settings.state_dir.clone();
    let hosts = settings.link_hosts.as_slice();
    match command {
        Command::Init => {
            let store = Store::init(&dir)?;
            Ok(Output::ok(json!({
                "ok": true,
                "path": store.dir().display().to_string(),
            })))
        }
        Command::Check => {
            let problems = check::check_dir(&dir, hosts)?;
            if problems.is_empty() {
                Ok(Output::ok(json!({ "ok": true })))
            } else {
                Ok(Output {
                    json: json!({ "ok": false, "problems": problems }),
                    code: 1,
                })
            }
        }
        Command::Export => {
            let store = Store::open(&dir)?;
            Ok(Output::ok(store.read(export::export)?))
        }
        Command::Snapshot => {
            let store = Store::open(&dir)?;
            let zone = io.env.zone;
            let snap = store.read(|c| snapshot::snapshot_at(c, Timestamp::now(), zone))?;
            Ok(Output::ok(serde_json::to_value(snap)?))
        }
        Command::Item(cmd) => run_item(cmd, dir, hosts, io),
        Command::Say(a) => {
            let mut input = ops::read_say(io.input()?)?;
            input.note = a.note;
            let pictures = read_pictures(&a.image, io.env)?;
            let mut store = Store::open_for_write(&dir)?;
            // Every check before a picture is copied, so a refused say leaves uploads/ as it
            // was; the write checks again.
            store.read(|c| ops::say_check(c, Timestamp::now(), &input, a.answers.as_deref()))?;
            input.images = save_pictures(&dir, &pictures)?;
            // If the message is not saved, its copies are left to the 7-day sweep
            // (`uploads::purge`): nothing here deletes from uploads/.
            write(&mut store, |tx, now| {
                ops::say(tx, now, input, a.answers.as_deref())
            })
        }
        Command::Focus(cmd) => run_focus(cmd, dir, io),
        Command::Queue(QueueCommand::Rank) => {
            let mut store = Store::open_for_write(&dir)?;
            let ids = ops::read_rank(io.input()?)?;
            write(&mut store, |tx, now| ops::rank(tx, now, ids))
        }
        Command::Serve(a) => serve(a.resolve(settings)?, settings, io),
        Command::Open(a) => open(dir, a.port.resolve(settings)?, a.print),
        Command::Pair(a) => pair_phone(dir, a, settings, io),
        Command::Config => Ok(Output::ok(settings.to_json())),
        Command::Auth(AuthCommand::List) => {
            let store = Store::open(&dir)?;
            let sessions = store.read(auth::list_sessions)?;
            let list: Vec<Value> = sessions
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "client": s.client,
                        "label": s.label,
                        "createdAt": s.created_at,
                        "lastSeenAt": s.last_seen_at,
                        "revokedAt": s.revoked_at,
                    })
                })
                .collect();
            Ok(Output::ok(json!({ "sessions": list })))
        }
        Command::Inbox(cmd) => run_inbox(cmd, dir, io.env),
        Command::Status(a) => status(dir, a.resolve(settings)?, io.env),
        Command::Channel(a) => {
            if !channel::is_session_name(&a.session) {
                return Err(Error::other("--session must be 1-64 of A-Z a-z 0-9 . _ -"));
            }
            crate::adapter::run(dir, a.session, &|k: &str| io.env.var(k))?;
            Ok(Output::ok(json!({ "ok": true, "stopped": "stdin closed" })))
        }
        Command::Doc(DocCommand::Share(a)) => {
            // Only into an existing store's folder: no command but mc init makes one.
            drop(Store::open(&dir)?);
            Ok(Output::ok(crate::docs::share(
                &dir,
                &io.env.cwd.join(&a.path),
                a.name.as_deref(),
            )?))
        }
        Command::Find(a) => {
            let store = Store::open(&dir)?;
            let text = a.text.join(" ");
            Ok(Output::ok(store.read(|c| ops::find(c, &text))?))
        }
        Command::Prune(a) => {
            if a.dry_run {
                let store = Store::open(&dir)?;
                let now = crate::clock::Timestamp::now();
                return Ok(Output::ok(store.read(|c| ops::prune(c, now, false))?));
            }
            let mut store = Store::open_for_write(&dir)?;
            write(&mut store, |tx, now| ops::prune(tx, now, true))
        }
        Command::Auth(AuthCommand::Revoke(a)) => {
            let mut store = Store::open_for_write(&dir)?;
            let session = store.write(|tx, now| auth::revoke(tx, now, &a.id))?;
            Ok(Output::ok(json!({ "session": session })))
        }
    }
}

/// `mc serve`: binds 127.0.0.1:<port>, prints `{"listening": "127.0.0.1:<port>"}` and serves
/// until the process is stopped. Returns only on failure.
fn serve(port: u16, settings: &Settings, io: &mut Io) -> Result<Output> {
    let dir = settings.state_dir.clone();
    // Refuse a missing or damaged store before binding. (Half-set phone settings were refused
    // when the settings were read.)
    drop(Store::open(&dir)?);
    let phone = settings.phone();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(async move {
        // One hub per state folder: the lock first, before the port or the socket.
        let lock = hub::lock_state(&dir)?;
        // A taken port is an error: the hub never moves to another one.
        let bind = |port: u16, var: &'static str| async move {
            match tokio::net::TcpListener::bind(hub::bind_addr(port)).await {
                Ok(l) => Ok(l),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Err(Error::other(format!(
                    "port {port} is in use by another process; the hub does not pick another \
                     (stop that process, or set another {var})"
                ))),
                Err(e) => Err(Error::from(e)),
            }
        };
        let listener = bind(port, "port (MC_PORT)").await?;
        // The phone's own port, which tailscale serve forwards to; never the Mac's.
        let phone_listener = match &phone {
            Some(p) if p.port == port => {
                return Err(Error::other(
                    "phone_port (MC_PHONE_PORT) must differ from port (MC_PORT): the phone has \
                     its own port",
                ));
            }
            Some(p) => Some(bind(p.port, "phone_port (MC_PHONE_PORT)").await?),
            None => None,
        };
        let addr = listener.local_addr()?;
        let mut out = json!({ "listening": addr.to_string() });
        if let Some(l) = &phone_listener {
            out["phone"] = json!(l.local_addr()?.to_string());
        }
        let _ = writeln!(io.stdout, "{out}");
        let _ = io.stdout.flush();
        let mut cfg = hub::Config::new(dir);
        if let Some(c) = io
            .env
            .var("MC_AGENT_STATUS_CMD")
            .filter(|c| !c.trim().is_empty())
        {
            cfg.status_cmd = c;
        }
        cfg.phone = phone;
        cfg.session = settings.session.clone();
        cfg.settings = settings.clone();
        hub::serve_locked(listener, phone_listener, lock, cfg).await
    })?;
    Err(Error::other("the hub stopped"))
}

/// `mc open`: writes a pairing code and opens the page with it in the fragment. `--print`
/// prints the URL and opens nothing.
fn open(dir: PathBuf, port: u16, print: bool) -> Result<Output> {
    let mut store = Store::open_for_write(&dir)?;
    let code = store.write(|tx, now| auth::create_pair_code(tx, now, ClientKind::Mac))?;
    let url = hub::pair_url(port, &code.code);
    if print {
        return Ok(Output::ok(
            json!({ "url": url, "expiresAt": code.expires_at }),
        ));
    }
    let status = std::process::Command::new("open").arg(&url).status()?;
    if !status.success() {
        return Err(Error::other("could not open the browser"));
    }
    Ok(Output::ok(
        json!({ "ok": true, "expiresAt": code.expires_at }),
    ))
}

/// `mc pair --phone`: writes a one-time phone pairing code and prints its URL on the phone
/// host as JSON on stdout, and as a QR code on stderr (so stdout stays one JSON object).
///
/// `mc pair --mac` (slice 16): a code for another Mac's window app to add this hub as a remote
/// hub, printed with `validSeconds` and no QR (the link is copied). It reaches the hub as the
/// phone does, on the tailnet port, so the code is of that kind; it lives 5 minutes, and its
/// session is labelled "Mac" from the code, so its actions are recorded as the Mac's
/// (`auth::MAC_APP_LABEL`, `actions::device_for_session`).
fn pair_phone(dir: PathBuf, a: PairArgs, settings: &Settings, io: &mut Io) -> Result<Output> {
    if !a.phone && !a.mac {
        return Err(Error::other(
            "mc pair pairs the phone (mc pair --phone) or another Mac's window app (mc pair \
             --mac); the Mac's browser pairs with mc open",
        ));
    }
    let Some(phone) = settings.phone() else {
        return Err(Error::other(
            "phone access is not set up: set phone_host and tailscale_login in the settings \
             file (or MC_PHONE_HOST and MC_TAILSCALE_LOGIN)",
        ));
    };
    let mut store = Store::open_for_write(&dir)?;
    let code = store.write(|tx, now| {
        if a.mac {
            auth::create_mac_app_code(tx, now)
        } else {
            auth::create_pair_code(tx, now, ClientKind::Phone)
        }
    })?;
    let url = phone.pair_url(&code.code);
    if a.mac {
        let _ = writeln!(
            io.stderr,
            "Copy the url, then on the other Mac choose Add hub from copied link in the window \
             app's menu-bar menu. The link lasts {} minutes and works once.",
            auth::MAC_APP_CODE_TTL_SECS / 60
        );
    } else {
        let _ = writeln!(
            io.stderr,
            "Scan with the phone's camera (valid 60 s, once):\n{}",
            crate::phone::qr_terminal(&url)?
        );
    }
    let mut out = json!({ "url": url, "expiresAt": code.expires_at });
    if a.mac {
        out["validSeconds"] = json!(auth::MAC_APP_CODE_TTL_SECS);
    }
    Ok(Output::ok(out))
}

fn run_item(cmd: ItemCommand, dir: PathBuf, hosts: &[String], io: &mut Io) -> Result<Output> {
    if let ItemCommand::Show(a) = &cmd {
        if a.ids.iter().any(|id| !validate::is_item_id(id)) {
            return Err(Error::other("id is not an item id like Q-41"));
        }
        let store = Store::open(&dir)?;
        let (state, now) = (io.env.absolute(&dir)?, Timestamp::now());
        let show = |c: &rusqlite::Connection, id: &str| {
            let mut v = ops::show(c, id, a.all)?;
            ops::show_pictures(c, &mut v, &state, now)?;
            Ok(v)
        };
        if let [id] = a.ids.as_slice() {
            return Ok(Output::ok(store.read(|c| show(c, id))?));
        }
        let items = store.read(|c| {
            a.ids
                .iter()
                .map(|id| show(c, id))
                .collect::<Result<Vec<_>>>()
        })?;
        return Ok(Output::ok(json!({ "items": items })));
    }
    if let ItemCommand::List(a) = &cmd {
        let state = crate::model::State::parse(&a.state).ok_or_else(|| {
            Error::other(format!(
                "--state must be one of {}",
                crate::model::State::ALL
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        let store = Store::open(&dir)?;
        let (now, zone) = (crate::clock::Timestamp::now(), io.env.zone);
        return Ok(Output::ok(
            store.read(|c| ops::list(c, now, state, a.brief, zone))?,
        ));
    }
    let mut store = Store::open_for_write(&dir)?;
    match cmd {
        ItemCommand::Add(a) => {
            let input = validate::read_new_item(io.input()?, a.import)?;
            write(&mut store, |tx, now| match &a.answers {
                None => ops::add(tx, now, input, hosts),
                Some(e) => {
                    // Checked first: a closed event is exit 4 with nothing saved.
                    let ev = channel::open_answer_in(tx, e, input.blocks.as_deref())?;
                    if !matches!(input.content.terminal, Some(Some(_))) {
                        return Err(Error::rejected(
                            "--answers on mc item add is for a terminal item (set terminal)",
                            "answers",
                        ));
                    }
                    // A Reply on a closed item may be what needs the terminal: the new item
                    // then blocks that closed item.
                    let closed_ok = ev.event_type == crate::model::EventType::Message;
                    let mut out = ops::add_blocking(tx, now, input, closed_ok, hosts)?;
                    let ev = channel::close(tx, now, e, OutcomeKind::NeedsTerminal, None)?;
                    out["answered"] = serde_json::to_value(ev)?;
                    Ok(out)
                }
            })
        }
        ItemCommand::Update(a) => {
            let id = validate::item_id("id", &a.id)?;
            let patch = validate::read_update(io.input()?)?;
            write(&mut store, |tx, now| {
                answered(tx, now, &id, a.answers.as_deref(), |tx| {
                    ops::update(tx, now, &id, a.version, patch, hosts)
                })
            })
        }
        ItemCommand::Close(a) => {
            let id = validate::item_id("id", &a.id)?;
            let input = ops::read_close(io.input()?)?;
            write(&mut store, |tx, now| {
                let ev = match &a.answers {
                    Some(e) => Some(channel::open_answer(tx, e, &id)?),
                    None => None,
                };
                answered(tx, now, &id, a.answers.as_deref(), |tx| {
                    ops::close(tx, now, &id, input, ev.as_ref(), hosts)
                })
            })
        }
        ItemCommand::Block(a) => {
            let id = validate::item_id("id", &a.id)?;
            let by = validate::item_id("by", &a.by)?;
            write(&mut store, |tx, now| ops::block(tx, now, &id, &by))
        }
        ItemCommand::Decide(a) => {
            let id = validate::item_id("id", &a.id)?;
            let text = ops::read_decide(io.input()?)?;
            let via = match a.via {
                DecideVia::Telegram => DecisionVia::Telegram,
                DecideVia::Session => DecisionVia::Session,
            };
            write(&mut store, |tx, now| {
                answered(tx, now, &id, a.answers.as_deref(), |tx| {
                    ops::decide(tx, now, &id, text, via, a.answers.as_deref(), hosts)
                })
            })
        }
        ItemCommand::Wait(a) => {
            let id = validate::item_id("id", &a.id)?;
            let input = ops::read_wait(io.input()?)?;
            write(&mut store, |tx, now| {
                answered(tx, now, &id, a.answers.as_deref(), |tx| {
                    ops::wait(tx, now, &id, a.version, input, a.answers.as_deref(), hosts)
                })
            })
        }
        ItemCommand::Promote(a) => {
            let id = validate::item_id("id", &a.id)?;
            let input = ops::read_promote(io.input()?)?;
            write(&mut store, |tx, now| {
                answered(tx, now, &id, a.answers.as_deref(), |tx| {
                    ops::promote(tx, now, &id, input, a.answers.as_deref(), hosts)
                })
            })
        }
        ItemCommand::Show(_) | ItemCommand::List(_) => unreachable!("handled above"),
    }
}

/// Runs a write and, with `--answers`, closes that event as applied in the same transaction.
/// The event is checked first (open, about this item), so a closed one is exit 4 with nothing
/// saved.
fn answered(
    tx: &rusqlite::Transaction<'_>,
    now: crate::clock::Timestamp,
    id: &str,
    answers: Option<&str>,
    f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<Value>,
) -> Result<Value> {
    if let Some(e) = answers {
        channel::open_answer(tx, e, id)?;
    }
    let mut out = f(tx)?;
    if let Some(e) = answers {
        let ev = channel::close(tx, now, e, OutcomeKind::Applied, None)?;
        out["answered"] = serde_json::to_value(ev)?;
    }
    Ok(out)
}

fn run_inbox(cmd: InboxCommand, dir: PathBuf, env: &Env) -> Result<Output> {
    if let InboxCommand::Read = cmd {
        let state = env.absolute(&dir)?;
        return Ok(Output::ok(
            Store::open(&dir)?.read(|c| channel::inbox(c, &state))?,
        ));
    }
    let mut store = Store::open_for_write(&dir)?;
    match cmd {
        InboxCommand::Read => unreachable!("handled above"),
        InboxCommand::Start(a) => {
            let ev = store.write(|tx, now| channel::start(tx, now, &a.event_id))?;
            Ok(Output::ok(json!({ "event": ev })))
        }
        InboxCommand::Close(a) => {
            let outcome = OutcomeKind::parse(&a.outcome).ok_or_else(|| {
                Error::rejected(
                    "outcome must be replied, applied, declined, needs-terminal or unknown",
                    "outcome",
                )
            })?;
            let ev = store
                .write(|tx, now| channel::inbox_close(tx, now, &a.event_id, outcome, a.note))?;
            Ok(Output::ok(json!({ "event": ev })))
        }
        InboxCommand::Again(a) => {
            // The time once the write lock is held: an idle reading that began while this
            // waited for the lock is older than the mark.
            let (ev, at) = store.write_with(&Timestamp::now, |tx, now| {
                Ok(((channel::again(tx, now, &a.event_id)?, now), true))
            })?;
            Ok(Output::ok(json!({ "event": ev, "again": at })))
        }
    }
}

/// `mc status`: reads the store, and asks the hub whether it is up, over the state folder's
/// socket (`/healthz`). With the hub down, it says whether something else holds the port.
fn status(dir: PathBuf, port: u16, env: &Env) -> Result<Output> {
    let store = Store::open(&dir)?;
    // The same check the hub runs; a damaged store refuses writes everywhere.
    let degraded = store.quick_check()?;
    let (channel, agent, open, stuck, focus) = store.read(|c| {
        let open = crate::store::open_events(c)?;
        let stuck: Vec<Value> = channel::stuck_events(c)?
            .iter()
            .map(|e| json!({ "id": e.id, "itemId": e.item_id, "type": e.event_type }))
            .collect();
        Ok((
            channel::channel_view(c)?,
            channel::agent_view(c)?,
            open.len(),
            stuck,
            crate::focus::status_block(c, Timestamp::now())?,
        ))
    })?;
    let up = crate::adapter::probe(&dir);
    let port_in_use = !up
        && std::net::TcpStream::connect_timeout(
            &hub::bind_addr(port),
            std::time::Duration::from_millis(500),
        )
        .is_ok();
    // With the hub down nothing is connected, whatever the store last recorded.
    let channel_state = if up { channel.state } else { "off" };
    Ok(Output::ok(json!({
        "stateDir": env.absolute(&dir)?.display().to_string(),
        "hub": { "up": up, "port": port, "portInUse": port_in_use },
        "adapter": { "connected": up && channel.adapter },
        "channel": channel_state,
        "agent": agent,
        "openEvents": open,
        "stuck": stuck,
        "degraded": degraded,
        "focus": focus,
    })))
}

/// `mc focus`: list reads; the others are one write transaction each.
fn run_focus(cmd: FocusCommand, dir: PathBuf, io: &mut Io) -> Result<Output> {
    use crate::focus;
    if let FocusCommand::List = cmd {
        let store = Store::open(&dir)?;
        return Ok(Output::ok(
            store.read(|c| focus::list(c, Timestamp::now()))?,
        ));
    }
    let input = match &cmd {
        FocusCommand::Set(_) => Some(io.input()?),
        _ => None,
    };
    let mut store = Store::open_for_write(&dir)?;
    write(&mut store, |tx, now| match cmd {
        FocusCommand::Set(a) => focus::set(tx, now, a.id.as_deref(), input.unwrap_or_default()),
        FocusCommand::Clear(a) => focus::clear(tx, now, &a.id),
        FocusCommand::Add(a) => {
            let (b, changed) = focus::add_item(tx, now, &a.item_id, a.block.as_deref())?;
            focus::changed_json(tx, now, &b, changed)
        }
        FocusCommand::Remove(a) => {
            let (b, changed) = focus::remove_item(tx, now, &a.item_id, a.block.as_deref())?;
            focus::changed_json(tx, now, &b, changed)
        }
        FocusCommand::List => unreachable!("listed above"),
    })
}

/// One write command: one transaction.
fn write(
    store: &mut Store,
    f: impl FnOnce(&rusqlite::Transaction<'_>, crate::clock::Timestamp) -> Result<Value>,
) -> Result<Output> {
    Ok(Output::ok(store.write(f)?))
}

/// `mc say --image`: reads and checks every picture before anything is written. One refused
/// file refuses them all, naming which (by its place among the --image options, never its
/// path, which an error must not repeat) and why.
fn read_pictures(paths: &[PathBuf], env: &Env) -> Result<Vec<Vec<u8>>> {
    use crate::uploads;
    if paths.len() > uploads::MAX_PER_MESSAGE {
        return Err(Error::rejected(
            format!(
                "{} --image options, at most {}",
                paths.len(),
                uploads::MAX_PER_MESSAGE
            ),
            "image",
        ));
    }
    let n = paths.len();
    paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            uploads::read_source(&env.cwd.join(p))
                .map(|(bytes, _)| bytes)
                .map_err(|why| Error::rejected(format!("--image {} of {n}: {why}", i + 1), "image"))
        })
        .collect()
}

/// Copies checked pictures into `uploads/`. If one cannot be written, the command fails; any
/// already written are left to the 7-day sweep.
fn save_pictures(dir: &std::path::Path, pictures: &[Vec<u8>]) -> Result<Vec<String>> {
    pictures
        .iter()
        .map(|bytes| {
            crate::uploads::save(dir, bytes)
                .map_err(|e| Error::other(format!("could not store a picture: {e}")))
        })
        .collect()
}

/// Reads stdin as JSON and runs the secret scan over every string in it, before anything else
/// looks at the values (so no later error message can repeat a secret).
fn read_input(stdin: &mut dyn Read) -> Result<Value> {
    let mut raw = String::new();
    stdin
        .read_to_string(&mut raw)
        .map_err(|_| Error::rejected("stdin is not UTF-8 text", "(body)"))?;
    parse_input(&raw)
}

/// [`read_input`] on a string. serde_json's syntax errors give a position, never the text.
pub fn parse_input(raw: &str) -> Result<Value> {
    if raw.trim().is_empty() {
        return Err(Error::rejected("expected a JSON object on stdin", "(body)"));
    }
    let v: Value = serde_json::from_str(raw).map_err(|e| {
        Error::rejected(
            format!(
                "stdin is not valid JSON (line {}, column {})",
                e.line(),
                e.column()
            ),
            "(body)",
        )
    })?;
    if let Some(hit) = secrets::scan_json(&v) {
        return Err(Error::rejected(
            format!("secret detected (rule {})", hit.rule),
            hit.field,
        ));
    }
    // A secret split across a key and its value (`{"api_key": "..."}`) is only visible in the
    // text as a whole.
    if let Some(rule) = secrets::scan_str(raw) {
        return Err(Error::rejected(
            format!("secret detected (rule {rule})"),
            "(body)",
        ));
    }
    Ok(v)
}
