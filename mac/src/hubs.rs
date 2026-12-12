//! The hubs the app shows (slice 16). The local hub is always first: it is reached over the
//! Unix socket with no token, and its page keeps the origin it always had, `mc://localhost/`.
//! Any other hub is a remote hub: another Mac's hub, reached the way the phone reaches one
//! (HTTPS inside the tailnet through `tailscale serve`, with a device token). Each remote hub's
//! page has an origin of its own, `mc://<key>/`, so its saved marks and drafts are its own.
//!
//! The list on disk (`hubs.json` in the app's app-support folder, or the probe folder) holds
//! each remote hub's address, label and key, and which hub is in front. Never the token: that
//! is in the Keychain ([`crate::keychain`]). Which hubs are open (each in a tab or a window of
//! its own, slice 17) is kept beside it in `open.json`, so `hubs.json` keeps its form and an
//! older app can still read it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The local hub's key: the host of its page's origin, `mc://localhost/`, as it always was.
pub const LOCAL: &str = "localhost";

const FILE: &str = "hubs.json";
const OPEN_FILE: &str = "open.json";

/// A remote hub, as the list keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    /// The host of its page's origin (`mc://<key>/`): `h` and 16 hex digits from the address.
    pub key: String,
    /// Its tailnet name (`macbook.tail1234.ts.net`): it is reached at `https://<host>/`.
    pub host: String,
    /// Its name, as its own page gave it when it was added.
    pub label: String,
}

/// The list, as kept on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The hub in front: [`LOCAL`] or a remote hub's key (slice 16: the hub the main window
    /// showed).
    #[serde(default = "local")]
    pub main: String,
    #[serde(default)]
    pub remotes: Vec<Remote>,
}

fn local() -> String {
    LOCAL.to_string()
}

/// The local hub alone, shown in the main window.
impl Default for List {
    fn default() -> List {
        List {
            main: local(),
            remotes: Vec::new(),
        }
    }
}

impl List {
    /// The list in the file at `path`. A missing file is the local hub alone; a file that
    /// cannot be read or is not a list is logged and taken as the local hub alone too (the
    /// app never stops for it), and every entry that is not a valid hub is left out.
    pub fn load(path: &Path) -> List {
        let mut l = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice::<List>(&b).unwrap_or_else(|e| {
                crate::log(&format!(
                    "{}: {e}; showing the local hub only",
                    path.display()
                ));
                List::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => List::default(),
            Err(e) => {
                crate::log(&format!(
                    "{}: {e}; showing the local hub only",
                    path.display()
                ));
                List::default()
            }
        };
        l.remotes.retain(|r| {
            is_tailnet_name(&r.host) && r.key == key_for(&r.host) && label_ok(&r.label)
        });
        let mut seen = std::collections::HashSet::new();
        l.remotes.retain(|r| seen.insert(r.key.clone()));
        if l.main.is_empty() || l.key(&l.main).is_none() {
            l.main = local();
        }
        l
    }

    /// Writes the list to `path` (its folder made if need be), through a temporary file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    /// Whether `key` is a hub in the list (the local hub always is): the key itself.
    pub fn key(&self, key: &str) -> Option<&str> {
        if key == LOCAL {
            return Some(LOCAL);
        }
        self.remote(key).map(|r| r.key.as_str())
    }

    pub fn remote(&self, key: &str) -> Option<&Remote> {
        self.remotes.iter().find(|r| r.key == key)
    }

    /// Adds `host` with `label`, or renames it if it is there already. Its key.
    pub fn add(&mut self, host: &str, label: &str) -> String {
        let key = key_for(host);
        match self.remotes.iter_mut().find(|r| r.key == key) {
            Some(r) => r.label = label.to_string(),
            None => self.remotes.push(Remote {
                key: key.clone(),
                host: host.to_string(),
                label: label.to_string(),
            }),
        }
        key
    }

    /// Removes the remote hub `key`; the main window goes back to the local hub if it showed
    /// it. Whether it was there.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.remotes.len();
        self.remotes.retain(|r| r.key != key);
        if self.main == key {
            self.main = local();
        }
        self.remotes.len() != before
    }
}

/// Where the list is kept: the probe folder in probe mode, else the app's app-support folder.
/// The open hubs' file, beside the list.
pub fn open_path(list: &Path) -> PathBuf {
    list.with_file_name(OPEN_FILE)
}

/// The open hubs, as kept on disk: their keys, in tab order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    #[serde(default)]
    pub open: Vec<String>,
}

