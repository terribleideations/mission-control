//! Pictures in messages (TDD section 12, slice 6; impl-notes "Pictures from the agent").
//!
//! A picture is a file in `<state>/uploads/`, beside `docs/`, under a name the hub or `mc`
//! makes itself: 32 random lowercase hex digits and the extension of the type its content has
//! (`png`, `jpg`, `gif`, `webp`). A thread message carries the names in `images`; the store
//! holds only the names, never the bytes.
//!
//! Everything that writes or reads `uploads/` goes through here: `mc say --image` and the
//! page's `POST /uploads` ([`save`], which checks first). A picture is checked by its content,
//! never its name or a type the sender claims, and is at most [`MAX_BYTES`].
//!
//! A picture lives [`TTL_DAYS`] days after it was written or sent (its file's modification
//! time; [`mark_sent`] moves it to the send): an older one is not served, and [`purge`] removes
//! it, with anything uploaded and never sent. The hub purges when it starts and every hour,
//! with the docs. `uploads/` is read only when it is a real folder, never a symlink to
//! one, and a file only when it is a regular file directly inside it.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::clock::Timestamp;

/// The folder in the state folder.
pub const UPLOADS_DIR: &str = "uploads";

/// The largest picture taken, and the largest the hub serves.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

/// The most pictures one message carries.
pub const MAX_PER_MESSAGE: usize = 4;

/// Days a picture is kept after it was written.
pub const TTL_DAYS: i64 = 7;

/// How old a temp file left by an interrupted write must be before [`purge`] removes it.
const TEMP_MAX_AGE_HOURS: i64 = 1;

/// A temp file's name starts with this; it is never a picture's name.
const TEMP_PREFIX: &str = ".up-";

/// The picture types: the stored extension and the content type.
const TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

/// The wording a refusal uses for the types taken.
pub const TYPES_TEXT: &str = "PNG, JPEG, GIF or WebP";

/// `<state>/uploads`.
pub fn dir(state: &Path) -> PathBuf {
    state.join(UPLOADS_DIR)
}

/// The full path of picture `name` (for the agent's events and `mc item show`). The caller has
/// checked the name ([`is_name`]).
pub fn path(state: &Path, name: &str) -> PathBuf {
    debug_assert!(is_name(name));
    dir(state).join(name)
}

/// Whether `bytes` are one of the picture types, by their first bytes: the extension to store
/// it under.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// The content type for a picture's name.
pub fn content_type(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    TYPES
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, t)| *t)
        .unwrap_or("application/octet-stream")
}

/// A picture's name as [`save`] makes them: 32 lowercase hex digits, a dot, and one of the
/// four extensions.
pub fn is_name(s: &str) -> bool {
    let Some((stem, ext)) = s.split_once('.') else {
        return false;
    };
    stem.len() == 32
        && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && TYPES.iter().any(|(e, _)| *e == ext)
}

/// Why a picture is refused, in words for the sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Larger than [`MAX_BYTES`].
    TooBig,
    /// Its content is none of the four types.
    NotAPicture,
    /// Empty.
    Empty,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::TooBig => write!(f, "over {} MB", MAX_BYTES >> 20),
            Refused::NotAPicture => write!(f, "not a {TYPES_TEXT} picture (by its content)"),
            Refused::Empty => write!(f, "empty"),
        }
    }
}

/// Checks a picture's bytes: not empty, at most [`MAX_BYTES`], one of the four types by its
/// content. Returns the extension to store it under.
pub fn check(bytes: &[u8]) -> Result<&'static str, Refused> {
    if bytes.is_empty() {
        return Err(Refused::Empty);
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Refused::TooBig);
    }
    sniff(bytes).ok_or(Refused::NotAPicture)
}

/// Reads a picture to send from `src` (`mc say --image`): a regular file only (not a symlink,
/// a folder, a pipe or a device: looked at before it is opened, so nothing blocks), its size
/// checked before anything is read, then read whole up to [`MAX_BYTES`] and checked
/// ([`check`]). The error says why, in words.
pub fn read_source(src: &Path) -> Result<(Vec<u8>, &'static str), String> {
    let before = fs::symlink_metadata(src).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "not found".to_string(),
        _ => "cannot be read".to_string(),
    })?;
    if !before.is_file() {
        return Err("not a regular file".into());
    }
    if before.len() > MAX_BYTES {
        return Err(Refused::TooBig.to_string());
    }
    let mut f = File::open(src).map_err(|_| "cannot be opened".to_string())?;
    let meta = f.metadata().map_err(|_| "cannot be read".to_string())?;
    // The same file that was looked at: not swapped for something else meanwhile.
    if !meta.is_file() || meta.dev() != before.dev() || meta.ino() != before.ino() {
        return Err("not a regular file".into());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut f)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot be read".to_string())?;
    let ext = check(&bytes).map_err(|r| r.to_string())?;
    Ok((bytes, ext))
}

