//! The settings the window takes from `mc`'s settings file (src/config.rs): where the store is,
//! the app's name, the face (the menu-bar icon), the link hosts and the message sound. That file is how the window
//! finds the store when it is started from the Dock, with no environment.
//!
//! - Where the file is, as `mc`: `MC_CONFIG` names it (`none`: no file); unset,
//!   `$HOME/.config/mission-control/config.toml` if it exists.
//! - `MC_STATE_DIR` is over the file's `state_dir`, as in `mc` (the window check uses it).
//! - The other fields of the file are `mc`'s; the window reads past them. `mc` checks the
//!   whole file (`mc check`, `mc config`); here a mistake in a field the window uses (or a file
//!   that is not TOML) is shown in the window, in words, instead of the page.
//!
//! The defaults are `mc`'s; a test keeps them the same as src/config.rs.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

pub const CONFIG_ENV: &str = "MC_CONFIG";
pub const DEFAULT_FILE: &str = ".config/mission-control/config.toml";
pub const DEFAULT_STATE_DIR: &str = ".local/share/mission-control";
pub const DEFAULT_APP_NAME: &str = "Mission Control";
pub const DEFAULT_LINK_HOSTS: &[&str] = &[
    "linear.app",
    "github.com",
    "slack.com",
    "google.com",
    "claude.ai",
];
const NAME_MAX: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The file read, if any.
    pub file: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub app_name: String,
    /// The menu-bar icon; `None`: the built-in mark.
    pub face: Option<PathBuf>,
    pub link_hosts: Vec<String>,
    /// The sound for a message from the agent; `None`: the Mac's alert sound. `mc` checks its
    /// kind and size; here it is only the path.
    pub message_sound: Option<PathBuf>,
}

/// The fields the window uses; the rest of the file is `mc`'s.
#[derive(Deserialize, Default)]
struct FileRaw {
    app_name: Option<String>,
    face: Option<String>,
    state_dir: Option<String>,
    link_hosts: Option<Vec<String>>,
    message_sound: Option<String>,
}

impl Settings {
    /// The defaults, with the store at `state_dir`.
    pub fn builtin(state_dir: PathBuf) -> Settings {
        Settings {
            file: None,
            state_dir,
            app_name: DEFAULT_APP_NAME.into(),
            face: None,
            link_hosts: DEFAULT_LINK_HOSTS.iter().map(|h| h.to_string()).collect(),
            message_sound: None,
        }
    }

    /// Reads the settings with `env` as the environment, and what is wrong with the file, in
    /// words, if anything. With a mistake, nothing of the file is used: the settings are the
    /// defaults (to carry on with: the title, the menu).
    pub fn load_with(env: &dyn Fn(&str) -> Option<String>) -> (Settings, Option<String>) {
        let get = |k: &str| env(k).filter(|v| !v.trim().is_empty());
        let home = get("HOME").map(PathBuf::from);
        let mut s = Settings::builtin(
            home.as_ref()
                .map(|h| h.join(DEFAULT_STATE_DIR))
                .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR)),
        );
        let file = match get(CONFIG_ENV) {
            Some(v) if v.trim() == "none" => None,
            Some(v) => Some(PathBuf::from(v.trim())),
            None => home
                .as_ref()
                .map(|h| h.join(DEFAULT_FILE))
                .filter(|p| p.exists()),
        };
        let mut wrong = None;
        if let Some(path) = &file {
            match std::fs::read_to_string(path) {
                Ok(text) => {
                    if let Err(why) = s.apply_file(&text, home.as_deref()) {
                        wrong = Some(format!("{}: {why}", path.display()));
                    }
                }
                Err(e) => wrong = Some(format!("{}: cannot be read ({e})", path.display())),
            }
            s.file = Some(path.clone());
        }
        if let Some(d) = get("MC_STATE_DIR") {
            s.state_dir = PathBuf::from(d);
        }
        (s, wrong)
    }

    fn apply_file(&mut self, text: &str, home: Option<&Path>) -> Result<(), String> {
        let raw: FileRaw = toml::from_str(text).map_err(|e| e.message().trim().to_string())?;
        // Checked whole before any of it is used.
        let app_name = raw.app_name.map(check_name).transpose()?;
        let face = raw
            .face
            .map(|f| expand(&f, home).map_err(|why| format!("face {why}")))
            .transpose()?;
        let state_dir = raw
            .state_dir
            .map(|d| expand(&d, home).map_err(|why| format!("state_dir {why}")))
            .transpose()?;
        let link_hosts = raw.link_hosts.map(check_link_hosts).transpose()?;
        let message_sound = raw
            .message_sound
            .map(|f| expand(&f, home).map_err(|why| format!("message_sound {why}")))
            .transpose()?;
        if let Some(v) = app_name {
            self.app_name = v;
        }
        if face.is_some() {
            self.face = face;
        }
        if let Some(v) = state_dir {
            self.state_dir = v;
        }
        if let Some(v) = link_hosts {
            self.link_hosts = v;
        }
        if message_sound.is_some() {
            self.message_sound = message_sound;
        }
        Ok(())
    }
}

