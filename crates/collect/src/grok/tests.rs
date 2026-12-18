//! Tests of the Grok collectors: the parsers over the recorded samples of
//! `probes/grok/`, the chain behind its seams, the ACP exchange against a
//! canned stand-in agent. No CLI, no network, no real home; the three live
//! checks at the end are `#[ignore]`.

use super::*;
use burndeck_core::model::{SourcePref, WindowKind};
use burndeck_core::time::{parse_iso8601, to_iso8601, HOUR};
use std::cell::Cell;
use std::fs;
use std::io::Cursor;

const ACP: &str = include_str!("../../tests/fixtures/grok.acp-billing.redacted.json");
const CLI: &str = include_str!("../../tests/fixtures/grok.cli-usage.redacted.json");
const HTTP: &str = include_str!("../../tests/fixtures/grok.http-billing.redacted.json");
const LOG: &str = include_str!("../../tests/fixtures/grok.log-line.redacted.json");

const NOW: EpochSecs = 1_797_526_800; // 2026-12-17T17:00:00Z

const SHELL_ROUTE: &str =
    "Error: `grok usage` can't show your plan's usage here yet. Run /usage inside grok instead.";

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn iso(text: &str) -> EpochSecs {
    parse_iso8601(text).unwrap()
}

/// End of the recorded weekly period.
fn reset() -> EpochSecs {
    iso("2026-12-21T08:00:00Z")
}

fn acp_result() -> Value {
    fixture(ACP)["reply"]["result"].clone()
}

/// The recorded log line, compact as the CLI writes it.
fn log_line(ts: &str, percent: Option<u32>) -> String {
    let mut line = fixture(LOG)["line"].clone();
    line["ts"] = json!(ts);
    match percent {
        Some(p) => line["ctx"]["config"]["creditUsagePercent"] = json!(p),
        None => {
            line["ctx"]["config"]
                .as_object_mut()
                .unwrap()
                .remove("creditUsagePercent");
        }
    }
    line.to_string()
}

struct TempHome(PathBuf);

