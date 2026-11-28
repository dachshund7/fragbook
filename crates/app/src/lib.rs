//! What Fragbook's native apps share above the backend: the logic of their screens that isn't
//! drawing, their settings, and the services the screens use
//!
//! The GTK app on Linux and the WinUI app on Windows put this crate's state on screen and pass it
//! what the user does, so that each behavior is written, and tested, once.
//!
//! Nothing here may panic on input: a panic in a UI's update kills the app. String code works on
//! byte offsets that it checks ([`text`]), and slicing with `[]` is linted.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

pub mod autocomplete;
pub mod batch;
pub mod bookmarks;
pub mod clip;
pub mod completion;
#[cfg(target_os = "linux")]
pub mod demoman_import;
pub mod describe;
pub mod format;
pub mod keys;
pub mod list;
pub mod picker;
pub mod play;
pub mod players;
pub mod progress;
pub mod query;
pub mod rcon_monitor;
pub mod rcon_setup;
pub mod request;
pub mod screens;
pub mod selection;
pub mod services;
pub mod settings;
pub mod tags;
pub mod text;
pub mod timeline;
pub mod validate;

#[cfg(test)]
mod tests;

/// The state of a checkbox that can be partly checked, such as one for a group
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriState {
    On,
    Off,
    /// Some of the group, not all
    Mixed,
}

impl TriState {
    /// On if all of `values` are, off if none are, else mixed. On for no values.
    pub fn of(values: impl IntoIterator<Item = bool>) -> Self {
        let (mut any_on, mut any_off) = (false, false);
        for value in values {
            any_on |= value;
            any_off |= !value;
        }

        match (any_on, any_off) {
            (true, true) => Self::Mixed,
            (false, true) => Self::Off,
            (_, false) => Self::On,
        }
    }
}
