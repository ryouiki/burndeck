//! The `burndeck` binary. See `burndeck::cli` for the command line.
//!
//! It is a GUI program (no console window when started from the Start menu
//! or at sign-in); the command line tools borrow the terminal they were
//! started from for their output.

#![windows_subsystem = "windows"]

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

fn main() -> ExitCode {
    let command = cli::parse(std::env::args().skip(1));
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
        Ok(Command::Run { .. }) => ExitCode::SUCCESS,
        Ok(Command::Help) => {
            println!("{}", cli::USAGE);
            ExitCode::SUCCESS
        }
        Ok(Command::Render(args)) => match render_png(&args) {
            Ok(summary) => {
                println!("{summary}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("burndeck: {message}");
                ExitCode::FAILURE
            }
        },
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
