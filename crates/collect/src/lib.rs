//! Provider collectors for burndeck.
//!
//! One call, [`fetch_account`], turns an [`AccountConfig`] into a
//! `Result<Reading, FetchError>`. Everything provider-specific lives in one
//! module per provider ([`claude`], [`codex`], [`grok`], [`antigravity`]),
//! each exposing two functions with the [`CollectFn`] signature: `official`
//! and `unofficial`. The shared infrastructure is [`proc`] (child processes),
//! [`exe`] (finding a CLI), [`http`] (WinHTTP GET), [`util`] (bounded file
//! reads, token expiry) and [`detect`] (what is installed and logged in).
//!
//! Rules every collector follows (see `README.md` next to this crate):
//!
//! - read-only towards every CLI: no token refresh, no login / logout, no
//!   write under a CLI's own folders;
//! - a token is only ever held in memory and sent to its issuer's fixed
//!   HTTPS host; it never reaches a log, a file or a [`FetchError`] detail;
//! - an expired token gives [`FetchError::expired`] without a network call;
//! - a child process has no console window, a hard timeout and is killed as
//!   a whole tree.
//!
//! [`login`] is a separate, explicit user action. No collector invokes it.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod detect;
pub mod exe;
pub mod grok;
pub mod http;
pub mod login;
pub mod proc;
pub mod util;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use burndeck_core::config::{self, AccountConfig};
use burndeck_core::model::{
    FetchError, FetchErrorClass, Provider, Reading, SourceKind, SourcePref,
};
use burndeck_core::time::EpochSecs;

/// The name announced to vendors (JSON-RPC `clientInfo`, `User-Agent`).
/// Deliberately not the project name.
pub const CLIENT_NAME: &str = "usage-widget";

/// The version announced next to [`CLIENT_NAME`].
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Environment lookup used by the collectors. Injected so that tests can
/// point a collector at a temporary home.
pub type EnvFn = dyn Fn(&str) -> Option<String> + Send + Sync;

/// Everything a collector needs from the outside world.
#[derive(Clone)]
pub struct Ctx {
    /// "Now" for this fetch. Used for expiry checks and as `as_of` of a
    /// reading that was just fetched live.
    pub now: EpochSecs,
    /// burndeck's own data directory (`%LOCALAPPDATA%\burndeck`), where the
    /// app keeps snapshots. Collectors may read it; the only thing under a
    /// user's profile a collector may ever write to.
    pub data_dir: PathBuf,
    /// The user's home directory (`%USERPROFILE%`).
    pub home: PathBuf,
    /// Client name sent to vendors. Defaults to [`CLIENT_NAME`].
    pub client_name: String,
    /// Cancelling a context stops only child jobs associated with it.
    pub children: proc::Children,
    env: Arc<EnvFn>,
    limited: Arc<std::sync::atomic::AtomicBool>,
}

impl core::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Paths hold the user name; keep them out of debug output.
        f.debug_struct("Ctx")
            .field("now", &self.now)
            .field("client_name", &self.client_name)
            .finish_non_exhaustive()
    }
}

impl Ctx {
    /// A context over an explicit environment lookup.
    pub fn new(
        now: EpochSecs,
        data_dir: impl Into<PathBuf>,
        home: impl Into<PathBuf>,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Ctx {
            now,
            data_dir: data_dir.into(),
            home: home.into(),
            client_name: CLIENT_NAME.to_string(),
            children: proc::Children::default(),
            env: Arc::new(env),
            limited: Default::default(),
        }
    }

    /// The context of the running process: the system clock, the process
    /// environment and `%USERPROFILE%` as home.
    pub fn from_system(data_dir: impl Into<PathBuf>) -> Self {
        let env = |key: &str| std::env::var(key).ok();
        let home = env("USERPROFILE")
            .or_else(|| env("HOME"))
            .map(PathBuf::from)
            .unwrap_or_default();
        Ctx::new(util::now_epoch(), data_dir, home, env)
    }

    pub fn with_now(mut self, now: EpochSecs) -> Self {
        self.now = now;
        self
    }

    pub fn with_client_name(mut self, name: impl Into<String>) -> Self {
        self.client_name = name.into();
        self
    }

    /// An environment variable. Empty values count as unset.
    pub fn env(&self, key: &str) -> Option<String> {
        (self.env)(key).filter(|v| !v.trim().is_empty())
    }

