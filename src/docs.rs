//! Shared documents (TDD sections 6, 8 "Docs", 9 "Secrets and content"; impl-notes "Docs
//! (slice 3)").
//!
//! `mc doc share` copies a markdown file into `<state>/docs/` after the same secret scan as
//! every other write. The hub lists that folder and renders one file at a time. It is the only
//! folder besides the store the hub reads, and a name reaches the filesystem only after
//! [`validate::is_doc_name`] accepts it, as one plain file directly inside `docs/`, never
//! through a symlink.
//!
//! Rendering is done here, in the binary, safe by construction rather than by cleaning HTML
//! afterwards: every piece of text is escaped, raw HTML in the markdown is shown as text, and
//! only the tags and attributes in [`ALLOWED_TAGS`] are ever written.
//!
//! Images: at share time the local images the markdown names by a relative path inside the
//! file's own folder (PNG, JPEG, GIF, WebP; at most [`IMAGE_MAX`] each and [`DOC_IMAGES_MAX`]
//! per doc) are copied into `docs/<name>.img/<stamp>/` as `<n>.<ext>`, with a `manifest.json`
//! from the path as written to the copy. The stamp is the text's ([`text_stamp`]), so a version
//! of the text only ever finds its own images. They are served only as
//! `/docs/<name>/img/<stamp>-<n>.<ext>`. Anything else an image names shows its alt text.
//!
//! The hub reads `docs/` (and an image folder) only when it is a real folder, never a symlink
//! to one.
//!
//! A doc lives [`TTL_DAYS`] days after it was last shared (its file's modification time): an
//! older one is not listed or served, and [`purge`] removes it with its images.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::store::DOCS_DIR;
use crate::{secrets, validate};

/// The largest file `mc doc share` takes, and the largest the hub reads.
pub const MAX_BYTES: u64 = 1024 * 1024;

/// Days a doc lives after it was last shared.
pub const TTL_DAYS: i64 = 7;

/// The largest image copied with a doc, and the most image bytes one doc may carry.
pub const IMAGE_MAX: u64 = 5 * 1024 * 1024;
pub const DOC_IMAGES_MAX: u64 = 20 * 1024 * 1024;

/// The largest `manifest.json` the hub reads.
const MANIFEST_MAX: u64 = 256 * 1024;

/// Image types copied with a doc: extension (lowercase, as stored) and content type.
const IMAGE_TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

/// Every tag the renderer can write, and the attributes each may carry. A test parses rendered
/// output and checks it against this list.
pub const ALLOWED_TAGS: &[(&str, &[&str])] = &[
    ("p", &[]),
    ("h1", &[]),
    ("h2", &[]),
    ("h3", &[]),
    ("h4", &[]),
    ("h5", &[]),
    ("h6", &[]),
    ("blockquote", &[]),
    ("pre", &[]),
    // Only `language-<name>`, on a fenced block's code ([`code_language`]).
    ("code", &["class"]),
    ("ul", &[]),
    ("ol", &["start"]),
    ("li", &[]),
    ("table", &[]),
    ("thead", &[]),
    ("tbody", &[]),
    ("tr", &[]),
    ("th", &[]),
    ("td", &[]),
    ("em", &[]),
    ("strong", &[]),
    ("del", &[]),
    ("a", &["href", "rel", "target"]),
    ("img", &["src", "alt"]),
    ("hr", &[]),
    ("br", &[]),
];

/// `<state>/docs`.
pub fn docs_dir(state: &Path) -> PathBuf {
    state.join(DOCS_DIR)
}

/// `<state>/docs/<name>.img`: the doc's copied images, one folder per text stamp.
fn images_dir(state: &Path, name: &str) -> PathBuf {
    docs_dir(state).join(format!("{name}.img"))
}

