//! Grok (xAI Grok CLI, the plan's usage pool).
//!
//! Ported from the verified probes in `probes/grok/` (see `NOTES.md` there
//! for what was observed and what is an assumption).
//!
//! | path | how | `Reading::method` |
//! |---|---|---|
//! | official 1 | `grok usage --json`, the documented command | `usage-cli` |
//! | official 2 | `grok agent stdio` (ACP, JSON-RPC over stdio): `initialize`, then `_x.ai/billing` | `acp-billing` |
//! | unofficial 1 | `GET https://cli-chat-proxy.grok.com/v1/billing?format=credits` with the stored access token | `billing-http` |
//! | unofficial 2 | newest `billing: fetched credits config` line of `logs/unified.jsonl` | `cli-log` |
//!
//! What is verified on the probe machine (grok 1.0.112, "shell route"):
//! official 2 and both unofficial paths. `grok usage --json` exits 1 there
//! by design; its success shape is known from third-party captures only.
//! The ACP method name `_x.ai/billing` is not in the bundled documentation
//! (the protocol and `grok agent stdio` are).
//!
//! The quota is one pool per billing period.
//! The server omits fields that are zero: a valid period without
//! `creditUsagePercent` is 0 % used.
//!
//! `AccountConfig::config_dir`, when set, is the account's `GROK_HOME`.
//!
//! Every child gets `GROK_DISABLE_AUTOUPDATER=1`: without it the stdio
//! agent runs its background updater and rewrites the user's `config.toml`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use burndeck_core::config::AccountConfig;
use burndeck_core::model::{
    FetchError, FetchErrorClass, Provider, Reading, SourceKind, UsageWindow,
};
use burndeck_core::normalize::{self, FIVE_HOURS_MIN, MONTH_MIN, WEEK_MIN};
use burndeck_core::time::{EpochSecs, DAY, MINUTE};
use serde::de::IgnoredAny;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::codex::{classify_rpc_error, is_response_to, window_label};
use crate::http::{self, HttpError};
use crate::proc::{self, Cmd, ProcError, Session, SessionError};
use crate::util::{self, ReadError};
use crate::{detect, exe, Ctx};

pub const METHOD_USAGE_CLI: &str = "usage-cli";
pub const METHOD_ACP: &str = "acp-billing";
pub const METHOD_HTTP: &str = "billing-http";
pub const METHOD_LOG: &str = "cli-log";

/// The only host the stored access token is ever sent to.
const BILLING_HOST: &str = "cli-chat-proxy.grok.com";
const BILLING_PATH: &str = "/v1/billing?format=credits";
/// Issuer of the CLI's own login entry in `auth.json`.
const ISSUER: &str = "https://auth.x.ai";
/// The ACP extension method that answers with the credits config.
const ACP_BILLING_METHOD: &str = "_x.ai/billing";
/// The log line the CLI writes whenever it fetched billing itself.
const BILLING_LOG_MSG: &str = "billing: fetched credits config";

/// `grok usage --json` (measured: 110 to 310 ms).
const CLI_USAGE_TIMEOUT: Duration = Duration::from_secs(15);
const CLI_STDOUT_CAP: usize = 128 * 1024;
/// Hard limit for one `grok agent stdio` run (measured: 0.7 to 0.9 s for
/// both answers).
const ACP_TIMEOUT: Duration = Duration::from_secs(15);
/// Patience for each of the two answers.
const ACP_STEP_TIMEOUT: Duration = Duration::from_secs(8);
/// After closing stdin the agent needs about 0.7 s to exit by itself
/// (measured once); whatever is left after this is killed.
const ACP_EXIT_GRACE: Duration = Duration::from_millis(1_500);

/// How long "`grok usage --json` cannot report here" is remembered for one
/// CLI build before the command is tried again.
const ROUTE_RETRY_AFTER_SECS: i64 = DAY;

/// The CLI renews its login this long before the access token expires
/// (observed: about 5 minutes before the end of the 6 hour lifetime).
const CLI_RENEWAL_MARGIN_SECS: i64 = 10 * MINUTE;

const LOG_MAX_SCAN: u64 = 16 * 1024 * 1024;

/// A weekly period is recognised within this many minutes of seven days.
const WEEK_TOLERANCE_MIN: u32 = 720;

/// The Grok home of an account: `config_dir`, else `GROK_HOME`, else
/// `~/.grok`.
pub fn grok_home(account: &AccountConfig, ctx: &Ctx) -> PathBuf {
    match account
        .config_dir
        .as_deref()
        .filter(|d| !d.trim().is_empty())
    {
        Some(dir) => ctx.expand_path(dir),
        None => detect::grok_home(ctx),
    }
}

// ---------------------------------------------------------------------------
// stored login (auth.json) and installed version, read-only

