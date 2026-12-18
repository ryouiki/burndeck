//! Korean display strings.
//!
//! Every string the rail, the hover card and the expanded panel show is
//! produced here, so the UI crate only lays text out. Fractions are
//! `0.0..=1.0`, durations are seconds, instants are UTC seconds formatted
//! through the caller's [`LocalClock`].

use crate::model::{FetchError, FetchErrorClass, Provider};
use crate::pace::Band;
use crate::time::{self, EpochSecs, LocalClock};

/// Shown where a value is unknown.
pub const DASH: &str = "—";
/// Separator between the parts of a one-line summary.
pub const SEP: &str = " · ";

/// Caption / exclusion reason of a manual account.
pub const MANUAL: &str = "수동";
/// Status column text of a manual account.
pub const MANUAL_ENTRY: &str = "자동 조회 꺼짐";
pub const SIGN_IN_NEEDED: &str = "로그인 필요";
pub const UNKNOWN: &str = "미확인";
/// The usage query itself is being throttled.
pub const RATE_LIMITED: &str = "조회 제한";
/// Short window at or above the lock threshold with no known reset time.
pub const LOCKED: &str = "잠김";
/// Exclusion reason of a live account that wastes nothing.
pub const CRUISING: &str = "순항";
/// A window that holds no usage and whose clock has not started.
pub const NOT_STARTED: &str = "미시작";
/// Exclusion reason of an account without a long window.
pub const NO_LIMIT_INFO: &str = "한도 정보 없음";
/// Exclusion reason of an account whose long window has usage but no reset
/// time or no length.
pub const NO_RESET_INFO: &str = "리셋 정보 없음";
/// Exclusion reason of an account whose long window carries no usage number.
pub const NO_USAGE_INFO: &str = "사용량 정보 없음";
pub const ENTERPRISE_SHARED_QUOTA: &str = "Enterprise 공유 한도";
pub const NO_PERSONAL_USAGE: &str = "개인 사용량을 조회할 수 없습니다.";

/// Localised text only. A collector's raw detail must never reach the UI or CLI.
pub fn fetch_error_reason(provider: Provider, error: &FetchError) -> String {
    if error.is_shared_quota(provider) {
        format!("{ENTERPRISE_SHARED_QUOTA}{SEP}{NO_PERSONAL_USAGE}")
    } else if error.codex_renewal_pending(provider) {
        if error.detail == FetchError::CODEX_EXPIRY_UNKNOWN {
            "만료 시각 미확인".to_string()
        } else {
            "인증 갱신 필요".to_string()
        }
    } else {
        error_reason(error.class).to_string()
    }
}

/// Shown in place of an age when the reading is dated after "now" (the
/// clock was wrong when it was taken).
pub const AGE_UNKNOWN: &str = "시각 불명";
/// Marks an assumed (rolled-over) value.
pub const ESTIMATED: &str = "추정";
/// Title of the NEXT capsule.
pub const NEXT_HEADING: &str = "지금";
/// Capsule text when no account qualifies.
pub const NEXT_NONE: &str = "태울 계정 없음";
/// Heading of the ranked list in the expanded panel.
pub const QUEUE_HEADING: &str = "지금 태울 순서";
/// Prefix of the exclusion line.
pub const EXCLUDED_PREFIX: &str = "제외: ";
/// Appended to a ranked row whose reset is still far away.
pub const NOT_URGENT: &str = "급하진 않음";

/// A length of time: `"1일 3시간"`, `"2일"`, `"3시간 20분"`, `"3시간"`,
/// `"45분"`, and `"곧"` for anything under a minute (including negatives).
/// Values are truncated, not rounded: 59 m 59 s is `"59분"`.
pub fn duration(secs: i64) -> String {
    if secs < time::MINUTE {
        return "곧".to_string();
    }
    let minutes = secs / time::MINUTE;
    if minutes < 60 {
        return format!("{minutes}분");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return match minutes % 60 {
            0 => format!("{hours}시간"),
            m => format!("{hours}시간 {m}분"),
        };
    }
    match hours % 24 {
        0 => format!("{}일", hours / 24),
        h => format!("{}일 {h}시간", hours / 24),
    }
}

