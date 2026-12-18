//! Disk state, collection and scheduling. Only the worker writes the live
//! model. The UI's minute tick is also the config change notification.
use std::fs;
use std::io::{self, Write};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use burndeck_collect::{collector, detect, fetch_report, util::now_epoch, Ctx};

pub(crate) mod autostart;
mod cooldown;
use burndeck_core::config::jittered_poll_secs;
use burndeck_core::time::{DAY, HOUR, MINUTE};
use burndeck_core::{
    store, AccountConfig, AccountState, Config, ConfigError, EpochSecs, FetchError,
    FetchErrorClass, History, Provider, Reading, SourceKind, SourcePref,
};
use cooldown::Reservation;

use crate::model::{system_millis, Model, Shared, Wake};
use crate::paths::Paths;

/// Earliest time any polled account accepts a manual refresh again.
fn manual_retry_at(schedules: &[Schedule], config: &Config, now: EpochSecs) -> Option<EpochSecs> {
    schedules
        .iter()
        .filter_map(|s| config.account(&s.id).and_then(|a| s.manual_ready_at(a)))
        .min()
        .map(|t| t.max(now))
}

#[cfg(test)]
mod tests;

const EXTRA_HELP: &str = r#"# source = "official"은 공식 경로만, "unofficial"은 비공식 경로만 씁니다.
# "official-then-unofficial"은 공식 조회가 실패하거나 수치가 없을 때만 비공식 경로를 씁니다.
# Claude 3계정 예시 (각 [[accounts]]에 따로 지정)
# A는 기본 로그인이면 config_dir 생략, B는 config_dir = "~/.claude-b",
# C는 config_dir = "~/.claude-c". statusline만 읽으려면 active_refresh = false.
# 계정을 직접 추가할 때 accounts = [] 줄이 있다면 지우세요.

"#;

/// Use create_new so a second process cannot overwrite a user's edits.
pub(crate) fn config_or_detect(paths: &Paths, ctx: &Ctx) -> Result<Config, ConfigError> {
    match Config::load(&paths.config) {
        Err(ConfigError::NotFound) => {}
        result => return result,
    }
    let config = Config::default_for_detected(&detect::detect(ctx));
    config.validate()?;
    let text = format!("{EXTRA_HELP}{}", config.to_toml_with_help()?);
    if let Some(dir) = paths.config.parent() {
        fs::create_dir_all(dir).map_err(ConfigError::Io)?;
    }
    match fs::File::create_new(&paths.config) {
        Ok(mut file) => file.write_all(text.as_bytes()).map_err(ConfigError::Io)?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Config::load(&paths.config),
        Err(e) => return Err(ConfigError::Io(e)),
    }
    Ok(config)
}

/// Never forward raw TOML errors: they may quote the offending line.
pub(crate) fn problem(error: &ConfigError) -> &'static str {
    match error {
        ConfigError::Conflict => "외부에서 config.toml이 수정되었습니다.",
        ConfigError::NotFound => "config.toml 파일이 없습니다.",
        ConfigError::Io(_) => "config.toml 파일을 읽거나 쓸 수 없습니다.",
        ConfigError::Parse(_) => "config.toml 형식 오류입니다. TOML 문법과 값의 종류를 확인하세요.",
        ConfigError::Invalid(_) => {
            "config.toml 설정 오류입니다. 계정 ID, 이니셜, 경로와 조회 간격을 확인하세요."
        }
    }
}

fn state(paths: &Paths, id: &str, fingerprint: u64) -> AccountState {
    let path = paths.account_state_file(id);
    let saved = store::load_state_or_new(&path, id);
    if saved.fingerprint == Some(fingerprint) {
        return saved;
    }
    let mut fresh = AccountState::new(id);
    fresh.fingerprint = Some(fingerprint);
    if path.exists() && store::save_state(&path, &fresh).is_err() {
        paths.log("state invalidation failed");
    }
    fresh
}

fn bind_history(paths: &Paths, history: &mut History, states: &[AccountState]) {
    let mut removed = 0;
    for state in states {
        if let Some(key) = state.fingerprint {
            removed += history.bind(&state.id, key);
        }
    }
    if removed > 0 && history.save(&paths.history_file()).is_err() {
        paths.log("history invalidation failed");
    }
}

fn startup_config(paths: &Paths, ctx: &Ctx) -> Result<(Config, Vec<String>), ConfigError> {
    match Config::load_lenient(&paths.config) {
        Err(ConfigError::NotFound) => config_or_detect(paths, ctx).map(|c| (c, vec![])),
        result => result,
    }
}