/// Only the access token, issuer and timestamp are needed for expiry checks.
#[derive(Deserialize)]
struct AuthEntry {
    key: Option<String>,
    expires_at: Option<Value>,
    oidc_issuer: Option<Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AuthSlot {
    Entry(AuthEntry),
    Other(IgnoredAny),
}

type AuthFile = BTreeMap<String, AuthSlot>;

/// Is this the CLI's own OIDC login? A `cursor::session` entry (Grok Build
/// 2.x) is not one: the billing endpoint rejects that token.
fn is_oidc_entry(name: &str, entry: &AuthEntry) -> bool {
    !name.starts_with("cursor::")
        && (name.starts_with(&format!("{ISSUER}::"))
            || entry.oidc_issuer.as_ref().and_then(Value::as_str) == Some(ISSUER))
}

/// Non-secret facts about the login stored in a Grok home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoredLogin {
    /// `auth.json` exists and was readable.
    pub file_found: bool,
    /// It holds the CLI's own OIDC login.
    pub has_oidc_login: bool,
    /// It holds some other login (a `cursor::session` of Grok Build 2.x).
    pub has_other_login: bool,
    /// Earliest expiry established from both the JWT and the login file.
    pub expires_at: Option<EpochSecs>,
}

impl StoredLogin {
    pub fn any_login(&self) -> bool {
        self.has_oidc_login || self.has_other_login
    }

    /// True when starting the agent now would probably make the CLI renew
    /// its login: the access token is expired or about to be.
    pub fn renewal_due(&self, now: EpochSecs) -> bool {
        self.any_login()
            && self
                .expires_at
                .is_none_or(|t| t.saturating_sub(now) < CLI_RENEWAL_MARGIN_SECS)
    }
}

fn token_expiry(key: &str, stored: Option<&Value>) -> Option<EpochSecs> {
    let exp = util::jwt_exp(key)?;
    match stored {
        None => Some(exp),
        Some(value) => Some(exp.min(normalize::epoch_from_json(value)?)),
    }
}

/// Read only the facts needed for the renewal guard. No token is returned.
pub fn stored_login(home: &Path) -> StoredLogin {
    let Ok(file) =
        util::read_json_capped::<AuthFile>(&home.join("auth.json"), util::MAX_SMALL_FILE)
    else {
        return StoredLogin::default();
    };
    let mut login = StoredLogin {
        file_found: true,
        ..StoredLogin::default()
    };
    for (name, slot) in &file {
        let AuthSlot::Entry(entry) = slot else {
            continue;
        };
        let Some(key) = entry.key.as_deref().filter(|k| !k.is_empty()) else {
            continue;
        };
        if is_oidc_entry(name, entry) {
            let expiry = token_expiry(key, entry.expires_at.as_ref());
            login.expires_at = if login.has_oidc_login {
                login.expires_at.min(expiry)
            } else {
                expiry
            };
            login.has_oidc_login = true;
        } else {
            login.has_other_login = true;
        }
    }
    login
}

#[derive(Deserialize)]
struct VersionFile {
    version: Option<Value>,
}

/// The installed CLI version from `<home>/version.json` (no process is
/// started). `None` when the file is missing or the value is not a plain
/// version string.
pub fn installed_version(home: &Path) -> Option<String> {
    let file =
        util::read_json_capped::<VersionFile>(&home.join("version.json"), util::MAX_SMALL_FILE)
            .ok()?;
    let version = file.version?.as_str()?.trim().to_string();
    let plain = !version.is_empty()
        && version.len() <= 40
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'));
    plain.then_some(version)
}

// ---------------------------------------------------------------------------
// child processes

/// Where the CLI of one account lives.
struct Install<'a> {
    exe: &'a Path,
    home: &'a Path,
    /// The home comes from the account's `config_dir` and must be handed
    /// to the child (otherwise the child finds it the way we did).
    home_is_explicit: bool,
}

impl Install<'_> {
    /// Is the executable the managed install of this home, the one
    /// `version.json` describes?
    fn is_managed(&self) -> bool {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        self.exe
            .parent()
            .is_some_and(|dir| norm(dir) == norm(&self.home.join("bin")))
    }

    /// What identifies the CLI build for [`RouteMemo`]: the installed
    /// version, else the size and time of the executable.
    fn build_id(&self) -> String {
        if self.is_managed() {
            if let Some(version) = installed_version(self.home) {
                return version;
            }
        }
        match std::fs::metadata(self.exe) {
            Ok(meta) => format!(
                "{}@{}",
                meta.len(),
                meta.modified().ok().and_then(util::epoch_of).unwrap_or(0)
            ),
            Err(_) => "unknown".to_string(),
        }
    }

    /// The command every Grok child starts from.
    ///
    /// - `GROK_DISABLE_AUTOUPDATER=1` (documented): a widget poll must
    ///   never be what updates the CLI or rewrites its `config.toml`;
    /// - `GROK_MAXIMUM_VERSION` pinned to the installed version (documented,
    ///   tighten-only), as a second guard, for the managed install only;
    /// - API-key variables removed, so that the CLI reports the plan login.
    fn base_cmd(&self, ctx: &Ctx) -> Cmd {
        let mut cmd = Cmd::new(self.exe)
            .in_group(&ctx.children)
            .cwd(ctx.neutral_cwd())
            .env_remove("XAI_API_KEY")
            .env_remove("GROK_API_KEY")
            .env("GROK_DISABLE_AUTOUPDATER", "1");
        if self.home_is_explicit {
            cmd = cmd.env("GROK_HOME", self.home.to_string_lossy());
        }
        if self.is_managed() && ctx.env("GROK_MAXIMUM_VERSION").is_none() {
            if let Some(version) = installed_version(self.home) {
                cmd = cmd.env("GROK_MAXIMUM_VERSION", version);
            }
        }
        cmd
    }
}

