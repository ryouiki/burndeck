//! The live window: the rail, its hover card, the expanded panel, the
//! notification-area icon and everything the mouse can do with them.
//!
//! [`App`] is the handler of two layered popups ([`crate::win::Layer`]): the
//! rail (which becomes the panel when expanded) and the hover card. It owns
//! no data: on a wake-up from the shared model ([`crate::model::Shared`]) or
//! on the minute tick it asks for a fresh [`burndeck_core::Board`] and
//! redraws if anything visible changed. Between those events and mouse
//! input nothing runs.
//!
//! - `mod.rs`: state, message routing, commands, the menu.
//! - `input.rs`: hover, click, drag, expand / collapse.
//! - `present.rs`: rendering through `draw` and placing the windows.
//! - `place.rs`: the arithmetic of where things go (pure).
//! - `state.rs`: what is remembered between runs.
//! - `launch.rs`: starting the app for real (single instance, model, demo
//!   feeder); `selftest.rs`: the scripted run that writes PNGs.

mod input;
mod launch;
pub mod place;
mod present;
mod selftest;
pub(crate) mod settings;
pub mod state;

pub use crate::paths::Paths;
pub use launch::{demo_model, run, spawn_demo_feeder};
pub use selftest::self_test;

use std::path::PathBuf;

use burndeck_core::{Board, Dock, EpochSecs, LocalClock, Position, RailDensity, ThemePref};

use crate::draw::TrayMark;
use crate::geom::IRect;
use crate::gfx::{Bitmap, Gfx};
use crate::layout::{self, FooterButton, Hit, HoverHit, HoverLayout};
use crate::model::{system_millis, Shared};
use crate::theme::ThemeKind;
use crate::win::{self, msg, Handler, Host, Layer, MenuEntry, Msg, Reply, Tray, HWND};
use present::View;
use state::AppState;

/// Window class of the rail's body window (what a second launch and
/// external checks look for). The shadow is `<class>.shadow`, the hover
/// card `<class>.card`.
pub const RAIL_CLASS: &str = "burndeck.rail";
/// Title of the rail's body window.
pub const WINDOW_TITLE: &str = "burndeck";
/// Registered message a second launch posts to the first: "show yourself".
pub const SHOW_MESSAGE: &str = "burndeck.show";
/// Name of the "start with Windows" value under the user's Run key.
pub const AUTOSTART_NAME: &str = "burndeck";

/// The shared model changed: rebuild the board.
const WM_MODEL: u32 = msg::USER;
/// Mouse events on the notification-area icon.
const WM_TRAY: u32 = msg::USER + 1;
/// Appbar notifications (full-screen application opened / closed).
const WM_APPBAR: u32 = msg::USER + 2;

pub(crate) const TIMER_MINUTE: usize = 1;
pub(crate) const TIMER_CARD_SHOW: usize = 2;
pub(crate) const TIMER_CARD_HIDE: usize = 3;

/// How long the mouse rests on a ring before its card opens.
const CARD_SHOW_MS: u32 = 350;
/// How long the card survives the mouse leaving it or its ring: time to
/// cross the gap between the two.
const CARD_HIDE_MS: u32 = 250;

const ID_REFRESH: u32 = 1;
const ID_CONFIG: u32 = 2;
const ID_GHOST: u32 = 3;
const ID_AUTOSTART: u32 = 4;
const ID_QUIT: u32 = 5;
const ID_SETTINGS: u32 = 6;
const ID_DENSITY: u32 = 7;

pub const MENU_REFRESH: &str = "지금 새로고침";
pub const MENU_SETTINGS: &str = "설정...";
pub const MENU_CONFIG: &str = "설정 파일 열기 (config.toml)";
pub const MENU_GHOST: &str = "유령 모드 (Ctrl+Alt+B로 해제)";
pub const MENU_AUTOSTART: &str = "Windows 시작 시 실행";
pub const MENU_QUIT: &str = "종료";

