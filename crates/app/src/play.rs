//! Playing a demo in TF2: over RCON, or by copying the console command to paste
//!
//! The details view's play button runs the option the user last chose, and offers the other in
//! its menu. Choosing an option that can't run, RCON without a connection, still makes it the
//! preferred one, without running it.

use std::{
    fmt,
    time::{Duration, Instant},
};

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

    /// Whether the option can run, given whether RCON is connected
    #[must_use]
    pub const fn is_available(self, connected: bool) -> bool {
        match self {
            Self::Rcon => connected,
            Self::CopyCommand => true,
        }
    }

    /// Why the option can't run, for a tooltip, if it can't
    #[must_use]
    pub const fn unavailable_reason(self, connected: bool) -> Option<&'static str> {
        if self.is_available(connected) {
            None
        } else {
            Some("RCON connection required")
        }
    }

    /// The name of the option in the settings file
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Rcon => "rcon",
            Self::CopyCommand => "copyCommand",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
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
    /// returns the option to run, if it can run.
    pub const fn click(&mut self, option: PlayOption, connected: bool) -> Option<PlayOption> {
        if matches!(self.state, PlayState::Running) || !option.is_available(connected) {
            return None;
        }

        self.state = PlayState::Running;
        Some(option)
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

    use super::{CommandError, PlayButton, PlayOption, PlayState, playdemo_command};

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

        assert_eq!(button.click(PlayOption::Rcon, false), None);
        assert_eq!(button.state(), PlayState::Ready);
        assert!(!button.is_enabled(PlayOption::Rcon, false));
        assert!(button.is_enabled(PlayOption::CopyCommand, false));
    }

    #[test]
    fn test_result_shows_for_two_seconds() {
        let mut button = PlayButton::default();
        let start = Instant::now();

        assert_eq!(
            button.click(PlayOption::CopyCommand, false),
            Some(PlayOption::CopyCommand)
        );
        // Nothing else runs meanwhile
        assert_eq!(button.click(PlayOption::CopyCommand, false), None);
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
