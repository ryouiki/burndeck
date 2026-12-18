//! Regression tests for the review findings of 2026-12-18.
//!
//! Each test drives the public API the way the collector and UI crates will.

use burndeck_core::board::{build_board, derive_trust, Board, CaptionKind};
use burndeck_core::config::{live_window_secs, AccountConfig, Config};
use burndeck_core::fmt;
use burndeck_core::model::{
    AccountState, FetchError, FetchErrorClass, Provider, Reading, SourceKind, Trust, UsageWindow,
    WindowKind,
};
use burndeck_core::normalize::{self, MONTH_MIN, WEEK_MIN};
use burndeck_core::pace::{self, Band};
use burndeck_core::store::{self, History, Sample};
use burndeck_core::time::{self, parse_iso8601, EpochSecs, LocalClock};
use serde_json::json;

const KST: LocalClock = LocalClock::from_hours(9);
const M: i64 = time::MINUTE;
const H: i64 = time::HOUR;

/// 목 14:20 in Seoul.
fn now() -> EpochSecs {
    parse_iso8601("2026-12-17T14:20:00+09:00").unwrap()
}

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

fn weekly(pct: f64, hours_left: i64) -> UsageWindow {
    UsageWindow::from_percent("주간", Some(WEEK_MIN), pct).with_resets_at(now() + hours_left * H)
}

fn reading(age_secs: i64, windows: Vec<UsageWindow>) -> Reading {
    let mut r = Reading::new(SourceKind::Official, "test", now() - age_secs);
    r.windows = windows;
    r
}

fn state(id: &str, age_secs: i64, windows: Vec<UsageWindow>) -> AccountState {
    let mut s = AccountState::new(id);
    s.apply(Ok(reading(age_secs, windows)), now() - age_secs);
    s
}

fn board(config: &Config, states: &[AccountState]) -> Board {
    build_board(config, states, &History::new(), now(), &KST)
}

// --- ranking threshold (board.rs: score > 0 with no display threshold) -----

#[test]
fn waste_below_display_resolution_is_not_ranked() {
    // Exactly on pace: 30% used with 30% of the week elapsed. Float residue
    // must not turn into a rank.
    let on_pace =
        UsageWindow::from_percent("주간", Some(WEEK_MIN), 30.0).with_resets_at(now() + 7_056 * M);
    let c = config(&["onpace", "tiny", "stale"]);
    let states = [
        state("onpace", M, vec![on_pace]),
        // W = 0.4%: shown as "0%", so it must not be recommended.
        state("tiny", M, vec![weekly(83.0, 28)]),
        state("stale", 9 * H, vec![weekly(10.0, 4)]),
    ];
    let b = board(&c, &states);
    for id in ["onpace", "tiny"] {
        let a = b.account(id).unwrap();
        assert!(a.pace.unwrap().waste < 0.005, "{id}");
        assert_eq!(a.score, 0.0, "{id}");
        assert_eq!(a.rank, None, "{id}");
        assert_eq!(a.queue_note, None, "{id}");
        assert_eq!(a.excluded_reason.as_deref(), Some("순항"), "{id}");
        assert_eq!(
            a.forecast.as_deref(),
            Some("이 속도면 리셋 전에 다 써요"),
            "{id}"
        );
    }
    // No live account has waste to burn, so the stale one leads.
    assert_eq!(b.account("stale").unwrap().rank, Some(1));
    assert_eq!(b.next_account().unwrap().id, "stale");
    // A ranked account never carries a "0%" note.
    for a in b.ranked() {
        assert!(!a.queue_note.as_deref().unwrap().starts_with("0%"));
    }
}

// --- a reading's own history sample is not its prior (store.rs prior) ------

#[test]
fn a_stale_reading_is_not_its_own_prior() {
    let c = config(&["a"]);
    let taken = now() - 12 * H;
    let mut s = AccountState::new("a");
    let mut history = History::new();
    let r = Reading::new(SourceKind::Official, "statusline", taken).with_window(
        UsageWindow::from_percent("주간", Some(WEEK_MIN), 60.0).with_resets_at(taken + 92 * H),
    );
    assert!(s.apply(Ok(r), taken));
    assert!(history
        .record_reading("a", s.last_reading.as_ref().unwrap(), None)
        .is_some());

    let empty = History::new();
    for age_min in [359, 360, 361, 9 * 60, 12 * 60] {
        let at = taken + age_min * M;
        let with = build_board(&c, std::slice::from_ref(&s), &history, at, &KST);
        let without = build_board(&c, std::slice::from_ref(&s), &empty, at, &KST);
        let p = with.accounts[0].pace.unwrap();
        assert!(!p.blended, "age {age_min} min");
        assert_eq!(with, without, "age {age_min} min");
        assert_eq!(
            with.accounts[0].rank, None,
            "ahead of pace: not a recommendation"
        );
    }

    // A sample that really is 6 h older than the reading is used, and the
    // delta is divided by the span between the two observations.
    let mut history = History::new();
    history.record(
        "a",
        Sample {
            t: taken - 8 * H,
            used: 0.52,
            resets_at: Some(taken + 92 * H),
        },
    );
    history.record_reading("a", s.last_reading.as_ref().unwrap(), None);
    let b = build_board(&c, std::slice::from_ref(&s), &history, taken + 10 * H, &KST);
    let p = b.accounts[0].pace.unwrap();
    assert!(p.blended);
    let expect = 0.5 * (0.60 / p.elapsed_hours) + 0.5 * (0.08 / 8.0);
    assert!((p.burn_per_hour - expect).abs() < 1e-12);
}

// --- junk timestamps never panic and are rejected at the edge --------------

