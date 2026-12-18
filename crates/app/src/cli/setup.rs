//! Explicit Claude Code settings installation. Preview is read-only. Never
//! print the rest of settings.json or attempt to log in on the user's behalf.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use burndeck_collect::{claude, util, Ctx};
use burndeck_core::{store, AccountConfig, Config, ConfigError, Provider};
use serde_json::{json, Value};

use crate::paths::Paths;

const BAD_SETTINGS: &str = "settings.json의 형식을 확인하세요. 파일을 변경하지 않았습니다.";

// Single ASCII argument, independent of either shell's quoting and expansion.
// It is an encoding, not a secret: the original is recovered verbatim.
pub(super) fn decode(hex: &str) -> Option<String> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

pub(super) fn parse_key(s: &str) -> Option<u64> {
    if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

/// Recognize only a complete generated invocation. In particular, never
/// strip a suffix like a pipe, a redirection or a second command.
fn generated(previous: &str) -> Option<(&str, Option<u64>, String)> {
    let (prefix, tail) = previous.split_once(" statusline --account ")?;
    // A path that merely ends in our executable may itself be an
    // argument to another command. Accept only our literal path forms.
    let (root, quoted) = prefix.split_once('/').unwrap_or(("", prefix));
    let drive = root.len() == 2 && root.as_bytes()[0].is_ascii_alphabetic() && root.ends_with(':');
    let path = if let Some(literal) = quoted.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        if !(drive || matches!(root, "~" | "." | ""))
            || literal.replace(r#"'"'"'"#, "").contains('\'')
        {
            return None;
        }
        literal
    } else {
        let old = prefix.strip_prefix("~/").unwrap_or(prefix);
        let old = if let Some(inner) = old.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            inner
        } else if !old.contains(char::is_whitespace) {
            old
        } else {
            return None;
        };
        if old.contains(['|', '&', ';', '>', '<', '\n', '\r', '"', '\'', '$', '\x60']) {
            return None;
        }
        old
    };
    let name = path.rsplit('/').next()?;
    if !name.eq_ignore_ascii_case("burndeck.exe") {
        return None;
    }
    if tail.ends_with(char::is_whitespace) {
        return None;
    }
    let (id, args) = tail.split_once(' ').unwrap_or((tail, ""));
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    if let Some(rest) = args.strip_prefix("--profile ") {
        let (key, encoded) = rest
            .split_once(" --chain-hex ")
            .map_or((rest, None), |(k, v)| (k, Some(v)));
        let chain = if let Some(hex) = encoded {
            decode(hex)?
        } else {
            String::new()
        };
        return Some((id, Some(parse_key(key)?), chain));
    }
    // Earlier releases quoted simple commands or used Bash single quotes.
    let chain = if args.is_empty() {
        String::new()
    } else {
        let arg = args.strip_prefix("--chain ")?;
        if let Some(inner) = arg.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            if inner.contains(['"', '$', '\\', '\x60']) {
                return None;
            }
            inner.to_owned()
        } else {
            let inner = arg.strip_prefix('\'')?.strip_suffix('\'')?;
            if inner.replace("'\\''", "").contains('\'') {
                return None;
            }
            inner.replace("'\\''", "'")
        }
    };
    Some((id, None, chain))
}

fn wrapper(exe: &Path, account: &str, profile: u64, previous: &str) -> String {
    use std::fmt::Write;
    let mut command = format!(
        "{} --profile {profile:016x}",
        claude::statusline_command(exe, account)
    );
    let original = generated(previous).map(|(_, _, chain)| chain);
    let original = original.as_deref().unwrap_or(previous);
    if !original.is_empty() {
        command.push_str(" --chain-hex ");
        for byte in original.bytes() {
            let _ = write!(command, "{byte:02x}");
        }
    }
    command
}

fn hook_matches(a: &AccountConfig, ctx: &Ctx) -> bool {
    claude::configured_statusline_command(a, ctx).is_some_and(|cmd| {
        generated(&cmd).is_some_and(|(id, key, _)| id == a.id && key == Some(ctx.fingerprint(a)))
    })
}

