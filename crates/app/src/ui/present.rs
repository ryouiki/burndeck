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
pub(super) fn tray_tip(board: &burndeck_core::Board) -> String {
    match &board.capsule {
        Some(capsule) => format!(
            "burndeck{}{} {}{}{}",
            fmt::SEP,
            fmt::NEXT_HEADING,
            capsule.title,
            fmt::SEP,
            capsule.sub
        ),
        None => format!("burndeck{}{}", fmt::SEP, fmt::NEXT_NONE),
    }
}

impl App {
    fn scene(&self) -> Scene<'_> {
        Scene {
            board: &self.board,
            clock: self.clock,
            next_poll: self.next_poll,
            palette: Palette::get(self.theme),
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

    fn origin_for(&self, view: &View) -> (i32, i32) {
        match view {
            View::Rail(l) => (
                self.anchor.0 - l.body.x.round() as i32,
                self.anchor.1 - l.body.y.round() as i32,
            ),
            View::Panel(l) => {
                let rail_body = (l.rail.body.w.round() as i32, l.rail.body.h.round() as i32);
                let panel_body = (l.body.w.round() as i32, l.body.h.round() as i32);
                let (x, y, _) =
                    place::panel_origin(self.anchor, rail_body, panel_body, self.work_area());
                (x - l.body.x.round() as i32, y - l.body.y.round() as i32)
            }
        }
    }

    fn draw_rail(&mut self) {
        if !self.should_show() {
            return;
        }
        let rendered = {
            let scene = self.scene();
            let state = self.view_state();
            if self.expanded {
                draw::panel_surface(&self.gfx, &scene, self.scale, &state)
                    .map(|(surface, l)| (surface, View::Panel(Box::new(l))))
            } else {
                draw::rail_surface(&self.gfx, &scene, self.scale, &state)
                    .map(|(surface, l)| (surface, View::Rail(l)))
            }
        };
        let (mut surface, view) = match rendered {
            Ok(rendered) => rendered,
            Err(e) => {
                win::debug_log(&format!("drawing the rail failed: {e}"));
                return;
            }
        };
        let origin = self.origin_for(&view);
        let body = IRect::from_rect(&view.body());
        self.remember("rail", &surface, origin, body);
        if let Err(e) = self.rail.present(&mut surface, body, origin.0, origin.1) {
            win::debug_log(&format!("presenting the rail failed: {e}"));
            return;
        }
        self.origin = origin;
        self.view = Some(view);
        if let Some(press) = self.press.as_mut() {
            // The window follows the mouse by this offset; a redraw during
            // a drag (another monitor's scale) changes it.
            press.offset = (origin.0 - self.anchor.0, origin.1 - self.anchor.1);
        }
        if !self.rail.is_visible() {
            self.rail.show(true);
        }
    }

    fn draw_card(&mut self) {
        let Some(index) = self.card_for else {
            return;
        };
        let Some(View::Rail(rail)) = self.view.as_ref() else {
            return;
        };
        let rendered =
            draw::hover_surface(&self.gfx, &self.scene(), index, self.scale, self.card_hover);
        let (mut surface, card) = match rendered {
            Ok(Some(rendered)) => rendered,
            Ok(None) => return,
            Err(e) => {
                win::debug_log(&format!("drawing the card failed: {e}"));
                return;
            }
        };
        let work = self.work_area();
        let gap = (layout::HOVER_GAP * rail.scale).round() as i32;
        let rail_top = self.anchor.1;
        let rail_bottom = rail_top + rail.body.h.round() as i32;
        let card_body = IRect::from_rect(&card.body);
        let above = place::card_goes_above(rail_top, rail_bottom, card_body.height(), gap, work);
        let Some((dx, dy)) = layout::hover_offset(rail, &card, index, above) else {
            return;
        };
        let body_x = place::card_x(self.origin.0 + dx + card_body.left, card_body.width(), work);
        let at = (body_x - card_body.left, self.origin.1 + dy);
        self.remember("card", &surface, at, card_body);
        if let Err(e) = self.card.present(&mut surface, card_body, at.0, at.1) {
            win::debug_log(&format!("presenting the card failed: {e}"));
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
            || tray_tip(&self.board),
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
        Some((surface.to_bitmap(), as_icon, tray_tip(&self.board)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn the_tooltip_names_the_next_account() {
        assert_eq!(
            tray_tip(&demo::board(Variant::Mockup)),
            "burndeck · 지금 Claude B · 62% 남음 · 1일 3시간"
        );
        assert_eq!(
            tray_tip(&demo::board(Variant::Unknown)),
            "burndeck · 태울 계정 없음"
        );
        // The shell's tooltip holds 127 UTF-16 units.
        for variant in Variant::ALL {
            assert!(tray_tip(&demo::board(variant)).encode_utf16().count() < 128);
        }
    }
}
