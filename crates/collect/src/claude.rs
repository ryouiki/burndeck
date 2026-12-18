//! Claude (claude.ai plan limits).
//!
//! Ported from the probes in `probes/claude-official/` and
//! `probes/claude-unofficial/` (see the `NOTES.md` files there for what was
//! observed and what is only documented).
//!
//! | path | how | `Reading::method` |
//! |---|---|---|
//! | official, default | the snapshot that [`statusline_capture`] writes from Claude Code's statusline stdin | `statusline` |
//! | official, `active_refresh = true` | `claude -p "/usage"`, the `usage_report` of the answer | `usage-cli` |
//! | unofficial 1 | `GET https://api.anthropic.com/api/oauth/usage` with the stored access token | `oauth-usage` |
//! | unofficial 2 | `cachedUsageUtilization` in the CLI's own state file `.claude.json` | `cli-cache` |
//!
//! Not a collector, but part of the official path: [`auth_status`]
//! (`claude auth status --json`) for "logged in?" and the plan label.
//!
//! What is verified: the statusline helper against the documented stdin
//! (never against a live session), `claude auth status --json`, the shape of
//! the CLI's cache block and the two HTTP 401 bodies. **Never observed**: a
//! `usage_report` of a logged-in account and an HTTP 200 of `oauth/usage`.
//! Both parsers accept the documented rows and the real cached shape and
//! fail soft.
//!
//! ## Accounts
//!
//! `AccountConfig::config_dir` is the account's `CLAUDE_CONFIG_DIR`. `None`
//! is the default account, and it is addressed by *not* setting the
//! variable: the CLI keeps another state file when the variable names the
//! default folder (`~/.claude.json` against `~/.claude/.claude.json`). A
//! `config_dir` that spells out the default folder is therefore taken at its
//! word, as a login made with the variable set.
//!
//! ## Files under burndeck's data directory
//!
//! | file | written by | content |
//! |---|---|---|
//! | `claude/<id>.json` | [`statusline_capture`] | the snapshot, a `Reading` |
//! | `claude/<id>.capture.json` | [`statusline_capture`] | per-session bookkeeping for the freshness rules (hashed session id, API time) |
//! | `claude/<id>.cli.json` | [`refresh_auth_status`], the official collector | last `auth status` (no identity), rate-limit back-off of `/usage` |

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use burndeck_core::config::{AccountConfig, DEFAULT_POLL_MINUTES, MAX_POLL_MINUTES};
use burndeck_core::fmt as ko;
use burndeck_core::model::{
    FetchError, FetchErrorClass, Provider, Reading, SourceKind, UsageWindow,
};
use burndeck_core::normalize::{self, FIVE_HOURS_MIN, MONTH_MIN, WEEK_MIN};
use burndeck_core::store::{self, StoreError};
use burndeck_core::time::{EpochSecs, DAY, HOUR, MINUTE};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::codex::window_label;
use crate::http::{self, HttpError};
use crate::proc::{self, Cmd};
use crate::util::{self, ReadError};
use crate::{exe, Ctx};

pub const METHOD_STATUSLINE: &str = "statusline";
pub const METHOD_USAGE_CLI: &str = "usage-cli";
pub const METHOD_OAUTH_USAGE: &str = "oauth-usage";
pub const METHOD_CLI_CACHE: &str = "cli-cache";

/// Detail of the `unknown` error the official collector returns while no
/// statusline snapshot exists (hook not installed, or no interactive
/// session since). Fixed, so that the UI can map it to its own wording.
pub const NO_SNAPSHOT_DETAIL: &str = "no statusline snapshot yet";

/// Detail of the `unsupported` error for a snapshot without any window: the
/// hook ran, but Claude Code handed over no `rate_limits` (no API response
/// yet in that session, or the login is not a Pro / Max / Ultra plan).
pub const NO_RATE_LIMITS_DETAIL: &str = "statusline ran without rate_limits";

/// Folder of the snapshots below burndeck's data directory.
pub const SNAPSHOT_SUBDIR: &str = "claude";

/// Scope of the gateway spend limit (`rate_limits.spend_limit`).
pub const SCOPE_SPEND: &str = "spend";
/// Scope of the pay-as-you-go budget (`extra_usage`).
pub const SCOPE_EXTRA_USAGE: &str = "extra_usage";

/// The only host the stored access token is ever sent to. Written here on
/// purpose: `ANTHROPIC_BASE_URL` (a local proxy inside some hosts) is never
/// honoured.
const OAUTH_HOST: &str = "api.anthropic.com";
const OAUTH_USAGE_PATH: &str = "/api/oauth/usage";
const OAUTH_BETA_HEADER: &str = "oauth-2025-04-20";
/// Without this scope (an inference-only `setup-token` login) the usage
/// endpoint is not callable.
const REQUIRED_SCOPE: &str = "user:profile";

/// `resets_at` within this many seconds is the same window.
const SAME_WINDOW_TOLERANCE_SECS: i64 = 90;
/// Per-session bookkeeping outlives the longest (7 day) window.
const SESSION_KEEP_SECS: i64 = 8 * DAY;
const MAX_SESSIONS: usize = 200;

/// Measured: 0.13 to 0.5 s.
const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(20);
/// Measured logged out: 0.7 to 1.7 s. Logged in it also asks the vendor.
const USAGE_CLI_TIMEOUT: Duration = Duration::from_secs(30);
/// After `/usage` reported a rate limit the CLI is not started again for
/// this long (`probes/claude-official/NOTES.md`, section 6).
const USAGE_CLI_BACKOFF_SECS: i64 = HOUR;

/// The CLI's state file holds session histories and can be large.
const MAX_STATE_FILE: u64 = 64 * 1024 * 1024;

/// `claude -p "/usage"` exactly as the probe ran it: the built-in command is
/// answered locally, nothing is persisted, no project files, plugins, MCP
/// servers or tools are loaded. The model only matters if the CLI ever stops
/// treating `/usage` as a local command.
const USAGE_CLI_ARGS: &[&str] = &[
    "-p",
    "/usage",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--safe-mode",
    "--strict-mcp-config",
    "--tools",
    "",
    "--model",
    "haiku",
];

// ---------------------------------------------------------------------------
// where things are

/// The account's `CLAUDE_CONFIG_DIR`. `None` for the default account, which
/// must be addressed without the variable.
pub fn config_dir(account: &AccountConfig, ctx: &Ctx) -> Option<PathBuf> {
    account
        .config_dir
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| ctx.expand_path(d))
}

/// The folder that holds the account's `.credentials.json` and
/// `settings.json`: its config dir, else `~/.claude`.
pub fn login_dir(account: &AccountConfig, ctx: &Ctx) -> PathBuf {
    config_dir(account, ctx).unwrap_or_else(|| ctx.home.join(".claude"))
}

/// The CLI's state file of the account: `<config dir>/.claude.json`, and
/// `~/.claude.json` (next to the folder, not in it) for the default account.
pub fn state_file(account: &AccountConfig, ctx: &Ctx) -> PathBuf {
    match config_dir(account, ctx) {
        Some(dir) => dir.join(".claude.json"),
        None => ctx.home.join(".claude.json"),
    }
}

/// The account's Claude Code settings file, where `statusLine` lives.
pub fn settings_path(account: &AccountConfig, ctx: &Ctx) -> PathBuf {
    login_dir(account, ctx).join("settings.json")
}

/// `<data_dir>/claude`.
pub fn snapshot_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(SNAPSHOT_SUBDIR)
}

/// File stem shared by an account's files. A valid config id passes
/// unchanged; anything else cannot leave the folder.
fn file_stem(account_id: &str) -> String {
    let name = store::state_file_name(account_id.trim());
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    if stem.is_empty() {
        "default".to_string()
    } else {
        stem.to_string()
    }
}

/// `<data_dir>/claude/<account-id>.json`: the statusline snapshot.
pub fn snapshot_path(data_dir: &Path, account_id: &str) -> PathBuf {
    snapshot_dir(data_dir).join(format!("{}.json", file_stem(account_id)))
}

