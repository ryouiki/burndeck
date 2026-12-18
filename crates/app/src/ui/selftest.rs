//! `burndeck --self-test <dir>`: the real windows, driven through the window
//! procedure the way input drives them, with every bitmap that was handed
//! to `UpdateLayeredWindow` written to `<dir>` as PNG.
//!
//! The run shows the rail at its default place for well under a second. It
//! uses its own window class, no tray icon, no appbar, no state file and
//! does not take the keyboard focus, so it does not disturb a running rail
//! or the desktop. Demo data with a frozen clock makes the bitmaps
//! reproducible; they are compared with offscreen renders of the same
//! state.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use burndeck_core::Dock;

use super::state::AppState;
use super::{
    demo_model, place, spawn_demo_feeder, App, Frame, Options, ID_GHOST, TIMER_CARD_HIDE,
    TIMER_CARD_SHOW, WM_APPBAR, WM_TRAY,
};
use crate::demo::Variant;
use crate::draw::{self, Scene};
use crate::geom::IRect;
use crate::gfx::{Bitmap, Gfx};
use crate::layout::{self, FooterButton, HoverHit};
use crate::model::Shared;
use crate::render::{self, Backdrop, Request, View};
use crate::theme::{Palette, ThemeKind};
use crate::win::{self, msg, Handler, Host, Layer};

const CLASS: &str = "burndeck.selftest";
/// The account whose ring is hovered: the second one ("ring 1", Claude B in
/// the mockup data), or the only one.
const HOVERED: usize = 1;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

fn lparam(point: (i32, i32)) -> isize {
    ((point.1 as u16 as u32) << 16 | point.0 as u16 as u32) as isize
}

struct Run<'a> {
    dir: &'a Path,
    host: &'a Host<App>,
    gfx: Gfx,
    report: String,
    failures: u32,
    step: u32,
}

fn rect_text(rect: IRect) -> String {
    format!(
        "{}x{} at ({}, {})",
        rect.width(),
        rect.height(),
        rect.left,
        rect.top
    )
}

fn same(a: &Bitmap, b: &Bitmap) -> bool {
    a.width() == b.width() && a.height() == b.height() && a.pixels() == b.pixels()
}

