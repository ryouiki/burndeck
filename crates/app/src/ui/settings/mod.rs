//! On-demand settings. Only the HWND and a wake-up cross the login thread
//! boundary. The ephemeral URL stays in a per-attempt channel until copied.
mod actions;
mod paint;
mod state;
#[cfg(test)]
mod tests;

use burndeck_collect::{
    login::{LoginEvent, LoginHandle},
    Ctx,
};
use burndeck_core::{AccountConfig, Config, Provider, Rail, Trust};
use std::sync::mpsc::Receiver;
use windows::Win32::UI::WindowsAndMessaging::{
    EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, WM_COMMAND, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_PAINT,
    WM_SIZE,
};

use super::{App, Paths, AUTOSTART_NAME};
use crate::{
    draw::Scene,
    gfx::{self, Bitmap, Gfx, Surface},
    layout,
    theme::Palette,
    win::{self, msg, Msg, Reply, HWND},
};
use state::{Action, Controls, State, Tab, FIELDS, ROWS, SIZE};

const WM_LOGIN_EVENT: u32 = msg::USER + 3;

struct Login {
    _handle: LoginHandle,
    generation: usize,
    account: (String, Provider),
    events: Receiver<LoginEvent>,
    url: Option<String>,
}
pub(super) struct Settings {
    login: Option<Login>,
    disk_bytes: Option<Vec<u8>>,
    window: win::OptionsWindow,
    state: State,
    ctx: Ctx,
    controls: Controls,
    wheel: i32,
    pressed: Option<Action>,
}

impl App {
    pub(super) fn open_settings(&mut self, focus_account: Option<&str>) {
        self.hide_card();
        if !self.pinned {
            self.collapse(false);
        }
        if self.settings.is_none() {
            let Ok(mut window) = win::OptionsWindow::new(self.work_area(), SIZE, FIELDS.len())
            else {
                win::message_box("burndeck", "설정 창을 열 수 없습니다.");
                return;
            };
            let data = self
                .options
                .log_path
                .as_deref()
                .and_then(|p| p.parent())
                .unwrap_or(std::path::Path::new(""));
            let ctx = Ctx::from_system(data);
            let mut config = self.model.read(|m| m.displayed_config().clone());
            let mut disk_bytes = None;
            if !self.options.is_demo {
                match std::fs::read_to_string(&self.options.config_path) {
                    Ok(text) => {
                        let Ok(loaded) = Config::from_toml(&text) else {
                            win::message_box(
                                "burndeck",
                                "config.toml 형식과 설정 값을 확인한 뒤 다시 여세요.",
                            );
                            return;
                        };
                        config = loaded;
                        disk_bytes = Some(text.into_bytes());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => {
                        win::message_box("burndeck", "config.toml 파일을 읽을 수 없습니다.");
                        return;
                    }
                }
            }
            let state = State::new(config, &ctx, self.options.is_demo);
            window.configure(&Palette::get(self.theme));
            self.attachments.attach(window.hwnd);
            self.settings = Some(Box::new(Settings {
                window,
                state,
                ctx,
                login: None,
                disk_bytes,
                controls: Controls::default(),
                wheel: 0,
                pressed: None,
            }));
        }
        let settings = self.settings.as_mut().unwrap();
        if let Some(i) = focus_account.and_then(|id| {
            settings
                .state
                .saved
                .accounts
                .iter()
                .position(|a| a.id == id)
        }) {
            if i != settings.state.selected && settings.discard_allowed() {
                settings.cancel();
                settings.state.select(i, &settings.ctx);
            }
            settings.state.tab = Tab::Accounts;
        }
        // Scripted, non-activating hosts exercise the real HWND while hidden.
        if self.options.take_focus || !self.options.capture {
            settings.window.show();
        }
    }
    pub(super) fn invalidate_settings(&self) {
        if let Some(s) = &self.settings {
            s.window.invalidate();
        }
    }
    pub(super) fn settings_message(&mut self, m: &Msg) -> Reply {
        // Take ownership during dispatch so an action can also update the rail.
        let mut s = self.settings.take().unwrap();
        match m.id {
            msg::DESTROY => {
                s.window.hwnd = HWND::default();
                return Reply::Done(0);
            }
            _ if m.id == msg::CLOSE || (m.id == msg::KEYDOWN && m.wparam == msg::VK_ESCAPE) => {
                if !s.discard_allowed() {
                    self.settings = Some(s);
                }
                return Reply::Done(0);
            }
            _ => {}
        }
        let reply = s.message(self, m);
        self.settings = Some(s);
        reply
    }
}

impl Settings {
    pub(super) fn hwnd(&self) -> HWND {
        self.window.hwnd
    }

    fn effective(&self, app: &App) -> Rail {
        let mut rail = self.state.saved.rail.overlaid(&app.stored.ui);
        rail.dock = app.dock;
        rail.ghost = app.ghost;
        if !app.options.is_demo && self.state.tab == Tab::System {
            rail.autostart = win::autostart_enabled(AUTOSTART_NAME);
        }
        rail
    }

