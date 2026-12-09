//! Store: init, permissions, the missing-store guard, pragmas, concurrent writers, rollback,
//! deferral release and daily backups.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::*;
use mc::model::{Kind, State};
use mc::store::{self, Store};
use mc::{Error, schema};

fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// Every directory under `dir` is 0700 and every file 0600.
fn assert_private(dir: &Path) {
    assert_eq!(mode(dir), 0o700, "{}", dir.display());
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            assert_private(&p);
        } else {
            assert_eq!(mode(&p), 0o600, "{}", p.display());
        }
    }
}

#[test]
fn init_creates_private_folder_and_files() {
    let (_tmp, dir) = tmp_state();
    let (code, out) = mc(&dir, &["init"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["ok"], true);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("docs")), 0o700);
    assert_eq!(mode(&dir.join("backups")), 0o700);
    assert_eq!(mode(&dir.join("mc.db")), 0o600);

    // With the WAL files and a backup present, everything is still private.
    let mut s = Store::open(&dir).unwrap();
    s.write(|tx, now| {
        item("Q-1", Kind::Question, State::Open, 1, &now.to_string()).insert(tx)?;
        Ok(())
    })
    .unwrap();
    assert!(dir.join("mc.db-wal").exists());
    assert!(
        dir.join("backups")
            .join(format!(
                "mc-{}.db",
                mc::clock::Timestamp::now().date_string()
            ))
            .exists()
    );
    assert_private(&dir);

    // A second init refuses and leaves the store alone.
    let (code, out) = mc(&dir, &["init"]);
    assert_eq!(code, 1);
    assert!(
        out["error"].as_str().unwrap().contains("already exists"),
        "{out}"
    );
    assert_eq!(store::queue(s.conn()).unwrap().len(), 1);
}

#[test]
fn other_commands_never_create_a_store() {
    let (_tmp, dir) = tmp_state();
    for cmd in ["check", "export", "snapshot"] {
        let (code, out) = mc(&dir, &[cmd]);
        assert_eq!(code, 1, "{cmd}: {out}");
        let err = out["error"].as_str().unwrap();
        assert_eq!(err, format!("no store at {}; run mc init", dir.display()));
        assert!(!dir.exists(), "{cmd} created {}", dir.display());
    }
    // A folder that exists but has no mc.db: still refused, still no mc.db.
    fs::create_dir(&dir).unwrap();
    for cmd in ["check", "export", "snapshot"] {
        let (code, _) = mc(&dir, &[cmd]);
        assert_eq!(code, 1);
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "{cmd} wrote into the folder"
        );
    }
    assert!(matches!(Store::open(&dir), Err(Error::NoStore(_))));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn unknown_command_is_exit_1_json() {
    let (_tmp, dir) = tmp_state();
    let (code, out) = mc(&dir, &["frobnicate"]);
    assert_eq!(code, 1);
    assert!(out["error"].is_string());
    assert!(!dir.exists());
}

#[test]
fn pragmas() {
    let (_tmp, dir) = tmp_state();
    Store::init(&dir).unwrap();
    let s = Store::open(&dir).unwrap();
    let c = s.conn();
    let jm: String = c
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(jm, "wal");
    let bt: i64 = c
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert!(bt >= 3000, "busy_timeout {bt}");
    let fk: i64 = c
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1);
    let sync: i64 = c.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
    assert_eq!(sync, 2, "synchronous=FULL");
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, schema::current_version());
}

#[test]
fn two_writers_wait_for_each_other() {
    let (_tmp, dir) = tmp_state();
    Store::init(&dir).unwrap();
    let mut a = Store::open(&dir).unwrap();
    let mut b = Store::open(&dir).unwrap();

    let (locked_tx, locked_rx) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        a.write(|tx, now| {
            item("Q-1", Kind::Question, State::Open, 1, &now.to_string()).insert(tx)?;
            locked_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
            Ok(())
        })
    });
    locked_rx.recv().unwrap();
    let started = Instant::now();
    b.write(|tx, now| {
        item("R-2", Kind::Review, State::Open, 2, &now.to_string()).insert(tx)?;
        Ok(())
    })
    .expect("second writer waits instead of failing with SQLITE_BUSY");
    let waited = started.elapsed();
    holder.join().unwrap().expect("first writer");

    assert!(
        waited >= Duration::from_millis(1000),
        "second writer did not wait: {waited:?}"
    );
    let ids: Vec<String> = store::queue(b.conn())
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(ids, ["Q-1", "R-2"]);
}