/// [`duration`] for a fractional number of hours (as in `Pace::hours_left`).
pub fn duration_hours(hours: f64) -> String {
    if hours.is_finite() {
        duration((hours * time::HOUR as f64).round() as i64)
    } else {
        DASH.to_string()
    }
}

/// How long ago: `"방금"` under a minute, `"6분 전"`, `"9시간 전"`, `"2일 전"`.
/// Only the largest unit is shown.
pub fn age(secs: i64) -> String {
    if secs < time::MINUTE {
        "방금".to_string()
    } else if secs < time::HOUR {
        format!("{}분 전", secs / time::MINUTE)
    } else if secs < time::DAY {
        format!("{}시간 전", secs / time::HOUR)
    } else {
        format!("{}일 전", secs / time::DAY)
    }
}

/// [`AGE_UNKNOWN`] for the rail cell.
pub const AGE_UNKNOWN_COMPACT: &str = "불명";

/// [`duration`] in the compact form the 44 px rail cell has room for (the
/// notation of the design spec's wireframe): no spaces and `h` for hours.
/// `"1일18h"`, `"2일"`, `"3h20분"`, `"3h"`, `"45분"`, `"곧"`. Truncates like
/// [`duration`].
pub fn duration_compact(secs: i64) -> String {
    if secs < time::MINUTE {
        return "곧".to_string();
    }
    let minutes = secs / time::MINUTE;
    if minutes < 60 {
        return format!("{minutes}분");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return match minutes % 60 {
            0 => format!("{hours}h"),
            m => format!("{hours}h{m}분"),
        };
    }
    match hours % 24 {
        0 => format!("{}일", hours / 24),
        h => format!("{}일{h}h", hours / 24),
    }
}

/// [`age`] in the compact form of the rail cell: `"방금"`, `"6분전"`,
/// `"9h전"`, `"2일전"`.
pub fn age_compact(secs: i64) -> String {
    if secs < time::MINUTE {
        "방금".to_string()
    } else if secs < time::HOUR {
        format!("{}분전", secs / time::MINUTE)
    } else if secs < time::DAY {
        format!("{}h전", secs / time::HOUR)
    } else {
        format!("{}일전", secs / time::DAY)
    }
}

/// [`error_reason`] as one short word for the rail cell. The full reason
/// stays in the hover card and the status column.
pub fn error_reason_compact(class: FetchErrorClass) -> &'static str {
    match class {
        FetchErrorClass::SignIn => "로그인",
        FetchErrorClass::Expired => "만료",
        FetchErrorClass::RateLimited => "제한",
        FetchErrorClass::Unsupported => "미지원",
        FetchErrorClass::Network => "끊김",
        FetchErrorClass::Parse => "형식",
        FetchErrorClass::Unknown => "오류",
    }
}

/// Local wall-clock time, `"14:26"`.
pub fn clock_time(t: EpochSecs, clock: &LocalClock) -> String {
    let c = clock.civil(t);
    format!("{:02}:{:02}", c.hour, c.minute)
}

/// Weekday and local time, `"금 18:00"`.
pub fn weekday_time(t: EpochSecs, clock: &LocalClock) -> String {
    let c = clock.civil(t);
    format!("{} {:02}:{:02}", c.weekday.ko(), c.hour, c.minute)
}

/// A reset stamp. Within the next seven days (or in the past) this is
/// [`weekday_time`], `"금 18:00"`; further away the weekday would be
/// ambiguous, so the date is used instead, `"1/14 18:00"`.
pub fn reset_stamp(t: EpochSecs, now: EpochSecs, clock: &LocalClock) -> String {
    if t.saturating_sub(now) < 7 * time::DAY {
        weekday_time(t, clock)
    } else {
        let c = clock.civil(t);
        format!("{}/{} {:02}:{:02}", c.month, c.day, c.hour, c.minute)
    }
}

/// `"금 18:00 리셋"`.
pub fn reset_line(t: EpochSecs, now: EpochSecs, clock: &LocalClock) -> String {
    format!("{} 리셋", reset_stamp(t, now, clock))
}

/// Whole percent of a fraction, `0.38` -> `"38%"`. Rounds to nearest.
pub fn percent(fraction: f64) -> String {
    if fraction.is_finite() {
        format!("{}%", (fraction * 100.0).round() as i64)
    } else {
        DASH.to_string()
    }
}

