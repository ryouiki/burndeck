//! Plain geometry shared by layout (pure) and drawing. Units are physical
//! pixels of the target surface unless a function says otherwise.

use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Point { x, y }
    }
}

/// Width and height of a surface in whole pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }

    pub fn center(&self) -> Point {
        Point::new(self.cx(), self.cy())
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Left and top edges are inside, right and bottom edges are outside.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// True when `other` lies entirely inside (edges may touch).
    pub fn contains_rect(&self, other: &Rect) -> bool {
        const EPS: f32 = 0.01;
        other.x >= self.x - EPS
            && other.y >= self.y - EPS
            && other.right() <= self.right() + EPS
            && other.bottom() <= self.bottom() + EPS
    }

    /// True when the two rectangles share area (touching edges do not count).
    pub fn intersects(&self, other: &Rect) -> bool {
        const EPS: f32 = 0.01;
        self.x < other.right() - EPS
            && other.x < self.right() - EPS
            && self.y < other.bottom() - EPS
            && other.y < self.bottom() - EPS
    }

    /// Shrink by `d` on every side (grow when negative).
    pub fn inset(&self, d: f32) -> Rect {
        Rect::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }

    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

/// A rectangle in whole pixels with exclusive right / bottom edges: screen
/// and window coordinates (monitor work areas, window positions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct IRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        IRect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_size(left: i32, top: i32, width: i32, height: i32) -> Self {
        IRect::new(left, top, left + width, top + height)
    }

    /// A layout rectangle, which is on whole pixels already.
    pub fn from_rect(rect: &Rect) -> Self {
        IRect::from_size(
            rect.x.round() as i32,
            rect.y.round() as i32,
            rect.w.round() as i32,
            rect.h.round() as i32,
        )
    }

    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub const fn offset(&self, dx: i32, dy: i32) -> IRect {
        IRect::new(
            self.left + dx,
            self.top + dy,
            self.right + dx,
            self.bottom + dy,
        )
    }
}

/// The point at `turn` (fraction of a full turn, clockwise from 12 o'clock)
/// on the circle of radius `r` around `c`.
pub fn polar(c: Point, r: f32, turn: f32) -> Point {
    let a = turn * TAU;
    Point::new(c.x + r * a.sin(), c.y - r * a.cos())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move(Point),
    Line(Point),
    /// Circular arc to `to`.
    Arc {
        to: Point,
        r: f32,
        large: bool,
        clockwise: bool,
    },
    Cubic(Point, Point, Point),
    Close,
}

/// A vector outline: one or more figures, each starting with `Move`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Path {
    pub segs: Vec<Seg>,
}

impl Path {
    pub fn new() -> Self {
        Path::default()
    }

    pub fn move_to(mut self, x: f32, y: f32) -> Self {
        self.segs.push(Seg::Move(Point::new(x, y)));
        self
    }

    pub fn line_to(mut self, x: f32, y: f32) -> Self {
        self.segs.push(Seg::Line(Point::new(x, y)));
        self
    }

    pub fn arc_to(mut self, x: f32, y: f32, r: f32, large: bool, clockwise: bool) -> Self {
        self.segs.push(Seg::Arc {
            to: Point::new(x, y),
            r,
            large,
            clockwise,
        });
        self
    }

    pub fn cubic_to(mut self, c1: (f32, f32), c2: (f32, f32), to: (f32, f32)) -> Self {
        self.segs.push(Seg::Cubic(
            Point::new(c1.0, c1.1),
            Point::new(c2.0, c2.1),
            Point::new(to.0, to.1),
        ));
        self
    }

    pub fn close(mut self) -> Self {
        self.segs.push(Seg::Close);
        self
    }

    /// Add a clockwise arc of the circle around `c` from turn `from` to turn
    /// `to` (fractions of a turn from 12 o'clock, `from < to`, span below 1).
    pub fn add_arc(&mut self, c: Point, r: f32, from: f32, to: f32) {
        let span = to - from;
        if span <= 0.0 {
            return;
        }
        self.segs.push(Seg::Move(polar(c, r, from)));
        self.segs.push(Seg::Arc {
            to: polar(c, r, to),
            r,
            large: span > 0.5,
            clockwise: true,
        });
    }

