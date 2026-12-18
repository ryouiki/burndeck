//! One pace ring: the account's long window as a clock of its own.
//!
//! Geometry is the approved mockup's 40 x 40 viewBox: ring radius 15 with a
//! stroke of 4, the time tick from radius 11 to 19 with a stroke of 2, the
//! centre chip with radius 9.5. Angles are fractions of a turn, clockwise
//! from 12 o'clock (window start / reset).

use burndeck_core::board::AccountView;

use super::glyph::{self, Icon};
use super::model::{self, CaptionGlyph, Gauge, Span, Texture};
use super::parts::{self, Ink};
use crate::geom::{polar, Path, Point, Rect};
use crate::gfx::{Align, Canvas, Cap};
use crate::layout::{CellLayout, RING_BOX};
use crate::theme::Color;

const RING_R: f32 = 15.0;
const RING_W: f32 = 4.0;
const TICK_INNER: f32 = 11.0;
const TICK_OUTER: f32 = 19.0;
const TICK_W: f32 = 2.0;
const CHIP_R: f32 = 9.5;
/// The thin inner ring that marks a locked 5 hour window.
const LOCK_R: f32 = 11.35;
const LOCK_W: f32 = 1.5;
/// Circumference of the ring's centre line in viewBox units.
const CIRCUMFERENCE: f32 = std::f32::consts::TAU * RING_R;

/// viewBox units along the ring as a fraction of a turn.
fn turn(units: f32) -> f32 {
    units / CIRCUMFERENCE
}

fn arcs(center: Point, radius: f32, spans: &[(f32, f32)]) -> Path {
    let mut path = Path::new();
    for &(from, to) in spans {
        path.add_arc(center, radius, from, to);
    }
    path
}

fn stroke_arcs(canvas: &Canvas<'_>, center: Point, u: f32, spans: &[(f32, f32)], color: Color) {
    if !spans.is_empty() {
        canvas.stroke_path(
            &arcs(center, RING_R * u, spans),
            RING_W * u,
            color,
            Cap::Flat,
        );
    }
}

/// The usage arc as spans in the base colour and spans in violet.
fn usage_spans(gauge: &Gauge) -> (Vec<Span>, Vec<Span>) {
    let Some(used) = gauge.used.filter(|_| gauge.has_arc()) else {
        return (Vec::new(), Vec::new());
    };
    let pieces = match gauge.texture {
        Texture::Dashed => model::segments(0.0, used.min(1.0 - turn(2.6)), turn(4.6), turn(2.6)),
        _ => vec![(0.0, used)],
    };
    let Some((v0, v1)) = gauge.violet else {
        return (pieces, Vec::new());
    };
    let (mut base, mut violet) = (Vec::new(), Vec::new());
    for (from, to) in pieces {
        let (before, rest) = model::split(from, to, v0);
        base.extend(before);
        if let Some((a, b)) = rest {
            let (inside, after) = model::split(a, b, v1);
            violet.extend(inside);
            base.extend(after);
        }
    }
    (base, violet)
}

