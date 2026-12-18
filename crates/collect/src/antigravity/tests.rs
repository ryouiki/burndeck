//! Tests of the Antigravity collector: the parser over the recorded
//! (all-unused) sample of `probes/antigravity/`, synthetic buckets with
//! usage, the failure texts, and the collector behind its seams. No agy,
//! no network; the one live check at the end is `#[ignore]`.

use super::*;
use burndeck_core::model::WindowKind;
use burndeck_core::time::{parse_iso8601, to_iso8601, HOUR, MINUTE};
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

const USAGE: &str = include_str!("../../tests/fixtures/antigravity.usage.redacted.json");
const ERRORS: &str = include_str!("../../tests/fixtures/antigravity.errors.redacted.txt");

/// The instant the recorded sample was answered: its sliding reset times
/// are exactly this plus the window lengths.
const ANSWERED: &str = "2026-12-17T12:00:00Z";

fn iso(text: &str) -> EpochSecs {
    parse_iso8601(text).unwrap()
}

fn now() -> EpochSecs {
    iso(ANSWERED)
}

fn sample() -> Value {
    serde_json::from_str(USAGE).unwrap()
}

/// The sample as agy prints it: one line.
fn sample_stdout() -> String {
    sample().to_string()
}

/// Label, kind, scope, used share, "has a reset time".
type Row<'a> = (&'a str, WindowKind, Option<&'a str>, Option<f64>, bool);

fn summary(reading: &Reading) -> Vec<Row<'_>> {
    reading
        .windows
        .iter()
        .map(|w| {
            (
                w.label.as_str(),
                w.kind,
                w.scope.as_deref(),
                w.used,
                w.resets_at.is_some(),
            )
        })
        .collect()
}

fn close(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 1e-9)
}

/// The error lines the probe recorded (`Error: ...`), in file order.
fn recorded_errors() -> Vec<&'static str> {
    ERRORS.lines().filter(|l| l.starts_with("Error:")).collect()
}

// ---- the recorded sample ------------------------------------------------------

#[test]
fn the_all_unused_sample_maps_to_four_not_started_windows() {
    let reading = reading_from_usage_output(Some(0), &sample_stdout(), "", now()).unwrap();
    assert_eq!(reading.source, SourceKind::Official);
    assert_eq!(reading.method, "agy-usage");
    assert_eq!(reading.plan, None, "the answer does not name the plan");
    assert_eq!(reading.as_of, now());
    assert_eq!(
        summary(&reading),
        [
            // The sliding placeholder (now + length) is not a reset time.
            (
                "Gemini 주간",
                WindowKind::Long,
                Some("gemini"),
                Some(0.0),
                false
            ),
            (
                "Gemini 5시간",
                WindowKind::Short,
                Some("gemini"),
                Some(0.0),
                false
            ),
            // No reset_time at all in the answer.
            (
                "Claude and GPT 주간",
                WindowKind::Long,
                Some("3p"),
                Some(0.0),
                false
            ),
            (
                "Claude and GPT 5시간",
                WindowKind::Short,
                Some("3p"),
                Some(0.0),
                false
            ),
        ]
    );
    assert_eq!(reading.windows[0].window_minutes, Some(10_080));
    assert_eq!(reading.windows[1].window_minutes, Some(300));
    assert!(reading.is_usable(), "0 % is a number");
    for w in &reading.windows {
        assert!(
            normalize::effective(w, reading.as_of, reading.as_of + 600).not_started,
            "{}",
            w.label
        );
    }

    // primary_scope chooses the pool; core pairs weekly and 5 h by scope.
    for scope in ["gemini", "3p"] {
        let long = reading.long(Some(scope)).unwrap();
        let short = reading.short(Some(scope)).unwrap();
        assert_eq!(long.scope.as_deref(), Some(scope));
        assert_eq!(short.scope.as_deref(), Some(scope));
        assert_eq!(long.kind, WindowKind::Long);
        assert_eq!(short.kind, WindowKind::Short);
    }
    // Without a choice: one pool, both windows from it.
    let long = reading.long(None).unwrap();
    assert_eq!(reading.short(None).unwrap().scope, long.scope);
}

