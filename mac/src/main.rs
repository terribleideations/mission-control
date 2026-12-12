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
mod dialog;
mod http;
mod hubs;
mod keychain;
mod menu;
mod paths;
#[cfg(debug_assertions)]
mod probe;
mod remote;
mod route;
mod settings;
mod shortcut;
mod sound;
mod speech;
mod tabs;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::image::Image;
use tauri::ipc::Channel;
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;

/// A hub's page: `mc://localhost/` for the local hub (its origin as it always was), and
/// `mc://<key>/` for a remote hub, an origin of its own.
fn page_url(key: &str) -> tauri::Url {
    format!("mc://{key}/")
        .parse()
        .unwrap_or_else(|_| "mc://localhost/".parse().unwrap())
}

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
    named_for(page, app_name())
}

/// One of the pages below, with `name` (a remote hub's label) in it.
fn named_for(page: &str, name: &str) -> String {
    page.replace("Mission Control", &escape_html(name))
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

/// What the window shows for a remote hub whose token is not in the Keychain.
const NO_PAIRING: &str = "<!doctype html><html lang=en><meta charset=utf-8>\
<title>Mission Control</title><body><h1>Not paired</h1><p>This Mac has no pairing for \
Mission Control. Remove the hub in the menu-bar menu, then add it again from a new link \
(<code>mc pair --mac</code> on the other Mac).</p></body></html>";

/// What the window shows when a remote hub's certificate did not verify for its name: nothing
/// was sent to it.
fn remote_not_verified(host: &str) -> String {
    format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta http-equiv=refresh content=2>\
<title>Mission Control</title><body><h1>Hub not verified</h1><p>The connection to {} did not \
verify (its certificate is not valid for that name), so nothing was sent. Trying again every 2 \
seconds.</p></body></html>",
        escape_html(host)
    )
}

/// Set when an answer was too large: the next load of the page shows [`TOO_LARGE`] instead
/// (once), rather than loading the page into the same failure again and again.
static TOO_LARGE_SEEN: AtomicBool = AtomicBool::new(false);

/// An answer was over the limit: the window in front goes to the [`TOO_LARGE`] view.
fn too_large(app: &AppHandle) {
    log("an answer from the hub was too large");
    TOO_LARGE_SEEN.store(true, Ordering::SeqCst);
    if let Some(w) = main_window(app) {
        reload_window(&w);
    }
}

/// The WebKit data store a hub's page keeps its storage in: the default one for the local hub
/// (so its read marks, drafts and speed are kept as they were), and one of its own for each
/// remote hub, from its key. WebKit keys a custom scheme's storage by the scheme, not the host,
/// so `mc://<key>/` alone would share the local page's storage.
fn profile_for(key: &str) -> Option<[u8; 16]> {
    if key == hubs::LOCAL {
        return None;
    }
    let mut id = *b"mc-hub\0\0\0\0\0\0\0\0\0\0";
    let hex = key.strip_prefix('h')?;
    for (i, b) in id[8..].iter_mut().enumerate() {
        *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(id)
}

/// What the app says when it will not open a remote hub: without a data store of its own the
/// hub's page would share the local page's storage, and the app never lets it.
const NO_OWN_STORE: &str = "Remote hubs need macOS 14 or later: before that, this Mac \
     cannot keep a remote hub's page and its saved data apart from the others. The hub was not \
     opened.";

/// Whether this Mac gives each remote hub's page a data store of its own (macOS 14 and later).
/// Before 14, WebKit (through wry) quietly uses the shared store instead, so the app refuses
/// remote hubs there; if the version cannot be read, it refuses too.
fn own_stores() -> bool {
    static OWN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OWN.get_or_init(|| {
        let major = macos_major();
        log(&format!(
            "macOS {major}: remote hubs {}",
            if major >= 14 { "allowed" } else { "refused" }
        ));
        major >= 14
    })
}

/// The macOS major version (0 if it cannot be read). The test seam `MCW_TEST_MACOS` (debug
/// builds in probe mode) stands in for it.
fn macos_major() -> u32 {
    #[cfg(debug_assertions)]
    if probe::on()
        && let Some(v) = std::env::var("MCW_TEST_MACOS")
            .ok()
            .and_then(|v| v.parse().ok())
    {
        return v;
    }
    std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|v| major_of(&v))
        .unwrap_or(0)
}

fn major_of(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse().ok()
}

/// Says [`NO_OWN_STORE`] for `hub`, off the main thread.
fn refuse_remote(hub: &str) {
    log(&format!("hub refused {hub}: no data store of its own"));
    #[cfg(debug_assertions)]
    probe::write(&format!("hub refused {hub}"));
    tauri::async_runtime::spawn_blocking(|| dialog::tell(NO_OWN_STORE));
}

/// The data store `hub`'s page is built on: the default one (`None`) for the local hub, and for
/// a remote hub one of its own or nothing at all. A key with no store, or a Mac whose WebKit
/// would quietly use the shared store (`own`: macOS 14 and later), refuses, with the reason;
/// never the shared store.
fn store_for(hub: &str, own: impl FnOnce() -> bool) -> Result<Option<[u8; 16]>, String> {
    if hub == hubs::LOCAL {
        return Ok(None);
    }
    let Some(id) = profile_for(hub) else {
        return Err(format!("hub {hub}: its key gives no data store of its own"));
    };
    if !own() {
        return Err(format!(
            "hub {hub}: needs macOS 14 or later for a data store of its own"
        ));
    }
    Ok(Some(id))
}

/// The windows' title (design ruling): with one hub open, that hub's name, as before slice 16;
/// with two or more, the local hub's name (`app_name`), and each tab carries its hub's name and
/// count ([`tab_title`]).
fn title_for(open: &[String], name_of: impl Fn(&str) -> Option<String>, local: &str) -> String {
    match open {
        [one] => name_of(one).unwrap_or_else(|| local.to_string()),
        _ => local.to_string(),
    }
}

fn window_title(app: &AppHandle) -> String {
    title_for(
        &app.state::<HubWindows>().hubs(),
        |k| hub_name(app, k),
        app_name(),
    )
}

/// Sets every hub window's title by [`window_title`] (the open hubs changed).
fn retitle_windows(app: &AppHandle) {
    let title = window_title(app);
    for hub in app.state::<HubWindows>().hubs() {
        if let Some(w) = window_for(app, &hub) {
            let _ = w.set_title(&title);
        }
    }
    #[cfg(debug_assertions)]
    probe::write(&format!("window title {title:?}"));
}