impl Run<'_> {
    fn note(&mut self, line: &str) {
        let _ = writeln!(self.report, "{line}");
    }

    fn check(&mut self, what: &str, ok: bool) {
        if !ok {
            self.failures += 1;
        }
        let _ = writeln!(
            self.report,
            "    {} {what}",
            if ok { "ok  " } else { "FAIL" }
        );
    }

    fn app<R>(&self, f: impl FnOnce(&mut App) -> R) -> Result<R, String> {
        self.host
            .with(f)
            .ok_or_else(|| "the handler is busy".to_string())
    }

    fn rail(&self) -> Result<win::HWND, String> {
        self.app(|app| app.rail_layer().body())
    }

    fn send(&self, id: u32, wparam: usize, lparam: isize) -> Result<(), String> {
        self.host.send(self.rail()?, id, wparam, lparam);
        Ok(())
    }

    fn placement(&mut self, name: &str, layer: impl Fn(&App) -> &Layer) -> Result<IRect, String> {
        let (body, shadow, visible) = self.app(|app| layer(app).placement())?;
        self.note(&format!(
            "    {name}: body {}, with shadow {}, {}",
            rect_text(body),
            rect_text(shadow),
            if visible { "visible" } else { "hidden" }
        ));
        Ok(body)
    }

    /// Save the last frame of each window presented since the previous
    /// step and describe where the windows are. Returns (rail, card).
    fn record(&mut self, name: &str) -> Result<(Option<Frame>, Option<Frame>), String> {
        self.step += 1;
        let (frames, theme, scale) =
            self.app(|app| (app.take_frames(), app.theme(), app.scale()))?;
        self.note(&format!(
            "{:02} {} {name} ({}%)",
            self.step,
            theme.as_str(),
            (scale * 100.0).round()
        ));
        let mut last: [Option<Frame>; 2] = [None, None];
        let count = frames.len();
        for frame in frames {
            let slot = usize::from(frame.window == "card");
            last[slot] = Some(frame);
        }
        for frame in last.iter().flatten() {
            let file = format!(
                "{:02}-{}-{name}-{}.png",
                self.step,
                theme.as_str(),
                frame.window
            );
            frame
                .bitmap
                .save_png(&self.dir.join(&file))
                .map_err(|e| format!("{file}: {e}"))?;
            self.note(&format!(
                "    {file}: {}x{} presented at ({}, {})",
                frame.bitmap.width(),
                frame.bitmap.height(),
                frame.x,
                frame.y
            ));
        }
        self.note(&format!("    bitmaps presented in this step: {count}"));
        self.placement("rail window", App::rail_layer)?;
        self.placement("card window", App::card_layer)?;
        let [rail, card] = last;
        Ok((rail, card))
    }

    /// The same state rendered offscreen.
    fn offscreen(&self, view: View, hover: Option<usize>, active: bool) -> Result<Bitmap, String> {
        self.offscreen_with(view, hover, active, false)
    }

    fn offscreen_with(
        &self,
        view: View,
        hover: Option<usize>,
        active: bool,
        pinned: bool,
    ) -> Result<Bitmap, String> {
        let (board, clock, next_poll, theme, scale, display) = self.app(|app| {
            (
                app.board().clone(),
                app.clock(),
                app.next_poll(),
                app.theme(),
                app.scale(),
                app.display(),
            )
        })?;
        render::render_with_display(
            &self.gfx,
            &Request {
                board: &board,
                clock,
                next_poll,
                view,
                theme,
                scale,
                hover,
                active,
                pinned,
                ghost: false,
                backdrop: Backdrop::None,
            },
            display,
        )
        .map_err(|e| e.to_string())
    }

    fn offscreen_card(&self) -> Result<Bitmap, String> {
        let (board, clock, next_poll, theme, scale, display) = self.app(|app| {
            (
                app.board().clone(),
                app.clock(),
                app.next_poll(),
                app.theme(),
                app.scale(),
                app.display(),
            )
        })?;
        let scene = Scene {
            display,
            board: &board,
            clock,
            next_poll,
            refreshing: false,
            retry_minutes: None,
            palette: Palette::get(theme),
        };
        draw::hover_surface(&self.gfx, &scene, self.hovered()?, scale, HoverHit::None)
            .map_err(|e| e.to_string())?
            .map(|(surface, _)| surface.to_bitmap())
            .ok_or_else(|| "no such account".to_string())
    }

    fn hovered(&self) -> Result<usize, String> {
        let accounts = self.app(|app| app.board().accounts.len())?;
        Ok(HOVERED.min(accounts.saturating_sub(1)))
    }

    fn compare(&mut self, what: &str, frame: Option<&Frame>, expected: &Bitmap) {
        let ok = frame.is_some_and(|frame| same(&frame.bitmap, expected));
        self.check(&format!("{what} is the offscreen render of that state"), ok);
    }

    /// Collapsed, hover on a ring, back, expanded, collapsed: one theme.
    fn cycle(&mut self, refresh: bool) -> Result<(), String> {
        // Collapsed.
        let (rail, _) = self.record("collapsed")?;
        let expected = self.offscreen(View::Rail, None, false)?;
        self.compare("the collapsed rail", rail.as_ref(), &expected);
        let collapsed_body = self.app(|app| app.rail_layer().placement().0)?;

        // The mouse comes to rest on a ring; the delay passes.
        let hovered = self.hovered()?;
        let point = self
            .app(|app| app.ring_point(hovered))?
            .ok_or("the rail has no ring to hover")?;
        self.send(msg::MOUSEMOVE, 0, lparam(point))?;
        let before_delay = self.app(|app| app.card_account())?;
        self.send(msg::TIMER, TIMER_CARD_SHOW, 0)?;
        let (rail, card) = self.record("hover")?;
        self.check("no card before the hover delay", before_delay.is_none());
        let shown = self.app(|app| app.card_account())?;
        self.check(
            "the card of the hovered ring is open",
            shown == Some(hovered),
        );
        let expected = self.offscreen(View::Rail, Some(hovered), true)?;
        self.compare("the hovered rail", rail.as_ref(), &expected);
        self.check(
            "the card action is a compact header icon",
            self.app(|app| {
                app.card_layout.as_ref().is_some_and(|l| {
                    l.refresh_button.x >= l.header.right()
                        && (l.refresh_button.w - 24. * l.scale).abs() <= 0.5
                        && l.refresh_button.bottom() <= l.details.y + 1.
                })
            })?,
        );
        let expected = self.offscreen_card()?;
        self.compare("the hover card", card.as_ref(), &expected);
        let (card_body, _, card_visible) = self.app(|app| app.card_layer().placement())?;
        let scale = self.app(|app| app.scale())?;
        let gap = (layout::HOVER_GAP * scale).round() as i32;
        self.check(
            "the card sits one gap below (or above) the rail",
            card_visible
                && (card_body.top == collapsed_body.bottom + gap
                    || card_body.bottom == collapsed_body.top - gap),
        );
        let ring_x = collapsed_body.left + point.0;
        self.check(
            "the card is under the hovered ring",
            card_body.left <= ring_x && ring_x < card_body.right,
        );

        // The mouse leaves; the grace period passes.
        self.send(msg::MOUSELEAVE, 0, 0)?;
        self.send(msg::TIMER, TIMER_CARD_HIDE, 0)?;
        let (rail, _) = self.record("left")?;
        let expected = self.offscreen(View::Rail, None, false)?;
        self.compare("the rail after the mouse left", rail.as_ref(), &expected);
        let (_, _, card_visible) = self.app(|app| app.card_layer().placement())?;
        self.check("the card is hidden again", !card_visible);

        // A click on the strip expands the panel.
        let point = self.app(|app| app.strip_point())?.ok_or("no layout yet")?;
        self.send(msg::LBUTTONDOWN, 1, lparam(point))?;
        self.send(msg::LBUTTONUP, 0, lparam(point))?;
        let (panel, _) = self.record("expanded")?;
        self.check(
            "the click expanded the panel",
            self.app(|app| app.is_expanded())?,
        );
        let expected = self.offscreen(View::Panel, None, true)?;
        self.compare("the expanded panel", panel.as_ref(), &expected);
        let panel_body = self.app(|app| app.rail_layer().placement().0)?;
        self.check(
            "the panel grows away from the docked edge",
            panel_body.height() > collapsed_body.height()
                && (panel_body.top == collapsed_body.top
                    || panel_body.bottom == collapsed_body.bottom),
        );

        if refresh {
            // The footer's refresh button: request -> feeder -> model ->
            // window message -> new board.
            // (The demo round moves the last update and the next poll.)
            let seen = |app: &mut App| (app.board().last_updated, app.next_poll());
            let before = self.app(seen)?;
            let point = self
                .app(|app| app.footer_point(FooterButton::Refresh))?
                .ok_or("the panel has no footer")?;
            self.send(msg::LBUTTONDOWN, 1, lparam(point))?;
            self.send(msg::LBUTTONUP, 0, lparam(point))?;
            let mut after = before;
            for _ in 0..400 {
                self.host.pump(false);
                after = self.app(seen)?;
                if after != before {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let (panel, _) = self.record("refreshed")?;
            self.check(
                "a refresh request reached the feeder and its result reached the window",
                after != before,
            );
            let expected = self.offscreen(View::Panel, None, true)?;
            self.compare("the refreshed panel", panel.as_ref(), &expected);
        }

        // Esc collapses.
        self.send(msg::KEYDOWN, msg::VK_ESCAPE, 0)?;
        let (rail, _) = self.record("collapsed-again")?;
        self.check(
            "Esc collapsed the panel",
            !self.app(|app| app.is_expanded())?,
        );
        let expected = self.offscreen(View::Rail, None, false)?;
        self.compare("the rail after collapsing", rail.as_ref(), &expected);
        let body = self.app(|app| app.rail_layer().placement().0)?;
        self.check("the rail is back where it was", body == collapsed_body);
        Ok(())
    }

    fn body(&self) -> Result<IRect, String> {
        self.app(|app| app.rail_layer().placement().0)
    }

    fn visible(&self) -> Result<bool, String> {
        self.app(|app| app.rail_layer().placement().2)
    }

    fn click(&self, point: (i32, i32)) -> Result<(), String> {
        self.send(msg::LBUTTONDOWN, 1, lparam(point))?;
        self.send(msg::LBUTTONUP, 0, lparam(point))
    }

    fn click_strip(&self) -> Result<(), String> {
        let point = self.app(|app| app.strip_point())?.ok_or("no layout yet")?;
        self.click(point)
    }

    fn click_footer(&self, button: FooterButton) -> Result<(), String> {
        let point = self
            .app(|app| app.footer_point(button))?
            .ok_or("the panel is not open")?;
        self.click(point)
    }

    /// Press on the strip, move the mouse so that the rail's body would
    /// land with its top-left corner at `to`, and let go.
    fn drag_body_to(&self, to: (i32, i32)) -> Result<(), String> {
        let grab = self.app(|app| app.strip_point())?.ok_or("no layout yet")?;
        self.send(msg::LBUTTONDOWN, 1, lparam(grab))?;
        let body = self.body()?;
        let over = (grab.0 + to.0 - body.left, grab.1 + to.1 - body.top);
        self.send(msg::MOUSEMOVE, 1, lparam(over))?;
        // The window followed the mouse; the same screen point again.
        let body = self.body()?;
        let over = (grab.0 + to.0 - body.left, grab.1 + to.1 - body.top);
        self.send(msg::LBUTTONUP, 0, lparam(over))
    }

    /// Dragging, snapping, pin, ghost, hiding and what is remembered.
    fn interactions(&mut self, state_file: &Path) -> Result<(), String> {
        self.note("interactions (light)");
        let home = self.body()?;
        let (scale, work) = (
            self.app(|app| app.scale())?,
            win::work_area_of(home).ok_or("no monitor")?,
        );
        let default = place::default_anchor(Dock::Top, (home.width(), home.height()), work, scale);
        self.check(
            "the rail starts top-centre, one gap below the edge",
            (home.left, home.top) == default,
        );

        // A drag moves the rail and is not a click.
        let away = (home.left + 180, home.top + 260);
        self.drag_body_to(away)?;
        let body = self.placement("after a drag", App::rail_layer)?;
        self.check("the rail followed the mouse", (body.left, body.top) == away);
        self.check(
            "a drag does not expand",
            !self.app(|app| app.is_expanded())?,
        );
        let stored = AppState::load(state_file);
        self.check(
            "the free position is remembered",
            stored.ui.position.map(|p| (p.x, p.y)) == Some(away)
                && stored.ui.dock == Some(Dock::Free),
        );

        // A move smaller than the drag threshold is still a click.
        let grab = self.app(|app| app.strip_point())?.ok_or("no layout yet")?;
        self.send(msg::LBUTTONDOWN, 1, lparam(grab))?;
        self.send(msg::MOUSEMOVE, 1, lparam((grab.0 + 1, grab.1)))?;
        self.send(msg::LBUTTONUP, 0, lparam((grab.0 + 1, grab.1)))?;
        self.check(
            "a press that barely moves is a click",
            self.app(|app| app.is_expanded())? && self.body()?.top == away.1,
        );
        self.send(msg::KEYDOWN, msg::VK_ESCAPE, 0)?;

        // Dropped within 12 px of the edge and of the centre, it snaps.
        let reach = (10.0 * scale).round() as i32;
        self.drag_body_to((home.left - reach, home.top + reach))?;
        let body = self.placement("after a drag to the edge", App::rail_layer)?;
        self.check("the rail snapped back to top-centre", body == home);
        let stored = AppState::load(state_file);
        self.check(
            "the docked position is remembered",
            stored.ui.position.map(|p| (p.x, p.y)) == Some((home.left, home.top))
                && stored.ui.dock == Some(Dock::Top),
        );

        // Pin keeps the panel open when another window is activated.
        self.click_strip()?;
        self.click_footer(FooterButton::Pin)?;
        self.send(msg::ACTIVATE, 0, 0)?;
        let (panel, _) = self.record("pinned")?;
        self.check(
            "pinned: the panel stays when something else is activated",
            self.app(|app| app.is_pinned() && app.is_expanded())?,
        );
        let expected = self.offscreen_with(View::Panel, None, true, true)?;
        self.compare("the pinned panel", panel.as_ref(), &expected);
        self.check(
            "the pin is remembered",
            AppState::load(state_file).pinned == Some(true),
        );
        self.click_footer(FooterButton::Pin)?;
        self.send(msg::ACTIVATE, 0, 0)?;
        self.check(
            "unpinned: activating something else collapses the panel",
            self.app(|app| !app.is_pinned() && !app.is_expanded())?,
        );

        // Ghost mode from the footer; back through the menu's command.
        self.click_strip()?;
        self.click_footer(FooterButton::Ghost)?;
        let rail = self.rail()?;
        self.check(
            "ghost mode: collapsed and click-through",
            self.app(|app| app.is_ghost() && !app.is_expanded())?
                && win::window_styles(rail).1 & WS_EX_TRANSPARENT != 0,
        );
        self.click_strip()?;
        self.check(
            "ghost mode ignores a click that still reaches it",
            !self.app(|app| app.is_expanded())?,
        );
        self.check(
            "ghost mode is remembered",
            AppState::load(state_file).ui.ghost == Some(true),
        );
        self.app(|app| app.menu_choice(Some(ID_GHOST)))?;
        self.check(
            "the menu's ghost item turns it off again",
            !self.app(|app| app.is_ghost())? && win::window_styles(rail).1 & WS_EX_TRANSPARENT == 0,
        );

        // The tray icon's left click hides and shows; a second launch shows.
        let (taskbar_created, show) = self.app(|app| app.registered_messages())?;
        self.send(WM_TRAY, 0, msg::LBUTTONUP as isize)?;
        self.check("a tray click hides the rail", !self.visible()?);
        self.send(WM_TRAY, 0, msg::LBUTTONUP as isize)?;
        self.check("another tray click shows it", self.visible()?);
        self.send(WM_TRAY, 0, msg::LBUTTONUP as isize)?;
        self.send(show, 0, 0)?;
        self.check(
            "a second launch's message shows a hidden rail",
            show != 0 && self.visible()?,
        );

        // The end of an ignored overlay notification must not redraw the rail.
        self.app(|app| app.take_frames())?;
        self.send(WM_APPBAR, win::ABN_FULLSCREENAPP, 0)?;
        self.check(
            "an unmatched fullscreen exit leaves the rail untouched",
            self.visible()? && self.app(|app| app.take_frames().is_empty())?,
        );

        // A full-screen application comes and goes (appbar notification).
        self.send(WM_APPBAR, win::ABN_FULLSCREENAPP, 1)?;
        self.check(
            "hidden while an application is full screen",
            !self.visible()?,
        );
        self.send(WM_APPBAR, win::ABN_FULLSCREENAPP, 0)?;
        self.check("back when it leaves", self.visible()?);
        self.send(WM_APPBAR, win::ABN_FULLSCREENAPP, 1)?;
        self.send(taskbar_created, 0, 0)?;
        self.check(
            "a restarted shell brings the rail back on top",
            taskbar_created != 0
                && self.visible()?
                && win::window_styles(rail).1 & WS_EX_TOPMOST != 0,
        );
        self.app(|app| app.take_frames())?;
        Ok(())
    }

    /// Styles and who gets a click: the body window takes it, the shadow
    /// margin lets it through.
    fn window_facts(&mut self) -> Result<(), String> {
        let (body, shadow, rect, scale) = self.app(|app| {
            let layer = app.rail_layer();
            (
                layer.body(),
                layer.shadow(),
                layer.placement().0,
                app.scale(),
            )
        })?;
        let (style, ex_style) = win::window_styles(body);
        self.note(&format!(
            "window styles: style {style:#010x}, extended {ex_style:#010x}"
        ));
        let wanted = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        self.check(
            "WS_POPUP with WS_EX_LAYERED | TOPMOST | TOOLWINDOW | NOACTIVATE",
            style & WS_POPUP != 0 && ex_style & wanted == wanted,
        );
        self.check(
            "the body window takes the mouse (no WS_EX_TRANSPARENT)",
            ex_style & WS_EX_TRANSPARENT == 0,
        );
        let (_, shadow_ex) = win::window_styles(shadow);
        self.check(
            "the shadow window is click-through",
            shadow_ex & (WS_EX_TRANSPARENT | WS_EX_LAYERED) == WS_EX_TRANSPARENT | WS_EX_LAYERED,
        );
        self.check(
            "the process is per-monitor DPI aware (window DPI matches the scale)",
            (win::dpi_of(body) as f32 / 96.0 - scale).abs() < 0.01,
        );
        // Not failures: another topmost window may legitimately be in front.
        let centre = (rect.left + rect.width() / 2, rect.top + rect.height() / 2);
        let at_body = win::window_at(centre.0, centre.1) == body;
        let below = (centre.0, rect.bottom + (6.0 * scale).round() as i32);
        let under = win::window_at(below.0, below.1);
        self.note(&format!(
            "    {} a click on the rail body goes to the rail",
            if at_body { "ok  " } else { "note" }
        ));
        self.note(&format!(
            "    {} a click on the shadow under the rail goes to what is behind it",
            if under != body && under != shadow {
                "ok  "
            } else {
                "note"
            }
        ));
        Ok(())
    }

    fn tray_icon(&mut self) -> Result<(), String> {
        let size = win::small_icon_size();
        let (bitmap, as_icon, tip) = self
            .app(|app| app.tray_preview(size))?
            .ok_or("the tray icon could not be drawn")?;
        bitmap
            .save_png(&self.dir.join("tray-icon.png"))
            .map_err(|e| e.to_string())?;
        bitmap
            .zoomed(8)
            .save_png(&self.dir.join("tray-icon-8x.png"))
            .map_err(|e| e.to_string())?;
        self.note(&format!(
            "tray icon: tray-icon.png ({size}x{size}), tooltip \"{tip}\""
        ));
        self.check("the bitmap converts to an icon handle", as_icon);
        Ok(())
    }
}

/// A second start with the state file the first run left: pinned at a free
/// position, so it must come up expanded and exactly there.
fn restart(dir: &Path, options: &Options, shared: &Shared) -> Result<(String, u32), String> {
    let state_file = options.state_path.as_deref().ok_or("no state file")?;
    let host = App::create(options.clone(), shared.clone())?;
    let mut run = Run {
        dir,
        host: &host,
        gfx: Gfx::new().map_err(|e| e.to_string())?,
        report: String::new(),
        failures: 0,
        step: 20,
    };
    run.note("restart with the remembered state");
    let stored = AppState::load(state_file);
    let (anchor, dock) = run.app(|app| app.anchor())?;
    run.check(
        "the rail is where it was left",
        stored.ui.position.map(|p| (p.x, p.y)) == Some(anchor) && stored.ui.dock == Some(dock),
    );
    run.check(
        "a pinned panel starts expanded",
        run.app(|app| app.is_pinned() && app.is_expanded())?,
    );
    let (panel, _) = run.record("restarted")?;
    let expected = run.offscreen_with(View::Panel, None, true, true)?;
    run.compare("the restarted panel", panel.as_ref(), &expected);
    run.app(App::quit)?;
    host.pump(false);
    Ok((run.report, run.failures))
}

/// Run the scripted session and write the PNGs into `dir`. Returns the
/// report and whether every check passed.
pub fn self_test(dir: &Path, variant: Variant) -> Result<(String, bool), String> {
    win::enable_per_monitor_dpi();
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("폴더를 만들 수 없습니다 ({}): {e}", dir.display()))?;
    // The run's own state file; a previous run's must not place this one.
    let state_file = dir.join("selftest-ui.json");
    let _ = std::fs::remove_file(&state_file);
    let shared = Shared::new(demo_model(variant, true));
    let feeder = spawn_demo_feeder(shared.clone()).map_err(|e| e.to_string())?;
    let options = Options {
        is_demo: true,
        class: CLASS.to_string(),
        config_path: dir.join("config.toml"),
        state_path: Some(state_file.clone()),
        log_path: None,
        tray: false,
        appbar: false,
        take_focus: false,
        capture: true,
        theme: Some(ThemeKind::Dark),
    };

    let outcome = (|| {
        let host = App::create(options.clone(), shared.clone())?;
        let mut run = Run {
            dir,
            host: &host,
            gfx: Gfx::new().map_err(|e| e.to_string())?,
            report: String::new(),
            failures: 0,
            step: 0,
        };
        run.note(&format!(
            "burndeck self-test: demo \"{}\", work area {}",
            variant.as_str(),
            win::primary_work_area().map_or_else(|| "unknown".to_string(), rect_text)
        ));
        run.window_facts()?;
        run.cycle(false)?;
        // The Windows theme changes: a settings-change message arrives.
        run.app(|app| app.set_theme_override(Some(ThemeKind::Light)))?;
        run.send(msg::SETTINGCHANGE, 0, 0)?;
        run.cycle(true)?;
        run.interactions(&state_file)?;
        run.tray_icon()?;

        // Leave it pinned in a free place for the restart below.
        let home = run.body()?;
        run.drag_body_to((home.left + 120, home.top + 90))?;
        run.click_strip()?;
        run.click_footer(FooterButton::Pin)?;
        run.app(App::quit)?;
        host.pump(false);
        run.check("the rail is gone after quitting", !run.visible()?);
        let (mut report, mut failures) = (std::mem::take(&mut run.report), run.failures);
        drop(run);
        drop(host);

        let (more, failed) = restart(dir, &options, &shared)?;
        report.push_str(&more);
        failures += failed;
        let _ = std::fs::remove_file(&state_file);
        let _ = std::fs::remove_file(state_file.with_extension("base.json"));

        let pngs = std::fs::read_dir(dir).map_or(0, |entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "png"))
                .count()
        });
        let _ = writeln!(
            report,
            "{pngs} PNG files in {}; {}",
            dir.display(),
            if failures == 0 {
                "all checks passed".to_string()
            } else {
                format!("{failures} check(s) FAILED")
            }
        );
        Ok((report, failures == 0))
    })();

    shared.clear_waker();
    shared.shutdown();
    let _ = feeder.join();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{View as LiveView, WM_MODEL};

    fn hidden() -> (Host<App>, Shared, win::HWND) {
        let shared = Shared::new(demo_model(Variant::Ten, true));
        let host = App::create_hidden(
            Options {
                is_demo: true,
                class: "burndeck.hidden.test".into(),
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
        let hwnd = host.with(|app| app.rail.body()).unwrap();
        (host, shared, hwnd)
    }

    #[test]
    fn close_during_a_borrow_quits_and_a_lost_card_rejoins_the_host() {
        let (host, shared, rail) = hidden();
        let old = host
            .with(|app| {
                app.hidden_by_user = true;
                app.card_for = Some(0);
                app.card.body()
            })
            .unwrap();
        host.send(old, msg::CLOSE, 0, 0);
        assert_eq!(host.with(|a| a.card_for), Some(None));
        assert_ne!(win::window_styles(old).1 & WS_EX_LAYERED, 0);
        // SAFETY: this is the private test window created on this thread.
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::DestroyWindow(old).unwrap();
        }
        let new = host
            .with(|a| {
                assert!(a.card.body().is_invalid());
                assert!(a.ensure_card());
                a.card_for = Some(1);
                a.card.body()
            })
            .unwrap();
        host.send(new, msg::CLOSE, 0, 0);
        assert_eq!(host.with(|a| a.card_for), Some(None));
        assert!(!shared.is_shutting_down());
        host.with(|_| {
            host.send(rail, msg::CLOSE, 0, 0);
        });
        assert!(shared.is_shutting_down());
        assert_ne!(win::window_styles(rail).1 & WS_EX_LAYERED, 0);
        host.pump(false);
    }

    #[test]
    fn destroying_the_primary_window_stops_the_worker() {
        let (host, shared, rail) = hidden();
        host.with(|_| {
            // SAFETY: this is the private test window created on this thread.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::DestroyWindow(rail).unwrap();
            }
        });
        assert!(shared.is_shutting_down());
        host.pump(false);
    }

    #[test]
    fn settings_edits_reconcile_density_theme_and_fullscreen() {
        use burndeck_core::{RailDensity, ThemePref};
        let (host, shared, _) = hidden();
        host.with(|app| {
            app.cycle_density();
            assert_eq!(app.display().density, RailDensity::Slim);
            app.fullscreen = true;
            assert!(!app.should_show());
            shared.update(|m| {
                m.config.rail.theme = ThemePref::Light;
                m.config.rail.hide_in_fullscreen = false;
                m.config.rail.density = RailDensity::Capsule;
            });
            app.refresh_board();
            assert!(app.should_show());
            assert_eq!(app.theme, ThemeKind::Dark);
            assert_eq!(app.stored.ui.density, None);
            assert_eq!(app.display().density, RailDensity::Capsule);
            assert!(app.strip_layout().cells.is_empty());
            app.set_theme_override(None);
            app.sync();
            assert_eq!(app.theme, ThemeKind::Light);
            app.quit();
        })
        .unwrap();
        host.pump(false);
    }

    #[test]
    fn collapsed_invalidation_tracks_only_painted_data() {
        let (host, shared, rail) = hidden();
        shared.update(|m| m.next_refresh = Some(crate::demo::NOW + 120));
        host.send(rail, WM_MODEL, 0, 0);
        assert!(host.with(|a| a.take_frames().is_empty()).unwrap());
        host.with(|a| {
            a.refresh_board();
            assert!(!a.rail_dirty);
            shared.update(|m| m.refreshing = true);
            a.refresh_board();
            assert!(a.rail_dirty);
            a.rail_dirty = false;
            a.expanded = true;
            shared.update(|m| m.next_refresh = None);
            a.refresh_board();
            assert!(a.rail_dirty);
            a.work = IRect::new(-1920, 0, 0, 1000);
            a.scale = 2.0;
            a.anchor = (-1700, 872);
            let (_, view) = a.render_view().unwrap();
            let LiveView::Panel(panel) = &view else {
                panic!()
            };
            assert!(panel.max_scroll > 0 && panel.rail.body.bottom() == panel.body.bottom());
            a.view = Some(view);
            a.scroll_wheel(
                &win::Msg {
                    hwnd: rail,
                    id: msg::MOUSEWHEEL,
                    wparam: (-120i16 as u16 as usize) << 16,
                    lparam: 0,
                },
                false,
            );
            assert!(a.scroll > 0);
            a.quit();
        });
        host.pump(false);
    }

    #[test]
    fn work_area_change_flips_the_panel_without_moving_the_anchor() {
        let (host, _, _) = hidden();
        host.with(|a| {
            a.work = IRect::new(0, 0, 1920, 1350);
            a.scale = 1.0;
            a.dock = Dock::Free;
            a.anchor = (500, 550);
            a.expanded = true;
            let (_, before) = a.render_view().unwrap();
            assert_eq!(before.rail().body.y, before.body().y);
            a.sync_layout(IRect::new(0, 0, 1920, 900), 1.0, ThemeKind::Dark);
            assert_eq!(a.anchor, (500, 550));
            assert!(a.rail_dirty);
            let (_, after) = a.render_view().unwrap();
            assert_eq!(after.rail().body.bottom(), after.body().bottom());
            a.expanded = false;
            a.card_for = Some(1);
            a.sync_layout(IRect::new(0, 0, 1920, 810), 1.0, ThemeKind::Dark);
            assert!(a.card_dirty);
            a.quit();
        });
        host.pump(false);
    }

    #[test]
    fn ghost_escape_does_not_toggle_back_on() {
        let (host, _, rail) = hidden();
        host.with(|a| {
            a.hidden_by_user = true;
            a.ghost = true;
            a.rail.set_click_through(true);
        });
        for _ in 0..2 {
            host.send(rail, msg::HOTKEY, win::GHOST_HOTKEY, 0);
            assert_eq!(win::window_styles(rail).1 & WS_EX_TRANSPARENT, 0);
        }
        assert!(crate::ui::MENU_GHOST.contains("Ctrl+Alt+B"));
        host.with(App::quit);
        host.pump(false);
    }
}
