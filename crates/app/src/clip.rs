//! Recording a clip of a demo to an MP4 (`fragbook_core::clip`, on Linux): the clip's default
//! range around what it starts from, the dialog's checks, and how a recording is going, as the
//! pages show it
//!
//! A recording's status goes through a watch from the services, not a reply, so that a page
//! closed meanwhile doesn't lose how it ended: the app tells of the end itself.

pub use fragbook_core::clip::{
    FPS, MAX_FRAMES, can_follow, earliest_start, expected_frames as frames, follow_problem,
};
use fragbook_core::{
    clip::{clip_seconds, seconds_to_ticks},
    demo::analyzer::{GameSummary, Highlight, PlayerSummary, UserId},
};

use crate::{players, timeline};

/// Why TF2 isn't sent the user's commands while a clip records: they'd take it off the clip
pub const RECORDING: &str = "A clip is being recorded";

/// Why TF2 isn't sent the user's commands while another of Fragbook's windows records
pub const RECORDING_ELSEWHERE: &str = "A clip is being recorded in another Fragbook window";

/// Why the demo a clip records from isn't renamed or deleted meanwhile: TF2 plays it through a
/// link to its path
pub const RECORDING_FROM: &str = "A clip is being recorded from this demo";

/// How far before the demo's last tick a clip ends: TF2 may stop a demo before it runs the
/// `.vdm`'s actions of its last ticks, as it handles the demo's end as soon as it's next (to be
/// checked by hand), which would leave the clip's end commands unrun
pub const END_MARGIN: u32 = 3;

/// The last tick a clip of a demo that plays to `last_tick` can end at
#[must_use]
pub const fn playable_end(last_tick: u32) -> u32 {
    last_tick.saturating_sub(END_MARGIN)
}

/// What a clip starts from, which decides how much it takes in before and after its tick
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Around {
    /// A kill: 5 s before it, to see it coming, and 3 s after
    Kill,
    /// A bookmark, a killstreak or another highlight: 10 s before, as TF2 bookmarks after the
    /// play, and 2 s after
    Moment,
}

/// The ticks of a clip around `tick`, kept to the demo as it plays, which ends at `last_tick`, and
/// starting no earlier than [`earliest_start`]
#[must_use]
pub fn default_range(
    tick: u32,
    around: Around,
    last_tick: u32,
    interval_per_tick: f32,
) -> (u32, u32) {
    let (before, after) = match around {
        Around::Kill => (5.0, 3.0),
        Around::Moment => (10.0, 2.0),
    };
    let ticks = |seconds: f64| seconds_to_ticks(seconds, interval_per_tick);
    let last_tick = playable_end(last_tick);
    let tick = tick.min(last_tick);
    let start = tick
        .saturating_sub(ticks(before))
        .max(earliest_start(interval_per_tick));
    let mut end = tick.saturating_add(ticks(after)).min(last_tick);
    // Something before the earliest start: as long a clip from there
    if end <= start {
        end = start.saturating_add(ticks(before + after)).min(last_tick);
    }
    (start.min(end), end)
}

/// The ticks of a clip of the demo's first 10 seconds it can record, from [`earliest_start`], for
/// a clip from nothing in particular
#[must_use]
pub fn opening_range(last_tick: u32, interval_per_tick: f32) -> (u32, u32) {
    let last_tick = playable_end(last_tick);
    let start = earliest_start(interval_per_tick);
    let end = start
        .saturating_add(seconds_to_ticks(10.0, interval_per_tick))
        .min(last_tick);
    (start.min(end), end)
}

/// What's wrong with a clip's fields, for a demo that plays to `last_tick`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldErrors {
    pub start: Option<&'static str>,
    pub end: Option<&'static str>,
}

fn parse_tick(text: &str) -> Result<u32, &'static str> {
    text.trim()
        .parse()
        .map_err(|_error| "The tick must be a whole number")
}

