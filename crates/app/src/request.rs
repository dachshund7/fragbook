//! The backend operations the screens ask for, as data, and what they return
//!
//! A screen's `update` returns [`Request`]s among its effects, [`Services::run`] runs them, and
//! the [`Reply`] goes back to the screen that asked as a message. Replies to loads carry the
//! generation of the request, so that a screen can drop those for a load it has since replaced:
//! on a multi-threaded runtime they can arrive in any order.
//!
//! [`Services::run`]: crate::services::Services::run

use std::{fmt, sync::Arc};

use fragbook_core::{
    demo::{Demo, FileStamp, analyzer::GameSummary},
    plays::{PlayMethod, PlayStats},
    search::Query,
};

use crate::{
    autocomplete::KnownValues,
    batch::Failure,
    bookmarks::EventEdit,
    clip::ClipResolution,
    list::{Listed, Sort},
    settings::SettingsChange,
    tags::TagChange,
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
    /// Turns tags of the demo on or off, as its sidecar has them then
    EditTags {
        path: String,
        changes: Vec<TagChange>,
    },
    /// Changes the demo's events, as its sidecar has them then
    EditEvents {
        path: String,
        edit: EventEdit,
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
    /// Turns the tags of each demo on or off, all at once
    EditTagsOfEach {
        paths: Vec<String>,
        changes: Vec<TagChange>,
    },
    /// Deletes each demo, all at once
    DeleteEach {
        paths: Vec<String>,
        trash: bool,
    },
    /// Sends a console command to TF2 over RCON
    Rcon {
        command: String,
    },
    /// Plays the demo at `path` in TF2 over RCON, and records the play if TF2 started it
    PlayDemo {
        path: String,
    },
    /// Records that the demo at `path` was played, as by copying its command
    RecordPlay {
        path: String,
        method: PlayMethod,
    },
    /// Marks the demos as played or unplayed, all at once
    MarkPlayed {
        paths: Vec<String>,
        played: bool,
    },
    /// What the play history knows of the demo at `path`
    PlayStats {
        generation: u64,
        path: String,
    },
    /// Changes the settings
    Settings(SettingsChange),
    /// Records ticks `start` to `end` of the demo at `path` to an MP4, in TF2 over RCON. The
    /// recording's status comes through [`Services::clip_status`], the reply only tells whether
    /// it started.
    ///
    /// [`Services::clip_status`]: crate::services::Services::clip_status
    RecordClip(ClipRequest),
    /// Cancels the recording that runs
    CancelClip,
}

/// A clip to record: ticks `start` to `end` of the demo at `path`, which the dialog kept to where
/// the demo plays to
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipRequest {
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub interval_per_tick: TickInterval,
    /// The player a SourceTV demo's clip follows, by their name at its start
    pub follow: Option<String>,
    pub resolution: ClipResolution,
}

/// A demo's `interval_per_tick`, compared by its bits, so that requests can be compared
#[derive(Clone, Copy, Debug)]
pub struct TickInterval(pub f32);

impl PartialEq for TickInterval {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for TickInterval {}

/// What a [`Request`] returned. Errors are their messages, which the screens show.
///
/// Its `Debug` is short, as the trace of every message shows it: the large values (a search's
/// list, a parse, what the library knows) are shown by their sizes.
#[derive(Clone)]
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
    /// The parse, with the stamp of the file it's of
    Details {
        generation: u64,
        result: Result<(Arc<GameSummary>, FileStamp), String>,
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
    /// `result` is whether the demo was deleted
    Deleted {
        path: String,
        result: Result<(), String>,
        /// What to tell the user when the demo was deleted but its sidecar couldn't be
        sidecar_kept: Option<String>,
    },
    /// The demos a [`Request::EditTagsOfEach`] or [`Request::DeleteEach`] failed for
    Batch(Vec<Failure>),
    Rcon {
        command: String,
        result: Result<String, String>,
    },
    /// Whether TF2 started the demo, and once it did, whether the play was recorded
    PlayDemo {
        path: String,
        played: Result<(), String>,
        recorded: Option<Result<(), String>>,
    },
    PlayRecorded {
        path: String,
        result: Result<(), String>,
    },
    /// The demos a [`Request::MarkPlayed`] couldn't read, or why it failed for all of them
    Marked {
        played: bool,
        result: Result<Vec<Failure>, String>,
    },
    PlayStats {
        generation: u64,
        result: Result<PlayStats, String>,
    },
    /// The settings after the change, or why it couldn't be saved
    Settings(Result<(), String>),
    /// Whether the recording started: how it goes comes through the clip's status
    ClipStarted(Result<(), String>),
    ClipCanceled,
}

impl fmt::Debug for Reply {
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per reply, which a split would only scatter"
    )]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// The error in full, or the value as `ok` sums it up
        fn short<T>(result: &Result<T, String>, ok: impl FnOnce(&T) -> String) -> String {
            match result {
                Ok(value) => format!("Ok({})", ok(value)),
                Err(error) => format!("Err({error:?})"),
            }
        }
        match self {
            Self::Search { generation, result } => f
                .debug_struct("Search")
                .field("generation", generation)
                .field(
                    "result",
                    &format_args!(
                        "{}",
                        short(result, |listed| format!(
                            "{} demos, {} unanalyzed, {} failed{}",
                            listed.demos.len(),
                            listed.unanalyzed,
                            listed.failed,
                            listed
                                .plays_error
                                .as_ref()
                                .map_or_else(String::new, |error| format!(
                                    ", plays unread: {error}"
                                ))
                        ))
                    ),
                )
                .finish(),
            Self::Scanned(result) => f.debug_tuple("Scanned").field(result).finish(),
            Self::KnownValues { generation, .. } => f
                .debug_struct("KnownValues")
                .field("generation", generation)
                .finish_non_exhaustive(),
            Self::Demo { generation, result } => f
                .debug_struct("Demo")
                .field("generation", generation)
                .field(
                    "result",
                    &format_args!("{}", short(result, |demo| format!("{:?}", demo.path))),
                )
                .finish(),
            Self::Details { generation, result } => f
                .debug_struct("Details")
                .field("generation", generation)
                .field(
                    "result",
                    &format_args!("{}", short(result, |_summary| "..".to_owned())),
                )
                .finish(),
            Self::KnownTags(tags) => f
                .debug_tuple("KnownTags")
                .field(&format_args!("{} tags", tags.len()))
                .finish(),
            Self::TagsSet { path, result } => f
                .debug_struct("TagsSet")
                .field("path", path)
                .field("result", result)
                .finish(),
            Self::EventsSet { path, result } => f
                .debug_struct("EventsSet")
                .field("path", path)
                .field("result", result)
                .finish(),
            Self::Renamed {
                path,
                new_path,
                result,
            } => f
                .debug_struct("Renamed")
                .field("path", path)
                .field("new_path", new_path)
                .field("result", result)
                .finish(),
            Self::Deleted {
                path,
                result,
                sidecar_kept,
            } => f
                .debug_struct("Deleted")
                .field("path", path)
                .field("result", result)
                .field("sidecar_kept", sidecar_kept)
                .finish(),
            Self::Batch(failures) => f
                .debug_tuple("Batch")
                .field(&format_args!("{} failed", failures.len()))
                .finish(),
            Self::Rcon { command, result } => f
                .debug_struct("Rcon")
                .field("command", command)
                .field(
                    "result",
                    &format_args!(
                        "{}",
                        short(result, |answer| format!("{} bytes", answer.len()))
                    ),
                )
                .finish(),
            Self::PlayDemo {
                path,
                played,
                recorded,
            } => f
                .debug_struct("PlayDemo")
                .field("path", path)
                .field("played", played)
                .field("recorded", recorded)
                .finish(),
            Self::PlayRecorded { path, result } => f
                .debug_struct("PlayRecorded")
                .field("path", path)
                .field("result", result)
                .finish(),
            Self::Marked { played, result } => f
                .debug_struct("Marked")
                .field("played", played)
                .field(
                    "result",
                    &format_args!(
                        "{}",
                        short(result, |failures| format!("{} failed", failures.len()))
                    ),
                )
                .finish(),
            Self::PlayStats { generation, result } => f
                .debug_struct("PlayStats")
                .field("generation", generation)
                .field("result", result)
                .finish(),
            Self::Settings(result) => f.debug_tuple("Settings").field(result).finish(),
            Self::ClipStarted(result) => f.debug_tuple("ClipStarted").field(result).finish(),
            Self::ClipCanceled => f.write_str("ClipCanceled"),
        }
    }
}

