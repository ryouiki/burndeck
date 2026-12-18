//! Codex (ChatGPT plan limits).
//!
//! Ported from the verified probes in `probes/codex/` (see `NOTES.md`
//! there for what was observed and what is an assumption).
//!
//! | path | how | `Reading::method` |
//! |---|---|---|
//! | official | `codex app-server`, JSON-RPC over stdio: `initialize`, `initialized`, `account/rateLimits/read` | `app-server` |
//! | unofficial 1 | `GET https://chatgpt.com/backend-api/wham/usage` with the stored access token | `wham-usage` |
//! | unofficial 2 | newest `token_count` event with `rate_limits` in `sessions/**/rollout-*.jsonl` | `rollout` |
//!
//! Windows are classified by their length, never by `primary` /
//! `secondary` position (a pro plan reports its weekly window as `primary`).
//!
//! `AccountConfig::config_dir`, when set, is the account's `CODEX_HOME`.

use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use burndeck_core::config::AccountConfig;
use burndeck_core::model::{
    FetchError, FetchErrorClass, Provider, Reading, SourceKind, UsageWindow, WindowKind,
};
use burndeck_core::normalize::{self, WEEK_MIN};
use burndeck_core::time::{EpochSecs, MINUTE};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::{self, HttpError};
use crate::proc::{Cmd, ProcError, Session, SessionError};
use crate::util::{self, ReadError};
use crate::{exe, Ctx};

pub const METHOD_APP_SERVER: &str = "app-server";
pub const METHOD_WHAM: &str = "wham-usage";
pub const METHOD_ROLLOUT: &str = "rollout";

/// The only host the stored access token is ever sent to.
const WHAM_HOST: &str = "chatgpt.com";
const WHAM_PATH: &str = "/backend-api/wham/usage";

/// Hard limit for one `codex app-server` run (measured: 0.6 to 1.2 s).
const APP_SERVER_TIMEOUT: Duration = Duration::from_secs(15);
/// After closing stdin the server exits within about 150 ms; then the tree
/// is killed.
const APP_SERVER_EXIT_GRACE: Duration = Duration::from_secs(3);

/// Allow for the CLI renewing a login this close to its expiry.
const CLI_RENEWAL_MARGIN_SECS: i64 = 5 * MINUTE;

/// Main bucket id of the Codex plan limit.
const MAIN_LIMIT_ID: &str = "codex";

// rollout scrape bounds (see `probes/codex/probe-rollout.mjs`)
const ROLLOUT_CANDIDATES: usize = 5;
const ROLLOUT_MAX_SCAN: u64 = 16 * 1024 * 1024;
const ROLLOUT_MAX_DEPTH: usize = 6;

/// The Codex home of an account: `config_dir`, else `CODEX_HOME`, else
/// `~/.codex`.
pub fn codex_home(account: &AccountConfig, ctx: &Ctx) -> PathBuf {
    if let Some(dir) = account
        .config_dir
        .as_deref()
        .filter(|d| !d.trim().is_empty())
    {
        return ctx.expand_path(dir);
    }
    default_home(ctx)
}

/// `CODEX_HOME`, else `~/.codex`.
pub fn default_home(ctx: &Ctx) -> PathBuf {
    match ctx.env("CODEX_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => ctx.home.join(".codex"),
    }
}

// ---------------------------------------------------------------------------
// stored login (auth.json), read-only

/// Only the fields that are needed; everything else in the file (refresh
/// token, id token) is skipped by the parser and never held.
#[derive(Deserialize)]
struct AuthFile {
    #[serde(default)]
    tokens: Option<AuthTokens>,
    #[serde(default)]
    last_refresh: Option<Value>,
    #[serde(default, rename = "OPENAI_API_KEY")]
    api_key: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct AuthTokens {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

/// Non-secret facts about the login stored in a Codex home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoredLogin {
    /// `auth.json` exists and was readable.
    pub file_found: bool,
    /// It holds a ChatGPT access token.
    pub has_tokens: bool,
    /// It holds an API key instead of a ChatGPT login (no plan limits).
    pub api_key_only: bool,
    /// Expiry of the access token (its `exp` claim).
    pub expires_at: Option<EpochSecs>,
    /// When the CLI last renewed the login.
    pub last_refresh: Option<EpochSecs>,
}

/// Reasons to ask for permission before starting the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenewalReason {
    Expired,
    Expiring,
    UnknownExpiry,
}

impl StoredLogin {
    /// An old `last_refresh` is not evidence that the token has expired.
    /// Use the actual expiry when available, and let Codex manage its session.
    pub fn renewal_reason(&self, now: EpochSecs) -> Option<RenewalReason> {
        if !self.has_tokens {
            return None;
        }
        match self.expires_at {
            Some(t) if t <= now => Some(RenewalReason::Expired),
            Some(t) if t.saturating_sub(now) < CLI_RENEWAL_MARGIN_SECS => {
                Some(RenewalReason::Expiring)
            }
            Some(_) => None,
            None => Some(RenewalReason::UnknownExpiry),
        }
    }

    pub fn renewal_due(&self, now: EpochSecs) -> bool {
        self.renewal_reason(now).is_some()
    }
}

/// Read the non-secret facts of `<home>/auth.json`. The token is decoded
/// for its expiry only and dropped before this returns.
pub fn stored_login(home: &Path) -> StoredLogin {
    let Ok(auth) =
        util::read_json_capped::<AuthFile>(&home.join("auth.json"), util::MAX_SMALL_FILE)
    else {
        return StoredLogin::default();
    };
    let access = auth
        .tokens
        .as_ref()
        .and_then(|t| t.access_token.as_deref())
        .filter(|t| !t.is_empty());
    StoredLogin {
        file_found: true,
        has_tokens: access.is_some(),
        api_key_only: access.is_none() && auth.api_key.is_some(),
        expires_at: access.and_then(util::jwt_exp),
        last_refresh: auth
            .last_refresh
            .as_ref()
            .and_then(normalize::epoch_from_json),
    }
}

// ---------------------------------------------------------------------------
// official: codex app-server

/// Official collector: one `account/rateLimits/read` through a freshly
/// started `codex app-server`, which is stopped again right away.
///
/// The CLI handles authentication and may refresh its own credentials.
/// For expired, near-expiry or undated tokens, require `active_refresh`.
pub fn official(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let Some(found) = exe::find(Provider::Codex, account.exe.as_deref(), ctx) else {
        return Err(FetchError::unsupported("codex executable not found"));
    };
    let home = codex_home(account, ctx);
    if !account.active_refresh() {
        if let Some(reason) = stored_login(&home).renewal_reason(ctx.now) {
            return Err(match reason {
                RenewalReason::Expired => FetchError::expired("stored Codex access token expired"),
                RenewalReason::Expiring => FetchError::sign_in(FetchError::CODEX_RENEWAL_REQUIRED),
                RenewalReason::UnknownExpiry => {
                    FetchError::sign_in(FetchError::CODEX_EXPIRY_UNKNOWN)
                }
            });
        }
    }

    let mut cmd = Cmd::new(found.path)
        .in_group(&ctx.children)
        .arg("app-server")
        .cwd(ctx.neutral_cwd())
        .timeout(APP_SERVER_TIMEOUT);
    if account.config_dir.is_some() {
        cmd = cmd.env("CODEX_HOME", home.to_string_lossy());
    }
    let result = read_rate_limits(&cmd, &ctx.client_name)?;
    reading_from_rate_limits(&result, ctx.now)
}

/// `initialize` request, exactly as verified by the probe.
pub fn initialize_request(id: u64, client_name: &str) -> Value {
    json!({
        "id": id,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": client_name, "title": null, "version": crate::CLIENT_VERSION },
            "capabilities": { "experimentalApi": false }
        }
    })
}

/// `account/rateLimits/read` without reset-credit detail rows.
pub fn rate_limits_request(id: u64) -> Value {
    json!({
        "id": id,
        "method": "account/rateLimits/read",
        "params": { "excludeResetCreditDetails": true }
    })
}

