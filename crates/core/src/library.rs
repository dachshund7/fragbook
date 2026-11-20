//! The native apps' library: every demo of the folders the user added, with what a search needs of
//! each, in a SQLite database that outlives the app
//!
//! - A scan lists the folders, and reads the demos whose stamps, or their sidecars', differ from
//!   the library's, through the writer ([`writer`]), which does every write.
//! - What a parse finds that a search needs, the players and the server's name, comes from the
//!   parsed-demo cache or a parse, through [`Library::set_parsed`], which background analysis and
//!   the details view call.
//! - A folder that can't be listed whole, is missing, or lists no demos while the library has some
//!   of it, is unavailable, as a drive or share that isn't mounted would be: its demos are kept,
//!   but not shown. Demos are removed only once their file is gone from a folder that's available,
//!   when the app deletes them, and when the user removes their folder.
//! - Searches read the database each time, so another instance's writes show without anything to
//!   keep in step. [`Library::revision`] goes up after this instance's writes, and when a poll of
//!   `PRAGMA data_version` sees another's.

mod db;
mod scan;
mod writer;

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::watch;

pub use scan::normalize_folder;
use writer::{Job, Writer};

use crate::{
    demo::{
        Demo, DemoEvent, DemoEventType, FileStamp, SortKey, analyser::GameSummary,
        compare_demos_by, error::Result,
    },
    search::{Candidate, Player, Query, Truth, fold},
};

/// How often the library looks for another instance's writes
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How many demos a scan has the writer read in one go
const BATCH: usize = 200;

/// A folder of the library, as the settings have it
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    pub label: String,
}

/// A demo a search found
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub demo: Arc<Demo>,
    /// The index of its folder in the folders searched
    pub folder: usize,
}

/// What a search found
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResult {
    /// In the order asked for
    pub hits: Vec<Hit>,
    /// The demos that the search may find once they're analysed, as it's about what only the
    /// analysis knows
    pub unanalysed: usize,
}

/// A player autocompletion offers, by the name they had most often and their SteamID
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPlayer {
    pub name: String,
    pub steam_id: u64,
}

/// What the demos of the library hold, for autocompletion
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownValues {
    pub names: Vec<String>,
    pub maps: Vec<String>,
    /// From the headers and the parses
    pub servers: Vec<String>,
    pub clients: Vec<String>,
    pub tags: Vec<String>,
    pub events: Vec<String>,
    /// The players seen in the most demos first
    pub players: Vec<KnownPlayer>,
}

pub struct Library {
    shared: Arc<Shared>,
}

struct Shared {
    path: PathBuf,
    writer: Writer,
    /// Connections for reading, opened as needed and kept for the next read
    readers: Mutex<Vec<Connection>>,
    revision: watch::Sender<u64>,
    /// The folders the last scan of each found unavailable
    unavailable: Mutex<HashSet<String>>,
}

impl Library {
    /// Opens the library at `path`, or, if it can't be opened, one in a temporary file for this
    /// session, and starts its writer and its poll for other instances' writes
    ///
    /// # Errors
    /// If neither database can be opened, or a thread can't be spawned
    pub fn open(path: &Path) -> Result<Self> {
        let (path, connection) = match open_at(path) {
            Ok(connection) => (path.to_owned(), connection),
            Err(error) => {
                log::error!(
                    "Could not open the library at {}, using a temporary one: {error}",
                    path.display()
                );
                let temporary = std::env::temp_dir()
                    .join(format!("fragbook-library-{}.db", std::process::id()));
                let connection = open_at(&temporary)?;
                (temporary, connection)
            }
        };
        let (revision, _) = watch::channel(0);
        let writer = Writer::start(connection, revision.clone())?;
        let shared = Arc::new(Shared {
            path,
            writer,
            readers: Mutex::new(Vec::new()),
            revision,
            unavailable: Mutex::new(HashSet::new()),
        });
        let poll = db::open(&shared.path)?;
        let weak = Arc::downgrade(&shared);
        thread::Builder::new()
            .name("library-poll".into())
            .spawn(move || poll_for_changes(&weak, &poll))?;
        Ok(Self { shared })
    }

    /// Goes up whenever the library changes, by this instance or another
    #[must_use]
    pub fn revision(&self) -> watch::Receiver<u64> {
        self.shared.revision.subscribe()
    }