/// Run as a child process by `two_writer_processes_wait_for_each_other`: takes the write lock,
/// says so on stdout, holds it 1.5 s, commits.
#[test]
#[ignore = "helper process for two_writer_processes_wait_for_each_other"]
fn writer_process_helper() {
    let Some(dir) = std::env::var_os("MC_HELPER_DIR") else {
        return;
    };
    let mut s = Store::open(Path::new(&dir)).unwrap();
    s.write(|tx, now| {
        item("Q-1", Kind::Question, State::Open, 1, &now.to_string()).insert(tx)?;
        use std::io::Write;
        println!("LOCKED");
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        Ok(())
    })
    .unwrap();
}

#[test]
fn two_writer_processes_wait_for_each_other() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let (_tmp, dir) = tmp_state();
    Store::init(&dir).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "writer_process_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("MC_HELPER_DIR", &dir)
        .env("MC_STATE_DIR", &dir)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(
        // libtest prints "test writer_process_helper ... " on the same line.
        lines
            .by_ref()
            .map_while(Result::ok)
            .any(|l| l.trim_end().ends_with("LOCKED")),
        "helper never took the lock"
    );

    let mut s = Store::open(&dir).unwrap();
    let started = Instant::now();
    s.write(|tx, now| {
        item("R-2", Kind::Review, State::Open, 2, &now.to_string()).insert(tx)?;
        Ok(())
    })
    .expect("second writer waits instead of failing with SQLITE_BUSY");
    let waited = started.elapsed();
    for _ in lines {}
    assert!(child.wait().unwrap().success(), "helper process failed");

    assert!(
        waited >= Duration::from_millis(1000),
        "second writer did not wait: {waited:?}"
    );
    let ids: Vec<String> = store::queue(s.conn())
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(ids, ["Q-1", "R-2"]);
}

#[test]
fn readers_and_a_writer_process_at_once() {
    // A writer holds the lock in this process while `mc` processes read and check the store.
    let (_tmp, dir) = tmp_state();
    let mut s = Store::init(&dir).unwrap();
    populate(&mut s);
    let (locked_tx, locked_rx) = mpsc::channel();
    let d2 = dir.clone();
    let holder = std::thread::spawn(move || {
        let mut w = Store::open(&d2).unwrap();
        w.write(|_, _| {
            locked_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(800));
            Ok(())
        })
    });
    locked_rx.recv().unwrap();
    let (c1, _) = mc_bin(&dir, &["snapshot"]);
    let (c2, out) = mc_bin(&dir, &["check"]);
    holder.join().unwrap().unwrap();
    assert_eq!((c1, c2), (0, 0), "{out}");
}

