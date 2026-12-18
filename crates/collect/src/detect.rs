//! What is installed and logged in on this machine.
//!
//! No network, no CLI is started: only file and executable presence and
//! non-secret metadata (an expiry time, a plan name, a version). The
//! structs the credential files are read into name only non-secret fields
//! (a secret is merely noticed, as `serde::de::IgnoredAny`), so no token
//! outlives the parse; identities (e-mail, account or organisation ids,
//! the user name in a path) never enter a report.
//!
//! - [`detect`] → `Vec<Detected>` for `Config::default_for_detected`;
//! - [`doctor`] → [`DoctorReport`] for `burndeck doctor`.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use burndeck_core::config::Detected;
use burndeck_core::model::Provider;
use burndeck_core::normalize;
use burndeck_core::time::EpochSecs;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::core::{w, HSTRING};
use windows::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};

use crate::{codex, exe, util, Ctx};

/// Credential-manager entry the Antigravity CLI keeps its login in
/// (`probes/antigravity/NOTES.md`).
pub const AGY_CREDENTIAL_TARGET: &str = "gemini:antigravity";

/// Issuer of the Grok CLI's own login entry in `auth.json`.
const GROK_ISSUER: &str = "https://auth.x.ai";

/// The findings for every provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    pub generated_at: EpochSecs,
    /// One entry per provider, in `Provider::ALL` order.
    pub providers: Vec<ProviderReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderReport {
    pub provider: Provider,
    /// The CLI executable, with the home folder written as `~`.
    pub exe_path: Option<String>,
    /// How it was found: `path`, `shim` or `known`.
    pub exe_via: Option<String>,
    /// CLI version when it can be read without starting the CLI.
    pub version: Option<String>,
    /// At least one entry: the default login location, then any further
    /// config folders that were found (Claude).
    pub logins: Vec<LoginReport>,
    /// Korean remarks for the user.
    pub notes: Vec<String>,
}

impl ProviderReport {
    pub fn exe_found(&self) -> bool {
        self.exe_path.is_some()
    }

