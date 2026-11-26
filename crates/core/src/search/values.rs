//! The values of the fields that aren't text: lengths, sizes, dates and counts, as a search writes
//! them
//!
//! Lengths and dates read as dismas reads them. Sizes are new: a size with `:` or `=` matches what
//! rounds to it at the precision typed, so that `size:56.2MB` finds the demos the details show
//! as 56.2 MB, and comparisons and ranges compare with the size exactly. Counts are whole numbers
//! in digits.

use std::{borrow::Cow, cell::Cell};

use jiff::{Span, Timestamp, civil::Date, tz::TimeZone};

use super::{Field, Kind, Op, ProblemKind, Test};

/// Numbers between two bounds, both included; a missing one is open
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NumberRange {
    pub(crate) lo: Option<i64>,
    pub(crate) hi: Option<i64>,
}

impl NumberRange {
    pub(crate) fn contains(self, n: i64) -> bool {
        self.lo.is_none_or(|lo| n >= lo) && self.hi.is_none_or(|hi| n <= hi)
    }
}

/// A value at the end of the search, where a range whose end is still being typed reads as open
/// (see [`numbers`]), and whether one did
#[derive(Default)]
struct AtEnd {
    opened: Cell<bool>,
}

impl AtEnd {
    fn open(at_end: Option<&Self>) {
        if let Some(at_end) = at_end {
            at_end.opened.set(true);
        }
    }
}

/// A number as typed, with the half of the step of its last digit that `:` and `=` match around,
/// 0 for an exact one
type Amount = (i64, i64);

/// The test of a field of lengths or sizes, whose values `parse` reads. While a range is typed at
/// the end of the search (`at_end`), an upper bound below the lower one reads as open, as `20min..3`
/// is on its way to `20min..30min`.
fn numbers(
    op: Op,
    value: &str,
    at_end: Option<&AtEnd>,
    parse: impl Fn(&str) -> Option<Amount>,
    error: ProblemKind,
) -> Result<Test, ProblemKind> {
    if let Some((lo, hi)) = value.split_once("..") {
        if !matches!(op, Op::Contains | Op::Equals) {
            return Err(error);
        }
        let bound = |s: &str| match s {
            "" => Ok(None),
            s => parse(s).map(|(n, _)| Some(n)).ok_or_else(|| error.clone()),
        };
        let (lo, mut hi) = (bound(lo)?, bound(hi)?);
        if lo.is_none() && hi.is_none() {
            return Err(error);
        }
        let reversed = matches!((lo, hi), (Some(lo), Some(hi)) if hi < lo);
        open_if_reversed(&mut hi, reversed, at_end)?;
        return Ok(Test::Numbers(NumberRange { lo, hi }));
    }

    let (n, half) = parse(value).ok_or(error)?;
    let (lo, hi) = match op {
        Op::Contains | Op::Equals if half == 0 => (Some(n), Some(n)),
        // From half a step below, included, to half a step above, left out
        Op::Contains | Op::Equals => (
            Some(n.saturating_sub(half)),
            Some(n.saturating_add(half).saturating_sub(1)),
        ),
        Op::Less => (None, Some(n.saturating_sub(1))),
        Op::LessOrEqual => (None, Some(n)),
        Op::Greater => (Some(n.saturating_add(1)), None),
        Op::GreaterOrEqual => (Some(n), None),
    };
    Ok(Test::Numbers(NumberRange { lo, hi }))
}

/// The test of a field whose values have an order, from what follows its operator, and whether
/// it's a range whose end reads as open, as it's still being typed at the end of the search
/// (`at_end`); `None` for a field of text
pub(crate) fn ordered(
    field: Field,
    op: Op,
    value: &str,
    at_end: bool,
) -> Option<(Result<Test, ProblemKind>, bool)> {
    let end = AtEnd::default();
    let at_end = at_end.then_some(&end);
    let test = match field.kind() {
        Kind::Duration => durations(field, op, value, at_end),
        Kind::Size => sizes(field, op, value, at_end),
        Kind::Date => dates(field, op, value, at_end),
        Kind::Count => counts(field, op, value, at_end),
        Kind::Text | Kind::Player | Kind::Class | Kind::Kill => return None,
    };
    Some((test, end.opened.get()))
}