/// `<data_dir>/claude/<account-id>.<tag>.json`. A config id holds no dot, so
/// a side file can never be taken for another account's snapshot.
fn side_path(data_dir: &Path, account_id: &str, tag: &str) -> PathBuf {
    snapshot_dir(data_dir).join(format!("{}.{tag}.json", file_stem(account_id)))
}

/// The nominal poll interval the collector can see: the account's own
/// `poll_minutes`, else the default. (`general.poll_minutes` of the config
/// is not visible from here.)
fn poll_secs(account: &AccountConfig) -> i64 {
    let minutes = account
        .poll_minutes
        .unwrap_or(DEFAULT_POLL_MINUTES)
        .clamp(1, MAX_POLL_MINUTES);
    i64::from(minutes) * MINUTE
}

// ---------------------------------------------------------------------------
// window names

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// What a window key says: `five_hour` → 300 minutes, `seven_day` → 10080,
/// `seven_day_opus` → 10080 with scope `opus`. `None` for a key that does
/// not name a duration.
fn slot_from_key(key: &str) -> Option<(u32, Option<String>)> {
    let key = key.trim().to_ascii_lowercase();
    let mut parts = key.splitn(3, '_');
    let count: u32 = match parts.next()? {
        "one" => 1,
        "five" => 5,
        "seven" => 7,
        "thirty" => 30,
        digits => digits.parse().ok().filter(|n| (1..=366).contains(n))?,
    };
    let unit: u32 = match parts.next()? {
        "hour" | "hours" => 60,
        "day" | "days" => 1440,
        _ => return None,
    };
    let scope = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((count * unit, scope))
}

/// How a scope taken from a key is shown.
fn scope_display(scope: &str) -> String {
    match scope {
        "opus" => "Opus".to_string(),
        "sonnet" => "Sonnet".to_string(),
        "haiku" => "Haiku".to_string(),
        "oauth_apps" => "OAuth 앱".to_string(),
        "cowork" => "Cowork".to_string(),
        other => other.replace('_', " "),
    }
}

/// A scope name as it is stored: trimmed, lowercase, no control characters,
/// bounded.
fn scope_key(name: &str) -> String {
    if !burndeck_core::model::safe_metadata(name) {
        return "other".into();
    }
    name.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect::<String>()
        .to_lowercase()
}

/// An empty window for a slot, labelled in Korean.
fn slot_window(minutes: Option<u32>, scope: Option<(&str, &str)>) -> UsageWindow {
    match scope {
        Some((key, shown)) => {
            UsageWindow::new(format!("{shown} {}", window_label(minutes)), minutes).with_scope(key)
        }
        None => UsageWindow::new(window_label(minutes), minutes),
    }
}

/// Two windows describe the same pool and period.
fn same_slot(a: &UsageWindow, b: &UsageWindow) -> bool {
    if a.scope != b.scope {
        return false;
    }
    // The spend limit is one pool whatever its period is.
    a.window_minutes == b.window_minutes || a.scope.as_deref() == Some(SCOPE_SPEND)
}

/// The first of `keys` that holds a number, in percent. A `<key>_precise`
/// sibling (seen in the CLI's cache: `percent: 1`, `percent_precise: 0.9`)
/// is preferred when it agrees with the rounded value. Strings and booleans
/// are never read as numbers.
fn percent_of(object: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    let number = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
    };
    keys.iter().find_map(|key| {
        let rounded = number(key)?;
        Some(match number(&format!("{key}_precise")) {
            Some(precise) if (precise - rounded).abs() <= 1.0 => precise,
            _ => rounded,
        })
    })
}

fn reset_of(object: &Map<String, Value>) -> Option<EpochSecs> {
    ["resets_at", "resetsAt", "reset_at"]
        .iter()
        .find_map(|key| object.get(*key).and_then(normalize::epoch_from_json))
}

// ---------------------------------------------------------------------------
// official a: statusline capture

/// What [`statusline_capture`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Capture {
    /// The line to print (never empty). When the user had a statusline
    /// command of their own, the app prints that command's output instead
    /// and uses this only as the fallback.
    pub text: String,
    /// The snapshot file was written by this call. `false` when nothing new
    /// arrived (the usual case: the statusline re-runs far more often than
    /// the numbers change) or when the write failed.
    pub written: bool,
    /// The snapshot as it stands after this call.
    pub snapshot: Option<Reading>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CaptureState {
    #[serde(default)]
    fingerprint: Option<u64>,
    #[serde(default)]
    sessions: BTreeMap<String, SessionMark>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct SessionMark {
    /// `cost.total_api_duration_ms` of that session when it last brought
    /// something new.
    #[serde(default)]
    api_ms: Option<f64>,
    #[serde(default)]
    seen_at: EpochSecs,
}

/// The statusline helper: turn the JSON document Claude Code pipes to a
/// statusline command into the account's snapshot, and say what to print.
///
/// `stdin` is that document as text, `account_id` the id of the account
/// whose config folder the command is registered in, `ctx.now` the capture
/// time and `ctx.data_dir` burndeck's data directory. Nothing else of the
/// context is used; no credential is read and nothing leaves the machine.
///
/// It never fails: garbage or empty input, an unreadable or unwritable
/// snapshot all still give a text to print. Stored: usage percentages,
/// reset times, a hash of the session id. Not stored: paths, the session id
/// itself, the model, anything about the account.
///
/// Freshness rules (several sessions of one account call this, and an idle
/// one re-renders with numbers that may be hours old):
///
/// 1. nothing stored for a window, or the stored one is past its reset: take;
/// 2. the incoming reset time is more than 90 s later: a new window, take;
///    more than 90 s earlier: an old window, ignore;
/// 3. same window: take when this call follows a new API response of its
///    session (first sight of the session, or its
///    `cost.total_api_duration_ms` grew), otherwise only when usage went up.
///
/// The file is rewritten only when something was taken, and then dated
/// `ctx.now`. A window that is past its reset is not written again:
/// Claude Code itself stops reporting it.
pub fn statusline_capture(account_id: &str, stdin: &str, ctx: &Ctx) -> Capture {
    let account = AccountConfig::new(account_id, Provider::Claude, "", "A");
    capture_for(&account, stdin, ctx)
}

/// Capture for a specific configured profile.
pub fn capture_for(account: &AccountConfig, stdin: &str, ctx: &Ctx) -> Capture {
    capture_bound(&account.id, ctx.fingerprint(account), stdin, ctx)
}

/// A generated hook retains the profile it was installed for even if
/// config.toml is later edited or an alias is reassigned.
pub fn capture_bound(account_id: &str, fingerprint: u64, stdin: &str, ctx: &Ctx) -> Capture {
    let input: Option<Value> = serde_json::from_str(stdin.trim_start_matches('\u{feff}').trim())
        .ok()
        .filter(Value::is_object);
    let (snapshot, written) = match &input {
        Some(input) => merge_into_snapshot(account_id, fingerprint, input, ctx),
        None => (None, false),
    };
    let model = input
        .as_ref()
        .and_then(|i| i.pointer("/model/display_name"))
        .and_then(Value::as_str);
    Capture {
        text: statusline_text(model, snapshot.as_ref(), ctx.now),
        written,
        snapshot,
    }
}

/// The windows in a statusline stdin document, shortest first. Malformed
/// entries are dropped. Documented: `rate_limits.five_hour` and
/// `.seven_day` with `used_percentage` (0 to 100) and `resets_at` (epoch
/// seconds), each optional; behind a gateway `.spend_limit` with a `period`.
pub fn statusline_windows(input: &Value) -> Vec<UsageWindow> {
    let Some(limits) = input.get("rate_limits").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for (name, entry) in limits {
        if !burndeck_core::model::safe_metadata(name) {
            continue;
        }
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let used = percent_of(entry, &["used_percentage"]);
        let resets_at = entry
            .get("resets_at")
            .filter(|v| v.is_number())
            .and_then(normalize::epoch_from_json);
        if used.is_none() && resets_at.is_none() {
            continue;
        }
        let mut window = if name == "spend_limit" {
            let minutes = match text(entry, "period") {
                Some("daily") => Some(1440),
                Some("weekly") => Some(WEEK_MIN),
                Some("monthly") => Some(MONTH_MIN),
                _ => None,
            };
            UsageWindow::new("지출 한도", minutes).with_scope(SCOPE_SPEND)
        } else {
            match slot_from_key(name) {
                Some((minutes, Some(scope))) => {
                    slot_window(Some(minutes), Some((&scope, &scope_display(&scope))))
                }
                Some((minutes, None)) => slot_window(Some(minutes), None),
                // A name this build does not know: kept as its own pool so
                // that it cannot be taken for the plan's main window.
                None => {
                    let scope = scope_key(name);
                    slot_window(None, Some((&scope, &scope)))
                }
            }
        };
        if let Some(percent) = used {
            window = window.with_used_percent(percent);
        }
        windows.push(window.with_resets_at_opt(resets_at));
    }
    windows.sort_by_key(|w| w.window_minutes.unwrap_or(u32::MAX));
    windows
}

/// The merge rule for one window (see [`statusline_capture`]).
fn should_take(
    old: Option<&UsageWindow>,
    incoming: &UsageWindow,
    fresh: bool,
    now: EpochSecs,
) -> bool {
    let Some(old) = old else {
        return true;
    };
    if old.resets_at.is_some_and(|reset| reset <= now) {
        return true;
    }
    if let (Some(new_reset), Some(old_reset)) = (incoming.resets_at, old.resets_at) {
        if new_reset > old_reset.saturating_add(SAME_WINDOW_TOLERANCE_SECS) {
            return true;
        }
        if new_reset < old_reset.saturating_sub(SAME_WINDOW_TOLERANCE_SECS) {
            return false;
        }
    }
    if fresh {
        return true;
    }
    // Usage inside one window only grows, so a lower value that does not
    // follow a new API response is an old reading.
    incoming.used.unwrap_or(-1.0) > old.used.unwrap_or(-1.0) + USED_EPSILON
}

/// Usage fractions closer than this are the same number: a value read back
/// from the snapshot file may differ from the one written in its last bit.
const USED_EPSILON: f64 = 1e-9;

fn same_used(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= USED_EPSILON,
        (None, None) => true,
        _ => false,
    }
}

