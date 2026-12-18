//! The hover card: one account in detail.

use burndeck_core::board::{AccountView, WindowView};
use burndeck_core::{fmt, LocalClock, MetricDisplay, Provider, Trust};

use super::model::{self, Gauge, Texture};
use super::parts::{self, Ink};
use super::Scene;
use crate::geom::Rect;
use crate::gfx::{Align, Canvas};
use crate::layout::{HoverHit, HoverLayout};
use crate::theme::SURFACE_ALPHA_ACTIVE;

use super::glyph::{self, Icon};

fn action(trust: Trust, refreshing: bool, retry: Option<i64>) -> (Icon, Option<String>) {
    if trust == Trust::Manual {
        return (Icon::Settings, None);
    }
    let hint = if refreshing {
        Some("새로고침 중".into())
    } else {
        retry.map(|n| format!("{n}분 뒤 다시 가능"))
    };
    (Icon::Refresh, hint)
}

pub(super) fn is_local_record(account: &AccountView) -> bool {
    account.provider == Provider::Codex
        && account.method.as_deref() == Some(burndeck_collect::codex::METHOD_ROLLOUT)
}

/// Use the session event time for a local reading, not the time the file was scanned.
fn provenance(account: &AccountView, clock: &LocalClock) -> String {
    if is_local_record(account) {
        let Some(at) = account.as_of else {
            return "로컬 기록".into();
        };
        let date = clock.civil(at);
        let age = account.age.as_deref().unwrap_or(fmt::AGE_UNKNOWN);
        return format!(
            "로컬 기록 · {}/{} {:02}:{:02} · {age}",
            date.month, date.day, date.hour, date.minute
        );
    }
    match (&account.age, &account.method) {
        (Some(age), Some(method)) => format!("{age}{}{method}", fmt::SEP),
        (Some(age), None) => age.clone(),
        _ => String::new(),
    }
}

/// "38%", "0% 추정", "미시작" or "—" for a window.
pub(super) fn value_text(window: Option<&WindowView>, metric: MetricDisplay) -> String {
    match window {
        Some(w) if w.estimated => format!("{} {}", model::percent(w.used, metric), fmt::ESTIMATED),
        Some(w) if w.not_started => fmt::NOT_STARTED.to_string(),
        Some(w) => model::percent(w.used, metric),
        None => fmt::DASH.to_string(),
    }
}