fn check_name(s: String) -> Result<String, String> {
    let n = s.chars().count();
    if n == 0 || s.trim().is_empty() || n > NAME_MAX || s.chars().any(char::is_control) {
        return Err(format!(
            "app_name must be 1 to {NAME_MAX} characters with no control characters"
        ));
    }
    Ok(s)
}

fn check_link_hosts(hosts: Vec<String>) -> Result<Vec<String>, String> {
    for h in &hosts {
        let ok = (1..=253).contains(&h.len())
            && h.split('.').all(|l| {
                (1..=63).contains(&l.len())
                    && l.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && !l.starts_with('-')
                    && !l.ends_with('-')
            });
        if !ok {
            return Err(format!("link_hosts: {h:?} is not a host name"));
        }
    }
    Ok(hosts)
}

/// `~/` at the start is the home folder; the result must be absolute (as `mc`).
fn expand(raw: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let p = match raw.strip_prefix("~/") {
        Some(rest) => home
            .map(|h| h.join(rest))
            .ok_or_else(|| "starts with ~/ but HOME is not set".to_string())?,
        None => PathBuf::from(raw),
    };
    if !p.is_absolute() {
        return Err("must be an absolute path (or start with ~/)".into());
    }
    Ok(p)
}

static LOADED: OnceLock<(Settings, Option<String>)> = OnceLock::new();

