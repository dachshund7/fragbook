//! What the demo list's bottom bar says about background analysis
//!
//! The count shows only once demos have been left for a second: checking the demos of a folder
//! that was analyzed before takes a moment, and would only flash it. Until the first RCON ping
//! answers, nothing shows, since the pause then doesn't mean that TF2 is running.

use std::time::{Duration, Instant};

/// Why background analysis is paused, as the RCON monitor last had the backend confirm
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisPause {
    /// At startup, until the first ping over RCON answers
    WaitingForFirstPing,
    /// From a ping that TF2 answered until several in a row fail
    Tf2Running,
}

/// The bottom bar's analysis text, which shows once demos have been left for a while
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressDisplay {
    /// Whether demos are left to analyze
    busy: bool,
    /// `busy` as it was a second ago, changed only once it has stayed the same that long
    settled: bool,
    /// When `settled` takes `busy`'s value
    settles_at: Option<Instant>,
}

impl ProgressDisplay {
    /// How long demos must be left before the count shows
    pub const DELAY: Duration = Duration::from_secs(1);

    /// Background analysis is `enabled` and has `left` demos to go, as of `now`
    pub fn update(&mut self, enabled: bool, left: usize, now: Instant) {
        let busy = enabled && left > 0;
        if busy != self.busy {
            self.busy = busy;
            self.settles_at = Some(now + Self::DELAY);
        }
        self.tick(now);
    }

    /// When [`Self::tick`] has something to do
    #[must_use]
    pub const fn next_change(&self) -> Option<Instant> {
        self.settles_at
    }

    pub fn tick(&mut self, now: Instant) {
        if self.settles_at.is_some_and(|settles_at| now >= settles_at) {
            self.settled = self.busy;
            self.settles_at = None;
        }
    }

    /// The text to show, if any, with `left` demos to go
    #[must_use]
    pub fn text(&self, pause: Option<AnalysisPause>, left: usize) -> Option<String> {
        if !self.busy || !self.settled {
            return None;
        }

        match pause {
            Some(AnalysisPause::WaitingForFirstPing) => None,
            Some(AnalysisPause::Tf2Running) => Some("Analysis paused while TF2 is running".into()),
            None => Some(format!("Analyzing demos: {left} left")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{AnalysisPause, ProgressDisplay};

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn test_shows_after_a_second() {
        let start = Instant::now();
        let mut display = ProgressDisplay::default();

        display.update(true, 5, start);
        assert_eq!(display.text(None, 5), None);
        assert_eq!(display.next_change(), Some(start + ProgressDisplay::DELAY));

        display.tick(start + 999 * MS);
        assert_eq!(display.text(None, 5), None);
        display.tick(start + 1000 * MS);
        assert_eq!(
            display.text(None, 5).as_deref(),
            Some("Analyzing demos: 5 left")
        );
    }

    #[test]
    fn test_hides_at_once() {
        let start = Instant::now();
        let mut display = ProgressDisplay::default();
        display.update(true, 5, start);
        display.tick(start + 2000 * MS);

        display.update(true, 0, start + 2100 * MS);
        assert_eq!(display.text(None, 0), None);

        // Busy again within the second: it never settled as idle, so it shows at once
        display.update(true, 3, start + 2500 * MS);
        assert_eq!(
            display.text(None, 3).as_deref(),
            Some("Analyzing demos: 3 left")
        );
    }

    #[test]
    fn test_a_short_run_never_shows() {
        let start = Instant::now();
        let mut display = ProgressDisplay::default();

        display.update(true, 2, start);
        display.update(true, 0, start + 500 * MS);
        display.tick(start + 2000 * MS);

        assert_eq!(display.text(None, 0), None);
    }

    #[test]
    fn test_disabled_or_paused() {
        let start = Instant::now();
        let mut display = ProgressDisplay::default();
        display.update(false, 5, start);
        display.tick(start + 2000 * MS);
        assert_eq!(display.text(None, 5), None);

        display.update(true, 5, start + 2000 * MS);
        display.tick(start + 3000 * MS);
        assert_eq!(
            display.text(Some(AnalysisPause::Tf2Running), 5).as_deref(),
            Some("Analysis paused while TF2 is running")
        );
        assert_eq!(
            display.text(Some(AnalysisPause::WaitingForFirstPing), 5),
            None
        );
    }
}
