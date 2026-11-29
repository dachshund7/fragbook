//! Playing a demo in TF2: over RCON, or by copying the console command to paste, and what the
//! play history says of it
//!
//! The details view's play button runs the option the user last chose, and offers the other in
//! its menu. Choosing an option that can't run, RCON without a connection, still makes it the
//! preferred one, without running it.
//!
//! A play over RCON is recorded when TF2's answer says the demo started ([`started`]). TF2 runs
//! `playdemo` before it loads anything, so the answer comes at once: `Playing demo from <path>.`
//! once it has opened the file and read its header, or the error instead, such as
//! `CDemoFile::Open: couldn't open file <path> for reading.` or `<path> has invalid demo header
//! ID.` A copied command is recorded when it's copied.

use std::{
    fmt,
    time::{Duration, Instant},
};

use fragbook_core::plays::PlayStats;

use crate::format;

/// How the line TF2 prints for a demo it starts begins
const STARTED: &str = "Playing demo from ";

/// Why TF2 can't be sent commands over RCON while it isn't connected
pub const RCON_REQUIRED: &str = "RCON connection required";

/// A way of playing a demo
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayOption {
    /// Send `playdemo` to TF2 over RCON
    #[default]
    Rcon,
    /// Copy the `playdemo` command, to paste into TF2's console
    CopyCommand,
}

impl PlayOption {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rcon => "Play demo (RCON)",
            Self::CopyCommand => "Copy playdemo command",
        }
    }

    /// The option the menu offers when this one is preferred
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Rcon => Self::CopyCommand,
            Self::CopyCommand => Self::Rcon,
        }
    }

    /// Whether the option can run, given whether RCON is connected and free: not while a clip
    /// records, as playing would take TF2 off the clip
    #[must_use]
    pub const fn is_available(self, connected: bool) -> bool {
        match self {
            Self::Rcon => connected,
            Self::CopyCommand => true,
        }
    }

    /// Why the option can't run, for a tooltip, if it can't, given why RCON can't be used
    /// ([`Context::rcon_unavailable`])
    ///
    /// [`Context::rcon_unavailable`]: crate::screens::Context::rcon_unavailable
    #[must_use]
    pub const fn unavailable_reason(self, rcon: Option<&'static str>) -> Option<&'static str> {
        match self {
            Self::Rcon => rcon,
            Self::CopyCommand => None,
        }
    }

    /// The name of the option in the settings file
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Rcon => "rcon",
            Self::CopyCommand => "copyCommand",
        }
    }

    /// The option [`Self::key`] names
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        [Self::Rcon, Self::CopyCommand]
            .into_iter()
            .find(|option| option.key() == key)
    }
}

/// A demo path that TF2's console can't take
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandError {
    /// A quoted argument ends at the next `"`, and there's no escape for one
    /// (`CUtlBuffer::ParseToken`)
    Quote,
    /// The command buffer ends a command at a line break even inside quotes
    /// (`CCommandBuffer::GetNextCommandLength`), so the rest would run as commands of its own
    LineBreak,
    /// The command would be longer than the tokenizer takes: `CCommand::Tokenize` skips one of
    /// `COMMAND_MAX_LENGTH - 1` (511) bytes or more
    TooLong,
}

impl fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Quote => "TF2 can't play a demo whose path contains a \"",
            Self::LineBreak => "TF2 can't play a demo whose path contains a line break",
            Self::TooLong => "TF2 can't play a demo whose path is longer than 499 bytes",
        })
    }
}

impl std::error::Error for CommandError {}

/// The console command that plays the demo at `path`
///
/// # Errors
/// If TF2's console can't take the path
pub fn playdemo_command(path: &str) -> Result<String, CommandError> {
    /// The longest command TF2's console runs, in bytes
    const MAX_LEN: usize = 510;

    let command = format!("playdemo \"{path}\"");
    if path.contains('"') {
        Err(CommandError::Quote)
    } else if path.contains('\n') {
        Err(CommandError::LineBreak)
    } else if command.len() > MAX_LEN {
        Err(CommandError::TooLong)
    } else {
        Ok(command)
    }
}

