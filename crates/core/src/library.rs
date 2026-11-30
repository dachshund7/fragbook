//! The native apps' library: every demo of the folders the user added, with what a search needs of
//! each, in a SQLite database that outlives the app
//!
//! - A scan lists the folders, and reads the demos whose stamps, or their sidecars', differ from
//!   the library's, through the writer ([`writer`]), which does every write. It reads a demo's
//!   header, and the name of the server a POV demo was recorded on from the start of its first
//!   packet, as the header has only the server's address.
//! - What a parse finds that a search needs, the players (and the server's name where the start
//!   didn't have it), comes from the parsed-demo cache or a parse, through
//!   [`Library::set_parsed`], which background analysis and the details view call.
//! - A folder that can't be listed whole, is missing, or lists no demos while the library has some
//!   of it, is unavailable, as a drive or share that isn't mounted would be: its demos are kept,
//!   but not shown. Demos are removed only once their file is gone from a folder that's available,
//!   when the app deletes them, and when the user removes their folder.
//! - Searches read the database each time, so another instance's writes show without anything to
//!   keep in step. [`Library::revision`] goes up after this instance's writes, and when the writer's
//!   look at `PRAGMA data_version` sees another's.

mod db;
mod records;
mod scan;
mod writer;

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    time::SystemTime,
};

use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::watch;

pub use records::kill_names;
use records::{PlayerRecord, Sources};
pub use scan::normalize_folder;
use writer::{Job, Writer};

use crate::{
    demo::{
        Demo, DemoEvent, DemoEventType, FileStamp, Fingerprint, SortKey, analyzer::GameSummary,
        compare_demos_by, error::Result,
    },
    plays::PlayStats,
    search::{Candidate, Count, Field, Found, Needs, Player, Query, Truth, fold},
};

/// How many demos a scan has the writer read in one go
const BATCH: usize = 200;

/// A folder of the library, as the settings have it
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    pub label: String,
}

/// A search of the library, with what it knew of a demo it found that the demo's details don't,
/// which its terms of them look at: the folder it's in and whether it was played
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub query: Query,
    pub folder: Folder,
    pub played: bool,
}

/// A demo a search found
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub demo: Arc<Demo>,
    /// The index of its folder in the folders searched
    pub folder: usize,
    /// What the play history knows of it: nothing if the history couldn't be read, which
    /// [`SearchResult::plays_error`] then says
    pub plays: PlayStats,
}