    pub fn logged_in(&self) -> bool {
        self.logins.iter().any(|l| l.present)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoginReport {
    /// `None` for the provider's default location, else the config folder
    /// in the form the config file takes it (`~\.claude-b`).
    pub config_dir: Option<String>,
    /// A stored login was found.
    pub present: bool,
    /// Expiry of the stored access token, when the store states it.
    pub token_expires_at: Option<EpochSecs>,
    /// `token_expires_at` has passed. Codex reports its safety margin separately.
    pub token_expired: Option<bool>,
    /// Plan name when the store states it in the clear.
    pub plan: Option<String>,
    /// Korean remarks for the user.
    pub notes: Vec<String>,
}

impl LoginReport {
    fn absent(config_dir: Option<String>) -> Self {
        LoginReport {
            config_dir,
            present: false,
            token_expires_at: None,
            token_expired: None,
            plan: None,
            notes: Vec::new(),
        }
    }

    fn with_expiry(mut self, expires_at: Option<EpochSecs>, now: EpochSecs) -> Self {
        self.token_expires_at = expires_at;
        self.token_expired = expires_at.map(|t| util::is_expired(t, now));
        if self.token_expired == Some(true) {
            self.notes
                .push("저장된 토큰이 만료되었습니다. CLI를 한 번 실행하면 갱신됩니다.".to_string());
        }
        self
    }
}

impl DoctorReport {
    pub fn provider(&self, provider: Provider) -> Option<&ProviderReport> {
        self.providers.iter().find(|p| p.provider == provider)
    }

    /// The logins that can become accounts, for
    /// `Config::default_for_detected`. Order: provider order, the default
    /// location before extra config folders.
    ///
    /// Gemini needs the `agy` executable as well as a login trace: without
    /// the CLI there is no way to read it.
    pub fn detected(&self) -> Vec<Detected> {
        let mut out = Vec::new();
        for report in &self.providers {
            if report.provider == Provider::Gemini && !report.exe_found() {
                continue;
            }
            for login in report.logins.iter().filter(|l| l.present) {
                let mut detected = Detected::new(report.provider);
                if let Some(dir) = &login.config_dir {
                    detected = detected.with_config_dir(dir.clone());
                }
                out.push(detected);
            }
        }
        out
    }
}

/// The system facts that are not plain files, so that tests can replace
/// them.
#[derive(Clone, Copy)]
pub struct Probes {
    /// Does a generic credential with this target name exist?
    pub credential_exists: fn(&str) -> bool,
    /// The file version of an executable (`2.1.346`), if it has one.
    pub file_version: fn(&Path) -> Option<String>,
}

impl Probes {
    pub const SYSTEM: Probes = Probes {
        credential_exists,
        file_version,
    };
}

/// The logins found on this machine.
pub fn detect(ctx: &Ctx) -> Vec<Detected> {
    doctor(ctx).detected()
}

/// Everything `burndeck doctor` reports.
pub fn doctor(ctx: &Ctx) -> DoctorReport {
    doctor_with(ctx, &Probes::SYSTEM)
}

pub fn doctor_with(ctx: &Ctx, probes: &Probes) -> DoctorReport {
    DoctorReport {
        generated_at: ctx.now,
        providers: Provider::ALL
            .into_iter()
            .map(|provider| match provider {
                Provider::Claude => claude_report(ctx, probes),
                Provider::Codex => codex_report(ctx),
                Provider::Gemini => gemini_report(ctx, probes),
                Provider::Grok => grok_report(ctx),
            })
            .collect(),
    }
}

fn base_report(provider: Provider, ctx: &Ctx) -> (ProviderReport, Option<PathBuf>) {
    let found = exe::find(provider, None, ctx);
    let mut report = ProviderReport {
        provider,
        exe_path: found.as_ref().map(|f| ctx.display_path(&f.path)),
        exe_via: found.as_ref().map(|f| f.via.as_str().to_string()),
        version: None,
        logins: Vec::new(),
        notes: Vec::new(),
    };
    if found.is_none() {
        report.notes.push(format!(
            "{} 실행 파일을 찾지 못했습니다. 설치돼 있다면 설정의 exe에 경로를 적어 주세요.",
            exe::spec(provider).name
        ));
    }
    (report, found.map(|f| f.path))
}

const NOT_LOGGED_IN: &str = "저장된 로그인이 없습니다.";

// ---------------------------------------------------------------------------
// Claude

#[derive(Deserialize)]
struct ClaudeCredentials {
    #[serde(default, rename = "claudeAiOauth")]
    oauth: Option<ClaudeOauth>,
}

#[derive(Deserialize)]
struct ClaudeOauth {
    #[serde(default, rename = "accessToken")]
    access_token: Option<IgnoredAny>,
    #[serde(default, rename = "expiresAt")]
    expires_at: Option<Value>,
    #[serde(default, rename = "subscriptionType")]
    subscription_type: Option<Value>,
    #[serde(default, rename = "rateLimitTier")]
    rate_limit_tier: Option<Value>,
}

fn claude_login(dir: &Path, config_dir: Option<String>, now: EpochSecs) -> LoginReport {
    let file = dir.join(".credentials.json");
    let Ok(credentials) = util::read_json_capped::<ClaudeCredentials>(&file, util::MAX_SMALL_FILE)
    else {
        let mut login = LoginReport::absent(config_dir);
        login.notes.push(NOT_LOGGED_IN.to_string());
        return login;
    };
    let Some(oauth) = credentials.oauth.filter(|o| o.access_token.is_some()) else {
        let mut login = LoginReport::absent(config_dir);
        login.notes.push(NOT_LOGGED_IN.to_string());
        return login;
    };
    let mut login = LoginReport::absent(config_dir);
    login.present = true;
    login.plan = crate::claude::plan_label(
        oauth.subscription_type.as_ref().and_then(Value::as_str),
        oauth.rate_limit_tier.as_ref().and_then(Value::as_str),
    );
    login.with_expiry(
        oauth
            .expires_at
            .as_ref()
            .and_then(normalize::epoch_from_json),
        now,
    )
}

/// Config folders next to the default one: `~\.claude-b`, `~\.claude_work`
/// (the layout `probes/claude-official/NOTES.md` proposes for further
/// accounts), plus `CLAUDE_CONFIG_DIR` when it is set.
fn claude_extra_dirs(ctx: &Ctx) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(&ctx.home) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if (name.starts_with(".claude-") || name.starts_with(".claude_"))
                && entry.path().join(".credentials.json").is_file()
            {
                dirs.push(entry.path());
            }
        }
    }
    dirs.sort();
    if let Some(dir) = ctx.env("CLAUDE_CONFIG_DIR").map(PathBuf::from) {
        let default = ctx.home.join(".claude");
        let known = dirs.iter().chain([&default]).any(|d| same_path(d, &dir));
        if !known && dir.join(".credentials.json").is_file() {
            dirs.push(dir);
        }
    }
    dirs
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

