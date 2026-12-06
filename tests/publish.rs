//! The tracked tree is fit to publish: no file, and no file's path, holds a name of the first
//! copy's owner, company or tailnet, in any case, text or binary. LICENSE alone may: its
//! copyright line names the owner.

use std::path::Path;
use std::process::Command;

/// The names, kept reversed so this file does not hold them itself.
fn names() -> Vec<String> {
    ["e0c8adliat", "pyimerej", "ymerejff", "xifyrotcaf", "ymerej"]
        .iter()
        .map(|w| w.chars().rev().collect())
        .collect()
}

#[test]
fn no_tracked_file_names_the_first_copys_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .expect("git");
    assert!(out.status.success(), "git ls-files: {out:?}");
    let files: Vec<&[u8]> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .collect();
    assert!(files.len() > 50, "only {} tracked files", files.len());
    let names = names();
    let mut found = Vec::new();
    let mut read = 0;
    for f in files {
        let rel = String::from_utf8_lossy(f).into_owned();
        if rel == "LICENSE" {
            continue;
        }
        let Ok(bytes) = std::fs::read(root.join(&rel)) else {
            continue; // deleted in the working tree, not yet staged
        };
        read += 1;
        let path = rel.to_ascii_lowercase();
        let body = bytes.to_ascii_lowercase();
        for n in &names {
            if path.contains(n.as_str()) {
                found.push(format!("{rel}: its path says {n}"));
            }
            if body.windows(n.len()).any(|w| w == n.as_bytes()) {
                found.push(format!("{rel} says {n}"));
            }
        }
    }
    assert!(read > 50, "only {read} files read");
    assert!(found.is_empty(), "{}", found.join("\n"));
}