impl TempHome {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("bd-grok-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempHome(dir)
    }
    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }
    /// An OIDC login like the CLI's own, with a fake token.
    fn auth(&self, expires_at: EpochSecs) {
        let token = util::fake_jwt(&format!(r#"{{"exp":{expires_at}}}"#));
        self.write(
            "auth.json",
            &json!({
                "https://auth.x.ai::00000000-0000-0000-0000-000000000000": {
                    "key": token,
                    "auth_mode": "oidc",
                    "principal_type": "User",
                    "refresh_token": "fake-refresh",
                    "expires_at": to_iso8601(expires_at),
                    "oidc_issuer": "https://auth.x.ai",
                    "oidc_client_id": "00000000-0000-0000-0000-000000000000"
                }
            })
            .to_string(),
        );
    }
    fn cursor_auth(&self) {
        self.write(
            "auth.json",
            r#"{"cursor::session":{"key":"FIXTURE.NOT-A-REAL-TOKEN.FIXTURE","auth_mode":"cursor","expires_at":"2099-01-01T00:00:00.000000000Z"}}"#,
        );
    }
    fn ctx(&self) -> Ctx {
        Ctx::new(NOW, self.0.join("data"), self.0.join("userhome"), |_| None)
    }
    /// An install whose executable is never started by the seam tests.
    fn install(&self) -> (PathBuf, PathBuf) {
        (self.0.join("elsewhere").join("grok.exe"), self.0.clone())
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn no_network(_: &BillingCredentials, _: &Ctx) -> Result<BillingReply, HttpError> {
    panic!("the network must not be used");
}

fn cli_output(exit_code: i32, stdout: &str, stderr: &str) -> proc::Output {
    proc::Output {
        exit_code: Some(exit_code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        timed_out: false,
        stdout_truncated: false,
        elapsed: Duration::from_millis(150),
    }
}

// ---- credits config ---------------------------------------------------------

#[test]
fn acp_sample_maps_to_one_weekly_window() {
    let reading = reading_from_acp_result(&acp_result(), NOW).unwrap();
    assert_eq!(reading.source, SourceKind::Official);
    assert_eq!(reading.method, "acp-billing");
    assert_eq!(reading.plan.as_deref(), Some("SuperGrok"));
    assert_eq!(reading.as_of, NOW);
    assert_eq!(reading.windows.len(), 1, "one pool, no product rows");
    let w = &reading.windows[0];
    assert_eq!(w.kind, WindowKind::Long);
    assert_eq!(w.label, "주간");
    assert_eq!(w.window_minutes, Some(10_080));
    assert_eq!(w.used, Some(0.25));
    assert_eq!(w.resets_at, Some(reset()));
    assert_eq!(w.scope, None);
    assert!(reading.is_usable());
    assert_eq!(reading.long(None), Some(w));
    assert_eq!(reading.short(None), None);
}

#[test]
fn http_sample_gives_the_same_pool_plus_product_shares() {
    let body = fixture(HTTP)["response"]["body"].to_string();
    let reading = reading_from_billing_reply(200, true, body.as_bytes(), NOW).unwrap();
    assert_eq!(reading.source, SourceKind::Unofficial);
    assert_eq!(reading.method, "billing-http");
    assert_eq!(reading.plan, None, "the endpoint does not name the plan");
    let summary: Vec<(&str, Option<&str>, Option<f64>)> = reading
        .windows
        .iter()
        .map(|w| (w.label.as_str(), w.scope.as_deref(), w.used))
        .collect();
    assert_eq!(
        summary,
        [
            ("주간", None, Some(0.25)),
            ("GrokBuild 주간", Some("grokbuild"), Some(0.25)),
            // usagePercent omitted by the server = 0.
            ("GrokChat 주간", Some("grokchat"), Some(0.0)),
        ]
    );
    assert!(reading
        .windows
        .iter()
        .all(|w| w.resets_at == Some(reset()) && w.kind == WindowKind::Long));
    // The pool itself stays the primary window.
    assert_eq!(reading.long(None).unwrap().scope, None);

    // Same account, same instant: official and unofficial agree on the pool.
    let official = reading_from_acp_result(&acp_result(), NOW).unwrap();
    assert_eq!(official.windows[0], reading.windows[0]);
}

#[test]
fn a_period_without_a_percent_field_is_zero_percent() {
    let mut config = acp_result()["config"].clone();
    config.as_object_mut().unwrap().remove("creditUsagePercent");
    let read = |config: &Value| {
        reading_from_credits_config(config, None, SourceKind::Official, METHOD_ACP, NOW).unwrap()
    };
    assert_eq!(read(&config).windows[0].used, Some(0.0));
    config["creditUsagePercent"] = Value::Null;
    assert_eq!(read(&config).windows[0].used, Some(0.0));

    // Present in another spelling: still read.
    config["creditUsagePercent"] = json!({ "val": 4 });
    assert_eq!(read(&config).windows[0].used, Some(0.04));
    config["creditUsagePercent"] = json!("12.5");
    assert_eq!(read(&config).windows[0].used, Some(0.125));
    config["creditUsagePercent"] = json!(250);
    assert_eq!(read(&config).windows[0].used, Some(1.0), "clamped");

    // Present but unreadable: no number, never an invented zero.
    config["creditUsagePercent"] = json!("lots");
    let reading = read(&config);
    assert_eq!(reading.windows[0].used, None);
    assert!(!reading.is_usable());
}

#[test]
fn the_period_length_decides_the_window_kind() {
    let read = |config: Value| {
        reading_from_credits_config(&config, None, SourceKind::Official, METHOD_ACP, NOW)
    };
    // No period at all: an error, not a window.
    let e = read(json!({ "creditUsagePercent": 5 })).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
    let e = read(json!("nope")).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);

    // Only the outer billing period.
    let r = read(json!({
        "billingPeriodStart": "2026-12-14T08:00:00.123456+00:00",
        "billingPeriodEnd": "2026-12-21T08:00:00.123456+00:00"
    }))
    .unwrap();
    assert_eq!(r.windows[0].window_minutes, Some(10_080));
    assert_eq!(r.windows[0].resets_at, Some(reset()));

    // A week that is a minute off is still a week (core wants 10080).
    let r = read(json!({ "currentPeriod": {
        "start": "2026-12-14T07:59:00Z", "end": "2026-12-21T08:00:00Z" } }))
    .unwrap();
    assert_eq!(r.windows[0].window_minutes, Some(10_080));
    assert_eq!(r.windows[0].kind, WindowKind::Long);

    // A calendar month keeps its real length.
    let r = read(json!({ "creditUsagePercent": 40, "currentPeriod": {
        "type": "USAGE_PERIOD_TYPE_MONTHLY",
        "start": "2026-12-01T00:00:00Z", "end": "2027-01-01T00:00:00Z" } }))
    .unwrap();
    assert_eq!(r.windows[0].window_minutes, Some(31 * 1_440));
    assert_eq!(r.windows[0].label, "월간");
    assert_eq!(r.windows[0].kind, WindowKind::Long);

    // No start: the type name is the fallback.
    let r = read(json!({ "currentPeriod": {
        "type": "USAGE_PERIOD_TYPE_MONTHLY", "end": "2027-01-01T00:00:00Z" } }))
    .unwrap();
    assert_eq!(r.windows[0].window_minutes, Some(43_200));
    let r = read(json!({ "currentPeriod": { "end": "2027-01-01T00:00:00Z" } })).unwrap();
    assert_eq!(r.windows[0].window_minutes, None);
    assert_eq!(r.windows[0].label, "한도");
    assert_eq!(r.windows[0].kind, WindowKind::Other);

    // A short pool, should a plan ever have one.
    let r = read(json!({ "creditUsagePercent": 96, "currentPeriod": {
        "start": "2026-12-17T15:00:00Z", "end": "2026-12-17T20:00:00Z" } }))
    .unwrap();
    assert_eq!(r.windows[0].label, "5시간");
    assert_eq!(r.windows[0].kind, WindowKind::Short);
}

#[test]
fn acp_results_without_a_config_are_parse_errors() {
    for bad in [json!({}), json!({ "config": null }), json!({ "config": 3 })] {
        let e = reading_from_acp_result(&bad, NOW).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Parse);
    }
    let camel = json!({ "config": acp_result()["config"], "subscriptionTier": "Premium" });
    let reading = reading_from_acp_result(&camel, NOW).unwrap();
    assert_eq!(reading.plan.as_deref(), Some("Premium"));
}

// ---- grok usage --json --------------------------------------------------------

#[test]
fn the_recorded_shell_route_runs_mean_not_available() {
    let runs = fixture(CLI)["runs"].clone();
    let runs = runs.as_array().unwrap();
    assert_eq!(runs.len(), 3);
    for run in runs {
        let outcome = classify_cli_usage(
            run["exitCode"].as_i64().map(|c| c as i32),
            false,
            run["stdout"].as_str().unwrap(),
            run["stderr"].as_str().unwrap(),
            NOW,
        );
        let CliUsage::NotAvailable(error) = outcome else {
            panic!("expected NotAvailable, got {outcome:?}");
        };
        assert_eq!(error.class, FetchErrorClass::Unsupported);
        assert!(!error.detail.contains("/usage"), "CLI text is not quoted");
    }
}

#[test]
fn other_cli_outcomes_are_classified_from_the_documented_sentences() {
    let class = |exit: i32, stdout: &str, stderr: &str| match classify_cli_usage(
        Some(exit),
        false,
        stdout,
        stderr,
        NOW,
    ) {
        CliUsage::Reading(_) => panic!("no reading expected"),
        CliUsage::NotAvailable(e) => (e.class, true, true),
        CliUsage::Failed {
            error,
            fall_through,
        } => (error.class, fall_through, false),
    };
    // Typographic apostrophe, as a terminal may print it.
    assert_eq!(
        class(
            1,
            "",
            "Error: `grok usage` can\u{2019}t show your plan\u{2019}s usage here yet."
        ),
        (FetchErrorClass::Unsupported, true, true)
    );
    assert_eq!(
        class(
            1,
            "",
            "Error: Grok's background service can't report usage yet."
        ),
        (FetchErrorClass::Unsupported, true, true)
    );
    assert_eq!(
        class(0, "Usage limits are managed by your team.", ""),
        (FetchErrorClass::Unsupported, false, false)
    );
    assert_eq!(
        class(
            1,
            "",
            "Error: not signed in as someone@example.com; run `grok login`"
        ),
        (FetchErrorClass::SignIn, false, false)
    );
    assert_eq!(
        class(2, "", "error: unexpected argument"),
        (FetchErrorClass::Unknown, true, false)
    );
    assert_eq!(
        class(0, "all good, no JSON", ""),
        (FetchErrorClass::Parse, true, false)
    );
    assert_eq!(
        class(0, r#"{"status":"error"}"#, ""),
        (FetchErrorClass::Parse, true, false)
    );

    let timed_out = classify_cli_usage(None, true, "", "", NOW);
    assert!(matches!(
        timed_out,
        CliUsage::Failed { ref error, fall_through: true } if error.class == FetchErrorClass::Network
    ));

    // No identity from the CLI's text reaches a detail.
    let outcome = classify_cli_usage(
        Some(1),
        false,
        "",
        "Error: not signed in as someone@example.com",
        NOW,
    );
    let CliUsage::Failed { error, .. } = outcome else {
        panic!("expected a failure");
    };
    assert!(!error.detail.contains("someone"));
}

#[test]
fn the_documented_success_shape_maps_to_a_weekly_window() {
    let mut doc = fixture(CLI)["expectedSuccessShape_NOT_OBSERVED_HERE"].clone();
    let reading = reading_from_usage_json(&doc, NOW).unwrap();
    assert_eq!(reading.source, SourceKind::Official);
    assert_eq!(reading.method, "usage-cli");
    assert_eq!(reading.plan.as_deref(), Some("Premium"));
    let w = &reading.windows[0];
    assert_eq!(
        (w.label.as_str(), w.kind, w.window_minutes, w.resets_at),
        (
            "주간",
            WindowKind::Long,
            Some(10_080),
            Some(iso("2026-12-20T12:00:00Z"))
        )
    );
    assert!((w.used.unwrap() - 0.3125).abs() < 1e-12);

    // Through the whole classification, with a banner before the JSON.
    let stdout = format!("notice: something\n{doc}\n");
    let outcome = classify_cli_usage(Some(0), false, &stdout, "", NOW);
    assert_eq!(outcome, CliUsage::Reading(reading));

    // Anything that is not a complete answer is refused.
    doc["usedPercent"] = json!(140);
    assert_eq!(
        reading_from_usage_json(&doc, NOW).unwrap_err().class,
        FetchErrorClass::Parse
    );
    doc.as_object_mut().unwrap().remove("usedPercent");
    assert!(reading_from_usage_json(&doc, NOW).is_err());
    doc["usedPercent"] = json!(10);
    doc["partialFailure"] = json!({ "reason": "x" });
    assert!(reading_from_usage_json(&doc, NOW).is_err());
    doc["partialFailure"] = Value::Null;
    doc["status"] = json!("degraded");
    assert!(reading_from_usage_json(&doc, NOW).is_err());

    // An unknown period name gives a window without a length.
    doc["status"] = json!("ok");
    doc["period"] = json!("fortnightly");
    let reading = reading_from_usage_json(&doc, NOW).unwrap();
    assert_eq!(reading.windows[0].window_minutes, None);
    assert_eq!(reading.windows[0].used, Some(0.10));
}

// ---- the chain ------------------------------------------------------------------

#[test]
fn the_route_is_remembered_per_build_for_a_day() {
    let memo = RouteMemo::new();
    let exe = Path::new(r"C:\tools\grok.exe");
    assert!(!memo.is_remembered(exe, "1.0.112", NOW));
    memo.remember(exe, "1.0.112", NOW);
    assert!(memo.is_remembered(exe, "1.0.112", NOW));
    assert!(memo.is_remembered(exe, "1.0.112", NOW + 23 * HOUR));
    assert!(
        !memo.is_remembered(exe, "1.0.112", NOW + DAY),
        "retried once a day"
    );
    assert!(
        !memo.is_remembered(exe, "2.0.1", NOW + 60),
        "a new build is tried again"
    );
    assert!(!memo.is_remembered(Path::new(r"C:\other\grok.exe"), "1.0.112", NOW));
    assert!(
        !memo.is_remembered(exe, "1.0.112", NOW - 60),
        "a clock that went back does not keep the memory"
    );
    memo.forget(exe);
    assert!(!memo.is_remembered(exe, "1.0.112", NOW));
}

/// Counters and canned answers for the two seams of the official chain.
struct Seams {
    cli_calls: Cell<u32>,
    acp_calls: Cell<u32>,
    cli: proc::Output,
    acp: Result<Value, FetchError>,
}

impl Seams {
    fn new(cli: proc::Output, acp: Result<Value, FetchError>) -> Self {
        Seams {
            cli_calls: Cell::new(0),
            acp_calls: Cell::new(0),
            cli,
            acp,
        }
    }
    fn fetch(
        &self,
        home: &TempHome,
        ctx: &Ctx,
        memo: &RouteMemo,
        active_refresh: bool,
    ) -> Result<Reading, FetchError> {
        let (exe, dir) = home.install();
        let install = Install {
            exe: &exe,
            home: &dir,
            home_is_explicit: true,
        };
        official_with(
            &install,
            active_refresh,
            ctx,
            memo,
            &|_| {
                self.cli_calls.set(self.cli_calls.get() + 1);
                Ok(self.cli.clone())
            },
            &|_, client_name| {
                assert_eq!(client_name, "usage-widget");
                self.acp_calls.set(self.acp_calls.get() + 1);
                self.acp.clone()
            },
        )
    }
    fn calls(&self) -> (u32, u32) {
        (self.cli_calls.get(), self.acp_calls.get())
    }
}

#[test]
fn shell_route_falls_through_to_the_agent_and_is_not_retried_every_poll() {
    let home = TempHome::new("chain");
    home.auth(NOW + 5 * HOUR);
    let memo = RouteMemo::new();
    let seams = Seams::new(cli_output(1, "", SHELL_ROUTE), Ok(acp_result()));

    let reading = seams.fetch(&home, &home.ctx(), &memo, false).unwrap();
    assert_eq!(reading.method, "acp-billing");
    assert_eq!(reading.windows[0].used, Some(0.25));
    assert_eq!(seams.calls(), (1, 1));

    // Next polls: the documented command is skipped, the agent answers.
    seams.fetch(&home, &home.ctx(), &memo, false).unwrap();
    seams
        .fetch(&home, &home.ctx().with_now(NOW + 900), &memo, false)
        .unwrap();
    assert_eq!(seams.calls(), (1, 3));

    // A day later it is tried once more. (The stored token is renewed for
    // the test; the real CLI does that itself.)
    home.auth(NOW + DAY + 5 * HOUR);
    seams
        .fetch(&home, &home.ctx().with_now(NOW + DAY), &memo, false)
        .unwrap();
    assert_eq!(seams.calls(), (2, 4));
}

#[test]
fn a_documented_answer_ends_the_chain_without_the_agent() {
    let home = TempHome::new("daemon-route");
    let memo = RouteMemo::new();
    let doc = fixture(CLI)["expectedSuccessShape_NOT_OBSERVED_HERE"].to_string();
    let seams = Seams::new(
        cli_output(0, &doc, ""),
        Err(FetchError::unknown("must not run")),
    );
    let reading = seams.fetch(&home, &home.ctx(), &memo, false).unwrap();
    assert_eq!(reading.method, "usage-cli");
    seams.fetch(&home, &home.ctx(), &memo, false).unwrap();
    assert_eq!(
        seams.calls(),
        (2, 0),
        "a working command is asked each poll"
    );

    // Signed out, or limits managed by a team: final, no agent either.
    let signed_out = Seams::new(
        cli_output(1, "", "Error: not signed in. Run `grok login`."),
        Ok(acp_result()),
    );
    let e = signed_out
        .fetch(&home, &home.ctx(), &memo, false)
        .unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert_eq!(signed_out.calls(), (1, 0));
}

#[test]
fn the_agent_is_not_started_without_a_login_or_when_it_would_renew_one() {
    let home = TempHome::new("guard");
    let memo = RouteMemo::new();
    let seams = Seams::new(cli_output(1, "", SHELL_ROUTE), Ok(acp_result()));

    // No auth.json.
    let e = seams.fetch(&home, &home.ctx(), &memo, false).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert_eq!(seams.calls(), (1, 0));

    // Expired, and inside the margin in which the CLI renews by itself.
    for expires_at in [NOW - HOUR, NOW + 5 * MINUTE] {
        home.auth(expires_at);
        let e = seams.fetch(&home, &home.ctx(), &memo, false).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Expired);
    }
    assert_eq!(seams.calls(), (1, 0), "nothing was started");

    // The owner may allow it.
    let reading = seams.fetch(&home, &home.ctx(), &memo, true).unwrap();
    assert_eq!(reading.method, "acp-billing");
    assert_eq!(seams.calls(), (1, 1));

    // No verifiable expiry: only explicit renewal may start the agent.
    home.cursor_auth();
    assert_eq!(
        seams
            .fetch(&home, &home.ctx(), &memo, false)
            .unwrap_err()
            .class,
        FetchErrorClass::Expired
    );
    assert_eq!(seams.calls(), (1, 1));
}

#[test]
fn the_more_telling_error_of_the_two_steps_is_reported() {
    let home = TempHome::new("errors");
    home.auth(NOW + 5 * HOUR);
    let no_method = || Err(FetchError::unsupported("billing: rpc error -32601"));

    // Shell route + an agent without the method: unsupported.
    let seams = Seams::new(cli_output(1, "", SHELL_ROUTE), no_method());
    let e = seams
        .fetch(&home, &home.ctx(), &RouteMemo::new(), false)
        .unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, "billing: rpc error -32601");

    // The documented command failed for a real reason: that one is kept.
    let seams = Seams::new(cli_output(2, "", "panicked"), no_method());
    let e = seams
        .fetch(&home, &home.ctx(), &RouteMemo::new(), false)
        .unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unknown);
    assert_eq!(e.detail, "grok usage failed (exit 2)");

    // Otherwise the agent's error wins.
    let seams = Seams::new(
        cli_output(1, "", SHELL_ROUTE),
        Err(FetchError::network("grok agent billing timed out")),
    );
    let e = seams
        .fetch(&home, &home.ctx(), &RouteMemo::new(), false)
        .unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Network);

    // An agent answer that is not a billing config is a parse error.
    let seams = Seams::new(cli_output(1, "", SHELL_ROUTE), Ok(json!({ "ok": true })));
    let e = seams
        .fetch(&home, &home.ctx(), &RouteMemo::new(), false)
        .unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
}