/// Remembers, per CLI build, that `grok usage --json` cannot report the
/// plan on this install (the "shell route"), so that the command is not
/// started on every poll. In memory only; forgotten when the build
/// changes, after a day, and when burndeck restarts.
pub struct RouteMemo {
    entries: Mutex<Vec<MemoEntry>>,
}

struct MemoEntry {
    exe: PathBuf,
    build: String,
    at: EpochSecs,
}

impl RouteMemo {
    pub const fn new() -> Self {
        RouteMemo {
            entries: Mutex::new(Vec::new()),
        }
    }

    /// Should `grok usage --json` be skipped for this build right now?
    pub fn is_remembered(&self, exe: &Path, build: &str, now: EpochSecs) -> bool {
        let Ok(entries) = self.entries.lock() else {
            return false;
        };
        entries.iter().any(|e| {
            e.exe == exe
                && e.build == build
                && now >= e.at
                && now.saturating_sub(e.at) < ROUTE_RETRY_AFTER_SECS
        })
    }

    pub fn remember(&self, exe: &Path, build: &str, now: EpochSecs) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|e| e.exe != exe);
            entries.push(MemoEntry {
                exe: exe.to_path_buf(),
                build: build.to_string(),
                at: now,
            });
        }
    }

    pub fn forget(&self, exe: &Path) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|e| e.exe != exe);
        }
    }
}

impl Default for RouteMemo {
    fn default() -> Self {
        RouteMemo::new()
    }
}

static ROUTE_MEMO: RouteMemo = RouteMemo::new();

// ---------------------------------------------------------------------------
// official

/// Official collector: `grok usage --json`, and where that command cannot
/// report the plan (remembered per CLI build), one `_x.ai/billing` request
/// through a freshly started `grok agent stdio`, which is stopped again
/// right away.
///
/// The CLI does all authentication itself; this code reads the expiry time
/// of the stored login and nothing else of it. Because an agent started
/// with an expired login would renew it, the agent is not started then,
/// unless the account sets `active_refresh = true`.
pub fn official(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let Some(found) = exe::find(Provider::Grok, account.exe.as_deref(), ctx) else {
        return Err(FetchError::unsupported("grok executable not found"));
    };
    let home = grok_home(account, ctx);
    let install = Install {
        exe: &found.path,
        home: &home,
        home_is_explicit: account.config_dir.is_some(),
    };
    official_with(
        &install,
        account.active_refresh(),
        ctx,
        &ROUTE_MEMO,
        &proc::run,
        &|cmd, client_name| acp_billing(cmd, client_name).0,
    )
}

fn official_with(
    install: &Install,
    active_refresh: bool,
    ctx: &Ctx,
    memo: &RouteMemo,
    run_cli: &dyn Fn(&Cmd) -> Result<proc::Output, ProcError>,
    run_acp: &dyn Fn(&Cmd, &str) -> Result<Value, FetchError>,
) -> Result<Reading, FetchError> {
    let not_found = || FetchError::unsupported("grok executable not found");
    let login = stored_login(install.home);
    if !active_refresh && login.renewal_due(ctx.now) {
        return Err(FetchError::expired(
            "stored Grok login is due for renewal; run grok once",
        ));
    }
    let build = install.build_id();

    // Step 1: the documented command.
    let mut first: Option<FetchError> = None;
    if !memo.is_remembered(install.exe, &build, ctx.now) {
        let cmd = install
            .base_cmd(ctx)
            .args(["usage", "--json"])
            .timeout(CLI_USAGE_TIMEOUT)
            .stdout_cap(CLI_STDOUT_CAP);
        let out = run_cli(&cmd).map_err(|e| match e {
            ProcError::NotFound => not_found(),
            other => other.to_fetch_error(),
        })?;
        match classify_cli_usage(
            out.exit_code,
            out.timed_out,
            &out.stdout_text(),
            &out.stderr_text(),
            ctx.now,
        ) {
            CliUsage::Reading(reading) => {
                memo.forget(install.exe);
                return Ok(reading);
            }
            CliUsage::NotAvailable(error) => {
                memo.remember(install.exe, &build, ctx.now);
                first = Some(error);
            }
            CliUsage::Failed {
                error,
                fall_through: false,
            } => return Err(error),
            CliUsage::Failed { error, .. } => {
                if error.class == FetchErrorClass::RateLimited {
                    ctx.note_limit();
                }
                first = Some(error)
            }
        }
    }

    // Step 2: the agent. Not without a login, and not when starting it
    // would make the CLI renew one.
    if !login.any_login() {
        return Err(FetchError::sign_in("no stored Grok login; run grok login"));
    }
    let cmd = install
        .base_cmd(ctx)
        .args(["agent", "stdio"])
        .timeout(ACP_TIMEOUT);
    match run_acp(&cmd, &ctx.client_name) {
        Ok(result) => reading_from_acp_result(&result, ctx.now),
        Err(error) => Err(match first {
            // "The agent does not know the method" says less than a real
            // failure of the documented command.
            Some(first)
                if error.class == FetchErrorClass::Unsupported
                    && first.class != FetchErrorClass::Unsupported =>
            {
                first
            }
            _ => error,
        }),
    }
}

