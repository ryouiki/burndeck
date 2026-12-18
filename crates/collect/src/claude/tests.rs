//! Tests of the Claude collectors: the statusline cases ported from
//! `probes/claude-official/test-statusline.mjs`, the parsers over every
//! fixture, and the collectors behind their seams. No CLI, no network, no
//! real home; the three live checks at the end are `#[ignore]`.

use super::*;
use burndeck_core::model::{SourcePref, WindowKind};
use burndeck_core::time::{parse_iso8601, to_iso8601};
use serde_json::json;
use std::cell::Cell;
use std::fs;

const STDIN: &str = include_str!("../../tests/fixtures/claude.statusline-stdin.documented.json");
const USAGE_STREAM: &str =
    include_str!("../../tests/fixtures/claude.usage-report.documented.ndjson");
const USAGE_EVENT: &str = include_str!("../../tests/fixtures/claude.usage-report.documented.json");
const LOGGED_OUT: &str =
    include_str!("../../tests/fixtures/claude.usage-headless.loggedout.redacted.json");
const RATE_LIMIT_EVENT: &str =
    include_str!("../../tests/fixtures/claude.rate-limit-event.documented.ndjson");
const CACHED: &str =
    include_str!("../../tests/fixtures/claude.cached-usage-utilization.redacted.json");
const AUTH_STATUS: &str = include_str!("../../tests/fixtures/claude.auth-status.redacted.json");
const OAUTH_CACHE_SHAPE: &str =
    include_str!("../../tests/fixtures/claude.oauth-usage.cli-cache-shape.redacted.json");
const OAUTH_SYNTHETIC: &str =
    include_str!("../../tests/fixtures/claude.oauth-usage.synthetic-200.json");
const OAUTH_EXPIRED_401: &str =
    include_str!("../../tests/fixtures/claude.oauth-usage.expired-401.redacted.json");
const OAUTH_INVALID_401: &str =
    include_str!("../../tests/fixtures/claude.oauth-usage.invalid-token-401.redacted.json");

const NOW: EpochSecs = 1_797_526_800; // 2026-12-17T17:00:00Z
const R5: EpochSecs = NOW + 3 * HOUR + 120; // the 5 h window resets in about 3 h
const R7: EpochSecs = NOW + 4 * DAY + 600; // the weekly window in about 4 days

/// Obviously fake; only its absence from every error is asserted.
const FAKE_TOKEN: &str = "fake-access-token-0123456789abcdef";

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn iso(text: &str) -> EpochSecs {
    parse_iso8601(text).unwrap()
}

/// A temporary data directory and home.
struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bd-claude-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
    fn home(&self) -> PathBuf {
        self.0.join("home")
    }
    fn ctx(&self) -> Ctx {
        self.ctx_at(NOW)
    }
    fn ctx_at(&self, now: EpochSecs) -> Ctx {
        Ctx::new(now, self.data(), self.home(), |_| None)
    }
    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }
    /// A stored login in `home/<dir>` whose token expires at `expires`.
    fn credentials(&self, dir: &str, expires: Option<EpochSecs>, scopes: &[&str]) {
        self.write(
            &format!("home/{dir}/.credentials.json"),
            &json!({
                "claudeAiOauth": {
                    "accessToken": FAKE_TOKEN,
                    "refreshToken": "fake-refresh-token",
                    "expiresAt": expires.map(|t| t * 1000),
                    "scopes": scopes,
                    "subscriptionType": "max",
                    "rateLimitTier": "default_claude_max_5x",
                    "accountUuid": "00000000-0000-0000-0000-000000000000"
                },
                "trustedDeviceToken": "fake-device-token"
            })
            .to_string(),
        );
    }
    fn snapshot_bytes(&self, id: &str) -> Vec<u8> {
        fs::read(snapshot_path(&self.data(), id)).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A statusline stdin document built from the documented sample, the way
/// `probes/claude-official/test-statusline.mjs` builds it.
fn doc(session: &str, api_ms: u64, limits: Option<Value>) -> String {
    let mut d = fixture(STDIN);
    let object = d.as_object_mut().unwrap();
    object.remove("_note");
    object.remove("_observed");
    object.insert("session_id".to_string(), json!(session));
    match limits {
        Some(limits) => object.insert("rate_limits".to_string(), limits),
        None => object.remove("rate_limits"),
    };
    d["cost"]["total_api_duration_ms"] = json!(api_ms);
    d.to_string()
}

fn both(p5: f64, r5: EpochSecs, p7: f64, r7: EpochSecs) -> Option<Value> {
    Some(json!({
        "five_hour": { "used_percentage": p5, "resets_at": r5 },
        "seven_day": { "used_percentage": p7, "resets_at": r7 }
    }))
}

fn five(p5: f64, r5: EpochSecs) -> Option<Value> {
    Some(json!({ "five_hour": { "used_percentage": p5, "resets_at": r5 } }))
}

/// Used percent of the window of that length, to one decimal.
fn percent(reading: &Reading, minutes: u32) -> Option<f64> {
    reading
        .windows
        .iter()
        .find(|w| w.window_minutes == Some(minutes))
        .and_then(|w| w.used)
        .map(|u| (u * 1000.0).round() / 10.0)
}

fn stored(t: &Temp, id: &str) -> Reading {
    store::load_reading(&snapshot_path(&t.data(), id))
        .unwrap()
        .unwrap()
}

/// A Claude account with `active_refresh` explicitly off, so a test never
/// starts the real CLI unless it opts in. (The provider default is on.)
fn account(id: &str) -> AccountConfig {
    let mut a = AccountConfig::new(id, Provider::Claude, "", "");
    a.active_refresh = Some(false);
    a
}

#[test]
fn claude_accounts_refresh_actively_by_default() {
    let a = AccountConfig::new("claude-a", Provider::Claude, "", "");
    assert!(a.active_refresh());
}

// ---- statusline: the cases of test-statusline.mjs --------------------------

#[test]
fn statusline_capture_follows_the_probe_scenarios() {
    let t = Temp::new("scenarios");
    let id = "acct-test";

    // 1. the reader before any snapshot exists
    let e = read_snapshot("nobody", &t.data()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unknown);
    assert_eq!(e.detail, NO_SNAPSHOT_DETAIL);

    // 2. session start: stdin has no rate_limits yet
    let c = statusline_capture(id, &doc("sess-A", 2300, None), &t.ctx());
    assert_eq!(c.text, "[Opus]", "prints the model only");
    assert!(c.written, "a placeholder snapshot is written");
    assert!(stored(&t, id).windows.is_empty());
    let e = read_snapshot(id, &t.data()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NO_RATE_LIMITS_DETAIL);

    // 3. first API response: both windows
    let first = doc("sess-A", 2300, both(23.5, R5, 41.2, R7));
    let c = statusline_capture(id, &first, &t.ctx());
    assert_eq!(c.text, "[Opus] 5시간 24% (3시간 2분) | 주간 41% (4일)");
    assert!(c.written);
    let s = stored(&t, id);
    assert_eq!(percent(&s, 300), Some(23.5));
    assert_eq!(s.windows[1].resets_at, Some(R7));
    for file in fs::read_dir(snapshot_dir(&t.data())).unwrap() {
        let content = fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!content.contains("sess-A"), "no raw session id on disk");
        assert!(!content.contains("<path>"), "no working directory on disk");
        assert!(!content.contains("Opus"), "no model on disk");
    }
    let r = read_snapshot(id, &t.data()).unwrap();
    assert_eq!(r.source, SourceKind::Official);
    assert_eq!(r.method, "statusline");
    assert_eq!(r.as_of, NOW, "as_of is the capture time");
    assert_eq!(r.windows.len(), 2);
    assert_eq!(
        (r.windows[0].kind, r.windows[0].window_minutes),
        (WindowKind::Short, Some(300)),
        "classified by duration"
    );
    assert_eq!(
        (r.windows[1].kind, r.windows[1].window_minutes),
        (WindowKind::Long, Some(10_080))
    );
    assert_eq!(r.windows[0].label, "5시간");
    assert_eq!(r.windows[1].label, "주간");
    assert_eq!(r.windows[0].resets_at, Some(R5), "epoch seconds kept");
    assert_eq!(r.windows[0].scope, None);

    // 4. same session, non-API re-render (vim / permission toggle): nothing
    //    changes on disk
    let before = t.snapshot_bytes(id);
    let side_before = fs::read(side_path(&t.data(), id, "capture")).unwrap();
    let c = statusline_capture(id, &first, &t.ctx_at(NOW + 60));
    assert!(!c.written);
    assert_eq!(t.snapshot_bytes(id), before, "file untouched");
    assert_eq!(
        fs::read(side_path(&t.data(), id, "capture")).unwrap(),
        side_before
    );
    assert_eq!(
        c.text, "[Opus] 5시간 24% (3시간 1분) | 주간 41% (4일)",
        "the text still comes from the snapshot, counted down"
    );

    // 5. new API response in the same session: values move
    let c = statusline_capture(
        id,
        &doc("sess-A", 9100, both(31.0, R5, 43.0, R7)),
        &t.ctx_at(NOW + 70),
    );
    assert!(c.written);
    let s = stored(&t, id);
    assert_eq!(
        (percent(&s, 300), percent(&s, 10_080)),
        (Some(31.0), Some(43.0))
    );
    assert_eq!(s.as_of, NOW + 70);

    // 6. an old idle session of the same account re-renders with stale
    //    (lower) numbers. Its first sighting counts as fresh (it could be a
    //    brand-new session) and is accepted once ...
    let stale = doc("sess-OLD", 500, both(5.0, R5, 30.0, R7));
    statusline_capture(id, &stale, &t.ctx_at(NOW + 80));
    statusline_capture(
        id,
        &doc("sess-A", 12_000, both(33.0, R5, 44.0, R7)),
        &t.ctx_at(NOW + 90),
    );
    // ... but from now on its unchanged API time marks it as not fresh.
    let c = statusline_capture(id, &stale, &t.ctx_at(NOW + 100));
    assert!(!c.written);
    let s = stored(&t, id);
    assert_eq!(
        (percent(&s, 300), percent(&s, 10_080)),
        (Some(33.0), Some(44.0)),
        "stale re-render ignored"
    );
    assert!(
        c.text.starts_with("[Opus] 5시간 33%"),
        "even the idle session's status line shows the newest numbers"
    );

    // 7. the stale session still points at the PREVIOUS 5 h window
    statusline_capture(
        id,
        &doc("sess-OLD", 500, five(99.0, R5 - 5 * HOUR)),
        &t.ctx_at(NOW + 110),
    );
    assert_eq!(
        percent(&stored(&t, id), 300),
        Some(33.0),
        "older window ignored"
    );
    // ... and so does a session that is seen for the first time.
    statusline_capture(
        id,
        &doc("sess-NEW", 1, five(98.0, NOW - 60)),
        &t.ctx_at(NOW + 115),
    );
    assert_eq!(percent(&stored(&t, id), 300), Some(33.0));

    // 8. only one window present: the other one is kept
    statusline_capture(
        id,
        &doc("sess-A", 15_000, five(40.0, R5)),
        &t.ctx_at(NOW + 120),
    );
    let s = stored(&t, id);
    assert_eq!(
        (percent(&s, 300), percent(&s, 10_080)),
        (Some(40.0), Some(44.0))
    );

    // 9. a new 5 h window (reset time moved forward) with a lower
    //    percentage, from the session that is not fresh
    statusline_capture(
        id,
        &doc("sess-OLD", 500, five(2.0, R5 + 5 * HOUR)),
        &t.ctx_at(NOW + 130),
    );
    let s = stored(&t, id);
    assert_eq!(percent(&s, 300), Some(2.0), "the later window wins");
    assert_eq!(s.windows[0].resets_at, Some(R5 + 5 * HOUR));
    assert_eq!(s.as_of, NOW + 130);

    // Same window, not fresh, but usage went up: taken.
    statusline_capture(
        id,
        &doc("sess-OLD", 500, five(3.0, R5 + 5 * HOUR)),
        &t.ctx_at(NOW + 140),
    );
    assert_eq!(percent(&stored(&t, id), 300), Some(3.0));

    // 11. the reader after the stored reset time has passed: the values are
    //     passed on as captured, and core treats the window as rolled over
    //     (estimated), never as a measured 0.
    let later = R5 + 11 * HOUR;
    let r = read_snapshot(id, &t.data()).unwrap();
    assert_eq!(r.as_of, NOW + 140);
    let short = normalize::effective(&r.windows[0], r.as_of, later);
    assert!(short.estimated && short.resets_at.is_none());
    let long = normalize::effective(&r.windows[1], r.as_of, later);
    assert!(!long.estimated, "weekly untouched");
    assert_eq!(long.used.map(|u| (u * 100.0).round()), Some(44.0));

    // 14. garbage / empty stdin never breaks the status line
    for garbage in ["not json at all", "", "[1,2]", "\u{feff}", "{\"model\":7}x"] {
        let c = statusline_capture(id, garbage, &t.ctx_at(NOW + 150));
        assert_eq!(c.text, "[Claude]");
        assert!(!c.written);
    }
    assert_eq!(
        percent(&stored(&t, id), 10_080),
        Some(44.0),
        "snapshot survived"
    );

    // 17. no temporary files left behind
    for file in fs::read_dir(snapshot_dir(&t.data())).unwrap() {
        let name = file.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".tmp"), "{name}");
    }
}