#[test]
fn failed_closure_rolls_back_everything() {
    let (_tmp, dir) = tmp_state();
    let mut s = Store::init(&dir).unwrap();
    // One deferral that is due at the time of the failed write.
    s.write_at(ts("2026-12-02T09:00:00Z"), |tx, _| {
        let mut d = item("D-1", Kind::Do, State::Deferred, 1, "2026-12-02T09:00:00Z");
        d.defer_until = Some(ts("2026-12-02T10:00:00Z"));
        d.insert(tx)?;
        Ok(())
    })
    .unwrap();

    let res: Result<(), Error> = s.write_at(ts("2026-12-02T11:00:00Z"), |tx, _| {
        item(
            "Q-2",
            Kind::Question,
            State::Open,
            2,
            "2026-12-02T11:00:00Z",
        )
        .insert(tx)?;
        store::set_setting(tx, "rollback_probe", &serde_json::json!("x"))?;
        Err(Error::other("boom"))
    });
    assert!(matches!(res, Err(Error::Other(ref m)) if m == "boom"));

    let c = s.conn();
    assert!(store::item(c, "Q-2").unwrap().is_none());
    assert!(store::get_setting(c, "rollback_probe").unwrap().is_none());
    // The release ran inside the same transaction, so it rolled back too...
    assert_eq!(
        store::item(c, "D-1").unwrap().unwrap().state,
        State::Deferred
    );
    // ...and the next write that succeeds releases it.
    s.write_at(ts("2026-12-02T11:00:01Z"), |_, _| Ok(()))
        .unwrap();
    assert_eq!(
        store::item(s.conn(), "D-1").unwrap().unwrap().state,
        State::Open
    );
}

#[test]
fn due_deferrals_open_at_the_next_write() {
    let (_tmp, dir) = tmp_state();
    let mut s = Store::init(&dir).unwrap();
    s.write_at(ts("2026-12-02T09:00:00Z"), |tx, _| {
        let mut a = item("D-1", Kind::Do, State::Deferred, 1, "2026-12-02T09:00:00Z");
        a.defer_until = Some(ts("2026-12-02T10:00:00Z"));
        a.insert(tx)?;
        let mut b = item("D-2", Kind::Do, State::Deferred, 2, "2026-12-02T09:00:00Z");
        b.defer_until = Some(ts("2026-12-02T12:00:00Z"));
        b.insert(tx)?;
        Ok(())
    })
    .unwrap();

    // Reading changes nothing, even after the time has passed.
    assert_eq!(
        store::item(s.conn(), "D-1").unwrap().unwrap().state,
        State::Deferred
    );

    s.write_at(ts("2026-12-02T11:00:00Z"), |_, _| Ok(()))
        .unwrap();
    let a = store::item(s.conn(), "D-1").unwrap().unwrap();
    assert_eq!(a.state, State::Open);
    assert_eq!(a.defer_until, None);
    assert_eq!(a.version, 2);
    assert_eq!(a.updated_at, ts("2026-12-02T11:00:00Z"));
    let b = store::item(s.conn(), "D-2").unwrap().unwrap();
    assert_eq!(b.state, State::Deferred);
    assert_eq!(b.version, 1);

    // Exactly at deferUntil counts as passed.
    s.write_at(ts("2026-12-02T12:00:00Z"), |_, _| Ok(()))
        .unwrap();
    assert_eq!(
        store::item(s.conn(), "D-2").unwrap().unwrap().state,
        State::Open
    );
    assert!(mc::check::check(s.conn(), &mc::config::default_link_hosts()).is_empty());
}