impl Open {
    /// The open hubs in the file at `path`, as far as they are in `list` (each once). None
    /// open, or no file (an app from before slice 17), is the hub in front alone.
    pub fn load(path: &Path, list: &List) -> Open {
        let read: Open = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut open = Vec::new();
        for k in read.open {
            if list.key(&k).is_some() && !open.contains(&k) {
                open.push(k);
            }
        }
        if open.is_empty() {
            open.push(list.main.clone());
        }
        Open { open }
    }

    /// Writes the open hubs to `path`, through a temporary file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }
}

pub fn path(app: &tauri::AppHandle) -> Option<PathBuf> {
    use tauri::Manager;
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::probe::folder() {
        return Some(dir.join(FILE));
    }
    app.path().app_data_dir().ok().map(|d| d.join(FILE))
}

/// A hub's key from its tailnet name: `h` and the 64-bit FNV-1a hash of the name in hex. The
/// same name always gives the same key, so a hub removed and added again finds its marks.
pub fn key_for(host: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in host.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("h{h:016x}")
}

/// A label the menu may show: 1 to 40 characters, no control characters (as `mc`'s
/// `app_name`).
pub fn label_ok(label: &str) -> bool {
    let n = label.chars().count();
    (1..=40).contains(&n) && !label.chars().any(char::is_control)
}

/// A Tailscale MagicDNS name, by `mc`'s own rule (src/phone.rs `is_tailnet_name`; a test
/// keeps the two the same): lowercase DNS labels (1 to 63 of `a-z`, `0-9` and `-`, not
/// starting or ending with `-`), at least the machine's and the tailnet's, then `ts.net`.
pub fn is_tailnet_name(host: &str) -> bool {
    let Some(names) = host.strip_suffix(".ts.net") else {
        return false;
    };
    let labels: Vec<&str> = names.split('.').collect();
    host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len())
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

/// A pairing link, as `mc pair --mac` prints it: `https://<tailnet name>/#pair=<32 hex>`.
#[derive(Debug, PartialEq, Eq)]
pub struct PairLink {
    pub host: String,
    pub code: String,
}