#[test]
fn statusline_spend_limit_becomes_a_scoped_monthly_window() {
    // 10. gateway spend_limit passthrough
    let t = Temp::new("spend");
    let limits = json!({ "spend_limit": {
        "used_percentage": 62.8, "resets_at": NOW + 9 * DAY,
        "used_usd": 314.12, "limit_usd": 500, "period": "monthly"
    }});
    let c = statusline_capture("acct-gw", &doc("s", 20_000, Some(limits)), &t.ctx());
    assert_eq!(c.text, "[Opus] 지출 한도 63% (9일)");
    let r = read_snapshot("acct-gw", &t.data()).unwrap();
    let w = &r.windows[0];
    assert_eq!(w.kind, WindowKind::Long, "monthly, from `period`");
    assert_eq!(w.window_minutes, Some(MONTH_MIN));
    assert_eq!(percent(&r, MONTH_MIN), Some(62.8));
    assert_eq!(w.scope.as_deref(), Some(SCOPE_SPEND));
    let on_disk = fs::read_to_string(snapshot_path(&t.data(), "acct-gw")).unwrap();
    assert!(
        !on_disk.contains("314.12") && !on_disk.contains("used_usd"),
        "no money amounts on disk"
    );
}

#[test]
fn statusline_drops_malformed_and_keeps_unknown_windows_apart() {
    // 15. malformed window objects are dropped
    let t = Temp::new("malformed");
    let limits = json!({
        "five_hour": null,
        "seven_day": { "used_percentage": "x", "resets_at": "y" },
        "weird": 7
    });
    let c = statusline_capture("acct-bad", &doc("s", 30_000, Some(limits)), &t.ctx());
    assert_eq!(c.text, "[Opus]");
    assert!(
        stored(&t, "acct-bad").windows.is_empty(),
        "nothing captured"
    );

    // A window name of a later Claude Code keeps its own scope.
    let input = json!({ "rate_limits": {
        "seven_day_opus": { "used_percentage": 12, "resets_at": R7 },
        "seven_day": { "used_percentage": 40, "resets_at": R7 },
        "nimbus": { "used_percentage": 7 }
    }});
    let windows = statusline_windows(&input);
    let summary: Vec<(&str, Option<u32>, Option<&str>)> = windows
        .iter()
        .map(|w| (w.label.as_str(), w.window_minutes, w.scope.as_deref()))
        .collect();
    assert_eq!(
        summary,
        [
            ("주간", Some(10_080), None),
            ("Opus 주간", Some(10_080), Some("opus")),
            ("nimbus 한도", None, Some("nimbus")),
        ]
    );
    assert!(statusline_windows(&json!({ "rate_limits": [1, 2] })).is_empty());
    assert!(statusline_windows(&json!(null)).is_empty());
}

#[test]
fn statusline_account_id_cannot_leave_the_folder() {
    // 16. label sanitising (no path escape)
    let t = Temp::new("escape");
    let c = statusline_capture(
        "..\\..\\evil/name",
        &doc("s", 100, both(11.0, R5, 12.0, R7)),
        &t.ctx(),
    );
    assert!(c.written);
    assert!(snapshot_dir(&t.data())
        .join("______evil_name.json")
        .is_file());
    let names: Vec<String> = fs::read_dir(&t.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["data"], "nothing outside the data directory");
    // An empty id still has a file name.
    assert!(snapshot_path(&t.data(), " ").ends_with("claude/default.json"));

    // 12. (`--tee` itself is the app's job.) Another account's file is
    //     independent of the first.
    let c = statusline_capture("acct-tee", &doc("s", 100, five(11.0, R5)), &t.ctx());
    assert!(c.written);
    assert_eq!(percent(&stored(&t, "acct-tee"), 300), Some(11.0));
    assert_eq!(stored(&t, "..\\..\\evil/name").windows.len(), 2);
}