/// Report only validated section positions. TOML and repair messages can
/// otherwise include literal keys, values, user names or paths.
pub(crate) fn diagnostic(paths: &Paths, error: &ConfigError) -> String {
    let mut message = problem(error).to_owned();
    if let Ok((_, warnings)) = Config::load_lenient(&paths.config) {
        let mut places = Vec::new();
        for warning in warnings {
            if let Some(n) = warning
                .strip_prefix("accounts[")
                .and_then(|s| s.split(']').next())
                .and_then(|s| s.parse::<usize>().ok())
            {
                if !places.contains(&n) {
                    places.push(n);
                    message.push_str(&format!(" accounts[{n}]"));
                }
            }
        }
    }
    message
}

fn prune(paths: &Paths, history: &mut History, now: EpochSecs) {
    if history.prune(now) > 0 && history.save(&paths.history_file()).is_err() {
        paths.log("history pruning failed");
    }
}

fn load_model(paths: &Paths, ctx: &Ctx) -> Model {
    let (config, error) = match startup_config(paths, ctx) {
        Ok((config, warnings)) if warnings.is_empty() => (config, None),
        Ok((config, _)) => {
            let warning = "config.toml 일부 항목을 복구하거나 건너뛰었습니다. doctor로 확인하세요.";
            paths.log(warning);
            (config, Some(warning))
        }
        Err(e) => {
            paths.log(problem(&e));
            (Config::default(), Some(problem(&e)))
        }
    };
    let states: Vec<_> = config
        .enabled_accounts()
        .map(|a| state(paths, &a.id, ctx.fingerprint(a)))
        .collect();
    let mut history = History::load(&paths.history_file()).unwrap_or_else(|_| {
        paths.log("history read failed");
        History::new()
    });
    bind_history(paths, &mut history, &states);
    prune(paths, &mut history, ctx.now);
    Model {
        config_problem: error,
        ..Model::new(config, states, history)
    }
}

/// A diagnostic shares reservations with the rail, never its readings.
pub(crate) fn fetch(
    config: &Config,
    account: &AccountConfig,
    ctx: &Ctx,
    force: bool,
) -> Result<Reading, FetchError> {
    if !account.is_polled() {
        return Err(FetchError::unsupported("account is manual or disabled"));
    }
    let minutes = config.poll_minutes_for(account);
    let mut slot = Schedule::new(account, &AccountState::new(&account.id), minutes, ctx.now);
    let (reservation, selected) =
        Reservation::begin(ctx, account, &mut slot, minutes, force, true)?;
    let report = fetch_report(&collector(account.provider), &selected, ctx);
    let now = now_epoch();
    slot.finish(&selected, minutes, now, report.rate_limited, 0.5);
    reservation.finish(&slot)?;
    report.result
}

fn minimum_gap(provider: Provider) -> i64 {
    if provider == Provider::Gemini {
        5 * MINUTE
    } else {
        MINUTE
    }
}

#[derive(Clone)]
struct Schedule {
    id: String,
    fingerprint: Option<u64>,
    due: EpochSecs,
    earliest: EpochSecs,
    unofficial_after: EpochSecs,
    backoff: i64,
}

impl Schedule {
    fn new(account: &AccountConfig, state: &AccountState, minutes: u32, now: EpochSecs) -> Self {
        let mut schedule = Self {
            id: account.id.clone(),
            fingerprint: state.fingerprint,
            due: now,
            earliest: now,
            unofficial_after: now,
            backoff: 0,
        };
        // After a restart the previous source may have failed, so conservatively
        // assume an unofficial request was made if one could have been.
        if let Some(last) = state.last_attempt.filter(|&t| t <= now) {
            let limited = state
                .last_error
                .as_ref()
                .is_some_and(|e| e.class == FetchErrorClass::RateLimited);
            schedule.finish(account, minutes, last, limited, 0.5);
            if !limited {
                schedule.due = schedule.earliest.max(now);
                if account.source.allows(SourceKind::Unofficial) {
                    schedule.due = schedule.due.max(schedule.unofficial_after);
                }
            }
        }
        schedule
    }

    /// The earliest moment [`Schedule::select`] would accept a manual
    /// request for this account, or `None` when it never polls.
    fn manual_ready_at(&self, account: &AccountConfig) -> Option<EpochSecs> {
        if !account.is_polled() {
            return None;
        }
        let mut at = self.earliest;
        if self.backoff > 0 {
            at = at.max(self.due);
        }
        if account.source == SourcePref::Unofficial {
            at = at.max(self.unofficial_after);
        }
        Some(at)
    }