/// How one instance of the window behaves; the self-test turns the parts
/// off that would touch the user's desktop beyond the windows themselves.
#[derive(Debug, Clone)]
pub struct Options {
    /// Demo and scripted runs have no authority to change machine settings.
    pub is_demo: bool,
    /// Window class of the rail's body window.
    pub class: String,
    /// The file "설정 파일 열기" opens.
    pub config_path: PathBuf,
    /// Where position, pin and ghost are remembered; `None` remembers
    /// nothing.
    pub state_path: Option<PathBuf>,
    /// Real rail only. Demo and self-test never write the worker log.
    pub log_path: Option<PathBuf>,
    /// Put an icon in the notification area.
    pub tray: bool,
    /// Hide while a full-screen application is in the foreground.
    pub appbar: bool,
    /// Take the keyboard focus while the panel is expanded (for Esc and for
    /// noticing a click elsewhere).
    pub take_focus: bool,
    /// Keep a copy of every bitmap handed to `UpdateLayeredWindow`.
    pub capture: bool,
    /// A fixed theme overrides the configured theme.
    pub theme: Option<ThemeKind>,
}

/// One bitmap as it was handed to `UpdateLayeredWindow` (with
/// [`Options::capture`]): the body window shows its `body` rectangle, the
/// shadow window everything around it.
#[derive(Debug, Clone)]
pub struct Frame {
    /// `"rail"` or `"card"`.
    pub window: &'static str,
    pub bitmap: Bitmap,
    /// Screen position of the bitmap's top-left corner.
    pub x: i32,
    pub y: i32,
    /// The body rectangle inside the bitmap.
    pub body: IRect,
}

/// A left button press on the rail that may become a click or a drag.
#[derive(Debug, Clone, Copy)]
struct Press {
    /// Where the button went down, in screen pixels.
    start: (i32, i32),
    /// Client coordinate of the grabbed pixel relative to the visible body.
    grab: (i32, i32),
    hit: Hit,
    /// The press was on the rail strip itself (the panel's header).
    header: bool,
    dragging: bool,
}

pub struct App {
    options: Options,
    settings: Option<Box<settings::Settings>>,
    gfx: Gfx,
    model: Shared,
    rail: Layer,
    card: Layer,
    attachments: win::Attachments,
    work: IRect,
    scroll: usize,
    card_scroll: usize,
    rail_first: usize,
    wheel_delta: i32,
    /// Preserve the orientation when dragging an expanded panel.
    drag_above: Option<bool>,
    refreshing: bool,
    retry_minutes: Option<i64>,
    hotkey: bool,
    stored: AppState,

    board: Board,
    config_problem: Option<&'static str>,
    rail_config: burndeck_core::Rail,
    clock: LocalClock,
    next_poll: Option<EpochSecs>,
    theme: ThemeKind,
    scale: f32,

    /// Layout of what the rail window shows right now.
    view: Option<View>,
    /// Screen position of the rail surface's top-left corner.
    origin: (i32, i32),
    /// Screen position of the collapsed rail body's top-left corner: what
    /// is dragged, snapped and remembered.
    anchor: (i32, i32),
    dock: Dock,
    expanded: bool,
    pinned: bool,
    ghost: bool,

    hover: Hit,
    /// The mouse is over the rail's body.
    inside: bool,
    press: Option<Press>,
    /// We hold the keyboard focus for the expanded panel.
    focused: bool,
    focus_before: Option<HWND>,

    /// The ring whose card opens when the delay passes.
    card_wanted: Option<usize>,
    /// The account whose card is showing.
    card_for: Option<usize>,
    card_layout: Option<HoverLayout>,
    card_hover: HoverHit,
    card_inside: bool,

    hidden_by_user: bool,
    fullscreen: bool,
    rail_dirty: bool,
    card_dirty: bool,
    render_failed: bool,

    tray: Option<Tray>,
    tray_shown: Option<(TrayMark, String)>,
    frames: Vec<Frame>,
    msg_taskbar: u32,
    msg_show: u32,
    quitting: bool,
}

fn resolve_theme(cli: Option<ThemeKind>, pref: ThemePref) -> ThemeKind {
    cli.unwrap_or_else(|| match pref {
        ThemePref::System => system_theme(),
        ThemePref::Dark => ThemeKind::Dark,
        ThemePref::Light => ThemeKind::Light,
    })
}