/// [`percent`], or [`DASH`] when the value is unknown.
pub fn percent_opt(fraction: Option<f64>) -> String {
    fraction.map_or_else(|| DASH.to_string(), percent)
}

/// `"38% 사용"`.
pub fn used_line(used: f64) -> String {
    format!("{} 사용", percent(used))
}

/// What is left of a window, from the fraction used: `0.38` -> `"62% 남음"`.
pub fn remaining(used: f64) -> String {
    format!("{} 남음", percent(1.0 - used))
}

/// Signed pace gap in percentage points: `0.122` -> `"+12%p"`, `-0.24` -> `"-24%p"`.
pub fn gap_pp(gap: f64) -> String {
    let pp = (gap * 100.0).round() as i64;
    if pp > 0 {
        format!("+{pp}%p")
    } else {
        format!("{pp}%p")
    }
}

/// The forecast sentence of the hover card: `"이 속도면 리셋 때 55%가 버려져요"`.
pub fn forecast_waste(waste: f64) -> String {
    format!("이 속도면 리셋 때 {}가 버려져요", percent(waste))
}

/// Forecast when nothing will be left over.
pub fn forecast_full() -> String {
    "이 속도면 리셋 전에 다 써요".to_string()
}

/// Forecast for an over-pace window: `"이 속도면 토 15시쯤 소진돼요"`.
pub fn forecast_exhaust(at: EpochSecs, clock: &LocalClock) -> String {
    format!("이 속도면 {}돼요", exhaust_stamp(at, clock))
}

/// Forecast once the limit is used up.
pub fn forecast_done() -> String {
    "한도를 다 썼어요".to_string()
}

/// Forecast for a window whose reset time has passed without a new reading.
pub fn forecast_estimated() -> String {
    "리셋된 것으로 추정돼요".to_string()
}

/// Forecast for a window that has not started (no usage, no reset time).
pub fn forecast_not_started() -> String {
    "아직 쓰지 않았어요 · 쓰기 시작하면 시간이 흘러요".to_string()
}

/// `"토 15시쯤 소진"`, the hour the limit runs out (rounded to the nearest hour).
pub fn exhaust_stamp(at: EpochSecs, clock: &LocalClock) -> String {
    let c = clock.civil(at.saturating_add(30 * time::MINUTE));
    format!("{} {}시쯤 소진", c.weekday.ko(), c.hour)
}

/// Ranked-list note: `"55% 버려질 예정"`.
pub fn waste_planned(waste: f64) -> String {
    format!("{} 버려질 예정", percent(waste))
}

/// Second line of the NEXT capsule: `"62% 남음 · 1일 3시간"`. `secs_left` is
/// the time to the long-window reset; `None` leaves the time out.
pub fn next_sub(used: f64, secs_left: Option<i64>) -> String {
    match secs_left {
        Some(secs) => format!("{}{SEP}{}", remaining(used), duration(secs)),
        None => remaining(used),
    }
}

/// Second line of the NEXT capsule for a window that has not started:
/// `"100% 남음 · 미시작"`.
pub fn next_sub_not_started(used: f64) -> String {
    format!("{}{SEP}{NOT_STARTED}", remaining(used))
}

/// Ranked-list note for a window that has not started: `"미사용 · 리셋 시각 미확인"`.
pub fn not_started_note() -> String {
    "미사용 · 리셋 시각 미확인".into()
}

/// Why the last fetch failed, in two or three words. Shown as the caption
/// of an account without data and as a secondary note next to a stale value.
pub fn error_reason(class: FetchErrorClass) -> &'static str {
    match class {
        FetchErrorClass::SignIn => SIGN_IN_NEEDED,
        FetchErrorClass::Expired => "토큰 만료",
        FetchErrorClass::RateLimited => RATE_LIMITED,
        FetchErrorClass::Unsupported => "지원 안 됨",
        FetchErrorClass::Network => "연결 실패",
        FetchErrorClass::Parse => "형식 오류",
        FetchErrorClass::Unknown => "오류",
    }
}

