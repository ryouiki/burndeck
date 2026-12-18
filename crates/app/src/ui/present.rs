//! Rendering through `draw` and putting the result on screen.
//!
//! Handlers never draw directly: they change state and mark the rail or the
//! card dirty; [`App::flush`] runs once at the end of each message.

use burndeck_core::fmt;

use super::{place, App, Frame};
use crate::draw::{self, Scene, TrayMark, ViewState};
use crate::geom::{IRect, Rect};
use crate::gfx::{Bitmap, Surface};
use crate::layout::{self, Hit, HoverHit, PanelLayout, RailLayout};
use crate::theme::Palette;
use crate::win;

/// What the rail window shows.
#[derive(Debug, Clone)]
pub(super) enum View {
    Rail(RailLayout),
    Panel(Box<PanelLayout>),
}

impl View {
    /// The rail strip: the whole collapsed rail, or the panel's header.
    pub(super) fn rail(&self) -> &RailLayout {
        match self {
            View::Rail(l) => l,
            View::Panel(l) => &l.rail,
        }
    }

    /// The visible body inside the surface.
    pub(super) fn body(&self) -> Rect {
        match self {
            View::Rail(l) => l.body,
            View::Panel(l) => l.body,
        }
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Hit {
        match self {
            View::Rail(l) => l.hit(x, y),
            View::Panel(l) => l.hit(x, y),
        }
    }
}

/// Tooltip of the notification-area icon: the account to use now.
fn tooltip(board: &burndeck_core::Board, display: layout::DisplayPrefs) -> String {
    match &board.capsule {
        Some(capsule) => format!(
            "burndeck{}{} {}{}{}",
            fmt::SEP,
            fmt::NEXT_HEADING,
            capsule.title,
            fmt::SEP,
            draw::model::capsule_sub(&board.accounts[capsule.index], capsule, display)
        ),
        None => format!("burndeck{}{}", fmt::SEP, draw::model::empty_title(board)),
    }
}

impl App {
    pub(super) fn scene(&self) -> Scene<'_> {
        Scene {
            display: self.display(),
            board: &self.board,
            clock: self.clock,
            next_poll: self.next_poll,
            palette: Palette::get(self.theme),
            refreshing: self.refreshing,
            retry_minutes: self.retry_minutes,
        }
    }

    fn view_state(&self) -> ViewState {
        // The ring whose card is open stays highlighted while the mouse is
        // on the card.
        let hover = match (self.hover, self.card_for) {
            (Hit::None, Some(index)) if !self.expanded => Hit::Ring(index),
            (hover, _) => hover,
        };
        ViewState {
            hover,
            active: self.inside || self.expanded || self.card_for.is_some() || self.press.is_some(),
            pinned: self.pinned,
            ghost: self.ghost,
        }
    }

    fn remember(&mut self, window: &'static str, surface: &Surface, at: (i32, i32), body: IRect) {
        if self.options.capture {
            self.frames.push(Frame {
                window,
                bitmap: surface.to_bitmap(),
                x: at.0,
                y: at.1,
                body,
            });
        }
    }

    /// Redraw whatever was marked dirty since the last call.
    pub(super) fn flush(&mut self) {
        if std::mem::take(&mut self.rail_dirty) {
            self.draw_rail();
        }
        if std::mem::take(&mut self.card_dirty) {
            self.draw_card();
        }
    }

    pub(super) fn log_failure(&self, message: &'static str) {
        win::debug_log(message);
        if let Some(path) = &self.options.log_path {
            crate::paths::log(path, message);
        }
    }

