//! The generic agent skill in packaging/agent/skill: the template holds nothing of the work
//! copy, its blanks are the five known ones, every `mc` command it names is one `mc` has, and the
//! watcher wakes the agent only when it should.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use clap::CommandFactory;
use mc::cli::Cli;

fn skill_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/agent/skill")
}

fn template() -> String {
    fs::read_to_string(skill_dir().join("SKILL.md.template")).expect("the template")
}

fn watcher() -> PathBuf {
    skill_dir().join("scripts/watch.sh")
}

// ---------------------------------------------------------------------------------------------
// The template

/// Every file a person or a Claude reads to install a copy: the install guide and everything
/// under packaging/ (the skill template, its watcher, the agent and launchd templates).
fn install_path_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("docs/install.md")];
    let mut dirs = vec![root.join("packaging")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).expect("packaging/") {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}

#[test]
fn the_install_path_holds_no_word_of_the_work_copy() {
    let files = install_path_files();
    assert!(files.iter().any(|p| p.ends_with("SKILL.md.template")));
    assert!(files.iter().any(|p| p.ends_with("scripts/watch.sh")));
    for path in files {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let lower = text.to_lowercase();
        // The names of the first copy's owner and company are checked over the whole tree
        // (tests/publish.rs); these are the work copy's own words.
        for word in ["gilfoyle", "linear", "slack", "codex"] {
            assert!(!lower.contains(word), "{} says {word:?}", path.display());
        }
    }
}

#[test]
fn the_templates_only_blanks_are_the_five() {
    let re = regex::Regex::new(r"__[A-Za-z0-9_]*__").unwrap();
    let text = template();
    let found: BTreeSet<&str> = re.find_iter(&text).map(|m| m.as_str()).collect();
    let five: BTreeSet<&str> = [
        "__SKILL__",
        "__AGENT_NAME__",
        "__SESSION__",
        "__WORKDIR__",
        "__AGENT_DIR__",
    ]
    .into();
    assert_eq!(found, five);
    // The notes file and the watcher's state are in the agent's folder.
    assert!(text.contains("__AGENT_DIR__/notes.md"));
    assert!(text.contains("scripts/watch.sh __SESSION__ __AGENT_DIR__/watch"));
}

