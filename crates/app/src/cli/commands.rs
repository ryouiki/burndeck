//! Console-only commands. None of these initialize COM, graphics or a worker.

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read, Write};
use std::time::{Duration, Instant};

use burndeck_collect::{claude, codex, detect, proc, util, Ctx};
use burndeck_core::{fmt, to_iso8601, Config, ConfigError, Provider, SourcePref};
use serde_json::json;

use crate::{paths::Paths, worker};

fn paths() -> Result<Paths, String> {
    Paths::from_env().ok_or_else(|| "설정 폴더를 찾을 수 없습니다.".into())
}

/// A missing or broken chain must not blank Claude Code's statusline. Never
/// append the capture text to a working chain, or echo its stderr.
fn chain_output(command: &str, input: Vec<u8>, started: Instant) -> Option<Vec<u8>> {
    let remaining = Duration::from_millis(1500).checked_sub(started.elapsed())?;
    let cmd = proc::Cmd::statusline_chain(command)?
        .stdin(input)
        .timeout(remaining)
        .stdout_cap(64 * 1024);
    let output = proc::run(&cmd).ok()?;
    (output.exit_code == Some(0)
        && !output.stdout_truncated
        && !output.stdout.trim_ascii().is_empty())
    .then_some(output.stdout)
}

fn read_input(mut reader: impl Read + Send + 'static, limit: Duration) -> Option<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    // This one-shot helper exits even if the producer never closes its pipe.
    std::thread::Builder::new()
        .spawn(move || {
            let mut bytes = Vec::new();
            if (&mut reader)
                .take(util::MAX_SMALL_FILE + 1)
                .read_to_end(&mut bytes)
                .is_ok()
            {
                let _ = tx.send(bytes);
            }
        })
        .ok()?;
    rx.recv_timeout(limit).ok()
}

pub fn statusline(account: &str, chain: Option<&str>, profile: Option<u64>) {
    let started = Instant::now();
    let stdin = io::stdin();
    let input = if stdin.is_terminal() {
        Vec::new()
    } else if let Some(bytes) = read_input(stdin, Duration::from_millis(300)) {
        bytes
    } else {
        let _ = writeln!(io::stdout(), "[Claude]");
        return;
    };
    let mut output = io::stdout().lock();
    if input.len() as u64 <= util::MAX_SMALL_FILE {
        let text = String::from_utf8_lossy(&input);
        let captured = paths().ok().and_then(|paths| {
            let ctx = Ctx::from_system(&paths.data_dir);
            let configured = match Config::load(&paths.config) {
                Ok(config) => Some(config.account(account)?.clone()),
                Err(ConfigError::NotFound) => None,
                Err(_) => return None,
            };
            let key = if let Some(a) = configured {
                if a.provider != Provider::Claude {
                    return None;
                }
                let expected = ctx.fingerprint(&a);
                if profile.is_some_and(|p| p != expected) {
                    return None;
                }
                expected
            } else {
                profile.unwrap_or_else(|| {
                    ctx.fingerprint(&burndeck_core::AccountConfig::new(
                        account,
                        Provider::Claude,
                        "",
                        "A",
                    ))
                })
            };
            Some(
                claude::capture_bound(account, key, text.trim_start_matches('\u{feff}'), &ctx).text,
            )
        });
        if let Some(bytes) = chain.and_then(|cmd| chain_output(cmd, input, started)) {
            let _ = output.write_all(&bytes);
            return;
        }
        if let Some(text) = captured {
            let _ = writeln!(output, "{text}");
            return;
        }
    }
    let _ = writeln!(output, "[Claude]");
}

