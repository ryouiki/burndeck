//! Gemini through the Antigravity CLI (`agy`).
//!
//! Ported from the verified probe in `probes/antigravity/` (see `NOTES.md`
//! there for what was observed and what is an assumption).
//!
//! | path | how | `Reading::method` |
//! |---|---|---|
//! | official | `agy --log-file NUL usage --json` | `agy-usage` |
//! | unofficial | none (see [`unofficial`]) | |
//!
//! The answer is `command.data.groups[].buckets[]`: one group per model
//! family, each with a weekly and a 5 hour bucket that state the fraction
//! **remaining**. Every bucket becomes a window scoped by its group
//! (`"gemini"`, `"3p"`), so that `AccountConfig::primary_scope` can choose
//! the pool the ring follows; core pairs the weekly and the 5 hour window
//! of one scope.
//!
//! What is verified on the probe machine (agy 1.5.32, a personal account):
//! the JSON shape with four untouched buckets, and the network failure
//! text. **Never observed**: a bucket with usage, a real reset time, the
//! signed-out output. `used = 1 - remaining_fraction` follows the field
//! name and the CLI's own text output. Separately, agy 1.6.0 on Gemini
//! Enterprise Standard reported no quota summary on stderr and exited 1.
//!
//! The call is not a light query: it boots the whole agy runtime (about
//! 5 s, 190 MB, three or more backend calls). It gets a generous timeout
//! and its process tree is gone when the call returns. Poll it rarely
//! (core's floor for this provider is 30 minutes).
//!
//! One login per OS user: agy keeps it in the Windows credential manager
//! and has no per-account home, so `AccountConfig::config_dir` is not used
//! here. Whichever account agy is signed in with (personal or a Workspace
//! one on a work PC) is the one that is read; neither the plan nor the
//! account is part of the answer.

use std::path::Path;
use std::time::Duration;

use burndeck_core::config::AccountConfig;
use burndeck_core::model::{
    FetchError, FetchErrorClass, Provider, Reading, SourceKind, UsageWindow,
};
use burndeck_core::normalize::{self, FIVE_HOURS_MIN, MONTH_MIN, WEEK_MIN};
use burndeck_core::time::EpochSecs;
use serde_json::{json, Value};

use crate::codex::window_label;
use crate::proc::{self, Cmd, ProcError};
use crate::{detect, exe, util, Ctx};

pub const METHOD_USAGE: &str = "agy-usage";

/// Detail of the `unsupported` error when the CLI is not installed. Fixed,
/// so that the UI can tell it from the other reasons and hide the tile.
pub const NOT_INSTALLED_DETAIL: &str = "agy executable not found";

/// Detail of the `unsupported` error for a login that has no metered
/// buckets: a shared-pool Workspace plan, whose quota only the admin
/// console shows.
pub const NO_METERED_BUCKETS_DETAIL: &str = "no metered quota buckets for this plan";

/// agy explicitly reports no quota summary for this account. Keep this
/// separate from a successful JSON response with no metered buckets.
pub const NO_QUOTA_SUMMARY_DETAIL: &str = FetchError::AGY_NO_QUOTA_SUMMARY;

/// Detail of the `signin` error.
pub const NOT_SIGNED_IN_DETAIL: &str = "agy is not signed in; run agy login";

/// Hard limit for one run (measured: 4.9 to 5.9 s, 7.4 s when offline).
const USAGE_TIMEOUT: Duration = Duration::from_secs(45);
const STDOUT_CAP: usize = 1024 * 1024;

/// Longest scope name handed to core.
const MAX_SCOPE_CHARS: usize = 32;

/// The command of the one real read.
///
/// - `--log-file NUL` is a global flag and must come before the
///   subcommand. Without it every run adds a log file that holds the
///   account e-mail to agy's own log folder;
/// - `AGY_CLI_DISABLE_AUTO_UPDATE`: a poll must never be what updates agy;
/// - stdin is closed by `proc::run`, the working directory is a neutral
///   one (agy sets up a workspace for the directory it is started in).
fn usage_cmd(agy: &Path, ctx: &Ctx) -> Cmd {
    Cmd::new(agy)
        .in_group(&ctx.children)
        .args(["--log-file", "NUL", "usage", "--json"])
        // Do not inherit the launching IDE or CLI's session and home.
        .env_remove_prefix("ANTIGRAVITY_")
        .env_remove_prefix("AGY_")
        .env_remove("GEMINI_HOME")
        // agy skips Windows Credential Manager when it detects an SSH session.
        .env_remove("SSH_CONNECTION")
        .env_remove("SSH_CLIENT")
        .env_remove("SSH_TTY")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("NO_COLOR", "1")
        .cwd(ctx.neutral_cwd())
        .timeout(USAGE_TIMEOUT)
        .stdout_cap(STDOUT_CAP)
}