/// Footer of the expanded panel: `"마지막 갱신 14:18 · 다음 14:26"`.
/// `last` is [`crate::board::Board::last_updated`]; `next` is the time of
/// the next scheduled poll, which only the caller knows. Without `next` the
/// second half is left out; without `last` there is no line.
pub fn updated_line(
    last: Option<EpochSecs>,
    next: Option<EpochSecs>,
    clock: &LocalClock,
) -> Option<String> {
    let last = last?;
    let mut line = format!("마지막 갱신 {}", clock_time(last, clock));
    if let Some(next) = next {
        line.push_str(&format!("{SEP}다음 {}", clock_time(next, clock)));
    }
    Some(line)
}

/// Exclusion reason of a locked account: `"45분 뒤 풀림"`.
pub fn unlock_in(secs: i64) -> String {
    if secs < time::MINUTE {
        "곧 풀림".to_string()
    } else {
        format!("{} 뒤 풀림", duration(secs))
    }
}

/// Exclusion reason of a stale account: `"9시간 전 값"`.
pub fn stale_value(age_secs: i64) -> String {
    format!("{} 값", age(age_secs))
}

/// Status column text of an over-pace account: `"과속 +12%p"`.
pub fn over_pace(gap: f64) -> String {
    format!("{} {}", Band::Over.ko(), gap_pp(gap))
}