#[test]
fn a_missing_executable_is_unsupported() {
    let home = TempHome::new("no-exe");
    let mut account = AccountConfig::new("grok", Provider::Grok, "Grok", "Gk");
    account.exe = Some(home.0.join("missing.exe").to_string_lossy().into_owned());
    account.config_dir = Some(home.0.to_string_lossy().into_owned());
    let e = official(&account, &home.ctx()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, "grok executable not found");
    assert_eq!(account.source, SourcePref::Official);
}

// ---- stored login, version, child environment -----------------------------------

#[test]
fn stored_login_reads_presence_and_expiry_only() {
    let home = TempHome::new("login");
    assert_eq!(stored_login(&home.0), StoredLogin::default());

    home.auth(NOW + 5 * HOUR);
    let login = stored_login(&home.0);
    assert!(login.file_found && login.has_oidc_login && !login.has_other_login);
    assert_eq!(login.expires_at, Some(NOW + 5 * HOUR));
    assert!(!login.renewal_due(NOW));
    assert!(login.renewal_due(NOW + 5 * HOUR - 9 * MINUTE));
    assert!(login.renewal_due(NOW + DAY));

    home.cursor_auth();
    let login = stored_login(&home.0);
    assert!(!login.has_oidc_login && login.has_other_login && login.any_login());
    assert_eq!(login.expires_at, None);
    assert!(login.renewal_due(NOW + 100 * DAY));

    // Entries without a key, and things that are not entries, are no login.
    home.write(
        "auth.json",
        r#"{"https://auth.x.ai::x":{"expires_at":"2099-01-01T00:00:00Z"},"version":2,"note":"x"}"#,
    );
    let login = stored_login(&home.0);
    assert!(login.file_found && !login.any_login());

    home.write("auth.json", "{ broken");
    assert_eq!(stored_login(&home.0), StoredLogin::default());
}

