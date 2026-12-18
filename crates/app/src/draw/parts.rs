//! Pieces shared by the rail, the hover card and the panel: type styles,
//! the translucent body, provider chips, rank badges and usage bars.

use burndeck_core::board::AccountView;
use burndeck_core::{Band, Trust};

use super::glyph::{self, Icon};
use super::model::{self, Badge, Gauge, Texture};
use crate::geom::{Point, Rect};
use crate::gfx::{Align, Canvas, TextStyle};
use crate::theme::{Color, Palette};

/// The palette plus the scale factor: every size below is in 96-dpi units.
#[derive(Debug, Clone, Copy)]
pub struct Ink<'a> {
    pub p: &'a Palette,
    pub s: f32,
}

impl Ink<'_> {
    /// `v` design units in pixels (not rounded: for strokes and radii).
    pub fn px(&self, v: f32) -> f32 {
        v * self.s
    }

    /// A hairline: one pixel up to 149 %, two from 150 %.
    pub fn line(&self) -> f32 {
        self.s.round().max(1.0)
    }

    fn style(&self, size: f32, weight: u16, color: Color) -> TextStyle {
        TextStyle::new(size * self.s, weight, color)
    }

    /// Rail caption, 10 px / 600.
    pub fn caption(&self, color: Color) -> TextStyle {
        self.style(10.0, 600, color)
    }

    /// NEXT capsule title, 13 px / 700.
    pub fn next_title(&self) -> TextStyle {
        self.style(13.0, 700, self.p.fg)
    }

    /// NEXT capsule second line, 10.5 px / 600.
    pub fn next_sub(&self) -> TextStyle {
        self.style(10.5, 600, self.p.muted)
    }

    /// Card title, 13 px / 600.
    pub fn title(&self) -> TextStyle {
        self.style(13.0, 600, self.p.fg)
    }

    /// Panel body, 12 px / 500.
    pub fn body(&self, color: Color) -> TextStyle {
        self.style(12.0, 500, color)
    }

    /// Emphasised body text, 12 px / 600.
    pub fn strong(&self, color: Color) -> TextStyle {
        self.style(12.0, 600, color)
    }

    /// Secondary text, 11 px / 500.
    pub fn small(&self, color: Color) -> TextStyle {
        self.style(11.0, 500, color)
    }

    /// Section title, 11 px / 700 with 0.04 em tracking.
    pub fn section(&self) -> TextStyle {
        self.style(11.0, 700, self.p.fg).tracking(0.04)
    }

    /// Pills and table headings, 10.5 px / 600.
    pub fn pill(&self, color: Color) -> TextStyle {
        self.style(10.5, 600, color)
    }

    /// Digit inside a rank badge.
    pub fn badge(&self) -> TextStyle {
        self.style(9.5, 700, self.p.on_amber)
    }

    /// The colour that says what the account's pace band asks for.
    pub fn band_color(&self, band: Option<Band>) -> Color {
        match band {
            Some(Band::Surplus) => self.p.amber,
            Some(Band::Over) => self.p.violet,
            Some(Band::Done) => self.p.green,
            Some(Band::OnPace) | None => self.p.muted,
        }
    }
}

/// The translucent rounded surface with its hairline border.
pub fn body(canvas: &Canvas<'_>, ink: &Ink<'_>, rect: Rect, radius: f32, alpha: f32) {
    canvas.fill_round_rect(rect, radius, ink.p.surface(alpha));
    canvas.stroke_round_rect(rect, radius, ink.line(), ink.p.border);
}

/// Shared by the circular ring centre and the square chips. Leave room for
/// the account tag by shifting the logo slightly towards the upper left.
pub(super) fn account_mark(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    rect: Rect,
    account: &AccountView,
    multi_provider: bool,
) {
    let color = ink.p.initial(account.provider);
    let side = rect.w.min(rect.h);
    let bounds = if multi_provider {
        // Keep the arch's two feet visible above the tag. The other marks
        // have clear corners and can use more of the chip.
        if account.provider == burndeck_core::Provider::Gemini {
            rect.inset(side * 0.21).offset(-side * 0.14, -side * 0.18)
        } else {
            rect.inset(side * 0.17).offset(-side * 0.11, -side * 0.11)
        }
    } else {
        rect.inset(side * 0.12)
    };
    super::logo::paint_provider_logo(canvas, account.provider, bounds, color);
    if multi_provider {
        let height = (side * 0.52).round();
        let mut style = TextStyle::new(height * 0.84, 700, ink.p.halo());
        let width = canvas.measure(&account.initial, &style);
        if width > height {
            style.size *= height / width;
        }
        let tag = Rect::new(
            (rect.right() - height + side * 0.045).round(),
            (rect.bottom() - height + side * 0.045).round(),
            height,
            height,
        );
        let radius = height * 0.3;
        canvas.fill_round_rect(tag.inset(-ink.line()), radius + ink.line(), ink.p.halo());
        canvas.fill_round_rect(tag, radius, color);
        canvas.text(&account.initial, tag.inset(-0.5), Align::Center, &style);
    }
}