/// Whether TF2's `answer` to a `playdemo` says the demo started. Only the line that says so
/// counts: an error TF2 might print that isn't known here then counts as not played, which a mark
/// puts right, rather than as played, which would hide the demo from `-has:played`. The path after
/// it isn't compared: each command has a connection of its own, so the answer is this one's, and
/// TF2 on Windows may print the path with other slashes.
#[must_use]
pub fn started(answer: &str) -> bool {
    answer.lines().any(|line| line.starts_with(STARTED))
}

/// Why TF2 didn't start a demo, from its `answer`, for "Could not play the demo: …"
#[must_use]
pub fn refusal(answer: &str) -> String {
    let answer = answer.trim();
    if answer.is_empty() {
        "TF2 didn't start it, and didn't say why".to_owned()
    } else {
        format!(
            "TF2 answered “{}”",
            answer.lines().collect::<Vec<_>>().join(" ")
        )
    }
}

/// What a library row's tooltip says of a demo's plays, at `now` (in seconds since the epoch):
/// "Played 3 days ago", "Played 4 times, last 3 days ago", "Marked as played", or `None` for a
/// demo not played
#[must_use]
pub fn played_text(stats: &PlayStats, now: i64) -> Option<String> {
    match (stats.count, stats.last) {
        (0, _) | (_, None) if stats.marked => Some("Marked as played".to_owned()),
        (0, _) | (_, None) => None,
        (1, Some(last)) => Some(format!("Played {}", ago(last, now))),
        (count, Some(last)) => Some(format!("Played {count} times, last {}", ago(last, now))),
    }
}

/// What the details view's "Played" row says, at `now`: "3 days ago", "3 days ago (4 times)",
/// "Marked as played", or "Never"
#[must_use]
pub fn played_value(stats: &PlayStats, now: i64) -> String {
    match (stats.count, stats.last) {
        (0, _) | (_, None) if stats.marked => "Marked as played".to_owned(),
        (0, _) | (_, None) => "Never".to_owned(),
        (1, Some(last)) => ago(last, now),
        (count, Some(last)) => format!("{} ({count} times)", ago(last, now)),
    }
}

/// What to say of a [`crate::request::Reply::PlayDemo`] that didn't play the demo or didn't
/// record the play, if it didn't
#[must_use]
pub(crate) fn play_failure(
    played: &Result<(), String>,
    recorded: Option<&Result<(), String>>,
) -> Option<String> {
    match (played, recorded) {
        (Err(error), _) => Some(format!("Could not play the demo: {error}")),
        (Ok(()), Some(Err(error))) => Some(format!(
            "Played, but the play couldn't be recorded: {error}"
        )),
        (Ok(()), Some(Ok(())) | None) => None,
    }
}

/// What to say of a [`crate::request::Reply::Marked`] that didn't mark every demo, if it didn't
#[must_use]
pub(crate) fn mark_failure(
    played: bool,
    result: &Result<Vec<crate::batch::Failure>, String>,
) -> Option<String> {
    let state = if played { "played" } else { "unplayed" };
    match result {
        Err(error) => Some(format!("Could not mark as {state}: {error}")),
        Ok(failures) => match failures.as_slice() {
            [] => None,
            [failure] => Some(format!(
                "Could not mark {} as {state}: {}",
                failure.name, failure.error
            )),
            [first, ..] => Some(format!(
                "Could not mark {} demos as {state}; {}: {}",
                failures.len(),
                first.name,
                first.error
            )),
        },
    }
}

fn ago(then: i64, now: i64) -> String {
    let seconds = |time: i64| u64::try_from(time).unwrap_or_default();
    format::time_ago(seconds(then), seconds(now))
}

/// What the play button shows
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayState {
    /// The preferred option's icon
    #[default]
    Ready,
    /// A spinner, with both buttons disabled
    Running,
    /// A check or a cross, for a while
    Done { succeeded: bool, until: Instant },
}