#[test]
fn the_sliding_placeholder_is_recognised_against_the_time_of_the_answer() {
    let groups = sample()["command"]["data"]["groups"].clone();
    // Our clock a little off the server's: still inside the tolerance.
    for skew in [-2 * MINUTE, 2 * MINUTE] {
        let reading = reading_from_groups(&groups, now() + skew).unwrap();
        assert!(reading.windows.iter().all(|w| w.resets_at.is_none()));
    }
    // Far outside it the value cannot be told from a real reset time and
    // is passed on as reported (the limit of this rule; see NOTES.md).
    let reading = reading_from_groups(&groups, now() + HOUR).unwrap();
    assert_eq!(
        reading.windows[0].resets_at,
        Some(iso("2026-12-24T12:00:00Z"))
    );
    assert_eq!(
        reading.windows[1].resets_at,
        Some(iso("2026-12-17T17:00:00Z"))
    );
    assert_eq!(reading.windows[2].resets_at, None, "never invented");
}

// ---- synthetic buckets ----------------------------------------------------------

#[test]
fn partially_used_buckets_keep_their_usage_and_real_reset_times() {
    let groups = json!([
        { "name": "Gemini Models", "buckets": [
            { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
              "remaining_fraction": 0.62, "reset_time": "2026-12-21T09:00:00Z" },
            { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h",
              "remaining_fraction": 0.2, "reset_time": "2026-12-17T19:30:00Z" }
        ] },
        { "name": "Claude and GPT models", "buckets": [
            { "id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
              "remaining_fraction": 1 },
            // Untouched, with the sliding placeholder.
            { "id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h",
              "remaining_fraction": 1, "reset_time": to_iso8601(now() + 5 * HOUR) }
        ] }
    ]);
    let reading = reading_from_groups(&groups, now()).unwrap();
    let w = &reading.windows;
    assert!(close(w[0].used, 0.38), "used = 1 - remaining");
    assert_eq!(w[0].resets_at, Some(iso("2026-12-21T09:00:00Z")));
    assert!(close(w[1].used, 0.8));
    assert_eq!(w[1].resets_at, Some(iso("2026-12-17T19:30:00Z")));
    assert_eq!((w[2].used, w[2].resets_at), (Some(0.0), None));
    assert_eq!((w[3].used, w[3].resets_at), (Some(0.0), None));

    // Default rule: the most used pool leads; the other can be chosen.
    assert_eq!(reading.long(None).unwrap().label, "Gemini 주간");
    assert_eq!(reading.short(None).unwrap().label, "Gemini 5시간");
    assert_eq!(
        reading.long(Some("3p")).unwrap().label,
        "Claude and GPT 주간"
    );
    assert_eq!(
        reading.short(Some("3P")).unwrap().label,
        "Claude and GPT 5시간"
    );

    // A bucket that is in use and whose reset happens to lie a full window
    // ahead keeps it: only an untouched bucket has a placeholder.
    let groups = json!([{ "name": "Gemini Models", "buckets": [
        { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.99,
          "reset_time": to_iso8601(now() + 5 * HOUR) } ] }]);
    let reading = reading_from_groups(&groups, now()).unwrap();
    assert_eq!(reading.windows[0].resets_at, Some(now() + 5 * HOUR));
}

