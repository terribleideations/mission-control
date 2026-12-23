//! The hub (`mc serve`) (TDD sections 4, 8, 9; impl-notes "Hub"). It listens in two places:
//!
//! - `127.0.0.1:$MC_PORT`, for the page only ([`router`]). Every request goes through [`guard`]
//!   before any handler: the Host check, the Origin and Sec-Fetch-Site rules, then the token
//!   check. The guard is applied once, to the whole router, fallback included, so a route added
//!   to [`router`] cannot skip it. The only requests that need no token are the page shell
//!   (`GET /`, `/app.js`, `/app.css`, `/icon.svg`, `/manifest.webmanifest`, the images under
//!   `/img/`) and `POST /pair`; see [`guard::is_public`]. With phone access set up
//!   ([`crate::phone`]), the same port also serves the phone host through `tailscale serve`.
//!   The adapter's routes and `/healthz` do not exist here. The listener admits at most
//!   `max_connections` connections at once ([`Capped`]).
//! - `<state>/hub.sock`, a Unix socket (0600, in the 0700 state folder), for the channel adapter
//!   and `mc status` only ([`socket_router`]): `/adapter`, `/adapter/ack`, `/adapter/heartbeat`
//!   and `/healthz`. No token, Host or Origin check: the folder's permissions are the
//!   credential, and no other user account can reach the socket ([`bind_socket`]). A connection
//!   is accepted only from a process running as the folder's owner ([`PeerChecked`]).
//!
//! The running hub holds `<state>/hub.lock` ([`lock_state`]) for its whole life, so only one
//! hub runs per state folder, and only that hub touches `hub.sock`.
//!
//! Security headers are added to every response, refusals included. Request bodies are read
//! with a size limit and a deadline ([`guard::read_body`]) on both.
//!
//! Database work runs on blocking threads. Handlers share one connection behind a mutex; the
//! poller that feeds `/stream` has its own, because `PRAGMA data_version` only moves for
//! commits made by *other* connections.

mod adapter;
mod guard;
pub mod page;
mod stream;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path as FsPath, PathBuf};
use std::pin::Pin;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UnixListener};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::model::{ClientKind, EventType, Session};
use crate::phone::{self, Phone};
use crate::store::{self, Store};
use crate::{actions, auth, channel, docs, ops, secrets, uploads, validate, view};

pub use guard::is_public;

/// The default port (impl-notes "Ports").
pub const DEFAULT_PORT: u16 = crate::config::DEFAULT_PORT;

/// How the hub learns the agent's state (TDD section 4, "Status").
pub const DEFAULT_STATUS_CMD: &str = "claude agents --json";

/// Where the hub's time comes from. Tests inject one to move time forward.
pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

/// Tests only: asked with an event id before each send is recorded; `true` makes that write
/// fail, as a database error would.
pub type SendFault = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// How many passes each of the hub's background loops has finished. A test that checks that
/// something does not happen waits for passes of the loop that would do it, not for seconds.
/// Nothing in the hub reads them.
#[derive(Debug, Default)]
pub struct Passes {
    /// [`adapter::delivery_loop`]: one per round, whether or not an agent is connected.
    pub delivery: AtomicU64,
    /// The stream's poller: one per poll of the store.
    pub poll: AtomicU64,
    /// The agent status loop: one per run of the status command, its result recorded.
    pub status: AtomicU64,
    /// The deferral timer.
    pub deferral: AtomicU64,
    /// The focus clock: one per check for a block's start or end (slice 18).
    pub focus: AtomicU64,
    /// The docs and pictures purge timer.
    pub docs_purge: AtomicU64,
    /// The adapter connections' watchers: one per check that keeps a connection (its
    /// heartbeat sent).
    pub adapter_watch: AtomicU64,
    /// Adapter connections opened: one per well-formed `GET /adapter`, counted before it waits
    /// for the delivery lock.
    pub adapter_opens: AtomicU64,
    /// The agent connections' setups (ping, then replay): one per setup that ended, however
    /// it ended.
    pub setups: AtomicU64,
    /// TCP connections accepted, counted before each waits for a slot under the cap.
    pub accepted: AtomicU64,
    /// TCP connections given a slot under the cap.
    pub served: AtomicU64,
    /// TCP connections that ended, their slot free again.
    pub closed: AtomicU64,
    /// Requests the guard let through to their route.
    pub admitted: AtomicU64,
    /// Writes to the store begun ([`Hub::write`]), counted before each waits for the lock.
    pub writes: AtomicU64,
}

