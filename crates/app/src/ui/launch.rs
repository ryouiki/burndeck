//! Starting the rail for real: one instance per session, the model built
//! from the files on disk (or from demo data), the message loop, and a
//! clean exit.

use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::Duration;

use burndeck_core::config::live_window_secs;
use burndeck_core::store::{self, History};
use burndeck_core::time::MINUTE;
use burndeck_core::{Config, ConfigError};

use super::state;
use super::{App, Options, RAIL_CLASS, SHOW_MESSAGE};
use crate::demo::{self, Variant};
use crate::model::{system_millis, Model, Shared, TimeBase, Wake};
use crate::win;

/// Held by the running rail; a second launch finds it taken.
const MUTEX_NAME: &str = "Local\\burndeck.rail.instance";
const HISTORY_FILE: &str = "history.jsonl";
/// The demo "fetches" this often.
const DEMO_POLL_SECS: i64 = 10 * MINUTE;
/// How long a demo fetch pretends to take.
const DEMO_FETCH: Duration = Duration::from_millis(400);

/// Where the app's files are on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `%APPDATA%\burndeck\config.toml`: the file the user edits.
    pub config: PathBuf,
    /// `%LOCALAPPDATA%\burndeck`: snapshots, history, window state.
    pub data_dir: PathBuf,
}

impl Paths {
    /// From the environment; `None` when it has neither folder.
    pub fn from_env() -> Option<Paths> {
        Paths::from_lookup(&|name| std::env::var_os(name).map(PathBuf::from))
    }

    pub fn from_lookup(env: &dyn Fn(&str) -> Option<PathBuf>) -> Option<Paths> {
        let folder = |name: &str| env(name).filter(|path| !path.as_os_str().is_empty());
        let roaming = folder("APPDATA")?;
        let local = folder("LOCALAPPDATA").unwrap_or_else(|| roaming.clone());
        Some(Paths {
            config: roaming.join("burndeck").join("config.toml"),
            data_dir: local.join("burndeck"),
        })
    }

    /// The window-state file; demo runs keep their own.
    pub fn state_file(&self, demo: bool) -> PathBuf {
        self.data_dir.join(if demo {
            "ui-demo.json"
        } else {
            state::FILE_NAME
        })
    }

    pub fn history_file(&self) -> PathBuf {
        self.data_dir.join(HISTORY_FILE)
    }
}

/// The model as the files on disk describe it: the config (an empty one
/// when there is none yet), each account's last snapshot, the history.
/// Returns the warnings of a lenient config read alongside.
pub fn load_model(paths: &Paths) -> (Model, Vec<String>) {
    let (config, mut warnings) = match Config::load_lenient(&paths.config) {
        Ok(loaded) => loaded,
        Err(ConfigError::NotFound) => (Config::default(), Vec::new()),
        Err(e) => (Config::default(), vec![e.to_string()]),
    };
    let states = config
        .enabled_accounts()
        .map(|account| {
            let file = paths.data_dir.join(store::state_file_name(&account.id));
            store::load_state_or_new(&file, &account.id)
        })
        .collect();
    let mut history = History::load(&paths.history_file()).unwrap_or_else(|e| {
        warnings.push(e.to_string());
        History::new()
    });
    history.prune(system_millis().div_euclid(1000));
    (Model::new(config, states, history), warnings)
}

/// A model filled with a demo variant. With [`TimeBase::Shifted`] the demo
/// starts at its own "now" (목 14:20) and runs on in real time.
pub fn demo_model(variant: Variant, frozen: bool) -> Model {
    let (config, states) = demo::inputs(variant);
    let time = if frozen {
        TimeBase::Frozen(demo::NOW)
    } else {
        TimeBase::Shifted(demo::NOW - system_millis().div_euclid(1000))
    };
    Model {
        time,
        clock: Some(demo::CLOCK),
        last_refresh: Some(demo::NOW - 2 * MINUTE),
        next_refresh: Some(demo::NOW + 6 * MINUTE),
        ..Model::new(config, states, History::new())
    }
}

/// One pretend refresh: every account whose value is still fresh gets the
/// same value with a new time stamp, as a successful poll would give it.
fn demo_round(model: &mut Model, system_millis: i64) {
    let now = model.time.now(system_millis);
    let Model { config, states, .. } = model;
    for state in states.iter_mut() {
        let Some(account) = config.account(&state.id) else {
            continue;
        };
        let fresh_for = live_window_secs(config.poll_minutes_for(account));
        let Some(reading) = state.last_reading.as_ref() else {
            continue;
        };
        if state.last_error.is_none() && now.saturating_sub(reading.as_of) < fresh_for {
            let mut reading = reading.clone();
            reading.as_of = now;
            state.apply(Ok(reading), now);
        }
    }
    model.last_refresh = Some(now);
    model.next_refresh = Some(now + DEMO_POLL_SECS);
    model.refreshing = false;
}

/// The demo's stand-in for the collector worker: it sleeps until a refresh
/// is asked for or due, "fetches", and writes the result into the model.
/// A real feeder has the same shape (see [`crate::model`]).
pub fn spawn_demo_feeder(shared: Shared) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("burndeck-demo-feeder".to_string())
        .spawn(move || loop {
            let (now, due) = shared.read(|m| (m.time.now(system_millis()), m.next_refresh));
            let wait = due.map_or(DEMO_POLL_SECS, |due| due.saturating_sub(now));
            let wait = Duration::from_secs(wait.clamp(1, 3600) as u64);
            match shared.wait(wait) {
                Wake::Shutdown => break,
                Wake::Refresh | Wake::Timeout => {
                    shared.update(|m| m.refreshing = true);
                    std::thread::sleep(DEMO_FETCH);
                    shared.update(|m| demo_round(m, system_millis()));
                }
            }
        })
}

