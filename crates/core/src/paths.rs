//! Where the native apps keep their files: the platform's per-user directories, each with a folder
//! named `fragbook`
//!
//! These are the directories Tauri resolved for DemoMan's identifier, with Fragbook's name instead
//! of its ID, so that the two apps share none of them:
//!
//! | Function       | Linux                          | Windows                        |
//! | -------------- | ------------------------------ | ------------------------------ |
//! | [`cache_dir`]  | `~/.cache/fragbook`            | `%LOCALAPPDATA%\fragbook`      |
//! | [`data_dir`]   | `~/.local/share/fragbook`      | `%LOCALAPPDATA%\fragbook`      |
//! | [`log_dir`]    | `~/.local/share/fragbook/logs` | `%LOCALAPPDATA%\fragbook\logs` |
//! | [`config_dir`] | `~/.config/fragbook`           | `%APPDATA%\fragbook`           |
//!
//! On Linux, the `XDG_*_HOME` variables take precedence over these defaults.
//!
//! Debug builds keep files of their own beside a release's, as the library's and the play
//! history's databases here ([`library_db`], [`plays_db`]), so that a dev build and an installed
//! release don't use each other's.

use std::path::PathBuf;

/// The native apps' ID, which also names their `.desktop` file and icon
pub const APP_ID: &str = "io.github.dachshund7.Fragbook";

/// The name of the native apps' folder in each of the user's directories
const DIR_NAME: &str = "fragbook";

/// The platform has no such directory for the user, typically because `HOME` isn't set
#[derive(Debug, thiserror::Error)]
#[error("could not find the user's {0} directory")]
pub struct UnknownDir(&'static str);

/// The directory for caches, such as parsed demos
///
/// # Errors
/// If the platform has no cache directory for the user
pub fn cache_dir() -> Result<PathBuf, UnknownDir> {
    let dir = dirs::cache_dir().ok_or(UnknownDir("cache"))?;

    Ok(dir.join(DIR_NAME))
}

/// The directory for data that outlives the app, such as the library
///
/// # Errors
/// If the platform has no local data directory for the user
pub fn data_dir() -> Result<PathBuf, UnknownDir> {
    let dir = dirs::data_local_dir().ok_or(UnknownDir("local data"))?;

    Ok(dir.join(DIR_NAME))
}

/// The directory for log files
///
/// # Errors
/// If the platform has no local data directory for the user
pub fn log_dir() -> Result<PathBuf, UnknownDir> {
    Ok(data_dir()?.join("logs"))
}

/// The directory for settings
///
/// # Errors
/// If the platform has no configuration directory for the user
pub fn config_dir() -> Result<PathBuf, UnknownDir> {
    let dir = dirs::config_dir().ok_or(UnknownDir("configuration"))?;

    Ok(dir.join(DIR_NAME))
}

/// The library's database of this build, in [`data_dir`]: a debug build's is its own, as its
/// parsed-demo cache is, since each one's analysis would be another version to the other
///
/// # Errors
/// If the platform has no local data directory for the user
pub fn library_db() -> Result<PathBuf, UnknownDir> {
    let name = if cfg!(debug_assertions) {
        "library-dev.db"
    } else {
        "library.db"
    };

    Ok(data_dir()?.join(name))
}

/// The play history of this build, in [`data_dir`]: a debug build's is its own, so that plays
/// while testing stay out of the real one, the one file the app has that can't be made again
///
/// # Errors
/// If the platform has no local data directory for the user
pub fn plays_db() -> Result<PathBuf, UnknownDir> {
    let name = if cfg!(debug_assertions) {
        "plays-dev.db"
    } else {
        "plays.db"
    };

    Ok(data_dir()?.join(name))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{DIR_NAME, cache_dir, config_dir, data_dir, library_db, log_dir, plays_db};

    /// Tests are debug builds, which never open a release's databases
    #[cfg(debug_assertions)]
    #[test]
    fn test_debug_builds_have_databases_of_their_own() {
        let data_dir = data_dir().unwrap();

        assert_eq!(library_db().unwrap(), data_dir.join("library-dev.db"));
        assert_eq!(plays_db().unwrap(), data_dir.join("plays-dev.db"));
    }

    #[test]
    fn test_dirs_are_named_after_the_app() {
        let cache_dir = cache_dir().unwrap();
        let log_dir = log_dir().unwrap();
        let config_dir = config_dir().unwrap();
        let data_dir = data_dir().unwrap();

        assert!(cache_dir.ends_with(DIR_NAME));
        assert!(log_dir.ends_with(Path::new(DIR_NAME).join("logs")));
        assert!(config_dir.ends_with(DIR_NAME));
        assert!(data_dir.ends_with(DIR_NAME));
        assert!(log_dir.starts_with(&data_dir));
        assert!(cache_dir.is_absolute() && log_dir.is_absolute() && config_dir.is_absolute());
    }
}