/// Join `(label, reason)` pairs into the exclusion line:
/// `"제외: Codex 45분 뒤 풀림 · Claude A 순항"`. `None` when there are no pairs.
pub fn excluded_line<'a>(items: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let parts: Vec<String> = items
        .into_iter()
        .map(|(label, reason)| format!("{label} {reason}"))
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(format!("{EXCLUDED_PREFIX}{}", parts.join(SEP)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::parse_iso8601;

    const KST: LocalClock = LocalClock::from_hours(9);
    const M: i64 = time::MINUTE;
    const H: i64 = time::HOUR;
    const D: i64 = time::DAY;

    fn at(s: &str) -> EpochSecs {
        parse_iso8601(s).unwrap()
    }

    #[test]
    fn durations() {
        assert_eq!(duration(D + 3 * H), "1일 3시간");
        assert_eq!(duration(D + 3 * H + 59 * M), "1일 3시간");
        assert_eq!(duration(2 * D), "2일");
        assert_eq!(duration(2 * D + 59 * M), "2일");
        assert_eq!(duration(6 * D + 2 * H), "6일 2시간");
        assert_eq!(duration(3 * H + 20 * M), "3시간 20분");
        assert_eq!(duration(3 * H), "3시간");
        assert_eq!(duration(23 * H + 59 * M + 59), "23시간 59분");
        assert_eq!(duration(45 * M), "45분");
        assert_eq!(duration(45 * M + 59), "45분");
        assert_eq!(duration(M), "1분");
        assert_eq!(duration(59), "곧");
        assert_eq!(duration(0), "곧");
        assert_eq!(duration(-500), "곧");
        assert_eq!(duration_hours(27.0), "1일 3시간");
        assert_eq!(duration_hours(0.75), "45분");
        assert_eq!(duration_hours(f64::NAN), DASH);
    }

    #[test]
    fn ages() {
        assert_eq!(age(-5), "방금");
        assert_eq!(age(59), "방금");
        assert_eq!(age(6 * M), "6분 전");
        assert_eq!(age(59 * M + 59), "59분 전");
        assert_eq!(age(9 * H), "9시간 전");
        assert_eq!(age(5 * H + 8 * M), "5시간 전");
        assert_eq!(age(23 * H + 59 * M), "23시간 전");
        assert_eq!(age(2 * D + 5 * H), "2일 전");
    }

    #[test]
    fn compact_forms_for_the_rail_cell() {
        assert_eq!(duration_compact(D + 18 * H + 59 * M), "1일18h");
        assert_eq!(duration_compact(2 * D + 59 * M), "2일");
        assert_eq!(duration_compact(12 * D + 21 * H), "12일21h");
        assert_eq!(duration_compact(3 * H + 20 * M), "3h20분");
        assert_eq!(duration_compact(3 * H), "3h");
        assert_eq!(duration_compact(23 * H + 59 * M + 59), "23h59분");
        assert_eq!(duration_compact(45 * M + 59), "45분");
        assert_eq!(duration_compact(59), "곧");
        assert_eq!(duration_compact(-500), "곧");
        assert_eq!(age_compact(-5), "방금");
        assert_eq!(age_compact(6 * M), "6분전");
        assert_eq!(age_compact(59 * M + 59), "59분전");
        assert_eq!(age_compact(5 * H + 8 * M), "5h전");
        assert_eq!(age_compact(2 * D + 5 * H), "2일전");
        for bad in [i64::MIN, i64::MAX] {
            assert!(!duration_compact(bad).is_empty());
            assert!(!age_compact(bad).is_empty());
        }
        // Same breakpoints as the long forms: only the notation differs.
        for secs in [0, 59, M, 59 * M, H, H + M, 23 * H, D, D + H, 9 * D + 23 * H] {
            let long = duration(secs).replace("시간", "h").replace(' ', "");
            assert_eq!(duration_compact(secs), long, "{secs}");
            let long = age(secs).replace("시간", "h").replace(' ', "");
            assert_eq!(age_compact(secs), long, "{secs}");
        }
        // Every compact reason is at most three characters wide.
        for class in [
            FetchErrorClass::SignIn,
            FetchErrorClass::Expired,
            FetchErrorClass::RateLimited,
            FetchErrorClass::Unsupported,
            FetchErrorClass::Network,
            FetchErrorClass::Parse,
            FetchErrorClass::Unknown,
        ] {
            let word = error_reason_compact(class);
            assert!((2..=3).contains(&word.chars().count()), "{word}");
        }
        assert_eq!(error_reason_compact(FetchErrorClass::SignIn), "로그인");
    }

    #[test]
    fn stamps_use_the_local_clock() {
        let now = at("2026-12-17T14:20:00+09:00");
        let fri = at("2026-12-18T18:00:00+09:00");
        assert_eq!(weekday_time(fri, &KST), "금 18:00");
        assert_eq!(weekday_time(fri, &LocalClock::UTC), "금 09:00");
        assert_eq!(weekday_time(fri, &LocalClock::from_hours(-8)), "금 01:00");
        assert_eq!(
            weekday_time(at("2026-12-18T00:05:00+09:00"), &LocalClock::UTC),
            "목 15:05"
        );
        assert_eq!(clock_time(at("2026-12-17T14:26:00+09:00"), &KST), "14:26");
        assert_eq!(clock_time(at("2026-12-17T00:00:00+09:00"), &KST), "00:00");

        assert_eq!(reset_stamp(fri, now, &KST), "금 18:00");
        assert_eq!(reset_line(fri, now, &KST), "금 18:00 리셋");
        // Six days and 23 hours ahead still reads as a weekday.
        assert_eq!(reset_stamp(now + 7 * D - H, now, &KST), "목 13:20");
        // A monthly reset four weeks away needs the date.
        assert_eq!(
            reset_stamp(at("2027-01-14T18:00:00+09:00"), now, &KST),
            "1/14 18:00"
        );
        assert_eq!(reset_stamp(now + 7 * D, now, &KST), "12/24 14:20");
        // A reset in the past (stale data) keeps the weekday form.
        assert_eq!(reset_stamp(now - 2 * D, now, &KST), "화 14:20");
    }

    #[test]
    fn percents() {
        assert_eq!(percent(0.38), "38%");
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(0.544), "54%");
        assert_eq!(percent(0.545), "55%");
        assert_eq!(percent(0.004), "0%");
        assert_eq!(percent(f64::NAN), DASH);
        assert_eq!(percent_opt(None), DASH);
        assert_eq!(percent_opt(Some(0.06)), "6%");
        assert_eq!(used_line(0.38), "38% 사용");
        assert_eq!(remaining(0.38), "62% 남음");
        assert_eq!(remaining(1.0), "0% 남음");
        assert_eq!(remaining(0.0), "100% 남음");
        assert_eq!(gap_pp(0.122), "+12%p");
        assert_eq!(gap_pp(-0.24), "-24%p");
        assert_eq!(gap_pp(0.001), "0%p");
        assert_eq!(over_pace(0.122), "과속 +12%p");
    }

    #[test]
    fn forecasts() {
        assert_eq!(forecast_waste(0.55), "이 속도면 리셋 때 55%가 버려져요");
        assert_eq!(forecast_waste(0.544), "이 속도면 리셋 때 54%가 버려져요");
        assert_eq!(waste_planned(0.55), "55% 버려질 예정");
        // Saturday 15:10 and 14:40 both read as "about 3 o'clock".
        assert_eq!(
            exhaust_stamp(at("2026-12-19T15:10:00+09:00"), &KST),
            "토 15시쯤 소진"
        );
        assert_eq!(
            exhaust_stamp(at("2026-12-19T14:40:00+09:00"), &KST),
            "토 15시쯤 소진"
        );
        assert_eq!(
            exhaust_stamp(at("2026-12-19T23:45:00+09:00"), &KST),
            "일 0시쯤 소진"
        );
        assert_eq!(
            forecast_exhaust(at("2026-12-19T15:10:00+09:00"), &KST),
            "이 속도면 토 15시쯤 소진돼요"
        );
        assert!(!forecast_full().is_empty());
        assert!(!forecast_done().is_empty());
        assert!(forecast_estimated().contains(ESTIMATED));
    }

    #[test]
    fn next_capsule_and_exclusions() {
        assert_eq!(next_sub(0.38, Some(D + 3 * H)), "62% 남음 · 1일 3시간");
        assert_eq!(next_sub(0.38, None), "62% 남음");
        assert_eq!(unlock_in(45 * M), "45분 뒤 풀림");
        assert_eq!(unlock_in(2 * H + 5 * M), "2시간 5분 뒤 풀림");
        assert_eq!(unlock_in(20), "곧 풀림");
        assert_eq!(stale_value(9 * H), "9시간 전 값");
        assert_eq!(CRUISING, "순항");
        assert_eq!(MANUAL, "수동");
        assert_eq!(
            excluded_line([
                ("Codex", "45분 뒤 풀림"),
                ("Claude A", "순항"),
                ("엔터프라이즈", "수동")
            ])
            .as_deref(),
            Some("제외: Codex 45분 뒤 풀림 · Claude A 순항 · 엔터프라이즈 수동")
        );
        assert_eq!(excluded_line(std::iter::empty::<(&str, &str)>()), None);
        assert_eq!(next_sub_not_started(0.0), "100% 남음 · 미시작");
        assert_eq!(not_started_note(), "미사용 · 리셋 시각 미확인");
        assert!(!forecast_not_started().is_empty());
    }

    #[test]
    fn error_reasons_and_footer() {
        use FetchErrorClass::*;
        let all = [
            SignIn,
            Expired,
            RateLimited,
            Unsupported,
            Network,
            Parse,
            Unknown,
        ];
        let texts: Vec<&str> = all.iter().map(|c| error_reason(*c)).collect();
        assert_eq!(
            texts,
            [
                "로그인 필요",
                "토큰 만료",
                "조회 제한",
                "지원 안 됨",
                "연결 실패",
                "형식 오류",
                "오류"
            ]
        );
        // Short enough for the 10 px caption under a ring.
        assert!(texts.iter().all(|t| t.chars().count() <= 6));

        let last = at("2026-12-17T14:18:00+09:00");
        let next = at("2026-12-17T14:26:00+09:00");
        assert_eq!(
            updated_line(Some(last), Some(next), &KST).as_deref(),
            Some("마지막 갱신 14:18 · 다음 14:26")
        );
        assert_eq!(
            updated_line(Some(last), None, &KST).as_deref(),
            Some("마지막 갱신 14:18")
        );
        assert_eq!(updated_line(None, Some(next), &KST), None);
    }

    #[test]
    fn extreme_instants_format_without_panicking() {
        let now = at("2026-12-17T14:20:00+09:00");
        for bad in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
            for clock in [KST, LocalClock::from_hours(-12), LocalClock::UTC] {
                assert!(!reset_stamp(bad, now, &clock).is_empty());
                assert!(!reset_stamp(now, bad, &clock).is_empty());
                assert!(!reset_line(bad, bad, &clock).is_empty());
                assert!(!weekday_time(bad, &clock).is_empty());
                assert!(!clock_time(bad, &clock).is_empty());
                assert!(!exhaust_stamp(bad, &clock).is_empty());
                assert!(updated_line(Some(bad), Some(bad), &clock).is_some());
            }
            assert!(!duration(bad).is_empty());
            assert!(!age(bad).is_empty());
            assert!(!unlock_in(bad).is_empty());
            assert!(!stale_value(bad).is_empty());
            assert!(!next_sub(0.5, Some(bad)).is_empty());
        }
    }
}
