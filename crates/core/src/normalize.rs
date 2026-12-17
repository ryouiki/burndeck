//! Turning provider-shaped numbers into the common model.
//!
//! - [`classify_window`]: window role from its length, never its position.
//! - [`select_windows`]: which window is "the" long one and "the" short one.
//! - [`effective`]: what a window looks like *now*, when its reset time may
//!   already have passed.
//! - [`epoch_from_json`]: the timestamp shapes providers use, with junk
//!   rejected ([`sane_epoch`]).

use serde::{Deserialize, Serialize};

use crate::model::{UsageWindow, WindowKind};
use crate::time::{self, EpochSecs};

/// Length, in minutes, of the two windows collectors most often have to name
/// themselves because the provider only labels them.
pub const FIVE_HOURS_MIN: u32 = 300;
pub const WEEK_MIN: u32 = 10_080;
/// A nominal 30-day month. Anything in `40000..=46000` minutes counts as
/// monthly. Pass the real length when the provider states it; with only a
/// "monthly" label pass this (see [`crate::pace::effective_window_hours`]
/// for what happens in a 31-day month).
pub const MONTH_MIN: u32 = 43_200;

/// 2000-01-01T00:00:00Z. Instants before this are not real timestamps.
pub const MIN_SANE_EPOCH: EpochSecs = 946_684_800;
/// 2100-01-01T00:00:00Z. Instants from here on are not real timestamps.
pub const MAX_SANE_EPOCH: EpochSecs = 4_102_444_800;

/// `Some(t)` when `t` lies in [`MIN_SANE_EPOCH`]`..`[`MAX_SANE_EPOCH`],
/// otherwise `None`. Zero and negative sentinels, Go's year-1 "zero time",
/// milliseconds mistaken for seconds and float overflow all fall outside.
pub fn sane_epoch(t: EpochSecs) -> Option<EpochSecs> {
    (MIN_SANE_EPOCH..MAX_SANE_EPOCH).contains(&t).then_some(t)
}

/// Classify a window by its length alone.
///
/// | minutes | kind |
/// |---|---|
/// | `240..=360` (about 5 h) | [`WindowKind::Short`] |
/// | `10080` (7 days) | [`WindowKind::Long`] |
/// | `40000..=46000` (28 to 31 days) | [`WindowKind::Long`] |
/// | anything else (daily 1440, 0, ...) | [`WindowKind::Other`] |
pub fn classify_window(minutes: u32) -> WindowKind {
    match minutes {
        240..=360 => WindowKind::Short,
        WEEK_MIN | 40_000..=46_000 => WindowKind::Long,
        _ => WindowKind::Other,
    }
}

/// Clamp a usage fraction into `0.0..=1.0`. `NaN` and infinities give `None`.
pub fn clamp_unit(v: f64) -> Option<f64> {
    v.is_finite().then(|| v.clamp(0.0, 1.0))
}

/// Indices into a window list: the primary long window, the primary short
/// window and everything else (in the original order).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WindowSelection {
    pub long: Option<usize>,
    pub short: Option<usize>,
    pub extras: Vec<usize>,
}

/// Choose the primary long and short windows, going by the usage numbers as
/// the provider reported them.
///
/// The primary **long** window is the best [`WindowKind::Long`] window by
/// these rules, in order:
/// 1. a window with a usage number beats one without;
/// 2. the pool named by `primary_scope` (the account's `primary_scope`
///    setting, compared without regard to ASCII case) beats the others;
/// 3. a window with `scope == None` (the overall pool) beats a scoped one
///    (per-model, per-product);
/// 4. the most-used window wins (it is the one that binds first);
/// 5. on a tie the earlier window wins.
///
/// The primary **short** window is taken from the same pool: among the
/// [`WindowKind::Short`] windows whose scope equals the long window's scope
/// the best one by rules 1, 4 and 5. Only when that pool has no short window
/// (or there is no long window) do rules 1 to 5 apply to all short windows.
/// This keeps the lock, the ring and the score about one pool.
///
/// Every window that is not chosen, of any kind, is an extra.
pub fn select_windows(windows: &[UsageWindow], primary_scope: Option<&str>) -> WindowSelection {
    select_by(windows, primary_scope, &|w| w.used.and_then(clamp_unit))
}