/// Each `mc …` code span: the words name a command path through `mc`'s subcommands, and each
/// `--flag` is one the last command takes. A bare `--flag` span is one some `mc` command takes.
#[test]
fn every_mc_command_the_skill_names_is_one_mc_has() {
    let text = template();
    let root = Cli::command();
    let spans: Vec<&str> = text
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|s| !s.contains('\n'))
        .collect();
    let mut checked = 0;
    let mut wrong = Vec::new();
    'spans: for span in &spans {
        let words: Vec<&str> = span.split_whitespace().collect();
        if words.first() == Some(&"mc") {
            checked += 1;
            let mut cmd = &root;
            let mut path = vec!["mc"];
            let mut rest = words[1..].iter();
            // The words name subcommands for as long as the command has them.
            while cmd.has_subcommands() {
                match rest.next() {
                    None if path.len() > 1 => {
                        wrong.push(format!("`{span}`: {} needs a subcommand", path.join(" ")));
                        break;
                    }
                    None => break,
                    Some(w) => match cmd.find_subcommand(w) {
                        Some(sub) => {
                            cmd = sub;
                            path.push(w);
                        }
                        None => {
                            wrong.push(format!("`{span}`: {} has no {w}", path.join(" ")));
                            continue 'spans;
                        }
                    },
                }
            }
            // Then each --flag is one the command takes; other words are values.
            for flag in rest.filter_map(|w| w.strip_prefix("--")) {
                if !takes_flag(cmd, flag) {
                    wrong.push(format!("`{span}`: {} has no --{flag}", path.join(" ")));
                }
            }
        } else if let Some(flag) = words.first().and_then(|w| w.strip_prefix("--")) {
            checked += 1;
            if !any_takes(&root, flag) {
                wrong.push(format!("`{span}`: no mc command has --{flag}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked >= 20, "only {checked} mc spans found");
}

fn takes_flag(cmd: &clap::Command, flag: &str) -> bool {
    cmd.get_arguments().any(|a| a.get_long() == Some(flag))
}

fn any_takes(cmd: &clap::Command, flag: &str) -> bool {
    takes_flag(cmd, flag) || cmd.get_subcommands().any(|s| any_takes(s, flag))
}

// ---------------------------------------------------------------------------------------------
// The watcher, against a stand-in `claude`, `ioreg` (the idle time) and `sleep` (a short one)

struct Watch {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    stub: PathBuf,
    state: PathBuf,
}

impl Watch {
    fn new() -> Watch {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let stub = tmp.path().join("bin");
        let state = home.join("agent/watch");
        fs::create_dir_all(home.join(".claude/jobs")).unwrap();
        fs::create_dir_all(home.join(".claude/projects/p")).unwrap();
        fs::create_dir_all(&stub).unwrap();
        let script = |name: &str, body: &str| {
            let p = stub.join(name);
            fs::write(&p, format!("#!/bin/bash\n{body}\n")).unwrap();
            run("chmod", &["+x", p.to_str().unwrap()]);
        };
        script(
            "claude",
            &format!(
                "[ \"$1 $2\" = 'agents --json' ] || exit 2; cat '{}'",
                stub.join("agents.json").display()
            ),
        );
        script(
            "ioreg",
            &format!(
                "echo \"    | |   \\\"HIDIdleTime\\\" = $(( $(cat '{}') * 1000000000 ))\"",
                stub.join("idle").display()
            ),
        );
        // Each check ends in `sleep 60`: the stand-in notes it and sleeps briefly.
        script(
            "sleep",
            &format!(
                "echo >> '{}'; exec /bin/sleep 0.05",
                stub.join("sleeps").display()
            ),
        );
        let w = Watch {
            _tmp: tmp,
            home,
            stub,
            state,
        };
        w.agents("[]");
        w
    }

    /// The user's idle time, in seconds.
    fn idle(&self, secs: u64) {
        fs::write(self.stub.join("idle"), secs.to_string()).unwrap();
    }

    fn agents(&self, json: &str) {
        fs::write(self.stub.join("agents.json"), json).unwrap();
    }

    fn start(&self, args: &[&str]) -> Child {
        let path = format!(
            "{}:{}",
            self.stub.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("/bin/bash")
            .arg(watcher())
            .arg("agent")
            .arg(&self.state)
            .args(args)
            .env("HOME", &self.home)
            .env("PATH", path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// How many checks the watcher has finished (calls to the stand-in `sleep`).
    fn checks(&self) -> usize {
        fs::read_to_string(self.stub.join("sleeps"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    /// Still running after `n` more full checks, with nothing said. Counted in checks, not
    /// seconds, so a slow machine only makes it slower.
    fn stays_quiet(&self, child: &mut Child, n: usize) {
        let until = self.checks() + n;
        let t = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                let mut said = String::new();
                use std::io::Read;
                child.stdout.take().unwrap().read_to_string(&mut said).ok();
                child.stderr.take().unwrap().read_to_string(&mut said).ok();
                panic!("the watcher exited ({status}): {said}");
            }
            if self.checks() >= until {
                return;
            }
            assert!(
                t.elapsed() < Duration::from_secs(120),
                "the watcher finished no check"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn deadline(&self) -> u64 {
        fs::read_to_string(self.state.join("next-sweep"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

fn run(cmd: &str, args: &[&str]) {
    assert!(Command::new(cmd).args(args).status().unwrap().success());
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Waits up to 120 s for the watcher to exit; its output.
fn wakes(mut child: Child) -> String {
    let t = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if t.elapsed() > Duration::from_secs(120) {
            child.kill().ok();
            panic!("the watcher did not wake");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn stop(mut child: Child) {
    child.kill().ok();
    child.wait().ok();
}

#[test]
fn the_watcher_is_quiet_while_the_user_is_away_and_wakes_when_they_are_back() {
    let w = Watch::new();
    // The sweep is due at once (sweep-seconds 0), but the user has been away an hour.
    w.idle(3600);
    let mut child = w.start(&["0"]);
    w.stays_quiet(&mut child, 3);
    // Back at the Mac: it wakes with SWEEP DUE.
    w.idle(5);
    let out = wakes(child);
    assert_eq!(out, "SWEEP DUE\n");
}

#[test]
fn the_watcher_is_quiet_until_the_hour_has_passed() {
    let w = Watch::new();
    w.idle(5);
    // The user is at the Mac, but the first sweep is an hour away.
    let mut child = w.start(&[]);
    w.stays_quiet(&mut child, 3);
    stop(child);
    let due = w.deadline();
    assert!(due > now() + 3500 && due <= now() + 3600, "{due}");
    // An hour later (the deadline in the past), it wakes, and sets the next one an hour on.
    fs::write(w.state.join("next-sweep"), (now() - 1).to_string()).unwrap();
    let out = wakes(w.start(&[]));
    assert_eq!(out, "SWEEP DUE\n");
    let next = w.deadline();
    assert!(next > now() + 3500 && next <= now() + 3600, "{next}");
}

#[test]
fn the_watcher_keeps_its_deadline_over_a_restart() {
    let w = Watch::new();
    w.idle(5);
    let child = w.start(&["3600"]);
    let t = Instant::now();
    while !w.state.join("next-sweep").exists() {
        assert!(t.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(20));
    }
    stop(child);
    // A restart a few seconds later keeps the deadline it had, rather than starting a new hour.
    // "A few seconds later" without waiting: the deadline moves 5 s earlier, as if it had been
    // set 5 s ago; a new hour from now could not equal it.
    let first = w.deadline() - 5;
    fs::write(w.state.join("next-sweep"), first.to_string()).unwrap();
    let mut child = w.start(&["3600"]);
    w.stays_quiet(&mut child, 2);
    stop(child);
    assert_eq!(w.deadline(), first);
    // A sweep that fell due while it was stopped wakes it at once on restart.
    fs::write(w.state.join("next-sweep"), (now() - 60).to_string()).unwrap();
    assert_eq!(wakes(w.start(&["3600"])), "SWEEP DUE\n");
}

#[test]
fn the_watcher_lists_the_sessions_blocked_on_the_user() {
    let w = Watch::new();
    w.idle(5);
    let job = |id: &str, sid: &str, needs: &str| {
        let d = w.home.join(".claude/jobs").join(id);
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("state.json"),
            serde_json::json!({ "sessionId": sid, "needs": needs }).to_string(),
        )
        .unwrap();
    };
    job("aaaa0001", "s1", "approve the deploy");
    job("aaaa0002", "s2", "");
    job("aaaa0003", "s3", "");
    job("aaaa0004", "s4", "pick a name");
    job("aaaa0005", "s5", "the agent itself");
    // The user typed in s4 a minute ago: they are already there.
    let typed = time::OffsetDateTime::now_utc() - time::Duration::minutes(1);
    let stamp = typed
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    fs::write(
        w.home.join(".claude/projects/p/s4.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({ "origin": { "kind": "human" }, "timestamp": stamp })
        ),
    )
    .unwrap();
    w.agents(
        &serde_json::json!([
            { "id": "aaaa0001", "name": "deploy", "state": "blocked" },
            { "id": "aaaa0002", "name": "long prompt", "state": "blocked" },
            { "id": "aaaa0003", "name": "new prompt", "state": "blocked" },
            { "id": "aaaa0004", "name": "naming", "state": "blocked" },
            { "id": "aaaa0005", "name": "Agent", "state": "blocked" },
            { "id": "aaaa0006", "name": "busy", "state": "working" }
        ])
        .to_string(),
    );
    // aaaa0002 has sat on a silent prompt for 20 minutes; aaaa0003 only just started to.
    fs::create_dir_all(&w.state).unwrap();
    fs::write(
        w.state.join("blocked-since"),
        format!("aaaa0002\x1f{}\n", now() - 1200),
    )
    .unwrap();
    fs::write(w.state.join("next-sweep"), (now() - 1).to_string()).unwrap();
    let out = wakes(w.start(&[]));
    assert_eq!(
        out,
        "SWEEP DUE\n\
         SESSIONS BLOCKED (id, name, needs; empty needs = stuck on a silent prompt 600s+):\n\
         aaaa0001\tdeploy\tapprove the deploy\n\
         aaaa0002\tlong prompt\t\n"
    );
}
