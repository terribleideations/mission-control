//! Reading a message aloud in the window (slice 15, Voice). The page decides what and when, and
//! calls [`speak`] with the words; the call ends when the speech does, so the page can move on
//! to the next message and turn Stop back to Play. [`stop_speaking`] stops it at once.
//!
//! - The voice is the Mac's own `say` ([`SAY`]), with the system voice: no `-v`, no rate. The
//!   text goes on its standard input, never as an argument.
//! - One at a time: a new [`speak`] stops the one before (its call ends as stopped).
//! - Stop kills the process, mid-word.
//! - Probe mode speaks nothing: it logs `speak <text>` and `speak stop`.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// The Mac's speech command.
pub const SAY: &str = "/usr/bin/say";

/// The command that speaks: `say` with no arguments (the text comes on stdin).
pub fn say_command() -> Command {
    Command::new(SAY)
}

/// The speech in progress, if any: its number and its process.
#[derive(Default)]
pub struct Speech {
    cur: Mutex<Option<(u64, Child)>>,
    next: Mutex<u64>,
}

impl Speech {
    /// Stops what is being said, then starts `cmd` with `text` on its standard input. Returns
    /// the speech's number, for [`Speech::wait`].
    pub fn start(&self, mut cmd: Command, text: &str) -> std::io::Result<u64> {
        let mut cur = self.cur.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, mut old)) = cur.take() {
            end(&mut old);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            // Written on its own thread, so a long text never holds the lock; the pipe closes
            // when it is done, and `say` speaks what it read.
            let text = text.to_string();
            std::thread::spawn(move || {
                let _ = stdin.write_all(text.as_bytes());
            });
        }
        let n = {
            let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        *cur = Some((n, child));
        Ok(n)
    }

    /// Waits for speech `n` to end: true when it ran to its end, false when it was stopped or
    /// replaced.
    pub fn wait(&self, n: u64) -> bool {
        loop {
            {
                let mut cur = self.cur.lock().unwrap_or_else(|e| e.into_inner());
                match cur.as_mut() {
                    Some((m, child)) if *m == n => match child.try_wait() {
                        Ok(None) => {}
                        Ok(Some(_)) | Err(_) => {
                            *cur = None;
                            return true;
                        }
                    },
                    _ => return false,
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stops what is being said: the process is killed at once.
    pub fn stop(&self) {
        let mut cur = self.cur.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, mut child)) = cur.take() {
            end(&mut child);
        }
    }
}

/// Kills and reaps a speech process.
fn end(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Reads `text` aloud; ends when the speech does. True when it ran to its end, false when it
/// was stopped, replaced, or could not start.
#[tauri::command]
pub async fn speak(
    speech: tauri::State<'_, std::sync::Arc<Speech>>,
    window: tauri::WebviewWindow,
    text: String,
) -> Result<bool, ()> {
    // A quiet hub's page speaks nothing (slice 16).
    if !crate::page_showing(&window, "speak") {
        return Ok(false);
    }
    #[cfg(debug_assertions)]
    if crate::probe::on() {
        crate::probe::write(&format!("speak {text}"));
        return Ok(true);
    }
    let speech = std::sync::Arc::clone(&speech);
    let n = match speech.start(say_command(), &text) {
        Ok(n) => n,
        Err(e) => {
            crate::log(&format!("{SAY}: {e}"));
            return Ok(false);
        }
    };
    Ok(tauri::async_runtime::spawn_blocking(move || speech.wait(n))
        .await
        .unwrap_or(false))
}

/// Stops the speech at once (the page's Stop, typing, sending, another thread, Voice off).
#[tauri::command]
pub fn stop_speaking(
    speech: tauri::State<'_, std::sync::Arc<Speech>>,
    window: tauri::WebviewWindow,
) {
    if !crate::page_showing(&window, "speak stop") {
        return;
    }
    #[cfg(debug_assertions)]
    if crate::probe::on() {
        crate::probe::write("speak stop");
    }
    speech.stop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mcw-speech-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn alive(pid: u32) -> bool {
        // Signal 0 checks only that the process exists (a reaped one does not).
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[test]
    fn the_voice_is_say_with_no_arguments() {
        let c = say_command();
        assert_eq!(c.get_program(), "/usr/bin/say");
        assert_eq!(c.get_args().count(), 0);
    }

    #[test]
    fn the_text_goes_on_standard_input_and_the_wait_ends_with_the_process() {
        let d = scratch("stdin");
        let out = d.join("heard.txt");
        let speech = Speech::default();
        let text =
            "Two things. The deploy is done -- and \"quotes\" stay; $HOME too.\nA second line.";
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg("cat > \"$0\"").arg(&out);
        let n = speech.start(cmd, text).unwrap();
        assert!(speech.wait(n), "ran to its end");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), text);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stop_kills_the_process_at_once_and_the_wait_says_stopped() {
        let speech = Arc::new(Speech::default());
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let n = speech.start(cmd, "a long message").unwrap();
        let pid = speech.cur.lock().unwrap().as_ref().unwrap().1.id();
        assert!(alive(pid));
        let s = Arc::clone(&speech);
        let waiter = std::thread::spawn(move || s.wait(n));
        std::thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        speech.stop();
        assert!(!alive(pid), "killed and reaped");
        assert!(!waiter.join().unwrap(), "stopped, not ended");
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        // Stopping with nothing said is nothing.
        speech.stop();
    }

    #[test]
    fn a_new_speech_stops_the_one_before() {
        let speech = Arc::new(Speech::default());
        let mut first = Command::new("/bin/sleep");
        first.arg("30");
        let a = speech.start(first, "first").unwrap();
        let pid = speech.cur.lock().unwrap().as_ref().unwrap().1.id();
        let s = Arc::clone(&speech);
        let waiter = std::thread::spawn(move || s.wait(a));
        let b = speech
            .start(Command::new("/usr/bin/true"), "second")
            .unwrap();
        assert!(!alive(pid), "the first was killed");
        assert!(!waiter.join().unwrap(), "the first says stopped");
        assert!(speech.wait(b), "the second ran to its end");
    }
}
