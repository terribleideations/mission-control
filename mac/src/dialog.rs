//! The clipboard and the two questions the app asks (slice 16), with no new crate: the
//! clipboard through `/usr/bin/pbpaste`, the questions as `display dialog` through
//! `/usr/bin/osascript`. The words go to the script as arguments (`on run argv`), never into
//! its text, so nothing in them is ever read as script.
//!
//! Probe mode (debug builds, tests) shows nothing: the clipboard is `<probe>/clipboard`, a
//! question is logged as `ask <text>` and answered by `<probe>/answer` (`yes`; anything else or
//! no file is no), and a message is logged as `tell <text>`.

use std::process::{Command, Stdio};

/// The most of the clipboard read: a pairing link is about 80 characters.
const MAX_CLIPBOARD: usize = 4096;

/// The clipboard's text (at most [`MAX_CLIPBOARD`] bytes), or empty.
pub fn clipboard() -> String {
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::probe::folder() {
        let mut t = std::fs::read_to_string(dir.join("clipboard")).unwrap_or_default();
        t.truncate(MAX_CLIPBOARD);
        return t;
    }
    let out = Command::new("/usr/bin/pbpaste")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let mut b = o.stdout;
            b.truncate(MAX_CLIPBOARD);
            String::from_utf8_lossy(&b).into_owned()
        }
        _ => String::new(),
    }
}

/// The `osascript` command for a dialog with `text`, a Cancel button when `ok` is not the only
/// one, and the app's name as its title.
pub fn command(text: &str, ok: &str, cancel: bool) -> Command {
    let buttons = if cancel {
        "buttons {\"Cancel\", (item 2 of argv)} default button 2 cancel button 1"
    } else {
        "buttons {(item 2 of argv)} default button 1"
    };
    let mut c = Command::new("/usr/bin/osascript");
    c.arg("-e")
        .arg("on run argv")
        .arg("-e")
        .arg("activate")
        .arg("-e")
        .arg(format!(
            "display dialog (item 1 of argv) {buttons} with title (item 3 of argv)"
        ))
        .arg("-e")
        .arg("end run")
        .arg(text)
        .arg(ok)
        .arg(crate::app_name())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

/// Asks `text`, with `ok` and Cancel. Whether the answer was `ok`. Blocks until answered: call
/// it off the main thread.
pub fn confirm(text: &str, ok: &str) -> bool {
    #[cfg(debug_assertions)]
    if let Some(dir) = crate::probe::folder() {
        crate::probe::write(&format!("ask {text}"));
        let a = std::fs::read_to_string(dir.join("answer")).unwrap_or_default();
        return a.trim() == "yes";
    }
    command(text, ok, true)
        .status()
        .is_ok_and(|s| s.success())
}

/// Says `text`, with OK. Blocks until it is closed: call it off the main thread.
pub fn tell(text: &str) {
    crate::log(text);
    #[cfg(debug_assertions)]
    if crate::probe::on() {
        crate::probe::write(&format!("tell {text}"));
        return;
    }
    let _ = command(text, "OK", false).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_are_arguments_never_script() {
        let text = "Pair with \"x\" & do shell script \"rm -rf ~\"";
        let c = command(text, "Pair", true);
        assert_eq!(c.get_program(), "/usr/bin/osascript");
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // The script is the four -e lines; the words come after, as argv.
        assert_eq!(args.len(), 11, "{args:?}");
        for (i, a) in args.iter().enumerate().take(8) {
            if i % 2 == 0 {
                assert_eq!(a, "-e");
            } else {
                assert!(!a.contains("rm -rf") && !a.contains("Pair with"), "{a}");
            }
        }
        assert_eq!(args[8], text);
        assert_eq!(args[9], "Pair");
        assert!(args[5].contains("cancel button 1"), "{}", args[5]);
        let one = command("Done.", "OK", false);
        let args: Vec<String> = one
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args[5].contains("Cancel"), "{}", args[5]);
    }
}
