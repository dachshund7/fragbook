//! The library's database: its schema, and opening it
//!
//! Everything in it can be made again: the demos from their files, their tags and events from the
//! sidecars, and their players from the parsed-demo cache or a parse. So a schema of another
//! version is dropped and made again rather than migrated, and so is a damaged database.

use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, TransactionBehavior};

use crate::demo::FileStamp;

/// The version of [`SCHEMA`]. Bump it whenever the schema, or what goes into a column, changes:
/// the database is then made again, and filled by the next scan.
const SCHEMA_VERSION: i32 = 5;

/// The demos, by path, and their players. `STRICT`, so that a value of the wrong type fails
/// rather than being kept as whatever it is.
///
/// - A demo's stamp (`mtime_ns`, `size`) and its sidecar's (NULL without one) are those its
///   header and sidecar were read at, taken before reading. The scan reads a demo again when
///   either differs from its file's.
/// - `fingerprint` is the demo's [`crate::demo::Fingerprint`], read with its header, by which a
///   search finds its plays in the play history.
/// - `analysis` is NULL until the demo is analyzed, then `1`, or `2` if its parse failed.
///   `analysis_version` is the parsed-demo cache's version it was made by; a demo analyzed by
///   another one stays searchable and is analyzed again. Both and the players are cleared when
///   the demo's stamp changes.
/// - `hostname` is the name of the server a POV demo was recorded on, whose header has only its
///   address: read with the header from the demo's start, or else from its parse. NULL for a
///   SourceTV demo, whose header names the server, and while neither had it.
/// - `names` are a player's names folded for searching, one per line, and `class_seconds` the
///   seconds they played as each class, as nine little-endian `f64`s in the order of
///   `PlayerSummary::time_on_class`. The counts after them are named after
///   [`crate::search::Count`]'s fields, in its order (see `records`).
/// - `player_text` has what a player said, the lines folded and joined by `\n`, and the kinds of
///   kill they made, as `search::Player::kill_kinds` has them, for the players who said or killed
///   something. It's a table of its own because SQLite keeps a row of less than about 4 KB whole
///   in its b-tree's page, so that in `players` it would make every search of the players read
///   every player's text.
const SCHEMA: &str = "
    CREATE TABLE demos (
        path TEXT PRIMARY KEY NOT NULL,
        folder TEXT NOT NULL,
        mtime_ns INTEGER NOT NULL,
        size INTEGER NOT NULL,
        sidecar_mtime_ns INTEGER,
        sidecar_size INTEGER,
        fingerprint BLOB NOT NULL,
        name TEXT NOT NULL,
        server TEXT NOT NULL,
        client TEXT NOT NULL,
        map TEXT NOT NULL,
        playback_time REAL NOT NULL,
        num_ticks INTEGER NOT NULL,
        is_stv INTEGER NOT NULL,
        events TEXT NOT NULL,
        tags TEXT NOT NULL,
        analysis INTEGER,
        analysis_version TEXT,
        hostname TEXT
    ) STRICT;
    CREATE INDEX demos_folder ON demos (folder);
    CREATE TABLE players (
        id INTEGER PRIMARY KEY,
        demo TEXT NOT NULL REFERENCES demos (path) ON DELETE CASCADE ON UPDATE CASCADE,
        steam_id INTEGER NOT NULL,
        name TEXT NOT NULL,
        names TEXT NOT NULL,
        class_seconds BLOB NOT NULL,
        is_recorder INTEGER NOT NULL,
        kills INTEGER NOT NULL,
        deaths INTEGER NOT NULL,
        assists INTEGER NOT NULL,
        ubers INTEGER NOT NULL,
        headshots INTEGER NOT NULL,
        backstabs INTEGER NOT NULL,
        dominations INTEGER NOT NULL,
        airshots INTEGER NOT NULL,
        streak INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX players_demo ON players (demo);
    CREATE TABLE player_text (
        player INTEGER PRIMARY KEY REFERENCES players (id) ON DELETE CASCADE,
        chat TEXT NOT NULL,
        kill_kinds TEXT NOT NULL
    ) STRICT;
";

/// The columns of `players` that hold the counts, in the order of [`crate::search::Count::ALL`],
/// as a list for SQL
pub(super) fn count_columns() -> String {
    crate::search::Count::ALL
        .map(crate::search::Count::name)
        .join(", ")
}

/// The seconds of each class in `class_seconds`, 0 for those its bytes are too short for
pub(super) fn class_seconds(bytes: &[u8]) -> [f64; 9] {
    let mut class_seconds = [0.0; 9];
    let (chunks, _rest) = bytes.as_chunks::<8>();
    for (seconds, chunk) in class_seconds.iter_mut().zip(chunks) {
        *seconds = f64::from_le_bytes(*chunk);
    }
    class_seconds
}

/// `analysis` of a demo whose players are in the library
pub(super) const ANALYZED: i64 = 1;
/// `analysis` of a demo that couldn't be parsed
pub(super) const FAILED: i64 = 2;

/// Another connection to the database at `path`, which [`open`] made
pub(super) fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open(path)?;
    set_up(&connection)?;
    Ok(connection)
}