/// A provider chip as a rounded square (hover card, panel rows, capsule).
pub fn chip(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    rect: Rect,
    account: &AccountView,
    multi_provider: bool,
) {
    canvas.fill_round_rect(rect, ink.px(6.0), ink.p.chip(account.provider));
    account_mark(canvas, ink, rect, account, multi_provider);
    if account.trust == Trust::SignIn {
        // The same red dot the ring carries, on the chip's corner.
        let center = Point::new(rect.right() - ink.px(1.5), rect.y + ink.px(1.5));
        canvas.fill_circle(center, ink.px(4.5), ink.p.halo());
        canvas.fill_circle(center, ink.px(3.25), ink.p.red);
    }
}

/// A rank badge: amber disc with the rank. `halo` adds a ring of surface
/// colour so the badge separates from an arc underneath.
pub fn rank_badge(canvas: &Canvas<'_>, ink: &Ink<'_>, rect: Rect, rank: u8, halo: bool) {
    let center = rect.center();
    let radius = rect.w.min(rect.h) / 2.0;
    if halo {
        canvas.fill_circle(center, radius + ink.px(1.25), ink.p.halo());
    }
    canvas.fill_circle(center, radius, ink.p.amber);
    let mut style = ink.badge();
    style.size = (radius * 1.46).max(1.0);
    canvas.text(&rank.to_string(), rect, Align::Center, &style);
}

/// Whatever mark belongs at a ring's upper right.
pub fn ring_badge(canvas: &Canvas<'_>, ink: &Ink<'_>, rect: Rect, badge: Badge) {
    let center = rect.center();
    let radius = rect.w.min(rect.h) / 2.0;
    match badge {
        Badge::None => {}
        Badge::Rank(rank) => rank_badge(canvas, ink, rect, rank, true),
        Badge::SignIn => {
            let dot = radius * 0.62;
            canvas.fill_circle(center, dot + ink.px(1.25), ink.p.halo());
            canvas.fill_circle(center, dot, ink.p.red);
        }
        Badge::Done => {
            canvas.fill_circle(center, radius + ink.px(1.25), ink.p.halo());
            canvas.fill_circle(center, radius, ink.p.green);
            glyph::paint_weighted(
                canvas,
                Icon::Check,
                rect.inset(radius * 0.22),
                ink.p.on_green,
                1.5,
            );
        }
    }
}

/// Fill the part of the pill-shaped `bar` between the fractions `from` and
/// `to` (pixel-snapped), keeping the pill's rounded ends.
fn fill_span(canvas: &Canvas<'_>, bar: Rect, from: f32, to: f32, color: Color) {
    let x0 = (bar.x + bar.w * from.clamp(0.0, 1.0)).round();
    let x1 = (bar.x + bar.w * to.clamp(0.0, 1.0)).round();
    if x1 <= x0 {
        return;
    }
    let span = Rect::new(x0, bar.y, x1 - x0, bar.h);
    if x0 > bar.x && x1 < bar.right() {
        canvas.fill_rect_crisp(span, color);
    } else {
        // Only the outer end is round. Square off the inner end directly
        // instead of asking Direct2D for a new clip for every dash.
        let radius = (bar.h.min(span.w) / 2.0).floor();
        canvas.fill_round_rect(span, radius, color);
        if x1 < bar.right() {
            canvas.fill_rect_crisp(Rect::new(x1 - radius, bar.y, radius, bar.h), color);
        } else if x0 > bar.x {
            canvas.fill_rect_crisp(Rect::new(x0, bar.y, radius, bar.h), color);
        }
    }
}