/// The play button of the details view
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayButton {
    state: PlayState,
}

impl PlayButton {
    /// How long the button shows how playing went
    pub const RESULT_DURATION: Duration = Duration::from_secs(2);

    #[must_use]
    pub const fn state(&self) -> PlayState {
        self.state
    }

    /// Whether the main button, which runs `preferred`, is enabled
    #[must_use]
    pub const fn is_enabled(&self, preferred: PlayOption, connected: bool) -> bool {
        !matches!(self.state, PlayState::Running) && preferred.is_available(connected)
    }

    /// Whether the menu with the other option is enabled
    #[must_use]
    pub const fn is_menu_enabled(&self) -> bool {
        !matches!(self.state, PlayState::Running)
    }

    /// A click on `option`, which the caller makes the preferred option whatever this returns. It
    /// returns whether the option is to run.
    pub const fn click(&mut self, option: PlayOption, connected: bool) -> bool {
        if matches!(self.state, PlayState::Running) || !option.is_available(connected) {
            return false;
        }

        self.state = PlayState::Running;
        true
    }

    /// The option clicked has run, at `now`
    pub fn finished(&mut self, succeeded: bool, now: Instant) {
        self.state = PlayState::Done {
            succeeded,
            until: now + Self::RESULT_DURATION,
        };
    }

    /// When [`Self::tick`] has something to do
    #[must_use]
    pub const fn next_change(&self) -> Option<Instant> {
        match self.state {
            PlayState::Done { until, .. } => Some(until),
            PlayState::Ready | PlayState::Running => None,
        }
    }

