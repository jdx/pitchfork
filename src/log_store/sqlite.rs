use crate::Result;
use crate::daemon_id::DaemonId;
use crate::log_parse::ParsedLog;
use crate::log_store::{
    ArchiveHook, FieldFilter, LogEntry, LogQuery, LogStore, MessageFilter, escape_like_pattern,
};
use chrono::{DateTime, Local, TimeZone};
use log::{debug, error};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// Convert a text filter value to a JSON literal string for use with
/// SQLite's `json()` function. This ensures `json_each.value` (which returns
/// native SQLite types) is compared against the correct type:
///
/// - `"true"` / `"false"` → JSON boolean (SQLite integer 1/0)
/// - `"null"` → JSON null (SQLite NULL)
/// - `"42"` / `"3.14"` → JSON number (SQLite integer/real)
/// - `"hello"` → JSON string `"hello"`
///
/// Without this conversion, binding `8080` as text would never match
/// `json_each.value` returning integer `8080`.
fn text_to_json_literal(value: &str) -> String {
    // Boolean
    if value.eq_ignore_ascii_case("true") {
        return "true".to_string();
    }
    if value.eq_ignore_ascii_case("false") {
        return "false".to_string();
    }
    // Null
    if value.eq_ignore_ascii_case("null") {
        return "null".to_string();
    }
    // Number: validate as a JSON number (stricter than f64::parse, which
    // accepts "+42", "1.", ".5", "inf", "nan" — none are valid JSON and
    // would cause SQLite's json_extract to fail).
    if let Ok(serde_json::Value::Number(_)) = serde_json::from_str(value) {
        return value.to_string();
    }
    // String: JSON-escape and quote
    serde_json::to_string(value).unwrap_or_else(|_| format!(r#""{value}""#))
}

/// Registers a `regexp` SQL function backed by the `regex` crate.
///
/// SQLite does not ship a REGEXP implementation by default. This function
/// is registered on every new connection so that `message REGEXP ?` works
/// consistently across queries.
fn add_regexp_function(conn: &Connection) -> Result<()> {
    use std::cell::RefCell;

    // Cache compiled regexes per connection to avoid recompiling the same
    // pattern on every row evaluation. The cache is small and thread-local
    // because scalar functions are invoked on the connection's thread.
    let cache: RefCell<lru::LruCache<String, regex::Regex>> =
        RefCell::new(lru::LruCache::new(std::num::NonZeroUsize::new(32).unwrap()));

    conn.create_scalar_function(
        "regexp",
        2,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        move |ctx| {
            let pattern: String = ctx.get(0)?;
            let text: String = ctx.get(1)?;

            let mut cache = cache.borrow_mut();
            let re = match cache.get(&pattern) {
                Some(re) => re.clone(),
                None => {
                    let re = regex::Regex::new(&pattern)
                        .map_err(|e| rusqlite::Error::UserFunctionError(e.to_string().into()))?;
                    cache.put(pattern.clone(), re.clone());
                    re
                }
            };
            Ok(re.is_match(&text))
        },
    )
    .map_err(jdx_err::Report::from)
}

/// SQLite-backed log store with WAL mode for concurrent readers.
pub struct SqliteLogStore {
    conn: Mutex<Connection>,
    path: PathBuf,
    prune_limits: PruneLimits,
}

/// How much one transaction may delete, and how large the WAL may get.
///
/// SQLite can only empty the WAL between transactions, so a single `DELETE` of
/// a whole log needs about as much free disk space as the log itself takes,
/// and it blocks every other writer until it ends.
#[derive(Debug, Clone, Copy)]
struct PruneLimits {
    /// Most rows deleted in one transaction.
    rows: usize,
    /// Most pages given back to the filesystem in one transaction.
    pages: i64,
    /// Size of the WAL file above which it is emptied before the next batch.
    wal_bytes: u64,
    /// How long batches may follow each other before other writers get a turn.
    busy: Duration,
    /// How long that turn is. A writer that waits for the lock in SQLite's busy
    /// handler looks again every 100 ms, so a shorter pause could shut out the
    /// log sinks.
    pause: Duration,
    /// How long to wait for readers that keep the WAL from being emptied.
    reader_patience: Duration,
}

impl Default for PruneLimits {
    fn default() -> Self {
        Self {
            rows: 50_000,
            pages: 16_384,
            wal_bytes: 64 * 1024 * 1024,
            busy: Duration::from_millis(250),
            pause: Duration::from_millis(125),
            reader_patience: Duration::from_secs(30),
        }
    }
}

/// Minimum result-set size to trigger parallel query.
///
/// Each parallel shard opens a new read-only SQLite connection (~5-12ms
/// overhead per connection for PRAGMA setup + regexp function registration).
/// Below this threshold, single-threaded is faster because the connection
/// overhead exceeds the query savings.
const PARALLEL_QUERY_THRESHOLD: usize = 200_000;

/// How long a statement waits for a contended lock before giving up. Generous
/// enough to outlast any batch insert or retention prune, short enough that a
/// genuinely stuck writer still surfaces as an error rather than hanging.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long an append keeps retrying for the write lock, so that it outlasts
/// a one-time `VACUUM` of a large legacy database.
const WRITE_LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Begin an immediate write transaction, waiting through lock contention.
///
/// A legacy-store conversion (`reclaim_space`) holds the write lock for as
/// long as a full `VACUUM` takes, far past `BUSY_TIMEOUT`. Keep waiting rather
/// than fail, because callers drop a batch that errors. The cost is that
/// output (and readiness checks) from a daemon is delayed, not lost, for the
/// duration of that one-time conversion.
fn begin_write(conn: &Connection) -> Result<rusqlite::Transaction<'_>> {
    let deadline = std::time::Instant::now() + WRITE_LOCK_PATIENCE;
    loop {
        match rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate) {
            Ok(tx) => return Ok(tx),
            Err(rusqlite::Error::SqliteFailure(e, _))
                if matches!(
                    e.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) && std::time::Instant::now() < deadline => {}
            Err(e) => return Err(jdx_err::Report::from(e)),
        }
    }
}

/// Leaves the write lock free for a while once batches have kept it busy for
/// [`PruneLimits::busy`].
struct Turns {
    limits: PruneLimits,
    started: std::time::Instant,
}

impl Turns {
    fn new(limits: PruneLimits) -> Self {
        Self {
            limits,
            started: std::time::Instant::now(),
        }
    }

    /// Call between two transactions, without holding the connection.
    fn give_way(&mut self) {
        if self.started.elapsed() >= self.limits.busy {
            std::thread::sleep(self.limits.pause);
            self.started = std::time::Instant::now();
        }
    }
}

/// About how long a checkpoint between two batches waits for other
/// connections. It can hold the write lock meanwhile, so this is also how long
/// it may keep a log sink waiting.
const CHECKPOINT_BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// Try once to checkpoint the WAL and truncate it, without blocking writers
/// for longer than [`CHECKPOINT_BUSY_TIMEOUT`] when readers are in the way.
/// Returns whether the WAL is now empty.
fn try_checkpoint_truncate(conn: &mut Connection) -> Result<bool> {
    // SQLite's own handler soon looks only every 100 ms, and then almost never
    // finds the write lock free next to a daemon that writes all the time.
    let give_up_at = std::time::Instant::now() + CHECKPOINT_BUSY_TIMEOUT;
    conn.busy_handler(Some(move |_| {
        std::thread::sleep(Duration::from_millis(1));
        std::time::Instant::now() < give_up_at
    }))?;
    let result = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        r.get::<_, i64>(0)
    });
    conn.busy_timeout(BUSY_TIMEOUT)?;
    match result {
        Ok(busy) => Ok(busy == 0),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(jdx_err::Report::from(e)),
    }
}

/// Checkpoint the WAL and truncate it.
///
/// The first column of the result row is 1 when the checkpoint was blocked.
/// SQLite reports that immediately when another connection is mid-checkpoint,
/// without consulting `busy_timeout`, so a few short retries are cheap; a
/// reader that holds on longer is left for the next retention pass, which
/// calls this again even when it deletes nothing.
fn checkpoint_truncate(conn: &Connection) -> Result<()> {
    const ATTEMPTS: usize = 3;
    for attempt in 0..ATTEMPTS {
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy == 0 {
            return Ok(());
        }
        if attempt + 1 < ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    debug!("log store WAL checkpoint was blocked; will retry on the next pass");
    Ok(())
}

/// Value of `PRAGMA auto_vacuum` for incremental mode.
const AUTO_VACUUM_INCREMENTAL: i64 = 2;

/// Fraction of a legacy (`auto_vacuum = NONE`) database that must be free
/// before it is worth the full `VACUUM` that converts it.
const VACUUM_MIN_FREE_RATIO: f64 = 0.25;

/// Put the database into WAL mode, tolerating a lost race.
///
/// Switching journal modes needs an exclusive lock and, unlike ordinary
/// statements, does not consult the busy handler — so concurrent opens collide
/// here no matter how large `busy_timeout` is. WAL is recorded in the database
/// header and persists across connections, so only the first open has to
/// succeed: retry briefly in case a peer is mid-switch, and if it still has not
/// taken, carry on rather than fail. A connection that never personally set WAL
/// still works correctly; refusing to open the log store over a transient
/// pragma race would be far worse than running one connection unoptimised.
fn enable_wal(conn: &Connection) {
    const ATTEMPTS: usize = 5;
    for attempt in 0..ATTEMPTS {
        match conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0)) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return,
            Ok(_) => {}
            Err(e) => {
                debug!("could not read journal_mode: {e}");
                return;
            }
        }
        if conn.execute_batch("PRAGMA journal_mode = WAL;").is_ok() {
            return;
        }
        if attempt + 1 < ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    debug!("log store is not in WAL mode; another connection may be switching it");
}

