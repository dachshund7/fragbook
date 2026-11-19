//! The window's size and whether it's maximized, kept between launches
//!
//! GTK 4 can't place windows, so only the size is kept. It lives in a file of its own, apart
//! from the settings, which hold the RCON password and are written with more care.

use std::{fs, io, path::PathBuf};

use fragbook_core::paths;
use gtk::prelude::*;
use serde_json::{Value, json};

fn path() -> Option<PathBuf> {
    let file_name = if cfg!(debug_assertions) {
        "window-state-dev.json"
    } else {
        "window-state.json"
    };

    paths::config_dir().ok().map(|dir| dir.join(file_name))
}

/// Gives `window` the size it had when it was last closed
pub fn restore(window: &impl IsA<gtk::Window>) {
    let Some(path) = path() else {
        return;
    };
    let state: Value = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            log::warn!("Could not read {}: {error}", path.display());
            Value::Null
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            log::warn!("Could not read {}: {error}", path.display());
            return;
        }
    };

    let dimension = |key| {
        state
            .get(key)
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value > 0)
    };
    if let (Some(width), Some(height)) = (dimension("width"), dimension("height")) {
        window.set_default_size(width, height);
    }
    if state.get("maximized").and_then(Value::as_bool) == Some(true) {
        window.maximize();
    }
}

/// Keeps the size of `window`, as it closes
pub fn save(window: &impl IsA<gtk::Window>) {
    let Some(path) = path() else {
        return;
    };
    // The default size follows the window's size while it isn't maximized
    let (width, height) = window.default_size();
    let state = json!({
        "width": width,
        "height": height,
        "maximized": window.is_maximized(),
    });

    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fragbook_core::write_atomically(&path, state.to_string().as_bytes()));
    if let Err(error) = written {
        log::warn!("Could not write {}: {error}", path.display());
    }
}
