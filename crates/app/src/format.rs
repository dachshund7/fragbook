//! Numbers as the UIs show them
//!
//! Absolute dates aren't here: their format follows the platform's locale, so each UI formats
//! them with its toolkit (`glib::DateTime::format`, the Windows date APIs).

/// `count` and the noun for it, in the singular for 1: "1 demo", "3 demos"
#[must_use]
pub fn count(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// A playing time, to the second under a minute, else to the minute: "45 seconds",
/// "1 minute", "2 hours, 0 minutes". Negative and non-finite values count as 0.
#[must_use]
pub fn duration(seconds: f64) -> String {
    let seconds = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a finite, non-negative value, and one too large for u64 saturates"
    )]
    let whole_seconds = seconds.floor() as u64;

    if whole_seconds < 60 {
        return count_u64(whole_seconds, "second");
    }

    let minutes = count_u64(whole_seconds / 60 % 60, "minute");
    if whole_seconds < 3600 {
        return minutes;
    }

    format!("{}, {minutes}", count_u64(whole_seconds / 3600, "hour"))
}

/// How long ago `then` was at `now` (both Unix seconds), in its largest whole unit: "just now"
/// under a minute, then "1 minute ago", "5 hours ago", "6 days ago", "3 weeks ago",
/// "11 months ago", "2 years ago". A month is 30 days and a year 365, so a demo is
/// "4 weeks ago" until its 30th day and "11 months ago" until its 365th. A time more than a
/// minute ahead of `now` (a clock set wrong) is "in the future".
#[must_use]
pub fn time_ago(then: u64, now: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;

    let Some(elapsed) = now.checked_sub(then) else {
        return if then - now < MINUTE {
            "just now"
        } else {
            "in the future"
        }
        .to_owned();
    };

    let days = elapsed / DAY;
    let (count, unit) = if elapsed < MINUTE {
        return "just now".to_owned();
    } else if elapsed < HOUR {
        (elapsed / MINUTE, "minute")
    } else if elapsed < DAY {
        (elapsed / HOUR, "hour")
    } else if days < 7 {
        (days, "day")
    } else if days < 30 {
        (days / 7, "week")
    } else if days < 365 {
        // Days 360 to 364 would make 12
        ((days / 30).min(11), "month")
    } else {
        (days / 365, "year")
    };

    format!("{} ago", count_u64(count, unit))
}

fn count_u64(count: u64, unit: &str) -> String {
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// The name of the demo at `path`: its file name without `.dem`, or the path if it has none
#[must_use]
pub fn demo_name(path: &str) -> String {
    std::path::Path::new(path).file_stem().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// A file size in SI units with one decimal, halves rounded up: "999.0 B", "1.5 kB", "56.3 MB"
#[must_use]
pub fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];

    let mut unit = "B";
    let mut divisor: u128 = 1;
    for next_unit in UNITS.into_iter().skip(1) {
        if u128::from(bytes) / divisor < 1000 {
            break;
        }
        unit = next_unit;
        divisor *= 1000;
    }

    let tenths = (u128::from(bytes) * 10 + divisor / 2) / divisor;

    format!("{}.{} {unit}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::{count, duration, file_size, time_ago};

    #[test]
    fn test_count() {
        assert_eq!(count(1, "Bookmark", "Bookmarks"), "1 Bookmark");
        assert_eq!(count(0, "demo", "demos"), "0 demos");
    }

    #[test]
    fn test_duration() {
        assert_eq!(duration(0.0), "0 seconds");
        assert_eq!(duration(1.9), "1 second");
        assert_eq!(duration(59.99), "59 seconds");
        // Seconds are dropped from a minute on
        assert_eq!(duration(60.0), "1 minute");
        assert_eq!(duration(3599.0), "59 minutes");
        assert_eq!(duration(3600.0), "1 hour, 0 minutes");
        assert_eq!(duration(7321.0), "2 hours, 2 minutes");
        assert_eq!(duration(90_061.0), "25 hours, 1 minute");
        assert_eq!(duration(-5.0), "0 seconds");
        assert_eq!(duration(f64::NAN), "0 seconds");
    }

    #[test]
    fn test_time_ago() {
        const NOW: u64 = 1_795_000_000; // November 2026
        const HOUR: u64 = 3600;
        const DAY: u64 = 24 * HOUR;
        let ago = |seconds: u64| time_ago(NOW - seconds, NOW);

        assert_eq!(ago(0), "just now");
        assert_eq!(ago(59), "just now");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(119), "1 minute ago");
        assert_eq!(ago(3599), "59 minutes ago");
        assert_eq!(ago(HOUR), "1 hour ago");
        assert_eq!(ago(5 * HOUR + 59 * 60), "5 hours ago");
        assert_eq!(ago(DAY - 1), "23 hours ago");
        assert_eq!(ago(DAY), "1 day ago");
        assert_eq!(ago(7 * DAY - 1), "6 days ago");
        assert_eq!(ago(7 * DAY), "1 week ago");
        assert_eq!(ago(29 * DAY), "4 weeks ago");
        assert_eq!(ago(30 * DAY), "1 month ago");
        assert_eq!(ago(359 * DAY), "11 months ago");
        // 360 / 30 is 12, which is a year
        assert_eq!(ago(364 * DAY), "11 months ago");
        assert_eq!(ago(365 * DAY), "1 year ago");
        assert_eq!(ago(2 * 365 * DAY - 1), "1 year ago");
        assert_eq!(ago(2 * 365 * DAY), "2 years ago");

        // A clock a little behind the file's, and one set wrong
        assert_eq!(time_ago(NOW + 30, NOW), "just now");
        assert_eq!(time_ago(NOW + 59, NOW), "just now");
        assert_eq!(time_ago(NOW + 60, NOW), "in the future");
        assert_eq!(time_ago(u64::MAX, 0), "in the future");

        // A file without a modification time is the epoch's
        assert_eq!(time_ago(0, NOW), "56 years ago");
        assert_eq!(time_ago(0, u64::MAX), "584942417355 years ago");
    }

    #[test]
    fn test_file_size() {
        assert_eq!(file_size(0), "0.0 B");
        assert_eq!(file_size(999), "999.0 B");
        assert_eq!(file_size(1000), "1.0 kB");
        // Halves round up, as JavaScript's `toFixed` did
        assert_eq!(file_size(1250), "1.3 kB");
        assert_eq!(file_size(1249), "1.2 kB");
        assert_eq!(file_size(56_312_345), "56.3 MB");
        // Rounding doesn't move to the next unit
        assert_eq!(file_size(999_999), "1000.0 kB");
        assert_eq!(file_size(4_200_000_000_000_000), "4200.0 TB");
        assert_eq!(file_size(u64::MAX), "18446744.1 TB");
    }
}
