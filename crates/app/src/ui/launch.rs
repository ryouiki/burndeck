//! Starting the rail for real: one instance per session, the model built
//! from the files on disk (or from demo data), the message loop, and a
//! clean exit.

use std::thread::JoinHandle;
use std::time::Duration;

use burndeck_collect::Ctx;
use burndeck_core::config::live_window_secs;
use burndeck_core::time::MINUTE;
use burndeck_core::History;

use super::{App, Options, RAIL_CLASS, SHOW_MESSAGE};
use crate::demo::{self, Variant};
use crate::model::{system_millis, Model, Shared, TimeBase, Wake};
use crate::paths::Paths;
use crate::win;
use crate::worker::Worker;

/// Held by the running rail; a second launch finds it taken.
const MUTEX_NAME: &str = "Local\\burndeck.rail.instance";
/// The demo "fetches" this often.
const DEMO_POLL_SECS: i64 = 10 * MINUTE;
/// How long a demo fetch pretends to take.
const DEMO_FETCH: Duration = Duration::from_millis(400);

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
                Wake::Reload | Wake::Minute => continue,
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

    let (model, worker) = match demo {
        Some(variant) => (Shared::new(demo_model(variant, false)), None),
        None => {
            let worker = Worker::prepare(paths.clone(), Ctx::from_system(&paths.data_dir));
            (worker.shared.clone(), Some(worker))
        }
    };

    let options = Options {
        is_demo: demo.is_some(),
        class: RAIL_CLASS.to_string(),
        config_path: paths.config.clone(),
        state_path: demo.is_none().then(|| paths.state_file(false)),
        log_path: worker.as_ref().map(|_| paths.log_file()),
        tray: true,
        appbar: true,
        take_focus: true,
        capture: false,
        theme: None,
    };
    // Install the waker and draw cached values before the first fetch.
    let host = App::create(options, model.clone())?;
    let feeder = match worker {
        Some(worker) => worker.spawn(),
        None => spawn_demo_feeder(model.clone()),
    }
    .map_err(|_| "작업 스레드를 시작할 수 없습니다.")?;
    host.run();
    model.clear_waker();
    model.shutdown();
    feeder
        .join()
        .map_err(|_| "작업 스레드가 중단되었습니다.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::Trust;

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