/// What one run of `grok usage --json` means.
#[derive(Debug, Clone, PartialEq)]
pub enum CliUsage {
    /// The command reported the plan's usage.
    Reading(Reading),
    /// The command cannot report the plan on this install, by design.
    /// Worth remembering for the CLI build; the next path is tried.
    NotAvailable(FetchError),
    /// Anything else. `fall_through` says whether the next path may still
    /// answer.
    Failed {
        error: FetchError,
        fall_through: bool,
    },
}

/// Exit state and output of `grok usage --json` → outcome. Pure.
///
/// Observed: exit 1 with the "shell route" sentence. The other sentences
/// come from the bundled user guide and were never produced on the probe
/// machine. The CLI's text is used for classification only.
pub fn classify_cli_usage(
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: &str,
    stderr: &str,
    now: EpochSecs,
) -> CliUsage {
    let failed = |error, fall_through| CliUsage::Failed {
        error,
        fall_through,
    };
    if timed_out {
        return failed(FetchError::network("grok usage timed out"), true);
    }
    let text = format!("{stderr}\n{stdout}")
        .to_lowercase()
        .replace('\u{2019}', "'");
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));

    if exit_code == Some(0) {
        if has(&["managed by your team"]) {
            return failed(
                FetchError::unsupported("usage limits are managed by the team"),
                false,
            );
        }
        return match util::first_json(stdout)
            .ok_or_else(|| FetchError::parse("grok usage printed no JSON"))
            .and_then(|doc| reading_from_usage_json(&doc, now))
        {
            Ok(reading) => CliUsage::Reading(reading),
            Err(error) => failed(error, true),
        };
    }
    if has(&[
        "can't show your plan's usage here yet",
        "run /usage inside grok",
    ]) {
        return CliUsage::NotAvailable(FetchError::unsupported(
            "grok usage cannot report plan usage on this CLI build",
        ));
    }
    if has(&["can't report usage yet"]) {
        return CliUsage::NotAvailable(FetchError::unsupported(
            "grok background service too old to report usage",
        ));
    }
    if has(&[
        "not signed in",
        "not logged in",
        "sign in",
        "log in",
        "login",
    ]) {
        return failed(FetchError::sign_in("grok is not signed in"), false);
    }
    let detail = match exit_code {
        Some(code) => format!("grok usage failed (exit {code})"),
        None => "grok usage failed".to_string(),
    };
    failed(FetchError::unknown(detail), true)
}

/// A number given as a number, a numeric string or `{ "val": n }`.
fn number(value: Option<&Value>) -> Option<f64> {
    let n = match value? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        Value::Object(map) => return number(map.get("val")),
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn period_minutes(period: &str) -> Option<u32> {
    match period.to_ascii_lowercase().as_str() {
        "hourly" => Some(60),
        "5h" => Some(FIVE_HOURS_MIN),
        "daily" => Some(1_440),
        "weekly" => Some(WEEK_MIN),
        "monthly" => Some(MONTH_MIN),
        _ => None,
    }
}

/// The JSON of `grok usage --json` → reading. Pure.
///
/// Shape from third-party captures of Grok Build 2.0.x, never seen on the
/// probe machine: `{ status: "ok", plan, period: "weekly", usedPercent,
/// resetsAt, payAsYouGo, partialFailure: null }`. Anything that is not
/// clearly a complete answer is a parse error, so that the next path runs.
pub fn reading_from_usage_json(doc: &Value, as_of: EpochSecs) -> Result<Reading, FetchError> {
    if text(doc, "status") != Some("ok") {
        return Err(FetchError::parse("grok usage status is not ok"));
    }
    if doc.get("partialFailure").is_some_and(|v| !v.is_null()) {
        return Err(FetchError::parse("grok usage reported a partial failure"));
    }
    let used = number(doc.get("usedPercent"))
        .filter(|p| (0.0..=100.0).contains(p))
        .ok_or_else(|| FetchError::parse("grok usage has no usable usedPercent"))?;
    let minutes = text(doc, "period").and_then(period_minutes);
    let window = UsageWindow::from_percent(window_label(minutes), minutes, used)
        .with_resets_at_opt(doc.get("resetsAt").and_then(normalize::epoch_from_json));
    let mut reading =
        Reading::new(SourceKind::Official, METHOD_USAGE_CLI, as_of).with_window(window);
    if let Some(plan) = text(doc, "plan") {
        reading = reading.with_plan(plan);
    }
    Ok(reading)
}

// ---------------------------------------------------------------------------
// official 2: ACP over `grok agent stdio`

/// ACP `initialize`, as verified by the probe (nothing is offered to the
/// agent: no file access, no terminal).
pub fn acp_initialize_request(id: u64, client_name: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false
            },
            "clientInfo": { "name": client_name, "version": crate::CLIENT_VERSION }
        }
    })
}

