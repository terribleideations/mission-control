//! The settings file: `~/.config/mission-control/config.toml`, read by `mc`, the hub and the
//! window app. Every field is optional; a field left out takes its default.
//!
//! - Where the file is: `MC_CONFIG` names it (`none`: no file at all, as the tests use);
//!   unset, `$HOME/.config/mission-control/config.toml` if it exists.
//! - Which value wins: a command's flag, then the environment variable (only the fields that
//!   have one: [`ENV_VARS`]), then the file, then the default.
//! - A file with a mistake (bad TOML, an unknown key, a wrong type, a bad value) stops `mc` and
//!   the hub with `<file>:<line>: <what is wrong>`. It is never ignored.
//! - The file holds no secrets.
//!
//! The accent colour's shades are worked out here ([`Theme`]) and refused when too faint to
//! read on the page's backgrounds.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};
use toml::Spanned;

use crate::error::{Error, Result};

pub const CONFIG_ENV: &str = "MC_CONFIG";
/// The file's place under `$HOME` when `MC_CONFIG` is unset.
pub const DEFAULT_FILE: &str = ".config/mission-control/config.toml";
/// The store's place under `$HOME` when neither `MC_STATE_DIR` nor `state_dir` is set.
pub const DEFAULT_STATE_DIR: &str = ".local/share/mission-control";

pub const DEFAULT_AGENT_NAME: &str = "Chief of Staff";
pub const DEFAULT_APP_NAME: &str = "Mission Control";
/// The agent's session name by default, and the role value the store keeps for the agent.
pub const DEFAULT_SESSION: &str = "chief-of-staff";
pub const DEFAULT_PORT: u16 = 8740;
pub const DEFAULT_PHONE_PORT: u16 = 8741;
pub const DEFAULT_ACCENT: Rgb = Rgb(0x3e, 0xe0, 0x8f);
/// The hosts (and their subdomains) a labelled item link may go to, by default.
pub const DEFAULT_LINK_HOSTS: &[&str] = &[
    "linear.app",
    "github.com",
    "slack.com",
    "google.com",
    "claude.ai",
];
/// [`DEFAULT_LINK_HOSTS`] as the settings hold them.
pub fn default_link_hosts() -> Vec<String> {
    DEFAULT_LINK_HOSTS.iter().map(|h| h.to_string()).collect()
}

/// The longest agent or app name, in characters.
pub const NAME_MAX: usize = 40;
/// The smallest side, in pixels, of `face`.
pub const FACE_MIN: u32 = 32;
/// The smallest side, in pixels, of `icon` and `icon_maskable`; a face this large is also the
/// icon when `icon` is not set.
pub const ICON_MIN: u32 = 512;
pub const LINK_HOSTS_MAX: usize = 32;
/// The largest `message_sound`, in bytes (1 MiB).
pub const SOUND_MAX: u64 = 1024 * 1024;

/// The fields that have an environment variable, and its name. The others are file-only.
pub const ENV_VARS: &[(&str, &str)] = &[
    ("state_dir", "MC_STATE_DIR"),
    ("session", "MC_SESSION"),
    ("port", "MC_PORT"),
    ("phone_port", "MC_PHONE_PORT"),
    ("phone_host", "MC_PHONE_HOST"),
    ("tailscale_login", "MC_TAILSCALE_LOGIN"),
];

/// Where a setting's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Flag,
    Env,
    File,
    Default,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Flag => "flag",
            Source::Env => "env",
            Source::File => "file",
            Source::Default => "default",
        }
    }
}

/// Every setting, resolved.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The file read, if any.
    pub file: Option<PathBuf>,
    pub agent_name: String,
    pub app_name: String,
    /// A square PNG, [`FACE_MIN`] or larger: the avatar at every size, and the window app's
    /// menu-bar icon.
    pub face: Option<PathBuf>,
    /// The face's side in pixels, when a face is set.
    pub face_size: Option<u32>,
    /// A square PNG, [`ICON_MIN`] or larger: the phone app's icon, the window app's Dock icon
    /// and the picture on an empty screen. Unset: the face if it is [`ICON_MIN`] or larger,
    /// else the built-in mark ([`Settings::icon`]).
    pub icon: Option<PathBuf>,
    /// A square PNG, [`ICON_MIN`] or larger: the phone app's maskable icon.
    pub icon_maskable: Option<PathBuf>,
    pub accent: Rgb,
    pub state_dir: PathBuf,
    pub session: String,
    pub port: u16,
    pub phone_port: u16,
    pub phone_host: Option<String>,
    pub tailscale_login: Option<String>,
    pub link_hosts: Vec<String>,
    /// The window app's sound for a message from the agent: a WAV, AIFF, AIFC or CAF file, at
    /// most [`SOUND_MAX`] bytes. Unset: the Mac's own alert sound.
    pub message_sound: Option<PathBuf>,
    /// Where each field's value came from, by its name in the file.
    pub sources: BTreeMap<&'static str, Source>,
}