/// True for the response (result or error) to request `id`. Notifications
/// and server-to-client requests carry a `method` and are never answered.
pub fn is_response_to(message: &Value, id: u64) -> bool {
    message.get("method").is_none()
        && message.get("id").and_then(Value::as_u64) == Some(id)
        && (message.get("result").is_some() || message.get("error").is_some())
}

/// Run the three-message exchange and return the `result` of
/// `account/rateLimits/read`.
fn read_rate_limits(cmd: &Cmd, client_name: &str) -> Result<Value, FetchError> {
    let mut session = Session::spawn(cmd).map_err(|e| match e {
        ProcError::NotFound => FetchError::unsupported("codex executable not found"),
        other => other.to_fetch_error(),
    })?;
    let outcome = exchange(&mut session, client_name);
    // Closing stdin is how the stdio server is asked to exit; whatever is
    // left after the grace period is killed with its whole tree.
    session.finish(APP_SERVER_EXIT_GRACE);
    outcome
}

fn exchange(session: &mut Session, client_name: &str) -> Result<Value, FetchError> {
    let deadline: Instant = session.hard_deadline();
    let closed = |_| FetchError::unknown("app-server closed its input");

    session
        .send_json(&initialize_request(1, client_name))
        .map_err(closed)?;
    let init = session
        .read_json_until(deadline, |m| is_response_to(m, 1))
        .map_err(|e| match e {
            SessionError::Timeout => FetchError::network("app-server initialize timed out"),
            SessionError::Closed => FetchError::unknown("app-server exited before initialize"),
        })?;
    if let Some(error) = init.get("error") {
        return Err(rpc_error("initialize", error));
    }

    session
        .send_json(&json!({ "method": "initialized" }))
        .map_err(closed)?;
    session.send_json(&rate_limits_request(2)).map_err(closed)?;
    let reply = session
        .read_json_until(deadline, |m| is_response_to(m, 2))
        .map_err(|e| match e {
            SessionError::Timeout => FetchError::network("rate limit read timed out"),
            SessionError::Closed => FetchError::unknown("app-server exited during the read"),
        })?;
    if let Some(error) = reply.get("error") {
        return Err(rpc_error("rateLimits/read", error));
    }
    match reply.get("result") {
        Some(result) if result.is_object() => Ok(result.clone()),
        _ => Err(FetchError::parse("rate limit result is not an object")),
    }
}

/// A JSON-RPC error as a fetch error. The server's message is used for
/// classification only; the detail is the step and the numeric code.
fn rpc_error(step: &str, error: &Value) -> FetchError {
    let code = error.get("code").and_then(Value::as_i64);
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    let class = classify_rpc_error(code, message);
    let detail = match code {
        Some(code) => format!("{step}: rpc error {code}"),
        None => format!("{step}: rpc error"),
    };
    FetchError::new(class, detail)
}

/// Map an app-server JSON-RPC error to an error class.
///
/// Observed: `-32600 "codex account authentication required to read rate
/// limits"` when signed out. The other phrases are assumptions carried over
/// from the probe.
pub fn classify_rpc_error(code: Option<i64>, message: &str) -> FetchErrorClass {
    let m = message.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
    let codes = standalone_numbers(&m);
    let status = |wanted: u32| codes.contains(&wanted);

    if has(&[
        "refresh token",
        "token expired",
        "token is expired",
        "token has expired",
        "token_expired",
        "reused",
        "invalidated",
        "log in again",
        "login again",
        "sign in again",
        "signin again",
    ]) {
        return FetchErrorClass::Expired;
    }
    if status(401)
        || has(&[
            "not logged in",
            "login required",
            "authentication required",
            "unauthorized",
            "unauthorised",
            "chatgpt auth",
            "codex account authentication",
        ])
    {
        return FetchErrorClass::SignIn;
    }
    if status(429)
        || has(&[
            "too many requests",
            "rate limited",
            "rate-limited",
            "ratelimited",
        ])
    {
        return FetchErrorClass::RateLimited;
    }
    if code == Some(-32601)
        || has(&[
            "method not found",
            "unknown method",
            "unknown variant",
            "not supported",
            "unsupported",
        ])
    {
        return FetchErrorClass::Unsupported;
    }
    if status(403)
        || codes.iter().any(|c| (500..600).contains(c))
        || has(&[
            "timed out",
            "timeout",
            "time out",
            "dns",
            "connect",
            "network",
            "socket",
            "tls",
            "certificate",
            "error sending request",
        ])
    {
        return FetchErrorClass::Network;
    }
    FetchErrorClass::Unknown
}

/// Numbers that stand alone in a text (not part of a longer word or number).
fn standalone_numbers(text: &str) -> Vec<u32> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty() && word.len() <= 4)
        .filter_map(|word| word.parse::<u32>().ok())
        .collect()
}

// ---------------------------------------------------------------------------
// shared snapshot mapping

/// Field names of a rate-limit snapshot in one of its two spellings.
struct SnapshotKeys {
    limit_id: &'static str,
    limit_name: &'static str,
    plan_type: &'static str,
    used_percent: &'static str,
    window_minutes: &'static str,
    resets_at: &'static str,
}

/// app-server (camelCase).
const APP_SERVER_KEYS: SnapshotKeys = SnapshotKeys {
    limit_id: "limitId",
    limit_name: "limitName",
    plan_type: "planType",
    used_percent: "usedPercent",
    window_minutes: "windowDurationMins",
    resets_at: "resetsAt",
};

/// rollout log (snake_case).
const ROLLOUT_KEYS: SnapshotKeys = SnapshotKeys {
    limit_id: "limit_id",
    limit_name: "limit_name",
    plan_type: "plan_type",
    used_percent: "used_percent",
    window_minutes: "window_minutes",
    resets_at: "resets_at",
};

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// A positive whole number of minutes, or `None`.
fn minutes_from(value: Option<&Value>, divisor: f64) -> Option<u32> {
    let n = value?.as_f64()? / divisor;
    (n.is_finite() && n >= 1.0 && n <= f64::from(u32::MAX)).then(|| n.round() as u32)
}

/// Korean label of a window by its length.
pub fn window_label(minutes: Option<u32>) -> String {
    let Some(m) = minutes else {
        return "한도".to_string();
    };
    match normalize::classify_window(m) {
        WindowKind::Long if m == WEEK_MIN => "주간".to_string(),
        WindowKind::Long => "월간".to_string(),
        _ if m % 1440 == 0 => format!("{}일", m / 1440),
        _ if m % 60 == 0 => format!("{}시간", m / 60),
        _ => format!("{m}분"),
    }
}

/// A named pool other than the main Codex limit: its scope and label prefix.
struct Pool<'a> {
    scope: Option<&'a str>,
    name: Option<&'a str>,
}

impl Pool<'_> {
    const MAIN: Pool<'static> = Pool {
        scope: None,
        name: None,
    };

    fn finish(&self, window: UsageWindow) -> UsageWindow {
        let mut window = window;
        if let Some(name) = self.name.or(self.scope) {
            window.label = burndeck_core::model::safe_label(format!("{name} {}", window.label));
        }
        match self.scope {
            Some(scope) => window.with_scope(scope),
            None => window,
        }
    }
}

/// Both slots of one snapshot. The slot name is only iterated, never used
/// to decide what the window is.
fn push_snapshot_windows(snapshot: &Value, keys: &SnapshotKeys, pool: &Pool, out: &mut Reading) {
    for slot in ["primary", "secondary"] {
        let Some(w) = snapshot.get(slot).filter(|w| w.is_object()) else {
            continue;
        };
        let minutes = minutes_from(w.get(keys.window_minutes), 1.0);
        let mut window = UsageWindow::new(window_label(minutes), minutes);
        if let Some(percent) = w.get(keys.used_percent).and_then(Value::as_f64) {
            window = window.with_used_percent(percent);
        }
        window =
            window.with_resets_at_opt(w.get(keys.resets_at).and_then(normalize::epoch_from_json));
        out.windows.push(pool.finish(window));
    }
}

fn no_windows() -> FetchError {
    FetchError::unsupported("no usage windows reported for this plan")
}