/// Paint the ring of `account` into the cell: track, usage, amber gap or
/// violet excess, lock ring, time tick, centre chip and badge.
pub fn paint(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    account: &AccountView,
    cell: &CellLayout,
    prefs: crate::layout::DisplayPrefs,
    multi_provider: bool,
) {
    let u = cell.ring.w / RING_BOX;
    let c = cell.ring.center();
    let gauge = model::ring_gauge(account, ink.s);

    // Back the whole stroke with an opaque one-pixel surface-colour halo.
    canvas.stroke_circle(c, RING_R * u, RING_W * u + 2.0, ink.p.halo());
    // Track.
    match gauge.texture {
        Texture::Dotted => {
            let marks = model::dots(16, 0.43);
            stroke_arcs(canvas, c, u, &marks, ink.p.muted);
        }
        Texture::Dashed if !gauge.has_arc() => {
            stroke_arcs(
                canvas,
                c,
                u,
                &model::dots(10, 0.68),
                ink.p.muted.faded(0.65),
            );
        }
        _ => canvas.stroke_circle(c, RING_R * u, RING_W * u, ink.p.track),
    }

    // Usage.
    let base_color = match gauge.texture {
        Texture::Solid => ink.p.fg,
        _ => ink.p.muted,
    };
    if gauge.texture == Texture::Solid
        && gauge.violet.is_none()
        && gauge.used.is_some_and(|x| x >= 0.999)
    {
        canvas.stroke_circle(c, RING_R * u, RING_W * u, base_color);
    } else {
        let (base, violet) = usage_spans(&gauge);
        stroke_arcs(canvas, c, u, &base, base_color);
        stroke_arcs(canvas, c, u, &violet, ink.p.violet);
    }

    // Surplus: segmented amber from the end of the usage to the tick.
    if let Some((from, to)) = gauge.amber {
        let end = to - turn(TICK_W / 2.0 + 1.0);
        let gap = if gauge.has_arc() { turn(2.0) } else { 0.0 };
        let start = (from + gap).min(end - turn(2.6)).max(0.0);
        let spans = model::segments(start, end, turn(3.4), turn(2.0));
        stroke_arcs(canvas, c, u, &spans, ink.p.amber);
    }

    // Locked: the 5 hour window as a thin, full, violet inner ring.
    let locked = model::shows_lock(account);
    if locked {
        canvas.stroke_circle(c, LOCK_R * u, LOCK_W * u, ink.p.violet);
    }

    // Time tick: where usage should be by now. It stays live on stale data.
    if let Some(elapsed) = gauge.elapsed {
        let half = RING_W / 2.0 + 0.25;
        canvas.line(
            polar(c, (RING_R - half) * u, elapsed),
            polar(c, (RING_R + half) * u, elapsed),
            (TICK_W + 2.0) * u,
            ink.p.halo(),
            Cap::Flat,
        );
        let inner = if locked {
            LOCK_R + LOCK_W / 2.0 + 0.6
        } else {
            TICK_INNER
        };
        let color = if gauge.counts { ink.p.fg } else { ink.p.muted };
        canvas.line(
            polar(c, inner * u, elapsed),
            polar(c, TICK_OUTER * u, elapsed),
            TICK_W * u,
            color,
            Cap::Flat,
        );
    }

    // Centre chip with the provider and optional account tag.
    canvas.fill_circle(c, CHIP_R * u, ink.p.chip(account.provider));
    let chip = Rect::new(
        c.x - CHIP_R * u,
        c.y - CHIP_R * u,
        2.0 * CHIP_R * u,
        2.0 * CHIP_R * u,
    );
    parts::account_mark(canvas, ink, chip, account, multi_provider);

    parts::ring_badge(canvas, ink, cell.badge, model::ring_badge(account, prefs));
    if model::satellite(account).is_some() {
        let point = Point::new(c.x + 22.0 * u, c.y + 10.0 * u);
        canvas.fill_circle(point, 4.0 * u, ink.p.halo());
        canvas.fill_circle(point, 3.0 * u, ink.p.violet);
    }
    if locked && account.trust == burndeck_core::Trust::Stale {
        glyph::paint_weighted(
            canvas,
            Icon::Clock,
            Rect::new(c.x - 21.5 * u, c.y - 21.5 * u, 9.0 * u, 9.0 * u),
            ink.p.muted,
            1.25,
        );
    }
    if prefs.captions() && locked && model::has_estimate(account) {
        canvas.text(
            burndeck_core::fmt::ESTIMATED,
            Rect::new(c.x - 21.5 * u, c.y + 20.0 * u, 20.0 * u, 13.0 * u),
            Align::Left,
            &crate::gfx::TextStyle::new(ink.px(9.0), 600, ink.p.muted),
        );
    }
}

/// Smallest factor a caption is set at before it is cut with an ellipsis.
const CAPTION_MIN_FIT: f32 = 0.85;
/// Width of the cell a caption leaves free, so neighbours never touch.
const CAPTION_INSET: f32 = 2.0;

/// Width of a caption glyph and of the gap between it and the text.
fn glyph_metrics(ink: &Ink<'_>, kind: CaptionGlyph) -> (f32, f32) {
    match kind {
        CaptionGlyph::None => (0.0, 0.0),
        CaptionGlyph::Question => (ink.px(5.5), ink.px(2.0)),
        CaptionGlyph::Clock | CaptionGlyph::Lock => (ink.px(9.0), ink.px(2.0)),
    }
}

