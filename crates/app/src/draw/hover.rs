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

/// The card's only action.
pub const REFRESH_LABEL: &str = "가능한 계정 모두 새로고침";

pub(super) fn action_label(account: &AccountView, refreshing: bool) -> &'static str {
    if account.trust == Trust::Manual {
        "설정 파일 열기"
    } else if refreshing {
        "새로고침 중"
    } else {
        REFRESH_LABEL
    }
}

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
        Some(w) if w.estimated => format!("{} {}", fmt::percent_opt(w.used), fmt::ESTIMATED),
        Some(w) if w.not_started => fmt::NOT_STARTED.to_string(),
        Some(w) => match w.used {
            Some(used) => fmt::percent(used),
            None => fmt::DASH.to_string(),
        },
        None => fmt::DASH.to_string(),
    }
}

fn paint_header(canvas: &Canvas<'_>, ink: &Ink<'_>, account: &AccountView, l: &HoverLayout) {
    parts::chip(canvas, ink, l.chip, account);
    let mut title = l.header;
    if l.max_scroll > 0 {
        title.w -= ink.px(92.0);
    }
    canvas.text(&account.label, title, Align::Left, &ink.title());
    let source = provenance(account);
    let style = ink.pill(ink.p.muted);
    let mut details = l.details;
    if let Some(plan) = account.plan.as_deref().filter(|v| !v.is_empty()) {
        let width = parts::pill_width(canvas, ink, plan);
        if width <= details.w {
            parts::pill(canvas, ink, plan, details.x, details.cy());
        } else {
            canvas.text(plan, details, Align::Left, &style);
        }
        let gap = width + ink.px(6.0);
        details.x += gap;
        details.w -= gap;
    }
    if !details.is_empty() {
        canvas.text(&source, details, Align::Right, &style);
    }
    let primary = account.long.as_ref().or(account.short.as_ref());
    let mut pool = l.pool;
    if let Some(extra) = model::satellite(account) {
        let value = format!("{}  {}", pool_label(extra), value_text(Some(extra)));
        let width = canvas.measure(&value, &style).ceil().min(pool.w * 0.65) + 1.0;
        canvas.text(
            &value,
            Rect::new(pool.right() - width, pool.y, width, pool.h),
            Align::Right,
            &style.color(ink.p.violet),
        );
        pool.w -= width + ink.px(6.0);
    }
    if let Some(w) = primary {
        let name = pool_name(w).unwrap_or("기본 한도");
        canvas.text(name, pool, Align::Left, &ink.pill(ink.p.fg));
    }
}

fn pool_name(w: &WindowView) -> Option<&str> {
    let scope = w.scope.as_deref()?;
    Some(
        w.label
            .rsplit_once(' ')
            .filter(|(_, period)| matches!(*period, "주간" | "월간" | "5시간"))
            .map_or(scope, |(name, _)| name),
    )
}

pub(super) fn pool_label(w: &WindowView) -> String {
    match pool_name(w) {
        Some(name) if !w.label.to_lowercase().contains(&name.to_lowercase()) => {
            format!("{name} {}", w.label)
        }
        _ => w.label.clone(),
    }
}