/// A stable stand-in for a session id (FNV-1a, 64 bit), so that the id
/// itself is never written to disk.
fn session_key(session_id: Option<&str>) -> String {
    let Some(id) = session_id.filter(|s| !s.is_empty()) else {
        return "unknown".to_string();
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Apply one stdin document to the stored snapshot. Returns the snapshot
/// as it stands afterwards and whether the file was written.
fn merge_into_snapshot(
    account_id: &str,
    fingerprint: u64,
    input: &Value,
    ctx: &Ctx,
) -> (Option<Reading>, bool) {
    let now = ctx.now;
    let path = snapshot_path(&ctx.data_dir, account_id);
    let Ok(_guard) = util::file_lock(&path.with_extension("lock"), Duration::from_millis(1200))
    else {
        let mut r = Reading::new(SourceKind::Official, METHOD_STATUSLINE, now);
        r.windows = statusline_windows(input);
        return (Some(r), false);
    };
    let state_path = side_path(&ctx.data_dir, account_id, "capture");
    // A missing, torn or foreign file is "no snapshot yet".
    let previous = load_snapshot(&path, fingerprint).ok().flatten();
    let mut state: CaptureState = store::read_json(&state_path)
        .ok()
        .flatten()
        .unwrap_or_default();

    if state.fingerprint != Some(fingerprint) || previous.is_none() {
        state = CaptureState {
            fingerprint: Some(fingerprint),
            ..Default::default()
        };
    }
    let session = session_key(input.get("session_id").and_then(Value::as_str));
    let api_ms = input
        .pointer("/cost/total_api_duration_ms")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite());
    // "Fresh" = this call follows a new API response of this session. The
    // numbers only change with API responses, while the statusline also
    // re-runs for mode toggles and timers of a session that has been idle
    // for hours.
    let fresh = match state.sessions.get(&session) {
        None => true,
        Some(mark) => match (api_ms, mark.api_ms) {
            (Some(new), Some(old)) => new > old,
            (Some(_), None) => true,
            (None, _) => false,
        },
    };

    let mut windows: Vec<UsageWindow> = previous
        .as_ref()
        .map(|r| r.windows.clone())
        .unwrap_or_default();
    let mut changed = false;
    for incoming in statusline_windows(input) {
        // Claude Code drops a window once its reset has passed; one that
        // still arrives is a leftover of an idle session.
        if incoming.resets_at.is_some_and(|reset| reset <= now) {
            continue;
        }
        let position = windows.iter().position(|w| same_slot(w, &incoming));
        let old = position.and_then(|i| windows.get(i));
        if !should_take(old, &incoming, fresh, now) {
            continue;
        }
        let same = old
            .is_some_and(|o| same_used(o.used, incoming.used) && o.resets_at == incoming.resets_at);
        if !same || fresh {
            changed = true;
        }
        match position.and_then(|i| windows.get_mut(i)) {
            Some(slot) => *slot = incoming,
            None => windows.push(incoming),
        }
    }

    // Nothing new and a snapshot exists: leave the disk alone. The
    // statusline runs often and the app watches this file.
    if previous.is_some() && !changed {
        return (previous, false);
    }

    // The snapshot is about to be dated `now`: a kept window whose reset
    // has passed would then read as "used after its own reset".
    windows.retain(|w| w.resets_at.is_none_or(|reset| reset > now));
    windows.sort_by_key(|w| w.window_minutes.unwrap_or(u32::MAX));
    let mut reading = Reading::new(SourceKind::Official, METHOD_STATUSLINE, now);
    reading.windows = windows;

    if store::write_json_atomic(
        &path,
        &Snapshot {
            fingerprint: Some(fingerprint),
            reading: reading.clone(),
        },
    )
    .is_err()
    {
        // Still worth showing; the next call tries again.
        return (Some(reading), false);
    }

    state.sessions.insert(
        session,
        SessionMark {
            api_ms,
            seen_at: now,
        },
    );
    state
        .sessions
        .retain(|_, mark| now.saturating_sub(mark.seen_at) < SESSION_KEEP_SECS);
    if state.sessions.len() > MAX_SESSIONS {
        let mut seen: Vec<EpochSecs> = state.sessions.values().map(|m| m.seen_at).collect();
        seen.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(&cutoff) = seen.get(MAX_SESSIONS - 1) {
            state.sessions.retain(|_, mark| mark.seen_at >= cutoff);
        }
    }
    // Losing this file only makes the next call of each session count as
    // fresh once.
    let _ = store::write_json_atomic(&state_path, &state);
    (Some(reading), true)
}

/// burndeck's own statusline text: `[Opus] 5시간 24% (3시간 2분) | 주간 41% (4일)`.
/// `model` is `model.display_name` of the stdin document. A window without
/// a number or past its reset is left out; with nothing to show the text
/// is the model name alone.
pub fn statusline_text(model: Option<&str>, snapshot: Option<&Reading>, now: EpochSecs) -> String {
    let model: String = model
        .filter(|s| burndeck_core::model::safe_metadata(s))
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    let model = match model.trim() {
        "" => "Claude",
        name => name,
    };
    let mut parts: Vec<String> = Vec::new();
    for window in snapshot.map(|r| r.windows.as_slice()).unwrap_or_default() {
        let Some(used) = window.used else {
            continue;
        };
        if window.resets_at.is_some_and(|reset| reset <= now) {
            continue;
        }
        // The epsilon keeps 23.5 % (stored as a fraction) rounding up.
        let percent = (used * 100.0 + 1e-6).round();
        parts.push(match window.resets_at {
            Some(reset) => format!(
                "{} {percent}% ({})",
                window.label,
                ko::duration(reset.saturating_sub(now))
            ),
            None => format!("{} {percent}%", window.label),
        });
    }
    if parts.is_empty() {
        format!("[{model}]")
    } else {
        format!("[{model}] {}", parts.join(" | "))
    }
}

/// The `statusLine.command` text that makes Claude Code call
/// `<exe> statusline --account <id>`.
///
/// Leave a drive or home prefix in command position. A wholly quoted
/// executable is a string expression in PowerShell. Both shells concatenate
/// the literal tail, including spaces, dollars and parentheses.
pub fn statusline_command(exe: &Path, account_id: &str) -> String {
    let path = exe.to_string_lossy().replace('\\', "/");
    let split = if path.as_bytes().get(1) == Some(&b':') && path.as_bytes().get(2) == Some(&b'/') {
        3
    } else if path.starts_with("~/") || path.starts_with("//") || path.starts_with("./") {
        2
    } else if path.starts_with('/') {
        1
    } else {
        0
    };
    let (prefix, tail) = path.split_at(split);
    let prefix = if prefix.is_empty() { "./" } else { prefix };
    let escaped = tail.replace('\'', r#"'"'"'"#);
    format!(
        "{prefix}'{escaped}' statusline --account {}",
        file_stem(account_id)
    )
}

/// The statusline command currently registered in the account's
/// `settings.json` (`statusLine.command`), if any. Read-only: this is what
/// the app needs to know to keep an existing status line alive behind its
/// own helper. Nothing in that file is ever changed from here.
pub fn configured_statusline_command(account: &AccountConfig, ctx: &Ctx) -> Option<String> {
    #[derive(Deserialize)]
    struct Settings {
        #[serde(default, rename = "statusLine")]
        status_line: Option<Value>,
    }
    let settings: Settings =
        util::read_json_capped(&settings_path(account, ctx), util::MAX_SMALL_FILE).ok()?;
    let command = settings.status_line?.get("command")?.as_str()?.to_string();
    (!command.is_empty()).then_some(command)
}

// ---------------------------------------------------------------------------
// official b: the snapshot reader

#[derive(Serialize, Deserialize)]
struct Snapshot {
    #[serde(default)]
    fingerprint: Option<u64>,
    #[serde(flatten)]
    reading: Reading,
}

/// Only a snapshot captured for this profile may supply usage or freshness.
pub fn bound_snapshot(account: &AccountConfig, ctx: &Ctx) -> Result<Option<Reading>, StoreError> {
    let path = snapshot_path(&ctx.data_dir, &account.id);
    load_snapshot(&path, ctx.fingerprint(account))
}

fn load_snapshot(path: &Path, fingerprint: u64) -> Result<Option<Reading>, StoreError> {
    Ok(store::read_json::<Snapshot>(path)?
        .filter(|s| s.fingerprint == Some(fingerprint))
        .map(|s| s.reading))
}

/// Read an account's statusline snapshot as it was captured: `as_of` is the
/// capture time and the windows are passed on as stored (core decides what
/// a window whose reset has passed since then shows).
///
/// - no file: `unknown`, detail [`NO_SNAPSHOT_DETAIL`];
/// - a file without windows: `unsupported`, detail [`NO_RATE_LIMITS_DETAIL`];
/// - a damaged file: `parse`.
pub fn read_snapshot(account_id: &str, data_dir: &Path) -> Result<Reading, FetchError> {
    let path = snapshot_path(data_dir, account_id);
    snapshot_result(store::load_reading(&path))
}

fn snapshot_result(result: Result<Option<Reading>, StoreError>) -> Result<Reading, FetchError> {
    let mut reading = match result {
        Ok(Some(reading)) => reading,
        Ok(None) => return Err(FetchError::unknown(NO_SNAPSHOT_DETAIL)),
        Err(StoreError::Format(_)) => {
            return Err(FetchError::parse("statusline snapshot is damaged"))
        }
        Err(StoreError::Io(_)) => {
            return Err(FetchError::unknown("statusline snapshot not readable"))
        }
    };
    if reading.windows.is_empty() {
        return Err(FetchError::unsupported(NO_RATE_LIMITS_DETAIL));
    }
    reading.source = SourceKind::Official;
    reading.method = METHOD_STATUSLINE.to_string();
    Ok(reading)
}

// ---------------------------------------------------------------------------
// stored login (.credentials.json), read-only

/// Only the fields that are needed; the refresh token and the account ids
/// in the file are skipped by the parser and never held.
#[derive(Deserialize)]
struct CredentialsFile {
    #[serde(default, rename = "claudeAiOauth")]
    oauth: Option<OauthBlock>,
}

#[derive(Deserialize)]
struct OauthBlock {
    #[serde(default, rename = "accessToken")]
    access_token: Option<Value>,
    #[serde(default, rename = "expiresAt")]
    expires_at: Option<Value>,
    #[serde(default)]
    scopes: Option<Value>,
    #[serde(default, rename = "subscriptionType")]
    subscription_type: Option<Value>,
    #[serde(default, rename = "rateLimitTier")]
    rate_limit_tier: Option<Value>,
}

impl OauthBlock {
    fn token(&self) -> Option<&str> {
        self.access_token
            .as_ref()
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    }

    fn expires_at(&self) -> Option<EpochSecs> {
        self.expires_at
            .as_ref()
            .and_then(normalize::epoch_from_json)
    }

    fn has_scope(&self, wanted: &str) -> bool {
        self.scopes
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|scopes| scopes.iter().any(|s| s.as_str() == Some(wanted)))
    }

    fn plan(&self) -> Option<String> {
        plan_label(
            self.subscription_type.as_ref().and_then(Value::as_str),
            self.rate_limit_tier.as_ref().and_then(Value::as_str),
        )
    }
}

/// `max` + `default_claude_max_5x` → `max 5x` (the wording `detect` uses).
pub(crate) fn plan_label(subscription: Option<&str>, tier: Option<&str>) -> Option<String> {
    let plan = subscription?.trim().to_ascii_lowercase();
    if !matches!(
        plan.as_str(),
        "free" | "pro" | "max" | "team" | "enterprise" | "business" | "premium"
    ) {
        return None;
    }
    let multiplier = tier.and_then(|t| t.split('_').find(|p| matches!(*p, "5x" | "20x")));
    Some(match multiplier {
        Some(m) => format!("{plan} {m}"),
        None => plan,
    })
}

fn read_credentials(dir: &Path) -> Result<Option<OauthBlock>, ReadError> {
    util::read_json_capped::<CredentialsFile>(&dir.join(".credentials.json"), util::MAX_SMALL_FILE)
        .map(|file| file.oauth)
}

/// Non-secret facts about the login stored in a Claude config folder.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredLogin {
    /// `.credentials.json` exists and was readable.
    pub file_found: bool,
    /// It holds a claude.ai access token.
    pub has_token: bool,
    /// Expiry of the access token (lifetime seen: 8 hours).
    pub expires_at: Option<EpochSecs>,
    /// The token carries `user:profile`, which the usage endpoint needs.
    pub has_profile_scope: bool,
    /// `max 5x`, `pro`, ...
    pub plan: Option<String>,
}