/// A range whose end is before its start is an error, unless it's typed at the end of the search
/// (`at_end`), where its end reads as open
fn open_if_reversed<T>(
    end: &mut Option<T>,
    reversed: bool,
    at_end: Option<&AtEnd>,
) -> Result<(), ProblemKind> {
    if reversed {
        if at_end.is_none() {
            return Err(ProblemKind::ReversedRange);
        }
        AtEnd::open(at_end);
        *end = None;
    }
    Ok(())
}

/// A length in seconds: `3:30` or `1:02:03`, a number of seconds, or a number with a unit, `90s`,
/// `5min` or `2h`, which can follow each other, as in `1h30min`. `m` isn't a unit, as in dismas,
/// where it's months in dates.
pub(crate) fn duration(s: &str) -> Option<i64> {
    if s.contains(':') {
        let mut parts = 0;
        let mut total = 0_i64;
        for part in s.split(':') {
            parts += 1;
            if parts > 3 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: i64 = part.parse().ok()?;
            total = total.checked_mul(60)?.checked_add(n)?;
        }
        return Some(total);
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().ok();
    }
    let mut total = 0_i64;
    let mut rest = s;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let (number, after) = rest.split_at_checked(digits)?;
        let n: i64 = number.parse().ok()?;
        let (unit, after) = [("min", 60), ("h", 3600), ("s", 1)]
            .into_iter()
            .find_map(|(name, unit)| after.strip_prefix(name).map(|after| (unit, after)))?;
        rest = after;
        total = total.checked_add(n.checked_mul(unit)?)?;
    }
    Some(total)
}

/// Whether a length at the end of the search can still become one as it's typed, as `3:` on its
/// way to `3:20`, `5m` to `5min`, or `5min3` to `5min30s`. What can't become a length, `5x` or
/// `3::`, is a mistake as soon as it's typed.
fn duration_being_typed(s: &str) -> bool {
    !s.is_empty()
        && duration(s).is_none()
        && ["0", "in", "n", "s"]
            .iter()
            .any(|rest| duration(&format!("{s}{rest}")).is_some())
}

/// The test of a field of lengths. While the length at the end of the search is still being typed
/// (see [`duration_being_typed`]), a range's end reads as open, and a length on its own is
/// `Incomplete`, which leaves it out until it's whole.
fn durations(
    field: Field,
    op: Op,
    value: &str,
    at_end: Option<&AtEnd>,
) -> Result<Test, ProblemKind> {
    let typing = |s: &str| at_end.is_some() && duration_being_typed(s);
    let value = match value.split_once("..") {
        Some(("", hi)) if typing(hi) => return Err(ProblemKind::Incomplete),
        Some((lo, hi)) if typing(hi) => {
            AtEnd::open(at_end);
            Cow::Owned(format!("{lo}.."))
        }
        None if typing(value) => return Err(ProblemKind::Incomplete),
        _ => Cow::Borrowed(value),
    };
    let exact = |s: &str| duration(s).map(|seconds| (seconds, 0));
    numbers(op, &value, at_end, exact, ProblemKind::NotALength(field))
}

/// A size as typed: a number, with a fraction or not, and an SI unit, `B`, `kB`, `MB`, `GB` or
/// `TB`, in either case and with or without the `B`; bytes without one. In bytes, with the half
/// of the step of its last digit: `56.2MB` is 56,200,000 give or take 50,000.
pub(crate) fn size(s: &str) -> Option<Amount> {
    let number_len = s
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    let (number, unit) = s.split_at_checked(number_len)?;
    let unit: i64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" => 1_000,
        "m" | "mb" => 1_000_000,
        "g" | "gb" => 1_000_000_000,
        "t" | "tb" => 1_000_000_000_000,
        _ => return None,
    };
    let (whole, fraction) = match number.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (number, ""),
    };
    if whole.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let scale = 10_i64.checked_pow(u32::try_from(fraction.len()).ok()?)?;
    let whole: i64 = whole.parse().ok()?;
    let fraction: i64 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().ok()?
    };
    let scaled = whole.checked_mul(scale)?.checked_add(fraction)?;
    let bytes = i64::try_from(i128::from(scaled) * i128::from(unit) / i128::from(scale)).ok()?;
    // A size in bytes is exact; one in a larger unit is as precise as its last digit
    let half = if unit == 1 { 0 } else { unit / scale / 2 };
    Some((bytes, half))
}

/// A count: digits, and nothing else, exactly
fn count(s: &str) -> Option<Amount> {
    if !is_count(s) {
        return None;
    }
    s.parse().ok().map(|n| (n, 0))
}

