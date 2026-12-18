use super::*;
use burndeck_collect::claude;
use burndeck_core::{LocalClock, Trust};

fn account(provider: Provider, source: SourcePref) -> AccountConfig {
    let mut a = AccountConfig::new("test", provider, "Test", "T");
    a.source = source;
    a.active_refresh = Some(false);
    a
}

fn schedule(a: &AccountConfig) -> Schedule {
    Schedule::new(a, &AccountState::new(&a.id), 10, 0)
}

#[test]
fn manual_refresh_obeys_per_account_gap_and_unofficial_cooldown() {
    for provider in Provider::ALL {
        let official = account(provider, SourcePref::Official);
        let mut slot = schedule(&official);
        let gap = if provider == Provider::Gemini {
            300
        } else {
            60
        };
        slot.finish(&official, 10, 0, false, 0.0);
        assert_eq!(slot.due, 480);
        assert!(slot.select(&official, gap - 1, true).is_none());
        assert!(slot.select(&official, gap, true).is_some());
        assert!(slot.select(&official, gap, false).is_none());
        assert!(slot.select(&official, 480, false).is_some());

        let unofficial = account(provider, SourcePref::Unofficial);
        slot.finish(&unofficial, 10, 0, false, 0.0);
        assert_eq!(slot.due, 600);
        assert!(slot.select(&unofficial, 599, true).is_none());
        assert!(slot.select(&unofficial, 600, false).is_some());

        let both = account(provider, SourcePref::OfficialThenUnofficial);
        slot.finish(&both, 10, 0, false, 1.0);
        assert_eq!(slot.due, 720);
        let forced = slot.select(&both, gap, true).unwrap();
        assert_eq!(forced.source, SourcePref::Official);
        slot.finish(&forced, 10, gap, false, 0.5);
        assert_eq!(slot.select(&both, 600, true).unwrap().source, both.source);
    }
}

#[test]
fn rate_limits_double_up_to_two_hours_and_success_resets_them() {
    let a = account(Provider::Codex, SourcePref::Official);
    let mut slot = schedule(&a);
    for interval in [1200, 2400, 4800, 7200, 7200] {
        let start = slot.due;
        slot.finish(&a, 10, start, true, 0.5);
        assert_eq!(slot.due - start, interval);
    }
    slot.finish(&a, 10, 0, false, 0.5);
    assert_eq!((slot.due, slot.backoff), (600, 0));
    let mut saved = AccountState::new("test");
    saved.apply(Err(FetchError::rate_limited("429")), 1000);
    assert_eq!(Schedule::new(&a, &saved, 10, 1100).due, 2200);
}

fn isolated(paths: &Paths) -> Ctx {
    Ctx::new(
        now_epoch(),
        &paths.data_dir,
        paths.data_dir.join("empty-home"),
        |_| None,
    )
}

#[test]
fn first_run_writes_help_and_preserves_existing_config() {
    let home = crate::test_dir("generate");
    let paths = Paths::in_folder(&home);
    let ctx = isolated(&paths);
    let model = load_model(&paths, &ctx);
    assert!(model.config_problem.is_none() && model.states.is_empty());
    assert_eq!(Config::load(&paths.config).unwrap(), Config::default());
    let first = fs::read_to_string(&paths.config).unwrap();
    for key in [
        "active_refresh",
        "official-then-unofficial",
        "primary_scope",
        ".claude-b",
        ".claude-c",
    ] {
        assert!(first.contains(key));
    }
    fs::write(&paths.config, "# keep this\n").unwrap();
    assert_eq!(config_or_detect(&paths, &ctx).unwrap(), Config::default());
    assert_eq!(fs::read_to_string(&paths.config).unwrap(), "# keep this\n");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn invalid_reload_keeps_the_last_board_then_recovers_without_echoing_input() {
    let home = crate::test_dir("config");
    let paths = Paths::in_folder(&home);
    let mut config = Config::default();
    let mut a = account(Provider::Claude, SourcePref::Official);
    a.manual = true;
    config.accounts.push(a);
    config.save(&paths.config).unwrap();
    let mut worker = Worker::prepare(paths.clone(), isolated(&paths));
    assert!(worker.schedules.is_empty());
    for broken in [
        "[bad syntax",
        "[[accounts]]\nid='invalid-value'\nprovider='codex'",
    ] {
        fs::write(&paths.config, broken).unwrap();
        worker.stamp = None;
        worker.tick(now_epoch());
        worker.shared.read(|m| {
            assert!(m.config_problem.is_some());
            assert_eq!(m.config, config);
        });
    }
    let log = fs::read_to_string(paths.log_file()).unwrap();
    assert!(!log.contains("bad syntax") && !log.contains("invalid-value"));
    config.accounts[0].manual = false;
    config.save(&paths.config).unwrap();
    worker.stamp = None;
    worker.tick(now_epoch());
    assert_eq!(worker.schedules.len(), 1);
    assert!(worker.shared.read(|m| m.config_problem.is_none()));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn passive_snapshot_round_saves_once_and_restart_restores_the_board() {
    let home = crate::test_dir("round");
    let paths = Paths::in_folder(&home);
    let ctx = isolated(&paths);
    let a = account(Provider::Claude, SourcePref::Official);
    let mut manual = AccountConfig::new("manual", Provider::Gemini, "Manual", "M");
    manual.manual = true;
    let mut disabled = AccountConfig::new("off", Provider::Grok, "Off", "G");
    disabled.enabled = false;
    let config = Config {
        accounts: vec![a.clone(), manual, disabled],
        ..Config::default()
    };
    config.save(&paths.config).unwrap();
    let input = serde_json::json!({
        "rate_limits":{"seven_day":{"used_percentage":25,"resets_at":ctx.now + DAY}}
    });
    assert!(claude::statusline_capture(&a.id, &input.to_string(), &ctx).written);
    let mut worker = Worker::prepare(paths.clone(), ctx.clone());
    assert_eq!(worker.schedules.len(), 1);
    worker.round(false);
    let saved = state(&paths, &a.id);
    assert_eq!(saved.last_reading.as_ref().unwrap().as_of, ctx.now);
    assert!(!paths.account_state_file("manual").exists());
    worker.round(true);
    assert_eq!(saved, state(&paths, &a.id));
    worker.schedules[0].earliest = ctx.now;
    worker.round(true);
    assert_eq!(
        fs::read_to_string(paths.history_file())
            .unwrap()
            .lines()
            .count(),
        1
    );
    let restored = Worker::prepare(paths.clone(), ctx);
    assert_eq!(restored.shared.read(|m| m.history.len()), 1);
    let snapshot = restored.shared.snapshot(system_millis(), LocalClock::UTC);
    assert_eq!(snapshot.board.accounts.len(), 2);
    assert_eq!(snapshot.board.accounts[0].trust, Trust::Live);
    assert_eq!(snapshot.board.accounts[1].trust, Trust::Manual);
    assert_eq!(snapshot.board.next, Some(0));
    let log = fs::read_to_string(paths.log_file()).unwrap();
    assert_eq!(log.matches("fetch ok").count(), 2);
    assert!(!log.contains(&a.id));
    fs::remove_dir_all(home).unwrap();
}