/// Checks a clip's start and end ticks, as typed, against the demo, which plays to `last_tick`
///
/// # Errors
/// What's wrong with each field
pub fn validate(
    start: &str,
    end: &str,
    last_tick: u32,
    interval_per_tick: f32,
) -> Result<(u32, u32), FieldErrors> {
    let last_tick = playable_end(last_tick);
    let earliest = earliest_start(interval_per_tick);
    let start = parse_tick(start).and_then(|start| {
        if start >= last_tick {
            Err("The demo ends before this")
        } else if start < earliest {
            Err("Clips start 4 s into the demo at the earliest, once TF2 has loaded it")
        } else {
            Ok(start)
        }
    });
    let end = parse_tick(end).and_then(|end| {
        if end > last_tick {
            Err("The demo ends before this")
        } else {
            Ok(end)
        }
    });
    match (start, end) {
        (Ok(start), Ok(end)) => {
            let frames = frames(start, end, interval_per_tick);
            let error = if end <= start {
                Some("The clip must end after it starts")
            } else if frames == 0 {
                // A tick of a demo of more than 120 ticks a second, as the recording refuses
                Some("The clip must be at least a frame long")
            } else if frames > MAX_FRAMES {
                Some("The clip can be at most 2 minutes 46 seconds long")
            } else {
                None
            };
            match error {
                Some(error) => Err(FieldErrors {
                    start: None,
                    end: Some(error),
                }),
                None => Ok((start, end)),
            }
        }
        (start, end) => Err(FieldErrors {
            start: start.err(),
            end: end.err(),
        }),
    }
}

/// The name the player `user_id` had at `tick`, as `spec_player` takes it: their first, as each
/// name change up to then left it. The analyzer has one for each change the player info shows, as
/// TF2's names are, a reconnect under another name too, whose player had another user ID before,
/// in the highlights of then too.
#[must_use]
pub fn name_at(summary: &GameSummary, user_id: UserId, tick: u32) -> Option<String> {
    let user_id = timeline::player_of(user_id, &summary.aliases);
    let player = summary
        .players
        .iter()
        .find(|player| player.user_id == user_id)?;
    let mut name = player.names.first().unwrap_or(&player.name).clone();
    for highlight in &summary.highlights {
        if u32::from(highlight.tick) > tick {
            break;
        }
        if let Highlight::NameChange { player, new, .. } = &highlight.event
            && timeline::is_same_player(user_id, player, &summary.aliases)
        {
            name.clone_from(new);
        }
    }
    Some(name)
}

/// Whether a SourceTV clip can follow `player`: one who was on a team, not a spectator
fn can_be_followed(player: &PlayerSummary) -> bool {
    player.time_on_team.iter().any(|&ticks| ticks > 0)
}

/// Whether [`follow_choices`] offers the player `user_id`: not a spectator, nor the world or the
/// console, which a highlight can name
#[must_use]
pub fn is_followable(summary: &GameSummary, user_id: UserId) -> bool {
    summary
        .players
        .iter()
        .any(|player| player.user_id == user_id && can_be_followed(player))
}

/// What a SourceTV clip can follow, as its dialog offers them: SourceTV's camera (none), then the
/// players who were on a team, sorted by name
#[must_use]
pub fn follow_choices(summary: &GameSummary) -> Vec<(String, Option<UserId>)> {
    let mut players: Vec<&PlayerSummary> = summary
        .players
        .iter()
        .filter(|player| can_be_followed(player))
        .collect();
    players.sort_by_cached_key(|player| players::name_order(player));
    std::iter::once(("SourceTV's camera".to_owned(), None))
        .chain(
            players
                .into_iter()
                .map(|player| (player.name.clone(), Some(player.user_id))),
        )
        .collect()
}

/// How large a clip's video is: TF2 records at its window's size, and the encoder can scale the
/// frames down, for a smaller file. That doesn't make recording faster, as TF2 writes the frames
/// slower than x264 encodes them, even at 4K. The clip dialog remembers the last one picked, as
/// the `clipResolution` setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipResolution {
    /// TF2's window's
    #[default]
    Window,
    /// At most 1080 rows, keeping the window's shape
    P1080,
    /// At most 720 rows
    P720,
}