    /// Lists the folders and brings the library up to date with them, returning once what changed
    /// is written
    ///
    /// # Errors
    /// If the library can't be read
    pub fn scan(&self, folders: &[String]) -> Result<()> {
        for folder in folders {
            self.scan_folder(folder)?;
        }
        if !self.shared.writer.sync() {
            return Err(crate::demo::Error::LibraryClosed);
        }
        Ok(())
    }

    fn scan_folder(&self, folder: &str) -> Result<()> {
        let rows = self.read(|connection| stamps_of(connection, folder))?;
        let listing = match scan::list(folder) {
            Ok(listing) if listing.demos.is_empty() && !rows.is_empty() => {
                log::info!("{folder} has no demos now, which the library has: unavailable");
                self.set_available(folder, false);
                return Ok(());
            }
            Ok(listing) => listing,
            Err(error) => {
                log::info!("Could not list {folder}, which is unavailable: {error}");
                self.set_available(folder, false);
                return Ok(());
            }
        };
        self.set_available(folder, true);

        let mut changed = Vec::new();
        for (path, stamp) in &listing.demos {
            let stamps = (
                db::stamp(*stamp),
                listing.sidecars.get(path).map(|stamp| db::stamp(*stamp)),
            );
            if rows.get(path) != Some(&stamps) {
                changed.push(path.clone());
            }
        }
        let gone: Vec<String> = rows
            .into_keys()
            .filter(|path| !listing.demos.contains_key(path))
            .collect();

        for paths in changed.chunks(BATCH) {
            self.shared.writer.send(Job::Refresh {
                folder: Some(folder.to_owned()),
                paths: paths.to_vec(),
            });
        }
        if !gone.is_empty() {
            self.shared.writer.send(Job::Gone(gone));
        }
        Ok(())
    }

    fn set_available(&self, folder: &str, available: bool) {
        let mut unavailable = self.unavailable();
        let changed = if available {
            unavailable.remove(folder)
        } else {
            unavailable.insert(folder.to_owned())
        };
        drop(unavailable);
        // Its demos show or hide
        if changed {
            self.shared.revision.send_modify(|revision| *revision += 1);
        }
    }

