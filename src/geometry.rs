//! Integer pixel geometry shared by capture and editor code.

/// A pixel position. Coordinates may be negative (e.g. monitors left of the primary one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IPoint {
    /// Horizontal coordinate.
    pub x: i32,
    /// Vertical coordinate.
    pub y: i32,
}

impl IPoint {
    /// Creates a point.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned rectangle covering the half-open pixel range
/// `x..x + width` × `y..y + height`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IRect {
    /// Left edge (inclusive).
    pub x: i32,
    /// Top edge (inclusive).
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl IRect {
    /// Creates a rectangle from position and size.
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Rectangle spanned by two corner points given in any order.
    pub fn from_corners(a: IPoint, b: IPoint) -> Self {
        let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
        let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
        Self::from_edges(x0, y0, x1, y1)
    }

    /// Rectangle from edges; requires `left <= right` and `top <= bottom`.
    fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(left, top, right.abs_diff(left), bottom.abs_diff(top))
    }

    /// Right edge (exclusive).
    pub fn right(&self) -> i32 {
        self.x.saturating_add_unsigned(self.width)
    }

    /// Bottom edge (exclusive).
    pub fn bottom(&self) -> i32 {
        self.y.saturating_add_unsigned(self.height)
    }

    /// Top-left corner.
    pub fn origin(&self) -> IPoint {
        IPoint::new(self.x, self.y)
    }

    /// `true` if the rectangle covers no pixels.
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// `true` if the pixel at `p` lies inside the rectangle.
    pub fn contains(&self, p: IPoint) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// Overlapping part of two rectangles, if they overlap at all.
    pub fn intersect(&self, other: &IRect) -> Option<IRect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (left < right && top < bottom).then(|| Self::from_edges(left, top, right, bottom))
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &IRect) -> IRect {
        Self::from_edges(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }

    /// The rectangle moved by `(dx, dy)`.
    pub fn translated(&self, dx: i32, dy: i32) -> IRect {
        Self::new(
            self.x.saturating_add(dx),
            self.y.saturating_add(dy),
            self.width,
            self.height,
        )
    }

    /// Clamps a point into `[x, right] × [y, bottom]` (edges inclusive, so a
    /// selection corner can reach the far border).
    pub fn clamp_point(&self, p: IPoint) -> IPoint {
        IPoint::new(
            p.x.clamp(self.x, self.right()),
            p.y.clamp(self.y, self.bottom()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_corners_normalizes_every_direction() {
        let expected = IRect::new(10, 20, 30, 40);
        let (tl, br) = (IPoint::new(10, 20), IPoint::new(40, 60));
        let (tr, bl) = (IPoint::new(40, 20), IPoint::new(10, 60));
        assert_eq!(IRect::from_corners(tl, br), expected);
        assert_eq!(IRect::from_corners(br, tl), expected);
        assert_eq!(IRect::from_corners(tr, bl), expected);
        assert_eq!(IRect::from_corners(bl, tr), expected);
    }

    #[test]
    fn from_corners_with_negative_coordinates() {
        let r = IRect::from_corners(IPoint::new(-100, 5), IPoint::new(-1920, -50));
        assert_eq!(r, IRect::new(-1920, -50, 1820, 55));
    }

    #[test]
    fn contains_is_half_open() {
        let r = IRect::new(0, 0, 10, 10);
        assert!(r.contains(IPoint::new(0, 0)));
        assert!(r.contains(IPoint::new(9, 9)));
        assert!(!r.contains(IPoint::new(10, 5)));
        assert!(!r.contains(IPoint::new(5, -1)));
    }

    #[test]
    fn intersect_and_union() {
        let a = IRect::new(0, 0, 100, 100);
        let b = IRect::new(50, -20, 100, 50);
        assert_eq!(a.intersect(&b), Some(IRect::new(50, 0, 50, 30)));
        assert_eq!(a.union(&b), IRect::new(0, -20, 150, 120));
        assert_eq!(a.intersect(&IRect::new(100, 0, 5, 5)), None);
    }

    #[test]
    fn clamp_point_allows_far_edge() {
        let r = IRect::new(0, 0, 100, 50);
        assert_eq!(r.clamp_point(IPoint::new(150, -3)), IPoint::new(100, 0));
    }
}
