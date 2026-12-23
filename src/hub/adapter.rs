//! The hub's side of the channel: the adapter's connection, delivery, and the agent's status
//! (impl-notes "Channel adapter and delivery (step 5)").
//!
//! These routes are served on the Unix socket only (`hub::socket_router`); reaching the socket
//! is the adapter's credential.
//! - `GET /adapter?session=<name>`: a server-sent-events stream. Its first frame is
//!   `hello {connId}`, then `deliver` frames `{eventId, sendNo, content, meta}` and heartbeat
//!   comments. `HEAD` is refused.
//! - `POST /adapter/ack {connId, eventId, sendNo}`: accepted only from the current connection,
//!   for a delivery issued to it and not yet acked (new → delivered).
//! - `POST /adapter/heartbeat {connId}`: the current connection is alive.
//!
//! One connection per session name; a new one replaces the old, which gets a `replaced` frame
//! and nothing it had queued. Only the connection named `session` gets events.
//!
//! Setup ([`setup`]: ping, `adapter: true`, then replay) and teardown (`adapter: false`) run
//! under `hub.delivery`, and each checks that its connection is still the current one, so the
//! channel state follows connections in order. Replay starts once the ping is closed (the agent
//! has the channel), or after `ping_wait` without that. Ordinary delivery uses a connection
//! only after its setup has sent the replay. A setup that fails (a write that fails, a send
//! that cannot be queued) cuts the connection, so the adapter reconnects and setup runs again.
//!
//! Sends are bounded: queue space is reserved with a deadline, then the event is checked again
//! and the send recorded, then the frame is queued. A connection whose queue stays full, whose
//! acks do not come back, or which goes silent is cut, and anything queued for it is dropped.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{RawQuery, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::stream::{BodyCtl, CancellableBody};
use super::{Hub, Passes, error_response, json_response};
use crate::auth;
use crate::channel::{self, AgentState};
use crate::error::{Error, Result};
use crate::model::Event;
use rusqlite::OptionalExtension;

/// One adapter connection.
pub(crate) struct Conn {
    /// Random; the adapter learns it from the stream's first frame and names it in acks and
    /// heartbeats.
    id: String,
    /// Orders connections; setup and teardown act only for the current generation.
    generation: u64,
    tx: mpsc::Sender<Bytes>,
    ctl: Arc<BodyCtl>,
    last_heard: Instant,
    /// Ping and replay sent: ordinary delivery may use it.
    ready: bool,
    /// Deliveries issued and not acked: (event id, send number) → when.
    issued: HashMap<(String, i64), Instant>,
    /// The event last handed to this connection, any type: whether a reply in the same thread
    /// may carry only the state ([`channel::brief_context`]). In memory only, so a new
    /// connection starts with none.
    previous: Option<channel::Previous>,
}

/// The hub's in-memory view of the channel.
#[derive(Default)]
pub(crate) struct Adapters {
    by_session: HashMap<String, Conn>,
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

const REPLACED: &[u8] = b"event: replaced\ndata: {}\n\n";

impl Hub {
    pub(crate) fn wake_delivery(&self) {
        self.wake.notify_one();
    }

    /// The generation and sender of the agent's connection, once its setup is done.
    fn agent_conn(&self) -> Option<(u64, mpsc::Sender<Bytes>)> {
        let a = self.adapters.lock().ok()?;
        a.by_session
            .get(&self.session)
            .filter(|c| c.ready && !c.ctl.is_cancelled())
            .map(|c| (c.generation, c.tx.clone()))
    }

    /// For the current connection of `name` at `generation`: the event it was handed last.
    /// `None` when that connection is no longer current.
    fn current_previous(&self, name: &str, generation: u64) -> Option<Option<channel::Previous>> {
        let a = self.adapters.lock().ok()?;
        a.by_session
            .get(name)
            .filter(|c| c.generation == generation)
            .map(|c| c.previous.clone())
    }

    fn is_current(&self, name: &str, generation: u64) -> bool {
        self.adapters.lock().is_ok_and(|a| {
            a.by_session
                .get(name)
                .is_some_and(|c| c.generation == generation)
        })
    }

    /// Cuts a connection: what it had queued is dropped. Takes `hub.delivery` for the
    /// teardown; see [`Hub::cut_locked`].
    async fn cut(self: &Arc<Self>, name: &str, generation: u64) {
        let _order = self.delivery.lock().await;
        self.cut_locked(name, generation).await;
    }