impl StoredLogin {
    /// True when the access token must not be sent any more. A login
    /// without a readable expiry counts as expired: it cannot be shown to
    /// be valid.
    pub fn expired(&self, now: EpochSecs) -> bool {
        self.expires_at
            .is_none_or(|expires| util::is_expired(expires, now))
    }
}

/// Read the non-secret facts of `<dir>/.credentials.json`. The token is
/// looked at for its presence only and dropped before this returns.
pub fn stored_login(dir: &Path) -> StoredLogin {
    let Ok(oauth) = read_credentials(dir) else {
        return StoredLogin::default();
    };
    let Some(oauth) = oauth else {
        return StoredLogin {
            file_found: true,
            ..StoredLogin::default()
        };
    };
    StoredLogin {
        file_found: true,
        has_token: oauth.token().is_some(),
        expires_at: oauth.expires_at(),
        has_profile_scope: oauth.has_scope(REQUIRED_SCOPE),
        plan: oauth.plan(),
    }
}

// ---------------------------------------------------------------------------
// the CLI

/// A `claude` command line for one account.
///
/// When burndeck is started from inside another Claude session the parent
/// exports dozens of `CLAUDE*` / `ANTHROPIC_*` variables (entry point, host
/// auth, base URL); inheriting them makes the child a nested SDK session
/// instead of "the user's CLI", so all of them are dropped. The account's
/// config folder is then set explicitly, and only when it has one.
fn claude_cmd(exe: PathBuf, account: &AccountConfig, ctx: &Ctx) -> Cmd {
    let mut cmd = Cmd::new(exe)
        .in_group(&ctx.children)
        .cwd(ctx.neutral_cwd())
        .env_remove_prefix("CLAUDE")
        .env_remove_prefix("ANTHROPIC_");
    // Where the user told the CLI to find Git Bash is not session state.
    if let Some(bash) = ctx.env("CLAUDE_CODE_GIT_BASH_PATH") {
        cmd = cmd.env("CLAUDE_CODE_GIT_BASH_PATH", bash);
    }
    if let Some(dir) = config_dir(account, ctx) {
        cmd = cmd.env("CLAUDE_CONFIG_DIR", dir.to_string_lossy());
    }
    cmd
}

