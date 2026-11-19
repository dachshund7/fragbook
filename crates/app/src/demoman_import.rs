//! Importing the settings of DemoMan, the Tauri app Fragbook comes from, on Fragbook's first
//! launch, so that the demo folders and the RCON password carry over: a new password would mean
//! new launch options for TF2
//!
//! DemoMan kept its settings in its webview's localStorage. On Linux that's WebKitGTK's: an
//! SQLite database with a row per key, whose value is the JSON that DemoMan stored, in UTF-16.
//!
//! The import only reads it, and through a copy: the database is in WAL mode, and SQLite would
//! create its `-shm` and `-wal` files beside it even to read it. The copy includes the `-wal`,
//! which may hold the newest values.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::{
    play::PlayOption,
    settings::{DemoDir, Settings, demo_dirs_from_json},
};

/// The localStorage of an installed DemoMan release, if there is one
#[must_use]
pub fn find() -> Option<PathBuf> {
    let path = dirs::data_local_dir()?
        .join("com.demomanapp.demoman")
        .join("localstorage")
        .join("tauri_localhost_0.localstorage");

    path.is_file().then_some(path)
}

/// Why DemoMan's settings couldn't be read
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("could not copy DemoMan's settings: {0}")]
    Copy(#[from] io::Error),
    #[error("could not read DemoMan's settings: {0}")]
    Database(#[from] rusqlite::Error),
}

/// The settings found in DemoMan's storage. Those it didn't have, or had in a form Fragbook
/// doesn't understand, are `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub demo_dirs: Option<Vec<DemoDir>>,
    pub rcon_password: Option<String>,
    pub skip_trash: Option<bool>,
    pub preferred_play_option: Option<PlayOption>,
    pub background_analysis: Option<bool>,
}

impl Imported {
    /// Whether no setting was found
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Replaces the settings in `settings` that were found
    pub fn apply_to(self, settings: &mut Settings) {
        let Self {
            demo_dirs,
            rcon_password,
            skip_trash,
            preferred_play_option,
            background_analysis,
        } = self;

        if let Some(demo_dirs) = demo_dirs {
            settings.demo_dirs = demo_dirs;
        }
        if let Some(rcon_password) = rcon_password {
            settings.rcon_password = rcon_password;
        }
        if let Some(skip_trash) = skip_trash {
            settings.skip_trash = skip_trash;
        }
        if let Some(preferred_play_option) = preferred_play_option {
            settings.preferred_play_option = preferred_play_option;
        }
        if let Some(background_analysis) = background_analysis {
            settings.background_analysis = background_analysis;
        }
    }
}