    /// Goes back to ready once the result has been shown long enough
    pub fn tick(&mut self, now: Instant) {
        if let PlayState::Done { until, .. } = self.state
            && now >= until
        {
            self.state = PlayState::Ready;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use fragbook_core::plays::PlayStats;

    use super::{
        CommandError, PlayButton, PlayOption, PlayState, mark_failure, playdemo_command,
        played_text, played_value, refusal, started,
    };
    use crate::batch::Failure;

    #[test]
    fn test_mark_failure() {
        assert_eq!(mark_failure(true, &Ok(Vec::new())), None);
        assert_eq!(
            mark_failure(false, &Err("no history".into())).as_deref(),
            Some("Could not mark as unplayed: no history")
        );
        let failure = |name: &str| Failure::of(&format!("/demos/{name}.dem"), "gone".into());
        assert_eq!(
            mark_failure(true, &Ok(vec![failure("a")])).as_deref(),
            Some("Could not mark a as played: gone")
        );
        assert_eq!(
            mark_failure(true, &Ok(vec![failure("a"), failure("b")])).as_deref(),
            Some("Could not mark 2 demos as played; a: gone")
        );
    }

    /// TF2's answers, as it gave them
    #[test]
    fn test_started() {
        assert!(started(
            "Playing demo from /home/x/.local/share/Steam/steamapps/common/Team Fortress 2/tf/\
            demos/2026-07-09_13-19-26.dem.\n"
        ));
        // Not a file
        assert!(!started(
            "CDemoFile::Open: couldn't open file /nonexistent.dem for reading.\n"
        ));
        // Not a demo
        assert!(!started(
            "/home/x/random.dem has invalid demo header ID.\nFailed to read demo header.\n"
        ));
        assert!(!started(""));
        // Beside what else it printed
        assert!(started("Disconnect\nPlaying demo from C:\\tf\\a.dem.\r\n"));
    }

    #[test]
    fn test_refusal() {
        assert_eq!(
            refusal("x.dem has invalid demo header ID.\nFailed to read demo header.\n"),
            "TF2 answered “x.dem has invalid demo header ID. Failed to read demo header.”"
        );
        assert_eq!(refusal(" \n"), "TF2 didn't start it, and didn't say why");
    }

    #[test]
    fn test_played_texts() {
        const NOW: i64 = 1_800_000_000;
        const DAY: i64 = 24 * 60 * 60;
        let played = |count, last| PlayStats {
            count,
            last: Some(last),
            marked: false,
        };
        let marked = PlayStats {
            marked: true,
            ..PlayStats::default()
        };

        assert_eq!(
            played_text(&played(1, NOW - 3 * DAY), NOW).as_deref(),
            Some("Played 3 days ago")
        );
        assert_eq!(
            played_text(&played(4, NOW - 3 * DAY), NOW).as_deref(),
            Some("Played 4 times, last 3 days ago")
        );
        assert_eq!(
            played_text(&marked, NOW).as_deref(),
            Some("Marked as played")
        );
        assert_eq!(played_text(&PlayStats::default(), NOW), None);

        assert_eq!(played_value(&played(1, NOW - 3 * DAY), NOW), "3 days ago");
        assert_eq!(
            played_value(&played(4, NOW - 3 * DAY), NOW),
            "3 days ago (4 times)"
        );
        assert_eq!(played_value(&marked, NOW), "Marked as played");
        assert_eq!(played_value(&PlayStats::default(), NOW), "Never");
        // Played, and marked since: the plays say more
        let both = PlayStats {
            marked: true,
            ..played(2, NOW)
        };
        assert_eq!(played_value(&both, NOW), "just now (2 times)");
    }

    #[test]
    fn test_playdemo_command() {
        assert_eq!(
            playdemo_command("/home/x/tf/demos/a b;c.dem").as_deref(),
            Ok(r#"playdemo "/home/x/tf/demos/a b;c.dem""#)
        );
        assert_eq!(playdemo_command(r#"/a"b.dem"#), Err(CommandError::Quote));
        assert_eq!(
            playdemo_command("/a\nquit\n.dem"),
            Err(CommandError::LineBreak)
        );
        // 499 bytes of path fit, 500 don't
        let path = format!("/{}.dem", "é".repeat(247));
        assert_eq!(path.len(), 499);
        assert!(playdemo_command(&path).is_ok());
        assert_eq!(
            playdemo_command(&format!("{path}x")),
            Err(CommandError::TooLong)
        );
    }

    #[test]
    fn test_unavailable_option_doesnt_run() {
        let mut button = PlayButton::default();

        assert!(!button.click(PlayOption::Rcon, false));
        assert_eq!(button.state(), PlayState::Ready);
        assert!(!button.is_enabled(PlayOption::Rcon, false));
        assert!(button.is_enabled(PlayOption::CopyCommand, false));
    }

    #[test]
    fn test_result_shows_for_two_seconds() {
        let mut button = PlayButton::default();
        let start = Instant::now();

        assert!(button.click(PlayOption::CopyCommand, false));
        // Nothing else runs meanwhile
        assert!(!button.click(PlayOption::CopyCommand, false));
        assert!(!button.is_menu_enabled());

        button.finished(false, start);
        assert!(button.is_enabled(PlayOption::CopyCommand, false));
        assert_eq!(button.next_change(), Some(start + Duration::from_secs(2)));

        button.tick(start + Duration::from_millis(1999));
        assert!(matches!(
            button.state(),
            PlayState::Done {
                succeeded: false,
                ..
            }
        ));
        button.tick(start + Duration::from_secs(2));
        assert_eq!(button.state(), PlayState::Ready);
    }

    #[test]
    fn test_a_new_run_isnt_cut_short() {
        let mut button = PlayButton::default();
        let start = Instant::now();
        button.click(PlayOption::Rcon, true);
        button.finished(true, start);

        button.click(PlayOption::Rcon, true);
        button.tick(start + Duration::from_secs(3));

        assert_eq!(button.state(), PlayState::Running);
    }

    #[test]
    fn test_option_keys() {
        for option in [PlayOption::Rcon, PlayOption::CopyCommand] {
            assert_eq!(PlayOption::from_key(option.key()), Some(option));
            assert_ne!(option.other(), option);
        }
        assert_eq!(PlayOption::from_key("RCON"), None);
    }
}