#[test]
fn epoch_helper_rejects_junk_and_detects_units() {
    let t = 1_797_484_800_i64;
    assert_eq!(normalize::epoch_from_json(&json!(t)), Some(t));
    assert_eq!(normalize::epoch_from_json(&json!(t * 1_000 + 123)), Some(t));
    assert_eq!(
        normalize::epoch_from_json(&json!(t * 1_000_000 + 123_456)),
        Some(t),
        "microseconds"
    );
    assert_eq!(
        normalize::epoch_from_json(&json!(t as f64 * 1e9)),
        Some(t),
        "nanoseconds"
    );
    assert_eq!(
        normalize::epoch_from_json(&json!("1797484800123456")),
        Some(t)
    );
    for junk in [
        json!(1e300),
        json!(-1e300),
        json!("1e30"),
        json!("-1e30"),
        json!(0),
        json!(-5),
        json!("-5"),
        json!(1),
        // Go's zero time and other sentinels.
        json!("0001-01-01T00:00:00Z"),
        json!("1970-01-01T00:00:00Z"),
        json!("9999-12-31T23:59:59Z"),
    ] {
        assert_eq!(normalize::epoch_from_json(&junk), None, "{junk}");
    }
}

#[test]
fn extreme_timestamps_do_not_panic() {
    let c = config(&["a"]);
    for bad in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
        // Hand-built state (as loaded from a damaged or foreign file),
        // bypassing the constructors.
        for as_of in [now() - M, bad] {
            let window = UsageWindow {
                kind: WindowKind::Long,
                label: "주간".to_string(),
                window_minutes: Some(WEEK_MIN),
                used: Some(0.38),
                resets_at: Some(bad),
                scope: None,
            };
            let short = UsageWindow {
                kind: WindowKind::Short,
                label: "5시간".to_string(),
                window_minutes: Some(300),
                used: Some(0.99),
                resets_at: Some(bad),
                scope: None,
            };
            let s = AccountState {
                fingerprint: None,
                id: "a".to_string(),
                last_reading: Some(Reading {
                    source: SourceKind::Official,
                    method: "x".to_string(),
                    plan: None,
                    windows: vec![window, short],
                    as_of,
                }),
                last_error: Some(FetchError::network("x")),
                last_error_at: Some(bad),
                last_attempt: Some(bad),
                last_success: Some(bad),
            };
            let mut history = History::new();
            history.record(
                "a",
                Sample {
                    t: bad,
                    used: 0.2,
                    resets_at: Some(bad),
                },
            );
            let b = build_board(&c, &[s], &history, now(), &KST);
            assert_eq!(b.accounts.len(), 1);
            let _ = serde_json::to_string(&b).unwrap();
            history.prune(now());
            let _ = history.prior("a", bad, WEEK_MIN, now());
            let _ = history.prior("a", now(), WEEK_MIN, bad);
        }
        let _ = fmt::reset_stamp(bad, now(), &KST);
        let _ = fmt::reset_line(now(), bad, &KST);
        let _ = fmt::weekday_time(bad, &KST);
        let _ = fmt::clock_time(bad, &LocalClock::from_hours(-12));
        let _ = fmt::exhaust_stamp(bad, &KST);
        let _ = fmt::duration(bad);
        let _ = fmt::age(bad);
        let _ = KST.start_of_day(bad);
        let _ = KST.day_number(bad);
        let _ = time::to_iso8601(bad);
        let _ = time::hours_between(bad, now());
        let _ = time::hours_between(now(), bad);
        let _ = normalize::roll_forward(bad, WEEK_MIN, now());
        let _ = normalize::roll_forward(now(), WEEK_MIN, bad);
        let _ = pace::compute(0.4, now() - M, bad, WEEK_MIN, now(), None);
        let _ = pace::compute(0.4, bad, now(), WEEK_MIN, now(), None);
        let _ = pace::compute(0.4, now() - M, now() + H, WEEK_MIN, bad, None);
        let w = UsageWindow::new("x", Some(WEEK_MIN)).with_resets_in(now(), bad);
        assert!(w.resets_at.is_some());
        let _ = UsageWindow::new("x", Some(WEEK_MIN)).with_resets_in(bad, bad);
    }
}

#[test]
fn apply_and_load_drop_reset_times_outside_the_sane_range() {
    // A reset time in milliseconds, a zero sentinel and a negative value all
    // mean "unknown", whether they arrive through apply or from disk.
    for bad in [1_797_484_800_000_i64, 0, -5, i64::MAX, i64::MIN] {
        let mut s = AccountState::new("a");
        s.apply(
            Ok(reading(
                M,
                vec![UsageWindow::from_percent("주간", Some(WEEK_MIN), 38.0).with_resets_at(bad)],
            )),
            now() - M,
        );
        let w = &s.last_reading.as_ref().unwrap().windows[0];
        assert_eq!(w.resets_at, None, "{bad}");
        assert_eq!(w.used, Some(0.38), "{bad}");

        let text = format!(
            r#"{{"kind":"long","label":"주간","window_minutes":10080,"used":0.38,"resets_at":{bad}}}"#
        );
        let w: UsageWindow = serde_json::from_str(&text).unwrap();
        assert_eq!(w.resets_at, None, "{bad}");

        let b = board(&config(&["a"]), &[s]);
        let a = &b.accounts[0];
        assert_eq!(a.long.as_ref().unwrap().used, Some(0.38), "{bad}");
        assert!(a.pace.is_none(), "{bad}");
        assert_eq!(a.status, "—", "{bad}");
    }
}

// --- primary window selection ----------------------------------------------

#[test]
fn a_window_with_a_number_beats_one_without_even_if_scoped() {
    let c = config(&["a"]);
    let b = board(
        &c,
        &[state(
            "a",
            M,
            vec![
                UsageWindow::new("주간", Some(WEEK_MIN)).with_resets_at(now() + 50 * H),
                UsageWindow::from_percent("Antigravity 주간", Some(WEEK_MIN), 20.0)
                    .with_scope("antigravity")
                    .with_resets_at(now() + 50 * H),
            ],
        )],
    );
    let a = &b.accounts[0];
    assert_eq!(a.long.as_ref().unwrap().label, "Antigravity 주간");
    assert_eq!(a.long.as_ref().unwrap().used, Some(0.20));
    assert!(a.pace.is_some());
    assert_eq!(a.rank, Some(1));
    assert_eq!(a.extras.len(), 1);
}