/// The file as written. Each value keeps its place, so a bad one is named by its line.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRaw {
    agent_name: Option<Spanned<String>>,
    app_name: Option<Spanned<String>>,
    face: Option<Spanned<String>>,
    icon: Option<Spanned<String>>,
    icon_maskable: Option<Spanned<String>>,
    accent: Option<Spanned<String>>,
    state_dir: Option<Spanned<String>>,
    session: Option<Spanned<String>>,
    port: Option<Spanned<i64>>,
    phone_port: Option<Spanned<i64>>,
    phone_host: Option<Spanned<String>>,
    tailscale_login: Option<Spanned<String>>,
    link_hosts: Option<Spanned<Vec<String>>>,
    message_sound: Option<Spanned<String>>,
}

/// The file being read: its path and text, to turn a byte offset into a line.
struct FileCtx<'a> {
    path: &'a Path,
    text: &'a str,
}

impl FileCtx<'_> {
    fn line(&self, offset: usize) -> usize {
        let end = offset.min(self.text.len());
        self.text.as_bytes()[..end]
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            + 1
    }
    fn err(&self, offset: usize, msg: impl std::fmt::Display) -> Error {
        Error::other(format!(
            "{}:{}: {msg}",
            self.path.display(),
            self.line(offset)
        ))
    }
    fn at<T>(&self, v: &Spanned<T>, msg: impl std::fmt::Display) -> Error {
        self.err(v.span().start, msg)
    }
}

impl Settings {
    /// The settings with no file and no environment, the store at `state_dir`.
    pub fn builtin(state_dir: PathBuf) -> Settings {
        let mut sources = BTreeMap::new();
        for f in FIELDS {
            sources.insert(*f, Source::Default);
        }
        Settings {
            file: None,
            agent_name: DEFAULT_AGENT_NAME.to_string(),
            app_name: DEFAULT_APP_NAME.to_string(),
            face: None,
            face_size: None,
            icon: None,
            icon_maskable: None,
            accent: DEFAULT_ACCENT,
            state_dir,
            session: DEFAULT_SESSION.to_string(),
            port: DEFAULT_PORT,
            phone_port: DEFAULT_PHONE_PORT,
            phone_host: None,
            tailscale_login: None,
            link_hosts: default_link_hosts(),
            message_sound: None,
            sources,
        }
    }

