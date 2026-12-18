//! The board: everything the UI draws, computed in one pass.
//!
//! [`build_board`] turns config + per-account state + history + "now" into a
//! [`Board`]. Accounts keep their config order (fixed positions on the
//! rail); the ranking is expressed through [`AccountView::rank`] and
//! [`Board::next`], never by re-sorting.
//!
//! ```text
//! S = W(%p) / max(h, 6) * avail * conf
//! W     counts as 0 below 0.5 %p (it would be shown as "0%")
//! avail = 0 when the short window is >= 95% used (locked), else 1
//! conf  = 1.0 live, 0.6 stale, 0 otherwise
//! ```

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::config::{live_window_secs, AccountConfig, Config};
use crate::fmt;
use crate::model::{
    AccountState, FetchError, FetchErrorClass, Provider, Reading, SourceKind, Trust, UsageWindow,
    WindowKind,
};
use crate::normalize::{effective, Effective};
use crate::pace::{self, Band, Pace};
use crate::store::History;
use crate::time::{self, EpochSecs, LocalClock};

/// A short window at or above this fraction locks the account.
pub const LOCK_AT: f64 = 0.95;
/// The score divides by `max(h, MIN_SCORE_HOURS)`.
pub const MIN_SCORE_HOURS: f64 = 6.0;
/// How many accounts get a rank badge.
pub const MAX_RANK: u8 = 3;
/// A ranked account with more hours than this to its reset is "not urgent".
pub const NOT_URGENT_HOURS: f64 = 72.0;
/// Projected waste below this fraction (0.5 %p) rounds to "0%" on screen and
/// counts as no waste: no score, no rank, and the forecast says the limit
/// will be used up. One threshold for the ranking and for the strings.
pub const MIN_WASTE: f64 = 0.005;
/// A reading dated up to this long after "now" is still accepted as current
/// (two machines' clocks differ a little); beyond it the reading is from a
/// wrong clock and cannot be [`Trust::Live`].
pub const FUTURE_TOLERANCE_SECS: i64 = 5 * time::MINUTE;

/// One window, ready to draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowView {
    pub kind: WindowKind,
    pub label: String,
    /// `None` for the overall pool, a name for a partial pool.
    pub scope: Option<String>,
    /// Fraction used, `0.0..=1.0`.
    pub used: Option<f64>,
    /// Elapsed share of the window, `0.0..=1.0` (the time tick). `None` when
    /// the reset time or the length is unknown; `0.0` for a window that has
    /// not started. Uses the same window length as the pace
    /// ([`pace::effective_window_hours`]).
    pub elapsed: Option<f64>,
    pub resets_at: Option<EpochSecs>,
    /// Hours until `resets_at`, never negative.
    pub hours_left: Option<f64>,
    pub window_minutes: Option<u32>,
    /// True when the stored reset time has passed and `used = 0` is an
    /// assumption ("추정").
    pub estimated: bool,
    /// True when the window holds no usage and has no reset time: its clock
    /// starts with the next request ("미시작", [`fmt::NOT_STARTED`]).
    pub not_started: bool,
}

impl WindowView {
    /// `1 - used`.
    pub fn remaining(&self) -> Option<f64> {
        self.used.map(|u| 1.0 - u)
    }

    /// Seconds until the reset, never negative.
    pub fn secs_left(&self, now: EpochSecs) -> Option<i64> {
        self.resets_at.map(|r| r.saturating_sub(now).max(0))
    }

    fn build(window: &UsageWindow, eff: &Effective, now: EpochSecs) -> WindowView {
        let hours_left = eff.resets_at.map(|r| time::hours_between(now, r).max(0.0));
        let elapsed = match (hours_left, window.window_minutes) {
            (Some(h), Some(minutes)) if minutes > 0 => {
                Some((1.0 - h / pace::effective_window_hours(minutes, h)).clamp(0.0, 1.0))
            }
            (None, Some(minutes)) if minutes > 0 && eff.not_started => Some(0.0),
            _ => None,
        };
        WindowView {
            kind: window.kind,
            label: window.label.clone(),
            scope: window.scope.clone(),
            used: eff.used,
            elapsed,
            resets_at: eff.resets_at,
            hours_left,
            window_minutes: window.window_minutes,
            estimated: eff.estimated,
            not_started: eff.not_started,
        }
    }
}

/// What the rail caption is about, so the UI can pick the matching glyph
/// (clock for `Age`, lock for `Lock`, "?" for `Manual` / `Unknown`, red dot
/// for `SignIn`). Serialised lowercase without separators (`"notstarted"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptionKind {
    /// Time until the long window resets (`"1일 3시간"`).
    Reset,
    /// Age of stale data (`"9시간 전"`).
    Age,
    /// Countdown to the short window unlocking (`"45분"`).
    Lock,
    Manual,
    SignIn,
    RateLimited,
    Unknown,
    /// Live data, long window untouched and not yet running (`"미시작"`).
    NotStarted,
    /// Live data but no long-window reset time to count down to (`"—"`).
    Blank,
}

/// One account, ready to draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountView {
    pub id: String,
    pub label: String,
    /// One or two characters for the ring centre.
    pub initial: String,
    pub provider: Provider,
    pub plan: Option<String>,
    /// Which path produced the reading.
    pub source: Option<SourceKind>,
    /// Collector method of the reading (`"statusline"`, ...).
    pub method: Option<String>,
    pub trust: Trust,
    /// When the shown numbers were true.
    pub as_of: Option<EpochSecs>,
    /// Age of the shown numbers as text (`"6분 전"`), whatever the trust;
    /// [`fmt::AGE_UNKNOWN`] when the reading is dated after `now`. `None`
    /// without a reading.
    pub age: Option<String>,
    /// When a fetch was last tried / last succeeded (`AccountState`).
    pub last_attempt: Option<EpochSecs>,
    pub last_success: Option<EpochSecs>,
    /// The error of the most recent attempt, if it failed. `detail` is the
    /// collector's own text; show [`AccountView::error_note`] instead.
    pub last_error: Option<FetchError>,
    /// Why the most recent attempt failed, in Korean
    /// ([`fmt::error_reason`]): `"연결 실패"`, `"조회 제한"`, `"토큰 만료"`.
    /// For an account without data this can be shortened in the caption; for a live or
    /// stale account it is the secondary marker ("the value is old because
    /// the query is being throttled").
    pub error_note: Option<String>,
    /// The primary long (weekly / monthly) window: the outer ring.
    pub long: Option<WindowView>,
    /// The primary short (5 hour) window: the inner ring.
    pub short: Option<WindowView>,
    /// Every other window (per-model pools, daily limits, ...).
    pub extras: Vec<WindowView>,
    /// Pace of the long window. `None` when usage, reset time or length is
    /// missing (an untouched window without a reset time still has one).
    pub pace: Option<Pace>,
    /// `pace.band` for [`Trust::Live`] and [`Trust::Stale`] accounts, `None`
    /// for every other trust: amber, violet and the check are only drawn
    /// for numbers that count.
    pub band: Option<Band>,
    /// The long pool is not exhausted and the short window is at or above [`LOCK_AT`].
    pub locked: bool,
    /// When the lock ends (the short window's reset). `None` when not locked
    /// or when the reset time is unknown.
    pub locked_until: Option<EpochSecs>,
    /// `S`. 0 for accounts that cannot or need not be used now.
    pub score: f64,
    /// 1, 2 or 3 for the three best positive scores.
    pub rank: Option<u8>,
    /// Why the account has no rank (Korean, without the account name).
    /// `None` for ranked accounts and for accounts with a positive score
    /// outside the top three unless their reset time is unknown.
    pub excluded_reason: Option<String>,
    /// The 10 px caption under the ring.
    pub caption: String,
    /// The same caption in the compact notation a 44 px rail cell has room
    /// for (`"1일18h"`, `"5h전"`, `"로그인"`): [`fmt::duration_compact`],
    /// [`fmt::age_compact`], [`fmt::error_reason_compact`].
    #[serde(default)]
    pub caption_compact: String,
    pub caption_kind: CaptionKind,
    /// Text for the status column of the expanded panel.
    pub status: String,
    /// The forecast sentence for the hover card. Like `band`, only for
    /// [`Trust::Live`] and [`Trust::Stale`].
    pub forecast: Option<String>,
    /// Ranked accounts only: the note in the "지금 태울 순서" list.
    pub queue_note: Option<String>,
}

impl AccountView {
    pub fn has_shared_quota(&self) -> bool {
        self.last_error
            .as_ref()
            .is_some_and(|e| e.is_shared_quota(self.provider))
    }
}

/// The NEXT ("지금") capsule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextCapsule {
    /// Index into [`Board::accounts`].
    pub index: usize,
    /// Account label, `"Claude B"`.
    pub title: String,
    /// `"62% 남음 · 1일 3시간"`.
    pub sub: String,
}