impl ClipResolution {
    /// In the order the dialog offers them
    pub const ALL: [Self; 3] = [Self::Window, Self::P1080, Self::P720];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Window => "TF2's window size",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
        }
    }

    /// The most rows the video has, none for the window's
    #[must_use]
    pub const fn max_height(self) -> Option<u32> {
        match self {
            Self::Window => None,
            Self::P1080 => Some(1080),
            Self::P720 => Some(720),
        }
    }

    /// Its value in the settings file
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|resolution| resolution.key() == key)
    }
}

/// The length of a clip, as the dialog shows it: `8.0 s`
#[must_use]
pub fn length_text(start: u32, end: u32, interval_per_tick: f32) -> String {
    let seconds = clip_seconds(start, end, interval_per_tick);
    format!("{seconds:.1} s")
}

/// How a recording is going
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ClipState {
    /// None has run
    #[default]
    Idle,
    /// TF2 loads the demo and skips to the clip
    Starting,
    /// `frames` of the `expected` are in
    Recording {
        frames: u32,
        expected: u32,
    },
    /// The clip is being made from the frames
    Encoding,
    /// Canceled, while TF2 is let go
    Canceling,
    /// The clip is at this path
    Saved(String),
    Canceled,
    /// Why it failed
    Failed(String),
}

impl ClipState {
    /// Whether a recording runs
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Recording { .. } | Self::Encoding | Self::Canceling
        )
    }

    /// Whether it can be canceled: it runs, and wasn't canceled already
    #[must_use]
    pub const fn can_cancel(&self) -> bool {
        self.is_running() && !matches!(self, Self::Canceling)
    }

    /// Whether it has ended
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        matches!(self, Self::Saved(_) | Self::Canceled | Self::Failed(_))
    }
}

/// The recording that runs, or ran last
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipStatus {
    /// Goes up with each recording, so that the end of one is told once
    pub generation: u64,
    /// The demo it's of
    pub demo: String,
    pub state: ClipState,
    /// Whether TF2 sleeps while unfocused (`engine_no_focus_sleep`), which slows a recording in
    /// the background
    pub slow_in_background: bool,
}

impl ClipStatus {
    /// Whether a recording of the demo at `path` runs
    #[must_use]
    pub fn is_recording(&self, path: &str) -> bool {
        self.state.is_running() && self.demo == path
    }

    /// What the demo's page says of the recording, while one runs
    #[must_use]
    pub fn progress_text(&self) -> Option<String> {
        let text = match &self.state {
            ClipState::Starting => "Skipping ahead…".into(),
            ClipState::Recording { frames, expected } => {
                let percent = u64::from(*frames) * 100 / u64::from((*expected).max(1));
                format!("Recording… {}%", percent.min(100))
            }
            ClipState::Encoding => "Saving the clip…".into(),
            ClipState::Canceling => "Canceling…".into(),
            ClipState::Idle | ClipState::Saved(_) | ClipState::Canceled | ClipState::Failed(_) => {
                return None;
            }
        };
        Some(text)
    }

    /// The fraction recorded, for a progress bar
    #[must_use]
    pub fn fraction(&self) -> Option<f64> {
        match self.state {
            ClipState::Recording { frames, expected } => {
                Some((f64::from(frames) / f64::from(expected.max(1))).min(1.0))
            }
            ClipState::Encoding => Some(1.0),
            _ => None,
        }
    }

    /// The hint shown while it records, if TF2 will be slow in the background
    #[must_use]
    pub const fn hint(&self) -> Option<&'static str> {
        if self.slow_in_background && self.state.is_running() {
            Some(
                "TF2 records slowly while it isn't focused. Typing engine_no_focus_sleep 0 in its \
                 console stops that.",
            )
        } else {
            None
        }
    }
}