/// Probe mode with `MCW_PROBE_OFFSCREEN=1` (debug builds only): the hub windows are shown, but
/// off every screen, so a test has real tabs (one in front, the others behind) without showing
/// anything.
fn offscreen() -> bool {
    #[cfg(debug_assertions)]
    {
        probe::on() && std::env::var("MCW_PROBE_OFFSCREEN").as_deref() == Ok("1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// Whether the hub windows go in one tab group: always, except in probe mode with hidden
/// windows (a tab group shows its windows).
fn tabbing() -> bool {
    !probing() || offscreen()
}

/// Builds a window showing `hub`'s page under `label`, on the hub's data store ([`store_for`]:
/// a remote hub's own, or none at all), in the hubs' tab group.
fn build_hub_window(
    app: &AppHandle,
    label: &str,
    hub: &str,
    visible: bool,
) -> Result<tauri::WebviewWindow, String> {
    let profile = store_for(hub, own_stores)?;
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::CustomProtocol(page_url(hub)));
    let window = match profile {
        Some(id) => window.profile_identifier(id),
        None => window,
    };
    let nav = app.clone();
    let own = label.to_string();
    let window = window
        // The window only ever shows its hub's page: no other origin, another hub's included,
        // whatever a link, a script or a redirect asks.
        .on_navigation(move |url| {
            url.scheme() == "mc" && url.host_str() == hub_of(&nav, &own).as_deref()
        })
        .on_page_load(|w, p| {
            // A new document: the old one's streams end with it, and so does its speech.
            if p.event() == PageLoadEvent::Started {
                w.state::<Streams>().new_document(w.label());
                w.state::<Arc<speech::Speech>>().stop();
            }
            #[cfg(debug_assertions)]
            probe::write(&format!(
                "[{}] page load {:?} {}",
                probe::now_ms(),
                p.event(),
                w.url().map(|u| u.to_string()).unwrap_or_default()
            ));
        })
        .title(window_title(app))
        .tabbing_identifier(tabs::GROUP)
        // A file dropped on the window goes to the page (a picture onto the reply box), not to
        // Tauri, which would take it and tell the page nothing.
        .disable_drag_drop_handler()
        .visible(visible)
        .focused(visible && !offscreen())
        // The page must keep up with the stream while the window is hidden or its tab is
        // behind another, or alerts would wait until it is shown (WebKit suspends hidden
        // views after ~5 minutes).
        .background_throttling(BackgroundThrottlingPolicy::Disabled);
    let window = if offscreen() {
        window.position(-4000.0, -3000.0).inner_size(1100.0, 800.0)
    } else {
        window.inner_size(1100.0, 800.0)
    };
    window.build().map_err(|e| e.to_string())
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
// The hubs (slice 16)

/// The hubs: the list (kept in `hubs.json`), each remote hub's link hosts as its own page shell
/// gave them, and the tokens read from the Keychain in this run (so the Keychain is asked once
/// per hub per run; never written anywhere else).
#[derive(Default)]
struct Hubs {
    list: Mutex<hubs::List>,
    path: Option<PathBuf>,
    /// The open hubs' file (`open.json`, beside the list).
    open_path: Option<PathBuf>,
    links: Mutex<HashMap<String, Vec<String>>>,
    tokens: Mutex<HashMap<String, String>>,
}

impl Hubs {
    fn load(path: Option<PathBuf>) -> Hubs {
        let list = path.as_deref().map(hubs::List::load).unwrap_or_default();
        Hubs {
            list: Mutex::new(list),
            open_path: path.as_deref().map(hubs::open_path),
            path,
            ..Hubs::default()
        }
    }

    /// The hub in front.
    fn main(&self) -> String {
        self.list.lock().unwrap().main.clone()
    }

    fn list(&self) -> hubs::List {
        self.list.lock().unwrap().clone()
    }

    fn remote(&self, key: &str) -> Option<hubs::Remote> {
        self.list.lock().unwrap().remote(key).cloned()
    }

    /// Changes the list and keeps it. A failure to write is logged; the change holds for this
    /// run.
    fn change<T>(&self, f: impl FnOnce(&mut hubs::List) -> T) -> T {
        let mut l = self.list.lock().unwrap();
        let out = f(&mut l);
        if let Some(p) = &self.path
            && let Err(e) = l.save(p)
        {
            log(&format!("{}: {e}", p.display()));
        }
        out
    }

    /// The remote hub `key`'s token: from this run's memory, else the Keychain.
    fn token(&self, key: &str) -> Option<String> {
        if let Some(t) = self.tokens.lock().unwrap().get(key) {
            return Some(t.clone());
        }
        let t = keychain::token(key)?;
        self.tokens
            .lock()
            .unwrap()
            .insert(key.to_string(), t.clone());
        Some(t)
    }

    /// The hubs open when the app last kept them (the hub in front alone at first).
    fn open(&self) -> Vec<String> {
        let list = self.list();
        match &self.open_path {
            Some(p) => hubs::Open::load(p, &list).open,
            None => vec![list.main],
        }
    }

    /// Keeps `open` as the open hubs. A failure to write is logged.
    fn keep_open(&self, open: Vec<String>) {
        if let Some(p) = &self.open_path
            && let Err(e) = (hubs::Open { open }).save(p)
        {
            log(&format!("{}: {e}", p.display()));
        }
    }

    fn links(&self, key: &str) -> Vec<String> {
        self.links
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .unwrap_or_default()
    }
}

/// The hub a webview belongs to, by its label (never by anything its page says).
fn hub_of(app: &AppHandle, label: &str) -> Option<String> {
    app.state::<HubWindows>().hub(label)
}

/// The open hubs' windows (slice 17): each window's label and its hub, in the order they were
/// opened, and the windows the user is closing (so a window that goes when the app quits leaves
/// the open hubs as they were).
#[derive(Default)]
pub(crate) struct HubWindows(Mutex<Vec<(String, String)>>, Mutex<HashSet<String>>);

impl HubWindows {
    fn hub(&self, label: &str) -> Option<String> {
        let w = self.0.lock().unwrap();
        w.iter().find(|(l, _)| l == label).map(|(_, h)| h.clone())
    }

    /// The label of `hub`'s window, if it is open.
    fn label_of(&self, hub: &str) -> Option<String> {
        let w = self.0.lock().unwrap();
        w.iter().find(|(_, h)| h == hub).map(|(l, _)| l.clone())
    }

    /// The open hubs, in order.
    pub(crate) fn hubs(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, h)| h.clone())
            .collect()
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn add(&self, label: &str, hub: &str) {
        self.0
            .lock()
            .unwrap()
            .push((label.to_string(), hub.to_string()));
    }

    fn remove(&self, label: &str) -> Option<String> {
        let mut w = self.0.lock().unwrap();
        let at = w.iter().position(|(l, _)| l == label)?;
        Some(w.remove(at).1)
    }

    /// The user is closing `label` (or removing its hub): when it goes, the open hubs change.
    fn closing(&self, label: &str) {
        self.1.lock().unwrap().insert(label.to_string());
    }

    fn was_closing(&self, label: &str) -> bool {
        self.1.lock().unwrap().remove(label)
    }
}

/// The hub of the page in `w`: its webview's hub, and only while the document in it is that
/// hub's page.
fn page_hub(w: &tauri::WebviewWindow) -> Option<String> {
    let hub = hub_of(w.app_handle(), w.label())?;
    let url = w.url().ok()?;
    (url.scheme() == "mc" && url.host_str() == Some(hub.as_str())).then_some(hub)
}

/// The prefix of a hub window's label: `hub-<key>`.
const HUB_WINDOW: &str = "hub-";

fn label_for(hub: &str) -> String {
    format!("{HUB_WINDOW}{hub}")
}

/// The name a hub goes by: the app's name for the local hub, the label for a remote one.
fn hub_name(app: &AppHandle, hub: &str) -> Option<String> {
    if hub == hubs::LOCAL {
        return Some(app_name().to_string());
    }
    app.state::<Hubs>().remote(hub).map(|r| r.label)
}

/// The window of the hub in front, else the first open hub's.
fn main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let windows = app.state::<HubWindows>();
    let label = windows
        .label_of(&app.state::<Hubs>().main())
        .or_else(|| windows.0.lock().unwrap().first().map(|(l, _)| l.clone()))?;
    app.get_webview_window(&label)
}

/// The window showing `hub`, if it is open.
fn window_for(app: &AppHandle, hub: &str) -> Option<tauri::WebviewWindow> {
    app.get_webview_window(&app.state::<HubWindows>().label_of(hub)?)
}

/// Keeps the open hubs as they are now.
fn keep_open(app: &AppHandle) {
    app.state::<Hubs>()
        .keep_open(app.state::<HubWindows>().hubs());
}

/// Opens `key` as a tab in the hubs' window (any hub, the local one too), and brings it
/// forward if `forward`. An open hub is only brought forward: each hub has one window.
fn open_hub(app: &AppHandle, key: &str, forward: bool) {
    if let Some(w) = window_for(app, key) {
        if forward {
            bring_forward(app, &w);
        }
        return;
    }
    let Some(name) = hub_name(app, key) else {
        return;
    };
    if key != hubs::LOCAL && !own_stores() {
        refuse_remote(key);
        return;
    }
    let label = label_for(key);
    let anchor = main_window(app);
    // A new tab is shown with its group (or alone); hidden in probe mode, unless offscreen.
    let visible = (!probing() || offscreen())
        && (forward
            || anchor
                .as_ref()
                .is_none_or(|a| a.is_visible().unwrap_or(true)));
    app.state::<HubWindows>().add(&label, key);
    match build_hub_window(app, &label, key, visible) {
        Ok(w) => {
            tabs::set_title(&w, &app.state::<TabTitles>().get(key, &name));
            if tabbing()
                && let Some(a) = &anchor
            {
                tabs::join(a, &w);
            }
            log(&format!("hub opened {key}"));
            #[cfg(debug_assertions)]
            probe::write(&format!("hub opened {key}"));
            keep_open(app);
            retitle_windows(app);
            keep_bars(app);
            menu::refresh(app);
            if forward {
                bring_forward(app, &w);
            }
        }
        Err(e) => {
            app.state::<HubWindows>().remove(&label);
            log(&format!("hub window for {key}: {e}"));
            #[cfg(debug_assertions)]
            probe::write(&format!("hub refused {key}"));
            let why = format!("The hub was not opened: {e}.");
            tauri::async_runtime::spawn_blocking(move || dialog::tell(&why));
        }
    }
}

/// `hub` is the hub in front (kept in the list, so it is in front after a restart).
fn set_front(app: &AppHandle, hub: &str) {
    let hubs = app.state::<Hubs>();
    if hubs.main() != hub {
        hubs.change(|l| l.main = hub.to_string());
    }
}

/// Brings `w`'s tab forward and its window to the front. In probe mode it stays hidden.
fn bring_forward(app: &AppHandle, w: &tauri::WebviewWindow) {
    if let Some(hub) = hub_of(app, w.label()) {
        set_front(app, &hub);
        #[cfg(debug_assertions)]
        probe::write(&format!("hub forward {hub}"));
    }
    if tabbing() {
        tabs::select(w);
    }
    #[cfg(debug_assertions)]
    if probe::on() {
        return;
    }
    let _ = w.show();
    let _ = w.unminimize();
    let _ = w.set_focus();
}

/// Every hub window shows its tab bar while two or more hubs are open (so a window torn out of
/// the group still has a tab to drag back onto it), and hides it with one hub, as AppKit does.
/// Only the app's own windows; the system's tab setting is left alone.
fn keep_bars(app: &AppHandle) {
    if !tabbing() {
        return;
    }
    let windows = app.state::<HubWindows>();
    let show = windows.len() >= 2;
    for hub in windows.hubs() {
        if let Some(w) = window_for(app, &hub) {
            tabs::show_bar(&w, show);
        }
    }
}

/// A hub's close button (or ⌘W, or the tab's Close Tab): the last hub window only hides, as
/// the window did before slice 16, and its hub goes on; any other closes, and its hub is quiet.
fn close_requested(w: &tauri::Window, api: &tauri::CloseRequestApi) {
    let app = w.app_handle();
    let windows = app.state::<HubWindows>();
    if windows.len() <= 1 || windows.hub(w.label()).is_none() {
        api.prevent_close();
        let _ = w.hide();
        return;
    }
    windows.closing(w.label());
}

/// A hub window has gone: its hub is quiet. If the user closed it (or removed its hub), it is
/// no longer open; a window that goes as the app quits leaves the open hubs as they were.
fn hub_window_gone(app: &AppHandle, label: &str) {
    let windows = app.state::<HubWindows>();
    let Some(hub) = windows.remove(label) else {
        return;
    };
    app.state::<Streams>().new_document(label);
    if !windows.was_closing(label) {
        return;
    }
    log(&format!("hub closed {hub}"));
    #[cfg(debug_assertions)]
    probe::write(&format!("hub closed {hub}"));
    keep_open(app);
    retitle_windows(app);
    keep_bars(app);
    if app.state::<Hubs>().main() == hub
        && let Some(next) = windows.hubs().first()
    {
        set_front(app, next);
    }
    menu::refresh(app);
}

/// Loads `w`'s hub's page again.
fn reload_window(w: &tauri::WebviewWindow) {
    if let Some(hub) = hub_of(w.app_handle(), w.label()) {
        let _ = w.navigate(page_url(&hub));
    }
}

/// Whether `hub` is showing: it is open, in a tab or a window (in front, behind, or the last
/// window hidden). Every other hub is quiet.
fn showing(app: &AppHandle, hub: &str) -> bool {
    app.state::<HubWindows>().label_of(hub).is_some()
}

/// Whether the page in `w` may make a sound, speak or notify: its hub is showing. A call from
/// any other page is dropped (and logged as `<what> dropped`).
fn page_showing(w: &tauri::WebviewWindow, what: &str) -> bool {
    let ok = page_hub(w).is_some_and(|h| showing(w.app_handle(), &h));
    if !ok {
        log(&format!("{what} dropped: its hub is not showing"));
        #[cfg(debug_assertions)]
        probe::write(&format!("{what} dropped"));
    }
    ok
}

/// A hub chosen in a menu: its tab, opened if it was closed, comes forward.
fn choose_hub(app: &AppHandle, key: &str) {
    #[cfg(debug_assertions)]
    probe::write(&format!("hub chosen {key}"));
    open_hub(app, key, true);
}

/// The tab bar's "+": a menu of the hubs that are not open and "Add hub from copied link…".
fn plus_pressed(app: &AppHandle) {
    let closed: Vec<(String, String)> = {
        let list = app.state::<Hubs>().list();
        let open = app.state::<HubWindows>().hubs();
        std::iter::once(hubs::LOCAL.to_string())
            .chain(list.remotes.iter().map(|r| r.key.clone()))
            .filter(|k| !open.contains(k))
            .filter_map(|k| hub_name(app, &k).map(|n| (k, n)))
            .collect()
    };
    #[cfg(debug_assertions)]
    if probe::on() {
        let items: Vec<String> = closed.iter().map(|(k, _)| format!("hub:{k}")).collect();
        probe::write(&format!("plus menu: {} | {}", items.join(" "), menu::ADD));
        return;
    }
    match menu::plus(app, &closed) {
        Ok(m) => {
            if let Some(w) = main_window(app) {
                let _ = w.popup_menu(&m);
            }
        }
        Err(e) => log(&format!("the + menu: {e}")),
    }
}

/// Sets each open hub's tab title from [`TabTitles`].
fn retitle_tabs(app: &AppHandle) {
    let titles = app.state::<TabTitles>();
    for hub in app.state::<HubWindows>().hubs() {
        if let (Some(w), Some(name)) = (window_for(app, &hub), hub_name(app, &hub)) {
            let title = titles.get(&hub, &name);
            tabs::set_title(&w, &title);
            #[cfg(debug_assertions)]
            probe::write(&format!("tab {hub} {title:?}"));
        }
    }
}

/// Each open hub's tab title as last set, by key.
#[derive(Default)]
struct TabTitles(Mutex<HashMap<String, String>>);

impl TabTitles {
    fn get(&self, key: &str, name: &str) -> String {
        self.0
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }
}

/// A hub's tab: its name, then " ● N" while it has urgent items (the name alone at zero, or
/// when it did not answer).
fn tab_title(name: &str, count: Option<Count>) -> String {
    match count {
        Some(c) if c.urgent > 0 => format!("{name} ● {}", c.urgent),
        _ => name.to_string(),
    }
}

/// Only one "Add hub" at a time.
static ADDING: AtomicBool = AtomicBool::new(false);

/// "Add hub from copied link": reads the link from the clipboard (not trusted: it must be a
/// pairing link to a tailnet name), shows the host it is about to pair with and asks, then
/// exchanges the code for a token, keeps the token in the Keychain and the hub in the list, and
/// shows it in the main window.
fn add_hub(app: &AppHandle) {
    if ADDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let asked = tauri::async_runtime::spawn_blocking(|| {
            if !own_stores() {
                dialog::tell(NO_OWN_STORE);
                return None;
            }
            let Some(link) = hubs::parse_pair_link(&dialog::clipboard()) else {
                dialog::tell(
                    "The clipboard does not hold a pairing link. On the other Mac, run \
                     mc pair --mac and copy the link it prints, then choose Add hub again \
                     within 5 minutes.",
                );
                return None;
            };
            let ok = dialog::confirm(
                &format!(
                    "Pair with the hub at {}?\n\nOnly go on if you just ran mc pair --mac on \
                     that Mac.",
                    link.host
                ),
                "Pair",
            );
            ok.then_some(link)
        })
        .await
        .ok()
        .flatten();
        if let Some(link) = asked {
            let r = pair_hub(&app, &link).await;
            if let Err(why) = &r {
                let host = link.host.clone();
                let why = why.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    dialog::tell(&format!("Not added: {host}. {why}"))
                })
                .await;
            }
        }
        ADDING.store(false, Ordering::SeqCst);
    });
}