#[test]
fn installed_version_is_read_from_the_home() {
    let home = TempHome::new("version");
    assert_eq!(installed_version(&home.0), None);
    home.write(
        "version.json",
        r#"{"version":"1.0.112","channel":"stable"}"#,
    );
    assert_eq!(installed_version(&home.0).as_deref(), Some("1.0.112"));
    home.write("version.json", r#"{"version":"1.0 & calc"}"#);
    assert_eq!(installed_version(&home.0), None);
    home.write("version.json", r#"{"version":7}"#);
    assert_eq!(installed_version(&home.0), None);
}

#[test]
fn the_build_id_follows_the_managed_install() {
    let home = TempHome::new("build");
    home.write("version.json", r#"{"version":"1.0.112"}"#);
    let managed = home.write(r"bin\grok.exe", "");
    let install = Install {
        exe: &managed,
        home: &home.0,
        home_is_explicit: false,
    };
    assert!(install.is_managed());
    assert_eq!(install.build_id(), "1.0.112");

    // Another executable is not described by this home's version file.
    let other = home.write(r"elsewhere\grok.exe", "abc");
    let install = Install {
        exe: &other,
        home: &home.0,
        home_is_explicit: false,
    };
    assert!(!install.is_managed());
    assert!(install.build_id().starts_with("3@"));
    let missing = home.0.join("gone.exe");
    let install = Install {
        exe: &missing,
        home: &home.0,
        home_is_explicit: false,
    };
    assert_eq!(install.build_id(), "unknown");
}

fn system32(name: &str) -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    Path::new(&root).join("System32").join(name)
}

#[test]
fn every_child_gets_the_updater_switch_and_the_account_home() {
    let home = TempHome::new("env");
    home.write("version.json", r#"{"version":"1.0.112"}"#);
    // A batch file stands in for the managed executable.
    let script = home.write(
        r"bin\grok.cmd",
        "@echo off\r\necho %GROK_DISABLE_AUTOUPDATER%;%GROK_MAXIMUM_VERSION%;%GROK_HOME%;%1 %2\r\n",
    );
    let install = Install {
        exe: &script,
        home: &home.0,
        home_is_explicit: true,
    };
    let cmd = install
        .base_cmd(&home.ctx())
        .args(["usage", "--json"])
        .timeout(Duration::from_secs(20));
    let out = proc::run(&cmd).unwrap();
    assert_eq!(
        out.stdout_text(),
        format!("1;1.0.112;{};usage --json", home.0.display())
    );

    // A version cap the user set is left alone, and the default home is
    // not spelled out for the child.
    let script = home.write(
        r"bin\probe.cmd",
        "@echo off\r\nif defined GROK_MAXIMUM_VERSION (echo cap-set) else (echo cap-unset)\r\nif defined GROK_HOME (echo home-set) else (echo home-unset)\r\n",
    );
    let ctx = Ctx::new(NOW, home.0.join("data"), home.0.join("userhome"), |k| {
        (k == "GROK_MAXIMUM_VERSION").then(|| "9.9.9".to_string())
    });
    let install = Install {
        exe: &script,
        home: &home.0,
        home_is_explicit: false,
    };
    assert!(install.is_managed());
    let inherited = ["GROK_MAXIMUM_VERSION", "GROK_HOME"]
        .iter()
        .any(|k| std::env::var_os(k).is_some());
    if !inherited {
        let out = proc::run(&install.base_cmd(&ctx).timeout(Duration::from_secs(20))).unwrap();
        let lines: Vec<&str> = out_lines(&out);
        assert_eq!(lines, ["cap-unset", "home-unset"]);
    }
}

fn out_lines(out: &proc::Output) -> Vec<&str> {
    std::str::from_utf8(&out.stdout)
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

// ---- the ACP exchange -------------------------------------------------------------

/// A stand-in for `grok agent stdio`: a batch file that prints canned
/// lines, then swallows stdin until end-of-file (so that it exits when its
/// stdin is closed).
fn fake_agent(home: &TempHome, name: &str, lines: &[&str], wait_for_eof: bool) -> Cmd {
    let mut script = String::from("@echo off\r\n");
    for line in lines {
        assert!(
            !line.contains(['%', '&', '|', '<', '>', '^']),
            "not batch-safe"
        );
        script.push_str(&format!("echo {line}\r\n"));
    }
    if wait_for_eof {
        script.push_str(&format!(
            "\"{}\" \"^\" >NUL\r\n",
            system32("findstr.exe").display()
        ));
    }
    let path = home.write(name, &script);
    Cmd::new(system32("cmd.exe"))
        .args(["/d", "/c"])
        .arg(path)
        .timeout(Duration::from_secs(20))
}

#[test]
fn the_exchange_skips_notifications_and_refuses_agent_requests() {
    let home = TempHome::new("acp-ok");
    let result_line = json!({ "jsonrpc": "2.0", "id": 2, "result": acp_result() }).to_string();
    let cmd = fake_agent(
        &home,
        "ok.cmd",
        &[
            "plain text banner",
            r#"{"jsonrpc":"2.0","method":"_x.ai/mcp/servers_updated","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"_meta":{"grokShell":true}}}"#,
            // The agent asks us for something, reusing our next id.
            r#"{"jsonrpc":"2.0","id":2,"method":"fs/read_text_file","params":{}}"#,
            &result_line,
        ],
        true,
    );
    let (outcome, trace) = acp_billing(&cmd, crate::CLIENT_NAME);
    let reading = reading_from_acp_result(&outcome.unwrap(), NOW).unwrap();
    assert_eq!(reading.windows[0].used, Some(0.25));
    assert_eq!(reading.plan.as_deref(), Some("SuperGrok"));
    assert!(trace.initialize.is_some() && trace.billing.is_some());
    assert!(
        trace.exited_by_itself,
        "closing stdin ends the stand-in without the kill"
    );
    assert!(trace.total < Duration::from_secs(10));
}

#[test]
fn agent_errors_are_classified_and_never_quoted() {
    let home = TempHome::new("acp-errors");
    let run = |name: &str, lines: &[&str], wait: bool| {
        acp_billing(&fake_agent(&home, name, lines, wait), crate::CLIENT_NAME)
            .0
            .unwrap_err()
    };

    // A CLI build without the method.
    let e = run(
        "nomethod.cmd",
        &[
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}"#,
        ],
        true,
    );
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, "billing: rpc error -32601");

    let e = run(
        "signedout.cmd",
        &[
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required for someone@example.com"}}"#,
        ],
        true,
    );
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert!(!e.detail.contains("someone"));

    let e = run(
        "refused.cmd",
        &[r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32600,"message":"Invalid request"}}"#],
        true,
    );
    assert_eq!(e.class, FetchErrorClass::Unknown);
    assert_eq!(e.detail, "initialize: rpc error -32600");

    let e = run(
        "odd.cmd",
        &[
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":"nope"}"#,
        ],
        true,
    );
    assert_eq!(e.class, FetchErrorClass::Parse);

    // The agent dies before answering.
    let e = run("dying.cmd", &["goodbye"], false);
    assert_eq!(e.class, FetchErrorClass::Unknown);
    assert_eq!(e.detail, "grok agent exited during initialize");
}

#[test]
fn a_silent_agent_is_an_error_within_the_time_limit() {
    let home = TempHome::new("acp-silent");
    let cmd = fake_agent(
        &home,
        "silent.cmd",
        &[r#"{"jsonrpc":"2.0","id":1,"result":{}}"#],
        true,
    )
    .timeout(Duration::from_millis(1200));
    let started = Instant::now();
    let (outcome, trace) = acp_billing(&cmd, crate::CLIENT_NAME);
    let e = outcome.unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Network);
    assert_eq!(e.detail, "grok agent billing timed out");
    assert!(trace.initialize.is_some() && trace.billing.is_none());
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn acp_error_classes() {
    let class = classify_acp_error;
    assert_eq!(class(Some(-32601), ""), FetchErrorClass::Unsupported);
    assert_eq!(
        class(Some(-32601), "authentication"),
        FetchErrorClass::Unsupported,
        "the code decides"
    );
    assert_eq!(class(None, "token expired"), FetchErrorClass::Expired);
    assert_eq!(class(None, "HTTP 401"), FetchErrorClass::SignIn);
    assert_eq!(
        class(None, "No cached credentials"),
        FetchErrorClass::SignIn
    );
    assert_eq!(class(None, "please log in"), FetchErrorClass::SignIn);
    assert_eq!(class(None, "status 429"), FetchErrorClass::RateLimited);
    assert_eq!(
        class(None, "rate limit exceeded"),
        FetchErrorClass::RateLimited
    );
    assert_eq!(
        class(None, "dns error: failed to connect"),
        FetchErrorClass::Network
    );
    assert_eq!(class(None, ""), FetchErrorClass::Unknown);
    assert_eq!(class(Some(-32603), "internal"), FetchErrorClass::Unknown);
}

#[test]
fn requests_match_the_probed_sequence() {
    let sample = fixture(ACP);
    let mut init = acp_initialize_request(1, "burndeck-probe");
    // The sample was captured with the probe's own name and version.
    init["params"]["clientInfo"]["version"] = json!("0.0.1");
    assert_eq!(init, sample["initialize"]["request"]);
    assert_eq!(acp_billing_request(2), sample["request"]);

    let ours = acp_initialize_request(1, crate::CLIENT_NAME);
    assert_eq!(ours["params"]["clientInfo"]["name"], "usage-widget");
    assert!(!ours.to_string().to_ascii_lowercase().contains("burndeck"));
    // Nothing is offered to the agent.
    assert_eq!(
        ours["params"]["clientCapabilities"],
        json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false })
    );
}