fn find_claude(account: &AccountConfig, ctx: &Ctx) -> Result<PathBuf, FetchError> {
    exe::find(Provider::Claude, account.exe.as_deref(), ctx)
        .map(|found| found.path)
        .ok_or_else(|| FetchError::unsupported("claude executable not found"))
}

// ---------------------------------------------------------------------------
// official c: claude auth status --json

/// What `claude auth status --json` says about a config folder, without
/// any identity: the e-mail, organisation and folder paths of the output
/// are never read into this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthStatus {
    /// A login is stored. Note: `true` even when its access token has
    /// expired; the CLI renews that itself when it is next used.
    pub logged_in: bool,
    /// The login is a claude.ai subscription, the only kind with plan
    /// limits (an API key or a cloud provider login has none).
    #[serde(default)]
    pub subscription: bool,
    /// Plan tier, `max 5x` / `pro`; the same wording as `detect`.
    #[serde(default, deserialize_with = "burndeck_core::model::de_plan")]
    pub plan: Option<String>,
    /// When the stored login itself runs out, if the CLI says so (`null` on
    /// the probed account).
    #[serde(default)]
    pub login_expires_at: Option<EpochSecs>,
    /// When this was asked.
    #[serde(default)]
    pub checked_at: EpochSecs,
}

/// Ask the CLI whether the account's config folder holds a login and which
/// plan it is on. Cheap (about 0.3 s), carries no quota numbers, and does
/// not renew the login: the credentials file was unchanged around the call
/// when probed. Meant to be called rarely (start-up, then every 30 to 60
/// minutes); use [`refresh_auth_status`] to also keep the answer for the
/// official collector.
///
/// A logged-out folder is an `Ok` answer with `logged_in = false`. Side
/// effect of the CLI itself: in a folder it has never used it creates its
/// state file.
pub fn auth_status(account: &AccountConfig, ctx: &Ctx) -> Result<AuthStatus, FetchError> {
    let exe = find_claude(account, ctx)?;
    let cmd = claude_cmd(exe, account, ctx)
        .args(["auth", "status", "--json"])
        .timeout(AUTH_STATUS_TIMEOUT);
    let output = proc::run(&cmd).map_err(proc::ProcError::to_fetch_error)?;
    if output.timed_out {
        return Err(FetchError::network("claude auth status timed out"));
    }
    // Exit code 1 is "not logged in" and still comes with the document.
    parse_auth_status(&output.stdout_text(), ctx.now)
}

/// stdout of `claude auth status --json` → [`AuthStatus`]. Pure.
pub fn parse_auth_status(stdout: &str, checked_at: EpochSecs) -> Result<AuthStatus, FetchError> {
    /// Names only what is needed, so that the identity fields of the
    /// document are skipped by the parser.
    #[derive(Deserialize)]
    struct Doc {
        #[serde(default, rename = "loggedIn")]
        logged_in: Option<Value>,
        #[serde(default, rename = "authMethod")]
        auth_method: Option<Value>,
        #[serde(default, rename = "subscriptionType")]
        subscription_type: Option<Value>,
        #[serde(default, rename = "planTier")]
        plan_tier: Option<Value>,
        #[serde(default, rename = "loginExpiresAt")]
        login_expires_at: Option<Value>,
    }
    let body = stdout.trim_start_matches('\u{feff}').trim();
    // Banner lines before the document are skipped.
    let start = body.find('{').unwrap_or(body.len());
    let mut documents = serde_json::Deserializer::from_str(&body[start..]).into_iter::<Doc>();
    let Some(Ok(doc)) = documents.next() else {
        return Err(FetchError::parse("claude auth status did not print JSON"));
    };
    let Some(logged_in) = doc.logged_in.as_ref().and_then(Value::as_bool) else {
        return Err(FetchError::parse("claude auth status has no loggedIn"));
    };
    let word = |value: &Option<Value>| {
        value
            .as_ref()
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .map(str::to_string)
    };
    let plan = word(&doc.plan_tier)
        .map(|tier| tier.replace('_', " "))
        .or_else(|| word(&doc.subscription_type));
    Ok(AuthStatus {
        logged_in,
        subscription: logged_in && word(&doc.auth_method).as_deref() == Some("claude.ai"),
        plan: plan.filter(|p| logged_in && burndeck_core::model::safe_metadata(p)),
        login_expires_at: doc
            .login_expires_at
            .as_ref()
            .and_then(normalize::epoch_from_json),
        checked_at,
    })
}

/// What the app process keeps about an account's CLI between fetches.
#[derive(Debug, Default, Serialize, Deserialize)]
struct CliState {
    #[serde(default)]
    fingerprint: Option<u64>,
    #[serde(default)]
    auth: Option<AuthStatus>,
    /// When `claude -p "/usage"` last reported a rate limit.
    #[serde(default)]
    usage_rate_limited_at: Option<EpochSecs>,
}