#[test]
fn no_usage_number_has_its_own_exclusion_reason() {
    let c = config(&["a"]);
    let b = board(
        &c,
        &[state(
            "a",
            M,
            vec![
                UsageWindow::new("주간", Some(WEEK_MIN)).with_resets_at(now() + 50 * H),
                UsageWindow::from_percent("5시간", Some(300), 10.0),
            ],
        )],
    );
    let a = &b.accounts[0];
    assert_eq!(a.trust, Trust::Live);
    assert_eq!(a.long.as_ref().unwrap().used, None);
    assert_eq!(a.excluded_reason.as_deref(), Some(fmt::NO_USAGE_INFO));
    assert_ne!(fmt::NO_USAGE_INFO, fmt::NO_RESET_INFO);
}

#[test]
fn primary_scope_in_the_config_names_the_ring() {
    let windows = vec![
        UsageWindow::from_percent("앱 주간", Some(WEEK_MIN), 10.0).with_resets_at(now() + 50 * H),
        UsageWindow::from_percent("Antigravity 주간", Some(WEEK_MIN), 70.0)
            .with_scope("antigravity")
            .with_resets_at(now() + 90 * H),
    ];
    let mut c = config(&["gemini"]);
    // Default rule: the un-scoped pool.
    let b = board(&c, &[state("gemini", M, windows.clone())]);
    assert_eq!(b.accounts[0].long.as_ref().unwrap().label, "앱 주간");

    c.accounts[0].primary_scope = Some("Antigravity".to_string());
    c.validate().unwrap();
    let b = board(&c, &[state("gemini", M, windows.clone())]);
    let a = &b.accounts[0];
    assert_eq!(a.long.as_ref().unwrap().label, "Antigravity 주간");
    assert_eq!(
        a.long.as_ref().unwrap().scope.as_deref(),
        Some("antigravity")
    );
    assert_eq!(a.extras[0].label, "앱 주간");
    // The history samples the same window the ring shows.
    let r = reading(M, windows);
    assert_eq!(
        Sample::from_reading(&r, Some("antigravity")).unwrap().used,
        0.70
    );
    assert_eq!(Sample::from_reading(&r, None).unwrap().used, 0.10);
    // The key survives a config round trip and is documented in the example.
    let back = Config::from_toml(&c.to_toml().unwrap()).unwrap();
    assert_eq!(
        back.accounts[0].primary_scope.as_deref(),
        Some("Antigravity")
    );
    assert!(burndeck_core::config::EXAMPLE_CONFIG.contains("primary_scope"));
}

#[test]
fn selection_compares_usage_as_of_now() {
    // The weekly window read at 90% reset ten seconds ago; the monthly one
    // is live at 50%. The ring must not show an assumed 0%.
    let c = config(&["a"]);
    let b = board(
        &c,
        &[state(
            "a",
            M,
            vec![
                UsageWindow::from_percent("주간", Some(WEEK_MIN), 90.0).with_resets_at(now() - 10),
                UsageWindow::from_percent("월간", Some(MONTH_MIN), 50.0)
                    .with_resets_at(now() + 240 * H),
            ],
        )],
    );
    let long = b.accounts[0].long.as_ref().unwrap();
    assert_eq!(long.label, "월간");
    assert_eq!(long.used, Some(0.50));
    assert!(!long.estimated);
}

#[test]
fn long_and_short_come_from_the_same_pool() {
    // Antigravity shape: two groups, each with a weekly and a 5 h bucket.
    let c = config(&["gemini"]);
    let windows = vec![
        UsageWindow::from_remaining("Gemini 주간", Some(WEEK_MIN), 0.80)
            .with_scope("gemini")
            .with_resets_at(now() + 100 * H),
        UsageWindow::from_remaining("Gemini 5시간", Some(300), 0.0)
            .with_scope("gemini")
            .with_resets_at(now() + 2 * H),
        UsageWindow::from_remaining("3P 주간", Some(WEEK_MIN), 0.70)
            .with_scope("3p")
            .with_resets_at(now() + 100 * H),
        UsageWindow::from_remaining("3P 5시간", Some(300), 1.0).with_scope("3p"),
    ];
    let b = board(&c, &[state("gemini", M, windows.clone())]);
    let a = &b.accounts[0];
    assert_eq!(a.long.as_ref().unwrap().scope.as_deref(), Some("3p"));
    assert_eq!(a.short.as_ref().unwrap().scope.as_deref(), Some("3p"));
    assert!(!a.locked, "the pool on the ring is usable right now");
    assert!(a.score > 0.0);
    assert_eq!(a.rank, Some(1));
    assert_eq!(a.extras.len(), 2);

    // Pinning the other pool pairs its own short window, which is locked.
    let mut c = c;
    c.accounts[0].primary_scope = Some("gemini".to_string());
    let b = board(&c, &[state("gemini", M, windows)]);
    let a = &b.accounts[0];
    assert_eq!(a.long.as_ref().unwrap().label, "Gemini 주간");
    assert_eq!(a.short.as_ref().unwrap().label, "Gemini 5시간");
    assert!(a.locked);
    assert_eq!(a.excluded_reason.as_deref(), Some("2시간 뒤 풀림"));
}

// --- reset further away than the stated window length (pace.rs) ------------

