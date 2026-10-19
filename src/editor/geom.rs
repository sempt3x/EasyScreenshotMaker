//! Floating-point geometry for annotations, in image pixel coordinates.
//!
//! Image pixel `(x, y)` covers the area `[x, x+1) × [y, y+1)`; shapes may
//! use fractional coordinates and may extend beyond the image.

use std::ops::{Add, Mul, Sub};

/// A position (or offset) in image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate.
    pub y: f32,
}

impl Point {
    /// Creates a point.
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Euclidean length when used as a vector.
    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    /// Distance to `other`.
    pub fn distance(self, other: Point) -> f32 {
        (self - other).length()
    }
}

impl Add for Point {
    type Output = Point;
    fn add(self, o: Point) -> Point {
        Point::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for Point {
    type Output = Point;
    fn sub(self, o: Point) -> Point {
        Point::new(self.x - o.x, self.y - o.y)
    }
}

impl Mul<f32> for Point {
    type Output = Point;
    fn mul(self, k: f32) -> Point {
        Point::new(self.x * k, self.y * k)
    }
}

/// An axis-aligned rectangle; normalized (non-negative size) when built
/// through [`Rect::from_corners`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Rect {
    /// Creates a rectangle from position and size.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Rectangle spanned by two corners given in any order.
    pub fn from_corners(a: Point, b: Point) -> Self {
        Self::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }

    /// Smallest rectangle containing all `points` (`None` if empty).
    pub fn bounding(points: impl IntoIterator<Item = Point>) -> Option<Self> {
        let mut iter = points.into_iter();
        let first = iter.next()?;
        let (mut min, mut max) = (first, first);
        for p in iter {
            min = Point::new(min.x.min(p.x), min.y.min(p.y));
            max = Point::new(max.x.max(p.x), max.y.max(p.y));
        }
        Some(Self::from_corners(min, max))
    }

    /// Right edge.
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge.
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Center point.
    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// `true` if `p` lies inside or on the border.
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    /// The rectangle grown by `d` on every side.
    pub fn inflate(&self, d: f32) -> Self {
        Self::new(
            self.x - d,
            self.y - d,
            self.width + 2.0 * d,
            self.height + 2.0 * d,
        )
    }

    /// The rectangle moved by `d`.
    pub fn translate(&self, d: Point) -> Self {
        Self::new(self.x + d.x, self.y + d.y, self.width, self.height)
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &Rect) -> Rect {
        Rect::from_corners(
            Point::new(self.x.min(other.x), self.y.min(other.y)),
            Point::new(
                self.right().max(other.right()),
                self.bottom().max(other.bottom()),
            ),
        )
    }

    /// Overlapping part, if any.
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (left < right && top < bottom).then(|| Rect::new(left, top, right - left, bottom - top))
    }

    /// Distance from `p` to the rectangle's outline (0 on the border).
    pub fn distance_to_outline(&self, p: Point) -> f32 {
        let dx = (self.x - p.x).max(p.x - self.right()).max(0.0);
        let dy = (self.y - p.y).max(p.y - self.bottom()).max(0.0);
        if dx > 0.0 || dy > 0.0 {
            return dx.hypot(dy);
        }
        // Inside: distance to the nearest edge.
        (p.x - self.x)
            .min(self.right() - p.x)
            .min(p.y - self.y)
            .min(self.bottom() - p.y)
    }
}

/// Distance from `p` to the line segment `a`–`b`.
pub fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let ab = b - a;
    let len2 = ab.x * ab.x + ab.y * ab.y;
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * ab.x + (p.y - a.y) * ab.y) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// `end` moved so that the direction from `start` is a multiple of 45°,
/// keeping the distance (Shift while drawing lines and arrows).
pub fn snap_45(start: Point, end: Point) -> Point {
    let d = end - start;
    let len = d.length();
    if len <= f32::EPSILON {
        return end;
    }
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (d.y.atan2(d.x) / step).round() * step;
    start + Point::new(angle.cos(), angle.sin()) * len
}

/// `end` moved so that the rectangle from `start` is a square (Shift while
/// drawing rectangles and ellipses); the larger side wins.
pub fn square_corner(start: Point, end: Point) -> Point {
    let d = end - start;
    let side = d.x.abs().max(d.y.abs());
    Point::new(start.x + side.copysign(d.x), start.y + side.copysign(d.y))
}

/// `true` if `p` lies inside the triangle `a`, `b`, `c` (any winding).
pub fn in_triangle(p: Point, a: Point, b: Point, c: Point) -> bool {
    let cross =
        |o: Point, u: Point, v: Point| (u.x - o.x) * (v.y - o.y) - (u.y - o.y) * (v.x - o.x);
    let (d1, d2, d3) = (cross(p, a, b), cross(p, b, c), cross(p, c, a));
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn from_corners_normalizes() {
        let r = Rect::from_corners(Point::new(30.0, 5.0), Point::new(10.0, 25.0));
        assert_eq!(r, Rect::new(10.0, 5.0, 20.0, 20.0));
    }

    #[test]
    fn outline_distance_inside_and_outside() {
        let r = Rect::new(0.0, 0.0, 100.0, 50.0);
        assert!(close(r.distance_to_outline(Point::new(50.0, 3.0)), 3.0));
        assert!(close(r.distance_to_outline(Point::new(50.0, -4.0)), 4.0));
        assert!(close(r.distance_to_outline(Point::new(103.0, 54.0)), 5.0));
        assert!(close(r.distance_to_outline(Point::new(50.0, 25.0)), 25.0));
    }

    #[test]
    fn segment_distance() {
        let (a, b) = (Point::new(0.0, 0.0), Point::new(10.0, 0.0));
        assert!(close(distance_to_segment(Point::new(5.0, 3.0), a, b), 3.0));
        assert!(close(distance_to_segment(Point::new(-3.0, 4.0), a, b), 5.0));
        assert!(close(
            distance_to_segment(Point::new(1.0, 1.0), a, a),
            2f32.sqrt()
        ));
    }

    #[test]
    fn snapping_to_45_degrees_keeps_length() {
        let s = Point::new(0.0, 0.0);
        let snapped = snap_45(s, Point::new(10.0, 1.0));
        assert!(close(snapped.y, 0.0) && close(snapped.x, 101f32.sqrt()));
        let diag = snap_45(s, Point::new(10.0, 9.0));
        assert!(close(diag.x, diag.y));
        let up = snap_45(s, Point::new(-1.0, -10.0));
        assert!(close(up.x, 0.0) && up.y < 0.0);
    }

    #[test]
    fn square_corner_keeps_direction() {
        let s = Point::new(10.0, 10.0);
        assert_eq!(
            square_corner(s, Point::new(30.0, 15.0)),
            Point::new(30.0, 30.0)
        );
        assert_eq!(
            square_corner(s, Point::new(5.0, -20.0)),
            Point::new(-20.0, -20.0)
        );
    }

    #[test]
    fn triangle_containment() {
        let (a, b, c) = (
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(0.0, 10.0),
        );
        assert!(in_triangle(Point::new(2.0, 2.0), a, b, c));
        assert!(in_triangle(Point::new(2.0, 2.0), a, c, b));
        assert!(!in_triangle(Point::new(8.0, 8.0), a, b, c));
    }
}