/// The full picture at one instant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    /// Enabled accounts in config order. Disabled accounts are left out.
    pub accounts: Vec<AccountView>,
    /// Index of the rank 1 account.
    pub next: Option<usize>,
    /// Text of the NEXT capsule; `None` when no account is ranked.
    pub capsule: Option<NextCapsule>,
    /// The latest successful fetch among the shown accounts, for the panel
    /// footer ([`fmt::updated_line`]).
    pub last_updated: Option<EpochSecs>,
    /// The `now` this board was built for.
    pub generated_at: EpochSecs,
}

impl Board {
    /// The rank 1 account.
    pub fn next_account(&self) -> Option<&AccountView> {
        self.next.map(|i| &self.accounts[i])
    }

    /// The account with this id.
    pub fn account(&self, id: &str) -> Option<&AccountView> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// Ranked accounts, rank 1 first.
    pub fn ranked(&self) -> Vec<&AccountView> {
        let mut out: Vec<&AccountView> =
            self.accounts.iter().filter(|a| a.rank.is_some()).collect();
        out.sort_by_key(|a| a.rank);
        out
    }

    /// Accounts with an exclusion reason, in rail order.
    pub fn excluded(&self) -> impl Iterator<Item = &AccountView> {
        self.accounts.iter().filter(|a| a.excluded_reason.is_some())
    }

    /// `"제외: Codex 45분 뒤 풀림 · Claude A 순항 · ..."`, in rail order.
    pub fn excluded_line(&self) -> Option<String> {
        fmt::excluded_line(self.excluded().filter_map(|a| {
            a.excluded_reason
                .as_deref()
                .map(|reason| (a.label.as_str(), reason))
        }))
    }
}

/// Decide how far an account's numbers can be trusted.
///
/// 1. `manual` accounts are [`Trust::Manual`].
/// 2. Without a usable reading (no state, no reading, or a reading with no
///    usage number) the last error decides: `SignIn` or `Expired` give
///    [`Trust::SignIn`], `RateLimited` gives [`Trust::RateLimited`],
///    anything else (or no error) gives [`Trust::Unknown`].
/// 3. With a usable reading, a `SignIn` error newer than the reading gives
///    [`Trust::SignIn`] (the account cannot be used from this machine).
///    Every other error class, `RateLimited` included, does not override:
///    the value is as good as any other value of its age, so it just ages
///    (the error stays visible in `AccountView::error_note`).
/// 4. Otherwise the age of the reading decides: younger than `live_secs`
///    ([`live_window_secs`], `max(3 × poll interval, 30 min)`) is
///    [`Trust::Live`], older is [`Trust::Stale`]. A reading dated more than
///    [`FUTURE_TOLERANCE_SECS`] after `now` (taken while the clock was
///    wrong) is [`Trust::Stale`] too.
pub fn derive_trust(
    manual: bool,
    state: Option<&AccountState>,
    live_secs: i64,
    now: EpochSecs,
) -> Trust {
    if manual {
        return Trust::Manual;
    }
    let Some(state) = state else {
        return Trust::Unknown;
    };
    let error = state.last_error.as_ref().map(|e| e.class);
    let Some(reading) = state.usable_reading() else {
        return match error {
            Some(FetchErrorClass::SignIn | FetchErrorClass::Expired) => Trust::SignIn,
            Some(FetchErrorClass::RateLimited) => Trust::RateLimited,
            _ => Trust::Unknown,
        };
    };
    // An error without a timestamp (hand-edited file) counts as newer.
    let error_is_newer = state.last_error_at.is_none_or(|at| at > reading.as_of);
    if error_is_newer && error == Some(FetchErrorClass::SignIn) {
        return Trust::SignIn;
    }
    let age = now.saturating_sub(reading.as_of);
    let fresh = age >= -FUTURE_TOLERANCE_SECS && age < live_secs;
    if fresh {
        Trust::Live
    } else {
        Trust::Stale
    }
}

/// The next-account score `S = W(%p) / max(h, 6) × avail × conf`.
///
/// `waste` is the fraction `W` (0..=1), `hours_left` is `h`. `avail` is 0
/// when `locked`; `conf` is [`Trust::confidence`]. Waste below
/// [`MIN_WASTE`] scores 0: an account that is on pace must not be
/// recommended because of rounding residue.
pub fn score(waste: f64, hours_left: f64, locked: bool, trust: Trust) -> f64 {
    if locked || !waste.is_finite() || !hours_left.is_finite() || waste < MIN_WASTE {
        return 0.0;
    }
    waste.clamp(0.0, 1.0) * 100.0 / hours_left.max(MIN_SCORE_HOURS) * trust.confidence()
}

/// Build the board.
///
/// - `states` are matched to config accounts by id; an account without a
///   state is [`Trust::Unknown`]. States without a config account are
///   ignored.
/// - Accounts with `enabled = false` do not appear.
/// - `history` supplies the trailing sample for the burn rate.
/// - `now` and `clock` are the caller's; nothing here reads the system time.
///
/// Per account, the primary windows are chosen with the account's
/// `primary_scope` and the usage as of `now`
/// ([`Reading::selection_at`]); the history prior is looked up relative to
/// the reading's `as_of`.
///
/// Rank positive scores by deadline availability, then score and config order.
/// Promote the best live account only within the leading deadline group.
pub fn build_board(
    config: &Config,
    states: &[AccountState],
    history: &History,
    now: EpochSecs,
    clock: &LocalClock,
) -> Board {
    let mut accounts: Vec<AccountView> = config
        .enabled_accounts()
        .map(|account| {
            let state = states.iter().find(|s| s.id == account.id);
            let live_secs = live_window_secs(config.poll_minutes_for(account));
            build_account(account, state, history, live_secs, now)
        })
        .collect();

    let mut order: Vec<usize> = (0..accounts.len())
        .filter(|&i| accounts[i].score > 0.0)
        .collect();
    let unknown = |i: usize| {
        accounts[i]
            .long
            .as_ref()
            .and_then(|l| l.resets_at)
            .is_none()
    };
    order.sort_by(|&a, &b| {
        unknown(a)
            .cmp(&unknown(b))
            .then_with(|| {
                accounts[b]
                    .score
                    .partial_cmp(&accounts[a].score)
                    .unwrap_or(Ordering::Equal)
            })
            .then(a.cmp(&b))
    });
    if let Some(pos) = order
        .iter()
        .position(|&i| unknown(i) == unknown(order[0]) && accounts[i].trust == Trust::Live)
    {
        let best_live = order.remove(pos);
        order.insert(0, best_live);
    }
    for (place, &i) in order.iter().take(usize::from(MAX_RANK)).enumerate() {
        accounts[i].rank = Some(place as u8 + 1);
    }
    let next = order.first().copied();

    for view in &mut accounts {
        fill_text(view, now, clock);
    }
    let capsule = next.map(|index| {
        let view = &accounts[index];
        let long = view.long.as_ref();
        NextCapsule {
            index,
            title: view.label.clone(),
            sub: match long {
                Some(l) if l.not_started => fmt::next_sub_not_started(l.used.unwrap_or(0.0)),
                _ => fmt::next_sub(
                    long.and_then(|l| l.used).unwrap_or(0.0),
                    long.and_then(|l| l.secs_left(now)),
                ),
            },
        }
    });
    let last_updated = accounts.iter().filter_map(|a| a.last_success).max();

    Board {
        accounts,
        next,
        capsule,
        last_updated,
        generated_at: now,
    }
}