/// What a search found
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResult {
    /// In the order asked for
    pub hits: Vec<Hit>,
    /// The demos that the search may find once they're analyzed, as it's about what only the
    /// analysis knows: those background analysis will parse, which includes those whose parse
    /// failed by another version
    pub unanalyzed: usize,
    /// The demos the search can't tell about either, which analysis won't change: their parse
    /// failed by the version searched with, so background analysis won't try them again
    pub failed: usize,
    /// Why the play history couldn't be read, if it couldn't. A search that needs it then finds
    /// nothing.
    pub plays_error: Option<String>,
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

pub(crate) struct Library {
    path: PathBuf,
    writer: Writer,
    /// Connections for reading, opened as needed and kept for the next read
    readers: Mutex<Vec<Connection>>,
    revision: watch::Sender<u64>,
    /// The folders the last scan of each found unavailable
    unavailable: Mutex<HashSet<String>>,
}

impl Library {
    /// Opens the library at `path`, or, if it can't be opened, the fallback in `fallback_dir`
    /// (`library-fallback.db` for `library.db`), and starts its writer
    ///
    /// Every instance that can't open its library shares the fallback, as instances share the
    /// library, so that sessions don't each leave a database behind: it can't be deleted when
    /// the app quits, which doesn't wait for a parse that holds the library.
    ///
    /// # Errors
    /// If neither database can be opened, or the writer's thread can't be spawned
    pub fn open(path: &Path, fallback_dir: &Path) -> Result<Self> {
        let (path, connection) = match open_at(path) {
            Ok(connection) => (path.to_owned(), connection),
            Err(error) => {
                let stem = path.file_stem().unwrap_or(OsStr::new("library"));
                let mut name = stem.to_owned();
                name.push("-fallback.db");
                let fallback = fallback_dir.join(name);
                log::error!(
                    "Could not open the library at {}, using {}: {error}",
                    path.display(),
                    fallback.display()
                );
                let connection = open_at(&fallback)?;
                (fallback, connection)
            }
        };
        let (revision, _) = watch::channel(0);
        let writer = Writer::start(connection, revision.clone())?;
        Ok(Self {
            path,
            writer,
            readers: Mutex::new(Vec::new()),
            revision,
            unavailable: Mutex::new(HashSet::new()),
        })
    }

    /// Goes up whenever the library changes, by this instance or another
    #[must_use]
    pub fn revision(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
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
        if !self.writer.sync() {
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
            self.writer.send(Job::Refresh {
                folder: Some(folder.to_owned()),
                paths: paths.to_vec(),
            });
        }
        if !gone.is_empty() {
            self.writer.send(Job::Gone(gone));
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
            self.revision.send_modify(|revision| *revision += 1);
        }
    }

    fn unavailable(&self) -> MutexGuard<'_, HashSet<String>> {
        self.unavailable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The demos of `folders` that `query` matches, sorted by `key`, at the time `now` (in seconds
    /// since the epoch) for relative dates, with what `plays` knows of each. Without `plays`, as
    /// when the play history can't be read, no demo is played. A demo it can't tell about counts
    /// as failed if its parse failed by `version`, the one background analysis parses with, and
    /// as unanalyzed otherwise, as [`Library::to_analyze`] has it parsed again.
    ///
    /// # Errors
    /// If the library can't be read
    #[expect(
        clippy::too_many_arguments,
        reason = "each is the search's own, and Backend::search its one caller but for tests"
    )]
    pub fn search(
        &self,
        query: &Query,
        folders: &[Folder],
        key: SortKey,
        reverse: bool,
        now: i64,
        version: &str,
        plays: Option<&HashMap<Fingerprint, PlayStats>>,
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
        let errors = query.has_errors();

        let (rows, mut players) = self.read(|connection| {
            // One snapshot for both, so that a demo replaced at its path in between isn't paired
            // with the other file's players. Nothing is written, so nothing needs committing.
            let transaction = connection.transaction()?;
            let rows = demo_rows(&transaction, version)?;
            let players = if needs.players && !errors {
                player_rows(&transaction, needs)?
            } else {
                HashMap::new()
            };
            Ok((rows, players))
        })?;
        // A search with an error matches nothing, nor is anything unknown to it. The demos are
        // read all the same, so that it fails while the library can't be read as any search
        // does, rather than hide that for as long as the error is in the search.
        if errors {
            return Ok(SearchResult::default());
        }

        let folded_folders: Vec<(String, String)> = folders
            .iter()
            .map(|folder| (fold(&folder.label), fold(&folder.path)))
            .collect();
        let mut result = SearchResult::default();
        for row in rows {
            let Some(&folder) = folder_index.get(row.folder.as_str()) else {
                continue;
            };
            let stats = row
                .fingerprint
                .and_then(|fingerprint| plays?.get(&fingerprint))
                .copied()
                .unwrap_or_default();
            let truth = if query.matches_all() {
                Truth::True
            } else {
                let players = players.remove(&row.demo.path).unwrap_or_default();
                let (label, path) = folded_folders
                    .get(folder)
                    .map_or(("", ""), |(label, path)| (label.as_str(), path.as_str()));
                row.matches(&query, &players, label, path, stats.is_played())
            };
            match truth {
                Truth::True => result.hits.push(Hit {
                    demo: Arc::new(row.demo),
                    folder,
                    plays: stats,
                }),
                // Analyzed by this version, and still unknown: its parse failed
                Truth::Unknown if row.analysis_is_final => result.failed += 1,
                // Every other demo it can't tell about is one background analysis will parse, so
                // that none goes unsaid
                Truth::Unknown => result.unanalyzed += 1,
                Truth::False => {}
            }
        }
        result
            .hits
            .sort_unstable_by(|a, b| compare_demos_by(key, reverse, &a.demo, &b.demo));
        Ok(result)
    }

    /// What the demos of the available ones of `folders` hold, for autocompletion
    ///
    /// # Errors
    /// If the library can't be read
    pub fn known_values(&self, folders: &[String]) -> Result<KnownValues> {
        let folders = self.available(folders);
        self.read(|connection| known_values(connection, &folders))
    }

    /// The tags of the demos of the available ones of `folders`, for the tag pickers: what
    /// [`Self::known_values`] has as `tags`, without reading the rest
    ///
    /// # Errors
    /// If the library can't be read
    pub fn known_tags(&self, folders: &[String]) -> Result<Vec<String>> {
        let folders = self.available(folders);
        self.read(|connection| {
            let mut tags = HashSet::new();
            let mut statement =
                connection.prepare_cached("SELECT tags FROM demos WHERE folder = ?1")?;
            for folder in folders {
                let mut rows = statement.query([folder])?;
                while let Some(row) = rows.next()? {
                    let json: String = row.get(0)?;
                    tags.extend(serde_json::from_str::<Vec<String>>(&json).unwrap_or_default());
                }
            }
            Ok(tags.into_iter().collect())
        })
    }

    /// The ones of `folders` that the last scan of each didn't find unavailable
    pub(crate) fn available<'a>(&self, folders: &'a [String]) -> Vec<&'a str> {
        let unavailable = self.unavailable();
        folders
            .iter()
            .map(String::as_str)
            .filter(|folder| !unavailable.contains(*folder))
            .collect()
    }

    /// The demos of the available ones of `folders` that need analyzing: those never analyzed, and
    /// those analyzed by another version, newest first, with their mtimes. A demo whose parse
    /// failed with this version isn't tried again.
    ///
    /// # Errors
    /// If the library can't be read
    pub fn to_analyze(
        &self,
        folders: &[String],
        version: &str,
    ) -> Result<Vec<(PathBuf, SystemTime)>> {
        self.demos_where(
            folders,
            "SELECT path, folder, mtime_ns FROM demos
            WHERE analysis IS NULL OR analysis_version IS NOT ?1",
            version,
        )
    }

    /// Every demo of the available ones of `folders`, newest first, but those whose parse failed
    /// with this version: for the first scan of a session, so that background analysis also
    /// parses again the demos the parsed-demo cache lost, as when the cache was cleared. It skips
    /// a demo the cache and the library both have after reading only the cache entry's header.
    ///
    /// # Errors
    /// If the library can't be read
    pub fn to_warm(&self, folders: &[String], version: &str) -> Result<Vec<(PathBuf, SystemTime)>> {
        self.demos_where(
            folders,
            "SELECT path, folder, mtime_ns FROM demos
            WHERE analysis IS NOT 2 OR analysis_version IS NOT ?1",
            version,
        )
    }

    fn demos_where(
        &self,
        folders: &[String],
        sql: &str,
        version: &str,
    ) -> Result<Vec<(PathBuf, SystemTime)>> {
        let folders: HashSet<&str> = self.available(folders).into_iter().collect();
        let mut demos = self.read(|connection| {
            let mut statement = connection.prepare_cached(sql)?;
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
            .map(|(path, _, mtime)| (PathBuf::from(path), db::time_of(mtime)))
            .collect())
    }

    /// Whether the library has the analysis of the demo at `path` as it is at `stamp`, by
    /// `version`, or knows its parse failed
    pub(crate) fn is_analyzed(&self, path: &Path, stamp: FileStamp, version: &str) -> bool {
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
        self.writer.send_and_tell(Job::Parsed {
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
        self.writer.send_and_tell(Job::Failed {
            path,
            stamp,
            version,
        })
    }

    /// Reads the demo at `path` again, as after the app changed its tags or events. A demo the
    /// library doesn't have is left to the next scan.
    pub(crate) fn refresh(&self, path: &str) -> mpsc::Receiver<()> {
        self.writer.send_and_tell(Job::Refresh {
            folder: None,
            paths: vec![path.to_owned()],
        })
    }

    /// Moves the demo at `from` to `to`, with its players, after the app renamed it
    pub(crate) fn renamed(&self, from: &str, to: &str) -> mpsc::Receiver<()> {
        self.writer.send(Job::Renamed {
            from: from.to_owned(),
            to: to.to_owned(),
        });
        self.refresh(to)
    }

    /// Removes the demo at `path`, after the app deleted it
    pub(crate) fn deleted(&self, path: &str) -> mpsc::Receiver<()> {
        self.writer.send_and_tell(Job::Deleted(path.to_owned()))
    }

    /// Removes the demos of `folder`, which the user removed from the library
    pub fn remove_folder(&self, folder: &str) {
        self.writer.send(Job::RemoveFolder(folder.to_owned()));
        self.unavailable().remove(folder);
    }

    /// Waits until every write asked for so far is done
    #[cfg(test)]
    pub fn sync(&self) {
        self.writer.sync();
    }

    /// Runs `read` with a connection for reading, which is kept for the next read
    fn read<T>(&self, read: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        let connection = self
            .readers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let mut connection = match connection {
            Some(connection) => connection,
            None => db::connect(&self.path)?,
        };
        let result = read(&mut connection);
        self.readers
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
    /// `None` only for bytes that aren't one, which the library never writes
    fingerprint: Option<Fingerprint>,
    analysis: Option<i64>,
    /// Whether `analysis` is by the version searched with, so that background analysis won't
    /// parse the demo again: what [`Library::is_analyzed`] asks for, and the opposite of what
    /// [`Library::to_analyze`] does
    analysis_is_final: bool,
    /// Whether the library has players of the demo, which a parse by this version that failed
    /// leaves as an earlier one found them: a search that doesn't read the players knows the
    /// demo as one that does
    has_players: bool,
    hostname: Option<String>,
}

/// Every demo of the library, with whether its analysis is by `version`
fn demo_rows(connection: &Connection, version: &str) -> rusqlite::Result<Vec<DemoRow>> {
    let mut statement = connection.prepare_cached(
        "SELECT path, folder, mtime_ns, size, name, server, client, map, playback_time, num_ticks,
            is_stv, events, tags, analysis, hostname, fingerprint,
            analysis IS NOT NULL AND analysis_version IS ?1,
            EXISTS (SELECT 1 FROM players WHERE players.demo = demos.path)
        FROM demos",
    )?;
    let rows = statement.query_map([version], |row| {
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
                stamp: FileStamp {
                    modified_time: db::time_of(mtime),
                    file_size: u64::try_from(size).unwrap_or_default(),
                },
            },
            folder: row.get(1)?,
            fingerprint: row
                .get_ref(15)?
                .as_blob()
                .ok()
                .and_then(Fingerprint::from_bytes),
            analysis: row.get(13)?,
            analysis_is_final: row.get(16)?,
            has_players: row.get(17)?,
            hostname: row.get(14)?,
        })
    })?;
    rows.collect()
}