/// Why a clip couldn't be recorded, as the toast says it
#[must_use]
pub fn failure_text(error: &str) -> String {
    format!("Could not record the clip: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_range() {
        // 66.67 ticks a second
        assert_eq!(default_range(2000, Around::Kill, 9107, 0.015), (1667, 2200));
        assert_eq!(
            default_range(2000, Around::Moment, 9107, 0.015),
            (1333, 2133)
        );
        // Kept to the demo
        assert_eq!(default_range(100, Around::Kill, 9107, 0.015), (266, 300));
        // Before the earliest start: a clip as long, from there
        assert_eq!(default_range(30, Around::Kill, 9107, 0.015), (266, 799));
        assert_eq!(default_range(9100, Around::Kill, 9107, 0.015), (8767, 9104));
        // A tick past the end, as the header's can be
        assert_eq!(
            default_range(10_050, Around::Kill, 9107, 0.015),
            (8771, 9104)
        );
        let (start, end) = default_range(0, Around::Kill, 0, 0.015);
        assert!(start <= end);
    }

    #[test]
    fn test_opening_range() {
        assert_eq!(opening_range(9107, 0.015), (266, 933));
    }

    #[test]
    fn test_validate() {
        assert_eq!(validate("312", " 845 ", 9107, 0.015), Ok((312, 845)));
        // Short of the demo's last ticks
        assert_eq!(validate("312", "9104", 9107, 0.015), Ok((312, 9104)));
        assert!(validate("312", "9105", 9107, 0.015).is_err());
        // 9,999 frames, the most
        assert_eq!(validate("300", "11410", 20_000, 0.015), Ok((300, 11410)));
        assert_eq!(
            validate("265", "668", 9107, 0.015).unwrap_err().start,
            Some("Clips start 4 s into the demo at the earliest, once TF2 has loaded it")
        );
        assert_eq!(
            validate("300", "11500", 20_000, 0.015).map(|_| ()),
            Err(FieldErrors {
                start: None,
                end: Some("The clip can be at most 2 minutes 46 seconds long"),
            })
        );
        assert_eq!(
            validate("845", "312", 9107, 0.015),
            Err(FieldErrors {
                start: None,
                end: Some("The clip must end after it starts"),
            })
        );
        assert_eq!(
            validate("x", "9200", 9107, 0.015),
            Err(FieldErrors {
                start: Some("The tick must be a whole number"),
                end: Some("The demo ends before this"),
            })
        );
        assert_eq!(
            validate("9107", "9107", 9107, 0.015).unwrap_err().start,
            Some("The demo ends before this")
        );
        // A tick is a frame at 66.67 ticks a second, and none at 200
        assert_eq!(validate("300", "301", 9107, 0.015), Ok((300, 301)));
        assert_eq!(
            validate("800", "801", 20_000, 0.005).unwrap_err().end,
            Some("The clip must be at least a frame long")
        );
        assert_eq!(length_text(312, 845, 0.015), "8.0 s");
    }

    #[test]
    fn test_resolution_keys() {
        for resolution in ClipResolution::ALL {
            assert_eq!(ClipResolution::from_key(resolution.key()), Some(resolution));
        }
        assert_eq!(ClipResolution::from_key("1080P"), None);
        assert_eq!(ClipResolution::P1080.max_height(), Some(1080));
        assert_eq!(ClipResolution::default().max_height(), None);
    }

    #[test]
    fn test_status_texts() {
        let mut status = ClipStatus {
            generation: 1,
            demo: "/d/a.dem".into(),
            state: ClipState::Starting,
            slow_in_background: true,
        };
        assert!(status.is_recording("/d/a.dem"));
        assert!(!status.is_recording("/d/b.dem"));
        assert_eq!(status.progress_text().as_deref(), Some("Skipping ahead…"));
        assert!(status.hint().is_some());
        status.state = ClipState::Recording {
            frames: 120,
            expected: 480,
        };
        assert_eq!(status.progress_text().as_deref(), Some("Recording… 25%"));
        assert_eq!(status.fraction(), Some(0.25));
        assert!(status.state.can_cancel());
        status.state = ClipState::Canceling;
        assert_eq!(status.progress_text().as_deref(), Some("Canceling…"));
        assert!(status.is_recording("/d/a.dem"));
        assert!(!status.state.can_cancel());
        status.state = ClipState::Saved("/v/a-1.mp4".into());
        assert_eq!(status.progress_text(), None);
        assert_eq!(status.hint(), None);
        assert!(!status.is_recording("/d/a.dem"));
    }
}
