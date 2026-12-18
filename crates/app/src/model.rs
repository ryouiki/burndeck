//! The data seam between whoever fetches usage and the window that shows
//! it.
//!
//! ```text
//! feeder thread (collector worker, or the demo)        UI thread
//! ─────────────────────────────────────────────        ─────────────────────────────
//! loop {
//!   match shared.wait(until_next_poll) {               shared.request_refresh()   // menu, footer, card
//!     Wake::Shutdown => break,                         shared.shutdown()          // on exit
//!     Wake::Reload => reload_now(),                 shared.request_reload()     // settings saved
//!     Wake::Minute => check_config(),                  shared.minute_tick()       // UI timer
//!     Wake::Refresh | Wake::Timeout => {
//!       shared.update(|m| m.refreshing = true);
//!       ... fetch, without holding the lock ...
//!       shared.update(|m| {                            // every update wakes the UI once:
//!         m.states[i].apply(result, now);              //   the waker posts a window message,
//!         m.last_refresh = Some(now);                  //   the window calls shared.snapshot()
//!         m.next_refresh = Some(next);                 //   and redraws if the board changed
//!         m.refreshing = false;
//!       });
//!     }
//!   }
//! }
//! ```
//!
//! [`Model`] is plain data behind one mutex. The feeder owns its content;
//! the UI only reads it (through [`Shared::snapshot`]) and asks for a
//! refresh. Nothing here touches Win32: the window installs a waker closure
//! that posts its own message.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use burndeck_collect::proc::Children;
use burndeck_core::{build_board, AccountState, Board, Config, EpochSecs, History, LocalClock};

/// Where "now" comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeBase {
    /// The system clock.
    #[default]
    System,
    /// The system clock plus a fixed number of seconds: demo data keeps its
    /// own date and still counts down in real time.
    Shifted(i64),
    /// Always this instant: reproducible renders (the self-test).
    Frozen(EpochSecs),
}

impl TimeBase {
    /// The model's "now" in UTC milliseconds, given the system's.
    pub fn now_millis(self, system_millis: i64) -> i64 {
        match self {
            TimeBase::System => system_millis,
            TimeBase::Shifted(secs) => system_millis.saturating_add(secs.saturating_mul(1000)),
            TimeBase::Frozen(now) => now.saturating_mul(1000),
        }
    }

    pub fn now(self, system_millis: i64) -> EpochSecs {
        self.now_millis(system_millis).div_euclid(1000)
    }
}

/// The system clock in UTC milliseconds.
pub fn system_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Everything the board is built from, plus the refresh bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub config: Config,
    /// Show a settings save immediately while the collector finishes its
    /// current round using the previous config and matching schedules.
    pub(crate) pending_config: Option<Config>,
    pub(crate) removed_accounts: Vec<(String, burndeck_core::Provider)>,
    pub(crate) logins: Vec<(String, burndeck_core::Provider)>,
    /// A fixed, safe message. Parser diagnostics can contain user text.
    pub config_problem: Option<&'static str>,
    /// One state per account that has been tried; matched to the config by
    /// id, so order and missing entries do not matter.
    pub states: Vec<AccountState>,
    pub history: History,
    /// When the last refresh round finished (the feeder's bookkeeping; the
    /// panel footer shows `Board::last_updated`, the latest success).
    pub last_refresh: Option<EpochSecs>,
    /// When the next round is due; shown in the panel footer.
    pub next_refresh: Option<EpochSecs>,
    /// A round is running right now.
    pub refreshing: bool,
    /// Earliest manual retry after a skipped request, if published by the scheduler.
    pub refresh_retry_at: Option<EpochSecs>,
    pub time: TimeBase,
    /// The wall clock to show times in; `None` uses the system's time zone.
    pub clock: Option<LocalClock>,
}

impl Model {
    pub(crate) fn invalidate_login(&mut self, id: String, provider: burndeck_core::Provider) {
        self.logins.push((id, provider));
        self.hide_previous_logins();
    }

    // Also mask a reload that was already in progress when login completed.
    pub(crate) fn hide_previous_logins(&mut self) {
        for (id, _) in &self.logins {
            self.states.retain(|state| state.id != *id);
            self.history.retain_accounts(|other| other != id);
        }
    }

    pub(crate) fn displayed_config(&self) -> &Config {
        self.pending_config.as_ref().unwrap_or(&self.config)
    }

    pub fn new(config: Config, states: Vec<AccountState>, history: History) -> Model {
        Model {
            config,
            states,
            history,
            ..Model::default()
        }
    }