impl Passes {
    pub(crate) fn done(counter: &AtomicU64) {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The hub's settings. [`Config::new`] gives the production values.
#[derive(Clone)]
pub struct Config {
    pub dir: PathBuf,
    pub clock: Clock,
    /// How often the poller reads `PRAGMA data_version`.
    pub poll_interval: Duration,
    /// How often the hub releases deferrals that are due.
    pub deferral_interval: Duration,
    /// How often the focus clock looks for a block that starts or ends (slice 18).
    pub focus_interval: Duration,
    /// How often an idle `/stream` gets a comment line.
    pub heartbeat_interval: Duration,
    /// How often the view is rebuilt even without a store change (the 7-day window moves).
    pub refresh_interval: Duration,
    /// Delivery: the quiet period for burst actions and the idle re-send interval.
    pub delivery: channel::Timing,
    /// How often the delivery loop looks for due events. `None` (production): a quarter of
    /// the shorter of the quiet period and the re-send interval, from 50 ms to 1 s.
    pub delivery_tick: Option<Duration>,
    /// Heartbeats to the adapter; 3 of them without hearing from it drop the connection.
    pub adapter_heartbeat: Duration,
    /// How often the agent status command runs.
    pub status_interval: Duration,
    /// The agent status command, run with `sh -c` (`MC_AGENT_STATUS_CMD`).
    pub status_cmd: String,
    /// The session whose adapter gets events (`session`, `MC_SESSION`).
    pub session: String,
    /// How long a request body may take to arrive.
    pub body_timeout: Duration,
    /// Connections open at once; more wait in the listen backlog.
    pub max_connections: usize,
    /// After an adapter connects, replay waits for its ping to close, or this long without
    /// it, whichever comes first.
    pub ping_wait: Duration,
    /// How often the hub runs the full `mc check` (it also runs on any poll error).
    pub integrity_interval: Duration,
    /// How often the hub removes expired docs and pictures (it also does when it starts).
    pub docs_purge_interval: Duration,
    /// How often the hub prunes closed items and old general messages ([`crate::ops::prune`];
    /// it also does when it starts).
    pub prune_interval: Duration,
    /// Tests only; None in production.
    pub send_fault: Option<SendFault>,
    /// The loops' pass counts ([`Passes`]), for tests.
    pub passes: Arc<Passes>,
    /// Phone access (`MC_PHONE_HOST` and `MC_TAILSCALE_LOGIN`); `None`: none at all.
    pub phone: Option<Phone>,
    /// The names, pictures, accent and link hosts the page shell is made from
    /// ([`page::Shell`]). The hub's other settings are the fields above.
    pub settings: crate::config::Settings,
}

impl Config {
    pub fn new(dir: PathBuf) -> Self {
        Config {
            clock: Arc::new(Timestamp::now),
            poll_interval: Duration::from_millis(500),
            deferral_interval: Duration::from_secs(30),
            focus_interval: Duration::from_secs(1),
            heartbeat_interval: Duration::from_secs(15),
            refresh_interval: Duration::from_secs(60),
            delivery: channel::Timing::default(),
            delivery_tick: None,
            adapter_heartbeat: Duration::from_secs(15),
            status_interval: Duration::from_secs(10),
            status_cmd: DEFAULT_STATUS_CMD.to_string(),
            session: crate::config::DEFAULT_SESSION.to_string(),
            body_timeout: Duration::from_secs(10),
            max_connections: 64,
            ping_wait: Duration::from_secs(120),
            integrity_interval: Duration::from_secs(300),
            docs_purge_interval: Duration::from_secs(3600),
            prune_interval: Duration::from_secs(24 * 3600),
            send_fault: None,
            passes: Arc::default(),
            phone: None,
            settings: crate::config::Settings::builtin(dir.clone()),
            dir,
        }
    }
}

/// The only address the hub listens on.
pub fn bind_addr(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

pub use crate::socket::{SOCKET_FILE, socket_path};

/// The running hub's hold on its state folder: an exclusive lock on `hub.lock`, released when
/// this is dropped (or the process ends).
#[derive(Debug)]
pub struct HubLock {
    _file: std::fs::File,
    /// The state folder's owner: the only uid the socket accepts.
    owner_uid: u32,
}

/// Takes `<dir>/hub.lock`, before anything touches `hub.sock`. The state folder must be a 0700
/// directory owned by this user: its permissions are what keep other accounts off the socket.
/// A second hub on the same folder gets "another hub is running on this state folder". Needs a
/// tokio runtime.
pub fn lock_state(dir: &FsPath) -> Result<HubLock> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let meta = std::fs::metadata(dir)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o777 != 0o700 {
        return Err(Error::other(format!(
            "the state folder {} must be a directory with mode 0700",
            dir.display()
        )));
    }
    if meta.uid() != crate::socket::own_uid()? {
        return Err(Error::other(format!(
            "the state folder {} is not owned by this user",
            dir.display()
        )));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(crate::socket::LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(HubLock {
            _file: file,
            owner_uid: meta.uid(),
        }),
        Err(std::fs::TryLockError::WouldBlock) => Err(another_hub()),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn another_hub() -> Error {
    Error::other("another hub is running on this state folder")
}

/// Binds `<dir>/hub.sock` (0600), under the state folder's lock. A `hub.sock` left by a hub
/// that is gone is removed first, but only if it is a socket and connecting to it is refused;
/// anything else there stops the start.
pub fn bind_socket(dir: &FsPath, _lock: &HubLock) -> Result<UnixListener> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let path = socket_path(dir);
    // sun_path holds 104 bytes on macOS, the terminating NUL included.
    if path.as_os_str().len() >= 104 {
        return Err(Error::other(format!(
            "the socket path {} is too long for a Unix socket; use a shorter MC_STATE_DIR",
            path.display()
        )));
    }
    match std::fs::symlink_metadata(&path) {
        Ok(m) => {
            if !m.file_type().is_socket() {
                return Err(Error::other(format!(
                    "{} exists and is not a socket; not removing it",
                    path.display()
                )));
            }
            match std::os::unix::net::UnixStream::connect(&path) {
                Ok(_) => return Err(another_hub()),
                // Only a refused connection says nobody listens there any more.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(&path)?;
                }
                Err(e) => {
                    return Err(Error::other(format!(
                        "cannot tell whether {} is in use ({e}); not removing it",
                        path.display()
                    )));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(UnixListener::from_std(listener)?)
}

/// The socket's listener: a connection from any uid but the state folder's owner is closed
/// before a byte is read.
struct PeerChecked {
    inner: UnixListener,
    owner_uid: u32,
}

impl axum::serve::Listener for PeerChecked {
    type Io = tokio::net::UnixStream;
    type Addr = tokio::net::unix::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (io, addr) = axum::serve::Listener::accept(&mut self.inner).await;
            match io.peer_cred() {
                Ok(c) if crate::socket::peer_allowed(self.owner_uid, c.uid()) => {
                    return (io, addr);
                }
                Ok(c) => eprintln!(
                    "{}",
                    json!({ "error": format!("refused a socket connection from uid {}", c.uid()) })
                ),
                Err(e) => eprintln!(
                    "{}",
                    json!({ "error": format!("socket peer unknown ({e}); refused") })
                ),
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// Who a page request is from: a paired session (the TCP ports, past the guard) or the Unix
/// socket, whose peer check ([`PeerChecked`]) is the whole credential: the Mac window. A
/// socket caller has no session to revoke and acts as the Mac.
#[derive(Clone, Debug)]
pub(crate) enum Caller {
    Session(Session),
    Socket,
}

impl Caller {
    /// The device its actions are recorded from.
    fn device(&self) -> crate::model::Device {
        match self {
            Caller::Session(s) => actions::device_for_session(s),
            Caller::Socket => crate::model::Device::Mac,
        }
    }

    /// Whether it may still act: its session is not revoked. The socket always may.
    pub(crate) fn live(&self, c: &rusqlite::Connection) -> Result<bool> {
        match self {
            Caller::Session(s) => auth::session_live(c, &s.id),
            Caller::Socket => Ok(true),
        }
    }
}

/// The page's address with a pairing code in the fragment.
pub fn pair_url(port: u16, code: &str) -> String {
    format!("http://127.0.0.1:{port}/#pair={code}")
}

pub(crate) struct Hub {
    port: u16,
    /// The state folder, absolute: where `uploads/` is, and the pictures' paths in the agent's
    /// events.
    dir: PathBuf,
    clock: Clock,
    store: Mutex<Store>,
    /// The latest `/state` body, as JSON text. `/stream` sends it on every change.
    state: watch::Sender<Arc<str>>,
    /// The order of `/state` bodies ([`Hub::next_seq`]): each body carries `seq`, taken just
    /// before it is read (the poller, `GET /state`) or just after its write commits (a move's
    /// answer), so a body with a higher `seq` never shows the store older than one with a lower.
    /// It starts at the time in microseconds, so it keeps rising across restarts.
    seq: std::sync::atomic::AtomicU64,
    /// The highest `seq` a move's answer has carried. While it is above the last frame's, the
    /// poller sends the view again with a newer seq, the same or not: a page that took the answer
    /// may have dropped a frame read before it, and must not wait for the next change.
    answered: std::sync::atomic::AtomicU64,
    /// Bumped by the poller whenever any connection commits: streams re-check their session.
    commits: watch::Sender<u64>,
    heartbeat: Duration,
    body_timeout: Duration,
    // The channel (step 5).
    adapters: Mutex<adapter::Adapters>,
    /// Wakes the delivery loop (a new event, an adapter connect, the agent going idle).
    wake: tokio::sync::Notify,
    /// Held while sending and while an adapter connection is set up or torn down, so a
    /// connect's ping and replay go out before anything else and the channel state follows
    /// the connections in order.
    delivery: tokio::sync::Mutex<()>,
    /// The agent's state from the last status run.
    agent: Mutex<channel::Reading>,
    session: String,
    timing: channel::Timing,
    delivery_tick: Option<Duration>,
    passes: Arc<Passes>,
    adapter_heartbeat: Duration,
    ping_wait: Duration,
    send_fault: Option<SendFault>,
    /// Why writes are refused, when the store failed its integrity check. The shared store
    /// refuses them too; `/state` carries it.
    degraded: Mutex<Option<String>>,
    /// Phone access, if set up.
    phone: Option<Phone>,
    /// The settings' link hosts: an item's links and a doc's anchors must be on one.
    link_hosts: Arc<[String]>,
    /// The page shell, made from the settings when the hub started.
    shell: page::Shell,
}

impl Hub {
    fn now(&self) -> Timestamp {
        (self.clock)()
    }

    /// Runs `f` on the shared connection, on a blocking thread, with the hub's time (read
    /// once the connection is ours).
    async fn db<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut Store, Timestamp) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let hub = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut store = hub
                .store
                .lock()
                .map_err(|_| Error::other("store lock poisoned"))?;
            let now = hub.now();
            f(&mut store, now)
        })
        .await
        .map_err(|e| Error::other(format!("hub task failed: {e}")))?
    }

    /// One write transaction through [`Store::write_with`]: the time is read once the write
    /// lock is held, and `(value, false)` rolls back.
    async fn write<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&rusqlite::Transaction<'_>, Timestamp) -> Result<(T, bool)> + Send + 'static,
    ) -> Result<T> {
        let hub = self.clone();
        Passes::done(&hub.passes.writes);
        tokio::task::spawn_blocking(move || {
            let mut store = hub
                .store
                .lock()
                .map_err(|_| Error::other("store lock poisoned"))?;
            let clock = hub.clock.clone();
            store.write_with(&*clock, f)
        })
        .await
        .map_err(|e| Error::other(format!("hub task failed: {e}")))?
    }
}

/// A listener that serves at most `max` connections at once, the cap shared by every listener
/// given the same semaphore (the Mac's port and the phone's). The permit is taken after the
/// accept and lives as long as the connection: an idle listener never holds one, so it cannot
/// starve the other. While none is free, the accepted connection waits for one unserved (and
/// the next ones wait in the kernel's backlog).
struct Capped {
    inner: TcpListener,
    permits: Arc<Semaphore>,
    passes: Arc<Passes>,
}

impl axum::serve::Listener for Capped {
    type Io = CappedIo;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, addr) = axum::serve::Listener::accept(&mut self.inner).await;
        Passes::done(&self.passes.accepted);
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .expect("the semaphore is never closed");
        Passes::done(&self.passes.served);
        (
            CappedIo {
                io,
                _permit: permit,
                passes: self.passes.clone(),
            },
            addr,
        )
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

struct CappedIo {
    io: TcpStream,
    _permit: OwnedSemaphorePermit,
    passes: Arc<Passes>,
}

impl Drop for CappedIo {
    fn drop(&mut self) {
        Passes::done(&self.passes.closed);
    }
}

impl AsyncRead for CappedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for CappedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// Serves the hub on `listener` (the Mac's page), on `phone` (the phone's page, through
/// `tailscale serve`; exactly when [`Config::phone`] is set) and on `<state>/hub.sock` (the
/// adapter) until the process ends, taking the state folder's lock first. Both listeners must
/// be bound to 127.0.0.1 ([`bind_addr`]); anything else is refused.
pub async fn serve(listener: TcpListener, phone: Option<TcpListener>, cfg: Config) -> Result<()> {
    let lock = lock_state(&cfg.dir)?;
    serve_locked(listener, phone, lock, cfg).await
}

/// [`serve`] with the state folder's lock already taken ([`lock_state`]); it is held until the
/// hub stops.
pub async fn serve_locked(
    listener: TcpListener,
    phone: Option<TcpListener>,
    lock: HubLock,
    cfg: Config,
) -> Result<()> {
    let addr = listener.local_addr()?;
    if addr.ip() != Ipv4Addr::LOCALHOST {
        return Err(Error::other("the hub listens on 127.0.0.1 only"));
    }
    match (&phone, &cfg.phone) {
        (Some(l), Some(_)) if l.local_addr()?.ip() != Ipv4Addr::LOCALHOST => {
            return Err(Error::other("the hub listens on 127.0.0.1 only"));
        }
        (Some(_), Some(_)) | (None, None) => {}
        _ => {
            return Err(Error::other(
                "phone access needs its own listener (MC_PHONE_PORT), and only with it",
            ));
        }
    }
    let shell = page::Shell::new(&cfg.settings)?;
    let mut store = Store::open(&cfg.dir)?;
    let socket = PeerChecked {
        inner: bind_socket(&cfg.dir, &lock)?,
        owner_uid: lock.owner_uid,
    };
    let poll_store = Store::open(&cfg.dir)?;
    let start_version: i64 = poll_store
        .conn()
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .map_err(Error::from)?;
    let now = (cfg.clock)();
    // A damaged store is served read-only, with the warning, rather than not at all: the
    // whole of `mc check` runs first, and a view that still cannot be built (a row that does
    // not decode) is served as an empty one carrying the warning.
    let mut degraded = store
        .full_check(&cfg.settings.link_hosts)
        .unwrap_or_else(|e| Some(unreadable(&e)));
    store.refuse_writes(degraded.clone());
    if degraded.is_none()
        && let Err(e) = store.write_at(now, |tx, now| channel::set_adapter(tx, now, false, None))
    {
        // No adapter is connected to a hub that is just starting.
        degraded = Some(unreadable(&e));
        store.refuse_writes(degraded.clone());
    }
    let has_phone = cfg.phone.is_some();
    // Expired docs and pictures go before anything is served.
    docs::purge(&cfg.dir, now);
    uploads::purge(&cfg.dir, now);
    let doc_summary = docs::summary(&cfg.dir, now);
    let initial =
        match store.read(|c| view_json(c, now, degraded.as_deref(), has_phone, doc_summary)) {
            Ok(body) => body,
            Err(e) => {
                degraded = Some(degraded.unwrap_or_else(|| unreadable(&e)));
                store.refuse_writes(degraded.clone());
                empty_view_json(degraded.as_deref(), has_phone)
            }
        };
    let seq0 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_micros() as u64);
    let initial = with_seq(&initial, seq0);
    let (tx, _) = watch::channel::<Arc<str>>(initial.into());
    let (commits, _) = watch::channel(0u64);
    let hub = Arc::new(Hub {
        port: addr.port(),
        dir: std::path::absolute(&cfg.dir)?,
        commits,
        body_timeout: cfg.body_timeout,
        clock: cfg.clock.clone(),
        store: Mutex::new(store),
        state: tx,
        seq: std::sync::atomic::AtomicU64::new(seq0 + 1),
        answered: std::sync::atomic::AtomicU64::new(0),
        heartbeat: cfg.heartbeat_interval,
        adapters: Mutex::new(adapter::Adapters::default()),
        wake: tokio::sync::Notify::new(),
        delivery: tokio::sync::Mutex::new(()),
        agent: Mutex::new(channel::Reading {
            state: channel::AgentState::Down,
            began: (cfg.clock)(),
        }),
        session: cfg.session.clone(),
        timing: cfg.delivery,
        delivery_tick: cfg.delivery_tick,
        passes: cfg.passes.clone(),
        adapter_heartbeat: cfg.adapter_heartbeat,
        ping_wait: cfg.ping_wait,
        send_fault: cfg.send_fault.clone(),
        degraded: Mutex::new(degraded),
        phone: cfg.phone.clone(),
        link_hosts: cfg.settings.link_hosts.clone().into(),
        shell,
    });
    tokio::spawn(stream::poll_loop(
        hub.clone(),
        poll_store,
        start_version,
        cfg.clone(),
    ));
    tokio::spawn(deferral_loop(hub.clone(), cfg.deferral_interval));
    tokio::spawn(focus_loop(hub.clone(), cfg.focus_interval));
    tokio::spawn(integrity_loop(hub.clone(), cfg.integrity_interval));
    tokio::spawn(docs_purge_loop(hub.clone(), cfg.docs_purge_interval));
    tokio::spawn(prune_loop(hub.clone(), cfg.prune_interval));
    tokio::spawn(adapter::delivery_loop(hub.clone()));
    tokio::spawn(adapter::status_loop(
        hub.clone(),
        cfg.status_cmd.clone(),
        cfg.status_interval,
    ));
    // One cap for both ports together.
    let permits = Arc::new(Semaphore::new(cfg.max_connections.max(1)));
    let listener = Capped {
        inner: listener,
        permits: permits.clone(),
        passes: cfg.passes.clone(),
    };
    let on_socket = axum::serve(socket, socket_router(hub.clone()));
    let on_tcp = axum::serve(listener, router(hub.clone(), guard::Place::Local));
    let on_phone = async move {
        match phone {
            Some(inner) => {
                let l = Capped {
                    inner,
                    permits,
                    passes: hub.passes.clone(),
                };
                axum::serve(l, router(hub, guard::Place::Phone)).await
            }
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        r = on_socket => r?,
        r = on_tcp => r?,
        r = on_phone => r?,
    }
    drop(lock);
    Ok(())
}

/// The page shell's routes ([`page::PATHS`]), on both the TCP ports and the socket.
fn shell_routes(r: Router<Arc<Hub>>) -> Router<Arc<Hub>> {
    let mut r = r
        .route("/", get(page::index))
        .route("/app.js", get(page::app_js))
        .route("/app.css", get(page::app_css))
        .route("/hl.js", get(page::hl_js))
        .route("/fonts/InterVariable.woff2", get(page::inter_woff2));
    for path in page::PATHS {
        if matches!(
            *path,
            "/app.js" | "/app.css" | "/hl.js" | "/fonts/InterVariable.woff2"
        ) {
            continue;
        }
        r = r.route(
            path,
            get(move |State(hub): State<Arc<Hub>>| async move { page::shell_file(&hub, path) }),
        );
    }
    r
}

/// Every route, then the guard and the security headers around all of them. Add routes above
/// the fallback; the layers below cover whatever is in the router. `place` is the listener's:
/// the guard takes the request's place from it, never from the request.
fn router(hub: Arc<Hub>, place: guard::Place) -> Router {
    shell_routes(Router::new())
        .route("/pair", post(pair))
        // A HEAD would run the GET handler and make a code: refused, nothing made. Every other
        // method is refused the same way (405, `Allow: GET`).
        .route(
            "/pair/phone-qr",
            get(phone_qr).head(head_refused).fallback(head_refused),
        )
        .route("/state", get(state))
        .route("/items/{id}", get(item))
        .route("/general", get(general))
        .route("/stream", post(stream::stream))
        .route("/events", post(events))
        .route("/presence", post(presence))
        .route("/docs", get(docs_list))
        .route("/docs/", get(doc))
        .route("/docs/{*name}", get(doc))
        // read_body has already held it to its own limit; axum's 2 MB default would refuse a
        // picture that is within it.
        .route(
            "/uploads",
            post(upload_post).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/uploads/{*name}",
            get(upload).head(head_refused).fallback(head_refused),
        )
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            guard::read_body,
        ))
        .layer(axum::middleware::from_fn_with_state(
            (hub.clone(), place),
            guard::guard,
        ))
        .layer(axum::middleware::map_response(guard::security_headers))
        .with_state(hub)
}

/// The Unix socket's routes: the adapter's, the health check, and the page's own (its static
/// files, `/state`, `/general`, `/items/:id`, `/stream`, `/events`, `/presence`, the shared
/// docs and their images, the messages' pictures), which the Mac window forwards here.
/// Nothing here checks a token, Host or Origin, and there is no pairing: only the user's own
/// processes can reach the socket ([`PeerChecked`]). Page requests act as [`Caller::Socket`]: the Mac. Responses carry
/// [`guard::SOCKET_CSP`].
fn socket_router(hub: Arc<Hub>) -> Router {
    shell_routes(Router::new())
        .route("/state", get(state))
        .route("/items/{id}", get(item))
        .route("/general", get(general))
        .route("/stream", post(stream::stream))
        .route("/events", post(events))
        .route("/presence", post(presence))
        .route("/docs", get(docs_list))
        .route("/docs/", get(doc))
        .route("/docs/{*name}", get(doc))
        // read_body has already held it to its own limit; axum's 2 MB default would refuse a
        // picture that is within it.
        .route(
            "/uploads",
            post(upload_post).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/uploads/{*name}",
            get(upload).head(head_refused).fallback(head_refused),
        )
        .route("/adapter", get(adapter::connect))
        .route("/adapter/ack", post(adapter::ack))
        .route("/adapter/heartbeat", post(adapter::heartbeat))
        .route("/healthz", get(healthz_route))
        .fallback(not_found)
        .layer(Extension(Caller::Socket))
        .layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            guard::read_body,
        ))
        .layer(axum::middleware::map_response(
            guard::socket_security_headers,
        ))
        .with_state(hub)
}

