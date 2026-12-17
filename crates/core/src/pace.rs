//! Pace maths for the long window (spec section "BURN").
//!
//! With `u` = fraction used, `h` = hours until reset and `T` = window length
//! in hours:
//!
//! ```text
//! e = 1 - h/T                      elapsed share of the window
//! d = u - e                        pace gap (+ ahead of the clock, - behind)
//! b = u / elapsed_hours            burn rate per hour, or, with history,
//!     0.5 * (u / elapsed_hours) + 0.5 * (du since a sample ~24 h before the
//!                                        reading / hours between the two)
//! P = min(1, u + b*h)              projected use at reset
//! W = 1 - P                        projected waste
//! ```
//!
//! All fractions are `0.0..=1.0`; multiply by 100 for percentage points.

use serde::{Deserialize, Serialize};

use crate::normalize::{clamp_unit, Effective};
use crate::time::{self, EpochSecs};

/// `d` below this is [`Band::Surplus`] (-5 %p).
pub const SURPLUS_BELOW: f64 = -0.05;
/// `d` above this is [`Band::Over`] (+10 %p).
pub const OVER_ABOVE: f64 = 0.10;
/// A history sample must be at least this much older than the reading to be
/// blended into the burn rate.
pub const MIN_TRAILING_SECS: i64 = 6 * time::HOUR;
/// The age the history lookup aims for.
pub const TRAILING_TARGET_SECS: i64 = 24 * time::HOUR;
/// `elapsed_hours` is never taken as less than this when dividing, so the
/// first minutes of a window cannot produce an absurd burn rate.
pub const MIN_ELAPSED_HOURS: f64 = 1.0;

const EPS: f64 = 1e-9;

/// Status band of the long window. Serialised lowercase without separators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Band {
    /// `d < -5 %p`: quota is behind the clock and will be wasted ("남는 중", amber).
    Surplus,
    /// `-5 %p ..= +10 %p` ("페이스 맞음", no colour).
    OnPace,
    /// `d > +10 %p` ("과속", violet).
    Over,
    /// `u >= 100 %` ("완소", green check). The goal state, not an error.
    Done,
}

impl Band {
    /// Classify from usage and pace gap. `Done` wins over everything; the two
    /// thresholds themselves belong to `OnPace`.
    pub fn classify(used: f64, gap: f64) -> Band {
        if used >= 1.0 - EPS {
            Band::Done
        } else if gap < SURPLUS_BELOW - EPS {
            Band::Surplus
        } else if gap > OVER_ABOVE + EPS {
            Band::Over
        } else {
            Band::OnPace
        }
    }

    /// The Korean label shown in the status column.
    pub fn ko(self) -> &'static str {
        match self {
            Band::Surplus => "남는 중",
            Band::OnPace => "페이스 맞음",
            Band::Over => "과속",
            Band::Done => "완소",
        }
    }
}

/// An earlier observation of the same window, used for the trailing half of
/// the burn rate. Produced by [`crate::store::History::prior`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Prior {
    pub t: EpochSecs,
    /// Fraction used at `t`.
    pub used: f64,
}

/// The pace of one long window at one instant.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pace {
    /// `u`, fraction used.
    pub used: f64,
    /// `T`, window length in hours ([`effective_window_hours`]: the stated
    /// length, widened when the reset is further away than that).
    pub window_hours: f64,
    /// `h`, hours until reset, `0.0..=T`. Equal to `WindowView::hours_left`.
    pub hours_left: f64,
    /// `T - h`, hours since the window started.
    pub elapsed_hours: f64,
    /// `e = 1 - h/T`, `0.0..=1.0`.
    pub elapsed: f64,
    /// `d = u - e`, `-1.0..=1.0`.
    pub gap: f64,
    /// `b`, fraction of the limit burnt per hour (`>= 0`).
    pub burn_per_hour: f64,
    /// True when `b` is the 50/50 blend with the trailing history rate, false
    /// when it is the plain window average.
    pub blended: bool,
    /// `P`, projected fraction used at reset.
    pub projected: f64,
    /// `W = 1 - P`, projected fraction wasted.
    pub waste: f64,
    pub band: Band,
    /// When the limit runs out at the current rate. Only set for
    /// [`Band::Over`], and only if that moment comes before the reset.
    pub exhausts_at: Option<EpochSecs>,
}