/// A player as a search reads it
#[derive(Debug, Default)]
struct PlayerRow {
    steam_id: u64,
    names: Vec<String>,
    class_seconds: [f64; 9],
    is_recorder: bool,
    /// All 0 unless the search reads the counts
    counts: [u32; Count::ALL.len()],
    /// Folded lines, one per line; empty unless the search reads the chat
    chat: String,
    /// As `search::Player::kill_kinds` has them; empty unless the search reads them
    kill_kinds: String,
}

impl From<PlayerRecord> for PlayerRow {
    /// The player as the library keeps them, decoded as a search reads them
    fn from(record: PlayerRecord) -> Self {
        Self {
            steam_id: u64::try_from(record.steam_id).unwrap_or_default(),
            names: record.names.split('\n').map(str::to_owned).collect(),
            class_seconds: db::class_seconds(&record.class_seconds),
            is_recorder: record.is_recorder,
            counts: record.counts,
            chat: record.chat,
            kill_kinds: record.kill_kinds,
        }
    }
}

impl PlayerRow {
    /// The player as a query looks at them, whose streaks have `streaks` kills each, which only
    /// what a search found looks at (see `search::Player::streaks`)
    fn player<'a>(&'a self, streaks: &'a [u32]) -> Player<'a> {
        Player {
            steam_id: self.steam_id,
            names: &self.names,
            class_seconds: self.class_seconds,
            is_recorder: self.is_recorder,
            counts: self.counts,
            chat: &self.chat,
            kill_kinds: &self.kill_kinds,
            streaks,
        }
    }
}