fn system_theme() -> ThemeKind {
    // Windows without the value (before the setting existed) is light.
    match win::apps_use_light_theme() {
        Some(false) => ThemeKind::Dark,
        _ => ThemeKind::Light,
    }
}

fn system_clock() -> LocalClock {
    LocalClock::new(win::local_clock())
}

impl App {
    /// Create the windows (hidden), restore the remembered state, show the
    /// rail and start listening to `model`. The returned host owns
    /// everything; run its message loop.
    pub fn create(options: Options, model: Shared) -> Result<Host<App>, String> {
        let host = Self::create_hidden(options, model)?;
        host.with(App::start);
        Ok(host)
    }

    fn create_hidden(options: Options, model: Shared) -> Result<Host<App>, String> {
        let gfx = Gfx::new().map_err(|e| format!("그래픽 초기화 실패: {e}"))?;
        let rail = Layer::create(&options.class, WINDOW_TITLE)
            .map_err(|e| format!("창을 만들 수 없습니다: {e}"))?;
        let card = Layer::create(&format!("{}.card", options.class), "")
            .map_err(|e| format!("창을 만들 수 없습니다: {e}"))?;
        let rail_config = model.read(|m| m.displayed_config().rail.clone());
        let stored = options
            .state_path
            .as_deref()
            .map(|path| AppState::restore(path, &rail_config))
            .unwrap_or_default();
        let settings = rail_config.overlaid(&stored.ui);
        let snapshot = model.snapshot(system_millis(), system_clock());
        let theme = resolve_theme(options.theme, settings.theme);

        let mut app = App {
            settings: None,
            options,
            gfx,
            model: model.clone(),
            rail,
            card,
            board: snapshot.board,
            config_problem: snapshot.config_problem,
            rail_config,
            clock: snapshot.clock,
            next_poll: snapshot.next_poll,
            theme,
            scale: 1.0,
            view: None,
            origin: (0, 0),
            anchor: (0, 0),
            dock: settings.dock,
            expanded: false,
            pinned: stored.pinned.unwrap_or(false),
            ghost: settings.ghost,
            stored,
            attachments: Default::default(),
            hotkey: false,
            work: IRect::new(0, 0, 1920, 1080),
            scroll: 0,
            card_scroll: 0,
            rail_first: 0,
            wheel_delta: 0,
            drag_above: None,
            refreshing: snapshot.refreshing,
            retry_minutes: snapshot.retry_minutes,
            hover: Hit::None,
            inside: false,
            press: None,
            focused: false,
            focus_before: None,
            card_wanted: None,
            card_for: None,
            card_layout: None,
            card_hover: HoverHit::None,
            card_inside: false,
            hidden_by_user: false,
            fullscreen: false,
            rail_dirty: false,
            card_dirty: false,
            render_failed: false,
            tray: None,
            tray_shown: None,
            frames: Vec::new(),
            msg_taskbar: win::register_message("TaskbarCreated"),
            msg_show: win::register_message(SHOW_MESSAGE),
            quitting: false,
        };
        app.place_initially(settings.position);

        let (rail_hwnd, card_hwnd) = (app.rail.body(), app.card.body());
        let host = Host::new(app);
        host.attach(rail_hwnd);
        host.attach(card_hwnd);
        let target = rail_hwnd.0 as isize;
        model.set_waker(move || {
            win::post(target, WM_MODEL, 0, 0);
        });
        host.with(|app| app.attachments = host.attachments());
        Ok(host)
    }

    fn start(&mut self) {
        let hwnd = self.rail.body();
        if self.options.state_path.as_ref().is_some_and(|p| p.exists())
            && self.config_problem.is_none()
        {
            self.save_state();
        }
        self.rail.set_click_through(self.ghost);
        self.sync_hotkey();
        self.expanded = self.pinned && !self.ghost;
        if self.options.tray {
            self.tray = Some(Tray::new(hwnd, WM_TRAY));
            self.update_tray(true);
        }
        if self.options.appbar {
            win::appbar_register(hwnd, WM_APPBAR);
        }
        self.arm_minute_timer();
        self.apply_visibility();
    }

