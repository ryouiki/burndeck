//! The `burndeck` binary. See `burndeck::cli` for the command line.
//!
//! It is a GUI program (no console window when started from the Start menu
//! or at sign-in); the command line tools borrow the terminal they were
//! started from for their output.

#![windows_subsystem = "windows"]

use std::io::{self, Write};
use std::process::ExitCode;

use burndeck::cli::{self, Command, RenderArgs};
use burndeck::gfx::Gfx;
use burndeck::{demo, render, ui, win};

fn render_png(args: &RenderArgs) -> Result<String, String> {
    let demo = demo::demo(args.demo);
    let gfx = Gfx::new().map_err(|e| format!("그래픽 초기화 실패: {e}"))?;
    let request = render::Request {
        board: &demo.board,
        clock: demo.clock,
        next_poll: demo.next_poll,
        view: args.view,
        theme: args.theme,
        scale: args.scale,
        hover: args.hover,
        active: args.active,
        pinned: args.pinned,
        ghost: args.ghost,
        backdrop: args.backdrop,
    };
    let bitmap = render::render(&gfx, &request).map_err(|e| format!("렌더링 실패: {e}"))?;
    if let Some(dir) = args.out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("폴더를 만들 수 없습니다 ({}): {e}", dir.display()))?;
    }
    let bitmap = if args.zoom > 1 {
        bitmap.zoomed(args.zoom)
    } else {
        bitmap
    };
    bitmap
        .save_png(&args.out)
        .map_err(|e| format!("PNG 저장 실패 ({}): {e}", args.out.display()))?;
    Ok(format!(
        "{} ({}x{}, {} {} {}%, 글꼴 {})",
        args.out.display(),
        bitmap.width(),
        bitmap.height(),
        args.view.as_str(),
        args.theme.as_str(),
        (args.scale * 100.0).round(),
        gfx.font_family(),
    ))
}

fn print_result(result: Result<String, String>) -> ExitCode {
    match result {
        Ok(summary) => {
            let _ = writeln!(io::stdout(), "{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            let _ = writeln!(io::stderr(), "burndeck: {message}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args_os()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .peekable();
    let statusline = args.peek().is_some_and(|s| s == "statusline");
    let command = cli::parse(args);
    if let Ok(Command::Run { demo }) = command {
        // The rail has no console: a failure to start is shown in a box.
        return match ui::run(demo) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                win::message_box("burndeck", &message);
                ExitCode::FAILURE
            }
        };
    }

    win::attach_parent_console();
    match command {
        Ok(Command::Statusline {
            account,
            chain,
            profile,
        }) => {
            cli::statusline(&account, chain.as_deref(), profile);
            ExitCode::SUCCESS
        }
        Err(_) if statusline => {
            let _ = writeln!(io::stdout(), "[Claude]");
            ExitCode::SUCCESS
        }
        Ok(Command::Fetch {
            account,
            source,
            json,
            force,
        }) => print_result(cli::fetch(account.as_deref(), source, json, force)),
        Ok(Command::ClaudeSetup {
            config_dir,
            account,
            apply,
        }) => print_result(cli::claude_setup(&config_dir, &account, apply)),
        Ok(Command::Doctor) => print_result(cli::doctor()),
        Ok(Command::Version) => print_result(Ok(format!("burndeck {}", env!("CARGO_PKG_VERSION")))),
        Ok(Command::Run { .. }) => ExitCode::SUCCESS,
        Ok(Command::Help) => print_result(Ok(cli::USAGE.to_string())),
        Ok(Command::Render(args)) => print_result(render_png(&args)),
        Ok(Command::SelfTest { dir, demo }) => match ui::self_test(&dir, demo) {
            Ok((report, passed)) => {
                print!("{report}");
                if passed {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(message) => {
                eprintln!("burndeck: {message}");
                ExitCode::FAILURE
            }
        },
        Err(message) => {
            eprintln!("burndeck: {message}\n\n{}", cli::USAGE);
            ExitCode::from(2)
        }
    }
}