// ---- unofficial: the billing endpoint ------------------------------------------------

#[test]
fn billing_statuses_are_classified_without_quoting_the_body() {
    let body = br#"{"error":"account someone@example.com is blocked"}"#;
    let class = |status, json| {
        let e = reading_from_billing_reply(status, json, body, NOW).unwrap_err();
        assert!(!e.detail.contains("someone"), "{}", e.detail);
        e.class
    };
    assert_eq!(class(401, true), FetchErrorClass::Expired);
    assert_eq!(class(403, true), FetchErrorClass::SignIn);
    assert_eq!(class(426, true), FetchErrorClass::Unsupported);
    assert_eq!(class(429, true), FetchErrorClass::RateLimited);
    assert_eq!(class(302, false), FetchErrorClass::Unknown);
    assert_eq!(class(503, false), FetchErrorClass::Network);
    assert_eq!(class(418, true), FetchErrorClass::Unknown);
    assert_eq!(class(200, false), FetchErrorClass::Parse, "an HTML page");
    assert_eq!(
        class(200, true),
        FetchErrorClass::Parse,
        "JSON without a period"
    );
    let e = reading_from_billing_reply(200, true, b"[1,2]", NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
    let e = reading_from_billing_reply(200, true, b"<html>", NOW).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);

    // A body that is the config itself, with the plan next to it.
    let mut bare = acp_result()["config"].clone();
    bare["subscriptionTier"] = json!("SuperGrok");
    let reading = reading_from_billing_reply(200, true, bare.to_string().as_bytes(), NOW).unwrap();
    assert_eq!(reading.plan.as_deref(), Some("SuperGrok"));
    assert_eq!(reading.windows[0].used, Some(0.25));
}