impl Pace {
    /// Projected waste in percentage points (`W * 100`).
    pub fn waste_pp(&self) -> f64 {
        self.waste * 100.0
    }

    /// Pace gap in percentage points (`d * 100`).
    pub fn gap_pp(&self) -> f64 {
        self.gap * 100.0
    }
}

/// The window length the maths should use, in hours.
///
/// Normally this is the stated length. When the reset is further away than
/// one stated window (`hours_left > T`) the stated length cannot be right:
/// - a month-class window (`40000..=46000` minutes, usually the nominal
///   [`crate::normalize::MONTH_MIN`] for a calendar month) is widened to the
///   shortest calendar month (28, 29, 30 or 31 days) that holds
///   `hours_left`, so the first day of a 31-day month keeps a real elapsed
///   time;
/// - anything else (clock skew, a provider quirk) is widened to
///   `hours_left` itself: the window is treated as having just started.
///
/// The result is never smaller than `hours_left`, so `e = 1 - h/T` stays in
/// `0..=1` without clamping `h`.
pub fn effective_window_hours(window_minutes: u32, hours_left: f64) -> f64 {
    let stated = f64::from(window_minutes) / 60.0;
    if hours_left.is_nan() || hours_left <= stated {
        return stated;
    }
    if (40_000..=46_000).contains(&window_minutes) {
        for days in [28.0, 29.0, 30.0, 31.0] {
            let hours = days * 24.0;
            if hours > stated && hours >= hours_left {
                return hours;
            }
        }
    }
    hours_left
}

/// Compute the pace of a long window whose usage `used` was observed at
/// `as_of`.
///
/// Returns `None` when `used` is not a finite number or `window_minutes` is 0.
///
/// Deliberate edge-case behaviour:
/// - `resets_at <= now`: `h` is 0, so `e = 1`, `P = u`, `W = 1 - u`.
///   Callers that want the "fresh window" view should pass the window through
///   [`crate::normalize::effective`] first (see [`for_window`]).
/// - `h > T` (a 31-day month stated as 30 days, clock skew): `T` is widened
///   by [`effective_window_hours`]; `h` is not clamped.
/// - `elapsed_hours` close to 0: the average rate divides by
///   `max(elapsed_hours, MIN_ELAPSED_HOURS)`.
/// - `prior` is ignored unless it is at least [`MIN_TRAILING_SECS`] older
///   than the observation (`as_of - t >= 6 h`, not `now - t`: a reading that
///   has aged must not become its own prior) and inside the current window
///   (`t >= resets_at - T`). The trailing rate is the change between the
///   two observations divided by the time between them. A prior with a
///   higher usage than now (the provider corrected itself) counts as no
///   change.
/// - No instant can overflow: differences saturate.
pub fn compute(
    used: f64,
    as_of: EpochSecs,
    resets_at: EpochSecs,
    window_minutes: u32,
    now: EpochSecs,
    prior: Option<Prior>,
) -> Option<Pace> {
    let u = clamp_unit(used)?;
    if window_minutes == 0 {
        return None;
    }
    let as_of = as_of.min(now);
    let hours_left = time::hours_between(now, resets_at).max(0.0);
    let window_hours = effective_window_hours(window_minutes, hours_left);
    let elapsed_hours = window_hours - hours_left;
    let elapsed = elapsed_hours / window_hours;
    let gap = u - elapsed;

    let average = u / elapsed_hours.max(MIN_ELAPSED_HOURS);
    let window_start = resets_at.saturating_sub((window_hours * time::HOUR as f64) as i64);
    let trailing = prior
        .filter(|p| as_of.saturating_sub(p.t) >= MIN_TRAILING_SECS && p.t >= window_start)
        .and_then(|p| {
            let before = clamp_unit(p.used)?;
            Some((u - before).max(0.0) / time::hours_between(p.t, as_of))
        });
    let (burn_per_hour, blended) = match trailing {
        Some(rate) => (0.5 * average + 0.5 * rate, true),
        None => (average, false),
    };

    let projected = (u + burn_per_hour * hours_left).min(1.0);
    let waste = (1.0 - projected).max(0.0);
    let band = Band::classify(u, gap);
    let exhausts_at = if band == Band::Over && burn_per_hour > 0.0 {
        let hours = (1.0 - u) / burn_per_hour;
        (hours <= hours_left)
            .then(|| now.saturating_add((hours * time::HOUR as f64).round() as i64))
    } else {
        None
    };

    Some(Pace {
        used: u,
        window_hours,
        hours_left,
        elapsed_hours,
        elapsed,
        gap,
        burn_per_hour,
        blended,
        projected,
        waste,
        band,
        exhausts_at,
    })
}