    fn select(
        &self,
        account: &AccountConfig,
        now: EpochSecs,
        manual: bool,
    ) -> Option<AccountConfig> {
        if !account.is_polled()
            || now < self.earliest
            || ((!manual || self.backoff > 0) && now < self.due)
        {
            return None;
        }
        let mut selected = account.clone();
        if now < self.unofficial_after {
            match account.source {
                SourcePref::Unofficial => return None,
                SourcePref::OfficialThenUnofficial => selected.source = SourcePref::Official,
                SourcePref::Official => {}
            }
        }
        Some(selected)
    }

    fn finish(
        &mut self,
        account: &AccountConfig,
        minutes: u32,
        now: EpochSecs,
        limited: bool,
        unit: f64,
    ) {
        let nominal = i64::from(minutes) * MINUTE;
        let mut delay = jittered_poll_secs(minutes, unit);
        self.earliest = now + minimum_gap(account.provider);
        if account.source.allows(SourceKind::Unofficial) {
            // Reserve the full interval whenever that fallback was permitted.
            self.unofficial_after = now + nominal;
            delay = delay.max(nominal);
        }
        if limited {
            let previous = if self.backoff == 0 {
                nominal
            } else {
                self.backoff
            };
            self.backoff = previous
                .saturating_mul(2)
                .clamp(nominal, (2 * HOUR).max(nominal));
            delay = self.backoff;
        } else {
            self.backoff = 0;
        }
        self.due = (now + delay).max(self.earliest);
        if account.source == SourcePref::Unofficial {
            self.due = self.due.max(self.unofficial_after);
        }
    }
}

fn next(schedules: &[Schedule]) -> Option<EpochSecs> {
    schedules.iter().map(|s| s.due).min()
}

fn schedules(model: &Model, ctx: &Ctx, now: EpochSecs) -> Vec<Schedule> {
    model
        .config
        .enabled_accounts()
        .filter(|a| a.is_polled())
        .map(|a| {
            let state = model
                .states
                .iter()
                .find(|s| s.id == a.id)
                .expect("loaded enabled account");
            let minutes = model.config.poll_minutes_for(a);
            let mut slot = Schedule::new(a, state, minutes, now);
            Reservation::restore(ctx, a, &mut slot, minutes, now);
            slot
        })
        .collect()
}

fn modified(paths: &Paths) -> Option<SystemTime> {
    fs::metadata(&paths.config).ok()?.modified().ok()
}

pub(crate) struct Worker {
    pub shared: Shared,
    paths: Paths,
    ctx: Ctx,
    stamp: Option<SystemTime>,
    schedules: Vec<Schedule>,
    seed: u64,
    prune_at: EpochSecs,
}

impl Worker {
    pub fn prepare(paths: Paths, mut ctx: Ctx) -> Self {
        let stamp = modified(&paths);
        let mut model = load_model(&paths, &ctx);
        if model.config_problem.is_none() {
            autostart::apply(&paths, model.config.rail.autostart);
        }
        let schedules = schedules(&model, &ctx, ctx.now);
        model.next_refresh = next(&schedules);
        let shared = Shared::new(model);
        ctx.children = shared.children();
        Self {
            shared,
            paths,
            stamp,
            schedules,
            seed: system_millis() as u64 | 1,
            prune_at: ctx.now + DAY,
            ctx,
        }
    }

    pub fn spawn(mut self) -> io::Result<JoinHandle<()>> {
        std::thread::Builder::new()
            .name("burndeck-worker".into())
            .spawn(move || {
                self.paths.log("worker started");
                loop {
                    let wait = next(&self.schedules).map_or(DAY, |t| t.saturating_sub(now_epoch()));
                    match self.shared.wait(Duration::from_secs(wait.max(0) as u64)) {
                        Wake::Shutdown => {
                            self.cleanup_pending();
                            break;
                        }
                        Wake::Reload => self.reload_now(now_epoch()),
                        Wake::Minute => self.tick(now_epoch()),
                        Wake::Refresh => self.round(true),
                        Wake::Timeout => self.round(false),
                    }
                }
                self.paths.log("worker stopped");
            })
    }

    fn tick(&mut self, now: EpochSecs) {
        if now >= self.prune_at {
            let mut history = self.shared.read(|m| m.history.clone());
            prune(&self.paths, &mut history, now);
            self.shared.update(|m| {
                m.history = history;
                m.hide_previous_logins();
            });
            self.prune_at = now + DAY;
        }
        let stamp = modified(&self.paths);
        if stamp == self.stamp && stamp.is_some() {
            return;
        }
        self.reload(now, stamp);
    }