/// Every player of the library, by the path of their demo, with what they said and the kinds of
/// kill they made if the search `needs` them
fn player_rows(
    connection: &Connection,
    needs: Needs,
) -> rusqlite::Result<HashMap<String, Vec<PlayerRow>>> {
    // The columns read at fixed places: the counts, then the chat and the kinds of kill
    const COUNTS_AT: usize = 5;
    const CHAT_AT: usize = COUNTS_AT + Count::ALL.len();

    // Only what the search looks at, as reading every column of 30,000 players takes a while: the
    // text is read only for a search of it, which is all `player_text` is apart for. What it
    // doesn't look at is a constant in its place, so that each column has its index.
    let counts = if needs.counts {
        db::count_columns()
    } else {
        ["0"; Count::ALL.len()].join(", ")
    };
    let text = |wanted: bool, column: &str| {
        if wanted {
            format!("coalesce(player_text.{column}, '')")
        } else {
            "''".to_owned()
        }
    };
    let columns = format!(
        "demo, steam_id, names, class_seconds, is_recorder, {counts}, {}, {}",
        text(needs.chat, "chat"),
        text(needs.kill_kinds, "kill_kinds"),
    );
    let join = if needs.chat || needs.kill_kinds {
        " LEFT JOIN player_text ON player_text.player = players.id"
    } else {
        ""
    };
    let mut statement =
        connection.prepare_cached(&format!("SELECT {columns} FROM players{join}"))?;
    let mut rows = statement.query([])?;
    let mut players: HashMap<String, Vec<PlayerRow>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let mut counts = [0; Count::ALL.len()];
        for (index, count) in counts.iter_mut().enumerate() {
            let value: i64 = row.get(COUNTS_AT + index)?;
            *count = u32::try_from(value).unwrap_or_default();
        }
        let record = PlayerRecord {
            steam_id: row.get(1)?,
            // Not read: a search goes by every name they had
            name: String::new(),
            names: row.get(2)?,
            class_seconds: row.get(3)?,
            is_recorder: row.get(4)?,
            counts,
            chat: row.get(CHAT_AT)?,
            kill_kinds: row.get(CHAT_AT + 1)?,
        };
        players.entry(row.get(0)?).or_default().push(record.into());
    }
    Ok(players)
}

