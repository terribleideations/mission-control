//! The sound for a message from the agent (slice 12). The page decides when (one per burst,
//! none for the thread on screen in the focused window, none for the user's own) and calls
//! [`play_sound`]; the page knows nothing of the switch.
//!
//! - "Sound for messages", a check item in the menu-bar menu beside Show and Quit, turns it off
//!   and on. The choice is kept in the app's own prefs file in its app-support folder
//!   (`prefs.json`, `{"sound": true}`), on at first. A missing or unreadable file means on; the
//!   app never stops for it.
//! - With `message_sound` in the settings file, that file plays through `/usr/bin/afplay` (a
//!   program start, so it comes a little late, at the Mac's output volume). Otherwise the Mac's
//!   own alert sound, `NSBeep()`, on the main thread (at the alert volume).
//! - Probe mode plays nothing: it logs "sound off", "sound file <path>" or "sound beep", and
//!   keeps the prefs file in the probe folder, never the app's own.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::menu::CheckMenuItem;
use tauri::{AppHandle, Manager, Runtime, Wry};

/// The menu-bar menu's check item.
pub const MENU_ID: &str = "mc-sound";
pub const MENU_TITLE: &str = "Sound for messages";
const PREFS_FILE: &str = "prefs.json";

#[derive(Serialize, Deserialize)]
struct Prefs {
    sound: bool,
}

/// Whether the sound is on, from the prefs file at `path`: on unless the file says off. A
/// missing, unreadable or garbled file means on.
pub fn read_on(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Prefs>(&b).ok())
        .is_none_or(|p| p.sound)
}

/// Keeps the choice in the prefs file at `path` (its folder made if need be). A failure is
/// logged; the choice still holds for this run.
pub fn write_on(path: &Path, on: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_vec(&Prefs { sound: on }).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The switch, kept in the app's state.
pub struct Sound {
    on: AtomicBool,
    /// The prefs file; `None` when the app-support folder is not known (the choice then lasts
    /// this run only).
    prefs: Option<PathBuf>,
    /// The menu-bar menu's check item (none in probe mode, which has no menu-bar item).
    item: Mutex<Option<CheckMenuItem<Wry>>>,
}

impl Sound {
    /// The switch as the prefs file at `prefs` has it.
    pub fn load(prefs: Option<PathBuf>) -> Sound {
        let on = prefs.as_deref().is_none_or(read_on);
        Sound {
            on: AtomicBool::new(on),
            prefs,
            item: Mutex::new(None),
        }
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// The menu's check item, to keep its tick in step.
    pub fn set_item(&self, item: CheckMenuItem<Wry>) {
        *self.item.lock().unwrap() = Some(item);
    }
}

/// Where the prefs file is: the probe folder in probe mode, else the app's app-support folder.
pub fn prefs_path(app: &AppHandle) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::probe::folder() {
        return Some(dir.join(PREFS_FILE));
    }
    app.path().app_data_dir().ok().map(|d| d.join(PREFS_FILE))
}

/// "Sound for messages" was chosen: the switch flips, the prefs file keeps it, and the menu's
/// tick follows.
pub fn toggle<R: Runtime>(app: &AppHandle<R>) {
    let Some(s) = app.try_state::<Sound>() else {
        return;
    };
    let on = !s.on.fetch_xor(true, Ordering::SeqCst);
    if let Some(p) = &s.prefs
        && let Err(e) = write_on(p, on)
    {
        crate::log(&format!("sound prefs {}: {e}", p.display()));
    }
    if let Some(item) = s.item.lock().unwrap().as_ref() {
        let _ = item.set_checked(on);
    }
    #[cfg(debug_assertions)]
    crate::probe::write(&format!(
        "sound for messages {}",
        if on { "on" } else { "off" }
    ));
}

/// What a call to [`play_sound`] does, by the switch and the settings.
#[derive(Debug, PartialEq)]
pub enum Play<'a> {
    Off,
    File(&'a Path),
    Beep,
}

pub fn choose(on: bool, file: Option<&Path>) -> Play<'_> {
    match (on, file) {
        (false, _) => Play::Off,
        (true, Some(f)) => Play::File(f),
        (true, None) => Play::Beep,
    }
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    fn NSBeep();
}

/// A message from the agent arrived (the page's call). Nothing when the switch is off, and
/// nothing from a page whose hub is not showing (slice 16: a quiet hub makes no sound).
#[tauri::command]
pub fn play_sound(app: AppHandle, window: tauri::WebviewWindow) {
    if !crate::page_showing(&window, "sound") {
        return;
    }
    let on = app.try_state::<Sound>().is_none_or(|s| s.is_on());
    let play = choose(on, crate::settings::get().0.message_sound.as_deref());
    #[cfg(debug_assertions)]
    if crate::probe::on() {
        crate::probe::write(&match &play {
            Play::Off => "sound off".to_string(),
            Play::File(f) => format!("sound file {}", f.display()),
            Play::Beep => "sound beep".to_string(),
        });
        return;
    }
    match play {
        Play::Off => {}
        Play::File(f) => match std::process::Command::new("/usr/bin/afplay").arg(f).spawn() {
            // Reaped on its own thread, so it leaves no zombie.
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => crate::log(&format!("afplay {}: {e}", f.display())),
        },
        Play::Beep => {
            // AppKit's own alert sound, on the main thread.
            let _ = app.run_on_main_thread(|| unsafe { NSBeep() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        use std::sync::atomic::AtomicU32;
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "mcw-sound-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_missing_or_unreadable_prefs_file_means_on() {
        let d = folder();
        let p = d.join(PREFS_FILE);
        assert!(read_on(&p), "missing");
        std::fs::write(&p, b"not json").unwrap();
        assert!(read_on(&p), "garbled");
        std::fs::write(&p, b"{\"other\": 1}").unwrap();
        assert!(read_on(&p), "no sound key");
        // A folder in the file's place cannot be read as one.
        let q = d.join("dir.json");
        std::fs::create_dir_all(&q).unwrap();
        assert!(read_on(&q), "unreadable");
        assert!(Sound::load(Some(q)).is_on());
        assert!(Sound::load(None).is_on());
    }

    #[test]
    fn the_choice_is_kept_in_the_prefs_file() {
        let d = folder();
        let p = d.join("sub").join(PREFS_FILE);
        write_on(&p, false).unwrap();
        assert!(!read_on(&p));
        assert!(!Sound::load(Some(p.clone())).is_on());
        write_on(&p, true).unwrap();
        assert!(read_on(&p));
        // A file that cannot be written says so, and nothing panics.
        let blocked = d.join("file");
        std::fs::write(&blocked, b"x").unwrap();
        assert!(write_on(&blocked.join(PREFS_FILE), false).is_err());
    }

    #[test]
    fn off_plays_nothing_else_the_file_or_the_beep() {
        let f = Path::new("/s/chirp.wav");
        assert_eq!(choose(false, Some(f)), Play::Off);
        assert_eq!(choose(false, None), Play::Off);
        assert_eq!(choose(true, Some(f)), Play::File(f));
        assert_eq!(choose(true, None), Play::Beep);
    }
}