fn load_cli_state(account_id: &str, data_dir: &Path) -> CliState {
    store::read_json(&side_path(data_dir, account_id, "cli"))
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn profile_cli_state(account: &AccountConfig, ctx: &Ctx) -> CliState {
    let fingerprint = Some(ctx.fingerprint(account));
    let state = load_cli_state(&account.id, &ctx.data_dir);
    if state.fingerprint == fingerprint {
        state
    } else {
        CliState {
            fingerprint,
            ..Default::default()
        }
    }
}

fn save_cli_state(account_id: &str, data_dir: &Path, state: &CliState) {
    // Best effort: everything in it can be asked again.
    let _ = store::write_json_atomic(&side_path(data_dir, account_id, "cli"), state);
}

/// [`auth_status`], and keep the answer under burndeck's data directory.
/// The official collector then
///
/// - puts the plan on its readings (the statusline document has none), and
/// - answers `signin` for an account that was logged out at the last check,
///   unless a snapshot was captured after it.
pub fn refresh_auth_status(account: &AccountConfig, ctx: &Ctx) -> Result<AuthStatus, FetchError> {
    let status = auth_status(account, ctx)?;
    let mut state = profile_cli_state(account, ctx);
    state.auth = Some(status.clone());
    save_cli_state(&account.id, &ctx.data_dir, &state);
    Ok(status)
}

/// The answer [`refresh_auth_status`] last kept for an account.
pub fn stored_auth_status(account_id: &str, data_dir: &Path) -> Option<AuthStatus> {
    load_cli_state(account_id, data_dir).auth
}

// ---------------------------------------------------------------------------
// plan-usage documents: one mapper for usage_report, oauth/usage and the cache

/// Length in minutes that a `limits[]` row's `kind` / `group` names. The
/// documentation says to classify a row on its kind, never on a label or
/// its position.
fn row_minutes(kind: &str, group: &str) -> Option<u32> {
    let is = |word: &str| kind == word || group == word;
    let has = |word: &str| kind.contains(word) || group.contains(word);
    if is("session") || has("five_hour") {
        Some(FIVE_HOURS_MIN)
    } else if kind.starts_with("weekly") || group == "weekly" || has("seven_day") {
        Some(WEEK_MIN)
    } else if kind.starts_with("monthly") || group == "monthly" {
        Some(MONTH_MIN)
    } else if kind.starts_with("daily") || group == "daily" {
        Some(1440)
    } else {
        None
    }
}

/// The name of the pool a row is limited to: `scope.model` or
/// `scope.surface`, by display name, else by id. The CLI's cache shows
/// `scope.model = { id: null, display_name: "..." }`.
fn row_scope_name(scope: Option<&Value>) -> Option<String> {
    let scope = scope?.as_object()?;
    ["model", "surface"].iter().find_map(|part| {
        let value = scope.get(*part)?;
        let name = match value {
            Value::String(name) => Some(name.as_str()),
            Value::Object(object) => text(object, "display_name").or_else(|| text(object, "id")),
            _ => None,
        }?;
        if !burndeck_core::model::safe_metadata(name) {
            return Some("other".into());
        }
        let name = name.trim().to_string();
        (!name.is_empty()).then_some(name)
    })
}

/// One `limits[]` row → window. `None` for anything that is not a row or
/// carries neither a number nor a reset time.
fn window_from_row(row: &Value) -> Option<UsageWindow> {
    let row = row.as_object()?;
    let used = percent_of(row, &["percent", "utilization", "used_percentage"]);
    let resets_at = reset_of(row);
    if used.is_none() && resets_at.is_none() {
        return None;
    }
    let kind = text(row, "kind").unwrap_or("").to_ascii_lowercase();
    let group = text(row, "group").unwrap_or("").to_ascii_lowercase();
    let minutes = row_minutes(&kind, &group);
    let scoped = row.get("scope").is_some_and(|s| !s.is_null()) || kind.ends_with("_scoped");
    let mut window = match row_scope_name(row.get("scope")) {
        Some(name) => slot_window(minutes, Some((&scope_key(&name), &name))),
        None if scoped => slot_window(minutes, Some(("scoped", "모델별"))),
        // A kind this build does not know stays apart from the main pool.
        None if minutes.is_none() && !kind.is_empty() => {
            slot_window(None, Some((&scope_key(&kind), &scope_key(&kind))))
        }
        None => slot_window(minutes, None),
    };
    if let Some(percent) = used {
        window = window.with_used_percent(percent);
    }
    Some(window.with_resets_at_opt(resets_at))
}

/// Add a window unless its slot is already there; a window with a number
/// replaces one without.
fn merge_window(windows: &mut Vec<UsageWindow>, window: UsageWindow) {
    match windows.iter_mut().find(|w| same_slot(w, &window)) {
        Some(existing) => {
            if existing.used.is_none() && window.used.is_some() {
                *existing = window;
            }
        }
        None => windows.push(window),
    }
}

/// The windows of a plan-usage document. `None` when the document has none
/// of the known fields (its shape changed); an empty list when it is
/// recognised but reports nothing.
///
/// One mapper for three sources that share the shape:
///
/// - `usage_report.rate_limits` of `claude -p "/usage"` (documented:
///   `limits[]` rows with `kind`, `percent`, ISO `resets_at`, `scope`);
/// - the body of `GET /api/oauth/usage` (never observed);
/// - `cachedUsageUtilization.utilization` in the CLI's state file (real:
///   the rows above plus named windows `five_hour`, `seven_day`,
///   `seven_day_<model>` with `utilization` in percent).
///
/// Rows come first; a named window is added only when no row describes the
/// same pool and period. `extra_usage` (the pay-as-you-go budget) becomes a
/// scoped window without a length when it is enabled; `spend` is not
/// mapped (its enabled shape has not been seen).
pub fn windows_from_usage(body: &Value) -> Option<Vec<UsageWindow>> {
    let body = body.as_object()?;
    // The cache block wraps the document: { fetchedAtMs, utilization }.
    let body = match body.get("utilization").and_then(Value::as_object) {
        Some(inner) if !body.contains_key("limits") => inner,
        _ => body,
    };
    let mut recognised = false;
    let mut windows: Vec<UsageWindow> = Vec::new();

    if let Some(rows) = body.get("limits").and_then(Value::as_array) {
        recognised = true;
        for window in rows.iter().filter_map(window_from_row) {
            merge_window(&mut windows, window);
        }
    }

    for (key, value) in body {
        let Some((minutes, scope)) = slot_from_key(key) else {
            continue;
        };
        // A known window that is `null` still shows the shape is the
        // expected one.
        recognised = true;
        let Some(entry) = value.as_object() else {
            continue;
        };
        let is_window = ["utilization", "resets_at", "percent", "used_percentage"]
            .iter()
            .any(|field| entry.contains_key(*field));
        if !is_window {
            continue;
        }
        let mut window = match &scope {
            Some(scope) => slot_window(Some(minutes), Some((scope, &scope_display(scope)))),
            None => slot_window(Some(minutes), None),
        };
        // `utilization: null` = the window has not started: no number.
        if let Some(percent) = percent_of(
            entry,
            &["utilization", "percent", "used_percent", "used_percentage"],
        ) {
            window = window.with_used_percent(percent);
        }
        merge_window(&mut windows, window.with_resets_at_opt(reset_of(entry)));
    }

    if let Some(extra) = body.get("extra_usage").and_then(Value::as_object) {
        recognised = true;
        if extra.get("is_enabled").and_then(Value::as_bool) == Some(true) {
            let number = |key: &str| extra.get(key).and_then(Value::as_f64);
            let percent = percent_of(extra, &["utilization"]).or_else(|| {
                match (number("used_credits"), number("monthly_limit")) {
                    (Some(used), Some(limit)) if limit > 0.0 => Some(used / limit * 100.0),
                    _ => None,
                }
            });
            // A calendar-month budget, not a fixed number of minutes, and
            // not the plan's own limit: scoped and without a length, so
            // that it is only ever listed as an extra.
            let mut window = UsageWindow::new("추가 사용", None).with_scope(SCOPE_EXTRA_USAGE);
            if let Some(percent) = percent {
                window = window.with_used_percent(percent);
            }
            merge_window(&mut windows, window.with_resets_at_opt(reset_of(extra)));
        }
    }

    recognised.then_some(windows)
}

/// A plan-usage document → reading, or why not.
fn reading_from_usage(
    body: &Value,
    source: SourceKind,
    method: &str,
    as_of: EpochSecs,
) -> Result<Reading, FetchError> {
    let Some(windows) = windows_from_usage(body) else {
        return Err(FetchError::parse("no known usage fields in the document"));
    };
    if windows.is_empty() {
        return Err(FetchError::unsupported(
            "no usage windows reported for this plan",
        ));
    }
    let mut reading = Reading::new(source, method, as_of);
    reading.windows = windows;
    Ok(reading)
}

// ---------------------------------------------------------------------------
// official d: claude -p "/usage" (only with active_refresh)

/// Class of a CLI answer by its wording. For classification only; none of
/// the text ends up in an error detail.
fn classify_cli_text(text: &str) -> FetchErrorClass {
    let t = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| t.contains(n));
    if has(&[
        "not logged in",
        "please run /login",
        "invalid api key",
        "authentication_failed",
        "login expired",
    ]) {
        FetchErrorClass::SignIn
    } else if has(&["expired"]) {
        FetchErrorClass::Expired
    } else if has(&[
        "rate limited",
        "rate-limited",
        "ratelimited",
        "rate limit",
        "too many requests",
        "429",
    ]) {
        FetchErrorClass::RateLimited
    } else if has(&["unknown command", "isn't available", "not available"]) {
        FetchErrorClass::Unsupported
    } else if has(&[
        "network",
        "econn",
        "enotfound",
        "timed out",
        "offline",
        "fetch failed",
    ]) {
        FetchErrorClass::Network
    } else {
        FetchErrorClass::Unknown
    }
}