impl DemoRow {
    fn matches(
        &self,
        query: &Query,
        players: &[PlayerRow],
        label: &str,
        path: &str,
        played: bool,
    ) -> Truth {
        let folded = FoldedDemo::new(&self.demo, self.hostname.as_deref());
        let players: Vec<Player> = players.iter().map(|player| player.player(&[])).collect();
        // A failed parse knows no more than none, but for the players an earlier parse found,
        // which `players` has only when the query needs them
        let analyzed = self.analysis == Some(db::ANALYZED) || self.has_players;
        let candidate = Candidate {
            folder_label: label,
            folder_path: path,
            played,
            players: analyzed.then_some(players.as_slice()),
            ..folded.candidate()
        };
        query.matches_resolved(&candidate)
    }
}

/// What a search reads of a demo's header data and sidecar, its text folded
struct FoldedDemo {
    name: String,
    map: String,
    server: String,
    client: String,
    hostname: Option<String>,
    tags: Vec<String>,
    bookmarks: Vec<String>,
    killstreaks: Vec<String>,
    recorded: i64,
    length: i64,
    size: i64,
    is_stv: bool,
}

impl FoldedDemo {
    /// The text of `demo`, recorded on the server named `hostname` if it's known
    fn new(demo: &Demo, hostname: Option<&str>) -> Self {
        let events = |kind: DemoEventType| -> Vec<String> {
            demo.events
                .iter()
                .filter(|event| event.name == kind)
                .map(|event: &DemoEvent| fold(&event.value))
                .collect()
        };
        Self {
            name: fold(&demo.name),
            map: fold(&demo.map_name),
            server: fold(&demo.server_name),
            client: fold(&demo.client_name),
            hostname: hostname.map(fold),
            tags: demo.tags.iter().map(|tag| fold(tag)).collect(),
            bookmarks: events(DemoEventType::Bookmark),
            killstreaks: events(DemoEventType::Killstreak),
            recorded: i64::try_from(demo.birthtime).unwrap_or(i64::MAX),
            length: whole_seconds(demo.playback_time),
            size: i64::try_from(demo.filesize).unwrap_or(i64::MAX),
            is_stv: demo.is_stv,
        }
    }

