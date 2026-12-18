//! Explicit, UI-initiated browser sign-in. The vendor CLI owns the browser,
//! OAuth callback and credential storage. Never log requests, arguments,
//! authorization URLs or CLI output, even on failure.

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use burndeck_core::{AccountConfig, Provider};

use crate::{claude, exe, proc, Ctx};

pub struct LoginRequest {
    pub account: AccountConfig,
    pub email_hint: Option<String>,
    pub timeout: Duration,
}

impl LoginRequest {
    pub fn new(account: AccountConfig) -> Self {
        Self {
            account,
            email_hint: None,
            timeout: Duration::from_secs(300),
        }
    }
}

pub struct LoginSpec {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
    pub envs: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub env_remove_prefixes: Vec<String>,
    pub create_dir: Option<PathBuf>,
}

fn safe_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    value.len() <= 254
        && !local.is_empty()
        && !local.starts_with('-')
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        && !domain.is_empty()
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}

/// Resolve the executable and plan profile isolation without creating files
/// or starting any processes.
pub fn build_spec(req: &LoginRequest, ctx: &Ctx) -> Result<LoginSpec, String> {
    let account = &req.account;
    let provider = account.provider;
    let exe = exe::find(provider, account.exe.as_deref(), ctx).ok_or_else(|| {
        format!(
            "{}.exe를 찾을 수 없습니다. 설치 경로를 확인하세요.",
            exe::spec(provider).name
        )
    })?;
    let mut spec = LoginSpec {
        exe: exe.path,
        args: vec!["login".into()],
        envs: Vec::new(),
        env_remove: Vec::new(),
        env_remove_prefixes: Vec::new(),
        create_dir: None,
    };
    let home_var = match provider {
        Provider::Claude => {
            spec.args = vec!["auth".into(), "login".into(), "--claudeai".into()];
            if let Some(email) = req
                .email_hint
                .as_deref()
                .map(str::trim)
                .filter(|s| safe_email(s))
            {
                spec.args.extend([OsString::from("--email"), email.into()]);
            }
            // As in claude_cmd, also clear CLAUDECODE (nested session).
            spec.env_remove_prefixes = vec!["CLAUDE".into(), "ANTHROPIC_".into()];
            spec.env_remove.push("CLAUDE_CONFIG_DIR".into());
            "CLAUDE_CONFIG_DIR"
        }
        Provider::Codex => {
            spec.env_remove.push("OPENAI_API_KEY".into());
            "CODEX_HOME"
        }
        Provider::Gemini => {
            spec.env_remove_prefixes = vec!["ANTIGRAVITY_".into(), "AGY_".into()];
            spec.env_remove.extend(
                ["GEMINI_HOME", "SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].map(String::from),
            );
            spec.envs
                .push(("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()));
            return Ok(spec); // Antigravity has one OS-wide login.
        }
        Provider::Grok => {
            spec.args.push("--oauth".into());
            spec.env_remove.push("XAI_API_KEY".into());
            spec.envs
                .push(("GROK_DISABLE_AUTOUPDATER".into(), "1".into()));
            "GROK_HOME"
        }
    };
    let dir = if provider == Provider::Claude {
        // Settings normalizes a picked default folder to None. An explicit
        // override from a hand-written config must match claude_cmd as well.
        claude::config_dir(account, ctx)
    } else {
        account
            .config_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| ctx.expand_path(s))
    };
    if let Some(dir) = dir {
        spec.envs
            .push((home_var.into(), dir.to_string_lossy().into_owned()));
        spec.create_dir = Some(dir);
    }
    Ok(spec)
}

pub enum LoginEvent {
    /// Ephemeral and sensitive. Only offer to copy it on explicit request.
    AuthUrl(String),
    Finished(LoginOutcome),
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginOutcome {
    Success,
    Cancelled,
    TimedOut,
    Failed(String),
}

#[must_use = "dropping the handle cancels the login"]
pub struct LoginHandle {
    children: proc::Children,
}

impl LoginHandle {
    pub fn cancel(&self) {
        self.children.cancel();
    }
}

impl Drop for LoginHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Even executable discovery runs off the UI thread. Callbacks run on
/// worker threads and should enqueue events promptly. On success starting
/// the worker, exactly one Finished event follows any optional AuthUrl.
pub fn start_login(
    req: LoginRequest,
    ctx: Ctx,
    on_event: impl Fn(LoginEvent) + Send + Sync + 'static,
) -> Result<LoginHandle, String> {
    spawn_login(ctx, req.timeout, on_event, move |ctx| build_spec(&req, ctx))
}

fn spawn_login(
    ctx: Ctx,
    timeout: Duration,
    on_event: impl Fn(LoginEvent) + Send + Sync + 'static,
    resolve: impl FnOnce(&Ctx) -> Result<LoginSpec, String> + Send + 'static,
) -> Result<LoginHandle, String> {
    // A login handle must never cancel other logins or polling in ctx.
    let children = proc::Children::default();
    let cancellation = children.clone();
    std::thread::Builder::new()
        .name("browser-login".into())
        .spawn(move || {
            let outcome = match resolve(&ctx) {
                Ok(spec) => run(spec, &ctx, &children, timeout, &on_event),
                Err(message) => LoginOutcome::Failed(message),
            };
            on_event(LoginEvent::Finished(if children.cancelled() {
                LoginOutcome::Cancelled
            } else {
                outcome
            }));
        })
        .map_err(|_| "로그인 작업을 시작할 수 없습니다.".to_owned())?;
    Ok(LoginHandle {
        children: cancellation,
    })
}

fn run(
    spec: LoginSpec,
    ctx: &Ctx,
    children: &proc::Children,
    timeout: Duration,
    on_event: &(impl Fn(LoginEvent) + Sync),
) -> LoginOutcome {
    if children.cancelled() {
        return LoginOutcome::Cancelled;
    }
    if let Some(dir) = spec.create_dir {
        if fs::create_dir_all(dir).is_err() {
            return LoginOutcome::Failed("계정 설정 폴더를 만들 수 없습니다.".into());
        }
    }
    let mut cmd = proc::Cmd::new(spec.exe)
        .args(spec.args)
        .in_group(children)
        .cwd(ctx.neutral_cwd())
        .timeout(timeout);
    for key in spec.env_remove {
        cmd = cmd.env_remove(key);
    }
    for prefix in spec.env_remove_prefixes {
        cmd = cmd.env_remove_prefix(prefix);
    }
    for (key, value) in spec.envs {
        cmd = cmd.env(key, value);
    }
    let sent = AtomicBool::new(false);
    let result = proc::run_streamed(&cmd, |line| {
        if !sent.load(Ordering::Relaxed) {
            if let Some(url) = extract_auth_url(&String::from_utf8_lossy(line)) {
                if !sent.swap(true, Ordering::Relaxed) && !children.cancelled() {
                    on_event(LoginEvent::AuthUrl(url));
                }
            }
        }
    });
    match result {
        Ok(Some(0)) => LoginOutcome::Success,
        Ok(None) => LoginOutcome::TimedOut,
        Ok(Some(_)) => LoginOutcome::Failed("로그인에 실패했습니다. 다시 시도하세요.".into()),
        Err(_) => LoginOutcome::Failed("로그인 CLI를 실행할 수 없습니다.".into()),
    }
}

fn strip_ansi(line: &str) -> String {
    let mut chars = line.chars().peekable();
    let mut clean = String::with_capacity(line.len());
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            clean.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // CSI (including SGR colour changes inside a URL).
                chars.find(|c| ('@'..='~').contains(c));
            }
            Some(']') => {
                // Skip OSC metadata, keeping only the displayed link text.
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    clean
}

// Decode each component once, rejecting malformed escapes and controls.
// Splitting before decoding keeps escaped separators inside their values.
fn decode(component: &str) -> Option<String> {
    let mut bytes = component.bytes();
    let mut out = Vec::with_capacity(component.len());
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    let text = String::from_utf8(out).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

fn safe_parameter(pair: &str) -> bool {
    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
    let Some(name) = decode(name) else {
        return false;
    };
    !name.contains(['%', '&', '=', ';', '+'])
        && !matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "client_secret"
                | "access_token"
                | "refresh_token"
                | "id_token"
                | "token"
                | "code"
                | "password"
                | "key"
                | "secret"
                | "auth"
        )
        && decode(value).is_some()
}

fn extract_auth_url(line: &str) -> Option<String> {
    const HOSTS: &[&str] = &[
        "claude.ai",
        "console.anthropic.com",
        "platform.claude.com",
        "auth.openai.com",
        "accounts.google.com",
        "accounts.x.ai",
        "auth.x.ai",
    ];
    let clean = strip_ansi(line);
    for word in clean.split(|c: char| c.is_whitespace() || "<>\"'`".contains(c)) {
        let url = word
            .trim_start_matches(['(', '[', '{'])
            .trim_end_matches(['.', ',', ';', ':', '!', ')', ']', '}']);
        let Some((host, rest)) = url.strip_prefix("https://").and_then(|s| s.split_once('/'))
        else {
            continue;
        };
        if !HOSTS.iter().any(|h| host.eq_ignore_ascii_case(h))
            || !url.is_ascii()
            || url.contains(['\\', '#'])
            || url.chars().any(char::is_control)
        {
            continue;
        }
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        if !matches!(
            path.strip_suffix('/').unwrap_or(path),
            "oauth/authorize"
                | "oauth2/authorize"
                | "authorize"
                | "login"
                | "o/oauth2/auth"
                | "o/oauth2/v2/auth"
                | "auth"
        ) || !query.split(['&', ';']).all(safe_parameter)
        {
            continue;
        }
        return Some(url.to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};

    const WAIT: Duration = Duration::from_secs(10);
    const URL: &str = "https://auth.openai.com/oauth/authorize?client_id=fixture";

    fn ctx() -> Ctx {
        Ctx::new(0, "data", r"C:\test-home", |_| None)
    }

    fn request(provider: Provider, dir: Option<&str>) -> LoginRequest {
        let mut account = AccountConfig::new("test", provider, "", "A");
        account.exe = Some(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        );
        account.config_dir = dir.map(str::to_string);
        LoginRequest::new(account)
    }

    #[test]
    fn claude_default_home_and_inherited_session_are_cleared() {
        for dir in [None, Some("~/.claude"), Some(r"%USERPROFILE%\.CLAUDE\")] {
            let req = request(Provider::Claude, dir);
            let spec = build_spec(&req, &ctx()).unwrap();
            assert_eq!(req.timeout, Duration::from_secs(300));
            assert_eq!(spec.args, ["auth", "login", "--claudeai"]);
            let expected = claude::config_dir(&req.account, &ctx());
            assert_eq!(
                spec.envs,
                expected
                    .iter()
                    .map(|d| (
                        "CLAUDE_CONFIG_DIR".to_owned(),
                        d.to_string_lossy().into_owned()
                    ))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                claude::state_file(&req.account, &ctx()),
                expected.unwrap_or_else(|| ctx().home).join(".claude.json")
            );
            assert_eq!(spec.create_dir, dir.map(|d| ctx().expand_path(d)));
            assert_eq!(spec.env_remove, ["CLAUDE_CONFIG_DIR"]);
            assert_eq!(spec.env_remove_prefixes, ["CLAUDE", "ANTHROPIC_"]);
        }
    }

    #[test]
    fn claude_custom_home_and_optional_safe_email() {
        let mut req = request(Provider::Claude, Some(r"~\.claude-b"));
        req.email_hint = Some("  a+profile@example.invalid ".into());
        let spec = build_spec(&req, &ctx()).unwrap();
        assert_eq!(spec.create_dir, Some(ctx().home.join(".claude-b")));
        assert_eq!(
            spec.envs,
            [("CLAUDE_CONFIG_DIR".into(), r"C:\test-home\.claude-b".into())]
        );
        assert!(
            spec.args
                == [
                    "auth",
                    "login",
                    "--claudeai",
                    "--email",
                    "a+profile@example.invalid"
                ]
        );
        for unsafe_hint in [
            " ",
            "--invalid@example.invalid",
            "a\nb@x",
            "a\0@x",
            "a@x b",
            "a@x@y",
            "a",
        ] {
            req.email_hint = Some(unsafe_hint.into());
            assert!(build_spec(&req, &ctx()).unwrap().args.len() == 3);
        }
    }

    #[test]
    fn cli_login_profiles_and_updater_flags() {
        for (provider, key, remove) in [
            (Provider::Codex, "CODEX_HOME", "OPENAI_API_KEY"),
            (Provider::Grok, "GROK_HOME", "XAI_API_KEY"),
        ] {
            let req = request(provider, Some(r"~\profile"));
            let spec = build_spec(&req, &ctx()).unwrap();
            assert_eq!(spec.exe, std::env::current_exe().unwrap());
            assert_eq!(spec.create_dir, Some(ctx().home.join("profile")));
            assert!(spec
                .envs
                .contains(&(key.into(), r"C:\test-home\profile".into())));
            assert_eq!(spec.env_remove, [remove]);
            if provider == Provider::Grok {
                assert_eq!(spec.args, ["login", "--oauth"]);
                assert!(spec
                    .envs
                    .contains(&("GROK_DISABLE_AUTOUPDATER".into(), "1".into())));
            } else {
                assert_eq!(spec.args, ["login"]);
            }
            let default = build_spec(&request(provider, None), &ctx()).unwrap();
            assert!(default.create_dir.is_none());
            assert!(!default.envs.iter().any(|(k, _)| k == key));
        }
    }

    #[test]
    fn gemini_login_clears_harness_environment_and_disables_updates() {
        let spec = build_spec(&request(Provider::Gemini, Some("~/ignored")), &ctx()).unwrap();
        assert_eq!(exe::spec(Provider::Gemini).name, "agy");
        assert_eq!(spec.args, ["login"]);
        assert_eq!(spec.env_remove_prefixes, ["ANTIGRAVITY_", "AGY_"]);
        assert_eq!(
            spec.env_remove,
            ["GEMINI_HOME", "SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        );
        assert_eq!(
            spec.envs,
            [("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into())]
        );
        assert!(spec.create_dir.is_none());
    }

    #[test]
    fn missing_exe_has_a_fixed_error_and_finishes_once() {
        let mut req = request(Provider::Grok, None);
        req.account.exe = Some(r"~\private\missing.exe".into());
        let message = build_spec(&req, &ctx()).err().unwrap();
        assert!(message.contains("grok.exe") && !message.contains("private"));
        let (tx, rx) = mpsc::channel();
        let _handle = start_login(req, ctx(), move |event| tx.send(event).unwrap()).unwrap();
        assert!(
            matches!(rx.recv_timeout(WAIT), Ok(LoginEvent::Finished(LoginOutcome::Failed(s))) if s == message)
        );
        assert!(matches!(
            rx.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn extracts_only_vendor_authorization_links() {
        for url in [
            "https://claude.ai/oauth/authorize?response_type=code&state=fixture",
            URL,
            "https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=http%3A%2F%2Flocalhost",
            "https://accounts.x.ai/authorize?client_id=fixture",
            "https://auth.x.ai/oauth2/authorize",
        ] {
            let line = format!("브라우저: [(\x1b[34m{url}\x1b[0m)].");
            assert_eq!(extract_auth_url(&line).as_deref(), Some(url));
        }
        assert_eq!(
            extract_auth_url(&format!("https://example.invalid/ {URL},")).as_deref(),
            Some(URL)
        );
        for line in [
            "http://claude.ai/oauth/authorize",
            "https://localhost:1234/callback",
            "https://127.0.0.1/oauth/authorize",
            "https://claude.ai.invalid/oauth",
            "https://claude.ai@example.invalid/oauth",
            "https://example.invalid/?next=https://claude.ai/oauth",
            "https://auth.openai.com/oauth/callback?code=fixture",
            "https://claude.ai/oauth?access_token=fixture",
            "https://accounts.google.com/help",
            "https://accounts.x.ai/oauth#code=fixture",
        ] {
            assert!(extract_auth_url(line).is_none());
        }
    }

    // Re-exec only this test as a local CLI fixture. No real account, network,
    // shell, credentials or browser is involved.
    #[test]
    fn fixture_cli() {
        let Ok(mode) = std::env::var("BURNDECK_LOGIN_TEST_MODE") else {
            return;
        };
        eprintln!("{URL}");
        if mode == "wait" {
            std::thread::sleep(Duration::from_secs(60));
        }
        println!("{URL}");
        if mode == "failure" {
            eprintln!("fixture diagnostic");
            std::process::exit(7);
        }
    }

    fn fixture(mode: &'static str, timeout: Duration) -> (LoginHandle, Receiver<LoginEvent>) {
        let (tx, rx) = mpsc::channel();
        let handle = spawn_login(
            ctx(),
            timeout,
            move |event| tx.send(event).unwrap(),
            move |ctx| {
                let mut spec = build_spec(&request(Provider::Codex, None), ctx)?;
                spec.args = ["--exact", "login::tests::fixture_cli", "--nocapture"]
                    .map(OsString::from)
                    .into();
                spec.envs
                    .push(("BURNDECK_LOGIN_TEST_MODE".into(), mode.into()));
                Ok(spec)
            },
        )
        .unwrap();
        (handle, rx)
    }

    #[test]
    fn both_pipes_emit_one_url_before_a_sanitized_result() {
        for mode in ["success", "failure"] {
            let (_handle, rx) = fixture(mode, WAIT);
            assert!(matches!(rx.recv_timeout(WAIT), Ok(LoginEvent::AuthUrl(url)) if url == URL));
            let Ok(LoginEvent::Finished(result)) = rx.recv_timeout(WAIT) else {
                panic!("missing finish")
            };
            if mode == "success" {
                assert_eq!(result, LoginOutcome::Success);
            } else {
                assert_eq!(
                    result,
                    LoginOutcome::Failed("로그인에 실패했습니다. 다시 시도하세요.".into())
                );
            }
            assert!(matches!(
                rx.recv_timeout(WAIT),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
        }
    }

    #[test]
    fn live_stderr_precedes_cancel_drop_and_timeout() {
        for explicit in [true, false] {
            let (handle, rx) = fixture("wait", Duration::from_secs(40));
            assert!(matches!(rx.recv_timeout(WAIT), Ok(LoginEvent::AuthUrl(_))));
            if explicit {
                handle.cancel();
            } else {
                drop(handle);
            }
            assert!(matches!(
                rx.recv_timeout(WAIT),
                Ok(LoginEvent::Finished(LoginOutcome::Cancelled))
            ));
        }
        let (_handle, rx) = fixture("wait", Duration::from_millis(250));
        let result = rx.iter().find_map(|event| match event {
            LoginEvent::Finished(result) => Some(result),
            _ => None,
        });
        assert_eq!(result, Some(LoginOutcome::TimedOut));
    }
}

#[cfg(test)]
mod regression {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn rejects_sensitive_keys_controls_and_non_authorization_paths() {
        for path in [
            "oauth/token",
            "auth/callback",
            "oauth/authorize/token",
            "login/../token",
            "not-authorize",
            "auth%2fcallback",
            "auth/login",
            "oauth/authorize%00",
        ] {
            assert!(extract_auth_url(&format!("https://claude.ai/{path}")).is_none());
        }
        for input in [
            "client%5fsecret=x",
            "%41ccess_token=x",
            "REFRESH_TOKEN=x",
            "id_token=x",
            "to%6ben=x",
            "%63ode=x",
            "password=x",
            "key=x",
            "secret=x",
            "auth=x",
            "x=%0a",
            "state=%0D",
            "x=%00",
            "x=%1f",
            "x=%7F",
            "x=%C2%85",
            "x=%xy",
            "x=%",
            "%0akey=x",
            "x=ok;code=y",
        ] {
            assert!(
                extract_auth_url(&format!(
                    "https://claude.ai/oauth/authorize?client_id=a&{input}"
                ))
                .is_none(),
                "{input}"
            );
        }
        assert!(extract_auth_url(
            "https://auth.openai.com/authorize?code_challenge=a&response_type=code"
        )
        .is_some());
    }

    #[test]
    fn dropping_during_blocked_discovery_does_not_wait() {
        let (release, wait) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let handle = spawn_login(
            Ctx::new(0, "", "", |_| None),
            Duration::from_secs(5),
            move |e| {
                let _ = tx.send(e);
            },
            move |_| {
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                Err("cancelled".into())
            },
        )
        .unwrap();
        drop(handle);
        release.send(()).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(LoginEvent::Finished(LoginOutcome::Cancelled))
        ));
    }
}