/// stdout of `claude -p "/usage" --output-format stream-json --verbose` →
/// reading dated `now`. Pure.
///
/// The stream is one JSON event per line. The answer to the built-in
/// command is an `assistant` event; for a claude.ai subscription login it
/// is documented to carry `usage_report.rate_limits.limits[]`
/// (`SDKUsageReport`, marked experimental). Observed so far: only the
/// logged-out stream, which has no report and `apiKeySource: "none"` in its
/// `system/init` event.
///
/// - no event at all: `parse`;
/// - no report and no login: `signin`;
/// - no report or `rate_limits: null`: by the wording of the answer
///   (`ratelimited`, `expired`, ...), else `unsupported`;
/// - a report whose shape is not known: `parse`.
pub fn reading_from_usage_stream(stdout: &str, now: EpochSecs) -> Result<Reading, FetchError> {
    let mut events = 0usize;
    let mut key_source: Option<String> = None;
    let mut report: Option<Value> = None;
    let mut wording = String::new();
    let mut say = |piece: Option<&str>| {
        if let Some(piece) = piece {
            if wording.len() < 16 * 1024 {
                wording.push_str(piece);
                wording.push('\n');
            }
        }
    };
    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(Value::Object(mut event)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        events += 1;
        let kind = text(&event, "type").map(str::to_string);
        match kind.as_deref() {
            Some("system") if text(&event, "subtype") == Some("init") => {
                key_source = text(&event, "apiKeySource").map(str::to_string);
            }
            Some("assistant") => {
                for block in event
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    say(block.get("text").and_then(Value::as_str));
                }
                // The last report wins.
                if let Some(found) = event.remove("usage_report").filter(Value::is_object) {
                    report = Some(found);
                }
            }
            Some("result") => {
                say(text(&event, "result"));
                say(text(&event, "subtype").filter(|s| *s != "success"));
                for error in event
                    .get("errors")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    say(error.as_str());
                }
            }
            _ => {}
        }
    }
    if events == 0 {
        return Err(FetchError::parse("claude /usage printed no events"));
    }
    let by_wording = |fallback_detail: &str| match classify_cli_text(&wording) {
        FetchErrorClass::Unknown => FetchError::unsupported(fallback_detail),
        class => FetchError::new(class, fallback_detail),
    };
    let Some(report) = report else {
        if key_source.as_deref() == Some("none") {
            return Err(FetchError::sign_in(
                "claude /usage: config dir has no login",
            ));
        }
        return Err(by_wording("claude /usage: answer carries no usage_report"));
    };
    let limits = match report.get("rate_limits") {
        Some(limits) if limits.is_object() => limits,
        // Tolerated: the rows directly on the report.
        _ if report.get("limits").is_some_and(Value::is_array) => &report,
        // Documented: null when the CLI could not get plan usage (most
        // often the usage endpoint is rate limited).
        _ => return Err(by_wording("claude /usage: report carries no plan limits")),
    };
    reading_from_usage(limits, SourceKind::Official, METHOD_USAGE_CLI, now)
}

/// Run `claude -p "/usage"` for the account. Only reached with
/// `active_refresh = true`: a CLI whose access token has expired renews it
/// when started, and rewrites its credentials file. burndeck itself never
/// does.
fn usage_from_cli(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    // Without a stored login the CLI could only say "not logged in".
    if !stored_login(&login_dir(account, ctx)).has_token {
        return Err(FetchError::sign_in("no stored Claude login"));
    }
    run_usage_cli(account, ctx)
}

fn run_usage_cli(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let exe = find_claude(account, ctx)?;
    let cmd = claude_cmd(exe, account, ctx)
        .args(USAGE_CLI_ARGS)
        .timeout(USAGE_CLI_TIMEOUT);
    let output = proc::run(&cmd).map_err(proc::ProcError::to_fetch_error)?;
    if output.timed_out {
        return Err(FetchError::network("claude /usage timed out"));
    }
    reading_from_usage_stream(&output.stdout_text(), ctx.now)
}

// ---------------------------------------------------------------------------
// official collector

/// Official collector.
///
/// Default: the statusline snapshot ([`read_snapshot`]), with the plan from
/// the last kept [`AuthStatus`]. No process is started and no credential
/// is opened.
///
/// With `active_refresh = true`, and only when the snapshot is older than
/// the account's poll interval (or missing): `claude -p "/usage"` is run
/// and the newer of the two readings is returned. If that run fails, the
/// old snapshot is still returned, except after a `signin` / `expired`
/// answer, which says more than an old number. After a rate-limited answer
/// the CLI is left alone for an hour.
pub fn official(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    official_with(account, ctx, &usage_from_cli)
}