#[test]
fn statusline_never_fails_when_the_snapshot_cannot_be_written() {
    let t = Temp::new("unwritable");
    // The data directory is a file: nothing can be created below it.
    t.write("data", "not a directory");
    let c = statusline_capture("a", &doc("s", 1, both(11.0, R5, 12.0, R7)), &t.ctx());
    // 13. (`--chain` itself is the app's job.) This is the text the app
    //     falls back to when the user's own statusline command fails.
    assert_eq!(c.text, "[Opus] 5시간 11% (3시간 2분) | 주간 12% (4일)");
    assert!(!c.written);
}

#[test]
fn statusline_windows_past_their_reset_are_not_carried_forward() {
    let t = Temp::new("rollover");
    statusline_capture("a", &doc("s1", 100, both(60.0, R5, 20.0, R7)), &t.ctx());

    // The 5 h window has ended. An idle session still shows it: nothing is
    // taken, the file keeps its capture time.
    let after = R5 + 600;
    let c = statusline_capture(
        "a",
        &doc("s1", 100, both(60.0, R5, 20.0, R7)),
        &t.ctx_at(after),
    );
    assert!(!c.written);
    assert_eq!(stored(&t, "a").as_of, NOW);
    assert_eq!(
        c.text, "[Opus] 주간 20% (3일 20시간)",
        "the ended window is not shown"
    );

    // A new API response reports the weekly window only (Claude Code drops
    // a window whose reset has passed). The snapshot is now dated `after`,
    // so the ended 5 h window must not be kept as if it had been confirmed.
    let weekly = json!({ "seven_day": { "used_percentage": 21, "resets_at": R7 } });
    let c = statusline_capture("a", &doc("s1", 200, Some(weekly)), &t.ctx_at(after));
    assert!(c.written);
    let s = stored(&t, "a");
    assert_eq!(s.as_of, after);
    assert_eq!(s.windows.len(), 1);
    assert_eq!(percent(&s, 10_080), Some(21.0));

    // The next response opens a new 5 h window.
    let c = statusline_capture(
        "a",
        &doc("s1", 300, both(4.0, after + 5 * HOUR, 21.5, R7)),
        &t.ctx_at(after + 60),
    );
    assert!(c.written);
    let s = stored(&t, "a");
    assert_eq!(
        (percent(&s, 300), percent(&s, 10_080)),
        (Some(4.0), Some(21.5))
    );
    assert_eq!(s.windows[0].kind, WindowKind::Short, "shortest first");
}

#[test]
fn statusline_session_bookkeeping_is_bounded() {
    let t = Temp::new("sessions");
    for i in 0..(MAX_SESSIONS as i64 + 5) {
        let c = statusline_capture(
            "a",
            &doc(&format!("session-{i}"), 10, both(10.0, R5, 10.0, R7)),
            &t.ctx_at(NOW + i),
        );
        assert!(c.written, "a first sighting is fresh");
    }
    let state: CaptureState = store::read_json(&side_path(&t.data(), "a", "capture"))
        .unwrap()
        .unwrap();
    assert_eq!(state.sessions.len(), MAX_SESSIONS);
    assert!(state.sessions.keys().all(|k| k.len() == 16));

    // Marks older than the longest window are forgotten.
    statusline_capture(
        "a",
        &doc("late", 10, both(10.0, R5 + 9 * DAY, 10.0, R7 + 9 * DAY)),
        &t.ctx_at(NOW + 9 * DAY),
    );
    let state: CaptureState = store::read_json(&side_path(&t.data(), "a", "capture"))
        .unwrap()
        .unwrap();
    assert_eq!(state.sessions.len(), 1);
}

#[test]
fn statusline_capture_is_fast() {
    // 18. latency of one call (two reads, the merge, two atomic writes).
    //     The statusline debounce is 300 ms; the probe needed 80 ms, mostly
    //     to start Node.
    let t = Temp::new("latency");
    let mut times = Vec::new();
    for i in 0..12u64 {
        let input = doc("s", 40_000 + i, both(41.0 + i as f64, R5, 44.0, R7));
        let started = std::time::Instant::now();
        let c = statusline_capture("a", &input, &t.ctx_at(NOW + i as i64));
        times.push(started.elapsed());
        assert!(c.written);
    }
    times.sort();
    println!("capture: median {:?}, max {:?}", times[6], times[11]);
    assert!(
        times[6] < Duration::from_millis(300),
        "median {:?}",
        times[6]
    );
}

#[test]
fn concurrent_captures_keep_all_windows_and_marks_and_isolate_profiles() {
    let t = Temp::new("parallel");
    let ctx = t.ctx();
    let mut a = account("same");
    std::thread::scope(|scope| {
        for i in 0..20 {
            let ctx = &ctx;
            scope.spawn(move || {
                let input=json!({"session_id":format!("s{i}"),"rate_limits":{(format!("seven_day_pool{i}")):{"used_percentage":8}}});
                assert!(statusline_capture("same",&input.to_string(),ctx).written);
            });
        }
    });
    assert_eq!(bound_snapshot(&a, &ctx).unwrap().unwrap().windows.len(), 20);
    let marks: CaptureState = store::read_json(&side_path(&ctx.data_dir, "same", "capture"))
        .unwrap()
        .unwrap();
    assert_eq!(marks.sessions.len(), 20);
    a.config_dir = Some("~/.claude-b".into());
    assert!(bound_snapshot(&a, &ctx).unwrap().is_none());
    assert!(capture_for(&a, &doc("s", 1, both(1.0, R5, 2.0, R7)), &ctx).written);
    assert_eq!(bound_snapshot(&a, &ctx).unwrap().unwrap().windows.len(), 2);
}

#[test]
fn statusline_text_edge_cases() {
    assert_eq!(statusline_text(None, None, NOW), "[Claude]");
    assert_eq!(statusline_text(Some("  "), None, NOW), "[Claude]");
    assert_eq!(
        statusline_text(Some("Fa\nble\u{1b}[31m"), None, NOW),
        "[Claude]",
        "no line break or escape character reaches the terminal"
    );
    let reading = Reading::new(SourceKind::Official, METHOD_STATUSLINE, NOW)
        .with_window(UsageWindow::from_percent("5시간", Some(300), 99.6).with_resets_at(NOW + 30))
        .with_window(UsageWindow::new("주간", Some(10_080)).with_resets_at(R7))
        .with_window(UsageWindow::from_percent("월간", Some(MONTH_MIN), 0.4));
    assert_eq!(
        statusline_text(Some("Opus"), Some(&reading), NOW),
        "[Opus] 5시간 100% (곧) | 월간 0%",
        "a window without a number is left out; one without a reset time has no countdown"
    );
}

#[test]
fn statusline_command_uses_forward_slashes() {
    assert_eq!(
        statusline_command(Path::new(r"C:\Tools\burndeck.exe"), "claude-b"),
        "C:/'Tools/burndeck.exe' statusline --account claude-b"
    );
    assert_eq!(
        statusline_command(
            Path::new(r"C:\Program Files\burndeck\burndeck.exe"),
            "claude"
        ),
        "C:/'Program Files/burndeck/burndeck.exe' statusline --account claude"
    );
}