#[test]
fn a_31_day_month_stated_as_30_days_keeps_a_real_elapsed_time() {
    // 23 h into a 31-day month (721 h to the reset), 12% used.
    let c = config(&["m"]);
    let monthly =
        UsageWindow::from_percent("월간", Some(MONTH_MIN), 12.0).with_resets_at(now() + 721 * H);
    let b = board(&c, &[state("m", M, vec![monthly])]);
    let a = &b.accounts[0];
    let p = a.pace.unwrap();
    assert!((p.window_hours - 744.0).abs() < 1e-9);
    assert!((p.hours_left - 721.0).abs() < 1e-9);
    assert!((p.elapsed_hours - 23.0).abs() < 1e-9);
    assert!((p.burn_per_hour - 0.12 / 23.0).abs() < 1e-12);
    // Pace and view agree on both the time left and the tick.
    let long = a.long.as_ref().unwrap();
    assert!((long.hours_left.unwrap() - p.hours_left).abs() < 1e-9);
    assert!((long.elapsed.unwrap() - p.elapsed).abs() < 1e-12);
    // 3% used a day in is not silently "nothing wasted".
    let p = pace::compute(0.03, now(), now() + 721 * H, MONTH_MIN, now(), None).unwrap();
    assert!((p.burn_per_hour - 0.03 / 23.0).abs() < 1e-12);
    assert_eq!(p.projected, (0.03 + 0.03 / 23.0 * 721.0_f64).min(1.0));

    // A weekly window cannot be longer than a week: clock skew. The window
    // is treated as just started, and the two hour counts still agree.
    let p = pace::compute(0.30, now(), now() + 200 * H, WEEK_MIN, now(), None).unwrap();
    assert_eq!(p.hours_left, 200.0);
    assert_eq!(p.window_hours, 200.0);
    assert_eq!(p.elapsed, 0.0);
}

// --- rate limited with a usable reading (board.rs derive_trust) ------------

#[test]
fn a_429_after_a_good_reading_scores_like_any_other_stale_value() {
    let c = config(&["rl", "st", "net"]);
    let mut rl = state("rl", 2 * H, vec![weekly(10.0, 50)]);
    rl.apply(Err(FetchError::rate_limited("429")), now() - M);
    let st = state("st", 2 * H, vec![weekly(10.0, 50)]);
    let mut net = state("net", 2 * H, vec![weekly(10.0, 50)]);
    net.apply(Err(FetchError::network("timeout")), now() - M);
    let b = board(&c, &[rl, st, net]);
    let (rl, st, net) = (&b.accounts[0], &b.accounts[1], &b.accounts[2]);
    assert_eq!(rl.trust, Trust::Stale);
    assert_eq!(rl.score, st.score);
    assert_eq!(rl.score, net.score);
    assert!(rl.score > 0.0);
    assert_eq!(rl.rank, Some(1));
    assert_eq!(rl.caption, "2시간 전");
    assert_eq!(rl.caption_kind, CaptionKind::Age);
    // The throttling stays visible as a secondary marker.
    assert_eq!(
        rl.last_error.as_ref().unwrap().class,
        FetchErrorClass::RateLimited
    );
    assert_eq!(rl.error_note.as_deref(), Some("조회 제한"));
    assert_eq!(net.error_note.as_deref(), Some("연결 실패"));
    assert_eq!(st.error_note, None);

    // Without any value the account is still Trust::RateLimited.
    let mut none = AccountState::new("rl");
    none.apply(Err(FetchError::rate_limited("429")), now() - M);
    let b = board(&c, &[none]);
    assert_eq!(b.accounts[0].trust, Trust::RateLimited);
    assert_eq!(b.accounts[0].caption, "조회 제한");
    assert_eq!(b.accounts[0].score, 0.0);
}

// --- a reading dated in the future is not live (board.rs derive_trust) -----

#[test]
fn a_reading_dated_after_now_is_not_live() {
    let live = live_window_secs(10);
    let mut s = AccountState::new("a");
    // The PC clock was three days ahead when the reading was stored.
    let wrong = now() + 72 * H;
    let r = Reading::new(SourceKind::Official, "x", wrong).with_window(
        UsageWindow::from_percent("주간", Some(WEEK_MIN), 10.0).with_resets_at(now() + 100 * H),
    );
    s.apply(Ok(r), wrong);
    s.apply(Err(FetchError::network("offline")), now() + H);
    for at in [now(), now() + 24 * H, now() + 71 * H] {
        assert_eq!(derive_trust(false, Some(&s), live, at), Trust::Stale);
    }
    // A few minutes of skew between two machines is tolerated.
    let mut near = AccountState::new("a");
    let r = Reading::new(SourceKind::Official, "x", now() + 2 * M).with_window(weekly(10.0, 100));
    near.apply(Ok(r), now() + 2 * M);
    assert_eq!(derive_trust(false, Some(&near), live, now()), Trust::Live);

    let b = board(&config(&["a"]), &[s]);
    let a = &b.accounts[0];
    assert_eq!(a.trust, Trust::Stale);
    assert_eq!(a.caption_kind, CaptionKind::Age);
    assert_eq!(a.caption, fmt::AGE_UNKNOWN);
    assert!((a.score - a.pace.unwrap().waste_pp() / 100.0 * 0.6).abs() < 1e-9);
}

// --- an untouched long window (Antigravity today) --------------------------

#[test]
fn an_untouched_long_window_without_a_reset_time_is_in_the_burn_order() {
    // probes/antigravity sample: every bucket at remaining_fraction 1, reset
    // times absent (or sliding, which the collector passes as None).
    let c = config(&["gemini", "busy"]);
    let windows = vec![
        UsageWindow::from_remaining("Gemini 주간", Some(WEEK_MIN), 1.0).with_scope("gemini"),
        UsageWindow::from_remaining("Gemini 5시간", Some(300), 1.0).with_scope("gemini"),
        UsageWindow::from_remaining("3P 주간", Some(WEEK_MIN), 1.0).with_scope("3p"),
        UsageWindow::from_remaining("3P 5시간", Some(300), 1.0).with_scope("3p"),
    ];
    let b = board(
        &c,
        &[
            state("gemini", M, windows),
            state("busy", M, vec![weekly(38.0, 28)]),
        ],
    );
    let g = b.account("gemini").unwrap();
    assert_eq!(g.trust, Trust::Live);
    let long = g.long.as_ref().unwrap();
    assert_eq!(long.used, Some(0.0));
    assert!(long.not_started);
    assert!(!long.estimated);
    assert_eq!(long.resets_at, None);
    assert_eq!(long.hours_left, None);
    assert_eq!(long.elapsed, Some(0.0));
    assert!(g.short.as_ref().unwrap().not_started);
    let p = g.pace.unwrap();
    assert_eq!(p.waste, 1.0);
    assert_eq!(p.hours_left, 168.0);
    assert!((g.score - 100.0 / 168.0).abs() < 1e-9);
    assert_eq!(g.rank, Some(2));
    assert_eq!(g.caption, "미시작");
    assert_eq!(g.caption_kind, CaptionKind::NotStarted);
    assert_eq!(g.status, "미시작");
    assert_eq!(g.excluded_reason, None);
    assert_eq!(g.queue_note.as_deref(), Some("미사용 · 리셋 시각 미확인"));
    assert_eq!(
        g.forecast.as_deref(),
        Some(fmt::forecast_not_started().as_str())
    );
    assert_eq!(b.excluded_line(), None);

    // Alone, it is the capsule.
    let b = board(
        &config(&["gemini"]),
        &[state(
            "gemini",
            M,
            vec![UsageWindow::from_remaining("주간", Some(WEEK_MIN), 1.0)],
        )],
    );
    assert_eq!(b.capsule.as_ref().unwrap().sub, "100% 남음 · 미시작");

    // A window that has usage but no reset time still has no pace.
    let b = board(
        &config(&["a"]),
        &[state(
            "a",
            M,
            vec![UsageWindow::from_percent("주간", Some(WEEK_MIN), 40.0)],
        )],
    );
    assert!(b.accounts[0].pace.is_none());
    assert!(!b.accounts[0].long.as_ref().unwrap().not_started);
    assert_eq!(
        b.accounts[0].excluded_reason.as_deref(),
        Some(fmt::NO_RESET_INFO)
    );
}