/// The pairing itself, once the user said yes.
async fn pair_hub(app: &AppHandle, link: &hubs::PairLink) -> Result<(), String> {
    let token = remote::pair(&link.host, &link.code)
        .await
        .map_err(|e| e.to_string())?;
    let key = hubs::key_for(&link.host);
    keychain::save(&key, &token)?;
    let hubs = app.state::<Hubs>();
    hubs.tokens.lock().unwrap().insert(key.clone(), token);
    // Its name, from its own page; the tailnet name's first part if the page gives none.
    let shell = remote::shell(&link.host).await.unwrap_or_default();
    let label = shell
        .name
        .unwrap_or_else(|| link.host.split('.').next().unwrap_or("Hub").to_string());
    hubs.links
        .lock()
        .unwrap()
        .insert(key.clone(), shell.link_hosts);
    hubs.change(|l| l.add(&link.host, &label));
    log(&format!("hub added {key} {} {label:?}", link.host));
    #[cfg(debug_assertions)]
    probe::write(&format!("hub added {key} {} {label}", link.host));
    menu::refresh(app);
    choose_hub(app, &key);
    Ok(())
}

/// "Remove hub" for `key`: asks, then forgets the hub and deletes its token. The main window
/// goes back to the local hub if it showed it. (The other Mac's hub keeps the session until it
/// is revoked there: `mc auth revoke`.)
fn remove_hub(app: &AppHandle, key: &str) {
    let Some(r) = app.state::<Hubs>().remote(key) else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let ok = dialog::confirm(
            &format!(
                "Remove {} ({})?\n\nThis Mac forgets the hub and its pairing.",
                r.label, r.host
            ),
            "Remove",
        );
        if !ok {
            return;
        }
        let hubs = app.state::<Hubs>();
        let was_main = hubs.main() == r.key;
        hubs.change(|l| l.remove(&r.key));
        hubs.tokens.lock().unwrap().remove(&r.key);
        hubs.links.lock().unwrap().remove(&r.key);
        let forgot = keychain::forget(&r.key);
        log(&format!("hub removed {} (token deleted {forgot})", r.key));
        #[cfg(debug_assertions)]
        probe::write(&format!("hub removed {} token {forgot}", r.key));
        // Its window goes too; with no hub left open, the local hub's opens.
        let gone = app.state::<HubWindows>().label_of(&r.key);
        let h = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(label) = gone
                && let Some(w) = h.get_webview_window(&label)
            {
                h.state::<HubWindows>().closing(&label);
                let _ = w.destroy();
                hub_window_gone(&h, &label);
            }
            if h.state::<HubWindows>().len() == 0 {
                open_hub(&h, hubs::LOCAL, was_main);
            }
            // The hub in front is an open one.
            if window_for(&h, &h.state::<Hubs>().main()).is_none()
                && let Some(first) = h.state::<HubWindows>().hubs().first()
            {
                set_front(&h, first);
            }
            menu::refresh(&h);
        });
    });
}