/// `GetAccountRateLimitsResponse` → reading. Pure.
///
/// Every bucket of `rateLimitsByLimitId` contributes its windows; the main
/// bucket (`rateLimits.limitId`, normally `codex`) comes first and is the
/// un-scoped pool, any other bucket is scoped by its limit id.
pub fn reading_from_rate_limits(result: &Value, as_of: EpochSecs) -> Result<Reading, FetchError> {
    let keys = &APP_SERVER_KEYS;
    let main = result.get("rateLimits").filter(|v| v.is_object());
    let by_id = result
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty());
    if main.is_none() && by_id.is_none() {
        return Err(FetchError::parse("rate limit data missing in the reply"));
    }
    let main_id = main
        .and_then(|m| text(m, keys.limit_id))
        .unwrap_or(MAIN_LIMIT_ID);

    let mut reading = Reading::new(SourceKind::Official, METHOD_APP_SERVER, as_of);
    if let Some(plan) = main
        .and_then(|m| text(m, keys.plan_type))
        .or_else(|| by_id.and_then(|m| m.values().find_map(|s| text(s, keys.plan_type))))
    {
        reading = reading.with_plan(plan);
    }

    match by_id {
        Some(buckets) => {
            let ordered = buckets
                .iter()
                .filter(|(id, _)| id.as_str() == main_id)
                .chain(buckets.iter().filter(|(id, _)| id.as_str() != main_id));
            for (id, snapshot) in ordered {
                let pool = if id == main_id {
                    Pool::MAIN
                } else {
                    Pool {
                        scope: Some(id.as_str()),
                        name: text(snapshot, keys.limit_name),
                    }
                };
                push_snapshot_windows(snapshot, keys, &pool, &mut reading);
            }
        }
        None => {
            if let Some(snapshot) = main {
                push_snapshot_windows(snapshot, keys, &Pool::MAIN, &mut reading);
            }
        }
    }
    if reading.windows.is_empty() {
        return Err(no_windows());
    }
    Ok(reading)
}

// ---------------------------------------------------------------------------
// unofficial: wham/usage, then the rollout log

/// Unofficial collector: `wham/usage`, and when that gives nothing, the
/// newest rate-limit snapshot in the local rollout logs.
///
/// After an HTTP 429 the log is not consulted: the caller must see the
/// rate limit so that it skips the next cycle.
pub fn unofficial(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let home = codex_home(account, ctx);
    unofficial_with(&home, ctx, &send_wham)
}

fn unofficial_with(
    home: &Path,
    ctx: &Ctx,
    transport: &dyn Fn(&WhamCredentials, &Ctx) -> Result<WhamReply, HttpError>,
) -> Result<Reading, FetchError> {
    let first = wham_usage(home, ctx, transport);
    match &first {
        Ok(reading) if reading.is_usable() => return first,
        Err(error) if error.class == FetchErrorClass::RateLimited => return first,
        _ => {}
    }
    if ctx.children.cancelled() {
        return first;
    }
    match rollout_usage(home, None) {
        Ok(reading) if reading.is_usable() => Ok(reading),
        _ => first,
    }
}

/// What the request needs. Holds the token: no `Debug`, never stored.
struct WhamCredentials {
    access_token: String,
    account_id: Option<String>,
}

/// What the transport hands back.
struct WhamReply {
    status: u16,
    is_json: bool,
    body: Vec<u8>,
}

/// Read the stored login for the request. An expired token is refused
/// here, before any request exists.
fn wham_credentials(home: &Path, now: EpochSecs) -> Result<WhamCredentials, FetchError> {
    let auth = util::read_json_capped::<AuthFile>(&home.join("auth.json"), util::MAX_SMALL_FILE)
        .map_err(|e| match e {
            ReadError::Missing => FetchError::sign_in("no stored Codex login"),
            other => FetchError::sign_in(format!("stored Codex login: {}", other.phrase())),
        })?;
    let tokens = auth.tokens;
    let access_token = tokens
        .as_ref()
        .and_then(|t| t.access_token.clone())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| FetchError::sign_in("no ChatGPT access token in the stored login"))?;
    // Header values must be plain printable ASCII; anything else is not a
    // token this endpoint would accept.
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_graphic());
    if !plain(&access_token) {
        return Err(FetchError::sign_in("stored access token is malformed"));
    }
    if util::jwt_exp(&access_token).is_none_or(|exp| util::is_expired(exp, now)) {
        return Err(FetchError::expired(
            "stored access token expired; run codex once",
        ));
    }
    Ok(WhamCredentials {
        access_token,
        account_id: tokens
            .and_then(|t| t.account_id)
            .filter(|id| !id.is_empty() && plain(id)),
    })
}

fn wham_usage(
    home: &Path,
    ctx: &Ctx,
    transport: &dyn Fn(&WhamCredentials, &Ctx) -> Result<WhamReply, HttpError>,
) -> Result<Reading, FetchError> {
    let credentials = wham_credentials(home, ctx.now)?;
    let reply = transport(&credentials, ctx).map_err(HttpError::to_fetch_error)?;
    drop(credentials);
    reading_from_wham_reply(reply.status, reply.is_json, &reply.body, ctx.now)
}

/// The one real request: fixed host, no redirect, no retry.
fn send_wham(credentials: &WhamCredentials, ctx: &Ctx) -> Result<WhamReply, HttpError> {
    let bearer = format!("Bearer {}", credentials.access_token);
    let mut request = http::Request::get(WHAM_HOST, WHAM_PATH)
        .user_agent(http::default_user_agent(&ctx.client_name))
        .header("Authorization", &bearer)
        .header("Accept", "application/json");
    if let Some(id) = credentials.account_id.as_deref() {
        request = request.header("chatgpt-account-id", id);
    }
    let response = request.send_in(&ctx.children)?;
    Ok(WhamReply {
        status: response.status,
        is_json: response.is_json(),
        body: response.body,
    })
}

/// Status and body of `wham/usage` → reading or classified error. Pure.
pub fn reading_from_wham_reply(
    status: u16,
    is_json: bool,
    body: &[u8],
    now: EpochSecs,
) -> Result<Reading, FetchError> {
    match status {
        200 => {}
        401 => return Err(FetchError::expired("HTTP 401; run codex once")),
        429 => return Err(FetchError::rate_limited("HTTP 429")),
        403 => return Err(FetchError::unsupported("HTTP 403; client not accepted")),
        300..=399 => {
            return Err(FetchError::unknown(format!(
                "HTTP {status}; redirect refused"
            )))
        }
        500..=599 => return Err(FetchError::network(format!("HTTP {status}"))),
        _ => return Err(FetchError::unknown(format!("HTTP {status}"))),
    }
    if !is_json {
        return Err(FetchError::parse("HTTP 200 without JSON"));
    }
    let body: Value =
        serde_json::from_slice(body).map_err(|_| FetchError::parse("response is not JSON"))?;
    reading_from_wham(&body, now)
}

fn push_wham_window(w: Option<&Value>, pool: &Pool, now: EpochSecs, out: &mut Reading) {
    let Some(w) = w.filter(|w| w.is_object()) else {
        return;
    };
    let minutes = minutes_from(w.get("limit_window_seconds"), 60.0);
    let mut window = UsageWindow::new(window_label(minutes), minutes);
    if let Some(percent) = w.get("used_percent").and_then(Value::as_f64) {
        window = window.with_used_percent(percent);
    }
    let reset_at = w.get("reset_at").and_then(normalize::epoch_from_json);
    let reset_after = w.get("reset_after_seconds").and_then(Value::as_f64);
    window = match (reset_at, reset_after) {
        (Some(t), _) => window.with_resets_at(t),
        (None, Some(wait)) if wait.is_finite() && wait >= 0.0 => {
            window.with_resets_in(now, wait as i64)
        }
        _ => window,
    };
    out.windows.push(pool.finish(window));
}

fn push_wham_limit(limit: Option<&Value>, pool: &Pool, now: EpochSecs, out: &mut Reading) {
    let Some(limit) = limit.filter(|l| l.is_object()) else {
        return;
    };
    push_wham_window(limit.get("primary_window"), pool, now, out);
    push_wham_window(limit.get("secondary_window"), pool, now, out);
}