/// The billing request.
pub fn acp_billing_request(id: u64) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": ACP_BILLING_METHOD, "params": {} })
}

/// How one agent run went (timings for diagnostics; nothing from the
/// agent's output).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AcpTrace {
    /// Time until the answer to `initialize`.
    pub initialize: Option<Duration>,
    /// Time from the billing request to its answer.
    pub billing: Option<Duration>,
    /// The agent exited by itself after its stdin was closed.
    pub exited_by_itself: bool,
    /// Whole run, including the shutdown.
    pub total: Duration,
}

/// Start the agent, ask for billing once, stop the agent. Returns the
/// `result` of the billing request.
///
/// `authenticate` is never called: the agent uses its cached login by
/// itself, and this code never touches the token.
pub fn acp_billing(cmd: &Cmd, client_name: &str) -> (Result<Value, FetchError>, AcpTrace) {
    let started = Instant::now();
    let mut trace = AcpTrace::default();
    let mut session = match Session::spawn(cmd) {
        Ok(session) => session,
        Err(ProcError::NotFound) => {
            return (
                Err(FetchError::unsupported("grok executable not found")),
                trace,
            )
        }
        Err(other) => return (Err(other.to_fetch_error()), trace),
    };
    let outcome = acp_exchange(&mut session, client_name, &mut trace);
    // Closing stdin asks the agent to exit; whatever is left after the
    // grace period is killed with its whole tree. It is never kept alive
    // between polls (about 70 MB).
    trace.exited_by_itself = session.finish(ACP_EXIT_GRACE).graceful;
    trace.total = started.elapsed();
    (outcome, trace)
}

/// Wait for the answer to request `id`. Requests the agent sends to us are
/// refused (nothing is implemented here), so that it never waits for us.
fn acp_await(session: &mut Session, id: u64, deadline: Instant) -> Result<Value, SessionError> {
    loop {
        let line = session.read_line(deadline)?;
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if is_response_to(&message, id) {
            return Ok(message);
        }
        if message.get("method").is_some() {
            if let Some(request_id) = message.get("id").filter(|v| !v.is_null()) {
                session.send_json(&json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": { "code": -32601, "message": "Method not found" }
                }))?;
            }
        }
    }
}

fn acp_exchange(
    session: &mut Session,
    client_name: &str,
    trace: &mut AcpTrace,
) -> Result<Value, FetchError> {
    let hard_deadline = session.hard_deadline();
    let step_deadline = || (Instant::now() + ACP_STEP_TIMEOUT).min(hard_deadline);
    let failure = |session: &Session, step: &str, error: SessionError| match error {
        SessionError::Timeout => FetchError::network(format!("grok agent {step} timed out")),
        SessionError::Closed => {
            // The agent is gone; what it said on the way out is used for
            // classification only.
            let class = classify_acp_error(None, &session.stderr_tail());
            FetchError::new(class, format!("grok agent exited during {step}"))
        }
    };

    let started = Instant::now();
    let deadline = step_deadline();
    let init = session
        .send_json(&acp_initialize_request(1, client_name))
        .and_then(|()| acp_await(session, 1, deadline))
        .map_err(|e| failure(session, "initialize", e))?;
    trace.initialize = Some(started.elapsed());
    if let Some(error) = init.get("error") {
        return Err(acp_error("initialize", error));
    }

    let asked = Instant::now();
    let deadline = step_deadline();
    let reply = session
        .send_json(&acp_billing_request(2))
        .and_then(|()| acp_await(session, 2, deadline))
        .map_err(|e| failure(session, "billing", e))?;
    trace.billing = Some(asked.elapsed());
    if let Some(error) = reply.get("error") {
        return Err(acp_error("billing", error));
    }
    match reply.get("result") {
        Some(result) if result.is_object() => Ok(result.clone()),
        _ => Err(FetchError::parse("billing result is not an object")),
    }
}