// ---------------------------------------------------------------------------------------------
// The scheme

/// One page request, forwarded to its hub as it came (method, path and query, body, its
/// Content-Type), and the hub's answer returned as it is. The hub is the one the asking webview
/// belongs to (`label`), and the request must be for that hub's own origin; a request for any
/// other gets 403 and goes nowhere. Only the requests the page makes are forwarded
/// ([`route::allowed`], [`route::allowed_remote`]); anything else gets 403 too.
async fn forward(
    app: &AppHandle,
    label: &str,
    req: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let method = req.method().as_str().to_string();
    let shown: String = path.chars().take(80).collect();
    let Some(hub) = hub_of(app, label).filter(|h| req.uri().host() == Some(h.as_str())) else {
        log(&format!(
            "refused {method} {shown:?}: not this webview's hub"
        ));
        return error_response(403, "not this window's hub");
    };
    let local = hub == hubs::LOCAL;
    let ok = if local {
        route::allowed(&method, req.uri().host(), &path)
    } else {
        route::allowed_remote(&method, &path)
    };
    if !ok {
        log(&format!("refused {method} {shown:?}: not a page request"));
        return error_response(403, "not a page request");
    }
    let ctype = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if local && let Some(why) = &settings::get().1 {
        return if method == "GET" && path == "/" {
            html_page(&named(&settings_wrong(why)))
        } else {
            error_response(502, "settings file has a mistake")
        };
    }
    if method == "GET" && path == "/" && TOO_LARGE_SEEN.swap(false, Ordering::SeqCst) {
        return html_page(&named(TOO_LARGE));
    }
    if !local {
        return forward_remote(app, &hub, &method, &path, ctype.as_deref(), req.body()).await;
    }
    let sock = socket();
    let sent = http::request(&sock, &method, &path, ctype.as_deref(), req.body());
    let r = within(DEADLINE, sent).await;
    match r {
        Ok(r) => answer(r, None),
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

/// `f` within `d`, or a timeout error.
async fn within<T>(
    d: Duration,
    f: impl std::future::Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    tokio::time::timeout(d, f).await.unwrap_or_else(|_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "no answer in time",
        ))
    })
}