/// Run the rail until the user quits. `demo` feeds it demo data instead of
/// the files on disk. A second launch asks the running one to show itself
/// and returns at once.
pub fn run(demo: Option<Variant>) -> Result<(), String> {
    win::enable_per_monitor_dpi();
    let Some(_instance) = win::SingleInstance::acquire(MUTEX_NAME) else {
        if let Some(first) = win::find_window(RAIL_CLASS) {
            win::post(first.0 as isize, win::register_message(SHOW_MESSAGE), 0, 0);
        }
        return Ok(());
    };
    let paths = Paths::from_env().ok_or("APPDATA 폴더를 찾을 수 없습니다.")?;

    let (model, feeder) = match demo {
        Some(variant) => {
            let shared = Shared::new(demo_model(variant, false));
            let feeder = spawn_demo_feeder(shared.clone())
                .map_err(|e| format!("작업 스레드를 시작할 수 없습니다: {e}"))?;
            (shared, Some(feeder))
        }
        None => {
            let (model, warnings) = load_model(&paths);
            for warning in &warnings {
                win::debug_log(warning);
            }
            // The collector worker attaches here: give it a clone of the
            // shared model and keep its JoinHandle like the demo feeder's.
            (Shared::new(model), None)
        }
    };

    let options = Options {
        class: RAIL_CLASS.to_string(),
        config_path: paths.config.clone(),
        state_path: Some(paths.state_file(demo.is_some())),
        tray: true,
        appbar: true,
        take_focus: true,
        capture: false,
        theme: None,
    };
    let result = App::create(options, model.clone()).map(|host| host.run());
    // Windows are gone (the host was dropped above); stop the feeder too.
    model.clear_waker();
    model.shutdown();
    if let Some(feeder) = feeder {
        let _ = feeder.join();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::Trust;
    use std::path::Path;

    #[test]
    fn paths_come_from_the_environment() {
        let env = |name: &str| match name {
            "APPDATA" => Some(PathBuf::from(r"X:\Roaming")),
            "LOCALAPPDATA" => Some(PathBuf::from(r"X:\Local")),
            _ => None,
        };
        let paths = Paths::from_lookup(&env).expect("paths");
        assert_eq!(paths.config, Path::new(r"X:\Roaming\burndeck\config.toml"));
        assert_eq!(paths.data_dir, Path::new(r"X:\Local\burndeck"));
        assert_eq!(
            paths.state_file(false),
            Path::new(r"X:\Local\burndeck\ui.json")
        );
        assert_eq!(
            paths.state_file(true),
            Path::new(r"X:\Local\burndeck\ui-demo.json")
        );
        assert_eq!(
            paths.history_file(),
            Path::new(r"X:\Local\burndeck\history.jsonl")
        );
        assert_eq!(Paths::from_lookup(&|_| None), None);
        assert_eq!(Paths::from_lookup(&|_| Some(PathBuf::new())), None);
    }

    #[test]
    fn a_machine_without_files_gives_an_empty_model() {
        let dir = std::env::temp_dir().join(format!("burndeck-launch-{}", std::process::id()));
        let paths = Paths {
            config: dir.join("roaming").join("config.toml"),
            data_dir: dir.join("local"),
        };
        let (model, warnings) = load_model(&paths);
        assert!(model.config.accounts.is_empty() && model.states.is_empty());
        assert!(warnings.is_empty(), "{warnings:?}");

        // A config with accounts gets one (empty) state per enabled account.
        std::fs::create_dir_all(dir.join("roaming")).expect("dir");
        std::fs::write(
            &paths.config,
            "[[accounts]]\nid = \"codex\"\nprovider = \"codex\"\nlabel = \"Codex\"\ninitial = \"Cx\"\n\
             [[accounts]]\nid = \"off\"\nprovider = \"grok\"\nlabel = \"Grok\"\ninitial = \"G\"\nenabled = false\n",
        )
        .expect("write");
        let (model, warnings) = load_model(&paths);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(model.states.len(), 1);
        assert_eq!(model.states[0].id, "codex");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_demo_round_restamps_fresh_values_only() {
        let mut model = demo_model(Variant::Mockup, true);
        let board = |model: &Model| {
            Shared::new(model.clone())
                .snapshot(0, burndeck_core::LocalClock::UTC)
                .board
        };
        let before = board(&model);
        // Twenty minutes later, then a round.
        model.time = TimeBase::Frozen(demo::NOW + 20 * MINUTE);
        demo_round(&mut model, 0);
        let after = board(&model);
        assert_eq!(model.last_refresh, Some(demo::NOW + 20 * MINUTE));
        assert_eq!(model.next_refresh, Some(demo::NOW + 30 * MINUTE));
        assert!(!model.refreshing);
        assert_eq!(after.last_updated, Some(demo::NOW + 20 * MINUTE));
        for (old, new) in before.accounts.iter().zip(&after.accounts) {
            assert_eq!(old.trust, new.trust, "{}", old.id);
            match new.trust {
                Trust::Live => assert_eq!(new.as_of, Some(demo::NOW + 20 * MINUTE), "{}", new.id),
                // The stale account keeps its old value and age.
                Trust::Stale => assert_eq!(new.as_of, old.as_of, "{}", new.id),
                _ => {}
            }
        }
    }
}