    /// The settings from the environment `env` gives (`mc` passes its [`crate::cli::Env`]) and
    /// the file it names.
    pub fn load_with(env: &dyn Fn(&str) -> Option<String>) -> Result<Settings> {
        // An empty or blank variable counts as unset, as it always has.
        let get = |k: &str| env(k).filter(|v| !v.trim().is_empty());
        let home = get("HOME").map(PathBuf::from);
        let file = match get(CONFIG_ENV) {
            Some(v) if v.trim() == "none" => None,
            Some(v) => Some(PathBuf::from(v.trim())),
            None => home
                .as_ref()
                .map(|h| h.join(DEFAULT_FILE))
                .filter(|p| p.exists()),
        };
        let default_state = home
            .as_ref()
            .map(|h| h.join(DEFAULT_STATE_DIR))
            .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR));
        let mut s = Settings::builtin(default_state);
        if let Some(path) = &file {
            let text = read_file(path)?;
            s.apply_file(path, &text, home.as_deref())?;
            s.file = Some(path.clone());
        }
        s.apply_env(&get)?;
        if s.phone_host.is_some() != s.tailscale_login.is_some() {
            return Err(Error::other(
                "set both phone_host and tailscale_login (MC_PHONE_HOST and \
                 MC_TAILSCALE_LOGIN) for phone access, or neither",
            ));
        }
        Ok(s)
    }

    fn apply_file(&mut self, path: &Path, text: &str, home: Option<&Path>) -> Result<()> {
        let ctx = FileCtx { path, text };
        let raw: FileRaw = toml::from_str(text).map_err(|e| {
            let at = e.span().map(|r| r.start).unwrap_or(0);
            ctx.err(at, e.message().trim())
        })?;
        if let Some(v) = raw.agent_name {
            self.agent_name = check_name(v.get_ref()).map_err(|why| ctx.at(&v, why))?;
            self.sources.insert("agent_name", Source::File);
        }
        if let Some(v) = raw.app_name {
            self.app_name = check_name(v.get_ref()).map_err(|why| ctx.at(&v, why))?;
            self.sources.insert("app_name", Source::File);
        }
        let picture = |v: &Spanned<String>, field: &str, min: u32| {
            let p = expand(v.get_ref(), home).map_err(|why| ctx.at(v, format!("{field} {why}")))?;
            let size = check_picture(&p, min).map_err(|why| ctx.at(v, format!("{field} {why}")))?;
            Ok::<_, Error>((p, size))
        };
        if let Some(v) = raw.face {
            let (p, size) = picture(&v, "face", FACE_MIN)?;
            self.face = Some(p);
            self.face_size = Some(size);
            self.sources.insert("face", Source::File);
        }
        if let Some(v) = raw.icon {
            self.icon = Some(picture(&v, "icon", ICON_MIN)?.0);
            self.sources.insert("icon", Source::File);
        }
        if let Some(v) = raw.icon_maskable {
            self.icon_maskable = Some(picture(&v, "icon_maskable", ICON_MIN)?.0);
            self.sources.insert("icon_maskable", Source::File);
        }
        if let Some(v) = raw.accent {
            let c = Rgb::parse(v.get_ref())
                .ok_or_else(|| ctx.at(&v, "accent must be a colour like \"#3ee08f\""))?;
            Theme::new(c).map_err(|why| ctx.at(&v, why))?;
            self.accent = c;
            self.sources.insert("accent", Source::File);
        }
        if let Some(v) = raw.state_dir {
            self.state_dir =
                expand(v.get_ref(), home).map_err(|why| ctx.at(&v, format!("state_dir {why}")))?;
            self.sources.insert("state_dir", Source::File);
        }
        if let Some(v) = raw.session {
            self.session = check_session(v.get_ref()).map_err(|why| ctx.at(&v, why))?;
            self.sources.insert("session", Source::File);
        }
        if let Some(v) = raw.port {
            self.port =
                check_port(*v.get_ref()).map_err(|why| ctx.at(&v, format!("port {why}")))?;
            self.sources.insert("port", Source::File);
        }
        if let Some(v) = raw.phone_port {
            self.phone_port =
                check_port(*v.get_ref()).map_err(|why| ctx.at(&v, format!("phone_port {why}")))?;
            self.sources.insert("phone_port", Source::File);
        }
        if let Some(v) = raw.phone_host {
            self.phone_host = Some(check_phone_host(v.get_ref()).map_err(|why| ctx.at(&v, why))?);
            self.sources.insert("phone_host", Source::File);
        }
        if let Some(v) = raw.tailscale_login {
            self.tailscale_login = Some(check_login(v.get_ref()).map_err(|why| ctx.at(&v, why))?);
            self.sources.insert("tailscale_login", Source::File);
        }
        if let Some(v) = raw.link_hosts {
            self.link_hosts = check_link_hosts(v.get_ref()).map_err(|why| ctx.at(&v, why))?;
            self.sources.insert("link_hosts", Source::File);
        }
        if let Some(v) = raw.message_sound {
            let line = ctx.line(v.span().start);
            let p = expand(v.get_ref(), home)
                .map_err(|why| ctx.at(&v, format!("message_sound {why}")))?;
            check_sound(&p).map_err(|why| {
                ctx.at(
                    &v,
                    format!("message_sound {} (line {line}): {why}", p.display()),
                )
            })?;
            self.message_sound = Some(p);
            self.sources.insert("message_sound", Source::File);
        }
        Ok(())
    }

    fn apply_env(&mut self, get: &dyn Fn(&str) -> Option<String>) -> Result<()> {
        if let Some(v) = get("MC_STATE_DIR") {
            self.state_dir = PathBuf::from(v);
            self.sources.insert("state_dir", Source::Env);
        }
        if let Some(v) = get("MC_SESSION") {
            self.session = check_session(v.trim())
                .map_err(|why| Error::other(format!("MC_SESSION: {why}")))?;
            self.sources.insert("session", Source::Env);
        }
        if let Some(v) = get("MC_PORT") {
            self.port =
                parse_port(&v).ok_or_else(|| Error::other("MC_PORT is not a port number"))?;
            self.sources.insert("port", Source::Env);
        }
        if let Some(v) = get("MC_PHONE_PORT") {
            self.phone_port =
                parse_port(&v).ok_or_else(|| Error::other("MC_PHONE_PORT is not a port number"))?;
            self.sources.insert("phone_port", Source::Env);
        }
        if let Some(v) = get("MC_PHONE_HOST") {
            self.phone_host = Some(
                check_phone_host(&v)
                    .map_err(|why| Error::other(format!("MC_PHONE_HOST: {why}")))?,
            );
            self.sources.insert("phone_host", Source::Env);
        }
        if let Some(v) = get("MC_TAILSCALE_LOGIN") {
            self.tailscale_login = Some(
                check_login(&v)
                    .map_err(|why| Error::other(format!("MC_TAILSCALE_LOGIN: {why}")))?,
            );
            self.sources.insert("tailscale_login", Source::Env);
        }
        Ok(())
    }

    /// Phone access: both the phone host and the login set, or neither (checked on load).
    pub fn phone(&self) -> Option<crate::phone::Phone> {
        match (&self.phone_host, &self.tailscale_login) {
            (Some(host), Some(login)) => Some(crate::phone::Phone {
                host: host.clone(),
                login: login.clone(),
                port: self.phone_port,
            }),
            _ => None,
        }
    }

    /// The app icon in use: `icon`, else the face if it is [`ICON_MIN`] or larger, else none
    /// (the built-in mark).
    pub fn icon(&self) -> Option<&Path> {
        self.icon.as_deref().or_else(|| {
            self.face
                .as_deref()
                .filter(|_| self.face_size.is_some_and(|s| s >= ICON_MIN))
        })
    }

    pub fn theme(&self) -> Theme {
        Theme::new(self.accent).expect("the accent was checked when the settings were read")
    }

    pub fn source(&self, field: &str) -> Source {
        self.sources.get(field).copied().unwrap_or(Source::Default)
    }

    /// `mc config`: every setting with its value and where it came from.
    pub fn to_json(&self) -> Value {
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
        let values: Vec<(&str, Value)> = vec![
            ("agent_name", json!(self.agent_name)),
            ("app_name", json!(self.app_name)),
            ("face", json!(path(&self.face))),
            ("icon", json!(self.icon().map(|p| p.display().to_string()))),
            ("icon_maskable", json!(path(&self.icon_maskable))),
            ("accent", json!(self.accent.hex())),
            ("state_dir", json!(self.state_dir.display().to_string())),
            ("session", json!(self.session)),
            ("port", json!(self.port)),
            ("phone_port", json!(self.phone_port)),
            ("phone_host", json!(self.phone_host)),
            ("tailscale_login", json!(self.tailscale_login)),
            ("link_hosts", json!(self.link_hosts)),
            ("message_sound", json!(path(&self.message_sound))),
        ];
        let mut settings = serde_json::Map::new();
        for (k, v) in values {
            settings.insert(
                k.to_string(),
                json!({ "value": v, "source": self.source(k).as_str() }),
            );
        }
        json!({ "file": path(&self.file), "settings": settings })
    }
}

