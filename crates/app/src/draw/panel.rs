//! The expanded panel: the rail as header, the burn order, the per-account
//! table and the footer.

use burndeck_core::board::AccountView;
use burndeck_core::{fmt, Trust};

use super::glyph::{self, Icon};
use super::hover::{is_local_record, pool_label, reset_text, value_text};
use super::model::{self, Texture};
use super::parts::{self, Ink};
use super::{rail, Scene, ViewState};
use crate::geom::Rect;
use crate::gfx::{Align, Canvas};
use crate::layout::{FooterButton, Hit, PanelLayout, QueueRowLayout, TableRowLayout};
use crate::theme::SURFACE_ALPHA_ACTIVE;

/// Column headings of the table.
pub const HEAD_ACCOUNT: &str = "계정";
pub const HEAD_SHORT: &str = "5시간";
pub const HEAD_LONG: &str = "한도";
pub const HEAD_RESET: &str = "리셋";
pub const HEAD_STATUS: &str = "상태";

fn line(rect: Rect, bottom: bool) -> Rect {
    Rect::new(
        rect.x,
        rect.y + if bottom { rect.h / 2.0 } else { 0.0 },
        rect.w,
        rect.h / 2.0,
    )
}

fn paint_queue_row(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    account: &AccountView,
    row: &QueueRowLayout,
    multi_provider: bool,
) {
    if let Some(rank) = account.rank {
        parts::rank_badge(canvas, ink, row.badge, rank, false);
    }
    parts::chip(canvas, ink, row.chip, account, multi_provider);
    let name_style = if account.rank == Some(1) {
        ink.strong(ink.p.fg)
    } else {
        ink.body(ink.p.fg)
    };
    canvas.text(&account.label, row.name, Align::Left, &name_style);
    if let Some(note) = &account.queue_note {
        canvas.text(
            &model::qualified(account, note),
            row.note,
            Align::Right,
            &ink.small(ink.p.amber),
        );
    }
}

/// Give the local sample's age priority on narrow panels. The full plan
/// and exact timestamp are also shown on the hover card.
fn account_subtitle(
    account: &AccountView,
    fits: impl Fn(&str) -> bool,
) -> Option<std::borrow::Cow<'_, str>> {
    let plan = account.plan.as_deref().filter(|p| !p.trim().is_empty());
    if !is_local_record(account) {
        return plan.map(Into::into);
    }
    let age = account.age.as_deref().unwrap_or(fmt::AGE_UNKNOWN);
    if let Some(plan) = plan {
        let full = format!("{plan} · 로컬 {age}");
        if fits(&full) {
            return Some(full.into());
        }
    }
    Some(format!("로컬 {age}").into())
}

