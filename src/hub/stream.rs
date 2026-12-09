//! `POST /stream`: server-sent events, read by the page with a streaming `fetch` so the token
//! travels in a header. It is a POST so that browsers always send `Origin`, which the guard
//! requires to be the hub's own.
//!
//! The poller reads `PRAGMA data_version` on its own connection every `poll_interval`. When it
//! moves (any other connection committed: `mc`, or the hub's own handlers), or every
//! `refresh_interval`, it rebuilds the `/state` body and publishes it if it differs from the
//! last one. Each open stream sends `event: state` with the full body on connect and on every
//! change, and a comment line every `heartbeat_interval`. Every commit the poller sees also
//! bumps `hub.commits`; each stream then re-checks its session, so a revoke ends the stream
//! within a poll interval, and anything still queued for it is dropped, not sent.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use http_body::Frame;
use serde_json::json;
use tokio::sync::mpsc;

use super::{Caller, Config, Hub, view_json, with_seq};
use crate::error::Result;
use crate::store::Store;

/// `start_version` is the poll store's `data_version`, read before the hub serves anything, so
/// that the first commit after startup (a revoke, say) is seen as a change.
pub(super) async fn poll_loop(hub: Arc<Hub>, store: Store, start_version: i64, cfg: Config) {
    let mut last_version = Some(start_version);
    // The docs folder is not in the store: its count and newest time are read on every poll,
    // and a change rebuilds the view as a commit does.
    let mut last_docs = crate::docs::summary(&cfg.dir, hub.now());
    let mut store = Some(store);
    let mut last_refresh = Instant::now();
    // The last body read, without its seq: a body that reads the same is not sent again.
    let mut last_body: Option<String> = None;
    // The seq of the last frame sent.
    let mut last_seq = 0u64;
    loop {
        tokio::time::sleep(cfg.poll_interval).await;
        // A move answered since the last frame: send the view again, newer than the answer.
        let behind = hub.answered() > last_seq;
        let force = behind || last_refresh.elapsed() >= cfg.refresh_interval;
        let s = store.take().expect("poll store present");
        let now = hub.now();
        let degraded = hub.degraded();
        let has_phone = hub.phone.is_some();
        let prev_docs = last_docs.clone();
        let h = hub.clone();
        let joined = tokio::task::spawn_blocking(move || {
            let r = poll_once(
                &s,
                last_version,
                &prev_docs,
                force,
                now,
                degraded.as_deref(),
                has_phone,
                &|| h.next_seq(),
            );
            (s, r)
        })
        .await;
        let Ok((s, r)) = joined else {
            eprintln!("{}", json!({ "error": "stream poller task failed" }));
            return;
        };
        store = Some(s);
        match r {
            Ok((version, docs, body)) => {
                last_docs = docs;
                if last_version.is_some_and(|v| v != version) {
                    // Some connection committed: sessions may have been revoked.
                    hub.commits.send_modify(|n| *n += 1);
                }
                last_version = Some(version);
                if let Some((body, seq)) = body {
                    last_refresh = Instant::now();
                    if behind || last_body.as_deref() != Some(body.as_str()) {
                        last_seq = seq;
                        let sent = with_seq(&body, seq);
                        last_body = Some(body);
                        hub.state.send_modify(|cur| *cur = sent.into());
                    }
                }
            }
            Err(e) => {
                eprintln!("{}", json!({ "error": format!("stream poller: {e}") }));
                // A view that cannot be built may mean a damaged store.
                hub.check_integrity().await;
            }
        }
        super::Passes::done(&hub.passes.poll);
    }
}

/// What a poll read: the data version, the docs summary, and the view with its seq when it was
/// rebuilt.
type Polled = (i64, crate::docs::Summary, Option<(String, u64)>);

/// Reads the data version and the docs summary; rebuilds the view when either moved or when
/// `force`, with the seq taken (`next_seq`) just before the read.
#[allow(clippy::too_many_arguments)]
fn poll_once(
    store: &Store,
    last: Option<i64>,
    last_docs: &crate::docs::Summary,
    force: bool,
    now: crate::clock::Timestamp,
    degraded: Option<&str>,
    phone: bool,
    next_seq: &dyn Fn() -> u64,
) -> Result<Polled> {
    let version: i64 = store
        .conn()
        .query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let docs = crate::docs::summary(store.dir(), now);
    if !force && last == Some(version) && docs == *last_docs {
        return Ok((version, docs, None));
    }
    let seq = next_seq();
    let body = store.read(|c| view_json(c, now, degraded, phone, docs.clone()))?;
    Ok((version, docs, Some((body, seq))))
}

