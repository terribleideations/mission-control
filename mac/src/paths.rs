//! Opening a local path from a message (TDD section 12, slice 6, "Opening a local path"). The
//! page hands the path over (`open_path`); this decides, by what is there, never by anything
//! the page says about it:
//!
//! - a folder opens in Finder; a folder that is a package (its name has an extension, such as
//!   `.app`) is shown selected in Finder instead, since opening it would run it;
//! - an image or a PDF opens in its default app;
//! - a text file, by a fixed list of extensions ([`TEXT`]), opens in the default text editor
//!   (`open -t`, which never runs anything);
//! - anything else is shown selected in Finder (`open -R`).
//!
//! Nothing is ever run: message text can come from other sessions, and a path could point at a
//! script or an app. The hub is not involved and cannot be asked for a path.

use std::path::{Path, PathBuf};

/// Pictures and PDFs: opened in their default app (Preview, as a rule).
const VIEWED: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "tif", "tiff", "bmp", "pdf",
];

/// Text by extension: markdown, text, logs, data, config and source code. Opened with
/// `open -t`, in the default text editor.
const TEXT: &[&str] = &[
    "md", "markdown", "txt", "text", "log", "json", "jsonl", "ndjson", "yaml", "yml", "toml",
    "ini", "cfg", "conf", "csv", "tsv", "xml", "html", "htm", "css", "scss", "diff", "patch",
    "sql", "rs", "js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "rb", "go", "java", "kt", "kts",
    "swift", "c", "h", "cc", "cpp", "hpp", "m", "mm", "cs", "php", "pl", "lua", "r", "scala", "sh",
    "bash", "zsh", "fish", "gradle", "proto", "graphql", "vue", "svelte", "tf", "lock",
];

/// What a path gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opening {
    /// `open <folder>`: a Finder window.
    Folder,
    /// `open <file>`: its default app (a picture or a PDF).
    View,
    /// `open -t <file>`: the default text editor.
    Text,
    /// `open -R <path>`: shown selected in Finder.
    Reveal,
}

/// Why a path is not opened, in words for the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Not a path the page may hand over (see [`resolve`]).
    NotAPath,
    /// Nothing is there.
    Missing,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refused::NotAPath => "not a local path",
            Refused::Missing => "not found",
        })
    }
}