/// [`select_windows`], going by what each window holds at `now`
/// ([`effective`]): a window whose reset passed after the reading (`as_of`)
/// counts as empty, so it does not out-rank a window with real usage.
pub fn select_windows_at(
    windows: &[UsageWindow],
    primary_scope: Option<&str>,
    as_of: EpochSecs,
    now: EpochSecs,
) -> WindowSelection {
    select_by(windows, primary_scope, &|w| effective(w, as_of, now).used)
}

fn same_scope(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.trim().eq_ignore_ascii_case(b.trim()),
        _ => false,
    }
}

fn select_by(
    windows: &[UsageWindow],
    primary_scope: Option<&str>,
    usage: &dyn Fn(&UsageWindow) -> Option<f64>,
) -> WindowSelection {
    // (has a number, pinned, un-scoped, usage); larger is better.
    let key = |w: &UsageWindow| {
        let used = usage(w);
        (
            used.is_some(),
            primary_scope.is_some() && same_scope(primary_scope, w.scope.as_deref()),
            w.scope.is_none(),
            used.unwrap_or(0.0),
        )
    };
    let best = |kind: WindowKind, pool: Option<Option<&str>>| {
        let mut best: Option<(usize, (bool, bool, bool, f64))> = None;
        for (i, w) in windows.iter().enumerate() {
            if w.kind != kind || pool.is_some_and(|p| !same_scope(p, w.scope.as_deref())) {
                continue;
            }
            let k = key(w);
            if best.is_none_or(|(_, b)| k > b) {
                best = Some((i, k));
            }
        }
        best.map(|(i, _)| i)
    };
    let long = best(WindowKind::Long, None);
    let short = long
        .and_then(|l| best(WindowKind::Short, Some(windows[l].scope.as_deref())))
        .or_else(|| best(WindowKind::Short, None));
    let extras = (0..windows.len())
        .filter(|i| Some(*i) != long && Some(*i) != short)
        .collect();
    WindowSelection {
        long,
        short,
        extras,
    }
}

/// The first reset instant strictly after `now`, stepping `resets_at` forward
/// by whole windows. Returns `resets_at` unchanged when it is still ahead or
/// when `window_minutes` is 0. Saturates instead of overflowing.
pub fn roll_forward(resets_at: EpochSecs, window_minutes: u32, now: EpochSecs) -> EpochSecs {
    let len = i64::from(window_minutes) * time::MINUTE;
    if resets_at > now || len == 0 {
        return resets_at;
    }
    let steps = (now.saturating_sub(resets_at) / len).saturating_add(1);
    resets_at.saturating_add(steps.saturating_mul(len))
}

/// A window as it should be shown at a given instant.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Effective {
    pub used: Option<f64>,
    pub resets_at: Option<EpochSecs>,
    /// True when the stored reset time has passed and the values here are an
    /// assumption ("추정"), not something the provider said.
    pub estimated: bool,
    /// True when the window holds no usage and has no reset time: its clock
    /// starts with the next request ("미시작").
    pub not_started: bool,
}