pub(crate) fn statusline_connected(account: &AccountConfig, ctx: &Ctx) -> bool {
    account.provider == Provider::Claude && hook_matches(account, ctx)
}

/// Settings needs only the outcome. Never return the preview (which can
/// include the encoded previous command) to the UI.
pub(crate) fn apply_statusline_for_account(
    account: &AccountConfig,
    ctx: &Ctx,
) -> Result<String, String> {
    if account.provider != Provider::Claude {
        return Err("Claude 계정에만 상태줄을 연결할 수 있습니다.".into());
    }
    let exe = std::env::current_exe().map_err(|_| "실행 파일 경로를 확인할 수 없습니다.")?;
    // Cargo gives the test harness a hash suffix. Use the installed name
    // that generated() deliberately requires for wrapper recognition.
    #[cfg(test)]
    let exe = exe.with_file_name("burndeck.exe");
    let report = install(
        &claude::login_dir(account, ctx),
        Path::new(&ctx.display_path(&exe)),
        &account.id,
        ctx.fingerprint(account),
        true,
    )?;
    Ok(report.summary)
}

fn backup(dir: &Path, bytes: &[u8]) -> io::Result<String> {
    for number in 0..1000 {
        let name = if number == 0 {
            "settings.json.bak".to_owned()
        } else {
            format!("settings.json.bak.{number}")
        };
        match fs::File::create_new(dir.join(&name)) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                return Ok(name);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

struct InstallReport {
    preview: String,
    summary: String,
}

fn install(
    dir: &Path,
    exe: &Path,
    account: &str,
    profile: u64,
    apply: bool,
) -> Result<InstallReport, String> {
    let path = dir.join("settings.json");
    let original = match util::read_capped(&path, util::MAX_SMALL_FILE) {
        Ok(bytes) => Some(bytes),
        Err(util::ReadError::Missing) => None,
        Err(_) => return Err("settings.json을 읽을 수 없습니다.".into()),
    };
    let mut settings: Value = match original.as_deref() {
        Some(bytes) => serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .map_err(|_| BAD_SETTINGS)?,
        None => json!({}),
    };
    let root = settings.as_object_mut().ok_or(BAD_SETTINGS)?;
    let mut line = root.get("statusLine").cloned().unwrap_or_else(|| json!({}));
    if line.is_null() {
        line = json!({});
    }
    if !line.is_object() || line.get("type").is_some_and(|t| t != "command") {
        return Err(BAD_SETTINGS.into());
    }
    let previous = match line.get("command") {
        None => "",
        Some(v) => v.as_str().ok_or(BAD_SETTINGS)?,
    };
    let command = wrapper(exe, account, profile, previous);
    if command.encode_utf16().count() > 30000 {
        return Err("기존 명령이 너무 길어 변경하지 않았습니다.".into());
    }
    line["command"] = json!(command);
    line["type"] = json!("command");
    let changed = root.get("statusLine") != Some(&line);
    let entry = json!({"statusLine": {"type": "command", "command": line["command"]}});
    let preview = serde_json::to_string_pretty(&entry).map_err(|_| BAD_SETTINGS)?;
    root.insert("statusLine".into(), line);
    let summary = if !apply {
        "미리 보기 · 적용하려면 --apply를 추가하세요.".into()
    } else if !changed {
        "이미 적용되어 있습니다.".into()
    } else {
        let summary = if let Some(bytes) = original {
            let name = backup(dir, &bytes).map_err(|_| "백업에 실패해 변경하지 않았습니다.")?;
            if fs::read(&path).ok().as_deref() != Some(&bytes) {
                return Err("settings.json이 변경되었습니다. 다시 확인하세요.".into());
            }
            format!("{name} 백업 후 적용했습니다.")
        } else {
            "settings.json을 만들었습니다.".into()
        };
        store::write_json_atomic(&path, &settings)
            .map_err(|_| "settings.json 저장에 실패했습니다.")?;
        summary
    };
    Ok(InstallReport { preview, summary })
}

fn login_lines(dir: &str, account: &str) -> String {
    let name = account
        .strip_prefix("claude-")
        .unwrap_or(account)
        .to_ascii_uppercase();
    let dir = dir
        .replace('/', "\\")
        .replace('\x60', "\x60\x60")
        .replace('$', "\x60$")
        .replace('"', "\x60\"");
    let dir = dir
        .strip_prefix('~')
        .map(|tail| format!("$env:USERPROFILE{tail}"))
        .unwrap_or(dir);
    format!(
        r#"별도 폴더 로그인 예시 (PowerShell에서 이메일 자리를 바꿔 직접 실행)
New-Item -ItemType Directory -Force "{dir}" | Out-Null
$env:CLAUDE_CONFIG_DIR = "{dir}"
claude auth login --email <계정 {name} 이메일>
claude auth status --text
Remove-Item Env:\CLAUDE_CONFIG_DIR"#
    )
}

fn profile_for(paths: &Paths, ctx: &Ctx, dir: &Path, id: &str) -> Result<AccountConfig, String> {
    let mut a = AccountConfig::new(id, Provider::Claude, "", "A");
    match Config::load(&paths.config) {
        Ok(config) => {
            let configured = config
                .account(id)
                .ok_or("경고 · config.toml에 해당 계정 ID가 없습니다. 먼저 계정을 추가하세요.")?;
            if configured.provider != Provider::Claude
                || burndeck_collect::path_key(&claude::login_dir(configured, ctx))
                    != burndeck_collect::path_key(dir)
            {
                return Err(
                    "경고 · config.toml의 계정과 지정한 설정 폴더가 다릅니다. 변경하지 않았습니다."
                        .into(),
                );
            }
            a = configured.clone();
        }
        Err(ConfigError::NotFound) => {
            if burndeck_collect::path_key(&ctx.home.join(".claude"))
                != burndeck_collect::path_key(dir)
            {
                a.config_dir = Some(ctx.display_path(dir));
            }
        }
        Err(e) => return Err(crate::worker::diagnostic(paths, &e)),
    }
    Ok(a)
}

pub fn claude_setup(raw: &str, account: &str, apply: bool) -> Result<String, String> {
    let paths = Paths::from_env().ok_or("설정 폴더를 찾을 수 없습니다.")?;
    let ctx = Ctx::from_system(&paths.data_dir);
    let dir = ctx.expand_path(raw);
    let exe = std::env::current_exe().map_err(|_| "실행 파일 경로를 확인할 수 없습니다.")?;
    let profile = profile_for(&paths, &ctx, &dir, account)?;
    let InstallReport { preview, summary } = install(
        &dir,
        Path::new(&ctx.display_path(&exe)),
        account,
        ctx.fingerprint(&profile),
        apply,
    )?;
    let display = ctx.display_path(&dir);
    let example = if display
        .replace('/', "\\")
        .eq_ignore_ascii_case(r"~\.claude")
    {
        format!(
            "기본 계정은 CLAUDE_CONFIG_DIR를 비워 두세요.\n{}",
            login_lines(r"~\.claude-b", "claude-b")
        )
    } else {
        login_lines(&display, account)
    };
    Ok(format!("{preview}\n{summary}\n기존 명령은 원문 그대로 연결합니다. 입력과 저장을 포함해 1.5초 안에 끝나지 않으면 기본 상태줄을 표시합니다.\n\n{example}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_connects_only_the_selected_claude_profile_and_returns_only_a_summary() {
        let home = crate::test_dir("settings-hook");
        let ctx = Ctx::new(0, home.join("data"), &home, |_| None);
        let mut account = AccountConfig::new("claude-b", Provider::Claude, "", "B");
        account.config_dir = Some("~/.claude-b".into());
        let dir = claude::login_dir(&account, &ctx);
        fs::create_dir(&dir).unwrap();
        let original = br#"{"statusLine":{"command":"echo old"}}"#;
        fs::write(dir.join("settings.json"), original).unwrap();
        assert!(!statusline_connected(&account, &ctx));
        assert_eq!(
            apply_statusline_for_account(&account, &ctx).unwrap(),
            "settings.json.bak 백업 후 적용했습니다."
        );
        assert_eq!(fs::read(dir.join("settings.json.bak")).unwrap(), original);
        assert!(statusline_connected(&account, &ctx));
        assert_eq!(
            apply_statusline_for_account(&account, &ctx).unwrap(),
            "이미 적용되어 있습니다."
        );
        assert!(!dir.join("settings.json.bak.1").exists());
        assert!(!home.join(".claude").exists());
        account.id = "claude-c".into();
        assert!(!statusline_connected(&account, &ctx));
        account.provider = Provider::Codex;
        assert!(apply_statusline_for_account(&account, &ctx).is_err());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn setup_is_opt_in_preserves_other_fields_and_does_not_wrap_twice() {
        let dir = crate::test_dir("setup");
        let path = dir.join("settings.json");
        let exe = Path::new("test folder/burndeck.exe");
        let old =
            br#"{"extra":42,"statusLine":{"type":"command","command":"echo old","padding":2}}"#;
        fs::write(&path, old).unwrap();
        let preview = install(&dir, exe, "claude-b", 42, false).unwrap().preview;
        assert!(preview.contains("--chain") && !preview.contains("extra"));
        assert_eq!(fs::read(&path).unwrap(), old);
        let backup = dir.join("settings.json.bak");
        assert!(!backup.exists());
        install(&dir, exe, "claude-b", 42, true).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), old);
        let applied = fs::read(&path).unwrap();
        let json: Value = serde_json::from_slice(&applied).unwrap();
        assert_eq!(json["extra"], 42);
        assert_eq!(json["statusLine"]["padding"], 2);
        assert_eq!(
            json["statusLine"]["command"],
            wrapper(exe, "claude-b", 42, "echo old")
        );
        install(&dir, exe, "claude-b", 42, true).unwrap();
        assert!(!dir.join("settings.json.bak.1").exists());
        install(&dir, exe, "claude-c", 42, true).unwrap();
        assert_eq!(fs::read(dir.join("settings.json.bak.1")).unwrap(), applied);
        assert_eq!(fs::read(backup).unwrap(), old);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn setup_rejects_wrong_profile_and_preserves_compound_commands() {
        let home = crate::test_dir("profile");
        let paths = Paths::in_folder(&home);
        let ctx = Ctx::new(0, &paths.data_dir, &home, |_| None);
        let a = AccountConfig::new("claude", Provider::Claude, "", "A");
        Config {
            accounts: vec![a],
            ..Default::default()
        }
        .save(&paths.config)
        .unwrap();
        assert!(profile_for(&paths, &ctx, &home.join(".claude-b"), "claude").is_err());
        assert!(profile_for(&paths, &ctx, &home.join(".claude"), "claude").is_ok());
        for old in [
            "  echo old  ",
            "burndeck.exe statusline --account old | more",
            "echo D:/dir/burndeck.exe statusline --account old",
            r#"echo "$WORD" | grep '한글'"#,
        ] {
            let exe = Path::new(r"D:\my tools\burndeck.exe");
            let cmd = wrapper(exe, "claude", 1, old);
            assert_eq!(generated(&cmd).unwrap().2, old);
            assert_eq!(wrapper(exe, "claude", 1, &cmd), cmd);
            assert!(
                matches!(crate::cli::parse(["statusline","--account","claude","--chain-hex",cmd.rsplit_once(' ').unwrap().1].into_iter().map(String::from)),Ok(crate::cli::Command::Statusline{chain:Some(c),..}) if c==old)
            );
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn damaged_settings_are_never_replaced() {
        let dir = crate::test_dir("damaged");
        let exe = Path::new("burndeck.exe");
        let path = dir.join("settings.json");
        install(&dir, exe, "test", 42, false).unwrap();
        assert!(!path.exists());
        for bad in ["{", "[]", r#"{"statusLine":{"command":42}}"#] {
            fs::write(&path, bad).unwrap();
            assert!(install(&dir, exe, "test", 42, true).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn login_instructions_use_the_selected_folder() {
        let lines = login_lines("~/.claude-c", "claude-c");
        assert!(lines.contains(r#"$env:CLAUDE_CONFIG_DIR = "$env:USERPROFILE\.claude-c""#));
        assert!(lines.contains("claude auth login --email <계정 C 이메일>"));
        assert!(lines.ends_with(r"Remove-Item Env:\CLAUDE_CONFIG_DIR"));
    }
}