/// Opens the database at `path`, making it again if it's damaged or of another version. Only the
/// library's first connection does this: one opened later, while others use the database, mustn't
/// delete it from under them (see [`connect`]).
///
/// It deletes the database's files only when SQLite says the database is damaged or isn't one:
/// an error such as `SQLITE_BUSY` or an I/O error may come from another instance using it.
/// Opening reads only the first page, so it checks the rest with `quick_check` (about 0.1 s for a
/// library of 1,000 analyzed demos, 20 MB with their players' chat and kills): one damaged further
/// in would otherwise fail every search, and every start after.
pub(super) fn open(path: &Path) -> rusqlite::Result<Connection> {
    match open_at(path).and_then(check) {
        Err(error)
            if matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
            ) =>
        {
            log::warn!("The library database is damaged, making it again: {error}");
            remove_files(path);
            open_at(path)
        }
        result => result,
    }
}

/// Deletes the database at `path`, with its write-ahead log and shared memory, as far as they
/// exist
fn remove_files(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        if let Err(error) = std::fs::remove_file(&file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("Could not remove {}: {error}", Path::new(&file).display());
        }
    }
}

fn open_at(path: &Path) -> rusqlite::Result<Connection> {
    prepare(Connection::open(path)?)
}

/// The connection, if its database's pages and b-trees are sound, or else `SQLITE_CORRUPT`
fn check(connection: Connection) -> rusqlite::Result<Connection> {
    let check: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check == "ok" {
        Ok(connection)
    } else {
        Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        ))
    }
}

/// Sets a connection up
fn set_up(connection: &Connection) -> rusqlite::Result<()> {
    // The scan and the analysis write while searches read. A commit is then durable once the
    // write-ahead log is checkpointed, which is enough for what can be made again, and a batch of
    // tag changes isn't hundreds of fsyncs.
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.busy_timeout(Duration::from_secs(5))
}

/// Sets a new connection up, and makes the schema if it's of another version
fn prepare(mut connection: Connection) -> rusqlite::Result<Connection> {
    set_up(&connection)?;

    let version: i32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == SCHEMA_VERSION {
        return Ok(connection);
    }

    // Every table goes, not only this version's: one another version has may reference one of
    // those, which would then fail every delete. Dropping a table deletes its rows, which a
    // reference to a table of another shape fails too, so foreign keys are off meanwhile, as
    // they can't be turned off in a transaction.
    connection.pragma_update(None, "foreign_keys", "OFF")?;
    // Another instance can be opening the database too, so the version is checked again once
    // this one has it to itself
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i32 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        log::info!("Library schema version {version}, making it again");
        let tables: Vec<String> = transaction
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for table in tables {
            let quoted = table.replace('"', "\"\"");
            // A virtual table's own tables go with it, so one listed can be gone by its turn. One
            // that can't be dropped, as a virtual table of a module this SQLite lacks, stays,
            // since this version never reads it, unless the error ended the transaction; one in
            // the way of this version's tables fails their `CREATE TABLE` below.
            match transaction.execute_batch(&format!("DROP TABLE IF EXISTS \"{quoted}\"")) {
                Err(error) if !transaction.is_autocommit() => {
                    log::warn!("Could not drop the library's table {table}, leaving it: {error}");
                }
                result => result?,
            }
        }
        transaction.execute_batch(SCHEMA)?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    transaction.commit()?;
    connection.pragma_update(None, "foreign_keys", "ON")?;

    Ok(connection)
}