/// Official collector: one `agy usage --json`.
///
/// agy does all authentication itself; nothing of its login is read here
/// (`agy login --status` is not used either: it makes agy call the OAuth
/// token endpoint). Errors that the tile has to tell apart:
///
/// | situation | class | detail |
/// |---|---|---|
/// | agy not installed | `unsupported` | [`NOT_INSTALLED_DETAIL`] |
/// | not signed in | `signin` | [`NOT_SIGNED_IN_DETAIL`] |
/// | account without a quota summary | `unsupported` | [`NO_QUOTA_SUMMARY_DETAIL`] |
/// | no metered buckets in JSON | `unsupported` | [`NO_METERED_BUCKETS_DETAIL`] |
/// | offline, timeout | `network` | |
pub fn official(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let Some(found) = exe::find(Provider::Gemini, account.exe.as_deref(), ctx) else {
        return Err(FetchError::unsupported(NOT_INSTALLED_DETAIL));
    };
    official_with(&found.path, ctx, &proc::run, &|| {
        detect::credential_exists(detect::AGY_CREDENTIAL_TARGET)
    })
}

fn official_with(
    agy: &Path,
    ctx: &Ctx,
    run: &dyn Fn(&Cmd) -> Result<proc::Output, ProcError>,
    login_stored: &dyn Fn() -> bool,
) -> Result<Reading, FetchError> {
    let out = run(&usage_cmd(agy, ctx)).map_err(|e| match e {
        ProcError::NotFound => FetchError::unsupported(NOT_INSTALLED_DETAIL),
        other => other.to_fetch_error(),
    })?;
    if out.timed_out {
        return Err(FetchError::network("agy usage timed out"));
    }
    if out.stdout_truncated {
        return Err(FetchError::parse("agy usage output too large"));
    }
    // The answer is as old as the end of the run, not as its start: the
    // sliding reset time of an untouched bucket is measured against it.
    let answered_at = ctx
        .now
        .saturating_add(i64::try_from(out.elapsed.as_secs()).unwrap_or(0));
    let result = reading_from_usage_output(
        out.exit_code,
        &out.stdout_text(),
        &out.stderr_text(),
        answered_at,
    );
    match result {
        // The signed-out text was never observed. When a failed run says
        // nothing recognisable and the credential manager holds no agy
        // login either, "not signed in" is the best reading of it.
        Err(error) if error.class == FetchErrorClass::Unknown && !login_stored() => {
            Err(FetchError::sign_in(NOT_SIGNED_IN_DETAIL))
        }
        other => other,
    }
}

/// Unofficial collector: there is none worth building.
///
/// The candidates the probe looked at are the IDE's local language server
/// (only while the IDE runs, grey under the terms), agy's own log (no
/// quota numbers) and a direct call of the backend with agy's OAuth token
/// (explicitly forbidden by the vendor's FAQ). Use `source = "official"`.
pub fn unofficial(_account: &AccountConfig, _ctx: &Ctx) -> Result<Reading, FetchError> {
    Err(FetchError::unsupported(
        "no unofficial source for Antigravity; use source = official",
    ))
}

// ---------------------------------------------------------------------------
// output → reading

