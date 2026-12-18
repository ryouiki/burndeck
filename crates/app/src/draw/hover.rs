//! The hover card: one account in detail.

use burndeck_core::board::{AccountView, WindowView};
use burndeck_core::{fmt, Trust};

use super::model::{self, Gauge, Texture};
use super::parts::{self, Ink};
use super::Scene;
use crate::geom::Rect;
use crate::gfx::{Align, Canvas};
use crate::layout::{HoverHit, HoverLayout};
use crate::theme::SURFACE_ALPHA_ACTIVE;

/// Label of the first button, after the account's name.
pub const OPEN_SUFFIX: &str = "열기";
/// Label of the second button.
pub const REFRESH_LABEL: &str = "새로고침";

/// "6분 전 · statusline": age and collector method of the shown numbers.
fn provenance(account: &AccountView) -> String {
    match (&account.age, &account.method) {
        (Some(age), Some(method)) => format!("{age}{}{method}", fmt::SEP),
        (Some(age), None) => age.clone(),
        _ => String::new(),
    }
}

/// "38%", "0% 추정", "미시작" or "—" for a window.
pub(super) fn value_text(window: Option<&WindowView>) -> String {
    match window {
        Some(w) if w.not_started => fmt::NOT_STARTED.to_string(),
        Some(w) => match w.used {
            Some(used) if w.estimated => format!("{} {}", fmt::percent(used), fmt::ESTIMATED),
            Some(used) => fmt::percent(used),
            None => fmt::DASH.to_string(),
        },
        None => fmt::DASH.to_string(),
    }
}

fn paint_header(canvas: &Canvas<'_>, ink: &Ink<'_>, account: &AccountView, l: &HoverLayout) {
    parts::chip(canvas, ink, l.chip, account);
    let header = l.header;
    let gap = ink.px(7.0).round();

    // Right: where the numbers come from.
    let source = provenance(account);
    let source_style = ink.pill(ink.p.muted);
    let source_w = canvas
        .measure(&source, &source_style)
        .ceil()
        .min((header.w * 0.5).floor());
    if !source.is_empty() {
        let rect = Rect::new(
            header.right() - source_w - 1.0,
            header.y,
            source_w + 1.0,
            header.h,
        );
        canvas.text(&source, rect, Align::Right, &source_style);
    }

    // Left: the label, then the plan as a pill when both fit.
    let title_style = ink.title();
    let room = header.w
        - if source.is_empty() {
            0.0
        } else {
            source_w + gap
        };
    let title_w = canvas.measure(&account.label, &title_style).ceil();
    let plan = account.plan.as_deref().filter(|p| !p.trim().is_empty());
    let pill_w = plan.map_or(0.0, |p| parts::pill_width(canvas, ink, p));
    let show_pill = plan.is_some() && title_w + gap + pill_w <= room;
    let title_room = if show_pill { room - gap - pill_w } else { room };
    let title_rect = Rect::new(header.x, header.y, title_room.max(0.0), header.h);
    canvas.text(&account.label, title_rect, Align::Left, &title_style);
    if let (true, Some(plan)) = (show_pill, plan) {
        parts::pill(
            canvas,
            ink,
            plan,
            header.x + title_w.min(title_room) + gap,
            header.cy(),
        );
    }
}

/// One "label [bar] value" row.
fn paint_row(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    window: Option<&WindowView>,
    gauge: &Gauge,
    rects: (Rect, Rect, Rect),
) {
    let (label, mut bar, value) = rects;
    match window {
        Some(window) => {
            canvas.text(&window.label, label, Align::Left, &ink.small(ink.p.muted));
        }
        // Nothing to name: the empty bar takes the label's place too.
        None => bar = Rect::new(label.x, bar.y, bar.right() - label.x, bar.h),
    }
    parts::bar(canvas, ink, bar, gauge);
    let text = value_text(window);
    let plain = window.is_some_and(|w| w.used.is_some() && !w.not_started);
    let color = if gauge.violet.is_some_and(|(from, _)| from == 0.0) {
        ink.p.violet
    } else if plain && gauge.texture == Texture::Solid {
        ink.p.fg
    } else {
        ink.p.muted
    };
    let style = if plain {
        ink.strong(color)
    } else {
        ink.small(color)
    };
    canvas.text(&text, value, Align::Right, &style);
}

fn paint_button(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    rect: Rect,
    label: &str,
    primary: bool,
    hovered: bool,
) {
    let radius = ink.px(8.0);
    if hovered {
        canvas.fill_round_rect(rect, radius, ink.p.hover);
    }
    let border = if primary {
        ink.p.muted.faded(0.7)
    } else {
        ink.p.border_strong
    };
    canvas.stroke_round_rect(rect, radius, ink.line(), border);
    let color = if primary { ink.p.fg } else { ink.p.muted };
    canvas.text(
        label,
        rect.inset(ink.px(8.0)),
        Align::Center,
        &ink.strong(color),
    );
}

