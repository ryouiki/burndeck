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
fn explicit_reload_ignores_equal_timestamp() {
    let home = crate::test_dir("reload");
    let paths = Paths::in_folder(&home);
    let mut config = Config::default();
    config.save(&paths.config).unwrap();
    let mut worker = Worker::prepare(paths.clone(), isolated(&paths));
    config.rail.idle_opacity = 70;
    config.save(&paths.config).unwrap();
    worker.stamp = modified(&paths);
    worker.tick(now_epoch());
    assert_eq!(worker.shared.read(|m| m.config.rail.idle_opacity), 88);
    worker.reload_now(now_epoch());
    assert_eq!(worker.shared.read(|m| m.config.rail.idle_opacity), 70);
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
fn codex_runtime_change_reloads_the_schedule_without_a_settings_edit() {
    let home = crate::test_dir("codex-runtime");
    let paths = Paths::in_folder(&home);
    let ctx = isolated(&paths);
    let mut a = account(Provider::Codex, SourcePref::Official);
    let path = home.join("codex.exe");
    a.exe = Some(path.to_string_lossy().into_owned());
    Config {
        accounts: vec![a.clone()],
        ..Default::default()
    }
    .save(&paths.config)
    .unwrap();
    let mut worker = Worker::prepare(paths, ctx.clone());
    // Simulate a slot bound to the old runtime. Reservation must prevent
    // launching the new executable until the profile has been rebound.
    worker.schedules[0].fingerprint = Some(ctx.fingerprint(&a).wrapping_add(1));
    worker.round(true);
    assert_eq!(worker.shared.wait(Duration::ZERO), Wake::Reload);
    worker.reload_now(ctx.now);
    assert_eq!(worker.schedules[0].fingerprint, Some(ctx.fingerprint(&a)));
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
    let saved = state(&paths, &a.id, ctx.fingerprint(&a));
    assert_eq!(saved.last_reading.as_ref().unwrap().as_of, ctx.now);
    assert!(!paths.account_state_file("manual").exists());
    worker.round(true);
    assert_eq!(saved, state(&paths, &a.id, ctx.fingerprint(&a)));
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
    assert_eq!(
        log.matches("fetch ok").count(),
        1,
        "disk admission still applies"
    );
    assert!(!log.contains(&a.id));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn backoff_blocks_manual_refresh_and_never_shortens_an_interval() {
    for source in [
        SourcePref::Official,
        SourcePref::Unofficial,
        SourcePref::OfficialThenUnofficial,
    ] {
        let a = account(Provider::Codex, source);
        for (minutes, delay) in [(10, 1200), (1440, 86400)] {
            let mut slot = schedule(&a);
            slot.finish(&a, minutes, 0, true, 0.0);
            assert_eq!(slot.due, delay);
            assert!(slot.select(&a, delay - 1, true).is_none());
            assert!(slot.select(&a, delay, true).is_some());
        }
    }
}

#[test]
fn abandoned_reservation_survives_restart_and_cli_force_is_explicit() {
    let home = crate::test_dir("reservation");
    let paths = Paths::in_folder(&home);
    let ctx = isolated(&paths);
    for (provider, source, gap) in [
        (Provider::Gemini, SourcePref::Official, 300),
        (Provider::Claude, SourcePref::Unofficial, 600),
    ] {
        let mut a = account(provider, source);
        a.poll_minutes = Some(10);
        let config = Config {
            accounts: vec![a.clone()],
            ..Default::default()
        };
        config.save(&paths.config).unwrap();
        let mut slot = Schedule::new(&a, &AccountState::new(&a.id), 10, ctx.now);
        let (held, _) = Reservation::begin(&ctx, &a, &mut slot, 10, false, false).unwrap();
        assert!(Reservation::begin(&ctx, &a, &mut slot, 10, false, false).is_err());
        drop(held);
        let later = ctx.clone().with_now(ctx.now + 1);
        let worker = Worker::prepare(paths.clone(), later.clone());
        assert_eq!(worker.schedules[0].due, ctx.now + gap);
        if source == SourcePref::Unofficial {
            assert_eq!(
                fetch(&config, &a, &later, false).unwrap_err().class,
                FetchErrorClass::RateLimited
            );
            assert_eq!(
                fetch(&config, &a, &later, true).unwrap_err().class,
                FetchErrorClass::SignIn
            );
            assert_eq!(
                fetch(&config, &a, &later, false).unwrap_err().class,
                FetchErrorClass::RateLimited
            );
        }
        assert!(!paths.account_state_file(&a.id).exists());
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn lenient_startup_warns_but_strict_cli_identifies_bad_entries() {
    let home = crate::test_dir("repair");
    let paths = Paths::in_folder(&home);
    fs::create_dir_all(paths.config.parent().unwrap()).unwrap();
    fs::write(
        &paths.config,
        r#"
[[accounts]]
id="one"
provider="claude"
initial="A"
manual=true
[[accounts]]
id="two"
provider="codex"
initial="C"
manual=true
[[accounts]]
id="three"
provider="grok"
manual=true
[[accounts]]
id="secret@example.invalid"
provider="broken"
"#,
    )
    .unwrap();
    let ctx = isolated(&paths);
    let model = load_model(&paths, &ctx);
    assert_eq!(model.states.len(), 3);
    assert!(model.config_problem.is_some());
    let msg = diagnostic(&paths, &config_or_detect(&paths, &ctx).unwrap_err());
    assert!(msg.contains("accounts[3]") && msg.contains("accounts[4]") && !msg.contains("secret"));
    assert!(!fs::read_to_string(paths.log_file())
        .unwrap()
        .contains("secret"));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn alias_reuse_clears_readings_history_and_schedules_on_reload_and_restart() {
    for reload in [true, false] {
        let home = crate::test_dir("identity");
        let paths = Paths::in_folder(&home);
        let ctx = isolated(&paths);
        let a = account(Provider::Claude, SourcePref::Official);
        let mut config = Config {
            accounts: vec![a.clone()],
            ..Default::default()
        };
        config.save(&paths.config).unwrap();
        let mut worker = Worker::prepare(paths.clone(), ctx.clone());
        let input = serde_json::json!({"rate_limits":{"seven_day":{"used_percentage":14,"resets_at":ctx.now+DAY}}});
        assert!(claude::capture_for(&a, &input.to_string(), &ctx).written);
        worker.round(false);
        assert_eq!(worker.shared.read(|m| m.history.len()), 1);
        if reload {
            config.accounts[0].provider = Provider::Codex;
        } else {
            config.accounts[0].config_dir = Some("~/.claude-b".into());
        }
        config.save(&paths.config).unwrap();
        if reload {
            worker.stamp = None;
            worker.tick(ctx.now);
        } else {
            worker = Worker::prepare(paths.clone(), ctx.clone());
        }
        worker.shared.read(|m| {
            assert!(m.states[0].last_reading.is_none() && m.history.is_empty());
            assert_eq!(m.next_refresh, Some(ctx.now));
        });
        assert!(History::load(&paths.history_file()).unwrap().is_empty());
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn successful_fallback_does_not_reset_persisted_limits() {
    let home = crate::test_dir("mixed-limit");
    let paths = Paths::in_folder(&home);
    let mut ctx = isolated(&paths);
    let a = account(Provider::Claude, SourcePref::OfficialThenUnofficial);
    let config = Config {
        accounts: vec![a.clone()],
        ..Default::default()
    };
    config.save(&paths.config).unwrap();
    for delay in [1200, 2400] {
        let worker = Worker::prepare(paths.clone(), ctx.clone());
        let mut slot = worker.schedules[0].clone();
        let (held, selected) = Reservation::begin(&ctx, &a, &mut slot, 10, false, false).unwrap();
        let pair = burndeck_collect::Collector {
            provider: Provider::Claude,
            official: |_, _| Err(FetchError::rate_limited("429")),
            unofficial: |_, ctx| {
                Ok(
                    Reading::new(SourceKind::Unofficial, "mock", ctx.now).with_window(
                        burndeck_core::UsageWindow::from_percent("주간", Some(10080), 10.0),
                    ),
                )
            },
        };
        let report = fetch_report(&pair, &selected, &ctx);
        slot.finish(&selected, 10, ctx.now, report.rate_limited, 0.5);
        assert_eq!(slot.due, ctx.now + delay);
        held.finish(&slot).unwrap();
        worker.persist(&a, report.result, ctx.now);
        let later = ctx.clone().with_now(ctx.now + 601);
        let restored = Worker::prepare(paths.clone(), later.clone());
        assert!(restored.schedules[0].select(&a, later.now, true).is_none());
        assert_eq!(
            fetch(&config, &a, &later, false).unwrap_err().class,
            FetchErrorClass::RateLimited
        );
        ctx.now += delay;
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn settings_deletion_waits_for_reload_and_skips_reused_aliases() {
    let root = crate::test_dir("settings-remove");
    let paths = Paths::in_folder(&root);
    let a = account(Provider::Claude, SourcePref::Official);
    let mut config = Config {
        accounts: vec![a],
        ..Default::default()
    };
    config.save(&paths.config).unwrap();
    let mut worker = Worker::prepare(paths.clone(), isolated(&paths));
    config.accounts.clear();
    config.save_preserving(&paths.config).unwrap();
    worker.shared.stage(|m| {
        m.pending_config = Some(config.clone());
        m.removed_accounts
            .push(("test".to_string(), Provider::Claude));
    });
    assert!(worker
        .shared
        .snapshot(0, LocalClock::UTC)
        .board
        .accounts
        .is_empty());
    assert!(worker.shared.read(|m| m.config.account("test").is_some()));
    let file = paths.account_state_file("test");
    store::save_state(&file, &AccountState::new("test")).unwrap();
    worker.reload_now(now_epoch());
    assert!(!file.exists());
    assert!(worker.shared.read(|m| m.pending_config.is_none()));
    config
        .accounts
        .push(account(Provider::Codex, SourcePref::Official));
    config.save_preserving(&paths.config).unwrap();
    store::save_state(&file, &AccountState::new("test")).unwrap();
    worker.shared.stage(|m| {
        m.removed_accounts
            .push(("test".to_owned(), Provider::Claude))
    });
    worker.reload_now(now_epoch());
    assert!(file.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reload_between_accounts_stops_round_and_clears_refreshing() {
    let root = crate::test_dir("pending-round");
    let paths = Paths::in_folder(&root);
    let a = account(Provider::Claude, SourcePref::Official);
    let mut b = a.clone();
    b.id = "next".into();
    b.config_dir = Some("~/.claude-b".into());
    Config {
        accounts: vec![a, b],
        ..Default::default()
    }
    .save(&paths.config)
    .unwrap();
    let mut worker = Worker::prepare(paths.clone(), isolated(&paths));
    let shared = worker.shared.clone();
    shared.snapshot(system_millis(), LocalClock::UTC);
    let signal = shared.clone();
    shared.set_waker(move || signal.request_reload());
    worker.round(false);
    shared.clear_waker();
    assert!(paths.account_state_file("test").exists());
    assert!(!paths.account_state_file("next").exists());
    assert!(!shared.read(|m| m.refreshing));
    assert_eq!(shared.wait(Duration::ZERO), Wake::Reload);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn relogin_and_delete_purge_usage_only_and_keep_cooldowns() {
    for delete in [false, true] {
        let root = crate::test_dir("usage-reset");
        let paths = Paths::in_folder(&root);
        let ctx = isolated(&paths);
        let a = account(Provider::Claude, SourcePref::Official);
        let config = Config {
            accounts: vec![a.clone()],
            ..Default::default()
        };
        config.save(&paths.config).unwrap();
        let mut worker = Worker::prepare(paths.clone(), ctx.clone());
        let snapshot = claude::snapshot_path(&paths.data_dir, "test");
        let capture = snapshot.with_extension("capture.json");
        let cooldown = paths.data_dir.join("attempts").join("test.json");
        let credentials = claude::login_dir(&a, &ctx).join(".credentials.json");
        for file in [&snapshot, &capture, &credentials, &cooldown] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "keep").unwrap();
        }
        worker.shared.stage(|m| {
            for id in ["test", "other"] {
                m.history.record(
                    id,
                    burndeck_core::Sample {
                        t: ctx.now,
                        used: 0.42,
                        resets_at: None,
                    },
                );
            }
            m.history.save(&paths.history_file()).unwrap();
            m.states[0].last_success = Some(ctx.now);
            store::save_state(&paths.account_state_file("test"), &m.states[0]).unwrap();
            if delete {
                Config::default().save(&paths.config).unwrap();
                m.removed_accounts.push(("test".into(), Provider::Claude));
            } else {
                m.invalidate_login("test".into(), Provider::Claude);
                assert!(m.history.samples("test").is_empty() && m.states.is_empty());
            }
        });
        if !delete {
            worker.persist(&a, Err(FetchError::unsupported("stale")), ctx.now);
            assert!(worker.shared.read(|m| m.states.is_empty()));
        }
        worker.reload_now(ctx.now);
        assert!(!paths.account_state_file("test").exists());
        assert!(!snapshot.exists() && !capture.exists());
        for file in [&credentials, &cooldown] {
            assert_eq!(fs::read_to_string(file).unwrap(), "keep");
        }
        let history = History::load(&paths.history_file()).unwrap();
        assert_eq!(history.account_ids().collect::<Vec<_>>(), ["other"]);
        worker.shared.read(|m| {
            assert_eq!(m.history.account_ids().collect::<Vec<_>>(), ["other"]);
            assert_eq!(m.states.len(), usize::from(!delete));
            assert!(m.states.iter().all(|s| s.last_success.is_none()));
        });
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn locked_relogin_cache_stays_hidden_until_cleanup_can_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = crate::test_dir("locked-relogin");
    let paths = Paths::in_folder(&root);
    let ctx = isolated(&paths);
    let a = account(Provider::Claude, SourcePref::Official);
    Config {
        accounts: vec![a],
        ..Default::default()
    }
    .save(&paths.config)
    .unwrap();
    let mut worker = Worker::prepare(paths.clone(), ctx.clone());
    let file = paths.account_state_file("test");
    worker.shared.stage(|m| {
        m.states[0].last_success = Some(ctx.now);
        store::save_state(&file, &m.states[0]).unwrap();
        m.invalidate_login("test".into(), Provider::Claude);
    });
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&file)
        .unwrap();
    worker.reload_now(ctx.now);
    assert!(file.exists());
    assert!(worker.shared.read(|m| m.states.is_empty()));
    assert!(worker.schedules.is_empty());
    drop(lock);
    worker.tick(ctx.now + MINUTE);
    assert!(!file.exists());
    assert_eq!(worker.schedules.len(), 1);
    assert!(worker.shared.read(|m| m.states[0].last_success.is_none()));
    fs::remove_dir_all(root).unwrap();
}