    fn should_show(&self) -> bool {
        !self.hidden_by_user
            && !(self.fullscreen && self.rail_config.hide_in_fullscreen)
            && !self.quitting
    }

    /// Size of the collapsed rail's body at the current scale.
    fn rail_body_size(&self) -> (i32, i32) {
        let body = self.strip_layout().body;
        (body.w.round() as i32, body.h.round() as i32)
    }

    fn rail_body_rect(&self) -> IRect {
        let (w, h) = self.rail_body_size();
        IRect::from_size(self.anchor.0, self.anchor.1, w, h)
    }

    fn display(&self) -> layout::DisplayPrefs {
        let mut settings = self.rail_config.overlaid(&self.stored.ui);
        settings.dock = self.dock;
        layout::DisplayPrefs::from(&settings)
    }

    fn strip_layout(&self) -> layout::RailLayout {
        layout::rail_with(
            &self.board,
            self.scale,
            layout::Limits::work(self.work),
            self.rail_first,
            self.display(),
        )
    }

    /// Work area of the monitor the rail is on.
    fn work_area(&self) -> IRect {
        win::work_area_of(self.rail_body_rect())
            .or_else(win::primary_work_area)
            .unwrap_or(IRect::new(0, 0, 1920, 1080))
    }

    fn scale_at(rect: IRect) -> f32 {
        layout::normalize_scale(win::dpi_at(rect) as f32 / 96.0)
    }

    fn place_initially(&mut self, position: Option<Position>) {
        let primary = win::primary_work_area().unwrap_or(IRect::new(0, 0, 1920, 1080));
        self.work = primary;
        match position {
            Some(p) => {
                self.scale = App::scale_at(IRect::from_size(p.x, p.y, 1, 1));
                self.anchor = (p.x, p.y);
                self.work = win::work_area_of(IRect::from_size(p.x, p.y, 1, 1)).unwrap_or(primary);
                self.reseat();
            }
            None => {
                self.scale = App::scale_at(primary);
                self.anchor =
                    place::default_anchor(self.dock, self.rail_body_size(), primary, self.scale);
                self.reseat();
            }
        }
    }

    /// Put the anchor back where it belongs on its monitor (after a
    /// resolution, work-area, scale or rail-width change). True if it moved.
    fn reseat(&mut self) -> bool {
        if self.press.is_some() {
            return false;
        }
        let body = self.rail_body_size();
        let seat = place::reseat(
            self.dock,
            self.anchor.0,
            self.anchor.1,
            body,
            self.work,
            self.scale,
        );
        let moved = (seat.x, seat.y) != self.anchor;
        self.anchor = (seat.x, seat.y);
        self.dock = seat.dock;
        moved
    }

    /// Re-read what the system decides for us (the monitor's scale, its
    /// work area, the app theme, who has the focus) and follow it.
    fn sync(&mut self) {
        let scale = App::scale_at(self.rail_body_rect());
        let theme = resolve_theme(self.options.theme, self.rail_config.theme);
        let work = self.work_area();
        self.sync_layout(work, scale, theme);
        // A display change can move the hidden rail off the fullscreen monitor.
        if self.fullscreen && self.options.appbar {
            self.update_fullscreen(true);
        }
        if self.focused && win::foreground_window() != Some(self.rail.body()) {
            self.deactivated();
        }
    }

    fn sync_layout(&mut self, work: IRect, scale: f32, theme: ThemeKind) {
        let mut changed = work != self.work;
        self.work = work;
        if (scale - self.scale).abs() > 0.001 {
            self.scale = scale;
            changed = true;
        }
        if theme != self.theme {
            self.invalidate_settings();
            self.theme = theme;
            changed = true;
        }
        if self.reseat() {
            changed = true;
        }
        if changed {
            self.drag_above = None;
            self.card_dirty = self.card_for.is_some();
            self.rail_dirty = true;
        }
    }