/// Every field, by its name in the file.
pub const FIELDS: &[&str] = &[
    "agent_name",
    "app_name",
    "face",
    "icon",
    "icon_maskable",
    "accent",
    "state_dir",
    "session",
    "port",
    "phone_port",
    "phone_host",
    "tailscale_login",
    "link_hosts",
    "message_sound",
];

fn read_file(path: &Path) -> Result<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|mut f| f.read_to_string(&mut text))
        .map_err(|e| {
            Error::other(format!(
                "{}: the settings file cannot be read ({e})",
                path.display()
            ))
        })?;
    Ok(text)
}

/// `~/` at the start is the home folder. The result must be an absolute path.
fn expand(raw: &str, home: Option<&Path>) -> std::result::Result<PathBuf, String> {
    let p = match raw.strip_prefix("~/") {
        Some(rest) => match home {
            Some(h) => h.join(rest),
            None => return Err("starts with ~/ but HOME is not set".into()),
        },
        None => PathBuf::from(raw),
    };
    if !p.is_absolute() {
        return Err("must be an absolute path (or start with ~/)".into());
    }
    Ok(p)
}

/// An agent or app name: 1 to [`NAME_MAX`] characters, not blank, no control characters.
pub fn check_name(s: &str) -> std::result::Result<String, String> {
    let n = s.chars().count();
    if n == 0 || s.trim().is_empty() {
        return Err("a name must not be empty".into());
    }
    if n > NAME_MAX {
        return Err(format!(
            "a name is at most {NAME_MAX} characters ({n} here)"
        ));
    }
    if s.chars().any(char::is_control) {
        return Err("a name must not hold control characters (line breaks, tabs)".into());
    }
    Ok(s.to_string())
}

fn check_session(s: &str) -> std::result::Result<String, String> {
    if crate::channel::is_session_name(s) {
        Ok(s.to_string())
    } else {
        Err("session must be 1-64 of A-Z a-z 0-9 . _ -".into())
    }
}

fn check_port(p: i64) -> std::result::Result<u16, String> {
    u16::try_from(p)
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| "must be from 1 to 65535".to_string())
}

fn parse_port(s: &str) -> Option<u16> {
    s.trim().parse::<u16>().ok().filter(|p| *p != 0)
}

fn check_phone_host(s: &str) -> std::result::Result<String, String> {
    let host = s.trim().to_ascii_lowercase();
    if crate::phone::is_tailnet_name(&host) {
        Ok(host)
    } else {
        Err("the phone host must be the Mac's tailnet name only, like \
             macbook.tail1234.ts.net (ending in .ts.net; no scheme, port or path)"
            .into())
    }
}

fn check_login(s: &str) -> std::result::Result<String, String> {
    let login = s.trim();
    if login.is_empty() || login.len() > 256 || !login.bytes().all(|b| b.is_ascii_graphic()) {
        Err("the tailscale login must be the tailnet login, like someone@example.com".into())
    } else {
        Ok(login.to_string())
    }
}

/// Link hosts: lowercase DNS names (`a-z`, `0-9`, `-`, dots between labels), at most
/// [`LINK_HOSTS_MAX`]. An empty list allows no `https://` item link.
fn check_link_hosts(hosts: &[String]) -> std::result::Result<Vec<String>, String> {
    if hosts.len() > LINK_HOSTS_MAX {
        return Err(format!("link_hosts holds at most {LINK_HOSTS_MAX} hosts"));
    }
    for h in hosts {
        let ok = (1..=253).contains(&h.len())
            && h.split('.').all(|l| {
                (1..=63).contains(&l.len())
                    && l.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && !l.starts_with('-')
                    && !l.ends_with('-')
            });
        if !ok {
            return Err(format!(
                "link_hosts: {h:?} is not a host name (lowercase letters, digits, hyphens and \
                 dots; no scheme, port or path)"
            ));
        }
    }
    Ok(hosts.to_vec())
}

/// A picture setting: a square PNG, at least `min` on a side, read from its header. Returns
/// its side.
fn check_picture(path: &Path, min: u32) -> std::result::Result<u32, String> {
    let mut head = [0u8; 24];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .map_err(|_| "cannot be read as a PNG file".to_string())?;
    let (w, h) = png_size(&head).ok_or_else(|| "is not a PNG file".to_string())?;
    if w != h {
        return Err(format!("must be square ({w}x{h} here)"));
    }
    if w < min {
        return Err(format!("must be at least {min}x{min} ({w}x{h} here)"));
    }
    Ok(w)
}

