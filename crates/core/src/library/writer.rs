//! The thread that writes the library: every write goes through it, one job at a time
//!
//! A job decides inside its own transaction, on the rows as they are then, so that a scan, the
//! analysis and the app's own changes can't undo each other's writes. A demo's header and sidecar
//! are read when its job runs, with the stamps taken before reading, so a row always pairs what it
//! holds with the stamp it was read at: one that another instance overwrites with something read
//! earlier has an older stamp than its file, and the next scan reads it again.

use std::{
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tokio::sync::watch;

use super::db::{self, ANALYZED, FAILED};
use crate::{
    demo::{
        DemoEvent, FileStamp, Fingerprint,
        analyzer::{GameSummary, tick_seconds},
        is_stv_header, read_demo_start, read_events_and_tags,
    },
    search::fold,
};

/// What a writer is asked to do
pub(super) enum Job {
    /// Reads these demos of the folder again from their files, and writes what they hold. Without
    /// a folder, only the demos the library has are read, into the folders it has them in.
    Refresh {
        folder: Option<String>,
        paths: Vec<String>,
    },
    /// Removes these demos, each only if its file is gone by the time the job runs
    Gone(Vec<String>),
    /// The summary of a demo's parse, from the file that `stamp` describes
    Parsed {
        path: String,
        stamp: FileStamp,
        summary: Arc<GameSummary>,
        version: String,
    },
    /// A demo couldn't be parsed
    Failed {
        path: String,
        stamp: FileStamp,
        version: String,
    },
    /// The app renamed a demo, which keeps its players
    Renamed { from: String, to: String },
    /// The app deleted a demo
    Deleted(String),
    /// The user removed a folder from the library
    RemoveFolder(String),
    /// Nothing: its reply says every job sent before it is done
    Sync,
}

struct Envelope {
    job: Job,
    /// Told once the job is done, if anyone waits for it
    done: Option<mpsc::SyncSender<()>>,
}

/// How often the writer looks for another instance's writes while it has nothing to do
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The way to the writer's thread
pub(super) struct Writer {
    sender: mpsc::Sender<Envelope>,
}

impl Writer {
    /// Starts the thread, with `connection` to the database. `revision` goes up after each job
    /// that changed something, and when another instance wrote: `PRAGMA data_version` on the
    /// writer's own connection changes with every commit but its own, so it's read after each job
    /// and every [`POLL_INTERVAL`] without one.
    pub(super) fn start(
        connection: Connection,
        revision: watch::Sender<u64>,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<Envelope>();
        thread::Builder::new()
            .name("library-writer".into())
            .spawn(move || {
                let mut connection = connection;
                let data_version = |connection: &Connection| -> Option<i64> {
                    connection
                        .pragma_query_value(None, "data_version", |row| row.get(0))
                        .ok()
                };
                let mut seen = data_version(&connection);
                loop {
                    let envelope = match receiver.recv_timeout(POLL_INTERVAL) {
                        Ok(envelope) => Some(envelope),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        // Every `Writer` is dropped
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    };
                    let mut changed = false;
                    if let Some(Envelope { job, done }) = envelope {
                        match run(&mut connection, job) {
                            Ok(job_changed) => changed = job_changed,
                            Err(error) => log::error!("Could not write the library: {error}"),
                        }
                        if let Some(done) = done {
                            // Whoever waited may have stopped waiting
                            let _ = done.send(());
                        }
                    }
                    let now = data_version(&connection);
                    if now != seen {
                        seen = now;
                        changed = true;
                    }
                    if changed {
                        revision.send_modify(|revision| *revision += 1);
                    }
                }
            })?;
        Ok(Self { sender })
    }

    /// Sends a job without waiting for it
    pub(super) fn send(&self, job: Job) {
        // The thread only ends when every sender is gone
        let _ = self.sender.send(Envelope { job, done: None });
    }

    /// Sends a job, and returns what tells once it's done: a receiver whose `recv` returns once
    /// it is, or fails if the writer is gone
    pub(super) fn send_and_tell(&self, job: Job) -> mpsc::Receiver<()> {
        let (done, receiver) = mpsc::sync_channel(1);
        let _ = self.sender.send(Envelope {
            job,
            done: Some(done),
        });
        receiver
    }

    /// Waits until every job sent before is done. False if the writer is gone.
    pub(super) fn sync(&self) -> bool {
        self.send_and_tell(Job::Sync).recv().is_ok()
    }
}

/// Runs a job, returning whether it changed anything
fn run(connection: &mut Connection, job: Job) -> rusqlite::Result<bool> {
    match job {
        Job::Refresh { folder, paths } => refresh(connection, folder.as_deref(), &paths),
        Job::Gone(paths) => gone(connection, &paths),
        Job::Parsed {
            path,
            stamp,
            summary,
            version,
        } => parsed(connection, &path, stamp, &summary, &version),
        Job::Failed {
            path,
            stamp,
            version,
        } => {
            let (mtime, size) = db::stamp(stamp);
            let changed = connection.execute(
                "UPDATE demos SET analysis = ?1, analysis_version = ?2
                WHERE path = ?3 AND mtime_ns = ?4 AND size = ?5",
                params![FAILED, version, path, mtime, size],
            )?;
            Ok(changed > 0)
        }
        Job::Renamed { from, to } => renamed(connection, &from, &to),
        Job::Deleted(path) => {
            let changed = connection.execute("DELETE FROM demos WHERE path = ?1", [path])?;
            Ok(changed > 0)
        }
        Job::RemoveFolder(folder) => {
            let changed = connection.execute("DELETE FROM demos WHERE folder = ?1", [folder])?;
            Ok(changed > 0)
        }
        Job::Sync => Ok(false),
    }
}

/// A demo's header and sidecar as read from its files, with the stamps taken before
struct Read {
    stamp: FileStamp,
    sidecar: Option<FileStamp>,
    fingerprint: Fingerprint,
    name: String,
    server: String,
    /// The server's name, from the start of a POV demo, whose header has only its address
    hostname: Option<String>,
    client: String,
    map: String,
    playback_time: f64,
    num_ticks: u32,
    is_stv: bool,
    events: Vec<DemoEvent>,
    tags: Vec<String>,
}

/// What reading a demo found
enum Found {
    Demo(Box<Read>),
    /// A file whose header can't be read now, at this stamp. TF2 writes the header last, so a demo
    /// it's recording can't be read until it's done.
    Unreadable(FileStamp),
    /// Nothing that can be read: gone, a folder, or a file that can't be opened
    Nothing,
}

/// Reads the demo at `path`. Its stamp and its sidecar's are taken as the listing takes them, so
/// that the two compare: the demo's without following links, the sidecar's through them, as the
/// sidecar is read.
fn read(path: &str) -> Found {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Found::Nothing,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                log::warn!("Could not read {path}: {error}");
            }
            return Found::Nothing;
        }
    };
    let stamp = FileStamp::of(&metadata);
    let json_path = Path::new(path).with_extension("json");
    let sidecar = fs::metadata(&json_path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|metadata| FileStamp::of(&metadata));
    let (header, fingerprint, hostname) = match read_demo_start(path) {
        Ok(read) => read,
        Err(error) => {
            log::debug!("Could not read the header of {path}: {error}");
            return Found::Unreadable(stamp);
        }
    };
    let Some(name) = Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
    else {
        return Found::Nothing;
    };
    let (events, tags) = read_events_and_tags(&json_path);
    let is_stv = is_stv_header(&header);
    let playback_time = if header.duration.is_finite() {
        f64::from(header.duration)
    } else {
        0.0
    };
    Found::Demo(Box::new(Read {
        stamp,
        sidecar,
        fingerprint,
        name,
        server: header.server,
        hostname,
        client: header.nick,
        map: header.map,
        playback_time,
        num_ticks: header.ticks,
        is_stv,
        events,
        tags,
    }))
}