    fn unavailable(&self) -> MutexGuard<'_, HashSet<String>> {
        self.shared
            .unavailable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The demos of `folders` that `query` matches, sorted by `key`, at the time `now` (in seconds
    /// since the epoch) for relative dates
    ///
    /// # Errors
    /// If the library can't be read
    pub fn search(
        &self,
        query: &Query,
        folders: &[Folder],
        key: SortKey,
        reverse: bool,
        now: i64,
    ) -> Result<SearchResult> {
        let query = query.at(now);
        let unavailable = self.unavailable().clone();
        let folder_index: HashMap<&str, usize> = folders
            .iter()
            .enumerate()
            .filter(|(_, folder)| !unavailable.contains(&folder.path))
            .map(|(index, folder)| (folder.path.as_str(), index))
            .collect();
        let needs = query.needs();

        let (rows, mut players) = self.read(|connection| {
            let rows = demo_rows(connection)?;
            let players = if needs.players {
                player_rows(connection)?
            } else {
                HashMap::new()
            };
            Ok((rows, players))
        })?;

        let folded_folders: Vec<(String, String)> = folders
            .iter()
            .map(|folder| (fold(&folder.label), fold(&folder.path)))
            .collect();
        let mut result = SearchResult::default();
        for row in rows {
            let Some(&folder) = folder_index.get(row.folder.as_str()) else {
                continue;
            };
            let truth = if query.matches_all() {
                Truth::True
            } else {
                let players = players.remove(&row.demo.path).unwrap_or_default();
                let (label, path) = folded_folders
                    .get(folder)
                    .map_or(("", ""), |(label, path)| (label.as_str(), path.as_str()));
                row.matches(&query, &players, label, path)
            };
            match truth {
                Truth::True => result.hits.push(Hit {
                    demo: Arc::new(row.demo),
                    folder,
                }),
                Truth::Unknown if row.analysis.is_none() => result.unanalysed += 1,
                Truth::Unknown | Truth::False => {}
            }
        }
        result
            .hits
            .sort_unstable_by(|a, b| compare_demos_by(key, reverse, &a.demo, &b.demo));
        Ok(result)
    }

    /// What the demos of the library hold, for autocompletion
    ///
    /// # Errors
    /// If the library can't be read
    pub fn known_values(&self) -> Result<KnownValues> {
        self.read(known_values)
    }

    /// The demos of `folders` that need analysing: those never analysed, and those analysed by
    /// another version, newest first, with their mtimes. A demo whose parse failed with this
    /// version isn't tried again.
    ///
    /// # Errors
    /// If the library can't be read
    pub fn to_analyse(
        &self,
        folders: &[String],
        version: &str,
    ) -> Result<Vec<(PathBuf, SystemTime)>> {
        let folders: HashSet<&str> = folders.iter().map(String::as_str).collect();
        let mut demos = self.read(|connection| {
            let mut statement = connection.prepare_cached(
                "SELECT path, folder, mtime_ns FROM demos
                WHERE analysis IS NULL OR analysis_version IS NOT ?1",
            )?;
            let rows = statement.query_map([version], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        demos.retain(|(_, folder, _)| folders.contains(folder.as_str()));
        demos.sort_unstable_by_key(|&(_, _, mtime)| std::cmp::Reverse(mtime));
        Ok(demos
            .into_iter()
            .map(|(path, _, mtime)| (PathBuf::from(path), time_of(mtime)))
            .collect())
    }

    /// Whether the library has the analysis of the demo at `path` as it is at `stamp`, by
    /// `version`, or knows its parse failed
    pub(crate) fn is_analysed(&self, path: &Path, stamp: FileStamp, version: &str) -> bool {
        let Some(path) = path.to_str() else {
            return true;
        };
        let (mtime, size) = db::stamp(stamp);
        self.read(|connection| {
            connection
                .query_row(
                    "SELECT 1 FROM demos WHERE path = ?1 AND mtime_ns = ?2 AND size = ?3
                    AND analysis IS NOT NULL AND analysis_version IS ?4",
                    params![path, mtime, size, version],
                    |_| Ok(()),
                )
                .optional()
                .map(|found| found.is_some())
        })
        .unwrap_or_default()
    }

    /// Keeps what a search needs of the summary of the demo at `path`, parsed from the file that
    /// `stamp` describes, by the parsed-demo cache's `version`. It's kept only if the library has
    /// the demo with that stamp. Returns what tells once it's written: a receiver whose `recv`
    /// returns then.
    pub(crate) fn set_parsed(
        &self,
        path: &Path,
        stamp: FileStamp,
        summary: Arc<GameSummary>,
        version: String,
    ) -> mpsc::Receiver<()> {
        let path = path.to_string_lossy().into_owned();
        self.shared.writer.send_and_tell(Job::Parsed {
            path,
            stamp,
            summary,
            version,
        })
    }

    /// Records that the demo at `path`, as it is at `stamp`, couldn't be parsed by `version`
    pub(crate) fn set_failed(
        &self,
        path: &Path,
        stamp: FileStamp,
        version: String,
    ) -> mpsc::Receiver<()> {
        let path = path.to_string_lossy().into_owned();
        self.shared.writer.send_and_tell(Job::Failed {
            path,
            stamp,
            version,
        })
    }

    /// Reads the demo at `path` again, as after the app changed its tags or events. A demo the
    /// library doesn't have is left to the next scan.
    pub(crate) fn refresh(&self, path: &str) {
        self.shared.writer.send(Job::Refresh {
            folder: None,
            paths: vec![path.to_owned()],
        });
    }

    /// Moves the demo at `from` to `to`, with its players, after the app renamed it
    pub(crate) fn renamed(&self, from: &str, to: &str) {
        self.shared.writer.send(Job::Renamed {
            from: from.to_owned(),
            to: to.to_owned(),
        });
        self.refresh(to);
    }

    /// Removes the demo at `path`, after the app deleted it
    pub(crate) fn deleted(&self, path: &str) {
        self.shared.writer.send(Job::Deleted(path.to_owned()));
    }

    /// Removes the demos of `folder`, which the user removed from the library
    pub fn remove_folder(&self, folder: &str) {
        self.shared
            .writer
            .send(Job::RemoveFolder(folder.to_owned()));
        self.unavailable().remove(folder);
    }

    /// Waits until every write asked for so far is done
    pub fn sync(&self) {
        self.shared.writer.sync();
    }

    /// Runs `read` with a connection for reading, which is kept for the next read
    fn read<T>(&self, read: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        let connection = self
            .shared
            .readers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let mut connection = match connection {
            Some(connection) => connection,
            None => db::open(&self.shared.path)?,
        };
        let result = read(&mut connection);
        self.shared
            .readers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(connection);
        Ok(result?)
    }
}

fn open_at(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(db::open(path)?)
}

/// Raises the revision whenever another connection commits, until the library is dropped
fn poll_for_changes(shared: &Weak<Shared>, connection: &Connection) {
    let data_version = || -> Option<i64> {
        connection
            .pragma_query_value(None, "data_version", |row| row.get(0))
            .ok()
    };
    let mut seen = data_version();
    loop {
        thread::sleep(POLL_INTERVAL);
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let now = data_version();
        if now != seen {
            seen = now;
            shared.revision.send_modify(|revision| *revision += 1);
        }
    }
}

fn time_of(nanos: i64) -> SystemTime {
    match u64::try_from(nanos) {
        Ok(after) => UNIX_EPOCH + Duration::from_nanos(after),
        Err(_) => UNIX_EPOCH - Duration::from_nanos(nanos.unsigned_abs()),
    }
}

/// A demo's stamp and its sidecar's, as the database keeps them
type Stamps = ((i64, i64), Option<(i64, i64)>);

/// The stamps of the demos of `folder` and of their sidecars, by path
fn stamps_of(
    connection: &mut Connection,
    folder: &str,
) -> rusqlite::Result<HashMap<String, Stamps>> {
    let mut statement = connection.prepare_cached(
        "SELECT path, mtime_ns, size, sidecar_mtime_ns, sidecar_size FROM demos WHERE folder = ?1",
    )?;
    let rows = statement.query_map([folder], |row| {
        let sidecar = match (row.get(3)?, row.get(4)?) {
            (Some(mtime), Some(size)) => Some((mtime, size)),
            _ => None,
        };
        Ok((row.get(0)?, ((row.get(1)?, row.get(2)?), sidecar)))
    })?;
    rows.collect()
}

/// A demo as a search reads it
struct DemoRow {
    demo: Demo,
    folder: String,
    analysis: Option<i64>,
    hostname: Option<String>,
}

fn demo_rows(connection: &mut Connection) -> rusqlite::Result<Vec<DemoRow>> {
    let mut statement = connection.prepare_cached(
        "SELECT path, folder, mtime_ns, size, name, server, client, map, playback_time, num_ticks,
            is_stv, events, tags, analysis, hostname
        FROM demos",
    )?;
    let rows = statement.query_map([], |row| {
        let mtime: i64 = row.get(2)?;
        let size: i64 = row.get(3)?;
        let playback_time: f64 = row.get(8)?;
        let events: String = row.get(11)?;
        let tags: String = row.get(12)?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "kept from an f32, so it fits one again"
        )]
        let playback_time = playback_time as f32;
        Ok(DemoRow {
            demo: Demo {
                path: row.get(0)?,
                name: row.get(4)?,
                // As the list view's `Demo` has it: the mtime in seconds
                birthtime: u64::try_from(mtime.div_euclid(1_000_000_000)).unwrap_or_default(),
                filesize: u64::try_from(size).unwrap_or_default(),
                events: serde_json::from_str(&events).unwrap_or_default(),
                tags: serde_json::from_str(&tags).unwrap_or_default(),
                server_name: row.get(5)?,
                client_name: row.get(6)?,
                map_name: row.get(7)?,
                playback_time: if playback_time.is_finite() {
                    playback_time
                } else {
                    0.0
                },
                num_ticks: row.get(9)?,
                is_stv: row.get(10)?,
            },
            folder: row.get(1)?,
            analysis: row.get(13)?,
            hostname: row.get(14)?,
        })
    })?;
    rows.collect()
}

/// A player as a search reads it
#[derive(Default)]
struct PlayerRow {
    steam_id: u64,
    names: Vec<String>,
    class_seconds: [f64; 9],
    is_recorder: bool,
}

/// Every player of the library, by the path of their demo
fn player_rows(connection: &mut Connection) -> rusqlite::Result<HashMap<String, Vec<PlayerRow>>> {
    let mut statement = connection
        .prepare_cached("SELECT demo, steam_id, names, class_seconds, is_recorder FROM players")?;
    let mut rows = statement.query([])?;
    let mut players: HashMap<String, Vec<PlayerRow>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let steam_id: i64 = row.get(1)?;
        let names: String = row.get(2)?;
        let bytes: Vec<u8> = row.get(3)?;
        let mut class_seconds = [0.0; 9];
        let (chunks, _rest) = bytes.as_chunks::<8>();
        for (seconds, chunk) in class_seconds.iter_mut().zip(chunks) {
            *seconds = f64::from_le_bytes(*chunk);
        }
        players.entry(row.get(0)?).or_default().push(PlayerRow {
            steam_id: u64::try_from(steam_id).unwrap_or_default(),
            names: names.split('\n').map(str::to_owned).collect(),
            class_seconds,
            is_recorder: row.get(4)?,
        });
    }
    Ok(players)
}

impl DemoRow {
    fn matches(&self, query: &Query, players: &[PlayerRow], label: &str, path: &str) -> Truth {
        let demo = &self.demo;
        let name = fold(&demo.name);
        let map = fold(&demo.map_name);
        let server = fold(&demo.server_name);
        let client = fold(&demo.client_name);
        let hostname = self.hostname.as_deref().map(fold);
        let tags: Vec<String> = demo.tags.iter().map(|tag| fold(tag)).collect();
        let events = |kind: DemoEventType| -> Vec<String> {
            demo.events
                .iter()
                .filter(|event| event.name == kind)
                .map(|event: &DemoEvent| fold(&event.value))
                .collect()
        };
        let bookmarks = events(DemoEventType::Bookmark);
        let killstreaks = events(DemoEventType::Killstreak);
        let players: Vec<Player> = players
            .iter()
            .map(|player| Player {
                steam_id: player.steam_id,
                names: &player.names,
                class_seconds: player.class_seconds,
                is_recorder: player.is_recorder,
            })
            .collect();
        // A failed parse knows no more than none
        let analysed = self.analysis == Some(db::ANALYSED) || !players.is_empty();
        let candidate = Candidate {
            name: &name,
            map: &map,
            server: &server,
            hostname: hostname.as_deref(),
            client: &client,
            folder_label: label,
            folder_path: path,
            tags: &tags,
            bookmarks: &bookmarks,
            killstreaks: &killstreaks,
            recorded: i64::try_from(demo.birthtime).unwrap_or(i64::MAX),
            length: whole_seconds(demo.playback_time),
            size: i64::try_from(demo.filesize).unwrap_or(i64::MAX),
            is_stv: demo.is_stv,
            players: analysed.then_some(players.as_slice()),
        };
        query.matches_resolved(&candidate)
    }
}

/// A playback time in whole seconds, 0 for one that isn't a time
fn whole_seconds(seconds: f32) -> i64 {
    if seconds.is_finite() && seconds > 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a demo's length, far below i64::MAX seconds"
        )]
        let seconds = seconds.floor() as i64;
        seconds
    } else {
        0
    }
}

