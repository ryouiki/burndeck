//! The notification-area icon: the NEXT account's initial on its provider
//! colour, with an amber dot while any account is behind its clock.

use burndeck_core::{Band, Board, Provider};

use crate::geom::{Point, Rect};
use crate::gfx::{Align, Canvas, TextStyle};
use crate::theme::{Color, Palette};

/// What the icon shows; two boards with the same mark need no new icon.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrayMark {
    /// Initial and provider of the account to use now, if any.
    pub next: Option<(String, Provider)>,
    /// Some account is behind pace (it has quota that will go to waste).
    pub behind: bool,
}

impl TrayMark {
    pub fn of(board: &Board) -> TrayMark {
        TrayMark {
            next: board
                .next_account()
                .map(|account| (account.initial.clone(), account.provider)),
            behind: board
                .accounts
                .iter()
                .any(|account| account.band == Some(Band::Surplus)),
        }
    }
}

/// Ink on the provider colours of the dark palette (all of them are light).
const ON_PROVIDER: Color = Color::hex(0x1C1C1E);
/// The plate when there is no account to recommend.
const IDLE_PLATE: Color = Color::hex(0x6B6B76);
const IDLE_INK: Color = Color::hex(0xF2F2F3);

/// Paint the icon into a `size` x `size` square. The icon always uses the
/// dark palette's solid provider colours: the taskbar's own colour is not
/// the app theme, and these read on both.
pub fn paint(canvas: &Canvas<'_>, mark: &TrayMark, size: f32) {
    let palette = Palette::dark();
    let unit = size / 16.0;
    let plate = Rect::new(0.0, 0.0, size, size).inset((0.5 * unit).round());
    let (fill, ink, text) = match &mark.next {
        Some((initial, provider)) => (palette.provider(*provider), ON_PROVIDER, initial.as_str()),
        None => (IDLE_PLATE, IDLE_INK, "\u{2013}"),
    };
    canvas.fill_round_rect(plate, 3.5 * unit, fill);
    let text_size = if text.chars().count() > 1 { 9.0 } else { 11.0 };
    let style = TextStyle::new(text_size * unit, 700, ink);
    // With the dot in the upper right corner, the initial moves a little
    // towards the lower left so the two do not touch.
    let nudge = if mark.behind { unit } else { 0.0 };
    canvas.text(
        text,
        plate.offset(-(nudge * 0.75).round(), (nudge * 0.75).round()),
        Align::Center,
        &style,
    );
    if mark.behind {
        let center = Point::new(size - 3.25 * unit, 3.25 * unit);
        canvas.fill_circle(center, 3.25 * unit, ON_PROVIDER);
        canvas.fill_circle(center, 2.25 * unit, palette.amber);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn mark_follows_the_board() {
        let mark = TrayMark::of(&demo::board(Variant::Mockup));
        assert_eq!(mark.next, Some(("B".to_string(), Provider::Claude)));
        assert!(mark.behind);
        let none = TrayMark::of(&demo::board(Variant::Unknown));
        assert_eq!(none.next, None);
        assert!(!none.behind);
    }
}
