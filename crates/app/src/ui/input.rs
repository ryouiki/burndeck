//! What the mouse and the keyboard do: hover, click, drag, expand and
//! collapse. Coordinates arriving here are client-area pixels of a body
//! window, whose origin is the body rectangle's top-left corner.

use super::{place, App, Press, CARD_HIDE_MS, CARD_SHOW_MS, TIMER_CARD_HIDE, TIMER_CARD_SHOW};
use crate::geom::IRect;
use crate::layout::{FooterButton, Hit, HoverHit};
use crate::win::{self, msg, Msg, Reply};

impl App {
    /// What is under a client-area point of the rail's body window.
    fn hit_at(&self, x: i32, y: i32) -> Hit {
        match &self.view {
            Some(view) => {
                let body = view.body();
                view.hit(x as f32 + body.x, y as f32 + body.y)
            }
            None => Hit::None,
        }
    }

    /// True when a client-area point is on the rail strip (the whole
    /// collapsed rail, or the header of the panel).
    fn on_strip(&self, y: i32) -> bool {
        self.view
            .as_ref()
            .is_some_and(|view| (y as f32) < view.rail().body.h)
    }

    pub(super) fn rail_mouse_move(&mut self, x: i32, y: i32) {
        let hwnd = self.rail.body();
        if self.press.is_some() {
            self.drag_to(win::client_to_screen(hwnd, x, y));
            return;
        }
        if self.ghost {
            return;
        }
        let entered = !self.inside;
        if entered {
            self.inside = true;
            win::track_leave(hwnd);
        }
        let hit = self.hit_at(x, y);
        if hit != self.hover || entered {
            self.hover = hit;
            self.rail_dirty = true;
            self.card_intent();
        }
    }

    pub(super) fn rail_mouse_leave(&mut self) {
        if !self.inside {
            return;
        }
        self.inside = false;
        self.hover = Hit::None;
        self.rail_dirty = true;
        self.card_intent();
    }

    /// Follow the hovered ring with the card: open it after a short rest,
    /// move it at once when one is open already, close it a moment after
    /// the mouse has left both the ring and the card.
    fn card_intent(&mut self) {
        let hwnd = self.rail.body();
        match self.hover {
            Hit::Ring(index) if !self.expanded && !self.ghost => {
                win::kill_timer(hwnd, TIMER_CARD_HIDE);
                if self.card_for.is_some() {
                    self.show_card(index);
                } else if self.card_wanted != Some(index) {
                    self.card_wanted = Some(index);
                    win::set_timer(hwnd, TIMER_CARD_SHOW, CARD_SHOW_MS);
                }
            }
            _ => {
                self.card_wanted = None;
                win::kill_timer(hwnd, TIMER_CARD_SHOW);
                if self.card_for.is_some() {
                    win::set_timer(hwnd, TIMER_CARD_HIDE, CARD_HIDE_MS);
                }
            }
        }
    }

    pub(super) fn rail_button_down(&mut self, x: i32, y: i32) {
        if self.ghost || self.press.is_some() {
            return;
        }
        let hwnd = self.rail.body();
        self.press = Some(Press {
            start: win::client_to_screen(hwnd, x, y),
            anchor: self.anchor,
            offset: (self.origin.0 - self.anchor.0, self.origin.1 - self.anchor.1),
            hit: self.hit_at(x, y),
            header: self.on_strip(y),
            dragging: false,
        });
        win::set_capture(hwnd);
        self.card_wanted = None;
        win::kill_timer(hwnd, TIMER_CARD_SHOW);
        self.rail_dirty = true;
    }

    pub(super) fn rail_button_up(&mut self, x: i32, y: i32) {
        let Some(press) = self.press.take() else {
            return;
        };
        win::release_capture();
        self.rail_dirty = true;
        if press.dragging {
            self.finish_drag();
        } else if self.hit_at(x, y) == press.hit {
            self.click(press.hit, press.header);
        }
    }

    /// Another window took the mouse capture in the middle of a press.
    pub(super) fn capture_lost(&mut self) {
        if let Some(press) = self.press.take() {
            self.rail_dirty = true;
            if press.dragging {
                self.finish_drag();
            }
        }
    }

    /// Drop a press without acting on it.
    pub(super) fn cancel_press(&mut self) {
        if self.press.take().is_some() {
            win::release_capture();
            self.rail_dirty = true;
        }
    }

