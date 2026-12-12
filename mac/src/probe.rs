//! Probe mode, for tests, in debug builds only (the release app has none of this). With
//! `MCW_PROBE_DIR` set, the app shows nothing: the window stays hidden (`show_window` only
//! records that it was asked), there is no menu bar item and no Dock icon, and notifications
//! and opened links are written to `<dir>/probe.log` instead.
//!
//! - `<dir>/cmd.js` is run in the page (then deleted);
//! - `<dir>/wcmd` holds a window's label, a newline, then JS run in that window (a hub's own
//!   window; then deleted);
//! - `<dir>/close` holds a window's label: the window is closed as by its close button (then
//!   deleted);
//! - `<dir>/plus` presses the tab bar's "+" as AppKit would (then deleted; the menu it would
//!   show is logged);
//! - `<dir>/tabs` logs each hub window: its tab group's size, its tab's title, whether the tab
//!   bar shows and whether it is visible, then whether its tab bar has its "+" (`newtab`)
//!   (then deleted);
//! - `<dir>/tear` (a window's label) moves that hub's tab out into a window of its own, as the
//!   tab's menu does (then deleted);
//! - `<dir>/hide` hides the window (then is deleted);
//! - `<dir>/show` really shows the window (then is deleted; only with the user expecting it);
//! - `<dir>/click` holds a notification id: the app acts as if it were clicked (the window
//!   stays hidden, as above);
//! - `<dir>/menu` holds a menu item's id: the app acts as if it were chosen (`menu::chosen`,
//!   the menu event's own handler; `mc-sound` is the menu-bar menu's "Sound for messages");
//! - the sound's prefs file is `<dir>/prefs.json`, never the app's own ([`crate::sound`]);
//! - a page script may report text through the `probe` command, appended to `probe.log`.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use tauri::{AppHandle, Manager};

fn dir() -> Option<PathBuf> {
    std::env::var_os("MCW_PROBE_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

/// The probe folder, in probe mode.
pub fn folder() -> Option<PathBuf> {
    dir()
}

/// Probe mode is on.
pub fn on() -> bool {
    dir().is_some()
}

/// Milliseconds since the epoch, to line the app's records up with the page's (`Date.now()`).
pub fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

/// Appends a line to `probe.log`.
pub fn write(text: &str) {
    if let Some(dir) = dir()
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("probe.log"))
    {
        // One write per line: the app writes from several threads, and `writeln!` makes two
        // writes (the text, then the newline), so lines could run together.
        let _ = f.write_all(format!("{text}\n").as_bytes());
    }
}

#[tauri::command]
pub fn probe(text: String) {
    write(&text);
}

/// Watches the probe folder every 500 ms.
pub fn start(app: AppHandle) {
    let Some(dir) = dir() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let cmd = dir.join("cmd.js");
            if let Ok(js) = std::fs::read_to_string(&cmd) {
                let _ = std::fs::remove_file(&cmd);
                if let Some(w) = crate::main_window(&app) {
                    let _ = w.eval(js);
                }
            }
            if let Ok(text) = std::fs::read_to_string(dir.join("wcmd")) {
                let _ = std::fs::remove_file(dir.join("wcmd"));
                if let Some((label, js)) = text.split_once('\n')
                    && let Some(w) = app.get_webview_window(label.trim())
                {
                    let _ = w.eval(js);
                }
            }
            if let Ok(label) = std::fs::read_to_string(dir.join("close")) {
                let _ = std::fs::remove_file(dir.join("close"));
                if let Some(w) = app.get_webview_window(label.trim()) {
                    write(&format!("closing {}", label.trim()));
                    let _ = w.close();
                }
            }
            if std::fs::remove_file(dir.join("plus")).is_ok() {
                let _ = app.run_on_main_thread(|| {
                    if let Some(mtm) = objc2::MainThreadMarker::new() {
                        crate::tabs::press_plus(mtm);
                    }
                });
            }
            if let Ok(label) = std::fs::read_to_string(dir.join("tear")) {
                let _ = std::fs::remove_file(dir.join("tear"));
                if let Some(w) = app.get_webview_window(label.trim()) {
                    crate::tabs::tear_out(&w);
                    write(&format!("tore out {}", label.trim()));
                }
            }
            if std::fs::remove_file(dir.join("tabs")).is_ok() {
                let h = app.clone();
                let _ = app.run_on_main_thread(move || {
                    let hubs = h.state::<crate::HubWindows>().hubs();
                    for hub in hubs {
                        if let Some(w) = crate::window_for(&h, &hub) {
                            write(&format!(
                                "tabs {hub} group {} title {:?} bar {} visible {}",
                                crate::tabs::group_size(&w),
                                crate::tabs::title(&w),
                                crate::tabs::bar_visible(&w),
                                w.is_visible().unwrap_or(false)
                            ));
                        }
                    }
                    for hub in h.state::<crate::HubWindows>().hubs() {
                        if let Some(w) = crate::window_for(&h, &hub) {
                            write(&format!("newtab {hub} {}", crate::tabs::has_plus(&w)));
                        }
                    }
                    write("tabs end");
                });
            }
            if std::fs::remove_file(dir.join("hide")).is_ok()
                && let Some(w) = crate::main_window(&app)
            {
                let _ = w.hide();
                write("window hidden");
            }
            if std::fs::remove_file(dir.join("show")).is_ok() {
                write(&format!("[{}] show", now_ms()));
                let h = app.clone();
                let _ = app.run_on_main_thread(move || crate::really_show(&h));
            }
            if let Ok(id) = std::fs::read_to_string(dir.join("menu")) {
                let _ = std::fs::remove_file(dir.join("menu"));
                write(&format!("menu chosen {}", id.trim()));
                crate::menu::chosen(&app, id.trim());
            }
            if let Ok(id) = std::fs::read_to_string(dir.join("click")) {
                let _ = std::fs::remove_file(dir.join("click"));
                let id = id.trim().parse::<i32>().ok();
                let h = app.clone();
                let _ = app.run_on_main_thread(move || crate::notification_clicked(&h, id));
            }
        }
    });
}
