//! The notification-area icon: the NEXT account's logo on its provider
//! colour, with an amber dot while any account is behind its clock.

use burndeck_core::{Band, Board, Provider};

use crate::geom::{Point, Rect};
use crate::gfx::{Align, Canvas, TextStyle};
use crate::theme::{Color, Palette};

/// What the icon shows; two boards with the same mark need no new icon.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrayMark {
    /// At 16 px the logo alone is legible, even for a shared provider.
    pub next: Option<Provider>,
    /// Some account is behind pace (it has quota that will go to waste).
    pub behind: bool,
}

impl TrayMark {
    pub fn of(board: &Board) -> TrayMark {
        TrayMark {
            next: board.next_account().map(|account| account.provider),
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
    let fill = mark
        .next
        .map_or(IDLE_PLATE, |provider| palette.provider(provider));
    canvas.fill_round_rect(plate, 3.5 * unit, fill);
    let nudge = if mark.behind { unit } else { 0.0 };
    let bounds = plate.offset(-nudge, nudge);
    if let Some(provider) = mark.next {
        super::logo::paint_provider_logo(
            canvas,
            provider,
            bounds.inset(unit + 0.5 * nudge),
            ON_PROVIDER,
        );
    } else {
        canvas.text(
            "–",
            bounds,
            Align::Center,
            &TextStyle::new(11.0 * unit, 700, IDLE_INK),
        );
    }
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
        assert_eq!(mark.next, Some(Provider::Claude));
        assert!(mark.behind);
        let none = TrayMark::of(&demo::board(Variant::Unknown));
        assert_eq!(none.next, None);
        assert!(!none.behind);
    }
}