#[test]
fn daily_backup_once_per_day_and_keeps_14() {
    let (_tmp, dir) = tmp_state();
    let mut s = Store::init(&dir).unwrap();
    let backups = dir.join("backups");
    let day1 = backups.join("mc-2026-12-01.db");

    s.write_at(ts("2026-12-01T10:00:00Z"), |tx, _| {
        item(
            "Q-1",
            Kind::Question,
            State::Open,
            1,
            "2026-12-01T10:00:00Z",
        )
        .insert(tx)?;
        Ok(())
    })
    .unwrap();
    assert!(day1.exists());
    assert_eq!(mode(&day1), 0o600);

    // Later writes the same day do not copy again: the copy still predates Q-1.
    s.write_at(ts("2026-12-01T23:59:59Z"), |tx, _| {
        item(
            "Q-2",
            Kind::Question,
            State::Open,
            2,
            "2026-12-01T23:00:00Z",
        )
        .insert(tx)?;
        Ok(())
    })
    .unwrap();
    let names = |dir: &Path| {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            // The lock file that serializes backups across processes.
            .filter(|n| n != ".lock")
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(&backups), ["mc-2026-12-01.db"]);
    let copy = rusqlite::Connection::open(&day1).unwrap();
    let n: i64 = copy
        .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    let ic: String = copy
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ic, "ok");
    drop(copy);

    // Older copies and an unrelated file; the next day's first write keeps the last 7 days
    // (2026-11-26 to 2026-12-02) and nothing older.
    for d in 1..=20 {
        fs::write(backups.join(format!("mc-2026-10-{d:02}.db")), b"old").unwrap();
    }
    for d in 24..=30 {
        fs::write(backups.join(format!("mc-2026-11-{d:02}.db")), b"old").unwrap();
    }
    fs::write(backups.join("notes.txt"), b"keep me").unwrap();
    s.write_at(ts("2026-12-02T00:00:01Z"), |_, _| Ok(()))
        .unwrap();

    let mut want: Vec<String> = (26..=30).map(|d| format!("mc-2026-11-{d:02}.db")).collect();
    want.push("mc-2026-12-01.db".into());
    want.push("mc-2026-12-02.db".into());
    want.push("notes.txt".into());
    want.sort();
    assert_eq!(names(&backups), want);
    let copy = rusqlite::Connection::open(backups.join("mc-2026-12-02.db")).unwrap();
    let n: i64 = copy
        .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2);
}

#[test]
fn read_helpers() {
    let (_tmp, dir) = populated();
    let s = Store::open(&dir).unwrap();
    let c = s.conn();
    let q: Vec<String> = store::queue(c).unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(q, ["Q-1", "R-2", "D-3", "D-4", "D-5"]);
    let e: Vec<String> = store::open_events(c)
        .unwrap()
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(e, ["e2", "e3", "e1", "e6", "e7", "e4"]);
    let t: Vec<String> = store::thread(c, "Q-1")
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(t, ["m1", "m4", "m2"]);
    let g: Vec<String> = store::general_thread(c)
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(g, ["m3"]);
    // Items read back equal what was written.
    let q1 = store::item(c, "Q-1").unwrap().unwrap();
    assert_eq!(
        q1,
        item(
            "Q-1",
            Kind::Question,
            State::Open,
            1,
            "2026-12-02T09:00:00Z"
        )
    );
}

#[test]
fn item_ids_share_one_sequence() {
    let (_tmp, dir) = tmp_state();
    let mut s = Store::init(&dir).unwrap();
    let ids = s
        .write(|tx, _| {
            Ok(vec![
                store::next_item_id(tx, Kind::Question)?,
                store::next_item_id(tx, Kind::Review)?,
                store::next_item_id(tx, Kind::Do)?,
            ])
        })
        .unwrap();
    assert_eq!(ids, ["Q-1", "R-2", "D-3"]);
}

#[test]
fn schema_rejects_invalid_values() {
    let (_tmp, dir) = populated();
    let s = Store::open(&dir).unwrap();
    let c = s.conn();
    for sql in [
        "UPDATE items SET kind = 'task' WHERE id = 'Q-1'",
        "UPDATE items SET state = 'paused' WHERE id = 'Q-1'",
        "UPDATE items SET urgency_level = 'asap' WHERE id = 'Q-1'",
        "UPDATE events SET status = 'lost' WHERE id = 'e1'",
        "UPDATE events SET type = 'nudge' WHERE id = 'e1'",
        "UPDATE messages SET sender = 'bot' WHERE id = 'm1'",
        "UPDATE sessions SET client = 'tv' WHERE id = 's1'",
        "UPDATE items SET updated_at = '2026-12-02 09:00' WHERE id = 'Q-1'",
        "UPDATE items SET closed_at = NULL WHERE id = 'R-7'",
        "UPDATE items SET ask = 'x' WHERE id = 'R-2'",
        "UPDATE events SET outcome_kind = NULL, outcome_at = NULL WHERE id = 'e5'",
        "UPDATE items SET blocks = 'Q-99' WHERE id = 'D-5'",
    ] {
        assert!(c.execute(sql, []).is_err(), "schema accepted: {sql}");
    }
}