    /// Fetch a fresh board from the model; redraw only if something that is
    /// drawn changed.
    fn refresh_board(&mut self) {
        let snapshot = self.model.snapshot(system_millis(), system_clock());
        if let Some(path) = &self.options.log_path {
            crate::paths::log(path, "board rebuilt");
        }
        if self.config_problem != snapshot.config_problem {
            self.config_problem = snapshot.config_problem;
            self.update_tray(false);
        }
        let rail = self.model.read(|m| m.displayed_config().rail.clone());
        let was_visible = self.should_show();
        let settings_changed = self.rail_config != rail;
        if settings_changed {
            self.stored.reconcile(&self.rail_config, &rail);
            let placement_changed =
                self.rail_config.position != rail.position || self.rail_config.dock != rail.dock;
            self.rail_config = rail;
            self.save_state();
            let settings = self.rail_config.overlaid(&self.stored.ui);
            self.theme = resolve_theme(self.options.theme, settings.theme);
            self.reset_strip();
            if placement_changed {
                self.dock = settings.dock;
                self.place_initially(settings.position);
            }
            self.apply_ghost(settings.ghost);
        }
        let board = snapshot.board;
        let resized = board.accounts.len() != self.board.accounts.len();
        let changed = settings_changed
            || self.render_failed
            || self.refreshing != snapshot.refreshing
            || if self.expanded {
                self.retry_minutes != snapshot.retry_minutes
                    || self.next_poll != snapshot.next_poll
                    || self.clock != snapshot.clock
                    || board != self.board
            } else {
                let scale = self.view.as_ref().map_or(self.scale, |v| v.rail().scale);
                !crate::draw::model::same_strip(&self.board, &board, scale, self.display())
            };
        let card_changed = self.card_for.is_some_and(|i| {
            board.accounts.get(i) != self.board.accounts.get(i)
                || self.clock != snapshot.clock
                || self.refreshing != snapshot.refreshing
                || self.retry_minutes != snapshot.retry_minutes
        });
        self.refreshing = snapshot.refreshing;
        self.retry_minutes = snapshot.retry_minutes;
        self.board = board;
        self.clock = snapshot.clock;
        self.next_poll = snapshot.next_poll;
        if resized {
            self.rail_first = 0;
            self.scroll = 0;
            self.hide_card();
        }
        if changed {
            self.reseat();
            self.rail_dirty = true;
        }
        self.card_dirty |= self.card_for.is_some() && (changed || card_changed);
        if was_visible != self.should_show() {
            self.apply_visibility();
        }
        self.update_tray(false);
        self.invalidate_settings();
    }

    /// One wake-up a minute, just after the minute turns: captions count
    /// down in minutes.
    fn arm_minute_timer(&mut self) {
        let now = self.model.now_millis(system_millis());
        let wait = 60_000 - now.rem_euclid(60_000) + 40;
        win::set_timer(self.rail.body(), TIMER_MINUTE, wait as u32);
    }

    fn timer(&mut self, id: usize) {
        let hwnd = self.rail.body();
        match id {
            TIMER_MINUTE => {
                self.model.minute_tick();
                self.refresh_board();
                self.arm_minute_timer();
            }
            TIMER_CARD_SHOW => {
                win::kill_timer(hwnd, TIMER_CARD_SHOW);
                if let Some(index) = self.card_wanted.take() {
                    if self.hover == Hit::Ring(index) {
                        self.show_card(index);
                    }
                }
            }
            TIMER_CARD_HIDE => {
                win::kill_timer(hwnd, TIMER_CARD_HIDE);
                if !self.card_inside && !matches!(self.hover, Hit::Ring(_)) {
                    self.hide_card();
                }
            }
            _ => {}
        }
    }