fn known_values(connection: &mut Connection) -> rusqlite::Result<KnownValues> {
    let mut values = KnownValues::default();
    let distinct = |sql: &str| -> rusqlite::Result<Vec<String>> {
        let mut statement = connection.prepare_cached(sql)?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect()
    };
    values.names = distinct("SELECT DISTINCT name FROM demos")?;
    values.maps = distinct("SELECT DISTINCT map FROM demos")?;
    values.clients = distinct("SELECT DISTINCT client FROM demos")?;
    values.servers = distinct(
        "SELECT server FROM demos UNION SELECT hostname FROM demos WHERE hostname IS NOT NULL",
    )?;
    let mut tags = HashSet::new();
    let mut events = HashSet::new();
    for json in distinct("SELECT DISTINCT tags FROM demos WHERE tags != '[]'")? {
        tags.extend(serde_json::from_str::<Vec<String>>(&json).unwrap_or_default());
    }
    for json in distinct("SELECT DISTINCT events FROM demos WHERE events != '[]'")? {
        events.extend(
            serde_json::from_str::<Vec<DemoEvent>>(&json)
                .unwrap_or_default()
                .into_iter()
                .map(|event| event.value),
        );
    }
    values.tags = tags.into_iter().collect();
    values.events = events.into_iter().collect();

    // Each player by the name they had in the most demos, and the players in the most demos first
    let mut statement = connection.prepare_cached(
        "SELECT steam_id, name, count(*) AS demos FROM players WHERE steam_id != 0
        GROUP BY steam_id, name ORDER BY demos DESC, name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut seen = HashSet::new();
    for row in rows {
        let (steam_id, name) = row?;
        if seen.insert(steam_id) {
            values.players.push(KnownPlayer {
                name,
                steam_id: u64::try_from(steam_id).unwrap_or_default(),
            });
        }
    }
    Ok(values)
}