    /// What a search looks at in the demo, without its folder, plays and players
    fn candidate(&self) -> Candidate<'_> {
        Candidate {
            name: &self.name,
            map: &self.map,
            server: &self.server,
            hostname: self.hostname.as_deref(),
            client: &self.client,
            tags: &self.tags,
            bookmarks: &self.bookmarks,
            killstreaks: &self.killstreaks,
            recorded: self.recorded,
            length: self.length,
            size: self.size,
            is_stv: self.is_stv,
            ..Candidate::default()
        }
    }
}

/// The server's name that a parse found, which a search reads as the hostname: none for a
/// SourceTV demo, whose server info names its relay (see `read_demo_start`)
fn parsed_hostname(summary: &GameSummary) -> Option<&str> {
    Some(summary.server_name.as_str()).filter(|name| !summary.is_stv && !name.is_empty())
}

/// The players of a parse as [`found_highlights`] and [`found_players`] search them, in the
/// parse's order, with the highlights their lines, kills and streaks came from: made once for a
/// parse, which the details page searches again each
/// time it reads the demo's header data, as after a tag changes, since making them folds every
/// line and names every kill
#[derive(Debug)]
pub struct ParsedPlayers {
    rows: Vec<PlayerRow>,
    sources: Vec<Sources>,
    /// The kills of each of each player's streaks
    streaks: Vec<Vec<u32>>,
    /// As [`parsed_hostname`] has it
    hostname: Option<String>,
}

impl ParsedPlayers {
    #[must_use]
    pub fn new(summary: &GameSummary) -> Self {
        let (rows, sources): (Vec<PlayerRow>, Vec<Sources>) =
            records::records_with_sources(summary)
                .into_iter()
                .map(|(record, sources)| (record.into(), sources))
                .unzip();
        let streaks = sources
            .iter()
            .map(|sources| {
                sources
                    .streaks
                    .iter()
                    .map(|kills| u32::try_from(kills.len()).unwrap_or(u32::MAX))
                    .collect()
            })
            .collect();
        Self {
            rows,
            sources,
            streaks,
            hostname: parsed_hostname(summary).map(str::to_owned),
        }
    }
}