fn refresh(
    connection: &mut Connection,
    folder: Option<&str>,
    paths: &[String],
) -> rusqlite::Result<bool> {
    let folders: Vec<Option<String>> = if let Some(folder) = folder {
        vec![Some(folder.to_owned()); paths.len()]
    } else {
        let mut statement =
            connection.prepare_cached("SELECT folder FROM demos WHERE path = ?1")?;
        paths
            .iter()
            .map(|path| {
                statement
                    .query_row([path], |row| row.get::<_, String>(0))
                    .optional()
            })
            .collect::<rusqlite::Result<_>>()?
    };
    // Read before the transaction, so that it isn't held across the file I/O
    let mut demos: Vec<(&String, String, Box<Read>)> = Vec::new();
    let mut unreadable: Vec<(&String, FileStamp)> = Vec::new();
    for (path, folder) in paths.iter().zip(folders) {
        let Some(folder) = folder else {
            continue;
        };
        match read(path) {
            Found::Demo(demo) => demos.push((path, folder, demo)),
            Found::Unreadable(stamp) => unreadable.push((path, stamp)),
            Found::Nothing => {}
        }
    }
    if demos.is_empty() && unreadable.is_empty() {
        return Ok(false);
    }

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut changed = !demos.is_empty();
    {
        // A file that replaced a demo, as a recording that crashed under the same name, isn't that
        // demo any more. One the library doesn't have yet waits for its header.
        let mut remove = transaction.prepare_cached(
            "DELETE FROM demos WHERE path = ?1 AND (mtime_ns != ?2 OR size != ?3)",
        )?;
        for (path, stamp) in &unreadable {
            let (mtime, size) = db::stamp(*stamp);
            changed |= remove.execute(params![path, mtime, size])? > 0;
        }

        // A demo whose file changed has players of another file
        let mut clear_players = transaction.prepare_cached(
            "DELETE FROM players WHERE demo = ?1
            AND EXISTS (SELECT 1 FROM demos WHERE path = ?1 AND (mtime_ns != ?2 OR size != ?3))",
        )?;
        // The parse's columns are kept only while the demo's stamp stays the same, and the
        // hostname the parse found where the start had none. SET reads the row as it was before
        // the update, whatever the order of its assignments.
        let mut upsert = transaction.prepare_cached(
            "INSERT INTO demos (path, folder, mtime_ns, size, sidecar_mtime_ns, sidecar_size,
                fingerprint, name, server, client, map, playback_time, num_ticks, is_stv, events,
                tags, hostname)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
            ON CONFLICT (path) DO UPDATE SET
                folder = excluded.folder,
                sidecar_mtime_ns = excluded.sidecar_mtime_ns,
                sidecar_size = excluded.sidecar_size,
                fingerprint = excluded.fingerprint,
                name = excluded.name,
                server = excluded.server,
                client = excluded.client,
                map = excluded.map,
                playback_time = excluded.playback_time,
                num_ticks = excluded.num_ticks,
                is_stv = excluded.is_stv,
                events = excluded.events,
                tags = excluded.tags,
                analysis = CASE WHEN mtime_ns = excluded.mtime_ns AND size = excluded.size
                    THEN analysis END,
                analysis_version = CASE WHEN mtime_ns = excluded.mtime_ns AND size = excluded.size
                    THEN analysis_version END,
                hostname = COALESCE(excluded.hostname, CASE WHEN mtime_ns = excluded.mtime_ns
                    AND size = excluded.size THEN hostname END),
                mtime_ns = excluded.mtime_ns,
                size = excluded.size",
        )?;
        for (path, folder, demo) in &demos {
            let (mtime, size) = db::stamp(demo.stamp);
            let (sidecar_mtime, sidecar_size) = demo.sidecar.map(db::stamp).unzip();
            let events = serde_json::to_string(&demo.events).unwrap_or_else(|_| "[]".into());
            let tags = serde_json::to_string(&demo.tags).unwrap_or_else(|_| "[]".into());
            clear_players.execute(params![path, mtime, size])?;
            upsert.execute(params![
                path,
                folder,
                mtime,
                size,
                sidecar_mtime,
                sidecar_size,
                demo.fingerprint.as_bytes(),
                demo.name,
                demo.server,
                demo.client,
                demo.map,
                demo.playback_time,
                demo.num_ticks,
                demo.is_stv,
                events,
                tags,
                demo.hostname,
            ])?;
        }
    }
    transaction.commit()?;
    Ok(changed)
}