/// `message_sound`: a regular file of at most [`SOUND_MAX`] bytes whose header is a WAV
/// (`RIFF....WAVE`), an AIFF or AIFC (`FORM....AIFF`, `FORM....AIFC`) or a CAF (`caff`).
fn check_sound(path: &Path) -> std::result::Result<(), String> {
    const KIND: &str = "must be WAV, AIFF, AIFC or CAF, at most 1 MiB";
    let unread = |_| "cannot be read".to_string();
    let meta = std::fs::metadata(path).map_err(unread)?;
    if !meta.is_file() || meta.len() > SOUND_MAX {
        return Err(KIND.into());
    }
    let mut head = [0u8; 12];
    std::fs::File::open(path)
        .and_then(|mut f| {
            let mut n = 0;
            while n < head.len() {
                match f.read(&mut head[n..])? {
                    0 => break,
                    k => n += k,
                }
            }
            Ok(n)
        })
        .map_err(unread)
        .and_then(|n| {
            if sound_header(&head[..n]) {
                Ok(())
            } else {
                Err(KIND.into())
            }
        })
}

/// A sound file's first 12 bytes name a kind the Mac plays: WAV, AIFF, AIFC or CAF.
fn sound_header(h: &[u8]) -> bool {
    (h.len() >= 12 && &h[..4] == b"RIFF" && &h[8..12] == b"WAVE")
        || (h.len() >= 12 && &h[..4] == b"FORM" && (&h[8..12] == b"AIFF" || &h[8..12] == b"AIFC"))
        || (h.len() >= 4 && &h[..4] == b"caff")
}

/// The width and height a PNG's first 24 bytes give: the signature, then the IHDR chunk.
pub fn png_size(head: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if head.len() < 24 || &head[..8] != SIG || &head[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(head[20..24].try_into().ok()?);
    Some((w, h))
}

// ---------------------------------------------------------------------------------------------
// The colour

/// A colour as `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb`, either case.
    pub fn parse(s: &str) -> Option<Rgb> {
        let hex = s.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let at = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Rgb(at(0)?, at(2)?, at(4)?))
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// WCAG relative luminance.
    pub fn luminance(self) -> f64 {
        let lin = |c: u8| {
            let x = f64::from(c) / 255.0;
            if x <= 0.03928 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.0) + 0.7152 * lin(self.1) + 0.0722 * lin(self.2)
    }

    /// WCAG contrast ratio, 1 to 21.
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// This colour at `percent` over `under`, each channel rounded.
    pub fn over(self, under: Rgb, percent: u8) -> Rgb {
        let t = f64::from(percent) / 100.0;
        let ch = |top: u8, bottom: u8| {
            (f64::from(bottom) + t * (f64::from(top) - f64::from(bottom))).round() as u8
        };
        Rgb(
            ch(self.0, under.0),
            ch(self.1, under.1),
            ch(self.2, under.2),
        )
    }
}

/// The page's colours that the accent's checks use. A test keeps them equal to `page/app.css`.
pub mod palette {
    use super::Rgb;
    pub const BG: Rgb = Rgb(0x08, 0x16, 0x1a);
    pub const CARD: Rgb = Rgb(0x0f, 0x23, 0x28);
    pub const SUB: Rgb = Rgb(0x16, 0x30, 0x37);
    pub const INK: Rgb = Rgb(0xe4, 0xef, 0xee);
    pub const BODY: Rgb = Rgb(0xbf, 0xd3, 0xd1);
    pub const MUTED: Rgb = Rgb(0x86, 0xa3, 0xa3);
    pub const KIND_QUESTION: Rgb = Rgb(0x3b, 0x9e, 0xff);
    pub const KIND_REVIEW: Rgb = Rgb(0x3e, 0xe0, 0x8f);
    pub const KIND_DO: Rgb = Rgb(0xc9, 0xd3, 0xd6);
    /// Every colour above with its CSS variable, for the test against app.css.
    pub const NAMED: &[(&str, Rgb)] = &[
        ("--bg", BG),
        ("--card", CARD),
        ("--sub", SUB),
        ("--ink", INK),
        ("--body", BODY),
        ("--muted", MUTED),
        ("--kind-question", KIND_QUESTION),
        ("--kind-review", KIND_REVIEW),
        ("--kind-do", KIND_DO),
    ];
}

/// The accent's tint is the accent at this percentage over `--bg`.
pub const TINT_PERCENT: u8 = 17;
/// Text: at least this contrast against what it sits on.
pub const TEXT_CONTRAST: f64 = 4.5;

/// The accent and the shades worked out from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub accent: Rgb,
    /// Behind the selected row and the user's own messages.
    pub tint: Rgb,
    /// Text on the accent (the primary button): `--bg` or `--ink`, whichever reads better.
    pub on_accent: Rgb,
}

