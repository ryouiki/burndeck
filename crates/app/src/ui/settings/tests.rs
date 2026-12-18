use super::*;
use crate::{
    demo::Variant,
    model::Shared,
    theme::ThemeKind,
    ui::{demo_model, Options},
    win::Host,
};
use burndeck_core::{Detected, RailDensity, SourcePref};
use state::{merge, Field};
use windows::{
    core::w,
    Win32::UI::WindowsAndMessaging::{IsWindow, SetWindowTextW, WS_CLIPCHILDREN, WS_EX_LAYERED},
};

#[test]
fn draft_validation_and_scan_preserve_aliases() {
    let ctx = Ctx::new(0, "", r"C:\demo", |_| None);
    let mut config = Config::default();
    merge(&mut config, &[Detected::new(Provider::Claude)], &ctx);
    config.accounts[0].id = "personal".into();
    merge(
        &mut config,
        &[
            Detected::new(Provider::Claude),
            Detected::new(Provider::Claude).with_config_dir(r"~\.claude-b"),
        ],
        &ctx,
    );
    assert_eq!(config.accounts.len(), 2);
    let mut state = State::new(config, &ctx, true);
    state.add(&ctx);
    assert_eq!(state.account(2).config_dir.as_deref(), Some("~/.claude-c"));
    state.edit(Field::Id, "personal".into(), &ctx);
    assert!(state.candidate(&ctx).is_err());
    state.edit(Field::Id, "valid".into(), &ctx);
    state.edit(Field::Poll, "NaN".into(), &ctx);
    assert!(state.candidate(&ctx).is_err());
    state.edit(Field::Poll, "".into(), &ctx);
    state.edit(Field::Initial, "한글".into(), &ctx);
    assert_eq!(state.candidate(&ctx).unwrap().accounts.len(), 3);
    state.provider(Provider::Gemini, &ctx);
    let next = state.candidate(&ctx).unwrap();
    assert!(next.accounts[2].config_dir.is_none());
    assert_eq!(next.accounts[2].source, SourcePref::Official);
    assert_eq!(state.saved.accounts.len(), 2);
}

fn hidden() -> (Host<App>, Shared) {
    let shared = Shared::new(demo_model(Variant::Mockup, true));
    let host = App::create_hidden(
        Options {
            is_demo: true,
            class: "burndeck.settings.test".into(),
            config_path: Default::default(),
            state_path: None,
            log_path: None,
            tray: false,
            appbar: false,
            take_focus: false,
            capture: true,
            theme: Some(ThemeKind::Dark),
        },
        shared.clone(),
    )
    .unwrap();
    (host, shared)
}

#[test]
fn real_edit_notifies_host_and_closing_releases_all_windows() {
    let (host, shared) = hidden();
    let hwnd = host
        .with(|app| {
            assert!(app.settings.is_none());
            app.open_settings(Some("gemini-ent"));
            let s = app.settings.as_ref().unwrap();
            assert_eq!(s.state.account(s.state.selected).id, "gemini-ent");
            s.hwnd()
        })
        .unwrap();
    let (style, extended) = win::window_styles(hwnd);
    assert_ne!(style & WS_CLIPCHILDREN.0, 0);
    assert_eq!(extended & WS_EX_LAYERED.0, 0);
    host.send(hwnd, WM_PAINT, 0, 0);
    let child = host
        .with(|app| {
            app.settings
                .as_ref()
                .unwrap()
                .window
                .child(Field::Label as usize)
        })
        .unwrap();
    // SAFETY: the child belongs to this hidden test parent on this thread.
    unsafe {
        SetWindowTextW(child, w!("테스트 이름")).unwrap();
    }
    let click = |action: Action| {
        host.send(hwnd, WM_PAINT, 0, 0);
        let point = host
            .with(|app| {
                let s = app.settings.as_ref().unwrap();
                let rect = s
                    .controls
                    .hits
                    .iter()
                    .find(|(_, a)| *a == action)
                    .unwrap()
                    .0;
                let scale = s.window.scale;
                (rect.cx() * scale) as isize | (((rect.cy() * scale) as isize) << 16)
            })
            .unwrap();
        host.send(hwnd, msg::LBUTTONDOWN, 0, point);
        host.send(hwnd, msg::LBUTTONUP, 0, point);
    };
    click(Action::Tab(Tab::Display));
    click(Action::Density(1));
    click(Action::Theme(2));
    assert_eq!(shared.read(|m| m.config.rail.density), RailDensity::Slim);
    assert_ne!(
        shared.read(|m| m.config.account("gemini-ent").unwrap().label.clone()),
        "테스트 이름"
    );
    click(Action::Tab(Tab::Doctor));
    click(Action::Poll(15));
    click(Action::Tab(Tab::System));
    click(Action::Autostart);
    click(Action::Tab(Tab::Accounts));
    click(Action::Save);
    assert_eq!(
        shared.read(|m| m.config.account("gemini-ent").unwrap().label.clone()),
        "테스트 이름"
    );
    host.send(hwnd, msg::CLOSE, 0, 0);
    // SAFETY: IsWindow accepts handles to previously destroyed windows.
    unsafe {
        assert!(!IsWindow(child).as_bool() && !IsWindow(hwnd).as_bool());
    }
    host.with(|app| {
        assert!(app.settings.is_none());
        assert_eq!(app.theme, ThemeKind::Light);
        app.open_settings(None);
        app.quit();
        assert!(app.settings.is_none());
    });
}

