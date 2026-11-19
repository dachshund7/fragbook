//! Where the native apps keep their files: the platform's per-user directories, each with a folder
//! named after the app ID
//!
//! These are the directories Tauri resolves for an app's identifier, with Fragbook's ID instead of
//! DemoMan's, so that the two apps share none of them:
//!
//! | Function       | Linux                      | Windows                    |
//! | -------------- | -------------------------- | -------------------------- |
//! | [`cache_dir`]  | `~/.cache/<ID>`            | `%LOCALAPPDATA%\<ID>`      |
//! | [`log_dir`]    | `~/.local/share/<ID>/logs` | `%LOCALAPPDATA%\<ID>\logs` |
//! | [`config_dir`] | `~/.config/<ID>`           | `%APPDATA%\<ID>`           |
//!
//! On Linux, the `XDG_*_HOME` variables take precedence over these defaults.
//!
//! The Tauri app keeps DemoMan's directories, through Tauri's path resolver.

use std::path::PathBuf;

/// The native apps' ID, which also names their `.desktop` file
pub const APP_ID: &str = "io.github.dachshund7.Fragbook";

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

    Ok(dir.join(APP_ID))
}

/// The directory for log files
///
/// # Errors
/// If the platform has no local data directory for the user
pub fn log_dir() -> Result<PathBuf, UnknownDir> {
    let dir = dirs::data_local_dir().ok_or(UnknownDir("local data"))?;

    Ok(dir.join(APP_ID).join("logs"))
}

/// The directory for settings
///
/// # Errors
/// If the platform has no configuration directory for the user
pub fn config_dir() -> Result<PathBuf, UnknownDir> {
    let dir = dirs::config_dir().ok_or(UnknownDir("configuration"))?;

    Ok(dir.join(APP_ID))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{APP_ID, cache_dir, config_dir, log_dir};

    #[test]
    fn test_dirs_are_named_after_the_app() {
        let cache_dir = cache_dir().unwrap();
        let log_dir = log_dir().unwrap();
        let config_dir = config_dir().unwrap();

        assert!(cache_dir.ends_with(APP_ID));
        assert!(log_dir.ends_with(Path::new(APP_ID).join("logs")));
        assert!(config_dir.ends_with(APP_ID));
        assert!(cache_dir.is_absolute() && log_dir.is_absolute() && config_dir.is_absolute());
    }
}
