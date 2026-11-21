//! The backend operations the screens ask for, as data, and what they return
//!
//! A screen's `update` returns [`Request`]s among its effects, [`Services::run`] runs them, and
//! the [`Reply`] goes back to the screen that asked as a message. Replies to loads carry the
//! generation of the request, so that a screen can drop those for a load it has since replaced:
//! on a multi-threaded runtime they can arrive in any order.
//!
//! [`Services::run`]: crate::services::Services::run

use std::sync::Arc;

use fragbook_core::{
    demo::{Demo, DemoEvent, analyser::GameSummary},
    search::Query,
};

use crate::{
    autocomplete::KnownValues,
    batch::Failure,
    list::{Listed, Sort},
    settings::SettingsChange,
};

/// A backend operation
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The library's demos that `query` finds, sorted
    Search {
        generation: u64,
        query: Query,
        sort: Sort,
    },
    /// Lists the library's folders, and brings the library up to date with them
    Scan,
    /// The values the search field completes, from the library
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
    /// The tags of the library's demos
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
    Search {
        generation: u64,
        result: Result<Listed, String>,
    },
    Scanned(Result<(), String>),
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
    /// Whether the request changed demos on disk, which every page showing them reads again. A
    /// batch may have changed some even if others failed.
    #[must_use]
    pub(crate) const fn changed_demos(&self) -> bool {
        match self {
            Self::TagsSet { result, .. }
            | Self::EventsSet { result, .. }
            | Self::Renamed { result, .. }
            | Self::Deleted { result, .. } => result.is_ok(),
            Self::Batch(_) => true,
            Self::Search { .. }
            | Self::Scanned(_)
            | Self::KnownValues { .. }
            | Self::Demo { .. }
            | Self::Details { .. }
            | Self::KnownTags(_)
            | Self::Rcon { .. }
            | Self::Settings(_) => false,
        }
    }
}

impl Request {
    /// The reply for this request when it couldn't run, for `error`, so that nothing waits for
    /// a reply that never comes
    #[must_use]
    pub fn failed(self, error: &str) -> Reply {
        let error = error.to_owned();
        match self {
            Self::Search { generation, .. } => Reply::Search {
                generation,
                result: Err(error),
            },
            Self::Scan => Reply::Scanned(Err(error)),
            Self::KnownValues { generation } => Reply::KnownValues {
                generation,
                values: KnownValues::default(),
            },
            Self::Demo { generation, .. } => Reply::Demo {
                generation,
                result: Err(error),
            },
            Self::Details { generation, .. } => Reply::Details {
                generation,
                result: Err(error),
            },
            Self::KnownTags => Reply::KnownTags(Vec::new()),
            Self::SetTags { path, .. } => Reply::TagsSet {
                path,
                result: Err(error),
            },
            Self::SetEvents { path, .. } => Reply::EventsSet {
                path,
                result: Err(error),
            },
            Self::Rename { path, new_path } => Reply::Renamed {
                path,
                new_path,
                result: Err(error),
            },
            Self::Delete { path, .. } => Reply::Deleted {
                path,
                result: Err(error),
            },
            Self::SetTagsOfEach(changes) => Reply::Batch(
                changes
                    .into_iter()
                    .map(|(path, _tags)| Failure::of(&path, error.clone()))
                    .collect(),
            ),
            Self::DeleteEach { paths, .. } => Reply::Batch(
                paths
                    .iter()
                    .map(|path| Failure::of(path, error.clone()))
                    .collect(),
            ),
            Self::Rcon { command } => Reply::Rcon {
                command,
                result: Err(error),
            },
            Self::Settings(_) => Reply::Settings(Err(error)),
        }
    }
}
