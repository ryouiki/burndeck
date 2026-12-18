//! The expanded panel: the rail as header, the burn order, the per-account
//! table and the footer.

use burndeck_core::board::AccountView;
use burndeck_core::{fmt, Trust};

use super::glyph::{self, Icon};
use super::hover::value_text;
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
pub const HEAD_LONG: &str = "주간";
pub const HEAD_RESET: &str = "리셋";
pub const HEAD_STATUS: &str = "상태";

fn row_highlight(canvas: &Canvas<'_>, ink: &Ink<'_>, row: Rect) {
    canvas.fill_round_rect(row.inset(ink.px(1.0).round()), ink.px(8.0), ink.p.hover);
}

fn paint_queue_row(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    account: &AccountView,
    row: &QueueRowLayout,
    hovered: bool,
) {
    if hovered {
        row_highlight(canvas, ink, row.row);
    }
    if let Some(rank) = account.rank {
        parts::rank_badge(canvas, ink, row.badge, rank, false);
    }
    parts::chip(canvas, ink, row.chip, account);
    let name_style = if account.rank == Some(1) {
        ink.strong(ink.p.fg)
    } else {
        ink.body(ink.p.fg)
    };
    canvas.text(&account.label, row.name, Align::Left, &name_style);
    if let Some(note) = &account.queue_note {
        canvas.text(note, row.note, Align::Right, &ink.small(ink.p.amber));
    }
}

fn paint_table_row(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    scene: &Scene<'_>,
    account: &AccountView,
    row: &TableRowLayout,
    hovered: bool,
) {
    if hovered {
        row_highlight(canvas, ink, row.row);
    }
    let now = scene.board.generated_at;
    parts::chip(canvas, ink, row.chip, account);

    // Name, then the plan in muted type when both fit.
    let name_style = ink.body(ink.p.fg);
    let name_w = canvas.measure(&account.label, &name_style).ceil();
    canvas.text(&account.label, row.name, Align::Left, &name_style);
    if let Some(plan) = account.plan.as_deref().filter(|p| !p.trim().is_empty()) {
        let plan_style = ink.pill(ink.p.muted);
        let gap = ink.px(6.0).round();
        let plan_w = canvas.measure(plan, &plan_style).ceil();
        if name_w + gap + plan_w <= row.name.w {
            let rect = Rect::new(
                row.name.x + name_w + gap,
                row.name.y,
                plan_w + 1.0,
                row.name.h,
            );
            canvas.text(plan, rect, Align::Left, &plan_style);
        }
    }

    // 5 hour window.
    let small = ink.pill(ink.p.muted);
    match &account.short {
        Some(short) => {
            let gauge = model::short_gauge(account);
            parts::bar(canvas, ink, row.short_bar, &gauge);
            let locked = model::shows_lock(account);
            let text = if locked {
                fmt::LOCKED.to_string()
            } else {
                value_text(Some(short))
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
    parts::bar(canvas, ink, row.long_bar, &gauge);
    let long = account.long.as_ref();
    // Without a long window the dotted bar says it all.
    let long_text = long.map_or_else(String::new, |w| fmt::percent_opt(w.used));
    let long_color = if gauge.texture == Texture::Solid && long.is_some() {
        ink.p.fg
    } else {
        ink.p.muted
    };
    canvas.text(
        &long_text,
        row.long_value,
        Align::Right,
        &ink.pill(long_color),
    );

    // Reset stamp.
    let reset = match long {
        Some(w) => match w.resets_at {
            Some(at) => fmt::reset_stamp(at, now, &scene.clock),
            None if w.not_started => fmt::NOT_STARTED.to_string(),
            None => fmt::DASH.to_string(),
        },
        None => fmt::DASH.to_string(),
    };
    canvas.text(&reset, row.reset, Align::Left, &small);

    // Status, in the colour of what it asks for.
    let status_style = ink.small(match account.trust {
        Trust::Live => ink.band_color(account.band),
        _ => ink.p.muted,
    });
    canvas.text(&account.status, row.status, Align::Right, &status_style);
}

fn paint_footer(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    scene: &Scene<'_>,
    l: &PanelLayout,
    state: &ViewState,
) {
    if let Some(line) = fmt::updated_line(scene.board.last_updated, scene.next_poll, &scene.clock) {
        canvas.text(&line, l.footer_text, Align::Left, &ink.small(ink.p.muted));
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
                state.hover == Hit::QueueRow(row.index),
            );
        }
    }
    if let Some(rect) = l.queue_empty {
        canvas.text(fmt::NEXT_NONE, rect, Align::Left, &ink.body(ink.p.muted));
    }
    if let (Some(rect), Some(line)) = (l.excluded, scene.board.excluded_line()) {
        canvas.text(&line, rect, Align::Left, &ink.small(ink.p.muted));
    }

    let head = ink.pill(ink.p.muted);
    canvas.text(HEAD_ACCOUNT, l.table_head.name, Align::Left, &head);
    canvas.text(HEAD_SHORT, l.table_head.short, Align::Left, &head);
    canvas.text(HEAD_LONG, l.table_head.long, Align::Left, &head);
    canvas.text(HEAD_RESET, l.table_head.reset, Align::Left, &head);
    canvas.text(HEAD_STATUS, l.table_head.status, Align::Right, &head);
    for row in &l.table_rows {
        if let Some(account) = scene.board.accounts.get(row.index) {
            let hovered = state.hover == Hit::PanelRow(row.index);
            paint_table_row(canvas, &ink, scene, account, row, hovered);
        }
    }

    paint_footer(canvas, &ink, scene, l, state);
}
