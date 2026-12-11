//! Mission Control's Mac window (slice 4, a trial). It shows the hub's own page in a Tauri
//! window and forwards every request the page makes to the hub's Unix socket
//! (`hub.sock` in the store's folder, from `mc`'s settings file: [`settings`]):
//!
//! - the page and its plain requests through the `mc://` scheme ([`forward`]);
//! - the live stream, which the scheme cannot carry (its responses are buffered), through an
//!   IPC channel ([`stream_open`]): each piece of `POST /stream` is pushed to the page as it
//!   arrives.
//!
//! The socket's peer check is the credential: no token, no pairing. The hub runs on its own
//! (launchd); this app never starts or stops it. When it is down, the window shows "Hub down"
//! and tries again every 2 s.
//!
//! The menu bar and the Dock show the urgent count, read from `/state` every 2 s, with the
//! window open or closed. Closing the window hides it; Quit (in the menu bar menu) ends the app.
//! The global shortcut ([`shortcut::SHOW`], ⌃⌥M) brings the window forward from anywhere.
//! The menu bar is Tauri's default, with Edit's Undo and Redo the page's own ([`menu`]).
//!
//! The sound for a message from the agent: the page decides when and calls
//! [`sound::play_sound`]; "Sound for messages" in the menu-bar menu turns it off ([`sound`]).
//!
//! Voice (slice 15): the page reads a message aloud through [`speech::speak`] (the Mac's `say`,
//! the text on stdin) and stops it with [`speech::stop_speaking`] ([`speech`]).
//!
//! Notifications: the page applies its alert rule and, in the window, calls [`notify`] rather
//! than a browser notification. A click on one shows the window with that item's card open
//! ([`open_item`]).

// A release without Tauri's production mode would post its notifications as Terminal.
#[cfg(all(not(debug_assertions), not(feature = "custom-protocol")))]
compile_error!("release builds need the custom-protocol feature (on by default; see Cargo.toml)");

mod alerts;
mod http;
mod menu;
mod paths;
#[cfg(debug_assertions)]
mod probe;
mod route;
mod settings;
mod shortcut;
mod sound;
mod speech;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::image::Image;
use tauri::ipc::Channel;
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;

const PAGE: &str = "mc://localhost/";

/// The hub's socket, in the store's folder from the settings (`MC_STATE_DIR` over the file's
/// `state_dir`, as in `mc`).
fn socket() -> PathBuf {
    settings::get().0.state_dir.join("hub.sock")
}

/// The app's name, from the settings: the window's title, the menu and the pages below.
fn app_name() -> &'static str {
    &settings::get().0.app_name
}

/// One of the pages below, with the app's name in it.
fn named(page: &str) -> String {
    page.replace("Mission Control", &escape_html(app_name()))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// What the window shows when the settings file has a mistake in a field the window uses: the
/// mistake, and what to run. It does not reach the hub (whose place may be the mistake); `mc`
/// refuses the same file, so the hub is not running either.
fn settings_wrong(why: &str) -> String {
    format!(
        "<!doctype html><html lang=en><meta charset=utf-8><title>Mission Control</title>\
<body><h1>Settings file has a mistake</h1><p>{}</p><p>Run <code>mc config</code> to see it, \
fix the file, then quit and start this app again.</p></body></html>",
        escape_html(why)
    )
}

/// What the window shows while the hub cannot be reached: plain words, and a reload every 2 s
/// (which loads the page itself once the hub answers again).
const HUB_DOWN: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<meta http-equiv=refresh content=2><title>Mission Control</title>\
<body><h1>Hub down</h1><p>The Mission Control hub is not answering. Trying again every 2 \
seconds.</p></body></html>";

/// What the window shows when the socket's server is not this user: nothing was sent to it.
const HUB_NOT_VERIFIED: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<meta http-equiv=refresh content=2><title>Mission Control</title>\
<body><h1>Hub not verified</h1><p>The socket at the hub's place is not served by your user, \
so nothing was sent to it. Trying again every 2 seconds.</p></body></html>";

/// What the window shows when an answer from the hub was over [`http::MAX_BODY`] (32 MiB): it
/// would never get smaller by asking again at once. It tries again every 30 s.
const TOO_LARGE: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<meta http-equiv=refresh content=30><title>Mission Control</title>\
<body><h1>Too much data</h1><p>The hub sent more than the window takes at once (32 MiB), so \
the page cannot show it. This is a fault in the hub's answer, not a network problem. Trying \
again every 30 seconds.</p></body></html>";

/// Set when an answer was too large: the next load of the page shows [`TOO_LARGE`] instead
/// (once), rather than loading the page into the same failure again and again.
static TOO_LARGE_SEEN: AtomicBool = AtomicBool::new(false);

/// An answer was over the limit: the window goes to the [`TOO_LARGE`] view.
fn too_large(app: &AppHandle) {
    log("an answer from the hub was too large");
    TOO_LARGE_SEEN.store(true, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.navigate(PAGE.parse().unwrap());
    }
}

fn html_page(page: &str) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(200)
        .header("content-type", "text/html; charset=utf-8")
        .header("content-security-policy", "default-src 'none'")
        .header("cache-control", "no-store")
        .body(page.as_bytes().to_vec())
        .unwrap()
}