/// A horizontal usage bar: track, usage, amber gap or violet excess, and the
/// "now" tick. The same grammar as the ring, straightened out.
pub fn bar(canvas: &Canvas<'_>, ink: &Ink<'_>, rect: Rect, gauge: &Gauge) {
    if rect.is_empty() {
        return;
    }
    let to_fraction = |px: f32| px * ink.s / rect.w;
    match gauge.texture {
        Texture::Dotted => {
            // No value: a row of dots and nothing else.
            let dot_h = (rect.h / 2.0).round().max(2.0);
            let dots = Rect::new(
                rect.x,
                rect.y + ((rect.h - dot_h) / 2.0).round(),
                rect.w,
                dot_h,
            );
            for (from, to) in model::segments(0.0, 1.0, to_fraction(2.0), to_fraction(4.0)) {
                fill_span(canvas, dots, from, to, ink.p.muted);
            }
            return;
        }
        Texture::Dashed if !gauge.has_arc() => {
            for (a, b) in model::segments(0.0, 1.0, to_fraction(6.0), to_fraction(3.0)) {
                fill_span(canvas, rect, a, b, ink.p.muted.faded(0.55));
            }
        }
        Texture::Solid | Texture::Dashed => canvas.fill_round_rect(rect, rect.h / 2.0, ink.p.track),
    }
    if let Some(used) = gauge.used.filter(|_| gauge.has_arc()) {
        let base = match gauge.texture {
            Texture::Solid => ink.p.fg,
            _ => ink.p.muted,
        };
        let spans = match gauge.texture {
            Texture::Dashed => model::segments(0.0, used, to_fraction(5.0), to_fraction(3.0)),
            _ => vec![(0.0, used)],
        };
        for (from, to) in spans {
            match gauge.violet {
                Some((v0, v1)) => {
                    let (before, rest) = model::split(from, to, v0);
                    if let Some((a, b)) = before {
                        fill_span(canvas, rect, a, b, base);
                    }
                    if let Some((a, b)) = rest {
                        let (inside, after) = model::split(a, b, v1);
                        if let Some((a, b)) = inside {
                            fill_span(canvas, rect, a, b, ink.p.violet);
                        }
                        if let Some((a, b)) = after {
                            fill_span(canvas, rect, a, b, base);
                        }
                    }
                }
                None => fill_span(canvas, rect, from, to, base),
            }
        }
    }
    if let Some(elapsed) = gauge.elapsed {
        let width = ink.px(2.0).round().max(2.0).min(rect.w);
        let over = ink.px(3.0).round();
        let x = (rect.x + rect.w * elapsed - width / 2.0)
            .round()
            .clamp(rect.x, rect.right() - width);
        let halo = ink.line();
        if let Some((from, _)) = gauge.amber {
            // Reserve real, pixel-aligned ink before the tick's halo,
            // reducing the gap to the used portion first.
            let end = (x - halo - rect.x).max(0.0);
            let min = ink.px(2.5).round().max(2.0);
            let start = (from * rect.w + if gauge.has_arc() { ink.px(2.0) } else { 0.0 })
                .round()
                .min(end - min)
                .max(0.0);
            for (a, b) in model::segments(start, end, ink.px(3.0), ink.px(2.0)) {
                fill_span(canvas, rect, a / rect.w, b / rect.w, ink.p.amber);
            }
        }
        // The halo only where the tick crosses the bar itself.
        canvas.fill_rect_crisp(
            Rect::new(x - halo, rect.y, width + 2.0 * halo, rect.h),
            ink.p.halo(),
        );
        let color = if gauge.counts { ink.p.fg } else { ink.p.muted };
        canvas.fill_rect_crisp(
            Rect::new(x, rect.y - over, width, rect.h + 2.0 * over),
            color,
        );
    }
}

/// Draw `text` in a pill sized to it, starting at `x` and centred on
/// `center_y`. Returns the pill's width.
pub fn pill(canvas: &Canvas<'_>, ink: &Ink<'_>, text: &str, x: f32, center_y: f32) -> f32 {
    let style = ink.pill(ink.p.muted);
    let pad = ink.px(7.0).round();
    let height = ink.px(18.0).round();
    let width = (canvas.measure(text, &style) + 2.0 * pad).ceil();
    let rect = Rect::new(x, (center_y - height / 2.0).round(), width, height);
    canvas.fill_round_rect(rect, height / 2.0, ink.p.track);
    canvas.text(text, rect, Align::Center, &style);
    width
}

/// Width [`pill`] would take.
pub fn pill_width(canvas: &Canvas<'_>, ink: &Ink<'_>, text: &str) -> f32 {
    (canvas.measure(text, &ink.pill(ink.p.muted)) + 2.0 * ink.px(7.0).round()).ceil()
}