/// Whether `path` is a real folder: a symlink to one is not.
fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// A doc text's stamp: the first 16 hex digits of its SHA-256. The images copied with that
/// text live in `docs/<name>.img/<stamp>/` and are served as `<stamp>-<n>.<ext>`, so a page
/// holding one version of a doc never loads another version's images under the same numbers.
pub fn text_stamp(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_stamp(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `%XX` escapes decoded (a malformed one, or bytes that are not UTF-8: `None`).
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = b.get(i + 1..i + 3)?;
            if !h.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------------------------------------
// Image references

/// An image the markdown names, as the doc's copy will be keyed: a relative path inside the
/// doc's folder, with `./` segments dropped. `Err` is why it is not shown: a remote or other
/// URL, an absolute path, a `..` segment, a hidden file, or a type other than PNG, JPEG, GIF
/// or WebP (an SVG among them). `%XX` escapes are decoded first (`Screenshot%202026.png` is
/// `Screenshot 2026.png`), and every check is on the decoded path: `%2e%2e` is `..`.
pub fn image_ref(dest: &str) -> std::result::Result<String, &'static str> {
    if dest.is_empty() || dest.len() > 512 {
        return Err("not a relative image path");
    }
    let decoded = percent_decode(dest).ok_or("not a plain relative path")?;
    let dest = decoded.as_str();
    if dest.is_empty() {
        return Err("not a relative image path");
    }
    if dest.contains(':') {
        return Err("a URL, not a file beside the doc");
    }
    if dest.starts_with('/') || dest.starts_with('~') {
        return Err("an absolute path");
    }
    if dest
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | '?' | '#'))
    {
        return Err("not a plain relative path");
    }
    let mut parts = Vec::new();
    for seg in dest.split('/') {
        match seg {
            "." => continue,
            ".." => return Err("a path with .."),
            "" => return Err("not a plain relative path"),
            s if s.starts_with('.') => return Err("a hidden file"),
            s => parts.push(s),
        }
    }
    let Some(last) = parts.last() else {
        return Err("not a relative image path");
    };
    let ext = last.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if ext.eq_ignore_ascii_case("svg") {
        return Err("an SVG (not shown)");
    }
    if !IMAGE_TYPES.iter().any(|(e, _)| ext.eq_ignore_ascii_case(e)) {
        return Err("not a PNG, JPEG, GIF or WebP file");
    }
    Ok(parts.join("/"))
}

/// The stored extension for an image file name, lowercase.
fn image_ext(key: &str) -> String {
    key.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether `bytes` start like the type `ext` names.
fn magic_ok(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

/// A copy's file name in its stamp folder: `<1-6 digits>.<ext>`, the form [`share`] writes.
fn is_copy_name(file: &str) -> bool {
    let Some((n, ext)) = file.split_once('.') else {
        return false;
    };
    !n.is_empty()
        && n.len() <= 6
        && n.bytes().all(|b| b.is_ascii_digit())
        && IMAGE_TYPES.iter().any(|(e, _)| *e == ext)
}

/// A served image file name: `<stamp>-<n>.<ext>` ([`text_stamp`], then a copy's name).
pub fn is_image_file(file: &str) -> bool {
    file.split_once('-')
        .is_some_and(|(stamp, copy)| is_stamp(stamp) && is_copy_name(copy))
}

/// The content type for a served image file name.
pub fn image_type(file: &str) -> &'static str {
    let ext = file.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    IMAGE_TYPES
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, t)| *t)
        .unwrap_or("application/octet-stream")
}

/// One image to copy: its key, the copy's file name, and its bytes.
struct Copied {
    key: String,
    file: String,
    bytes: Vec<u8>,
}

/// Every image `text` names, in order, read from beside `src`: the ones to copy and, for the
/// others, the path as written and why it is not shown.
fn collect_images(text: &str, src: &Path) -> (Vec<Copied>, Vec<Value>) {
    let folder = src
        .parent()
        .map(|p| {
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            }
        })
        .unwrap_or(Path::new("."));
    let canon_folder = fs::canonicalize(folder).ok();
    let mut copied: Vec<Copied> = Vec::new();
    let mut skipped = Vec::new();
    let mut total = 0u64;
    // manifest.json's length so far: the reader takes at most MANIFEST_MAX.
    let mut listed = 2usize;
    let mut seen = std::collections::BTreeSet::new();
    for ev in Parser::new_ext(text, options()) {
        let Event::Start(Tag::Image { dest_url, .. }) = ev else {
            continue;
        };
        let dest = dest_url.to_string();
        if !seen.insert(dest.clone()) {
            continue;
        }
        let key = match image_ref(&dest) {
            Ok(k) => k,
            Err(why) => {
                skipped.push(json!({ "image": dest, "reason": why }));
                continue;
            }
        };
        if copied.iter().any(|c| c.key == key) {
            continue;
        }
        match read_image(canon_folder.as_deref(), folder, &key) {
            Ok(bytes) if total + bytes.len() as u64 > DOC_IMAGES_MAX => skipped.push(json!({
                "image": dest,
                "reason": format!("over {} MB of images for the doc", DOC_IMAGES_MAX >> 20),
            })),
            Ok(bytes) => {
                let file = format!("{}.{}", copied.len(), image_ext(&key));
                let entry = json!(key).to_string().len()
                    + 1
                    + json!(file).to_string().len()
                    + usize::from(!copied.is_empty());
                if listed + entry > MANIFEST_MAX as usize {
                    skipped.push(json!({
                        "image": dest,
                        "reason": format!(
                            "too many images for the doc (their list is over {} KB)",
                            MANIFEST_MAX >> 10
                        ),
                    }));
                    continue;
                }
                listed += entry;
                total += bytes.len() as u64;
                copied.push(Copied { key, file, bytes });
            }
            Err(why) => skipped.push(json!({ "image": dest, "reason": why })),
        }
    }
    (copied, skipped)
}

