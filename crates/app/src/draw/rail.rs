//! The collapsed rail: NEXT capsule, then one ring per account.

use burndeck_core::fmt;

use super::parts::{self, Ink};
use super::{model, ring, Scene, ViewState};
use crate::geom::{Path, Rect};
use crate::gfx::{Align, Canvas, Cap, TextStyle};
use crate::layout::{Hit, RailLayout, CARD_RADIUS};
use crate::theme::SURFACE_ALPHA_ACTIVE;

/// The capsule's outline with a gap in the top edge for the legend.
fn capsule_outline(rect: Rect, radius: f32, line: f32, gap: (f32, f32)) -> Path {
    let half = line / 2.0;
    let (l, t, r, b) = (
        rect.x + half,
        rect.y + half,
        rect.right() - half,
        rect.bottom() - half,
    );
    let rad = (radius - half).max(0.0);
    Path::new()
        .move_to(gap.1.clamp(l + rad, r - rad), t)
        .line_to(r - rad, t)
        .arc_to(r, t + rad, rad, false, true)
        .line_to(r, b - rad)
        .arc_to(r - rad, b, rad, false, true)
        .line_to(l + rad, b)
        .arc_to(l, b - rad, rad, false, true)
        .line_to(l, t + rad)
        .arc_to(l + rad, t, rad, false, true)
        .line_to(gap.0.clamp(l + rad, r - rad), t)
}

fn paint_capsule(
    canvas: &Canvas<'_>,
    ink: &Ink<'_>,
    scene: &Scene<'_>,
    l: &RailLayout,
    hovered: bool,
) {
    let radius = ink.px(CARD_RADIUS);
    if hovered {
        canvas.fill_round_rect(l.capsule, radius, ink.p.hover);
    }

    // Legend "지금", sitting on the top border.
    let color = if scene.board.capsule.is_some() {
        ink.p.amber
    } else {
        ink.p.muted
    };
    let legend_style = TextStyle::new(ink.px(9.5), 700, color);
    let mut heading = fmt::NEXT_HEADING.to_string();
    if scene.refreshing {
        heading.push_str(" · 조회 중");
    }
    if l.overflow > 0 {
        heading.push_str(&format!(" · 외 {}개 (휠)", l.overflow));
    }
    let pad = ink.px(4.0).round();
    let legend_w = (canvas.measure(&heading, &legend_style) + 2.0 * pad)
        .ceil()
        .min(l.capsule_legend.w)
        .min(l.capsule.w - 2.0 * radius);
    let gap = (l.capsule_legend.x, l.capsule_legend.x + legend_w);
    canvas.stroke_path(
        &capsule_outline(l.capsule, radius, ink.line(), gap),
        ink.line(),
        ink.p.border_strong,
        Cap::Flat,
    );
    let legend = Rect::new(gap.0, l.capsule_legend.y, legend_w, l.capsule_legend.h);
    canvas.text(&heading, legend, Align::Center, &legend_style);

    let next = scene
        .board
        .capsule
        .as_ref()
        .and_then(|capsule| Some((capsule, scene.board.accounts.get(capsule.index)?)));
    match next {
        Some((capsule, account)) => {
            parts::chip(
                canvas,
                ink,
                l.capsule_chip,
                account,
                scene.multi_provider(account.provider),
            );
            canvas.text(
                &capsule.title,
                l.capsule_title,
                Align::Left,
                &ink.next_title(),
            );
            let sub = model::capsule_sub(account, capsule, scene.display);
            let mut style = ink.next_sub();
            let width = canvas.measure(&sub, &style);
            if width > l.capsule_sub.w {
                style.size *= (l.capsule_sub.w / width).max(0.82);
            }
            canvas.text(&sub, l.capsule_sub, Align::Left, &style);
        }
        None => {
            let inner = l.capsule.inset(ink.px(8.0));
            canvas.text(
                model::empty_title(scene.board),
                inner,
                Align::Center,
                &ink.small(ink.p.muted),
            );
        }
    }
}

/// Paint the rail. `with_body` is false when the rail is the header of the
/// expanded panel, which has painted the surface already.
pub fn paint(
    canvas: &Canvas<'_>,
    scene: &Scene<'_>,
    l: &RailLayout,
    state: &ViewState,
    with_body: bool,
) {
    let ink = Ink {
        p: &scene.palette,
        s: l.scale,
    };
    if with_body {
        let alpha = if state.active {
            SURFACE_ALPHA_ACTIVE
        } else {
            scene.display.idle_alpha()
        };
        parts::body(canvas, &ink, l.body, l.radius, alpha);
    }
    if !l.capsule.is_empty() {
        paint_capsule(canvas, &ink, scene, l, state.hover == Hit::Capsule);
    }
    for separator in &l.separators {
        canvas.fill_rect_crisp(*separator, ink.p.border_strong);
    }
    for cell in &l.cells {
        let Some(account) = scene.board.accounts.get(cell.index) else {
            continue;
        };
        if state.hover == Hit::Ring(cell.index) {
            let inset = ink.px(2.0).round();
            let highlight = Rect::new(
                cell.cell.x + ink.px(1.0).round(),
                cell.cell.y + inset,
                cell.cell.w - 2.0 * ink.px(1.0).round(),
                cell.cell.h - 2.0 * inset,
            );
            canvas.fill_round_rect(highlight, ink.px(10.0), ink.p.hover);
        }
        let ring_ink = Ink {
            p: ink.p,
            s: if scene.display.density == burndeck_core::RailDensity::Slim {
                ink.s * 0.7
            } else {
                ink.s
            },
        };
        ring::paint(
            canvas,
            &ring_ink,
            account,
            cell,
            scene.display,
            scene.multi_provider(account.provider),
        );
        if let Some(text) = model::caption(account, scene.display) {
            ring::paint_caption(canvas, &ink, account, cell.caption, &text);
        }
        if l.side.is_some() {
            let x = cell.badge.right() + ink.px(8.0);
            let rect = Rect::new(x, cell.cell.y, cell.cell.right() - x, cell.cell.h);
            canvas.text(&account.label, rect, Align::Left, &ink.body(ink.p.fg));
        }
    }
}