    /// [`Hub::cut`] for a caller already holding `hub.delivery`. If the connection is still
    /// the current one for its session, it is forgotten, and for the agent's session the channel
    /// shows the adapter gone.
    async fn cut_locked(self: &Arc<Self>, name: &str, generation: u64) {
        let removed = {
            let Ok(mut a) = self.adapters.lock() else {
                return;
            };
            match a.by_session.get(name) {
                Some(c) if c.generation == generation => {
                    c.ctl.cancel(None);
                    a.by_session.remove(name);
                    true
                }
                _ => false,
            }
        };
        if removed && name == self.session {
            let r = self
                .db(|s, now| s.write_at(now, |tx, now| channel::set_adapter(tx, now, false, None)))
                .await;
            if let Err(e) = r {
                eprintln!("{}", json!({ "error": format!("adapter state: {e}") }));
            }
        }
    }
}

/// The frame for send `send_no` of an event, with its content as [`channel::prepare_send`]
/// made it (read in the transaction that recorded the send).
fn deliver_frame(ev: &Event, send_no: i64, content: String, meta: Map<String, Value>) -> Bytes {
    let data = json!({ "eventId": ev.id, "sendNo": send_no, "content": content, "meta": meta });
    Bytes::from(format!("event: deliver\ndata: {data}\n\n"))
}

/// Sends events in order to one connection, holding `hub.delivery`. For each: reserve queue
/// space (bounded), check the event is still sendable and the connection still current while
/// recording the send, then queue the frame. A queue that stays full cuts the connection.
/// Returns true when every event was sent (or no longer needed sending: started or closed
/// meanwhile); false when it stopped early.
async fn send_all(
    hub: &Arc<Hub>,
    name: &str,
    generation: u64,
    tx: &mpsc::Sender<Bytes>,
    events: Vec<Event>,
) -> bool {
    let deadline = hub.adapter_heartbeat;
    for ev in events {
        let permit = match tokio::time::timeout(deadline, tx.reserve()).await {
            Ok(Ok(p)) => p,
            Ok(Err(_)) => return false,
            Err(_) => {
                eprintln!(
                    "{}",
                    json!({ "error": "adapter stalled: its queue stayed full" })
                );
                hub.cut_locked(name, generation).await;
                return false;
            }
        };
        if hub.send_fault.as_ref().is_some_and(|f| f(&ev.id)) {
            eprintln!("{}", json!({ "error": "delivery: injected write failure" }));
            return false;
        }
        // The send counts only if the connection is still current when it is recorded (checked
        // inside the transaction) and when the frame is handed over (checked under the same
        // lock as the hand-over). Replacing a connection waits for `hub.delivery`, which the
        // caller holds, so neither can change in between; if one ever did, the send is undone.
        let (ev2, hub2, name2) = (ev.clone(), hub.clone(), name.to_string());
        // The connection's previous event is read here too; only `send_all`, under
        // `hub.delivery`, changes it.
        let n = hub
            .write(move |t, now| {
                let Some(previous) = hub2.current_previous(&name2, generation) else {
                    return Ok((None, false));
                };
                // The content is read after the due deferrals are released, so the state it
                // gives is the one this transaction commits.
                let sent = channel::prepare_send(t, &hub2.dir, now, &ev2, previous.as_ref())?;
                Ok((sent.map(|p| (p, now)), true))
            })
            .await;
        match n {
            Ok(Some(((n, content, meta), at))) => {
                let handed = match hub.adapters.lock() {
                    Ok(mut a) => match a.by_session.get_mut(name) {
                        Some(c) if c.generation == generation && !c.ctl.is_cancelled() => {
                            c.issued.insert((ev.id.clone(), n), Instant::now());
                            c.previous = Some(channel::Previous {
                                thread: ev.item_id.clone(),
                                at,
                            });
                            permit.send(deliver_frame(&ev, n, content, meta));
                            true
                        }
                        _ => false,
                    },
                    Err(_) => false,
                };
                if !handed {
                    unsend(hub, ev.id.clone(), n).await;
                    return false;
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("{}", json!({ "error": format!("delivery: {e}") }));
                return false;
            }
        }
    }
    true
}

/// Undoes the recording of send `n` of an event whose frame never reached the connection.
async fn unsend(hub: &Arc<Hub>, id: String, n: i64) {
    let r = hub
        .write(move |t, now| {
            if n == channel::REPEAT_SEND {
                channel::unsend_repeat(t, now, &id)?;
            } else {
                channel::unsend(t, &id, n)?;
            }
            Ok(((), true))
        })
        .await;
    if let Err(e) = r {
        eprintln!("{}", json!({ "error": format!("delivery: {e}") }));
    }
}

/// The `(eventId, sendNo)` of a `deliver` frame.
fn delivered_in(frame: &[u8]) -> Option<(String, i64)> {
    let text = std::str::from_utf8(frame).ok()?;
    let data = text.strip_prefix("event: deliver\ndata: ")?.trim_end();
    let v: Value = serde_json::from_str(data).ok()?;
    Some((
        v.get("eventId")?.as_str()?.to_string(),
        v.get("sendNo")?.as_i64()?,
    ))
}

/// The delivery loop: woken by new events and connects, and on a short tick for the quiet
/// period and the re-send interval.
pub(crate) async fn delivery_loop(hub: Arc<Hub>) {
    let t = hub.timing;
    let quarter: time::Duration = t.quiet.min(t.resend) / 4;
    let tick = hub.delivery_tick.unwrap_or_else(|| {
        quarter
            .clamp(time::Duration::milliseconds(50), time::Duration::seconds(1))
            .unsigned_abs()
    });
    loop {
        tokio::select! {
            _ = hub.wake.notified() => {}
            _ = tokio::time::sleep(tick) => {}
        }
        delivery_round(&hub, t).await;
        Passes::done(&hub.passes.delivery);
    }
}

/// One round of [`delivery_loop`]: sends what is due to the agent's adapter, if one is
/// connected.
async fn delivery_round(hub: &Arc<Hub>, t: channel::Timing) {
    let _order = hub.delivery.lock().await;
    let Some((generation, tx)) = hub.agent_conn() else {
        return;
    };
    // Only an explicit idle allows re-sends; waiting (a dialog, a question) does not.
    let Ok(reading) = hub.agent.lock().map(|a| *a) else {
        return;
    };
    let idle = reading.state == AgentState::Idle;
    let due = hub
        .db(move |s, now| {
            s.read(|c| {
                let mut events = channel::due(c, now, t, idle)?;
                events.extend(channel::due_repeats(c, now, t, reading)?);
                Ok(events)
            })
        })
        .await;
    match due {
        Ok(events) if !events.is_empty() => {
            // What could not be sent stays due, and goes on the next round.
            let name = hub.session.clone();
            send_all(hub, &name, generation, &tx, events).await;
        }
        Ok(_) => {}
        Err(e) => eprintln!("{}", json!({ "error": format!("delivery: {e}") })),
    }
}

fn refuse(status: StatusCode, why: &str) -> Response {
    json_response(status, &json!({ "error": why }))
}

fn parse(body: &[u8]) -> Result<Value> {
    serde_json::from_slice(body).map_err(|_| Error::rejected("body is not valid JSON", "(body)"))
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// `GET /adapter?session=<name>`.
pub(crate) async fn connect(
    State(hub): State<Arc<Hub>>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    if req.method() == Method::HEAD {
        return refuse(StatusCode::METHOD_NOT_ALLOWED, "HEAD is not allowed here");
    }
    drop(req);
    let query = query.unwrap_or_default();
    let name = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("session="))
        .unwrap_or("")
        .to_string();
    if !channel::is_session_name(&name) {
        return refuse(StatusCode::BAD_REQUEST, "session must be a session name");
    }
    Passes::done(&hub.passes.adapter_opens);

    let conn_id = auth::random_hex(auth::NONCE_BYTES);
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    let ctl = Arc::new(BodyCtl::default());
    let first = json!({ "connId": conn_id });
    let _ = tx.try_send(Bytes::from(format!("event: hello\ndata: {first}\n\n")));
    {
        // Not while a send is between being recorded and being handed to the old connection.
        let _order = hub.delivery.lock().await;
        let Ok(mut a) = hub.adapters.lock() else {
            return error_response(Error::other("adapter state poisoned"));
        };
        // A second connection for the same session replaces the first: the old one gets
        // `replaced` (it then stops reconnecting) and nothing it had queued.
        let old = a.by_session.insert(
            name.clone(),
            Conn {
                id: conn_id,
                generation,
                tx: tx.clone(),
                ctl: ctl.clone(),
                last_heard: Instant::now(),
                ready: name != hub.session,
                issued: HashMap::new(),
                previous: None,
            },
        );
        if let Some(old) = old {
            old.ctl.cancel(Some(Bytes::from_static(REPLACED)));
        }
    }

    // The ping first, then everything not started or closed, before anything else is sent.
    if name == hub.session {
        tokio::spawn(setup(hub.clone(), name.clone(), generation, tx.clone()));
    }
    tokio::spawn(watch(hub.clone(), name.clone(), generation, tx.downgrade()));

    let (hub4, name4, hub5) = (hub.clone(), name, hub.clone());
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::new(
            CancellableBody::new(rx, ctl)
                .on_drop(move || {
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        rt.spawn(async move { hub4.cut(&name4, generation).await });
                    }
                })
                // A delivery dropped from the queue (replaced, cut) never reached the adapter:
                // it does not count as a send.
                .on_discard(move |frames| {
                    let sends: Vec<(String, i64)> =
                        frames.iter().filter_map(|f| delivered_in(f)).collect();
                    if sends.is_empty() {
                        return;
                    }
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        rt.spawn(async move {
                            for (id, n) in sends {
                                unsend(&hub5, id, n).await;
                            }
                        });
                    }
                }),
        ),
    )
        .into_response()
}