fn state_frame(body: &str) -> Bytes {
    Bytes::from(format!("event: state\ndata: {body}\n\n"))
}

pub(super) async fn stream(
    State(hub): State<Arc<Hub>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    // Subscribed before the session checks, so no commit (a revoke) falls between a check and
    // the subscription.
    let mut changes = hub.state.subscribe();
    let mut commits = hub.commits.subscribe();
    // The body has been read by now; a revoke that landed while it arrived wins, before the
    // first snapshot.
    let c0 = caller.clone();
    if !matches!(hub.db(move |s, _| s.read(|c| c0.live(c))).await, Ok(true)) {
        return super::revoked();
    }
    let (tx, rx) = mpsc::channel::<Bytes>(8);
    let ctl = Arc::new(BodyCtl::default());
    let heartbeat = hub.heartbeat;
    let ctl2 = ctl.clone();
    tokio::spawn(async move {
        let live = |hub: Arc<Hub>, caller: Caller| async move {
            matches!(
                hub.db(move |s, _| s.read(|c| caller.live(c))).await,
                Ok(true)
            )
        };
        // The first snapshot is taken first, then the session checked again, and only then is
        // it sent: the poller marks a commit only on its next poll, so a revoke committed since
        // the check above may not show in `commits` yet, and a view published after a revoke
        // is never the one sent. Any revoke after this check is a commit the loop below sees.
        let first = changes.borrow_and_update().clone();
        if !live(hub.clone(), caller.clone()).await {
            return;
        }
        // Frames are queued without waiting: a reader that lets the queue fill is cut, so the
        // loop never stops checking the session.
        if tx.try_send(state_frame(&first)).is_err() {
            return;
        }
        loop {
            let frame = tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let body = changes.borrow_and_update().clone();
                    Some(state_frame(&body))
                }
                changed = commits.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    None
                }
                _ = tokio::time::sleep(heartbeat) => Some(Bytes::from_static(b": heartbeat\n\n")),
            };
            if !live(hub.clone(), caller.clone()).await {
                break;
            }
            if let Some(frame) = frame {
                match tx.try_send(frame) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => break,
                    Err(mpsc::error::TrySendError::Closed(_)) => return,
                }
            }
        }
        // Revoked, not read, or the hub is stopping: end now, without what is still queued.
        ctl2.cancel(None);
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::new(CancellableBody::new(rx, ctl)),
    )
        .into_response()
}

/// Ends a [`CancellableBody`] from outside: queued frames are dropped, and `last`, if any, is
/// the final frame sent.
#[derive(Default)]
pub(super) struct BodyCtl(Mutex<CtlInner>);

#[derive(Default)]
struct CtlInner {
    cancelled: bool,
    last: Option<Bytes>,
    waker: Option<Waker>,
}

impl BodyCtl {
    pub(super) fn cancel(&self, last: Option<Bytes>) {
        let waker = {
            let Ok(mut c) = self.0.lock() else { return };
            if c.cancelled {
                return;
            }
            c.cancelled = true;
            c.last = last;
            c.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.0.lock().map(|c| c.cancelled).unwrap_or(true)
    }
}

/// A response body fed from a channel. It ends when the sender is dropped, or at once when
/// its [`BodyCtl`] is cancelled. `on_drop` runs when hyper drops it (the connection closed).
/// `on_discard` gets the frames that were queued but never handed to the connection, once,
/// when the body is cancelled or dropped.
pub(super) struct CancellableBody {
    rx: mpsc::Receiver<Bytes>,
    ctl: Arc<BodyCtl>,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
    on_discard: Option<Box<dyn FnOnce(Vec<Bytes>) + Send>>,
}

impl CancellableBody {
    pub(super) fn new(rx: mpsc::Receiver<Bytes>, ctl: Arc<BodyCtl>) -> Self {
        CancellableBody {
            rx,
            ctl,
            on_drop: None,
            on_discard: None,
        }
    }