#[test]
fn odd_buckets_never_panic_and_never_invent_numbers() {
    let groups = json!([
        { "name": "Gemini Models", "buckets": [
            { "id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.5,
              "disabled": true },
            { "id": "gemini-5h", "window": "5h", "remaining_amount": 12,
              "reset_in_seconds": 600 },
            { "id": "gemini-daily", "name": "Daily Limit Remaining", "remaining_fraction": "0.25",
              "reset_time": "0001-01-01T00:00:00Z" },
            { "id": "mystery", "name": "Burst Allowance", "remaining_fraction": 1.7 },
            { "remaining_fraction": -0.5, "window": "30 days", "reset_time": 12 },
            "junk", null, 7
        ] },
        { "name": "Empty group", "buckets": [] },
        { "name": "No buckets at all" },
        "junk"
    ]);
    let reading = reading_from_groups(&groups, now()).unwrap();
    let w = &reading.windows;
    assert_eq!(w.len(), 5);
    assert!(w.iter().all(|w| w.scope.as_deref() == Some("gemini")));

    assert_eq!(w[0].label, "Gemini 주간 (사용 안 함)");
    assert_eq!(w[0].used, None, "a disabled bucket has no number");

    assert_eq!(w[1].label, "Gemini 5시간 (12회 남음)");
    assert_eq!(w[1].used, None, "a count without a total is no share");
    assert_eq!(w[1].resets_at, Some(now() + 600));

    assert_eq!(w[2].label, "Gemini 1일");
    assert_eq!(w[2].window_minutes, Some(1_440));
    assert_eq!(w[2].kind, WindowKind::Other);
    assert!(close(w[2].used, 0.75));
    assert_eq!(w[2].resets_at, None, "a sentinel is not a time");

    assert_eq!(w[3].label, "Gemini Burst Allowance");
    assert_eq!(w[3].window_minutes, None);
    assert_eq!(w[3].used, Some(0.0), "clamped");

    assert_eq!(w[4].label, "Gemini 월간");
    assert_eq!(w[4].window_minutes, Some(43_200));
    assert_eq!(w[4].used, Some(1.0), "clamped");
    assert_eq!(w[4].resets_at, None);
}

#[test]
fn a_plan_without_metered_buckets_is_unsupported() {
    let pooled = json!([
        { "name": "Workspace shared pool",
          "description": "Quota is shared across your organisation." }
    ]);
    for groups in [pooled, json!([]), json!([{ "name": "x", "buckets": [] }])] {
        let e = reading_from_groups(&groups, now()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unsupported);
        assert_eq!(e.detail, NO_METERED_BUCKETS_DETAIL);
    }
    // Through the whole output parser, as a successful run.
    let mut doc = sample();
    doc["command"]["data"]["groups"] = json!([{ "name": "Workspace shared pool" }]);
    let e = reading_from_usage_output(Some(0), &doc.to_string(), "", now()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NO_METERED_BUCKETS_DETAIL);
}

#[test]
fn scopes_are_stable_names_not_wording() {
    let scope_of = |group: Value| {
        let reading = reading_from_groups(&json!([group]), now()).unwrap();
        reading.windows[0].scope.clone().unwrap()
    };
    // From the bucket ids, whatever the group is called.
    assert_eq!(
        scope_of(json!({ "name": "Renamed Family", "buckets": [
            { "id": "3p-weekly", "window": "weekly", "remaining_fraction": 1 } ] })),
        "3p"
    );
    assert_eq!(
        scope_of(json!({ "name": "Flash", "buckets": [
            { "id": "Gemini_Flash-5h", "remaining_fraction": 1 } ] })),
        "gemini-flash"
    );
    // Without usable ids: the family the name points at.
    assert_eq!(
        scope_of(json!({ "name": "Gemini Models", "buckets": [
            { "name": "Weekly Limit Remaining", "remaining_fraction": 1 } ] })),
        "gemini"
    );
    assert_eq!(
        scope_of(json!({ "name": "Claude and GPT models", "buckets": [
            { "id": "weekly", "remaining_fraction": 1 } ] })),
        "3p"
    );
    // Else the name as a slug, else a numbered group.
    assert_eq!(
        scope_of(json!({ "name": "Llama & Friends!", "buckets": [
            { "window": "weekly", "remaining_fraction": 1 } ] })),
        "llama-friends"
    );
    assert_eq!(
        scope_of(json!({ "buckets": [ { "window": "weekly", "remaining_fraction": 1 } ] })),
        "group-1"
    );

    assert_eq!(display_name("Gemini Models"), "Gemini");
    assert_eq!(display_name("Claude and GPT models"), "Claude and GPT");
    assert_eq!(display_name("Models"), "Models");
    assert_eq!(display_name(" Gemini Flash "), "Gemini Flash");
}