/// Reads the image `key` names under `folder`: a regular file whose real path is inside the
/// folder's real path (a symlink out of it is refused), at most [`IMAGE_MAX`], of the type its
/// name says.
fn read_image(
    canon_folder: Option<&Path>,
    folder: &Path,
    key: &str,
) -> std::result::Result<Vec<u8>, String> {
    let canon_folder = canon_folder.ok_or("the doc's folder cannot be read")?;
    let path = folder.join(key);
    let real = fs::canonicalize(&path).map_err(|_| "not found".to_string())?;
    if !real.starts_with(canon_folder) {
        return Err("outside the doc's folder".into());
    }
    let mut f = File::open(&real).map_err(|_| "cannot be opened".to_string())?;
    let meta = f.metadata().map_err(|_| "cannot be read".to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    let too_big = || format!("over {} MB", IMAGE_MAX >> 20);
    if meta.len() > IMAGE_MAX {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut f)
        .take(IMAGE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot be read".to_string())?;
    if bytes.len() as u64 > IMAGE_MAX {
        return Err(too_big());
    }
    if !magic_ok(&image_ext(key), &bytes) {
        return Err("its content is not the type its name says".into());
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------------------------
// Sharing

/// `mc doc share <path> [--name <name>]`: checks the file, scans it, and writes it into
/// `docs/` atomically (temp file, fsync, rename; mode 0600). Re-sharing a name replaces it.
pub fn share(state: &Path, src: &Path, name: Option<&str>) -> Result<Value> {
    let name = match name {
        Some(n) => n.to_string(),
        None => src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::rejected("the file has no usable name; pass --name", "name"))?
            .to_string(),
    };
    if !validate::is_doc_name(&name) {
        return Err(Error::rejected(
            "a doc name must be [A-Za-z0-9._-]+.md, at most 128 characters, with no leading dot \
             and no ..",
            "name",
        ));
    }
    if src.extension().and_then(|e| e.to_str()) != Some("md") {
        return Err(Error::rejected("only a .md file can be shared", "path"));
    }
    let mut file =
        File::open(src).map_err(|e| Error::rejected(format!("cannot open: {e}"), "path"))?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(Error::rejected("not a regular file", "path"));
    }
    if meta.len() > MAX_BYTES {
        return Err(Error::rejected(
            format!("larger than {MAX_BYTES} bytes"),
            "path",
        ));
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::rejected(
            format!("larger than {MAX_BYTES} bytes"),
            "path",
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| Error::rejected("not valid UTF-8", "path"))?;
    // The names are shown too (the list, the link): scanned like the text.
    let file_name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in [file_name.as_str(), name.as_str()] {
        if let Some(rule) = secrets::scan_str(n) {
            return Err(Error::rejected(
                format!("secret detected (rule {rule}) in the file name"),
                "path",
            ));
        }
    }
    if let Some((rule, line)) = find_secret(&text) {
        return Err(Error::rejected(
            format!("secret detected (rule {rule}) on line {line}"),
            "path",
        ));
    }
    // And the text as the viewer shows it: entities and backslash escapes decoded.
    if let Some(rule) = secrets::scan_str(&shown_text(&text)) {
        return Err(Error::rejected(
            format!(
                "secret detected (rule {rule}) in the text as shown (entities and escapes decoded)"
            ),
            "path",
        ));
    }

    let (images, skipped) = collect_images(&text, src);

    let dir = docs_dir(state);
    match fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(Error::other("docs/ in the state folder is not a folder")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        Err(e) => return Err(e.into()),
    }
    let target = dir.join(&name);
    let replaced = fs::symlink_metadata(&target).is_ok();
    let r = rand::random::<u64>();
    let tmp = dir.join(format!(".share-{r}.tmp"));
    let tmp_img = dir.join(format!(".share-{r}.img.tmp"));
    let old_img = dir.join(format!(".share-{r}.old.tmp"));
    let img_root = images_dir(state, &name);
    let img = img_root.join(text_stamp(&text));
    // All or nothing: the new images go in beside the old text's (their own stamp folder), then
    // the text replaces the old in one rename. Until then nothing the old text names has moved;
    // if that rename fails, what was put in is taken out again.
    let mut placed = false;
    let mut moved_old = false;
    let written = (|| -> std::io::Result<()> {
        write_new(&tmp, text.as_bytes())?;
        if images.is_empty() {
            return fs::rename(&tmp, &target);
        }
        fs::DirBuilder::new().mode(0o700).create(&tmp_img)?;
        let mut manifest = BTreeMap::new();
        for c in &images {
            write_new(&tmp_img.join(&c.file), &c.bytes)?;
            manifest.insert(c.key.clone(), c.file.clone());
        }
        write_new(
            &tmp_img.join("manifest.json"),
            serde_json::to_string(&manifest)?.as_bytes(),
        )?;
        File::open(&tmp_img)?.sync_all()?;
        match fs::symlink_metadata(&img_root) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => fs::remove_file(&img_root)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if !real_dir(&img_root) {
            fs::DirBuilder::new().mode(0o700).create(&img_root)?;
        }
        // The same text shared again: its folder is replaced (kept aside until the end).
        if fs::symlink_metadata(&img).is_ok() {
            fs::rename(&img, &old_img)?;
            moved_old = true;
        }
        fs::rename(&tmp_img, &img)?;
        placed = true;
        fs::rename(&tmp, &target)
    })();
    if let Err(e) = written {
        if placed {
            let _ = fs::remove_dir_all(&img);
        }
        if moved_old {
            let _ = fs::rename(&old_img, &img);
        }
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_dir_all(&tmp_img);
        return Err(e.into());
    }
    let _ = fs::remove_dir_all(&old_img);
    prune_images(state, &name);
    File::open(&dir)?.sync_all()?;
    let expires = Timestamp::now().plus(time::Duration::days(TTL_DAYS));
    Ok(json!({
        "name": name,
        "link": format!("/docs/{name}"),
        "title": title_of(&text, &name),
        "replaced": replaced,
        "images": images.len(),
        "skipped": skipped,
        "expiresAt": expires,
    }))
}

/// Removes from `docs/<name>.img/` every stamp folder but the one of the text now on disk
/// (another share of the same name may have finished meanwhile: its images are kept), and the
/// folder itself once empty.
fn prune_images(state: &Path, name: &str) {
    let root = images_dir(state, name);
    if !real_dir(&root) {
        return;
    }
    let keep = fs::read(docs_dir(state).join(name))
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|t| text_stamp(&t));
    if let Ok(rd) = fs::read_dir(&root) {
        for e in rd.filter_map(|e| e.ok()) {
            if keep.as_deref() == e.file_name().to_str() {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    let _ = fs::remove_dir_all(e.path());
                }
                _ => {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }
    let _ = fs::remove_dir(&root);
}

/// The text a doc shows, as the parser decodes it (entities, backslash escapes), with each
/// link's and image's target and title after it: what the secret scan must also see.
fn shown_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut targets = String::new();
    for ev in Parser::new_ext(text, options()) {
        match ev {
            Event::Text(t)
            | Event::Code(t)
            | Event::Html(t)
            | Event::InlineHtml(t)
            | Event::InlineMath(t)
            | Event::DisplayMath(t) => out.push_str(&t),
            Event::Start(Tag::Link {
                dest_url, title, ..
            })
            | Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                for part in [dest_url, title] {
                    targets.push_str(&part);
                    targets.push('\n');
                }
            }
            Event::SoftBreak | Event::HardBreak | Event::Rule => out.push('\n'),
            Event::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image,
            ) => {}
            Event::End(_) => out.push('\n'),
            _ => {}
        }
    }
    out.push('\n');
    out.push_str(&targets);
    out
}

/// A new file, mode 0600, written and synced.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// The rule that finds a secret in `text`, scanned whole as every other write is, and a
/// 1-based line to look at. Only on a hit is the line looked for: the first line that holds a secret on its
/// own, else (a secret spread over lines, like a private key) the last line from which the
/// rest of the text still holds one.
pub fn find_secret(text: &str) -> Option<(&'static str, usize)> {
    let rule = secrets::scan_str(text)?;
    let lines: Vec<&str> = text.split('\n').collect();
    if let Some(i) = lines.iter().position(|l| secrets::scan_str(l).is_some()) {
        return Some((rule, i + 1));
    }
    let (mut lo, mut hi) = (0, lines.len() - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if secrets::scan_str(&lines[mid..].join("\n")).is_some() {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some((rule, lo + 1))
}

// ---------------------------------------------------------------------------------------------
// Reading (the hub)

/// What `/state` carries about docs: how many, and when the newest was shared.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub count: usize,
    pub newest_at: Option<Timestamp>,
}

/// A directory entry that is a doc: a valid name and a regular file (the entry's own type, so a
/// symlink is never one).
fn doc_entries(dir: &Path) -> Vec<(String, fs::Metadata)> {
    if !real_dir(dir) {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if !validate::is_doc_name(&name) || !e.file_type().ok()?.is_file() {
                return None;
            }
            let meta = fs::symlink_metadata(e.path()).ok()?;
            (meta.is_file() && meta.len() <= MAX_BYTES).then_some((name, meta))
        })
        .collect()
}

fn mtime(meta: &fs::Metadata) -> Option<Timestamp> {
    let t = meta.modified().ok()?;
    Timestamp::from_datetime(time::OffsetDateTime::from(t)).ok()
}

/// Whether a doc last shared at `meta`'s time is past its [`TTL_DAYS`] at `now`. A time that
/// cannot be read counts as expired.
fn expired(meta: &fs::Metadata, now: Timestamp) -> bool {
    match mtime(meta) {
        Some(at) => now > at.plus(time::Duration::days(TTL_DAYS)),
        None => true,
    }
}

/// When a doc expires.
fn expires_at(meta: &fs::Metadata) -> Option<Timestamp> {
    mtime(meta).map(|at| at.plus(time::Duration::days(TTL_DAYS)))
}

/// Count and newest time of the live docs, from the directory alone (no file is opened).
pub fn summary(state: &Path, now: Timestamp) -> Summary {
    let entries: Vec<_> = doc_entries(&docs_dir(state))
        .into_iter()
        .filter(|(_, m)| !expired(m, now))
        .collect();
    Summary {
        count: entries.len(),
        newest_at: entries.iter().filter_map(|(_, m)| mtime(m)).max(),
    }
}

/// Item ids whose links point at each doc, by doc name.
fn linked_from(conn: &Connection) -> Result<BTreeMap<String, Vec<String>>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT i.id, json_extract(l.value, '$.url') FROM items i, json_each(i.links) l
         WHERE json_extract(l.value, '$.url') LIKE '/docs/%' ORDER BY i.id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut by_doc: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in rows {
        let (id, url) = row?;
        if let Some(name) = url.strip_prefix("/docs/") {
            by_doc.entry(name.to_string()).or_default().push(id);
        }
    }
    Ok(by_doc)
}