/// The `/state` body as JSON text, with the hub's integrity warning, whether phone access
/// is set up, and the shared docs' count and newest time.
pub(crate) fn view_json(
    conn: &rusqlite::Connection,
    now: Timestamp,
    degraded: Option<&str>,
    phone: bool,
    docs: docs::Summary,
) -> Result<String> {
    let mut v = view::state(conn, now)?;
    v.degraded = degraded.map(str::to_string);
    v.phone = phone;
    v.docs = Some(docs);
    Ok(serde_json::to_string(&v)?)
}

/// A `/state` body (a JSON object as text) with its `seq` first ([`Hub::next_seq`]).
pub(crate) fn with_seq(body: &str, seq: u64) -> String {
    match body.strip_prefix('{') {
        Some("}") | None => format!("{{\"seq\":{seq}}}"),
        Some(rest) => format!("{{\"seq\":{seq},{rest}"),
    }
}

/// The warning for a store the hub cannot read or check.
fn unreadable(e: &Error) -> String {
    format!(
        "the store could not be read or checked ({e}); writes are refused until it is repaired \
         (run mc check)"
    )
}

/// A `/state` body with nothing in it but the warning: what the page gets when the view
/// cannot be built from the store.
pub(crate) fn empty_view_json(degraded: Option<&str>, phone: bool) -> String {
    json!({
        "header": { "open": 0, "urgent": 0, "questions": 0, "reviews": 0, "todo": 0,
                    "doing": 0, "unknown": 0 },
        "agent": null, "channel": null, "degraded": degraded, "phone": phone, "docs": null,
        "unknown": [], "stuck": [],
        "events": [], "queue": [], "deferred": [], "waiting": [], "recentlyClosed": [],
        "threads": [], "focus": null,
    })
    .to_string()
}