/// Reads DemoMan's settings from its localStorage at `path`. A value or a row that isn't valid
/// is left out and logged.
///
/// # Errors
/// If the database can't be copied, opened or read
pub fn read(path: &Path) -> Result<Imported, ImportError> {
    let copy_dir = tempfile::tempdir()?;
    let copy = copy_dir.path().join("storage");
    fs::copy(path, &copy)?;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    match fs::copy(&wal, copy_dir.path().join("storage-wal")) {
        Ok(_bytes) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let connection = Connection::open_with_flags(
        &copy,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut statement = connection.prepare("SELECT key, value FROM ItemTable")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;

    let mut imported = Imported::default();
    for row in rows {
        let (key, value) = match row {
            Ok(row) => row,
            Err(error) => {
                log::warn!("Leaving out a row of DemoMan's settings: {error}");
                continue;
            }
        };
        let Some((text, json)) = decode(&value) else {
            log::warn!("DemoMan's setting {key} isn't valid JSON in UTF-16");
            continue;
        };

        let known = match key.as_str() {
            "demoDirs" => {
                // From the text, in its order: `serde_json::Map` sorts its keys
                let dirs = json
                    .is_object()
                    .then(|| demo_dirs_from_json(&text))
                    .flatten();
                imported.demo_dirs = dirs.map(|(dirs, _all_valid)| dirs);
                imported.demo_dirs.is_some()
            }
            "rconPassword" => {
                imported.rcon_password = json.as_str().map(str::to_owned);
                imported.rcon_password.is_some()
            }
            "skipTrash" => {
                imported.skip_trash = json.as_bool();
                imported.skip_trash.is_some()
            }
            "preferredPlayOption" => {
                imported.preferred_play_option = json.as_str().and_then(PlayOption::from_key);
                imported.preferred_play_option.is_some()
            }
            "backgroundAnalysis" => {
                imported.background_analysis = json.as_bool();
                imported.background_analysis.is_some()
            }
            // The dev overlay and Mantine's colour scheme don't carry over
            _ => true,
        };
        if !known {
            log::warn!("DemoMan's setting {key} has a value Fragbook doesn't understand");
        }
    }

    Ok(imported)
}

/// The text in `value`, UTF-16 in little-endian order as WebKitGTK stores it, and the JSON it
/// holds
fn decode(value: &[u8]) -> Option<(String, Value)> {
    let (units, rest) = value.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units: Vec<u16> = units.iter().map(|&unit| u16::from_le_bytes(unit)).collect();
    let text = String::from_utf16(&units).ok()?;
    let json = serde_json::from_str(&text).ok()?;

    Some((text, json))
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{Imported, read};
    use crate::{
        play::PlayOption,
        settings::{DemoDir, Settings},
    };

    /// A localStorage database as WebKitGTK writes it, with `items` as JSON
    fn storage(items: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let connection = Connection::open(dir.path().join("storage")).unwrap();
        connection
            .execute(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL)",
                [],
            )
            .unwrap();
        for (key, json) in items {
            let utf16: Vec<u8> = json.encode_utf16().flat_map(u16::to_le_bytes).collect();
            connection
                .execute("INSERT INTO ItemTable VALUES (?1, ?2)", (key, utf16))
                .unwrap();
        }

        dir
    }

    #[test]
    fn test_read() {
        let dir = storage(&[
            ("demoDirs", r#"{"/z/démos":"Z","/a":"A"}"#),
            ("rconPassword", r#""secret""#),
            ("skipTrash", "true"),
            ("preferredPlayOption", r#""copyCommand""#),
            ("backgroundAnalysis", "false"),
            ("enableLocationOverlay", "true"),
        ]);

        let imported = read(&dir.path().join("storage")).unwrap();

        assert_eq!(
            imported,
            Imported {
                // In the order they were added
                demo_dirs: Some(vec![
                    DemoDir {
                        path: "/z/démos".into(),
                        label: "Z".into()
                    },
                    DemoDir {
                        path: "/a".into(),
                        label: "A".into()
                    },
                ]),
                rcon_password: Some("secret".into()),
                skip_trash: Some(true),
                preferred_play_option: Some(PlayOption::CopyCommand),
                background_analysis: Some(false),
            }
        );
    }

    #[test]
    fn test_invalid_values_are_left_out() {
        let dir = storage(&[
            ("demoDirs", "[]"),
            ("rconPassword", r#""secret""#),
            ("skipTrash", "not json"),
            ("preferredPlayOption", r#""telepathy""#),
        ]);

        let imported = read(&dir.path().join("storage")).unwrap();
        let mut settings = Settings::new();
        imported.clone().apply_to(&mut settings);

        assert_eq!(
            imported,
            Imported {
                rcon_password: Some("secret".into()),
                ..Imported::default()
            }
        );
        assert_eq!(settings.rcon_password, "secret");
        assert_eq!(settings.preferred_play_option, PlayOption::Rcon);
    }

    #[test]
    fn test_not_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage");
        std::fs::write(&path, "not SQLite").unwrap();

        assert!(read(&path).is_err());
        assert!(storage(&[]).path().join("storage").exists());
        assert!(
            read(&storage(&[]).path().join("storage"))
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(test)]
mod wal_tests {
    use rusqlite::Connection;

    use super::read;

    #[test]
    fn test_reads_a_wal_database_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL);",
            )
            .unwrap();
        let password: Vec<u8> =
            r#""in the wal""#.encode_utf16().flat_map(u16::to_le_bytes).collect();
        writer
            .execute(
                "INSERT INTO ItemTable VALUES ('rconPassword', ?1)",
                [&password],
            )
            .unwrap();
        let files_before = files(dir.path());

        // The row is only in the WAL while the writer is open
        let imported = read(&path).unwrap();

        assert_eq!(imported.rcon_password.as_deref(), Some("in the wal"));
        assert_eq!(files(dir.path()), files_before);
        drop(writer);

        // Without a WAL, nothing appears beside it
        let files_after_close = files(dir.path());
        read(&path).unwrap();
        assert_eq!(files(dir.path()), files_after_close);
    }

    fn files(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}
