//! Where the windows go on screen: snapping, the default position, the
//! direction the panel grows in, the side the hover card opens on.
//!
//! Pure arithmetic on whole screen pixels. "Anchor" is the top-left corner
//! of the collapsed rail's *body* (the visible rounded strip, not the
//! surface with its shadow margin); it is what the user drags and what is
//! remembered. `work` is the work area of the monitor the rail is on.

use burndeck_core::Dock;

use crate::geom::IRect;

/// The rail snaps when it comes this close to a resting position (96-dpi
/// units).
pub const SNAP_DISTANCE: f32 = 12.0;
/// Space kept between a docked rail and the edge of the work area.
pub const EDGE_GAP: f32 = 8.0;

fn px(units: f32, scale: f32) -> i32 {
    (units * scale).round() as i32
}

/// A position after snapping, and the edge it now rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapped {
    pub x: i32,
    pub y: i32,
    pub dock: Dock,
}

/// The candidate nearest to `value` if it is within `reach`.
fn nearest(value: i32, candidates: &[i32], reach: i32) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| (value - **c).abs() <= reach)
        .min_by_key(|(_, c)| (value - **c).abs())
        .map(|(i, _)| i)
}

/// Snap a dragged rail: each axis jumps to a resting position (an edge of
/// the work area with [`EDGE_GAP`], or the horizontal centre) when it is
/// within [`SNAP_DISTANCE`] of it. A work area smaller than the rail has no
/// resting positions on that axis.
pub fn snap(x: i32, y: i32, body: (i32, i32), work: IRect, scale: f32) -> Snapped {
    let gap = px(EDGE_GAP, scale);
    let reach = px(SNAP_DISTANCE, scale);
    let (w, h) = body;
    let mut out = Snapped {
        x,
        y,
        dock: Dock::Free,
    };

    let mut side = None;
    if work.width() >= w + 2 * gap {
        let xs = [
            work.left + gap,
            work.left + (work.width() - w) / 2,
            work.right - gap - w,
        ];
        if let Some(i) = nearest(x, &xs, reach) {
            out.x = xs[i];
            side = [Some(Dock::Left), None, Some(Dock::Right)][i];
        }
    }
    let mut edge = None;
    if work.height() >= h + 2 * gap {
        let ys = [work.top + gap, work.bottom - gap - h];
        if let Some(i) = nearest(y, &ys, reach) {
            out.y = ys[i];
            edge = Some([Dock::Top, Dock::Bottom][i]);
        }
    }
    out.dock = edge.or(side).unwrap_or(Dock::Free);
    out
}

/// Pull a position back so that the whole body is inside the work area
/// (its top-left corner when the body is larger than the area).
pub fn keep_inside(x: i32, y: i32, body: (i32, i32), work: IRect) -> (i32, i32) {
    let (w, h) = body;
    (
        x.min(work.right - w).max(work.left),
        y.min(work.bottom - h).max(work.top),
    )
}

/// Where a rail docked at `dock` rests when nothing is remembered: centred
/// on the top (or bottom) edge, or in the upper corner of a side edge.
pub fn default_anchor(dock: Dock, body: (i32, i32), work: IRect, scale: f32) -> (i32, i32) {
    let gap = px(EDGE_GAP, scale);
    let (w, h) = body;
    let centre = work.left + (work.width() - w) / 2;
    let (x, y) = match dock {
        Dock::Top | Dock::Free => (centre, work.top + gap),
        Dock::Bottom => (centre, work.bottom - gap - h),
        Dock::Left => (work.left + gap, work.top + gap),
        Dock::Right => (work.right - gap - w, work.top + gap),
    };
    keep_inside(x, y, body, work)
}