/// Numbers only; the strings are filled in after ranking.
fn build_account(
    account: &AccountConfig,
    state: Option<&AccountState>,
    history: &History,
    live_secs: i64,
    now: EpochSecs,
) -> AccountView {
    // Keep the last successful snapshot on disk, but never recommend a
    // previous personal quota when agy now reports a shared account.
    let state = state.filter(|_| !account.manual);
    let last_error = state.and_then(|s| s.last_error.clone());
    let visible = state.filter(|_| {
        !last_error
            .as_ref()
            .is_some_and(|e| e.is_shared_quota(account.provider))
    });
    let trust = derive_trust(account.manual, visible, live_secs, now);
    let reading: Option<&Reading> = visible.and_then(|s| s.last_reading.as_ref());

    let mut long = None;
    let mut short = None;
    let mut extras = Vec::new();
    let mut pace = None;
    let mut locked = false;
    let mut locked_until = None;

    if let Some(reading) = reading {
        let selection = reading.selection_at(account.primary_scope.as_deref(), now);
        let view_of = |i: usize| {
            let window = &reading.windows[i];
            let eff = effective(window, reading.as_of, now);
            (WindowView::build(window, &eff, now), eff)
        };
        if let Some(i) = selection.long {
            let (view, eff) = view_of(i);
            // The prior is relative to the reading, not to now: a reading
            // that has aged must not find its own sample.
            let prior = match (eff.resets_at, view.window_minutes) {
                (Some(reset), Some(minutes)) if !eff.estimated => {
                    history.prior(&account.id, reset, minutes, reading.as_of)
                }
                _ => None,
            };
            pace = pace::for_window(view.window_minutes, &eff, reading.as_of, now, prior);
            long = Some(view);
        }
        if let Some(i) = selection.short {
            let (view, _) = view_of(i);
            // An earlier short reset cannot unlock an exhausted long pool.
            if view.used.is_some_and(|u| u >= LOCK_AT)
                && !long.as_ref().is_some_and(|l| l.used == Some(1.0))
            {
                locked = true;
                locked_until = view.resets_at;
            }
            short = Some(view);
        }
        extras = selection.extras.iter().map(|&i| view_of(i).0).collect();
    }

    let score = pace
        .as_ref()
        .map_or(0.0, |p| score(p.waste, p.hours_left, locked, trust));
    let has_data = matches!(trust, Trust::Live | Trust::Stale);

    AccountView {
        id: account.id.clone(),
        label: account.display_label().to_string(),
        initial: account.initial.trim().to_string(),
        provider: account.provider,
        plan: reading.and_then(|r| r.plan.clone()),
        source: reading.map(|r| r.source),
        method: reading.map(|r| r.method.clone()),
        trust,
        as_of: reading.map(|r| r.as_of),
        age: None,
        last_attempt: state.and_then(|s| s.last_attempt),
        last_success: state.and_then(|s| s.last_success),
        error_note: last_error
            .as_ref()
            .map(|e| fmt::fetch_error_reason(account.provider, e)),
        last_error,
        long,
        short,
        extras,
        band: pace.as_ref().filter(|_| has_data).map(|p| p.band),
        pace,
        locked,
        locked_until,
        score,
        rank: None,
        excluded_reason: None,
        caption: String::new(),
        caption_compact: String::new(),
        caption_kind: CaptionKind::Blank,
        status: String::new(),
        forecast: None,
        queue_note: None,
    }
}