/// The path as written in a message, made absolute: `/…` as it is, `~/…` under `home`. A
/// `:123` line number at the end is dropped. At most 4096 bytes, no control characters, at
/// least two parts (`/a/b`, `~/a`), no `.` or `..` part.
pub fn resolve(written: &str, home: &Path) -> Result<PathBuf, Refused> {
    if written.len() > 4096 || written.chars().any(char::is_control) {
        return Err(Refused::NotAPath);
    }
    let p = match written.rsplit_once(':') {
        Some((p, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => p,
        _ => written,
    };
    let path = if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else if p.starts_with('/') {
        PathBuf::from(p)
    } else {
        return Err(Refused::NotAPath);
    };
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 || parts.iter().any(|s| *s == "." || *s == "..") {
        return Err(Refused::NotAPath);
    }
    if !home.is_absolute() || !path.is_absolute() {
        return Err(Refused::NotAPath);
    }
    Ok(path)
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

/// What opening `path` does, by what is there now: the path with any symlink followed, and how
/// it opens.
pub fn classify(path: &Path) -> Result<(PathBuf, Opening), Refused> {
    let real = std::fs::canonicalize(path).map_err(|_| Refused::Missing)?;
    let meta = std::fs::metadata(&real).map_err(|_| Refused::Missing)?;
    let ext = extension(&real);
    let how = if meta.is_dir() {
        // A package (Foo.app, Bar.bundle, …) opened would run or install: shown instead.
        if ext.is_some() {
            Opening::Reveal
        } else {
            Opening::Folder
        }
    } else if !meta.is_file() {
        Opening::Reveal
    } else {
        match ext.as_deref() {
            Some(e) if VIEWED.contains(&e) => Opening::View,
            Some(e) if TEXT.contains(&e) => Opening::Text,
            _ => Opening::Reveal,
        }
    };
    Ok((real, how))
}

/// The `open` command for it. The path is absolute (it starts with `/`), so it is never read as
/// an option.
pub fn command(path: &Path, how: &Opening) -> std::process::Command {
    let mut c = std::process::Command::new("/usr/bin/open");
    match how {
        Opening::Folder | Opening::View => {}
        Opening::Text => {
            c.arg("-t");
        }
        Opening::Reveal => {
            c.arg("-R");
        }
    }
    c.arg(path);
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "mcw-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        fs::canonicalize(d).unwrap()
    }

    #[test]
    fn written_paths_resolve() {
        let home = Path::new("/Users/me");
        assert_eq!(
            resolve("/Users/me/notes.md", home),
            Ok(PathBuf::from("/Users/me/notes.md"))
        );
        assert_eq!(
            resolve("~/src/main.rs:123", home),
            Ok(PathBuf::from("/Users/me/src/main.rs"))
        );
        assert_eq!(
            resolve("/tmp/a:b", home),
            Ok(PathBuf::from("/tmp/a:b")),
            "only a number after the last colon is a line"
        );
        for bad in [
            "",
            "/",
            "/etc",
            "~/",
            "~",
            "relative/path",
            "~user/x",
            "/a/../b",
            "/a/./b",
            "/a/b\n",
            "/a/b\0",
            "https://example.com/a",
        ] {
            assert_eq!(resolve(bad, home), Err(Refused::NotAPath), "{bad:?}");
        }
        assert_eq!(
            resolve(&format!("/a/{}", "b".repeat(4096)), home),
            Err(Refused::NotAPath)
        );
    }

    #[test]
    fn what_is_there_decides() {
        let d = tmp();
        let make = |name: &str| {
            let p = d.join(name);
            fs::write(&p, b"x").unwrap();
            p
        };
        let md = make("notes.MD");
        let png = make("chart.png");
        let pdf = make("spec.pdf");
        let rs = make("main.rs");
        let cmd = make("run.command");
        fs::set_permissions(&cmd, fs::Permissions::from_mode(0o755)).unwrap();
        let sh_exec = make("build.sh");
        fs::set_permissions(&sh_exec, fs::Permissions::from_mode(0o755)).unwrap();
        let bin = make("tool");
        let app = d.join("Thing.app");
        fs::create_dir(&app).unwrap();
        let folder = d.join("folder");
        fs::create_dir(&folder).unwrap();
        // A link named like a picture to a script: what is there decides, not the name.
        let liar = d.join("innocent.png");
        symlink(&cmd, &liar).unwrap();
        for (p, want) in [
            (&md, Opening::Text),
            (&png, Opening::View),
            (&pdf, Opening::View),
            (&rs, Opening::Text),
            (&sh_exec, Opening::Text),
            (&cmd, Opening::Reveal),
            (&bin, Opening::Reveal),
            (&app, Opening::Reveal),
            (&folder, Opening::Folder),
            (&liar, Opening::Reveal),
        ] {
            let (real, how) = classify(p).unwrap();
            assert_eq!(how, want, "{p:?}");
            assert!(real.is_absolute());
        }
        assert_eq!(classify(&liar).unwrap().0, cmd);
        assert_eq!(classify(&d.join("missing.md")), Err(Refused::Missing));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_commands_never_run_anything() {
        let p = Path::new("/x/y.md");
        let args = |how: Opening| -> Vec<String> {
            command(p, &how)
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(command(p, &Opening::Text).get_program(), "/usr/bin/open");
        assert_eq!(args(Opening::Text), ["-t", "/x/y.md"]);
        assert_eq!(args(Opening::Reveal), ["-R", "/x/y.md"]);
        assert_eq!(args(Opening::View), ["/x/y.md"]);
        assert_eq!(args(Opening::Folder), ["/x/y.md"]);
    }
}