#[test]
fn expired_token_is_refused_before_any_request() {
    let home = TempHome::new("expired");
    home.auth(NOW + 30); // inside the safety margin
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);

    home.auth(NOW - 6 * HOUR);
    // Through the public chain too, with no log to fall back on.
    let e = unofficial_with(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);

    // The probe's fixture: expired at the start of the year.
    home.write(
        "auth.json",
        r#"{"https://auth.x.ai::00000000-0000-0000-0000-000000000000":{"key":"FIXTURE.NOT-A-REAL-TOKEN.FIXTURE","auth_mode":"oidc","refresh_token":"FIXTURE-NOT-A-REAL-REFRESH-TOKEN","expires_at":"2026-01-01T00:00:00.000000000Z","oidc_issuer":"https://auth.x.ai"}}"#,
    );
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);

    // An expiry that cannot be told counts as expired: no request.
    home.write(
        "auth.json",
        r#"{"https://auth.x.ai::x":{"key":"opaque-token","oidc_issuer":"https://auth.x.ai"}}"#,
    );
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Expired);
}

#[test]
fn jwt_and_file_must_both_allow_dispatch() {
    let home = TempHome::new("conflicting-expiry");
    for (exp, file) in [
        (NOW - DAY, Some(NOW + DAY)),
        (NOW + DAY, Some(NOW - DAY)),
        (0, Some(NOW + DAY)),
        (NOW - DAY, None),
    ] {
        let jwt = util::fake_jwt(&serde_json::json!({"exp":exp}).to_string());
        home.write(
            "auth.json",
            &serde_json::json!({"https://auth.x.ai::x":{"key":jwt,"expires_at":file}}).to_string(),
        );
        assert!(stored_login(&home.0).renewal_due(NOW));
        assert_eq!(
            billing_http(&home.0, &home.ctx(), &no_network)
                .unwrap_err()
                .class,
            FetchErrorClass::Expired
        );
    }
}

