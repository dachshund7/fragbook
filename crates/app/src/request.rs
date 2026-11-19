//! The backend operations the screens ask for, as data, and what they return
//!
//! A screen's `update` returns [`Request`]s among its effects, [`Services::run`] runs them, and
//! the [`Reply`] goes back to the screen that asked as a message. Replies to loads carry the
//! generation of the request, so that a screen can drop those for a load it has since replaced:
//! on a multi-threaded runtime they can arrive in any order.
//!
//! [`Services::run`]: crate::services::Services::run

use std::sync::Arc;

use fragbook_core::demo::{Demo, DemoEvent, Filter, analyser::GameSummary};

use crate::{autocomplete::KnownValues, batch::Failure, list::Sort, settings::SettingsChange};

/// A backend operation
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The demos of the folder at `dir` that pass `filters`, sorted
    Demos {
        generation: u64,
        dir: String,
        sort: Sort,
        filters: Vec<Filter>,
    },
    /// The values the search field completes, from every demo listed so far
    KnownValues {
        generation: u64,
    },
    /// The demo at `path`, read from its header and sidecar
    Demo {
        generation: u64,
        path: String,
    },
    /// The full parse of the demo at `path`
    Details {
        generation: u64,
        path: String,
    },
    /// The tags of every demo listed so far
    KnownTags,
    SetTags {
        path: String,
        tags: Vec<String>,
    },
    SetEvents {
        path: String,
        events: Vec<DemoEvent>,
    },
    Rename {
        path: String,
        new_path: String,
    },
    /// Deletes the demo, or moves it to the trash if `trash`
    Delete {
        path: String,
        trash: bool,
    },
    /// Gives each demo its tags, all at once
    SetTagsOfEach(Vec<(String, Vec<String>)>),
    /// Deletes each demo, all at once
    DeleteEach {
        paths: Vec<String>,
        trash: bool,
    },
    /// Sends a console command to TF2 over RCON
    Rcon {
        command: String,
    },
    /// Changes the settings
    Settings(SettingsChange),
}

/// What a [`Request`] returned. Errors are their messages, which the screens show.
#[derive(Clone, Debug)]
pub enum Reply {
    Demos {
        generation: u64,
        result: Result<Arc<[Arc<Demo>]>, String>,
    },
    KnownValues {
        generation: u64,
        values: KnownValues,
    },
    Demo {
        generation: u64,
        result: Result<Arc<Demo>, String>,
    },
    Details {
        generation: u64,
        result: Result<Arc<GameSummary>, String>,
    },
    KnownTags(Vec<String>),
    TagsSet {
        path: String,
        result: Result<(), String>,
    },
    EventsSet {
        path: String,
        result: Result<(), String>,
    },
    Renamed {
        path: String,
        new_path: String,
        result: Result<(), String>,
    },
    Deleted {
        path: String,
        result: Result<(), String>,
    },
    /// The demos a [`Request::SetTagsOfEach`] or [`Request::DeleteEach`] failed for
    Batch(Vec<Failure>),
    Rcon {
        command: String,
        result: Result<String, String>,
    },
    /// The settings after the change, or why it couldn't be saved
    Settings(Result<(), String>),
}

impl Reply {
    /// Whether this reply changed demos on disk, so that the lists showing them must refresh
    #[must_use]
    pub fn changed_demos(&self) -> bool {
        match self {
            Self::TagsSet { result, .. }
            | Self::EventsSet { result, .. }
            | Self::Renamed { result, .. }
            | Self::Deleted { result, .. } => result.is_ok(),
            // Even if some failed, the others changed
            Self::Batch(_) => true,
            _ => false,
        }
    }
}