/// One-shot diagnostics do not race the rail's state/history writes.
pub fn fetch(
    id: Option<&str>,
    source: Option<SourcePref>,
    as_json: bool,
    force: bool,
) -> Result<String, String> {
    let paths = paths()?;
    let mut ctx = Ctx::from_system(&paths.data_dir);
    let config =
        worker::config_or_detect(&paths, &ctx).map_err(|e| worker::diagnostic(&paths, &e))?;
    let mut rows = Vec::new();
    let mut text = String::new();
    for original in config
        .accounts
        .iter()
        .filter(|a| id.map_or_else(|| a.is_polled(), |wanted| a.id == wanted))
    {
        let mut account = original.clone();
        if let Some(source) = source {
            account.source = source;
            if source == SourcePref::Official {
                // A diagnostic explicitly requesting the official source
                // must surface its failure even when a local sample exists.
                account.local_fallback = false;
            }
        }
        ctx.now = util::now_epoch();
        let result = worker::fetch(&config, &account, &ctx, force);
        if as_json {
            let mut row = match result {
                Ok(reading) => json!({"reading": reading}),
                Err(e) => {
                    let detail = fmt::fetch_error_reason(account.provider, &e);
                    let mut failure = json!({"error": {"class": e.class, "detail": detail}});
                    // An empty capture proves the hook ran, even though the
                    // collector correctly classifies it as unsupported.
                    if account.provider == Provider::Claude
                        && e.detail == claude::NO_RATE_LIMITS_DETAIL
                    {
                        if let Ok(Some(snapshot)) = claude::bound_snapshot(&account, &ctx) {
                            if snapshot.windows.is_empty()
                                && snapshot.method == claude::METHOD_STATUSLINE
                                && snapshot.plan.is_none()
                            {
                                failure["snapshot"] = json!(snapshot);
                                failure["error"]["detail"] =
                                    json!("상태줄에 현재 사용량 정보가 없습니다.");
                            }
                        }
                    }
                    failure
                }
            };
            row["provider"] = json!(account.provider);
            rows.push(row);
        } else {
            let _ = write!(text, "{} · ", account.provider.display_name());
            match result {
                Ok(r) => {
                    let method: &str = if account.provider == Provider::Codex
                        && r.method == codex::METHOD_ROLLOUT
                    {
                        "로컬 기록 (rollout)"
                    } else {
                        &r.method
                    };
                    let _ = writeln!(text, "{method} · {}", to_iso8601(r.as_of));
                    for window in r.windows {
                        let reset = window
                            .resets_at
                            .map(to_iso8601)
                            .unwrap_or_else(|| "미정".into());
                        let _ = writeln!(
                            text,
                            "  {} {} · 리셋 {reset}",
                            window.label,
                            fmt::percent_opt(window.used)
                        );
                    }
                }
                Err(e) => {
                    let _ = writeln!(
                        text,
                        "{} ({})",
                        fmt::fetch_error_reason(account.provider, &e),
                        e.class.as_str()
                    );
                }
            }
        }
    }
    if as_json {
        let value = if id.is_some() {
            rows.pop().ok_or("설정에 해당 계정이 없습니다.")?
        } else {
            json!(rows)
        };
        Ok(value.to_string())
    } else if text.is_empty() && id.is_some() {
        Err("설정에 해당 계정이 없습니다.".into())
    } else if text.is_empty() {
        Ok("조회할 계정이 없습니다.".into())
    } else {
        Ok(text.trim_end().into())
    }
}

fn check(present: bool) -> &'static str {
    if present {
        "[✓]"
    } else {
        "[ ]"
    }
}