/// Opens `docs/<name>` only if it is a regular file directly inside the real `docs/`: not a
/// symlink (checked before opening, and the opened file must be that same file), and its
/// folder's canonical path is `docs/`'s. `None`: no such doc. The caller has checked the name.
fn open_doc(state: &Path, name: &str, now: Timestamp) -> Option<(String, fs::Metadata)> {
    debug_assert!(validate::is_doc_name(name));
    let dir = docs_dir(state);
    if !real_dir(&dir) {
        return None;
    }
    let path = dir.join(name);
    let before = fs::symlink_metadata(&path).ok()?;
    if !before.is_file() || before.len() > MAX_BYTES || expired(&before, now) {
        return None;
    }
    let canon_dir = fs::canonicalize(&dir).ok()?;
    if fs::canonicalize(&path).ok()?.parent() != Some(canon_dir.as_path()) {
        return None;
    }
    let mut f = File::open(&path).ok()?;
    let meta = f.metadata().ok()?;
    // The file opened is the one checked: not swapped for a symlink in between.
    if !meta.is_file() || meta.dev() != before.dev() || meta.ino() != before.ino() {
        return None;
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut f)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    Some((String::from_utf8(bytes).ok()?, meta))
}

/// `GET /docs`: every doc, newest first (then by name).
pub fn list(state: &Path, conn: &Connection, now: Timestamp) -> Result<Value> {
    let links = linked_from(conn)?;
    let mut docs: Vec<(Option<Timestamp>, String, Value)> = doc_entries(&docs_dir(state))
        .into_iter()
        .filter_map(|(name, _)| {
            // Read through the same checks as a single doc, for its title.
            let (text, meta) = open_doc(state, &name, now)?;
            let at = mtime(&meta);
            let v = json!({
                "name": name,
                "title": title_of(&text, &name),
                "sharedAt": at,
                "expiresAt": expires_at(&meta),
                "bytes": meta.len(),
                "linkedFrom": links.get(&name).cloned().unwrap_or_default(),
            });
            Some((at, name, v))
        })
        .collect();
    docs.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    Ok(json!({ "docs": docs.into_iter().map(|d| d.2).collect::<Vec<_>>() }))
}