#[test]
fn antigravity_sample_with_a_sliding_reset_time() {
    // The shape of probes/antigravity/sample.redacted.json: the Gemini
    // group reports "request time + window length" as its reset time, the
    // other group reports none. A collector builds the buckets like this.
    let requested = now() - M;
    let bucket = |label: &str, minutes: u32, scope: &str, reset: Option<&str>| {
        let reset = reset.and_then(|r| normalize::epoch_from_json(&json!(r)));
        UsageWindow::from_remaining(label, Some(minutes), 1.0)
            .with_scope(scope)
            .with_resets_at_opt(reset)
            .without_sliding_reset(requested)
    };
    let week_ahead = time::to_iso8601(requested + 7 * time::DAY + 2);
    let five_ahead = time::to_iso8601(requested + 5 * H + 2);
    let r = Reading::new(SourceKind::Official, "agy-usage", requested)
        .with_window(bucket("Gemini 주간", WEEK_MIN, "gemini", Some(&week_ahead)))
        .with_window(bucket("Gemini 5시간", 300, "gemini", Some(&five_ahead)))
        .with_window(bucket("3P 주간", WEEK_MIN, "3p", None))
        .with_window(bucket("3P 5시간", 300, "3p", None));
    assert!(r.windows.iter().all(|w| w.resets_at.is_none()));

    let mut s = AccountState::new("gemini");
    assert!(s.apply(Ok(r), now()));
    let mut c = config(&["gemini"]);
    c.accounts[0].provider = Provider::Gemini;
    let b = board(&c, &[s]);
    let g = &b.accounts[0];
    assert_eq!(g.long.as_ref().unwrap().label, "Gemini 주간");
    assert_eq!(g.short.as_ref().unwrap().label, "Gemini 5시간");
    assert_eq!(g.caption, "미시작");
    assert_eq!(g.rank, Some(1));
    // The caption does not pretend to count down, minute after minute.
    let later = build_board(
        &c,
        &[state_of(&b, g)],
        &History::new(),
        now() + 20 * M,
        &KST,
    );
    assert_eq!(later.accounts[0].caption, "미시작");
}

/// A state that reproduces the reading an account view was built from.
fn state_of(_board: &Board, view: &burndeck_core::board::AccountView) -> AccountState {
    let mut s = AccountState::new(view.id.clone());
    let mut r = Reading::new(SourceKind::Official, "agy-usage", view.as_of.unwrap());
    for w in [view.long.as_ref(), view.short.as_ref()]
        .into_iter()
        .flatten()
        .chain(view.extras.iter())
    {
        let mut window = UsageWindow::new(w.label.clone(), w.window_minutes);
        window.used = w.used;
        window.resets_at = w.resets_at;
        window.scope = w.scope.clone();
        r = r.with_window(window);
    }
    s.apply(Ok(r), view.as_of.unwrap());
    s
}

// --- apply keeps the last usable reading (model.rs apply) ------------------

#[test]
fn a_reading_without_numbers_does_not_erase_the_last_good_one() {
    let mut s = state("a", 10 * M, vec![weekly(38.0, 28)]);
    let good = s.last_reading.clone().unwrap();
    s.apply(Err(FetchError::network("x")), now() - 5 * M);

    let empty = Reading::new(SourceKind::Official, "agy", now());
    assert!(!s.apply(Ok(empty), now()));
    assert_eq!(s.last_reading.as_ref(), Some(&good));
    assert_eq!(s.last_success, Some(now()));
    assert_eq!(s.last_error, None);

    let blank = Reading::new(SourceKind::Official, "agy", now())
        .with_window(UsageWindow::new("주간", Some(WEEK_MIN)));
    assert!(!s.apply(Ok(blank.clone()), now()));
    assert_eq!(s.last_reading.as_ref(), Some(&good));
    let b = board(&config(&["a"]), std::slice::from_ref(&s));
    assert_eq!(b.accounts[0].trust, Trust::Live);
    assert_eq!(b.accounts[0].long.as_ref().unwrap().used, Some(0.38));

    // With nothing usable stored, the blank reading is kept (it still
    // carries the plan and the window list).
    let mut fresh = AccountState::new("b");
    assert!(fresh.apply(Ok(blank), now()));
    assert!(fresh.last_reading.is_some());
}

// --- a reading taken after the reset time keeps its usage ------------------

