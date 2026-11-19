//! The native apps' log, written to stdout and to `logs.log` in the log directory
//!
//! Debug builds log at trace level and release builds at info, as the Tauri app does. Unlike it,
//! the file gets a UTC timestamp on each line and no colour codes, and it's set aside at startup
//! once it's grown past [`MAX_FILE_SIZE`], rather than deleted. Several instances can append to the
//! same file.
//!
//! The Tauri app logs through `tauri-plugin-log` instead, which also carries the frontend's
//! messages.

use std::{
    fs::{self, File},
    io,
    path::Path,
};

use fern::colors::{Color, ColoredLevelConfig};
use log::LevelFilter;
use time::OffsetDateTime;

const LEVEL_FILTER: LevelFilter = if cfg!(debug_assertions) {
    LevelFilter::Trace
} else {
    LevelFilter::Info
};

const FILE_NAME: &str = "logs.log";

/// The previous log, which a full one replaces
const OLD_FILE_NAME: &str = "logs.old.log";

/// The size past which the log is set aside at startup, as [`OLD_FILE_NAME`]
const MAX_FILE_SIZE: u64 = 1024 * 1024;

const COLORS: ColoredLevelConfig = ColoredLevelConfig {
    error: Color::Red,
    warn: Color::Yellow,
    debug: Color::Blue,
    info: Color::Green,
    trace: Color::BrightBlack,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not open the log file: {0}")]
    Io(#[from] io::Error),
    #[error("a logger is already installed")]
    AlreadyInstalled(#[from] log::SetLoggerError),
}

/// Installs the global logger, writing to stdout and to `logs.log` in `log_dir`, which is created
/// if needed
///
/// # Errors
/// If the log file can't be opened, or a logger is already installed
pub fn init(log_dir: &Path) -> Result<(), Error> {
    fs::create_dir_all(log_dir)?;
    let rotation = rotate(log_dir);
    let file = File::options()
        .create(true)
        .append(true)
        .open(log_dir.join(FILE_NAME))?;

    let stdout = fern::Dispatch::new()
        .format(|out, message, record| {
            out.finish(format_args!(
                "[{:^5}][{}] {}",
                COLORS.color(record.level()),
                record.target(),
                message
            ));
        })
        .chain(io::stdout());
    let file = fern::Dispatch::new()
        .format(|out, message, record| {
            out.finish(format_args!(
                "{} [{:^5}][{}] {}",
                timestamp(OffsetDateTime::now_utc()),
                record.level(),
                record.target(),
                message
            ));
        })
        .chain(file);

    fern::Dispatch::new()
        .level(LEVEL_FILTER)
        .chain(stdout)
        .chain(file)
        .apply()?;

    if let Err(error) = rotation {
        log::warn!("Could not set the full log file aside: {error}");
    }

    Ok(())
}

/// Moves the log file in `log_dir` to [`OLD_FILE_NAME`] if it's grown past [`MAX_FILE_SIZE`],
/// replacing the previous one. Another instance that still has it open goes on writing to the
/// old file.
fn rotate(log_dir: &Path) -> io::Result<()> {
    let path = log_dir.join(FILE_NAME);

    match fs::metadata(&path) {
        Ok(metadata) if metadata.len() > MAX_FILE_SIZE => {
            fs::rename(&path, log_dir.join(OLD_FILE_NAME))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// `time` as `2026-11-18 21:04:05.123Z`
fn timestamp(time: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}Z",
        time.year(),
        u8::from(time.month()),
        time.day(),
        time.hour(),
        time.minute(),
        time.second(),
        time.millisecond()
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use time::{Date, Month};

    use super::{FILE_NAME, MAX_FILE_SIZE, OLD_FILE_NAME, rotate, timestamp};

    #[test]
    fn test_timestamp() {
        let time = Date::from_calendar_date(2026, Month::November, 8)
            .unwrap()
            .with_hms_milli(7, 6, 5, 43)
            .unwrap()
            .assume_utc();

        assert_eq!(timestamp(time), "2026-11-08 07:06:05.043Z");
    }

    #[test]
    fn test_full_log_is_set_aside() {
        let log_dir = tempfile::tempdir().unwrap();
        let full_log = vec![b'x'; usize::try_from(MAX_FILE_SIZE).unwrap() + 1];
        fs::write(log_dir.path().join(FILE_NAME), &full_log).unwrap();
        fs::write(log_dir.path().join(OLD_FILE_NAME), "previous").unwrap();

        rotate(log_dir.path()).unwrap();

        assert!(!log_dir.path().join(FILE_NAME).exists());
        assert_eq!(
            fs::read(log_dir.path().join(OLD_FILE_NAME)).unwrap(),
            full_log
        );
    }

    #[test]
    fn test_log_within_its_size_stays() {
        let log_dir = tempfile::tempdir().unwrap();
        fs::write(log_dir.path().join(FILE_NAME), "a line").unwrap();

        rotate(log_dir.path()).unwrap();
        // Nothing to set aside
        rotate(tempfile::tempdir().unwrap().path()).unwrap();

        assert_eq!(
            fs::read_to_string(log_dir.path().join(FILE_NAME)).unwrap(),
            "a line"
        );
        assert!(!log_dir.path().join(OLD_FILE_NAME).exists());
    }
}