    /// Map every coordinate through `p * scale + (dx, dy)`.
    pub fn transformed(&self, scale: f32, dx: f32, dy: f32) -> Path {
        let map = |p: Point| Point::new(p.x * scale + dx, p.y * scale + dy);
        Path {
            segs: self
                .segs
                .iter()
                .map(|seg| match *seg {
                    Seg::Move(p) => Seg::Move(map(p)),
                    Seg::Line(p) => Seg::Line(map(p)),
                    Seg::Arc {
                        to,
                        r,
                        large,
                        clockwise,
                    } => Seg::Arc {
                        to: map(to),
                        r: r * scale,
                        large,
                        clockwise,
                    },
                    Seg::Cubic(a, b, c) => Seg::Cubic(map(a), map(b), map(c)),
                    Seg::Close => Seg::Close,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_edges_and_containment() {
        let r = Rect::new(10.0, 20.0, 30.0, 40.0);
        assert_eq!((r.right(), r.bottom()), (40.0, 60.0));
        assert_eq!(r.center(), Point::new(25.0, 40.0));
        assert!(r.contains(10.0, 20.0));
        assert!(!r.contains(40.0, 20.0), "right edge is outside");
        assert!(!r.contains(10.0, 60.0), "bottom edge is outside");
        assert!(r.contains_rect(&r.inset(1.0)));
        assert!(!r.contains_rect(&r.inset(-1.0)));
        assert!(!r.intersects(&Rect::new(40.0, 20.0, 5.0, 5.0)), "touching");
        assert!(r.intersects(&Rect::new(39.0, 59.0, 5.0, 5.0)));
        assert!(Rect::new(0.0, 0.0, 0.0, 5.0).is_empty());
    }

    #[test]
    fn integer_rects() {
        let r = IRect::from_size(-10, 20, 30, 40);
        assert_eq!((r.right, r.bottom, r.width(), r.height()), (20, 60, 30, 40));
        assert!(r.contains(-10, 20) && r.contains(19, 59));
        assert!(!r.contains(20, 20) && !r.contains(-10, 60));
        assert_eq!(r.offset(10, -20), IRect::new(0, 0, 30, 40));
        assert_eq!(
            IRect::from_rect(&Rect::new(24.0, 16.0, 528.0, 56.0)),
            IRect::new(24, 16, 552, 72)
        );
    }

    #[test]
    fn polar_starts_at_twelve_and_runs_clockwise() {
        let c = Point::new(100.0, 100.0);
        let close = |p: Point, x: f32, y: f32| (p.x - x).abs() < 1e-3 && (p.y - y).abs() < 1e-3;
        assert!(close(polar(c, 10.0, 0.0), 100.0, 90.0));
        assert!(close(polar(c, 10.0, 0.25), 110.0, 100.0));
        assert!(close(polar(c, 10.0, 0.5), 100.0, 110.0));
        assert!(close(polar(c, 10.0, 0.75), 90.0, 100.0));
    }

    #[test]
    fn arcs_and_transforms() {
        let mut p = Path::new();
        p.add_arc(Point::new(0.0, 0.0), 10.0, 0.0, 0.75);
        p.add_arc(Point::new(0.0, 0.0), 10.0, 0.5, 0.5);
        assert_eq!(p.segs.len(), 2, "an empty span adds nothing");
        assert!(matches!(
            p.segs[1],
            Seg::Arc {
                large: true,
                clockwise: true,
                ..
            }
        ));
        let t = p.transformed(2.0, 1.0, 1.0);
        assert!(matches!(t.segs[1], Seg::Arc { r, .. } if r == 20.0));
        assert_eq!(t.segs[0], Seg::Move(Point::new(1.0, -19.0)));
    }
}