    pub(super) fn render_view(&self) -> crate::gfx::Result<(Surface, View)> {
        let scene = self.scene();
        let state = self.view_state();
        let rail = self.strip_layout();
        if !self.expanded {
            return draw::paint_rail(&self.gfx, &scene, rail, &state)
                .map(|(s, l)| (s, View::Rail(l)));
        }
        let mut limits = layout::Limits::work(self.work);
        let mut panel = layout::panel_in(&self.board, rail, limits, self.scroll);
        if panel.rail.side.is_some() {
            return draw::paint_panel(&self.gfx, &scene, panel, &state)
                .map(|(s, l)| (s, View::Panel(Box::new(l))));
        }
        let below = self.work.bottom - self.anchor.1;
        let above = self.anchor.1 + panel.rail.body.h as i32 - self.work.top;
        let up = self
            .drag_above
            .unwrap_or(panel.body.h as i32 > below && above > below);
        // Avoid moving the strip when the preferred side fits a full row.
        // During a drag keep the viewport the user grabbed.
        let available = if up { above } else { below };
        let min = panel.rail.body.h + (layout::PANEL_MIN_EXTENSION * panel.scale).round();
        let cap = if let (Some(_), Some(View::Panel(previous))) = (self.drag_above, &self.view) {
            previous.body.h.max(min)
        } else {
            (available as f32).max(min)
        };
        if cap < panel.body.h {
            limits.height = cap;
            panel = layout::panel_in(&self.board, panel.rail, limits, self.scroll);
        }
        let mut x = self.anchor.0;
        if let (Some(_), Some(View::Panel(previous))) = (self.drag_above, &self.view) {
            x -= (previous.rail.body.x - previous.body.x) as i32;
        }
        let x = place::card_x(x, panel.body.w as i32, self.work);
        panel.position_header((self.anchor.0 - x) as f32, up);
        draw::paint_panel(&self.gfx, &scene, panel, &state)
            .map(|(s, l)| (s, View::Panel(Box::new(l))))
    }

    fn present_view(&mut self, mut surface: Surface, view: View) -> crate::gfx::Result<()> {
        let body = IRect::from_rect(&view.body());
        let header = IRect::from_rect(&view.rail().body);
        let (x, y) = place::keep_inside(
            self.anchor.0 + body.left - header.left,
            self.anchor.1 + body.top - header.top,
            (body.width(), body.height()),
            self.work,
        );
        let origin = (x - body.left, y - body.top);
        self.remember("rail", &surface, origin, body);
        self.rail.present(&mut surface, body, origin.0, origin.1)?;
        if let View::Panel(l) = &view {
            self.scroll = l.scroll;
        }
        self.origin = origin;
        self.view = Some(view);
        if !self.rail.is_visible() {
            self.rail.show(true);
        }
        Ok(())
    }

    fn draw_rail(&mut self) {
        if !self.should_show() {
            return;
        }
        self.render_failed = false;
        if self
            .render_view()
            .and_then(|(surface, view)| self.present_view(surface, view))
            .is_ok()
        {
            return;
        }
        self.render_failed = true;
        self.log_failure("rail rendering failed; showing error rail");
        self.hide_card();
        self.collapse(false);
        self.rail_dirty = false;
        self.view = None;
        let fallback = draw::error_rail(&self.gfx, &self.scene(), self.scale);
        if fallback
            .and_then(|(s, l)| self.present_view(s, View::Rail(l)))
            .is_err()
        {
            self.rail.show(false);
            self.log_failure("error rail unavailable");
        }
    }

    pub(super) fn ensure_card(&mut self) -> bool {
        if self.card.body().is_invalid() {
            match win::Layer::create(&format!("{}.card", self.options.class), "") {
                Ok(layer) => {
                    self.attachments.attach(layer.body());
                    self.card = layer;
                }
                Err(_) => {
                    self.log_failure("could not recreate card");
                    self.hide_card();
                    return false;
                }
            }
        }
        true
    }