    fn reload_now(&mut self, now: EpochSecs) {
        self.reload(now, modified(&self.paths));
    }

    // Drain only on the worker, after earlier fetches and their writes have
    // finished. Use the latest saved config to protect quickly reused IDs.
    fn cleanup_pending(&mut self) {
        let (mut invalidated, removed) = self.shared.stage(|m| {
            (
                std::mem::take(&mut m.logins),
                std::mem::take(&mut m.removed_accounts),
            )
        });
        let login_count = invalidated.len();
        if !removed.is_empty() {
            match Config::load(&self.paths.config) {
                Ok(config) => invalidated.extend(
                    removed
                        .into_iter()
                        .filter(|(id, _)| config.account(id).is_none()),
                ),
                Err(_) => {
                    self.stamp = None;
                    self.shared.stage(|m| m.removed_accounts.extend(removed));
                }
            }
        }
        if invalidated.is_empty() {
            return;
        }
        let keep = |id: &str| !invalidated.iter().any(|(old, _)| old == id);
        self.shared.update(|m| {
            m.states.retain(|s| keep(&s.id));
            m.history.retain_accounts(keep);
        });
        // Read disk independently: the UI may already have hidden the old
        // series and a final in-flight append may now be present on disk.
        let history_result = History::load(&self.paths.history_file()).and_then(|mut history| {
            if history.retain_accounts(keep) > 0 {
                history.save(&self.paths.history_file())?;
            }
            Ok(())
        });
        for (i, (id, provider)) in invalidated.into_iter().enumerate() {
            if self.paths.remove_account_state(&id, provider).is_err() || history_result.is_err() {
                // A reader can temporarily deny deletion on Windows. Retry
                // next minute and never publish or poll a stale profile.
                self.paths.log("account cache cleanup deferred");
                self.stamp = None;
                self.shared.stage(|m| {
                    if i < login_count {
                        m.logins.push((id, provider));
                    } else {
                        m.removed_accounts.push((id, provider));
                    }
                });
            }
        }
    }

