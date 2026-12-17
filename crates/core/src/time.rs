//! Time without a clock.
//!
//! Core never asks the OS for the current time or the time zone. Every
//! function that needs "now" takes it as an [`EpochSecs`] argument, and every
//! function that formats a local time takes a [`LocalClock`].

use serde::{Deserialize, Serialize};

/// Seconds since 1970-01-01T00:00:00Z (UTC). May be negative.
pub type EpochSecs = i64;

pub const MINUTE: i64 = 60;
pub const HOUR: i64 = 3_600;
pub const DAY: i64 = 86_400;

/// Hours from `from` to `to` as a fraction (negative when `to` is earlier).
/// The difference saturates, so no pair of instants can overflow.
pub fn hours_between(from: EpochSecs, to: EpochSecs) -> f64 {
    to.saturating_sub(from) as f64 / HOUR as f64
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
///
/// `month` is 1..=12 and `day` is 1..=31; out-of-range values are not checked
/// here (see [`is_valid_date`]).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: `(year, month 1..=12, day 1..=31)`.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Number of days in `month` (1..=12); 0 for an invalid month.
pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

pub fn is_valid_date(year: i64, month: u32, day: u32) -> bool {
    day >= 1 && day <= days_in_month(year, month)
}

/// Day of the week. Serialised in lowercase English (`"mon"` .. `"sun"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    pub const ALL: [Weekday; 7] = [
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
        Weekday::Sun,
    ];

    /// Monday = 0 .. Sunday = 6.
    pub fn index(self) -> usize {
        self as usize
    }

    /// One-character Korean name: 월 화 수 목 금 토 일.
    pub fn ko(self) -> &'static str {
        ["월", "화", "수", "목", "금", "토", "일"][self.index()]
    }
}

/// Weekday of a day count from [`days_from_civil`]. 1970-01-01 was a Thursday.
pub fn weekday_from_days(days: i64) -> Weekday {
    Weekday::ALL[(days + 3).rem_euclid(7) as usize]
}

/// A broken-down date and time. Produced by [`LocalClock::civil`] (local) or
/// [`civil_utc`] (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Civil {
    pub year: i64,
    /// 1..=12
    pub month: u32,
    /// 1..=31
    pub day: u32,
    /// 0..=23
    pub hour: u32,
    /// 0..=59
    pub minute: u32,
    /// 0..=59
    pub second: u32,
    pub weekday: Weekday,
}

/// Break an instant into UTC date and time fields.
pub fn civil_utc(t: EpochSecs) -> Civil {
    let days = t.div_euclid(DAY);
    let secs = t.rem_euclid(DAY);
    let (year, month, day) = civil_from_days(days);
    Civil {
        year,
        month,
        day,
        hour: (secs / HOUR) as u32,
        minute: (secs % HOUR / MINUTE) as u32,
        second: (secs % MINUTE) as u32,
        weekday: weekday_from_days(days),
    }
}

/// The caller's local time zone as a fixed offset from UTC.
///
/// The UI reads the offset from the OS once per redraw (or on a time-zone
/// change message) and passes it in. Core applies the same offset to every
/// instant it formats, so a reset stamp that falls on the far side of a
/// daylight-saving switch is off by the DST amount until the offset is
/// refreshed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LocalClock {
    /// Seconds to add to UTC to get local time (KST = +32400).
    pub utc_offset_secs: i32,
}

impl LocalClock {
    pub const UTC: LocalClock = LocalClock { utc_offset_secs: 0 };

    pub const fn new(utc_offset_secs: i32) -> Self {
        LocalClock { utc_offset_secs }
    }

    /// Whole-hour offset, e.g. `from_hours(9)` for KST.
    pub const fn from_hours(hours: i32) -> Self {
        LocalClock {
            utc_offset_secs: hours * 3_600,
        }
    }

    /// Break an instant into local date and time fields. The offset is
    /// added with saturation: an absurd instant gives an absurd date, never
    /// a panic.
    pub fn civil(&self, t: EpochSecs) -> Civil {
        civil_utc(t.saturating_add(i64::from(self.utc_offset_secs)))
    }

    /// The instant of local midnight at the start of the local day holding `t`.
    pub fn start_of_day(&self, t: EpochSecs) -> EpochSecs {
        let off = i64::from(self.utc_offset_secs);
        let local = t.saturating_add(off);
        local
            .saturating_sub(local.rem_euclid(DAY))
            .saturating_sub(off)
    }

    /// Local day number (days since 1970-01-01 in local time). Two instants
    /// are on the same local calendar day when their day numbers are equal.
    pub fn day_number(&self, t: EpochSecs) -> i64 {
        t.saturating_add(i64::from(self.utc_offset_secs))
            .div_euclid(DAY)
    }
}

