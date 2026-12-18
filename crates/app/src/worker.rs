//! Disk state, collection and scheduling. Only the worker writes the live
//! model. The UI's minute tick is also the config change notification.
use std::fs;
use std::io::{self, Write};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use burndeck_collect::{detect, fetch_account, util::now_epoch, Ctx};
use burndeck_core::config::jittered_poll_secs;
use burndeck_core::time::{DAY, HOUR, MINUTE};
use burndeck_core::{
    store, AccountConfig, AccountState, Config, ConfigError, EpochSecs, FetchError,
    FetchErrorClass, History, Provider, Reading, SourceKind, SourcePref,
};

use crate::model::{system_millis, Model, Shared, Wake};
use crate::paths::Paths;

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
        ConfigError::NotFound => "config.toml 파일이 없습니다.",
        ConfigError::Io(_) => "config.toml 파일을 읽거나 쓸 수 없습니다.",
        ConfigError::Parse(_) => "config.toml 형식 오류입니다. TOML 문법과 값의 종류를 확인하세요.",
        ConfigError::Invalid(_) => {
            "config.toml 설정 오류입니다. 계정 ID, 이니셜, 경로와 조회 간격을 확인하세요."
        }
    }
}

fn state(paths: &Paths, id: &str) -> AccountState {
    store::load_state_or_new(&paths.account_state_file(id), id)
}

fn prune(paths: &Paths, history: &mut History, now: EpochSecs) {
    if history.prune(now) > 0 && history.save(&paths.history_file()).is_err() {
        paths.log("history pruning failed");
    }
}

fn load_model(paths: &Paths, ctx: &Ctx) -> Model {
    let (config, error) = match config_or_detect(paths, ctx) {
        Ok(config) => (config, None),
        Err(e) => {
            paths.log(problem(&e));
            (Config::default(), Some(problem(&e)))
        }
    };
    let states = config
        .enabled_accounts()
        .map(|a| state(paths, &a.id))
        .collect();
    let mut history = History::load(&paths.history_file()).unwrap_or_else(|_| {
        paths.log("history read failed");
        History::new()
    });
    prune(paths, &mut history, ctx.now);
    Model {
        config_problem: error,
        ..Model::new(config, states, history)
    }
}

/// The CLI and rail both pass the effective interval down to Claude's
/// freshness check, including a non-default global poll_minutes.
pub(crate) fn fetch(
    config: &Config,
    account: &AccountConfig,
    ctx: &Ctx,
) -> Result<Reading, FetchError> {
    let mut resolved = account.clone();
    resolved.poll_minutes = Some(config.poll_minutes_for(account));
    fetch_account(&resolved, ctx)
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
    due: EpochSecs,
    earliest: EpochSecs,
    unofficial_after: EpochSecs,
    backoff: i64,
}

impl Schedule {
    fn new(account: &AccountConfig, state: &AccountState, minutes: u32, now: EpochSecs) -> Self {
        let mut schedule = Self {
            id: account.id.clone(),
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

    fn select(
        &self,
        account: &AccountConfig,
        now: EpochSecs,
        manual: bool,
    ) -> Option<AccountConfig> {
        if !account.is_polled() || now < self.earliest || (!manual && now < self.due) {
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
            // fetch_account can hide a failed fallback behind the first error.
            // Reserve the full interval whenever that fallback was permitted.
            self.unofficial_after = now + nominal;
            delay = delay.max(nominal);
        }
        if limited {
            self.backoff = (2 * self.backoff.max(delay)).min(2 * HOUR);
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

fn schedules(model: &Model, now: EpochSecs) -> Vec<Schedule> {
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
            Schedule::new(a, state, model.config.poll_minutes_for(a), now)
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
        let schedules = schedules(&model, ctx.now);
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
                        Wake::Shutdown => break,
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
            self.shared.update(|m| m.history = history);
            self.prune_at = now + DAY;
        }
        let stamp = modified(&self.paths);
        if stamp == self.stamp && stamp.is_some() {
            return;
        }
        self.stamp = stamp;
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
        // Load newly added accounts outside the model lock. Keep existing
        // in-memory readings even when the previous disk write failed.
        let states = config
            .enabled_accounts()
            .map(|a| {
                self.shared
                    .read(|m| m.states.iter().find(|s| s.id == a.id).cloned())
                    .unwrap_or_else(|| state(&self.paths, &a.id))
            })
            .collect();
        self.shared.update(|m| {
            let old = std::mem::replace(&mut m.config, config);
            m.states = states;
            m.config_problem = None;
            let mut updated = schedules(m, now);
            for slot in &mut updated {
                if let Some(previous) = self.schedules.iter().find(|s| s.id == slot.id) {
                    if old.account(&slot.id) == m.config.account(&slot.id)
                        && old.general == m.config.general
                    {
                        *slot = previous.clone();
                    } else {
                        slot.earliest = slot.earliest.max(previous.earliest);
                        slot.unofficial_after =
                            slot.unofficial_after.max(previous.unofficial_after);
                        slot.due = slot.due.max(slot.earliest);
                        if m.config
                            .account(&slot.id)
                            .is_some_and(|a| a.source == SourcePref::Unofficial)
                        {
                            slot.due = slot.due.max(slot.unofficial_after);
                        }
                    }
                }
            }
            self.schedules = updated;
            m.next_refresh = next(&self.schedules);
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
            if self.shared.is_shutting_down() {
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
            let result = fetch(&config, &account, &self.ctx);
            if self.shared.is_shutting_down() {
                break;
            }
            let now = now_epoch();
            let limited = result
                .as_ref()
                .is_err_and(|e| e.class == FetchErrorClass::RateLimited);
            let unit = self.random();
            self.schedules[i].finish(
                &account,
                config.poll_minutes_for(&account),
                now,
                limited,
                unit,
            );
            self.persist(&account, result, now);
        }
        if started {
            self.shared.update(|m| {
                m.last_refresh = Some(now_epoch());
                m.next_refresh = next(&self.schedules);
                m.refreshing = false;
            });
        }
    }

    fn persist(
        &self,
        account: &AccountConfig,
        result: Result<Reading, FetchError>,
        now: EpochSecs,
    ) {
        let id = &account.id;
        let (state, sample) = self.shared.stage(|model| {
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
                        .record_reading(id, r, account.primary_scope.as_deref())
                });
            (state, sample)
        });
        if let Some(sample) = sample {
            if store::append_sample(&self.paths.history_file(), id, &sample).is_err() {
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
