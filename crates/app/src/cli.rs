//! Command line of the `burndeck` binary.
//!
//! ```text
//! burndeck                          the rail, on this machine's data
//! burndeck doctor
//! burndeck fetch [--account <id>] [--source official|unofficial] [--json] [--force]
//! burndeck statusline --account <id> [--chain <command>]
//! burndeck claude-setup --config-dir <dir> --account <id> [--apply]
//! burndeck --demo [variant]         the rail, on demo data
//! burndeck --self-test <dir> [--demo <variant>]
//!                                   scripted run of the real windows; PNGs into <dir>
//! burndeck --render-png <file> --view rail|hover|panel|settings|settings-display|rail-slim
//!          [--theme dark|light] [--scale 1.0] [--demo <variant>] [--hover <index>]
//!          [--backdrop none|grey|light|dark|wallpaper|#RRGGBB] [--active] [--pinned] [--ghost]
//!          [--zoom 1..8]
//! ```
//!

mod commands;
pub(crate) mod setup;
pub use commands::{doctor, fetch, statusline};
pub use setup::claude_setup;

use burndeck_core::{AccountConfig, Config, Provider, SourcePref};
use std::path::PathBuf;

use crate::demo::Variant;
use crate::layout::{MAX_SCALE, MIN_SCALE};
use crate::render::{Backdrop, View};
use crate::theme::ThemeKind;

/// What the binary was asked to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// The rail itself: no arguments, or `--demo [variant]` for demo data.
    Run {
        demo: Option<Variant>,
    },
    /// `--self-test <dir>`: drive the real windows and write what they showed.
    SelfTest {
        dir: PathBuf,
        demo: Variant,
    },
    Help,
    Version,
    Doctor,
    Statusline {
        account: String,
        chain: Option<String>,
        profile: Option<u64>,
    },
    Fetch {
        account: Option<String>,
        source: Option<SourcePref>,
        json: bool,
        force: bool,
    },
    ClaudeSetup {
        config_dir: String,
        account: String,
        apply: bool,
    },
    Render(RenderArgs),
}

/// Arguments of `--render-png`.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderArgs {
    pub out: PathBuf,
    pub view: View,
    pub theme: ThemeKind,
    pub scale: f32,
    pub demo: Variant,
    pub hover: Option<usize>,
    pub backdrop: Backdrop,
    pub active: bool,
    pub pinned: bool,
    pub ghost: bool,
    /// Repeat every pixel this many times in the saved file (1 = as rendered).
    pub zoom: u32,
}

pub const USAGE: &str = "\
사용법:
  burndeck                       레일 실행 (이미 실행 중이면 그 레일을 보여 줌)
  burndeck doctor                CLI 설치, 로그인과 Claude 스냅샷 점검
  burndeck fetch [--account <id>] [--source official|unofficial] [--json] [--force]
                                 계정별 사용량을 한 번 조회 (--force로 대기 시간 무시)
                                 --source official로 Codex 로컬 대체 조회 없이 진단
  burndeck statusline --account <id> [--chain \"<명령>\"]
                                 Claude 상태줄 입력 저장 및 출력
  burndeck claude-setup --config-dir <폴더> --account <id> [--apply]
                                 상태줄 설정 미리 보기 (--apply로 백업 후 적용)
  burndeck --version             버전 표시
  burndeck --demo [이름]         가상의 데이터로 레일 실행
  burndeck --self-test <폴더> [--demo <이름>]
                                 실제 창을 잠깐 띄워 상태별 화면을 PNG로 남기고 종료
  burndeck --render-png <파일> --view rail|hover|panel|settings|settings-display|rail-slim [옵션]
                                 화면 없이 PNG로 그리고 종료

--demo 이름: mockup(기본) | single | ten | unknown | done | signin

--render-png 옵션:
  --view rail|hover|panel|settings|settings-display|rail-slim        그릴 화면 (필수)
  --theme dark|light             테마 (기본 dark)
  --scale <배율>                 0.5~4.0 (기본 1.0, 125% 화면은 1.25)
  --demo <이름>                  그릴 데이터
  --hover <번호>                 마우스를 올린 계정 (0부터, hover 화면의 카드 대상)
  --backdrop <배경>              none(기본, 투명) | grey | light | dark | wallpaper | #RRGGBB
  --active                       레일을 호버·확장 때의 불투명도(97%)로
  --pinned, --ghost              패널의 핀·유령 단추를 켠 상태로
  --zoom <배수>                  저장할 때 픽셀을 1~8배로 키움 (픽셀 단위 확인용)
  -h, --help                     이 도움말";

fn value<I: Iterator<Item = String>>(args: &mut I, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("{flag} 뒤에 값이 필요합니다."))
}