/// Reads a pairing link from copied text (surrounding white space allowed, nothing else). The
/// host must be a tailnet name, over https, with no port, user name, path or query; the code
/// 32 lowercase hex digits. Anything else is `None`: the clipboard is not trusted.
pub fn parse_pair_link(text: &str) -> Option<PairLink> {
    let t = text.trim();
    if t.len() > 512 || !t.is_ascii() {
        return None;
    }
    let rest = t.strip_prefix("https://")?;
    let (host, fragment) = rest.split_once("/#pair=")?;
    let host = host.to_ascii_lowercase();
    let code_ok = fragment.len() == 32
        && fragment
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (is_tailnet_name(&host) && code_ok).then(|| PairLink {
        host,
        code: fragment.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mcw-hubs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join(FILE)
    }

    #[test]
    fn a_pairing_link_is_read_only_when_it_is_exactly_one() {
        let code = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_pair_link(&format!(
                "  https://Work-Mac.tail1234.ts.net/#pair={code}\n"
            )),
            Some(PairLink {
                host: "work-mac.tail1234.ts.net".into(),
                code: code.into()
            })
        );
        for bad in [
            format!("http://work.tail1234.ts.net/#pair={code}"),
            format!("https://work.tail1234.ts.net:8443/#pair={code}"),
            format!("https://me@work.tail1234.ts.net/#pair={code}"),
            format!("https://work.example.com/#pair={code}"),
            format!("https://work.ts.net/#pair={code}"),
            format!("https://work.tail1234.ts.net.evil.com/#pair={code}"),
            format!("https://work.tail1234.ts.net/x#pair={code}"),
            format!("https://work.tail1234.ts.net/?a=1#pair={code}"),
            format!("https://work.tail1234.ts.net/#pair={code}x"),
            format!("https://work.tail1234.ts.net/#pair={code}0"),
            format!("https://work.tail1234.ts.net/#pair={}", &code[1..]),
            format!("https://work.tail1234.ts.net/#pair={}", code.to_uppercase()),
            format!("x https://work.tail1234.ts.net/#pair={code}"),
            format!("https://work.tail1234.ts.net/#pair={code} https://other.tail1.ts.net/"),
            format!("https://127.0.0.1/#pair={code}"),
            "https://work.tail1234.ts.net/".into(),
            String::new(),
        ] {
            assert_eq!(parse_pair_link(&bad), None, "{bad}");
        }
    }

    #[test]
    fn the_tailnet_rule_is_mcs() {
        // The same function as src/phone.rs, character for character from its signature on.
        let src = include_str!("../../src/phone.rs");
        let mine = include_str!("hubs.rs");
        let body = |s: &str| {
            let i = s
                .find("pub fn is_tailnet_name(host: &str) -> bool {")
                .unwrap();
            let j = i + s[i..].find("\n}\n").unwrap();
            s[i..j].to_string()
        };
        assert_eq!(body(src), body(mine));
        assert!(is_tailnet_name("macbook.tail1234.ts.net"));
        assert!(!is_tailnet_name("macbook.ts.net"));
        assert!(!is_tailnet_name("MacBook.tail1234.ts.net"));
    }

    #[test]
    fn keys_come_from_the_address_and_never_name_the_local_hub() {
        let k = key_for("work.tail1234.ts.net");
        // FNV-1a 64 of the address: the same key in every release, so the list and the
        // Keychain item still match after an update.
        assert_eq!(k, "hde590972705ed142");
        assert!(k.len() == 17 && k.starts_with('h'), "{k}");
        assert_eq!(k, key_for("work.tail1234.ts.net"));
        assert_ne!(k, key_for("home.tail1234.ts.net"));
        assert!(
            k[1..]
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{k}"
        );
        assert_ne!(k, LOCAL);
    }

    #[test]
    fn the_open_hubs_are_kept_beside_the_list_and_only_hubs_in_it() {
        let path = scratch("open");
        let open = open_path(&path);
        assert_eq!(open.file_name().unwrap(), "open.json");
        assert_eq!(open.parent(), path.parent());
        let mut l = List::default();
        let k = l.add("work.tail1234.ts.net", "Work Control");
        // No file: the hub in front alone.
        assert_eq!(Open::load(&open, &l).open, vec![LOCAL.to_string()]);
        Open {
            open: vec![
                k.clone(),
                LOCAL.into(),
                k.clone(),
                "h0000000000000000".into(),
            ],
        }
        .save(&open)
        .unwrap();
        assert_eq!(
            Open::load(&open, &l).open,
            vec![k.clone(), LOCAL.to_string()]
        );
        // Every hub gone from the list: the hub in front alone.
        Open {
            open: vec!["h0000000000000000".into()],
        }
        .save(&open)
        .unwrap();
        assert_eq!(Open::load(&open, &l).open, vec![LOCAL.to_string()]);
        // Not a list of open hubs: the same.
        std::fs::write(&open, b"[1, 2]").unwrap();
        assert_eq!(Open::load(&open, &l).open, vec![LOCAL.to_string()]);
    }

    #[test]
    fn the_list_keeps_address_label_and_key_only() {
        let path = scratch("keep");
        assert_eq!(List::load(&path), List::default());
        assert_eq!(List::load(&path).main, LOCAL);
        let mut l = List::load(&path);
        let k = l.add("work.tail1234.ts.net", "Work Control");
        l.main = k.clone();
        l.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"main": k, "remotes": [{"key": k, "host": "work.tail1234.ts.net", "label": "Work Control"}]})
        );
        let back = List::load(&path);
        assert_eq!(back, l);
        // Added again: renamed, not doubled.
        let mut l = back;
        assert_eq!(l.add("work.tail1234.ts.net", "Work"), k);
        assert_eq!(l.remotes.len(), 1);
        assert_eq!(l.remotes[0].label, "Work");
        // Removed: the main window goes back to the local hub.
        assert!(l.remove(&k));
        assert!(!l.remove(&k));
        assert_eq!(l.main, LOCAL);
        assert!(l.remotes.is_empty());
    }

    #[test]
    fn a_bad_list_or_entry_is_left_out() {
        let path = scratch("bad");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(List::load(&path), List::default());
        let good = key_for("work.tail1234.ts.net");
        std::fs::write(
            &path,
            serde_json::json!({"main": "h0000000000000000", "remotes": [
                {"key": good, "host": "work.tail1234.ts.net", "label": "Work"},
                {"key": good, "host": "work.tail1234.ts.net", "label": "Twice"},
                {"key": key_for("evil.example.com"), "host": "evil.example.com", "label": "Evil"},
                {"key": "h0000000000000000", "host": "home.tail1234.ts.net", "label": "Wrong key"},
                {"key": key_for("x.tail1.ts.net"), "host": "x.tail1.ts.net", "label": ""}
            ]})
            .to_string(),
        )
        .unwrap();
        let l = List::load(&path);
        assert_eq!(l.remotes.len(), 1);
        assert_eq!(l.remotes[0].label, "Work");
        // The main window's hub is not in the list: the local hub.
        assert_eq!(l.main, LOCAL);
        // A token field is not a list's field.
        std::fs::write(
            &path,
            serde_json::json!({"main": "localhost", "remotes": [
                {"key": good, "host": "work.tail1234.ts.net", "label": "Work", "token": "x"}
            ]})
            .to_string(),
        )
        .unwrap();
        assert!(List::load(&path).remotes.is_empty());
    }
}
