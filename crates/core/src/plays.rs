//! Play history: the demos played from the app, in `plays.db`
//!
//! Unlike everything else the app keeps, this can't be made again from anywhere, so:
//! - It's a database of its own, which the code that deletes or makes databases again never opens:
//!   the library's is a cache, dropped whenever its schema changes.
//! - Demos are known by their [`Fingerprint`], so a demo keeps its plays when it's renamed or
//!   moved, and a recording that overwrites another's file doesn't get them.
//! - Rows are only ever added. Marking a demo as unplayed adds a row that clears the ones before it
//!   by `id`, so that a wall clock set back can't reorder them. Ids are never used again.
//! - The schema is only ever added to, with tables and columns that have defaults, and a newer
//!   version's file is used as it is, so builds of every version can share it. Readers skip kinds
//!   of row they don't know, and inserts name their columns. A migration first copies the file
//!   aside, and doesn't run if it can't.
//! - Commits go to the file itself (`journal_mode = DELETE`, `synchronous = EXTRA`, which also
//!   syncs the directory once the journal is gone), not to a write-ahead log that a copy of the
//!   file alone would miss: the app quits without closing its connections, so nothing would move
//!   the log into the file.
//! - The writer opens the file as the app starts, making it if there's none, and checks it. A file
//!   that can't be opened or fails its check is left as it is: each write fails and says why, and
//!   the file is tried again for the next. Reads aren't checked; they open the file each time, so
//!   that one replaced while the app runs, as by restoring its backup, is read anew.
//! - Each session copies the file to `plays.db.bak` as it first opens it. A backup that isn't an
//!   earlier state of the file, as when the file was lost and made again, is renamed aside first.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use tokio::sync::watch;

use crate::demo::{Error, Fingerprint, error::Result};

/// The version of [`SCHEMA`]. A later one only adds to it; see the module's docs.
const SCHEMA_VERSION: i32 = 1;

// `CREATE TABLE IF NOT EXISTS` leaves an older version's table as it is, so a version 2 that only
// changed `SCHEMA` would call a version 1 file version 2 without migrating it
const _: () = assert!(
    SCHEMA_VERSION == 1,
    "migrate the older versions in `prepare`, after copying the file aside"
);

/// The plays, one row each, in the order of `id`:
/// - `id` is `AUTOINCREMENT`, so that no id is used again, even once the row with the highest one
///   is deleted, as an undo of a mark might be.
/// - `demo` is the demo's [`Fingerprint`], 32 bytes.
/// - `at` is when, in seconds since the epoch, to show: the order is `id`'s.
/// - `how` is a [`Kind`]. Readers skip the ones they don't know.
/// - `path` is where the demo was then, to show and to debug, never to find it by.
const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS plays (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        demo BLOB NOT NULL,
        at INTEGER NOT NULL,
        how INTEGER NOT NULL,
        path TEXT NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS plays_demo ON plays (demo, id);
";

/// How long a connection waits for another instance's write
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the writer looks for another instance's writes while it has nothing to do
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// What a row says, as its `how`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// TF2 took the demo's `playdemo` over RCON
    Rcon,
    /// The demo's `playdemo` command was copied, to paste into TF2's console
    Copied,
    /// Marked as played by hand
    Marked,
    /// Marked as unplayed: the demo's rows before this one don't count
    Cleared,
}

impl Kind {
    const fn code(self) -> i64 {
        match self {
            Self::Rcon => 1,
            Self::Copied => 2,
            Self::Marked => 3,
            Self::Cleared => 4,
        }
    }

    const fn from_code(code: i64) -> Option<Self> {
        match code {
            1 => Some(Self::Rcon),
            2 => Some(Self::Copied),
            3 => Some(Self::Marked),
            4 => Some(Self::Cleared),
            _ => None,
        }
    }
}

/// How a demo was played from the app
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayMethod {
    /// TF2 took its `playdemo` over RCON
    Rcon,
    /// Its `playdemo` command was copied, to paste into TF2's console
    CopiedCommand,
}

/// What the play history knows of a demo, since it was last marked as unplayed
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayStats {
    /// The times it was played from the app
    pub count: u32,
    /// When it last was, in seconds since the epoch
    pub last: Option<i64>,
    /// Whether it was marked as played by hand
    pub marked: bool,
}

