//! `logging::init` installs the process's global logger, so it's tested in a binary of its own

use std::fs;

use fragbook_core::logging;

#[test]
fn test_init_writes_to_the_log_file() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("logs");

    logging::init(&log_dir).unwrap();
    log::info!(target: "test", "a message");
    log::logger().flush();

    let log = fs::read_to_string(log_dir.join("logs.log")).unwrap();
    let line = log.lines().last().unwrap();
    // Without colour codes, after a timestamp such as `2026-11-18 21:04:05.123Z`
    assert!(line.ends_with("Z [INFO ][test] a message"), "{line}");
    assert!(matches!(
        logging::init(&log_dir),
        Err(logging::Error::AlreadyInstalled(_))
    ));
}