#[test]
fn usage_read_after_the_reset_time_is_not_replaced_by_an_assumed_zero() {
    let c = config(&["a"]);
    // Read a minute ago at 70%, with a reset time two minutes ago.
    let b = board(
        &c,
        &[state(
            "a",
            M,
            vec![
                UsageWindow::from_percent("주간", Some(WEEK_MIN), 70.0)
                    .with_resets_at(now() - 2 * M),
                UsageWindow::from_percent("5시간", Some(300), 97.0).with_resets_at(now() - 2 * M),
            ],
        )],
    );
    let a = &b.accounts[0];
    let long = a.long.as_ref().unwrap();
    assert_eq!(long.used, Some(0.70));
    assert!(!long.estimated);
    assert_eq!(long.resets_at, None, "the stated reset time is not usable");
    assert!(a.pace.is_none());
    assert_eq!(a.rank, None);
    assert_eq!(a.forecast, None);
    // The same holds for the short window: 97% stands, so the account is
    // locked, with no known unlock time.
    assert_eq!(a.short.as_ref().unwrap().used, Some(0.97));
    assert!(a.locked);
    assert_eq!(a.locked_until, None);
    assert_eq!(a.excluded_reason.as_deref(), Some("잠김"));

    // The rollover rule still applies when the reset fell between the
    // reading and now.
    let e = normalize::effective(
        &UsageWindow::from_percent("주간", Some(WEEK_MIN), 70.0).with_resets_at(now() - M),
        now() - 2 * M,
        now(),
    );
    assert_eq!(e.used, Some(0.0));
    assert!(e.estimated);
    assert_eq!(e.resets_at, Some(now() - M + 168 * H));
}

// --- history file tolerance (store.rs) --------------------------------------

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "burndeck-core-review-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sample(t: EpochSecs, used: f64) -> Sample {
    Sample {
        t,
        used,
        resets_at: Some(900),
    }
}

#[test]
fn history_load_survives_invalid_utf8_bom_and_nul_bytes() {
    let dir = TempDir::new("utf8");
    let path = dir.0.join("history.jsonl");
    let mut bytes = Vec::new();
    bytes.extend_from_slice("\u{feff}".as_bytes());
    bytes.extend_from_slice(b"{\"id\":\"a\",\"t\":100,\"u\":0.1,\"r\":900}\n");
    bytes.extend_from_slice(&[0xFF, 0xFE, 0x00, b'\n']);
    bytes.extend_from_slice(b"\0\0\0{\"id\":\"a\",\"t\":200,\"u\":0.2,\"r\":900}\0\r\n");
    bytes.extend_from_slice(b"{\"id\":\"a\",\"t\":300,\"u\":0.3,\"r\":900}\n");
    std::fs::write(&path, bytes).unwrap();
    let h = History::load(&path).unwrap();
    let ts: Vec<i64> = h.samples("a").iter().map(|s| s.t).collect();
    assert_eq!(ts, [100, 200, 300]);
}

#[test]
fn appending_after_a_torn_line_does_not_lose_the_new_sample() {
    let dir = TempDir::new("torn");
    let path = dir.0.join("history.jsonl");
    std::fs::write(
        &path,
        "{\"id\":\"a\",\"t\":100,\"u\":0.1,\"r\":900}\n{\"id\":\"a\",\"t\":200,\"u\":0.",
    )
    .unwrap();
    store::append_sample(&path, "a", &sample(300, 0.3)).unwrap();
    store::append_sample(&path, "a", &sample(400, 0.4)).unwrap();
    let h = History::load(&path).unwrap();
    let ts: Vec<i64> = h.samples("a").iter().map(|s| s.t).collect();
    assert_eq!(ts, [100, 300, 400]);
    // A healthy file gets no blank lines.
    let healthy = dir.0.join("ok.jsonl");
    store::append_sample(&healthy, "a", &sample(100, 0.1)).unwrap();
    store::append_sample(&healthy, "a", &sample(200, 0.2)).unwrap();
    let text = std::fs::read_to_string(&healthy).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(!text.contains("\n\n"));
}

#[test]
fn a_future_dated_sample_neither_blocks_recording_nor_survives_prune() {
    let mut h = History::new();
    let reset = now() + 28 * H;
    let s = |t: EpochSecs, used: f64| Sample {
        t,
        used,
        resets_at: Some(reset),
    };
    assert!(h.record("a", s(now() + 30 * time::DAY, 0.9)));
    assert!(
        h.record("a", s(now(), 0.3)),
        "not blocked by the future one"
    );
    assert!(h.record("a", s(now() - 8 * H, 0.2)), "out of order is fine");
    assert!(!h.record("a", s(now(), 0.31)), "same instant twice");
    let ts: Vec<i64> = h.samples("a").iter().map(|s| s.t).collect();
    assert_eq!(ts, [now() - 8 * H, now(), now() + 30 * time::DAY]);
    // The future sample is never a prior ...
    assert_eq!(
        h.prior("a", reset, WEEK_MIN, now()).unwrap().t,
        now() - 8 * H
    );
    // ... and prune removes it.
    assert_eq!(h.prune(now()), 1);
    assert_eq!(h.samples("a").len(), 2);
}

// --- config: the app never rewrites config.toml -----------------------------