#[test]
fn offscreen_layout_keeps_controls_separate_and_gemini_official_only() {
    let gfx = Gfx::new().unwrap();
    let ctx = Ctx::new(0, "", "", |_| None);
    let mut s = State::new(crate::demo::inputs(Variant::Ten).0, &ctx, true);
    let board = crate::demo::board(Variant::Ten);
    let mut surface = Surface::new(&gfx, 1000, 750).unwrap();
    for tab in [Tab::Accounts, Tab::Display, Tab::Doctor, Tab::System] {
        s.tab = tab;
        for provider in Provider::ALL {
            s.provider(provider, &ctx);
            let scene = Scene {
                display: Default::default(),
                board: &board,
                clock: crate::demo::CLOCK,
                next_poll: None,
                palette: Palette::light(),
                refreshing: false,
                retry_minutes: None,
            };
            surface
                .draw(&gfx, |canvas| {
                    let controls = paint::paint(canvas, &scene, &s, &s.saved.rail, 1.25, true);
                    let mut rects: Vec<_> = controls.hits.iter().map(|&(r, _)| r).collect();
                    rects.extend(controls.inputs.iter().flatten().map(|&(r, _)| r));
                    for (i, r) in rects.iter().enumerate() {
                        assert!(r.x >= 0. && r.y >= 0. && r.right() <= 800. && r.bottom() <= 600.);
                        for other in &rects[..i] {
                            assert!(!r.intersects(other), "{tab:?} {r:?} {other:?}");
                        }
                    }
                    if provider == Provider::Gemini && tab == Tab::Accounts {
                        assert!(controls.inputs[Field::Dir as usize].is_none());
                        assert!(!controls.hits.iter().any(|(_, a)| matches!(
                            a,
                            Action::Source(
                                SourcePref::Unofficial | SourcePref::OfficialThenUnofficial
                            )
                        )));
                    }
                })
                .unwrap();
        }
    }
}

#[test]
fn suggestions_and_candidates_resolve_profile_aliases() {
    let ctx = Ctx::new(0, "", r"C:\demo", |_| None);
    for p in [Provider::Claude, Provider::Codex, Provider::Grok] {
        let mut a = AccountConfig::new("alias", p, "", "A");
        a.config_dir = Some(format!(r"%USERPROFILE%\.{}-B\", p.as_str()));
        let mut s = State::new(
            Config {
                accounts: vec![a],
                ..Default::default()
            },
            &ctx,
            true,
        );
        assert!(s.candidate(&ctx).is_ok());
        s.add(&ctx);
        s.provider(p, &ctx);
        assert_eq!(
            s.account(1).config_dir,
            Some(format!("~/.{}-c", p.as_str()))
        );
        s.edit(Field::Dir, format!(" ~/.{}-b ", p.as_str()), &ctx);
        assert!(s.candidate(&ctx).is_err());
        s.saved.accounts[0].config_dir = None;
        s.edit(Field::Dir, format!(r"C:\demo\.{}", p.as_str()), &ctx);
        assert!(s.candidate(&ctx).is_err());
    }
}

#[test]
fn claude_folder_picker_and_typed_defaults_use_no_override() {
    let ctx = Ctx::new(0, "", r"C:\demo", |_| None);
    let mut s = State::new(Config::default(), &ctx, true);
    s.add(&ctx);
    for dir in ["~/.claude", r"%USERPROFILE%\.CLAUDE\", r"C:\demo\.claude"] {
        s.edit(Field::Dir, dir.into(), &ctx);
        let a = &s.candidate(&ctx).unwrap().accounts[0];
        assert!(a.config_dir.is_none());
        assert_eq!(
            burndeck_collect::claude::state_file(a, &ctx),
            ctx.home.join(".claude.json")
        );
    }
}

#[test]
fn demo_menu_omits_the_real_config() {
    let (host, _) = hidden();
    host.with(|app| {
        let Reply::Menu { entries, .. } = app.menu(0, 0) else {
            panic!()
        };
        assert!(!entries
            .iter()
            .any(|entry| matches!(entry,win::MenuEntry::Item{id,..} if *id==crate::ui::ID_CONFIG)));
    })
    .unwrap();
}

#[test]
fn settings_tab_enter_ime_and_escape_use_the_edit_owner() {
    use windows::Win32::UI::WindowsAndMessaging::{WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION};
    let (host, _) = hidden();
    let hwnd = host
        .with(|app| {
            app.open_settings(None);
            app.settings.as_ref().unwrap().hwnd()
        })
        .unwrap();
    host.send(hwnd, WM_PAINT, 0, 0);
    let child = host
        .with(|app| app.settings.as_ref().unwrap().window.child(0))
        .unwrap();
    let focused = || {
        host.with(|app| app.settings.as_ref().unwrap().window.focused())
            .unwrap()
    };
    host.send(hwnd, msg::KEYDOWN, msg::VK_TAB, 0);
    assert_eq!(focused(), Some(0));
    host.send(child, WM_IME_STARTCOMPOSITION, 0, 0);
    assert!(win::post(child.0 as isize, msg::KEYDOWN, msg::VK_RETURN, 0));
    host.pump(true);
    assert_eq!(focused(), Some(0));
    host.send(child, WM_IME_ENDCOMPOSITION, 0, 0);
    assert!(win::post(child.0 as isize, msg::KEYDOWN, msg::VK_RETURN, 0));
    host.pump(true);
    assert_eq!(focused(), None);
    assert!(win::post(child.0 as isize, msg::KEYDOWN, msg::VK_ESCAPE, 0));
    host.pump(true);
    assert!(host.with(|app| app.settings.is_none()).unwrap());
}