/// Pace of a window that has been passed through
/// [`crate::normalize::effective`]; `as_of` is the reading's `as_of`.
///
/// - A window that has not started (`effective.not_started`: no usage and no
///   reset time) with a known length is computed as if its clock started
///   now: `h = T`, `e = 0`, `W = 1`. Everything is still there to burn and
///   nothing presses.
/// - Otherwise `None` when the usage, the reset time or the window length is
///   unknown: without all three there is no `e`, so no pace (the UI still
///   shows `used`).
/// - `prior` is dropped for an estimated (rolled-over) window because
///   history from the previous window says nothing about the new one.
pub fn for_window(
    window_minutes: Option<u32>,
    effective: &Effective,
    as_of: EpochSecs,
    now: EpochSecs,
    prior: Option<Prior>,
) -> Option<Pace> {
    let minutes = window_minutes?;
    let used = effective.used?;
    let (resets_at, prior) = match effective.resets_at {
        Some(reset) => (reset, if effective.estimated { None } else { prior }),
        None if effective.not_started => {
            (now.saturating_add(i64::from(minutes) * time::MINUTE), None)
        }
        None => return None,
    };
    compute(used, as_of, resets_at, minutes, now, prior)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::UsageWindow;
    use crate::normalize::{effective, MONTH_MIN, WEEK_MIN};

    const NOW: EpochSecs = 1_797_484_800;
    const H: i64 = time::HOUR;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn weekly(used: f64, hours_left: i64) -> Pace {
        compute(used, NOW, NOW + hours_left * H, WEEK_MIN, NOW, None).unwrap()
    }

    #[test]
    fn spec_example_claude_b() {
        // u=38%, h=28, T=168: b=0.27%p/h, P=45.6%, W=54.4%.
        let p = weekly(0.38, 28);
        assert!(close(p.window_hours, 168.0, 1e-9));
        assert!(close(p.hours_left, 28.0, 1e-9));
        assert!(close(p.elapsed_hours, 140.0, 1e-9));
        assert!(close(p.elapsed, 140.0 / 168.0, 1e-9));
        assert!(close(p.gap, 0.38 - 140.0 / 168.0, 1e-9));
        assert!(close(p.burn_per_hour * 100.0, 0.2714, 1e-3));
        assert!(close(p.projected, 0.456, 1e-3));
        assert!(close(p.waste, 0.544, 1e-3));
        assert!(close(p.waste_pp(), 54.4, 0.1));
        assert_eq!(p.band, Band::Surplus);
        assert!(!p.blended);
        assert_eq!(p.exhausts_at, None);
    }

    #[test]
    fn spec_example_other_accounts() {
        // Gemini 개인: u=22%, h=45 -> W about 70%.
        assert!(close(weekly(0.22, 45).waste, 0.70, 0.005));
        // Grok: u=6%, h=146 -> W about 54%.
        assert!(close(weekly(0.06, 146).waste, 0.54, 0.005));
        // Claude A: u=71%, h=54 -> on pace, nothing wasted.
        let a = weekly(0.71, 54);
        assert_eq!(a.band, Band::OnPace);
        assert_eq!(a.waste, 0.0);
        assert_eq!(a.projected, 1.0);
        // Codex: u=64%, h=81 -> over pace by about 12 %p.
        let cx = weekly(0.64, 81);
        assert_eq!(cx.band, Band::Over);
        assert!(close(cx.gap_pp(), 12.2, 0.1));
    }

    #[test]
    fn band_thresholds() {
        assert_eq!(Band::classify(0.50, -0.0501), Band::Surplus);
        assert_eq!(Band::classify(0.50, -0.05), Band::OnPace);
        assert_eq!(Band::classify(0.50, 0.0), Band::OnPace);
        assert_eq!(Band::classify(0.50, 0.10), Band::OnPace);
        assert_eq!(Band::classify(0.50, 0.1001), Band::Over);
        assert_eq!(Band::classify(1.0, 0.5), Band::Done);
        assert_eq!(Band::classify(1.0, -0.5), Band::Done);
        // Exactly on the thresholds through real arithmetic: half the window
        // gone, 45% and 60% used.
        assert_eq!(weekly(0.45, 84).band, Band::OnPace);
        assert_eq!(weekly(0.60, 84).band, Band::OnPace);
        assert_eq!(weekly(0.44, 84).band, Band::Surplus);
        assert_eq!(weekly(0.61, 84).band, Band::Over);
        assert_eq!(Band::Surplus.ko(), "남는 중");
        assert_eq!(Band::OnPace.ko(), "페이스 맞음");
        assert_eq!(Band::Over.ko(), "과속");
        assert_eq!(Band::Done.ko(), "완소");
    }

    #[test]
    fn done_has_no_waste() {
        let p = weekly(1.0, 100);
        assert_eq!(p.band, Band::Done);
        assert_eq!(p.projected, 1.0);
        assert_eq!(p.waste, 0.0);
        assert_eq!(p.exhausts_at, None);
    }

    #[test]
    fn untouched_window_wastes_everything() {
        let p = weekly(0.0, 100);
        assert_eq!(p.burn_per_hour, 0.0);
        assert_eq!(p.projected, 0.0);
        assert_eq!(p.waste, 1.0);
        assert_eq!(p.band, Band::Surplus);
    }

    #[test]
    fn exhaustion_time_when_over_pace() {
        let p = weekly(0.64, 81);
        let b: f64 = 0.64 / 87.0;
        let hours: f64 = 0.36 / b;
        assert!(hours < 81.0);
        assert_eq!(p.exhausts_at, Some(NOW + (hours * 3_600.0).round() as i64));
        assert_eq!(p.waste, 0.0);
    }

    #[test]
    fn exhaustion_is_omitted_when_it_falls_after_the_reset() {
        // Over pace on the window average, but the last day was idle: the
        // blended rate no longer reaches 100% before the reset.
        let prior = Prior {
            t: NOW - 24 * H,
            used: 0.64,
        };
        let p = compute(0.64, NOW, NOW + 81 * H, WEEK_MIN, NOW, Some(prior)).unwrap();
        assert_eq!(p.band, Band::Over);
        assert!(p.blended);
        assert!(close(p.burn_per_hour, 0.5 * 0.64 / 87.0, 1e-12));
        assert!(p.projected < 1.0);
        assert_eq!(p.exhausts_at, None);
    }

    #[test]
    fn blended_rate_uses_the_actual_span() {
        // 24 h ago the account stood at 30%.
        let prior = Prior {
            t: NOW - 24 * H,
            used: 0.30,
        };
        let p = compute(0.38, NOW, NOW + 28 * H, WEEK_MIN, NOW, Some(prior)).unwrap();
        let expect = 0.5 * (0.38 / 140.0) + 0.5 * (0.08 / 24.0);
        assert!(p.blended);
        assert!(close(p.burn_per_hour, expect, 1e-12));
        assert!(close(p.projected, 0.38 + expect * 28.0, 1e-12));

        // An 8 h old sample: the delta is divided by 8, not by 24.
        let prior = Prior {
            t: NOW - 8 * H,
            used: 0.34,
        };
        let p = compute(0.38, NOW, NOW + 28 * H, WEEK_MIN, NOW, Some(prior)).unwrap();
        assert!(close(
            p.burn_per_hour,
            0.5 * (0.38 / 140.0) + 0.5 * (0.04 / 8.0),
            1e-12
        ));
    }

    #[test]
    fn prior_is_ignored_when_too_young_or_outside_the_window() {
        let plain = weekly(0.38, 28);
        let young = Prior {
            t: NOW - 6 * H + 1,
            used: 0.10,
        };
        assert_eq!(
            compute(0.38, NOW, NOW + 28 * H, WEEK_MIN, NOW, Some(young)),
            Some(plain)
        );

        // Exactly 6 h old is accepted.
        let edge = Prior {
            t: NOW - 6 * H,
            used: 0.10,
        };
        assert!(
            compute(0.38, NOW, NOW + 28 * H, WEEK_MIN, NOW, Some(edge))
                .unwrap()
                .blended
        );

        // The window started 10 h ago; a 24 h old sample is from the previous one.
        let fresh = compute(0.05, NOW, NOW + 158 * H, WEEK_MIN, NOW, None).unwrap();
        let old = Prior {
            t: NOW - 24 * H,
            used: 0.90,
        };
        assert_eq!(
            compute(0.05, NOW, NOW + 158 * H, WEEK_MIN, NOW, Some(old)),
            Some(fresh)
        );

        // Junk usage in the sample.
        let nan = Prior {
            t: NOW - 24 * H,
            used: f64::NAN,
        };
        assert_eq!(
            compute(0.38, NOW, NOW + 28 * H, WEEK_MIN, NOW, Some(nan)),
            Some(plain)
        );
    }

    #[test]
    fn usage_that_went_down_counts_as_no_change() {
        let prior = Prior {
            t: NOW - 24 * H,
            used: 0.50,
        };
        let p = compute(0.38, NOW, NOW + 28 * H, WEEK_MIN, NOW, Some(prior)).unwrap();
        assert!(close(p.burn_per_hour, 0.5 * 0.38 / 140.0, 1e-12));
    }

    #[test]
    fn reset_already_passed_without_rolling() {
        // compute() itself clamps h to 0.
        let p = compute(0.40, NOW - 20, NOW - 10, WEEK_MIN, NOW, None).unwrap();
        assert_eq!(p.hours_left, 0.0);
        assert_eq!(p.elapsed, 1.0);
        assert!(close(p.projected, 0.40, 1e-12));
        assert!(close(p.waste, 0.60, 1e-12));
    }

    #[test]
    fn reset_already_passed_is_a_fresh_window() {
        let week = i64::from(WEEK_MIN) * 60;
        let w =
            UsageWindow::from_fraction("주간", Some(WEEK_MIN), 0.80).with_resets_at(NOW - 10 * H);
        let eff = effective(&w, NOW - 20 * H, NOW);
        assert!(eff.estimated);
        assert_eq!(eff.used, Some(0.0));
        assert_eq!(eff.resets_at, Some(NOW - 10 * H + week));

        // History from the old window is not used for the new one.
        let prior = Prior {
            t: NOW - 9 * H,
            used: 0.0,
        };
        let p = for_window(w.window_minutes, &eff, NOW - 20 * H, NOW, Some(prior)).unwrap();
        assert!(!p.blended);
        assert_eq!(p.used, 0.0);
        assert!(close(p.hours_left, 158.0, 1e-9));
        assert!(close(p.elapsed_hours, 10.0, 1e-9));
        assert_eq!(p.waste, 1.0);

        // Several windows later it still lands inside the current window.
        let eff = effective(&w, NOW - 20 * H, NOW + 3 * week);
        let p = for_window(w.window_minutes, &eff, NOW - 20 * H, NOW + 3 * week, None).unwrap();
        assert!(close(p.hours_left, 158.0, 1e-9));
    }

    #[test]
    fn missing_pieces_give_no_pace() {
        let with = |used: Option<f64>, reset: Option<EpochSecs>, minutes: Option<u32>| {
            let eff = Effective {
                used,
                resets_at: reset,
                estimated: false,
                not_started: false,
            };
            for_window(minutes, &eff, NOW, NOW, None)
        };
        assert!(with(Some(0.4), Some(NOW + H), Some(WEEK_MIN)).is_some());
        assert!(
            with(None, Some(NOW + H), Some(WEEK_MIN)).is_none(),
            "used None"
        );
        assert!(
            with(Some(0.4), None, Some(WEEK_MIN)).is_none(),
            "no reset time"
        );
        assert!(
            with(Some(0.4), Some(NOW + H), None).is_none(),
            "no window length"
        );
        assert!(compute(0.4, NOW, NOW + H, 0, NOW, None).is_none());
        assert!(compute(f64::NAN, NOW, NOW + H, WEEK_MIN, NOW, None).is_none());
    }

    #[test]
    fn start_of_window_does_not_blow_up() {
        // One minute into the week with 2% used.
        let p = compute(0.02, NOW, NOW + 168 * H - 60, WEEK_MIN, NOW, None).unwrap();
        assert!(p.burn_per_hour.is_finite());
        assert!(
            close(p.burn_per_hour, 0.02, 1e-12),
            "divides by the 1 h floor"
        );
        assert_eq!(p.projected, 1.0);
        assert_eq!(p.band, Band::OnPace);

        // Exactly at the start with nothing used.
        let p = compute(0.0, NOW, NOW + 168 * H, WEEK_MIN, NOW, None).unwrap();
        assert_eq!(p.elapsed_hours, 0.0);
        assert_eq!(p.burn_per_hour, 0.0);
        assert_eq!(p.waste, 1.0);
        assert!(p.gap.abs() < 1e-12);
    }

    #[test]
    fn reset_further_away_than_one_window() {
        // Clock skew: 200 h until the reset of a 168 h window. The window is
        // taken as 200 h long and just started; h is not clamped.
        let p = compute(0.30, NOW, NOW + 200 * H, WEEK_MIN, NOW, None).unwrap();
        assert_eq!(p.window_hours, 200.0);
        assert_eq!(p.hours_left, 200.0);
        assert_eq!(p.elapsed, 0.0);
        assert_eq!(p.elapsed_hours, 0.0);
        assert!(close(p.gap, 0.30, 1e-12));
        assert!(p.burn_per_hour.is_finite());
        assert!((0.0..=1.0).contains(&p.projected));
        assert!((0.0..=1.0).contains(&p.waste));
    }

    #[test]
    fn effective_window_length() {
        // Inside the stated window: the stated length.
        assert_eq!(effective_window_hours(WEEK_MIN, 28.0), 168.0);
        assert_eq!(effective_window_hours(WEEK_MIN, 168.0), 168.0);
        assert_eq!(effective_window_hours(MONTH_MIN, 720.0), 720.0);
        assert_eq!(effective_window_hours(MONTH_MIN, -3.0), 720.0);
        assert_eq!(effective_window_hours(MONTH_MIN, f64::NAN), 720.0);
        // A nominal 30-day month whose reset is up to 31 days away is a
        // 31-day month.
        assert_eq!(effective_window_hours(MONTH_MIN, 720.5), 744.0);
        assert_eq!(effective_window_hours(MONTH_MIN, 744.0), 744.0);
        // A stated 28-day month grows one day at a time.
        assert_eq!(effective_window_hours(40_320, 680.0), 696.0);
        assert_eq!(effective_window_hours(40_320, 700.0), 720.0);
        // Beyond any calendar month, and for a weekly window: skew.
        assert_eq!(effective_window_hours(MONTH_MIN, 800.0), 800.0);
        assert_eq!(effective_window_hours(44_640, 745.0), 745.0);
        assert_eq!(effective_window_hours(WEEK_MIN, 169.0), 169.0);
    }

    #[test]
    fn first_day_of_a_31_day_month_stated_as_30_days() {
        // 23 h into a 31-day month, 12% used: about 0.5 %p per hour, not
        // "12% in the first hour".
        let p = compute(0.12, NOW, NOW + 721 * H, MONTH_MIN, NOW, None).unwrap();
        assert!(close(p.window_hours, 744.0, 1e-9));
        assert!(close(p.hours_left, 721.0, 1e-9));
        assert!(close(p.elapsed_hours, 23.0, 1e-9));
        assert!(close(p.elapsed, 23.0 / 744.0, 1e-12));
        assert!(close(p.burn_per_hour, 0.12 / 23.0, 1e-12));
        assert_eq!(p.band, Band::OnPace);
        assert_eq!(p.exhausts_at, None);
        // From day two on nothing changes compared with the stated length.
        let p = compute(0.12, NOW, NOW + 700 * H, MONTH_MIN, NOW, None).unwrap();
        assert!(close(p.window_hours, 720.0, 1e-9));
        assert!(close(p.elapsed_hours, 20.0, 1e-9));
    }

    #[test]
    fn prior_is_measured_from_the_observation_not_from_now() {
        // The reading is 9 h old. A sample taken with that same reading must
        // not count as "6 h ago": nothing was observed in between.
        let as_of = NOW - 9 * H;
        let own = Prior {
            t: as_of,
            used: 0.60,
        };
        let plain = compute(0.60, as_of, NOW + 80 * H, WEEK_MIN, NOW, None).unwrap();
        assert_eq!(
            compute(0.60, as_of, NOW + 80 * H, WEEK_MIN, NOW, Some(own)),
            Some(plain)
        );
        // 5 h before the reading (14 h before now) is still too close.
        let near = Prior {
            t: as_of - 5 * H,
            used: 0.50,
        };
        assert_eq!(
            compute(0.60, as_of, NOW + 80 * H, WEEK_MIN, NOW, Some(near)),
            Some(plain)
        );
        // 8 h before the reading: used, and divided by those 8 h.
        let far = Prior {
            t: as_of - 8 * H,
            used: 0.52,
        };
        let p = compute(0.60, as_of, NOW + 80 * H, WEEK_MIN, NOW, Some(far)).unwrap();
        assert!(p.blended);
        assert!(close(
            p.burn_per_hour,
            0.5 * (0.60 / 88.0) + 0.5 * (0.08 / 8.0),
            1e-12
        ));
        // An observation dated after now is read as "now".
        let p = compute(0.60, NOW + 50 * H, NOW + 80 * H, WEEK_MIN, NOW, Some(far)).unwrap();
        assert!(close(
            p.burn_per_hour,
            0.5 * (0.60 / 88.0) + 0.5 * (0.08 / 17.0),
            1e-12
        ));
    }

    #[test]
    fn not_started_window_is_all_waste_and_no_hurry() {
        let eff = Effective {
            used: Some(0.0),
            resets_at: None,
            estimated: false,
            not_started: true,
        };
        let prior = Prior {
            t: NOW - 24 * H,
            used: 0.0,
        };
        let p = for_window(Some(WEEK_MIN), &eff, NOW - 60, NOW, Some(prior)).unwrap();
        assert_eq!(p.hours_left, 168.0);
        assert_eq!(p.elapsed, 0.0);
        assert_eq!(p.burn_per_hour, 0.0);
        assert!(!p.blended);
        assert_eq!(p.waste, 1.0);
        assert_eq!(p.band, Band::OnPace);
        // Without a length there is still no pace.
        assert!(for_window(None, &eff, NOW - 60, NOW, None).is_none());
    }

    #[test]
    fn extreme_instants_do_not_overflow() {
        for bad in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
            let prior = Prior { t: bad, used: 0.1 };
            for p in [
                compute(0.4, NOW, bad, WEEK_MIN, NOW, Some(prior)),
                compute(0.4, bad, NOW + H, WEEK_MIN, NOW, Some(prior)),
                compute(0.4, NOW, NOW + H, WEEK_MIN, bad, Some(prior)),
                compute(0.4, bad, bad, u32::MAX, bad, Some(prior)),
            ] {
                let p = p.unwrap();
                assert!(p.burn_per_hour.is_finite());
                assert!((0.0..=1.0).contains(&p.elapsed));
                assert!((0.0..=1.0).contains(&p.waste));
            }
        }
    }

    #[test]
    fn out_of_range_usage_is_clamped() {
        assert_eq!(weekly(1.7, 50).band, Band::Done);
        assert_eq!(weekly(-0.3, 50).used, 0.0);
    }

    #[test]
    fn monthly_window() {
        // 30-day window, 10 days left, 50% used: behind the clock by 16.7 %p.
        let p = compute(0.50, NOW, NOW + 240 * H, 43_200, NOW, None).unwrap();
        assert!(close(p.window_hours, 720.0, 1e-9));
        assert!(close(p.elapsed, 2.0 / 3.0, 1e-9));
        assert_eq!(p.band, Band::Surplus);
        assert!(close(p.projected, 0.75, 1e-9));
    }
}