fn claude_report(ctx: &Ctx, probes: &Probes) -> ProviderReport {
    let (mut report, exe_path) = base_report(Provider::Claude, ctx);
    report.version = exe_path.as_deref().and_then(probes.file_version);
    // The default account must be addressed without CLAUDE_CONFIG_DIR: the
    // CLI keeps a different state file when the variable names the default
    // folder (probes/claude-official/NOTES.md).
    report
        .logins
        .push(claude_login(&ctx.home.join(".claude"), None, ctx.now));
    for dir in claude_extra_dirs(ctx) {
        let shown = ctx.display_path(&dir);
        report.logins.push(claude_login(&dir, Some(shown), ctx.now));
    }
    if ctx.env("CLAUDE_CONFIG_DIR").is_some() {
        report.notes.push(
            "CLAUDE_CONFIG_DIR 환경 변수가 설정돼 있습니다. 기본 계정은 이 변수 없이 조회합니다."
                .to_string(),
        );
    }
    report
}

// ---------------------------------------------------------------------------
// Codex

/// `...\releases\0.177.3-x86_64-pc-windows-msvc\bin\codex.exe` → `0.177.3`.
/// The standalone install reaches the executable through two junctions,
/// so the real path is asked for first.
fn codex_version(exe_path: &Path) -> Option<String> {
    let real = fs::canonicalize(exe_path).ok()?;
    version_from_release_path(&real)
}

fn version_from_release_path(path: &Path) -> Option<String> {
    let mut parts = path.components().map(|c| c.as_os_str().to_string_lossy());
    parts.find(|p| p.eq_ignore_ascii_case("releases"))?;
    let release = parts.next()?;
    let version: String = release
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let version = version.trim_matches('.').to_string();
    (version.contains('.') && version.len() <= 20).then_some(version)
}

fn codex_report(ctx: &Ctx) -> ProviderReport {
    let (mut report, exe_path) = base_report(Provider::Codex, ctx);
    report.version = exe_path.as_deref().and_then(codex_version);

    let stored = codex::stored_login(&codex::default_home(ctx));
    let mut login = LoginReport::absent(None);
    login.present = stored.has_tokens;
    if stored.has_tokens {
        login.token_expires_at = stored.expires_at;
        login.token_expired = stored.expires_at.map(|t| t <= ctx.now);
        if let Some(reason) = stored.renewal_reason(ctx.now) {
            let note = match reason {
                codex::RenewalReason::Expired => "저장된 Codex 토큰이 만료되었습니다.",
                codex::RenewalReason::Expiring => "Codex 토큰 만료까지 5분이 채 남지 않았습니다.",
                codex::RenewalReason::UnknownExpiry => {
                    "Codex 토큰의 만료 시각을 확인할 수 없습니다."
                }
            };
            login.notes.push(format!(
                "{note} Codex에서 로그인을 갱신하거나 CLI 인증 갱신 허용(active_refresh)을 켜세요."
            ));
        }
    } else if stored.api_key_only {
        login
            .notes
            .push("API 키 로그인입니다. 플랜 한도는 ChatGPT 로그인에서만 조회됩니다.".to_string());
    } else {
        login.notes.push(NOT_LOGGED_IN.to_string());
    }
    report.logins.push(login);
    report
}

// ---------------------------------------------------------------------------
// Grok

#[derive(Deserialize)]
#[serde(untagged)]
enum GrokAuthEntry {
    Entry(GrokLogin),
    Other(IgnoredAny),
}

#[derive(Deserialize)]
struct GrokLogin {
    #[serde(default)]
    key: Option<IgnoredAny>,
    #[serde(default)]
    expires_at: Option<Value>,
    #[serde(default)]
    oidc_issuer: Option<Value>,
}