impl Theme {
    /// The theme for `accent`, or why it is refused: the accent as text (links, the unread
    /// mark) must read at 4.5:1 on every surface and on its own tint; the text the page puts on
    /// the tint (titles, the kind colours) must read at 4.5:1 on it; and the button's text at
    /// 4.5:1 on the accent. The focus ring (3:1) follows from the first.
    pub fn new(accent: Rgb) -> std::result::Result<Theme, String> {
        use palette::*;
        let tint = accent.over(BG, TINT_PERCENT);
        let on_accent = if BG.contrast(accent) >= INK.contrast(accent) {
            BG
        } else {
            INK
        };
        let pairs: [(&str, Rgb, &str, Rgb); 11] = [
            ("the accent", accent, "--bg", BG),
            ("the accent", accent, "--card", CARD),
            ("the accent", accent, "--sub", SUB),
            ("the accent", accent, "its tint", tint),
            ("the button text", on_accent, "the accent", accent),
            ("--ink", INK, "its tint", tint),
            ("--body", BODY, "its tint", tint),
            ("--muted", MUTED, "its tint", tint),
            ("--kind-question", KIND_QUESTION, "its tint", tint),
            ("--kind-review", KIND_REVIEW, "its tint", tint),
            ("--kind-do", KIND_DO, "its tint", tint),
        ];
        for (what, fg, on, bg) in pairs {
            let ratio = fg.contrast(bg);
            if ratio < TEXT_CONTRAST {
                return Err(format!(
                    "accent {} is too faint to read: {what} on {on} is {:.2}:1, at least \
                     {TEXT_CONTRAST}:1 is needed",
                    accent.hex(),
                    // Rounded down, so a refused colour never shows as 4.50.
                    (ratio * 100.0).floor() / 100.0
                ));
            }
        }
        Ok(Theme {
            accent,
            tint,
            on_accent,
        })
    }