/// A JSON-RPC error of the agent as a fetch error. The agent's message is
/// used for classification only; the detail is the step and the code.
fn acp_error(step: &str, error: &Value) -> FetchError {
    let code = error.get("code").and_then(Value::as_i64);
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    let class = classify_acp_error(code, message);
    let detail = match code {
        Some(code) => format!("{step}: rpc error {code}"),
        None => format!("{step}: rpc error"),
    };
    FetchError::new(class, detail)
}

/// Map an agent error (JSON-RPC code and message, or what the agent wrote
/// before it died) to an error class.
///
/// None of these was observed: the probe never saw the agent fail. `-32601`
/// is what a CLI build without the billing method answers by the JSON-RPC
/// rules; the phrases are the probe's guesses plus the Codex list.
pub fn classify_acp_error(code: Option<i64>, message: &str) -> FetchErrorClass {
    if code == Some(-32601) {
        return FetchErrorClass::Unsupported;
    }
    let class = classify_rpc_error(code, message);
    if class != FetchErrorClass::Unknown {
        return class;
    }
    let m = message.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
    if has(&[
        "auth",
        "sign in",
        "signed in",
        "signed out",
        "log in",
        "login",
        "credential",
    ]) {
        return FetchErrorClass::SignIn;
    }
    if has(&["rate limit", "rate_limit"]) {
        return FetchErrorClass::RateLimited;
    }
    FetchErrorClass::Unknown
}

/// `result` of `_x.ai/billing` → reading. Pure.
pub fn reading_from_acp_result(result: &Value, as_of: EpochSecs) -> Result<Reading, FetchError> {
    let config = result
        .get("config")
        .filter(|c| c.is_object())
        .ok_or_else(|| FetchError::parse("billing result has no config"))?;
    let plan = text(result, "subscription_tier").or_else(|| text(result, "subscriptionTier"));
    reading_from_credits_config(config, plan, SourceKind::Official, METHOD_ACP, as_of)
}

// ---------------------------------------------------------------------------
// the credits config (ACP result, HTTP body and log line share it)

/// The length of a billing period in minutes: from its two ends, else from
/// its type name.
fn credits_period_minutes(
    start: Option<EpochSecs>,
    end: EpochSecs,
    kind: Option<&str>,
) -> Option<u32> {
    let measured = start
        .map(|start| (end.saturating_sub(start) + MINUTE / 2) / MINUTE)
        .filter(|m| *m >= 1)
        .and_then(|m| u32::try_from(m).ok());
    let named = kind.map(str::to_ascii_uppercase).and_then(|k| {
        if k.contains("WEEKLY") {
            Some(WEEK_MIN)
        } else if k.contains("MONTHLY") {
            Some(MONTH_MIN)
        } else {
            None
        }
    });
    match measured {
        // Core recognises a week by its exact length only.
        Some(m) if m.abs_diff(WEEK_MIN) <= WEEK_TOLERANCE_MIN => Some(WEEK_MIN),
        Some(m) => Some(m),
        None => named,
    }
}

/// The "credits config" object → reading. Pure.
///
/// - One window: the current period, classified by its length
///   (`currentPeriod.end - start`; the type name is only the fallback).
/// - `creditUsagePercent` missing = 0 % (the server omits zero values;
///   observed in the CLI's own log). Present but unreadable = no number.
/// - `productUsage` (HTTP only) adds one scoped window per product: the
///   product's share of the same pool, not a pool of its own.
pub fn reading_from_credits_config(
    config: &Value,
    plan: Option<&str>,
    source: SourceKind,
    method: &str,
    as_of: EpochSecs,
) -> Result<Reading, FetchError> {
    let period = config.get("currentPeriod").filter(|p| p.is_object());
    let instant = |inner: &str, outer: &str| {
        period
            .and_then(|p| p.get(inner))
            .and_then(normalize::epoch_from_json)
            .or_else(|| config.get(outer).and_then(normalize::epoch_from_json))
    };
    let end = instant("end", "billingPeriodEnd")
        .ok_or_else(|| FetchError::parse("billing config has no period end"))?;
    let start = instant("start", "billingPeriodStart");
    let minutes = credits_period_minutes(start, end, period.and_then(|p| text(p, "type")));

    let window = |percent: Option<&Value>| {
        let mut window = UsageWindow::new(window_label(minutes), minutes).with_resets_at(end);
        match percent {
            None | Some(Value::Null) => window = window.with_used_percent(0.0),
            Some(value) => {
                if let Some(p) = number(Some(value)) {
                    window = window.with_used_percent(p);
                }
            }
        }
        window
    };

    let mut reading =
        Reading::new(source, method, as_of).with_window(window(config.get("creditUsagePercent")));
    if let Some(plan) = plan {
        reading = reading.with_plan(plan);
    }
    for product in config
        .get("productUsage")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) =
            text(product, "product").filter(|s| burndeck_core::model::safe_metadata(s))
        else {
            continue;
        };
        let scope: String = name
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .take(32)
            .collect();
        if scope.is_empty() {
            continue;
        }
        let mut w = window(product.get("usagePercent")).with_scope(scope);
        w.label = burndeck_core::model::safe_label(format!("{name} {}", w.label));
        reading.windows.push(w);
    }
    Ok(reading)
}