/// This process's settings, read once from the real environment, and what was wrong with the
/// file, if anything.
pub fn get() -> &'static (Settings, Option<String>) {
    LOADED.get_or_init(|| {
        let (s, wrong) = Settings::load_with(&|k| std::env::var(k).ok());
        if let Some(why) = &wrong {
            eprintln!("mc-window: the settings file: {why}");
        }
        (s, wrong)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings, which must have no mistake.
    fn ok(e: &dyn Fn(&str) -> Option<String>) -> Settings {
        let (s, wrong) = Settings::load_with(e);
        assert_eq!(wrong, None);
        s
    }

    fn env<'a>(pairs: &'a [(&'a str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
    }

    #[test]
    fn with_no_file_the_defaults_are_mcs() {
        let home = tempfile_dir();
        let e = [("HOME", home.display().to_string())];
        let s = ok(&env(&e));
        assert_eq!(
            s,
            Settings::builtin(home.join(".local/share/mission-control"))
        );
        // The same defaults as src/config.rs.
        let src = include_str!("../../src/config.rs");
        for (name, v) in [
            ("CONFIG_ENV", CONFIG_ENV),
            ("DEFAULT_FILE", DEFAULT_FILE),
            ("DEFAULT_STATE_DIR", DEFAULT_STATE_DIR),
            ("DEFAULT_APP_NAME", DEFAULT_APP_NAME),
        ] {
            let line = format!("pub const {name}: &str = {v:?};");
            assert!(src.contains(&line), "src/config.rs has no {line}");
        }
        let start = "pub const DEFAULT_LINK_HOSTS: &[&str] = &[";
        let i = src.find(start).unwrap() + start.len();
        let list: Vec<&str> = src[i..i + src[i..].find(']').unwrap()]
            .split('"')
            .skip(1)
            .step_by(2)
            .collect();
        assert_eq!(list, DEFAULT_LINK_HOSTS);
    }

    #[test]
    fn the_file_names_the_store_the_name_the_face_and_the_hosts() {
        let home = tempfile_dir();
        let file = home.join("c.toml");
        std::fs::write(
            &file,
            "agent_name = \"Ada\"\napp_name = \"Work Control\"\nface = \"~/f.png\"\n\
             state_dir = \"~/s\"\nlink_hosts = [\"example.org\"]\naccent = \"violet\"\n",
        )
        .unwrap();
        let e = [
            ("HOME", home.display().to_string()),
            ("MC_CONFIG", file.display().to_string()),
        ];
        let s = ok(&env(&e));
        assert_eq!(s.file.as_deref(), Some(file.as_path()));
        assert_eq!(s.app_name, "Work Control");
        assert_eq!(s.face, Some(home.join("f.png")));
        assert_eq!(s.state_dir, home.join("s"));
        assert_eq!(s.link_hosts, ["example.org"]);
        // MC_STATE_DIR is over the file.
        let e = [
            ("HOME", home.display().to_string()),
            ("MC_CONFIG", file.display().to_string()),
            ("MC_STATE_DIR", "/elsewhere".to_string()),
        ];
        assert_eq!(ok(&env(&e)).state_dir, PathBuf::from("/elsewhere"));
        // The default place is read when MC_CONFIG is unset, and `none` reads nothing.
        std::fs::create_dir_all(home.join(".config/mission-control")).unwrap();
        std::fs::copy(&file, home.join(DEFAULT_FILE)).unwrap();
        let e = [("HOME", home.display().to_string())];
        assert_eq!(ok(&env(&e)).app_name, "Work Control");
        let e = [
            ("HOME", home.display().to_string()),
            ("MC_CONFIG", "none".to_string()),
        ];
        assert_eq!(ok(&env(&e)).app_name, DEFAULT_APP_NAME);
    }

    #[test]
    fn the_message_sound_is_read_and_expanded() {
        let home = tempfile_dir();
        let file = home.join("c.toml");
        for (text, want) in [
            (
                "message_sound = \"~/sounds/chirp.wav\"\n",
                Some(home.join("sounds/chirp.wav")),
            ),
            (
                "message_sound = \"/s/chirp.aiff\"\n",
                Some(PathBuf::from("/s/chirp.aiff")),
            ),
            ("app_name = \"A\"\n", None),
        ] {
            std::fs::write(&file, text).unwrap();
            let e = [
                ("HOME", home.display().to_string()),
                ("MC_CONFIG", file.display().to_string()),
            ];
            assert_eq!(ok(&env(&e)).message_sound, want, "{text:?}");
        }
        std::fs::write(&file, "message_sound = \"chirp.wav\"\n").unwrap();
        let e = [
            ("HOME", home.display().to_string()),
            ("MC_CONFIG", file.display().to_string()),
        ];
        let (s, why) = Settings::load_with(&env(&e));
        assert!(
            why.unwrap()
                .contains("message_sound must be an absolute path"),
            "a relative path is a mistake"
        );
        assert_eq!(s.message_sound, None);
    }

    #[test]
    fn a_mistake_is_said_and_the_defaults_kept() {
        let home = tempfile_dir();
        for (text, says) in [
            ("app_name = \"\"\n", "app_name must be"),
            ("app_name = 3\n", "invalid type"),
            ("link_hosts = [\"https://x.org\"]\n", "not a host name"),
            (
                "state_dir = \"rel\"\n",
                "state_dir must be an absolute path",
            ),
            (
                "app_name = \"A\"\nface = \"f.png\"\n",
                "face must be an absolute path",
            ),
            ("not toml", ""),
        ] {
            let file = home.join("bad.toml");
            std::fs::write(&file, text).unwrap();
            let e = [
                ("HOME", home.display().to_string()),
                ("MC_CONFIG", file.display().to_string()),
            ];
            let (s, why) = Settings::load_with(&env(&e));
            let why = why.unwrap();
            assert!(
                why.starts_with(&file.display().to_string()) && why.contains(says),
                "{text:?}: {why}"
            );
            assert_eq!(
                s.app_name, DEFAULT_APP_NAME,
                "{text:?}: nothing of a bad file is used"
            );
        }
        let e = [
            ("HOME", home.display().to_string()),
            ("MC_CONFIG", home.join("missing.toml").display().to_string()),
        ];
        let (_, why) = Settings::load_with(&env(&e));
        let why = why.unwrap();
        assert!(why.contains("cannot be read"), "{why}");
    }

    /// A new empty folder under the OS temp folder (no tempfile crate here).
    fn tempfile_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "mcw-settings-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}