#[test]
fn the_configured_statusline_command_is_read_per_config_folder() {
    let t = Temp::new("settings");
    t.write(
        "home/.claude/settings.json",
        r#"{ "statusLine": { "type": "command", "command": " ~/.claude/statusline.sh " } }"#,
    );
    t.write("home/.claude-b/settings.json", r#"{ "theme": "dark" }"#);
    let ctx = t.ctx();
    assert_eq!(
        configured_statusline_command(&account("claude-a"), &ctx).as_deref(),
        Some(" ~/.claude/statusline.sh ")
    );
    let mut b = account("claude-b");
    b.config_dir = Some(r"~\.claude-b".to_string());
    assert_eq!(configured_statusline_command(&b, &ctx), None);
    b.config_dir = Some(r"~\.claude-missing".to_string());
    assert_eq!(configured_statusline_command(&b, &ctx), None);
}

// ---- where things are ------------------------------------------------------

#[test]
fn the_default_account_is_not_the_default_folder_spelled_out() {
    let t = Temp::new("paths");
    let ctx = t.ctx();
    let default = account("claude-a");
    assert_eq!(config_dir(&default, &ctx), None, "no CLAUDE_CONFIG_DIR");
    assert_eq!(login_dir(&default, &ctx), t.home().join(".claude"));
    assert_eq!(
        state_file(&default, &ctx),
        t.home().join(".claude.json"),
        "next to the folder, not in it"
    );

    let mut named = account("claude-b");
    named.config_dir = Some(r"~\.claude-b".to_string());
    assert_eq!(config_dir(&named, &ctx), Some(t.home().join(".claude-b")));
    assert_eq!(
        state_file(&named, &ctx),
        t.home().join(".claude-b").join(".claude.json")
    );

    // Spelling out the default folder selects the state file inside it.
    named.config_dir = Some(r"~\.claude".to_string());
    assert_eq!(
        state_file(&named, &ctx),
        t.home().join(".claude").join(".claude.json")
    );
    named.config_dir = Some("  ".to_string());
    assert_eq!(config_dir(&named, &ctx), None);

    // CLAUDE_CONFIG_DIR of burndeck's own environment selects nothing.
    let ctx = Ctx::new(NOW, t.data(), t.home(), |k| {
        (k == "CLAUDE_CONFIG_DIR").then(|| r"C:\elsewhere".to_string())
    });
    assert_eq!(login_dir(&default, &ctx), t.home().join(".claude"));
}

#[test]
fn window_keys() {
    assert_eq!(slot_from_key("five_hour"), Some((300, None)));
    assert_eq!(slot_from_key("seven_day"), Some((10_080, None)));
    assert_eq!(
        slot_from_key("seven_day_oauth_apps"),
        Some((10_080, Some("oauth_apps".to_string())))
    );
    assert_eq!(slot_from_key("thirty_day"), Some((43_200, None)));
    assert_eq!(slot_from_key("1_hour"), Some((60, None)));
    for other in [
        "spend",
        "pace",
        "tangelo",
        "extra_usage",
        "limits",
        "0_day",
        "seven",
        "",
    ] {
        assert_eq!(slot_from_key(other), None, "{other}");
    }
}

// ---- official c: auth status -----------------------------------------------

#[test]
fn auth_status_fixture_gives_login_and_plan_without_identity() {
    let sample = fixture(AUTH_STATUS);
    let logged_in = sample["logged_in_default_config_dir"]["stdout"].to_string();
    let status = parse_auth_status(&logged_in, NOW).unwrap();
    assert_eq!(
        status,
        AuthStatus {
            logged_in: true,
            subscription: true,
            plan: Some("max 20x".to_string()),
            login_expires_at: None,
            checked_at: NOW,
        }
    );
    let kept = serde_json::to_string(&status).unwrap();
    for identity in ["<email>", "<uuid>", "<org-name>", "<path", "firstParty"] {
        assert!(logged_in.contains(identity), "the fixture holds {identity}");
        assert!(!kept.contains(identity), "{identity} must not be kept");
    }

    let logged_out = sample["logged_out_fresh_config_dir"]["stdout"].to_string();
    let status = parse_auth_status(&logged_out, NOW).unwrap();
    assert!(!status.logged_in && !status.subscription);
    assert_eq!(status.plan, None);
}

#[test]
fn auth_status_odd_outputs() {
    // A banner before the document, a plan without a tier.
    let s = parse_auth_status(
        "warning: something\n{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"subscriptionType\":\"pro\",\"loginExpiresAt\":\"2027-01-05T00:00:00Z\"}\n",
        NOW,
    )
    .unwrap();
    assert_eq!(s.plan.as_deref(), Some("pro"));
    assert_eq!(s.login_expires_at, Some(iso("2027-01-05T00:00:00Z")));
    // An API-key login is a login without plan limits.
    let s = parse_auth_status(r#"{"loggedIn":true,"authMethod":"api_key"}"#, NOW).unwrap();
    assert!(s.logged_in && !s.subscription);
    for bad in [
        "",
        "Not logged in",
        "{\"authMethod\":\"none\"}",
        "{\"loggedIn\":\"yes\"}",
        "{ torn",
    ] {
        let e = parse_auth_status(bad, NOW).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Parse, "{bad:?}");
    }
}

// ---- the usage mapper over every fixture -----------------------------------

type Row = (String, Option<u32>, Option<f64>, Option<String>);

fn summary(reading: &Reading) -> Vec<Row> {
    reading
        .windows
        .iter()
        .map(|w| {
            (
                w.label.clone(),
                w.window_minutes,
                w.used.map(|u| (u * 1000.0).round() / 10.0),
                w.scope.clone(),
            )
        })
        .collect()
}

fn row(label: &str, minutes: u32, percent: f64, scope: Option<&str>) -> Row {
    (
        label.to_string(),
        Some(minutes),
        Some(percent),
        scope.map(str::to_string),
    )
}

/// The three pools of the CLI's real cache block.
fn cached_rows() -> [Row; 3] {
    [
        row("5시간", 300, 12.5, None),
        row("주간", 10_080, 0.0, None),
        row(
            "<model display name> 주간",
            10_080,
            0.0,
            Some("<model display name>"),
        ),
    ]
}

#[test]
fn documented_usage_report_stream_maps_to_three_windows() {
    let reading = reading_from_usage_stream(USAGE_STREAM, NOW).unwrap();
    assert_eq!(reading.source, SourceKind::Official);
    assert_eq!(reading.method, "usage-cli");
    assert_eq!(reading.as_of, NOW);
    assert_eq!(reading.plan, None, "the report carries no plan");
    assert_eq!(
        summary(&reading),
        [
            row("5시간", 300, 23.0, None),
            row("주간", 10_080, 41.0, None),
            row("<model family> 주간", 10_080, 12.0, Some("<model family>")),
        ]
    );
    assert_eq!(
        reading.windows[0].resets_at,
        Some(iso("2026-12-18T03:00:00Z"))
    );
    assert_eq!(
        reading.windows[1].resets_at,
        Some(iso("2026-12-22T09:00:00Z"))
    );
    assert_eq!(reading.windows[0].kind, WindowKind::Short);
    // Core picks the un-scoped pool for the ring.
    assert_eq!(reading.long(None).unwrap().scope, None);
    assert_eq!(reading.short(None).unwrap().label, "5시간");

    // The single-event sample of the same documented shape: pretty printed
    // in the fixture, one line on the wire.
    let event = fixture(USAGE_EVENT).to_string();
    assert_eq!(reading_from_usage_stream(&event, NOW).unwrap(), reading);
}

#[test]
fn a_usage_report_in_the_real_cached_shape_is_read_the_same_way() {
    // What the CLI really stores for the same data: rows with
    // `percent_precise`, plus named windows.
    let block = fixture(CACHED)["cachedUsageUtilization"].clone();
    let cached = block["utilization"].clone();
    for report in [
        json!({ "rate_limits": cached }),
        json!({ "rate_limits": { "limits": cached["limits"] } }),
        json!({ "limits": cached["limits"] }),
        json!({ "rate_limits": block }),
    ] {
        let stream = format!(
            "{}\n{}\n",
            json!({ "type": "system", "subtype": "init", "apiKeySource": "oauth" }),
            json!({ "type": "assistant", "message": { "content": [] }, "usage_report": report })
        );
        let reading = reading_from_usage_stream(&stream, NOW).unwrap();
        assert_eq!(summary(&reading), cached_rows());
    }
}

fn logged_out_stream() -> String {
    fixture(LOGGED_OUT)["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{e}\n"))
        .collect()
}

#[test]
fn usage_stream_without_a_report_fails_soft() {
    // The real logged-out capture: exit 0, the session block only.
    let e = reading_from_usage_stream(&logged_out_stream(), NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);

    // The stream of another command (the documented rate_limit_event).
    let e = reading_from_usage_stream(RATE_LIMIT_EVENT, NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn, "apiKeySource none");

    // Logged in, but the answer has no report.
    let stream = |text: &str, report: Value| {
        let mut answer = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": text }] }
        });
        if !report.is_null() {
            answer["usage_report"] = report;
        }
        format!(
            "banner line\n{}\n{}\n{}\n",
            json!({ "type": "system", "subtype": "init", "apiKeySource": "oauth" }),
            answer,
            json!({ "type": "result", "subtype": "success", "result": text })
        )
    };
    let class = |text: &str, report: Value| {
        reading_from_usage_stream(&stream(text, report), NOW)
            .unwrap_err()
            .class
    };
    assert_eq!(
        class("Session block only", Value::Null),
        FetchErrorClass::Unsupported
    );
    assert_eq!(
        class("Not logged in · Please run /login", Value::Null),
        FetchErrorClass::SignIn
    );
    assert_eq!(
        class("Unknown command: /usage", Value::Null),
        FetchErrorClass::Unsupported
    );
    // Documented: rate_limits is null when the CLI could not get plan usage.
    let no_limits = json!({ "session": {}, "rate_limits": null });
    assert_eq!(
        class("usage", no_limits.clone()),
        FetchErrorClass::Unsupported
    );
    assert_eq!(
        class(
            "Usage is rate limited, showing the last known value",
            no_limits
        ),
        FetchErrorClass::RateLimited
    );
    // A report whose shape is not the known one.
    assert_eq!(
        class("usage", json!({ "rate_limits": { "buckets": [] } })),
        FetchErrorClass::Parse
    );
    // Recognised, but nothing reported.
    assert_eq!(
        class("usage", json!({ "rate_limits": { "limits": [] } })),
        FetchErrorClass::Unsupported
    );

    for nothing in ["", "Not logged in", "\n\n", "{ torn"] {
        let e = reading_from_usage_stream(nothing, NOW).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Parse, "{nothing:?}");
    }
    // No detail ever quotes the CLI.
    let e = reading_from_usage_stream(&stream("secret words from the CLI", Value::Null), NOW)
        .unwrap_err();
    assert!(!e.detail.contains("secret"));
}