impl PlayStats {
    /// Whether it counts as played: played from the app, or marked so
    #[must_use]
    pub fn is_played(&self) -> bool {
        self.count > 0 || self.marked
    }
}

/// The play history in a database file, with the thread that writes it
pub(crate) struct Plays {
    path: PathBuf,
    /// `None` only once it's dropped
    writer: Option<mpsc::Sender<Envelope>>,
    thread: Option<thread::JoinHandle<()>>,
    revision: watch::Sender<u64>,
}

impl Plays {
    /// The play history in the database at `path`, and the thread that writes it, which opens
    /// the file at once, making it if there's none
    ///
    /// # Errors
    /// If the thread can't be spawned
    pub fn start(path: &Path) -> io::Result<Self> {
        let (writer, receiver) = mpsc::channel();
        let (revision, _) = watch::channel(0);
        let state = Writer {
            path: path.to_owned(),
            revision: revision.clone(),
            connection: None,
            failure: None,
            backed_up: false,
            seen: None,
        };
        let thread = thread::Builder::new()
            .name("plays-writer".into())
            .spawn(move || state.run(&receiver))?;
        Ok(Self {
            path: path.to_owned(),
            writer: Some(writer),
            thread: Some(thread),
            revision,
        })
    }

    /// Goes up whenever the play history changes, by this instance or another
    #[must_use]
    pub fn revision(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    /// Records that the demo `demo`, at `path`, was played by `method` at `at` (in seconds since
    /// the epoch). Returns once it's on disk.
    ///
    /// # Errors
    /// If the play history can't be opened or written
    pub fn record(&self, demo: Fingerprint, method: PlayMethod, path: &str, at: i64) -> Result<()> {
        let kind = match method {
            PlayMethod::Rcon => Kind::Rcon,
            PlayMethod::CopiedCommand => Kind::Copied,
        };
        self.send(Job::Record {
            demo,
            at,
            kind,
            path: path.to_owned(),
        })
    }

    /// Marks each demo of `demos`, with its path, as played or unplayed at `at`, all at once. A
    /// demo that already is gets no row. Returns once it's on disk.
    ///
    /// # Errors
    /// If the play history can't be opened or written
    pub fn mark(&self, demos: Vec<(Fingerprint, String)>, played: bool, at: i64) -> Result<()> {
        self.send(Job::Mark { demos, played, at })
    }

    /// Waits until every write asked for so far is done
    pub fn sync(&self) {
        let _ = self.send(Job::Sync);
    }

    /// What the play history knows of every demo it counts as played
    ///
    /// # Errors
    /// If the play history can't be read. Without its file, it's empty.
    pub fn stats(&self) -> Result<HashMap<Fingerprint, PlayStats>> {
        Ok(self
            .read(|connection| stats_where(connection, None))?
            .unwrap_or_default())
    }

    /// What the play history knows of the demo `demo`
    ///
    /// # Errors
    /// If the play history can't be read. Without its file, it's empty.
    pub fn stats_of(&self, demo: Fingerprint) -> Result<PlayStats> {
        let stats = self.read(|connection| stats_where(connection, Some(demo)))?;
        Ok(stats
            .and_then(|stats| stats.get(&demo).copied())
            .unwrap_or_default())
    }

    /// Sends `job` to the writer, and waits for how it went
    fn send(&self, job: Job) -> Result<()> {
        let writer_gone = || Error::PlaysUnavailable("its writer has stopped".into());
        let writer = self.writer.as_ref().ok_or_else(writer_gone)?;
        let (done, outcome) = mpsc::sync_channel(1);
        writer
            .send(Envelope { job, done })
            .map_err(|_| writer_gone())?;
        outcome.recv().map_err(|_| writer_gone())?
    }

    /// Runs `read` on a connection of its own, or returns `None` if there's no file
    fn read<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<Option<T>> {
        match fs::metadata(&self.path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
            Ok(_) => db(read_at(&self.path, read)),
        }
    }
}

impl Drop for Plays {
    /// Waits for the writes asked for so far, and for the writer to close the file
    fn drop(&mut self) {
        drop(self.writer.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("The play history's writer panicked");
        }
    }
}

/// Runs `read` on a new connection to the database at `path`, or returns `None` if the file has
/// no schema yet: an empty one, as the writer is making it, or as a crash may leave it
fn read_at<T>(
    path: &Path,
    read: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<Option<T>> {
    // Not read-only, so that it can roll back what a writer that crashed left
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    if user_version(&connection)? == 0 {
        return Ok(None);
    }
    read(&connection).map(Some)
}

/// The play history's errors from SQLite, told apart from the library's
fn db<T>(result: rusqlite::Result<T>) -> Result<T> {
    result.map_err(Error::PlaysDatabase)
}

/// What the writer is asked to do
enum Job {
    Record {
        demo: Fingerprint,
        at: i64,
        kind: Kind,
        path: String,
    },
    Mark {
        demos: Vec<(Fingerprint, String)>,
        played: bool,
        at: i64,
    },
    /// Nothing: its reply says every job sent before it is done
    Sync,
}

struct Envelope {
    job: Job,
    /// Told how the job went
    done: mpsc::SyncSender<Result<()>>,
}

/// The writer's thread, with what it keeps between jobs
struct Writer {
    path: PathBuf,
    /// Raised after a job that changed something, after each open, and when another instance
    /// wrote
    revision: watch::Sender<u64>,
    connection: Option<Connection>,
    /// Why the last open failed, so that a file that stays broken is logged once
    failure: Option<String>,
    /// Whether this session has backed the file up
    backed_up: bool,
    /// `PRAGMA data_version` as last read, which changes with every commit but the connection's
    /// own
    seen: Option<i64>,
}

impl Writer {
    fn run(mut self, receiver: &mpsc::Receiver<Envelope>) {
        // Another instance may have written since the first search read
        let mut changed = self.open();
        loop {
            if changed {
                self.revision.send_modify(|revision| *revision += 1);
            }
            let envelope = match receiver.recv_timeout(POLL_INTERVAL) {
                Ok(envelope) => Some(envelope),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                // Every sender is gone, and the jobs they sent are done
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };

            changed = self.connection.is_none() && self.open();
            if let Some(Envelope { job, done }) = envelope {
                let outcome = self.job(&job, &mut changed);
                // Whoever waited may have stopped waiting
                let _ = done.send(outcome);
            }
            changed |= self.another_wrote();
        }
    }

    /// Opens the file again, returning whether it could
    fn open(&mut self) -> bool {
        self.connection = None;
        match open(&self.path) {
            Ok(connection) => {
                if self.failure.take().is_some() {
                    log::info!("The play history at {} opened again", self.path.display());
                }
                if !self.backed_up {
                    self.backed_up = true;
                    if let Err(error) = back_up(&connection, &self.path) {
                        log::warn!("Could not back up the play history: {error}");
                    }
                }
                self.seen = data_version(&connection);
                self.connection = Some(connection);
                true
            }
            Err(error) => {
                let message = error.to_string();
                if self.failure.as_ref() != Some(&message) {
                    log::error!(
                        "Could not open the play history at {}: {message}",
                        self.path.display()
                    );
                }
                self.failure = Some(message);
                false
            }
        }
    }

    /// Runs `job`, and once more on the file opened again if it fails: the error may be of a file
    /// replaced or changed under the connection, as one restored from its backup is
    fn job(&mut self, job: &Job, changed: &mut bool) -> Result<()> {
        let mut outcome = self.attempt(job);
        if let Err(error) = &outcome {
            log::warn!("Could not write the play history, trying again: {error}");
            if self.open() {
                *changed = true;
                outcome = self.attempt(job);
            }
        }
        match outcome {
            Ok(job_changed) => {
                *changed |= job_changed;
                Ok(())
            }
            Err(error) => {
                log::error!("Could not write the play history: {error}");
                // Opened and checked again for the next job
                self.connection = None;
                Err(error)
            }
        }
    }

    fn attempt(&mut self, job: &Job) -> Result<bool> {
        let Some(connection) = self.connection.as_mut() else {
            return Err(Error::PlaysUnavailable(
                self.failure
                    .clone()
                    .unwrap_or_else(|| "it couldn't be opened".into()),
            ));
        };
        db(run(connection, job))
    }

    /// Whether another instance wrote since this looked
    fn another_wrote(&mut self) -> bool {
        let Some(connection) = &self.connection else {
            return false;
        };
        let now = data_version(connection);
        if now == self.seen {
            return false;
        }
        self.seen = now;
        true
    }
}

fn data_version(connection: &Connection) -> Option<i64> {
    connection
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .ok()
}

fn user_version(connection: &Connection) -> rusqlite::Result<i32> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

/// Opens the database at `path` for writing, making it if there's none, and checks it
fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut connection = db(Connection::open(path))?;
    db(connection.busy_timeout(BUSY_TIMEOUT))?;
    let mode: String =
        db(connection.pragma_update_and_check(None, "journal_mode", "DELETE", |row| row.get(0)))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(Error::PlaysUnavailable(format!(
            "its journal mode is {mode}, and can't be made delete"
        )));
    }
    db(connection.pragma_update(None, "synchronous", "EXTRA"))?;
    let check: String = db(connection.query_row("PRAGMA integrity_check", [], |row| row.get(0)))?;
    if check != "ok" {
        return Err(Error::PlaysDamaged(check));
    }
    db(prepare(&mut connection))?;
    Ok(connection)
}