fn paint_table_row(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    scene: &Scene<'_>,
    account: &AccountView,
    row: &TableRowLayout,
) {
    let small = ink.pill(ink.p.muted);
    if let Some(index) = row.extra {
        let w = &account.extras[index];
        let color = if w
            .used
            .zip(account.long.as_ref().and_then(|l| l.used))
            .is_some_and(|(u, p)| u > p)
        {
            ink.p.violet
        } else {
            ink.p.muted
        };
        let name = Rect::new(
            row.name.x,
            row.name.y,
            row.short_value.right() - row.name.x,
            row.name.h,
        );
        canvas.text(
            &format!("└ {}", pool_label(w)),
            line(name, false),
            Align::Left,
            &ink.small(color),
        );
        canvas.text(&account.label, line(name, true), Align::Left, &small);
        parts::bar(canvas, ink, row.long_bar, &model::extra_gauge(account, w));
        canvas.text(
            &if w.estimated {
                value_text(Some(w), scene.display.metric)
            } else {
                model::percent(w.used, scene.display.metric)
            },
            row.long_value,
            Align::Right,
            &ink.pill(color),
        );
        canvas.text(&reset_text(scene, w, false), row.reset, Align::Left, &small);
        return;
    }
    parts::chip(
        canvas,
        ink,
        row.chip,
        account,
        scene.multi_provider(account.provider),
    );
    let name_style = ink.body(ink.p.fg);
    let mut name = row.name;
    if let Some(note) = account_subtitle(account, |s| canvas.measure(s, &small).ceil() <= name.w) {
        canvas.text(&note, line(name, true), Align::Left, &small);
        name = line(name, false);
    }
    canvas.text(&account.label, name, Align::Left, &name_style);

    // Replace the unused gauges and reset time with the full explanation.
    if account.has_shared_quota() {
        let span = Rect::new(
            row.short_bar.x,
            row.name.y,
            row.status.right() - row.short_bar.x,
            row.name.h,
        );
        canvas.text(&account.status, span, Align::Left, &ink.small(ink.p.muted));
        return;
    }

    match &account.short {
        Some(short) => {
            let gauge = model::short_gauge(account);
            parts::bar(canvas, ink, row.short_bar, &gauge);
            let locked = model::shows_lock(account);
            let text = if locked {
                fmt::LOCKED.to_string()
            } else {
                value_text(Some(short), scene.display.metric)
            };
            let color = if locked {
                ink.p.violet
            } else if gauge.texture == Texture::Solid && gauge.has_arc() {
                ink.p.fg
            } else {
                ink.p.muted
            };
            canvas.text(&text, row.short_value, Align::Right, &ink.pill(color));
        }
        None => {
            // No such window for this account (or no data at all).
            let both = Rect::new(
                row.short_bar.x,
                row.short_value.y,
                row.short_value.right() - row.short_bar.x,
                row.short_value.h,
            );
            canvas.text(fmt::DASH, both, Align::Left, &small);
        }
    }

    // Long window.
    let gauge = model::long_gauge(account);
    let mut bar = row.long_bar;
    if let Some(w) = &account.long {
        bar.y -= ink.px(7.0).round();
        canvas.text(
            &pool_label(w),
            line(
                Rect::new(
                    bar.x,
                    row.name.y,
                    row.long_value.right() - bar.x,
                    row.name.h,
                ),
                true,
            ),
            Align::Left,
            &small,
        );
    }
    parts::bar(canvas, ink, bar, &gauge);
    let long = account.long.as_ref();
    // Without a long window the dotted bar says it all.
    let long_text = long.map_or_else(String::new, |w| {
        if w.estimated {
            value_text(Some(w), scene.display.metric)
        } else {
            model::percent(w.used, scene.display.metric)
        }
    });
    let long_color = if gauge.texture == Texture::Solid && long.is_some() {
        ink.p.fg
    } else {
        ink.p.muted
    };
    canvas.text(
        &long_text,
        line(row.long_value, false),
        Align::Right,
        &ink.pill(long_color),
    );

    // Reset stamp.
    let reset = long.map_or_else(|| fmt::DASH.to_string(), |w| reset_text(scene, w, false));
    canvas.text(&reset, row.reset, Align::Left, &small);

    // Status, in the colour of what it asks for.
    let status_style = ink.small(match account.trust {
        Trust::Live => ink.band_color(account.band),
        _ => ink.p.muted,
    });
    let status = model::qualified(account, &account.status);
    if canvas.measure(&status, &status_style) > row.status.w {
        if let Some((first, rest)) = status.split_once(' ') {
            canvas.text(first, line(row.status, false), Align::Right, &status_style);
            canvas.text(rest, line(row.status, true), Align::Right, &status_style);
            return;
        }
    }
    canvas.text(&status, row.status, Align::Right, &status_style);
}

fn paint_footer(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    scene: &Scene<'_>,
    l: &PanelLayout,
    state: &ViewState,
) {
    let update = fmt::updated_line(scene.board.last_updated, scene.next_poll, &scene.clock)
        .or_else(|| {
            scene
                .next_poll
                .map(|t| format!("다음 조회 {}", fmt::clock_time(t, &scene.clock)))
        });
    let hint = if scene.refreshing {
        Some("새로고침 중".to_string())
    } else {
        scene.retry_minutes.map(|n| format!("{n}분 뒤 다시 가능"))
    };
    if let Some(text) = update {
        canvas.text(
            &text,
            if hint.is_some() {
                line(l.footer_text, false)
            } else {
                l.footer_text
            },
            Align::Left,
            &ink.small(ink.p.muted),
        );
    }
    if let Some(hint) = hint {
        canvas.text(
            &hint,
            line(l.footer_text, true),
            Align::Left,
            &ink.small(ink.p.fg),
        );
    }
    for (k, rect) in l.footer_buttons.iter().enumerate() {
        let button = FooterButton::ALL[k];
        let on = match button {
            FooterButton::Pin => state.pinned,
            FooterButton::Ghost => state.ghost,
            FooterButton::Refresh | FooterButton::Settings => false,
        };
        let hovered = state.hover == Hit::FooterButton(button);
        if hovered || on {
            canvas.fill_round_rect(*rect, ink.px(8.0), ink.p.hover);
        }
        if matches!(button, FooterButton::Refresh | FooterButton::Settings) {
            let label = if button == FooterButton::Refresh {
                "전체 새로고침"
            } else {
                "설정"
            };
            canvas.text(label, *rect, Align::Center, &ink.small(ink.p.fg));
            continue;
        }
        let icon = match button {
            FooterButton::Refresh => Icon::Refresh,
            FooterButton::Pin => Icon::Pin,
            FooterButton::Ghost => Icon::Ghost,
            FooterButton::Settings => Icon::Settings,
        };
        let side = ink.px(16.0).round();
        let icon_rect = Rect::new(
            (rect.cx() - side / 2.0).round(),
            (rect.cy() - side / 2.0).round(),
            side,
            side,
        );
        let color = if on || hovered { ink.p.fg } else { ink.p.muted };
        glyph::paint(canvas, icon, icon_rect, color);
    }
}