/// `wham/usage` body → reading. Pure. `now` is the time of the response
/// (it dates the reading and anchors `reset_after_seconds`).
pub fn reading_from_wham(body: &Value, now: EpochSecs) -> Result<Reading, FetchError> {
    if !body.is_object() || body.get("rate_limit").is_none() {
        return Err(FetchError::parse("rate_limit missing in the response"));
    }
    let mut reading = Reading::new(SourceKind::Unofficial, METHOD_WHAM, now);
    if let Some(plan) = text(body, "plan_type") {
        reading = reading.with_plan(plan);
    }
    push_wham_limit(body.get("rate_limit"), &Pool::MAIN, now, &mut reading);
    // Named top-level field, `null` on the probed account: assumed to have
    // the shape of `rate_limit`.
    push_wham_limit(
        body.get("code_review_rate_limit"),
        &Pool {
            scope: Some("code_review"),
            name: Some("코드 리뷰"),
        },
        now,
        &mut reading,
    );
    for extra in body
        .get("additional_rate_limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let scope = text(extra, "metered_feature")
            .or_else(|| text(extra, "limit_id"))
            .or_else(|| text(extra, "limit_name"))
            .unwrap_or("additional");
        let pool = Pool {
            scope: Some(scope),
            name: text(extra, "limit_name"),
        };
        push_wham_limit(extra.get("rate_limit"), &pool, now, &mut reading);
    }
    if reading.windows.is_empty() {
        return Err(no_windows());
    }
    Ok(reading)
}

// ---------------------------------------------------------------------------
// unofficial, last resort: rollout log

/// One `token_count` event of a rollout file.
#[derive(Debug, Clone, PartialEq)]
pub struct RolloutEvent {
    /// The event's own timestamp.
    pub at: Option<EpochSecs>,
    /// Its `payload.rate_limits` object.
    pub rate_limits: Value,
}

#[derive(Deserialize)]
struct RolloutLine {
    #[serde(default)]
    timestamp: Option<Value>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    payload: Option<RolloutPayload>,
}

#[derive(Deserialize)]
struct RolloutPayload {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    rate_limits: Option<Value>,
}

/// Parse one rollout line. `Some` only for an `event_msg` / `token_count`
/// event that carries a `rate_limits` object. Pure.
pub fn parse_rollout_line(line: &str) -> Option<RolloutEvent> {
    let parsed: RolloutLine = serde_json::from_str(line.trim()).ok()?;
    if parsed.kind.as_deref() != Some("event_msg") {
        return None;
    }
    let payload = parsed.payload?;
    if payload.kind.as_deref() != Some("token_count") {
        return None;
    }
    let rate_limits = payload.rate_limits.filter(Value::is_object)?;
    Some(RolloutEvent {
        at: parsed
            .timestamp
            .as_ref()
            .and_then(normalize::epoch_from_json),
        rate_limits,
    })
}

/// Rollout `rate_limits` snapshot → reading dated `as_of` (the event's own
/// time). Pure. The values are passed on as logged; core decides what a
/// window whose reset has passed since then shows.
pub fn reading_from_rollout(rate_limits: &Value, as_of: EpochSecs) -> Result<Reading, FetchError> {
    if !rate_limits.is_object() {
        return Err(FetchError::parse("rollout rate_limits is not an object"));
    }
    let keys = &ROLLOUT_KEYS;
    let mut reading = Reading::new(SourceKind::Unofficial, METHOD_ROLLOUT, as_of);
    if let Some(plan) = text(rate_limits, keys.plan_type) {
        reading = reading.with_plan(plan);
    }
    let pool = match text(rate_limits, keys.limit_id) {
        Some(id) if id != MAIN_LIMIT_ID => Pool {
            scope: Some(id),
            name: text(rate_limits, keys.limit_name),
        },
        _ => Pool::MAIN,
    };
    push_snapshot_windows(rate_limits, keys, &pool, &mut reading);
    if reading.windows.is_empty() {
        return Err(no_windows());
    }
    Ok(reading)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The newest rate-limit event of one rollout file (tail scan). The automatic
/// fallback requires a dated event at or before `latest` and keeps scanning
/// past undated or future entries to find the most recent valid sample.
fn last_rollout_event(
    file: &mut (impl Read + Seek),
    size: u64,
    max_scan: u64,
    latest: Option<EpochSecs>,
) -> Option<RolloutEvent> {
    let mut found = None;
    util::scan_lines_backward(file, size, max_scan, &mut |line| {
        // Cheap byte test first; the JSON parse is only for likely lines.
        if !contains(line, b"\"token_count\"") || !contains(line, b"\"rate_limits\":{") {
            return false;
        }
        // A partial line (Codex is writing) simply fails to parse.
        found = std::str::from_utf8(line)
            .ok()
            .and_then(parse_rollout_line)
            .filter(|event| latest.is_none_or(|end| event.at.is_some_and(|t| t <= end)));
        found.is_some()
    });
    found
}

struct RolloutFile {
    path: PathBuf,
    modified: EpochSecs,
}

/// Uncompressed rollout files under `sessions`, newest modification first.
/// Compressed ones (`.jsonl.zst`) are old by construction and skipped.
fn list_rollouts(sessions: &Path) -> Vec<RolloutFile> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<RolloutFile>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < ROLLOUT_MAX_DEPTH {
                    walk(&entry.path(), depth + 1, out);
                }
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                continue;
            }
            // Raced with Codex (file gone): skip.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified = meta.modified().ok().and_then(util::epoch_of).unwrap_or(0);
            out.push(RolloutFile {
                path: entry.path(),
                modified,
            });
        }
    }
    let mut files = Vec::new();
    walk(sessions, 0, &mut files);
    files.sort_by_key(|file| std::cmp::Reverse(file.modified));
    files
}

/// Read the configured profile's most recent dated usage event, without
/// starting Codex or making a request. Never date it by the file's mtime.
pub(crate) fn local_usage(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let latest = ctx
        .now
        .saturating_add(burndeck_core::board::FUTURE_TOLERANCE_SECS);
    rollout_usage(&codex_home(account, ctx), Some(latest))
}