/// Removes expired docs and pictures on a timer ([`docs::purge`], [`uploads::purge`]).
async fn docs_purge_loop(hub: Arc<Hub>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let r = hub
            .db(|s, now| {
                docs::purge(s.dir(), now);
                uploads::purge(s.dir(), now);
                Ok(())
            })
            .await;
        if let Err(e) = r {
            eprintln!("{}", json!({ "error": format!("docs purge: {e}") }));
        }
        Passes::done(&hub.passes.docs_purge);
    }
}

/// Prunes once at start and then on a timer ([`crate::ops::prune`]): closed items 90 days
/// after they closed, with their threads and events, and general messages 90 days old. A
/// degraded store refuses the write, and the next run tries again.
async fn prune_loop(hub: Arc<Hub>, every: Duration) {
    loop {
        let r = hub
            .write(|tx, now| Ok((crate::ops::prune(tx, now, true)?, true)))
            .await;
        match r {
            Ok(v) => {
                let n = v["items"].as_array().map_or(0, Vec::len);
                let g = v["generalMessages"].as_u64().unwrap_or(0);
                if n > 0 || g > 0 {
                    eprintln!(
                        "{}",
                        json!({ "pruned": { "items": v["items"], "generalMessages": g } })
                    );
                }
            }
            Err(e) => eprintln!("{}", json!({ "error": format!("prune: {e}") })),
        }
        tokio::time::sleep(every).await;
    }
}