/// Exit code and output of `agy usage --json` → reading or classified
/// error. Pure. `now` is the time of the answer.
///
/// Errors are not JSON even in `--json` mode: stdout is empty and the
/// message is plain text on stderr, exit code 1. agy's text is used for
/// classification only and never ends up in the error detail.
pub fn reading_from_usage_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
    now: EpochSecs,
) -> Result<Reading, FetchError> {
    let failed = |text: &str| {
        let class = classify_failure(text);
        let detail = match (class, exit_code) {
            (FetchErrorClass::SignIn, _) => NOT_SIGNED_IN_DETAIL.to_string(),
            (FetchErrorClass::Unsupported, _) if no_quota_summary(text) => {
                NO_QUOTA_SUMMARY_DETAIL.to_string()
            }
            (_, Some(code)) => format!("agy usage failed (exit {code})"),
            (_, None) => "agy usage failed".to_string(),
        };
        FetchError::new(class, detail)
    };
    let combined = format!("{stdout}\n{stderr}");

    let Some(doc) = util::first_json(stdout).filter(Value::is_object) else {
        return Err(if exit_code == Some(0) {
            FetchError::parse("agy usage printed no JSON object")
        } else {
            failed(&combined)
        });
    };

    let from_data = doc
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .filter(|g| g.is_array())
        .cloned();
    // Fallback: the tab-separated text of `agy usage`, which the envelope
    // repeats in `response`.
    let groups = from_data.or_else(|| {
        doc.get("response")
            .and_then(Value::as_str)
            .map(groups_from_text)
            .filter(|g| g.as_array().is_some_and(|a| !a.is_empty()))
    });

    if let Some(status) = doc.get("status").and_then(Value::as_str) {
        if status != "SUCCESS" {
            let said: Vec<&str> = ["error", "message", "response"]
                .iter()
                .filter_map(|k| doc.get(*k).and_then(Value::as_str))
                .collect();
            return Err(if said.is_empty() {
                failed(&combined)
            } else {
                failed(&said.join("\n"))
            });
        }
    }
    let Some(groups) = groups else {
        return Err(if exit_code == Some(0) {
            FetchError::parse("agy usage answer has no quota groups")
        } else {
            failed(&combined)
        });
    };
    reading_from_groups(&groups, now)
}

/// `command.data.groups` → reading. Pure. `now` is the time of the answer.
///
/// - `used = 1 - remaining_fraction`; a disabled bucket and one that only
///   states a count (`remaining_amount`) have no usage number;
/// - the window length comes from `window`, then `id`, then `name`, never
///   from the position;
/// - a missing `reset_time` stays missing, and the placeholder of an
///   untouched bucket (`now + length`, moving with every call) is dropped:
///   the window is "not started", no reset time is invented;
/// - no bucket at all (a shared-pool plan) is `unsupported`.
pub fn reading_from_groups(groups: &Value, now: EpochSecs) -> Result<Reading, FetchError> {
    let mut reading = Reading::new(SourceKind::Official, METHOD_USAGE, now);
    for (index, group) in groups.as_array().into_iter().flatten().enumerate() {
        let buckets: Vec<&Value> = group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|b| b.is_object())
            .collect();
        if buckets.is_empty() {
            continue;
        }
        let name = text(group, "name");
        let scope = group_scope(name, &buckets, index);
        let shown = name.map(display_name).unwrap_or(scope.as_str());
        for bucket in buckets {
            reading
                .windows
                .push(bucket_window(bucket, shown, now).with_scope(scope.clone()));
        }
    }
    if reading.windows.is_empty() {
        return Err(FetchError::unsupported(NO_METERED_BUCKETS_DETAIL));
    }
    Ok(reading)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// A finite number given as a number or as a numeric string.