/// How long one page request may take.
const DEADLINE: Duration = Duration::from_secs(15);

fn log(msg: &str) {
    eprintln!("mc-window: {msg}");
}

// ---------------------------------------------------------------------------------------------
// The scheme

/// One page request, forwarded to the hub as it came (method, path and query, body, its
/// Content-Type), and the hub's answer returned as it is. Only the requests the page makes are
/// forwarded ([`route::allowed`]); anything else gets 403 and never reaches the socket.
async fn forward(
    app: &AppHandle,
    req: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let method = req.method().as_str().to_string();
    if !route::allowed(&method, req.uri().host(), &path) {
        let shown: String = path.chars().take(80).collect();
        log(&format!("refused {method} {shown:?}: not a page request"));
        return error_response(403, "not a page request");
    }
    let ctype = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if let Some(why) = &settings::get().1 {
        return if method == "GET" && path == "/" {
            html_page(&named(&settings_wrong(why)))
        } else {
            error_response(502, "settings file has a mistake")
        };
    }
    if method == "GET" && path == "/" && TOO_LARGE_SEEN.swap(false, Ordering::SeqCst) {
        return html_page(&named(TOO_LARGE));
    }
    let sock = socket();
    let sent = http::request(&sock, &method, &path, ctype.as_deref(), req.body());
    let r = match tokio::time::timeout(DEADLINE, sent).await {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "no answer in time",
        )),
    };
    match r {
        Ok(r) => {
            let mut b = tauri::http::Response::builder().status(r.status);
            for (k, v) in &r.headers {
                let k = k.to_ascii_lowercase();
                if !matches!(
                    k.as_str(),
                    "transfer-encoding" | "connection" | "content-length" | "keep-alive"
                ) {
                    b = b.header(k, v);
                }
            }
            b.body(r.body)
                .unwrap_or_else(|_| error_response(502, "bad answer"))
        }
        Err(e) => {
            let unverified = http::is_not_verified(&e);
            log(&format!("{method} {path}: {e}"));
            if http::is_too_large(&e) {
                too_large(app);
                return error_response(502, "answer too large");
            }
            if method == "GET" && path == "/" {
                html_page(&named(if unverified {
                    HUB_NOT_VERIFIED
                } else {
                    HUB_DOWN
                }))
            } else if unverified {
                error_response(502, "hub not verified")
            } else {
                error_response(502, "hub down")
            }
        }
    }
}

fn error_response(status: u16, why: &str) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(serde_json::json!({ "error": why }).to_string().into_bytes())
        .unwrap()
}

// ---------------------------------------------------------------------------------------------
// The live stream, over IPC