#[test]
fn missing_or_foreign_login_makes_no_request() {
    let home = TempHome::new("signedout");
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);

    // Grok Build 2.x: the endpoint rejects that kind of token.
    home.cursor_auth();
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);

    home.write("auth.json", "{}");
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);

    home.write("auth.json", "{ broken");
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);

    // A token that could smuggle a header is never sent.
    home.write(
        "auth.json",
        &json!({ "https://auth.x.ai::x": {
            "key": "bad token\r\nX: y", "expires_at": to_iso8601(NOW + HOUR) } })
        .to_string(),
    );
    let e = billing_http(&home.0, &home.ctx(), &no_network).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert!(!e.detail.contains("bad token"));
}

#[test]
fn a_valid_token_goes_to_the_transport_exactly_once() {
    let home = TempHome::new("valid");
    home.auth(NOW + 5 * HOUR);
    // The plan comes from the CLI's own log when the endpoint is silent.
    home.write(
        "logs/unified.jsonl",
        &format!("{}\n", log_line("2026-12-16T16:30:00.000Z", None)),
    );
    let calls = Cell::new(0);
    let body = fixture(HTTP)["response"]["body"].to_string();
    let transport = |c: &BillingCredentials, _: &Ctx| {
        calls.set(calls.get() + 1);
        assert_eq!(util::jwt_exp(&c.access_token), Some(NOW + 5 * HOUR));
        Ok(BillingReply {
            status: 200,
            is_json: true,
            body: body.clone().into_bytes(),
        })
    };
    let reading = unofficial_with(&home.0, &home.ctx(), &transport).unwrap();
    assert_eq!(reading.method, "billing-http");
    assert_eq!(reading.as_of, NOW);
    assert_eq!(reading.plan.as_deref(), Some("SuperGrok"));
    assert_eq!(calls.get(), 1);
}

// ---- unofficial: the log ----------------------------------------------------------------

#[test]
fn the_recorded_log_line_maps_with_its_own_time_as_as_of() {
    let line = log_line("2026-12-17T16:30:00.123Z", Some(25));
    assert!(contains(line.as_bytes(), BILLING_LOG_MSG.as_bytes()));
    let entry = parse_log_line(&line).unwrap();
    assert_eq!(entry.at, iso("2026-12-17T16:30:00Z"));
    assert_eq!(entry.plan.as_deref(), Some("SuperGrok"));
    let reading = reading_from_log_entry(&entry).unwrap();
    assert_eq!(reading.source, SourceKind::Unofficial);
    assert_eq!(reading.method, "cli-log");
    assert_eq!(reading.as_of, entry.at, "the line's time, not now");
    assert_eq!(reading.plan.as_deref(), Some("SuperGrok"));
    let w = &reading.windows[0];
    assert_eq!(
        (
            w.label.as_str(),
            w.kind,
            w.window_minutes,
            w.used,
            w.resets_at
        ),
        (
            "주간",
            WindowKind::Long,
            Some(10_080),
            Some(0.25),
            Some(reset())
        )
    );

    // The percent field is absent at 0 %.
    let entry = parse_log_line(&log_line("2026-12-16T16:30:00.000Z", None)).unwrap();
    assert_eq!(
        reading_from_log_entry(&entry).unwrap().windows[0].used,
        Some(0.0)
    );
}

#[test]
fn other_log_lines_are_ignored() {
    assert_eq!(parse_log_line(""), None);
    assert_eq!(parse_log_line("{ partial"), None);
    assert_eq!(
        parse_log_line(
            r#"{"ts":"2026-12-04T15:08:00.000Z","msg":"model catalog: fetch succeeded","ctx":{}}"#
        ),
        None
    );
    // The right message without a config, and one that cannot be dated.
    assert_eq!(
        parse_log_line(
            r#"{"ts":"2026-12-04T15:08:00.000Z","msg":"billing: fetched credits config","ctx":{}}"#
        ),
        None
    );
    assert_eq!(
        parse_log_line(r#"{"msg":"billing: fetched credits config","ctx":{"config":{}}}"#),
        None
    );
    // A line that merely quotes the message.
    assert_eq!(
        parse_log_line(
            r#"{"ts":"2026-12-04T15:08:00.000Z","msg":"debug","ctx":{"note":"billing: fetched credits config"}}"#
        ),
        None
    );
}

#[test]
fn the_last_billing_line_wins_and_a_torn_line_is_skipped() {
    let mut text = String::new();
    text.push_str(&log_line("2026-12-04T15:00:00.123Z", Some(2)));
    text.push('\n');
    text.push_str("{\"ts\":\"2026-12-04T15:08:00.000Z\",\"msg\":\"model catalog: fetch succeeded\",\"ctx\":{}}\n");
    text.push_str(&log_line("2026-12-11T15:30:00.000Z", Some(1)));
    text.push('\n');
    text.push_str(
        "{\"ts\":\"2026-12-12T00:00:00.000Z\",\"msg\":\"auth: proactive refresh completed\"}\n",
    );
    // The CLI is in the middle of writing the next billing line.
    text.push_str("{\"ts\":\"2026-12-17T16:30:00.123Z\",\"msg\":\"billing: fetched credits config\",\"ctx\":{\"conf");
    let entry = newest_log_entry(&mut Cursor::new(&text), text.len() as u64, u64::MAX).unwrap();
    assert_eq!(entry.at, iso("2026-12-11T15:30:00Z"));
    assert_eq!(entry.config["creditUsagePercent"], 1);
    assert_eq!(
        newest_log_entry(&mut Cursor::new("nothing\n"), 8, u64::MAX),
        None
    );
}

#[test]
fn unofficial_falls_back_to_the_log_but_not_after_429() {
    let home = TempHome::new("fallback");
    // Nothing to fall back on yet.
    let e = log_usage(&home.0).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    home.write("logs/unified.jsonl", "{\"msg\":\"hello\"}\n");
    let e = log_usage(&home.0).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);

    home.write(
        "logs/unified.jsonl",
        &format!("{}\n", log_line("2026-12-17T10:54:00.000Z", Some(2))),
    );

    // Expired token: no request, the log answers, dated by its line.
    home.auth(NOW - HOUR);
    let reading = unofficial_with(&home.0, &home.ctx(), &no_network).unwrap();
    assert_eq!(reading.method, "cli-log");
    assert_eq!(reading.as_of, iso("2026-12-17T10:54:00Z"));
    assert_eq!(reading.windows[0].used, Some(0.02));

    // No login at all: the log still answers.
    fs::remove_file(home.0.join("auth.json")).unwrap();
    let reading = unofficial_with(&home.0, &home.ctx(), &no_network).unwrap();
    assert_eq!(reading.method, "cli-log");

    // Valid token, transport failure: the log answers.
    home.auth(NOW + 5 * HOUR);
    let offline = |_: &BillingCredentials, _: &Ctx| Err(HttpError::Connect);
    let reading = unofficial_with(&home.0, &home.ctx(), &offline).unwrap();
    assert_eq!(reading.method, "cli-log");

    // HTTP 429: reported as it is.
    let limited = |_: &BillingCredentials, _: &Ctx| {
        Ok(BillingReply {
            status: 429,
            is_json: true,
            body: b"{}".to_vec(),
        })
    };
    let e = unofficial_with(&home.0, &home.ctx(), &limited).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::RateLimited);
}