fn number(value: Option<&Value>) -> Option<f64> {
    let n = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn bucket_window(bucket: &Value, group: &str, now: EpochSecs) -> UsageWindow {
    let minutes = bucket_minutes(bucket);
    let disabled = bucket.get("disabled").and_then(Value::as_bool) == Some(true);
    let remaining = number(bucket.get("remaining_fraction")).filter(|_| !disabled);

    // The bucket's own name is "Weekly Limit Remaining": misleading next
    // to a used share, so it only labels a window of unknown length.
    let mut label = match minutes {
        Some(_) => format!("{group} {}", window_label(minutes)),
        None => match text(bucket, "name").or_else(|| text(bucket, "id")) {
            Some(own) => format!("{group} {own}"),
            None => format!("{group} {}", window_label(None)),
        },
    };
    if disabled {
        label.push_str(" (사용 안 함)");
    } else if remaining.is_none() {
        if let Some(count) = number(bucket.get("remaining_amount")) {
            label.push_str(&format!(" ({count}회 남음)"));
        }
    }

    let mut window = UsageWindow::new(label, minutes);
    if let Some(remaining) = remaining {
        window = window.with_remaining_fraction(remaining);
    }
    let reset_at = bucket
        .get("reset_time")
        .and_then(normalize::epoch_from_json);
    let reset_in = number(bucket.get("reset_in_seconds")).filter(|s| *s >= 0.0);
    window = match (reset_at, reset_in) {
        (Some(t), _) => window.with_resets_at(t),
        (None, Some(wait)) => window.with_resets_in(now, wait as i64),
        (None, None) => window,
    };
    window.without_sliding_reset(now)
}

/// The window length of a bucket, from `window`, then `id`, then `name`.
fn bucket_minutes(bucket: &Value) -> Option<u32> {
    ["window", "id", "name"]
        .iter()
        .find_map(|key| text(bucket, key).and_then(minutes_from_text))
}

/// A window length written as `"5h"`, `"weekly"`, `"gemini-5h"`,
/// `"Five Hour Limit Remaining"`, `"30 days"`, ... in minutes.
pub fn minutes_from_text(raw: &str) -> Option<u32> {
    let t = raw.to_ascii_lowercase();
    let bytes = t.as_bytes();

    // "<number><unit>": the number must not continue a word, the unit must
    // be a whole word.
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() || (i > 0 && bytes[i - 1].is_ascii_alphanumeric()) {
            i += 1;
            continue;
        }
        let digits_end = i + bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        let unit_start = digits_end
            + bytes[digits_end..]
                .iter()
                .take_while(|b| **b == b' ')
                .count();
        let unit_end = unit_start
            + bytes[unit_start..]
                .iter()
                .take_while(|b| b.is_ascii_alphabetic())
                .count();
        let factor = match &t[unit_start..unit_end] {
            "h" | "hr" | "hrs" | "hour" | "hours" => Some(60u64),
            "d" | "day" | "days" => Some(1_440),
            "w" | "wk" | "week" | "weeks" => Some(10_080),
            "m" | "min" | "mins" | "minute" | "minutes" => Some(1),
            _ => None,
        };
        if let (Some(factor), Ok(n)) = (factor, t[i..digits_end].parse::<u64>()) {
            return n
                .checked_mul(factor)
                .and_then(|m| u32::try_from(m).ok())
                .filter(|m| *m >= 1);
        }
        i = digits_end.max(i + 1);
    }

    let has = |needle: &str| t.contains(needle);
    if has("five hour") || has("five-hour") || has("fivehour") {
        Some(FIVE_HOURS_MIN)
    } else if has("week") {
        Some(WEEK_MIN)
    } else if has("month") {
        Some(MONTH_MIN)
    } else if has("daily")
        || t.split(|c: char| !c.is_ascii_alphabetic())
            .any(|w| w == "day")
    {
        Some(1_440)
    } else if has("hourly") {
        Some(60)
    } else {
        None
    }
}

/// `"Gemini Models"` → `"Gemini"`, `"Claude and GPT models"` →
/// `"Claude and GPT"`: the group as it is shown in a window label.
fn display_name(group: &str) -> &str {
    let trimmed = group.trim();
    let cut = trimmed.len().saturating_sub(" models".len());
    match trimmed.get(cut..) {
        Some(tail) if cut > 0 && tail.eq_ignore_ascii_case(" models") => trimmed[..cut].trim_end(),
        _ => trimmed,
    }
}