#[test]
fn window_lengths_are_read_from_text() {
    let cases: [(&str, Option<u32>); 22] = [
        ("5h", Some(300)),
        ("weekly", Some(10_080)),
        ("gemini-5h", Some(300)),
        ("3p-5h", Some(300)),
        ("3p-weekly", Some(10_080)),
        ("Five Hour Limit Remaining", Some(300)),
        ("Weekly Limit Remaining", Some(10_080)),
        ("five-hour", Some(300)),
        ("24h", Some(1_440)),
        ("7d", Some(10_080)),
        ("7 days", Some(10_080)),
        ("1w", Some(10_080)),
        ("90 min", Some(90)),
        ("monthly", Some(43_200)),
        ("daily", Some(1_440)),
        ("per day", Some(1_440)),
        ("hourly", Some(60)),
        ("3p", None),
        ("gemini", None),
        ("holiday", None),
        ("model5high", None),
        ("", None),
    ];
    for (text, expected) in cases {
        assert_eq!(minutes_from_text(text), expected, "{text:?}");
    }
    assert_eq!(minutes_from_text("0h"), None);
    assert_eq!(minutes_from_text("99999999999999999999h"), None);
}

#[test]
fn the_text_form_is_the_fallback_when_the_data_block_is_missing() {
    let mut doc = sample();
    doc.as_object_mut().unwrap().remove("command");
    let reading = reading_from_usage_output(Some(0), &doc.to_string(), "", now()).unwrap();
    // Same four windows as from the data block, scopes included.
    let full = reading_from_usage_output(Some(0), &sample_stdout(), "", now()).unwrap();
    assert_eq!(reading, full);

    // A partially used text line.
    let groups = groups_from_text(
        "Gemini Models\tWeekly Limit Remaining\t62%\t2026-12-21T09:00:00Z\nnot a row\n\t\t\t\n",
    );
    let reading = reading_from_groups(&groups, now()).unwrap();
    assert_eq!(reading.windows.len(), 1);
    assert!(close(reading.windows[0].used, 0.38));
    assert_eq!(
        reading.windows[0].resets_at,
        Some(iso("2026-12-21T09:00:00Z"))
    );
}

// ---- failures ---------------------------------------------------------------------

#[test]
fn recorded_error_texts_are_classified() {
    let errors = recorded_errors();
    assert_eq!(errors.len(), 2, "the two errors the probe saw");
    for error in &errors {
        assert_eq!(classify_failure(error), FetchErrorClass::Network, "{error}");
    }
    // The run of `agy usage --json` without a network: exit 1, empty
    // stdout, the message on stderr.
    let offline = errors
        .iter()
        .find(|e| e.contains("retrieving quota summary"))
        .unwrap();
    let e = reading_from_usage_output(Some(1), "", offline, now()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Network);
    assert_eq!(e.detail, "agy usage failed (exit 1)");

    // The signed-out templates found in the executable (never observed).
    let templates: Vec<&str> = ERRORS
        .lines()
        .filter_map(|l| l.strip_prefix("##   "))
        .collect();
    assert_eq!(templates.len(), 2);
    for template in templates {
        assert_eq!(
            classify_failure(template),
            FetchErrorClass::SignIn,
            "{template}"
        );
        let e = reading_from_usage_output(Some(1), "", template, now()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::SignIn);
        assert_eq!(e.detail, NOT_SIGNED_IN_DETAIL);
    }
    // The successful lines of the file are not failures of any class.
    assert_eq!(
        classify_failure("Signed in as someone@example.com (Google OAuth)."),
        FetchErrorClass::Unknown
    );
}