/// The highlights of the parse whose `players` they are that the terms about players of the
/// search that listed the demo found, by index in its highlights, in order, of the players they're
/// about, in the branches of the search the demo holds, at the time `now` (in seconds since the
/// epoch) for the relative dates: the lines that `chat:` found, the kills that `kill:` found, the
/// airshots of whoever `airshots:>=3` finds, and the kills of each streak `streak:>=5` finds (see
/// `search::eval::found`). Every line and kill has what made the library find it, so
/// `player:x chat:gg` finds each time x said "gg", and nobody else's. The scoreboard's counts find
/// nothing, as the details page's players show them.
///
/// `demo` is the demo's header data and sidecar, which the terms about the demo look at, as
/// `client:` in `client:me chat:gg` does, and the folder and plays are the listing's, so that a
/// branch the library didn't find the demo by finds nothing: `(has:played chat:gg) OR
/// kill:backstab` of a demo that wasn't played finds the backstabs alone.
#[must_use]
pub fn found_highlights(
    listing: &Listing,
    demo: &Demo,
    players: &ParsedPlayers,
    now: i64,
) -> Vec<usize> {
    let query = &listing.query;
    if !query.finds_highlights() {
        return Vec::new();
    }
    let sources = &players.sources;
    let mut found: Vec<usize> = search_parse(listing, demo, players, |candidate| {
        query.found(candidate, now)
    })
    .into_iter()
    .filter_map(|found| match found {
        Found::Item {
            player,
            field: Field::Chat,
            line,
        } => sources.get(player)?.chat.get(line),
        Found::Item {
            player,
            field: Field::Kill,
            line,
        } => sources.get(player)?.kill_kinds.get(line),
        Found::Item { .. } => None,
        Found::Airshots { player } => Some(&sources.get(player)?.airshots),
        Found::Streak { player, streak } => sources.get(player)?.streaks.get(streak),
    })
    .flatten()
    .copied()
    .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The players of the parse whose `players` they are that the search that listed the demo is
/// about first, by index in the parse's players, in the order it has them, at the time `now` (in
/// seconds since the epoch) for the relative dates: those who make its first term about players
/// true, outside every NOT, in the branches of the search the demo holds (see
/// `search::eval::players_found`). So `player:x` finds x, `player:x player:y` and
/// `player:x OR player:y` x alone, where the demo has x, `player:(class:sniper kills:>=30)` the
/// Snipers with 30 kills, and `class:sniper` every Sniper. `client:` with a name alone reads the
/// header, so it finds nobody.
///
/// The demo, folder and plays count as they do for [`found_highlights`].
#[must_use]
pub fn found_players(
    listing: &Listing,
    demo: &Demo,
    players: &ParsedPlayers,
    now: i64,
) -> Vec<usize> {
    let query = &listing.query;
    if !query.finds_players() {
        return Vec::new();
    }
    search_parse(listing, demo, players, |candidate| {
        query.found_players(candidate, now)
    })
}

/// What `search` answers of the demo as the library listed it, with the parse's `players`
fn search_parse<T>(
    listing: &Listing,
    demo: &Demo,
    players: &ParsedPlayers,
    search: impl FnOnce(&Candidate) -> T,
) -> T {
    let players_searched: Vec<Player> = players
        .rows
        .iter()
        .zip(&players.streaks)
        .map(|(row, streaks)| row.player(streaks))
        .collect();
    let folded = FoldedDemo::new(demo, players.hostname.as_deref());
    let label = fold(&listing.folder.label);
    let path = fold(&listing.folder.path);
    search(&Candidate {
        folder_label: &label,
        folder_path: &path,
        played: listing.played,
        players: Some(&players_searched),
        ..folded.candidate()
    })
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

/// What the demos of `folders` hold
fn known_values(connection: &mut Connection, folders: &[&str]) -> rusqlite::Result<KnownValues> {
    let mut names = HashSet::new();
    let mut maps = HashSet::new();
    let mut clients = HashSet::new();
    let mut servers = HashSet::new();
    let mut tags = HashSet::new();
    let mut events = HashSet::new();
    // By SteamID and name, the number of demos
    let mut players: HashMap<(i64, String), usize> = HashMap::new();
    for folder in folders {
        let mut statement = connection.prepare_cached(
            "SELECT name, map, client, server, hostname, tags, events FROM demos WHERE folder = ?1",
        )?;
        let mut rows = statement.query([folder])?;
        while let Some(row) = rows.next()? {
            names.insert(row.get::<_, String>(0)?);
            maps.insert(row.get::<_, String>(1)?);
            clients.insert(row.get::<_, String>(2)?);
            servers.insert(row.get::<_, String>(3)?);
            if let Some(hostname) = row.get::<_, Option<String>>(4)? {
                servers.insert(hostname);
            }
            let json: String = row.get(5)?;
            tags.extend(serde_json::from_str::<Vec<String>>(&json).unwrap_or_default());
            let json: String = row.get(6)?;
            events.extend(
                serde_json::from_str::<Vec<DemoEvent>>(&json)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|event| event.value),
            );
        }
        let mut statement = connection.prepare_cached(
            "SELECT steam_id, players.name, count(*) FROM players JOIN demos ON demos.path = demo
            WHERE folder = ?1 AND steam_id != 0 GROUP BY steam_id, players.name",
        )?;
        let mut rows = statement.query([folder])?;
        while let Some(row) = rows.next()? {
            let demos: i64 = row.get(2)?;
            *players.entry((row.get(0)?, row.get(1)?)).or_default() +=
                usize::try_from(demos).unwrap_or_default();
        }
    }

    // Each player by the name they had in the most demos, and the players in the most demos first.
    // Players of the same name and count go by SteamID, so that the list read again after each
    // change of the library keeps its order, rather than the map's.
    let mut by_count: Vec<((i64, String), usize)> = players.into_iter().collect();
    by_count.sort_by(|((a_id, a), a_count), ((b_id, b), b_count)| {
        b_count.cmp(a_count).then(a.cmp(b)).then(a_id.cmp(b_id))
    });
    let mut seen = HashSet::new();
    let mut known_players = Vec::new();
    for ((steam_id, name), _count) in by_count {
        if seen.insert(steam_id) {
            known_players.push(KnownPlayer {
                name,
                steam_id: u64::try_from(steam_id).unwrap_or_default(),
            });
        }
    }

    Ok(KnownValues {
        names: names.into_iter().collect(),
        maps: maps.into_iter().collect(),
        servers: servers.into_iter().collect(),
        clients: clients.into_iter().collect(),
        tags: tags.into_iter().collect(),
        events: events.into_iter().collect(),
        players: known_players,
    })
}