    fn drag_to(&mut self, screen: (i32, i32)) {
        let Some(press) = self.press.as_mut() else {
            return;
        };
        let (dx, dy) = (screen.0 - press.start.0, screen.1 - press.start.1);
        let started = !press.dragging;
        if started {
            // A small wobble while clicking is still a click.
            if dx.abs().max(dy.abs()) < win::drag_threshold() {
                return;
            }
            press.dragging = true;
        }
        let (x, y) = (press.anchor.0 + dx, press.anchor.1 + dy);
        let offset = press.offset;
        if started {
            self.hide_card();
        }

        let body = self.rail_body_size();
        let rect = IRect::from_size(x, y, body.0, body.1);
        let work = win::work_area_of(rect).unwrap_or_else(|| self.work_area());
        let seat = place::snap(x, y, body, work, self.scale);
        self.anchor = (seat.x, seat.y);
        self.dock = seat.dock;

        let scale = App::scale_at(self.rail_body_rect());
        if (scale - self.scale).abs() > 0.001 {
            // Onto a monitor with another scale: redraw at the new size.
            self.scale = scale;
            self.rail_dirty = true;
        } else {
            self.origin = (self.anchor.0 + offset.0, self.anchor.1 + offset.1);
            self.rail.move_to(self.origin.0, self.origin.1);
        }
    }

    /// The button came up after a drag: settle fully inside the monitor,
    /// snap once more and remember the place.
    fn finish_drag(&mut self) {
        let body = self.rail_body_size();
        let work = self.work_area();
        let (x, y) = place::keep_inside(self.anchor.0, self.anchor.1, body, work);
        let seat = place::snap(x, y, body, work, self.scale);
        self.anchor = (seat.x, seat.y);
        self.dock = seat.dock;
        self.scale = App::scale_at(self.rail_body_rect());
        self.rail_dirty = true;
        self.save_state();
    }

    fn click(&mut self, hit: Hit, header: bool) {
        match hit {
            Hit::None | Hit::QueueRow(_) | Hit::PanelRow(_) => {}
            Hit::FooterButton(FooterButton::Refresh) => self.refresh(),
            Hit::FooterButton(FooterButton::Pin) => self.toggle_pin(),
            Hit::FooterButton(FooterButton::Ghost) => self.set_ghost(!self.ghost),
            Hit::FooterButton(FooterButton::Settings) => self.open_config(),
            Hit::Body | Hit::Capsule | Hit::Ring(_) => {
                if !self.expanded {
                    self.expand();
                } else if header {
                    self.collapse(true);
                }
            }
        }
    }

    /// Grow into the panel. The panel takes the keyboard focus (if allowed)
    /// so that Esc and a click anywhere else can close it.
    pub(super) fn expand(&mut self) {
        if self.expanded {
            return;
        }
        self.hide_card();
        self.expanded = true;
        self.rail_dirty = true;
        if self.options.take_focus {
            let hwnd = self.rail.body();
            self.focus_before = win::foreground_window().filter(|before| *before != hwnd);
            win::set_foreground(hwnd);
            self.focused = win::foreground_window() == Some(hwnd);
        }
    }

    /// Shrink back to the rail. `give_focus_back` returns the keyboard
    /// focus to the window that had it before the panel opened.
    pub(super) fn collapse(&mut self, give_focus_back: bool) {
        if !self.expanded {
            return;
        }
        self.expanded = false;
        // The layout under the mouse changes; the next mouse move says
        // what is hovered now.
        self.hover = Hit::None;
        self.rail_dirty = true;
        let before = self.focus_before.take();
        if std::mem::take(&mut self.focused) && give_focus_back {
            if let Some(before) = before {
                win::set_foreground(before);
            }
        }
    }

    /// Another window became active: an unpinned panel closes.
    pub(super) fn deactivated(&mut self) {
        self.focused = false;
        if self.expanded && !self.pinned {
            self.collapse(false);
        }
    }

    pub(super) fn card_message(&mut self, m: &Msg) -> Reply {
        let hwnd = self.card.body();
        let hit_at = |app: &App, x: i32, y: i32| match &app.card_layout {
            Some(card) => card.hit(x as f32 + card.body.x, y as f32 + card.body.y),
            None => HoverHit::None,
        };
        match m.id {
            msg::MOUSEMOVE => {
                if !self.card_inside {
                    self.card_inside = true;
                    win::track_leave(hwnd);
                    win::kill_timer(self.rail.body(), TIMER_CARD_HIDE);
                }
                let (x, y) = m.point();
                let hit = hit_at(self, x, y);
                if hit != self.card_hover {
                    self.card_hover = hit;
                    self.card_dirty = true;
                }
            }
            msg::MOUSELEAVE => {
                self.card_inside = false;
                if self.card_hover != HoverHit::None {
                    self.card_hover = HoverHit::None;
                    self.card_dirty = true;
                }
                win::set_timer(self.rail.body(), TIMER_CARD_HIDE, CARD_HIDE_MS);
            }
            msg::LBUTTONUP => {
                let (x, y) = m.point();
                match hit_at(self, x, y) {
                    HoverHit::Refresh => self.refresh(),
                    // Opening an account's tool is not built yet.
                    HoverHit::Open | HoverHit::Body | HoverHit::None => {}
                }
            }
            msg::MOUSEACTIVATE => return Reply::Done(msg::MA_NOACTIVATE),
            _ => return Reply::Default,
        }
        Reply::Done(0)
    }
}