/// Makes the schema in a database that has none. A version that adds to it migrates the versions
/// before it here, after copying the file aside, and not if that fails.
fn prepare(connection: &mut Connection) -> rusqlite::Result<()> {
    // A newer version's is used as it is
    if user_version(connection)? >= SCHEMA_VERSION {
        return Ok(());
    }
    // Another instance can be making it too, so the version is read again once this one has the
    // file to itself
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if user_version(&transaction)? < SCHEMA_VERSION {
        transaction.execute_batch(SCHEMA)?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    transaction.commit()
}

/// `path` with `suffix` after its file name
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The first path `name` makes from a counter that's free
///
/// # Errors
/// If whether a path is free can't be told, which would otherwise be asked forever
fn unused(name: impl Fn(u64) -> PathBuf) -> io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    loop {
        let path = name(COUNTER.fetch_add(1, Ordering::Relaxed));
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(error),
        }
    }
}

/// Copies the database to `plays.db.bak` beside it, through a temporary file renamed over it, so
/// that the backup is never half-written. A backup that isn't an earlier state of the file is
/// renamed aside first, since it may be all that's left of the plays: rows are only ever added,
/// so the file lost some, as a new one in place of a lost one has.
fn back_up(connection: &Connection, path: &Path) -> Result<()> {
    let backup = with_suffix(path, ".bak");
    match fs::symlink_metadata(&backup) {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => {
            // Closed before the rename, which Windows needs
            let earlier = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|backup| is_earlier_state(&backup, connection));
            if !matches!(earlier, Ok(true)) {
                let since = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let pid = std::process::id();
                let aside = unused(|n| with_suffix(path, &format!(".bak-{since}-{pid}-{n}")))?;
                fs::rename(&backup, &aside)?;
                let why = earlier.map_or_else(|error| error.to_string(), |_| "rows differ".into());
                log::warn!(
                    "Moved the play history's backup to {}, as the file isn't a later state of \
                    it ({why})",
                    aside.display()
                );
            }
        }
    }

    let pid = std::process::id();
    let temporary = unused(|n| with_suffix(path, &format!(".bak-{pid}-{n}.tmp")))?;
    let copied = copy_to(connection, &temporary, &backup);
    if copied.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    copied
}