#[test]
fn ui_state_lives_outside_the_config_file() {
    use burndeck_core::config::{Dock, Position, UiState};
    let dir = TempDir::new("ui");
    let path = dir.0.join("ui.json");
    assert_eq!(UiState::load(&path), UiState::default());

    let c = Config::from_toml(burndeck_core::config::EXAMPLE_CONFIG).unwrap();
    // Nothing stored: the config values are used as they are.
    assert_eq!(c.rail.overlaid(&UiState::default()), c.rail);

    let ui = UiState {
        density: None,
        dock: Some(Dock::Free),
        position: Some(Position { x: 696, y: 8 }),
        ghost: Some(true),
        autostart: None,
    };
    ui.save(&path).unwrap();
    assert_eq!(UiState::load(&path), ui);
    let rail = c.rail.overlaid(&ui);
    assert_eq!(rail.dock, Dock::Free);
    assert_eq!(rail.position, Some(Position { x: 696, y: 8 }));
    assert!(rail.ghost);
    assert_eq!(rail.autostart, c.rail.autostart);

    // A damaged or newer file never stops the rail.
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(UiState::load(&path), UiState::default());
    std::fs::write(&path, r#"{"dock":"floating","ghost":true,"zoom":2}"#).unwrap();
    let ui = UiState::load(&path);
    assert_eq!(ui.dock, None);
    assert_eq!(ui.ghost, Some(true));

    // The example no longer promises that the app writes into the config.
    let example = burndeck_core::config::EXAMPLE_CONFIG;
    assert!(!example.contains("여기에 저장"));
}

#[test]
fn first_run_config_text_carries_the_schema_help() {
    let c = Config::default_for_detected(&[Provider::Claude.into(), Provider::Grok.into()]);
    let text = c.to_toml_with_help().unwrap();
    assert!(text.starts_with('#'));
    assert!(text.contains("primary_scope"));
    assert!(text.lines().filter(|l| l.starts_with('#')).count() >= 10);
    assert_eq!(Config::from_toml(&text).unwrap(), c);
}

// --- config and state: one unknown value does not take everything down ------

#[test]
fn config_enums_are_case_insensitive_and_errors_are_korean() {
    let c = Config::from_toml(
        "[rail]\ndock = \"Bottom\"\n[[accounts]]\nid = \"a\"\nprovider = \"Claude\"\ninitial = \"A\"\nsource = \"Official-Then-Unofficial\"\n",
    )
    .unwrap();
    assert_eq!(c.accounts[0].provider, Provider::Claude);
    assert_eq!(c.rail.dock, burndeck_core::config::Dock::Bottom);
    assert_eq!(
        c.accounts[0].source,
        burndeck_core::model::SourcePref::OfficialThenUnofficial
    );

    let err =
        Config::from_toml("[[accounts]]\nid = \"a\"\nprovider = \"copilot\"\ninitial = \"A\"\n")
            .unwrap_err()
            .to_string();
    assert!(
        err.contains("copilot") && err.contains("\"claude\""),
        "{err}"
    );
    assert!(err.contains("쓸 수 없는 값"), "{err}");
}

#[test]
fn lenient_load_skips_only_the_broken_parts() {
    let text = r#"
        [general]
        poll_minutes = 0
        [rail]
        dock = "floating"
        ghost = true
        [[accounts]]
        id = "claude-a"
        provider = "claude"
        initial = "A"
        [[accounts]]
        id = "copilot"
        provider = "copilot"
        initial = "Co"
        [[accounts]]
        id = "grok"
        provider = "grok"
        initial = "Gk"
        source = "auto"
        [[accounts]]
        id = "claude-a"
        provider = "claude"
        initial = "B"
        [[accounts]]
        id = "codex"
        provider = "codex"
        initial = ""
        label = "Codex"
        [[accounts]]
        id = "gemini"
        provider = "gemini"
        initial = "개"
        poll_minutes = 99999
    "#;
    assert!(
        Config::from_toml(text).is_err(),
        "strict load still refuses"
    );
    let (c, warnings) = Config::from_toml_lenient(text).unwrap();
    c.validate().unwrap();
    assert_eq!(c.general.poll_minutes, 10);
    assert_eq!(c.rail.dock, burndeck_core::config::Dock::Top);
    assert!(c.rail.ghost, "the rest of [rail] is kept");
    let ids: Vec<&str> = c.accounts.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, ["claude-a", "grok", "codex", "gemini"]);
    assert_eq!(c.accounts[0].initial, "A");
    assert_eq!(
        c.accounts[1].source,
        burndeck_core::model::SourcePref::Official,
        "an unknown source falls back to the default, never to unofficial"
    );
    assert_eq!(c.accounts[2].initial, "Co", "initial taken from the label");
    assert_eq!(c.accounts[3].poll_minutes, None);
    let all = warnings.join("\n");
    assert_eq!(warnings.len(), 7, "{all}");
    for needle in [
        "poll_minutes = 0",
        "floating",
        "copilot",
        "auto",
        "중복",
        "initial",
        "99999",
    ] {
        assert!(all.contains(needle), "{needle}: {all}");
    }

    // A clean file gives no warnings and the same result as the strict load.
    let example = burndeck_core::config::EXAMPLE_CONFIG;
    let (c, warnings) = Config::from_toml_lenient(example).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(c, Config::from_toml(example).unwrap());
    // Only broken TOML syntax is fatal.
    assert!(Config::from_toml_lenient("[general\n").is_err());
}

#[test]
fn state_files_from_a_newer_build_or_a_crash_do_not_fail_the_load() {
    let s: AccountState = serde_json::from_str(
        r#"{"id":"a",
            "last_reading":{"source":"official","method":"x","as_of":1797484800,
              "windows":[{"kind":"daily","label":"일간","used":0.5}]},
            "last_error":{"class":"quota","detail":"x"}}"#,
    )
    .unwrap();
    assert_eq!(
        s.last_error.as_ref().unwrap().class,
        FetchErrorClass::Unknown
    );
    assert_eq!(
        s.last_reading.as_ref().unwrap().windows[0].kind,
        WindowKind::Other
    );

    let dir = TempDir::new("state");
    let path = dir.0.join("a.json");
    assert_eq!(store::load_state_or_new(&path, "a"), AccountState::new("a"));
    for junk in [
        &b""[..],
        b"\0\0\0\0",
        b"{ not json",
        br#"{"id":"a","last_reading":{"source":"statusline"}}"#,
    ] {
        std::fs::write(&path, junk).unwrap();
        assert_eq!(store::load_state_or_new(&path, "a"), AccountState::new("a"));
    }
    // A byte-order mark is not damage.
    let mut good = AccountState::new("a");
    good.apply(Ok(reading(M, vec![weekly(38.0, 28)])), now());
    let mut bytes = "\u{feff}".as_bytes().to_vec();
    bytes.extend_from_slice(&serde_json::to_vec(&good).unwrap());
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(store::load_state(&path).unwrap(), Some(good.clone()));
    // A file that belongs to another id is not adopted.
    assert_eq!(store::load_state_or_new(&path, "b"), AccountState::new("b"));
    assert_eq!(store::load_state_or_new(&path, "a"), good);
}

// --- what the UI needs is on the board --------------------------------------

