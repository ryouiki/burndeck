//! Small vector icons, defined in a 16 x 16 box and drawn at any size.
//!
//! Stroked icons use a round-capped line of [`STROKE`] units; the only filled
//! shapes are the lock's body and the ghost's eyes.

use std::f32::consts::TAU;

use crate::geom::{polar, Path, Point, Rect};
use crate::gfx::{Canvas, Cap};
use crate::theme::Color;

/// Side of the design box.
pub const BOX: f32 = 16.0;
/// Stroke width in design units.
pub const STROKE: f32 = 1.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Clock,
    Lock,
    Check,
    Refresh,
    Pin,
    Ghost,
    Settings,
}

impl Icon {
    pub const ALL: [Icon; 7] = [
        Icon::Clock,
        Icon::Lock,
        Icon::Check,
        Icon::Refresh,
        Icon::Pin,
        Icon::Ghost,
        Icon::Settings,
    ];
}

/// The outlines of an icon in the 16-unit box: what to stroke and what to
/// fill.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    pub stroke: Path,
    pub fill: Path,
}

fn circle(path: &mut Path, c: Point, r: f32) {
    // Two half turns: a single arc cannot close on its own start point.
    path.add_arc(c, r, 0.0, 0.5);
    let end = polar(c, r, 1.0);
    path.segs.push(crate::geom::Seg::Arc {
        to: end,
        r,
        large: false,
        clockwise: true,
    });
    path.segs.push(crate::geom::Seg::Close);
}

pub fn shape(icon: Icon) -> Shape {
    let mut s = Shape::default();
    let mid = Point::new(8.0, 8.0);
    match icon {
        Icon::Clock => {
            circle(&mut s.stroke, mid, 6.0);
            s.stroke = std::mem::take(&mut s.stroke)
                .move_to(8.0, 4.6)
                .line_to(8.0, 8.0)
                .line_to(10.4, 9.5);
        }
        Icon::Lock => {
            // Shackle.
            s.stroke = Path::new()
                .move_to(5.4, 7.6)
                .line_to(5.4, 5.6)
                .arc_to(10.6, 5.6, 2.6, false, true)
                .line_to(10.6, 7.6);
            // Body, a rounded box.
            s.fill = Path::new()
                .move_to(4.6, 7.2)
                .line_to(11.4, 7.2)
                .arc_to(12.6, 8.4, 1.2, false, true)
                .line_to(12.6, 12.8)
                .arc_to(11.4, 14.0, 1.2, false, true)
                .line_to(4.6, 14.0)
                .arc_to(3.4, 12.8, 1.2, false, true)
                .line_to(3.4, 8.4)
                .arc_to(4.6, 7.2, 1.2, false, true)
                .close();
        }
        Icon::Check => {
            s.stroke = Path::new()
                .move_to(3.6, 8.4)
                .line_to(6.7, 11.4)
                .line_to(12.4, 4.9);
        }
        Icon::Refresh => {
            // Most of a circle, clockwise, ending in an arrow head.
            let (r, from, to) = (5.4, 0.13, 0.88);
            s.stroke.add_arc(mid, r, from, to);
            let end = polar(mid, r, to);
            let angle = to * TAU;
            let (tx, ty) = (angle.cos(), angle.sin());
            let (nx, ny) = (angle.sin(), -angle.cos());
            let h = 2.5;
            s.fill = Path::new()
                .move_to(end.x + tx * h, end.y + ty * h)
                .line_to(end.x + nx * h - tx * 0.6, end.y + ny * h - ty * 0.6)
                .line_to(end.x - nx * h - tx * 0.6, end.y - ny * h - ty * 0.6)
                .close();
        }
        Icon::Pin => {
            s.stroke = Path::new()
                .move_to(5.6, 2.4)
                .line_to(10.4, 2.4)
                .move_to(6.4, 2.4)
                .line_to(6.4, 6.6)
                .line_to(4.4, 9.4)
                .line_to(11.6, 9.4)
                .line_to(9.6, 6.6)
                .line_to(9.6, 2.4)
                .move_to(8.0, 9.4)
                .line_to(8.0, 13.8);
        }
        Icon::Ghost => {
            s.stroke = Path::new()
                .move_to(3.4, 13.4)
                .line_to(3.4, 7.4)
                .arc_to(12.6, 7.4, 4.6, false, true)
                .line_to(12.6, 13.4)
                .line_to(11.1, 12.0)
                .line_to(9.55, 13.4)
                .line_to(8.0, 12.0)
                .line_to(6.45, 13.4)
                .line_to(4.9, 12.0)
                .close();
            circle(&mut s.fill, Point::new(6.3, 7.6), 0.95);
            circle(&mut s.fill, Point::new(9.7, 7.6), 0.95);
        }
        Icon::Settings => {
            // An eight-tooth gear outline around a hub.
            let (outer, inner) = (6.6, 4.9);
            let mut gear = Path::new();
            for k in 0..8 {
                let a = k as f32 / 8.0;
                let points = [
                    polar(mid, inner, a - 0.040),
                    polar(mid, outer, a - 0.022),
                    polar(mid, outer, a + 0.022),
                    polar(mid, inner, a + 0.040),
                ];
                for (i, p) in points.into_iter().enumerate() {
                    gear = if k == 0 && i == 0 {
                        gear.move_to(p.x, p.y)
                    } else {
                        gear.line_to(p.x, p.y)
                    };
                }
            }
            s.stroke = gear.close();
            circle(&mut s.stroke, mid, 2.0);
        }
    }
    s
}