    fn menu(&self, x: i32, y: i32) -> Reply {
        let item = |id, label: &str, checked| MenuEntry::Item {
            id,
            label: label.to_string(),
            checked,
        };
        let mut entries = vec![
            item(ID_REFRESH, MENU_REFRESH, false),
            item(ID_SETTINGS, MENU_SETTINGS, false),
            item(
                ID_DENSITY,
                match self.display().density {
                    RailDensity::Standard => "표시 형태: 표준",
                    RailDensity::Slim => "표시 형태: 슬림",
                    RailDensity::Capsule => "표시 형태: 캡슐만",
                },
                false,
            ),
            MenuEntry::Separator,
            item(ID_GHOST, MENU_GHOST, self.ghost),
            item(
                ID_AUTOSTART,
                MENU_AUTOSTART,
                win::autostart_enabled(AUTOSTART_NAME),
            ),
            MenuEntry::Separator,
            item(ID_QUIT, MENU_QUIT, false),
        ];
        if !self.options.is_demo {
            entries.insert(2, item(ID_CONFIG, MENU_CONFIG, false));
        }
        Reply::Menu { entries, x, y }
    }

    fn tray_event(&mut self, lparam: isize) -> Reply {
        match (lparam & 0xFFFF) as u32 {
            msg::LBUTTONUP => {
                self.set_hidden(self.should_show());
                Reply::Done(0)
            }
            msg::RBUTTONUP => {
                let (x, y) = win::cursor_pos().unwrap_or((0, 0));
                self.menu(x, y)
            }
            _ => Reply::Done(0),
        }
    }