/// Paint the card of `account`.
pub fn paint(
    canvas: &Canvas<'_>,
    scene: &Scene<'_>,
    account: &AccountView,
    l: &HoverLayout,
    hover: HoverHit,
) {
    let ink = Ink {
        p: &scene.palette,
        s: l.scale,
    };
    let now = scene.board.generated_at;
    parts::body(canvas, &ink, l.body, l.radius, SURFACE_ALPHA_ACTIVE);
    paint_header(canvas, &ink, account, l);

    // Long window: bar with usage, amber gap and the "now" tick.
    let long = account.long.as_ref();
    paint_row(
        canvas,
        &ink,
        long,
        &model::long_gauge(account),
        (l.long_label, l.long_bar, l.long_value),
    );
    let reset = match long {
        Some(w) => match (w.resets_at, w.secs_left(now)) {
            (Some(at), Some(left)) => format!(
                "{}{}{}",
                fmt::reset_line(at, now, &scene.clock),
                fmt::SEP,
                fmt::duration(left)
            ),
            _ if w.not_started => fmt::NOT_STARTED.to_string(),
            _ => fmt::NO_RESET_INFO.to_string(),
        },
        None => fmt::NO_LIMIT_INFO.to_string(),
    };
    // Under the bar; with no window the bar starts at the label column.
    let reset_rect = match long {
        Some(_) => l.reset_line,
        None => Rect::new(
            l.long_label.x,
            l.reset_line.y,
            l.reset_line.right() - l.long_label.x,
            l.reset_line.h,
        ),
    };
    canvas.text(&reset, reset_rect, Align::Left, &ink.pill(ink.p.muted));

    // Short window; an account without one shows its first extra pool there.
    let rects = (l.short_label, l.short_bar, l.short_value);
    match (&account.short, account.extras.first()) {
        (Some(_), _) => paint_row(
            canvas,
            &ink,
            account.short.as_ref(),
            &model::short_gauge(account),
            rects,
        ),
        (None, Some(extra)) => {
            let gauge = Gauge {
                texture: model::long_gauge(account).texture,
                used: extra.used.map(|u| u.clamp(0.0, 1.0) as f32),
                elapsed: extra.elapsed.map(|e| e.clamp(0.0, 1.0) as f32),
                amber: None,
                violet: None,
                counts: matches!(account.trust, Trust::Live | Trust::Stale),
            };
            paint_row(canvas, &ink, Some(extra), &gauge, rects);
        }
        (None, None) => {}
    }

    // The forecast sentence, in the colour of what it asks for.
    let (message, color) = match &account.forecast {
        Some(forecast) => (forecast.as_str(), ink.band_color(account.band)),
        None => (account.status.as_str(), ink.p.muted),
    };
    let mut message_rect = l.message;
    // A failed last attempt is noted at the right when it adds something.
    let note = account
        .error_note
        .as_deref()
        .filter(|note| *note != message && !note.is_empty());
    if let Some(note) = note {
        let style = ink.pill(ink.p.muted);
        let width = canvas
            .measure(note, &style)
            .ceil()
            .min(message_rect.w * 0.4);
        let rect = Rect::new(
            message_rect.right() - width - 1.0,
            message_rect.y,
            width + 1.0,
            message_rect.h,
        );
        canvas.text(note, rect, Align::Right, &style);
        message_rect.w -= width + ink.px(8.0);
    }
    canvas.text(message, message_rect, Align::Left, &ink.body(color));

    let open = format!("{} {OPEN_SUFFIX}", account.label);
    paint_button(
        canvas,
        &ink,
        l.open_button,
        &open,
        true,
        hover == HoverHit::Open,
    );
    paint_button(
        canvas,
        &ink,
        l.refresh_button,
        REFRESH_LABEL,
        false,
        hover == HoverHit::Refresh,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn header_and_values_come_from_the_board() {
        let b = demo::board(Variant::Mockup);
        let cb = b.account("claude-b").unwrap();
        assert_eq!(provenance(cb), "6분 전 · statusline");
        assert_eq!(value_text(cb.long.as_ref()), "38%");
        assert_eq!(value_text(cb.short.as_ref()), "미시작");
        // Claude C's 5 hour window ended since it was read.
        let c = b.account("claude-c").unwrap();
        assert_eq!(value_text(c.short.as_ref()), "미시작");
        let ent = b.account("gemini-ent").unwrap();
        assert_eq!(provenance(ent), "");
        assert_eq!(value_text(ent.long.as_ref()), "—");
    }
}