fn fill_text(view: &mut AccountView, now: EpochSecs, clock: &LocalClock) {
    let has_data = matches!(view.trust, Trust::Live | Trust::Stale);
    // `None` when the reading is dated after now: its age is not known.
    let age_secs = view
        .as_of
        .map(|t| now.saturating_sub(t))
        .filter(|age| *age >= -FUTURE_TOLERANCE_SECS)
        .map(|age| age.max(0));
    let age_text = age_secs.map_or_else(|| fmt::AGE_UNKNOWN.to_string(), fmt::age);
    view.age = view.as_of.map(|_| age_text.clone());
    let long_not_started = view.long.as_ref().is_some_and(|l| l.not_started);
    // Why there is no data: the reason of the last error, or the generic
    // word for the trust.
    let no_data = |fallback: &str| {
        view.error_note
            .clone()
            .unwrap_or_else(|| fallback.to_string())
    };

    // The compact twin of `no_data`, for the rail cell.
    let no_data_compact = |fallback: &str| {
        view.last_error
            .as_ref()
            .map_or(fallback, |e| fmt::error_reason_compact(e.class))
            .to_string()
    };

    // Caption: the thing that matters most right now. The compact form says
    // the same thing in the notation of the rail cell.
    let (caption, compact, kind) = match view.trust {
        Trust::Manual => (
            fmt::MANUAL.to_string(),
            fmt::MANUAL.to_string(),
            CaptionKind::Manual,
        ),
        Trust::SignIn
            if view
                .last_error
                .as_ref()
                .is_some_and(|e| e.codex_renewal_pending(view.provider)) =>
        {
            (
                no_data(fmt::SIGN_IN_NEEDED),
                "갱신".to_string(),
                CaptionKind::SignIn,
            )
        }
        Trust::SignIn => (
            no_data(fmt::SIGN_IN_NEEDED),
            no_data_compact(fmt::error_reason_compact(FetchErrorClass::SignIn)),
            CaptionKind::SignIn,
        ),
        Trust::Unknown if view.has_shared_quota() => (
            "공유 한도".to_string(),
            "공유".to_string(),
            CaptionKind::Unknown,
        ),
        Trust::Unknown => (
            no_data(fmt::UNKNOWN),
            no_data_compact(fmt::UNKNOWN),
            CaptionKind::Unknown,
        ),
        Trust::RateLimited => (
            no_data(fmt::RATE_LIMITED),
            no_data_compact(fmt::error_reason_compact(FetchErrorClass::RateLimited)),
            CaptionKind::RateLimited,
        ),
        Trust::Live | Trust::Stale if view.locked => {
            let left = view.locked_until.map(|t| t.saturating_sub(now));
            (
                left.map_or_else(|| fmt::LOCKED.to_string(), fmt::duration),
                left.map_or_else(|| fmt::LOCKED.to_string(), fmt::duration_compact),
                CaptionKind::Lock,
            )
        }
        Trust::Stale => (
            age_text.clone(),
            age_secs.map_or_else(|| fmt::AGE_UNKNOWN_COMPACT.to_string(), fmt::age_compact),
            CaptionKind::Age,
        ),
        Trust::Live if long_not_started => (
            fmt::NOT_STARTED.to_string(),
            fmt::NOT_STARTED.to_string(),
            CaptionKind::NotStarted,
        ),
        Trust::Live => match view.long.as_ref().and_then(|l| l.secs_left(now)) {
            Some(secs) => (
                fmt::duration(secs),
                fmt::duration_compact(secs),
                CaptionKind::Reset,
            ),
            None => (
                fmt::DASH.to_string(),
                fmt::DASH.to_string(),
                CaptionKind::Blank,
            ),
        },
    };
    view.caption = caption;
    view.caption_compact = compact;
    view.caption_kind = kind;

    // Status column.
    view.status = match view.trust {
        Trust::Manual => fmt::MANUAL_ENTRY.to_string(),
        Trust::SignIn | Trust::Unknown | Trust::RateLimited => no_data(&view.caption),
        Trust::Live | Trust::Stale if view.long.as_ref().is_some_and(|l| l.used == Some(1.0)) => {
            Band::Done.ko().into()
        }
        Trust::Stale => age_text.clone(),
        Trust::Live => match &view.pace {
            Some(_) if long_not_started => fmt::NOT_STARTED.to_string(),
            Some(p) if p.band == Band::Over => fmt::over_pace(p.gap),
            Some(p) => p.band.ko().to_string(),
            None => fmt::DASH.to_string(),
        },
    };

    // Forecast sentence: only for numbers that count.
    view.forecast = view.pace.as_ref().filter(|_| has_data).map(|p| {
        if view.long.as_ref().is_some_and(|l| l.estimated) {
            fmt::forecast_estimated()
        } else if long_not_started {
            fmt::forecast_not_started()
        } else if p.band == Band::Done {
            fmt::forecast_done()
        } else if let Some(at) = p.exhausts_at {
            fmt::forecast_exhaust(at, clock)
        } else if p.waste >= MIN_WASTE {
            fmt::forecast_waste(p.waste)
        } else {
            fmt::forecast_full()
        }
    });

    // Ranked list note or exclusion reason.
    if view.rank.is_some() {
        view.queue_note = view.pace.as_ref().map(|p| {
            if long_not_started {
                return fmt::not_started_note();
            }
            let note = fmt::waste_planned(p.waste);
            if p.hours_left > NOT_URGENT_HOURS {
                format!("{note}{}{}", fmt::SEP, fmt::NOT_URGENT)
            } else {
                note
            }
        });
        return;
    }
    view.excluded_reason = if !has_data {
        Some(view.caption.clone())
    } else if view.long.as_ref().is_some_and(|l| l.used == Some(1.0)) {
        Some(Band::Done.ko().to_string())
    } else if view.locked {
        Some(view.locked_until.map_or_else(
            || fmt::LOCKED.to_string(),
            |t| fmt::unlock_in(t.saturating_sub(now)),
        ))
    } else if let Some(long) = &view.long {
        if let Some(p) = &view.pace {
            if long_not_started {
                Some(fmt::not_started_note())
            } else if view.score > 0.0 {
                None
            } else if view.trust == Trust::Stale {
                Some(age_secs.map_or_else(|| fmt::AGE_UNKNOWN.to_string(), fmt::stale_value))
            } else {
                Some(match p.band {
                    Band::Done => Band::Done.ko().to_string(),
                    Band::Over => Band::Over.ko().to_string(),
                    _ => fmt::CRUISING.to_string(),
                })
            }
        } else if long.used.is_none() {
            Some(fmt::NO_USAGE_INFO.to_string())
        } else {
            Some(fmt::NO_RESET_INFO.to_string())
        }
    } else {
        Some(fmt::NO_LIMIT_INFO.to_string())
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EXAMPLE_CONFIG;
    use crate::model::SourceKind;
    use crate::store::Sample;
    use crate::time::parse_iso8601;

    const KST: LocalClock = LocalClock::from_hours(9);
    const M: i64 = time::MINUTE;
    const H: i64 = time::HOUR;
    const WEEK: u32 = 10_080;

    /// 목 14:20 in Seoul, the "now" of the spec's worked example.
    fn now() -> EpochSecs {
        parse_iso8601("2026-12-17T14:20:00+09:00").unwrap()
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn weekly(pct: f64, hours_left: i64) -> UsageWindow {
        UsageWindow::from_percent("주간", Some(WEEK), pct).with_resets_at(now() + hours_left * H)
    }

    fn five_hour(pct: f64) -> UsageWindow {
        UsageWindow::from_percent("5시간", Some(300), pct)
    }

    fn state(id: &str, age_secs: i64, windows: Vec<UsageWindow>) -> AccountState {
        let mut s = AccountState::new(id);
        let mut reading = Reading::new(SourceKind::Official, "test", now() - age_secs);
        reading.windows = windows;
        s.apply(Ok(reading), now() - age_secs);
        s
    }

    /// A config with one Claude account per id, 10 minute polling.
    fn config(ids: &[&str]) -> Config {
        let mut c = Config::default();
        for id in ids {
            c.accounts.push(AccountConfig::new(
                *id,
                Provider::Claude,
                id.to_uppercase(),
                id[..1].to_uppercase(),
            ));
        }
        c.validate().unwrap();
        c
    }

    fn board(config: &Config, states: &[AccountState]) -> Board {
        build_board(config, states, &History::new(), now(), &KST)
    }

    fn worked_example_states() -> Vec<AccountState> {
        let mut claude_a = state(
            "claude-a",
            3 * M,
            vec![
                five_hour(62.0).with_resets_at(now() + 2 * H),
                weekly(71.0, 54),
                UsageWindow::from_percent("Fable 주간", Some(WEEK), 44.0)
                    .with_scope("fable")
                    .with_resets_at(now() + 54 * H),
            ],
        );
        claude_a.last_reading.as_mut().unwrap().plan = Some("Max 20x".to_string());

        let mut claude_b = state("claude-b", 4 * M, vec![five_hour(0.0), weekly(38.0, 28)]);
        claude_b.last_reading.as_mut().unwrap().plan = Some("Max 5x".to_string());

        // Last seen 5 h 8 min ago; its 5 hour window has ended since.
        let claude_c = state(
            "claude-c",
            5 * H + 8 * M,
            vec![
                five_hour(30.0).with_resets_at(now() - 2 * H),
                weekly(55.0, 98),
            ],
        );

        let codex = state(
            "codex",
            2 * M,
            vec![
                five_hour(97.0).with_resets_at(now() + 42 * M),
                weekly(64.0, 81),
            ],
        );
        let gemini = state(
            "gemini",
            10 * M,
            vec![
                five_hour(18.0).with_resets_at(now() + 3 * H),
                weekly(22.0, 45),
            ],
        );
        let grok = state("grok", 5 * M, vec![weekly(6.0, 146)]);
        // gemini-ent is manual and has no state at all.
        vec![claude_a, claude_b, claude_c, codex, gemini, grok]
    }

    /// The spec's WORKED EXAMPLE (now = 목 14:20).
    ///
    /// The spec text rounds: it quotes W = 70% and S = 1.56 for Gemini 개인,
    /// while the formula gives W = 69.95% and S = 69.95 / 45 = 1.554 (1.56 is
    /// 70 / 45). The other figures agree to the printed precision
    /// (Claude B 54.4% / 1.94, Grok 54.2% / 0.37). The test therefore checks
    /// the order exactly and the values approximately.
    #[test]
    fn spec_worked_example() {
        let config = Config::from_toml(EXAMPLE_CONFIG).unwrap();
        let b = build_board(
            &config,
            &worked_example_states(),
            &History::new(),
            now(),
            &KST,
        );
        assert_eq!(b.generated_at, now());

        // Fixed positions: config order, never re-sorted.
        let ids: Vec<&str> = b.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "claude-a",
                "claude-b",
                "claude-c",
                "codex",
                "gemini",
                "gemini-ent",
                "grok"
            ]
        );
        let ranks: Vec<Option<u8>> = b.accounts.iter().map(|a| a.rank).collect();
        assert_eq!(ranks, [None, Some(1), None, None, Some(2), None, Some(3)]);
        assert_eq!(b.next, Some(1));
        assert_eq!(b.next_account().unwrap().id, "claude-b");
        let ranked: Vec<&str> = b.ranked().iter().map(|a| a.label.as_str()).collect();
        assert_eq!(ranked, ["Claude B", "Gemini 개인", "Grok"]);

        // Claude B: u=38%, h=28, b=0.27%p/h, P=45.6%, W=54.4%, S=1.94.
        let cb = b.account("claude-b").unwrap();
        let p = cb.pace.unwrap();
        assert_eq!(cb.trust, Trust::Live);
        assert!(close(p.hours_left, 28.0, 1e-9));
        assert!(close(p.burn_per_hour * 100.0, 0.27, 0.005));
        assert!(close(p.projected, 0.456, 0.001));
        assert!(close(p.waste, 0.544, 0.001));
        assert!(close(cb.score, 1.94, 0.005));
        assert_eq!(cb.band, Some(Band::Surplus));
        assert_eq!(cb.plan.as_deref(), Some("Max 5x"));
        assert_eq!(cb.caption, "1일 4시간");
        assert_eq!(cb.caption_compact, "1일4h");
        assert_eq!(cb.caption_kind, CaptionKind::Reset);
        assert_eq!(cb.status, "남는 중");
        assert_eq!(
            cb.forecast.as_deref(),
            Some("이 속도면 리셋 때 54%가 버려져요")
        );
        assert_eq!(cb.queue_note.as_deref(), Some("54% 버려질 예정"));
        assert_eq!(cb.excluded_reason, None);
        assert!(!cb.locked);
        let long = cb.long.as_ref().unwrap();
        assert_eq!(long.used, Some(0.38));
        assert!(close(long.elapsed.unwrap(), 140.0 / 168.0, 1e-9));
        assert_eq!(fmt::weekday_time(long.resets_at.unwrap(), &KST), "금 18:20");
        assert_eq!(cb.short.as_ref().unwrap().used, Some(0.0));
        assert_eq!(cb.short.as_ref().unwrap().resets_at, None);
        assert_eq!(
            b.capsule,
            Some(NextCapsule {
                index: 1,
                title: "Claude B".to_string(),
                sub: "62% 남음 · 1일 4시간".to_string(),
            })
        );

        // Gemini 개인: u=22%, h=45, W about 70%, S about 1.56 (see above).
        let gm = b.account("gemini").unwrap();
        assert_eq!(gm.trust, Trust::Live, "10 min old with 30 min polling");
        assert!(close(gm.pace.unwrap().waste, 0.70, 0.005));
        assert!(close(gm.score, 1.56, 0.01));
        assert_eq!(gm.queue_note.as_deref(), Some("70% 버려질 예정"));

        // Grok: u=6%, h=146, W about 54%, S=0.37. Weekly only.
        let gk = b.account("grok").unwrap();
        assert!(close(gk.pace.unwrap().waste, 0.54, 0.005));
        assert!(close(gk.score, 0.37, 0.005));
        assert!(gk.short.is_none());
        assert_eq!(gk.caption, "6일 2시간");
        assert_eq!(gk.caption_compact, "6일2h");
        assert_eq!(
            gk.queue_note.as_deref(),
            Some("54% 버려질 예정 · 급하진 않음")
        );
        assert!(cb.score > gm.score && gm.score > gk.score);

        // Claude A: W=0, on pace.
        let ca = b.account("claude-a").unwrap();
        assert_eq!(ca.band, Some(Band::OnPace));
        assert_eq!(ca.pace.unwrap().waste, 0.0);
        assert_eq!(ca.score, 0.0);
        assert_eq!(ca.excluded_reason.as_deref(), Some("순항"));
        assert_eq!(ca.caption, "2일 6시간");
        assert_eq!(ca.status, "페이스 맞음");
        assert_eq!(ca.extras.len(), 1);
        assert_eq!(ca.extras[0].label, "Fable 주간");
        assert_eq!(ca.extras[0].scope.as_deref(), Some("fable"));
        assert_eq!(ca.long.as_ref().unwrap().label, "주간");
        assert_eq!(ca.short.as_ref().unwrap().used, Some(0.62));

        // Codex: avail=0, locked for 42 minutes, and over pace.
        let cx = b.account("codex").unwrap();
        assert!(cx.locked);
        assert_eq!(cx.locked_until, Some(now() + 42 * M));
        assert_eq!(cx.score, 0.0);
        assert_eq!(cx.band, Some(Band::Over));
        assert_eq!(cx.caption, "42분");
        assert_eq!(cx.caption_compact, "42분");
        assert_eq!(cx.caption_kind, CaptionKind::Lock);
        assert_eq!(cx.excluded_reason.as_deref(), Some("42분 뒤 풀림"));
        assert_eq!(cx.status, "과속 +12%p");
        // The spec's "토 15시쯤 소진".
        assert_eq!(cx.forecast.as_deref(), Some("이 속도면 토 15시쯤 소진돼요"));

        // Claude C: W=0 on stale data.
        let cc = b.account("claude-c").unwrap();
        assert_eq!(cc.trust, Trust::Stale);
        assert_eq!(cc.pace.unwrap().waste, 0.0);
        assert_eq!(cc.score, 0.0);
        assert_eq!(cc.caption, "5시간 전");
        assert_eq!(cc.caption_compact, "5h전");
        assert_eq!(cc.caption_kind, CaptionKind::Age);
        assert_eq!(cc.excluded_reason.as_deref(), Some("5시간 전 값"));
        let cc_short = cc.short.as_ref().unwrap();
        assert!(cc_short.estimated, "its 5 hour window ended 2 h ago");
        assert_eq!(cc_short.used, Some(0.0));
        assert!(!cc.locked);

        // Gemini 엔터: excluded and listed as "수동".
        let ge = b.account("gemini-ent").unwrap();
        assert_eq!(ge.trust, Trust::Manual);
        assert_eq!(ge.caption, "수동");
        assert_eq!(ge.caption_compact, "수동");
        assert_eq!(ge.caption_kind, CaptionKind::Manual);
        assert_eq!(ge.excluded_reason.as_deref(), Some("수동"));
        assert_eq!(ge.status, "자동 조회 꺼짐");
        assert!(ge.long.is_none() && ge.pace.is_none() && ge.forecast.is_none());
        assert_eq!(ge.score, 0.0);

        assert_eq!(
            b.excluded_line().as_deref(),
            Some("제외: Claude A 순항 · Claude C 5시간 전 값 · Codex 42분 뒤 풀림 · Gemini 엔터 수동")
        );

        // The whole board serialises (the `fetch` subcommand prints it).
        // (Floats are compared loosely: serde_json's default parser may be
        // one ULP off on long fractions.)
        let json = serde_json::to_string(&b).unwrap();
        let back: Board = serde_json::from_str(&json).unwrap();
        assert_eq!(back.next, b.next);
        assert_eq!(back.capsule, b.capsule);
        assert_eq!(back.accounts.len(), b.accounts.len());
        for (x, y) in back.accounts.iter().zip(&b.accounts) {
            assert_eq!(
                (&x.id, x.rank, x.trust, &x.caption),
                (&y.id, y.rank, y.trust, &y.caption)
            );
            assert!(close(x.score, y.score, 1e-9));
        }
        assert_eq!(back.last_updated, Some(now() - 2 * M));
        assert!(json.contains(r#""trust":"stale""#));
        assert!(json.contains(r#""caption_kind":"lock""#));
        assert!(json.contains(r#""band":"surplus""#));
    }

    #[test]
    fn score_formula() {
        assert!(close(
            score(0.544, 28.0, false, Trust::Live),
            54.4 / 28.0,
            1e-12
        ));
        assert!(close(
            score(0.544, 28.0, false, Trust::Stale),
            54.4 / 28.0 * 0.6,
            1e-12
        ));
        // Less than 6 h left: divided by 6, not by h.
        assert!(close(score(0.30, 2.0, false, Trust::Live), 5.0, 1e-12));
        assert!(close(score(0.30, 0.0, false, Trust::Live), 5.0, 1e-12));
        assert!(close(score(0.30, 6.0, false, Trust::Live), 5.0, 1e-12));
        assert_eq!(score(0.544, 28.0, true, Trust::Live), 0.0, "locked");
        assert_eq!(
            score(0.0, 28.0, false, Trust::Live),
            0.0,
            "nothing to waste"
        );
        for t in [
            Trust::RateLimited,
            Trust::SignIn,
            Trust::Unknown,
            Trust::Manual,
        ] {
            assert_eq!(score(0.9, 10.0, false, t), 0.0);
        }
        assert_eq!(score(f64::NAN, 10.0, false, Trust::Live), 0.0);
        // Below the display resolution there is nothing to recommend.
        assert_eq!(score(2.2e-16, 28.0, false, Trust::Live), 0.0);
        assert_eq!(score(0.0049, 2.0, false, Trust::Live), 0.0);
        assert!(score(MIN_WASTE, 2.0, false, Trust::Live) > 0.0);
    }

    #[test]
    fn trust_from_age_and_poll_interval() {
        let live = live_window_secs(10);
        assert_eq!(live, 30 * M);
        let s = state("a", 29 * M + 59, vec![weekly(10.0, 100)]);
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::Live);
        let s = state("a", 30 * M, vec![weekly(10.0, 100)]);
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::Stale);
        // 30 minute polling stretches the window to 90 minutes.
        let s = state("a", 80 * M, vec![weekly(10.0, 100)]);
        assert_eq!(
            derive_trust(false, Some(&s), live_window_secs(30), now()),
            Trust::Live
        );
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::Stale);
        // Manual wins over everything; no state at all is unknown.
        assert_eq!(derive_trust(true, Some(&s), live, now()), Trust::Manual);
        assert_eq!(derive_trust(true, None, live, now()), Trust::Manual);
        assert_eq!(derive_trust(false, None, live, now()), Trust::Unknown);
    }

    #[test]
    fn trust_without_a_usable_reading_follows_the_error() {
        let live = live_window_secs(10);
        let with_error = |e: Option<FetchError>| {
            let mut s = AccountState::new("a");
            if let Some(e) = e {
                s.apply(Err(e), now() - M);
            }
            derive_trust(false, Some(&s), live, now())
        };
        assert_eq!(with_error(None), Trust::Unknown);
        assert_eq!(
            with_error(Some(FetchError::sign_in("no credentials"))),
            Trust::SignIn
        );
        assert_eq!(
            with_error(Some(FetchError::expired("token expired"))),
            Trust::SignIn
        );
        assert_eq!(
            with_error(Some(FetchError::rate_limited("429"))),
            Trust::RateLimited
        );
        assert_eq!(
            with_error(Some(FetchError::network("timeout"))),
            Trust::Unknown
        );
        assert_eq!(with_error(Some(FetchError::parse("shape"))), Trust::Unknown);
        assert_eq!(
            with_error(Some(FetchError::unsupported("old cli"))),
            Trust::Unknown
        );
        assert_eq!(with_error(Some(FetchError::unknown("?"))), Trust::Unknown);

        // A reading with no usage number is not usable.
        let mut s = state("a", M, vec![UsageWindow::new("주간", Some(WEEK))]);
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::Unknown);
        s.apply(Err(FetchError::sign_in("x")), now());
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::SignIn);
    }

    #[test]
    fn trust_with_a_reading_and_a_newer_error() {
        let live = live_window_secs(10);
        let after = |age: i64, e: FetchError| {
            let mut s = state("a", age, vec![weekly(10.0, 100)]);
            s.apply(Err(e), now() - 30);
            derive_trust(false, Some(&s), live, now())
        };
        // Sign-in overrides at once.
        assert_eq!(after(5 * M, FetchError::sign_in("revoked")), Trust::SignIn);
        assert_eq!(after(45 * M, FetchError::sign_in("revoked")), Trust::SignIn);
        // Everything else, a 429 included, just lets the value age: the
        // number is as good as any other number of that age.
        for e in [
            FetchError::rate_limited("429"),
            FetchError::expired("token"),
            FetchError::network("timeout"),
            FetchError::parse("shape"),
            FetchError::unsupported("x"),
            FetchError::unknown("x"),
        ] {
            assert_eq!(after(5 * M, e.clone()), Trust::Live, "{e}");
            assert_eq!(after(45 * M, e.clone()), Trust::Stale, "{e}");
        }

        // An error older than the reading does not count (hand-built state).
        let mut s = state("a", 5 * M, vec![weekly(10.0, 100)]);
        s.last_error = Some(FetchError::sign_in("old"));
        s.last_error_at = Some(now() - H);
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::Live);
        // Without a timestamp the error is taken as newer.
        s.last_error_at = None;
        assert_eq!(derive_trust(false, Some(&s), live, now()), Trust::SignIn);
    }

    #[test]
    fn accounts_keep_config_order_and_disabled_ones_vanish() {
        let mut c = config(&["c", "a", "b"]);
        c.accounts[1].enabled = false;
        let states = [
            state("b", M, vec![weekly(10.0, 50)]),
            state("a", M, vec![weekly(10.0, 50)]),
            state("c", M, vec![weekly(50.0, 50)]),
            state("zombie", M, vec![weekly(1.0, 10)]),
        ];
        let b = board(&c, &states);
        let ids: Vec<&str> = b.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["c", "b"]);
        // b wastes more, so it is rank 1 although it sits second.
        assert_eq!(b.accounts[1].rank, Some(1));
        assert_eq!(b.accounts[0].rank, Some(2));
        assert_eq!(b.next, Some(1));
        assert!(b.account("a").is_none());
        assert!(b.account("zombie").is_none());
    }

    #[test]
    fn unknown_deadline_waits_even_for_stale_positive_scores() {
        let states = [
            state(
                "fresh",
                0,
                vec![UsageWindow::from_percent("주간", Some(WEEK), 0.0)],
            ),
            state("slow", H, vec![weekly(37.0, 84)]),
            state("other", H, vec![weekly(35.0, 84)]),
        ];
        let board = build_board(
            &config(&["fresh", "slow", "other"]),
            &states,
            &History::new(),
            now(),
            &KST,
        );
        assert!(board.accounts[0].score > board.accounts[1].score);
        assert_eq!(board.accounts[0].rank, Some(3));
        assert_eq!(
            board.accounts[0].queue_note.as_deref(),
            Some("미사용 · 리셋 시각 미확인")
        );
        assert_eq!(board.next, Some(2));
        let mut four = states.to_vec();
        four.push(state("last", 0, vec![weekly(40.0, 84)]));
        let b = build_board(
            &config(&["fresh", "slow", "other", "last"]),
            &four,
            &History::new(),
            now(),
            &KST,
        );
        assert_eq!(b.accounts[0].rank, None);
        assert_eq!(
            b.accounts[0].excluded_reason.as_deref(),
            Some("미사용 · 리셋 시각 미확인")
        );
    }

    #[test]
    fn full_long_window_suppresses_short_unlock_until_reset() {
        let states = [state(
            "a",
            0,
            vec![
                weekly(100.0, 42),
                five_hour(100.0).with_resets_at(now() + 2 * H),
            ],
        )];
        for t in [now(), now() + 3 * H] {
            let b = build_board(&config(&["a"]), &states, &History::new(), t, &KST);
            let a = &b.accounts[0];
            assert_eq!(a.excluded_reason.as_deref(), Some("완소"));
            assert_eq!(a.status, "완소");
            assert!(!a.locked && a.locked_until.is_none() && a.rank.is_none());
            assert_ne!(a.caption_kind, CaptionKind::Lock);
        }
    }

    #[test]
    fn only_three_ranks_and_ties_keep_config_order() {
        let c = config(&["a", "b", "c", "d", "e"]);
        let states = [
            state("a", M, vec![weekly(30.0, 50)]),
            state("b", M, vec![weekly(10.0, 50)]),
            state("c", M, vec![weekly(30.0, 50)]),
            state("d", M, vec![weekly(20.0, 50)]),
            state("e", M, vec![weekly(30.0, 50)]),
        ];
        let b = board(&c, &states);
        let ranks: Vec<Option<u8>> = b.accounts.iter().map(|a| a.rank).collect();
        // b wastes most, then d; a, c and e tie, and a comes first in config.
        assert_eq!(ranks, [Some(3), Some(1), None, Some(2), None]);
        // Positive score outside the top three: no rank, no exclusion reason.
        assert!(b.accounts[2].score > 0.0);
        assert_eq!(b.accounts[2].excluded_reason, None);
        assert_eq!(b.accounts[2].queue_note, None);
        assert_eq!(b.excluded_line(), None);
        assert_eq!(b.ranked().len(), 3);
    }

    #[test]
    fn stale_account_cannot_take_rank_one_from_a_live_one() {
        let c = config(&["stale", "live", "other"]);
        let states = [
            // Stale, huge waste, reset soon: S = 90/6*0.6 = 9.
            state("stale", 9 * H, vec![weekly(10.0, 4)]),
            // Live, small waste: S well below 9.
            state("live", M, vec![weekly(40.0, 80)]),
            state("other", M, vec![weekly(48.0, 80)]),
        ];
        let b = board(&c, &states);
        let s = b.account("stale").unwrap();
        let l = b.account("live").unwrap();
        let o = b.account("other").unwrap();
        assert_eq!(s.trust, Trust::Stale);
        assert!(s.score > l.score && l.score > o.score && o.score > 0.0);
        assert_eq!(l.rank, Some(1), "best live account is promoted");
        assert_eq!(s.rank, Some(2), "the stale one may still take rank 2");
        assert_eq!(o.rank, Some(3));
        assert_eq!(b.next, Some(1));
        assert_eq!(b.capsule.as_ref().unwrap().title, "LIVE");
        assert_eq!(s.caption, "9시간 전");
        assert_eq!(s.excluded_reason, None);
    }

    #[test]
    fn stale_account_takes_rank_one_when_every_live_account_has_no_waste() {
        let c = config(&["stale", "live", "done"]);
        let states = [
            state("stale", 9 * H, vec![weekly(10.0, 4)]),
            state("live", M, vec![weekly(60.0, 80)]),
            state("done", M, vec![weekly(100.0, 80)]),
        ];
        let b = board(&c, &states);
        assert_eq!(b.account("live").unwrap().pace.unwrap().waste, 0.0);
        assert_eq!(b.account("stale").unwrap().rank, Some(1));
        assert_eq!(b.next, Some(0));
        assert_eq!(
            b.account("live").unwrap().excluded_reason.as_deref(),
            Some("순항")
        );
        let done = b.account("done").unwrap();
        assert_eq!(done.band, Some(Band::Done));
        assert_eq!(done.excluded_reason.as_deref(), Some("완소"));
        assert_eq!(done.status, "완소");
        assert_eq!(done.forecast.as_deref(), Some("한도를 다 썼어요"));
    }

    #[test]
    fn locked_live_account_does_not_block_a_stale_one() {
        // The only live account with waste is locked (S = 0), so the stale
        // account is the best thing to use now.
        let c = config(&["stale", "locked"]);
        let states = [
            state("stale", 9 * H, vec![weekly(10.0, 40)]),
            state(
                "locked",
                M,
                vec![five_hour(99.0).with_resets_at(now() + H), weekly(10.0, 40)],
            ),
        ];
        let b = board(&c, &states);
        assert_eq!(b.account("locked").unwrap().score, 0.0);
        assert_eq!(b.account("stale").unwrap().rank, Some(1));
    }

    #[test]
    fn lock_threshold_and_missing_unlock_time() {
        let c = config(&["a", "b", "c", "d"]);
        let states = [
            state(
                "a",
                M,
                vec![five_hour(94.9).with_resets_at(now() + H), weekly(10.0, 50)],
            ),
            state(
                "b",
                M,
                vec![five_hour(95.0).with_resets_at(now() + H), weekly(10.0, 50)],
            ),
            // Locked, but the provider gave no reset time for the short window.
            state("c", M, vec![five_hour(100.0), weekly(10.0, 50)]),
            // The stored lock has already expired: not locked any more.
            state(
                "d",
                M,
                vec![five_hour(100.0).with_resets_at(now() - 1), weekly(10.0, 50)],
            ),
        ];
        let b = board(&c, &states);
        let (a, bb, cc, d) = (
            &b.accounts[0],
            &b.accounts[1],
            &b.accounts[2],
            &b.accounts[3],
        );
        assert!(!a.locked && a.locked_until.is_none());
        assert!(a.score > 0.0);

        assert!(bb.locked);
        assert_eq!(bb.locked_until, Some(now() + H));
        assert_eq!(bb.caption, "1시간");
        assert_eq!(bb.excluded_reason.as_deref(), Some("1시간 뒤 풀림"));
        assert_eq!(bb.score, 0.0);
        assert!(
            bb.pace.is_some(),
            "pace is still computed for a locked account"
        );

        assert!(cc.locked);
        assert_eq!(cc.locked_until, None);
        assert_eq!(cc.caption, "잠김");
        assert_eq!(cc.caption_compact, "잠김");
        assert_eq!(cc.caption_kind, CaptionKind::Lock);
        assert_eq!(cc.excluded_reason.as_deref(), Some("잠김"));

        assert!(!d.locked);
        assert!(d.short.as_ref().unwrap().estimated);
        assert_eq!(d.short.as_ref().unwrap().used, Some(0.0));
        assert!(d.score > 0.0);
    }

    #[test]
    fn stale_lock_without_reset_time_expires_with_the_window() {
        let c = config(&["a"]);
        // Seen 6 h ago at 100% of a 5 hour window with no reset time.
        let b = board(
            &c,
            &[state("a", 6 * H, vec![five_hour(100.0), weekly(10.0, 50)])],
        );
        assert!(!b.accounts[0].locked);
        assert!(b.accounts[0].short.as_ref().unwrap().estimated);
        // Seen 4 h ago: the window may still be running.
        let b = board(
            &c,
            &[state("a", 4 * H, vec![five_hour(100.0), weekly(10.0, 50)])],
        );
        assert!(b.accounts[0].locked);
    }

    #[test]
    fn long_window_whose_reset_passed_is_shown_as_estimated_zero() {
        let c = config(&["a"]);
        // Read 3 days ago at 80%; the weekly reset was 10 h ago.
        let b = board(&c, &[state("a", 72 * H, vec![weekly(80.0, -10)])]);
        let a = &b.accounts[0];
        assert_eq!(a.trust, Trust::Stale);
        let long = a.long.as_ref().unwrap();
        assert!(long.estimated);
        assert_eq!(long.used, Some(0.0));
        assert_eq!(long.resets_at, Some(now() + 158 * H));
        assert!(close(long.hours_left.unwrap(), 158.0, 1e-9));
        assert!(close(long.elapsed.unwrap(), 10.0 / 168.0, 1e-9));
        let p = a.pace.unwrap();
        assert_eq!(p.waste, 1.0);
        assert!(close(a.score, 100.0 / 158.0 * 0.6, 1e-9));
        assert_eq!(a.rank, Some(1));
        assert_eq!(a.forecast.as_deref(), Some("리셋된 것으로 추정돼요"));
        assert_eq!(a.caption, "3일 전");
    }

    #[test]
    fn missing_window_length_or_reset_gives_used_but_no_pace() {
        let c = config(&["nolen", "noreset", "nolong", "nonum"]);
        let states = [
            state(
                "nolen",
                M,
                vec![UsageWindow::from_percent("주간", None, 40.0)
                    .with_kind(WindowKind::Long)
                    .with_resets_at(now() + 50 * H)],
            ),
            state(
                "noreset",
                M,
                vec![UsageWindow::from_percent("주간", Some(WEEK), 40.0)],
            ),
            state("nolong", M, vec![five_hour(40.0).with_resets_at(now() + H)]),
            state(
                "nonum",
                M,
                vec![
                    UsageWindow::new("주간", Some(WEEK)).with_resets_at(now() + 50 * H),
                    five_hour(10.0),
                ],
            ),
        ];
        let b = board(&c, &states);

        let nolen = &b.accounts[0];
        assert_eq!(nolen.trust, Trust::Live);
        assert_eq!(nolen.long.as_ref().unwrap().used, Some(0.40));
        assert_eq!(nolen.long.as_ref().unwrap().elapsed, None);
        assert!(close(
            nolen.long.as_ref().unwrap().hours_left.unwrap(),
            50.0,
            1e-9
        ));
        assert!(nolen.pace.is_none() && nolen.band.is_none() && nolen.forecast.is_none());
        assert_eq!(nolen.score, 0.0);
        assert_eq!(nolen.excluded_reason.as_deref(), Some("리셋 정보 없음"));
        assert_eq!(nolen.caption, "2일 2시간");
        assert_eq!(nolen.status, "—");

        let noreset = &b.accounts[1];
        assert_eq!(noreset.long.as_ref().unwrap().used, Some(0.40));
        assert_eq!(noreset.long.as_ref().unwrap().hours_left, None);
        assert_eq!(noreset.long.as_ref().unwrap().elapsed, None);
        assert!(!noreset.long.as_ref().unwrap().not_started);
        assert!(noreset.pace.is_none());
        assert_eq!(noreset.caption, "—");
        assert_eq!(noreset.caption_compact, "—");
        assert_eq!(noreset.caption_kind, CaptionKind::Blank);
        assert_eq!(noreset.excluded_reason.as_deref(), Some("리셋 정보 없음"));

        let nolong = &b.accounts[2];
        assert!(nolong.long.is_none());
        assert_eq!(nolong.short.as_ref().unwrap().used, Some(0.40));
        assert!(close(
            nolong.short.as_ref().unwrap().elapsed.unwrap(),
            0.8,
            1e-9
        ));
        assert_eq!(nolong.excluded_reason.as_deref(), Some("한도 정보 없음"));

        // Long window without a number: still live (the short one has one).
        let nonum = &b.accounts[3];
        assert_eq!(nonum.trust, Trust::Live);
        assert_eq!(nonum.long.as_ref().unwrap().used, None);
        assert!(nonum.pace.is_none());
        assert_eq!(nonum.excluded_reason.as_deref(), Some("사용량 정보 없음"));
        assert_eq!(nonum.caption, "2일 2시간");

        assert_eq!(b.next, None);
        assert_eq!(b.capsule, None);
        assert!(b.ranked().is_empty());
    }

    #[test]
    fn codex_pending_renewal_is_not_expiration() {
        let mut c = config(&["codex"]);
        c.accounts[0].provider = Provider::Codex;
        for (error, status, label) in [
            (
                FetchError::sign_in(FetchError::CODEX_RENEWAL_REQUIRED),
                "인증 갱신 필요",
                "갱신",
            ),
            (
                FetchError::sign_in(FetchError::CODEX_EXPIRY_UNKNOWN),
                "만료 시각 미확인",
                "갱신",
            ),
            (FetchError::expired("expired"), "토큰 만료", "만료"),
            (FetchError::sign_in("401"), "로그인 필요", "로그인"),
        ] {
            let mut s = AccountState::new("codex");
            s.apply(Err(error), now());
            let b = board(&c, &[s]);
            assert_eq!(b.accounts[0].caption_compact, label);
            assert_eq!(b.accounts[0].status, status);
        }
    }

    #[test]
    fn shared_quota_hides_personal_numbers_until_the_next_success() {
        let mut c = config(&["gemini"]);
        c.accounts[0].provider = Provider::Gemini;
        let mut s = state("gemini", 5 * M, vec![weekly(10.0, 50), five_hour(25.0)]);
        let original = s.last_reading.clone().unwrap();
        let no_summary = FetchError::unsupported(FetchError::AGY_NO_QUOTA_SUMMARY);
        assert!(!no_summary.is_shared_quota(Provider::Codex));
        s.apply(Err(no_summary), now() - M);
        let b = board(&c, std::slice::from_ref(&s));
        let a = &b.accounts[0];
        assert!(a.has_shared_quota());
        assert_eq!(a.trust, Trust::Unknown);
        assert_eq!(a.excluded_reason.as_deref(), Some("공유 한도"));
        assert!(a.long.is_none() && a.short.is_none() && a.extras.is_empty());
        assert!(b.next.is_none());
        assert_eq!(s.last_reading.as_ref(), Some(&original));

        s.apply(Ok(original), now());
        let b = board(&c, std::slice::from_ref(&s));
        assert!(!b.accounts[0].has_shared_quota());
        assert!(b.accounts[0].long.is_some());
        assert_eq!(b.next, Some(0));

        let mut other = AccountState::new("gemini");
        other.apply(
            Err(FetchError::unsupported("agy executable not found")),
            now(),
        );
        let b = board(&c, &[other]);
        assert!(!b.accounts[0].has_shared_quota());
        assert_eq!(b.accounts[0].status, "지원 안 됨");
    }

    #[test]
    fn accounts_without_data_are_excluded_with_their_reason() {
        let c = config(&["none", "signin", "limited", "limited-old", "revoked"]);
        let mut signin = AccountState::new("signin");
        signin.apply(Err(FetchError::sign_in("no credentials")), now() - M);
        let mut limited = AccountState::new("limited");
        limited.apply(Err(FetchError::rate_limited("429")), now() - M);
        // Has a 2 h old value, then got throttled: an ordinary stale value.
        let mut limited_old = state("limited-old", 2 * H, vec![weekly(10.0, 50)]);
        limited_old.apply(Err(FetchError::rate_limited("429")), now() - M);
        // Has a fresh value, then the login was revoked.
        let mut revoked = state("revoked", 5 * M, vec![weekly(10.0, 50)]);
        revoked.apply(Err(FetchError::sign_in("401")), now() - M);

        let b = board(&c, &[signin, limited, limited_old, revoked]);
        let row = |id: &str| {
            let a = b.account(id).unwrap();
            (
                a.trust,
                a.caption.as_str(),
                a.caption_kind,
                a.excluded_reason.as_deref(),
                a.score,
            )
        };
        assert_eq!(
            row("none"),
            (
                Trust::Unknown,
                "미확인",
                CaptionKind::Unknown,
                Some("미확인"),
                0.0
            )
        );
        assert_eq!(
            row("signin"),
            (
                Trust::SignIn,
                "로그인 필요",
                CaptionKind::SignIn,
                Some("로그인 필요"),
                0.0
            )
        );
        assert_eq!(
            row("limited"),
            (
                Trust::RateLimited,
                "조회 제한",
                CaptionKind::RateLimited,
                Some("조회 제한"),
                0.0
            )
        );
        let old = b.account("limited-old").unwrap();
        assert_eq!(
            (old.trust, old.caption.as_str(), old.caption_kind),
            (Trust::Stale, "2시간 전", CaptionKind::Age)
        );
        assert_eq!(old.rank, Some(1));
        assert_eq!(old.error_note.as_deref(), Some("조회 제한"));
        assert_eq!(
            row("revoked"),
            (
                Trust::SignIn,
                "로그인 필요",
                CaptionKind::SignIn,
                Some("로그인 필요"),
                0.0
            )
        );
        // The last known numbers stay available for drawing a dashed ring,
        // but without amber or a forecast.
        let gone = b.account("revoked").unwrap();
        assert_eq!(gone.long.as_ref().unwrap().used, Some(0.10));
        assert!(gone.pace.is_some());
        assert_eq!(gone.band, None);
        assert_eq!(gone.forecast, None);
        assert_eq!(
            gone.last_error.as_ref().unwrap().class,
            FetchErrorClass::SignIn
        );
        assert_eq!(b.account("none").unwrap().last_error, None);
        assert_eq!(b.next, Some(3));
    }

    #[test]
    fn compact_captions_say_the_same_in_fewer_characters() {
        let c = config(&[
            "none", "signin", "expired", "limited", "net", "stale", "live", "fresh",
        ]);
        let failed = |id: &str, e: FetchError| {
            let mut s = AccountState::new(id);
            s.apply(Err(e), now() - M);
            s
        };
        let states = [
            failed("signin", FetchError::sign_in("no credentials")),
            failed("expired", FetchError::expired("token expired")),
            failed("limited", FetchError::rate_limited("429")),
            failed("net", FetchError::network("timeout")),
            state("stale", 45 * M, vec![weekly(10.0, 50)]),
            state("live", M, vec![weekly(10.0, 42)]),
            // Untouched pool: no reset time yet.
            state(
                "fresh",
                M,
                vec![UsageWindow::from_percent("주간", Some(WEEK), 0.0)],
            ),
        ];
        let b = board(&c, &states);
        let pair = |id: &str| {
            let a = b.account(id).unwrap();
            (a.caption.as_str(), a.caption_compact.as_str())
        };
        assert_eq!(pair("none"), ("미확인", "미확인"));
        assert_eq!(pair("signin"), ("로그인 필요", "로그인"));
        assert_eq!(pair("expired"), ("토큰 만료", "만료"));
        assert_eq!(pair("limited"), ("조회 제한", "제한"));
        assert_eq!(pair("net"), ("연결 실패", "끊김"));
        assert_eq!(pair("stale"), ("45분 전", "45분전"));
        assert_eq!(pair("live"), ("1일 18시간", "1일18h"));
        assert_eq!(pair("fresh"), ("미시작", "미시작"));
        // The compact form never carries a space and is never longer.
        for a in &b.accounts {
            assert!(!a.caption_compact.contains(' '), "{}", a.caption_compact);
            assert!(a.caption_compact.chars().count() <= a.caption.chars().count());
            assert!(!a.caption_compact.is_empty());
        }
        // A reading from a wrong clock: the age is unknown in both forms.
        let mut future = state("stale", 0, vec![weekly(10.0, 50)]);
        future.last_reading.as_mut().unwrap().as_of = now() + H;
        let b = board(&config(&["stale"]), &[future]);
        assert_eq!(b.accounts[0].caption, fmt::AGE_UNKNOWN);
        assert_eq!(b.accounts[0].caption_compact, fmt::AGE_UNKNOWN_COMPACT);
    }

    #[test]
    fn manual_account_hides_an_old_snapshot() {
        let mut c = config(&["a"]);
        c.accounts[0].manual = true;
        let b = board(&c, &[state("a", M, vec![weekly(10.0, 50)])]);
        let a = &b.accounts[0];
        assert_eq!(a.trust, Trust::Manual);
        assert!(a.long.is_none() && a.as_of.is_none() && a.source.is_none());
        assert_eq!(a.excluded_reason.as_deref(), Some("수동"));
    }

    #[test]
    fn history_changes_the_forecast() {
        let c = config(&["a"]);
        let states = [state("a", M, vec![weekly(38.0, 28)])];
        let plain = board(&c, &states);
        assert!(!plain.accounts[0].pace.unwrap().blended);

        // A day ago the account stood at 20%: it has sped up since.
        let mut history = History::new();
        assert!(history.record(
            "a",
            Sample {
                t: now() - 24 * H,
                used: 0.20,
                resets_at: Some(now() + 28 * H),
            },
        ));
        let fast = build_board(&c, &states, &history, now(), &KST);
        let p = fast.accounts[0].pace.unwrap();
        assert!(p.blended);
        // The reading is one minute old, so the two observations are
        // 23 h 59 min apart.
        assert!(close(
            p.burn_per_hour,
            0.5 * (0.38 / 140.0) + 0.5 * (0.18 / (24.0 - 1.0 / 60.0)),
            1e-12
        ));
        assert!(p.waste < plain.accounts[0].pace.unwrap().waste);
        assert!(fast.accounts[0].score < plain.accounts[0].score);

        // Samples of another account or another window are not used.
        let mut other = History::new();
        other.record(
            "b",
            Sample {
                t: now() - 24 * H,
                used: 0.20,
                resets_at: Some(now() + 28 * H),
            },
        );
        other.record(
            "a",
            Sample {
                t: now() - 24 * H,
                used: 0.20,
                resets_at: Some(now() + 28 * H - 168 * H),
            },
        );
        assert_eq!(build_board(&c, &states, &other, now(), &KST), plain);
    }

    #[test]
    fn forecast_variants() {
        let c = config(&["waste", "full", "over"]);
        let states = [
            state("waste", M, vec![weekly(38.0, 28)]),
            state("full", M, vec![weekly(71.0, 54)]),
            state("over", M, vec![weekly(64.0, 81)]),
        ];
        let b = board(&c, &states);
        assert_eq!(
            b.account("waste").unwrap().forecast.as_deref(),
            Some("이 속도면 리셋 때 54%가 버려져요")
        );
        assert_eq!(
            b.account("full").unwrap().forecast.as_deref(),
            Some("이 속도면 리셋 전에 다 써요")
        );
        assert_eq!(
            b.account("over").unwrap().forecast.as_deref(),
            Some("이 속도면 토 15시쯤 소진돼요")
        );
        assert_eq!(
            b.account("over").unwrap().excluded_reason.as_deref(),
            Some("과속")
        );
        // The same instant on a clock eight hours behind UTC is still Friday night.
        let pst = build_board(
            &c,
            &states,
            &History::new(),
            now(),
            &LocalClock::from_hours(-8),
        );
        assert_eq!(
            pst.account("over").unwrap().forecast.as_deref(),
            Some("이 속도면 금 22시쯤 소진돼요")
        );
    }

    #[test]
    fn empty_config_gives_an_empty_board() {
        let b = board(&Config::default(), &[]);
        assert!(b.accounts.is_empty());
        assert_eq!(b.next, None);
        assert_eq!(b.capsule, None);
        assert_eq!(b.excluded_line(), None);
        assert!(b.next_account().is_none());
    }

    #[test]
    fn labels_and_initials_come_from_the_config() {
        let mut c = config(&["a"]);
        c.accounts[0].label = "  ".to_string();
        c.accounts[0].initial = " 개 ".to_string();
        let b = board(&c, &[]);
        assert_eq!(b.accounts[0].label, "Claude");
        assert_eq!(b.accounts[0].initial, "개");
        assert_eq!(b.accounts[0].provider, Provider::Claude);
    }

    #[test]
    fn monthly_long_window_ranks_like_a_weekly_one() {
        let c = config(&["m"]);
        let monthly =
            UsageWindow::from_percent("월간", Some(43_200), 50.0).with_resets_at(now() + 240 * H);
        let b = board(&c, &[state("m", M, vec![monthly])]);
        let a = &b.accounts[0];
        assert_eq!(a.long.as_ref().unwrap().kind, WindowKind::Long);
        assert!(close(a.pace.unwrap().waste, 0.25, 1e-9));
        assert!(close(a.score, 25.0 / 240.0, 1e-9));
        assert_eq!(a.rank, Some(1));
        assert_eq!(a.caption, "10일");
        assert_eq!(
            a.queue_note.as_deref(),
            Some("25% 버려질 예정 · 급하진 않음")
        );
        assert_eq!(
            fmt::reset_stamp(a.long.as_ref().unwrap().resets_at.unwrap(), now(), &KST),
            "12/27 14:20"
        );
    }
}