    pub(super) fn on_drop(mut self, f: impl FnOnce() + Send + 'static) -> Self {
        self.on_drop = Some(Box::new(f));
        self
    }

    pub(super) fn on_discard(mut self, f: impl FnOnce(Vec<Bytes>) + Send + 'static) -> Self {
        self.on_discard = Some(Box::new(f));
        self
    }

    /// Closes the queue and hands what is left in it to `on_discard`.
    fn discard_rest(&mut self) {
        self.rx.close();
        let mut left = Vec::new();
        while let Ok(b) = self.rx.try_recv() {
            left.push(b);
        }
        if !left.is_empty()
            && let Some(f) = self.on_discard.take()
        {
            f(left);
        }
    }
}

impl http_body::Body for CancellableBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
        let ctl = self.ctl.clone();
        {
            let Ok(mut c) = ctl.0.lock() else {
                return Poll::Ready(None);
            };
            if c.cancelled {
                let last = c.last.take();
                drop(c);
                self.discard_rest();
                return Poll::Ready(last.map(|b| Ok(Frame::data(b))));
            }
            c.waker = Some(cx.waker().clone());
        }
        self.rx.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

impl Drop for CancellableBody {
    fn drop(&mut self) {
        self.discard_rest();
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn a_cancelled_body_hands_back_what_it_never_sent() {
        let (tx, rx) = mpsc::channel::<Bytes>(8);
        let ctl = Arc::new(BodyCtl::default());
        let got = Arc::new(Mutex::new(Vec::<Bytes>::new()));
        let got2 = got.clone();
        let mut body = CancellableBody::new(rx, ctl.clone())
            .on_discard(move |left| got2.lock().unwrap().extend(left));
        tx.try_send(Bytes::from_static(b"one")).unwrap();
        let f = body.frame().await.unwrap().unwrap();
        assert_eq!(f.into_data().unwrap(), Bytes::from_static(b"one"));
        tx.try_send(Bytes::from_static(b"two")).unwrap();
        tx.try_send(Bytes::from_static(b"three")).unwrap();
        ctl.cancel(Some(Bytes::from_static(b"last")));
        let f = body.frame().await.unwrap().unwrap();
        assert_eq!(f.into_data().unwrap(), Bytes::from_static(b"last"));
        assert!(body.frame().await.is_none());
        assert_eq!(
            *got.lock().unwrap(),
            vec![Bytes::from_static(b"two"), Bytes::from_static(b"three")]
        );
        // Nothing more can be queued, and nothing is reported twice.
        assert!(tx.try_send(Bytes::from_static(b"four")).is_err());
        drop(body);
        assert_eq!(got.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_frame_that_lands_after_the_cancel_is_still_handed_back() {
        let (tx, rx) = mpsc::channel::<Bytes>(8);
        let ctl = Arc::new(BodyCtl::default());
        let got = Arc::new(Mutex::new(Vec::<Bytes>::new()));
        let got2 = got.clone();
        let mut body = CancellableBody::new(rx, ctl.clone())
            .on_discard(move |left| got2.lock().unwrap().extend(left));
        // Room reserved before the cancel, used after it (a send already in progress).
        let permit = tx.reserve().await.unwrap();
        ctl.cancel(None);
        assert!(body.frame().await.is_none());
        permit.send(Bytes::from_static(b"late"));
        drop(body);
        assert_eq!(*got.lock().unwrap(), vec![Bytes::from_static(b"late")]);
    }

    #[tokio::test]
    async fn a_dropped_body_hands_back_its_queue() {
        let (tx, rx) = mpsc::channel::<Bytes>(8);
        let got = Arc::new(Mutex::new(Vec::<Bytes>::new()));
        let got2 = got.clone();
        let body = CancellableBody::new(rx, Arc::new(BodyCtl::default()))
            .on_discard(move |left| got2.lock().unwrap().extend(left));
        tx.try_send(Bytes::from_static(b"queued")).unwrap();
        drop(body);
        assert_eq!(*got.lock().unwrap(), vec![Bytes::from_static(b"queued")]);
    }
}