fn official_with(
    account: &AccountConfig,
    ctx: &Ctx,
    active: &dyn Fn(&AccountConfig, &Ctx) -> Result<Reading, FetchError>,
) -> Result<Reading, FetchError> {
    let mut cli = profile_cli_state(account, ctx);
    let plan = cli
        .auth
        .as_ref()
        .filter(|a| a.logged_in)
        .and_then(|a| a.plan.clone());
    let with_plan = |mut reading: Reading| {
        if reading.plan.is_none() {
            reading.plan = plan.clone();
        }
        reading
    };

    let mut snapshot = snapshot_result(bound_snapshot(account, ctx)).map(&with_plan);
    // Logged out at the last check, and nothing captured since: the old
    // numbers belong to a login that is gone.
    if let Some(auth) = cli.auth.as_ref().filter(|a| !a.logged_in) {
        let captured_since = snapshot.as_ref().is_ok_and(|r| r.as_of > auth.checked_at);
        if !captured_since {
            snapshot = Err(FetchError::sign_in("claude auth status: not logged in"));
        }
    }
    if !account.active_refresh() {
        return snapshot;
    }

    let recent = snapshot
        .as_ref()
        .is_ok_and(|r| r.is_usable() && ctx.now.saturating_sub(r.as_of) <= poll_secs(account));
    if recent {
        return snapshot;
    }
    let backing_off = cli
        .usage_rate_limited_at
        .is_some_and(|at| (0..USAGE_CLI_BACKOFF_SECS).contains(&ctx.now.saturating_sub(at)));
    // "Logged out" (from the kept auth status) says more than anything the
    // attempt below could add, short of the CLI's own word on the login.
    let login_problem =
        |e: &FetchError| matches!(e.class, FetchErrorClass::SignIn | FetchErrorClass::Expired);
    if backing_off {
        return snapshot.map_err(|e| {
            if login_problem(&e) {
                e
            } else {
                FetchError::rate_limited("claude /usage: waiting after a rate limit")
            }
        });
    }

    let fetched = active(account, ctx);
    let rate_limited = matches!(&fetched, Err(e) if e.class == FetchErrorClass::RateLimited);
    if rate_limited {
        ctx.note_limit();
    }
    if rate_limited || cli.usage_rate_limited_at.is_some() {
        cli.usage_rate_limited_at = rate_limited.then_some(ctx.now);
        save_cli_state(&account.id, &ctx.data_dir, &cli);
    }
    match (fetched.map(&with_plan), snapshot) {
        (Ok(fresh), Ok(old)) if fresh.is_usable() => {
            Ok(if fresh.as_of >= old.as_of { fresh } else { old })
        }
        (Ok(fresh), Err(_)) => Ok(fresh),
        (Ok(_), Ok(old)) => Ok(old),
        (Err(error), Ok(old)) => {
            if login_problem(&error) {
                Err(error)
            } else {
                Ok(old)
            }
        }
        (Err(error), Err(missing)) => {
            if login_problem(&missing) && !login_problem(&error) {
                Err(missing)
            } else {
                Err(error)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// unofficial: oauth/usage, then the CLI's cache block

/// Unofficial collector: `GET api.anthropic.com/api/oauth/usage`, and when
/// that gives nothing, the usage the CLI itself cached in its state file.
///
/// The stored access token lives 8 hours and is never renewed from here,
/// so an account that has not been used on this machine for a while is
/// read from the cache, dated by the cache (`fetchedAtMs`).
///
/// After an HTTP 429 the cache is not consulted: the caller must see the
/// rate limit so that it skips the next cycle.
pub fn unofficial(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    unofficial_with(account, ctx, &send_oauth_usage)
}

/// What the request needs. Holds the token: no `Debug`, never stored.
struct OauthCredentials {
    access_token: String,
}

/// What the transport hands back.
struct OauthReply {
    status: u16,
    body: Vec<u8>,
}

fn unofficial_with(
    account: &AccountConfig,
    ctx: &Ctx,
    transport: &dyn Fn(&OauthCredentials, &Ctx) -> Result<OauthReply, HttpError>,
) -> Result<Reading, FetchError> {
    let dir = login_dir(account, ctx);
    let plan = stored_login(&dir).plan;
    let with_plan = |mut reading: Reading| {
        if reading.plan.is_none() {
            reading.plan = plan.clone();
        }
        reading
    };
    let first = oauth_usage(&dir, ctx, transport).map(&with_plan);
    match &first {
        Ok(reading) if reading.is_usable() => return first,
        Err(error) if error.class == FetchErrorClass::RateLimited => return first,
        _ => {}
    }
    if ctx.children.cancelled() {
        return first;
    }
    match cached_usage(&state_file(account, ctx), &dir).map(&with_plan) {
        Ok(reading) if reading.is_usable() => Ok(reading),
        _ => first,
    }
}

/// Read the stored login for the request. Scope and expiry are checked
/// here, before any request exists.
fn oauth_credentials(dir: &Path, now: EpochSecs) -> Result<OauthCredentials, FetchError> {
    let oauth = read_credentials(dir).map_err(|e| match e {
        ReadError::Missing => FetchError::sign_in("no stored Claude login"),
        // Possibly caught mid-write by the CLI.
        ReadError::Format => FetchError::parse("stored Claude login is not readable JSON"),
        other => FetchError::unknown(format!("stored Claude login: {}", other.phrase())),
    })?;
    let Some(oauth) = oauth else {
        return Err(FetchError::sign_in(
            "no claude.ai login in the stored login",
        ));
    };
    let Some(token) = oauth.token() else {
        return Err(FetchError::sign_in("no access token in the stored login"));
    };
    if !oauth.has_scope(REQUIRED_SCOPE) {
        return Err(FetchError::unsupported(
            "stored login is inference-only; usage is not readable",
        ));
    }
    match oauth.expires_at() {
        Some(expires) if !util::is_expired(expires, now) => {}
        Some(_) => {
            return Err(FetchError::expired(
                "stored access token expired; run claude once",
            ))
        }
        // Cannot be shown to be valid, so it is not sent.
        None => {
            return Err(FetchError::expired(
                "stored access token has no expiry; run claude once",
            ))
        }
    }
    // A header value must be plain printable ASCII; anything else is not a
    // token this endpoint would accept.
    if !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(FetchError::sign_in("stored access token is malformed"));
    }
    Ok(OauthCredentials {
        access_token: token.to_string(),
    })
}

fn oauth_usage(
    dir: &Path,
    ctx: &Ctx,
    transport: &dyn Fn(&OauthCredentials, &Ctx) -> Result<OauthReply, HttpError>,
) -> Result<Reading, FetchError> {
    let credentials = oauth_credentials(dir, ctx.now)?;
    let reply = transport(&credentials, ctx).map_err(HttpError::to_fetch_error)?;
    drop(credentials);
    reading_from_oauth_reply(reply.status, &reply.body, ctx.now)
}

/// The one real request: fixed host, no redirect, no retry. Headers as in
/// `probes/claude-unofficial/probe.mjs`, except the `User-Agent`: the probe
/// posed as the CLI (`claude-code/<version>`), this announces the neutral
/// client name. Whether the endpoint accepts that is not known: no HTTP 200
/// has been seen with either.
fn send_oauth_usage(credentials: &OauthCredentials, ctx: &Ctx) -> Result<OauthReply, HttpError> {
    let bearer = format!("Bearer {}", credentials.access_token);
    let response = http::Request::get(OAUTH_HOST, OAUTH_USAGE_PATH)
        .user_agent(http::default_user_agent(&ctx.client_name))
        .header("Authorization", &bearer)
        .header("anthropic-beta", OAUTH_BETA_HEADER)
        .header("Accept", "application/json")
        .send_in(&ctx.children)?;
    Ok(OauthReply {
        status: response.status,
        body: response.body,
    })
}

/// Status and body of `oauth/usage` → reading or classified error. Pure.
///
/// Observed: two HTTP 401 bodies with the same `error.type`
/// (`authentication_error`), told apart only by the message ("... has
/// expired ..." against "Invalid bearer token"). The local expiry check is
/// the first line; this is the second. 403 and 429 were never seen.
pub fn reading_from_oauth_reply(
    status: u16,
    body: &[u8],
    now: EpochSecs,
) -> Result<Reading, FetchError> {
    match status {
        200 => {}
        401 => {
            let message = serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|b| {
                    b.pointer("/error/message")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                })
                .unwrap_or_default();
            return Err(if message.contains("expire") {
                FetchError::expired("HTTP 401; token expired; run claude once")
            } else {
                FetchError::sign_in("HTTP 401")
            });
        }
        429 => return Err(FetchError::rate_limited("HTTP 429")),
        403 | 404 | 405 | 410 => return Err(FetchError::unsupported(format!("HTTP {status}"))),
        300..=399 => {
            return Err(FetchError::unknown(format!(
                "HTTP {status}; redirect refused"
            )))
        }
        500..=599 => return Err(FetchError::network(format!("HTTP {status}"))),
        _ => return Err(FetchError::unknown(format!("HTTP {status}"))),
    }
    let body: Value = serde_json::from_slice(body)
        .map_err(|_| FetchError::parse("HTTP 200 without a JSON body"))?;
    reading_from_usage(&body, SourceKind::Unofficial, METHOD_OAUTH_USAGE, now)
}

/// The `cachedUsageUtilization` block of the CLI's state file → reading
/// dated by the block's own `fetchedAtMs`. Pure.
///
/// The CLI writes the block whenever it fetches plan usage for `/usage`,
/// so the value is as old as the last time that happened on this machine.
pub fn reading_from_cache_block(block: &Value) -> Result<Reading, FetchError> {
    let Some(utilization) = block.get("utilization").filter(|u| u.is_object()) else {
        return Err(FetchError::parse("cached usage has no utilization"));
    };
    let Some(as_of) = block
        .get("fetchedAtMs")
        .and_then(normalize::epoch_from_json)
    else {
        return Err(FetchError::parse("cached usage has no fetch time"));
    };
    reading_from_usage(utilization, SourceKind::Unofficial, METHOD_CLI_CACHE, as_of)
}

/// Compare the login and cache in memory, discarding both identifiers.
fn cached_usage(state_file: &Path, dir: &Path) -> Result<Reading, FetchError> {
    #[derive(Deserialize)]
    struct Login {
        #[serde(rename = "accountUuid")]
        uuid: Option<String>,
    }
    #[derive(Deserialize)]
    struct StateFile {
        #[serde(rename = "oauthAccount")]
        login: Option<Login>,
        #[serde(default, rename = "cachedUsageUtilization")]
        cached: Option<CacheBlock>,
    }
    #[derive(Deserialize)]
    struct CacheBlock {
        #[serde(rename = "accountUuid")]
        uuid: Option<String>,
        #[serde(default, rename = "fetchedAtMs")]
        fetched_at: Option<Value>,
        #[serde(default)]
        utilization: Option<Value>,
    }
    let file: StateFile =
        util::read_json_capped(state_file, MAX_STATE_FILE).map_err(|e| match e {
            ReadError::Missing => FetchError::unsupported("no CLI state file"),
            other => FetchError::unknown(format!("CLI state file: {}", other.phrase())),
        })?;
    let Some(block) = file.cached else {
        return Err(FetchError::unsupported("no cached usage in the CLI state"));
    };
    #[derive(Deserialize)]
    struct CredentialLogin {
        #[serde(rename = "claudeAiOauth")]
        oauth: Option<Login>,
    }
    // Some CLI builds also identify the active login in the credentials.
    // If both sources exist they must agree, including after a login switch.
    let credentials: CredentialLogin =
        util::read_json_capped(&dir.join(".credentials.json"), util::MAX_SMALL_FILE)
            .map_err(|_| FetchError::unsupported("no matching stored login"))?;
    let credential_id = credentials
        .oauth
        .ok_or_else(|| FetchError::unsupported("no matching stored login"))?
        .uuid;
    let state_id = file.login.and_then(|login| login.uuid);
    if credential_id.is_some() && state_id.is_some() && credential_id != state_id {
        return Err(FetchError::unsupported("login changed"));
    }
    let login = credential_id.or(state_id);
    if login
        .as_deref()
        .is_none_or(|id| id.trim().is_empty() || Some(id) != block.uuid.as_deref())
    {
        return Err(FetchError::unsupported("no matching cached usage"));
    }
    let block = serde_json::json!({
        "fetchedAtMs": block.fetched_at,
        "utilization": block.utilization,
    });
    reading_from_cache_block(&block)
}

#[cfg(test)]
mod tests;