impl SqliteLogStore {
    /// Open or create the SQLite log store at the given path.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)?;

        // A contended write must wait for the lock rather than fail: WAL
        // allows concurrent readers but still serializes writers, and a writer
        // with no timeout takes SQLITE_BUSY immediately and drops its work.
        // rusqlite already defaults to this value, but state it explicitly so
        // the requirement is visible here and does not rest on a dependency's
        // default. Set before anything else, since the statements below take
        // locks of their own.
        conn.busy_timeout(BUSY_TIMEOUT)?;

        add_regexp_function(&conn)?;

        // Only takes effect while the database has no content yet, so it must
        // come before `enable_wal` writes the header. New stores can then give
        // deleted pages back to the filesystem; existing ones are converted by
        // `reclaim_space` once there is something to reclaim.
        //
        // Skipped for an existing database: the setting is a no-op there and
        // still needs a write lock, which a busy peer could hold past the
        // timeout and make `open` fail.
        let is_new: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        if is_new == 0 {
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
        }

        enable_wal(&conn);

        conn.execute_batch(
            "PRAGMA synchronous = NORMAL;
             PRAGMA mmap_size = 268435456;",
        )?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS log_entries (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                daemon_id   TEXT    NOT NULL,
                timestamp   INTEGER NOT NULL,
                message     TEXT    NOT NULL,
                level       TEXT,
                msg         TEXT,
                logger      TEXT,
                fields_json TEXT
            );",
            [],
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_daemon_ts ON log_entries(daemon_id, timestamp);",
            [],
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_daemon_id ON log_entries(daemon_id, id);",
            [],
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_timestamp ON log_entries(timestamp);",
            [],
        )?;

        // Migrate existing tables: add columns introduced in this version.
        // Must run BEFORE creating indexes that reference the new columns.
        let existing_cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(log_entries)")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        for col in ["level", "msg", "logger", "fields_json"] {
            if !existing_cols.iter().any(|c| c == col) {
                conn.execute(
                    &format!("ALTER TABLE log_entries ADD COLUMN {col} TEXT"),
                    [],
                )?;
            }
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_daemon_level_ts ON log_entries(daemon_id, level, timestamp);",
            [],
        )?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS log_clear_generations (
                daemon_id TEXT PRIMARY KEY,
                generation INTEGER NOT NULL DEFAULT 0
            );",
            [],
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            path,
            prune_limits: PruneLimits::default(),
        })
    }

    fn file_len(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    fn wal_len(&self) -> u64 {
        let mut wal = self.path.clone().into_os_string();
        wal.push("-wal");
        std::fs::metadata(wal).map(|m| m.len()).unwrap_or(0)
    }

    /// Empty the WAL if it has outgrown its limit.
    ///
    /// SQLite's automatic checkpoint isn't enough for this. It never waits, so
    /// a daemon that writes all the time can keep it from ever completing, and
    /// the WAL then grows with every batch. A long-running reader blocks this
    /// checkpoint too. Wait for it with the store unlocked, and give up in the
    /// end: what is left can be deleted later, but a full disk hurts right away.
    fn bound_wal(&self) -> Result<()> {
        let give_up_at = std::time::Instant::now() + self.prune_limits.reader_patience;
        while self.wal_len() > self.prune_limits.wal_bytes {
            if try_checkpoint_truncate(&mut self.conn.lock().unwrap())? {
                break;
            }
            if std::time::Instant::now() >= give_up_at {
                return Err(jdx_err::err!(
                    "another process is using the log store, so its write-ahead log can't be emptied; \
                     stopped early to avoid filling the disk, the remaining entries can be deleted later"
                ));
            }
            std::thread::sleep(CHECKPOINT_BUSY_TIMEOUT);
        }
        Ok(())
    }

    /// Delete the rows whose IDs `select_ids` returns, in transactions of at
    /// most [`PruneLimits::rows`] rows. Each one is committed on its own, so
    /// after an error or a crash the next call continues with what is left.
    ///
    /// `in_each` runs in every one of these transactions, also when there was
    /// nothing to delete.
    fn delete_in_batches(
        &self,
        select_ids: &str,
        query_params: &[&dyn rusqlite::ToSql],
        turns: &mut Turns,
        in_each: impl Fn(&Connection) -> rusqlite::Result<()>,
    ) -> Result<u64> {
        let rows = self.prune_limits.rows;
        let sql = format!("DELETE FROM log_entries WHERE id IN ({select_ids} LIMIT {rows})");
        let mut total = 0u64;
        loop {
            // Only wait for other processes if there is something to delete.
            if self.wal_len() > self.prune_limits.wal_bytes
                && self
                    .conn
                    .lock()
                    .unwrap()
                    .prepare(&format!("{select_ids} LIMIT 1"))?
                    .exists(query_params)?
            {
                self.bound_wal()?;
            }
            turns.give_way();
            let deleted = {
                let conn = self.conn.lock().unwrap();
                let tx = begin_write(&conn)?;
                let deleted = tx.execute(&sql, query_params)?;
                in_each(&tx)?;
                tx.commit()?;
                deleted
            };
            total += deleted as u64;
            if deleted < rows {
                return Ok(total);
            }
        }
    }

    /// Give pages freed by retention pruning back to the filesystem.
    ///
    /// Deleted rows only move pages to SQLite's freelist, so without this the
    /// file never shrinks. Stores created with `auto_vacuum = INCREMENTAL`
    /// release the freelist with `incremental_vacuum`, in batches like the
    /// deletes, because it writes the pages that it moves to the WAL. Stores
    /// created before that was set (`auto_vacuum = NONE`) are converted with a
    /// one-time `VACUUM`, but only when at least [`VACUUM_MIN_FREE_RATIO`] of
    /// the file is free and `convert_legacy` is set (retention is configured),
    /// since `VACUUM` rewrites the whole database while holding the write lock.
    /// Returns the number of bytes the database file shrank by, which is 0
    /// while a blocked checkpoint keeps the freed pages in the WAL.
    pub fn reclaim_space(&self, convert_legacy: bool) -> Result<u64> {
        let pragma = |conn: &Connection, name: &str| -> Result<i64> {
            conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
                .map_err(jdx_err::Report::from)
        };
        let conn = self.conn.lock().unwrap();
        let size_before = self.file_len();
        let before = pragma(&conn, "freelist_count")?;
        if before == 0 {
            // Nothing to free, but an earlier pass may not have been able to
            // truncate the WAL.
            checkpoint_truncate(&conn)?;
            return Ok(size_before.saturating_sub(self.file_len()));
        }
        if pragma(&conn, "auto_vacuum")? == AUTO_VACUUM_INCREMENTAL {
            drop(conn);
            let pages = self.prune_limits.pages;
            let mut left = before;
            let mut turns = Turns::new(self.prune_limits);
            while left > 0 {
                self.bound_wal()?;
                turns.give_way();
                {
                    let conn = self.conn.lock().unwrap();
                    let tx = begin_write(&conn)?;
                    {
                        // Each step frees one page, so the statement has to be
                        // run to completion rather than just executed once.
                        let mut stmt =
                            tx.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
                        let mut rows = stmt.query([])?;
                        while rows.next()?.is_some() {}
                    }
                    tx.commit()?;
                }
                left -= pages;
            }
            // The freed pages sit in the WAL until it is checkpointed, so the
            // main file would not shrink if no further writes trigger one.
            checkpoint_truncate(&self.conn.lock().unwrap())?;
        } else {
            let total = pragma(&conn, "page_count")?;
            if !convert_legacy || (before as f64) < (total as f64) * VACUUM_MIN_FREE_RATIO {
                return Ok(0);
            }
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
            checkpoint_truncate(&conn)?;
        }
        Ok(size_before.saturating_sub(self.file_len()))
    }

    fn row_to_entry(row: &rusqlite::Row) -> rusqlite::Result<LogEntry> {
        let id: i64 = row.get(0)?;
        let daemon_id: String = row.get(1)?;
        let ts_millis: i64 = row.get(2)?;
        let message: String = row.get(3)?;
        let level: Option<String> = row.get(4)?;
        let msg: Option<String> = row.get(5)?;
        let logger: Option<String> = row.get(6)?;
        let fields_json: Option<String> = row.get(7)?;
        let timestamp = Local
            .timestamp_millis_opt(ts_millis)
            .single()
            .unwrap_or_else(Local::now);
        Ok(LogEntry {
            id,
            daemon_id,
            timestamp,
            message,
            level,
            msg,
            logger,
            fields_json,
        })
    }

    /// Pipe `entries` to the daemon's archive hook as JSON lines, in batches
    /// of `batch_size`, one hook process per batch.
    ///
    /// `reason` (`"age"` or `"count"`) reaches the hook as
    /// `PITCHFORK_ARCHIVE_REASON`. Returns an error if the shell cannot be
    /// resolved, the hook cannot be spawned or written to, or it exits
    /// non-zero; the caller then deletes none of `entries`.
    fn archive_entries(
        &self,
        entries: &[LogEntry],
        archive_hook: &ArchiveHook,
        daemon_id: &DaemonId,
        reason: &str,
    ) -> Result<()> {
        use crate::inherited_fds::CloseInheritedFds;
        use crate::shell::{HideConsoleWindow, ShellScript};
        use std::process::{Command, Stdio};

        if entries.is_empty() {
            return Ok(());
        }

        // The archive hook is a shell command like any other daemon script, so
        // it runs under the same resolved shell rather than a hardcoded `sh`,
        // which does not exist on a stock Windows machine. Resolve here rather
        // than when the hook is built: a bad setting must skip the batch, not
        // drop the hook, or retention would prune entries that were never
        // archived.
        let shell =
            crate::settings::resolve_shell().map_err(|e| jdx_err::err!("archive hook: {e}"))?;
        let (shell_program, shell_args) = shell.split_first().unwrap();

        for chunk in entries.chunks(archive_hook.batch_size.max(1)) {
            let mut child = Command::new(shell_program)
                .shell_script(shell_program, shell_args, &archive_hook.command)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .env("PITCHFORK_DAEMON_ID", daemon_id.qualified())
                .env("PITCHFORK_ARCHIVE_REASON", reason)
                .hide_console_window()
                .close_inherited_fds()
                .spawn()
                .map_err(jdx_err::Report::from)
                .map_err(|e| jdx_err::err!("failed to spawn archive hook: {e}"))?;

            // Write entries to stdin. On error, kill and reap the child
            // before propagating — Child::drop does not call wait(), so
            // without this a crashed hook would leave a zombie process.
            let write_result = {
                let stdin = child.stdin.take().expect("piped stdin should be available");
                let mut stdin = std::io::BufWriter::new(stdin);
                let mut result = Ok(());
                for entry in chunk {
                    let line = serde_json::json!({
                        "id": entry.id,
                        "daemon_id": entry.daemon_id,
                        "timestamp": entry.timestamp.to_rfc3339(),
                        "message": entry.message,
                    });
                    if let Err(e) = writeln!(stdin, "{}", line) {
                        result = Err(jdx_err::err!("failed to write to archive hook stdin: {e}"));
                        break;
                    }
                }
                // Explicitly flush so a buffer-drain failure (e.g. the hook
                // exited early and closed stdin) is surfaced as an error
                // rather than being silently swallowed by BufWriter::drop.
                // On a small batch where all data fits in the 8 KB buffer no
                // individual writeln! has touched the underlying pipe yet, so
                // without this flush the failure would be lost and the entries
                // deleted without ever being delivered to the hook.
                if result.is_ok()
                    && let Err(e) = stdin.flush()
                {
                    result = Err(jdx_err::err!("failed to flush archive hook stdin: {e}"));
                }
                result
                // BufWriter + ChildStdin drop here, closing stdin (EOF signal).
            };

            if let Err(e) = write_result {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }

            let output = child.wait_with_output()?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(jdx_err::err!(
                    "archive hook failed with status {}: {stderr}",
                    output.status
                ));
            }
        }

        Ok(())
    }

    /// Delete rows matching the given IDs, returning the number of rows deleted.
    ///
    /// Chunks at 999 to stay within SQLite's `SQLITE_MAX_VARIABLE_NUMBER`
    /// limit on versions ≤ 3.31 (e.g. Ubuntu 20.04 LTS).
    fn delete_by_ids(&self, ids: &[i64]) -> Result<u64> {
        const SQLITE_MAX_VARS: usize = 999;

        let mut total = 0u64;
        for chunk in ids.chunks(SQLITE_MAX_VARS) {
            let placeholders: Vec<String> = (1..=chunk.len()).map(|i| format!("?{i}")).collect();
            let sql = format!(
                "DELETE FROM log_entries WHERE id IN ({})",
                placeholders.join(", ")
            );
            let conn = self.conn.lock().unwrap();
            let tx = begin_write(&conn)?;
            total += tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))? as u64;
            tx.commit()?;
        }
        Ok(total)
    }

    /// Delete a daemon's entries that match `condition`, oldest first.
    ///
    /// In `condition`, `?1` is the daemon and `?2` onwards are `bounds`. It has
    /// to describe a fixed set of entries, because the daemon can add more, and
    /// another process can delete some, between two batches.
    ///
    /// When an archive hook is configured, entries are fetched in batches of
    /// `batch_size`, but at most [`PruneLimits::rows`], the hook is invoked
    /// *without* holding the SQLite mutex (so concurrent log appends are not blocked), and then deleted by ID.
    /// Row-read errors are propagated rather than silently dropped.
    fn prune(
        &self,
        daemon_id: &DaemonId,
        condition: &str,
        bounds: &[i64],
        archive_hook: Option<&ArchiveHook>,
        reason: &str,
    ) -> Result<u64> {
        let qualified = daemon_id.qualified();
        let mut query_params: Vec<&dyn rusqlite::ToSql> = vec![&qualified];
        query_params.extend(bounds.iter().map(|b| b as &dyn rusqlite::ToSql));
        let filter = format!(
            "FROM log_entries WHERE daemon_id = ?1 AND {condition} ORDER BY timestamp ASC, id ASC"
        );

        let mut turns = Turns::new(self.prune_limits);
        let Some(hook) = archive_hook.filter(|h| h.is_enabled()) else {
            return self.delete_in_batches(
                &format!("SELECT id {filter}"),
                &query_params,
                &mut turns,
                |_| Ok(()),
            );
        };

        let sql = format!(
            "SELECT id, daemon_id, timestamp, message, level, msg, logger, fields_json {filter} LIMIT {}",
            hook.batch_size.min(self.prune_limits.rows)
        );
        let mut total_deleted = 0u64;
        loop {
            // Fetch one batch under lock, then release.
            let entries: Vec<LogEntry> = {
                let conn = self.conn.lock().unwrap();
                let mut stmt = conn.prepare(&sql)?;
                stmt.query_map(query_params.as_slice(), Self::row_to_entry)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };

            if entries.is_empty() {
                return Ok(total_deleted);
            }

            // Before the hook runs rather than after it, so that stopping here
            // never leaves archived entries behind to be archived again.
            self.bound_wal()?;
            turns.give_way();

            let batch_ids: Vec<i64> = entries.iter().map(|e| e.id).collect();

            // Run the hook without holding the mutex.
            self.archive_entries(&entries, hook, daemon_id, reason)?;

            // Re-acquire lock and delete exactly the archived IDs.
            total_deleted += self.delete_by_ids(&batch_ids)?;
        }
    }

    /// Rotate (delete) old log entries for a specific daemon based on retention policy.
    pub fn rotate_by_age(
        &self,
        daemon_id: &DaemonId,
        max_age: chrono::Duration,
        archive_hook: Option<&ArchiveHook>,
    ) -> Result<u64> {
        let cutoff = (Local::now() - max_age).timestamp_millis();
        self.prune(daemon_id, "timestamp < ?2", &[cutoff], archive_hook, "age")
    }

    /// Rotate (delete) old log entries keeping only the most recent `max_count` rows
    /// for a specific daemon.
    pub fn rotate_by_count(
        &self,
        daemon_id: &DaemonId,
        max_count: u64,
        archive_hook: Option<&ArchiveHook>,
    ) -> Result<u64> {
        // Find the newest entry that has to go, and delete up to it. Counting
        // how many to delete instead would take too many if another process
        // clears the log between two batches.
        let newest: Option<(i64, i64)> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT timestamp, id FROM log_entries WHERE daemon_id = ?1
                 ORDER BY timestamp DESC, id DESC LIMIT 1 OFFSET ?2",
                params![
                    daemon_id.qualified(),
                    i64::try_from(max_count).unwrap_or(i64::MAX)
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
        };
        let Some((timestamp, id)) = newest else {
            return Ok(0);
        };
        self.prune(
            daemon_id,
            "(timestamp, id) <= (?2, ?3)",
            &[timestamp, id],
            archive_hook,
            "count",
        )
    }

    /// Migrate existing text logs for a daemon into SQLite.
    ///
    /// Reads the legacy text file line-by-line (streaming) and inserts in
    /// batches of 1000 to avoid loading multi-GB files into memory at once.
    pub fn migrate_daemon_text_logs(&self, daemon_id: &DaemonId) -> Result<u64> {
        let text_path = daemon_id.log_path();
        if !text_path.exists() {
            return Ok(0);
        }

        let file = std::fs::File::open(&text_path)?;
        let reader = BufReader::new(file);
        let re = regex::Regex::new(r"^(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}) ([\w./-]+) (.*)$")
            .expect("invalid regex");

        let mut current_timestamp: Option<DateTime<Local>> = None;
        let mut current_message = String::new();
        let mut entries = Vec::with_capacity(1000);
        let mut total_migrated: u64 = 0;

        for line in reader.lines() {
            let line = line?;
            if let Some(caps) = re.captures(&line) {
                if let Some(ts) = current_timestamp.take() {
                    entries.push((ts, std::mem::take(&mut current_message)));
                }
                let ts_str = caps.get(1).map(|m| m.as_str()).unwrap_or_default();
                let msg = caps.get(3).map(|m| m.as_str()).unwrap_or_default();
                if let Ok(naive) =
                    chrono::NaiveDateTime::parse_from_str(ts_str, "%Y-%m-%d %H:%M:%S")
                {
                    current_timestamp = Local.from_local_datetime(&naive).single();
                    current_message = msg.to_string();
                }
            } else if current_timestamp.is_some() {
                current_message.push('\n');
                current_message.push_str(&line);
            }

            if entries.len() >= 1000 {
                total_migrated += self.insert_batch(daemon_id, &entries)?;
                entries.clear();
            }
        }

        if let Some(ts) = current_timestamp {
            entries.push((ts, std::mem::take(&mut current_message)));
        }

        if !entries.is_empty() {
            total_migrated += self.insert_batch(daemon_id, &entries)?;
        }

        if total_migrated > 0
            && let Err(e) = std::fs::remove_file(&text_path)
        {
            log::warn!(
                "failed to remove legacy log file after migration {}: {e}",
                text_path.display()
            );
        }

        Ok(total_migrated)
    }

    fn insert_batch(
        &self,
        daemon_id: &DaemonId,
        entries: &[(DateTime<Local>, String)],
    ) -> Result<u64> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut count = 0u64;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO log_entries (daemon_id, timestamp, message) VALUES (?1, ?2, ?3)",
            )?;
            for (ts, msg) in entries {
                stmt.execute(params![daemon_id.qualified(), ts.timestamp_millis(), msg])?;
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    /// Build the SQL query string and parameters for the given options.
    ///
    /// `id_range` is used by `query_parallel` to shard the query by id range.
    /// When `Some((start, end))`, adds `id > start AND id <= end` to the WHERE clause.
    fn build_query_sql(
        opts: &LogQuery,
        id_range: Option<(i64, i64)>,
    ) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
        let mut conditions = Vec::new();
        let mut query_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if !opts.daemon_ids.is_empty() {
            let placeholders: Vec<String> = (1..=opts.daemon_ids.len())
                .map(|i| format!("?{}", i))
                .collect();
            conditions.push(format!("daemon_id IN ({})", placeholders.join(", ")));
            for id in &opts.daemon_ids {
                query_params.push(Box::new(id.clone()));
            }
        }

        if let Some(from) = opts.from {
            conditions.push(format!("timestamp >= ?{}", query_params.len() + 1));
            query_params.push(Box::new(from.timestamp_millis()));
        }

        if let Some(to) = opts.to {
            conditions.push(format!("timestamp <= ?{}", query_params.len() + 1));
            query_params.push(Box::new(to.timestamp_millis()));
        }

        if let Some(after_id) = opts.after_id {
            conditions.push(format!("id > ?{}", query_params.len() + 1));
            query_params.push(Box::new(after_id));
        }

        if let Some(before_id) = opts.before_id {
            conditions.push(format!("id < ?{}", query_params.len() + 1));
            query_params.push(Box::new(before_id));
        }

        if let Some((start, end)) = id_range {
            conditions.push(format!("id > ?{}", query_params.len() + 1));
            query_params.push(Box::new(start));
            conditions.push(format!("id <= ?{}", query_params.len() + 1));
            query_params.push(Box::new(end));
        }

        let mut message_conditions = Vec::new();
        for filter in &opts.message_filters {
            match filter {
                MessageFilter::Contains {
                    pattern,
                    case_sensitive,
                } => {
                    let param_index = query_params.len() + 1;
                    if *case_sensitive {
                        message_conditions
                            .push(format!("INSTR(message, ?{idx}) > 0", idx = param_index));
                        query_params.push(Box::new(pattern.clone()));
                    } else {
                        let escaped = escape_like_pattern(pattern);
                        let param = format!("%{}%", escaped);
                        message_conditions.push(format!(
                            "LOWER(message) LIKE LOWER(?{idx}) ESCAPE '\\'",
                            idx = param_index
                        ));
                        query_params.push(Box::new(param));
                    }
                }
                MessageFilter::Regex { pattern } => {
                    let param_index = query_params.len() + 1;
                    message_conditions.push(format!("message REGEXP ?{param_index}"));
                    query_params.push(Box::new(pattern.clone()));
                }
            }
        }
        if !message_conditions.is_empty() {
            conditions.push(format!("({})", message_conditions.join(" OR ")));
        }

        for filter in &opts.field_filters {
            match filter {
                FieldFilter::LevelMin(level) => {
                    let matching = crate::log_store::levels_at_or_above(level);
                    if matching.is_empty() {
                        // Unknown level: no results
                        conditions.push("0".to_string());
                    } else {
                        let placeholders = matching
                            .iter()
                            .map(|l| {
                                let idx = query_params.len() + 1;
                                query_params.push(Box::new((*l).to_string()));
                                format!("?{idx}")
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        conditions.push(format!("level IN ({placeholders})"));
                    }
                }
                FieldFilter::FieldEq { key, value } => {
                    let key_idx = query_params.len() + 1;
                    let val_idx = query_params.len() + 2;
                    // Use json_each with parameterized key to avoid JSON path
                    // interpolation. This correctly handles keys containing '.'
                    // (e.g. "request.id") which json_extract would treat as
                    // nested traversal, and prevents SQL injection from
                    // untrusted key input (CLI --field doesn't validate keys).
                    //
                    // Match both the typed JSON value and the raw text.
                    // json_each.value has no type affinity, so comparing it
                    // IS ? (text) only matches string values, not integers
                    // or booleans. This prevents a string field storing "42"
                    // or "true" from being unreachable via field filters.
                    //
                    // Typed path:   json_each.value IS json_extract(json_literal, '$')
                    //   matches numbers, booleans, null (native SQLite types)
                    // Text path:    json_each.value IS ? (raw text)
                    //   matches string fields whose value textually resembles
                    //   a primitive (e.g. field storing "true", "42", "null")
                    let json_literal = text_to_json_literal(value);
                    let raw_idx = query_params.len() + 3;
                    conditions.push(format!(
                        "EXISTS (SELECT 1 FROM json_each(fields_json) \
                         WHERE json_each.key = ?{key_idx} \
                           AND (json_each.value IS json_extract(?{val_idx}, '$') \
                                OR json_each.value IS ?{raw_idx}))"
                    ));
                    query_params.push(Box::new(key.clone()));
                    query_params.push(Box::new(json_literal));
                    query_params.push(Box::new(value.clone()));
                }
                FieldFilter::LoggerContains(pattern) => {
                    let param_index = query_params.len() + 1;
                    conditions.push(format!("logger LIKE ?{param_index} ESCAPE '\\'"));
                    let escaped = crate::log_store::escape_like_pattern(pattern);
                    query_params.push(Box::new(format!("%{escaped}%")));
                }
            }
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let order = if opts.order_desc { "DESC" } else { "ASC" };

        let limit_clause = opts
            .limit
            .map(|n| format!("LIMIT {}", n))
            .unwrap_or_default();

        let columns = if opts.include_structured {
            "id, daemon_id, timestamp, message, level, msg, logger, fields_json"
        } else {
            "id, daemon_id, timestamp, message, NULL, NULL, NULL, NULL"
        };

        let sql = format!(
            "SELECT {columns} FROM log_entries {} ORDER BY timestamp {}, id {} {}",
            where_clause, order, order, limit_clause
        );

        (sql, query_params)
    }

    /// Returns true if parallel query is beneficial for the given options.
    fn should_parallelize(opts: &LogQuery) -> bool {
        if opts.daemon_ids.len() != 1 {
            return false;
        }
        // Skip parallel for incremental tail polls (after_id set) — they
        // return small batches and the connection overhead dominates.
        if opts.after_id.is_some() {
            return false;
        }
        let limit = opts.limit.unwrap_or(usize::MAX);
        if limit < PARALLEL_QUERY_THRESHOLD {
            return false;
        }
        std::thread::available_parallelism()
            .map(|n| n.get() >= 2)
            .unwrap_or(false)
    }

    /// Query using multiple read-only connections, sharded by id range.
    ///
    /// For a single daemon, id order ≈ timestamp order (timestamps are
    /// assigned in insertion order within a single writer). This lets us
    /// shard by contiguous id ranges and merge by concatenating shards in
    /// the right order, without a global sort.
    fn query_parallel(&self, opts: &LogQuery) -> Result<Vec<LogEntry>> {
        // Cap parallelism: each shard opens a new read-only connection with
        // PRAGMA setup + regexp function registration (~5-12ms each). Beyond
        // 2 threads the connection overhead dominates the query savings for
        // typical log store sizes.
        let max_threads = 2;
        let num_threads = std::thread::available_parallelism()
            .map(|n| n.get().min(max_threads))
            .unwrap_or(1);

        let max_id: Option<i64> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT MAX(id) FROM log_entries WHERE daemon_id = ?1",
                params![&opts.daemon_ids[0]],
                |row| row.get(0),
            )
            .ok()
        };

        let Some(max_id) = max_id else {
            return Ok(Vec::new());
        };
        if max_id == 0 {
            return Ok(Vec::new());
        }

        let shard_size = (max_id as usize).div_ceil(num_threads);
        let path = self.path.clone();
        let opts = opts.clone();
        let needs_regexp = opts
            .message_filters
            .iter()
            .any(|f| matches!(f, MessageFilter::Regex { .. }));

        let shards: Vec<Result<Vec<LogEntry>>> = std::thread::scope(|s| {
            (0..num_threads)
                .map(|i| {
                    let start = (i * shard_size) as i64;
                    let end = if i == num_threads - 1 {
                        max_id
                    } else {
                        ((i + 1) * shard_size) as i64
                    };
                    let opts = opts.clone();
                    let path = path.clone();
                    s.spawn(move || -> Result<Vec<LogEntry>> {
                        let conn = Connection::open_with_flags(
                            &path,
                            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                        )?;
                        conn.execute_batch(
                            "PRAGMA mmap_size = 268435456;
                             PRAGMA query_only = 1;",
                        )?;
                        if needs_regexp {
                            add_regexp_function(&conn)?;
                        }

                        let (sql, query_params) = Self::build_query_sql(&opts, Some((start, end)));
                        Self::execute_built_query(&conn, &sql, &query_params)
                    })
                })
                .map(|h| h.join().unwrap())
                .collect()
        });

        let mut merged = Vec::new();
        if opts.order_desc {
            for shard in shards.into_iter().rev() {
                merged.extend(shard?);
            }
        } else {
            for shard in shards {
                merged.extend(shard?);
            }
        }

        if let Some(limit) = opts.limit
            && merged.len() > limit
        {
            merged.truncate(limit);
        }

        Ok(merged)
    }

    /// Execute a built SQL query and collect results into LogEntry.
    fn execute_built_query(
        conn: &Connection,
        sql: &str,
        query_params: &[Box<dyn rusqlite::ToSql>],
    ) -> Result<Vec<LogEntry>> {
        let mut stmt = conn.prepare(sql)?;
        let params_ref: Vec<&dyn rusqlite::ToSql> =
            query_params.iter().map(|p| p.as_ref()).collect();
        let rows = stmt.query_map(params_ref.as_slice(), Self::row_to_entry)?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    /// Return distinct non-null logger values for a daemon, sorted alphabetically.
    ///
    /// Scans only the most recent 5000 entries for performance — autocomplete
    /// only needs a representative sample, not the full history.
    pub fn distinct_loggers(&self, daemon_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT logger FROM ( \
                  SELECT logger FROM log_entries \
                  WHERE daemon_id = ?1 AND logger IS NOT NULL \
                  ORDER BY id DESC LIMIT 5000 \
                 ) ORDER BY logger",
        )?;
        let rows = stmt.query_map(params![daemon_id], |row| row.get::<_, String>(0))?;
        let mut loggers = Vec::new();
        for row in rows {
            loggers.push(row?);
        }
        Ok(loggers)
    }

    /// Return distinct keys from the `fields_json` column for a daemon.
    ///
    /// Uses `json_each` to extract all object keys across recent structured log
    /// entries, returning a sorted unique list. Useful for jq autocomplete.
    /// Scans only the most recent 5000 entries for performance.
    pub fn distinct_field_keys(&self, daemon_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT je.key \
                 FROM ( \
                   SELECT fields_json FROM log_entries \
                   WHERE daemon_id = ?1 AND fields_json IS NOT NULL \
                   ORDER BY id DESC LIMIT 5000 \
                 ), json_each(fields_json) AS je \
                 ORDER BY je.key",
        )?;
        let rows = stmt.query_map(params![daemon_id], |row| row.get::<_, String>(0))?;
        let mut keys = Vec::new();
        for row in rows {
            keys.push(row?);
        }
        Ok(keys)
    }
}