// ---------------------------------------------------------------------------
// unofficial: the billing endpoint, then the CLI's log

/// Unofficial collector: the billing endpoint the CLI itself calls, and
/// when that gives nothing, the newest billing line of the CLI's log
/// (dated by that line).
///
/// After an HTTP 429 the log is not consulted: the caller must see the
/// rate limit so that it skips the next cycle.
pub fn unofficial(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    let home = grok_home(account, ctx);
    unofficial_with(&home, ctx, &send_billing)
}

fn unofficial_with(
    home: &Path,
    ctx: &Ctx,
    transport: &dyn Fn(&BillingCredentials, &Ctx) -> Result<BillingReply, HttpError>,
) -> Result<Reading, FetchError> {
    let first = billing_http(home, ctx, transport);
    match &first {
        Ok(reading) if reading.is_usable() => return first,
        Err(error) if error.class == FetchErrorClass::RateLimited => return first,
        _ => {}
    }
    if ctx.children.cancelled() {
        return first;
    }
    match log_usage(home) {
        Ok(reading) if reading.is_usable() => Ok(reading),
        _ => first,
    }
}

/// What the request needs. Holds the token: no `Debug`, never stored.
struct BillingCredentials {
    access_token: String,
}

/// What the transport hands back.
struct BillingReply {
    status: u16,
    is_json: bool,
    body: Vec<u8>,
}

/// Read the stored login for the request. An expired token, and one whose
/// expiry cannot be told, is refused here, before any request exists. The
/// token is never refreshed: xAI refresh tokens are single-use, renewing
/// one here would sign the CLI out.
fn billing_credentials(home: &Path, now: EpochSecs) -> Result<BillingCredentials, FetchError> {
    let file = util::read_json_capped::<AuthFile>(&home.join("auth.json"), util::MAX_SMALL_FILE)
        .map_err(|e| match e {
            ReadError::Missing => FetchError::sign_in("no stored Grok login"),
            other => FetchError::sign_in(format!("stored Grok login: {}", other.phrase())),
        })?;
    let mut other_login = false;
    let mut best: Option<(Option<EpochSecs>, String)> = None;
    for (name, slot) in file {
        let AuthSlot::Entry(entry) = slot else {
            continue;
        };
        if !is_oidc_entry(&name, &entry) {
            other_login |= entry.key.is_some_and(|k| !k.is_empty());
            continue;
        }
        let Some(key) = entry.key.filter(|k| !k.is_empty()) else {
            continue;
        };
        let expiry = token_expiry(&key, entry.expires_at.as_ref());
        if best.as_ref().is_none_or(|(t, _)| expiry > *t) {
            best = Some((expiry, key));
        }
    }
    let Some((expiry, access_token)) = best else {
        return Err(if other_login {
            FetchError::unsupported("stored Grok login is not one this endpoint accepts")
        } else {
            FetchError::sign_in("no Grok login in the stored credentials")
        });
    };
    // A header value must be plain printable ASCII.
    if !access_token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(FetchError::sign_in("stored access token is malformed"));
    }
    if expiry.is_none_or(|t| util::is_expired(t, now)) {
        return Err(FetchError::expired(
            "stored access token expired; run grok once",
        ));
    }
    Ok(BillingCredentials { access_token })
}

fn billing_http(
    home: &Path,
    ctx: &Ctx,
    transport: &dyn Fn(&BillingCredentials, &Ctx) -> Result<BillingReply, HttpError>,
) -> Result<Reading, FetchError> {
    let credentials = billing_credentials(home, ctx.now)?;
    let reply = transport(&credentials, ctx).map_err(HttpError::to_fetch_error)?;
    drop(credentials);
    let mut reading =
        reading_from_billing_reply(reply.status, reply.is_json, &reply.body, ctx.now)?;
    if reading.plan.is_none() {
        // The endpoint does not name the plan; the CLI's own log does
        // (local, free).
        reading.plan = newest_log_entry_of(home)
            .and_then(|entry| entry.plan)
            .filter(|p| burndeck_core::model::safe_metadata(p));
    }
    Ok(reading)
}