#[test]
fn enterprise_quota_summary_failure_has_its_own_safe_detail() {
    let stderr = "Error: no quota summary is available for this account\r\n";
    assert_eq!(classify_failure(stderr), FetchErrorClass::Unsupported);
    let e = official_with(
        Path::new("agy.exe"),
        &ctx_at(now()),
        &|_| Ok(output(1, "", stderr, 5)),
        &|| panic!("the explicit error needs no credential check"),
    )
    .unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NO_QUOTA_SUMMARY_DETAIL);

    let doc = json!({
        "status": "ERROR",
        "error": "No quota summary is available for this account.",
        "message": "account: someone@example.com",
    });
    let e = reading_from_usage_output(Some(0), &doc.to_string(), "", now()).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NO_QUOTA_SUMMARY_DETAIL);
    assert!(reading_from_usage_output(Some(0), &sample_stdout(), stderr, now()).is_ok());
}

#[test]
fn generic_quota_and_unsupported_errors_do_not_imply_enterprise() {
    for (message, expected) in [
        (
            "Error: no quota summary is available for this account: network timeout",
            FetchErrorClass::Network,
        ),
        ("Error: quota summary missing", FetchErrorClass::Unknown),
        ("Error: unknown command usage", FetchErrorClass::Unsupported),
    ] {
        let e = reading_from_usage_output(Some(1), "", message, now()).unwrap_err();
        assert_eq!(e.class, expected, "{message}");
        assert_eq!(e.detail, "agy usage failed (exit 1)");
    }
}

#[test]
fn other_failure_texts() {
    let class = classify_failure;
    assert_eq!(
        class("oauth2: \"invalid_grant\" \"Token has been expired or revoked.\""),
        FetchErrorClass::Expired
    );
    assert_eq!(
        class("Error: googleapi: Error 429: Resource exhausted"),
        FetchErrorClass::RateLimited
    );
    assert_eq!(
        class("Error: rate limit exceeded, retry later"),
        FetchErrorClass::RateLimited
    );
    assert_eq!(
        class("Error: usage isn\u{2019}t available when signed in with a Gemini API key"),
        FetchErrorClass::Unsupported
    );
    assert_eq!(
        class("Error: unknown command \"usage\" for \"agy\""),
        FetchErrorClass::Unsupported
    );
    assert_eq!(
        class("Error: flag provided but not defined: -log-file"),
        FetchErrorClass::Unsupported
    );
    assert_eq!(
        class("googleapi: Error 403: PERMISSION_DENIED"),
        FetchErrorClass::Unsupported
    );
    assert_eq!(class("Error: 401 UNAUTHENTICATED"), FetchErrorClass::SignIn);
    assert_eq!(
        class("lookup daily-cloudcode-pa.googleapis.com: no such host"),
        FetchErrorClass::Network
    );
    assert_eq!(class("context deadline exceeded"), FetchErrorClass::Network);
    assert_eq!(class("panic: something else"), FetchErrorClass::Unknown);
    assert_eq!(class(""), FetchErrorClass::Unknown);
    // Digits inside a longer number are not a status code.
    assert_eq!(class("request 14290 failed"), FetchErrorClass::Unknown);
}