fn gone(connection: &mut Connection, paths: &[String]) -> rusqlite::Result<bool> {
    // A demo that appeared at the path since the listing, as by a rename, stays. So does one that
    // can't be looked at now. Anything but a file, as a folder or a link put in its place, is no
    // demo the listing would have.
    let gone: Vec<&String> = paths
        .iter()
        .filter(|path| match fs::symlink_metadata(path) {
            Ok(metadata) => !metadata.is_file(),
            Err(error) => error.kind() == ErrorKind::NotFound,
        })
        .collect();
    if gone.is_empty() {
        return Ok(false);
    }
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        let mut delete = transaction.prepare_cached("DELETE FROM demos WHERE path = ?1")?;
        for path in gone {
            delete.execute([path])?;
        }
    }
    transaction.commit()?;
    Ok(true)
}

fn parsed(
    connection: &mut Connection,
    path: &str,
    stamp: FileStamp,
    summary: &GameSummary,
    version: &str,
) -> rusqlite::Result<bool> {
    let (mtime, size) = db::stamp(stamp);
    // Of a SourceTV demo, the name of its relay, which isn't the server's (see `read_demo_start`)
    let hostname =
        Some(summary.server_name.as_str()).filter(|name| !summary.is_stv && !name.is_empty());
    let tick_seconds = tick_seconds(summary.interval_per_tick);
    // Prepared before the transaction, so that it's short
    let players: Vec<_> = summary
        .players
        .iter()
        .map(|player| {
            let steam_id: i64 = player.steam_id.parse().unwrap_or_default();
            let names: Vec<String> = player.names.iter().map(|name| fold(name)).collect();
            let mut class_seconds = Vec::with_capacity(9 * 8);
            for ticks in player.time_on_class {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a count of ticks, far below 2^52"
                )]
                let seconds = ticks as f64 * tick_seconds;
                class_seconds.extend_from_slice(&seconds.to_le_bytes());
            }
            let is_recorder = !summary.is_stv && player.user_id == summary.local_user_id;
            (
                steam_id,
                player.name.clone(),
                names.join("\n"),
                class_seconds,
                is_recorder,
            )
        })
        .collect();

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Only for the file the row was read from: a demo that changed since is analyzed again, and
    // one renamed or deleted has no row. A row this version analyzed already has these players,
    // since they go when the stamp changes, so a demo opened again rewrites nothing. The hostname
    // read from the demo's start is the same as the parse's, which only fills in a missing one.
    let updated = transaction.execute(
        "UPDATE demos SET analysis = ?1, analysis_version = ?2,
            hostname = COALESCE(hostname, ?3)
        WHERE path = ?4 AND mtime_ns = ?5 AND size = ?6
        AND (analysis IS NOT ?1 OR analysis_version IS NOT ?2)",
        params![ANALYZED, version, hostname, path, mtime, size],
    )?;
    if updated == 0 {
        return Ok(false);
    }
    transaction.execute("DELETE FROM players WHERE demo = ?1", [path])?;
    {
        let mut insert = transaction.prepare_cached(
            "INSERT INTO players (demo, steam_id, name, names, class_seconds, is_recorder)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (steam_id, name, names, class_seconds, is_recorder) in &players {
            insert.execute(params![
                path,
                steam_id,
                name,
                names,
                class_seconds,
                is_recorder
            ])?;
        }
    }
    transaction.commit()?;
    Ok(true)
}

fn renamed(connection: &mut Connection, from: &str, to: &str) -> rusqlite::Result<bool> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let has_from = transaction
        .query_row("SELECT 1 FROM demos WHERE path = ?1", [from], |_| Ok(()))
        .optional()?
        .is_some();
    // A scan between the rename and this may have read the demo at its new path already, and
    // removed the old one
    if !has_from || from == to {
        return Ok(false);
    }
    // A row at the new path is of a file the rename replaced, which it refuses to, or is stale
    transaction.execute("DELETE FROM demos WHERE path = ?1", [to])?;
    let name = Path::new(to)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    // The players follow, through the foreign key
    let changed = transaction.execute(
        "UPDATE demos SET path = ?1, name = ?2 WHERE path = ?3",
        params![to, name, from],
    )?;
    transaction.commit()?;
    Ok(changed > 0)
}