/// The open streams, each tied to the document that opened it: a page load (a reload, the
/// hub-down view, a navigation) ends them all, and a stream asked for by a document that has
/// since gone is closed at once.
#[derive(Default)]
struct Streams {
    next: AtomicU32,
    /// Counts page loads: the document a stream belongs to.
    document: AtomicU64,
    open: Arc<Mutex<HashMap<u32, tauri::async_runtime::JoinHandle<()>>>>,
}

impl Streams {
    /// A new document started loading: every stream of the old one ends.
    fn new_document(&self) {
        self.document.fetch_add(1, Ordering::SeqCst);
        for (_, t) in self.open.lock().unwrap().drain() {
            t.abort();
        }
    }

    #[cfg(debug_assertions)]
    fn count(&self) -> usize {
        self.open.lock().unwrap().len()
    }
}

#[derive(Serialize)]
struct Opened {
    id: u32,
    status: u16,
}

/// How long the hub may take to answer `POST /stream` with its head.
const STREAM_HEAD_DEADLINE: Duration = Duration::from_secs(15);

/// Opens `POST /stream` on the socket and pushes its text to `on_frame`, whole SSE frames at a
/// time, until it ends; dropping the channel then tells the page. If the hub cannot be
/// reached, the window goes to the "Hub down" view, which reloads until the hub is back.
///
/// The stream's task is registered (cancellable, tied to its document) before anything waits
/// on the hub: a page load while the hub is slow to answer ends it, and its head must come
/// within [`STREAM_HEAD_DEADLINE`].
#[tauri::command]
async fn stream_open(
    window: tauri::WebviewWindow,
    streams: tauri::State<'_, Streams>,
    on_frame: Channel<String>,
) -> Result<Opened, String> {
    if window.label() != "main" {
        return Err("not the window".into());
    }
    let document = streams.document.load(Ordering::SeqCst);
    let id = streams.next.fetch_add(1, Ordering::Relaxed);
    let (go, ready) = tokio::sync::oneshot::channel::<()>();
    let (head_tx, head) = tokio::sync::oneshot::channel::<std::io::Result<u16>>();
    let open = streams.open.clone();
    let app = window.app_handle().clone();
    let task = tauri::async_runtime::spawn(async move {
        // Registered first (below), so that it is never in the map after it has ended.
        if ready.await.is_err() {
            return;
        }
        let opened = tokio::time::timeout(
            STREAM_HEAD_DEADLINE,
            http::open_stream(&socket(), "/stream"),
        )
        .await
        .unwrap_or_else(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "no stream head in time",
            ))
        });
        let mut body = match opened {
            Ok((status, body)) => {
                if head_tx.send(Ok(status)).is_err() {
                    // The asker has gone: `body` is dropped, closing the connection.
                    open.lock().unwrap().remove(&id);
                    return;
                }
                body
            }
            Err(e) => {
                let _ = head_tx.send(Err(e));
                open.lock().unwrap().remove(&id);
                return;
            }
        };
        loop {
            match body.next_frames().await {
                Ok(Some(text)) => {
                    if on_frame.send(text).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    log(&format!("stream: {e}"));
                    if http::is_too_large(&e) {
                        too_large(&app);
                    }
                    break;
                }
            }
        }
        // `on_frame` is dropped here: the page's stream ends.
        open.lock().unwrap().remove(&id);
    });
    {
        let mut map = streams.open.lock().unwrap();
        // The document that asked has already gone.
        if streams.document.load(Ordering::SeqCst) != document {
            task.abort();
            return Err("the page has gone".into());
        }
        map.insert(id, task);
    }
    let _ = go.send(());
    match head.await {
        Ok(Ok(status)) => Ok(Opened { id, status }),
        Ok(Err(e)) => {
            log(&format!("stream: {e}"));
            // Only the document that asked is sent to the hub-down view: a newer one is left be.
            if streams.document.load(Ordering::SeqCst) == document {
                if http::is_too_large(&e) {
                    too_large(window.app_handle());
                } else {
                    let _ = window.navigate(PAGE.parse().unwrap());
                }
            }
            Err(if http::is_not_verified(&e) {
                "hub not verified".into()
            } else {
                "hub down".into()
            })
        }
        // Ended by a page load (or stream_close) before the head came.
        Err(_) => Err("the page has gone".into()),
    }
}