    /// Expand a path from the config (`~`, `%NAME%`) against this context.
    /// `~` is this context's [`home`](Self::home).
    pub fn expand_path(&self, raw: &str) -> PathBuf {
        let home = self.home.to_string_lossy().into_owned();
        let lookup = |key: &str| {
            if key.eq_ignore_ascii_case("USERPROFILE") && !home.is_empty() {
                Some(home.clone())
            } else {
                self.env(key)
            }
        };
        PathBuf::from(config::expand_path(raw, &lookup))
    }

    /// Local cache key. Normalize expanded paths without reading login files.
    /// Claude's default and explicit default folder use different state files.
    pub fn fingerprint(&self, a: &AccountConfig) -> u64 {
        let home = match a.provider {
            Provider::Claude => claude::state_file(a, self),
            Provider::Codex => codex::codex_home(a, self),
            Provider::Grok => grok::grok_home(a, self),
            Provider::Gemini => self.home.clone(),
        };
        let exe = exe::find(a.provider, a.exe.as_deref(), self)
            .map(|f| f.path)
            .or_else(|| a.exe.as_deref().map(|s| self.expand_path(s.trim())));
        let key = format!(
            "{}\0{}\0{}",
            a.provider.as_str(),
            path_key(&home),
            exe.as_deref().map(path_key).unwrap_or_default()
        );
        config::stable_hash(key.as_bytes())
    }