    /// Predict a fully skipped request from completed attempts. A worker
    /// publication supersedes this estimate (e.g. after a config reload).
    fn cooldown(&self, now: EpochSecs) -> Option<EpochSecs> {
        use burndeck_core::{Provider, SourcePref};
        let mut earliest = None;
        for a in self.config.enabled_accounts().filter(|a| a.is_polled()) {
            let state = self.states.iter().find(|s| s.id == a.id)?;
            let last = state.last_attempt?;
            if state
                .last_error
                .as_ref()
                .is_some_and(|e| e.class == burndeck_core::FetchErrorClass::RateLimited)
            {
                // A throttled account also observes the worker's backoff.
                // The earliest scheduled attempt is authoritative if all
                // remaining accounts are throttled.
                let retry = self.next_refresh.filter(|t| *t > now)?;
                earliest = Some(earliest.map_or(retry, |t: EpochSecs| t.min(retry)));
                continue;
            }
            let mut minutes = if a.provider == Provider::Gemini { 5 } else { 1 };
            if a.source == SourcePref::Unofficial {
                minutes = minutes.max(self.config.poll_minutes_for(a));
            }
            let retry = last.saturating_add(i64::from(minutes) * 60);
            if last > now || retry <= now {
                return None;
            }
            earliest = Some(earliest.map_or(retry, |t: EpochSecs| t.min(retry)));
        }
        earliest
    }

    /// The state of account `id`, created empty if there is none yet.
    pub fn state_mut(&mut self, id: &str) -> &mut AccountState {
        let index = match self.states.iter().position(|s| s.id == id) {
            Some(index) => index,
            None => {
                self.states.push(AccountState::new(id));
                self.states.len() - 1
            }
        };
        &mut self.states[index]
    }
}

/// What the window draws: the board with the little it does not know.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub board: Board,
    pub config_problem: Option<&'static str>,
    pub clock: LocalClock,
    pub next_poll: Option<EpochSecs>,
    pub refreshing: bool,
    pub retry_minutes: Option<i64>,
    /// The instant the board was built for.
    pub now: EpochSecs,
}

/// Why [`Shared::wait`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// Settings saved, bypass the timestamp check.
    Reload,
    /// The UI's minute timer fired. Check the file and the wall clock.
    Minute,
    /// The user asked for fresh numbers.
    Refresh,
    /// The timeout passed: the scheduled poll is due.
    Timeout,
    /// The app is closing: leave the loop.
    Shutdown,
}

#[derive(Default)]
struct Signals {
    reload: bool,
    minute: bool,
    refresh: bool,
    shutdown: bool,
}

type Waker = Box<dyn Fn() + Send + Sync>;

struct Inner {
    children: Children,
    model: Mutex<Model>,
    signals: Mutex<Signals>,
    signalled: Condvar,
    waker: Mutex<Option<Waker>>,
    /// An update the UI has not picked up yet; keeps a burst of updates to
    /// one wake-up.
    dirty: AtomicBool,
}

/// The shared model. Cheap to clone; every clone is the same model.
#[derive(Clone)]
pub struct Shared {
    inner: Arc<Inner>,
}