#[test]
fn outputs_that_are_not_an_answer_are_errors_not_zeroes() {
    let read = |exit: Option<i32>, stdout: &str, stderr: &str| {
        reading_from_usage_output(exit, stdout, stderr, now()).unwrap_err()
    };
    let e = read(Some(0), "", "");
    assert_eq!(e.class, FetchErrorClass::Parse);
    let e = read(Some(0), "Gemini Models\tWeekly\t100%", "");
    assert_eq!(e.class, FetchErrorClass::Parse, "text mode is not parsed");
    let e = read(Some(0), r#"{"status":"SUCCESS"}"#, "");
    assert_eq!(e.class, FetchErrorClass::Parse);
    let e = read(Some(0), "[1,2,3]", "");
    assert_eq!(e.class, FetchErrorClass::Parse);

    // A failed run that says nothing recognisable.
    let e = read(
        Some(1),
        "",
        "Error: something broke for someone@example.com",
    );
    assert_eq!(e.class, FetchErrorClass::Unknown);
    assert_eq!(e.detail, "agy usage failed (exit 1)");
    assert!(!e.detail.contains("someone"), "agy's text is never quoted");
    let e = read(None, "", "");
    assert_eq!(e.detail, "agy usage failed");

    // An envelope that reports a failure itself.
    let e = read(
        Some(0),
        r#"{"status":"ERROR","error":"You are not logged into Antigravity."}"#,
        "",
    );
    assert_eq!(e.class, FetchErrorClass::SignIn);
    let e = read(Some(1), r#"{"status":"ERROR"}"#, "dial tcp: i/o timeout");
    assert_eq!(e.class, FetchErrorClass::Network);

    // A banner before the JSON is tolerated.
    let stdout = format!("warning: something\n{}", sample_stdout());
    assert!(reading_from_usage_output(Some(0), &stdout, "", now()).is_ok());
}

// ---- the collector behind its seams ---------------------------------------------------

fn output(exit_code: i32, stdout: &str, stderr: &str, elapsed_secs: u64) -> proc::Output {
    proc::Output {
        exit_code: Some(exit_code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        timed_out: false,
        stdout_truncated: false,
        elapsed: Duration::from_secs(elapsed_secs),
    }
}

fn ctx_at(now: EpochSecs) -> Ctx {
    Ctx::new(now, "data", "home", |_| None)
}

#[test]
fn the_reading_is_dated_at_the_end_of_the_run() {
    // agy takes about five seconds; the placeholder is "answer time + length".
    let started = now() - 5;
    let calls = Cell::new(0);
    let reading = official_with(
        Path::new("agy.exe"),
        &ctx_at(started),
        &|_| {
            calls.set(calls.get() + 1);
            Ok(output(0, &sample_stdout(), "", 5))
        },
        &|| panic!("the credential store is only asked after an unexplained failure"),
    )
    .unwrap();
    assert_eq!(calls.get(), 1, "one run per fetch");
    assert_eq!(reading.as_of, now());
    assert!(reading.windows.iter().all(|w| w.resets_at.is_none()));
    assert_eq!(reading.windows.len(), 4);
}

#[test]
fn not_installed_and_not_signed_in_are_told_apart() {
    let agy = Path::new("agy.exe");
    let ctx = ctx_at(now());
    let stored = || true;
    let not_stored = || false;

    // Not installed: the executable is gone between lookup and start.
    let e = official_with(agy, &ctx, &|_| Err(ProcError::NotFound), &stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NOT_INSTALLED_DETAIL);

    // ... or was never found.
    let mut account = AccountConfig::new("gemini", Provider::Gemini, "Gemini", "Ge");
    account.exe = Some(r"C:\no-such-folder\agy.exe".to_string());
    let e = official(&account, &ctx).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NOT_INSTALLED_DETAIL);

    // Not signed in, said in words.
    let said = |_: &Cmd| {
        Ok(output(
            1,
            "",
            "Error: not signed in; run `agy login` to sign in first",
            1,
        ))
    };
    let e = official_with(agy, &ctx, &said, &stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert_eq!(e.detail, NOT_SIGNED_IN_DETAIL);

    // An unexplained failure: the credential store breaks the tie.
    let silent = |_: &Cmd| Ok(output(1, "", "Error: exit status 1", 1));
    let e = official_with(agy, &ctx, &silent, &not_stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::SignIn);
    assert_eq!(e.detail, NOT_SIGNED_IN_DETAIL);
    let e = official_with(agy, &ctx, &silent, &stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unknown);

    // An explained failure is never turned into "sign in".
    let offline = |_: &Cmd| Ok(output(1, "", recorded_errors()[1], 7));
    let e = official_with(agy, &ctx, &offline, &not_stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Network);
    let pooled = |_: &Cmd| {
        Ok(output(
            0,
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#,
            "",
            5,
        ))
    };
    let e = official_with(agy, &ctx, &pooled, &not_stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert_eq!(e.detail, NO_METERED_BUCKETS_DETAIL);
}

#[test]
fn timeouts_and_oversized_output_are_errors() {
    let agy = Path::new("agy.exe");
    let ctx = ctx_at(now());
    let stored = || true;
    let timed_out = |_: &Cmd| {
        Ok(proc::Output {
            exit_code: None,
            timed_out: true,
            ..output(0, "", "", 45)
        })
    };
    let e = official_with(agy, &ctx, &timed_out, &stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Network);
    assert_eq!(e.detail, "agy usage timed out");

    let truncated = |_: &Cmd| {
        Ok(proc::Output {
            stdout_truncated: true,
            ..output(0, "{", "", 5)
        })
    };
    let e = official_with(agy, &ctx, &truncated, &stored).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Parse);
}

#[test]
fn there_is_no_unofficial_source() {
    let account = AccountConfig::new("gemini", Provider::Gemini, "Gemini", "Ge");
    let e = unofficial(&account, &ctx_at(now())).unwrap_err();
    assert_eq!(e.class, FetchErrorClass::Unsupported);
    assert!(e.detail.contains("no unofficial source"));
}

/// A batch file stands in for agy: it answers only when it is called the
/// way the probe verified (`--log-file NUL` before the subcommand) and
/// with the updater switched off and no inherited harness settings.
#[test]
fn agy_usage_isolates_the_harness_and_passes_log_file_before_the_subcommand() {
    let dir = std::env::temp_dir().join(format!("bd-agy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut doc = sample();
    // `%` would be expanded by the batch file.
    doc.as_object_mut().unwrap().remove("response");
    let line = doc.to_string();
    assert!(!line.contains(['%', '&', '|', '<', '>', '^']), "batch-safe");
    let script: PathBuf = dir.join("agy.cmd");
    fs::write(
        &script,
        format!(
            "@echo off\r\n\
             if not \"%~1 %~2 %~3 %~4\"==\"--log-file NUL usage --json\" exit /b 2\r\n\
             if not \"%AGY_CLI_DISABLE_AUTO_UPDATE%\"==\"true\" exit /b 3\r\n\
             if defined ANTIGRAVITY_BD_TEST exit /b 4\r\n\
             if defined AGY_BD_TEST exit /b 5\r\n\
             if defined GEMINI_HOME exit /b 6\r\n\
             if defined SSH_CONNECTION exit /b 7\r\n\
             if defined SSH_CLIENT exit /b 8\r\n\
             if defined SSH_TTY exit /b 9\r\n\
             echo {line}\r\n"
        ),
    )
    .unwrap();

    let ctx = Ctx::new(now(), dir.join("data"), dir.join("home"), |_| None);
    let inherited = [
        "ANTIGRAVITY_BD_TEST",
        "AGY_BD_TEST",
        "GEMINI_HOME",
        "SSH_CONNECTION",
        "SSH_CLIENT",
        "SSH_TTY",
        "AGY_CLI_DISABLE_AUTO_UPDATE",
    ]
    .map(|key| (key, std::env::var_os(key)));
    for (key, _) in &inherited {
        std::env::set_var(key, "false");
    }
    let started = Instant::now();
    let result = official_with(&script, &ctx, &proc::run, &|| true);
    for (key, value) in inherited {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
    let _ = fs::remove_dir_all(&dir);
    let reading = result.unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(reading.windows.len(), 4);
    assert_eq!(reading.windows[0].scope.as_deref(), Some("gemini"));
    assert_eq!(reading.windows[3].scope.as_deref(), Some("3p"));
}

// ---- live check (never part of a normal run) ---------------------------------------------

/// One `agy --log-file NUL usage --json` on this machine: boots the whole
/// agy runtime (about 5 s, 190 MB) and makes agy call its backend. Prints
/// usage numbers only.
/// `cargo test -p burndeck-collect -- --ignored agy_usage_live --nocapture`
#[test]
#[ignore = "starts agy once (about 5 s, backend calls by agy itself)"]
fn agy_usage_live() {
    let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-live-test"));
    let account = AccountConfig::new("gemini", Provider::Gemini, "Gemini", "Ge");
    let started = Instant::now();
    let result = official(&account, &ctx);
    println!("agy usage took {} ms", started.elapsed().as_millis());
    match &result {
        Ok(reading) => println!("{}", serde_json::to_string_pretty(reading).unwrap()),
        Err(error) => println!("error: {error}"),
    }
}