/// Paint the expanded panel.
pub fn paint(canvas: &Canvas<'_>, scene: &Scene<'_>, l: &PanelLayout, state: &ViewState) {
    let ink = Ink {
        p: &scene.palette,
        s: l.scale,
    };
    parts::body(canvas, &ink, l.body, l.radius, SURFACE_ALPHA_ACTIVE);
    rail::paint(canvas, scene, &l.rail, state, false);
    for divider in &l.dividers {
        canvas.fill_rect_crisp(*divider, ink.p.border);
    }

    canvas.text(
        fmt::QUEUE_HEADING,
        l.queue_heading,
        Align::Left,
        &ink.section(),
    );
    for row in &l.queue_rows {
        if let Some(account) = scene.board.accounts.get(row.index) {
            paint_queue_row(
                canvas,
                &ink,
                account,
                row,
                scene.multi_provider(account.provider),
            );
        }
    }
    if let Some(rect) = l.queue_empty {
        let text = format!(
            "{}{}링은 사용량, 눈금은 경과 시간, 점선은 미확인이에요",
            model::empty_title(scene.board),
            fmt::SEP
        );
        canvas.text(&text, rect, Align::Left, &ink.body(ink.p.muted));
    }
    if let Some(mut rect) = l.excluded {
        rect.h /= l.exclusion_lines.len() as f32;
        for text in &l.exclusion_lines {
            canvas.text(text, rect, Align::Left, &ink.small(ink.p.muted));
            rect.y += rect.h;
        }
    }
    if l.max_scroll > 0 {
        let count = l.table_rows.len();
        let range = format!(
            "휠로 이동  {}–{} / {}",
            l.scroll + 1,
            l.scroll + count,
            l.max_scroll + count
        );
        canvas.text(
            &range,
            l.queue_heading,
            Align::Right,
            &ink.small(ink.p.muted),
        );
    }

    let head = ink.pill(ink.p.muted);
    canvas.text(HEAD_ACCOUNT, l.table_head.name, Align::Left, &head);
    let (short, long) = match scene.display.metric {
        burndeck_core::MetricDisplay::Auto => (HEAD_SHORT, HEAD_LONG),
        burndeck_core::MetricDisplay::Remaining => ("5시간 남음", "한도 남음"),
        burndeck_core::MetricDisplay::Used => ("5시간 사용", "한도 사용"),
    };
    canvas.text(short, l.table_head.short, Align::Left, &head);
    canvas.text(long, l.table_head.long, Align::Left, &head);
    canvas.text(HEAD_RESET, l.table_head.reset, Align::Left, &head);
    canvas.text(HEAD_STATUS, l.table_head.status, Align::Right, &head);
    for row in &l.table_rows {
        if let Some(account) = scene.board.accounts.get(row.index) {
            paint_table_row(canvas, &ink, scene, account, row);
        }
    }

    paint_footer(canvas, &ink, scene, l, state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, Variant};

    #[test]
    fn local_source_and_age_survive_a_narrow_plan_column() {
        let b = demo::board(Variant::Mockup);
        let mut cx = b.account("codex").unwrap().clone();
        cx.method = Some("rollout".into());
        cx.age = Some("12분 전".into());
        cx.plan = Some("Pro".into());
        assert_eq!(
            account_subtitle(&cx, |_| true).as_deref(),
            Some("Pro · 로컬 12분 전")
        );
        assert_eq!(
            account_subtitle(&cx, |_| false).as_deref(),
            Some("로컬 12분 전")
        );
        cx.method = Some("app-server".into());
        assert_eq!(account_subtitle(&cx, |_| true).as_deref(), Some("Pro"));
    }
}