fn paint_header(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    account: &AccountView,
    l: &HoverLayout,
    scene: &Scene<'_>,
) {
    let metric = scene.display.metric;
    parts::chip(
        canvas,
        ink,
        l.chip,
        account,
        scene.multi_provider(account.provider),
    );
    let mut title = l.header;
    if l.max_scroll > 0 {
        title.w -= ink.px(92.0);
    }
    canvas.text(&account.label, title, Align::Left, &ink.title());
    let source = provenance(account, &scene.clock);
    let style = ink.pill(ink.p.muted);
    let mut details = l.details;
    if let Some(plan) = account.plan.as_deref().filter(|v| !v.is_empty()) {
        let mut plan_rect = details;
        if is_local_record(account) {
            plan_rect.w -= canvas.measure(&source, &style).ceil() + ink.px(8.0);
        }
        let width = parts::pill_width(canvas, ink, plan);
        if width <= plan_rect.w {
            parts::pill(canvas, ink, plan, details.x, details.cy());
        } else if !plan_rect.is_empty() {
            canvas.text(plan, plan_rect, Align::Left, &style);
        }
        let gap = width.min(plan_rect.w.max(0.0)) + ink.px(6.0);
        details.x += gap;
        details.w -= gap;
    }
    if !details.is_empty() {
        canvas.text(&source, details, Align::Right, &style);
    }
    let primary = account.long.as_ref().or(account.short.as_ref());
    let mut pool = l.pool;
    if let Some(extra) = model::satellite(account) {
        let value = format!("{}  {}", pool_label(extra), value_text(Some(extra), metric));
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
    metric: MetricDisplay,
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
        Some(w) if w.not_started && !w.estimated => model::percent(w.used, metric),
        _ => value_text(window, metric),
    };
    let text = if metric == MetricDisplay::Remaining && text.ends_with('%') {
        format!("{text} 남음")
    } else {
        text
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
    paint_header(canvas, &ink, account, l, scene);
    let (icon, hint) = action(account.trust, scene.refreshing, scene.retry_minutes);
    paint_action(canvas, &ink, l, hover, icon, hint.is_none());
    if account.has_shared_quota() {
        canvas.text(
            fmt::ENTERPRISE_SHARED_QUOTA,
            l.pool,
            Align::Left,
            &ink.strong(ink.p.fg),
        );
        canvas.text(
            fmt::NO_PERSONAL_USAGE,
            l.pool.offset(0.0, ink.px(22.0)),
            Align::Left,
            &ink.body(ink.p.muted),
        );
        if let Some(hint) = hint {
            canvas.text(&hint, l.message, Align::Right, &ink.pill(ink.p.muted));
        }
        return;
    }

    // Long window: bar with usage, amber gap and the "now" tick.
    let long = account.long.as_ref();
    paint_row(
        canvas,
        &ink,
        long,
        &model::long_gauge(account),
        scene.display.metric,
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
            scene.display.metric,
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
            scene.display.metric,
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
            l.header,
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
        .filter(|note| *note != message && !note.is_empty())
        .or(hint.as_deref());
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
}

fn paint_action(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    l: &HoverLayout,
    hover: HoverHit,
    icon: Icon,
    enabled: bool,
) {
    let rect = l.refresh_button;
    let hot = hover == HoverHit::Refresh && enabled;
    if hot {
        canvas.fill_round_rect(rect, ink.px(6.0), ink.p.hover);
        canvas.stroke_round_rect(rect, ink.px(6.0), ink.line(), ink.p.border_strong);
    }
    let color = if hot {
        ink.p.fg
    } else if !enabled {
        ink.p.muted.faded(0.5)
    } else {
        ink.p.muted
    };
    glyph::paint(canvas, icon, rect.inset(ink.px(4.0)), color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn header_and_values_come_from_the_board() {
        let b = demo::board(Variant::Mockup);
        let cb = b.account("claude-b").unwrap();
        assert_eq!(provenance(cb, &demo::CLOCK), "6분 전 · statusline");
        assert_eq!(value_text(cb.long.as_ref(), MetricDisplay::Auto), "38%");
        assert_eq!(value_text(cb.short.as_ref(), MetricDisplay::Auto), "미시작");
        // Claude C's 5 hour window ended since it was read.
        let c = b.account("claude-c").unwrap();
        assert_eq!(value_text(c.short.as_ref(), MetricDisplay::Auto), "0% 추정");
        let ent = b.account("gemini-ent").unwrap();
        assert_eq!(action(ent.trust, true, Some(3)), (Icon::Settings, None));
        assert_eq!(action(cb.trust, false, None), (Icon::Refresh, None));
        assert_eq!(
            action(cb.trust, true, None).1.as_deref(),
            Some("새로고침 중")
        );
        assert_eq!(
            action(cb.trust, false, Some(3)).1.as_deref(),
            Some("3분 뒤 다시 가능")
        );
        assert_eq!(provenance(ent, &demo::CLOCK), "");
        assert_eq!(value_text(ent.long.as_ref(), MetricDisplay::Auto), "—");
    }

    #[test]
    fn local_codex_stamp_uses_the_sample_time_in_the_display_time_zone() {
        let b = demo::board(Variant::Mockup);
        let mut cx = b.account("codex").unwrap().clone();
        cx.method = Some("rollout".into());
        cx.as_of = burndeck_core::parse_iso8601("2026-12-16T23:15:00Z");
        cx.age = Some("6시간 전".into());
        assert_eq!(
            provenance(&cx, &demo::CLOCK),
            "로컬 기록 · 12/17 08:15 · 6시간 전"
        );
        cx.method = Some("app-server".into());
        assert_eq!(provenance(&cx, &demo::CLOCK), "6시간 전 · app-server");
    }
}