#[derive(Deserialize)]
struct GrokVersion {
    #[serde(default)]
    version: Option<Value>,
}

/// The Grok CLI's home: `GROK_HOME`, else `~/.grok`.
pub fn grok_home(ctx: &Ctx) -> PathBuf {
    match ctx.env("GROK_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => ctx.home.join(".grok"),
    }
}

fn grok_report(ctx: &Ctx) -> ProviderReport {
    let (mut report, _) = base_report(Provider::Grok, ctx);
    let home = grok_home(ctx);
    report.version =
        util::read_json_capped::<GrokVersion>(&home.join("version.json"), util::MAX_SMALL_FILE)
            .ok()
            .and_then(|v| v.version)
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty() && s.len() <= 40);

    let entries = util::read_json_capped::<BTreeMap<String, GrokAuthEntry>>(
        &home.join("auth.json"),
        util::MAX_SMALL_FILE,
    )
    .unwrap_or_default();
    // The CLI's own OIDC login. A `cursor::session` entry (Grok Build 2.x)
    // is not one.
    let expiries: Vec<Option<EpochSecs>> = entries
        .iter()
        .filter(|(name, _)| !name.starts_with("cursor::"))
        .filter_map(|(name, entry)| match entry {
            GrokAuthEntry::Entry(login) if login.key.is_some() => {
                let by_name = name.starts_with(&format!("{GROK_ISSUER}::"));
                let by_issuer =
                    login.oidc_issuer.as_ref().and_then(Value::as_str) == Some(GROK_ISSUER);
                (by_name || by_issuer).then(|| {
                    login
                        .expires_at
                        .as_ref()
                        .and_then(normalize::epoch_from_json)
                })
            }
            _ => None,
        })
        .collect();

    let mut login = LoginReport::absent(None);
    if expiries.is_empty() {
        login.notes.push(NOT_LOGGED_IN.to_string());
    } else {
        login.present = true;
        login = login.with_expiry(expiries.into_iter().flatten().max(), ctx.now);
    }
    report.logins.push(login);
    report
}

// ---------------------------------------------------------------------------
// Gemini (Antigravity CLI)

fn gemini_report(ctx: &Ctx, probes: &Probes) -> ProviderReport {
    let (mut report, _) = base_report(Provider::Gemini, ctx);
    let mut login = LoginReport::absent(None);
    login.present = (probes.credential_exists)(AGY_CREDENTIAL_TARGET);
    if login.present {
        login.notes.push(
            "자격 증명 관리자 항목이 있는지만 확인했습니다. 실제 로그인 상태는 조회할 때 알 수 있습니다."
                .to_string(),
        );
    } else {
        login.notes.push(NOT_LOGGED_IN.to_string());
    }
    report.logins.push(login);
    report
}

// ---------------------------------------------------------------------------
// system probes

/// True when a generic credential with this target name exists. The
/// credential is released at once; its secret is never looked at.
pub fn credential_exists(target: &str) -> bool {
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: the out pointer is valid; a returned buffer is freed with
    // CredFree and not used afterwards.
    unsafe {
        let found = CredReadW(
            &HSTRING::from(target),
            CRED_TYPE_GENERIC,
            0,
            &mut credential,
        )
        .is_ok();
        if !credential.is_null() {
            CredFree(credential.cast::<c_void>());
        }
        found
    }
}

/// The version resource of an executable as `a.b.c` (`a.b.c.d` when the
/// last part is not zero). `None` when the file has no version resource.
pub fn file_version(path: &Path) -> Option<String> {
    let name = HSTRING::from(path.as_os_str());
    // SAFETY: the buffer has the size the API asked for; the pointer
    // returned by VerQueryValueW points into that buffer and is read
    // before the buffer is dropped.
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        if size == 0 || size > 16 * 1024 * 1024 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, 0, size, data.as_mut_ptr().cast::<c_void>()).ok()?;
        let mut info: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let ok = VerQueryValueW(
            data.as_ptr().cast::<c_void>(),
            w!("\\"),
            &mut info,
            &mut len,
        );
        if !ok.as_bool() || info.is_null() || (len as usize) < size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let fixed = std::ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>());
        Some(format_version(fixed.dwFileVersionMS, fixed.dwFileVersionLS))
    }
}