/// Format an instant as `YYYY-MM-DDTHH:MM:SSZ` (always UTC, no fraction).
pub fn to_iso8601(t: EpochSecs) -> String {
    let c = civil_utc(t);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

/// Parse an ISO 8601 / RFC 3339 timestamp into UTC seconds.
///
/// Accepted: `YYYY-MM-DD` + `T` (or `t` or one space) + `HH:MM` with optional
/// `:SS` and optional fraction (`.123456` or `,123`), followed by a mandatory
/// zone: `Z`/`z`, `±HH:MM`, `±HHMM` or `±HH`. Leading and trailing ASCII
/// whitespace is ignored. Fractional seconds are truncated.
///
/// Rejected (returns `None`): date-only strings, timestamps without a zone,
/// impossible dates (`2026-02-30`), a seconds value above 60, offsets beyond
/// ±23:59. A leap second (`:60`) is read as the following second.
pub fn parse_iso8601(s: &str) -> Option<EpochSecs> {
    let b = s.trim().as_bytes();
    let mut p = 0usize;

    let year = i64::from(digits(b, &mut p, 4)?);
    expect(b, &mut p, b'-')?;
    let month = digits(b, &mut p, 2)?;
    expect(b, &mut p, b'-')?;
    let day = digits(b, &mut p, 2)?;
    if !is_valid_date(year, month, day) {
        return None;
    }
    match b.get(p)? {
        b'T' | b't' | b' ' => p += 1,
        _ => return None,
    }
    let hour = digits(b, &mut p, 2)?;
    expect(b, &mut p, b':')?;
    let minute = digits(b, &mut p, 2)?;
    let mut second = 0;
    if b.get(p) == Some(&b':') {
        p += 1;
        second = digits(b, &mut p, 2)?;
        if matches!(b.get(p), Some(b'.' | b',')) {
            p += 1;
            let start = p;
            while b.get(p).is_some_and(u8::is_ascii_digit) {
                p += 1;
            }
            if p == start {
                return None;
            }
        }
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let offset = match *b.get(p)? {
        b'Z' | b'z' => {
            p += 1;
            0
        }
        sign @ (b'+' | b'-') => {
            p += 1;
            let oh = digits(b, &mut p, 2)?;
            let mut om = 0;
            if b.get(p) == Some(&b':') {
                p += 1;
                om = digits(b, &mut p, 2)?;
            } else if p < b.len() {
                om = digits(b, &mut p, 2)?;
            }
            if oh > 23 || om > 59 {
                return None;
            }
            let secs = i64::from(oh) * HOUR + i64::from(om) * MINUTE;
            if sign == b'-' {
                -secs
            } else {
                secs
            }
        }
        _ => return None,
    };
    if p != b.len() {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(
        days * DAY + i64::from(hour) * HOUR + i64::from(minute) * MINUTE + i64::from(second)
            - offset,
    )
}

/// Read exactly `n` ASCII digits at `*p`.
fn digits(b: &[u8], p: &mut usize, n: usize) -> Option<u32> {
    let chunk = b.get(*p..*p + n)?;
    let mut v = 0u32;
    for &c in chunk {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + u32::from(c - b'0');
    }
    *p += n;
    Some(v)
}

fn expect(b: &[u8], p: &mut usize, c: u8) -> Option<()> {
    if b.get(*p) == Some(&c) {
        *p += 1;
        Some(())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip_over_a_wide_range() {
        // Every day from 1900 to 2100, plus the era boundaries.
        let start = days_from_civil(1900, 1, 1);
        let end = days_from_civil(2100, 12, 31);
        let mut prev = civil_from_days(start - 1);
        for d in start..=end {
            let (y, m, day) = civil_from_days(d);
            assert!(is_valid_date(y, m, day), "{y}-{m}-{day}");
            assert_eq!(days_from_civil(y, m, day), d);
            assert_ne!((y, m, day), prev);
            prev = (y, m, day);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn weekdays() {
        assert_eq!(weekday_from_days(0), Weekday::Thu);
        assert_eq!(weekday_from_days(-1), Weekday::Wed);
        // 2026-12-17 is a Thursday, 2026-12-18 a Friday.
        assert_eq!(
            weekday_from_days(days_from_civil(2026, 12, 17)),
            Weekday::Thu
        );
        assert_eq!(
            weekday_from_days(days_from_civil(2026, 12, 18)),
            Weekday::Fri
        );
        assert_eq!(
            weekday_from_days(days_from_civil(2024, 2, 29)),
            Weekday::Thu
        );
        assert_eq!(Weekday::Fri.ko(), "금");
        assert_eq!(Weekday::Sun.ko(), "일");
        assert_eq!(Weekday::Mon.index(), 0);
    }

    #[test]
    fn leap_years_and_month_lengths() {
        assert!(is_leap_year(2024));
        assert!(is_leap_year(2000));
        assert!(!is_leap_year(1900));
        assert!(!is_leap_year(2026));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 13), 0);
        assert!(!is_valid_date(2026, 2, 29));
        assert!(!is_valid_date(2026, 4, 31));
        assert!(!is_valid_date(2026, 1, 0));
    }

    #[test]
    fn parse_zulu_and_offsets() {
        let base = days_from_civil(2026, 12, 17) * DAY + 5 * HOUR + 20 * MINUTE;
        assert_eq!(parse_iso8601("2026-12-17T05:20:00Z"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T05:20Z"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17t05:20:00z"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17 05:20:00Z"), Some(base));
        assert_eq!(parse_iso8601("  2026-12-17T05:20:00Z\n"), Some(base));
        // 14:20 in Seoul is 05:20 UTC.
        assert_eq!(parse_iso8601("2026-12-17T14:20:00+09:00"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T14:20:00+0900"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T14:20:00+09"), Some(base));
        // 21:20 the previous day in Los Angeles.
        assert_eq!(parse_iso8601("2026-12-16T21:20:00-08:00"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T10:50:00+05:30"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T05:20:00+00:00"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T05:20:00-00:00"), Some(base));
    }

    #[test]
    fn parse_fractional_seconds_truncate() {
        let base = parse_iso8601("2026-12-17T05:20:07Z").unwrap();
        assert_eq!(parse_iso8601("2026-12-17T05:20:07.9Z"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T05:20:07.123456789Z"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T05:20:07,5Z"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T14:20:07.250+09:00"), Some(base));
        assert_eq!(parse_iso8601("2026-12-17T05:20:07.Z"), None);
    }

    #[test]
    fn parse_rejects_bad_input() {
        for bad in [
            "",
            "2026-12-17",
            "2026-12-17T",
            "2026-12-17T05",
            "2026-12-17T05:20",
            "2026-12-17T05:20:00",
            "2026-12-17T05:20:00 Z",
            "2026-12-17T05:20:00Zjunk",
            "2026-12-17T05:20:00+9",
            "2026-12-17T05:20:00+09:0",
            "2026-12-17T05:20:00+24:00",
            "2026-12-17T05:20:00+09:60",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-12-17T24:00:00Z",
            "2026-12-17T05:60:00Z",
            "2026-12-17T05:20:61Z",
            "26-12-17T05:20:00Z",
            "2026/12/17T05:20:00Z",
            "1766000000",
            "not a date",
            "2026-12-1７T05:20:00Z",
        ] {
            assert_eq!(parse_iso8601(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn parse_leap_second_and_epoch_edges() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601("1969-12-31T23:59:59Z"), Some(-1));
        assert_eq!(
            parse_iso8601("2016-12-31T23:59:60Z"),
            parse_iso8601("2017-01-01T00:00:00Z")
        );
        assert_eq!(
            parse_iso8601("2024-02-29T12:00:00Z")
                .map(to_iso8601)
                .as_deref(),
            Some("2024-02-29T12:00:00Z")
        );
    }

    #[test]
    fn iso_round_trip() {
        for t in [
            0,
            -1,
            1,
            951_782_400,
            1_797_484_800,
            4_102_444_799,
            -2_208_988_800,
        ] {
            let s = to_iso8601(t);
            assert_eq!(parse_iso8601(&s), Some(t), "{s}");
        }
        assert_eq!(to_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(to_iso8601(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn local_clock_fields() {
        let kst = LocalClock::from_hours(9);
        let t = parse_iso8601("2026-12-18T09:00:00Z").unwrap();
        let c = kst.civil(t);
        assert_eq!((c.year, c.month, c.day), (2026, 12, 18));
        assert_eq!((c.hour, c.minute, c.second), (18, 0, 0));
        assert_eq!(c.weekday, Weekday::Fri);

        // 20:00 UTC on Friday is already Saturday 05:00 in Seoul.
        let late = parse_iso8601("2026-12-18T20:00:00Z").unwrap();
        assert_eq!(kst.civil(late).weekday, Weekday::Sat);
        assert_eq!(kst.civil(late).hour, 5);
        assert_eq!(LocalClock::UTC.civil(late).weekday, Weekday::Fri);

        // Negative, non-whole-hour offsets.
        let nst = LocalClock::new(-(3 * 3_600 + 30 * 60));
        let c = nst.civil(parse_iso8601("2026-01-01T01:00:00Z").unwrap());
        assert_eq!(
            (c.year, c.month, c.day, c.hour, c.minute),
            (2025, 12, 31, 21, 30)
        );
    }

    #[test]
    fn local_day_helpers() {
        let kst = LocalClock::from_hours(9);
        let t = parse_iso8601("2026-12-17T14:20:00+09:00").unwrap();
        let midnight = parse_iso8601("2026-12-17T00:00:00+09:00").unwrap();
        assert_eq!(kst.start_of_day(t), midnight);
        assert_eq!(kst.start_of_day(midnight), midnight);
        assert_eq!(kst.start_of_day(midnight - 1), midnight - DAY);
        assert_eq!(kst.day_number(t), kst.day_number(midnight));
        assert_eq!(kst.day_number(midnight - 1) + 1, kst.day_number(t));
    }

    #[test]
    fn hours_between_is_signed() {
        assert_eq!(hours_between(0, 5_400), 1.5);
        assert_eq!(hours_between(5_400, 0), -1.5);
    }
}
