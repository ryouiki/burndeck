//! Console-only commands. None of these initialize COM, graphics or a worker.

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read, Write};
use std::time::{Duration, Instant};

use burndeck_collect::{claude, detect, proc, util, Ctx};
use burndeck_core::{fmt, store, to_iso8601, Config, ConfigError, Provider, SourcePref};
use serde_json::json;

use crate::{paths::Paths, worker};

fn paths() -> Result<Paths, String> {
    Paths::from_env().ok_or_else(|| "설정 폴더를 찾을 수 없습니다.".into())
}

/// A missing or broken chain must not blank Claude Code's statusline. Never
/// append the capture text to a working chain, or echo its stderr.
fn chain_output(command: &str, input: Vec<u8>, started: Instant) -> Option<Vec<u8>> {
    let remaining = Duration::from_millis(70).checked_sub(started.elapsed())?;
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

pub fn statusline(account: &str, chain: Option<&str>) {
    let started = Instant::now();
    let mut input = Vec::new();
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        let _ = stdin
            .lock()
            .take(util::MAX_SMALL_FILE + 1)
            .read_to_end(&mut input);
    }
    let mut output = io::stdout().lock();
    if input.len() as u64 <= util::MAX_SMALL_FILE {
        let text = String::from_utf8_lossy(&input);
        let captured = paths().ok().map(|paths| {
            let ctx = Ctx::from_system(paths.data_dir);
            claude::statusline_capture(account, text.trim_start_matches('\u{feff}'), &ctx).text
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
) -> Result<String, String> {
    let paths = paths()?;
    let mut ctx = Ctx::from_system(&paths.data_dir);
    let config = worker::config_or_detect(&paths, &ctx).map_err(|e| worker::problem(&e))?;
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
        }
        ctx.now = util::now_epoch();
        let result = worker::fetch(&config, &account, &ctx);
        if as_json {
            let mut row = match result {
                Ok(reading) => json!({"reading": reading}),
                Err(e) => {
                    let mut failure =
                        json!({"error": {"class": e.class, "detail": fmt::error_reason(e.class)}});
                    // An empty capture proves the hook ran, even though the
                    // collector correctly classifies it as unsupported.
                    if account.provider == Provider::Claude
                        && e.detail == claude::NO_RATE_LIMITS_DETAIL
                    {
                        let file = claude::snapshot_path(&paths.data_dir, &account.id);
                        if let Ok(Some(snapshot)) = store::load_reading(&file) {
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
                    let _ = writeln!(text, "{} · {}", r.method, to_iso8601(r.as_of));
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
                        fmt::error_reason(e.class),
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
            let _ = writeln!(text, "[ ] {}", worker::problem(&e));
            Config::default_for_detected(&report.detected())
        }
    };
    for a in config
        .accounts
        .iter()
        .filter(|a| a.provider == Provider::Claude)
    {
        let path = claude::snapshot_path(&paths.data_dir, &a.id);
        let (ok, status) = match store::load_reading(&path) {
            Ok(Some(r)) => {
                let age = fmt::age(ctx.now.saturating_sub(r.as_of).max(0));
                let note = if r.is_usable() {
                    ""
                } else {
                    " · 사용량 정보 없음"
                };
                (true, format!("{age}{note}"))
            }
            Ok(None) => (false, "없음".into()),
            Err(_) => (false, "읽기 실패".into()),
        };
        let _ = writeln!(text, "{} {} 상태줄 스냅샷 · {status}", check(ok), a.id);
    }
    Ok(text.trim_end().into())
}