/// A modification time as the database keeps it: nanoseconds since the epoch, negative before it,
/// saturating at what 64 bits hold
fn nanos(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

/// The time that [`nanos`] keeps as `nanos`
pub(super) fn time_of(nanos: i64) -> SystemTime {
    match u64::try_from(nanos) {
        Ok(after) => UNIX_EPOCH + Duration::from_nanos(after),
        Err(_) => UNIX_EPOCH - Duration::from_nanos(nanos.unsigned_abs()),
    }
}

/// A file's size as the database keeps it
fn size(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// A stamp as the database keeps it
pub(super) fn stamp(stamp: FileStamp) -> (i64, i64) {
    (nanos(stamp.modified_time), size(stamp.file_size))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{SCHEMA_VERSION, nanos, open};

    #[test]
    fn test_nanos() {
        assert_eq!(nanos(UNIX_EPOCH), 0);
        assert_eq!(nanos(UNIX_EPOCH + Duration::from_nanos(5)), 5);
        assert_eq!(nanos(UNIX_EPOCH - Duration::from_secs(1)), -1_000_000_000);
    }

    /// The queries name the counts' columns after the counts, in their order
    #[test]
    fn test_the_count_columns_are_the_counts() {
        let dir = tempfile::tempdir().unwrap();
        let connection = open(&dir.path().join("library.db")).unwrap();
        let mut statement = connection
            .prepare("SELECT name FROM pragma_table_info('players') WHERE cid > 6 ORDER BY cid")
            .unwrap();
        let columns: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(columns.join(", "), super::count_columns());
    }

    /// Another version's tables go too, such as one referencing a column this version's tables
    /// don't have, and foreign keys are on again after
    #[test]
    fn test_another_versions_tables_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let connection = open(&path).unwrap();
        connection
            .execute_batch(
                "DROP TABLE player_text;
                DROP TABLE players;
                CREATE TABLE players (demo TEXT, name TEXT);
                CREATE TABLE future (player INTEGER REFERENCES players (rank) ON DELETE CASCADE);
                INSERT INTO players VALUES ('a', 'x');
                PRAGMA user_version = 99;",
            )
            .unwrap();
        drop(connection);

        let connection = open(&path).unwrap();
        let future: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name = 'future'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(future, 0);
        let foreign_keys: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);
        connection
            .execute_batch(
                "INSERT INTO demos (path, folder, mtime_ns, size, fingerprint, name, server,
                    client, map, playback_time, num_ticks, is_stv, events, tags)
                VALUES ('a', 'f', 0, 0, x'00', 'a', '', '', '', 0, 0, 0, '[]', '[]');
                DELETE FROM demos;",
            )
            .unwrap();
    }

    /// Another version's virtual tables go too, whose own tables go with them, and one this
    /// SQLite can't drop stays, rather than the library not opening
    #[test]
    fn test_another_versions_virtual_tables_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let connection = open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE VIRTUAL TABLE words USING fts5(text);
                PRAGMA writable_schema = ON;
                INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql)
                VALUES ('table', 'ghost', 'ghost', 0, 'CREATE VIRTUAL TABLE ghost USING nowhere()');
                PRAGMA writable_schema = OFF;
                PRAGMA user_version = 99;",
            )
            .unwrap();
        drop(connection);

        let connection = open(&path).unwrap();
        let mut statement = connection
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
            .unwrap();
        let tables: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(tables, ["demos", "ghost", "player_text", "players"]);
        let version: i32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn test_another_version_is_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let connection = open(&path).unwrap();
        connection
            .execute_batch(
                "INSERT INTO demos (path, folder, mtime_ns, size, fingerprint, name, server,
                    client, map, playback_time, num_ticks, is_stv, events, tags)
                VALUES ('a', 'f', 0, 0, x'00', 'a', '', '', '', 0, 0, 0, '[]', '[]');
                PRAGMA user_version = 99;",
            )
            .unwrap();
        drop(connection);

        let connection = open(&path).unwrap();
        let version: i32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let demos: i64 = connection
            .query_row("SELECT count(*) FROM demos", [], |row| row.get(0))
            .unwrap();
        assert_eq!((version, demos), (SCHEMA_VERSION, 0));
    }

    #[test]
    fn test_a_damaged_database_is_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        std::fs::write(&path, vec![0x55; 8192]).unwrap();

        let connection = open(&path).unwrap();
        let demos: i64 = connection
            .query_row("SELECT count(*) FROM demos", [], |row| row.get(0))
            .unwrap();
        assert_eq!(demos, 0);
    }

    #[test]
    fn test_a_database_damaged_past_its_first_page_is_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let connection = open(&path).unwrap();
        connection
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                INSERT INTO demos (path, folder, mtime_ns, size, fingerprint, name, server,
                    client, map, playback_time, num_ticks, is_stv, events, tags)
                SELECT 'demo ' || i, 'f', 0, 0, x'00', 'a', '', '', '', 0, 0, 0, '[]', '[]'
                FROM n;",
            )
            .unwrap();
        // Closing the last connection writes the log into the file
        drop(connection);
        // The header and schema on the first page stay, so the version still reads
        let mut bytes = std::fs::read(&path).unwrap();
        assert!(bytes.len() > 4 * 4096);
        bytes[4096..].fill(0x55);
        std::fs::write(&path, bytes).unwrap();

        let connection = open(&path).unwrap();
        let demos: i64 = connection
            .query_row("SELECT count(*) FROM demos", [], |row| row.get(0))
            .unwrap();
        assert_eq!(demos, 0);
    }
}