fn choice<T>(flag: &str, text: &str, parsed: Option<T>, allowed: &str) -> Result<T, String> {
    parsed.ok_or_else(|| {
        format!("{flag} 값 \"{text}\"을(를) 알 수 없습니다. 사용할 수 있는 값: {allowed}")
    })
}

fn subcommand(name: &str, mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let (mut account, mut source, mut config_dir, mut chain) = (None, None, None, None);
    let mut profile = None;
    let (mut json, mut apply, mut force) = (false, false, false);
    while let Some(flag) = args.next() {
        match (name, flag.as_str()) {
            (_, "--help" | "-h") => return Ok(Command::Help),
            ("fetch" | "statusline" | "claude-setup", "--account") if account.is_none() => {
                let id = value(&mut args, &flag)?;
                let check = Config {
                    accounts: vec![AccountConfig::new(&id, Provider::Claude, "", "A")],
                    ..Config::default()
                };
                check
                    .validate()
                    .map_err(|_| "올바른 계정 ID를 지정하세요.")?;
                account = Some(id);
            }
            ("fetch", "--source") if source.is_none() => {
                source = Some(match value(&mut args, &flag)?.as_str() {
                    "official" => SourcePref::Official,
                    "unofficial" => SourcePref::Unofficial,
                    _ => return Err("--source는 official 또는 unofficial입니다.".into()),
                });
            }
            ("fetch", "--force") if !force => force = true,
            ("fetch", "--json") if !json => json = true,
            ("statusline", "--profile") if profile.is_none() => {
                let key = value(&mut args, &flag)?;
                profile = Some(setup::parse_key(&key).ok_or("설정 폴더 표시가 잘못되었습니다.")?);
            }
            ("statusline", "--chain-hex") if chain.is_none() => {
                chain = Some(
                    setup::decode(&value(&mut args, &flag)?)
                        .ok_or("상태줄 명령을 읽을 수 없습니다.")?,
                );
            }
            ("statusline", "--chain") if chain.is_none() => chain = Some(value(&mut args, &flag)?),
            ("claude-setup", "--config-dir") if config_dir.is_none() => {
                let dir = value(&mut args, &flag)?;
                if dir.trim().is_empty() || dir.starts_with("--") {
                    return Err("--config-dir 뒤에 폴더가 필요합니다.".into());
                }
                config_dir = Some(dir);
            }
            ("claude-setup", "--apply") if !apply => apply = true,
            _ => return Err("알 수 없거나 중복된 옵션입니다.".into()),
        }
    }
    let required = "--account 뒤에 계정 ID가 필요합니다.";
    Ok(match name {
        "fetch" => Command::Fetch {
            account,
            source,
            json,
            force,
        },
        "statusline" => Command::Statusline {
            account: account.ok_or(required)?,
            chain,
            profile,
        },
        "claude-setup" => Command::ClaudeSetup {
            config_dir: config_dir.ok_or("--config-dir 뒤에 폴더가 필요합니다.")?,
            account: account.ok_or(required)?,
            apply,
        },
        "doctor" => Command::Doctor,
        "--version" => Command::Version,
        _ => unreachable!(),
    })
}