    fn reload(&mut self, now: EpochSecs, stamp: Option<SystemTime>) {
        self.stamp = stamp;
        self.cleanup_pending();
        // Also suspend affected accounts if the config itself cannot be read.
        self.shared.read(|m| {
            self.schedules
                .retain(|slot| !m.logins.iter().any(|(id, _)| id == &slot.id))
        });
        let pending = self.shared.read(|m| m.pending_config.clone());
        let config = match Config::load(&self.paths.config) {
            Ok(c) => c,
            Err(e) => {
                if matches!(e, ConfigError::Io(_)) {
                    // An editor can momentarily hold the file exclusively.
                    self.stamp = None;
                }
                let message = problem(&e);
                if self.shared.read(|m| m.config_problem) != Some(message) {
                    self.paths.log(message);
                    self.shared.update(|m| m.config_problem = Some(message));
                }
                return;
            }
        };
        autostart::apply(&self.paths, config.rail.autostart);
        // Resolve paths and read files without holding the UI model lock.
        let mut history = self.shared.read(|m| m.history.clone());
        let states: Vec<_> = config
            .enabled_accounts()
            .map(|a| {
                let key = self.ctx.fingerprint(a);
                self.shared
                    .read(|m| {
                        m.states
                            .iter()
                            .find(|s| s.id == a.id && s.fingerprint == Some(key))
                            .cloned()
                    })
                    .unwrap_or_else(|| state(&self.paths, &a.id, key))
            })
            .collect();
        bind_history(&self.paths, &mut history, &states);
        let model = Model::new(config, states, history);
        let mut updated = schedules(&model, &self.ctx, now);
        self.shared
            .read(|m| updated.retain(|slot| !m.logins.iter().any(|(id, _)| id == &slot.id)));
        for slot in &mut updated {
            if let Some(previous) = self
                .schedules
                .iter()
                .find(|s| s.id == slot.id && s.fingerprint == slot.fingerprint)
            {
                if self.shared.read(|m| {
                    m.config.account(&slot.id) == model.config.account(&slot.id)
                        && m.config.general == model.config.general
                }) {
                    *slot = previous.clone();
                } else {
                    slot.earliest = slot.earliest.max(previous.earliest);
                    slot.unofficial_after = slot.unofficial_after.max(previous.unofficial_after);
                    slot.due = slot.due.max(slot.earliest);
                    if previous.backoff > 0 {
                        slot.due = slot.due.max(previous.due);
                        slot.backoff = previous.backoff;
                    }
                    if model
                        .config
                        .account(&slot.id)
                        .is_some_and(|a| a.source == SourcePref::Unofficial)
                    {
                        slot.due = slot.due.max(slot.unofficial_after);
                    }
                }
            }
        }
        self.schedules = updated;
        self.shared.update(|m| {
            if m.pending_config == pending {
                m.pending_config = None;
            }
            m.config = model.config;
            m.states = model.states;
            m.history = model.history;
            m.config_problem = None;
            m.next_refresh = next(&self.schedules);
            m.hide_previous_logins();
        });
        self.paths.log("config reloaded");
    }

    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed as f64 / u64::MAX as f64
    }

    fn round(&mut self, manual: bool) {
        let config = self.shared.read(|m| m.config.clone());
        let mut started = false;
        for i in 0..self.schedules.len() {
            if self.shared.is_shutting_down() || self.shared.has_pending_reload() {
                break;
            }
            let schedule = &self.schedules[i];
            let Some(original) = config.account(&schedule.id) else {
                continue;
            };
            let Some(account) = schedule.select(original, now_epoch(), manual) else {
                continue;
            };
            if !started {
                self.shared.update(|m| m.refreshing = true);
                started = true;
            }
            self.ctx.now = now_epoch();
            let minutes = config.poll_minutes_for(&account);
            let Ok((reservation, account)) = Reservation::begin(
                &self.ctx,
                &account,
                &mut self.schedules[i],
                minutes,
                false,
                false,
            ) else {
                let slot = &mut self.schedules[i];
                slot.due = slot.due.max(self.ctx.now + MINUTE);
                // Desktop upgrades can replace the versioned Codex binary
                // while the rail is running, without touching config.toml.
                // Rebind the schedule instead of deferring every future poll.
                if account.provider == Provider::Codex
                    && slot.fingerprint != Some(self.ctx.fingerprint(&account))
                {
                    self.shared.request_reload();
                }
                self.paths.log("fetch deferred");
                continue;
            };
            let report = fetch_report(&collector(account.provider), &account, &self.ctx);
            let now = now_epoch();
            if self.shared.is_shutting_down() && !report.rate_limited {
                break;
            }
            let unit = self.random();
            self.schedules[i].finish(&account, minutes, now, report.rate_limited, unit);
            if reservation.finish(&self.schedules[i]).is_err() {
                self.paths.log("backoff save failed");
            }
            if self.shared.is_shutting_down() {
                break;
            }
            let result = report.result;
            self.persist(&account, result, now);
        }
        if started {
            self.shared.update(|m| {
                m.last_refresh = Some(now_epoch());
                m.next_refresh = next(&self.schedules);
                m.refreshing = false;
                m.refresh_retry_at = None;
            });
        } else if manual {
            // Nothing was eligible: tell the UI the exact moment a manual
            // refresh can do something again (cooldown, backoff, reservation).
            if let Some(retry_at) = manual_retry_at(&self.schedules, &config, now_epoch()) {
                self.shared.refresh_skipped(retry_at);
            }
        }
    }

    fn persist(
        &self,
        account: &AccountConfig,
        result: Result<Reading, FetchError>,
        now: EpochSecs,
    ) {
        let id = &account.id;
        let Some((state, sample)) = self.shared.stage(|model| {
            if model.logins.iter().any(|(pending, _)| pending == id) {
                return None;
            }
            let state = model.state_mut(id);
            let changed = state.apply(result, now);
            let state = state.clone();
            let sample = state
                .last_reading
                .as_ref()
                .filter(|_| changed)
                .and_then(|r| {
                    model
                        .history
                        .record_recent(id, r, account.primary_scope.as_deref(), now)
                });
            Some((state, sample))
        }) else {
            return;
        };
        if let Some(sample) = sample {
            if store::append_bound_sample(
                &self.paths.history_file(),
                id,
                &sample,
                state.fingerprint,
            )
            .is_err()
            {
                self.paths.log("history append failed");
            }
        }
        if store::save_state(&self.paths.account_state_file(id), &state).is_err() {
            self.paths.log("state save failed");
        }
        self.paths.log(
            state
                .last_error
                .as_ref()
                .map_or("fetch ok", |e| e.class.as_str()),
        );
        self.shared
            .update(|m| m.next_refresh = next(&self.schedules));
    }
}