/// Paint the caption under a ring: an optional glyph and the compact
/// caption, centred as a group. A caption that still does not fit is set
/// smaller (down to 8.5 px) before it is cut.
pub fn paint_caption(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    account: &AccountView,
    rect: Rect,
    text: &str,
) {
    let rect = if model::shows_lock(account) && model::has_estimate(account) {
        Rect::new(rect.x + ink.px(20.0), rect.y, rect.w - ink.px(20.0), rect.h)
    } else {
        rect
    };
    let glyph_kind = model::caption_glyph(account.caption_kind);
    let color = if glyph_kind == CaptionGlyph::Lock {
        ink.p.violet
    } else {
        ink.p.muted
    };
    let mut style = ink.caption(color);
    let (glyph_w, gap) = glyph_metrics(ink, glyph_kind);
    let avail = rect.w - ink.px(CAPTION_INSET);
    let mut text_w = canvas.measure(text, &style);
    let needed = glyph_w + gap + text_w;
    if needed > avail && text_w > 0.0 {
        let fit = ((avail - glyph_w - gap) / text_w).clamp(CAPTION_MIN_FIT, 1.0);
        style.size *= fit;
        text_w = canvas.measure(text, &style);
    }
    let text_w = text_w.min((avail - glyph_w - gap).max(0.0));
    let total = glyph_w + gap + text_w;
    let x = (rect.cx() - total / 2.0).round();

    let glyph_rect = Rect::new(x, rect.cy() - glyph_w / 2.0, glyph_w, glyph_w);
    match glyph_kind {
        CaptionGlyph::None => {}
        CaptionGlyph::Clock => glyph::paint_weighted(canvas, Icon::Clock, glyph_rect, color, 1.25),
        CaptionGlyph::Lock => glyph::paint_weighted(canvas, Icon::Lock, glyph_rect, color, 1.25),
        CaptionGlyph::Question => {
            let mark = Rect::new(x, rect.y, glyph_w, rect.h);
            let mut bold = style;
            bold.weight = 700;
            canvas.text("?", mark, Align::Center, &bold);
        }
    }
    // One extra pixel of width so rounding never triggers the ellipsis.
    let text_rect = Rect::new(x + glyph_w + gap, rect.y, text_w + 1.0, rect.h);
    canvas.text(text, text_rect, Align::Left, &style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn usage_is_split_at_the_tick_when_over_pace() {
        let b = demo::board(Variant::Mockup);
        let gauge = model::long_gauge(b.account("codex").unwrap());
        let (base, violet) = usage_spans(&gauge);
        assert_eq!(base.len(), 1);
        assert_eq!(violet.len(), 1);
        assert_eq!(base[0].0, 0.0);
        assert_eq!(
            base[0].1, violet[0].0,
            "violet starts where the neutral arc ends"
        );
        assert!((violet[0].1 - 0.57).abs() < 1e-6);

        // On pace: one neutral span, no violet.
        let (base, violet) = usage_spans(&model::long_gauge(b.account("claude-a").unwrap()));
        assert_eq!((base.len(), violet.len()), (1, 0));
        // Stale: dashes that end exactly at the usage.
        let stale = model::long_gauge(b.account("claude-c").unwrap());
        let (dashes, violet) = usage_spans(&stale);
        assert!(dashes.len() > 3 && violet.is_empty());
        assert!((dashes.last().unwrap().1 - stale.used.unwrap()).abs() < 1e-5);
        // Manual: nothing.
        let (base, violet) = usage_spans(&model::long_gauge(b.account("gemini-ent").unwrap()));
        assert!(base.is_empty() && violet.is_empty());
    }

    #[test]
    fn every_demo_caption_fits_its_cell_uncut() {
        use crate::gfx::Gfx;
        use crate::layout;
        use crate::theme::Palette;

        let gfx = Gfx::new().expect("Direct2D and DirectWrite are available");
        let palette = Palette::dark();
        for variant in Variant::ALL {
            let board = demo::board(variant);
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                let ink = Ink {
                    p: &palette,
                    s: scale,
                };
                let rail = layout::rail(&board, scale);
                for (account, cell) in board.accounts.iter().zip(&rail.cells) {
                    assert!(!account.caption_compact.is_empty(), "{}", account.id);
                    let kind = model::caption_glyph(account.caption_kind);
                    let (glyph_w, gap) = glyph_metrics(&ink, kind);
                    let text_w =
                        gfx.measure(model::rail_caption(account), &ink.caption(palette.muted));
                    let needed = glyph_w + gap + text_w * CAPTION_MIN_FIT;
                    let avail = cell.caption.w - ink.px(CAPTION_INSET);
                    assert!(
                        needed <= avail + 0.5,
                        "{variant:?} at {scale}: \"{}\" needs {needed} of {avail}",
                        account.caption_compact
                    );
                }
            }
        }
    }

    #[test]
    fn ring_parts_nest_without_touching() {
        // Chip inside the lock ring inside the ring band; the tick overhangs
        // the band on both sides but stays inside the 40 px box.
        const {
            assert!(CHIP_R < LOCK_R - LOCK_W / 2.0);
            assert!(LOCK_R + LOCK_W / 2.0 < RING_R - RING_W / 2.0);
            assert!(TICK_INNER < RING_R - RING_W / 2.0 && TICK_OUTER > RING_R + RING_W / 2.0);
            assert!(TICK_OUTER <= RING_BOX / 2.0);
        }
        assert!((turn(CIRCUMFERENCE) - 1.0).abs() < 1e-6);
    }
}