#[test]
fn cached_usage_fixture_is_dated_by_its_fetch_time() {
    let block = fixture(CACHED)["cachedUsageUtilization"].clone();
    let reading = reading_from_cache_block(&block).unwrap();
    assert_eq!(reading.source, SourceKind::Unofficial);
    assert_eq!(reading.method, "cli-cache");
    assert_eq!(reading.as_of, 1_796_817_600, "fetchedAtMs, in seconds");
    assert_eq!(
        summary(&reading),
        cached_rows(),
        "named windows and rows describe the same three pools; `spend` is not a window"
    );
    assert_eq!(
        reading.windows[0].resets_at,
        Some(iso("2026-12-09T16:00:00Z")),
        "ISO time with microseconds"
    );
    assert_eq!(
        reading.windows[2].resets_at,
        Some(iso("2026-12-15T08:00:00Z"))
    );
    assert!(!serde_json::to_string(&reading).unwrap().contains("<uuid>"));

    // The synthetic block is eight days old: both resets have
    // passed and core shows the windows as rolled over.
    let weekly = normalize::effective(&reading.windows[1], reading.as_of, NOW);
    assert!(weekly.estimated);

    let e = reading_from_cache_block(&json!({ "utilization": block["utilization"] })).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse, "no fetch time, no date");
    let e = reading_from_cache_block(&json!({ "fetchedAtMs": 1 })).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
}

#[test]
fn oauth_usage_bodies_map_through_the_same_parser() {
    // The CLI's cached copy, assumed to be the 200 body.
    let reading = reading_from_oauth_reply(200, OAUTH_CACHE_SHAPE.as_bytes(), NOW).unwrap();
    assert_eq!(reading.source, SourceKind::Unofficial);
    assert_eq!(reading.method, "oauth-usage");
    assert_eq!(reading.as_of, NOW);
    assert_eq!(summary(&reading), cached_rows());

    // The synthetic body of the probe: rows that only partly overlap the
    // named windows, a string percentage, a malformed sibling.
    let reading = reading_from_oauth_reply(200, OAUTH_SYNTHETIC.as_bytes(), NOW).unwrap();
    assert_eq!(
        summary(&reading),
        [
            row("5시간", 300, 37.0, None),
            row("claude-opus 주간", 10_080, 80.0, Some("claude-opus")),
            row("주간", 10_080, 62.5, None),
            row("Sonnet 주간", 10_080, 12.0, Some("sonnet")),
            (
                "추가 사용".to_string(),
                None,
                Some(25.0),
                Some("extra_usage".to_string())
            ),
        ]
    );
    assert_eq!(
        reading.windows[0].resets_at,
        Some(iso("2026-12-17T20:00:00Z"))
    );
    // The ring follows the plan's own weekly window, not a model's and not
    // the extra budget.
    assert_eq!(reading.long(None).unwrap().label, "주간");
    assert_eq!(reading.short(None).unwrap().label, "5시간");
    assert_eq!(reading.windows[4].kind, WindowKind::Other);
}