/// Parse the arguments after the program name.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    if let Some(name) = args.next_if(|s| {
        matches!(
            s.as_str(),
            "fetch" | "doctor" | "claude-setup" | "statusline" | "--version"
        )
    }) {
        return subcommand(&name, args);
    }
    let mut out: Option<PathBuf> = None;
    let mut self_test: Option<PathBuf> = None;
    let mut view: Option<View> = None;
    let mut theme = ThemeKind::Dark;
    let mut scale = 1.0f32;
    let mut demo: Option<Variant> = None;
    let mut hover = None;
    let mut backdrop = Backdrop::None;
    let (mut active, mut pinned, mut ghost) = (false, false, false);
    let mut zoom = 1u32;
    // The first option that only means something to --render-png.
    let mut render_only: Option<String> = None;

    while let Some(arg) = args.next() {
        let flag = arg.as_str();
        match flag {
            "-h" | "--help" => return Ok(Command::Help),
            "--render-png" => out = Some(PathBuf::from(value(&mut args, flag)?)),
            "--self-test" => self_test = Some(PathBuf::from(value(&mut args, flag)?)),
            "--demo" => {
                // The name is optional: `burndeck --demo` runs the mockup.
                demo = Some(match args.next_if(|next| !next.starts_with('-')) {
                    Some(text) => choice(
                        flag,
                        &text,
                        Variant::parse(&text),
                        "mockup, single, ten, unknown, done, signin",
                    )?,
                    None => Variant::Mockup,
                });
            }
            _ => {
                render_only.get_or_insert_with(|| arg.clone());
                match flag {
                    "--view" => {
                        let text = value(&mut args, flag)?;
                        view = Some(choice(
                            flag,
                            &text,
                            View::parse(&text),
                            "rail, hover, panel, settings, settings-display, rail-slim",
                        )?);
                    }
                    "--theme" => {
                        let text = value(&mut args, flag)?;
                        theme = choice(flag, &text, ThemeKind::parse(&text), "dark, light")?;
                    }
                    "--scale" => {
                        let text = value(&mut args, flag)?;
                        let parsed = text
                            .parse::<f32>()
                            .ok()
                            .filter(|s| s.is_finite() && (MIN_SCALE..=MAX_SCALE).contains(s));
                        scale = choice(flag, &text, parsed, "0.5 이상 4.0 이하의 수")?;
                    }
                    "--hover" => {
                        let text = value(&mut args, flag)?;
                        hover = Some(choice(
                            flag,
                            &text,
                            text.parse::<usize>().ok(),
                            "0부터 세는 계정 번호",
                        )?);
                    }
                    "--backdrop" => {
                        let text = value(&mut args, flag)?;
                        backdrop = choice(
                            flag,
                            &text,
                            Backdrop::parse(&text),
                            "none, grey, light, dark, wallpaper, #RRGGBB",
                        )?;
                    }
                    "--zoom" => {
                        let text = value(&mut args, flag)?;
                        let parsed = text.parse::<u32>().ok().filter(|z| (1..=8).contains(z));
                        zoom = choice(flag, &text, parsed, "1 이상 8 이하의 정수")?;
                    }
                    "--active" => active = true,
                    "--pinned" => pinned = true,
                    "--ghost" => ghost = true,
                    other => return Err(format!("알 수 없는 인자입니다: {other}")),
                }
            }
        }
    }

    match (out, self_test) {
        (Some(_), Some(_)) => Err("--render-png와 --self-test는 함께 쓸 수 없습니다.".to_string()),
        (Some(out), None) => {
            if out.as_os_str().is_empty() {
                return Err("--render-png 뒤에 파일 이름이 필요합니다.".to_string());
            }
            let view = view.ok_or("--render-png에는 --view rail|hover|panel|settings|settings-display|rail-slim이 필요합니다.")?;
            Ok(Command::Render(RenderArgs {
                out,
                view,
                theme,
                scale,
                demo: demo.unwrap_or(Variant::Mockup),
                hover,
                backdrop,
                active,
                pinned,
                ghost,
                zoom,
            }))
        }
        (None, _) if render_only.is_some() => Err(format!(
            "{}은(는) --render-png와 함께 써야 합니다.",
            render_only.unwrap_or_default()
        )),
        (None, Some(dir)) => {
            if dir.as_os_str().is_empty() {
                return Err("--self-test 뒤에 폴더 이름이 필요합니다.".to_string());
            }
            Ok(Command::SelfTest {
                dir,
                demo: demo.unwrap_or(Variant::Mockup),
            })
        }
        (None, None) => Ok(Command::Run { demo }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Color;

    fn parse_str(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn collector_commands_require_valid_local_aliases_and_explicit_sources() {
        assert_eq!(parse_str(&["doctor"]), Ok(Command::Doctor));
        assert!(matches!(
            parse_str(&["fetch", "--force"]),
            Ok(Command::Fetch { force: true, .. })
        ));
        assert!(parse_str(&["fetch", "--force", "--force"]).is_err());
        assert_eq!(parse_str(&["--version"]), Ok(Command::Version));
        assert_eq!(
            parse_str(&[
                "fetch",
                "--json",
                "--source",
                "unofficial",
                "--account",
                "claude-a"
            ]),
            Ok(Command::Fetch {
                account: Some("claude-a".into()),
                source: Some(SourcePref::Unofficial),
                force: false,
                json: true
            })
        );
        assert_eq!(
            parse_str(&["statusline", "--chain", "echo hi", "--account", "claude-b"]),
            Ok(Command::Statusline {
                account: "claude-b".into(),
                profile: None,
                chain: Some("echo hi".into())
            })
        );
        assert_eq!(
            parse_str(&[
                "claude-setup",
                "--config-dir",
                "a b",
                "--account",
                "claude-b"
            ]),
            Ok(Command::ClaudeSetup {
                config_dir: "a b".into(),
                account: "claude-b".into(),
                apply: false
            })
        );
        for args in [
            &["fetch", "--source", "official-then-unofficial"][..],
            &["statusline", "--account", "../wrong"],
            &["claude-setup", "--apply", "--account", "a"],
            &["claude-setup", "--config-dir", "--apply", "--account", "a"],
            &["doctor", "--apply"],
        ] {
            assert!(parse_str(args).is_err());
        }
    }

    #[test]
    fn no_arguments_runs_the_rail() {
        assert_eq!(parse_str(&[]), Ok(Command::Run { demo: None }));
        assert_eq!(parse_str(&["--help"]), Ok(Command::Help));
        assert_eq!(parse_str(&["--view", "rail", "-h"]), Ok(Command::Help));
    }

    #[test]
    fn demo_and_self_test() {
        assert_eq!(
            parse_str(&["--demo"]),
            Ok(Command::Run {
                demo: Some(Variant::Mockup)
            })
        );
        assert_eq!(
            parse_str(&["--demo", "ten"]),
            Ok(Command::Run {
                demo: Some(Variant::Ten)
            })
        );
        assert_eq!(
            parse_str(&["--self-test", "out/st"]),
            Ok(Command::SelfTest {
                dir: PathBuf::from("out/st"),
                demo: Variant::Mockup
            })
        );
        assert_eq!(
            parse_str(&["--demo", "signin", "--self-test", "st"]),
            Ok(Command::SelfTest {
                dir: PathBuf::from("st"),
                demo: Variant::SignIn
            })
        );
        // `--demo` directly before another option keeps its default.
        assert_eq!(
            parse_str(&["--demo", "--self-test", "st"]),
            Ok(Command::SelfTest {
                dir: PathBuf::from("st"),
                demo: Variant::Mockup
            })
        );
        let err = |args: &[&str]| parse_str(args).unwrap_err();
        assert!(err(&["--demo", "eleven"]).contains("mockup"));
        assert!(err(&["--self-test"]).contains("값이 필요"));
        assert!(err(&["--self-test", ""]).contains("폴더"));
        assert!(err(&["--self-test", "st", "--scale", "2"]).contains("--render-png"));
        assert!(err(&["--demo", "--theme", "light"]).contains("--theme"));
        assert!(err(&[
            "--self-test",
            "st",
            "--render-png",
            "x.png",
            "--view",
            "rail"
        ])
        .contains("함께 쓸 수 없습니다"));
        assert!(USAGE.contains("--self-test") && USAGE.contains("--demo"));
    }

    #[test]
    fn render_arguments() {
        let Ok(Command::Render(a)) = parse_str(&["--render-png", "out/rail.png", "--view", "rail"])
        else {
            panic!("expected a render command");
        };
        assert_eq!(a.out, PathBuf::from("out/rail.png"));
        assert_eq!(
            (a.view, a.theme, a.scale, a.demo, a.hover, a.backdrop),
            (
                View::Rail,
                ThemeKind::Dark,
                1.0,
                Variant::Mockup,
                None,
                Backdrop::None
            )
        );
        assert!(!a.active && !a.pinned && !a.ghost);
        assert_eq!(a.zoom, 1);

        // Any order, every option.
        let Ok(Command::Render(a)) = parse_str(&[
            "--hover",
            "4",
            "--scale",
            "1.5",
            "--theme",
            "light",
            "--view",
            "HOVER",
            "--demo",
            "ten",
            "--backdrop",
            "#336699",
            "--active",
            "--pinned",
            "--ghost",
            "--zoom",
            "3",
            "--render-png",
            "x.png",
        ]) else {
            panic!("expected a render command");
        };
        assert_eq!(
            (a.view, a.theme, a.scale, a.demo, a.hover),
            (View::Hover, ThemeKind::Light, 1.5, Variant::Ten, Some(4))
        );
        assert_eq!(a.backdrop, Backdrop::Solid(Color::hex(0x336699)));
        assert!(a.active && a.pinned && a.ghost);
        assert_eq!(a.zoom, 3);
    }

    #[test]
    fn mistakes_are_explained_in_korean() {
        let err = |args: &[&str]| parse_str(args).unwrap_err();
        assert!(err(&["--render-png", "x.png"]).contains("--view"));
        assert!(err(&["--render-png"]).contains("값이 필요"));
        assert!(err(&["--render-png", "x.png", "--view"]).contains("값이 필요"));
        assert!(err(&["--render-png", "x.png", "--view", "slim"]).contains("rail, hover, panel"));
        assert!(err(&[
            "--render-png",
            "x.png",
            "--view",
            "rail",
            "--theme",
            "sepia"
        ])
        .contains("dark, light"));
        for bad in ["0", "9", "nan", "inf", "big", "-1"] {
            assert!(
                err(&["--render-png", "x.png", "--view", "rail", "--scale", bad])
                    .contains("--scale"),
                "{bad}"
            );
        }
        assert!(err(&[
            "--render-png",
            "x.png",
            "--view",
            "rail",
            "--demo",
            "eleven"
        ])
        .contains("mockup"));
        assert!(
            err(&["--render-png", "x.png", "--view", "rail", "--hover", "-2"]).contains("--hover")
        );
        assert!(err(&[
            "--render-png",
            "x.png",
            "--view",
            "rail",
            "--backdrop",
            "plaid"
        ])
        .contains("wallpaper"));
        assert!(
            err(&["--render-png", "x.png", "--view", "rail", "--zoom", "0"]).contains("--zoom")
        );
        assert!(err(&["--frobnicate"]).contains("--frobnicate"));
        assert!(err(&["--view", "rail"]).contains("--render-png"));
        assert!(err(&["--render-png", "", "--view", "rail"]).contains("파일"));
        assert!(USAGE.contains("--render-png") && USAGE.contains("--hover"));
    }
}