/// Sets up the agent's new connection:
/// 1. under `hub.delivery`: a new ping (earlier open pings close as superseded), `adapter:
///    true`, and the ping sent;
/// 2. waits until the ping is closed, or [`super::Config::ping_wait`] has passed, or the
///    connection is no longer the current one (then it stops);
/// 3. under `hub.delivery` again: every event not started or closed, oldest first, then the
///    connection is ready for ordinary delivery.
///
/// If a step fails, the connection is cut: the adapter reconnects and setup starts over, so a
/// failed write never leaves a connection that looks ready while the ping or a stuck event
/// waits.
async fn setup(hub: Arc<Hub>, name: String, generation: u64, tx: mpsc::Sender<Bytes>) {
    setup_steps(&hub, name, generation, tx).await;
    Passes::done(&hub.passes.setups);
}

/// The steps of [`setup`].
async fn setup_steps(hub: &Arc<Hub>, name: String, generation: u64, tx: mpsc::Sender<Bytes>) {
    let fail = |what: String| eprintln!("{}", json!({ "error": format!("adapter setup: {what}") }));
    let ping = {
        let _order = hub.delivery.lock().await;
        if !hub.is_current(&name, generation) {
            return;
        }
        let r = hub
            .write(|t, now| {
                let ping = channel::new_ping(t, now)?;
                channel::set_adapter(t, now, true, Some(&ping.id))?;
                Ok((ping, true))
            })
            .await;
        let ping = match r {
            Ok(p) => p,
            Err(e) => {
                fail(format!("ping: {e}"));
                hub.cut_locked(&name, generation).await;
                return;
            }
        };
        if !send_all(hub, &name, generation, &tx, vec![ping.clone()]).await {
            fail("the ping was not sent".into());
            hub.cut_locked(&name, generation).await;
            return;
        }
        ping.id
    };

    let deadline = Instant::now() + hub.ping_wait;
    let mut commits = hub.commits.subscribe();
    loop {
        if !hub.is_current(&name, generation) {
            return;
        }
        let id = ping.clone();
        let closed = hub
            .db(move |s, _| {
                Ok(s.conn()
                    .query_row(
                        "SELECT 1 FROM events WHERE id = ?1 AND status = 'closed'",
                        [&id],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some())
            })
            .await;
        match closed {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => fail(format!("ping check: {e}")),
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        tokio::select! {
            _ = commits.changed() => {}
            _ = tokio::time::sleep(left.min(Duration::from_millis(250))) => {}
        }
    }

    let _order = hub.delivery.lock().await;
    if !hub.is_current(&name, generation) {
        return;
    }
    let sent = match hub.db(|s, _| s.read(channel::replay)).await {
        Ok(list) => send_all(hub, &name, generation, &tx, list).await,
        Err(e) => {
            fail(format!("replay: {e}"));
            false
        }
    };
    if !sent {
        fail("replay did not finish; cutting the connection so it starts over".into());
        hub.cut_locked(&name, generation).await;
        return;
    }
    if let Ok(mut a) = hub.adapters.lock()
        && let Some(c) = a.by_session.get_mut(&name)
        && c.generation == generation
    {
        c.ready = true;
    }
    drop(_order);
    hub.wake_delivery();
}

/// Watches one connection: heartbeats out, and cuts it when the adapter goes silent, an ack
/// is overdue, or its queue stays full.
async fn watch(hub: Arc<Hub>, name: String, generation: u64, weak: mpsc::WeakSender<Bytes>) {
    let every = hub.adapter_heartbeat;
    let limit = every * 3;
    loop {
        tokio::time::sleep(every).await;
        let Some(tx) = weak.upgrade() else {
            break;
        };
        let check = hub.adapters.lock().ok().and_then(|a| {
            a.by_session
                .get(&name)
                .filter(|c| c.generation == generation && !c.ctl.is_cancelled())
                .map(|c| {
                    let overdue = c.issued.values().any(|at| at.elapsed() > limit);
                    c.last_heard.elapsed() > limit || overdue
                })
        });
        if check != Some(false) {
            break;
        }
        // A queue that is still full a whole interval later means nobody reads it.
        if tx.try_send(Bytes::from_static(b": heartbeat\n\n")).is_err() {
            break;
        }
        Passes::done(&hub.passes.adapter_watch);
    }
    hub.cut(&name, generation).await;
}

/// The current connection with this id: `(session name, generation)`.
fn conn_by_id(hub: &Hub, id: &str) -> Option<(String, u64)> {
    if !auth::is_nonce(id) {
        return None;
    }
    let a = hub.adapters.lock().ok()?;
    a.by_session
        .iter()
        .find(|(_, c)| c.id == id && !c.ctl.is_cancelled())
        .map(|(n, c)| (n.clone(), c.generation))
}

/// `POST /adapter/ack {connId, eventId, sendNo}`.
pub(crate) async fn ack(State(hub): State<Arc<Hub>>, body: Bytes) -> Response {
    let v = match parse(&body) {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    let Some((name, generation)) = conn_by_id(&hub, text(&v, "connId")) else {
        return refuse(StatusCode::CONFLICT, "not the current connection");
    };
    let id = text(&v, "eventId").to_string();
    let Some(send_no) = v.get("sendNo").and_then(Value::as_i64) else {
        return error_response(Error::rejected("sendNo is required", "sendNo"));
    };
    {
        let Ok(mut a) = hub.adapters.lock() else {
            return error_response(Error::other("adapter state poisoned"));
        };
        let Some(c) = a
            .by_session
            .get_mut(&name)
            .filter(|c| c.generation == generation)
        else {
            return refuse(StatusCode::CONFLICT, "not the current connection");
        };
        if c.issued.remove(&(id.clone(), send_no)).is_none() {
            return refuse(StatusCode::CONFLICT, "no such delivery on this connection");
        }
        c.last_heard = Instant::now();
    }
    match hub
        .write(move |tx, _| Ok((channel::ack(tx, &id)?, true)))
        .await
    {
        Ok(changed) => json_response(StatusCode::OK, &json!({ "ok": true, "delivered": changed })),
        Err(e) => error_response(e),
    }
}

/// `POST /adapter/heartbeat {connId}`.
pub(crate) async fn heartbeat(State(hub): State<Arc<Hub>>, body: Bytes) -> Response {
    let v = parse(&body).unwrap_or(Value::Null);
    let Some((name, generation)) = conn_by_id(&hub, text(&v, "connId")) else {
        return refuse(StatusCode::CONFLICT, "not the current connection");
    };
    if let Ok(mut a) = hub.adapters.lock()
        && let Some(c) = a.by_session.get_mut(&name)
        && c.generation == generation
    {
        c.last_heard = Instant::now();
    }
    json_response(StatusCode::OK, &json!({ "ok": true }))
}

/// Runs the agent status command every `every` and records the agent's state. A missing or
/// failing command, or output that is not the expected JSON, is "down" and not known.
pub(crate) async fn status_loop(hub: Arc<Hub>, cmd: String, every: Duration) {
    loop {
        let began = hub.now();
        let (state, known) = match run_status(&cmd).await {
            Some(text) => match channel::parse_agents(&text, &hub.session) {
                Some(s) => (s, true),
                None => (AgentState::Down, false),
            },
            None => (AgentState::Down, false),
        };
        let was_idle = hub
            .agent
            .lock()
            .map(|mut a| {
                std::mem::replace(&mut *a, channel::Reading { state, began }).state
                    == AgentState::Idle
            })
            .unwrap_or(false);
        let r = hub
            .db(move |s, now| {
                let changed = s.read(|c| {
                    let cur = channel::agent_view(c)?;
                    Ok(
                        cur.as_ref().and_then(|v| v.get("state")) != Some(&json!(state))
                            || cur.as_ref().and_then(|v| v.get("known")) != Some(&json!(known)),
                    )
                })?;
                if changed {
                    s.write_at(now, |tx, now| channel::set_agent(tx, now, state, known))?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = r {
            eprintln!("{}", json!({ "error": format!("status: {e}") }));
        }
        if state == AgentState::Idle && !was_idle {
            hub.wake_delivery();
        }
        Passes::done(&hub.passes.status);
        tokio::time::sleep(every).await;
    }
}

async fn run_status(cmd: &str) -> Option<String> {
    let child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(10), child)
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}