pub(super) fn reset_text(scene: &Scene<'_>, w: &WindowView, full: bool) -> String {
    let now = scene.board.generated_at;
    match w.resets_at {
        Some(at) if full => format!(
            "{}{}{}",
            fmt::reset_line(at, now, &scene.clock),
            fmt::SEP,
            fmt::duration(at.saturating_sub(now))
        ),
        Some(at) => fmt::reset_stamp(at, now, &scene.clock),
        None if w.estimated => fmt::NO_RESET_INFO.to_string(),
        None if w.not_started => fmt::NOT_STARTED.to_string(),
        None if full => fmt::NO_RESET_INFO.to_string(),
        None => fmt::DASH.to_string(),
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
            let name = pool_label(window);
            let style = ink.small(ink.p.muted);
            if canvas.measure(&name, &style) > label.w {
                if let Some((first, last)) = name.rsplit_once(' ') {
                    canvas.text(first, label, Align::Left, &style);
                    canvas.text(last, label.offset(0.0, ink.px(16.0)), Align::Left, &style);
                } else {
                    canvas.text(&name, label, Align::Left, &style);
                }
            } else {
                canvas.text(&name, label, Align::Left, &style);
            }
        }
        // Nothing to name: the empty bar takes the label's place too.
        None => bar = Rect::new(label.x, bar.y, bar.right() - label.x, bar.h),
    }
    parts::bar(canvas, ink, bar, gauge);
    // An untouched bucket still has a measured 0%. The reset line says
    // that its clock has not started yet.
    let text = match window {
        Some(w) if w.not_started && !w.estimated => fmt::percent_opt(w.used),
        _ => value_text(window),
    };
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

fn paint_button(canvas: &Canvas<'_>, ink: &Ink<'_>, rect: Rect, label: &str, hovered: bool) {
    let radius = ink.px(8.0);
    if hovered {
        canvas.fill_round_rect(rect, radius, ink.p.hover);
    }
    canvas.stroke_round_rect(rect, radius, ink.line(), ink.p.muted.faded(0.7));
    canvas.text(
        label,
        rect.inset(ink.px(8.0)),
        Align::Center,
        &ink.strong(ink.p.fg),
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
    let reset = long.map_or_else(
        || fmt::NO_LIMIT_INFO.to_string(),
        |w| reset_text(scene, w, true),
    );
    let style = ink.pill(ink.p.muted);
    canvas.text(&reset, l.reset_line, Align::Left, &style);

    if let Some(short) = &account.short {
        paint_row(
            canvas,
            &ink,
            Some(short),
            &model::short_gauge(account),
            (l.short_label, l.short_bar, l.short_value),
        );
        canvas.text(
            &reset_text(scene, short, true),
            l.short_reset,
            Align::Left,
            &style,
        );
    }
    for &(index, rect) in &l.extras {
        let w = &account.extras[index];
        let dy = rect.y - l.short_label.y;
        let offset = |r: Rect| r.offset(0.0, dy);
        paint_row(
            canvas,
            &ink,
            Some(w),
            &model::extra_gauge(account, w),
            (
                offset(l.short_label),
                offset(l.short_bar),
                offset(l.short_value),
            ),
        );
        canvas.text(
            &reset_text(scene, w, true),
            offset(l.short_reset),
            Align::Left,
            &style,
        );
    }
    if l.max_scroll > 0 {
        let start = l.extras.first().map_or(0, |(i, _)| *i + 1);
        canvas.text(
            &format!("휠 {start}/{}", account.extras.len()),
            l.details.offset(0.0, -ink.px(20.0)),
            Align::Right,
            &style,
        );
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
    canvas.text(
        &model::qualified(account, message),
        message_rect,
        Align::Left,
        &ink.body(color),
    );

    let mut action = action_label(account, scene.refreshing).to_string();
    if account.trust != Trust::Manual && !scene.refreshing {
        if let Some(minutes) = scene.retry_minutes {
            action = format!("{minutes}분 뒤 다시 가능");
        }
    }
    paint_button(
        canvas,
        &ink,
        l.refresh_button,
        &action,
        hover == HoverHit::Refresh
            && (account.trust == Trust::Manual
                || (!scene.refreshing && scene.retry_minutes.is_none())),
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
        assert_eq!(value_text(c.short.as_ref()), "0% 추정");
        let ent = b.account("gemini-ent").unwrap();
        assert_eq!(action_label(ent, false), "설정 파일 열기");
        assert_eq!(action_label(cb, false), REFRESH_LABEL);
        assert_eq!(action_label(cb, true), "새로고침 중");
        assert_eq!(provenance(ent), "");
        assert_eq!(value_text(ent.long.as_ref()), "—");
    }
}