fn slug(raw: &str) -> String {
    if !burndeck_core::model::safe_metadata(raw) {
        return String::new();
    }
    let mut out = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= MAX_SCOPE_CHARS {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

/// The stable scope of a group. It is what the user writes in
/// `primary_scope`, so it must not depend on wording that may change:
///
/// 1. the bucket ids without their window part (`gemini-weekly` →
///    `gemini`, `3p-5h` → `3p`);
/// 2. else the family the group name points at;
/// 3. else the group name as a slug, else `group-<n>`.
fn group_scope(name: Option<&str>, buckets: &[&Value], index: usize) -> String {
    let from_id = buckets.iter().find_map(|bucket| {
        let id = text(bucket, "id")?;
        let (head, tail) = id.rsplit_once(['-', '_', ':', '.'])?;
        minutes_from_text(tail)?;
        Some(slug(head)).filter(|s| !s.is_empty())
    });
    if let Some(scope) = from_id {
        return scope;
    }
    if let Some(name) = name {
        let lower = name.to_ascii_lowercase();
        if lower.contains("gemini") {
            return "gemini".to_string();
        }
        if lower.contains("claude") || lower.contains("gpt") {
            return "3p".to_string();
        }
        let named = slug(name);
        if !named.is_empty() {
            return named;
        }
    }
    format!("group-{}", index + 1)
}

/// The tab-separated text of `agy usage` (`group`, `limit name`, `100%`,
/// `reset time`) as a groups array. The percentage is the share remaining.
fn groups_from_text(response: &str) -> Value {
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for line in response.lines() {
        let columns: Vec<&str> = line.split('\t').map(str::trim).collect();
        if columns.len() < 3 || columns[0].is_empty() {
            continue;
        }
        let mut bucket = json!({ "name": columns[1] });
        if let Some(percent) = columns[2]
            .strip_suffix('%')
            .and_then(|p| p.trim().parse::<f64>().ok())
        {
            bucket["remaining_fraction"] = json!(percent / 100.0);
        }
        if let Some(reset) = columns.get(3).filter(|r| !r.is_empty()) {
            bucket["reset_time"] = json!(reset);
        }
        match groups.iter_mut().find(|(name, _)| name == columns[0]) {
            Some((_, buckets)) => buckets.push(bucket),
            None => groups.push((columns[0].to_string(), vec![bucket])),
        }
    }
    Value::Array(
        groups
            .into_iter()
            .map(|(name, buckets)| json!({ "name": name, "buckets": buckets }))
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// failure text → class

/// Numbers that stand alone in a text (not part of a longer word or number).
fn standalone_numbers(text: &str) -> Vec<u32> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty() && word.len() <= 4)
        .filter_map(|word| word.parse::<u32>().ok())
        .collect()
}

/// Only match the complete diagnostic. Failures retrieving the summary
/// (e.g. a timeout) must keep their own classification.
fn no_quota_summary(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim().trim_end_matches('.');
        let message = match line.split_once(':') {
            Some((kind, body)) if kind.eq_ignore_ascii_case("error") => body.trim_start(),
            _ => line,
        };
        message.eq_ignore_ascii_case("no quota summary is available for this account")
    })
}

/// What a failed `agy usage` said → error class. Pure.
///
/// Observed: network failure (`dial tcp ...`) and no quota summary. Sign-in errors
/// are message templates found as static strings in the executable
/// (``not signed in; run `agy login` to sign in first``, `You are not
/// logged into Antigravity.`); the rest is the probe's list of guesses.
pub fn classify_failure(text: &str) -> FetchErrorClass {
    let t = text.to_lowercase().replace('\u{2019}', "'");
    let has = |needles: &[&str]| needles.iter().any(|n| t.contains(n));
    let codes = standalone_numbers(&t);
    let status = |wanted: u32| codes.contains(&wanted);

    if status(401)
        || has(&[
            "not logged in",
            "not signed in",
            "sign in to",
            "please sign in",
            "login required",
            "agy login",
            "unauthenticated",
        ])
    {
        return FetchErrorClass::SignIn;
    }
    if has(&[
        "invalid_grant",
        "token expired",
        "token has expired",
        "reauth",
        "authentication expired",
        "credentials expired",
        "credential expired",
        "credentials have expired",
        "credentials has expired",
        "credential has expired",
    ]) {
        return FetchErrorClass::Expired;
    }
    if status(429) || has(&["rate limit", "rate-limit", "ratelimit", "too many requests"]) {
        return FetchErrorClass::RateLimited;
    }
    if status(403)
        || no_quota_summary(text)
        || has(&[
            "gemini api key",
            "isn't available when",
            "unknown command",
            "unknown subcommand",
            "unknown flag",
            "flag provided but not defined",
            "not supported",
            "eligib",
            "permission_denied",
        ])
    {
        return FetchErrorClass::Unsupported;
    }
    if has(&[
        "no such host",
        "dial tcp",
        "connection refused",
        "connection reset",
        "i/o timeout",
        "deadline exceeded",
        "tls",
        "proxy",
        "network",
        "unavailable",
        "enotfound",
        "econn",
        "etimedout",
    ]) {
        return FetchErrorClass::Network;
    }
    FetchErrorClass::Unknown
}

#[cfg(test)]
mod tests;