/// Whether `backup` holds an earlier state of `file`'s database: rows are only ever added, so
/// its last row is in the file as it was, after as many rows as it has
fn is_earlier_state(backup: &Connection, file: &Connection) -> rusqlite::Result<bool> {
    let last = backup
        .query_row(
            "SELECT id, demo, at, how, path FROM plays ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    // An empty backup holds nothing to lose
    let Some((id, demo, at, how, path)) = last else {
        return Ok(true);
    };
    let backed_up: i64 = backup.query_row("SELECT count(*) FROM plays", [], |row| row.get(0))?;
    let (same, up_to): (i64, i64) = file.query_row(
        "SELECT count(*) FILTER (WHERE id = ?1 AND demo = ?2 AND at = ?3 AND how = ?4 AND path = ?5),
            count(*)
        FROM plays WHERE id <= ?1",
        params![id, demo, at, how, path],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(same == 1 && up_to == backed_up)
}

/// Copies the database to `temporary`, then renames that over `backup`
fn copy_to(connection: &Connection, temporary: &Path, backup: &Path) -> Result<()> {
    let name = temporary.to_str().ok_or(Error::BadFilename)?;
    db(connection.execute("VACUUM INTO ?1", [name]))?;
    // Opened for writing, which Windows needs to flush a file
    OpenOptions::new().write(true).open(temporary)?.sync_all()?;
    fs::rename(temporary, backup)?;
    Ok(())
}

/// Runs a job, returning whether it changed anything
fn run(connection: &mut Connection, job: &Job) -> rusqlite::Result<bool> {
    match job {
        Job::Record {
            demo,
            at,
            kind,
            path,
        } => {
            insert(connection, *demo, *at, *kind, path)?;
            Ok(true)
        }
        Job::Mark { demos, played, at } => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let kind = if *played { Kind::Marked } else { Kind::Cleared };
            let mut changed = false;
            for (demo, path) in demos {
                // Decided on the rows as they are now, which another instance may have added to
                let stats = stats_where(&transaction, Some(*demo))?;
                if stats.get(demo).is_some_and(PlayStats::is_played) != *played {
                    insert(&transaction, *demo, *at, kind, path)?;
                    changed = true;
                }
            }
            transaction.commit()?;
            Ok(changed)
        }
        Job::Sync => Ok(false),
    }
}

fn insert(
    connection: &Connection,
    demo: Fingerprint,
    at: i64,
    kind: Kind,
    path: &str,
) -> rusqlite::Result<()> {
    connection
        .prepare_cached("INSERT INTO plays (demo, at, how, path) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![demo.as_bytes().as_slice(), at, kind.code(), path])?;
    Ok(())
}

/// What the rows say of `demo`, or of every demo: only those that count as played are in it
fn stats_where(
    connection: &Connection,
    demo: Option<Fingerprint>,
) -> rusqlite::Result<HashMap<Fingerprint, PlayStats>> {
    let mut statement = connection.prepare_cached(if demo.is_some() {
        "SELECT demo, at, how FROM plays WHERE demo = ?1 ORDER BY id"
    } else {
        "SELECT demo, at, how FROM plays ORDER BY id"
    })?;
    let mut rows = match &demo {
        Some(demo) => statement.query([demo.as_bytes().as_slice()])?,
        None => statement.query([])?,
    };
    let mut stats: HashMap<Fingerprint, PlayStats> = HashMap::new();
    while let Some(row) = rows.next()? {
        let Some(demo) = row
            .get_ref(0)?
            .as_blob()
            .ok()
            .and_then(Fingerprint::from_bytes)
        else {
            continue;
        };
        let at: i64 = row.get(1)?;
        match Kind::from_code(row.get(2)?) {
            Some(Kind::Rcon | Kind::Copied) => {
                let demo = stats.entry(demo).or_default();
                demo.count = demo.count.saturating_add(1);
                demo.last = demo.last.max(Some(at));
            }
            Some(Kind::Marked) => stats.entry(demo).or_default().marked = true,
            Some(Kind::Cleared) => {
                stats.remove(&demo);
            }
            // Of a later version
            None => {}
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::{Error, PlayMethod, PlayStats, Plays, SCHEMA_VERSION, read_at, with_suffix};
    use crate::demo::Fingerprint;

    struct Fixture {
        dir: TempDir,
        plays: Plays,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let plays = Plays::start(&dir.path().join("plays.db")).unwrap();
            Self { dir, plays }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("plays.db")
        }
    }

    fn demo(n: u8) -> Fingerprint {
        Fingerprint::from_bytes(&[n; 32]).unwrap()
    }

    fn played(count: u32, last: i64) -> PlayStats {
        PlayStats {
            count,
            last: Some(last),
            marked: false,
        }
    }

    /// The demos of the rows of the database at `path`, by their first byte, in order
    fn rows_of(path: &Path) -> Vec<u8> {
        let connection = Connection::open(path).unwrap();
        let mut statement = connection
            .prepare("SELECT demo FROM plays ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .unwrap()
            .map(|demo| demo.unwrap().first().copied().unwrap())
            .collect()
    }

    /// The names of the files in `dir`
    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn test_no_file_is_no_plays() {
        let fixture = Fixture::new();
        assert!(fixture.plays.stats().unwrap().is_empty());
        assert_eq!(
            fixture.plays.stats_of(demo(1)).unwrap(),
            PlayStats::default()
        );
    }

    #[test]
    fn test_an_empty_file_is_no_plays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plays.db");
        fs::write(&path, "").unwrap();
        let read = read_at(&path, |connection| {
            connection.query_row("SELECT count(*) FROM plays", [], |row| row.get::<_, i64>(0))
        });
        assert_eq!(read.unwrap(), None);
    }

    #[test]
    fn test_plays_are_counted() {
        let fixture = Fixture::new();
        let plays = &fixture.plays;
        plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap();
        plays
            .record(demo(1), PlayMethod::CopiedCommand, "/b.dem", 200)
            .unwrap();
        plays
            .record(demo(2), PlayMethod::Rcon, "/c.dem", 150)
            .unwrap();

        assert_eq!(plays.stats_of(demo(1)).unwrap(), played(2, 200));
        let stats = plays.stats().unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[&demo(2)], played(1, 150));
    }

    #[test]
    fn test_a_clear_hides_the_plays_before_it_by_id() {
        let fixture = Fixture::new();
        let plays = &fixture.plays;
        for at in [100, 200] {
            plays
                .record(demo(1), PlayMethod::Rcon, "/a.dem", at)
                .unwrap();
        }
        plays
            .mark(vec![(demo(1), "/a.dem".into())], false, 300)
            .unwrap();
        assert_eq!(plays.stats_of(demo(1)).unwrap(), PlayStats::default());
        assert!(plays.stats().unwrap().is_empty());

        // After the clear, though the clock went back
        plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 50)
            .unwrap();
        assert_eq!(plays.stats_of(demo(1)).unwrap(), played(1, 50));
    }

    #[test]
    fn test_marks_add_rows_only_when_they_change_something() {
        let fixture = Fixture::new();
        let plays = &fixture.plays;
        plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap();
        // Played already, and the same demo twice
        plays
            .mark(
                vec![
                    (demo(1), "/a.dem".into()),
                    (demo(2), "/b.dem".into()),
                    (demo(2), "/copy of b.dem".into()),
                ],
                true,
                200,
            )
            .unwrap();
        // Unplayed already
        plays
            .mark(vec![(demo(3), "/c.dem".into())], false, 200)
            .unwrap();

        assert_eq!(plays.stats_of(demo(1)).unwrap(), played(1, 100));
        let marked = PlayStats {
            marked: true,
            ..PlayStats::default()
        };
        assert_eq!(plays.stats_of(demo(2)).unwrap(), marked);
        assert!(marked.is_played());
        assert_eq!(rows_of(&fixture.path()), [1, 2]);
    }

    #[test]
    fn test_a_newer_version_is_used_as_it_is() {
        let fixture = Fixture::new();
        fixture.plays.sync();
        let connection = Connection::open(fixture.path()).unwrap();
        connection
            .execute_batch(&format!(
                "ALTER TABLE plays ADD COLUMN note TEXT NOT NULL DEFAULT '';
                INSERT INTO plays (demo, at, how, path, note) VALUES (x'{}', 100, 9, '/a.dem', 'x');
                PRAGMA user_version = {};",
                "01".repeat(32),
                SCHEMA_VERSION + 1
            ))
            .unwrap();
        drop(connection);
        // A writer that opens the file again, as another session's would
        let plays = Plays::start(&fixture.path()).unwrap();

        plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 200)
            .unwrap();
        // The row of a kind it doesn't know counts for nothing
        assert_eq!(plays.stats_of(demo(1)).unwrap(), played(1, 200));
        let connection = Connection::open(fixture.path()).unwrap();
        let version: i32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION + 1);
    }

    #[test]
    fn test_a_damaged_file_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plays.db");
        let garbage = b"not a database, but someone's plays".repeat(200);
        fs::write(&path, &garbage).unwrap();

        let plays = Plays::start(&path).unwrap();
        let error = plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap_err();
        assert!(matches!(error, Error::PlaysUnavailable(_)), "{error}");
        let error = plays.stats().unwrap_err();
        assert!(error.to_string().contains("play history"), "{error}");
        drop(plays);

        assert_eq!(fs::read(&path).unwrap(), garbage);
    }

    #[test]
    fn test_a_failed_write_reaches_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        // A file where its folder should be
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        let plays = Plays::start(&file.join("plays.db")).unwrap();
        assert!(
            plays
                .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
                .is_err()
        );
    }

    /// A play is in the file once it's recorded, without the connection being closed, as the app
    /// quits without closing it
    #[test]
    fn test_a_recorded_play_is_in_the_file_alone() {
        let fixture = Fixture::new();
        fixture
            .plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap();

        let copy = fixture.dir.path().join("copy.db");
        fs::copy(fixture.path(), &copy).unwrap();
        assert_eq!(rows_of(&copy), [1]);
        for suffix in ["-wal", "-journal"] {
            assert!(!with_suffix(&fixture.path(), suffix).exists(), "{suffix}");
        }
    }

    /// A file that was in WAL mode, as a tool may leave it, goes back to DELETE, though a search
    /// read it first
    #[test]
    fn test_a_wal_file_is_turned_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plays.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .unwrap();
        drop(connection);

        let plays = Plays::start(&path).unwrap();
        plays.stats().unwrap();
        plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap();
        drop(plays);
        let connection = Connection::open(&path).unwrap();
        let mode: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
    }

    /// A file replaced under the running app, as by restoring its backup, is read and written
    /// anew. Windows doesn't let an open file be replaced.
    #[cfg(unix)]
    #[test]
    fn test_a_replaced_file_is_used_anew() {
        let fixture = Fixture::new();
        fixture
            .plays
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap();
        let other = fixture.dir.path().join("other.db");
        let other_plays = Plays::start(&other).unwrap();
        other_plays
            .record(demo(2), PlayMethod::Rcon, "/b.dem", 100)
            .unwrap();
        drop(other_plays);

        fs::rename(&other, fixture.path()).unwrap();
        assert_eq!(
            fixture.plays.stats_of(demo(1)).unwrap(),
            PlayStats::default()
        );
        assert_eq!(fixture.plays.stats_of(demo(2)).unwrap(), played(1, 100));
        fixture
            .plays
            .record(demo(3), PlayMethod::Rcon, "/c.dem", 100)
            .unwrap();
        assert_eq!(rows_of(&fixture.path()), [2, 3]);
    }

    #[test]
    fn test_each_session_backs_the_file_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plays.db");
        let backup = with_suffix(&path, ".bak");
        let session = |play: Option<u8>| {
            let plays = Plays::start(&path).unwrap();
            if let Some(n) = play {
                plays
                    .record(demo(n), PlayMethod::Rcon, "/a.dem", 100)
                    .unwrap();
            }
            plays.sync();
        };

        session(Some(1));
        // The next session backs up the first one's play
        session(None);
        assert_eq!(rows_of(&backup), [1]);

        // A new file in place of a lost one, with as many plays, doesn't replace the backup
        fs::remove_file(&path).unwrap();
        session(Some(2));
        session(None);
        assert_eq!(rows_of(&backup), [2]);
        let aside: Vec<String> = files_in(dir.path())
            .into_iter()
            .filter(|name| name.starts_with("plays.db.bak-"))
            .collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(rows_of(&dir.path().join(&aside[0])), [1]);
        assert!(
            !files_in(dir.path())
                .iter()
                .any(|name| Path::new(name).extension().is_some_and(|ext| ext == "tmp")),
            "{:?}",
            files_in(dir.path())
        );
    }

    #[test]
    fn test_another_instances_plays_raise_the_revision() {
        let fixture = Fixture::new();
        fixture.plays.sync();
        let revision = fixture.plays.revision();
        let before = *revision.borrow();

        let second = Plays::start(&fixture.path()).unwrap();
        second
            .record(demo(1), PlayMethod::Rcon, "/a.dem", 100)
            .unwrap();
        // The writer looks every 2 s
        let deadline = Instant::now() + Duration::from_secs(10);
        while *revision.borrow() == before && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }

        assert!(*revision.borrow() > before);
        assert_eq!(fixture.plays.stats_of(demo(1)).unwrap(), played(1, 100));
    }
}