/// What a window read at `as_of` looks like at `now`.
///
/// 1. `resets_at > now`: returned as stored.
/// 2. `as_of < resets_at <= now` (the reset passed after the reading): the
///    window is treated as fresh, `used = 0`, `estimated = true`, and
///    - a [`WindowKind::Short`] window gets `resets_at = None`, because a
///      5 hour window only starts with the next request;
///    - any other window with a known length gets the next reset on the same
///      cadence, `resets_at + k * length` (see [`roll_forward`]);
///    - a window of unknown length gets `resets_at = None`.
/// 3. `resets_at <= as_of` (the provider reported the usage *after* its own
///    reset time, or the time is a stale leftover): the usage stands and the
///    reset time is treated as unknown.
/// 4. No usable reset time, known length, and the reading is at least one
///    full window old: the window must have reset since, so it is fresh
///    (`used = 0`, `resets_at = None`, `estimated = true`).
/// 5. Otherwise the window is returned as stored, without a reset time.
///
/// `not_started` is set whenever the result has `used == 0` and no reset
/// time.
pub fn effective(window: &UsageWindow, as_of: EpochSecs, now: EpochSecs) -> Effective {
    let fresh = |next: Option<EpochSecs>| Effective {
        used: Some(0.0),
        resets_at: next,
        estimated: true,
        not_started: next.is_none(),
    };
    let used = window.used.and_then(clamp_unit);
    match window.resets_at {
        Some(reset) if reset > now => {
            return Effective {
                used,
                resets_at: Some(reset),
                estimated: false,
                not_started: false,
            }
        }
        Some(reset) if reset > as_of => {
            return fresh(match (window.kind, window.window_minutes) {
                (WindowKind::Short, _) | (_, None) | (_, Some(0)) => None,
                (_, Some(minutes)) => Some(roll_forward(reset, minutes, now)),
            })
        }
        _ => {}
    }
    let window_secs = window
        .window_minutes
        .filter(|m| *m > 0)
        .map(|m| i64::from(m) * time::MINUTE);
    if window_secs.is_some_and(|len| now.saturating_sub(as_of) >= len) {
        return fresh(None);
    }
    Effective {
        used,
        resets_at: None,
        estimated: false,
        not_started: used.is_some_and(|u| u <= 0.0),
    }
}

/// Read a timestamp the way providers write them.
///
/// - a JSON number is epoch seconds, milliseconds, microseconds or
///   nanoseconds, told apart by magnitude ([`epoch_from_number`]);
/// - a JSON string is ISO 8601 ([`time::parse_iso8601`]) or a number in a
///   string, read as above.
///
/// Anything else (null, bool, array, a date-only string) gives `None`, and
/// so does any instant outside the sane range ([`sane_epoch`]): `0`, a
/// negative number, `"0001-01-01T00:00:00Z"`, `1e300`.
pub fn epoch_from_json(value: &serde_json::Value) -> Option<EpochSecs> {
    match value {
        serde_json::Value::Number(n) => epoch_from_number(n.as_f64()?),
        serde_json::Value::String(s) => {
            let s = s.trim();
            match time::parse_iso8601(s) {
                Some(t) => sane_epoch(t),
                None => epoch_from_number(s.parse::<f64>().ok()?),
            }
        }
        _ => None,
    }
}