/// `GET /docs/:name`: one doc, rendered. `None`: no such doc. The caller has checked the name.
///
/// `hosts` are the settings' link hosts: a link to one of them is an anchor.
pub fn get(
    state: &Path,
    conn: &Connection,
    name: &str,
    now: Timestamp,
    hosts: &[String],
) -> Result<Option<Value>> {
    let Some((text, meta)) = open_doc(state, name, now) else {
        return Ok(None);
    };
    let links = linked_from(conn)?;
    let stamp = text_stamp(&text);
    let images = manifest(state, name, &stamp)
        .into_iter()
        .map(|(k, f)| (k, format!("{stamp}-{f}")))
        .collect();
    Ok(Some(json!({
        "name": name,
        "title": title_of(&text, name),
        "sharedAt": mtime(&meta),
        "expiresAt": expires_at(&meta),
        "html": render_doc(&text, name, &images, hosts),
        "linkedFrom": links.get(name).cloned().unwrap_or_default(),
    })))
}

/// Reads `docs/<name>.img/<stamp>/<file>` only if it is a regular file directly inside that
/// folder, and `docs/`, the image folder and the stamp folder are each a real folder (no
/// symlink at any step), at most `max` bytes.
fn read_image_file(state: &Path, name: &str, stamp: &str, file: &str, max: u64) -> Option<Vec<u8>> {
    let root = images_dir(state, name);
    let dir = root.join(stamp);
    if !real_dir(&docs_dir(state)) || !real_dir(&root) || !real_dir(&dir) {
        return None;
    }
    let path = dir.join(file);
    let before = fs::symlink_metadata(&path).ok()?;
    if !before.is_file() || before.len() > max {
        return None;
    }
    let canon_dir = fs::canonicalize(&dir).ok()?;
    if fs::canonicalize(&path).ok()?.parent() != Some(canon_dir.as_path()) {
        return None;
    }
    let mut f = File::open(&path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.dev() != before.dev() || meta.ino() != before.ino() {
        return None;
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut f)
        .take(max + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// The image manifest of a doc's text with `stamp`: the path as written in the markdown to the
/// copy's file name. Empty when it has none, or it cannot be read; an entry naming anything but
/// a copy's file name is dropped.
fn manifest(state: &Path, name: &str, stamp: &str) -> BTreeMap<String, String> {
    if !is_stamp(stamp) {
        return BTreeMap::new();
    }
    let Some(bytes) = read_image_file(state, name, stamp, "manifest.json", MANIFEST_MAX) else {
        return BTreeMap::new();
    };
    let map: BTreeMap<String, String> = serde_json::from_slice(&bytes).unwrap_or_default();
    map.into_iter().filter(|(_, f)| is_copy_name(f)).collect()
}

/// `GET /docs/<name>/img/<stamp>-<n>.<ext>`: one of a live doc's copied images, with its
/// content type. `None`: no such doc or image. The caller has checked the name and the file
/// name ([`is_image_file`]).
pub fn image(
    state: &Path,
    name: &str,
    file: &str,
    now: Timestamp,
) -> Option<(Vec<u8>, &'static str)> {
    debug_assert!(validate::is_doc_name(name) && is_image_file(file));
    let (stamp, copy) = file.split_once('-')?;
    if !doc_live(state, name, now) {
        return None;
    }
    // Only a file the manifest names: a stray file in the folder is not served.
    if !manifest(state, name, stamp).values().any(|f| f == copy) {
        return None;
    }
    let bytes = read_image_file(state, name, stamp, copy, IMAGE_MAX)?;
    magic_ok(&image_ext(copy), &bytes).then_some((bytes, image_type(copy)))
}

/// Whether `docs/<name>` is a live doc now: a regular file in the real `docs/`, not expired.
fn doc_live(state: &Path, name: &str, now: Timestamp) -> bool {
    let dir = docs_dir(state);
    real_dir(&dir)
        && fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file() && !expired(&m, now))
}

/// Removes `docs/<doc>.img` unless `docs/<doc>` is live, looked at just now: a share may have
/// renewed it since the caller decided. Returns whether it went. Used by [`purge`].
#[doc(hidden)]
pub fn remove_images_unless_live(state: &Path, doc: &str, now: Timestamp) -> bool {
    if !validate::is_doc_name(doc) || !real_dir(&docs_dir(state)) || doc_live(state, doc, now) {
        return false;
    }
    let path = images_dir(state, doc);
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(&path).is_ok(),
        Ok(_) => fs::remove_file(&path).is_ok(),
        Err(_) => false,
    }
}

/// Removes the expired docs and their images, image folders whose doc is gone, and share
/// leftovers more than an hour old. Returns how many docs went. The hub runs it when it starts
/// and every hour. Each removal looks at the doc again just before (a share may have renewed
/// it meanwhile); a `docs/` that is a symlink is left alone.
pub fn purge(state: &Path, now: Timestamp) -> usize {
    let dir = docs_dir(state);
    if !real_dir(&dir) {
        return 0;
    }
    let Ok(rd) = fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    let live: std::collections::BTreeSet<String> = doc_entries(&dir)
        .into_iter()
        .filter(|(_, m)| !expired(m, now))
        .map(|(n, _)| n)
        .collect();
    for e in rd.filter_map(|e| e.ok()) {
        let Ok(fname) = e.file_name().into_string() else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if validate::is_doc_name(&fname) && meta.is_file() {
            if !live.contains(&fname) && expired(&meta, now) && !doc_live(state, &fname, now) {
                let _ = fs::remove_file(e.path());
                remove_images_unless_live(state, &fname, now);
                removed += 1;
            }
        } else if let Some(doc) = fname.strip_suffix(".img") {
            if !live.contains(doc) {
                remove_images_unless_live(state, doc, now);
            }
        } else if fname.starts_with(".share-")
            && mtime(&meta).is_none_or(|at| now > at.plus(time::Duration::hours(1)))
        {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(e.path());
            } else {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    removed
}

// ---------------------------------------------------------------------------------------------
// Rendering

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// The text of the first level-1 heading, on one line, else `name`.
pub fn title_of(text: &str, name: &str) -> String {
    let mut inside = false;
    let mut title = String::new();
    for ev in Parser::new_ext(text, options()) {
        match ev {
            Event::Start(Tag::Heading {
                level: HeadingLevel::H1,
                ..
            }) => inside = true,
            Event::End(TagEnd::Heading(HeadingLevel::H1)) if inside => break,
            Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) if inside => {
                title.push_str(&t)
            }
            Event::SoftBreak | Event::HardBreak if inside => title.push(' '),
            _ => {}
        }
    }
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        name.to_string()
    } else {
        title.chars().take(200).collect()
    }
}

/// Escapes text for an element's content or a quoted attribute value.
fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// A link target the renderer makes an anchor for: one the item link allowlist takes
/// ([`validate::check_url`] on the settings' link hosts), or a fragment on this page (`#` and
/// `[A-Za-z0-9._-]`).
fn allowed_href(dest: &str, hosts: &[String]) -> bool {
    if let Some(frag) = dest.strip_prefix('#') {
        return frag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    }
    validate::check_url(dest, hosts).is_ok()
}

/// Markdown to HTML, safe by construction:
/// - every text, code span, code block and raw HTML (block or inline) is escaped text;
/// - links are anchors only when [`allowed_href`] takes the target, otherwise their text
///   alone; `https://` and `codex://` anchors open apart (`target="_blank"`,
///   `rel="noopener noreferrer"`); titles are dropped;
/// - images are their alt text in brackets, never an `<img>` ([`render_doc`] shows a doc's
///   copied ones);
/// - a task list's box is the text `[ ]` or `[x]`;
/// - anything else (footnotes, math, metadata: not enabled) is its text, or nothing.
///
/// Only the tags and attributes in [`ALLOWED_TAGS`] are written.
pub fn render(text: &str, hosts: &[String]) -> String {
    render_doc(text, "", &BTreeMap::new(), hosts)
}

/// A fenced block's language, for the page's highlighting: the info string's first word,
/// lower-cased, when it is 1 to 32 of `[a-z0-9_+#-]`. Anything else is no language. Written
/// as is into `class="language-<name>"`, so nothing outside that set ever reaches the HTML.
pub fn code_language(info: &str) -> Option<String> {
    let word = info.split_whitespace().next()?.to_lowercase();
    let ok = (1..=32).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_+#-".contains(&b));
    ok.then_some(word)
}

/// [`render`], with the images `images` (from the doc's manifest) has a copy of as
/// `<img src="/docs/<name>/img/<file>" alt="...">`. Any other image is its alt text.
pub fn render_doc(
    text: &str,
    name: &str,
    images: &BTreeMap<String, String>,
    hosts: &[String],
) -> String {
    let mut out = String::with_capacity(text.len() * 3 / 2);
    // Per open link: whether an anchor was written for it.
    let mut links: Vec<bool> = Vec::new();
    // Inside an image: its alt text, and the copy to show if there is one.
    let mut image_depth = 0usize;
    let mut alt = String::new();
    let mut image_file: Option<String> = None;
    let mut in_head = false;
    for ev in Parser::new_ext(text, options()) {
        if image_depth > 0 {
            match ev {
                Event::Start(Tag::Image { .. }) => image_depth += 1,
                Event::End(TagEnd::Image) => {
                    image_depth -= 1;
                    if image_depth == 0 {
                        match image_file.take() {
                            Some(file) => {
                                out.push_str("<img src=\"/docs/");
                                out.push_str(name);
                                out.push_str("/img/");
                                out.push_str(&file);
                                out.push_str("\" alt=\"");
                                escape(&mut out, &alt);
                                out.push_str("\">");
                            }
                            None => {
                                out.push('[');
                                escape(&mut out, &alt);
                                out.push(']');
                            }
                        }
                        alt.clear();
                    }
                }
                Event::Text(t)
                | Event::Code(t)
                | Event::Html(t)
                | Event::InlineHtml(t)
                | Event::InlineMath(t)
                | Event::DisplayMath(t) => alt.push_str(&t),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                _ => {}
            }
            continue;
        }
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level, .. } => {
                    out.push('<');
                    out.push_str(heading(level));
                    out.push('>');
                }
                Tag::BlockQuote(_) => out.push_str("<blockquote>"),
                Tag::CodeBlock(CodeBlockKind::Fenced(info)) => match code_language(&info) {
                    Some(lang) => {
                        out.push_str("<pre><code class=\"language-");
                        out.push_str(&lang);
                        out.push_str("\">");
                    }
                    None => out.push_str("<pre><code>"),
                },
                Tag::CodeBlock(_) | Tag::HtmlBlock => out.push_str("<pre><code>"),
                Tag::List(Some(start)) if start != 1 => {
                    out.push_str(&format!("<ol start=\"{start}\">"))
                }
                Tag::List(Some(_)) => out.push_str("<ol>"),
                Tag::List(None) => out.push_str("<ul>"),
                Tag::Item => out.push_str("<li>"),
                Tag::Table(_) => out.push_str("<table>"),
                Tag::TableHead => {
                    in_head = true;
                    out.push_str("<thead><tr>");
                }
                Tag::TableRow => out.push_str("<tr>"),
                Tag::TableCell => out.push_str(if in_head { "<th>" } else { "<td>" }),
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Link { dest_url, .. } => {
                    let ok = allowed_href(&dest_url, hosts);
                    if ok {
                        out.push_str("<a href=\"");
                        escape(&mut out, &dest_url);
                        out.push('"');
                        if dest_url.starts_with("https://") || dest_url.starts_with("codex://") {
                            out.push_str(" rel=\"noopener noreferrer\" target=\"_blank\"");
                        }
                        out.push('>');
                    }
                    links.push(ok);
                }
                Tag::Image { dest_url, .. } => {
                    image_depth = 1;
                    // Shown only when the name is a doc name (written as is into the src) and
                    // the manifest has a copy of exactly this path.
                    image_file = validate::is_doc_name(name)
                        .then(|| image_ref(&dest_url).ok())
                        .flatten()
                        .and_then(|k| images.get(&k).cloned())
                        .filter(|f| is_image_file(f));
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => out.push_str("</p>"),
                TagEnd::Heading(level) => {
                    out.push_str("</");
                    out.push_str(heading(level));
                    out.push('>');
                }
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>"),
                TagEnd::CodeBlock | TagEnd::HtmlBlock => out.push_str("</code></pre>"),
                TagEnd::List(true) => out.push_str("</ol>"),
                TagEnd::List(false) => out.push_str("</ul>"),
                TagEnd::Item => out.push_str("</li>"),
                TagEnd::Table => out.push_str("</tbody></table>"),
                TagEnd::TableHead => {
                    in_head = false;
                    out.push_str("</tr></thead><tbody>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => out.push_str(if in_head { "</th>" } else { "</td>" }),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                // Closed only if it was opened: a refused link wrote no anchor.
                TagEnd::Link => out.push_str(match links.pop() {
                    Some(true) => "</a>",
                    _ => "",
                }),
                _ => {}
            },
            Event::Code(t) => {
                out.push_str("<code>");
                escape(&mut out, &t);
                out.push_str("</code>");
            }
            Event::Text(t)
            | Event::Html(t)
            | Event::InlineHtml(t)
            | Event::InlineMath(t)
            | Event::DisplayMath(t)
            | Event::FootnoteReference(t) => escape(&mut out, &t),
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br>"),
            Event::Rule => out.push_str("<hr>"),
            Event::TaskListMarker(done) => out.push_str(if done { "[x] " } else { "[ ] " }),
        }
    }
    out
}

fn heading(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 => "h1",
        HeadingLevel::H2 => "h2",
        HeadingLevel::H3 => "h3",
        HeadingLevel::H4 => "h4",
        HeadingLevel::H5 => "h5",
        HeadingLevel::H6 => "h6",
    }
}
