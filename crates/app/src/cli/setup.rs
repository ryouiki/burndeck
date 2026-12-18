//! Explicit Claude Code settings installation. Preview is read-only. Never
//! print the rest of settings.json or attempt to log in on the user's behalf.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use burndeck_collect::{claude, util, Ctx};
use burndeck_core::store;
use serde_json::{json, Value};

use crate::paths::Paths;

const BAD_SETTINGS: &str = "settings.json의 형식을 확인하세요. 파일을 변경하지 않았습니다.";

/// Quote a command as one argument to the Git Bash statusline invocation.
/// Single quotes keep dollars, backticks and embedded double quotes literal.
fn chained(command: &str) -> String {
    if !command.contains(['"', '$', '\x60', '\\']) {
        format!(" --chain \"{command}\"")
    } else {
        format!(" --chain '{}'", command.replace('\'', "'\\''"))
    }
}

fn wrapper(exe: &Path, account: &str, previous: &str) -> String {
    let mut command = claude::statusline_command(exe, account);
    // Keep the tilde outside quotes so Git Bash expands the home folder.
    if let Some(rest) = command.strip_prefix("\"~/") {
        command = format!("~/\"{rest}");
    }
    if previous.is_empty() {
        return command;
    }
    // Reinstalling, moving the binary or changing the local alias must
    // never chain back into another copy of the helper.
    if let Some((prefix, tail)) = previous.split_once(" statusline --account ") {
        let name = prefix
            .trim_matches('"')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("");
        if name.eq_ignore_ascii_case("burndeck.exe") || name.eq_ignore_ascii_case("burndeck") {
            if let Some((_, chain)) = tail.split_once(" --chain ") {
                command.push_str(" --chain ");
                command.push_str(chain);
            }
            return command;
        }
    }
    command.push_str(&chained(previous));
    command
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

fn install(dir: &Path, exe: &Path, account: &str, apply: bool) -> Result<String, String> {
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
        Some(v) => v.as_str().ok_or(BAD_SETTINGS)?.trim(),
    };
    line["command"] = json!(wrapper(exe, account, previous));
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
    Ok(format!("{preview}\n{summary}"))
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

pub fn claude_setup(raw: &str, account: &str, apply: bool) -> Result<String, String> {
    let paths = Paths::from_env().ok_or("설정 폴더를 찾을 수 없습니다.")?;
    let ctx = Ctx::from_system(paths.data_dir);
    let dir = ctx.expand_path(raw);
    let exe = std::env::current_exe().map_err(|_| "실행 파일 경로를 확인할 수 없습니다.")?;
    let report = install(&dir, Path::new(&ctx.display_path(&exe)), account, apply)?;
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
    Ok(format!("{report}\n\n{example}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_is_opt_in_preserves_other_fields_and_does_not_wrap_twice() {
        let dir = crate::test_dir("setup");
        let path = dir.join("settings.json");
        let exe = Path::new("test folder/burndeck.exe");
        let old =
            br#"{"extra":42,"statusLine":{"type":"command","command":"echo old","padding":2}}"#;
        fs::write(&path, old).unwrap();
        let preview = install(&dir, exe, "claude-b", false).unwrap();
        assert!(preview.contains("--chain") && !preview.contains("extra"));
        assert_eq!(fs::read(&path).unwrap(), old);
        let backup = dir.join("settings.json.bak");
        assert!(!backup.exists());
        install(&dir, exe, "claude-b", true).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), old);
        let applied = fs::read(&path).unwrap();
        let json: Value = serde_json::from_slice(&applied).unwrap();
        assert_eq!(json["extra"], 42);
        assert_eq!(json["statusLine"]["padding"], 2);
        assert_eq!(
            json["statusLine"]["command"],
            r#""test folder/burndeck.exe" statusline --account claude-b --chain "echo old""#
        );
        install(&dir, exe, "claude-b", true).unwrap();
        assert!(!dir.join("settings.json.bak.1").exists());
        install(&dir, exe, "claude-c", true).unwrap();
        assert_eq!(fs::read(dir.join("settings.json.bak.1")).unwrap(), applied);
        assert_eq!(fs::read(backup).unwrap(), old);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_settings_are_never_replaced() {
        let dir = crate::test_dir("damaged");
        let exe = Path::new("burndeck.exe");
        let path = dir.join("settings.json");
        install(&dir, exe, "test", false).unwrap();
        assert!(!path.exists());
        for bad in ["{", "[]", r#"{"statusLine":{"command":42}}"#] {
            fs::write(&path, bad).unwrap();
            assert!(install(&dir, exe, "test", true).is_err());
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