    /// Hide or show the rail at the user's request. Showing also overrides
    /// a full-screen hide: the user asked for it.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden_by_user = hidden;
        if !hidden {
            self.fullscreen = false;
        }
        self.apply_visibility();
    }

    fn update_fullscreen(&mut self, entering: bool) {
        // The self-test sends synthetic notifications without an appbar.
        let next = entering
            && (!self.options.appbar || win::has_fullscreen_foreground(self.rail_body_rect()));
        if self.fullscreen != next {
            self.fullscreen = next;
            self.apply_visibility();
        }
    }

    fn apply_visibility(&mut self) {
        if self.should_show() {
            let was_visible = self.rail.is_visible();
            self.rail_dirty = true;
            self.flush();
            // A newly shown layer already stacked its body and shadow.
            if was_visible && self.rail.is_visible() {
                self.rail.stack(true);
            }
        } else if self.rail.is_visible() {
            self.hide_card();
            self.inside = false;
            self.hover = Hit::None;
            self.rail.show(false);
        }
    }

    pub(crate) fn refresh(&self) {
        self.model.request_refresh();
    }

    fn reset_strip(&mut self) {
        self.hide_card();
        self.hover = Hit::None;
        self.rail_first = 0;
        self.drag_above = None;
        self.rail_dirty = true;
    }

    fn cycle_density(&mut self) {
        self.stored.ui.density = Some(match self.display().density {
            RailDensity::Standard => RailDensity::Slim,
            RailDensity::Slim => RailDensity::Capsule,
            RailDensity::Capsule => RailDensity::Standard,
        });
        self.reset_strip();
        self.reseat();
        self.save_state();
    }

    pub(crate) fn open_config(&self) {
        if !self.options.is_demo && !win::open_file(&self.options.config_path) {
            win::debug_log("the config file could not be opened");
        }
    }

    pub(crate) fn set_ghost(&mut self, on: bool) {
        self.apply_ghost(on);
        self.stored.ui.ghost = Some(on);
        self.save_state();
    }

    fn sync_hotkey(&mut self) {
        if self.hotkey == self.ghost {
            return;
        }
        if win::ghost_hotkey(self.rail.body(), self.ghost) {
            self.hotkey = self.ghost;
        } else if self.ghost {
            self.log_failure("Ctrl+Alt+B unavailable; use the tray menu to leave ghost mode");
        }
    }

    fn apply_ghost(&mut self, on: bool) {
        if self.ghost == on {
            return;
        }
        self.ghost = on;
        self.sync_hotkey();
        if on {
            self.hide_card();
            self.cancel_press();
            self.inside = false;
            self.hover = Hit::None;
            if !self.pinned {
                self.collapse(true);
            }
        }
        self.rail.set_click_through(on);
        self.rail_dirty = true;
    }

    pub(crate) fn toggle_pin(&mut self) {
        self.pinned = !self.pinned;
        self.stored.pinned = Some(self.pinned);
        self.rail_dirty = true;
        self.save_state();
    }

    /// Write or remove the "start with Windows" value for this executable.
    fn toggle_autostart(&mut self) {
        if self.options.is_demo {
            return;
        }
        let enable = !win::autostart_enabled(AUTOSTART_NAME);
        if crate::worker::autostart::change(enable, || Ok(())).is_err() {
            win::debug_log("the autostart setting could not be changed");
        }
    }

    fn save_state(&self) {
        self.invalidate_settings();
        let Some(path) = self.options.state_path.as_deref() else {
            return;
        };
        if let Err(e) = self.stored.persist(path, &self.rail_config) {
            win::debug_log(&format!("the window state could not be saved: {e}"));
        }
    }

    /// Leave: take the icon away, stop the feeder and end the message
    /// loop. (Position and toggles were saved when they changed.)
    pub fn quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        self.settings.take();
        if self.hotkey {
            win::ghost_hotkey(self.rail.body(), false);
            self.hotkey = false;
        }
        let hwnd = self.rail.body();
        for timer in [TIMER_MINUTE, TIMER_CARD_SHOW, TIMER_CARD_HIDE] {
            win::kill_timer(hwnd, timer);
        }
        self.cancel_press();
        if let Some(mut tray) = self.tray.take() {
            tray.remove();
        }
        if self.options.appbar {
            win::appbar_unregister(hwnd);
        }
        self.model.clear_waker();
        self.model.shutdown();
        self.card.show(false);
        self.rail.show(false);
        win::post_quit();
    }

    fn taskbar_created(&mut self) {
        if let Some(tray) = self.tray.as_mut() {
            tray.restore();
        }
        if self.options.appbar {
            win::appbar_register(self.rail.body(), WM_APPBAR);
        }
        // Whatever was full screen, the shell that told us so is gone.
        self.fullscreen = false;
        self.apply_visibility();
        if self.card.is_visible() {
            self.card.stack(true);
        }
    }

    fn rail_message(&mut self, m: &Msg) -> Reply {
        let hwnd = self.rail.body();
        match m.id {
            msg::MOUSEMOVE => {
                let (x, y) = m.point();
                self.rail_mouse_move(x, y);
            }
            msg::MOUSELEAVE => self.rail_mouse_leave(),
            msg::MOUSEWHEEL => self.scroll_wheel(m, false),
            msg::HOTKEY if m.wparam == win::GHOST_HOTKEY && self.ghost => self.set_ghost(false),
            msg::LBUTTONDOWN => {
                let (x, y) = m.point();
                self.rail_button_down(x, y);
            }
            msg::LBUTTONUP => {
                let (x, y) = m.point();
                self.rail_button_up(x, y);
            }
            msg::CAPTURECHANGED => {
                if m.lparam != hwnd.0 as isize {
                    self.capture_lost();
                }
            }
            msg::RBUTTONUP => {
                let (x, y) = m.point();
                let (x, y) = win::client_to_screen(hwnd, x, y);
                return self.menu(x, y);
            }
            msg::MOUSEACTIVATE => return Reply::Done(msg::MA_NOACTIVATE),
            msg::KEYDOWN if m.wparam == msg::VK_ESCAPE => self.collapse(true),
            msg::ACTIVATE => {
                if m.wparam & 0xFFFF == 0 {
                    self.deactivated();
                }
                return Reply::Default;
            }
            msg::TIMER => self.timer(m.wparam),
            msg::SYNC | msg::DPICHANGED | msg::DISPLAYCHANGE | msg::SETTINGCHANGE => self.sync(),
            msg::TIMECHANGE => {
                self.model.minute_tick();
                self.refresh_board();
                self.arm_minute_timer();
            }
            WM_MODEL => self.refresh_board(),
            WM_TRAY => return self.tray_event(m.lparam),
            WM_APPBAR => {
                if m.wparam == win::ABN_FULLSCREENAPP {
                    self.update_fullscreen(m.lparam != 0);
                }
            }
            msg::CLOSE => self.quit(),
            msg::DESTROY => {
                self.quit();
                self.rail.body_destroyed();
            }
            msg::ENDSESSION => {
                // Signing out: no message loop will run after this.
                if m.wparam != 0 {
                    self.quit();
                }
            }
            id if id != 0 && id == self.msg_taskbar => self.taskbar_created(),
            id if id != 0 && id == self.msg_show => self.set_hidden(false),
            _ => return Reply::Default,
        }
        Reply::Done(0)
    }

    // ---- for the self-test -------------------------------------------------

    /// Bitmaps presented since the last call (with [`Options::capture`]).
    pub fn take_frames(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.frames)
    }

    pub fn rail_layer(&self) -> &Layer {
        &self.rail
    }

    pub fn card_layer(&self) -> &Layer {
        &self.card
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    pub fn clock(&self) -> LocalClock {
        self.clock
    }

    pub fn next_poll(&self) -> Option<EpochSecs> {
        self.next_poll
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn theme(&self) -> ThemeKind {
        self.theme
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    pub fn is_ghost(&self) -> bool {
        self.ghost
    }

    /// Screen position of the collapsed rail body's top-left corner, and the
    /// edge it is docked to.
    pub fn anchor(&self) -> ((i32, i32), Dock) {
        (self.anchor, self.dock)
    }

    /// Ids of the two registered messages the rail answers: the shell's
    /// "taskbar created" and a second launch's "show yourself".
    pub fn registered_messages(&self) -> (u32, u32) {
        (self.msg_taskbar, self.msg_show)
    }

    pub fn card_account(&self) -> Option<usize> {
        self.card_for
    }

    /// Fix the theme (or follow Windows again with `None`). Takes effect on
    /// the next settings-change message, like a real theme switch.
    pub fn set_theme_override(&mut self, theme: Option<ThemeKind>) {
        self.options.theme = theme;
    }

    /// A client-area point of the rail's body window over the cell of
    /// account `index` (its ring), for scripted input.
    pub fn ring_point(&self, index: usize) -> Option<(i32, i32)> {
        let view = self.view.as_ref()?;
        let body = view.body();
        let cell = view.rail().cell(index)?;
        Some((
            (cell.ring.cx() - body.x).round() as i32,
            (cell.ring.cy() - body.y).round() as i32,
        ))
    }

    /// A client-area point on the rail strip that is neither the capsule
    /// nor a ring (the padding left of the capsule).
    pub fn strip_point(&self) -> Option<(i32, i32)> {
        let view = self.view.as_ref()?;
        let body = view.body();
        let rail = view.rail();
        Some((
            (rail.body.x + (rail.capsule.x - rail.body.x) / 2.0 - body.x).round() as i32,
            (rail.capsule.cy() - body.y).round() as i32,
        ))
    }
}

impl App {
    /// A client-area point on one of the panel's footer buttons; `None`
    /// while collapsed.
    pub fn footer_point(&self, button: FooterButton) -> Option<(i32, i32)> {
        let Some(View::Panel(panel)) = self.view.as_ref() else {
            return None;
        };
        let index = FooterButton::ALL.iter().position(|b| *b == button)?;
        let rect = panel.footer_buttons.get(index)?;
        Some((
            (rect.cx() - panel.body.x).round() as i32,
            (rect.cy() - panel.body.y).round() as i32,
        ))
    }
}

impl Handler for App {
    fn message(&mut self, m: &Msg) -> Reply {
        let reply = if m.hwnd == self.rail.body() {
            self.rail_message(m)
        } else if m.hwnd == self.card.body() {
            self.card_message(m)
        } else if self.settings.as_ref().is_some_and(|s| s.hwnd() == m.hwnd) {
            self.settings_message(m)
        } else {
            Reply::Default
        };
        self.flush();
        reply
    }

    fn menu_choice(&mut self, id: Option<u32>) {
        match id {
            Some(ID_REFRESH) => self.refresh(),
            Some(ID_SETTINGS) => self.open_settings(None),
            Some(ID_DENSITY) => self.cycle_density(),
            Some(ID_CONFIG) => self.open_config(),
            Some(ID_GHOST) => self.set_ghost(!self.ghost),
            Some(ID_AUTOSTART) => self.toggle_autostart(),
            Some(ID_QUIT) => self.quit(),
            _ => {}
        }
        self.flush();
    }
}