fn format_version(ms: u32, ls: u32) -> String {
    let (a, b, c, d) = (ms >> 16, ms & 0xffff, ls >> 16, ls & 0xffff);
    if d == 0 {
        format!("{a}.{b}.{c}")
    } else {
        format!("{a}.{b}.{c}.{d}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burndeck_core::config::Config;
    use serde_json::json;

    const NOW: EpochSecs = 1_797_526_800; // 2026-12-17T17:00:00Z

    struct Machine {
        root: PathBuf,
    }

    impl Machine {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("bd-detect-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("home")).unwrap();
            Machine { root }
        }
        fn home(&self) -> PathBuf {
            self.root.join("home")
        }
        fn write(&self, rel: &str, content: &str) {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fn ctx(&self) -> Ctx {
            let local = self.root.join("local").to_string_lossy().into_owned();
            Ctx::new(NOW, self.root.join("data"), self.home(), move |k| {
                (k == "LOCALAPPDATA").then(|| local.clone())
            })
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    const NO_SYSTEM: Probes = Probes {
        credential_exists: |_| false,
        file_version: |_| None,
    };
    const WITH_AGY_LOGIN: Probes = Probes {
        credential_exists: |target| target == AGY_CREDENTIAL_TARGET,
        file_version: |_| Some("2.1.346".to_string()),
    };

    fn claude_credentials(expires_ms: i64) -> String {
        json!({
            "claudeAiOauth": {
                "accessToken": "fake-access", "refreshToken": "fake-refresh",
                "expiresAt": expires_ms,
                "scopes": ["user:inference"],
                "subscriptionType": "max", "rateLimitTier": "default_claude_max_5x",
                "accountUuid": "00000000-0000-0000-0000-000000000000"
            },
            "trustedDeviceToken": "fake-device"
        })
        .to_string()
    }

    #[test]
    fn an_empty_machine_has_no_logins_and_says_so() {
        let m = Machine::new("empty");
        let report = doctor_with(&m.ctx(), &NO_SYSTEM);
        assert_eq!(report.generated_at, NOW);
        assert_eq!(report.providers.len(), 4);
        for p in &report.providers {
            assert!(!p.exe_found(), "{:?}", p.provider);
            assert!(!p.logged_in());
            assert_eq!(p.logins.len(), 1, "the default location is always listed");
            assert!(!p.notes.is_empty());
            assert_eq!(p.version, None);
        }
        assert!(report.detected().is_empty());
        assert!(Config::default_for_detected(&report.detected())
            .accounts
            .is_empty());
    }

    #[test]
    fn codex_doctor_distinguishes_expiry_from_precautionary_renewal() {
        let m = Machine::new("codex-expiry");
        for (exp, expired, hint) in [
            (Some(NOW + 300), Some(false), ""),
            (Some(NOW + 30), Some(false), "5분"),
            (Some(NOW), Some(true), "만료되었습니다"),
            (None, None, "확인할 수 없습니다"),
        ] {
            let token = util::fake_jwt(&json!({ "exp": exp }).to_string());
            m.write(
                "home/.codex/auth.json",
                &json!({
                    "tokens": { "access_token": token },
                    "last_refresh": "2026-12-01T00:00:00Z"
                })
                .to_string(),
            );
            let report = codex_report(&m.ctx());
            let login = &report.logins[0];
            assert!(login.present);
            assert_eq!(login.token_expired, expired);
            assert_eq!(login.notes.is_empty(), hint.is_empty());
            assert!(login.notes.join(" ").contains(hint));
        }
    }

    #[test]
    fn a_full_machine_is_detected_without_identities() {
        let m = Machine::new("full");
        // Claude: default folder (token expired) and a second account folder.
        m.write("home/.local/bin/claude.exe", "");
        m.write(
            "home/.claude/.credentials.json",
            &claude_credentials((NOW - 3_600) * 1000),
        );
        m.write(
            "home/.claude-b/.credentials.json",
            &claude_credentials((NOW + 3_600) * 1000),
        );
        m.write("home/.claude-empty/settings.json", "{}");
        // Codex: standalone install layout and a ChatGPT login.
        m.write("local/Programs/OpenAI/Codex/bin/codex.exe", "");
        let token = util::fake_jwt(&format!(
            r#"{{"exp":{},"email":"someone@example.com"}}"#,
            NOW + 86_400
        ));
        m.write(
            "home/.codex/auth.json",
            &json!({
                "auth_mode": "chatgpt", "OPENAI_API_KEY": null,
                "tokens": { "access_token": token, "refresh_token": "fake", "account_id": "acct-fake" },
                "last_refresh": "2026-12-16T00:00:00Z"
            })
            .to_string(),
        );
        // Grok: managed install, OIDC entry plus an unrelated one.
        m.write("home/.grok/bin/grok.exe", "");
        m.write("home/.grok/version.json", r#"{"version":"1.0.112"}"#);
        m.write(
            "home/.grok/auth.json",
            &json!({
                "https://auth.x.ai::client-fake": {
                    "key": "fake-key", "auth_mode": "oidc",
                    "expires_at": "2026-12-17T20:00:00Z", "email": "someone@example.com"
                },
                "cursor::session": { "key": "other", "expires_at": "2027-01-01T00:00:00Z" },
                "version": 3
            })
            .to_string(),
        );
        // Antigravity CLI.
        m.write("local/agy/bin/agy.exe", "");

        let ctx = m.ctx();
        let report = doctor_with(&ctx, &WITH_AGY_LOGIN);

        let claude = report.provider(Provider::Claude).unwrap();
        assert_eq!(claude.exe_path.as_deref(), Some(r"~\.local\bin\claude.exe"));
        assert_eq!(claude.exe_via.as_deref(), Some("known"));
        assert_eq!(claude.version.as_deref(), Some("2.1.346"));
        assert_eq!(
            claude.logins.len(),
            2,
            "a folder without credentials is not listed"
        );
        assert_eq!(claude.logins[0].config_dir, None);
        assert!(claude.logins[0].present);
        assert_eq!(claude.logins[0].token_expires_at, Some(NOW - 3_600));
        assert_eq!(claude.logins[0].token_expired, Some(true));
        assert_eq!(claude.logins[0].plan.as_deref(), Some("max 5x"));
        assert_eq!(claude.logins[1].config_dir.as_deref(), Some(r"~\.claude-b"));
        assert_eq!(claude.logins[1].token_expired, Some(false));

        let codex = report.provider(Provider::Codex).unwrap();
        assert!(codex.exe_found());
        assert!(codex.logged_in());
        assert_eq!(codex.logins[0].token_expires_at, Some(NOW + 86_400));
        assert_eq!(codex.logins[0].token_expired, Some(false));

        let grok = report.provider(Provider::Grok).unwrap();
        assert_eq!(grok.exe_path.as_deref(), Some(r"~\.grok\bin\grok.exe"));
        assert_eq!(grok.version.as_deref(), Some("1.0.112"));
        assert!(grok.logged_in());
        assert_eq!(
            grok.logins[0].token_expires_at,
            Some(NOW + 3 * 3_600),
            "the OIDC entry, not the cursor::session one"
        );

        let gemini = report.provider(Provider::Gemini).unwrap();
        assert!(gemini.exe_found() && gemini.logged_in());

        // Nothing identifying or secret in the serialised report.
        let text = serde_json::to_string(&report).unwrap();
        for forbidden in [
            "someone",
            "fake",
            "acct-",
            "00000000",
            &m.home().to_string_lossy().replace('\\', "\\\\"),
        ] {
            assert!(!text.contains(forbidden), "report leaks {forbidden:?}");
        }

        let detected = report.detected();
        let summary: Vec<(Provider, Option<&str>)> = detected
            .iter()
            .map(|d| (d.provider, d.config_dir.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                (Provider::Claude, None),
                (Provider::Claude, Some(r"~\.claude-b")),
                (Provider::Codex, None),
                (Provider::Gemini, None),
                (Provider::Grok, None),
            ]
        );
        let config = Config::default_for_detected(&detected);
        let ids: Vec<&str> = config.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["claude", "claude-b", "codex", "gemini", "grok"]);
        assert!(config.validate().is_ok());
        // The generated folder expands back to the real one.
        let dir = config.accounts[1].config_dir.as_deref().unwrap();
        assert_eq!(ctx.expand_path(dir), m.home().join(".claude-b"));
    }

    #[test]
    fn logins_that_cannot_be_read_do_not_become_accounts() {
        let m = Machine::new("partial");
        // Codex with an API key only, Grok with only a foreign entry,
        // an Antigravity login trace without the CLI, a Claude file
        // without a login in it.
        m.write(
            "home/.codex/auth.json",
            r#"{"OPENAI_API_KEY":"sk-fake","tokens":null}"#,
        );
        m.write("home/.grok/auth.json", r#"{"cursor::session":{"key":"k"}}"#);
        m.write(
            "home/.claude/.credentials.json",
            r#"{"trustedDeviceToken":"x"}"#,
        );
        let report = doctor_with(&m.ctx(), &WITH_AGY_LOGIN);
        assert!(report.detected().is_empty());
        let codex = report.provider(Provider::Codex).unwrap();
        assert!(!codex.logged_in());
        assert!(codex.logins[0].notes[0].contains("API 키"));
        assert!(report.provider(Provider::Gemini).unwrap().logged_in());
        assert!(!report.provider(Provider::Gemini).unwrap().exe_found());
    }

    #[test]
    fn damaged_files_are_treated_as_no_login() {
        let m = Machine::new("damaged");
        m.write("home/.codex/auth.json", "{ not json");
        m.write("home/.grok/auth.json", "[1,2,3]");
        m.write("home/.grok/version.json", r#"{"version":7}"#);
        m.write("home/.claude/.credentials.json", "\u{feff}");
        let report = doctor_with(&m.ctx(), &NO_SYSTEM);
        assert!(report.detected().is_empty());
        assert_eq!(report.provider(Provider::Grok).unwrap().version, None);
    }

    #[test]
    fn claude_plan_names() {
        assert_eq!(
            crate::claude::plan_label(Some("max"), Some("default_claude_max_5x")).as_deref(),
            Some("max 5x")
        );
        assert_eq!(
            crate::claude::plan_label(Some("max"), Some("default_claude_max_20x")).as_deref(),
            Some("max 20x")
        );
        assert_eq!(
            crate::claude::plan_label(Some("pro"), Some("default_claude_ai")).as_deref(),
            Some("pro")
        );
        assert_eq!(
            crate::claude::plan_label(Some("pro"), None).as_deref(),
            Some("pro")
        );
        assert_eq!(
            crate::claude::plan_label(None, Some("default_claude_max_5x")),
            None
        );
        assert_eq!(
            crate::claude::plan_label(Some("max"), Some("x_max")).as_deref(),
            Some("max")
        );
    }

    #[test]
    fn codex_version_comes_from_the_release_folder() {
        let v = |p: &str| version_from_release_path(Path::new(p));
        assert_eq!(
            v(r"C:\Users\someone\.codex\packages\standalone\releases\0.177.3-x86_64-pc-windows-msvc\bin\codex.exe").as_deref(),
            Some("0.177.3")
        );
        assert_eq!(v(r"C:\tools\codex\codex.exe"), None);
        assert_eq!(v(r"C:\x\releases\latest\codex.exe"), None);
    }

    #[test]
    fn version_numbers_are_formatted_like_the_vendor_writes_them() {
        assert_eq!(format_version((2 << 16) | 1, 346 << 16), "2.1.346");
        assert_eq!(format_version((1 << 16) | 2, (3 << 16) | 4), "1.2.3.4");
    }

    #[test]
    fn system_probes_answer_without_panicking() {
        assert!(!credential_exists("burndeck-test:no-such-credential"));
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let cmd = Path::new(&system).join("System32").join("cmd.exe");
        let version = file_version(&cmd).expect("cmd.exe has a version resource");
        assert!(version.split('.').count() >= 3, "{version}");
        assert_eq!(file_version(Path::new(r"C:\no\such\file.exe")), None);
    }

    /// What this machine really looks like. Prints no identity.
    /// `cargo test -p burndeck-collect -- --ignored doctor_live --nocapture`
    #[test]
    #[ignore = "reads this machine's CLI installs"]
    fn doctor_live() {
        let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-doctor-test"));
        let report = doctor(&ctx);
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        let detected = report.detected();
        let config = Config::default_for_detected(&detected);
        println!("{}", config.to_toml().unwrap());
    }
}