/// Whether `s` is written as a count is, all digits
pub(super) fn is_count(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// The test of a field of counts. A count has no fraction, so the only one still being typed at
/// the end of the search is `10.` on its way to the range `10..20`, which is `Incomplete`.
fn counts(field: Field, op: Op, value: &str, at_end: Option<&AtEnd>) -> Result<Test, ProblemKind> {
    let range_begun =
        matches!(op, Op::Contains | Op::Equals) && value.strip_suffix('.').is_some_and(is_count);
    if at_end.is_some() && range_begun {
        return Err(ProblemKind::Incomplete);
    }
    numbers(op, value, at_end, count, ProblemKind::NotACount(field))
}

/// Whether a size at the end of the search can still become one as it's typed, as `56.` on its
/// way to `56.2`
fn size_being_typed(s: &str) -> bool {
    !s.is_empty() && size(s).is_none() && size(&format!("{s}0")).is_some()
}

fn sizes(field: Field, op: Op, value: &str, at_end: Option<&AtEnd>) -> Result<Test, ProblemKind> {
    let typing = |s: &str| at_end.is_some() && size_being_typed(s);
    let value = match value.split_once("..") {
        Some(("", hi)) if typing(hi) => return Err(ProblemKind::Incomplete),
        Some((lo, hi)) if typing(hi) => {
            AtEnd::open(at_end);
            Cow::Owned(format!("{lo}.."))
        }
        None if typing(value) => return Err(ProblemKind::Incomplete),
        _ => Cow::Borrowed(value),
    };
    numbers(op, &value, at_end, size, ProblemKind::NotASize(field))
}

/// A time to compare dates with
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DatePoint {
    /// In seconds since the epoch
    At(i64),
    /// An amount of time before the time the search is made at, which isn't worked out until
    /// then, so that the same search is always the same
    Ago { count: u32, unit: DateUnit },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DateUnit {
    Day,
    Week,
    Month,
    Year,
}

impl DatePoint {
    /// In seconds since the epoch, at `now`; months and years are counted on the calendar, in the
    /// time zone `zone`
    pub(crate) fn at(self, now: i64, zone: &TimeZone) -> i64 {
        match self {
            Self::At(time) => time,
            Self::Ago { count, unit } => {
                let count = i64::from(count);
                let days = |days: i64| now.saturating_sub(days.saturating_mul(24 * 60 * 60));
                let calendar = |span: Option<Span>| {
                    let time = Timestamp::from_second(now).ok()?;
                    time.to_zoned_datetime(zone.clone())
                        .checked_sub(span?)
                        .ok()
                        .map(|then| then.timestamp().as_second())
                };
                match unit {
                    DateUnit::Day => days(count),
                    DateUnit::Week => days(count.saturating_mul(7)),
                    DateUnit::Month => calendar(Span::new().try_months(count).ok())
                        .unwrap_or_else(|| days(count.saturating_mul(30))),
                    DateUnit::Year => calendar(Span::new().try_years(count).ok())
                        .unwrap_or_else(|| days(count.saturating_mul(365))),
                }
            }
        }
    }
}

/// Times from one, included, until another, left out; a missing one is open
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DateRange {
    pub(crate) from: Option<DatePoint>,
    pub(crate) until: Option<DatePoint>,
}

impl DateRange {
    /// The range with its relative dates worked out at `now`
    pub(crate) fn at(self, now: i64, zone: &TimeZone) -> Self {
        let at = |point: Option<DatePoint>| point.map(|point| DatePoint::At(point.at(now, zone)));
        Self {
            from: at(self.from),
            until: at(self.until),
        }
    }

    /// Whether the moment `time` is in the range. Relative dates must have been worked out with
    /// [`Self::at`].
    pub(crate) fn contains(self, time: i64) -> bool {
        let point = |point: DatePoint| match point {
            DatePoint::At(at) => at,
            // Not worked out, which `Query::resolve` does before any demo is matched
            DatePoint::Ago { .. } => 0,
        };
        self.from.is_none_or(|from| time >= point(from))
            && self.until.is_none_or(|until| time < point(until))
    }
}

/// A date as a search writes it
enum DateValue {
    /// A year, a month or a day, from its start until the next one's
    Period(i64, i64),
    Ago(DatePoint),
}

impl DateValue {
    fn start(&self) -> DatePoint {
        match self {
            Self::Period(start, _) => DatePoint::At(*start),
            Self::Ago(point) => *point,
        }
    }

    fn end(&self) -> DatePoint {
        match self {
            Self::Period(_, end) => DatePoint::At(*end),
            Self::Ago(point) => *point,
        }
    }
}

fn date_value(s: &str, zone: &TimeZone) -> Option<DateValue> {
    if let Some(ago) = s.strip_prefix('-') {
        // The unit is a letter of one byte; the é of "-é" takes two, so the text isn't cut
        // between them
        let (digits, unit) = ago.split_at_checked(ago.len().checked_sub(1)?)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let count = digits.parse().ok()?;
        let unit = match unit {
            "d" => DateUnit::Day,
            "w" => DateUnit::Week,
            "m" => DateUnit::Month,
            "y" => DateUnit::Year,
            _ => return None,
        };
        return Some(DateValue::Ago(DatePoint::Ago { count, unit }));
    }
    let (start, end) = period(s, zone)?;
    Some(DateValue::Period(start, end))
}

/// A date as a search writes it: a year, a month or a day, all its digits typed
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WholeDate {
    year: i16,
    month: Option<i8>,
    day: Option<i8>,
}

/// `2026`, `2026-10` or `2026-10-31`, with every digit, so that `2026-1` isn't taken for a month
fn whole_date(s: &str) -> Option<WholeDate> {
    fn digits(part: &str, len: usize) -> Option<&str> {
        (part.len() == len && part.bytes().all(|b| b.is_ascii_digit())).then_some(part)
    }
    let mut parts = s.split('-');
    let year: i16 = digits(parts.next()?, 4)?.parse().ok()?;
    let month: Option<i8> = match parts.next() {
        Some(month) => Some(digits(month, 2)?.parse().ok()?),
        None => None,
    };
    let day: Option<i8> = match parts.next() {
        Some(day) => Some(digits(day, 2)?.parse().ok()?),
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    // A month or a day that doesn't exist isn't a date
    Date::new(year, month.unwrap_or(1), day.unwrap_or(1)).ok()?;
    Some(WholeDate { year, month, day })
}

/// A year, a month or a day as a search writes it (see [`whole_date`]), from its start until the
/// start of the next one, in the time zone `zone`
pub(crate) fn period(s: &str, zone: &TimeZone) -> Option<(i64, i64)> {
    let date = whole_date(s)?;
    let first = Date::new(date.year, date.month.unwrap_or(1), date.day.unwrap_or(1)).ok()?;
    let start = first.to_zoned_datetime(zone.clone()).ok()?;
    let span = match (date.month, date.day) {
        (None, _) => Span::new().try_years(1),
        (Some(_), None) => Span::new().try_months(1),
        (Some(_), Some(_)) => Span::new().try_days(1),
    }
    .ok()?;
    // Midnight of the next one, which is the start of that day even across a change of offset
    let next = start.checked_add(span).ok()?.date();
    let end = next.to_zoned_datetime(zone.clone()).ok()?;
    Some((start.timestamp().as_second(), end.timestamp().as_second()))
}

/// Whether a value at the end of the search can still become a date as it's typed, as `20` on its
/// way to `2026`, `2026-0` to `2026-03`, or `-3` to `-3d`. A date is typed to one of three lengths,
/// so the value is filled out to the next one, with the dashes in their places, and it's being
/// typed if that gives a date. A 0 and a 1 are tried: `2026-0` needs the 1 and `2026-1` the 0, and
/// what neither makes a date, `2026-13` or `20261`, can't become one, and is a mistake at once.
fn date_being_typed(s: &str) -> bool {
    if let Some(count) = s.strip_prefix('-') {
        // A relative date before its unit
        return count.bytes().all(|b| b.is_ascii_digit());
    }
    if s.is_empty() || whole_date(s).is_some() {
        return false;
    }
    let Some(len) = [4, 7, 10].into_iter().find(|&len| len >= s.len()) else {
        return false;
    };
    ['0', '1'].into_iter().any(|digit| {
        let mut filled = s.to_owned();
        for i in s.len()..len {
            filled.push(if i == 4 || i == 7 { '-' } else { digit });
        }
        whole_date(&filled).is_some()
    })
}

/// The test of a field of dates, in the time zone `zone`. While the date at the end of the search
/// is still being typed (see [`date_being_typed`]), a range's end reads as open, and a date on its
/// own is `Incomplete`, which leaves it out until it's whole.
fn dates(field: Field, op: Op, value: &str, at_end: Option<&AtEnd>) -> Result<Test, ProblemKind> {
    dates_in(field, op, value, at_end, &TimeZone::system())
}

fn dates_in(
    field: Field,
    op: Op,
    value: &str,
    at_end: Option<&AtEnd>,
    zone: &TimeZone,
) -> Result<Test, ProblemKind> {
    let typing = |s: &str| at_end.is_some() && date_being_typed(s);
    let error = |s: &str| {
        if typing(s) {
            ProblemKind::Incomplete
        } else {
            ProblemKind::NotADate(field)
        }
    };
    if let Some((from, until_text)) = value.split_once("..") {
        if !matches!(op, Op::Contains | Op::Equals) {
            return Err(ProblemKind::NotADate(field));
        }
        let bound = |s: &str| match s {
            "" => Ok(None),
            s => date_value(s, zone)
                .map(Some)
                .ok_or(ProblemKind::NotADate(field)),
        };
        let from = bound(from)?;
        let until = match bound(until_text) {
            Err(_) if typing(until_text) => {
                AtEnd::open(at_end);
                None
            }
            until => until?,
        };
        if from.is_none() && until.is_none() {
            return Err(error(until_text));
        }
        let mut range = DateRange {
            from: from.as_ref().map(DateValue::start),
            until: until.as_ref().map(DateValue::end),
        };
        let reversed = matches!(
            (range.from, range.until),
            (Some(DatePoint::At(from)), Some(DatePoint::At(until))) if until <= from
        );
        open_if_reversed(&mut range.until, reversed, at_end)?;
        return Ok(Test::Dates(range));
    }

    let value = date_value(value, zone).ok_or_else(|| error(value))?;
    let (start, end) = (value.start(), value.end());
    let range = match (op, &value) {
        // A relative date alone is since then, as "in the last" 30 days
        (Op::Contains | Op::Equals, DateValue::Ago(_)) | (Op::GreaterOrEqual, _) => DateRange {
            from: Some(start),
            until: None,
        },
        (Op::Contains | Op::Equals, DateValue::Period(..)) => DateRange {
            from: Some(start),
            until: Some(end),
        },
        (Op::Less, _) => DateRange {
            from: None,
            until: Some(start),
        },
        (Op::LessOrEqual, _) => DateRange {
            from: None,
            until: Some(end),
        },
        (Op::Greater, _) => DateRange {
            from: Some(end),
            until: None,
        },
    };
    Ok(Test::Dates(range))
}

/// A fixed offset from UTC, in hours, for tests that mustn't depend on the machine's time zone
#[cfg(test)]
pub(crate) fn fixed_zone(hours: i8) -> TimeZone {
    jiff::tz::offset(hours).to_time_zone()
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;

    use super::{
        DatePoint, DateRange, DateUnit, NumberRange, date_being_typed, dates_in, duration,
        fixed_zone, period, size, whole_date,
    };
    use crate::search::{Field, Op, ProblemKind, Test};

    #[test]
    fn test_durations() {
        assert_eq!(duration("3:30"), Some(210));
        assert_eq!(duration("1:02:03"), Some(3723));
        assert_eq!(duration("90"), Some(90));
        assert_eq!(duration("90s"), Some(90));
        assert_eq!(duration("5min"), Some(300));
        assert_eq!(duration("2h"), Some(7200));
        assert_eq!(duration("1h30min"), Some(5400));
        for bad in [
            "", "5m", "1:2:3:4", "3::", ":3", "5x", "h", "-5", "1.5h", "+5",
        ] {
            assert_eq!(duration(bad), None, "{bad}");
        }
    }

    #[test]
    fn test_sizes() {
        assert_eq!(size("12345"), Some((12_345, 0)));
        assert_eq!(size("12345b"), Some((12_345, 0)));
        assert_eq!(size("56MB"), Some((56_000_000, 500_000)));
        assert_eq!(size("56.2mb"), Some((56_200_000, 50_000)));
        assert_eq!(size("56.25M"), Some((56_250_000, 5_000)));
        assert_eq!(size("1.5kB"), Some((1_500, 50)));
        assert_eq!(size("2G"), Some((2_000_000_000, 500_000_000)));
        assert_eq!(size("1.234567k"), Some((1_234, 0)));
        for bad in [
            "", "MB", ".5MB", "5.MB", "56.", "5.5.5MB", "5 MB", "5KiB", "5x", "-5MB",
        ] {
            assert_eq!(size(bad), None, "{bad}");
        }
    }

    #[test]
    fn test_whole_dates() {
        assert!(whole_date("2026").is_some());
        assert!(whole_date("2026-10").is_some());
        assert!(whole_date("2026-10-31").is_some());
        for bad in [
            "26",
            "2026-1",
            "2026-13",
            "2026-02-30",
            "2026-10-31-1",
            "2026-",
            "２０２６",
        ] {
            assert_eq!(whole_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn test_periods_are_local() {
        let pacific = fixed_zone(-8);
        // 2026-01-01T00:00-08:00 to 2027-01-01T00:00-08:00
        assert_eq!(
            period("2026", &pacific),
            Some((1_767_254_400, 1_798_790_400))
        );
        assert_eq!(
            period("2026-02", &pacific),
            Some((1_769_932_800, 1_772_352_000))
        );
        assert_eq!(
            period("2026-10-31", &TimeZone::UTC),
            Some((1_793_404_800, 1_793_491_200))
        );
    }

    #[test]
    fn test_a_day_across_a_change_of_offset() {
        let Ok(zone) = TimeZone::get("America/Los_Angeles") else {
            // No time zone database on this machine
            return;
        };
        // Clocks went back an hour on 2026-11-01, so that day had 25 hours
        let (start, end) = period("2026-11-01", &zone).unwrap();
        assert_eq!(end - start, 25 * 60 * 60);
    }

    #[test]
    fn test_dates_being_typed() {
        for typing in [
            "2",
            "20",
            "202",
            "2026-",
            "2026-0",
            "2026-1",
            "2026-10-",
            "2026-10-3",
            "-",
            "-3",
        ] {
            assert!(date_being_typed(typing), "{typing}");
        }
        for not in ["", "2026", "2026-13", "20261", "2026-10-32", "x", "-3x"] {
            assert!(!date_being_typed(not), "{not}");
        }
    }

    #[test]
    fn test_relative_dates_count_on_the_calendar() {
        let utc = TimeZone::UTC;
        // 2026-03-31T12:00Z: a month before is February's last day
        let now = 1_774_958_400;
        let month = DatePoint::Ago {
            count: 1,
            unit: DateUnit::Month,
        };
        assert_eq!(month.at(now, &utc), 1_772_280_000);
        let days = DatePoint::Ago {
            count: 2,
            unit: DateUnit::Day,
        };
        assert_eq!(days.at(now, &utc), now - 2 * 86_400);
        let huge = DatePoint::Ago {
            count: u32::MAX,
            unit: DateUnit::Year,
        };
        // Past what the calendar takes, counted in days, which saturate
        assert!(huge.at(now, &utc) < 0);
    }

    #[test]
    fn test_date_ranges() {
        let utc = TimeZone::UTC;
        let test = |op, value| dates_in(Field::Recorded, op, value, None, &utc);
        let Ok(Test::Dates(range)) = test(Op::Contains, "2026-10") else {
            panic!()
        };
        let october = 1_790_812_800;
        let november = 1_793_491_200;
        assert!(range.contains(october));
        assert!(range.contains(november - 1));
        assert!(!range.contains(november));
        assert!(!range.contains(october - 1));

        let Ok(Test::Dates(range)) = test(Op::Greater, "2026-10") else {
            panic!()
        };
        assert!(!range.contains(november - 1));
        assert!(range.contains(november));

        let Ok(Test::Dates(range)) = test(Op::Contains, "-30d") else {
            panic!()
        };
        let now = november;
        let range: DateRange = range.at(now, &utc);
        assert!(range.contains(now - 29 * 86_400));
        assert!(!range.contains(now - 31 * 86_400));

        assert_eq!(
            test(Op::Contains, "2026-10..2026-09"),
            Err(ProblemKind::ReversedRange)
        );
        assert_eq!(
            test(Op::Less, "2026..2027"),
            Err(ProblemKind::NotADate(Field::Recorded))
        );
        assert_eq!(
            test(Op::Contains, "yesterday"),
            Err(ProblemKind::NotADate(Field::Recorded))
        );
    }

    #[test]
    fn test_number_ranges() {
        let range = NumberRange {
            lo: Some(1),
            hi: None,
        };
        assert!(range.contains(1));
        assert!(!range.contains(0));
    }
}