/// Draw `icon` scaled to fit `rect` (a square; the smaller side counts).
pub fn paint(canvas: &Canvas<'_>, icon: Icon, rect: Rect, color: Color) {
    paint_weighted(canvas, icon, rect, color, 1.0);
}

/// Like [`paint`] with the stroke `weight` times the standard width (small
/// caption glyphs need a relatively heavier line to stay readable).
pub fn paint_weighted(canvas: &Canvas<'_>, icon: Icon, rect: Rect, color: Color, weight: f32) {
    let side = rect.w.min(rect.h);
    if side <= 0.0 {
        return;
    }
    let scale = side / BOX;
    let dx = rect.x + (rect.w - side) / 2.0;
    let dy = rect.y + (rect.h - side) / 2.0;
    let shape = shape(icon);
    if !shape.fill.segs.is_empty() {
        canvas.fill_path(&shape.fill.transformed(scale, dx, dy), color);
    }
    if !shape.stroke.segs.is_empty() {
        let width = (STROKE * scale * weight).max(1.0);
        canvas.stroke_path(
            &shape.stroke.transformed(scale, dx, dy),
            width,
            color,
            Cap::Round,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Seg;

    #[test]
    fn every_icon_stays_inside_its_box() {
        for icon in Icon::ALL {
            let shape = shape(icon);
            assert!(
                !shape.stroke.segs.is_empty() || !shape.fill.segs.is_empty(),
                "{icon:?} is empty"
            );
            for path in [&shape.stroke, &shape.fill] {
                // Every figure starts with a move.
                if let Some(first) = path.segs.first() {
                    assert!(matches!(first, Seg::Move(_)), "{icon:?}");
                }
                for seg in &path.segs {
                    let points: Vec<Point> = match *seg {
                        Seg::Move(p) | Seg::Line(p) => vec![p],
                        Seg::Arc { to, .. } => vec![to],
                        Seg::Cubic(a, b, c) => vec![a, b, c],
                        Seg::Close => vec![],
                    };
                    for p in points {
                        // Half a stroke of room on every side.
                        let room = STROKE / 2.0;
                        assert!(
                            p.x >= room && p.x <= BOX - room && p.y >= room && p.y <= BOX - room,
                            "{icon:?}: {p:?} leaves the box"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn icons_are_centred_horizontally() {
        // The stroked outline of each symmetric icon balances around x = 8.
        for icon in [Icon::Lock, Icon::Pin, Icon::Ghost, Icon::Settings] {
            let shape = shape(icon);
            let xs: Vec<f32> = shape
                .stroke
                .segs
                .iter()
                .chain(&shape.fill.segs)
                .filter_map(|seg| match *seg {
                    Seg::Move(p) | Seg::Line(p) => Some(p.x),
                    Seg::Arc { to, .. } => Some(to.x),
                    _ => None,
                })
                .collect();
            let min = xs.iter().copied().fold(f32::MAX, f32::min);
            let max = xs.iter().copied().fold(f32::MIN, f32::max);
            assert!(
                ((min + max) / 2.0 - 8.0).abs() < 0.3,
                "{icon:?}: {min}..{max}"
            );
        }
    }
}