/// The one real request: fixed host, no redirect, no retry.
fn send_billing(credentials: &BillingCredentials, ctx: &Ctx) -> Result<BillingReply, HttpError> {
    let bearer = format!("Bearer {}", credentials.access_token);
    let response = http::Request::get(BILLING_HOST, BILLING_PATH)
        .user_agent(http::default_user_agent(&ctx.client_name))
        .header("Authorization", &bearer)
        .header("x-xai-token-auth", "xai-grok-cli")
        .header("Accept", "application/json")
        .send_in(&ctx.children)?;
    Ok(BillingReply {
        status: response.status,
        is_json: response.is_json(),
        body: response.body,
    })
}

/// Status and body of the billing endpoint → reading or classified error.
/// Pure. Only HTTP 200 was observed; the other statuses are the probe's
/// mapping.
pub fn reading_from_billing_reply(
    status: u16,
    is_json: bool,
    body: &[u8],
    now: EpochSecs,
) -> Result<Reading, FetchError> {
    match status {
        200 => {}
        401 => return Err(FetchError::expired("HTTP 401; run grok once")),
        403 => return Err(FetchError::sign_in("HTTP 403")),
        426 => return Err(FetchError::unsupported("HTTP 426; client too old")),
        429 => return Err(FetchError::rate_limited("HTTP 429")),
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
    if !body.is_object() {
        return Err(FetchError::parse("response is not a JSON object"));
    }
    let config = body
        .get("config")
        .filter(|c| c.is_object())
        .unwrap_or(&body);
    let plan = text(&body, "subscriptionTier")
        .or_else(|| text(&body, "subscription_tier"))
        .or_else(|| text(config, "subscriptionTier"));
    reading_from_credits_config(config, plan, SourceKind::Unofficial, METHOD_HTTP, now)
}

// ---------------------------------------------------------------------------
// unofficial, last resort: the CLI's log

/// One `billing: fetched credits config` line of `unified.jsonl`.
#[derive(Debug, Clone, PartialEq)]
pub struct BillingLogEntry {
    /// The line's own timestamp.
    pub at: EpochSecs,
    /// Its `ctx.config` object.
    pub config: Value,
    /// Its `ctx.subscriptionTier`.
    pub plan: Option<String>,
}

#[derive(Deserialize)]
struct LogLine {
    ts: Option<Value>,
    msg: Option<String>,
    ctx: Option<Value>,
}

/// Parse one log line. `Some` only for a dated billing line that carries a
/// config object. Pure.
pub fn parse_log_line(line: &str) -> Option<BillingLogEntry> {
    let parsed: LogLine = serde_json::from_str(line.trim()).ok()?;
    if parsed.msg.as_deref() != Some(BILLING_LOG_MSG) {
        return None;
    }
    let ctx = parsed.ctx?;
    let config = ctx.get("config").filter(|c| c.is_object())?.clone();
    Some(BillingLogEntry {
        at: parsed.ts.as_ref().and_then(normalize::epoch_from_json)?,
        plan: text(&ctx, "subscriptionTier")
            .or_else(|| text(&ctx, "subscription_tier"))
            .map(str::to_string),
        config,
    })
}

/// A log entry → reading dated by the entry. Pure. The values are passed
/// on as logged; core decides what a period that has ended since shows.
pub fn reading_from_log_entry(entry: &BillingLogEntry) -> Result<Reading, FetchError> {
    reading_from_credits_config(
        &entry.config,
        entry.plan.as_deref(),
        SourceKind::Unofficial,
        METHOD_LOG,
        entry.at,
    )
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The newest billing line of a log (tail scan). The CLI appends to the
/// file while we read; a line still being written simply fails to parse.
fn newest_log_entry(
    file: &mut (impl Read + Seek),
    size: u64,
    max_scan: u64,
) -> Option<BillingLogEntry> {
    let mut found = None;
    util::scan_lines_backward(file, size, max_scan, &mut |line| {
        if !contains(line, BILLING_LOG_MSG.as_bytes()) {
            return false;
        }
        found = std::str::from_utf8(line).ok().and_then(parse_log_line);
        found.is_some()
    });
    found
}

fn log_path(home: &Path) -> PathBuf {
    home.join("logs").join("unified.jsonl")
}

fn newest_log_entry_of(home: &Path) -> Option<BillingLogEntry> {
    let mut file = File::open(log_path(home)).ok()?;
    let size = file.metadata().ok()?.len();
    newest_log_entry(&mut file, size, LOG_MAX_SCAN)
}

/// The newest billing line of the CLI's log as a reading. Zero network,
/// zero token access. The value is only as fresh as the last time the CLI
/// itself fetched billing (start of the TUI, `/usage`, an agent request).
fn log_usage(home: &Path) -> Result<Reading, FetchError> {
    if !log_path(home).is_file() {
        return Err(FetchError::unsupported("no Grok CLI log"));
    }
    let entry = newest_log_entry_of(home)
        .ok_or_else(|| FetchError::unsupported("no billing line in the Grok CLI log"))?;
    reading_from_log_entry(&entry)
}

#[cfg(test)]
mod tests;