/// Re-seat a remembered position after the monitor, its work area, its
/// scale or the rail's size changed: a docked rail goes back to its edge
/// (keeping its place along it), and every rail ends up fully visible.
pub fn reseat(dock: Dock, x: i32, y: i32, body: (i32, i32), work: IRect, scale: f32) -> Snapped {
    let gap = px(EDGE_GAP, scale);
    let (w, h) = body;
    let (x, y) = match dock {
        Dock::Top => (x, work.top + gap),
        Dock::Bottom => (x, work.bottom - gap - h),
        Dock::Left => (work.left + gap, y),
        Dock::Right => (work.right - gap - w, y),
        Dock::Free => (x, y),
    };
    let (x, y) = keep_inside(x, y, body, work);
    // Snapping from here settles the other axis (a centred rail stays
    // centred after its width changed by a pixel) and names the dock.
    let snapped = snap(x, y, body, work, scale);
    Snapped {
        dock: if dock == Dock::Free {
            snapped.dock
        } else {
            dock
        },
        ..snapped
    }
}

/// Snap the strip, then constrain the whole dragged body. The saved anchor
/// is derived from the visible strip, including its offset in an upward or
/// leftward expansion. Release uses the same orientation and coordinates.
pub(super) fn drag_panel(
    to: (i32, i32),
    body: IRect,
    strip: IRect,
    work: IRect,
    scale: f32,
) -> (Snapped, (i32, i32)) {
    let dx = strip.left - body.left;
    let dy = strip.top - body.top;
    let seat = snap(
        to.0 + dx,
        to.1 + dy,
        (strip.width(), strip.height()),
        work,
        scale,
    );
    let (x, y) = keep_inside(
        seat.x - dx,
        seat.y - dy,
        (body.width(), body.height()),
        work,
    );
    let dock = if (x + dx, y + dy) == (seat.x, seat.y) {
        seat.dock
    } else {
        Dock::Free
    };
    (
        Snapped {
            x: x + dx,
            y: y + dy,
            dock,
        },
        (x - body.left, y - body.top),
    )
}

/// Where the expanded panel's body goes, given the collapsed rail's anchor.
/// It grows away from the docked edge: downwards from the rail's top edge
/// while it fits, otherwise upwards from the rail's bottom edge. Returns the
/// body's top-left corner and whether it grows upwards.
pub fn panel_origin(
    anchor: (i32, i32),
    rail_body: (i32, i32),
    panel_body: (i32, i32),
    work: IRect,
) -> (i32, i32, bool) {
    let (pw, ph) = panel_body;
    let down = anchor.1;
    let up = anchor.1 + rail_body.1 - ph;
    let grows_up = down + ph > work.bottom && up >= work.top;
    let y = if grows_up {
        up
    } else {
        down.min(work.bottom - ph).max(work.top)
    };
    let x = anchor.0.min(work.right - pw).max(work.left);
    (x, y, grows_up)
}

/// True when the hover card has no room under the rail and opens above it.
/// `rail_bottom` and `rail_top` are the rail body's edges on screen, `card`
/// the card body's height, `gap` the space between the two.
pub fn card_goes_above(rail_top: i32, rail_bottom: i32, card: i32, gap: i32, work: IRect) -> bool {
    rail_bottom + gap + card > work.bottom && rail_top - gap - card >= work.top
}