/// Whether `path` is a real folder: a symlink to one is not.
fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Writes a checked picture into `uploads/` under a new random name (made if missing, 0700;
/// the file 0600, written whole and synced under a temp name, then renamed). Returns the name.
/// The bytes are checked again here, so nothing unchecked is ever stored.
pub fn save(state: &Path, bytes: &[u8]) -> std::io::Result<String> {
    let ext = check(bytes)
        .map_err(|r| std::io::Error::new(std::io::ErrorKind::InvalidData, r.to_string()))?;
    let up = dir(state);
    match fs::symlink_metadata(&up) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(std::io::Error::other(
                "uploads/ in the state folder is not a folder",
            ));
        }
        Err(_) => {
            fs::DirBuilder::new().mode(0o700).create(&up)?;
            fs::set_permissions(&up, fs::Permissions::from_mode(0o700))?;
        }
    }
    let name = format!("{}.{ext}", crate::auth::random_hex(16));
    let tmp = up.join(format!("{TEMP_PREFIX}{}", crate::auth::random_hex(8)));
    let written = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        // Never over another picture: a link fails if the name is taken.
        fs::hard_link(&tmp, up.join(&name))?;
        fs::remove_file(&tmp)
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Ok(d) = File::open(&up) {
        let _ = d.sync_all();
    }
    Ok(name)
}

/// Moves each picture's time to `now`, when the message or decision carrying it is saved: it
/// is then kept [`TTL_DAYS`] from the send, not from the upload (a draft can wait days). Only a
/// regular file directly in a real `uploads/`; a failure leaves the old time (the picture
/// expires sooner, nothing worse).
pub fn mark_sent(state: &Path, names: &[String], now: Timestamp) {
    let up = dir(state);
    if !real_dir(&up) {
        return;
    }
    let at = std::time::SystemTime::from(now.datetime());
    for n in names.iter().filter(|n| is_name(n)) {
        let path = up.join(n);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        if let Ok(f) = OpenOptions::new().write(true).open(&path) {
            let _ = f.set_modified(at);
        }
    }
}

fn mtime(meta: &fs::Metadata) -> Option<Timestamp> {
    let t = meta.modified().ok()?;
    Timestamp::from_datetime(time::OffsetDateTime::from(t)).ok()
}

/// Whether a picture written at `meta`'s time is past its [`TTL_DAYS`] at `now`. A time that
/// cannot be read counts as expired.
fn expired(meta: &fs::Metadata, now: Timestamp) -> bool {
    match mtime(meta) {
        Some(at) => now > at.plus(time::Duration::days(TTL_DAYS)),
        None => true,
    }
}

/// `GET /uploads/:name`: the picture's bytes and content type, if it is live: `uploads/` a real
/// folder, the name a regular file directly inside it (the same file after it is opened), not
/// expired, at most [`MAX_BYTES`], and its content the type its name says. `None` otherwise:
/// expired, removed or never there look the same.
pub fn get(state: &Path, name: &str, now: Timestamp) -> Option<(Vec<u8>, &'static str)> {
    if !is_name(name) {
        return None;
    }
    let up = dir(state);
    if !real_dir(&up) {
        return None;
    }
    let path = up.join(name);
    let before = fs::symlink_metadata(&path).ok()?;
    if !before.is_file() || before.len() > MAX_BYTES || expired(&before, now) {
        return None;
    }
    let mut f = File::open(&path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.dev() != before.dev() || meta.ino() != before.ino() {
        return None;
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut f)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let ext = check(&bytes).ok()?;
    (name.rsplit_once('.').map(|(_, e)| e) == Some(ext)).then(|| (bytes, content_type(name)))
}

/// Whether picture `name` is there and live now (`mc item show`; a message or decision naming
/// it). Looks only at the folder entry.
pub fn is_live(state: &Path, name: &str, now: Timestamp) -> bool {
    is_name(name)
        && real_dir(&dir(state))
        && fs::symlink_metadata(path(state, name)).is_ok_and(|m| m.is_file() && !expired(&m, now))
}

/// Removes the expired pictures and temp files over an hour old. Returns how many pictures
/// went. Anything else in the folder is left alone, and a `uploads/` that is a symlink is not
/// read. The hub runs it when it starts and every hour.
pub fn purge(state: &Path, now: Timestamp) -> usize {
    let up = dir(state);
    if !real_dir(&up) {
        return 0;
    }
    let Ok(rd) = fs::read_dir(&up) else {
        return 0;
    };
    let mut removed = 0;
    for e in rd.filter_map(|e| e.ok()) {
        let Ok(fname) = e.file_name().into_string() else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if is_name(&fname) {
            if expired(&meta, now) && fs::remove_file(e.path()).is_ok() {
                removed += 1;
            }
        } else if fname.starts_with(TEMP_PREFIX)
            && mtime(&meta)
                .is_none_or(|at| now > at.plus(time::Duration::hours(TEMP_MAX_AGE_HOURS)))
        {
            let _ = fs::remove_file(e.path());
        }
    }
    removed
}