impl Reply {
    /// Whether the request changed demos on disk, which every page showing them reads again. A
    /// batch may have changed some even if others failed. Plays change no demo: the play
    /// history's revision tells the pages.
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
            | Self::PlayDemo { .. }
            | Self::PlayRecorded { .. }
            | Self::Marked { .. }
            | Self::PlayStats { .. }
            | Self::Settings(_)
            | Self::ClipStarted(_)
            | Self::ClipCanceled => false,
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
            Self::EditTags { path, .. } => Reply::TagsSet {
                path,
                result: Err(error),
            },
            Self::EditEvents { path, .. } => Reply::EventsSet {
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
                sidecar_kept: None,
            },
            Self::EditTagsOfEach { paths, .. } | Self::DeleteEach { paths, .. } => Reply::Batch(
                paths
                    .iter()
                    .map(|path| Failure::of(path, error.clone()))
                    .collect(),
            ),
            Self::Rcon { command } => Reply::Rcon {
                command,
                result: Err(error),
            },
            Self::PlayDemo { path } => Reply::PlayDemo {
                path,
                played: Err(error),
                recorded: None,
            },
            Self::RecordPlay { path, .. } => Reply::PlayRecorded {
                path,
                result: Err(error),
            },
            Self::MarkPlayed { played, .. } => Reply::Marked {
                played,
                result: Err(error),
            },
            Self::PlayStats { generation, .. } => Reply::PlayStats {
                generation,
                result: Err(error),
            },
            Self::Settings(_) => Reply::Settings(Err(error)),
            Self::RecordClip(_) => Reply::ClipStarted(Err(error)),
            Self::CancelClip => Reply::ClipCanceled,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::UNIX_EPOCH};

    use fragbook_core::demo::{FileStamp, analyzer::GameSummary};

    use super::Reply;
    use crate::{
        list::Listed,
        selection::tests::{demo, listed},
    };

    #[test]
    fn test_debug_is_short() {
        let search = Reply::Search {
            generation: 3,
            result: Ok(Listed {
                demos: listed([demo("a", 1, &[]), demo("b", 1, &[])]).into(),
                unanalyzed: 1,
                failed: 0,
                plays_error: None,
            }),
        };
        assert_eq!(
            format!("{search:?}"),
            "Search { generation: 3, result: Ok(2 demos, 1 unanalyzed, 0 failed) }"
        );
        let details = Reply::Details {
            generation: 1,
            result: Ok((
                Arc::new(GameSummary::default()),
                FileStamp {
                    modified_time: UNIX_EPOCH,
                    file_size: 0,
                },
            )),
        };
        assert_eq!(
            format!("{details:?}"),
            "Details { generation: 1, result: Ok(..) }"
        );
        // Errors in full
        let failed = Reply::Details {
            generation: 2,
            result: Err("no".into()),
        };
        assert_eq!(
            format!("{failed:?}"),
            r#"Details { generation: 2, result: Err("no") }"#
        );
    }
}