#[tauri::command]
fn stream_close(streams: tauri::State<'_, Streams>, id: u32) {
    if let Some(t) = streams.open.lock().unwrap().remove(&id) {
        t.abort();
    }
}

/// Probe mode: how many streams are open.
#[cfg(debug_assertions)]
#[tauri::command]
fn probe_streams(streams: tauri::State<'_, Streams>) -> usize {
    streams.count()
}

// ---------------------------------------------------------------------------------------------
// Links: an item's https and codex links open in the default browser (or the app for codex:).

/// `open -u <url>`: the URL always goes to the app that claims its scheme, never read as a
/// file path.
fn open_command(url: &str) -> std::process::Command {
    let mut c = std::process::Command::new("/usr/bin/open");
    c.arg("-u").arg(url);
    c
}

/// Opens a link outside the window, if it is one the page may show: an item's labelled link
/// by the allowlist ([`route::link_allowed`]), a link in a message (`message`) by the message
/// rule ([`route::message_link_allowed`]).
#[tauri::command]
fn open_link(url: String, message: Option<bool>) -> Result<(), String> {
    let ok = if message == Some(true) {
        route::message_link_allowed(&url)
    } else {
        route::link_allowed(&url)
    };
    if !ok {
        return Err("not an allowed link".into());
    }
    #[cfg(debug_assertions)]
    if probe::on() {
        probe::write(&format!("open_link {url}"));
        return Ok(());
    }
    open_command(&url)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Opens a local path written in a message, by what is there ([`paths`]): a folder in Finder,
/// a picture or PDF in its default app, a text file in the text editor, anything else shown in
/// Finder. Nothing is ever run. The error says why in words ("not found").
#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "no home folder".to_string())?;
    let target = paths::resolve(&path, &home).map_err(|e| e.to_string())?;
    let (real, how) = paths::classify(&target).map_err(|e| e.to_string())?;
    let mut cmd = paths::command(&real, &how);
    #[cfg(debug_assertions)]
    if probe::on() {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        probe::write(&format!("open_path {}", args.join(" ")));
        return Ok(());
    }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// Notifications: the page says when (see `notify`); a click shows the window and opens the item.

/// Probe mode is on (debug builds only; never in the release app).
fn probing() -> bool {
    #[cfg(debug_assertions)]
    {
        probe::on()
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// The page's alert for an item marked `now`, as a notification. The page has already applied
/// its rule (once per alert); this posts it, once per alert (item and `alertedAt`) in this run,
/// and keeps which item it was for. A page from before `alertedAt` was sent counts each item
/// once, as before.
#[tauri::command]
fn notify(
    app: AppHandle,
    notified: tauri::State<'_, alerts::Registry>,
    item_id: String,
    title: String,
    alerted_at: Option<String>,
) -> Result<(), String> {
    if !alerts::valid_item_id(&item_id) {
        return Err("not an item id".into());
    }
    let at = alerted_at.unwrap_or_default();
    if !at.is_empty() && !alerts::valid_alert_time(&at) {
        return Err("not an alert time".into());
    }
    let Some(id) = notified.record(&item_id, &at) else {
        return Ok(());
    };
    let text = alerts::title(&item_id, &title);
    #[cfg(debug_assertions)]
    if probe::on() {
        probe::write(&format!("notify {id}: {text} | {}", alerts::BODY));
        return Ok(());
    }
    let r = app
        .notification()
        .builder()
        .id(id)
        .title(text)
        .body(alerts::BODY)
        .show();
    log(&format!("notification {id} for {item_id}: {r:?}"));
    r.map_err(|e| e.to_string())
}

/// A click on notification `id`: the window comes forward with its item's card open (just the
/// window when the item is not known: a notification from an earlier run).
fn notification_clicked(app: &AppHandle, id: Option<i32>) {
    let item = id.and_then(|id| app.state::<alerts::Registry>().item(id));
    #[cfg(debug_assertions)]
    probe::write(&format!(
        "[{}] notification {id:?} clicked: {item:?}",
        probe::now_ms()
    ));
    match item {
        Some(item) => open_item(app, &item),
        None => show_window(app),
    }
}

/// The item a notification click asked for, until the page takes it.
#[derive(Default)]
struct PendingOpen(Mutex<Option<String>>);

impl PendingOpen {
    fn set(&self, item: &str) {
        *self.0.lock().unwrap() = Some(item.to_string());
    }

    /// The item waiting to be opened; it stays until the page says it has opened it.
    fn peek(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }

    /// The page has opened `item`: it is no longer waiting (unless a newer click replaced it).
    fn ack(&self, item: &str) {
        let mut p = self.0.lock().unwrap();
        if p.as_deref() == Some(item) {
            *p = None;
        }
    }
}

/// The page asks for the item to open: when told to, and once it has its first state, so a
/// click that came while the page was loading (or the hub was down) is not lost. It stays
/// until [`ack_pending_open`]: a page that goes away before opening it leaves it for the next.
#[tauri::command]
fn take_pending_open(pending: tauri::State<'_, PendingOpen>) -> Option<String> {
    pending.peek()
}

/// The page has opened `item` (from [`take_pending_open`]).
#[tauri::command]
fn ack_pending_open(pending: tauri::State<'_, PendingOpen>, item: String) {
    pending.ack(&item);
}

/// Brings the window forward with `item`'s card open, through the page's own way in (the alert
/// banner's Open). A closed or unknown item leaves the list on screen.
fn open_item(app: &AppHandle, item: &str) {
    show_window(app);
    if !alerts::valid_item_id(item) {
        return;
    }
    app.state::<PendingOpen>().set(item);
    if let Some(w) = app.get_webview_window("main") {
        // A page that is not ready yet takes it when it is.
        let _ = w.eval("if (typeof window.mcPendingOpen === 'function') window.mcPendingOpen();");
    }
}

// ---------------------------------------------------------------------------------------------
// Counts in the menu bar and the Dock

/// The menu bar's text and the Dock badge, from `/state`: the urgent count (blank at zero),
/// "!" when the channel is off or an event is stuck, "–" when the hub is down.
fn counts_loop(app: AppHandle, tray: Option<TrayIcon>) {
    tauri::async_runtime::spawn(async move {
        let mut last: Option<String> = None;
        loop {
            let (title, badge) = match http::request(&socket(), "GET", "/state", None, &[]).await {
                Ok(r) if r.status == 200 => {
                    let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap_or_default();
                    let urgent = v["header"]["urgent"].as_i64().unwrap_or(0);
                    let stuck = v["stuck"].as_array().is_some_and(|a| !a.is_empty());
                    let off = v["channel"]["state"].as_str() == Some("off")
                        || v["channel"].as_str() == Some("off");
                    let mut t = if urgent > 0 {
                        urgent.to_string()
                    } else {
                        String::new()
                    };
                    if stuck || off {
                        t.push('!');
                    }
                    (t, (urgent > 0).then_some(urgent))
                }
                _ => ("–".to_string(), None),
            };
            if last.as_deref() != Some(title.as_str()) {
                log(&format!("menu bar: {title:?}, badge {badge:?}"));
                if let Some(tray) = &tray {
                    let _ = tray.set_title(Some(title.as_str()));
                }
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.set_badge_count(badge);
                }
                last = Some(title);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

// ---------------------------------------------------------------------------------------------

/// Shows the window, in front. In probe mode the window stays hidden (see [`probe`]).
fn show_window(app: &AppHandle) {
    #[cfg(debug_assertions)]
    if probe::on() {
        probe::write(&format!("[{}] show_window (kept hidden)", probe::now_ms()));
        return;
    }
    really_show(app);
}

fn really_show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// The menu-bar icon: the settings' face, else the built-in mark. A face that cannot be read
/// as a picture is logged and the mark used.
fn tray_icon() -> tauri::Result<Image<'static>> {
    if let Some(face) = &settings::get().0.face {
        match std::fs::read(face)
            .map_err(tauri::Error::from)
            .and_then(|b| Image::from_bytes(&b))
        {
            Ok(i) => return Ok(i.to_owned()),
            Err(e) => log(&format!("the face {}: {e}; using the mark", face.display())),
        }
    }
    Image::from_bytes(include_bytes!("../icons/mark-tray.png"))
}

fn main() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        // The default menu bar, with Edit's Undo and Redo the page's (⌘Z, ⇧⌘Z).
        .menu(menu::build)
        .on_menu_event(|app, e| menu::chosen(app, e.id().as_ref()))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        show_window(app);
                    }
                })
                .build(),
        )
        .manage(Streams::default())
        .manage(alerts::Registry::default())
        .manage(PendingOpen::default())
        .manage(Arc::new(speech::Speech::default()))
        .register_asynchronous_uri_scheme_protocol("mc", |ctx, req, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                responder.respond(forward(&app, req).await);
            });
        });
    #[cfg(debug_assertions)]
    let builder = builder.invoke_handler(tauri::generate_handler![
        stream_open,
        stream_close,
        notify,
        take_pending_open,
        ack_pending_open,
        open_link,
        open_path,
        sound::play_sound,
        speech::speak,
        speech::stop_speaking,
        probe::probe,
        probe_streams
    ]);
    #[cfg(not(debug_assertions))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        stream_open,
        stream_close,
        notify,
        take_pending_open,
        ack_pending_open,
        open_link,
        open_path,
        sound::play_sound,
        speech::speak,
        speech::stop_speaking
    ]);
    let app = builder
        .setup(|app| {
            let handle = app.handle().clone();
            let probing = probing();
            // The sound's switch, as the prefs file has it (on at first).
            app.manage(sound::Sound::load(sound::prefs_path(&handle)));
            // Probe mode (tests) shows nothing: no Dock icon, no menu bar item, a hidden window.
            if probing {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }
            let window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::CustomProtocol(PAGE.parse()?));
            let window = window
                // The window only ever shows the hub's page: no other origin, whatever a link,
                // a script or a redirect asks.
                .on_navigation(|url| url.scheme() == "mc" && url.host_str() == Some("localhost"))
                .on_page_load(|w, p| {
                    // A new document: the old one's streams end with it, and so does its speech.
                    if p.event() == PageLoadEvent::Started {
                        w.state::<Streams>().new_document();
                        w.state::<Arc<speech::Speech>>().stop();
                    }
                    #[cfg(debug_assertions)]
                    probe::write(&format!(
                        "[{}] page load {:?} {}",
                        probe::now_ms(),
                        p.event(),
                        w.url().map(|u| u.to_string()).unwrap_or_default()
                    ));
                });
            window
                .title(app_name())
                // A file dropped on the window goes to the page (a picture onto the reply box),
                // not to Tauri, which would take it and tell the page nothing.
                .disable_drag_drop_handler()
                .inner_size(1100.0, 800.0)
                .visible(!probing)
                .focused(!probing)
                // The page must keep up with the stream while the window is hidden, or alerts
                // would wait until it is shown (WebKit suspends hidden views after ~5 minutes).
                .background_throttling(BackgroundThrottlingPolicy::Disabled)
                .build()?;
            #[cfg(debug_assertions)]
            probe::write(&format!(
                "window title {:?}",
                app.get_webview_window("main")
                    .and_then(|w| w.title().ok())
                    .unwrap_or_default()
            ));

            // The global shortcut; if it cannot be had, the menu says so on its first line.
            let registered = app
                .global_shortcut()
                .register(shortcut::SHOW)
                .map_err(|e| e.to_string());
            log(&format!("shortcut {}: {registered:?}", shortcut::SHOW));
            // Dev mode would post notifications as Terminal (see Cargo.toml, custom-protocol).
            log(&format!("tauri dev mode: {}", tauri::is_dev()));
            #[cfg(debug_assertions)]
            probe::write(&format!("tauri dev mode: {}", tauri::is_dev()));
            #[cfg(debug_assertions)]
            if let Some(m) = app.menu() {
                for line in menu::describe(&m) {
                    probe::write(&line);
                }
            }
            #[cfg(debug_assertions)]
            probe::write(&format!("shortcut {}: {registered:?}", shortcut::SHOW));

            let tray = if probing {
                None
            } else {
                let failed = shortcut::failure_line(&registered)
                    .map(|line| MenuItem::with_id(app, "shortcut", line, false, None::<&str>))
                    .transpose()?;
                let accel = registered.is_ok().then_some(shortcut::SHOW);
                let show =
                    MenuItem::with_id(app, "show", format!("Show {}", app_name()), true, accel)?;
                // Its events reach the app's own menu handler (menu::chosen).
                let sound_item = CheckMenuItem::with_id(
                    app,
                    sound::MENU_ID,
                    sound::MENU_TITLE,
                    true,
                    app.state::<sound::Sound>().is_on(),
                    None::<&str>,
                )?;
                app.state::<sound::Sound>().set_item(sound_item.clone());
                let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
                let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = Vec::new();
                if let Some(f) = &failed {
                    items.push(f);
                }
                items.push(&show);
                items.push(&sound_item);
                items.push(&quit);
                let menu = Menu::with_items(app, &items)?;
                Some(
                    TrayIconBuilder::with_id("mc")
                        .icon(tray_icon()?)
                        .title("…")
                        .tooltip(app_name())
                        .menu(&menu)
                        .show_menu_on_left_click(true)
                        .on_menu_event(|app, e| match e.id().as_ref() {
                            "show" => show_window(app),
                            "quit" => app.exit(0),
                            _ => {}
                        })
                        .build(app)?,
                )
            };

            // A click on a notification: the window comes forward with that item's card open.
            app.notification().on_action({
                let handle = handle.clone();
                move |a| {
                    let id = a.notification().map(|n| n.id());
                    log(&format!("notification {id:?}: {}", a.action_id()));
                    let h = handle.clone();
                    // The handler runs on the notification's own thread; windows are the main
                    // thread's.
                    let _ = handle.run_on_main_thread(move || notification_clicked(&h, id));
                }
            })?;

            counts_loop(handle.clone(), tray);
            #[cfg(debug_assertions)]
            probe::start(handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides it; Quit ends the app.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("the window app builds");
    app.run(|app, event| {
        // A click on the Dock icon with the window hidden shows it again.
        if let tauri::RunEvent::Reopen { .. } = event {
            show_window(app);
        }
        // Quit: nothing goes on speaking after the app.
        if let tauri::RunEvent::Exit = event {
            app.state::<Arc<speech::Speech>>().stop();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_goes_to_open_as_a_url() {
        let c = open_command("https://example.com/a");
        assert_eq!(c.get_program(), "/usr/bin/open");
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["-u", "https://example.com/a"]);
    }

    #[test]
    fn a_pending_open_stays_until_the_page_has_opened_it() {
        let p = PendingOpen::default();
        assert_eq!(p.peek(), None);
        p.set("Q-2");
        // Taken by a page that then went away: still there for the next.
        assert_eq!(p.peek().as_deref(), Some("Q-2"));
        assert_eq!(p.peek().as_deref(), Some("Q-2"));
        // An ack for another item (an older click) leaves it.
        p.ack("Q-1");
        assert_eq!(p.peek().as_deref(), Some("Q-2"));
        // A newer click replaces it; the older one's ack does not clear the newer.
        p.set("R-3");
        p.ack("Q-2");
        assert_eq!(p.peek().as_deref(), Some("R-3"));
        p.ack("R-3");
        assert_eq!(p.peek(), None);
    }
}