/// Shift the card sideways so its body stays inside the work area. `x` is
/// the body's left edge; returns the corrected one.
pub fn card_x(x: i32, card_width: i32, work: IRect) -> i32 {
    x.min(work.right - card_width).max(work.left)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: IRect = IRect::new(0, 0, 1920, 1032);
    const BODY: (i32, i32) = (528, 56);

    #[test]
    fn default_is_top_centre_with_a_gap() {
        assert_eq!(default_anchor(Dock::Top, BODY, WORK, 1.0), (696, 8));
        assert_eq!(default_anchor(Dock::Free, BODY, WORK, 1.0), (696, 8));
        assert_eq!(default_anchor(Dock::Bottom, BODY, WORK, 1.0), (696, 968));
        assert_eq!(default_anchor(Dock::Left, BODY, WORK, 1.0), (8, 8));
        assert_eq!(default_anchor(Dock::Right, BODY, WORK, 1.0), (1384, 8));
        // The gap scales with the monitor; a second monitor has its own origin.
        let second = IRect::new(1920, -200, 1920 + 2560, 1240);
        assert_eq!(
            default_anchor(Dock::Top, (792, 84), second, 1.5),
            (1920 + (2560 - 792) / 2, -200 + 12)
        );
        // A rail wider than the work area starts at its left edge.
        assert_eq!(
            default_anchor(Dock::Top, (3000, 56), WORK, 1.0),
            (0, 8),
            "left edge stays reachable"
        );
    }

    #[test]
    fn snapping_within_twelve_pixels() {
        // Top edge, from both sides of the resting line.
        for y in [-4, 0, 8, 15, 20] {
            let s = snap(300, y, BODY, WORK, 1.0);
            assert_eq!((s.x, s.y, s.dock), (300, 8, Dock::Top), "y = {y}");
        }
        let free = snap(300, 21, BODY, WORK, 1.0);
        assert_eq!((free.x, free.y, free.dock), (300, 21, Dock::Free));
        // Bottom edge.
        let bottom = snap(300, 1032 - 56 - 8 + 11, BODY, WORK, 1.0);
        assert_eq!((bottom.y, bottom.dock), (968, Dock::Bottom));
        // Sides and centre.
        assert_eq!(snap(3, 400, BODY, WORK, 1.0).dock, Dock::Left);
        assert_eq!(snap(3, 400, BODY, WORK, 1.0).x, 8);
        let right = snap(1920 - 528 - 8 - 12, 400, BODY, WORK, 1.0);
        assert_eq!((right.x, right.dock), (1384, Dock::Right));
        let centre = snap(696 + 9, 400, BODY, WORK, 1.0);
        assert_eq!((centre.x, centre.dock), (696, Dock::Free));
        // A corner is docked to the horizontal edge.
        let corner = snap(10, 10, BODY, WORK, 1.0);
        assert_eq!((corner.x, corner.y, corner.dock), (8, 8, Dock::Top));
        // The reach scales: 18 px at 150 %.
        assert_eq!(snap(300, 12 + 18, (792, 84), WORK, 1.5).y, 12);
        assert_eq!(snap(300, 12 + 19, (792, 84), WORK, 1.5).y, 31);
    }

    #[test]
    fn snapping_on_another_monitor_uses_its_work_area() {
        let left_monitor = IRect::new(-1280, 0, 0, 984);
        let s = snap(-1275, 5, BODY, left_monitor, 1.0);
        assert_eq!((s.x, s.y, s.dock), (-1272, 8, Dock::Top));
        let s = snap(-540, 930, BODY, left_monitor, 1.0);
        assert_eq!((s.x, s.y, s.dock), (-536, 920, Dock::Bottom));
        // A work area too small for the rail offers nothing to snap to.
        let tiny = IRect::new(0, 0, 400, 60);
        let s = snap(5, 5, BODY, tiny, 1.0);
        assert_eq!((s.x, s.y, s.dock), (5, 5, Dock::Free));
    }

    #[test]
    fn keep_inside_clamps_each_side() {
        assert_eq!(keep_inside(-50, -50, BODY, WORK), (0, 0));
        assert_eq!(keep_inside(5000, 5000, BODY, WORK), (1392, 976));
        assert_eq!(keep_inside(100, 100, BODY, WORK), (100, 100));
        assert_eq!(keep_inside(100, 100, (4000, 56), WORK), (0, 100));
    }

    #[test]
    fn reseat_follows_the_docked_edge() {
        // The taskbar moved to the top: a top-docked rail follows.
        let work = IRect::new(0, 48, 1920, 1080);
        let s = reseat(Dock::Top, 300, 8, BODY, work, 1.0);
        assert_eq!((s.x, s.y, s.dock), (300, 56, Dock::Top));
        // A bottom-docked rail keeps its edge when the resolution shrinks.
        let small = IRect::new(0, 0, 1280, 680);
        let s = reseat(Dock::Bottom, 1300, 968, BODY, small, 1.0);
        assert_eq!((s.x, s.y, s.dock), (744, 616, Dock::Bottom));
        // A free rail is only pulled back into view.
        let s = reseat(Dock::Free, 1700, 500, BODY, small, 1.0);
        assert_eq!((s.x, s.y, s.dock), (744, 500, Dock::Right));
        let s = reseat(Dock::Free, 400, 300, BODY, small, 1.0);
        assert_eq!((s.x, s.y, s.dock), (400, 300, Dock::Free));
        // A centred, top-docked rail stays centred when it gets wider.
        let s = reseat(Dock::Top, 696, 8, (540, 56), WORK, 1.0);
        assert_eq!((s.x, s.y, s.dock), (690, 8, Dock::Top));
        // Left and right keep their height.
        assert_eq!(reseat(Dock::Left, 500, 400, BODY, WORK, 1.0).x, 8);
        assert_eq!(reseat(Dock::Right, 500, 400, BODY, WORK, 1.0).x, 1384);
        assert_eq!(reseat(Dock::Right, 500, 400, BODY, WORK, 1.0).y, 400);
    }

    #[test]
    fn release_preserves_body_origin_in_both_directions() {
        let body = IRect::from_size(24, 16, 608, 532);
        for (top, goal) in [(16, 900), (492, 100)] {
            let strip = IRect::from_size(24, top, 584, 56);
            let (seat, origin) = drag_panel((400, goal), body, strip, WORK, 1.0);
            let body_y = goal.min(WORK.bottom - body.height());
            assert_eq!(origin, (376, body_y - 16));
            assert_eq!(seat.y, body_y + top - body.top);
            assert_eq!(origin.1, seat.y - strip.top);
        }
    }

    #[test]
    fn the_panel_grows_away_from_the_docked_edge() {
        let panel = (528, 488);
        // Docked at the top: downwards, same corner.
        assert_eq!(panel_origin((696, 8), BODY, panel, WORK), (696, 8, false));
        // Docked at the bottom: upwards, bottoms aligned.
        assert_eq!(
            panel_origin((696, 968), BODY, panel, WORK),
            (696, 968 + 56 - 488, true)
        );
        // In the middle with room below: downwards.
        assert_eq!(
            panel_origin((100, 500), BODY, panel, WORK),
            (100, 500, false)
        );
        // Just short of fitting below: upwards.
        assert_eq!(
            panel_origin((100, 545), BODY, panel, WORK),
            (100, 545 + 56 - 488, true)
        );
        // No room either way: downwards, pushed up to fit as far as possible.
        let low = IRect::new(0, 0, 1920, 400);
        assert_eq!(panel_origin((100, 300), BODY, panel, low), (100, 0, false));
        // A panel wider than the rail near the right edge moves left.
        assert_eq!(
            panel_origin((1700, 8), (212, 56), panel, WORK),
            (1392, 8, false)
        );
    }

    #[test]
    fn the_card_flips_and_stays_on_the_monitor() {
        // 6 px gap, 172 px card.
        assert!(!card_goes_above(8, 64, 172, 6, WORK));
        assert!(card_goes_above(968, 1024, 172, 6, WORK));
        assert!(!card_goes_above(798, 854, 172, 6, WORK), "fits exactly");
        assert!(card_goes_above(791, 855, 172, 6, WORK));
        // No room above either: stay below.
        assert!(!card_goes_above(
            100,
            156,
            172,
            6,
            IRect::new(0, 0, 800, 300)
        ));
        assert_eq!(card_x(-40, 300, WORK), 0);
        assert_eq!(card_x(1700, 300, WORK), 1620);
        assert_eq!(card_x(500, 300, WORK), 500);
    }
}