#[test]
fn usage_mapper_never_invents_numbers() {
    let windows = windows_from_usage(&json!({
        "five_hour": { "utilization": null, "resets_at": null },
        "seven_day": { "utilization": "55", "resets_at": 0 },
        "seven_day_opus": { "utilization": 250, "utilization_precise": 3.0 },
        "seven_day_breakdown": { "by_model": [] },
        "limits": [
            null, 7, "x", {},
            { "kind": "weekly_all", "percent": true, "resets_at": "junk" },
            { "kind": "monthly_all", "percent": 5, "percent_precise": 4.6 },
            { "kind": "weekly_scoped", "percent": 9, "scope": { "model": null, "surface": null } },
            { "kind": "nimbus", "percent": 1 }
        ],
        "extra_usage": { "is_enabled": true, "used_credits": 10, "monthly_limit": 0 },
        "spend": { "percent": 99, "enabled": true }
    }))
    .unwrap();
    type Brief<'a> = (&'a str, Option<u32>, Option<f64>, Option<&'a str>);
    let summary: Vec<Brief> = windows
        .iter()
        .map(|w| {
            (
                w.label.as_str(),
                w.window_minutes,
                w.used.map(|u| (u * 1000.0).round() / 10.0),
                w.scope.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("월간", Some(43_200), Some(4.6), None),
            ("모델별 주간", Some(10_080), Some(9.0), Some("scoped")),
            ("nimbus 한도", None, Some(1.0), Some("nimbus")),
            ("5시간", Some(300), None, None),
            ("주간", Some(10_080), None, None),
            ("Opus 주간", Some(10_080), Some(100.0), Some("opus")),
            ("추가 사용", None, None, Some("extra_usage")),
        ],
        "a not-started window has no number; a string is not a number; a precise value that \
         disagrees is ignored and 250 % is clamped; `spend` is not a window"
    );
    assert!(windows.iter().all(|w| w.resets_at.is_none()));

    // Unknown shapes are not "no usage".
    for unknown in [
        json!({}),
        json!({ "type": "error" }),
        json!([]),
        json!(null),
        json!("x"),
    ] {
        assert_eq!(windows_from_usage(&unknown), None, "{unknown}");
    }
    // Known shape, nothing in it.
    assert_eq!(
        windows_from_usage(&json!({ "five_hour": null, "seven_day": null })),
        Some(Vec::new())
    );
    let e = reading_from_oauth_reply(200, br#"{"five_hour":null}"#, NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    let e = reading_from_oauth_reply(200, br#"{"hello":1}"#, NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
    let e = reading_from_oauth_reply(200, b"<html>", NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
}

#[test]
fn the_two_recorded_401_bodies_are_told_apart() {
    let body = |sample: &str| fixture(sample)["body"].to_string().into_bytes();
    assert_eq!(fixture(OAUTH_EXPIRED_401)["status"], 401);
    assert_eq!(fixture(OAUTH_INVALID_401)["status"], 401);

    let e = reading_from_oauth_reply(401, &body(OAUTH_EXPIRED_401), NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);
    assert!(
        !e.detail.contains("Re-authenticate"),
        "no server text in the detail"
    );

    let e = reading_from_oauth_reply(401, &body(OAUTH_INVALID_401), NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert_eq!(e.detail, "HTTP 401");

    // A 401 this build cannot read is a sign-in problem, never a number.
    let e = reading_from_oauth_reply(401, b"", NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
}

#[test]
fn other_http_statuses() {
    let class = |status: u16| {
        reading_from_oauth_reply(status, br#"{"five_hour":{"utilization":1}}"#, NOW)
            .unwrap_err()
            .class
    };
    assert_eq!(class(429), FetchErrorClass::RateLimited);
    assert_eq!(class(403), FetchErrorClass::Unsupported);
    assert_eq!(class(404), FetchErrorClass::Unsupported);
    assert_eq!(class(302), FetchErrorClass::Unknown);
    assert_eq!(class(500), FetchErrorClass::Network);
    assert_eq!(class(503), FetchErrorClass::Network);
    assert_eq!(class(418), FetchErrorClass::Unknown);
    assert_eq!(
        class(204),
        FetchErrorClass::Unknown,
        "only 200 carries numbers"
    );
}

// ---- official collector ----------------------------------------------------

fn never(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
    panic!("the CLI must not be started");
}

fn cli_reading(now: EpochSecs) -> Reading {
    Reading::new(SourceKind::Official, METHOD_USAGE_CLI, now)
        .with_window(UsageWindow::from_percent("주간", Some(10_080), 77.0).with_resets_at(R7))
}

#[test]
fn official_reads_the_snapshot_and_nothing_else_by_default() {
    let t = Temp::new("official");
    let a = account("claude-a");

    let e = official_with(&a, &t.ctx(), &never).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unknown);
    assert_eq!(
        e.detail, NO_SNAPSHOT_DETAIL,
        "the detail survives scrubbing"
    );
    // The real entry point, too: with active_refresh off it starts nothing.
    assert_eq!(
        official(&a, &t.ctx()).unwrap_err().detail,
        NO_SNAPSHOT_DETAIL
    );

    statusline_capture("claude-a", &doc("s", 1, both(52.0, R5, 44.0, R7)), &t.ctx());
    // Read hours later: as_of stays the capture time.
    let reading = official_with(&a, &t.ctx_at(NOW + 9 * HOUR), &never).unwrap();
    assert_eq!(reading.as_of, NOW);
    assert_eq!(reading.method, "statusline");
    assert_eq!(reading.plan, None);
    assert_eq!(percent(&reading, 300), Some(52.0), "passed on as captured");

    // Another account's snapshot is not this account's.
    let e = official_with(&account("claude-b"), &t.ctx(), &never).unwrap_err();
    assert_eq!(e.detail, NO_SNAPSHOT_DETAIL);

    // A damaged file is a parse error, not "no snapshot".
    fs::write(snapshot_path(&t.data(), "claude-a"), "{ torn").unwrap();
    let e = official_with(&a, &t.ctx(), &never).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
}

#[test]
fn official_uses_the_kept_auth_status_for_plan_and_sign_in() {
    let t = Temp::new("auth");
    let a = account("claude-a");
    let keep = |id: &str, status: AuthStatus| {
        let state = CliState {
            fingerprint: Some(t.ctx().fingerprint(&a)),
            auth: Some(status),
            usage_rate_limited_at: None,
        };
        save_cli_state(id, &t.data(), &state);
    };
    let status = |logged_in: bool, checked_at: EpochSecs| AuthStatus {
        logged_in,
        subscription: logged_in,
        plan: logged_in.then(|| "max 5x".to_string()),
        login_expires_at: None,
        checked_at,
    };
    statusline_capture("claude-a", &doc("s", 1, both(52.0, R5, 44.0, R7)), &t.ctx());

    keep("claude-a", status(true, NOW - 600));
    assert_eq!(
        stored_auth_status("claude-a", &t.data()),
        Some(status(true, NOW - 600))
    );
    let reading = official_with(&a, &t.ctx(), &never).unwrap();
    assert_eq!(reading.plan.as_deref(), Some("max 5x"));
    assert!(
        !String::from_utf8(t.snapshot_bytes("claude-a"))
            .unwrap()
            .contains("max"),
        "the snapshot file itself is not touched by a read"
    );

    // Logged out after the capture: old numbers are not shown as current.
    keep("claude-a", status(false, NOW + 60));
    let e = official_with(&a, &t.ctx_at(NOW + 120), &never).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);

    // ... until a session of a new login is captured.
    statusline_capture(
        "claude-a",
        &doc("s2", 1, both(1.0, R5, 45.0, R7)),
        &t.ctx_at(NOW + 300),
    );
    let reading = official_with(&a, &t.ctx_at(NOW + 400), &never).unwrap();
    assert_eq!(reading.as_of, NOW + 300);
    assert_eq!(
        reading.plan, None,
        "the plan of a login that is gone is not reused"
    );

    // Logged out and never captured.
    keep("claude-c", status(false, NOW));
    let e = official_with(&account("claude-c"), &t.ctx(), &never).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
}

#[test]
fn active_refresh_runs_only_when_allowed_and_the_snapshot_is_old() {
    let t = Temp::new("active");
    let mut a = account("claude-a");
    a.poll_minutes = Some(10);
    statusline_capture("claude-a", &doc("s", 1, both(52.0, R5, 44.0, R7)), &t.ctx());
    let calls = Cell::new(0);
    let cli = |_: &AccountConfig, ctx: &Ctx| {
        calls.set(calls.get() + 1);
        Ok(cli_reading(ctx.now))
    };
    let old = NOW + 11 * MINUTE;

    // Not allowed: the old snapshot is the answer.
    let reading = official_with(&a, &t.ctx_at(old), &cli).unwrap();
    assert_eq!((reading.method.as_str(), calls.get()), ("statusline", 0));

    a.active_refresh = Some(true);
    // Allowed, but the snapshot is within the poll interval.
    let reading = official_with(&a, &t.ctx_at(NOW + 10 * MINUTE), &cli).unwrap();
    assert_eq!((reading.method.as_str(), calls.get()), ("statusline", 0));

    // Older than the poll interval: ask the CLI, keep the newer one.
    let reading = official_with(&a, &t.ctx_at(old), &cli).unwrap();
    assert_eq!((reading.method.as_str(), calls.get()), ("usage-cli", 1));
    assert_eq!(reading.as_of, old);
    assert_eq!(percent(&reading, 10_080), Some(77.0));

    // The default interval applies when the account sets none.
    a.poll_minutes = None;
    official_with(&a, &t.ctx_at(NOW + 10 * MINUTE), &cli).unwrap();
    assert_eq!(calls.get(), 1);
    official_with(&a, &t.ctx_at(NOW + 10 * MINUTE + 1), &cli).unwrap();
    assert_eq!(calls.get(), 2);

    // A CLI answer that is somehow older than the snapshot loses.
    let stale_cli = |_: &AccountConfig, _: &Ctx| Ok(cli_reading(NOW - 60));
    let reading = official_with(&a, &t.ctx_at(old), &stale_cli).unwrap();
    assert_eq!(reading.method, "statusline");

    // An answer without numbers does not replace a snapshot with numbers.
    let empty = |_: &AccountConfig, ctx: &Ctx| {
        Ok(
            Reading::new(SourceKind::Official, METHOD_USAGE_CLI, ctx.now)
                .with_window(UsageWindow::new("주간", Some(10_080))),
        )
    };
    let reading = official_with(&a, &t.ctx_at(old), &empty).unwrap();
    assert_eq!(reading.method, "statusline");

    // No snapshot at all: the CLI answer is the reading.
    let mut b = account("claude-b");
    b.active_refresh = Some(true);
    let reading = official_with(&b, &t.ctx(), &cli).unwrap();
    assert_eq!(reading.method, "usage-cli");
}

#[test]
fn active_refresh_failures_fall_back_to_the_snapshot() {
    let t = Temp::new("active-fail");
    let mut a = account("claude-a");
    a.active_refresh = Some(true);
    let mut b = account("claude-b");
    b.active_refresh = Some(true);
    statusline_capture("claude-a", &doc("s", 1, both(52.0, R5, 44.0, R7)), &t.ctx());
    let old = t.ctx_at(NOW + HOUR);
    let failing = |class: FetchErrorClass| {
        move |_: &AccountConfig, _: &Ctx| Err(FetchError::new(class, "from the CLI"))
    };

    for class in [
        FetchErrorClass::Network,
        FetchErrorClass::Parse,
        FetchErrorClass::Unsupported,
        FetchErrorClass::Unknown,
    ] {
        let reading = official_with(&a, &old, &failing(class)).unwrap();
        assert_eq!(reading.method, "statusline", "{class:?}");
        // Without a snapshot the CLI's own error is the answer.
        let e = official_with(&b, &old, &failing(class)).unwrap_err();
        assert_eq!(e.class, class);
    }
    // "Not logged in" says more than an old number.
    for class in [FetchErrorClass::SignIn, FetchErrorClass::Expired] {
        let e = official_with(&a, &old, &failing(class)).unwrap_err();
        assert_eq!(e.class, class);
    }
}

#[test]
fn a_rate_limited_usage_command_is_left_alone_for_an_hour() {
    let t = Temp::new("backoff");
    let mut a = account("claude-a");
    a.active_refresh = Some(true);
    let mut b = account("claude-b");
    b.active_refresh = Some(true);
    statusline_capture("claude-a", &doc("s", 1, both(52.0, R5, 44.0, R7)), &t.ctx());
    let calls = Cell::new(0);
    let limited = |_: &AccountConfig, _: &Ctx| {
        calls.set(calls.get() + 1);
        Err(FetchError::rate_limited("from the CLI"))
    };
    let start = NOW + HOUR;

    let reading = official_with(&a, &t.ctx_at(start), &limited).unwrap();
    assert_eq!((reading.method.as_str(), calls.get()), ("statusline", 1));
    // The next polls do not start the CLI.
    for minutes in [10, 30, 59] {
        let reading = official_with(&a, &t.ctx_at(start + minutes * MINUTE), &never).unwrap();
        assert_eq!(reading.method, "statusline");
    }
    // After an hour it is tried again; success clears the back-off.
    let ok = |_: &AccountConfig, ctx: &Ctx| Ok(cli_reading(ctx.now));
    let reading = official_with(&a, &t.ctx_at(start + HOUR), &ok).unwrap();
    assert_eq!(reading.method, "usage-cli");
    let reading = official_with(&a, &t.ctx_at(start + HOUR + 20 * MINUTE), &ok).unwrap();
    assert_eq!(reading.method, "usage-cli", "no back-off left");

    // Without a snapshot the caller sees the rate limit both times.
    let e = official_with(&b, &t.ctx_at(start), &limited).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::RateLimited);
    let e = official_with(&b, &t.ctx_at(start + 5 * MINUTE), &never).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::RateLimited);
    assert_eq!(calls.get(), 2);
}

#[test]
fn a_known_logout_is_not_hidden_by_a_weaker_error() {
    let t = Temp::new("logout-wins");
    let mut a = account("claude-a");
    a.active_refresh = Some(true);
    let logged_out = AuthStatus {
        logged_in: false,
        subscription: false,
        plan: None,
        login_expires_at: None,
        checked_at: NOW,
    };
    let keep = |rate_limited_at: Option<EpochSecs>| {
        let state = CliState {
            fingerprint: Some(t.ctx().fingerprint(&a)),
            auth: Some(logged_out.clone()),
            usage_rate_limited_at: rate_limited_at,
        };
        save_cli_state("claude-a", &t.data(), &state);
    };

    // The CLI could not say anything useful: "not logged in" stands.
    keep(None);
    let vague = |_: &AccountConfig, _: &Ctx| Err(FetchError::unsupported("from the CLI"));
    let e = official_with(&a, &t.ctx_at(NOW + HOUR), &vague).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    // During a back-off, too.
    keep(Some(NOW + HOUR));
    let e = official_with(&a, &t.ctx_at(NOW + HOUR + MINUTE), &never).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    // The auth status kept in the same file survives the back-off marker.
    assert_eq!(
        stored_auth_status("claude-a", &t.data()),
        Some(logged_out.clone())
    );
    // A working answer of the CLI is newer knowledge than the kept status.
    keep(None);
    let ok = |_: &AccountConfig, ctx: &Ctx| Ok(cli_reading(ctx.now));
    let reading = official_with(&a, &t.ctx_at(NOW + HOUR), &ok).unwrap();
    assert_eq!(reading.method, "usage-cli");
    assert_eq!(reading.plan, None);
}

#[test]
fn the_usage_command_is_not_started_without_a_stored_login() {
    let t = Temp::new("no-login");
    // No executable is installed in this home: reaching the spawn would
    // give `unsupported`, not `signin`.
    let e = usage_from_cli(&account("claude-a"), &t.ctx()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    t.write("home/.claude/.credentials.json", r#"{"claudeAiOauth":{}}"#);
    let e = usage_from_cli(&account("claude-a"), &t.ctx()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
}

// ---- stored login ----------------------------------------------------------

#[test]
fn stored_login_reports_facts_not_secrets() {
    let t = Temp::new("login");
    t.credentials(
        ".claude",
        Some(NOW + HOUR),
        &["user:inference", "user:profile"],
    );
    let login = stored_login(&t.home().join(".claude"));
    assert_eq!(
        login,
        StoredLogin {
            file_found: true,
            has_token: true,
            expires_at: Some(NOW + HOUR),
            has_profile_scope: true,
            plan: Some("max 5x".to_string()),
        }
    );
    assert!(!format!("{login:?}").contains("fake"));
    assert!(!login.expired(NOW));
    assert!(login.expired(NOW + HOUR - 30), "inside the safety margin");

    assert_eq!(
        stored_login(&t.home().join(".claude-none")),
        StoredLogin::default()
    );
    t.write("home/.claude-torn/.credentials.json", "{ torn");
    assert_eq!(
        stored_login(&t.home().join(".claude-torn")),
        StoredLogin::default()
    );
    t.write("home/.claude-key/.credentials.json", "{}");
    let login = stored_login(&t.home().join(".claude-key"));
    assert!(login.file_found && !login.has_token);
    assert!(
        login.expired(NOW),
        "nothing that could be shown to be valid"
    );

    assert_eq!(plan_label(Some("pro"), None).as_deref(), Some("pro"));
    assert_eq!(
        plan_label(Some("max"), Some("default_claude_max_20x")).as_deref(),
        Some("max 20x")
    );
    assert_eq!(plan_label(None, Some("default_claude_max_5x")), None);
}

// ---- unofficial collector --------------------------------------------------

type Transport<'a> = &'a dyn Fn(&OauthCredentials, &Ctx) -> Result<OauthReply, HttpError>;

fn no_network(_: &OauthCredentials, _: &Ctx) -> Result<OauthReply, HttpError> {
    panic!("the network must not be used");
}

fn reply(status: u16, body: &[u8]) -> Result<OauthReply, HttpError> {
    Ok(OauthReply {
        status,
        body: body.to_vec(),
    })
}

/// A CLI state file with the real cache block, fetched at `fetched_at`.
fn cache_file(fetched_at: EpochSecs) -> String {
    let mut block = fixture(CACHED)["cachedUsageUtilization"].clone();
    block["accountUuid"] = json!("00000000-0000-0000-0000-000000000000");
    block["fetchedAtMs"] = json!(fetched_at * 1000 + 466);
    json!({
        "numStartups": 12,
        "userID": "fake-user-id",
        "oauthAccount": {"accountUuid": block["accountUuid"]},
        "cachedUsageUtilization": block,
        "projects": {}
    })
    .to_string()
}

#[test]
fn cache_requires_matching_login_and_never_returns_its_identifier() {
    let t = Temp::new("cache-id");
    let mut file = fixture(&cache_file(NOW));
    let dir = t.home().join(".claude");
    t.write("home/.claude/.credentials.json", r#"{"claudeAiOauth":{}}"#);
    for id in [Value::Null, json!(""), json!("different")] {
        file["oauthAccount"]["accountUuid"] = id;
        assert!(cached_usage(&t.write("state", &file.to_string()), &dir).is_err());
    }
    t.credentials(".claude", Some(NOW - DAY), &["user:profile"]);
    let reading = cached_usage(&t.write("state", &cache_file(NOW)), &dir).unwrap();
    assert!(!serde_json::to_string(&reading)
        .unwrap()
        .contains("00000000-0000"));
    file["oauthAccount"]["accountUuid"] = json!("different");
    file["cachedUsageUtilization"]["accountUuid"] = json!("different");
    assert!(cached_usage(&t.write("state", &file.to_string()), &dir).is_err());
}

#[test]
fn identities_are_filtered_before_display_and_storage() {
    let t = Temp::new("metadata");
    for value in [
        "user@example.invalid",
        "123456789",
        "deadbeef012345",
        "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz",
    ] {
        assert!(plan_label(Some(value), None).is_none());
        let input = json!({"model":{"display_name":value},"rate_limits":{
            (format!("seven_day_{value}")):{"used_percentage":37},"five_hour":{"used_percentage":24}}});
        let capture = statusline_capture("test", &input.to_string(), &t.ctx());
        assert!(!capture.text.contains(value));
        assert!(!String::from_utf8(t.snapshot_bytes("test"))
            .unwrap()
            .contains(value));
    }
}

#[test]
fn an_expired_token_is_never_sent_and_the_cli_cache_answers() {
    let t = Temp::new("expired");
    let a = account("claude-a");
    t.credentials(".claude", Some(NOW - 3 * DAY), &["user:profile"]);

    // No cache yet: the caller learns that the token has expired.
    let e = unofficial_with(&a, &t.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);
    assert!(!e.detail.contains("fake"));

    // The default account's state file lies next to `.claude`.
    t.write("home/.claude.json", &cache_file(NOW - 2 * HOUR));
    let reading = unofficial_with(&a, &t.ctx(), &no_network).unwrap();
    assert_eq!(reading.source, SourceKind::Unofficial);
    assert_eq!(reading.method, "cli-cache");
    assert_eq!(reading.as_of, NOW - 2 * HOUR, "dated by the cache");
    assert_eq!(
        reading.plan.as_deref(),
        Some("max 5x"),
        "from the stored login"
    );
    assert_eq!(reading.windows.len(), 3);
    let kept = serde_json::to_string(&reading).unwrap();
    assert!(!kept.contains("fake") && !kept.contains("uuid"));

    // Expiring within the safety margin counts as expired.
    t.credentials(".claude", Some(NOW + 30), &["user:profile"]);
    assert!(unofficial_with(&a, &t.ctx(), &no_network).is_ok());
    // A login without an expiry cannot be shown to be valid.
    t.credentials(".claude", None, &["user:profile"]);
    assert_eq!(
        unofficial_with(&a, &t.ctx(), &no_network).unwrap().method,
        "cli-cache"
    );
    fs::remove_file(t.home().join(".claude.json")).unwrap();
    let e = unofficial_with(&a, &t.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);
}

#[test]
fn logins_that_cannot_be_used_are_refused_before_any_request() {
    let t = Temp::new("refused");
    let a = account("claude-a");
    let class = || {
        unofficial_with(&a, &t.ctx(), &no_network)
            .unwrap_err()
            .class
    };

    assert_eq!(class(), FetchErrorClass::SignIn, "no credentials file");
    t.write("home/.claude/.credentials.json", "{ torn");
    assert_eq!(class(), FetchErrorClass::Parse, "possibly mid-write");
    t.write("home/.claude/.credentials.json", "{}");
    assert_eq!(class(), FetchErrorClass::SignIn);
    t.write(
        "home/.claude/.credentials.json",
        r#"{"claudeAiOauth":{"accessToken":"","expiresAt":9999999999999}}"#,
    );
    assert_eq!(class(), FetchErrorClass::SignIn, "empty token");
    // An inference-only token (claude setup-token) cannot read usage.
    t.credentials(".claude", Some(NOW + HOUR), &["user:inference"]);
    assert_eq!(class(), FetchErrorClass::Unsupported);
    t.write(
        "home/.claude/.credentials.json",
        &json!({ "claudeAiOauth": {
            "accessToken": "has space\r\nX-Injected: 1",
            "expiresAt": (NOW + HOUR) * 1000,
            "scopes": ["user:profile"]
        }})
        .to_string(),
    );
    assert_eq!(class(), FetchErrorClass::SignIn, "not a header-safe token");
}

#[test]
fn a_valid_token_makes_exactly_one_request() {
    let t = Temp::new("valid");
    let mut b = account("claude-b");
    b.config_dir = Some(r"~\.claude-b".to_string());
    b.source = SourcePref::Unofficial;
    t.credentials(".claude-b", Some(NOW + 4 * HOUR), &["user:profile"]);
    // Another account's login and cache must not be touched.
    t.credentials(".claude", Some(NOW - DAY), &["user:profile"]);
    t.write("home/.claude.json", &cache_file(NOW - 3 * HOUR));

    let calls = Cell::new(0);
    let ok = |credentials: &OauthCredentials, ctx: &Ctx| {
        calls.set(calls.get() + 1);
        assert_eq!(credentials.access_token, FAKE_TOKEN);
        assert_eq!(ctx.client_name, "usage-widget");
        reply(200, OAUTH_CACHE_SHAPE.as_bytes())
    };
    let reading = unofficial_with(&b, &t.ctx(), &ok).unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(reading.method, "oauth-usage");
    assert_eq!(reading.as_of, NOW);
    assert_eq!(reading.plan.as_deref(), Some("max 5x"));
    assert!(!serde_json::to_string(&reading)
        .unwrap()
        .contains(FAKE_TOKEN));

    // HTTP 429: the caller sees the rate limit; the cache is not used.
    t.write("home/.claude-b/.claude.json", &cache_file(NOW - HOUR));
    let limited = |_: &OauthCredentials, _: &Ctx| {
        calls.set(calls.get() + 1);
        reply(429, b"")
    };
    let e = unofficial_with(&b, &t.ctx(), &limited).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::RateLimited);
    assert_eq!(calls.get(), 2, "no retry");

    // Any other failure falls back to this account's own cache.
    let expired_body = fixture(OAUTH_EXPIRED_401)["body"].to_string();
    let timeout: Transport = &|_, _| Err(HttpError::Timeout);
    let server_error: Transport = &|_, _| reply(500, b"");
    let unknown_shape: Transport = &|_, _| reply(200, b"{\"hello\":1}");
    let expired: Transport = &|_, _| reply(401, expired_body.as_bytes());
    for transport in [timeout, server_error, unknown_shape, expired] {
        let reading = unofficial_with(&b, &t.ctx(), transport).unwrap();
        assert_eq!(reading.method, "cli-cache");
        assert_eq!(reading.as_of, NOW - HOUR, "this account's cache");
    }
    // Without a cache the first error stands, with a fixed detail.
    fs::remove_file(t.home().join(".claude-b").join(".claude.json")).unwrap();
    let e = unofficial_with(&b, &t.ctx(), timeout).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Network);
    let e = unofficial_with(&b, &t.ctx(), expired).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);
    assert!(!e.detail.contains("OAuth"), "no server text");
}

#[test]
fn the_registry_keeps_the_unofficial_path_opt_in() {
    // Default source: only the snapshot reader runs, although a stored
    // login and a cache are present.
    let t = Temp::new("opt-in");
    t.credentials(".claude", Some(NOW - HOUR), &["user:profile"]);
    t.write("home/.claude.json", &cache_file(NOW - HOUR));
    let mut a = account("claude");
    let e = crate::fetch_account(&a, &t.ctx()).unwrap_err();
    assert_eq!(e.detail, NO_SNAPSHOT_DETAIL);
    // Opted in: the expired token is not sent, the cache answers.
    a.source = SourcePref::OfficialThenUnofficial;
    let reading = crate::fetch_account(&a, &t.ctx()).unwrap();
    assert_eq!(reading.method, "cli-cache");
}

// ---- live, opt-in ----------------------------------------------------------

fn live_ctx(tag: &str) -> (Temp, Ctx) {
    let t = Temp::new(tag);
    fs::create_dir_all(t.data()).unwrap();
    let ctx = Ctx::from_system(t.data());
    (t, ctx)
}

/// Starts `claude auth status --json` once for the default account. Local,
/// no quota, no renewal. Prints the login state and the plan only.
#[test]
#[ignore = "starts the claude CLI"]
fn claude_auth_status_live() {
    let (_t, ctx) = live_ctx("live-auth");
    let credentials = ctx.home.join(".claude").join(".credentials.json");
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let before = modified(&credentials);
    let started = std::time::Instant::now();
    let status = refresh_auth_status(&account("claude"), &ctx);
    let elapsed = started.elapsed();
    match &status {
        Ok(s) => println!(
            "logged_in={} subscription={} plan={:?} login_expires_at={:?} ({elapsed:?})",
            s.logged_in, s.subscription, s.plan, s.login_expires_at
        ),
        Err(e) => println!("error {:?}: {} ({elapsed:?})", e.class, e.detail),
    }
    assert_eq!(before, modified(&credentials), "credentials file untouched");
    if let Ok(status) = status {
        assert_eq!(stored_auth_status("claude", &ctx.data_dir), Some(status));
    }
}

/// Reads the default account's stored login facts and the cache block of
/// its CLI state file. Local files only, read-only.
#[test]
#[ignore = "reads the real Claude state file"]
fn claude_cache_block_live() {
    let (_t, ctx) = live_ctx("live-cache");
    let a = account("claude");
    let login = stored_login(&login_dir(&a, &ctx));
    println!(
        "stored login: found={} token={} expired={} profile_scope={} plan={:?}",
        login.file_found,
        login.has_token,
        login.expired(ctx.now),
        login.has_profile_scope,
        login.plan
    );
    let file = state_file(&a, &ctx);
    println!(
        "state file bytes: {:?}",
        fs::metadata(&file).map(|m| m.len()).ok()
    );
    let started = std::time::Instant::now();
    let result = cached_usage(&file, &login_dir(&a, &ctx));
    println!("read in {:?}", started.elapsed());
    match result {
        Ok(reading) => {
            println!(
                "method={} as_of={} age_hours={}",
                reading.method,
                to_iso8601(reading.as_of),
                (ctx.now - reading.as_of) / HOUR
            );
            for w in &reading.windows {
                println!(
                    "  {:?} minutes={:?} used={:?} resets={:?} scoped={}",
                    w.kind,
                    w.window_minutes,
                    w.used,
                    w.resets_at.map(to_iso8601),
                    w.scope.is_some()
                );
            }
        }
        Err(e) => println!("error {:?}: {}", e.class, e.detail),
    }
}

/// Starts `claude auth status --json` and then `claude -p "/usage"`, once
/// each, against an EMPTY temporary config folder (no login: nothing can be
/// renewed and no quota exists). Checks that the argument list is accepted
/// and that both outputs are understood.
///
/// The auth status comes first on purpose: it is local, and unless it says
/// "not logged in" for the empty folder, `/usage` is not started at all, so
/// a mistake in how the folder is passed on can never reach a real login.
#[test]
#[ignore = "starts the claude CLI in an empty config folder"]
fn claude_usage_cli_logged_out_live() {
    let (t, ctx) = live_ctx("live-usage");
    let empty = t.0.join("empty-config");
    fs::create_dir_all(&empty).unwrap();
    let mut a = account("claude-empty");
    a.config_dir = Some(empty.to_string_lossy().into_owned());

    let status = auth_status(&a, &ctx).unwrap();
    println!("empty folder: logged_in={}", status.logged_in);
    assert!(!status.logged_in, "the empty folder must not have a login");
    assert!(!stored_login(&empty).has_token);

    let started = std::time::Instant::now();
    let result = run_usage_cli(&a, &ctx);
    println!(
        "{:?} in {:?}",
        result.as_ref().map_err(|e| (e.class, &e.detail)),
        started.elapsed()
    );
    assert_eq!(result.unwrap_err().class, FetchErrorClass::SignIn);
}