#[test]
fn home_comes_from_the_account_then_the_environment() {
    let ctx = Ctx::new(NOW, "data", r"C:\Users\someone", |k| {
        (k == "GROK_HOME").then(|| r"D:\grok-home".to_string())
    });
    let mut account = AccountConfig::new("grok", Provider::Grok, "Grok", "Gk");
    assert_eq!(grok_home(&account, &ctx), PathBuf::from(r"D:\grok-home"));
    account.config_dir = Some(r"~\.grok-work".into());
    assert_eq!(
        grok_home(&account, &ctx),
        PathBuf::from(r"C:\Users\someone\.grok-work")
    );
    let plain = Ctx::new(NOW, "data", r"C:\Users\someone", |_| None);
    account.config_dir = None;
    assert_eq!(
        grok_home(&account, &plain),
        PathBuf::from(r"C:\Users\someone\.grok")
    );
}

// ---- live checks (never part of a normal run) ---------------------------------------------

fn print_result(result: &Result<Reading, FetchError>) {
    match result {
        Ok(reading) => println!("{}", serde_json::to_string_pretty(reading).unwrap()),
        Err(error) => println!("error: {error}"),
    }
}

/// Zero network, zero processes: this machine's Grok CLI log.
/// `cargo test -p burndeck-collect -- --ignored grok_log_live --nocapture`
#[test]
#[ignore = "reads this machine's Grok CLI log"]
fn grok_log_live() {
    let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-live-test"));
    let started = Instant::now();
    let result = log_usage(&detect::grok_home(&ctx));
    println!("log scrape took {} ms", started.elapsed().as_millis());
    print_result(&result);
    if let Ok(reading) = &result {
        println!("value is {} min old", (ctx.now - reading.as_of) / 60);
    }
}

/// The official chain once: `grok usage --json`, then one agent run. Prints
/// per-step timings. The agent is not started when the stored login is due
/// for renewal (the collector's own guard).
/// `cargo test -p burndeck-collect -- --ignored grok_official_live --nocapture`
#[test]
#[ignore = "starts the Grok CLI: `grok usage --json` and one `grok agent stdio`"]
fn grok_official_live() {
    let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-live-test"));
    let found = exe::find(Provider::Grok, None, &ctx).expect("grok executable");
    let home = detect::grok_home(&ctx);
    let install = Install {
        exe: &found.path,
        home: &home,
        home_is_explicit: false,
    };
    println!(
        "exe via {}, managed install: {}, build {}",
        found.via.as_str(),
        install.is_managed(),
        install.build_id()
    );
    let login = stored_login(&home);
    println!(
        "stored login: oidc {}, expires in {:?} min, renewal due: {}",
        login.has_oidc_login,
        login.expires_at.map(|t| (t - ctx.now) / 60),
        login.renewal_due(ctx.now)
    );
    let memo = RouteMemo::new();
    let started = Instant::now();
    let result = official_with(
        &install,
        false,
        &ctx,
        &memo,
        &|cmd| {
            let out = proc::run(cmd);
            if let Ok(out) = &out {
                println!(
                    "grok usage --json: exit {:?}, {} ms, stdout {} bytes",
                    out.exit_code,
                    out.elapsed.as_millis(),
                    out.stdout.len()
                );
            }
            out
        },
        &|cmd, client_name| {
            let (outcome, trace) = acp_billing(cmd, client_name);
            println!(
                "agent: initialize {:?} ms, billing {:?} ms, exited by itself: {}, total {} ms",
                trace.initialize.map(|d| d.as_millis()),
                trace.billing.map(|d| d.as_millis()),
                trace.exited_by_itself,
                trace.total.as_millis()
            );
            outcome
        },
    );
    println!("chain took {} ms", started.elapsed().as_millis());
    println!(
        "shell route remembered: {}",
        memo.is_remembered(&found.path, &install.build_id(), ctx.now)
    );
    print_result(&result);
}

/// ONE request to the unofficial billing endpoint with the stored token
/// (never refreshed; refused without a request when it is expired). Mind
/// the testing rules in README.md: this is not for routine runs.
/// `cargo test -p burndeck-collect -- --ignored grok_billing_http_live --nocapture`
#[test]
#[ignore = "one live call to an unofficial endpoint"]
fn grok_billing_http_live() {
    let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-live-test"));
    let started = Instant::now();
    let result = billing_http(&detect::grok_home(&ctx), &ctx, &send_billing);
    println!("billing endpoint took {} ms", started.elapsed().as_millis());
    print_result(&result);
}