/// Runs the full check on a timer. See [`Hub::check_integrity`].
async fn integrity_loop(hub: Arc<Hub>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        hub.check_integrity().await;
    }
}

impl Hub {
    /// The highest `seq` a move's answer has carried.
    pub(crate) fn answered(&self) -> u64 {
        self.answered.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The next `seq` for a `/state` body: higher than every one taken before.
    pub(crate) fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn degraded(&self) -> Option<String> {
        self.degraded.lock().ok().and_then(|d| d.clone())
    }

    /// Runs the whole of `mc check` ([`Store::full_check`]) on the shared connection. A failure
    /// (or a check that cannot run) sets the degraded flag: every write is refused (503 on the page's routes), and
    /// `/state` carries the warning. A later check that passes clears it.
    pub(crate) async fn check_integrity(self: &Arc<Self>) {
        let hosts = self.link_hosts.clone();
        let r = self
            .db(move |s, _| {
                let found = match s.full_check(&hosts) {
                    Ok(f) => f,
                    Err(e) => Some(format!(
                        "the store could not be checked ({e}); writes are refused until it is \
                         repaired (run mc check)"
                    )),
                };
                s.refuse_writes(found.clone());
                Ok(found)
            })
            .await;
        let found = match r {
            Ok(f) => f,
            Err(e) => Some(format!("the store could not be checked ({e})")),
        };
        let changed = self
            .degraded
            .lock()
            .map(|mut d| std::mem::replace(&mut *d, found.clone()) != found)
            .unwrap_or(false);
        if let Some(f) = &found {
            eprintln!("{}", json!({ "error": f }));
        }
        if changed {
            // The poller may not be able to build a new view from a damaged store; put the
            // warning on the last one now.
            self.state.send_modify(|cur| {
                if let Ok(mut v) = serde_json::from_str::<Value>(cur) {
                    v["degraded"] = json!(found);
                    *cur = v.to_string().into();
                }
            });
        }
    }
}

/// Releases due deferrals on a timer. Every write transaction does this too; the timer covers
/// the time when nobody writes.
async fn deferral_loop(hub: Arc<Hub>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let r = hub
            .db(|s, now| {
                if s.read(|c| store::any_deferral_due(c, now))? {
                    s.write_at(now, |_, _| Ok(()))?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = r {
            eprintln!("{}", json!({ "error": format!("deferral timer: {e}") }));
        }
        Passes::done(&hub.passes.deferral);
    }
}

/// The focus clock (slice 18): when a block starts or ends, a write saves its event
/// ([`crate::focus::due`], which every write runs before it commits). That commit is what makes
/// the poller push a frame at the start and at the end, so the page never relies on its own
/// timers (a background tab clamps them). Every write does this too; the timer covers the time
/// when nobody writes.
async fn focus_loop(hub: Arc<Hub>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let r = hub
            .db(|s, now| {
                if s.read(|c| crate::focus::any_due(c, now))? {
                    s.write_at(now, |_, _| Ok(()))?;
                    return Ok(true);
                }
                Ok(false)
            })
            .await;
        match r {
            Ok(true) => hub.wake_delivery(),
            Ok(false) => {}
            Err(e) => eprintln!("{}", json!({ "error": format!("focus clock: {e}") })),
        }
        Passes::done(&hub.passes.focus);
    }
}

// ---------------------------------------------------------------------------------------------
// Handlers

pub(crate) fn json_response(status: StatusCode, body: &Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

pub(crate) fn error_response(e: Error) -> Response {
    let status = match &e {
        Error::Rejected { .. } => StatusCode::BAD_REQUEST,
        Error::Conflict { .. } | Error::Refused { .. } | Error::EventState { .. } => {
            StatusCode::CONFLICT
        }
        Error::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        Error::NoStore(_) | Error::Other(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    json_response(status, &e.to_json())
}

async fn not_found() -> Response {
    json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairBody {
    code: String,
    #[serde(default)]
    label: Option<String>,
}

/// The one body for a used, expired, unknown or malformed code.
fn pair_refused() -> Response {
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({ "error": "pairing code not accepted; run mc open for a new one" }),
    )
}

/// `POST /pair {code, label?}` → `{token, session}`. The session is of the place's kind: a
/// `mac` code pairs only on 127.0.0.1, a `phone` code only on the phone host (where the guard
/// has already checked the tailnet login).
async fn pair(
    State(hub): State<Arc<Hub>>,
    Extension(place): Extension<guard::Place>,
    body: Bytes,
) -> Response {
    let Ok(body) = serde_json::from_slice::<PairBody>(&body) else {
        return pair_refused();
    };
    if let Some(label) = &body.label {
        if let Err(e) = validate::one_line("label", label, 80, false) {
            return error_response(e);
        }
        if let Some(rule) = secrets::scan_str(label) {
            return error_response(Error::rejected(
                format!("secret detected (rule {rule})"),
                "label",
            ));
        }
    }
    let label = body.label.filter(|l| !l.trim().is_empty());
    let code = body.code;
    // The time is read inside the transaction: a code cannot outlive its expiry by waiting
    // for the write lock.
    match hub
        .write(move |tx, now| {
            Ok((
                auth::redeem_pair_code(tx, now, &code, place.client(), label)?,
                true,
            ))
        })
        .await
    {
        Ok(Some(p)) => json_response(
            StatusCode::OK,
            &json!({ "token": p.token, "session": p.session }),
        ),
        Ok(None) => pair_refused(),
        Err(e) => error_response(e),
    }
}

/// `GET /pair/phone-qr` (a Mac session only): makes a one-time phone pairing code and returns
/// its URL on the phone host as a QR code in SVG. `X-Pair-Expires-At` says when the code
/// expires. 404 when phone access is not set up.
async fn phone_qr(State(hub): State<Arc<Hub>>, Extension(session): Extension<Session>) -> Response {
    let Some(phone) = hub.phone.clone() else {
        return json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": "phone access is not set up (MC_PHONE_HOST, MC_TAILSCALE_LOGIN)" }),
        );
    };
    if session.client != ClientKind::Mac {
        return json_response(
            StatusCode::FORBIDDEN,
            &json!({ "error": "only the Mac can pair a phone" }),
        );
    }
    let sid = session.id.clone();
    let r = hub
        .write(move |tx, now| {
            if !auth::session_live(tx, &sid)? {
                return Ok((None, false));
            }
            Ok((
                Some(auth::create_pair_code(tx, now, ClientKind::Phone)?),
                true,
            ))
        })
        .await;
    let code = match r {
        Ok(Some(c)) => c,
        Ok(None) => return revoked(),
        Err(e) => return error_response(e),
    };
    match phone::qr_svg(&phone.pair_url(&code.code)) {
        Ok(svg) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/svg+xml".to_string()),
                (
                    header::HeaderName::from_static("x-pair-expires-at"),
                    code.expires_at.to_string(),
                ),
            ],
            svg,
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

/// `HEAD` (or any method but GET) on a route whose GET has an effect: 405 with `Allow: GET`,
/// and nothing done.
async fn head_refused() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")], "").into_response()
}

async fn state(State(hub): State<Arc<Hub>>) -> Response {
    let degraded = hub.degraded();
    let warned = degraded.clone();
    let has_phone = hub.phone.is_some();
    // Taken before the read: anything committed after it has a higher seq.
    let seq = hub.next_seq();
    let body = match hub
        .db(move |s, now| {
            let doc_summary = docs::summary(s.dir(), now);
            s.read(|c| view_json(c, now, degraded.as_deref(), has_phone, doc_summary))
        })
        .await
    {
        Ok(body) => body,
        // A damaged store the view cannot be built from: the warning, and nothing else.
        Err(_) if warned.is_some() => empty_view_json(warned.as_deref(), has_phone),
        Err(e) => return error_response(e),
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        with_seq(&body, seq),
    )
        .into_response()
}

/// `GET /items/:id?limit&before`: the item (with `attention` and `attentionNote` as `/state`
/// gives them) and its open events, as `mc item show` prints them, and one page of its thread
/// (as `GET /general`), with `more`.
async fn item(
    State(hub): State<Arc<Hub>>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if !validate::is_item_id(&id) {
        return not_found().await;
    }
    let page = match ops::read_page_query(query.as_deref()) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    let r = hub
        .db(move |s, _| {
            s.read(|c| match store::item(c, &id)? {
                Some(it) => {
                    let mut v = json!({
                        "item": ops::item_json(&it),
                        "events": store::open_events_for(c, &id)?,
                    });
                    // As /state carries it: an item that aged out of Recently closed still
                    // shows its warning when the page opens it from here.
                    let (attention, note) = crate::view::attention(c, &it)?;
                    v["item"]["attention"] = json!(attention);
                    v["item"]["attentionNote"] = json!(note);
                    let pictures = crate::view::decision_images(c, &it)?;
                    if !pictures.is_empty() {
                        v["item"]["decisionImages"] = json!(pictures);
                    }
                    // Only the thread is paged.
                    let t = ops::thread_page_json(c, Some(&id), &page)?;
                    v["thread"] = t["thread"].clone();
                    v["more"] = t["more"].clone();
                    Ok(Some(v))
                }
                None => Ok(None),
            })
        })
        .await;
    match r {
        Ok(Some(v)) => json_response(StatusCode::OK, &v),
        Ok(None) => not_found().await,
        Err(e) => error_response(e),
    }
}

/// `GET /general?limit&before`: one page of the general thread, oldest first, with `more`.
async fn general(State(hub): State<Arc<Hub>>, RawQuery(query): RawQuery) -> Response {
    let page = match ops::read_page_query(query.as_deref()) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    match hub
        .db(move |s, _| s.read(|c| ops::thread_page_json(c, None, &page)))
        .await
    {
        Ok(v) => json_response(StatusCode::OK, &v),
        Err(e) => error_response(e),
    }
}

/// `GET /docs`: every shared doc, newest first, with the items that link to it.
async fn docs_list(State(hub): State<Arc<Hub>>) -> Response {
    match hub
        .db(move |s, now| {
            let dir = s.dir().to_path_buf();
            s.read(|c| docs::list(&dir, c, now))
        })
        .await
    {
        Ok(v) => json_response(StatusCode::OK, &v),
        Err(e) => error_response(e),
    }
}

/// `GET /docs/:name`: one doc, rendered in the binary ([`docs::render_doc`]), and
/// `GET /docs/:name/img/:file`: one of its copied images. The path is taken raw, before any
/// percent-decoding: the name must be a doc name ([`validate::is_doc_name`]) and the file a
/// copy's name ([`docs::is_image_file`]); anything else (an escape, another slash, a
/// backslash, `..`) is 400 before the filesystem is touched. No such live doc or image is 404.
async fn doc(State(hub): State<Arc<Hub>>, uri: axum::http::Uri) -> Response {
    let rest = uri
        .path()
        .strip_prefix("/docs/")
        .unwrap_or_default()
        .to_string();
    if let Some((name, file)) = rest.split_once("/img/") {
        let (name, file) = (name.to_string(), file.to_string());
        if !validate::is_doc_name(&name) || !docs::is_image_file(&file) {
            return error_response(Error::rejected(
                "a doc image is /docs/<name>/img/<n>.<png|jpg|jpeg|gif|webp>",
                "name",
            ));
        }
        let r = hub
            .db(move |s, now| Ok(docs::image(s.dir(), &name, &file, now)))
            .await;
        return match r {
            Ok(Some((bytes, ctype))) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, ctype),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                bytes,
            )
                .into_response(),
            Ok(None) => not_found().await,
            Err(e) => error_response(e),
        };
    }
    let name = rest;
    if !validate::is_doc_name(&name) {
        return error_response(Error::rejected(
            "a doc name is [A-Za-z0-9._-]+.md, with no leading dot and no ..",
            "name",
        ));
    }
    let hosts = hub.link_hosts.clone();
    let r = hub
        .db(move |s, now| {
            let dir = s.dir().to_path_buf();
            s.read(|c| docs::get(&dir, c, &name, now, &hosts))
        })
        .await;
    match r {
        Ok(Some(v)) => json_response(StatusCode::OK, &v),
        Ok(None) => not_found().await,
        Err(e) => error_response(e),
    }
}

/// `GET /uploads/:name`: one picture from a thread message ([`uploads::get`]). The name is
/// taken from the raw path, before any percent-decoding, and must be a picture's name
/// ([`uploads::is_name`]), or 400 before the filesystem is touched. Expired, removed or never
/// there: 404.
async fn upload(State(hub): State<Arc<Hub>>, uri: axum::http::Uri) -> Response {
    if uri.query().is_some() {
        return error_response(Error::rejected(
            "a picture is /uploads/<name>, with no query",
            "name",
        ));
    }
    let name = uri
        .path()
        .strip_prefix("/uploads/")
        .unwrap_or_default()
        .to_string();
    if !uploads::is_name(&name) {
        return error_response(Error::rejected(
            "a picture is /uploads/<32 hex>.<png|jpg|gif|webp>",
            "name",
        ));
    }
    let r = hub
        .db(move |s, now| Ok(uploads::get(s.dir(), &name, now)))
        .await;
    match r {
        Ok(Some((bytes, ctype))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, ctype),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => not_found().await,
        Err(e) => error_response(e),
    }
}

/// `POST /uploads`: one picture, the raw request body (any `Content-Type`; it is not read).
/// The hub checks the bytes ([`uploads::check`]: one of the four types by content, at most
/// [`uploads::MAX_BYTES`], the body limit of this route, [`guard::UPLOAD_BODY_MAX`]), writes it
/// under a new name ([`uploads::save`]) and answers `{name}`. A refused picture is 400 with the
/// reason. The picture is kept [`uploads::TTL_DAYS`] days unless a message or decision sends it,
/// which keeps it that long from the send.
async fn upload_post(State(hub): State<Arc<Hub>>, body: Bytes) -> Response {
    if let Err(why) = uploads::check(&body) {
        return error_response(Error::rejected(format!("picture refused: {why}"), "(body)"));
    }
    let dir = hub.dir.clone();
    let saved = tokio::task::spawn_blocking(move || uploads::save(&dir, &body))
        .await
        .map_err(|e| Error::other(format!("hub task failed: {e}")))
        .and_then(|r| r.map_err(|e| Error::other(format!("could not store the picture: {e}"))));
    match saved {
        Ok(name) => json_response(StatusCode::OK, &json!({ "name": name })),
        Err(e) => error_response(e),
    }
}

/// Checks a bearer token. A session of the kind `place` serves is recorded as seen (at most
/// once a minute); one of the other kind is returned for the guard to refuse, and not recorded,
/// so a refused request never counts as activity. The caller has checked the token's shape
/// ([`auth::is_token`]).
pub(crate) async fn authenticate(
    hub: &Arc<Hub>,
    token: String,
    place: ClientKind,
) -> Result<Option<Session>> {
    hub.db(move |s, now| {
        let Some(session) = s.read(|c| auth::session_for_token(c, &token))? else {
            return Ok(None);
        };
        if session.client != place {
            return Ok(Some(session));
        }
        // A store refusing writes still serves reads.
        if auth::needs_touch(&session, now) && s.writes_refused().is_none() {
            let id = session.id.clone();
            s.write_at(now, |tx, now| auth::touch(tx, now, &id))?;
        }
        Ok(Some(session))
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// User actions (step 4)

/// A request body as JSON. A syntax error reports its position, never the text.
fn body_json(body: &[u8]) -> Result<Value> {
    serde_json::from_slice(body).map_err(|e| {
        Error::rejected(
            format!(
                "body is not valid JSON (line {}, column {})",
                e.line(),
                e.column()
            ),
            "(body)",
        )
    })
}

/// `POST /events`: saves one user action and applies it in one transaction.
/// 200 `{event, item}`; 409 `{refused, reason, item}` (nothing saved); 400 a rejected body.
/// A move also answers 200 `{unchanged, item}` when the item is already there, and every
/// move's answer (saved, unchanged or refused) carries `state`, the `/state` view as the
/// transaction leaves it, so the page sets its order from the hub without waiting for the
/// stream.
async fn events(
    State(hub): State<Arc<Hub>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> Response {
    let device = caller.device();
    let body = match body_json(&body) {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    if crate::reads::is_read(&body) {
        return read_mark(hub, caller, body).await;
    }
    let input = match actions::read_event(body) {
        Ok(i) => i,
        Err(e) => return error_response(e),
    };
    if input.event_type == EventType::Ping {
        return error_response(Error::rejected("only the hub makes pings", "type"));
    }
    let dir = hub.dir.clone();
    let rank = input.event_type == EventType::Rank;
    let degraded = hub.degraded();
    let has_phone = hub.phone.is_some();
    let hosts = hub.link_hosts.clone();
    // The session is checked again inside the transaction: a revoke that lands while the
    // body is still arriving wins. A refused action rolls back entirely.
    let r = hub
        .write(move |tx, now| {
            if !caller.live(tx)? {
                return Ok((None, false));
            }
            let a = actions::apply_event(tx, now, device, input, &dir, &hosts)?;
            let commit = matches!(
                a,
                actions::Applied::Saved { .. } | actions::Applied::Focus { .. }
            );
            let view = if rank {
                let docs = docs::summary(&dir, now);
                let v = view_json(tx, now, degraded.as_deref(), has_phone, docs)?;
                Some(serde_json::from_str::<Value>(&v)?)
            } else {
                None
            };
            Ok((Some((a, view)), commit))
        })
        .await;
    // Taken once the write has committed: a frame read before this has a lower seq, and one
    // read after it shows this move already.
    let seq = hub.next_seq();
    if rank {
        hub.answered
            .fetch_max(seq, std::sync::atomic::Ordering::SeqCst);
    }
    let answer = |a: &actions::Applied, view: Option<Value>| {
        let mut v = a.to_json();
        if let Some(mut view) = view {
            view["seq"] = json!(seq);
            v["state"] = view;
        }
        v
    };
    match r {
        Ok(Some((a @ actions::Applied::Saved { .. }, view))) => {
            hub.wake_delivery();
            json_response(StatusCode::OK, &answer(&a, view))
        }
        // A move to where the item already is: nothing saved, nothing for the agent.
        // The user's End (its event goes to the agent at once), or an add or drop.
        Ok(Some((a @ actions::Applied::Focus { .. }, view))) => {
            if matches!(&a, actions::Applied::Focus { event: Some(_), .. }) {
                hub.wake_delivery();
            }
            json_response(StatusCode::OK, &answer(&a, view))
        }
        Ok(Some((a @ actions::Applied::Unchanged { .. }, view))) => {
            json_response(StatusCode::OK, &answer(&a, view))
        }
        Ok(Some((a @ actions::Applied::Refused { .. }, view))) => {
            json_response(StatusCode::CONFLICT, &answer(&a, view))
        }
        Ok(None) => revoked(),
        Err(e) => error_response(e),
    }
}

/// The session was revoked after the guard let the request in.
/// `POST /events` type `read` (slice 19): moves a thread's read mark ([`crate::reads`]).
/// 200 `{read: {itemId, at}}`, the mark as stored; 409 `{refused, reason, item: null}` for an
/// unknown item; 400 a bad body. Not an event: nothing for the agent, no device recorded, and
/// nothing written when the mark would not move. A move changes `data_version`, so every open
/// page gets a frame with the new `readAt`.
async fn read_mark(hub: Arc<Hub>, caller: Caller, body: Value) -> Response {
    let input = match crate::reads::read_input(body) {
        Ok(i) => i,
        Err(e) => return error_response(e),
    };
    let r = hub
        .write(move |tx, now| {
            if !caller.live(tx)? {
                return Ok((None, false));
            }
            let m = crate::reads::mark(tx, now, &input)?;
            let commit = matches!(m, crate::reads::Marked::Mark { moved: true, .. });
            Ok((Some(m), commit))
        })
        .await;
    match r {
        Ok(Some(m @ crate::reads::Marked::Mark { .. })) => {
            json_response(StatusCode::OK, &m.to_json())
        }
        Ok(Some(m @ crate::reads::Marked::Unknown(_))) => {
            json_response(StatusCode::CONFLICT, &m.to_json())
        }
        Ok(None) => revoked(),
        Err(e) => error_response(e),
    }
}

fn revoked() -> Response {
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({ "error": "not paired; run mc open" }),
    )
}

/// `POST /presence {activeAt?}`: the last user activity.
async fn presence(
    State(hub): State<Arc<Hub>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> Response {
    let input = match body_json(&body).and_then(actions::read_presence) {
        Ok(i) => i,
        Err(e) => return error_response(e),
    };
    match hub
        .write(move |tx, now| {
            if !caller.live(tx)? {
                return Ok((None, false));
            }
            Ok((Some(actions::set_presence(tx, now, input)?), true))
        })
        .await
    {
        Ok(Some(v)) => json_response(StatusCode::OK, &v),
        Ok(None) => revoked(),
        Err(e) => error_response(e),
    }
}

/// `GET /healthz` (socket only): `ok`. `mc status` asks it.
async fn healthz_route() -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain")], "ok").into_response()
}