    fn draw(&mut self, app: &App) -> gfx::Result<Surface> {
        let scene = app.scene();
        self.window.configure(&scene.palette);
        let (width, height) = self.window.client();
        let mut surface = Surface::new(&app.gfx, width, height)?;
        let rail = self.effective(app);
        self.state.focus = self.window.focused();
        surface.draw(&app.gfx, |canvas| {
            self.controls =
                paint::paint(canvas, &scene, &self.state, &rail, self.window.scale, false);
        })?;
        for (i, field) in FIELDS.into_iter().enumerate() {
            let input = self.controls.inputs[i].and_then(|(rect, hint)| {
                let draft = self.state.draft.as_ref()?;
                Some((rect, draft.value(field), hint))
            });
            self.window.edit(i, input);
        }
        Ok(surface)
    }

    fn message(&mut self, app: &mut App, m: &Msg) -> Reply {
        let hit = || self.controls.hit(m.point(), self.window.scale);
        match m.id {
            WM_PAINT => {
                let surface = self.draw(app).ok();
                self.window.blit(surface.as_ref());
                return Reply::Done(0);
            }
            WM_ERASEBKGND => return Reply::Done(1),
            WM_CTLCOLOREDIT => {
                return Reply::Done(self.window.edit_color(m, &Palette::get(app.theme)))
            }
            WM_SIZE => {}
            msg::KEYDOWN if m.wparam == msg::VK_TAB => self.window.focus_next(),
            msg::KEYDOWN if m.wparam == msg::VK_RETURN => {
                // Finish the field without submitting an account or OAuth action.
                self.window.focus_parent();
            }
            msg::SYNC | msg::SETTINGCHANGE => app.sync(),
            msg::DPICHANGED => self.window.dpi_changed((m.wparam & 0xffff) as u32),
            WM_COMMAND => match (m.wparam >> 16) as u32 {
                EN_CHANGE => {
                    if let Some((i, value)) = self.window.changed(m) {
                        if self.login.is_some() {
                            self.cancel();
                        }
                        self.state.edit(FIELDS[i], value, &self.ctx);
                    }
                }
                EN_SETFOCUS | EN_KILLFOCUS => {}
                _ => return Reply::Default,
            },
            msg::MOUSEMOVE => {
                let next = hit();
                if self.state.hot == next {
                    return Reply::Done(0);
                }
                if self.state.hot.is_none() {
                    win::track_leave(m.hwnd);
                }
                self.state.hot = next;
            }
            msg::MOUSELEAVE => {
                self.state.hot = None;
                self.pressed = None;
            }
            msg::LBUTTONDOWN => {
                self.pressed = hit();
                self.window.focus_parent();
            }
            msg::LBUTTONUP => {
                if let Some(action) = self.pressed.take().filter(|&a| Some(a) == hit()) {
                    self.state.hot = None;
                    // Do not dispatch a second queued click against an old
                    // inspector after an account, tab or login change.
                    self.controls.hits.clear();
                    self.state.toast = None;
                    if let Err(reason) = self.act(app, action) {
                        self.error(reason);
                    }
                }
            }
            msg::MOUSEWHEEL if self.state.tab == Tab::Accounts => {
                self.wheel += (m.wparam >> 16) as i16 as i32;
                let delta = -(self.wheel / 120) as isize;
                self.wheel %= 120;
                let s = &mut self.state;
                s.first = s
                    .first
                    .saturating_add_signed(delta)
                    .min(s.count().saturating_sub(ROWS));
                s.hot = None;
            }
            WM_LOGIN_EVENT
                if self
                    .login
                    .as_ref()
                    .is_some_and(|l| l.generation == m.wparam) =>
            {
                self.receive(app)
            }
            _ => return Reply::Default,
        }
        self.window.invalidate();
        Reply::Done(0)
    }
}

/// Offscreen captures use only synthetic data, even when invoked on a PC
/// with real logins. There are no HWNDs or system probes on this path.
pub(crate) fn render(
    gfx: &Gfx,
    scene: &Scene<'_>,
    scale: f32,
    display: bool,
    hover: Option<usize>,
) -> gfx::Result<Bitmap> {
    let scale = layout::normalize_scale(scale);
    let ctx = Ctx::new(0, "", "", |_| None);
    let prefs = scene.display;
    let rail = Rail {
        density: prefs.density,
        caption: prefs.caption,
        metric: prefs.metric,
        idle_opacity: prefs.idle_opacity,
        show_capsule: prefs.show_capsule,
        show_rank_badges: prefs.show_rank_badges,
        dock: prefs.side.unwrap_or_default(),
        ..Default::default()
    };
    let accounts = scene
        .board
        .accounts
        .iter()
        .map(|v| {
            let mut a = AccountConfig::new(&v.id, v.provider, &v.label, &v.initial);
            a.manual = v.trust == Trust::Manual;
            if v.provider == Provider::Claude && v.id.starts_with("claude-") {
                a.config_dir = Some(format!("~/.{}", v.id));
            }
            if v.provider == Provider::Gemini {
                a.poll_minutes = Some(30);
            }
            a
        })
        .collect();
    let mut state = State::new(
        Config {
            accounts,
            rail: rail.clone(),
            ..Default::default()
        },
        &ctx,
        true,
    );
    state.select(
        hover
            .or_else(|| state.saved.accounts.iter().position(|a| a.id == "claude-b"))
            .unwrap_or(0),
        &ctx,
    );
    if display {
        state.tab = Tab::Display;
    }
    let mut surface = Surface::new(
        gfx,
        (SIZE.0 as f32 * scale).round() as u32,
        (SIZE.1 as f32 * scale).round() as u32,
    )?;
    surface.draw(gfx, |canvas| {
        paint::paint(canvas, scene, &state, &rail, scale, true);
    })?;
    Ok(surface.to_bitmap())
}