/// A poisoned lock only means another thread panicked while holding it; the
/// data is plain values, so keep going with what is there.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    pub fn new(model: Model) -> Shared {
        Shared {
            inner: Arc::new(Inner {
                children: Children::default(),
                model: Mutex::new(model),
                signals: Mutex::new(Signals::default()),
                signalled: Condvar::new(),
                waker: Mutex::new(None),
                dirty: AtomicBool::new(false),
            }),
        }
    }

    // ---- feeder side ------------------------------------------------------

    /// Change the model and wake the UI. Keep `change` short: the UI thread
    /// takes the same lock to build its board. Never fetch inside it.
    pub fn update<R>(&self, change: impl FnOnce(&mut Model) -> R) -> R {
        let result = self.stage(change);
        self.notify();
        result
    }

    /// Report the scheduler's exact deadline if a manual round was skipped,
    /// including backoff or a reservation made by another process.
    pub fn refresh_skipped(&self, retry_at: EpochSecs) {
        self.update(|m| m.refresh_retry_at = Some(retry_at));
    }

    /// Stage a worker result under the lock. The worker persists the copy
    /// outside the lock, then publishes the next due time with update().
    pub(crate) fn stage<R>(&self, change: impl FnOnce(&mut Model) -> R) -> R {
        change(&mut lock(&self.inner.model))
    }

    /// Sleep until the user asks for a refresh, the app closes, or `timeout`
    /// (the time to the next scheduled poll) passes. A refresh request made
    /// while a round was running is delivered by the next call.
    pub fn wait(&self, timeout: Duration) -> Wake {
        let mut signals = lock(&self.inner.signals);
        let mut left = timeout;
        loop {
            if signals.shutdown {
                return Wake::Shutdown;
            }
            if std::mem::take(&mut signals.reload) {
                return Wake::Reload;
            }
            if std::mem::take(&mut signals.minute) {
                return Wake::Minute;
            }
            if signals.refresh {
                signals.refresh = false;
                return Wake::Refresh;
            }
            if left.is_zero() {
                return Wake::Timeout;
            }
            let started = std::time::Instant::now();
            let (guard, _) = self
                .inner
                .signalled
                .wait_timeout(signals, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            signals = guard;
            left = left.saturating_sub(started.elapsed());
        }
    }

    /// True once [`Shared::shutdown`] was called; for long fetch loops.
    pub fn is_shutting_down(&self) -> bool {
        lock(&self.inner.signals).shutdown
    }

    pub fn has_pending_reload(&self) -> bool {
        lock(&self.inner.signals).reload
    }

    pub(crate) fn children(&self) -> Children {
        self.inner.children.clone()
    }

    // ---- UI side ----------------------------------------------------------

    /// Read the model without changing it (and without waking anyone).
    pub fn read<R>(&self, read: impl FnOnce(&Model) -> R) -> R {
        read(&lock(&self.inner.model))
    }

    /// Ask the feeder for fresh numbers now.
    pub fn request_refresh(&self) {
        self.update(|m| {
            m.refresh_retry_at = m.cooldown(m.time.now(system_millis()));
        });
        lock(&self.inner.signals).refresh = true;
        self.inner.signalled.notify_all();
    }

    pub fn request_reload(&self) {
        lock(&self.inner.signals).reload = true;
        self.inner.signalled.notify_one();
    }

    pub(crate) fn minute_tick(&self) {
        lock(&self.inner.signals).minute = true;
        self.inner.signalled.notify_one();
    }

    /// Tell the feeder to stop. Its `wait` returns [`Wake::Shutdown`] from
    /// now on.
    pub fn shutdown(&self) {
        lock(&self.inner.signals).shutdown = true;
        self.inner.children.cancel();
        self.inner.signalled.notify_all();
    }

    /// Install the function that tells the UI thread "the model changed"
    /// (the window posts itself a message). Called from any thread.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *lock(&self.inner.waker) = Some(Box::new(waker));
    }

    pub fn clear_waker(&self) {
        *lock(&self.inner.waker) = None;
    }

    fn notify(&self) {
        if !self.inner.dirty.swap(true, Ordering::AcqRel) {
            if let Some(waker) = lock(&self.inner.waker).as_ref() {
                waker();
            }
        }
    }

    /// Build the board for the model's "now". `system_millis` and
    /// `system_clock` are the system's time and time zone, which the model
    /// may override (demo, self-test). Clears the pending-update mark, so
    /// the next [`Shared::update`] wakes the UI again.
    pub fn snapshot(&self, system_millis: i64, system_clock: LocalClock) -> Snapshot {
        self.inner.dirty.store(false, Ordering::Release);
        let model = lock(&self.inner.model);
        let now = model.time.now(system_millis);
        let clock = model.clock.unwrap_or(system_clock);
        let config = model.displayed_config();
        // Never show the old profile's sample while an alias is being rebound.
        let filtered = model.pending_config.as_ref().map(|_| {
            model
                .states
                .iter()
                .filter(|s| {
                    model
                        .config
                        .account(&s.id)
                        .zip(config.account(&s.id))
                        .is_some_and(|(a, b)| {
                            a.provider == b.provider
                                && a.config_dir == b.config_dir
                                && a.exe == b.exe
                        })
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        Snapshot {
            config_problem: model.config_problem,
            board: build_board(
                config,
                filtered.as_deref().unwrap_or(&model.states),
                &model.history,
                now,
                &clock,
            ),
            clock,
            next_poll: model.next_refresh,
            refreshing: model.refreshing,
            retry_minutes: model
                .refresh_retry_at
                .filter(|&t| t > now && !model.refreshing)
                .map(|t| 1 + (t.saturating_sub(now) - 1) / 60),
            now,
        }
    }

    /// The model's "now" in milliseconds (for aligning the minute tick).
    pub fn now_millis(&self, system_millis: i64) -> i64 {
        lock(&self.inner.model).time.now_millis(system_millis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};
    use std::sync::atomic::AtomicUsize;

    fn demo_model() -> Model {
        let (config, states) = demo::inputs(Variant::Mockup);
        Model {
            time: TimeBase::Frozen(demo::NOW),
            clock: Some(demo::CLOCK),
            next_refresh: Some(demo::NOW + 360),
            ..Model::new(config, states, History::new())
        }
    }

    #[test]
    fn cooldown_uses_the_earliest_eligible_account_and_rounds_up() {
        let mut m = demo_model();
        m.config
            .accounts
            .retain(|a| matches!(a.id.as_str(), "claude-a" | "gemini" | "gemini-ent"));
        m.state_mut("claude-a").last_attempt = Some(demo::NOW - 15);
        m.state_mut("gemini").last_attempt = Some(demo::NOW - 61);
        let shared = Shared::new(m);
        shared.request_refresh();
        assert_eq!(shared.snapshot(0, LocalClock::UTC).retry_minutes, Some(1));
        shared.update(|m| m.config.accounts[0].manual = true);
        shared.request_refresh();
        assert_eq!(shared.snapshot(0, LocalClock::UTC).retry_minutes, Some(4));
        shared.refresh_skipped(demo::NOW + 61);
        assert_eq!(shared.snapshot(0, LocalClock::UTC).retry_minutes, Some(2));
        shared.update(|m| m.time = TimeBase::Frozen(demo::NOW + 61));
        assert_eq!(shared.snapshot(0, LocalClock::UTC).retry_minutes, None);
    }

    #[test]
    fn time_bases() {
        assert_eq!(TimeBase::System.now(1_234_567), 1_234);
        assert_eq!(TimeBase::Shifted(100).now(1_234_567), 1_334);
        assert_eq!(TimeBase::Shifted(-2).now_millis(1_234_567), 1_232_567);
        assert_eq!(TimeBase::Shifted(-2).now(1_000), -1, "rounds down");
        assert_eq!(TimeBase::Frozen(42).now(i64::MAX), 42);
        assert_eq!(TimeBase::Shifted(i64::MAX).now(i64::MAX), i64::MAX / 1000);
        assert!(system_millis() > 1_700_000_000_000);
    }

    #[test]
    fn snapshot_is_the_core_board() {
        let shared = Shared::new(demo_model());
        let snapshot = shared.snapshot(0, LocalClock::UTC);
        assert_eq!(snapshot.board, demo::board(Variant::Mockup));
        assert_eq!(snapshot.clock, demo::CLOCK);
        assert_eq!(snapshot.next_poll, Some(demo::NOW + 360));
        assert_eq!(snapshot.now, demo::NOW);
        assert!(!snapshot.refreshing);
    }

    #[test]
    fn an_update_wakes_the_ui_once_until_it_looks() {
        let shared = Shared::new(demo_model());
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        shared.set_waker(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        shared.update(|m| m.refreshing = true);
        shared.update(|m| m.last_refresh = Some(demo::NOW));
        assert_eq!(wakes.load(Ordering::SeqCst), 1, "a burst is one wake-up");
        assert!(shared.snapshot(0, LocalClock::UTC).refreshing);
        shared.update(|m| m.refreshing = false);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        shared.read(|m| assert_eq!(m.last_refresh, Some(demo::NOW)));
        assert_eq!(wakes.load(Ordering::SeqCst), 2, "reading wakes nobody");
        shared.clear_waker();
        shared.snapshot(0, LocalClock::UTC);
        shared.update(|m| m.refreshing = true);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn wait_reports_requests_in_order_of_importance() {
        let shared = Shared::new(Model::default());
        assert_eq!(shared.wait(Duration::ZERO), Wake::Timeout);
        assert_eq!(shared.wait(Duration::from_millis(5)), Wake::Timeout);
        shared.request_refresh();
        shared.request_refresh();
        shared.minute_tick();
        shared.minute_tick();
        shared.request_reload();
        shared.request_reload();
        assert_eq!(shared.wait(Duration::ZERO), Wake::Reload);
        assert_eq!(shared.wait(Duration::ZERO), Wake::Minute);
        assert_eq!(shared.wait(Duration::from_secs(60)), Wake::Refresh);
        assert_eq!(shared.wait(Duration::ZERO), Wake::Timeout, "one refresh");
        shared.request_refresh();
        shared.request_reload();
        shared.shutdown();
        assert!(shared.children().cancelled());
        assert!(shared.is_shutting_down());
        assert_eq!(shared.wait(Duration::from_secs(60)), Wake::Shutdown);
        assert_eq!(shared.wait(Duration::from_secs(60)), Wake::Shutdown);
    }

    #[test]
    fn a_waiting_feeder_is_woken_from_another_thread() {
        let shared = Shared::new(Model::default());
        let feeder = shared.clone();
        let thread = std::thread::spawn(move || {
            let first = feeder.wait(Duration::from_secs(30));
            feeder.update(|m| m.state_mut("codex").last_attempt = Some(7));
            (first, feeder.wait(Duration::from_secs(30)))
        });
        shared.request_refresh();
        // The feeder answers the refresh, then sees the shutdown.
        while shared.read(|m| m.states.is_empty()) {
            std::thread::yield_now();
        }
        shared.shutdown();
        let result = thread.join().expect("feeder thread");
        assert_eq!(result, (Wake::Refresh, Wake::Shutdown));
        assert_eq!(shared.read(|m| m.states[0].id.clone()), "codex");
        assert_eq!(
            shared.update(|m| m.state_mut("codex").last_attempt),
            Some(7)
        );
        assert_eq!(shared.read(|m| m.states.len()), 1, "found, not added again");
    }
}