#[test]
fn board_says_why_an_account_has_no_data() {
    let c = config(&["none", "net", "parse", "unsup", "expired", "signin", "odd"]);
    let failed = |id: &str, e: FetchError| {
        let mut s = AccountState::new(id);
        s.apply(Err(e), now() - M);
        s
    };
    let b = board(
        &c,
        &[
            failed("net", FetchError::network("timeout")),
            failed("parse", FetchError::parse("shape")),
            failed("unsup", FetchError::unsupported("no cli")),
            failed("expired", FetchError::expired("token")),
            failed("signin", FetchError::sign_in("none")),
            failed("odd", FetchError::unknown("?")),
        ],
    );
    let row = |id: &str| {
        let a = b.account(id).unwrap();
        (
            a.trust,
            a.caption.as_str(),
            a.status.as_str(),
            a.excluded_reason.as_deref().unwrap(),
        )
    };
    assert_eq!(row("none"), (Trust::Unknown, "미확인", "미확인", "미확인"));
    assert_eq!(
        row("net"),
        (Trust::Unknown, "연결 실패", "연결 실패", "연결 실패")
    );
    assert_eq!(
        row("parse"),
        (Trust::Unknown, "형식 오류", "형식 오류", "형식 오류")
    );
    assert_eq!(
        row("unsup"),
        (Trust::Unknown, "지원 안 됨", "지원 안 됨", "지원 안 됨")
    );
    assert_eq!(
        row("expired"),
        (Trust::SignIn, "토큰 만료", "토큰 만료", "토큰 만료")
    );
    assert_eq!(
        row("signin"),
        (Trust::SignIn, "로그인 필요", "로그인 필요", "로그인 필요")
    );
    assert_eq!(row("odd"), (Trust::Unknown, "오류", "오류", "오류"));
    assert_eq!(b.account("none").unwrap().error_note, None);
    assert_eq!(b.account("net").unwrap().last_attempt, Some(now() - M));
    assert_eq!(b.account("net").unwrap().last_success, None);
    assert_eq!(b.last_updated, None);
    assert_eq!(fmt::updated_line(None, None, &KST), None);
}

#[test]
fn board_carries_refresh_times_age_and_not_started() {
    let c = config(&["a", "b", "gone"]);
    let mut a = state(
        "a",
        6 * M,
        vec![
            weekly(38.0, 28),
            UsageWindow::from_percent("5시간", Some(300), 0.0),
        ],
    );
    a.apply(Err(FetchError::network("x")), now() - 2 * M);
    let b_state = state("b", 9 * H, vec![weekly(10.0, 50)]);
    // The login was revoked after the last good reading.
    let mut gone = state("gone", 5 * M, vec![weekly(10.0, 50)]);
    gone.apply(Err(FetchError::sign_in("401")), now() - M);
    let b = board(&c, &[a, b_state, gone]);

    let a = b.account("a").unwrap();
    assert_eq!(a.last_attempt, Some(now() - 2 * M));
    assert_eq!(a.last_success, Some(now() - 6 * M));
    assert_eq!(a.age.as_deref(), Some("6분 전"));
    assert!(a.short.as_ref().unwrap().not_started);
    assert!(!a.long.as_ref().unwrap().not_started);
    assert_eq!(b.account("b").unwrap().age.as_deref(), Some("9시간 전"));
    assert_eq!(b.last_updated, Some(now() - 5 * M));
    assert_eq!(
        fmt::updated_line(b.last_updated, Some(now() + 6 * M), &KST).as_deref(),
        Some("마지막 갱신 14:15 · 다음 14:26")
    );
    assert_eq!(
        fmt::updated_line(b.last_updated, None, &KST).as_deref(),
        Some("마지막 갱신 14:15")
    );

    // Amber and the forecast are for accounts whose numbers count.
    let gone = b.account("gone").unwrap();
    assert_eq!(gone.trust, Trust::SignIn);
    assert_eq!(gone.long.as_ref().unwrap().used, Some(0.10), "dashed ring");
    assert!(gone.pace.is_some());
    assert_eq!(gone.band, None);
    assert_eq!(gone.forecast, None);
    assert_eq!(a.band, Some(Band::Surplus));
    assert!(a.forecast.is_some());
}

// --- FetchError.detail never carries a secret into the state file -----------

#[test]
fn fetch_error_detail_is_scrubbed_on_every_path() {
    let token = format!("sk-ant-oat01-{}", "aB3_dE6-hI9".repeat(9));
    let e = FetchError::network(format!("401 Bearer {token} for someone@example.com"));
    assert!(!e.detail.contains(&token[..24]), "{}", e.detail);
    assert!(!e.detail.contains('@'), "{}", e.detail);
    assert!(e.detail.starts_with("401 Bearer "), "{}", e.detail);
    // Ordinary diagnostics pass through untouched.
    for plain in [
        "HTTP 429",
        "exit code 1",
        "timeout after 20s",
        "agy usage: no buckets",
        "응답에 rate_limits 없음",
    ] {
        assert_eq!(FetchError::parse(plain).detail, plain);
    }

    // Literal construction and deserialisation are scrubbed when the error
    // enters the state.
    let raw = FetchError {
        class: FetchErrorClass::Network,
        detail: format!("Authorization: {token}"),
    };
    let mut s = AccountState::new("a");
    s.apply(Err(raw), now());
    let saved = serde_json::to_string(&s).unwrap();
    assert!(!saved.contains(&token[..24]));
    let b = board(&config(&["a"]), &[s]);
    assert!(!serde_json::to_string(&b).unwrap().contains(&token[..24]));

    let long = "x ".repeat(5_000);
    let text = format!(r#"{{"class":"network","detail":"{long} {token}"}}"#);
    let e: FetchError = serde_json::from_str(&text).unwrap();
    assert!(e.detail.chars().count() <= FetchError::MAX_DETAIL_CHARS);
    let text = format!(r#"{{"class":"network","detail":"{token}"}}"#);
    let e: FetchError = serde_json::from_str(&text).unwrap();
    assert!(!e.detail.contains(&token[..24]));
}