    fn draw_card(&mut self) {
        let Some(index) = self.card_for else {
            return;
        };
        if !self.ensure_card() {
            return;
        }
        let Some(View::Rail(rail)) = self.view.as_ref() else {
            return;
        };
        let work = self.work;
        let gap = (layout::HOVER_GAP * rail.scale).round() as i32;
        let rail_top = self.anchor.1;
        let rail_bottom = rail_top + rail.body.h as i32;
        let mut limits = layout::Limits::work(work);
        let side = (work.bottom - rail_bottom).max(rail_top - work.top) - gap;
        if rail.side.is_some() {
            limits.width -= rail.body.w + gap as f32;
        } else if side >= 125 {
            limits.height = side as f32;
        }
        let rendered = draw::hover_in(
            &self.gfx,
            &self.scene(),
            index,
            self.scale,
            self.card_hover,
            limits,
            self.card_scroll,
        );
        let (mut surface, card) = match rendered {
            Ok(Some(rendered)) => rendered,
            Ok(None) | Err(_) => {
                self.log_failure("drawing the card failed");
                self.hide_card();
                return;
            }
        };
        self.card_scroll = self.card_scroll.min(card.max_scroll);
        let card_body = IRect::from_rect(&card.body);
        let above = place::card_goes_above(rail_top, rail_bottom, card_body.height(), gap, work);
        let Some((dx, dy)) = layout::hover_offset(rail, &card, index, above) else {
            self.hide_card();
            return;
        };
        let body_x = place::card_x(self.origin.0 + dx + card_body.left, card_body.width(), work);
        let (_, body_y) = place::keep_inside(
            body_x,
            self.origin.1 + dy + card_body.top,
            (card_body.width(), card_body.height()),
            work,
        );
        let at = (body_x - card_body.left, body_y - card_body.top);
        self.remember("card", &surface, at, card_body);
        if self
            .card
            .present(&mut surface, card_body, at.0, at.1)
            .is_err()
        {
            self.log_failure("presenting the card failed");
            self.hide_card();
            return;
        }
        self.card_layout = Some(card);
        if !self.card.is_visible() {
            self.card.show(true);
        }
    }

    /// Open the hover card of account `index` (or move it there).
    pub(super) fn show_card(&mut self, index: usize) {
        if self.expanded || self.ghost || !self.should_show() || self.press.is_some() {
            return;
        }
        if self.card_for != Some(index) {
            self.card_for = Some(index);
            self.card_scroll = 0;
            self.card_hover = HoverHit::None;
            // The rail shows which ring the card belongs to.
            self.rail_dirty = true;
        }
        self.card_dirty = true;
    }

    /// Close the hover card and forget any card that was about to open.
    pub(super) fn hide_card(&mut self) {
        let hwnd = self.rail.body();
        win::kill_timer(hwnd, super::TIMER_CARD_SHOW);
        win::kill_timer(hwnd, super::TIMER_CARD_HIDE);
        self.card_wanted = None;
        self.card_dirty = false;
        if self.card_for.take().is_some() {
            self.card.show(false);
            self.card_layout = None;
            self.card_hover = HoverHit::None;
            self.card_inside = false;
            self.rail_dirty = true;
        }
    }

    /// Bring the notification-area icon and its tooltip up to date.
    pub(super) fn update_tray(&mut self, force: bool) {
        if self.tray.is_none() {
            return;
        }
        let tip = self.config_problem.map_or_else(
            || tooltip(&self.board, self.display()),
            |message| format!("burndeck · {message}"),
        );
        let shown = (TrayMark::of(&self.board), tip);
        if !force && self.tray_shown.as_ref() == Some(&shown) {
            return;
        }
        let icon = draw::tray_surface(&self.gfx, &shown.0, win::small_icon_size())
            .and_then(|surface| surface.to_icon());
        match (icon, self.tray.as_mut()) {
            (Ok(icon), Some(tray)) => {
                tray.set(icon, &shown.1);
                self.tray_shown = Some(shown);
            }
            (Err(e), _) => win::debug_log(&format!("drawing the tray icon failed: {e}")),
            _ => {}
        }
    }

    /// The notification-area icon as a bitmap, and whether the system took
    /// it as an icon (for the self-test, which shows no real tray icon).
    pub fn tray_preview(&self, size: u32) -> Option<(Bitmap, bool, String)> {
        let mark = TrayMark::of(&self.board);
        let surface = draw::tray_surface(&self.gfx, &mark, size).ok()?;
        let as_icon = surface.to_icon().is_ok();
        Some((
            surface.to_bitmap(),
            as_icon,
            tooltip(&self.board, self.display()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn the_tooltip_names_the_next_account() {
        let tray_tip = |b: &burndeck_core::Board| tooltip(b, Default::default());
        assert_eq!(
            tray_tip(&demo::board(Variant::Mockup)),
            "burndeck · 지금 Claude B · 62% 남음 · 1일 3시간"
        );
        assert_eq!(
            tray_tip(&demo::board(Variant::Unknown)),
            "burndeck · 사용량 조회 중"
        );
        // The shell's tooltip holds 127 UTF-16 units.
        for variant in Variant::ALL {
            assert!(tray_tip(&demo::board(variant)).encode_utf16().count() < 128);
        }
    }
}
