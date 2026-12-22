//! The store: one SQLite database plus `docs/` and `backups/` in the state folder.
//!
//! `mc init` is the only way a store comes into being. Every other path opens an existing
//! `mc.db` read-write without SQLite's create flag, so nothing can create the live store by
//! accident.

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::Value;

use crate::clock::Timestamp;
use crate::error::{Error, Result};
use crate::model::{
    Actor, EVENT_COLUMNS, Event, ITEM_SELECT, Item, Kind, MESSAGE_COLUMNS, Message, State,
};
use crate::schema::{self, keys};
use crate::transitions;

pub const DB_FILE: &str = "mc.db";
pub const DOCS_DIR: &str = "docs";
pub const BACKUPS_DIR: &str = "backups";
/// Daily copies are kept for this many days: today's and the six before it. Older ones go
/// when the day's copy is made.
pub const BACKUP_DAYS: i64 = 7;
pub const BUSY_TIMEOUT_MS: u64 = 5000;

pub struct Store {
    conn: Connection,
    dir: PathBuf,
    /// Set when the store failed its integrity check: every write is refused with this.
    writes_refused: Option<String>,
}

impl Store {
    /// Creates the state folder (0700), `docs/` and `backups/` (0700) and `mc.db` (0600), then
    /// applies the schema. Refuses if `mc.db` already exists.
    pub fn init(dir: &Path) -> Result<Store> {
        let db = dir.join(DB_FILE);
        if db.exists() {
            return Err(Error::other(format!(
                "store already exists at {}",
                dir.display()
            )));
        }
        make_private_dir(dir)?;
        make_private_dir(&dir.join(DOCS_DIR))?;
        make_private_dir(&dir.join(BACKUPS_DIR))?;
        // Create the file ourselves so its mode is 0600 from the first byte. SQLite gives the
        // -wal and -shm files the same mode as the database.
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&db)?;
        fs::set_permissions(&db, fs::Permissions::from_mode(0o600))?;
        Self::open_mode(dir, OpenMode::Init)
    }

    /// Opens an existing store for reading and writing. Exit 1 `no store at <path>; run mc
    /// init` if `mc.db` is missing. Refuses a store whose structure is damaged (an empty file,
    /// no schema, a missing table, a schema newer than this binary): only `mc init` creates a
    /// schema, so a damaged store is never quietly replaced by an empty one.
    pub fn open(dir: &Path) -> Result<Store> {
        Self::open_mode(dir, OpenMode::Normal)
    }

    /// [`Store::open`] for a command that writes: the store must also pass SQLite's
    /// `quick_check` (pages, and every row's CHECK and NOT NULL constraints). A store that
    /// fails it is damaged, and writing to it could spread the damage; `mc check` names the
    /// problems.
    pub fn open_for_write(dir: &Path) -> Result<Store> {
        let store = Self::open(dir)?;
        if let Some(problem) = store.quick_check()? {
            return Err(Error::Unavailable(problem));
        }
        Ok(store)
    }

    /// The write gate: SQLite's `quick_check` (which also checks every CHECK, so every enum),
    /// plus the row invariants of `mc check` that one query each can test: ranks of the items
    /// in the queue (open, doing, deferred) dense from 1, a waiting item with what it waits on, a closed state if and only if `closed_at`, and a
    /// deferral with its time. None when it passes; otherwise what to tell the user (a count,
    /// never row content).
    pub fn quick_check(&self) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare("PRAGMA quick_check")?;
        let lines: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut problems = if lines == ["ok"] { 0 } else { lines.len() };
        problems += row_invariant_problems(&self.conn)?;
        Ok(integrity_message(problems))
    }

    /// The hub's periodic check: [`Store::quick_check`], then the whole of `mc check` (item
    /// links on `hosts`, the settings' link hosts).
    pub fn full_check(&self, hosts: &[String]) -> Result<Option<String>> {
        if let Some(m) = self.quick_check()? {
            return Ok(Some(m));
        }
        Ok(integrity_message(
            crate::check::check(&self.conn, hosts).len(),
        ))
    }

    /// Refuses every write from now on with `reason` (None: allows them again). The hub sets
    /// this when its periodic check fails.
    pub fn refuse_writes(&mut self, reason: Option<String>) {
        self.writes_refused = reason;
    }

    pub fn writes_refused(&self) -> Option<&str> {
        self.writes_refused.as_deref()
    }

    fn check_writable(&self) -> Result<()> {
        match &self.writes_refused {
            Some(r) => Err(Error::Unavailable(r.clone())),
            None => Ok(()),
        }
    }

    /// Opens a store to inspect it (`mc check`): no migrations and no schema creation, and
    /// structural damage is left for the caller to report. Still refuses a missing or empty
    /// `mc.db`.
    pub fn open_inspect(dir: &Path) -> Result<Store> {
        Self::open_mode(dir, OpenMode::Inspect)
    }

    fn open_mode(dir: &Path, mode: OpenMode) -> Result<Store> {
        let db = dir.join(DB_FILE);
        if !db.is_file() {
            return Err(Error::NoStore(dir.to_path_buf()));
        }
        if mode != OpenMode::Init && fs::metadata(&db)?.len() == 0 {
            return Err(damaged("mc.db is empty"));
        }
        let conn = Connection::open_with_flags(
            &db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match mode {
            OpenMode::Init => {
                configure(&conn)?;
                migrate(&conn, dir)?;
            }
            OpenMode::Normal => {
                if version == 0 {
                    return Err(damaged("it has no schema (only mc init creates one)"));
                }
                configure(&conn)?;
                if version < schema::current_version() {
                    migrate(&conn, dir)?;
                }
                let problems = structural_problems(&conn)?;
                if !problems.is_empty() {
                    return Err(damaged(&problems.join("; ")));
                }
            }
            OpenMode::Inspect => {
                // Read-only use: no journal-mode change, which could write to the file.
                conn.pragma_update(None, "foreign_keys", true)?;
            }
        }
        Ok(Store {
            conn,
            dir: dir.to_path_buf(),
            writes_refused: None,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn db_path(&self) -> PathBuf {
        self.dir.join(DB_FILE)
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.dir.join(BACKUPS_DIR)
    }

    /// For single-statement reads. Reads made of several queries go through [`Store::read`];
    /// writes through [`Store::write`].
    /// `PRAGMA user_version`: the number of schema migrations applied.
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Runs `f` in one read transaction, so every query in it sees the same committed state
    /// even while other processes write.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        read_tx(&self.conn, f)
    }

    /// One write transaction at the current time. See [`Store::write_at`].
    pub fn write<T>(
        &mut self,
        f: impl FnOnce(&Transaction<'_>, Timestamp) -> Result<T>,
    ) -> Result<T> {
        self.write_at(Timestamp::now(), f)
    }

    /// One write transaction:
    /// 1. the day's backup, if this is the first write of the UTC day of `now` (VACUUM INTO
    ///    cannot run inside a transaction, so this comes just before BEGIN);
    /// 2. `BEGIN IMMEDIATE`, which takes the write lock or waits up to the busy timeout;
    /// 3. the closure, which sees the committed rows as they are (so a version a caller read is
    ///    the version it is compared with);
    /// 4. [`release_due_deferrals`], for whatever is still due, then the focus blocks' start
    ///    and end events that are due ([`crate::focus::due`]);
    /// 5. COMMIT. If the closure fails, everything in the transaction is rolled back, the
    ///    release included, so a rejected write changes nothing.
    ///
    /// An operation that reports an item which may be a due deferral releases deferrals itself
    /// before reading the item back, so what it reports is what commits.
    pub fn write_at<T>(
        &mut self,
        now: Timestamp,
        f: impl FnOnce(&Transaction<'_>, Timestamp) -> Result<T>,
    ) -> Result<T> {
        self.check_writable()?;
        self.daily_backup(now)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx, now)?;
        release_due_deferrals(&tx, now)?;
        crate::focus::due(&tx, now)?;
        tx.commit()?;
        Ok(out)
    }

    /// Like [`Store::write_at`], with two differences the hub needs:
    /// - the time comes from `clock` once the write lock is held, so a request that waited for
    ///   the lock is judged at the time it actually runs (a pairing code cannot outlive its
    ///   expiry by waiting);
    /// - the closure says whether to commit. `(value, false)` rolls everything back, due
    ///   deferral releases included, and still returns the value (a refused action).
    pub fn write_with<T>(
        &mut self,
        clock: &dyn Fn() -> Timestamp,
        f: impl FnOnce(&Transaction<'_>, Timestamp) -> Result<(T, bool)>,
    ) -> Result<T> {
        self.check_writable()?;
        self.daily_backup(clock())?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = clock();
        let (out, commit) = f(&tx, now)?;
        if commit {
            release_due_deferrals(&tx, now)?;
            crate::focus::due(&tx, now)?;
            tx.commit()?;
        } else {
            tx.rollback()?;
        }
        Ok(out)
    }

    /// `VACUUM INTO backups/mc-YYYY-MM-DD.db` if today's copy does not exist yet, then delete
    /// the copies older than [`BACKUP_DAYS`] days.
    pub fn daily_backup(&self, now: Timestamp) -> Result<()> {
        let dir = self.backups_dir();
        let target = dir.join(format!("mc-{}.db", now.date_string()));
        if target.exists() {
            return Ok(());
        }
        make_private_dir(&dir)?;
        // The hub and mc may both be the day's first writer. One lock file serializes creating
        // and pruning copies across processes; the existence check is repeated under it, so
        // the copy taken first (before any write of the day) is never replaced.
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join(".lock"))?;
        lock.lock()?;
        if target.exists() {
            return Ok(());
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let tmp = dir.join(format!(
            ".mc-{}.db.tmp-{}-{nanos}",
            now.date_string(),
            std::process::id()
        ));
        let tmp_str = tmp
            .to_str()
            .ok_or_else(|| Error::other("backup path is not UTF-8"))?;
        let result = self
            .conn
            .execute("VACUUM INTO ?1", params![tmp_str])
            .map_err(Error::from)
            .and_then(|_| {
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
                fs::rename(&tmp, &target)?;
                Ok(())
            });
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        prune_backups(&dir, now)?;
        Ok(())
    }
}

fn make_private_dir(dir: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Pragmas per impl-notes. The busy timeout goes first so the WAL switch can wait too.
fn configure(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::other(format!("could not set WAL mode (got {mode})")));
    }
    conn.pragma_update(None, "foreign_keys", true)?;
    // FULL: a commit is on disk before it returns, so an action the hub reports as saved
    // survives a power loss (NORMAL in WAL mode only syncs at checkpoints).
    conn.pragma_update(None, "synchronous", "FULL")?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenMode {
    Init,
    Normal,
    Inspect,
}

fn damaged(what: &str) -> Error {
    Error::other(format!(
        "store damaged: {what}; run mc check, and restore from backups/ if needed"
    ))
}

/// The tables every store has.
pub const TABLES: &[&str] = &[
    "items",
    "events",
    "messages",
    "sessions",
    "pair_codes",
    "settings",
    "focus_blocks",
    "read_marks",
];

/// What is wrong with the store's structure: schema version and tables. Empty when sound.
pub fn structural_problems(conn: &Connection) -> Result<Vec<String>> {
    let mut p = Vec::new();
    let known = schema::current_version();
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 {
        p.push("it has no schema (only mc init creates one)".to_string());
    } else if version != known {
        p.push(format!("schema version {version}, expected {known}"));
    }
    let mut stmt = conn.prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")?;
    let present: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let expected = expected_columns()?;
    for t in TABLES {
        if !present.iter().any(|n| n == t) {
            p.push(format!("table {t} is missing"));
            continue;
        }
        let have = table_columns(conn, t)?;
        let want = &expected[*t];
        for c in want {
            match have.iter().find(|h| h.name == c.name) {
                None => p.push(format!("table {t}: column {} is missing", c.name)),
                Some(h) if h != c => {
                    p.push(format!(
                        "table {t}: column {} has the wrong definition",
                        c.name
                    ));
                }
                _ => {}
            }
        }
        for h in &have {
            if !want.iter().any(|c| c.name == h.name) {
                p.push(format!("table {t}: unexpected column {}", h.name));
            }
        }
    }
    // Without it a changed question keeps its revision, and a decision binds to the new
    // wording.
    if present.iter().any(|n| n == "items")
        && conn
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE type = 'trigger' AND name = 'items_content_rev'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_none()
    {
        p.push("trigger items_content_rev is missing".to_string());
    }
    Ok(p)
}

/// One column as `PRAGMA table_info` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Column {
    name: String,
    decl_type: String,
    not_null: bool,
    pk: i64,
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<Column>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |r| {
            Ok(Column {
                name: r.get(1)?,
                decl_type: r.get(2)?,
                not_null: r.get(3)?,
                pk: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(cols)
}

/// The columns each table has in this binary's schema, read from the migrations applied to an
/// in-memory database once.
fn expected_columns() -> Result<&'static std::collections::HashMap<&'static str, Vec<Column>>> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static EXPECTED: OnceLock<HashMap<&'static str, Vec<Column>>> = OnceLock::new();
    if let Some(e) = EXPECTED.get() {
        return Ok(e);
    }
    let mem = Connection::open_in_memory()?;
    for sql in schema::migrations() {
        mem.execute_batch(&sql)?;
    }
    let mut map = HashMap::new();
    for t in TABLES {
        map.insert(*t, table_columns(&mem, t)?);
    }
    Ok(EXPECTED.get_or_init(|| map))
}

/// One read transaction around `f` (see [`Store::read`]).
pub fn read_tx<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    conn.execute_batch("BEGIN DEFERRED")?;
    match f(conn) {
        Ok(v) => {
            conn.execute_batch("COMMIT")?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Applies any migrations past `PRAGMA user_version`, in one write transaction. A store that
/// already has a schema is first copied whole to `backups/pre-v<N>-<time>.db` (N: the version
/// it migrates to), with SQLite's online backup and a passing integrity check, and one line on
/// stderr says where; without a good copy nothing is migrated.
///
/// Foreign keys are off while it runs (the pragma has no effect inside a transaction, so it is
/// set around it), as SQLite's table-rebuild procedure needs: with them on, dropping and
/// renaming a table would rewrite or break the references other tables hold. Before the
/// commit, `PRAGMA foreign_key_check` must find nothing, or the whole migration rolls back.
fn migrate(conn: &Connection, dir: &Path) -> Result<()> {
    let migrations = schema::migrations();
    let known = migrations.len() as i64;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > known {
        return Err(Error::other(format!(
            "store schema version {version} is newer than this mc ({known})"
        )));
    }
    if version == known {
        return Ok(());
    }
    if version >= 1 {
        let copy = pre_migration_backup(conn, dir, known)?;
        eprintln!(
            "mc: migrating the store from schema v{version} to v{known}; backup at {}",
            copy.display()
        );
    }
    let fk: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    conn.pragma_update(None, "foreign_keys", false)?;
    let result = migrate_locked(conn, &migrations);
    conn.pragma_update(None, "foreign_keys", fk)?;
    result
}

fn migrate_locked(conn: &Connection, migrations: &[String]) -> Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let run = || -> Result<()> {
        // Re-read under the lock: another process may have migrated meanwhile.
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for (i, sql) in migrations.iter().enumerate().skip(version.max(0) as usize) {
            conn.execute_batch(sql)?;
            conn.pragma_update(None, "user_version", (i + 1) as i64)?;
        }
        let broken: i64 =
            conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })?;
        if broken > 0 {
            return Err(Error::other(format!(
                "migration left {broken} broken references; nothing was changed"
            )));
        }
        Ok(())
    };
    match run() {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Copies the whole database to `backups/pre-v<to>-<time>.db` (0600) with SQLite's online
/// backup, in one step, so the copy is one consistent snapshot (WAL frames included), then
/// checks it with `PRAGMA integrity_check`. The copy is written under a temporary name and
/// renamed only once it passes. [`prune_backups`] never removes it.
fn pre_migration_backup(conn: &Connection, dir: &Path, to: i64) -> Result<PathBuf> {
    let bdir = dir.join(BACKUPS_DIR);
    make_private_dir(&bdir)?;
    let stamp: String = crate::clock::Timestamp::now()
        .to_string()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let target = bdir.join(format!("pre-v{to}-{stamp}.db"));
    let tmp = bdir.join(format!(".pre-v{to}-{stamp}.db.tmp-{}", std::process::id()));
    let result = (|| -> Result<()> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let mut copy = Connection::open(&tmp)?;
        {
            // All pages in one step: one read of one snapshot. Busy or locked (another writer
            // mid-commit) is retried for a while.
            use rusqlite::backup::{Backup, StepResult};
            let b = Backup::new(conn, &mut copy)?;
            let mut tries = 0;
            loop {
                match b.step(-1)? {
                    StepResult::Done => break,
                    StepResult::More | StepResult::Busy | StepResult::Locked if tries < 200 => {
                        tries += 1;
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    other => {
                        return Err(Error::other(format!(
                            "the backup did not finish: {other:?}"
                        )));
                    }
                }
            }
        }
        let check: String = copy.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if check != "ok" {
            return Err(Error::other(format!(
                "the pre-migration backup failed its integrity check: {check}"
            )));
        }
        drop(copy);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp, &target)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(Error::other(format!(
            "no backup before migrating, so the store was not migrated: {e}"
        )));
    }
    Ok(target)
}

/// Deletes the `mc-YYYY-MM-DD.db` files dated before the last [`BACKUP_DAYS`] days (today
/// counts as one). Other files are left alone.
pub fn prune_backups(dir: &Path, now: Timestamp) -> Result<()> {
    let oldest = now
        .minus(time::Duration::days(BACKUP_DAYS - 1))
        .date_string();
    let names: Vec<String> = fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_backup_name(n))
        .filter(|n| n["mc-".len().."mc-".len() + 10] < *oldest)
        .collect();
    for name in names {
        match fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

fn is_backup_name(name: &str) -> bool {
    let Some(date) = name.strip_prefix("mc-").and_then(|n| n.strip_suffix(".db")) else {
        return false;
    };
    let b = date.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

// ---------------------------------------------------------------------------------------------
// Writes used by every write transaction

/// Deferred items whose `deferUntil` has passed return to `open` (Appendix A: "the time
/// passes"). Runs at the end of every write transaction, before COMMIT. Returns how many
/// were released.
pub fn release_due_deferrals(conn: &Connection, now: Timestamp) -> Result<usize> {
    debug_assert!(transitions::allowed(
        State::Deferred,
        State::Open,
        Actor::Time
    ));
    let n = conn.execute(
        "UPDATE items SET state = 'open', defer_until = NULL, state_event = NULL, \
         version = version + 1, updated_at = ?1 WHERE state = 'deferred' AND defer_until <= ?1",
        params![now],
    )?;
    Ok(n)
}

/// Hands out the next item id: kind prefix plus one global sequence (`Q-41`, `R-42`).
pub fn next_item_id(conn: &Connection, kind: Kind) -> Result<String> {
    let last = get_setting(conn, keys::ITEM_SEQ)?
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let next = last + 1;
    set_setting(conn, keys::ITEM_SEQ, &Value::from(next))?;
    Ok(format!("{}-{next}", kind.id_prefix()))
}

// ---------------------------------------------------------------------------------------------
// Reads. They take a `Connection` so they work on the store and inside a write transaction.

fn closed_list() -> String {
    State::closed_sql_list()
}

/// Items in the queue (open, doing and deferred: not closed, not waiting), in queue order:
/// level first (now, today, whenever, eventually), then rank inside the level. The one query
/// the snapshot, the page and the alert code read the order from (slice 7).
pub fn queue(conn: &Connection) -> Result<Vec<Item>> {
    let sql = format!(
        "SELECT {ITEM_SELECT} FROM items WHERE state IN ({}) ORDER BY {}, rank, id",
        State::queued_sql_list(),
        crate::model::UrgencyLevel::order_sql()
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], Item::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Every item, by id. For export.
pub fn all_items(conn: &Connection) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(&format!("SELECT {ITEM_SELECT} FROM items ORDER BY id"))?;
    let rows = stmt.query_map([], Item::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn item(conn: &Connection, id: &str) -> Result<Option<Item>> {
    let sql = format!("SELECT {ITEM_SELECT} FROM items WHERE id = ?1");
    Ok(conn.query_row(&sql, [id], Item::from_row).optional()?)
}

/// Closed items with `closed_at` at or after `since`, newest first ("Recently closed").
pub fn closed_since(conn: &Connection, since: Timestamp) -> Result<Vec<Item>> {
    let sql = format!(
        "SELECT {ITEM_SELECT} FROM items WHERE state IN ({}) AND closed_at >= ?1 \
         ORDER BY closed_at DESC, id",
        closed_list()
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([since], Item::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Whether any deferred item is due to return to the queue at `now`.
pub fn any_deferral_due(conn: &Connection, now: Timestamp) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM items WHERE state = 'deferred' AND defer_until <= ?1 LIMIT 1",
            [now],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Decided questions waiting for the agent, oldest decision first.
pub fn decided(conn: &Connection) -> Result<Vec<Item>> {
    let sql =
        format!("SELECT {ITEM_SELECT} FROM items WHERE state = 'decided' ORDER BY decision_at, id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], Item::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Events about one item that are not closed, oldest first.
pub fn open_events_for(conn: &Connection, item_id: &str) -> Result<Vec<Event>> {
    let sql = format!(
        "SELECT {EVENT_COLUMNS} FROM events WHERE status <> 'closed' AND item_id = ?1 \
         ORDER BY at, rowid"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([item_id], Event::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Gives the items in the queue ranks 1..n in `order`, which must list every item in the
/// queue exactly once, already in queue order (levels first: callers build it with
/// [`crate::ops`]'s placing). Bumps `version` and `updated_at` once on each item whose rank
/// changed. Returns the ids in order.
pub fn renumber(conn: &Connection, now: Timestamp, order: &[String]) -> Result<Vec<String>> {
    let current = queue(conn)?;
    let by_id: std::collections::HashMap<&str, &Item> =
        current.iter().map(|it| (it.id.as_str(), it)).collect();
    let listed: std::collections::HashSet<&str> = order.iter().map(String::as_str).collect();
    if order.len() != current.len()
        || listed.len() != order.len()
        || order.iter().any(|id| !by_id.contains_key(id.as_str()))
    {
        return Err(Error::other(
            "internal: rank order does not cover the open queue",
        ));
    }
    let mut level = 0;
    for (i, id) in order.iter().enumerate() {
        let it = by_id[id.as_str()];
        if it.urgency.level.order() < level {
            return Err(Error::other(format!(
                "internal: rank order puts {id} ({}) below a lower level",
                it.urgency.level
            )));
        }
        level = it.urgency.level.order();
        let rank = i as i64 + 1;
        if it.rank != rank {
            conn.execute(
                "UPDATE items SET rank = ?1, version = version + 1, updated_at = ?2 WHERE id = ?3",
                params![rank, now, id],
            )?;
        }
    }
    Ok(order.to_vec())
}

/// Events that are not closed, oldest first.
pub fn open_events(conn: &Connection) -> Result<Vec<Event>> {
    let sql =
        format!("SELECT {EVENT_COLUMNS} FROM events WHERE status <> 'closed' ORDER BY at, rowid");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], Event::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn all_events(conn: &Connection) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLUMNS} FROM events ORDER BY at, rowid"
    ))?;
    let rows = stmt.query_map([], Event::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One item's thread, oldest first.
pub fn thread(conn: &Connection, item_id: &str) -> Result<Vec<Message>> {
    let sql =
        format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE item_id = ?1 ORDER BY at, rowid");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([item_id], Message::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The general thread (messages with no item), oldest first.
pub fn general_thread(conn: &Connection) -> Result<Vec<Message>> {
    let sql =
        format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE item_id IS NULL ORDER BY at, rowid");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], Message::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One page of a thread (`item_id` None: the general thread): the newest `limit` messages
/// older than the message `before` (or the newest of all), oldest first, and whether older
/// ones exist. Ordered by (at, rowid), so a page boundary inside a run of equal timestamps
/// loses and repeats nothing. `before` must be a message of this thread; otherwise rejected
/// (field `before`, the value never echoed).
pub fn thread_page(
    conn: &Connection,
    item_id: Option<&str>,
    before: Option<&str>,
    limit: usize,
) -> Result<(Vec<Message>, bool)> {
    let cursor: Option<(String, i64)> = match before {
        None => None,
        Some(id) => Some(
            conn.query_row(
                "SELECT at, rowid FROM messages WHERE id = ?1 AND item_id IS ?2",
                params![id, item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::rejected("before is not a message of this thread", "before"))?,
        ),
    };
    let (at, rowid) = match &cursor {
        Some((at, rowid)) => (Some(at.as_str()), Some(*rowid)),
        None => (None, None),
    };
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages WHERE item_id IS ?1 \
         AND (?2 IS NULL OR at < ?2 OR (at = ?2 AND rowid < ?3)) \
         ORDER BY at DESC, rowid DESC LIMIT ?4"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        params![item_id, at, rowid, limit as i64 + 1],
        Message::from_row,
    )?;
    let mut page = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let more = page.len() > limit;
    page.truncate(limit);
    page.reverse();
    Ok((page, more))
}

pub fn all_messages(conn: &Connection) -> Result<Vec<Message>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages ORDER BY at, rowid"
    ))?;
    let rows = stmt.query_map([], Message::from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<Value>> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: &Value) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value.to_string()],
    )?;
    Ok(())
}

fn integrity_message(problems: usize) -> Option<String> {
    (problems > 0).then(|| {
        format!(
            "the store failed its integrity check ({problems} problem{}); writes are refused \
             until it is repaired (run mc check)",
            if problems == 1 { "" } else { "s" }
        )
    })
}

/// The cheap row invariants of the write gate, as a count of problems.
fn row_invariant_problems(conn: &Connection) -> Result<usize> {
    let closed = format!("({})", crate::model::State::closed_sql_list());
    let queued = format!("({})", crate::model::State::queued_sql_list());
    let bad_rows: i64 = conn.query_row(
        &format!(
            "SELECT count(*) FROM items WHERE (state IN {closed}) <> (closed_at IS NOT NULL) \
             OR (state = 'deferred' AND defer_until IS NULL) \
             OR (state = 'waiting' AND (waiting_on IS NULL OR waiting_since IS NULL)) \
             OR (state IN {queued} AND rank IS NULL)"
        ),
        [],
        |r| r.get(0),
    )?;
    let (n, distinct, lo, hi): (i64, i64, Option<i64>, Option<i64>) = conn.query_row(
        &format!(
            "SELECT count(rank), count(DISTINCT rank), min(rank), max(rank) FROM items \
             WHERE state IN {queued}"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let dense = n == distinct && (n == 0 || (lo == Some(1) && hi == Some(n)));
    Ok(bad_rows as usize + usize::from(!dense))
}