/// The explicitly requested unofficial collector (`latest == None`) retains
/// its legacy fallback to the file time for undated events.
fn rollout_usage(home: &Path, latest: Option<EpochSecs>) -> Result<Reading, FetchError> {
    let sessions = home.join("sessions");
    if !sessions.is_dir() {
        return Err(FetchError::unsupported("no Codex sessions folder"));
    }
    let files = list_rollouts(&sessions);
    if files.is_empty() {
        return Err(FetchError::unsupported("no rollout logs"));
    }
    // Several candidates: the newest file may be a session that never
    // received a rate-limit snapshot.
    let mut best: Option<(EpochSecs, Value)> = None;
    for candidate in files.iter().take(ROLLOUT_CANDIDATES) {
        let Ok(mut file) = File::open(&candidate.path) else {
            continue;
        };
        let Ok(size) = file.metadata().map(|m| m.len()) else {
            continue;
        };
        let Some(event) = last_rollout_event(&mut file, size, ROLLOUT_MAX_SCAN, latest) else {
            continue;
        };
        let at = event.at.unwrap_or(candidate.modified);
        if best.as_ref().is_none_or(|(t, _)| at > *t) {
            best = Some((at, event.rate_limits));
        }
    }
    let Some((at, rate_limits)) = best else {
        return Err(FetchError::parse(
            "no rate limit event in recent rollout logs",
        ));
    };
    reading_from_rollout(&rate_limits, at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::model::SourcePref;
    use burndeck_core::time::DAY;
    use std::io::Cursor;

    const APP_SERVER: &str = include_str!("../tests/fixtures/codex.app-server.redacted.json");
    const WHAM: &str = include_str!("../tests/fixtures/codex.wham-usage.redacted.json");
    const ROLLOUT: &str = include_str!("../tests/fixtures/codex.rollout.redacted.json");

    const NOW: EpochSecs = 1_797_526_800; // 2026-12-17T17:00:00Z
    const RESET: EpochSecs = 1_797_940_800; // 2026-12-22T12:00:00Z

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn app_server_result() -> Value {
        fixture(APP_SERVER)["rateLimits_read_result__excludeResetCreditDetails_true"].clone()
    }

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bd-codex-{tag}-{}", std::process::id()));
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
        fn auth(&self, exp: EpochSecs, last_refresh: &str) {
            let token = util::fake_jwt(&format!(r#"{{"exp":{exp}}}"#));
            self.write(
                "auth.json",
                &json!({
                    "auth_mode": "chatgpt",
                    "OPENAI_API_KEY": null,
                    "tokens": {
                        "id_token": "x.y.z",
                        "access_token": token,
                        "refresh_token": "fake-refresh",
                        "account_id": "fake-account"
                    },
                    "last_refresh": last_refresh
                })
                .to_string(),
            );
        }
        fn ctx(&self) -> Ctx {
            Ctx::new(NOW, self.0.join("data"), self.0.join("userhome"), |_| None)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn no_network(_: &WhamCredentials, _: &Ctx) -> Result<WhamReply, HttpError> {
        panic!("the network must not be used");
    }

    // ---- official ---------------------------------------------------------

    #[test]
    fn app_server_fixture_maps_to_one_weekly_window() {
        let reading = reading_from_rate_limits(&app_server_result(), NOW).unwrap();
        assert_eq!(reading.source, SourceKind::Official);
        assert_eq!(reading.method, "app-server");
        assert_eq!(reading.plan.as_deref(), Some("pro"));
        assert_eq!(reading.as_of, NOW);
        assert_eq!(reading.windows.len(), 1, "no duplicate of the main bucket");
        let w = &reading.windows[0];
        assert_eq!(w.kind, WindowKind::Long, "weekly although it is `primary`");
        assert_eq!(w.label, "주간");
        assert_eq!(w.window_minutes, Some(10_080));
        assert_eq!(w.used, Some(0.35));
        assert_eq!(w.resets_at, Some(RESET));
        assert_eq!(w.scope, None);
        assert!(reading.is_usable());
        assert_eq!(reading.long(None), Some(w));
        assert_eq!(reading.short(None), None);
    }

    #[test]
    fn the_detail_variant_of_the_fixture_gives_the_same_reading() {
        let detailed = fixture(APP_SERVER)["rateLimits_read_result__params_empty_object"].clone();
        assert_eq!(
            reading_from_rate_limits(&detailed, NOW).unwrap(),
            reading_from_rate_limits(&app_server_result(), NOW).unwrap()
        );
    }

    #[test]
    fn windows_are_classified_by_length_not_by_slot() {
        // A plus-style plan: 5 h in `primary`, weekly in `secondary`, plus
        // a second bucket for another model.
        let result = json!({
            "rateLimits": {
                "limitId": "codex", "planType": "plus",
                "primary": { "usedPercent": 41, "windowDurationMins": 300, "resetsAt": NOW + 3_600 },
                "secondary": { "usedPercent": 12.5, "windowDurationMins": 10080, "resetsAt": RESET }
            },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex", "planType": "plus",
                    "primary": { "usedPercent": 41, "windowDurationMins": 300, "resetsAt": NOW + 3_600 },
                    "secondary": { "usedPercent": 12.5, "windowDurationMins": 10080, "resetsAt": RESET }
                },
                "aaa_other": {
                    "limitId": "aaa_other", "limitName": "Spark",
                    "primary": { "usedPercent": 90, "windowDurationMins": 10080, "resetsAt": null },
                    "secondary": null
                }
            }
        });
        let reading = reading_from_rate_limits(&result, NOW).unwrap();
        let summary: Vec<(&str, WindowKind, Option<&str>)> = reading
            .windows
            .iter()
            .map(|w| (w.label.as_str(), w.kind, w.scope.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                ("5시간", WindowKind::Short, None),
                ("주간", WindowKind::Long, None),
                ("Spark 주간", WindowKind::Long, Some("aaa_other")),
            ],
            "the main bucket comes first although another id sorts before it"
        );
        // Core pairs long and short of the un-scoped pool.
        assert_eq!(reading.long(None).unwrap().used, Some(0.125));
        assert_eq!(reading.short(None).unwrap().used, Some(0.41));
        assert_eq!(reading.windows[2].resets_at, None);
    }

    #[test]
    fn odd_values_never_panic_and_never_invent_numbers() {
        let result = json!({
            "rateLimits": {
                "limitId": null, "planType": 7,
                "primary": { "usedPercent": "lots", "windowDurationMins": null, "resetsAt": 0 },
                "secondary": { "usedPercent": 250, "windowDurationMins": 43200, "resetsAt": "junk" }
            },
            "rateLimitsByLimitId": {}
        });
        let reading = reading_from_rate_limits(&result, NOW).unwrap();
        assert_eq!(reading.plan, None);
        assert_eq!(reading.windows[0].label, "한도");
        assert_eq!(reading.windows[0].used, None);
        assert_eq!(reading.windows[0].window_minutes, None);
        assert_eq!(reading.windows[0].resets_at, None);
        assert_eq!(reading.windows[1].label, "월간");
        assert_eq!(reading.windows[1].used, Some(1.0), "clamped");
        assert_eq!(reading.windows[1].resets_at, None);
    }

    #[test]
    fn replies_without_limits_are_errors_not_zeroes() {
        let e = reading_from_rate_limits(&json!({ "accountId": "x" }), NOW).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Parse);
        let e = reading_from_rate_limits(
            &json!({ "rateLimits": { "limitId": "codex", "primary": null, "secondary": null, "planType": "enterprise" } }),
            NOW,
        )
        .unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unsupported);
        let e = reading_from_rate_limits(&json!("nope"), NOW).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Parse);
    }

    #[test]
    fn requests_match_the_probed_sequence() {
        let sent = &fixture(APP_SERVER)["request_sequence"];
        let mut init = initialize_request(1, "usage-probe");
        // The fixture was captured with the probe's own version string.
        init["params"]["clientInfo"]["version"] = json!("0.0.1");
        assert_eq!(init, sent[0]);
        assert_eq!(json!({ "method": "initialized" }), sent[1]);
        let mut read = rate_limits_request(3);
        assert_eq!(read, sent[3]);
        read["id"] = json!(2);
        assert_eq!(read, rate_limits_request(2));

        let ours = initialize_request(1, crate::CLIENT_NAME);
        assert_eq!(ours["params"]["clientInfo"]["name"], "usage-widget");
        assert!(!ours.to_string().to_ascii_lowercase().contains("burndeck"));
    }

    #[test]
    fn only_a_response_to_the_request_matches() {
        assert!(is_response_to(&json!({ "id": 2, "result": {} }), 2));
        assert!(is_response_to(
            &json!({ "id": 2, "error": { "code": -32600 } }),
            2
        ));
        assert!(!is_response_to(&json!({ "id": 1, "result": {} }), 2));
        assert!(!is_response_to(
            &json!({ "method": "account/updated", "params": {} }),
            2
        ));
        // A server-to-client request that happens to reuse the id.
        assert!(!is_response_to(
            &json!({ "id": 2, "method": "approval/request" }),
            2
        ));
        assert!(!is_response_to(&json!({ "id": 2 }), 2));
        assert!(!is_response_to(&json!({ "id": "2", "result": {} }), 2));
    }

    #[test]
    fn rpc_errors_are_classified_and_never_quoted() {
        let signed_out =
            &fixture(APP_SERVER)["signed_out_case__empty_CODEX_HOME"]["rateLimits_read_error"];
        let e = rpc_error("rateLimits/read", signed_out);
        assert_eq!(e.class, FetchErrorClass::SignIn);
        assert_eq!(e.detail, "rateLimits/read: rpc error -32600");

        let leaky = json!({ "code": -32000, "message": "token expired for someone@example.com" });
        let e = rpc_error("rateLimits/read", &leaky);
        assert_eq!(e.class, FetchErrorClass::Expired);
        assert!(!e.detail.contains("someone"));

        let class = |code, m| classify_rpc_error(code, m);
        assert_eq!(
            class(None, "Your refresh token was reused"),
            FetchErrorClass::Expired
        );
        assert_eq!(
            class(None, "HTTP 401 from backend"),
            FetchErrorClass::SignIn
        );
        assert_eq!(class(None, "status 429"), FetchErrorClass::RateLimited);
        assert_eq!(class(Some(-32601), "nope"), FetchErrorClass::Unsupported);
        assert_eq!(
            class(None, "unknown variant `account/rateLimits/read`"),
            FetchErrorClass::Unsupported
        );
        assert_eq!(
            class(None, "error sending request for url"),
            FetchErrorClass::Network
        );
        assert_eq!(
            class(None, "backend returned 503"),
            FetchErrorClass::Network
        );
        assert_eq!(class(None, "something else"), FetchErrorClass::Unknown);
        // Digits inside a longer number or word are not a status code.
        assert_eq!(
            class(None, "request 14290 failed oddly"),
            FetchErrorClass::Unknown
        );
        assert_eq!(class(None, "id a401b"), FetchErrorClass::Unknown);
    }

    #[test]
    fn labels_follow_the_window_length() {
        assert_eq!(window_label(Some(300)), "5시간");
        assert_eq!(window_label(Some(10_080)), "주간");
        assert_eq!(window_label(Some(43_200)), "월간");
        assert_eq!(window_label(Some(44_640)), "월간");
        assert_eq!(window_label(Some(1_440)), "1일");
        assert_eq!(window_label(Some(90)), "90분");
        assert_eq!(window_label(None), "한도");
    }

    /// A stand-in for `codex app-server`: a batch file that prints canned
    /// lines, then swallows stdin until end-of-file (so that it exits when
    /// its stdin is closed, like the real server).
    fn fake_server(home: &TempHome, name: &str, lines: &[&str], wait_for_eof: bool) -> Cmd {
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let system32 = Path::new(&system).join("System32");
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
                system32.join("findstr.exe").display()
            ));
        }
        let path = home.write(name, &script);
        Cmd::new(system32.join("cmd.exe"))
            .args(["/d", "/c"])
            .arg(path)
            .timeout(Duration::from_secs(20))
    }

    #[test]
    fn the_exchange_skips_notifications_and_server_requests() {
        let home = TempHome::new("fake-ok");
        // Without the fixture's `<placeholder>` values: `<` and `>` would be
        // redirections in a batch file.
        let result_line = json!({
            "id": 2,
            "result": { "rateLimits": app_server_result()["rateLimits"] }
        })
        .to_string();
        let cmd = fake_server(
            &home,
            "ok.cmd",
            &[
                "plain text banner",
                r#"{"method":"configWarning","params":{"summary":"ignored"}}"#,
                r#"{"id":1,"result":{"platformOs":"windows"}}"#,
                r#"{"id":2,"method":"server/asks","params":{}}"#,
                r#"{"method":"account/updated","params":{"planType":"pro"}}"#,
                &result_line,
            ],
            true,
        );
        let started = Instant::now();
        let result = read_rate_limits(&cmd, crate::CLIENT_NAME).unwrap();
        assert!(
            started.elapsed() < APP_SERVER_EXIT_GRACE,
            "closing stdin must end the server without waiting for the kill"
        );
        let reading = reading_from_rate_limits(&result, NOW).unwrap();
        assert_eq!(reading.windows[0].used, Some(0.35));
        assert_eq!(reading.plan.as_deref(), Some("pro"));
    }

    #[test]
    fn a_signed_out_server_gives_sign_in() {
        let home = TempHome::new("fake-signedout");
        let cmd = fake_server(
            &home,
            "signedout.cmd",
            &[
                r#"{"id":1,"result":{}}"#,
                r#"{"id":2,"error":{"code":-32600,"message":"codex account authentication required to read rate limits"}}"#,
            ],
            true,
        );
        let e = read_rate_limits(&cmd, crate::CLIENT_NAME).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::SignIn);
        assert_eq!(e.detail, "rateLimits/read: rpc error -32600");
    }

    #[test]
    fn a_silent_or_dying_server_is_an_error_within_the_time_limit() {
        let home = TempHome::new("fake-silent");
        let silent = fake_server(&home, "silent.cmd", &[r#"{"id":1,"result":{}}"#], true)
            .timeout(Duration::from_millis(1200));
        let started = Instant::now();
        let e = read_rate_limits(&silent, crate::CLIENT_NAME).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Network);
        assert!(started.elapsed() < Duration::from_secs(10));

        let dying = fake_server(&home, "dying.cmd", &["goodbye"], false);
        let e = read_rate_limits(&dying, crate::CLIENT_NAME).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unknown);

        let refused = fake_server(
            &home,
            "refused.cmd",
            &[r#"{"id":1,"error":{"code":-32601,"message":"method not found"}}"#],
            true,
        );
        let e = read_rate_limits(&refused, crate::CLIENT_NAME).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unsupported);
        assert_eq!(e.detail, "initialize: rpc error -32601");
    }

    // ---- stored login -----------------------------------------------------

    #[test]
    fn stored_login_reads_expiry_and_refresh_time_only() {
        let home = TempHome::new("login");
        assert_eq!(stored_login(&home.0), StoredLogin::default());

        // Nanosecond fraction, as the CLI writes it.
        home.auth(NOW + 3 * DAY, "2026-12-10T18:00:00.123456789Z");
        let login = stored_login(&home.0);
        assert!(login.file_found && login.has_tokens && !login.api_key_only);
        assert_eq!(login.expires_at, Some(NOW + 3 * DAY));
        assert_eq!(login.last_refresh, Some(1_796_925_600));
        assert!(!login.renewal_due(NOW));

        home.write("auth.json", r#"{"OPENAI_API_KEY":"sk-fake","tokens":null}"#);
        let login = stored_login(&home.0);
        assert!(login.file_found && !login.has_tokens && login.api_key_only);
        assert!(!login.renewal_due(NOW));

        home.write("auth.json", "{ broken");
        assert_eq!(stored_login(&home.0), StoredLogin::default());
    }

    #[test]
    fn renewal_gate_uses_expiry_not_the_age_of_the_login() {
        let fresh = StoredLogin {
            file_found: true,
            has_tokens: true,
            api_key_only: false,
            expires_at: Some(NOW + 3 * DAY),
            last_refresh: Some(NOW - 7 * DAY),
        };
        assert!(!fresh.renewal_due(NOW));
        for (expires_at, expected) in [
            (Some(NOW + 3 * 3600), None),
            (Some(NOW + 5 * MINUTE), None),
            (Some(NOW + 5 * MINUTE - 1), Some(RenewalReason::Expiring)),
            (Some(NOW + 1), Some(RenewalReason::Expiring)),
            (Some(NOW), Some(RenewalReason::Expired)),
            (Some(NOW - DAY), Some(RenewalReason::Expired)),
            (None, Some(RenewalReason::UnknownExpiry)),
        ] {
            let login = StoredLogin {
                expires_at,
                last_refresh: Some(NOW - 9 * DAY),
                ..fresh
            };
            assert_eq!(login.renewal_reason(NOW), expected);
            assert_eq!(login.renewal_due(NOW), expected.is_some());
        }
        assert!(!StoredLogin::default().renewal_due(NOW));
    }

    #[test]
    fn official_does_not_start_the_cli_when_it_would_renew_the_login() {
        let home = TempHome::new("guard");
        // A stand-in executable: it must never be started (it is empty).
        let fake_exe = home.write("bin/codex.exe", "");
        home.auth(NOW - 60, "2026-12-07T00:00:00Z");
        let mut account = AccountConfig::new("codex", Provider::Codex, "Codex", "Cx");
        account.exe = Some(fake_exe.to_string_lossy().into_owned());
        account.config_dir = Some(home.0.to_string_lossy().into_owned());

        let e = official(&account, &home.ctx()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Expired);

        home.auth(NOW + 60, "2026-12-07T00:00:00Z");
        let e = official(&account, &home.ctx()).unwrap_err();
        assert_eq!(e, FetchError::sign_in(FetchError::CODEX_RENEWAL_REQUIRED));

        home.write("auth.json", r#"{"tokens":{"access_token":"opaque"}}"#);
        let e = official(&account, &home.ctx()).unwrap_err();
        assert_eq!(e, FetchError::sign_in(FetchError::CODEX_EXPIRY_UNKNOWN));

        account.exe = Some(
            home.0
                .join("bin/missing.exe")
                .to_string_lossy()
                .into_owned(),
        );
        let e = official(&account, &home.ctx()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unsupported);
    }

    // ---- wham -------------------------------------------------------------

    #[test]
    fn wham_fixture_maps_to_the_same_weekly_window() {
        let body = fixture(WHAM)["response"].clone();
        let reading = reading_from_wham(&body, NOW).unwrap();
        assert_eq!(reading.source, SourceKind::Unofficial);
        assert_eq!(reading.method, "wham-usage");
        assert_eq!(reading.plan.as_deref(), Some("pro"));
        assert_eq!(reading.windows.len(), 1);
        let w = &reading.windows[0];
        assert_eq!(w.kind, WindowKind::Long);
        assert_eq!(w.label, "주간");
        assert_eq!(w.window_minutes, Some(10_080));
        assert_eq!(w.used, Some(0.35));
        assert_eq!(w.resets_at, Some(RESET));
        assert_eq!(w.scope, None);

        // Same account, same instant: official and unofficial agree.
        let official = reading_from_rate_limits(&app_server_result(), NOW).unwrap();
        assert_eq!(official.windows, reading.windows);
    }

    #[test]
    fn wham_extra_limits_become_scoped_pools() {
        let body = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 10, "limit_window_seconds": 18000, "reset_after_seconds": 600 },
                "secondary_window": { "used_percent": 20, "limit_window_seconds": 604800, "reset_at": RESET }
            },
            "code_review_rate_limit": {
                "primary_window": { "used_percent": 1, "limit_window_seconds": 604800, "reset_at": RESET },
                "secondary_window": null
            },
            "additional_rate_limits": [
                { "limit_name": "Spark", "metered_feature": "codex_spark",
                  "rate_limit": { "primary_window": { "used_percent": 70, "limit_window_seconds": 604800, "reset_at": RESET } } },
                "junk", null
            ]
        });
        let reading = reading_from_wham(&body, NOW).unwrap();
        let summary: Vec<(&str, Option<&str>, Option<f64>)> = reading
            .windows
            .iter()
            .map(|w| (w.label.as_str(), w.scope.as_deref(), w.used))
            .collect();
        assert_eq!(
            summary,
            [
                ("5시간", None, Some(0.10)),
                ("주간", None, Some(0.20)),
                ("코드 리뷰 주간", Some("code_review"), Some(0.01)),
                ("Spark 주간", Some("codex_spark"), Some(0.70)),
            ]
        );
        assert_eq!(
            reading.windows[0].resets_at,
            Some(NOW + 600),
            "from reset_after_seconds"
        );
    }

    #[test]
    fn wham_statuses_are_classified_without_quoting_the_body() {
        let body = br#"{"detail":"account someone@example.com is blocked"}"#;
        let class = |status, json| {
            let e = reading_from_wham_reply(status, json, body, NOW).unwrap_err();
            assert!(!e.detail.contains("someone"), "{}", e.detail);
            e.class
        };
        assert_eq!(class(401, true), FetchErrorClass::Expired);
        assert_eq!(class(429, true), FetchErrorClass::RateLimited);
        assert_eq!(class(403, false), FetchErrorClass::Unsupported);
        assert_eq!(class(302, false), FetchErrorClass::Unknown);
        assert_eq!(class(503, false), FetchErrorClass::Network);
        assert_eq!(class(418, true), FetchErrorClass::Unknown);
        assert_eq!(
            class(200, false),
            FetchErrorClass::Parse,
            "an HTML challenge page"
        );
        assert_eq!(
            class(200, true),
            FetchErrorClass::Parse,
            "JSON without rate_limit"
        );
        let e = reading_from_wham_reply(200, true, b"<html>", NOW).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Parse);

        let ok = fixture(WHAM)["response"].to_string();
        let reading = reading_from_wham_reply(200, true, ok.as_bytes(), NOW).unwrap();
        assert_eq!(reading.windows[0].used, Some(0.35));
    }

    #[test]
    fn expired_token_is_refused_before_any_request() {
        let home = TempHome::new("expired");
        for claims in ["{}", r#"{"exp":0}"#, r#"{"exp":915148800}"#] {
            let jwt = util::fake_jwt(claims);
            std::fs::write(
                home.0.join("auth.json"),
                serde_json::json!({"tokens":{"access_token":jwt}}).to_string(),
            )
            .unwrap();
            assert_eq!(
                wham_usage(&home.0, &home.ctx(), &no_network)
                    .unwrap_err()
                    .class,
                FetchErrorClass::Expired
            );
        }
        home.auth(NOW + 30, "2026-12-10T18:00:00Z"); // inside the safety margin
        let e = wham_usage(&home.0, &home.ctx(), &no_network).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Expired);

        home.auth(NOW - DAY, "2026-12-01T00:00:00Z");
        // Through the public entry point too, with no rollout to fall back on.
        let e = unofficial_with(&home.0, &home.ctx(), &no_network).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Expired);
    }

    #[test]
    fn missing_or_token_less_login_is_sign_in_without_a_request() {
        let home = TempHome::new("signedout");
        let e = wham_usage(&home.0, &home.ctx(), &no_network).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::SignIn);

        home.write("auth.json", r#"{"OPENAI_API_KEY":"sk-fake","tokens":null}"#);
        let e = wham_usage(&home.0, &home.ctx(), &no_network).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::SignIn);
        assert!(!e.detail.contains("sk-fake"));

        home.write(
            "auth.json",
            r#"{"tokens":{"access_token":"bad token\r\nX: y"}}"#,
        );
        let e = wham_usage(&home.0, &home.ctx(), &no_network).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::SignIn);
    }

    #[test]
    fn a_valid_token_goes_to_the_transport_exactly_once() {
        use std::cell::Cell;
        let home = TempHome::new("valid");
        home.auth(NOW + 3 * DAY, "2026-12-10T18:00:00Z");
        let calls = Cell::new(0);
        let body = fixture(WHAM)["response"].to_string();
        let transport = |c: &WhamCredentials, _: &Ctx| {
            calls.set(calls.get() + 1);
            assert_eq!(c.account_id.as_deref(), Some("fake-account"));
            assert_eq!(util::jwt_exp(&c.access_token), Some(NOW + 3 * DAY));
            Ok(WhamReply {
                status: 200,
                is_json: true,
                body: body.clone().into_bytes(),
            })
        };
        let reading = unofficial_with(&home.0, &home.ctx(), &transport).unwrap();
        assert_eq!(reading.method, "wham-usage");
        assert_eq!(reading.as_of, NOW);
        assert_eq!(calls.get(), 1);
    }

    // ---- rollout ----------------------------------------------------------

    /// The fixture is pretty-printed; a real rollout line is compact.
    fn rollout_line(used: u32, timestamp: &str) -> String {
        let mut event = fixture(ROLLOUT);
        event.as_object_mut().unwrap().remove("_comment");
        event["timestamp"] = json!(timestamp);
        event["payload"]["rate_limits"]["primary"]["used_percent"] = json!(used);
        event.to_string()
    }

    #[test]
    fn rollout_fixture_maps_with_the_event_time_as_as_of() {
        let line = rollout_line(25, "2026-12-16T10:00:00.123Z");
        assert!(contains(line.as_bytes(), b"\"rate_limits\":{"));
        let event = parse_rollout_line(&line).unwrap();
        assert_eq!(event.at, Some(1_797_415_200));
        let reading = reading_from_rollout(&event.rate_limits, event.at.unwrap()).unwrap();
        assert_eq!(reading.source, SourceKind::Unofficial);
        assert_eq!(reading.method, "rollout");
        assert_eq!(reading.plan.as_deref(), Some("pro"));
        assert_eq!(reading.as_of, 1_797_415_200, "the event's time, not now");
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
                Some(RESET)
            )
        );
    }

    #[test]
    fn other_rollout_lines_are_ignored() {
        assert_eq!(parse_rollout_line(""), None);
        assert_eq!(parse_rollout_line("{ partial"), None);
        assert_eq!(
            parse_rollout_line(
                r#"{"type":"response_item","payload":{"type":"token_count","rate_limits":{}}}"#
            ),
            None
        );
        assert_eq!(
            parse_rollout_line(
                r#"{"type":"event_msg","payload":{"type":"agent_message","rate_limits":{}}}"#
            ),
            None
        );
        assert_eq!(
            parse_rollout_line(
                r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":null}}"#
            ),
            None
        );
        let no_time = parse_rollout_line(
            r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":null}}}"#,
        )
        .unwrap();
        assert_eq!(no_time.at, None);
        assert_eq!(
            reading_from_rollout(&no_time.rate_limits, NOW)
                .unwrap_err()
                .class,
            FetchErrorClass::Unsupported
        );
    }

    #[test]
    fn the_last_event_of_a_file_wins_and_partial_lines_are_skipped() {
        let mut text = String::new();
        text.push_str(&rollout_line(1, "2026-12-15T00:00:00Z"));
        text.push('\n');
        text.push_str("{\"type\":\"event_msg\",\"payload\":{\"type\":\"agent_message\"}}\n");
        text.push_str(&rollout_line(4, "2026-12-16T00:00:00Z"));
        text.push('\n');
        // A token_count without limits, then a line still being written.
        text.push_str("{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"rate_limits\":null}}\n");
        text.push_str(
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"rate_limits\":{\"prim",
        );
        let event =
            last_rollout_event(&mut Cursor::new(&text), text.len() as u64, u64::MAX, None).unwrap();
        assert_eq!(event.rate_limits["primary"]["used_percent"], 4);
        assert_eq!(
            last_rollout_event(&mut Cursor::new("nothing\n"), 8, u64::MAX, None),
            None
        );
    }

    #[test]
    fn rollout_scrape_picks_the_newest_event_among_recent_files() {
        let home = TempHome::new("rollout");
        let e = rollout_usage(&home.0, None).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unsupported);

        // Date folders say nothing about recency; the event time decides.
        home.write(
            "sessions/2026/10/05/rollout-2026-10-05T10-00-00-aaaa.jsonl",
            &format!("{}\n", rollout_line(4, "2026-12-16T10:00:00.123Z")),
        );
        home.write(
            "sessions/2026/12/14/rollout-2026-12-14T10-00-00-bbbb.jsonl",
            &format!("{}\n", rollout_line(2, "2026-12-14T08:00:00Z")),
        );
        home.write(
            "sessions/2026/12/15/rollout-2026-12-15T10-00-00-cccc.jsonl",
            "{\"type\":\"session_meta\"}\n",
        );
        home.write(
            "sessions/2026/12/01/rollout-2026-12-01T10-00-00-dddd.jsonl.zst",
            "compressed, never opened",
        );
        home.write(
            "sessions/2026/12/15/notes.jsonl",
            &rollout_line(99, "2026-12-17T00:00:00Z"),
        );

        let reading = rollout_usage(&home.0, None).unwrap();
        assert_eq!(reading.windows[0].used, Some(0.04));
        assert_eq!(reading.as_of, 1_797_415_200);
    }

    #[test]
    fn local_fallback_uses_the_profile_and_only_dated_samples() {
        let home = TempHome::new("local-fallback");
        let ctx = home.ctx();
        let mut account = AccountConfig::new("codex", Provider::Codex, "Codex", "Cx");
        account.config_dir = Some(home.0.to_string_lossy().into_owned());
        let path = "sessions/2026/12/17/rollout-test.jsonl";
        let mut undated = fixture(ROLLOUT);
        undated.as_object_mut().unwrap().remove("timestamp");
        let invalid = [
            rollout_line(70, "2026-12-17T17:05:01Z"),
            rollout_line(80, "unknown"),
            undated.to_string(),
        ]
        .join("\n");
        home.write(path, &invalid);
        assert!(local_usage(&account, &ctx).is_err());
        assert!(
            rollout_usage(&home.0, None).is_ok(),
            "explicit unofficial mode still permits mtime"
        );

        let valid = rollout_line(9, "2026-12-17T16:30:00Z");
        home.write(path, &format!("{valid}\n{invalid}"));
        let reading = local_usage(&account, &ctx).unwrap();
        assert_eq!(reading.method, METHOD_ROLLOUT);
        assert_eq!(reading.as_of, NOW - 30 * MINUTE);
        assert_eq!(reading.windows[0].used, Some(0.09));

        account.config_dir = None;
        assert!(local_usage(&account, &ctx).is_err());
    }

    #[test]
    fn unofficial_falls_back_to_the_rollout_log_but_not_after_429() {
        let home = TempHome::new("fallback");
        home.write(
            "sessions/2026/12/16/rollout-2026-12-16T19-00-00-aaaa.jsonl",
            &format!("{}\n", rollout_line(25, "2026-12-16T10:00:00.123Z")),
        );

        // Expired token: no request, the log answers.
        home.auth(NOW - DAY, "2026-12-01T00:00:00Z");
        let reading = unofficial_with(&home.0, &home.ctx(), &no_network).unwrap();
        assert_eq!(reading.method, "rollout");
        assert_eq!(reading.as_of, 1_797_415_200);

        // Valid token, transport failure: the log answers.
        home.auth(NOW + 3 * DAY, "2026-12-10T18:00:00Z");
        let offline = |_: &WhamCredentials, _: &Ctx| Err(HttpError::Connect);
        let reading = unofficial_with(&home.0, &home.ctx(), &offline).unwrap();
        assert_eq!(reading.method, "rollout");

        // HTTP 429: reported as it is.
        let limited = |_: &WhamCredentials, _: &Ctx| {
            Ok(WhamReply {
                status: 429,
                is_json: true,
                body: b"{}".to_vec(),
            })
        };
        let e = unofficial_with(&home.0, &home.ctx(), &limited).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::RateLimited);
    }

    fn print_result(result: &Result<Reading, FetchError>) {
        match result {
            Ok(reading) => println!("{}", serde_json::to_string_pretty(reading).unwrap()),
            Err(error) => println!("error: {error}"),
        }
    }

    /// Zero network, zero processes: this machine's rollout logs.
    /// `cargo test -p burndeck-collect -- --ignored codex_rollout_live --nocapture`
    #[test]
    #[ignore = "reads this machine's Codex rollout logs"]
    fn codex_rollout_live() {
        let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-live-test"));
        let started = Instant::now();
        let result = rollout_usage(&default_home(&ctx), None);
        println!("rollout scrape took {} ms", started.elapsed().as_millis());
        print_result(&result);
        if let Ok(reading) = &result {
            println!("value is {} h old", (ctx.now - reading.as_of) / 3_600);
        }
    }

    /// ONE request to the unofficial endpoint with the stored token (never
    /// refreshed; refused without a request when it is expired). Mind the
    /// testing rules in README.md: this is not for routine runs.
    /// `cargo test -p burndeck-collect -- --ignored codex_wham_live --nocapture`
    #[test]
    #[ignore = "one live call to an unofficial endpoint"]
    fn codex_wham_live() {
        let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-live-test"));
        let started = Instant::now();
        let result = wham_usage(&default_home(&ctx), &ctx, &send_wham);
        println!("wham/usage took {} ms", started.elapsed().as_millis());
        print_result(&result);
    }

    #[test]
    fn home_comes_from_the_account_then_the_environment() {
        let ctx = Ctx::new(NOW, "data", r"C:\Users\someone", |k| {
            (k == "CODEX_HOME").then(|| r"D:\codex-home".to_string())
        });
        let mut account = AccountConfig::new("codex", Provider::Codex, "Codex", "Cx");
        assert_eq!(codex_home(&account, &ctx), PathBuf::from(r"D:\codex-home"));
        account.config_dir = Some(r"~\.codex-work".into());
        assert_eq!(
            codex_home(&account, &ctx),
            PathBuf::from(r"C:\Users\someone\.codex-work")
        );
        let plain = Ctx::new(NOW, "data", r"C:\Users\someone", |_| None);
        account.config_dir = None;
        assert_eq!(
            codex_home(&account, &plain),
            PathBuf::from(r"C:\Users\someone\.codex")
        );
        assert_eq!(account.source, SourcePref::Official);
    }
}