/// The hub's answer as the page gets it: its headers but the connection's own, and for a
/// remote hub (`csp` rewriting) its CSP with the window's IPC let in ([`remote::window_csp`]).
fn answer(r: http::Reply, csp: Option<fn(&str) -> String>) -> tauri::http::Response<Vec<u8>> {
    let mut b = tauri::http::Response::builder().status(r.status);
    for (k, v) in &r.headers {
        let k = k.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "transfer-encoding" | "connection" | "content-length" | "keep-alive"
        ) {
            continue;
        }
        match (k.as_str(), csp) {
            ("content-security-policy", Some(f)) => b = b.header(k, f(v)),
            _ => b = b.header(k, v),
        }
    }
    b.body(r.body)
        .unwrap_or_else(|_| error_response(502, "bad answer"))
}

/// A page request for the remote hub `key`, over HTTPS with its token.
async fn forward_remote(
    app: &AppHandle,
    key: &str,
    method: &str,
    path: &str,
    ctype: Option<&str>,
    body: &[u8],
) -> tauri::http::Response<Vec<u8>> {
    let hubs = app.state::<Hubs>();
    let Some(hub) = hubs.remote(key) else {
        return error_response(403, "not a hub");
    };
    let page = method == "GET" && path == "/";
    let Some(token) = hubs.token(key) else {
        log(&format!(
            "{method} {path} for {key}: no pairing in the Keychain"
        ));
        return if page {
            html_page(&named_for(NO_PAIRING, &hub.label))
        } else {
            error_response(502, "not paired")
        };
    };
    let sent = remote::request(&hub.host, Some(&token), method, path, ctype, body);
    match within(DEADLINE, sent).await {
        Ok(r) => {
            if page && r.status == 200 {
                let shell = remote::read_shell(&String::from_utf8_lossy(&r.body));
                hubs.links
                    .lock()
                    .unwrap()
                    .insert(key.to_string(), shell.link_hosts);
            }
            answer(r, Some(remote::window_csp))
        }
        Err(e) => {
            log(&format!("{method} {path} for {key}: {e}"));
            let unverified = remote::is_not_verified(&e);
            if http::is_too_large(&e) {
                too_large(app);
                return error_response(502, "answer too large");
            }
            if page {
                if unverified {
                    html_page(&remote_not_verified(&hub.host))
                } else {
                    html_page(&named_for(HUB_DOWN, &hub.label))
                }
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
    /// Counts each window's page loads: the document a stream belongs to.
    documents: Mutex<HashMap<String, u64>>,
    /// The open streams, each with its window's label.
    open: Arc<Mutex<HashMap<u32, OpenStream>>>,
}

/// An open stream's window label and its task.
type OpenStream = (String, tauri::async_runtime::JoinHandle<()>);

impl Streams {
    /// The document in the window `label` now.
    fn document(&self, label: &str) -> u64 {
        self.documents
            .lock()
            .unwrap()
            .get(label)
            .copied()
            .unwrap_or(0)
    }

    /// A new document started loading in the window `label`: every stream of its old one ends
    /// (the other windows' streams go on).
    fn new_document(&self, label: &str) {
        *self
            .documents
            .lock()
            .unwrap()
            .entry(label.to_string())
            .or_default() += 1;
        self.open.lock().unwrap().retain(|_, (l, t)| {
            let keep = l != label;
            if !keep {
                t.abort();
            }
            keep
        });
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

/// An open stream: from the local hub's socket, or from a remote hub over HTTPS.
enum Frames {
    Local(http::Body),
    Remote(Box<http::Body<remote::Stream>>),
}

impl Frames {
    async fn next_frames(&mut self) -> std::io::Result<Option<String>> {
        match self {
            Frames::Local(b) => b.next_frames().await,
            Frames::Remote(b) => b.next_frames().await,
        }
    }
}

/// Opens `POST /stream` on `hub`.
async fn open_frames(app: &AppHandle, hub: &str) -> std::io::Result<(u16, Frames)> {
    if hub == hubs::LOCAL {
        let (status, b) = http::open_stream(&socket(), "/stream").await?;
        return Ok((status, Frames::Local(b)));
    }
    let hubs = app.state::<Hubs>();
    let r = hubs
        .remote(hub)
        .ok_or_else(|| std::io::Error::other("not a hub"))?;
    let token = hubs
        .token(hub)
        .ok_or_else(|| std::io::Error::other("not paired"))?;
    let (status, b) = remote::open_stream(&r.host, &token).await?;
    Ok((status, Frames::Remote(Box::new(b))))
}

/// Opens `POST /stream` on the page's hub and pushes its text to `on_frame`, whole SSE frames at a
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
    let Some(hub) = page_hub(&window) else {
        return Err("not a hub's page".into());
    };
    let label = window.label().to_string();
    let document = streams.document(&label);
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
        let opened = within(STREAM_HEAD_DEADLINE, open_frames(&app, &hub)).await;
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
        if streams.document(&label) != document {
            task.abort();
            return Err("the page has gone".into());
        }
        map.insert(id, (label.clone(), task));
    }
    let _ = go.send(());
    match head.await {
        Ok(Ok(status)) => Ok(Opened { id, status }),
        Ok(Err(e)) => {
            log(&format!("stream: {e}"));
            // Only the document that asked is sent to the hub-down view: a newer one is left be.
            if streams.document(&label) == document {
                if http::is_too_large(&e) {
                    too_large(window.app_handle());
                } else {
                    reload_window(&window);
                }
            }
            Err(
                if http::is_not_verified(&e) || remote::is_not_verified(&e) {
                    "hub not verified".into()
                } else {
                    "hub down".into()
                },
            )
        }
        // Ended by a page load (or stream_close) before the head came.
        Err(_) => Err("the page has gone".into()),
    }
}

#[tauri::command]
fn stream_close(window: tauri::WebviewWindow, streams: tauri::State<'_, Streams>, id: u32) {
    // Only the asking window's own stream.
    let mut open = streams.open.lock().unwrap();
    if open.get(&id).is_some_and(|(l, _)| l == window.label())
        && let Some((_, t)) = open.remove(&id)
    {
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

/// Opens a link outside the window, if it is one the page may show. On the local hub's page:
/// an item's labelled link by the allowlist ([`route::link_allowed`]), a link in a message
/// (`message`) by the message rule ([`route::message_link_allowed`]). On a remote hub's page:
/// only https to a host on that hub's own list ([`route::remote_link_allowed`]), whatever the
/// page says the link is.
#[tauri::command]
fn open_link(
    window: tauri::WebviewWindow,
    url: String,
    message: Option<bool>,
) -> Result<(), String> {
    let Some(hub) = page_hub(&window) else {
        return Err("not a hub's page".into());
    };
    let ok = if hub != hubs::LOCAL {
        route::remote_link_allowed(&url, &window.state::<Hubs>().links(&hub))
    } else if message == Some(true) {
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
/// Finder. Nothing is ever run. The error says why in words ("not found"). Only the local
/// hub's page may: a remote hub's paths are the other Mac's.
#[tauri::command]
fn open_path(window: tauri::WebviewWindow, path: String) -> Result<(), String> {
    if page_hub(&window).as_deref() != Some(hubs::LOCAL) {
        #[cfg(debug_assertions)]
        probe::write("open_path refused: not the local hub's page");
        return Err("not on this Mac: the path is on the other hub's Mac".into());
    }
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
///
/// A page whose hub is not showing notifies nothing (slice 16).
#[tauri::command]
fn notify(
    app: AppHandle,
    window: tauri::WebviewWindow,
    notified: tauri::State<'_, alerts::Registry>,
    item_id: String,
    title: String,
    alerted_at: Option<String>,
) -> Result<(), String> {
    if !page_showing(&window, "notify") {
        return Ok(());
    }
    let Some(hub) = page_hub(&window) else {
        return Ok(());
    };
    if !alerts::valid_item_id(&item_id) {
        return Err("not an item id".into());
    }
    let at = alerted_at.unwrap_or_default();
    if !at.is_empty() && !alerts::valid_alert_time(&at) {
        return Err("not an alert time".into());
    }
    let Some(id) = notified.record(&hub, &item_id, &at) else {
        return Ok(());
    };
    let text = alerts::title(&item_id, &title);
    let hubs = 1 + app.state::<Hubs>().list().remotes.len();
    let body = alerts::body(hubs, &hub_name(&app, &hub).unwrap_or_default());
    #[cfg(debug_assertions)]
    if probe::on() {
        probe::write(&format!("notify {id}: {text} | {body}"));
        return Ok(());
    }
    let r = app
        .notification()
        .builder()
        .id(id)
        .title(text)
        .body(body)
        .show();
    log(&format!("notification {id} for {hub} {item_id}: {r:?}"));
    r.map_err(|e| e.to_string())
}

/// A click on notification `id`: the window comes forward with its item's card open, on the
/// item's own hub (just the window when the item is not known: a notification from an earlier
/// run).
fn notification_clicked(app: &AppHandle, id: Option<i32>) {
    let item = id.and_then(|id| app.state::<alerts::Registry>().item(id));
    #[cfg(debug_assertions)]
    probe::write(&format!(
        "[{}] notification {id:?} clicked: {:?}",
        probe::now_ms(),
        item.as_ref().map(|(_, i)| i)
    ));
    match item {
        Some((hub, item)) => open_item(app, &hub, &item),
        None => show_window(app),
    }
}

/// The item a notification click asked for, and its hub, until that hub's page takes it.
#[derive(Default)]
struct PendingOpen(Mutex<Option<(String, String)>>);

impl PendingOpen {
    fn set(&self, hub: &str, item: &str) {
        *self.0.lock().unwrap() = Some((hub.to_string(), item.to_string()));
    }

    /// The item waiting to be opened on `hub`; it stays until the page says it has opened it.
    fn peek(&self, hub: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(h, _)| h == hub)
            .map(|(_, i)| i.clone())
    }

    /// `hub`'s page has opened `item`: it is no longer waiting (unless a newer click replaced
    /// it).
    fn ack(&self, hub: &str, item: &str) {
        let mut p = self.0.lock().unwrap();
        if p.as_ref().is_some_and(|(h, i)| h == hub && i == item) {
            *p = None;
        }
    }
}

/// The page asks for the item to open: when told to, and once it has its first state, so a
/// click that came while the page was loading (or the hub was down) is not lost. It stays
/// until [`ack_pending_open`]: a page that goes away before opening it leaves it for the next.
/// Only the page of the item's own hub gets it.
#[tauri::command]
fn take_pending_open(
    window: tauri::WebviewWindow,
    pending: tauri::State<'_, PendingOpen>,
) -> Option<String> {
    pending.peek(&page_hub(&window)?)
}

/// The page has opened `item` (from [`take_pending_open`]).
#[tauri::command]
fn ack_pending_open(
    window: tauri::WebviewWindow,
    pending: tauri::State<'_, PendingOpen>,
    item: String,
) {
    if let Some(hub) = page_hub(&window) {
        pending.ack(&hub, &item);
    }
}

/// Brings the window forward with `hub`'s `item` card open, through the page's own way in (the
/// alert banner's Open), switching the main window to that hub first if need be. A closed or
/// unknown item leaves the list on screen.
fn open_item(app: &AppHandle, hub: &str, item: &str) {
    if !alerts::valid_item_id(item) || app.state::<Hubs>().list().key(hub).is_none() {
        show_window(app);
        return;
    }
    app.state::<PendingOpen>().set(hub, item);
    // Its tab comes forward (opened if it was closed); a page that has just loaded takes it
    // once it has its first state.
    open_hub(app, hub, true);
    if let Some(w) = window_for(app, hub) {
        // A page that is not ready yet takes it when it is.
        let _ = w.eval("if (typeof window.mcPendingOpen === 'function') window.mcPendingOpen();");
    }
}

// ---------------------------------------------------------------------------------------------
// Counts in the menu bar and the Dock

/// One hub's part of the counts, from its `/state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Count {
    urgent: i64,
    /// The channel is off or an event is stuck.
    problem: bool,
}

fn read_count(body: &[u8]) -> Count {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let urgent = v["header"]["urgent"].as_i64().unwrap_or(0);
    let stuck = v["stuck"].as_array().is_some_and(|a| !a.is_empty());
    let off = v["channel"]["state"].as_str() == Some("off") || v["channel"].as_str() == Some("off");
    Count {
        urgent,
        problem: stuck || off,
    }
}

/// The menu bar's text and the Dock badge from every hub's count (`None`: it did not answer):
/// the urgent total across the hubs that answered (blank at zero), "!" when any of them has
/// the channel off or an event stuck, "–" when none answered.
fn total(counts: &[Option<Count>]) -> (String, Option<i64>) {
    let up: Vec<Count> = counts.iter().flatten().copied().collect();
    if up.is_empty() {
        return ("–".to_string(), None);
    }
    let urgent: i64 = up.iter().map(|c| c.urgent).sum();
    let mut t = if urgent > 0 {
        urgent.to_string()
    } else {
        String::new()
    };
    if up.iter().any(|c| c.problem) {
        t.push('!');
    }
    (t, (urgent > 0).then_some(urgent))
}

/// One hub's count as its menu entry shows it, after its label: its urgent items ("" at
/// zero), "!" when its channel is off or an event is stuck, "–" when it did not answer.
fn count_text(count: Option<Count>) -> String {
    match count {
        None => "–".to_string(),
        Some(c) => {
            let mut t = if c.urgent > 0 {
                c.urgent.to_string()
            } else {
                String::new()
            };
            if c.problem {
                t.push('!');
            }
            t
        }
    }
}

/// A hub's menu entry: its label, then its count when there is one to show.
pub(crate) fn hub_entry(label: &str, count: &str) -> String {
    if count.is_empty() {
        label.to_string()
    } else {
        format!("{label}  {count}")
    }
}

/// Every hub's count text as the menus last showed it, by key (the local hub's too).
#[derive(Default)]
pub(crate) struct CountTexts(pub(crate) Mutex<HashMap<String, String>>);

/// How often a remote hub's `/state` is read for the counts: often enough for a count, far
/// less than the local hub's 2 s (each read is an HTTPS request across the tailnet).
const REMOTE_COUNT_EVERY: Duration = Duration::from_secs(10);

/// Each remote hub's last count (`None`: it did not answer), kept by [`remote_counts_loop`].
#[derive(Default)]
struct RemoteCounts(Mutex<HashMap<String, Option<Count>>>);

/// Reads each remote hub's `/state` every [`REMOTE_COUNT_EVERY`], with its token.
fn remote_counts_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            let hubs = app.state::<Hubs>();
            let list = hubs.list();
            let mut fresh = HashMap::new();
            for r in &list.remotes {
                let count = match hubs.token(&r.key) {
                    Some(t) => {
                        let sent = remote::request(&r.host, Some(&t), "GET", "/state", None, &[]);
                        match within(DEADLINE, sent).await {
                            Ok(a) if a.status == 200 => Some(read_count(&a.body)),
                            _ => None,
                        }
                    }
                    None => None,
                };
                fresh.insert(r.key.clone(), count);
            }
            *app.state::<RemoteCounts>().0.lock().unwrap() = fresh;
            tokio::time::sleep(REMOTE_COUNT_EVERY).await;
        }
    });
}

/// The menu bar's text and the Dock badge, every 2 s: the local hub's `/state` read then, and
/// each remote hub's last count ([`total`]).
fn counts_loop(app: AppHandle, tray: Option<TrayIcon>) {
    tauri::async_runtime::spawn(async move {
        let mut last: Option<String> = None;
        loop {
            let local = match http::request(&socket(), "GET", "/state", None, &[]).await {
                Ok(r) if r.status == 200 => Some(read_count(&r.body)),
                _ => None,
            };
            let mut counts = vec![local];
            let mut texts = HashMap::from([(hubs::LOCAL.to_string(), count_text(local))]);
            let mut titles =
                HashMap::from([(hubs::LOCAL.to_string(), tab_title(app_name(), local))]);
            {
                let remotes = app.state::<RemoteCounts>();
                let remotes = remotes.0.lock().unwrap();
                let list = app.state::<Hubs>().list();
                for r in &list.remotes {
                    let c = remotes.get(&r.key).copied().flatten();
                    counts.push(c);
                    texts.insert(r.key.clone(), count_text(c));
                    titles.insert(r.key.clone(), tab_title(&r.label, c));
                }
            }
            // Each open hub's tab carries its count: set again when one changes.
            let retitle = {
                let shown = app.state::<TabTitles>();
                let mut shown = shown.0.lock().unwrap();
                let changed = *shown != titles;
                *shown = titles;
                changed
            };
            if retitle {
                let h = app.clone();
                let _ = app.run_on_main_thread(move || retitle_tabs(&h));
            }
            // A tab torn out since the last tick shows its bar (there is no event for it).
            let h = app.clone();
            let _ = app.run_on_main_thread(move || keep_bars(&h));
            // Each hub's count is in the menus: build them again when one of them changes.
            let changed = {
                let shown = app.state::<CountTexts>();
                let mut shown = shown.0.lock().unwrap();
                let changed = *shown != texts;
                *shown = texts;
                changed
            };
            if changed {
                let h = app.clone();
                let _ = app.run_on_main_thread(move || menu::refresh(&h));
            }
            let (title, badge) = total(&counts);
            if last.as_deref() != Some(title.as_str()) {
                log(&format!("menu bar: {title:?}, badge {badge:?}"));
                #[cfg(debug_assertions)]
                probe::write(&format!("menu bar {title:?}"));
                if let Some(tray) = &tray {
                    let _ = tray.set_title(Some(title.as_str()));
                }
                if let Some(w) = main_window(&app) {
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
    if let Some(w) = main_window(app) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// The menu-bar icon: the settings' face, else the built-in mark. A face that cannot be read
/// as a picture is logged and the mark used.
/// The menu-bar item, once it exists (none in probe mode), so its menu can be built again.
#[derive(Default)]
struct TrayHold(Mutex<Option<TrayIcon>>);

/// What the menu-bar menu keeps across rebuilds: the shortcut's failure line, and whether Show
/// carries the shortcut.
#[derive(Default)]
struct TrayParts {
    failed: Option<String>,
    accel: bool,
}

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
        .manage(TrayHold::default())
        .manage(HubWindows::default())
        .manage(TabTitles::default())
        .manage(RemoteCounts::default())
        .manage(CountTexts::default())
        .register_asynchronous_uri_scheme_protocol("mc", |ctx, req, responder| {
            let app = ctx.app_handle().clone();
            // Which webview asked: its hub decides where the request may go.
            let label = ctx.webview_label().to_string();
            tauri::async_runtime::spawn(async move {
                responder.respond(forward(&app, &label, req).await);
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
            // The hubs, as the list has them (the local hub alone at first).
            app.manage(Hubs::load(hubs::path(&handle)));
            // Probe mode (tests) shows nothing: no Dock icon, no menu bar item, hidden windows.
            if probing {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }
            // The tab bar's "+", before any hub window: AppKit gives a tab bar its "+" (or not)
            // when the bar is made.
            if let Some(mtm) = objc2::MainThreadMarker::new() {
                let h = handle.clone();
                let plus = tabs::install_plus(mtm, move || plus_pressed(&h));
                log(&format!("the tab bar's +: {plus}"));
                #[cfg(debug_assertions)]
                probe::write(&format!("plus installed {plus}"));
            }
            // The hubs open when the app last ran come back as tabs, the one in front selected
            // (a remote hub on a Mac that cannot keep its page apart is refused). None left:
            // the local hub.
            let front = app.state::<Hubs>().main();
            for key in app.state::<Hubs>().open() {
                open_hub(&handle, &key, false);
            }
            if app.state::<HubWindows>().len() == 0 {
                open_hub(&handle, hubs::LOCAL, false);
            }
            match window_for(&handle, &front) {
                Some(w) if tabbing() => tabs::select(&w),
                Some(_) => {}
                None => {
                    if let Some(first) = app.state::<HubWindows>().hubs().first() {
                        set_front(&handle, first);
                    }
                }
            }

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
            probe::write(&format!("shortcut {}: {registered:?}", shortcut::SHOW));

            app.manage(TrayParts {
                failed: shortcut::failure_line(&registered),
                accel: registered.is_ok(),
            });
            // The menu bar again, now that the hubs are known (its Window menu lists them).
            menu::refresh(&handle);
            let tray = if probing {
                None
            } else {
                let tray = TrayIconBuilder::with_id("mc")
                    .icon(tray_icon()?)
                    .title("…")
                    .tooltip(app_name())
                    .menu(&menu::tray(&handle)?)
                    .show_menu_on_left_click(true)
                    .on_menu_event(|app, e| match e.id().as_ref() {
                        "show" => show_window(app),
                        "quit" => app.exit(0),
                        _ => {}
                    })
                    .build(app)?;
                *app.state::<TrayHold>().0.lock().unwrap() = Some(tray.clone());
                Some(tray)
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
            remote_counts_loop(handle.clone());
            #[cfg(debug_assertions)]
            probe::start(handle);
            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => close_requested(window, api),
            tauri::WindowEvent::Destroyed => hub_window_gone(window.app_handle(), window.label()),
            // The tab or window the user is in is the hub in front.
            tauri::WindowEvent::Focused(true) => {
                if let Some(hub) = hub_of(window.app_handle(), window.label()) {
                    set_front(window.app_handle(), &hub);
                }
                keep_bars(window.app_handle());
            }
            _ => {}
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
    fn a_pending_open_stays_until_its_hubs_page_has_opened_it() {
        let l = hubs::LOCAL;
        let h = "h0123456789abcdef";
        let p = PendingOpen::default();
        assert_eq!(p.peek(l), None);
        p.set(l, "Q-2");
        // Taken by a page that then went away: still there for the next.
        assert_eq!(p.peek(l).as_deref(), Some("Q-2"));
        assert_eq!(p.peek(l).as_deref(), Some("Q-2"));
        // Another hub's page never gets it, nor acks it.
        assert_eq!(p.peek(h), None);
        p.ack(h, "Q-2");
        assert_eq!(p.peek(l).as_deref(), Some("Q-2"));
        // An ack for another item (an older click) leaves it.
        p.ack(l, "Q-1");
        assert_eq!(p.peek(l).as_deref(), Some("Q-2"));
        // A newer click replaces it; the older one's ack does not clear the newer.
        p.set(h, "R-3");
        p.ack(l, "Q-2");
        assert_eq!(p.peek(h).as_deref(), Some("R-3"));
        assert_eq!(p.peek(l), None);
        p.ack(h, "R-3");
        assert_eq!(p.peek(h), None);
    }

    #[test]
    fn the_menu_bar_shows_the_total_of_every_hub_that_answered() {
        let c = |urgent, problem| Some(Count { urgent, problem });
        assert_eq!(total(&[c(2, false)]), ("2".into(), Some(2)));
        assert_eq!(total(&[c(0, false)]), (String::new(), None));
        assert_eq!(total(&[c(0, true)]), ("!".into(), None));
        assert_eq!(total(&[None]), ("–".into(), None));
        // A quiet hub's urgent items count too; a hub that is down adds nothing.
        assert_eq!(
            total(&[c(1, false), c(3, false), None]),
            ("4".into(), Some(4))
        );
        assert_eq!(total(&[None, c(1, true)]), ("1!".into(), Some(1)));
        assert_eq!(total(&[None, None]), ("–".into(), None));
    }

    #[test]
    fn each_hubs_menu_entry_carries_its_own_count() {
        let c = |urgent, problem| Some(Count { urgent, problem });
        assert_eq!(count_text(c(2, false)), "2");
        assert_eq!(count_text(c(2, true)), "2!");
        assert_eq!(count_text(c(0, true)), "!");
        assert_eq!(count_text(c(0, false)), "");
        assert_eq!(count_text(None), "–");
        assert_eq!(hub_entry("Work Control", "2!"), "Work Control  2!");
        assert_eq!(hub_entry("Work Control", ""), "Work Control");
    }

    #[test]
    fn the_window_is_titled_by_its_hub_alone_else_by_the_local_hub() {
        let name = |k: &str| match k {
            "localhost" => Some("Work Control".to_string()),
            "h1" => Some("Home Control".to_string()),
            _ => None,
        };
        let open = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            title_for(&open(&["h1"]), name, "Work Control"),
            "Home Control"
        );
        assert_eq!(
            title_for(&open(&["localhost"]), name, "Work Control"),
            "Work Control"
        );
        assert_eq!(
            title_for(&open(&["h1", "localhost"]), name, "Work Control"),
            "Work Control"
        );
        assert_eq!(
            title_for(&open(&["h1", "h2"]), name, "Work Control"),
            "Work Control"
        );
        assert_eq!(
            title_for(&open(&["h9"]), name, "Work Control"),
            "Work Control"
        );
    }

    #[test]
    fn each_hubs_tab_carries_its_name_and_urgent_count() {
        let c = |urgent, problem| Some(Count { urgent, problem });
        assert_eq!(tab_title("Work", c(3, false)), "Work ● 3");
        assert_eq!(tab_title("Work", c(3, true)), "Work ● 3");
        assert_eq!(tab_title("Work", c(0, true)), "Work");
        assert_eq!(tab_title("Work", c(0, false)), "Work");
        assert_eq!(tab_title("Work", None), "Work");
    }

    #[test]
    fn the_hub_windows_know_their_hubs_and_who_is_closing() {
        let w = HubWindows::default();
        w.add("hub-localhost", "localhost");
        w.add("hub-h1", "h1");
        assert_eq!(w.hub("hub-h1").as_deref(), Some("h1"));
        assert_eq!(w.label_of("localhost").as_deref(), Some("hub-localhost"));
        assert_eq!(w.hubs(), vec!["localhost", "h1"]);
        assert_eq!(w.len(), 2);
        // A window that goes without the user closing it (the app quitting) was not closing.
        assert_eq!(w.remove("hub-localhost").as_deref(), Some("localhost"));
        assert!(!w.was_closing("hub-localhost"));
        w.closing("hub-h1");
        assert_eq!(w.remove("hub-h1").as_deref(), Some("h1"));
        assert!(w.was_closing("hub-h1"));
        assert!(!w.was_closing("hub-h1"));
        assert_eq!(w.len(), 0);
        assert_eq!(label_for("h1"), "hub-h1");
    }

    #[test]
    fn a_count_is_read_from_a_state() {
        let s = br#"{"header":{"urgent":3},"stuck":[],"channel":{"state":"live"}}"#;
        assert_eq!(
            read_count(s),
            Count {
                urgent: 3,
                problem: false
            }
        );
        let s = br#"{"header":{"urgent":0},"stuck":[{"id":1}],"channel":null}"#;
        assert_eq!(
            read_count(s),
            Count {
                urgent: 0,
                problem: true
            }
        );
        let s = br#"{"header":{"urgent":1},"channel":{"state":"off"}}"#;
        assert_eq!(
            read_count(s),
            Count {
                urgent: 1,
                problem: true
            }
        );
    }

    #[test]
    fn a_remote_hub_gets_its_own_store_or_is_refused_never_the_shared_one() {
        let k = hubs::key_for("a.tail1.ts.net");
        assert_eq!(store_for(hubs::LOCAL, || false), Ok(None));
        assert_eq!(store_for(&k, || true), Ok(profile_for(&k)));
        assert!(store_for(&k, || true).unwrap().is_some());
        let old = store_for(&k, || false).unwrap_err();
        assert!(old.contains("macOS 14") && old.contains(&k), "{old}");
        for bad in ["hzz", "h0123", "work", ""] {
            let e = store_for(bad, || true).unwrap_err();
            assert!(e.contains("no data store"), "{bad}: {e}");
        }
    }

    #[test]
    fn the_macos_version_is_read_by_its_major_number() {
        assert_eq!(major_of("14.6.1\n"), Some(14));
        assert_eq!(major_of("27.2.1"), Some(27));
        assert_eq!(major_of("13"), Some(13));
        assert_eq!(major_of(""), None);
        assert_eq!(major_of("x.1"), None);
    }

    #[test]
    fn each_remote_hub_has_a_data_store_of_its_own_and_the_local_one_the_default() {
        assert_eq!(profile_for(hubs::LOCAL), None);
        let a = profile_for(&hubs::key_for("a.tail1.ts.net")).unwrap();
        let b = profile_for(&hubs::key_for("b.tail1.ts.net")).unwrap();
        assert_ne!(a, b);
        assert_eq!(a, profile_for(&hubs::key_for("a.tail1.ts.net")).unwrap());
        assert_eq!(&a[..8], b"mc-hub\0\0");
        assert_eq!(profile_for("hzz"), None);
    }

    #[test]
    fn a_hubs_page_is_its_own_origin_and_the_local_one_is_unchanged() {
        assert_eq!(page_url(hubs::LOCAL).as_str(), "mc://localhost/");
        assert_eq!(
            page_url("h0123456789abcdef").as_str(),
            "mc://h0123456789abcdef/"
        );
    }
}
