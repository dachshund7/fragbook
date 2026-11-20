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
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tokio::sync::watch;

use super::db::{self, ANALYSED, FAILED};
use crate::{
    demo::{
        DemoEvent, FileStamp,
        analyser::{GameSummary, tick_seconds},
        is_stv_header, read_demo_header, read_events_and_tags,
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

/// The way to the writer's thread
#[derive(Clone)]
pub(super) struct Writer {
    sender: mpsc::Sender<Envelope>,
}

impl Writer {
    /// Starts the thread, with its own connection to the database at `path`. `revision` goes up
    /// after each job that changed something.
    pub(super) fn start(
        connection: Connection,
        revision: watch::Sender<u64>,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<Envelope>();
        thread::Builder::new()
            .name("library-writer".into())
            .spawn(move || {
                let mut connection = connection;
                // Ends once every `Writer` is dropped
                for Envelope { job, done } in receiver {
                    match run(&mut connection, job) {
                        Ok(true) => {
                            revision.send_modify(|revision| *revision += 1);
                        }
                        Ok(false) => {}
                        Err(error) => log::error!("Could not write the library: {error}"),
                    }
                    if let Some(done) = done {
                        // Whoever waited may have stopped waiting
                        let _ = done.send(());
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
    name: String,
    server: String,
    client: String,
    map: String,
    playback_time: f64,
    num_ticks: u32,
    is_stv: bool,
    events: Vec<DemoEvent>,
    tags: Vec<String>,
}

/// Reads the demo at `path`, or `None` if it's gone or isn't a demo that can be read now. TF2
/// writes the header last, so a demo it's recording can't be read until it's done.
fn read(path: &str) -> Option<Read> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return None,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                log::warn!("Could not read {path}: {error}");
            }
            return None;
        }
    };
    let stamp = FileStamp::of(&metadata);
    let json_path = Path::new(path).with_extension("json");
    let sidecar = fs::metadata(&json_path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|metadata| FileStamp::of(&metadata));
    let header = read_demo_header(path)
        .inspect_err(|error| log::debug!("Could not read the header of {path}: {error}"))
        .ok()?;
    let name = Path::new(path).file_stem()?.to_str()?.to_owned();
    let (events, tags) = read_events_and_tags(&json_path);
    let is_stv = is_stv_header(&header);
    let playback_time = if header.duration.is_finite() {
        f64::from(header.duration)
    } else {
        0.0
    };
    Some(Read {
        stamp,
        sidecar,
        name,
        server: header.server,
        client: header.nick,
        map: header.map,
        playback_time,
        num_ticks: header.ticks,
        is_stv,
        events,
        tags,
    })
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
    let demos: Vec<(&String, String, Read)> = paths
        .iter()
        .zip(folders)
        .filter_map(|(path, folder)| Some((path, folder?, read(path)?)))
        .collect();
    if demos.is_empty() {
        return Ok(false);
    }

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        // A demo whose file changed has players of another file
        let mut clear_players = transaction.prepare_cached(
            "DELETE FROM players WHERE demo = ?1
            AND EXISTS (SELECT 1 FROM demos WHERE path = ?1 AND (mtime_ns != ?2 OR size != ?3))",
        )?;
        // The parse's columns are kept only while the demo's stamp stays the same. SET reads the
        // row as it was before the update, whatever the order of its assignments.
        let mut upsert = transaction.prepare_cached(
            "INSERT INTO demos (path, folder, mtime_ns, size, sidecar_mtime_ns, sidecar_size,
                name, server, client, map, playback_time, num_ticks, is_stv, events, tags)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
            ON CONFLICT (path) DO UPDATE SET
                folder = excluded.folder,
                sidecar_mtime_ns = excluded.sidecar_mtime_ns,
                sidecar_size = excluded.sidecar_size,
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
                hostname = CASE WHEN mtime_ns = excluded.mtime_ns AND size = excluded.size
                    THEN hostname END,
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
                demo.name,
                demo.server,
                demo.client,
                demo.map,
                demo.playback_time,
                demo.num_ticks,
                demo.is_stv,
                events,
                tags,
            ])?;
        }
    }
    transaction.commit()?;
    Ok(true)
}

fn gone(connection: &mut Connection, paths: &[String]) -> rusqlite::Result<bool> {
    // A demo that appeared at the path since the listing, as by a rename, stays
    let gone: Vec<&String> = paths
        .iter()
        .filter(|path| {
            fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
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
    let hostname = Some(summary.server_name.as_str()).filter(|name| !name.is_empty());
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
    // Only for the file the row was read from: a demo that changed since is analysed again, and
    // one renamed or deleted has no row
    let updated = transaction.execute(
        "UPDATE demos SET analysis = ?1, analysis_version = ?2, hostname = ?3
        WHERE path = ?4 AND mtime_ns = ?5 AND size = ?6",
        params![ANALYSED, version, hostname, path, mtime, size],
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