pub fn doctor() -> Result<String, String> {
    let paths = paths()?;
    let ctx = Ctx::from_system(&paths.data_dir);
    let report = detect::doctor(&ctx);
    let mut text = String::from("burndeck 점검 결과\n");
    for provider in &report.providers {
        let version = provider.version.as_deref().unwrap_or("");
        let _ = writeln!(
            text,
            "{} {} CLI {version}",
            check(provider.exe_found()),
            provider.provider.display_name()
        );
        for note in &provider.notes {
            let _ = writeln!(text, "    {note}");
        }
        for (i, login) in provider.logins.iter().enumerate() {
            let location = if login.config_dir.is_none() {
                "기본".into()
            } else {
                format!("추가 {i}")
            };
            let _ = writeln!(
                text,
                "  {} {location} 로그인 {}",
                check(login.present),
                login.plan.as_deref().unwrap_or("")
            );
            for note in &login.notes {
                let _ = writeln!(text, "    {note}");
            }
        }
    }
    let config = match Config::load(&paths.config) {
        Ok(config) => {
            text.push_str("[✓] config.toml\n");
            config
        }
        Err(ConfigError::NotFound) => {
            text.push_str("[ ] config.toml 없음 · 감지한 계정 기준\n");
            Config::default_for_detected(&report.detected())
        }
        Err(e) => {
            let _ = writeln!(text, "[ ] {}", worker::diagnostic(&paths, &e));
            Config::default_for_detected(&report.detected())
        }
    };
    snapshot_checks(&config, &ctx, &mut text);
    Ok(text.trim_end().into())
}

fn snapshot_checks(config: &Config, ctx: &Ctx, text: &mut String) {
    for a in config
        .accounts
        .iter()
        .filter(|a| a.provider == Provider::Claude)
    {
        let (ok, status) = match claude::bound_snapshot(a, ctx) {
            Ok(Some(r)) => {
                let age = fmt::age(ctx.now.saturating_sub(r.as_of).max(0));
                let stale =
                    ctx.now.saturating_sub(r.as_of) > i64::from(config.poll_minutes_for(a)) * 60;
                if !r.is_usable() {
                    (false, format!("{age} · 사용량 정보 없음"))
                } else if stale {
                    (false, format!("{age} · 오래된 값"))
                } else {
                    (true, format!("{age} · 사용량 확인"))
                }
            }
            Ok(None) => (false, "없음".into()),
            Err(_) => (false, "읽기 실패".into()),
        };
        let hook = super::setup::statusline_connected(a, ctx);
        let _ = writeln!(
            text,
            "{} {} 상태줄 연결 · {}",
            check(hook),
            a.id,
            if hook {
                "설정 폴더 일치"
            } else {
                "미설치 또는 ID·폴더 불일치"
            }
        );
        let _ = writeln!(text, "{} {} 상태줄 스냅샷 · {status}", check(ok), a.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn doctor_requires_matching_hooks_and_recent_numbers() {
        let home = crate::test_dir("hook-checks");
        let ctx = Ctx::new(1_797_484_800, home.join("data"), &home, |_| None);
        let a = burndeck_core::AccountConfig::new("claude", Provider::Claude, "", "A");
        let config = Config {
            accounts: vec![a.clone()],
            ..Default::default()
        };
        let check = |ctx: &Ctx| {
            let mut s = String::new();
            snapshot_checks(&config, ctx, &mut s);
            s
        };
        assert!(check(&ctx).contains("미설치"));
        let path = claude::settings_path(&a, &ctx);
        for (id, expected) in [("other", false), ("claude", true)] {
            let command = format!(
                "D:/'my tools/burndeck.exe' statusline --account {id} --profile {:016x}",
                ctx.fingerprint(&a)
            );
            burndeck_core::store::write_json_atomic(
                &path,
                &json!({"statusLine":{"command":command}}),
            )
            .unwrap();
            assert_eq!(check(&ctx).contains("설정 폴더 일치"), expected);
        }
        claude::capture_for(&a, "{}", &ctx);
        assert!(check(&ctx).contains("사용량 정보 없음"));
        claude::capture_for(
            &a,
            r#"{"rate_limits":{"seven_day":{"used_percentage":40}}}"#,
            &ctx,
        );
        assert!(check(&ctx).contains("사용량 확인"));
        assert!(check(&ctx.clone().with_now(ctx.now + 601)).contains("오래된 값"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn stalled_statusline_input_has_a_deadline() {
        let (read, write) = std::io::pipe().unwrap();
        let start = Instant::now();
        assert!(read_input(read, Duration::from_millis(50)).is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(write);
    }
}