    /// The stylesheet the hub serves at `/theme.css`, after `app.css`.
    pub fn css(&self) -> String {
        format!(
            ":root {{\n  --accent: {a};\n  --accent-tint: {t};\n  --on-accent: {o};\n  \
             --focus: {a};\n}}\n",
            a = self.accent.hex(),
            t = self.tint.hex(),
            o = self.on_accent.hex(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    fn with_file(text: &str, extra: &[(&str, &str)]) -> (tempfile::TempDir, Result<Settings>) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        let p = path.display().to_string();
        let home = tmp.path().display().to_string();
        let mut pairs: Vec<(&str, &str)> = vec![("MC_CONFIG", &p), ("HOME", &home)];
        pairs.extend_from_slice(extra);
        let r = Settings::load_with(&env_of(&pairs));
        (tmp, r)
    }

    fn png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0]);
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }

    #[test]
    fn no_file_gives_the_defaults() {
        let s = Settings::load_with(&env_of(&[("MC_CONFIG", "none"), ("HOME", "/h")])).unwrap();
        assert_eq!(s.agent_name, "Chief of Staff");
        assert_eq!(s.app_name, "Mission Control");
        assert_eq!(s.session, "chief-of-staff");
        assert_eq!(
            s.state_dir,
            PathBuf::from("/h/.local/share/mission-control")
        );
        assert_eq!(s.port, 8740);
        assert_eq!(s.accent, DEFAULT_ACCENT);
        assert!(s.face.is_none() && s.phone().is_none() && s.file.is_none());
        assert_eq!(s.link_hosts, DEFAULT_LINK_HOSTS);
        assert!(FIELDS.iter().all(|f| s.source(f) == Source::Default));
    }

    #[test]
    fn an_unset_config_reads_the_home_file_only_if_it_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().display().to_string();
        let s = Settings::load_with(&env_of(&[("HOME", &home)])).unwrap();
        assert!(s.file.is_none());
        let f = tmp.path().join(DEFAULT_FILE);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "agent_name = \"Ada\"\n").unwrap();
        let s = Settings::load_with(&env_of(&[("HOME", &home)])).unwrap();
        assert_eq!(s.file.as_deref(), Some(f.as_path()));
        assert_eq!(s.agent_name, "Ada");
        assert_eq!(s.source("agent_name"), Source::File);
    }

    #[test]
    fn every_field_is_read_from_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let face = png(tmp.path(), "face.png", 32, 32);
        let icon = png(tmp.path(), "icon.png", 512, 512);
        let mask = png(tmp.path(), "mask.png", 1024, 1024);
        let chirp = sound(tmp.path(), "chirp.wav", b"RIFF\0\0\0\0WAVE", 64);
        let text = format!(
            "agent_name = \"Ada\"\napp_name = \"Work\"\nface = \"{}\"\nicon = \"{}\"\n\
             icon_maskable = \"{}\"\naccent = \"#B79BFF\"\nstate_dir = \"~/s\"\n\
             session = \"ada\"\nport = 9000\nphone_port = 9001\n\
             phone_host = \"Mac.tail0000.ts.net\"\ntailscale_login = \"u@example.com\"\n\
             link_hosts = [\"example.org\"]\nmessage_sound = \"{}\"\n",
            face.display(),
            icon.display(),
            mask.display(),
            chirp.display()
        );
        let (tmp2, s) = with_file(&text, &[]);
        let s = s.unwrap();
        assert_eq!(s.agent_name, "Ada");
        assert_eq!(s.app_name, "Work");
        assert_eq!(s.face.as_deref(), Some(face.as_path()));
        assert_eq!(s.icon(), Some(icon.as_path()));
        assert_eq!(s.icon_maskable.as_deref(), Some(mask.as_path()));
        assert_eq!(s.accent.hex(), "#b79bff");
        assert_eq!(s.state_dir, tmp2.path().join("s"));
        assert_eq!(s.session, "ada");
        assert_eq!((s.port, s.phone_port), (9000, 9001));
        let phone = s.phone().unwrap();
        assert_eq!(
            (phone.host.as_str(), phone.login.as_str(), phone.port),
            ("mac.tail0000.ts.net", "u@example.com", 9001)
        );
        assert_eq!(s.link_hosts, ["example.org"]);
        assert_eq!(s.message_sound.as_deref(), Some(chirp.as_path()));
        assert!(
            FIELDS.iter().all(|f| s.source(f) == Source::File),
            "{:?}",
            s.sources
        );
    }

    #[test]
    fn an_environment_variable_wins_over_the_file() {
        let text = "state_dir = \"/f/state\"\nsession = \"from-file\"\nport = 9000\n\
                    phone_port = 9001\nphone_host = \"a.tail0000.ts.net\"\n\
                    tailscale_login = \"file@example.com\"\n";
        let env = [
            ("MC_STATE_DIR", "/e/state"),
            ("MC_SESSION", "from-env"),
            ("MC_PORT", "9100"),
            ("MC_PHONE_PORT", "9101"),
            ("MC_PHONE_HOST", "b.tail0000.ts.net"),
            ("MC_TAILSCALE_LOGIN", "env@example.com"),
        ];
        let (_t, s) = with_file(text, &env);
        let s = s.unwrap();
        assert_eq!(s.state_dir, PathBuf::from("/e/state"));
        assert_eq!(s.session, "from-env");
        assert_eq!((s.port, s.phone_port), (9100, 9101));
        assert_eq!(s.phone_host.as_deref(), Some("b.tail0000.ts.net"));
        assert_eq!(s.tailscale_login.as_deref(), Some("env@example.com"));
        for (field, _) in ENV_VARS {
            assert_eq!(s.source(field), Source::Env, "{field}");
        }
        // The old name is not read.
        let (_t, s) = with_file("", &[("MC_GILFOYLE_SESSION", "old")]);
        assert_eq!(s.unwrap().session, "chief-of-staff");
    }

    fn mistake(text: &str) -> String {
        let (_t, r) = with_file(text, &[]);
        r.expect_err("a mistake").to_string()
    }

    #[test]
    fn a_mistake_names_the_file_and_line() {
        for (text, line, says) in [
            ("agent_name = \"A\"\nsesion = \"x\"\n", 2, "unknown field"),
            ("port = \"8740\"\n", 1, "invalid type"),
            (
                "app_name = \"A\"\n\nport = 0\n",
                3,
                "port must be from 1 to 65535",
            ),
            ("port = 70000\n", 1, "port must be from 1 to 65535"),
            ("agent_name = \"\"\n", 1, "must not be empty"),
            ("agent_name = \"   \"\n", 1, "must not be empty"),
            (
                &format!("app_name = \"{}\"\n", "x".repeat(41)),
                1,
                "at most 40",
            ),
            ("agent_name = \"a\\nb\"\n", 1, "control characters"),
            ("accent = \"green\"\n", 1, "like \"#3ee08f\""),
            ("accent = \"#123456\"\n", 1, "too faint"),
            ("state_dir = \"relative/s\"\n", 1, "absolute path"),
            ("face = \"/no/such/face.png\"\n", 1, "face cannot be read"),
            ("session = \"has space\"\n", 1, "session must be"),
            ("phone_host = \"example.com\"\n", 1, "tailnet name"),
            (
                "link_hosts = [\"https://x.org\"]\n",
                1,
                "is not a host name",
            ),
            ("link_hosts = [\"X.org\"]\n", 1, "is not a host name"),
            ("agent_name = \"A\"\n[x\n", 2, ""),
        ] {
            let e = mistake(text);
            assert!(
                e.contains(&format!("config.toml:{line}: ")),
                "{text:?}: {e}"
            );
            assert!(e.contains(says), "{text:?}: {e}");
        }
    }

    #[test]
    fn a_picture_must_be_a_square_png_large_enough() {
        let tmp = tempfile::tempdir().unwrap();
        let tiny = png(tmp.path(), "tiny.png", 16, 16);
        let small = png(tmp.path(), "small.png", 256, 256);
        let wide = png(tmp.path(), "wide.png", 1024, 512);
        let jpeg = tmp.path().join("face.jpg");
        std::fs::write(&jpeg, [0xffu8; 64]).unwrap();
        for (field, p, says) in [
            ("face", &tiny, "must be at least 32x32 (16x16 here)"),
            ("icon", &small, "must be at least 512x512 (256x256 here)"),
            (
                "icon_maskable",
                &small,
                "must be at least 512x512 (256x256 here)",
            ),
            ("icon_maskable", &wide, "must be square (1024x512 here)"),
            ("face", &jpeg, "is not a PNG file"),
        ] {
            let e = mistake(&format!("{field} = \"{}\"\n", p.display()));
            assert!(e.contains(&format!("config.toml:1: {field} {says}")), "{e}");
        }
        // A 256 px face is fine as the avatar.
        let (_t, s) = with_file(&format!("face = \"{}\"\n", small.display()), &[]);
        assert_eq!(s.unwrap().face_size, Some(256));
    }

    /// A file whose first bytes are `head`, padded with zeros to `len` bytes.
    fn sound(dir: &Path, name: &str, head: &[u8], len: usize) -> PathBuf {
        let mut b = head.to_vec();
        b.resize(len.max(head.len()), 0);
        let p = dir.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }

    #[test]
    fn a_message_sound_is_a_wav_aiff_aifc_or_caf_of_1_mib_at_most() {
        let tmp = tempfile::tempdir().unwrap();
        let wav = sound(tmp.path(), "chirp.wav", b"RIFF\x24\0\0\0WAVEfmt ", 1024);
        let aifc = sound(
            tmp.path(),
            "chirp.aifc",
            b"FORM\0\0\0\x40AIFCFVER",
            1024 * 1024,
        );
        for good in [&wav, &aifc] {
            let (_t, s) = with_file(&format!("message_sound = \"{}\"\n", good.display()), &[]);
            let s = s.unwrap();
            assert_eq!(s.message_sound.as_deref(), Some(good.as_path()));
            assert_eq!(s.source("message_sound"), Source::File);
            assert_eq!(
                s.to_json()["settings"]["message_sound"]["value"],
                json!(good.display().to_string())
            );
        }
        let missing = tmp.path().join("missing.wav");
        let png_as_wav = png(tmp.path(), "chart.wav", 64, 64);
        let big = sound(tmp.path(), "big.wav", b"RIFF\0\0\0\0WAVE", 1024 * 1024 + 1);
        let kind = "must be WAV, AIFF, AIFC or CAF, at most 1 MiB";
        for (p, says) in [
            (&missing, "cannot be read"),
            (&png_as_wav, kind),
            (&big, kind),
        ] {
            // On line 2, so the line is not the first by chance.
            let e = mistake(&format!(
                "agent_name = \"Ada\"\nmessage_sound = \"{}\"\n",
                p.display()
            ));
            assert!(
                e.contains(&format!(
                    "config.toml:2: message_sound {} (line 2): {says}",
                    p.display()
                )),
                "{e}"
            );
        }
    }

    #[test]
    fn the_icon_is_the_face_only_when_the_face_is_large_enough() {
        let tmp = tempfile::tempdir().unwrap();
        let small = png(tmp.path(), "small.png", 256, 256);
        let big = png(tmp.path(), "big.png", 512, 512);
        let (_t, s) = with_file(&format!("face = \"{}\"\n", small.display()), &[]);
        assert_eq!(
            s.unwrap().icon(),
            None,
            "a small face is never stretched into an icon"
        );
        let (_t, s) = with_file(&format!("face = \"{}\"\n", big.display()), &[]);
        assert_eq!(s.unwrap().icon(), Some(big.as_path()));
        let (_t, s) = with_file("", &[]);
        assert_eq!(s.unwrap().icon(), None);
    }

    #[test]
    fn a_missing_named_file_or_half_set_phone_is_an_error() {
        let e = Settings::load_with(&env_of(&[("MC_CONFIG", "/no/such/config.toml")]))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("/no/such/config.toml: the settings file cannot be read"),
            "{e}"
        );
        let (_t, r) = with_file("phone_host = \"a.tail0000.ts.net\"\n", &[]);
        assert!(
            r.unwrap_err()
                .to_string()
                .contains("set both phone_host and tailscale_login")
        );
        let (_t, r) = with_file("", &[("MC_PORT", "x")]);
        assert_eq!(r.unwrap_err().to_string(), "MC_PORT is not a port number");
    }

    #[test]
    fn the_default_accent_derives_its_shades_and_passes() {
        let t = Theme::new(DEFAULT_ACCENT).unwrap();
        assert_eq!(t.tint.hex(), "#11382e");
        assert_eq!(t.on_accent, palette::BG);
        let css = t.css();
        assert!(
            css.contains("--accent: #3ee08f;") && css.contains("--focus: #3ee08f;"),
            "{css}"
        );
        assert!(css.contains("--accent-tint: #11382e;") && css.contains("--on-accent: #08161a;"));
        // The other accents the design names pass too.
        for a in ["#b79bff", "#ff9a6b"] {
            Theme::new(Rgb::parse(a).unwrap()).unwrap();
        }
    }

    #[test]
    fn a_faint_accent_is_refused_with_its_contrast() {
        let e = Theme::new(Rgb::parse("#5b8486").unwrap()).unwrap_err();
        assert!(
            e.starts_with("accent #5b8486 is too faint to read: "),
            "{e}"
        );
        assert!(e.contains(":1, at least 4.5:1 is needed"), "{e}");
        // A pale accent's tint is too light for the muted text on it.
        let e = Theme::new(Rgb::parse("#ffffff").unwrap()).unwrap_err();
        assert!(e.contains("--muted on its tint"), "{e}");
    }

    #[test]
    fn the_palette_is_app_css() {
        let css = include_str!("../page/app.css");
        for (name, c) in palette::NAMED {
            let want = format!("{name}: {};", c.hex());
            assert!(css.contains(&want), "app.css lacks {want}");
        }
        // The accent's own variables in app.css are the default theme's.
        let t = Theme::new(DEFAULT_ACCENT).unwrap();
        for (name, c) in [
            ("--accent", t.accent),
            ("--accent-tint", t.tint),
            ("--on-accent", t.on_accent),
            ("--focus", t.accent),
        ] {
            let want = format!("{name}: {};", c.hex());
            assert!(css.contains(&want), "app.css lacks {want}");
        }
    }

    #[test]
    fn png_size_reads_the_header() {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend_from_slice(&600u32.to_be_bytes());
        b.extend_from_slice(&400u32.to_be_bytes());
        assert_eq!(png_size(&b), Some((600, 400)));
        assert_eq!(png_size(&b[..20]), None);
        b[1] = b'Q';
        assert_eq!(png_size(&b), None);
    }
}