/// Epoch seconds from a number in seconds (`< 1e11`), milliseconds
/// (`< 1e14`), microseconds (`< 1e17`) or nanoseconds. The fraction is
/// dropped. `None` for a non-finite number and for a result outside the sane
/// range ([`sane_epoch`]).
pub fn epoch_from_number(n: f64) -> Option<EpochSecs> {
    if !n.is_finite() {
        return None;
    }
    let magnitude = n.abs();
    let secs = if magnitude >= 1e17 {
        n / 1e9
    } else if magnitude >= 1e14 {
        n / 1e6
    } else if magnitude >= 1e11 {
        n / 1e3
    } else {
        n
    }
    .floor();
    if secs < MIN_SANE_EPOCH as f64 || secs >= MAX_SANE_EPOCH as f64 {
        return None;
    }
    Some(secs as EpochSecs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_by_duration_only() {
        for m in [240, 299, 300, 301, 360] {
            assert_eq!(classify_window(m), WindowKind::Short, "{m}");
        }
        for m in [10_080, 40_000, 40_320, 43_200, 44_640, 46_000] {
            assert_eq!(classify_window(m), WindowKind::Long, "{m}");
        }
        for m in [
            0, 1, 60, 239, 361, 1_440, 10_079, 10_081, 20_160, 39_999, 46_001, 525_600,
        ] {
            assert_eq!(classify_window(m), WindowKind::Other, "{m}");
        }
    }

    #[test]
    fn clamp_unit_handles_junk() {
        assert_eq!(clamp_unit(0.5), Some(0.5));
        assert_eq!(clamp_unit(-3.0), Some(0.0));
        assert_eq!(clamp_unit(3.0), Some(1.0));
        assert_eq!(clamp_unit(f64::NAN), None);
        assert_eq!(clamp_unit(f64::NEG_INFINITY), None);
    }

    fn w(label: &str, minutes: u32, used: Option<f64>, scope: Option<&str>) -> UsageWindow {
        let mut w = UsageWindow::new(label, Some(minutes));
        w.used = used;
        w.scope = scope.map(str::to_string);
        w
    }

    #[test]
    fn select_prefers_the_unscoped_pool() {
        // Per-model weekly is more used, but the overall weekly is primary.
        let ws = [
            w("Fable 주간", 10_080, Some(0.90), Some("fable")),
            w("5시간", 300, Some(0.10), None),
            w("주간", 10_080, Some(0.40), None),
        ];
        let sel = select_windows(&ws, None);
        assert_eq!(sel.long, Some(2));
        assert_eq!(sel.short, Some(1));
        assert_eq!(sel.extras, vec![0]);
    }

    #[test]
    fn select_falls_back_to_most_used() {
        // Only scoped pools: the most used one is primary.
        let ws = [
            w("A 주간", 10_080, Some(0.20), Some("a")),
            w("B 주간", 10_080, Some(0.70), Some("b")),
            w("C 주간", 10_080, None, Some("c")),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(1));
        assert_eq!(select_windows(&ws, None).extras, vec![0, 2]);

        // Two unscoped long windows (weekly + monthly): most used wins.
        let ws = [
            w("주간", 10_080, Some(0.30), None),
            w("월간", 43_200, Some(0.55), None),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(1));

        // A number beats no number; ties keep the first.
        let ws = [
            w("주간", 10_080, None, None),
            w("월간", 43_200, Some(0.0), None),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(1));
        let ws = [
            w("주간", 10_080, Some(0.5), None),
            w("월간", 43_200, Some(0.5), None),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(0));
    }

    #[test]
    fn select_a_number_beats_the_scope_rule() {
        // The overall pool has no number: the scoped pool that has one is
        // what the ring can show.
        let ws = [
            w("주간", 10_080, None, None),
            w("Antigravity 주간", 10_080, Some(0.20), Some("antigravity")),
        ];
        let sel = select_windows(&ws, None);
        assert_eq!(sel.long, Some(1));
        assert_eq!(sel.extras, vec![0]);
        // With numbers on both, the overall pool is back in front.
        let ws = [
            w("주간", 10_080, Some(0.0), None),
            w("Antigravity 주간", 10_080, Some(0.20), Some("antigravity")),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(0));
    }

    #[test]
    fn select_honours_the_primary_scope() {
        let ws = [
            w("앱 주간", 10_080, Some(0.10), None),
            w("Antigravity 주간", 10_080, Some(0.70), Some("antigravity")),
            w("모델 주간", 10_080, Some(0.90), Some("model")),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(0));
        assert_eq!(select_windows(&ws, Some("antigravity")).long, Some(1));
        assert_eq!(select_windows(&ws, Some(" AntiGravity ")).long, Some(1));
        assert_eq!(select_windows(&ws, Some("model")).long, Some(2));
        // A name no window carries changes nothing.
        assert_eq!(select_windows(&ws, Some("nope")).long, Some(0));
        // The pinned pool without a number gives way to one with a number.
        let ws = [
            w("앱 주간", 10_080, Some(0.10), None),
            w("Antigravity 주간", 10_080, None, Some("antigravity")),
        ];
        assert_eq!(select_windows(&ws, Some("antigravity")).long, Some(0));
    }

    #[test]
    fn select_pairs_the_short_window_with_the_long_pool() {
        // Antigravity: two groups, each with a weekly and a 5 hour bucket.
        let ws = [
            w("Gemini 주간", 10_080, Some(0.20), Some("gemini")),
            w("Gemini 5시간", 300, Some(1.00), Some("gemini")),
            w("3P 주간", 10_080, Some(0.60), Some("3p")),
            w("3P 5시간", 300, Some(0.00), Some("3p")),
        ];
        let sel = select_windows(&ws, None);
        assert_eq!((sel.long, sel.short), (Some(2), Some(3)));
        assert_eq!(sel.extras, vec![0, 1]);
        let sel = select_windows(&ws, Some("gemini"));
        assert_eq!((sel.long, sel.short), (Some(0), Some(1)));
        assert_eq!(sel.extras, vec![2, 3]);

        // The long pool has no short window: fall back to the general rule.
        let ws = [
            w("주간", 10_080, Some(0.20), None),
            w("모델 5시간", 300, Some(0.30), Some("model")),
            w("다른 5시간", 300, Some(0.50), Some("other")),
        ];
        assert_eq!(select_windows(&ws, None).short, Some(2));
        // Same pool wins even when another pool's short window is fuller.
        let ws = [
            w("주간", 10_080, Some(0.20), None),
            w("모델 5시간", 300, Some(0.99), Some("model")),
            w("5시간", 300, Some(0.10), None),
        ];
        assert_eq!(select_windows(&ws, None).short, Some(2));
        // No long window at all: the general rule picks the short one.
        let ws = [
            w("모델 5시간", 300, Some(0.99), Some("model")),
            w("5시간", 300, Some(0.10), None),
        ];
        assert_eq!(select_windows(&ws, None).short, Some(1));
    }

    #[test]
    fn select_at_uses_what_the_windows_hold_now() {
        let as_of = 1_797_484_800;
        let ws = [
            UsageWindow::from_fraction("주간", Some(WEEK_MIN), 0.90).with_resets_at(as_of + 60),
            UsageWindow::from_fraction("월간", Some(MONTH_MIN), 0.50)
                .with_resets_at(as_of + 86_400),
        ];
        assert_eq!(select_windows(&ws, None).long, Some(0));
        assert_eq!(
            select_windows_at(&ws, None, as_of, as_of + 59).long,
            Some(0)
        );
        // The weekly reset has passed: it now counts as empty.
        assert_eq!(
            select_windows_at(&ws, None, as_of, as_of + 60).long,
            Some(1)
        );
    }

    #[test]
    fn select_with_nothing_to_pick() {
        assert_eq!(select_windows(&[], None), WindowSelection::default());
        let ws = [w("일간", 1_440, Some(0.5), None)];
        let sel = select_windows(&ws, None);
        assert_eq!((sel.long, sel.short), (None, None));
        assert_eq!(sel.extras, vec![0]);
    }

    #[test]
    fn roll_forward_steps_whole_windows() {
        let week = i64::from(WEEK_MIN) * 60;
        assert_eq!(roll_forward(1_000, WEEK_MIN, 999), 1_000);
        assert_eq!(roll_forward(1_000, WEEK_MIN, 1_000), 1_000 + week);
        assert_eq!(roll_forward(1_000, WEEK_MIN, 1_001), 1_000 + week);
        assert_eq!(
            roll_forward(1_000, WEEK_MIN, 1_000 + week - 1),
            1_000 + week
        );
        assert_eq!(
            roll_forward(1_000, WEEK_MIN, 1_000 + week),
            1_000 + 2 * week
        );
        assert_eq!(
            roll_forward(1_000, WEEK_MIN, 1_000 + 5 * week + 7),
            1_000 + 6 * week
        );
        assert_eq!(roll_forward(1_000, 0, 5_000), 1_000);
        // Extremes saturate.
        assert_eq!(roll_forward(i64::MAX, WEEK_MIN, 0), i64::MAX);
        let _ = roll_forward(i64::MIN, WEEK_MIN, 0);
        assert_eq!(roll_forward(0, u32::MAX, i64::MAX), i64::MAX);
    }

    fn stored(used: f64, reset: Option<EpochSecs>) -> Effective {
        Effective {
            used: Some(used),
            resets_at: reset,
            estimated: false,
            not_started: false,
        }
    }

    fn fresh(next: Option<EpochSecs>) -> Effective {
        Effective {
            used: Some(0.0),
            resets_at: next,
            estimated: true,
            not_started: next.is_none(),
        }
    }

    #[test]
    fn effective_before_and_after_reset() {
        let week = i64::from(WEEK_MIN) * 60;
        let as_of = 5_000;
        let long = UsageWindow::from_fraction("주간", Some(WEEK_MIN), 0.8).with_resets_at(10_000);
        assert_eq!(effective(&long, as_of, 9_999), stored(0.8, Some(10_000)));
        assert_eq!(effective(&long, as_of, 10_000), fresh(Some(10_000 + week)));
        assert_eq!(
            effective(&long, as_of, 10_000 + 3 * week + 5).resets_at,
            Some(10_000 + 4 * week)
        );

        let short = UsageWindow::from_fraction("5시간", Some(300), 0.97).with_resets_at(10_000);
        assert_eq!(effective(&short, as_of, 9_000).used, Some(0.97));
        assert_eq!(effective(&short, as_of, 10_001), fresh(None));

        // Unknown length: cannot guess the next reset.
        let odd = UsageWindow::from_fraction("크레딧", None, 0.5).with_resets_at(10_000);
        assert_eq!(effective(&odd, as_of, 20_000), fresh(None));

        // No reset time and no usage: passed through untouched.
        let blank = UsageWindow::new("주간", Some(WEEK_MIN));
        assert_eq!(
            effective(&blank, as_of, 20_000),
            Effective {
                used: None,
                resets_at: None,
                estimated: false,
                not_started: false
            }
        );
    }

    #[test]
    fn effective_keeps_usage_reported_after_the_reset_time() {
        // Read at 10_060 with a reset time of 10_000: the provider gave this
        // number after its own reset, so it is not rolled over.
        let long = UsageWindow::from_fraction("주간", Some(WEEK_MIN), 0.7).with_resets_at(10_000);
        assert_eq!(effective(&long, 10_060, 10_120), stored(0.7, None));
        assert_eq!(effective(&long, 10_000, 10_120), stored(0.7, None));
        // One second earlier the reset still lay ahead of the reading.
        assert!(effective(&long, 9_999, 10_120).estimated);
        // A zero sentinel is the same case.
        let zero = UsageWindow::from_fraction("주간", Some(WEEK_MIN), 0.38).with_resets_at(0);
        assert_eq!(effective(&zero, 10_060, 10_120), stored(0.38, None));
        // The reading itself is dated after now (clock skew): nothing is
        // assumed.
        assert_eq!(effective(&long, 20_000, 10_120), stored(0.7, None));
        // Once a whole window has gone by since the reading, rule 4 applies.
        let week = i64::from(WEEK_MIN) * 60;
        assert_eq!(effective(&long, 10_060, 10_060 + week), fresh(None));
    }

    #[test]
    fn effective_marks_untouched_windows_as_not_started() {
        let as_of = 1_000_000;
        let long = UsageWindow::from_remaining("주간", Some(WEEK_MIN), 1.0);
        assert_eq!(
            effective(&long, as_of, as_of + 60),
            Effective {
                used: Some(0.0),
                resets_at: None,
                estimated: false,
                not_started: true
            }
        );
        let short = UsageWindow::from_percent("5시간", Some(300), 0.0);
        assert!(effective(&short, as_of, as_of + 60).not_started);
        // With a reset time the clock is running.
        let running = long.clone().with_resets_at(as_of + 600);
        assert!(!effective(&running, as_of, as_of + 60).not_started);
        // Usage without a reset time is not "not started".
        let used = UsageWindow::from_percent("주간", Some(WEEK_MIN), 40.0);
        assert_eq!(effective(&used, as_of, as_of + 60), stored(0.4, None));
        // No number at all is not "not started" either.
        assert!(!effective(&UsageWindow::new("주간", Some(WEEK_MIN)), as_of, as_of).not_started);
    }

    #[test]
    fn effective_expires_windows_without_a_reset_time() {
        let short = UsageWindow::from_fraction("5시간", Some(300), 0.97);
        let as_of = 1_000_000;
        assert_eq!(effective(&short, as_of, as_of + 299 * 60).used, Some(0.97));
        assert_eq!(effective(&short, as_of, as_of + 300 * 60), fresh(None));
        // With a reset time the ordinary rule applies.
        let timed = short.clone().with_resets_at(as_of + 600);
        assert_eq!(effective(&timed, as_of, as_of + 500).used, Some(0.97));
        assert!(effective(&timed, as_of, as_of + 700).estimated);
        // Unknown length and no reset time: nothing can be concluded.
        let odd = UsageWindow::from_fraction("크레딧", None, 0.5);
        assert_eq!(effective(&odd, as_of, as_of + 99_999_999).used, Some(0.5));
        // Extreme instants do not overflow.
        let _ = effective(&timed, i64::MIN, i64::MAX);
        let _ = effective(&timed, i64::MAX, i64::MIN);
        let _ = effective(&short.clone().with_resets_at(i64::MIN), 0, i64::MAX);
    }

    #[test]
    fn epoch_from_json_shapes() {
        let t = 1_797_484_800_i64;
        assert_eq!(epoch_from_json(&json!(t)), Some(t));
        assert_eq!(epoch_from_json(&json!(1_797_484_800_123_i64)), Some(t));
        assert_eq!(epoch_from_json(&json!(1_797_484_800.9)), Some(t));
        assert_eq!(epoch_from_json(&json!("1797484800")), Some(t));
        assert_eq!(epoch_from_json(&json!(" 1797484800123 ")), Some(t));
        assert_eq!(
            epoch_from_json(&json!("2026-12-17T05:20:00Z")),
            time::parse_iso8601("2026-12-17T05:20:00Z")
        );
        assert_eq!(epoch_from_json(&json!("2026-12-17")), None);
        assert_eq!(epoch_from_json(&json!(null)), None);
        assert_eq!(epoch_from_json(&json!(true)), None);
        assert_eq!(epoch_from_json(&json!("soon")), None);
        assert_eq!(epoch_from_number(f64::NAN), None);
    }

    #[test]
    fn epoch_units_are_told_apart_by_magnitude() {
        let t = 1_797_484_800_i64;
        assert_eq!(epoch_from_number(t as f64), Some(t));
        assert_eq!(epoch_from_number(t as f64 * 1e3 + 999.0), Some(t));
        assert_eq!(epoch_from_number(t as f64 * 1e6 + 123_456.0), Some(t));
        assert_eq!(epoch_from_number((t as f64 + 0.5) * 1e9), Some(t));
        assert_eq!(epoch_from_json(&json!(1_797_484_800_123_456_i64)), Some(t));
        assert_eq!(
            epoch_from_json(&json!(1_797_484_800_500_000_000_i64)),
            Some(t)
        );
        // Every unit covers the whole sane range.
        for scale in [1.0, 1e3, 1e6, 1e9] {
            assert_eq!(
                epoch_from_number(MIN_SANE_EPOCH as f64 * scale),
                Some(MIN_SANE_EPOCH),
                "{scale}"
            );
            assert_eq!(
                epoch_from_number((MAX_SANE_EPOCH - 2) as f64 * scale),
                Some(MAX_SANE_EPOCH - 2),
                "{scale}"
            );
        }
    }

    #[test]
    fn epoch_junk_is_rejected() {
        for n in [
            0.0,
            -5.0,
            1.0,
            86_400.0,
            (MIN_SANE_EPOCH - 1) as f64,
            MAX_SANE_EPOCH as f64,
            9.9e10,
            1e300,
            -1e300,
            -1_797_484_800.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(epoch_from_number(n), None, "{n}");
        }
        for v in [
            json!(0),
            json!("0"),
            json!("-5"),
            json!("1e30"),
            json!("-1e30"),
            json!("0001-01-01T00:00:00Z"),
            json!("1970-01-01T00:00:00Z"),
            json!("1999-12-31T23:59:59Z"),
            json!("2100-01-01T00:00:00Z"),
            json!("9999-12-31T23:59:59Z"),
        ] {
            assert_eq!(epoch_from_json(&v), None, "{v}");
        }
        assert_eq!(sane_epoch(MIN_SANE_EPOCH), Some(MIN_SANE_EPOCH));
        assert_eq!(sane_epoch(MIN_SANE_EPOCH - 1), None);
        assert_eq!(sane_epoch(MAX_SANE_EPOCH - 1), Some(MAX_SANE_EPOCH - 1));
        assert_eq!(sane_epoch(MAX_SANE_EPOCH), None);
        assert_eq!(time::to_iso8601(MIN_SANE_EPOCH), "2000-01-01T00:00:00Z");
        assert_eq!(time::to_iso8601(MAX_SANE_EPOCH), "2100-01-01T00:00:00Z");
    }
}