    fn note_limit(&self) {
        self.limited
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// A path for display: the home prefix becomes `~`, so that no user name
    /// ends up in a report.
    pub fn display_path(&self, path: &Path) -> String {
        let text = path.to_string_lossy();
        let home = self.home.to_string_lossy();
        let home = home.trim_end_matches(['/', '\\']);
        if !home.is_empty() && text.is_char_boundary(home.len()) {
            let (head, tail) = text.split_at(home.len());
            if head.eq_ignore_ascii_case(home) && (tail.is_empty() || tail.starts_with(['/', '\\']))
            {
                return format!("~{tail}");
            }
        }
        text.into_owned()
    }

    /// A directory that is safe to start a child process in: burndeck's own
    /// data directory when it exists, else the system temp directory. Never
    /// the directory burndeck happened to be started from (a CLI may treat
    /// that as a project).
    pub fn neutral_cwd(&self) -> PathBuf {
        if self.data_dir.is_dir() {
            self.data_dir.clone()
        } else {
            std::env::temp_dir()
        }
    }
}

pub fn path_key(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_owned())
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

/// Signature of every collector entry point.
pub type CollectFn = fn(&AccountConfig, &Ctx) -> Result<Reading, FetchError>;

/// The two collectors of one provider.
#[derive(Clone, Copy)]
pub struct Collector {
    pub provider: Provider,
    /// The provider's documented path. Tried first.
    pub official: CollectFn,
    /// An undocumented endpoint or file. Only called when the account's
    /// `source` allows it.
    pub unofficial: CollectFn,
}

impl Collector {
    pub fn get(&self, kind: SourceKind) -> CollectFn {
        match kind {
            SourceKind::Official => self.official,
            SourceKind::Unofficial => self.unofficial,
        }
    }
}

/// The registry: which module serves which provider.
pub fn collector(provider: Provider) -> Collector {
    match provider {
        Provider::Claude => Collector {
            provider,
            official: claude::official,
            unofficial: claude::unofficial,
        },
        Provider::Codex => Collector {
            provider,
            official: codex::official,
            unofficial: codex::unofficial,
        },
        Provider::Gemini => Collector {
            provider,
            official: antigravity::official,
            unofficial: antigravity::unofficial,
        },
        Provider::Grok => Collector {
            provider,
            official: grok::official,
            unofficial: grok::unofficial,
        },
    }
}

/// Fetch one account once.
///
/// - An account that is not polled (`enabled = false` or `manual = true`)
///   is never fetched: the result is an `unsupported` error and no collector
///   runs. Callers normally skip such accounts instead of calling this.
/// - The collectors run in the order of `account.source`
///   ([`burndeck_core::model::SourcePref::order`]): official first, and the
///   unofficial one only when the preference names it.
/// - With `official-then-unofficial` the second collector runs only when
///   the first failed or returned a reading without any usage number.
/// - With the default Codex settings an unsuccessful official lookup can
///   still return a dated local snapshot. This never calls the WHAM endpoint.
///
/// If nothing is usable, a rate limit takes precedence, then a reading without
/// numbers if a collector returned one (it carries the plan and does not
/// erase stored values), else the first error that is not `unsupported`,
/// else the first error.
pub fn fetch_account(account: &AccountConfig, ctx: &Ctx) -> Result<Reading, FetchError> {
    fetch_with(&collector(account.provider), account, ctx)
}

/// [`fetch_account`] over an explicit collector pair (tests, experiments).
pub fn fetch_with(
    collector: &Collector,
    account: &AccountConfig,
    ctx: &Ctx,
) -> Result<Reading, FetchError> {
    fetch_report(collector, account, ctx).result
}

/// A usable fallback can coexist with a rate limit on an attempted source.
pub struct FetchReport {
    pub result: Result<Reading, FetchError>,
    pub rate_limited: bool,
}

pub fn fetch_report(collector: &Collector, account: &AccountConfig, ctx: &Ctx) -> FetchReport {
    let local = Ctx {
        limited: Default::default(),
        ..ctx.clone()
    };
    let result = collect_sources(collector, account, &local);
    FetchReport {
        result,
        rate_limited: local.limited.load(std::sync::atomic::Ordering::Relaxed),
    }
}

fn collect_sources(
    collector: &Collector,
    account: &AccountConfig,
    ctx: &Ctx,
) -> Result<Reading, FetchError> {
    if !account.is_polled() {
        return Err(FetchError::unsupported("account is manual or disabled"));
    }
    let mut unusable: Option<Reading> = None;
    let mut errors: Vec<FetchError> = Vec::new();
    for &kind in account.source.order() {
        if ctx.children.cancelled() {
            return Err(FetchError::unknown("stopped"));
        }
        match (collector.get(kind))(account, ctx) {
            Ok(reading) if reading.is_usable() => return Ok(reading),
            Ok(reading) => {
                unusable.get_or_insert(reading);
            }
            Err(error) => {
                if error.class == FetchErrorClass::RateLimited {
                    ctx.note_limit();
                }
                errors.push(error)
            }
        }
    }
    // The explicitly selected unofficial path already checks the session
    // files. Never fall through to a second remote request by default.
    // note_limit() above still enforces backoff when a local reading succeeds.
    if account.provider == Provider::Codex
        && account.source == SourcePref::Official
        && account.local_fallback
        && !ctx.children.cancelled()
    {
        if let Ok(local) = codex::local_usage(account, ctx) {
            if local.is_usable() {
                return Ok(local);
            }
        }
    }
    if let Some(i) = errors
        .iter()
        .position(|e| e.class == FetchErrorClass::RateLimited)
    {
        return Err(errors.remove(i));
    }
    if let Some(reading) = unusable {
        return Ok(reading);
    }
    let pick = errors
        .iter()
        .position(|e| e.class != FetchErrorClass::Unsupported)
        .unwrap_or(0);
    match errors.into_iter().nth(pick) {
        Some(error) => Err(error),
        None => Err(FetchError::unknown("no collector ran")),
    }
}

/// Fetch every polled account of a config, in config order.
pub fn fetch_all<'a>(
    accounts: impl IntoIterator<Item = &'a AccountConfig>,
    ctx: &Ctx,
) -> Vec<(String, Result<Reading, FetchError>)> {
    accounts
        .into_iter()
        .filter(|a| a.is_polled())
        .map(|a| (a.id.clone(), fetch_account(a, ctx)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::model::UsageWindow;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static OFFICIAL_CALLS: AtomicUsize = AtomicUsize::new(0);
    static UNOFFICIAL_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn ctx() -> Ctx {
        Ctx::new(1_797_500_000, "data", "home", |_| None)
    }

    fn account(source: SourcePref) -> AccountConfig {
        let mut a = AccountConfig::new("codex", Provider::Codex, "Codex", "Cx");
        a.source = source;
        a
    }

    fn usable(kind: SourceKind) -> Reading {
        Reading::new(kind, "test", 1_797_500_000).with_window(UsageWindow::from_percent(
            "주간",
            Some(10_080),
            5.0,
        ))
    }

    fn ok_official(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        Ok(usable(SourceKind::Official))
    }
    fn ok_unofficial(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        Ok(usable(SourceKind::Unofficial))
    }
    fn empty_official(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        Ok(Reading::new(SourceKind::Official, "test", 1_797_500_000).with_plan("pro"))
    }
    fn signin(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        Err(FetchError::sign_in("signed out"))
    }
    fn unsupported(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        Err(FetchError::unsupported("no exe"))
    }
    fn expired(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        Err(FetchError::expired("token"))
    }
    fn counting_official(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        OFFICIAL_CALLS.fetch_add(1, Ordering::SeqCst);
        Err(FetchError::network("down"))
    }
    fn counting_unofficial(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
        UNOFFICIAL_CALLS.fetch_add(1, Ordering::SeqCst);
        Ok(usable(SourceKind::Unofficial))
    }

    fn pair(official: CollectFn, unofficial: CollectFn) -> Collector {
        Collector {
            provider: Provider::Codex,
            official,
            unofficial,
        }
    }

    #[test]
    fn codex_official_prefers_live_then_local_without_another_network_call() {
        let root = std::env::temp_dir().join(format!("bd-codex-local-{}", std::process::id()));
        let sessions = root.join("profile/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/codex.rollout.redacted.json"
        ))
        .unwrap();
        let sample = sessions.join("rollout-1.jsonl");
        std::fs::write(&sample, fixture.to_string()).unwrap();
        let mut a = account(SourcePref::Official);
        a.config_dir = Some(root.join("profile").to_string_lossy().into_owned());
        let never: CollectFn = |_, _| panic!("must not call the unofficial collector");
        let c = ctx();
        let live = fetch_with(&pair(ok_official, never), &a, &c).unwrap();
        assert_eq!(live.source, SourceKind::Official);
        for fallback in [unsupported as CollectFn, empty_official, expired] {
            let r = fetch_with(&pair(fallback, never), &a, &c).unwrap();
            assert_eq!(r.method, codex::METHOD_ROLLOUT);
            assert_eq!(r.source, SourceKind::Unofficial);
            assert_eq!(
                r.as_of,
                burndeck_core::parse_iso8601("2026-12-16T10:00:00Z").unwrap()
            );
        }
        let limited = fetch_report(
            &pair(|_, _| Err(FetchError::rate_limited("429")), never),
            &a,
            &c,
        );
        assert!(limited.rate_limited && limited.result.unwrap().is_usable());
        a.local_fallback = false;
        assert_eq!(
            fetch_with(&pair(expired, never), &a, &c).unwrap_err().class,
            FetchErrorClass::Expired
        );
        a.local_fallback = true;
        a.manual = true;
        assert!(fetch_with(&pair(never, never), &a, &c).is_err());
        a.manual = false;
        a.provider = Provider::Grok;
        assert!(fetch_with(&pair(unsupported, never), &a, &c).is_err());
        a.provider = Provider::Codex;
        std::fs::write(&sample, "invalid").unwrap();
        assert_eq!(
            fetch_with(&pair(expired, never), &a, &c).unwrap_err().class,
            FetchErrorClass::Expired
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rate_limit_survives_first_error_empty_and_successful_fallback() {
        let both = account(SourcePref::OfficialThenUnofficial);
        let limited: CollectFn = |_, _| Err(FetchError::rate_limited("429"));
        for f in [signin as CollectFn, empty_official] {
            let report = fetch_report(&pair(f, limited), &both, &ctx());
            assert!(report.rate_limited);
            assert_eq!(
                report.result.unwrap_err().class,
                FetchErrorClass::RateLimited
            );
        }
        let report = fetch_report(&pair(limited, ok_unofficial), &both, &ctx());
        assert!(report.rate_limited && report.result.unwrap().is_usable());
    }

    #[test]
    fn source_preference_decides_which_collectors_run() {
        let c = pair(counting_official, counting_unofficial);

        OFFICIAL_CALLS.store(0, Ordering::SeqCst);
        UNOFFICIAL_CALLS.store(0, Ordering::SeqCst);
        let r = fetch_with(&c, &account(SourcePref::Official), &ctx());
        assert_eq!(r.unwrap_err().class, FetchErrorClass::Network);
        assert_eq!(OFFICIAL_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(
            UNOFFICIAL_CALLS.load(Ordering::SeqCst),
            0,
            "the default preference must never reach the unofficial path"
        );

        let r = fetch_with(&c, &account(SourcePref::Unofficial), &ctx()).unwrap();
        assert_eq!(r.source, SourceKind::Unofficial);
        assert_eq!(OFFICIAL_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(UNOFFICIAL_CALLS.load(Ordering::SeqCst), 1);

        let r = fetch_with(&c, &account(SourcePref::OfficialThenUnofficial), &ctx()).unwrap();
        assert_eq!(r.source, SourceKind::Unofficial);
        assert_eq!(OFFICIAL_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(UNOFFICIAL_CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn fallback_only_when_official_fails_or_has_no_number() {
        let both = account(SourcePref::OfficialThenUnofficial);
        let r = fetch_with(&pair(ok_official, ok_unofficial), &both, &ctx()).unwrap();
        assert_eq!(r.source, SourceKind::Official);

        let r = fetch_with(&pair(empty_official, ok_unofficial), &both, &ctx()).unwrap();
        assert_eq!(r.source, SourceKind::Unofficial);

        // Nothing usable anywhere: the number-less reading wins over an error.
        let r = fetch_with(&pair(empty_official, signin), &both, &ctx()).unwrap();
        assert_eq!(r.source, SourceKind::Official);
        assert_eq!(r.plan.as_deref(), Some("pro"));
        assert!(!r.is_usable());
    }

    #[test]
    fn error_choice_prefers_the_first_that_is_not_unsupported() {
        let both = account(SourcePref::OfficialThenUnofficial);
        let e = fetch_with(&pair(signin, expired), &both, &ctx()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::SignIn);
        let e = fetch_with(&pair(unsupported, expired), &both, &ctx()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Expired);
        let e = fetch_with(&pair(unsupported, unsupported), &both, &ctx()).unwrap_err();
        assert_eq!(e.class, FetchErrorClass::Unsupported);
    }

    #[test]
    fn manual_and_disabled_accounts_are_never_fetched() {
        fn boom(_: &AccountConfig, _: &Ctx) -> Result<Reading, FetchError> {
            panic!("collector must not run");
        }
        let c = pair(boom, boom);
        let mut manual = account(SourcePref::OfficialThenUnofficial);
        manual.manual = true;
        let mut disabled = account(SourcePref::OfficialThenUnofficial);
        disabled.enabled = false;
        for a in [&manual, &disabled] {
            let e = fetch_with(&c, a, &ctx()).unwrap_err();
            assert_eq!(e.class, FetchErrorClass::Unsupported);
        }
        assert!(fetch_all([&manual, &disabled], &ctx()).is_empty());
    }

    #[test]
    fn registry_covers_every_provider() {
        for p in Provider::ALL {
            assert_eq!(collector(p).provider, p);
        }
    }

    #[test]
    fn display_path_hides_the_home_prefix() {
        let c = Ctx::new(0, "d", r"C:\Users\someone", |_| None);
        assert_eq!(
            c.display_path(Path::new(r"C:\Users\someone\.codex\auth.json")),
            r"~\.codex\auth.json"
        );
        assert_eq!(
            c.display_path(Path::new(r"c:\users\SOMEONE\x")),
            r"~\x",
            "the prefix is compared without regard to case"
        );
        assert_eq!(c.display_path(Path::new(r"C:\Users\someone")), "~");
        assert_eq!(
            c.display_path(Path::new(r"C:\Users\someone-else\x")),
            r"C:\Users\someone-else\x"
        );
        assert_eq!(
            c.display_path(Path::new(r"D:\tools\codex.exe")),
            r"D:\tools\codex.exe"
        );
    }

    #[test]
    fn display_path_handles_unrelated_unicode_folders() {
        let ctx = Ctx::new(0, "d", "home", |_| None);
        let path = Path::new("한글");
        assert_eq!(ctx.display_path(path), "한글");
    }

    #[test]
    fn expand_path_uses_the_context_home_and_env() {
        let c = Ctx::new(0, "d", r"C:\Users\someone", |k| {
            (k == "LOCALAPPDATA").then(|| r"C:\Users\someone\AppData\Local".to_string())
        });
        assert_eq!(
            c.expand_path(r"~\.claude-b"),
            PathBuf::from(r"C:\Users\someone\.claude-b")
        );
        assert_eq!(
            c.expand_path(r"%LOCALAPPDATA%\agy\bin\agy.exe"),
            PathBuf::from(r"C:\Users\someone\AppData\Local\agy\bin\agy.exe")
        );
        assert_eq!(
            c.expand_path(r"%USERPROFILE%\x"),
            PathBuf::from(r"C:\Users\someone\x")
        );
    }

    #[test]
    fn empty_environment_values_count_as_unset() {
        let c = Ctx::new(0, "d", "h", |k| {
            (k == "CODEX_HOME").then(|| "  ".to_string())
        });
        assert_eq!(c.env("CODEX_HOME"), None);
    }
}