impl LogStore for SqliteLogStore {
    fn append(&self, daemon_id: &DaemonId, message: &str) -> Result<()> {
        let id = daemon_id.qualified();
        let msg = message.to_string();

        let conn = self.conn.lock().unwrap();
        // Sample while holding the lock so timestamp order matches insertion
        // order under concurrent writers.
        let ts = Local::now().timestamp_millis();
        let _ = conn.execute(
            "INSERT INTO log_entries (daemon_id, timestamp, message) VALUES (?1, ?2, ?3)",
            params![id, ts, msg],
        )?;
        Ok(())
    }

    fn append_batch(&self, daemon_id: &DaemonId, messages: &[String]) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let id = daemon_id.qualified();

        let conn = self.conn.lock().unwrap();
        // IMMEDIATE acquires the write lock at BEGIN, and we sample only after
        // that, so timestamp order matches commit order even across processes
        // (sink subprocesses and the supervisor each hold their own
        // SqliteLogStore instance on the same database).
        //
        // A legacy-store conversion (`reclaim_space`) holds the write lock for
        // as long as a full `VACUUM` takes, far past `BUSY_TIMEOUT`. Keep
        // waiting rather than fail, because callers drop a batch that errors.
        let tx = begin_write(&conn)?;
        let base_ts = Local::now().timestamp_millis();
        {
            let mut stmt = tx.prepare(
                "INSERT INTO log_entries (daemon_id, timestamp, message) VALUES (?1, ?2, ?3)",
            )?;
            for msg in messages.iter() {
                // Use the same timestamp for the whole batch: `id` is
                // AUTOINCREMENT (insertion order), and queries order by
                // (timestamp, id), so equal timestamps still sort by
                // insertion order. Staggering by `idx` instead overlaps with
                // the timestamps of a later batch flushed within this batch's
                // fabricated span, interleaving the two batches.
                let ts = base_ts;
                stmt.execute(params![id, ts, msg])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn append_structured(&self, daemon_id: &DaemonId, parsed: &ParsedLog) -> Result<()> {
        let id = daemon_id.qualified();

        let conn = self.conn.lock().unwrap();
        // Sample while holding the lock so timestamp order matches insertion
        // order under concurrent writers.
        let ts = Local::now().timestamp_millis();
        let _ = conn
            .execute(
                "INSERT INTO log_entries (daemon_id, timestamp, message, level, msg, logger, fields_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, ts, parsed.message, parsed.level, parsed.msg, parsed.logger, parsed.fields_json],
            )?;
        Ok(())
    }

    fn append_structured_batch(&self, daemon_id: &DaemonId, entries: &[ParsedLog]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let id = daemon_id.qualified();

        let conn = self.conn.lock().unwrap();
        // IMMEDIATE acquires the write lock at BEGIN, and we sample only after
        // that, so timestamp order matches commit order even across processes
        // (sink subprocesses and the supervisor each hold their own
        // SqliteLogStore instance on the same database).
        let tx = begin_write(&conn)?;
        let base_ts = Local::now().timestamp_millis();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO log_entries (daemon_id, timestamp, message, level, msg, logger, fields_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
            for entry in entries.iter() {
                // Same timestamp for the whole batch; queries order by
                // (timestamp, id) and `id` is AUTOINCREMENT, so insertion
                // order is preserved without the cross-batch overlap that
                // staggered timestamps (`base_ts + idx`) caused.
                let ts = base_ts;
                stmt.execute(params![
                    id,
                    ts,
                    entry.message,
                    entry.level,
                    entry.msg,
                    entry.logger,
                    entry.fields_json
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn query(&self, opts: &LogQuery) -> Result<Vec<LogEntry>> {
        // Delegate to parallel path for large single-daemon queries.
        if Self::should_parallelize(opts)
            && self.path.as_os_str() != ":memory:"
            && let Ok(entries) = self.query_parallel(opts)
        {
            return Ok(entries);
        }
        // Fall back to single-threaded on parallel failure.

        // Single-threaded path.
        let conn = self.conn.lock().unwrap();
        let (sql, query_params) = Self::build_query_sql(opts, None);
        Self::execute_built_query(&conn, &sql, &query_params)
    }

    fn tail(&self, daemon_id: &DaemonId, after_id: Option<i64>) -> Result<Vec<LogEntry>> {
        self.query(&LogQuery {
            daemon_ids: vec![daemon_id.qualified()],
            from: None,
            to: None,
            limit: None,
            order_desc: false,
            after_id,
            before_id: None,
            message_filters: Vec::new(),
            field_filters: Vec::new(),
            include_structured: false,
        })
    }

    fn clear(&self, daemon_ids: &[DaemonId]) -> Result<()> {
        // A running daemon can write faster than its log is deleted. Only
        // delete what is there now, or this might never finish.
        let newest_id: i64 = self.conn.lock().unwrap().query_row(
            "SELECT COALESCE(MAX(id), 0) FROM log_entries",
            [],
            |row| row.get(0),
        )?;
        let mut turns = Turns::new(self.prune_limits);
        for id in daemon_ids {
            let qualified = id.qualified();
            self.delete_in_batches(
                "SELECT id FROM log_entries WHERE daemon_id = ?1 AND id <= ?2 ORDER BY id",
                params![qualified, newest_id],
                &mut turns,
                // Viewers reload when this changes. It changes with every batch,
                // so they never show deleted lines, even if this is killed.
                |tx| {
                    tx.execute(
                        "INSERT INTO log_clear_generations (daemon_id, generation)
                         VALUES (?1, 1)
                         ON CONFLICT(daemon_id) DO UPDATE SET generation = generation + 1",
                        params![qualified],
                    )?;
                    Ok(())
                },
            )?;
        }
        Ok(())
    }

    fn last_id(&self, daemon_id: &DaemonId) -> Result<Option<i64>> {
        let conn = self.conn.lock().unwrap();
        // MAX(id) returns NULL when no rows exist for the daemon; the
        // Option<i64> decode maps NULL to None automatically.
        let id: Option<i64> = conn.query_row(
            "SELECT MAX(id) FROM log_entries WHERE daemon_id = ?1",
            params![daemon_id.qualified()],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    fn list_daemon_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT DISTINCT daemon_id FROM log_entries")?;
        let ids = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                Ok(id)
            })?
            .filter_map(|r| r.ok())
            .collect();
        Ok(ids)
    }

    fn apply_retention(
        &self,
        policy: &super::RetentionPolicy,
        excluded_daemon_ids: &[DaemonId],
        archive_hook: Option<&ArchiveHook>,
    ) -> Result<u64> {
        let daemon_ids = self.list_daemon_ids()?;
        let excluded: HashSet<String> = excluded_daemon_ids.iter().map(|d| d.qualified()).collect();
        let mut total = 0u64;
        for id_str in daemon_ids {
            if excluded.contains(&id_str) {
                continue;
            }
            let id = DaemonId::parse(&id_str).unwrap_or_else(|_| {
                DaemonId::try_new("global", &id_str).unwrap_or_else(|_| DaemonId::pitchfork())
            });
            if let Some(dur) = policy.age {
                total += self.rotate_by_age(&id, dur, archive_hook)?;
            }
            if let Some(n) = policy.count {
                total += self.rotate_by_count(&id, n, archive_hook)?;
            }
        }
        Ok(total)
    }

    fn apply_retention_for_daemon(
        &self,
        daemon_id: &DaemonId,
        policy: &super::RetentionPolicy,
        archive_hook: Option<&ArchiveHook>,
    ) -> Result<u64> {
        let mut total = 0u64;
        if let Some(dur) = policy.age {
            total += self.rotate_by_age(daemon_id, dur, archive_hook)?;
        }
        if let Some(n) = policy.count {
            total += self.rotate_by_count(daemon_id, n, archive_hook)?;
        }
        Ok(total)
    }

    fn last_clear_generation(&self, daemon_id: &DaemonId) -> Result<Option<u64>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT generation FROM log_clear_generations WHERE daemon_id = ?1")?;
        let generation: Option<i64> = stmt
            .query_row(params![daemon_id.qualified()], |row| row.get(0))
            .optional()?;
        generation
            .map(|generation| {
                u64::try_from(generation)
                    .map_err(|_| jdx_err::err!("log clear generation cannot be negative"))
            })
            .transpose()
    }

    fn query_with_generation(
        &self,
        opts: &LogQuery,
        daemon_id: &DaemonId,
        seen: Option<u64>,
    ) -> Result<(Vec<LogEntry>, Option<u64>)> {
        let conn = self.conn.lock().unwrap();
        // Wrap both reads in a single transaction so a concurrent clear
        // cannot interleave between them. In WAL mode, BEGIN acquires a
        // consistent snapshot that both statements share.
        //
        // Intentionally call build_query_sql + execute_built_query directly
        // instead of self.query(): the latter may delegate to query_parallel
        // which opens separate connections outside this transaction, breaking
        // the snapshot guarantee.
        conn.execute_batch("BEGIN")?;
        let result = (|| {
            let generation: Option<i64> = conn
                .query_row(
                    "SELECT generation FROM log_clear_generations WHERE daemon_id = ?1",
                    params![daemon_id.qualified()],
                    |row| row.get(0),
                )
                .optional()?;
            let generation = generation
                .map(|g| {
                    u64::try_from(g)
                        .map_err(|_| jdx_err::err!("log clear generation cannot be negative"))
                })
                .transpose()?;
            if seen.is_some_and(|seen| seen != generation.unwrap_or(0)) {
                return Ok((Vec::new(), generation));
            }
            let (sql, query_params) = Self::build_query_sql(opts, None);
            let entries = Self::execute_built_query(&conn, &sql, &query_params)?;
            Ok((entries, generation))
        })();
        // Always rollback (read transaction just needs to end).
        let _ = conn.execute_batch("ROLLBACK");
        result
    }
}

/// Global singleton log store.
use once_cell::sync::Lazy;
use std::sync::Arc;

pub static LOG_STORE: Lazy<Arc<SqliteLogStore>> = Lazy::new(|| {
    let path = crate::env::PITCHFORK_LOGS_DIR.join("logs.db");
    let mut is_fallback = false;
    let store = Arc::new(SqliteLogStore::open(&path).unwrap_or_else(|e| {
        error!(
            "failed to open log store at {}: {e}. Falling back to in-memory store; logs will not persist across restarts.",
            path.display()
        );
        is_fallback = true;
        SqliteLogStore::open(":memory:").expect("in-memory SQLite should always open")
    }));

    // Auto-migrate any legacy text log files into SQLite on first access.
    // This runs once per process startup and is idempotent.
    // Skip migration when using the in-memory fallback to prevent data loss.
    if !is_fallback {
        if let Err(e) = auto_migrate_legacy_logs(&store) {
            warn!("legacy log auto-migration failed: {e}");
        }
    } else {
        warn!(
            "skipping legacy log auto-migration because log store is in-memory (no durable destination)"
        );
    }

    store
});

/// Auto-migrate legacy text log files into the SQLite log store.
///
/// Scans the logs directory for directories matching the new-format layout
/// (`namespace--name/namespace--name.log`), attempts to parse the directory
/// name as a valid safe-path daemon ID, and imports the content into SQLite.
/// This is idempotent: re-running it on already-migrated data is a no-op
/// because the legacy text files are deleted after successful import.
fn auto_migrate_legacy_logs(store: &SqliteLogStore) -> Result<()> {
    let logs_dir = &*crate::env::PITCHFORK_LOGS_DIR;
    if !logs_dir.exists() {
        return Ok(());
    }

    let Ok(entries) = std::fs::read_dir(logs_dir) else {
        return Ok(());
    };

    let mut total_migrated = 0u64;
    let mut migrated_ids = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // Skip the supervisor's own log directory.
        let file_name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().to_string());
        if file_name == "pitchfork" {
            continue;
        }

        // Only consider directories that look like new-format safe-paths
        if !file_name.contains("--") {
            continue;
        }
        let log_file = path.join(format!("{file_name}.log"));
        if !log_file.exists() {
            continue;
        }

        let daemon_id = match DaemonId::from_safe_path(&file_name) {
            Ok(id) => id,
            Err(_) => continue,
        };

        // Skip the supervisor's own daemon; its log directory may be present
        // under logs/ but should never be imported into the user-facing log store.
        if daemon_id == DaemonId::pitchfork() {
            continue;
        }

        match store.migrate_daemon_text_logs(&daemon_id) {
            Ok(0) => {}
            Ok(n) => {
                total_migrated += n;
                migrated_ids.push(daemon_id.qualified());
            }
            Err(e) => {
                warn!(
                    "failed to migrate text logs for {}: {e}",
                    daemon_id.qualified()
                );
            }
        }
    }

    if total_migrated > 0 {
        warn!(
            "auto-migrated {total_migrated} legacy log entries from {count} daemon(s): {ids}",
            count = migrated_ids.len(),
            ids = migrated_ids.join(", ")
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::text_to_json_literal;
    use super::*;
    use crate::log_store::LogStore;

    #[test]
    fn test_json_literal_booleans() {
        assert_eq!(text_to_json_literal("true"), "true");
        assert_eq!(text_to_json_literal("TRUE"), "true");
        assert_eq!(text_to_json_literal("false"), "false");
        assert_eq!(text_to_json_literal("False"), "false");
    }

    #[test]
    fn test_json_literal_null() {
        assert_eq!(text_to_json_literal("null"), "null");
        assert_eq!(text_to_json_literal("NULL"), "null");
    }

    #[test]
    fn test_json_literal_valid_numbers() {
        assert_eq!(text_to_json_literal("42"), "42");
        assert_eq!(text_to_json_literal("-1"), "-1");
        assert_eq!(text_to_json_literal("0"), "0");
        assert_eq!(text_to_json_literal("3.14"), "3.14");
        assert_eq!(text_to_json_literal("1e10"), "1e10");
        assert_eq!(text_to_json_literal("1.5e-3"), "1.5e-3");
    }

    #[test]
    fn test_json_literal_rejects_invalid_json_numbers() {
        // f64::parse accepts these but they are not valid JSON numbers,
        // so they must be treated as strings (quoted) instead.
        assert_eq!(text_to_json_literal("+42"), r#""+42""#);
        assert_eq!(text_to_json_literal("1."), r#""1.""#);
        assert_eq!(text_to_json_literal(".5"), r#"".5""#);
        assert_eq!(text_to_json_literal("inf"), r#""inf""#);
        assert_eq!(text_to_json_literal("nan"), r#""nan""#);
        assert_eq!(text_to_json_literal("infinity"), r#""infinity""#);
    }

    #[test]
    fn test_json_literal_strings() {
        assert_eq!(text_to_json_literal("hello"), r#""hello""#);
        assert_eq!(text_to_json_literal("req_1"), r#""req_1""#);
        // String with special chars gets JSON-escaped
        assert_eq!(text_to_json_literal(r#"a"b"#), r#""a\"b""#);
    }

    /// A writer that finds the lock held must wait for it, not give up. WAL
    /// serializes writers, so without `busy_timeout` the second writer takes
    /// SQLITE_BUSY immediately and silently discards its batch.
    #[test]
    fn write_waits_for_a_contended_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        let store = SqliteLogStore::open(&path).unwrap();

        // Hold the write lock from a second connection, then release it after a
        // delay that a non-waiting writer could never survive.
        let blocker = Connection::open(&path).unwrap();
        blocker.busy_timeout(BUSY_TIMEOUT).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            blocker.execute_batch("COMMIT").unwrap();
        });

        let id = DaemonId::try_new("test", "blocked").unwrap();
        let entries = vec![crate::log_parse::parse("held-lock-line", "text")];
        store
            .append_structured_batch(&id, &entries)
            .expect("a contended write must wait for the lock, not fail");

        releaser.join().unwrap();
        let found = store
            .query(&LogQuery {
                daemon_ids: vec![id.qualified()],
                ..Default::default()
            })
            .unwrap()
            .len();
        assert_eq!(found, 1, "the batch written under contention was lost");
    }

    /// Two processes writing the same store is the normal case, not an edge
    /// case: daemon output and retention pruning already collide, and a
    /// per-daemon writer multiplies the opportunities. WAL serializes writers,
    /// so without `busy_timeout` the loser of that race takes SQLITE_BUSY
    /// immediately and silently discards its batch.
    #[test]
    fn concurrent_writers_do_not_lose_batches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");

        const WRITERS: usize = 4;
        const BATCHES: usize = 15;
        const PER_BATCH: usize = 10;

        // Release every worker into open() at the same moment. Without this
        // the scheduler is free to run them one after another, so the first
        // would enable WAL and the rest would never contend for the
        // journal-mode switch — leaving the race this guards unexercised.
        let barrier = std::sync::Barrier::new(WRITERS);

        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let path = path.clone();
                let barrier = &barrier;
                scope.spawn(move || {
                    // A separate connection per writer, as separate processes
                    // would have.
                    barrier.wait();
                    let store = SqliteLogStore::open(&path).unwrap();
                    let id = DaemonId::try_new("test", format!("w{writer}")).unwrap();
                    for batch in 0..BATCHES {
                        let entries: Vec<ParsedLog> = (0..PER_BATCH)
                            .map(|i| {
                                crate::log_parse::parse(&format!("w{writer}-{batch}-{i}"), "text")
                            })
                            .collect();
                        store
                            .append_structured_batch(&id, &entries)
                            .expect("concurrent batch write must not fail");
                    }
                });
            }
        });

        let store = SqliteLogStore::open(&path).unwrap();
        for writer in 0..WRITERS {
            let id = DaemonId::try_new("test", format!("w{writer}")).unwrap();
            let found = store
                .query(&LogQuery {
                    daemon_ids: vec![id.qualified()],
                    ..Default::default()
                })
                .unwrap()
                .len();
            assert_eq!(
                found,
                BATCHES * PER_BATCH,
                "writer {writer} lost entries: got {found}"
            );
        }
    }

    /// Regression for the "burst of log lines comes back out of order" bug:
    /// rows within one batch must share a single timestamp instead of being
    /// staggered by index. Staggered timestamps (`base_ts + idx`) overlap with
    /// the timestamps of the next batch flushed moments later, interleaving the
    /// two batches under `ORDER BY timestamp, id`.
    #[test]
    fn batch_rows_share_single_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        let store = SqliteLogStore::open(&path).unwrap();
        let id = DaemonId::try_new("test", "burst").unwrap();

        let entries: Vec<ParsedLog> = (0..50)
            .map(|i| crate::log_parse::parse(&format!("line-{i}"), "text"))
            .collect();
        store.append_structured_batch(&id, &entries).unwrap();

        let conn = store.conn.lock().unwrap();
        let timestamps: Vec<i64> = {
            let mut stmt = conn
                .prepare("SELECT timestamp FROM log_entries ORDER BY id")
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, i64>(0)).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        assert_eq!(timestamps.len(), 50);
        let distinct: std::collections::HashSet<i64> = timestamps.into_iter().collect();
        assert_eq!(
            distinct.len(),
            1,
            "all rows in a batch must share one timestamp so (timestamp, id) ordering matches insertion order"
        );
    }

    /// End-to-end regression for the reported repro (`run = "exec seq 500"`):
    /// several batches flushed back-to-back must still read back in insertion
    /// order. With staggered per-row timestamps the later batch's fabricated
    /// span overlaps the earlier one and interleaves the output.
    #[test]
    fn burst_batches_preserve_insertion_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        let store = SqliteLogStore::open(&path).unwrap();
        let id = DaemonId::try_new("test", "burst").unwrap();

        // 3 batches of 300 rows, appended as fast as possible — the staggered
        // spans (300ms each) are far wider than the inter-batch gap, so the
        // old code always overlapped and interleaved these.
        const BATCHES: usize = 3;
        const PER_BATCH: usize = 300;
        for batch in 0..BATCHES {
            let entries: Vec<ParsedLog> = (0..PER_BATCH)
                .map(|i| crate::log_parse::parse(&format!("{}", batch * PER_BATCH + i), "text"))
                .collect();
            store.append_structured_batch(&id, &entries).unwrap();
        }

        let entries = store
            .query(&LogQuery {
                daemon_ids: vec![id.qualified()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries.len(), BATCHES * PER_BATCH);
        for (n, entry) in entries.iter().enumerate() {
            assert_eq!(
                entry.message,
                n.to_string(),
                "log line {n} read back out of order (got '{}')",
                entry.message
            );
        }
    }

    fn fill_and_prune(store: &SqliteLogStore, id: &DaemonId) {
        let line = "x".repeat(512);
        let batch: Vec<String> = (0..2000).map(|_| line.clone()).collect();
        for _ in 0..10 {
            store.append_batch(id, &batch).unwrap();
        }
        store
            .rotate_by_count(id, 10, None)
            .expect("rotation must succeed");
    }

    #[test]
    fn reclaim_space_shrinks_new_store_after_pruning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        let store = SqliteLogStore::open(&path).unwrap();
        let id = DaemonId::try_new("test", "noisy").unwrap();
        fill_and_prune(&store, &id);
        let before = std::fs::metadata(&path).unwrap().len();
        let reclaimed = store.reclaim_space(true).unwrap();
        assert!(reclaimed > 0);
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        let after = std::fs::metadata(&path).unwrap().len();
        assert!(after < before / 2, "before={before} after={after}");
    }

    #[test]
    fn reclaim_space_converts_legacy_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        // Simulate a store created before auto_vacuum was set.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("PRAGMA auto_vacuum = NONE; PRAGMA journal_mode = WAL;")
                .unwrap();
            conn.execute_batch("CREATE TABLE t (a INTEGER);").unwrap();
        }
        let store = SqliteLogStore::open(&path).unwrap();
        let mode: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, 0);
        let id = DaemonId::try_new("test", "noisy").unwrap();
        fill_and_prune(&store, &id);
        assert!(store.reclaim_space(true).unwrap() > 0);
        let mode: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, 2);
        assert_eq!(store.reclaim_space(true).unwrap(), 0);
    }

    /// A store with small batches that holds `rows` lines of `id`, starting
    /// with an empty WAL.
    fn store_with_small_batches(
        path: &std::path::Path,
        id: &DaemonId,
        rows: usize,
    ) -> SqliteLogStore {
        let mut store = SqliteLogStore::open(path).unwrap();
        store.prune_limits = PruneLimits {
            rows: 1000,
            pages: 100,
            wal_bytes: 1024 * 1024,
            busy: Duration::ZERO,
            pause: Duration::from_millis(1),
            reader_patience: Duration::ZERO,
        };
        let line = format!("old {}", "x".repeat(512));
        for _ in 0..rows / 1000 {
            store.append_batch(id, &vec![line.clone(); 1000]).unwrap();
        }
        checkpoint_truncate(&store.conn.lock().unwrap()).unwrap();
        assert_eq!(store.wal_len(), 0);
        store
    }

    fn count_rows(store: &SqliteLogStore, id: &DaemonId) -> usize {
        store.tail(id, None).unwrap().len()
    }

    /// A single `DELETE` leaves a WAL of about the size of the store behind.
    /// SQLite reuses the file without shrinking it, so its length afterwards
    /// is the largest it has been since it was last emptied for being too big.
    #[test]
    fn deletes_keep_the_wal_small() {
        const MAX_WAL: u64 = 8 * 1024 * 1024;
        let id = DaemonId::try_new("test", "noisy").unwrap();
        let check = |name: &str, kept: usize, delete: &dyn Fn(&SqliteLogStore)| {
            let dir = tempfile::tempdir().unwrap();
            let store = store_with_small_batches(&dir.path().join("logs.db"), &id, 30_000);
            assert!(store.file_len() > 2 * MAX_WAL);
            delete(&store);
            let wal = store.wal_len();
            assert!(wal < MAX_WAL, "{name}: the WAL grew to {wal} bytes");
            assert_eq!(count_rows(&store, &id), kept, "{name}");
        };
        check("clear", 0, &|s| s.clear(std::slice::from_ref(&id)).unwrap());
        check("age", 0, &|s| {
            // Negative, so that the cutoff is later than every entry.
            let age = chrono::Duration::hours(-1);
            assert_eq!(s.rotate_by_age(&id, age, None).unwrap(), 30_000);
        });
        check("count", 10, &|s| {
            assert_eq!(s.rotate_by_count(&id, 10, None).unwrap(), 29_990);
        });
    }

    #[test]
    fn rotate_by_count_keeps_the_newest_entries() {
        let dir = tempfile::tempdir().unwrap();
        let id = DaemonId::try_new("test", "noisy").unwrap();
        let other = DaemonId::try_new("test", "other").unwrap();
        let store = store_with_small_batches(&dir.path().join("logs.db"), &id, 3000);
        store
            .append_batch(&other, &vec!["other".into(); 10])
            .unwrap();
        let ids: Vec<i64> = store
            .tail(&id, None)
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect();

        assert_eq!(store.rotate_by_count(&id, u64::MAX, None).unwrap(), 0);
        assert_eq!(store.rotate_by_count(&id, 3000, None).unwrap(), 0);
        // All entries of a batch have the same timestamp, so the line between
        // kept and deleted runs through the middle of one.
        assert_eq!(store.rotate_by_count(&id, 500, None).unwrap(), 2500);
        let kept: Vec<i64> = store
            .tail(&id, None)
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(kept, ids[2500..]);
        assert_eq!(store.rotate_by_count(&id, 0, None).unwrap(), 500);
        assert_eq!(count_rows(&store, &other), 10);
    }

    /// A reader keeps the WAL from being emptied, so deleting has to stop
    /// instead of growing it, and the next call has to finish the work.
    #[test]
    fn delete_stops_for_a_reader_and_continues_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        let id = DaemonId::try_new("test", "noisy").unwrap();
        let store = store_with_small_batches(&path, &id, 20_000);

        let reader = Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let seen = |c: &Connection| -> i64 {
            c.query_row("SELECT COUNT(*) FROM log_entries", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(seen(&reader), 20_000);

        assert!(store.clear(std::slice::from_ref(&id)).is_err());
        let left = count_rows(&store, &id);
        assert!(left > 0 && left < 20_000, "{left} rows left");
        assert!(store.wal_len() < 8 * 1024 * 1024);
        // Viewers have to notice that part of the log is gone.
        let generation = store.last_clear_generation(&id).unwrap();
        assert!(generation.is_some());
        // Nothing is left to delete here, so the reader is no reason to fail.
        let other = DaemonId::try_new("test", "other").unwrap();
        store.clear(&[other]).unwrap();

        reader.execute_batch("COMMIT").unwrap();
        store.clear(std::slice::from_ref(&id)).unwrap();
        assert_eq!(count_rows(&store, &id), 0);
        assert!(store.last_clear_generation(&id).unwrap() > generation);
    }

    #[test]
    fn query_with_an_old_generation_returns_no_entries() {
        let store = SqliteLogStore::open(":memory:").unwrap();
        let id = DaemonId::try_new("test", "noisy").unwrap();
        let query = |seen| {
            let (entries, generation) = store
                .query_with_generation(&LogQuery::default(), &id, seen)
                .unwrap();
            (entries.len(), generation)
        };
        store.append(&id, "line").unwrap();
        assert_eq!(query(Some(0)), (1, None));
        store.clear(std::slice::from_ref(&id)).unwrap();
        store.append(&id, "line").unwrap();
        assert_eq!(query(Some(0)), (0, Some(1)));
        assert_eq!(query(Some(1)), (1, Some(1)));
        assert_eq!(query(None), (1, Some(1)));
    }

    #[test]
    fn clear_finishes_while_the_daemon_keeps_writing() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs.db");
        let id = DaemonId::try_new("test", "noisy").unwrap();
        let mut store = store_with_small_batches(&path, &id, 20_000);
        store.prune_limits.reader_patience = Duration::from_secs(30);

        store.prune_limits.pause = Duration::from_millis(10);

        // `clear` waits for this reader before it can finish, so it is still
        // running when the first line after the cutoff is written.
        let reader = Connection::open(&path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT COUNT(*) FROM log_entries;")
            .unwrap();

        let cleared = AtomicBool::new(false);
        let kept = std::thread::scope(|scope| {
            let writer = scope.spawn({
                let (path, cleared, id) = (&path, &cleared, &id);
                move || {
                    let sink = SqliteLogStore::open(path).unwrap();
                    let mut kept = 0;
                    while kept == 0 || !cleared.load(Ordering::SeqCst) {
                        // Once the first line is gone, `clear` has settled what it
                        // deletes, so it has to keep what is written from then on.
                        let started = !sink
                            .conn
                            .lock()
                            .unwrap()
                            .prepare("SELECT 1 FROM log_entries WHERE id = 1")
                            .unwrap()
                            .exists([])
                            .unwrap();
                        let line = if started { "after" } else { "before" };
                        sink.append_batch(id, &vec![line.into(); 20]).unwrap();
                        if started {
                            if kept == 0 {
                                assert!(!cleared.load(Ordering::SeqCst));
                                reader.execute_batch("COMMIT").unwrap();
                            }
                            kept += 20;
                        }
                    }
                    kept
                }
            });
            let result = store.clear(std::slice::from_ref(&id));
            cleared.store(true, Ordering::SeqCst);
            result.unwrap();
            writer.join().unwrap()
        });

        let left = store.tail(&id, None).unwrap();
        let count = |line: &str| left.iter().filter(|e| e.message == line).count();
        assert_eq!(count("after"), kept);
        // Lines from just before the cutoff can be on either side of it.
        assert_eq!(count("after") + count("before"), left.len());
    }

    #[test]
    fn reclaim_space_frees_everything_in_batches() {
        let dir = tempfile::tempdir().unwrap();
        let id = DaemonId::try_new("test", "noisy").unwrap();
        let store = store_with_small_batches(&dir.path().join("logs.db"), &id, 20_000);
        store.clear(std::slice::from_ref(&id)).unwrap();
        assert!(store.reclaim_space(true).unwrap() > 0);
        let free: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))
            .unwrap();
        assert_eq!(free, 0);
        assert!(store.file_len() < 1024 * 1024);
    }
}
