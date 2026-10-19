//! Annotation shapes: geometry, hit-testing, handles and transformations.
//!
//! All coordinates are image pixels, so zooming and panning the view never
//! changes a shape. Hit-testing takes a tolerance in image pixels; callers
//! convert their screen tolerance with the current zoom.

use std::sync::Arc;

use image::RgbaImage;

use super::geom::{distance_to_segment, in_triangle, Point, Rect};
use super::style::Style;

/// Stable identity of a shape within a document (survives undo/redo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShapeId(pub u64);

/// The geometry of a shape.
#[derive(Debug, Clone, PartialEq)]
pub enum ShapeKind {
    /// Rectangle (optionally filled, with rounded corners).
    Rect {
        /// Outline position and size.
        rect: Rect,
    },
    /// Ellipse inscribed in `rect`.
    Ellipse {
        /// Bounding box.
        rect: Rect,
    },
    /// X mark: the two diagonals of `rect`.
    Cross {
        /// Bounding box.
        rect: Rect,
    },
    /// Straight line.
    Line {
        /// Start point.
        from: Point,
        /// End point.
        to: Point,
    },
    /// Line with an arrow head at `to`.
    Arrow {
        /// Tail.
        from: Point,
        /// Tip.
        to: Point,
    },
    /// Smoothed freehand stroke.
    Freehand {
        /// Simplified input points (rendered as a smooth curve through them).
        points: Vec<Point>,
    },
    /// Translucent highlighter rectangle (multiply blend on export).
    Highlight {
        /// Highlighted area.
        rect: Rect,
    },
    /// Area whose content is pixelated or blurred (mode and strength in
    /// [`Style::obfuscation`]).
    Obfuscate {
        /// Obfuscated area.
        rect: Rect,
    },
    /// Freehand highlighter stroke (multiply blend on export).
    Marker {
        /// Simplified input points.
        points: Vec<Point>,
    },
    /// Text box.
    Text {
        /// Box; text is laid out inside it with a small padding.
        rect: Rect,
        /// Content, lines separated by `\n`.
        text: String,
        /// Wrap words at the box width (box dragged open); otherwise the
        /// box grows with its longest line (created by a click).
        wrap: bool,
    },
    /// Rounded box with text and a pointer ("tail") to `tail`.
    Bubble {
        /// Box.
        rect: Rect,
        /// Content, lines separated by `\n`.
        text: String,
        /// Tip of the pointer.
        tail: Point,
        /// Wrap words at the box width (see [`ShapeKind::Text`]).
        wrap: bool,
    },
    /// Filled circle with an auto-incrementing number (see
    /// [`super::Document::step_number`]).
    Step {
        /// Circle center; the radius follows the font size (see [`step_radius`]).
        center: Point,
    },
    /// A pixel layer (e.g. from a PSD file), stretched over `rect`.
    Image {
        /// Position and size in the document.
        rect: Rect,
        /// The pixels (straight alpha).
        image: LayerImage,
    },
}

/// The pixels of an image layer: shared and never modified (a transform
/// makes a new one), so copies of the shape are cheap.
#[derive(Debug, Clone)]
pub struct LayerImage(pub Arc<RgbaImage>);

impl LayerImage {
    /// Wraps `image`.
    pub fn new(image: RgbaImage) -> Self {
        Self(Arc::new(image))
    }
}

impl PartialEq for LayerImage {
    /// Same pixels (identity first: the usual case, and cheap).
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

/// Radius of a step label's circle: proportional to its number's font size,
/// so the "size" option is an ordinary style change.
pub fn step_radius(style: &Style) -> f32 {
    style.font.size * 0.8
}

/// A draggable handle of a selected shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Handle {
    /// Top-left corner of the bounds.
    TopLeft,
    /// Middle of the top edge.
    Top,
    /// Top-right corner.
    TopRight,
    /// Middle of the right edge.
    Right,
    /// Bottom-right corner.
    BottomRight,
    /// Middle of the bottom edge.
    Bottom,
    /// Bottom-left corner.
    BottomLeft,
    /// Middle of the left edge.
    Left,
    /// Start point of a line or arrow.
    Start,
    /// End point of a line or arrow.
    End,
    /// Tip of a speech bubble's pointer.
    Tail,
}

impl Handle {
    /// The eight bounding-box handles, clockwise from the top-left corner.
    pub const BOX: [Handle; 8] = [
        Handle::TopLeft,
        Handle::Top,
        Handle::TopRight,
        Handle::Right,
        Handle::BottomRight,
        Handle::Bottom,
        Handle::BottomLeft,
        Handle::Left,
    ];

    /// Position of a box handle on `r` (`None` for point handles).
    fn on_rect(self, r: &Rect) -> Option<Point> {
        let (cx, cy) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
        Some(match self {
            Handle::TopLeft => Point::new(r.x, r.y),
            Handle::Top => Point::new(cx, r.y),
            Handle::TopRight => Point::new(r.right(), r.y),
            Handle::Right => Point::new(r.right(), cy),
            Handle::BottomRight => Point::new(r.right(), r.bottom()),
            Handle::Bottom => Point::new(cx, r.bottom()),
            Handle::BottomLeft => Point::new(r.x, r.bottom()),
            Handle::Left => Point::new(r.x, cy),
            Handle::Start | Handle::End | Handle::Tail => return None,
        })
    }
}

/// An annotation: identity, geometry and style.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    /// Identity within the document (also the layer id).
    pub id: ShapeId,
    /// Geometry.
    pub kind: ShapeKind,
    /// Colors, widths, font.
    pub style: Style,
    /// Name, visibility and lock in the layers panel.
    pub layer: LayerMeta,
}

/// Layer properties of a shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerMeta {
    /// Per-type number for the automatic name ("Rectangle 2"); 0 = none.
    /// Counted per document and never reused (see [`super::Document::register_shape`]).
    pub number: u32,
    /// Name given by the user; replaces the automatic one.
    pub custom_name: Option<String>,
    /// How often " copy" follows the automatic name (duplicates).
    pub copies: u32,
    /// Hidden layers are neither drawn nor exported.
    pub visible: bool,
    /// Locked layers cannot be picked, moved or edited on the canvas.
    pub locked: bool,
}

impl Default for LayerMeta {
    fn default() -> Self {
        Self {
            number: 0,
            custom_name: None,
            copies: 0,
            visible: true,
            locked: false,
        }
    }
}

/// Length of a text excerpt in automatic layer names.
const NAME_EXCERPT: usize = 20;

impl ShapeKind {
    /// Type name used for layer names.
    pub fn type_name(&self) -> &'static str {
        match self {
            ShapeKind::Rect { .. } => "Rectangle",
            ShapeKind::Ellipse { .. } => "Ellipse",
            ShapeKind::Cross { .. } => "Cross",
            ShapeKind::Line { .. } => "Line",
            ShapeKind::Arrow { .. } => "Arrow",
            ShapeKind::Freehand { .. } => "Freehand",
            ShapeKind::Highlight { .. } => "Highlight",
            ShapeKind::Obfuscate { .. } => "Obfuscation",
            ShapeKind::Marker { .. } => "Marker",
            ShapeKind::Text { .. } => "Text",
            ShapeKind::Bubble { .. } => "Bubble",
            ShapeKind::Step { .. } => "Step",
            ShapeKind::Image { .. } => "Image",
        }
    }
}

/// Arrow head geometry: the line ends at `base`; the head is the triangle
/// `tip`, `left`, `right`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArrowHead {
    /// Tip (the arrow's end point).
    pub tip: Point,
    /// Middle of the head's back edge, where the line stops.
    pub base: Point,
    /// Back corner on one side.
    pub left: Point,
    /// Back corner on the other side.
    pub right: Point,
}

impl ArrowHead {
    /// Head for an arrow from `from` to `to` drawn with `width`; its size
    /// scales with the stroke width and shrinks for very short arrows.
    pub fn new(from: Point, to: Point, width: f32) -> Self {
        let d = to - from;
        let len = d.length();
        let dir = if len > f32::EPSILON {
            d * (1.0 / len)
        } else {
            Point::new(1.0, 0.0)
        };
        // At most 60 % of the arrow, so a short arrow keeps a visible shaft;
        // the extra quarter stroke width widens the head for thick lines.
        let head_len = (4.0 * width + 6.0).min(len * 0.6).max(1.0);
        let half_width = head_len * 0.5 + width * 0.25;
        let base = to - dir * head_len;
        let normal = Point::new(-dir.y, dir.x);
        Self {
            tip: to,
            base,
            left: base + normal * half_width,
            right: base - normal * half_width,
        }
    }
}

/// Padding between a text box's border and its text, in image pixels.
pub const TEXT_PADDING: f32 = 6.0;

/// Which side of a speech bubble's box its pointer leaves from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleSide {
    /// Top edge.
    Top,
    /// Right edge.
    Right,
    /// Bottom edge.
    Bottom,
    /// Left edge.
    Left,
}

/// Where a speech bubble's pointer attaches: the side and the two base
/// points on it, ordered by increasing x (top/bottom) or y (left/right).
/// `None` if the tail lies inside the box (no pointer drawn).
pub fn bubble_tail_base(
    rect: &Rect,
    tail: Point,
    radius: f32,
) -> Option<(BubbleSide, Point, Point)> {
    if rect.contains(tail) {
        return None;
    }
    let c = rect.center();
    let d = tail - c;
    let r = radius.clamp(0.0, rect.width.min(rect.height) / 2.0);
    // Pointer width: a fraction of the box, kept on the straight part of the edge.
    let half = (rect.width.min(rect.height) * 0.12).clamp(4.0, 24.0);
    let clamp = |v: f32, lo: f32, hi: f32| {
        if lo <= hi {
            v.clamp(lo, hi)
        } else {
            (lo + hi) / 2.0
        }
    };
    // The pointer leaves from the edge facing the tail (direction scaled by
    // the box's aspect ratio).
    if d.x.abs() * rect.height > d.y.abs() * rect.width {
        let (side, x) = if d.x > 0.0 {
            (BubbleSide::Right, rect.right())
        } else {
            (BubbleSide::Left, rect.x)
        };
        let y = clamp(tail.y, rect.y + r + half, rect.bottom() - r - half);
        Some((side, Point::new(x, y - half), Point::new(x, y + half)))
    } else {
        let (side, y) = if d.y > 0.0 {
            (BubbleSide::Bottom, rect.bottom())
        } else {
            (BubbleSide::Top, rect.y)
        };
        let x = clamp(tail.x, rect.x + r + half, rect.right() - r - half);
        Some((side, Point::new(x - half, y), Point::new(x + half, y)))
    }
}

impl Shape {
    /// Creates a shape.
    pub fn new(id: ShapeId, kind: ShapeKind, style: Style) -> Self {
        Self {
            id,
            kind,
            style,
            layer: LayerMeta::default(),
        }
    }

    /// Name shown in the layers panel: the user's name, else e.g.
    /// `Rectangle 2` or `Text "Hello world"` (texts show their beginning).
    pub fn layer_name(&self) -> String {
        if let Some(name) = &self.layer.custom_name {
            return name.clone();
        }
        let type_name = self.kind.type_name();
        let text = match &self.kind {
            ShapeKind::Text { text, .. } | ShapeKind::Bubble { text, .. } => {
                Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
            }
            _ => None,
        };
        let mut name = match (text, self.layer.number) {
            (Some(text), _) if !text.is_empty() => {
                let excerpt: String = text.chars().take(NAME_EXCERPT).collect();
                let more = if text.chars().count() > NAME_EXCERPT {
                    "…"
                } else {
                    ""
                };
                format!("{type_name} \"{excerpt}{more}\"")
            }
            (_, 0) => type_name.to_owned(),
            (_, number) => format!("{type_name} {number}"),
        };
        for _ in 0..self.layer.copies {
            name.push_str(" copy");
        }
        name
    }

    /// Visible and unlocked: can be picked and changed on the canvas.
    pub fn is_editable(&self) -> bool {
        self.layer.visible && !self.layer.locked
    }

    /// Geometric bounding box (without stroke width).
    pub fn bounds(&self) -> Rect {
        match &self.kind {
            ShapeKind::Rect { rect }
            | ShapeKind::Ellipse { rect }
            | ShapeKind::Cross { rect }
            | ShapeKind::Highlight { rect }
            | ShapeKind::Obfuscate { rect }
            | ShapeKind::Text { rect, .. }
            | ShapeKind::Image { rect, .. } => *rect,
            ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => {
                Rect::from_corners(*from, *to)
            }
            ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
                Rect::bounding(points.iter().copied()).unwrap_or_default()
            }
            ShapeKind::Bubble { rect, tail, .. } => rect.union(&Rect::from_corners(*tail, *tail)),
            ShapeKind::Step { center } => {
                let r = step_radius(&self.style);
                Rect::new(center.x - r, center.y - r, 2.0 * r, 2.0 * r)
            }
        }
    }

    /// Area affected when drawn, including stroke width and arrow heads.
    pub fn visual_bounds(&self) -> Rect {
        let half = self.style.stroke_width / 2.0;
        match &self.kind {
            ShapeKind::Arrow { from, to } => {
                let head = ArrowHead::new(*from, *to, self.style.stroke_width);
                Rect::bounding([*from, head.tip, head.left, head.right])
                    .unwrap_or_default()
                    .inflate(half)
            }
            ShapeKind::Step { .. } => self.bounds(),
            ShapeKind::Highlight { .. }
            | ShapeKind::Obfuscate { .. }
            | ShapeKind::Text { .. }
            | ShapeKind::Image { .. } => self.bounds(),
            _ => self.bounds().inflate(half),
        }
    }

    /// `true` if `p` hits the shape, within `tolerance` image pixels.
    ///
    /// Unfilled rectangles and ellipses are hit on their outline only, so
    /// shapes inside them stay clickable; thin lines get the full tolerance.
    pub fn hit_test(&self, p: Point, tolerance: f32) -> bool {
        let reach = self.style.stroke_width / 2.0 + tolerance;
        match &self.kind {
            ShapeKind::Rect { rect } => {
                if self.style.fill.is_some() {
                    rect.inflate(reach).contains(p)
                } else {
                    rect.distance_to_outline(p) <= reach
                }
            }
            ShapeKind::Ellipse { rect } => hit_ellipse(rect, p, reach, self.style.fill.is_some()),
            ShapeKind::Cross { rect } => {
                let ((a1, a2), (b1, b2)) = cross_diagonals(rect);
                distance_to_segment(p, a1, a2) <= reach || distance_to_segment(p, b1, b2) <= reach
            }
            ShapeKind::Line { from, to } => distance_to_segment(p, *from, *to) <= reach,
            ShapeKind::Arrow { from, to } => {
                let head = ArrowHead::new(*from, *to, self.style.stroke_width);
                distance_to_segment(p, *from, head.base) <= reach
                    || in_triangle(p, head.tip, head.left, head.right)
                    || distance_to_segment(p, head.left, head.right) <= tolerance
                    || distance_to_segment(p, head.tip, head.left) <= tolerance
                    || distance_to_segment(p, head.tip, head.right) <= tolerance
            }
            ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
                hit_polyline(points, p, reach)
            }
            ShapeKind::Highlight { rect }
            | ShapeKind::Obfuscate { rect }
            | ShapeKind::Text { rect, .. }
            | ShapeKind::Image { rect, .. } => rect.inflate(tolerance).contains(p),
            ShapeKind::Bubble { rect, tail, .. } => {
                if rect.inflate(reach).contains(p) {
                    return true;
                }
                bubble_tail_base(rect, *tail, self.style.corner_radius).is_some_and(|(_, a, b)| {
                    in_triangle(p, a, b, *tail)
                        || distance_to_segment(p, a, *tail) <= reach
                        || distance_to_segment(p, b, *tail) <= reach
                })
            }
            ShapeKind::Step { center } => {
                p.distance(*center) <= step_radius(&self.style) + tolerance
            }
        }
    }

    /// Resize handles and their positions.
    pub fn handles(&self) -> Vec<(Handle, Point)> {
        match &self.kind {
            ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => {
                vec![(Handle::Start, *from), (Handle::End, *to)]
            }
            ShapeKind::Step { .. } => Vec::new(),
            ShapeKind::Bubble { rect, tail, .. } => {
                let mut handles = box_handles(rect);
                handles.push((Handle::Tail, *tail));
                handles
            }
            _ => box_handles(&self.bounds()),
        }
    }

    /// The handle under `p`, if any. Point handles (line ends, bubble tail)
    /// win over box handles.
    pub fn handle_at(&self, p: Point, tolerance: f32) -> Option<Handle> {
        let handles = self.handles();
        let near = |&&(_, pos): &&(Handle, Point)| {
            (pos.x - p.x).abs() <= tolerance && (pos.y - p.y).abs() <= tolerance
        };
        let point_handle = handles
            .iter()
            .filter(|(h, _)| matches!(h, Handle::Start | Handle::End | Handle::Tail))
            .find(near);
        point_handle
            .or_else(|| handles.iter().find(near))
            .map(|(h, _)| *h)
    }

    /// Moves the shape by `d`.
    pub fn translate(&mut self, d: Point) {
        match &mut self.kind {
            ShapeKind::Rect { rect }
            | ShapeKind::Ellipse { rect }
            | ShapeKind::Cross { rect }
            | ShapeKind::Highlight { rect }
            | ShapeKind::Obfuscate { rect }
            | ShapeKind::Text { rect, .. }
            | ShapeKind::Image { rect, .. } => *rect = rect.translate(d),
            ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => {
                *from = *from + d;
                *to = *to + d;
            }
            ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
                for p in points {
                    *p = *p + d;
                }
            }
            ShapeKind::Bubble { rect, tail, .. } => {
                *rect = rect.translate(d);
                *tail = *tail + d;
            }
            ShapeKind::Step { center, .. } => *center = *center + d,
        }
    }

    /// Drags `handle` by `delta`. Call on an unmodified copy of the shape
    /// from the start of the drag with the total delta, so rounding errors
    /// do not accumulate. Dragging an edge past the opposite one flips the
    /// shape instead of producing a negative size.
    pub fn resize(&mut self, handle: Handle, delta: Point) {
        match &mut self.kind {
            ShapeKind::Rect { rect }
            | ShapeKind::Ellipse { rect }
            | ShapeKind::Cross { rect }
            | ShapeKind::Highlight { rect }
            | ShapeKind::Obfuscate { rect }
            | ShapeKind::Text { rect, .. }
            | ShapeKind::Image { rect, .. } => *rect = resize_rect(rect, handle, delta),
            ShapeKind::Bubble { rect, tail, .. } => match handle {
                Handle::Tail => *tail = *tail + delta,
                _ => *rect = resize_rect(rect, handle, delta),
            },
            ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => match handle {
                Handle::Start => *from = *from + delta,
                Handle::End => *to = *to + delta,
                _ => {}
            },
            ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
                let Some(old) = Rect::bounding(points.iter().copied()) else {
                    return;
                };
                let new = resize_rect_unnormalized(&old, handle, delta);
                // Degenerate (straight) strokes keep their extent on that axis.
                let sx = if old.width > f32::EPSILON {
                    new.width / old.width
                } else {
                    1.0
                };
                let sy = if old.height > f32::EPSILON {
                    new.height / old.height
                } else {
                    1.0
                };
                for p in points.iter_mut() {
                    *p = Point::new(new.x + (p.x - old.x) * sx, new.y + (p.y - old.y) * sy);
                }
            }
            ShapeKind::Step { .. } => {}
        }
    }
}

/// The two strokes of an X mark in `rect`: top left to bottom right and
/// bottom left to top right.
pub fn cross_diagonals(rect: &Rect) -> ((Point, Point), (Point, Point)) {
    let (l, t, r, b) = (rect.x, rect.y, rect.right(), rect.bottom());
    (
        (Point::new(l, t), Point::new(r, b)),
        (Point::new(l, b), Point::new(r, t)),
    )
}

fn box_handles(r: &Rect) -> Vec<(Handle, Point)> {
    Handle::BOX
        .iter()
        .filter_map(|&h| h.on_rect(r).map(|p| (h, p)))
        .collect()
}

/// `r` with the edges of `handle` moved by `delta`, as signed width/height
/// (negative when dragged past the opposite edge).
fn resize_rect_unnormalized(r: &Rect, handle: Handle, delta: Point) -> Rect {
    let (mut left, mut top, mut right, mut bottom) = (r.x, r.y, r.right(), r.bottom());
    match handle {
        Handle::TopLeft => (left, top) = (left + delta.x, top + delta.y),
        Handle::Top => top += delta.y,
        Handle::TopRight => (right, top) = (right + delta.x, top + delta.y),
        Handle::Right => right += delta.x,
        Handle::BottomRight => (right, bottom) = (right + delta.x, bottom + delta.y),
        Handle::Bottom => bottom += delta.y,
        Handle::BottomLeft => (left, bottom) = (left + delta.x, bottom + delta.y),
        Handle::Left => left += delta.x,
        Handle::Start | Handle::End | Handle::Tail => {}
    }
    Rect::new(left, top, right - left, bottom - top)
}

/// `r` with the edges of `handle` moved by `delta`, normalized: an edge
/// dragged past the opposite one flips the rectangle.
pub(super) fn resize_rect(r: &Rect, handle: Handle, delta: Point) -> Rect {
    let n = resize_rect_unnormalized(r, handle, delta);
    Rect::from_corners(Point::new(n.x, n.y), Point::new(n.right(), n.bottom()))
}

/// `true` if `p` is within `reach` of the outline of the ellipse inscribed
/// in `rect`, or anywhere inside it if `filled`.
fn hit_ellipse(rect: &Rect, p: Point, reach: f32, filled: bool) -> bool {
    let (rx, ry) = (rect.width / 2.0, rect.height / 2.0);
    let c = rect.center();
    if rx < reach || ry < reach {
        // Too thin to tell inside from outline: treat as its bounding box.
        return rect.inflate(reach).contains(p);
    }
    let d = p - c;
    // Normalized radius: 1 on the ellipse. The distance to the outline is
    // approximated by scaling the radial deviation with the local radius.
    let r = ((d.x / rx).powi(2) + (d.y / ry).powi(2)).sqrt();
    if filled && r <= 1.0 {
        return true;
    }
    let local_radius = if r > f32::EPSILON {
        d.length() / r
    } else {
        rx.min(ry)
    };
    (r - 1.0).abs() * local_radius <= reach
}

/// `true` if `p` is within `reach` of the polyline through `points` (the
/// straight segments approximate the drawn smooth curve).
fn hit_polyline(points: &[Point], p: Point, reach: f32) -> bool {
    match points {
        [] => false,
        [only] => p.distance(*only) <= reach,
        _ => points
            .windows(2)
            .any(|w| distance_to_segment(p, w[0], w[1]) <= reach),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::style::Color;

    const TOL: f32 = 5.0;

    fn shape(kind: ShapeKind) -> Shape {
        Shape::new(ShapeId(1), kind, Style::default()) // stroke width 3
    }

    fn rect_shape() -> Shape {
        shape(ShapeKind::Rect {
            rect: Rect::new(100.0, 100.0, 200.0, 100.0),
        })
    }

    #[test]
    fn rect_hit_on_outline_only_unless_filled() {
        let mut s = rect_shape();
        assert!(s.hit_test(Point::new(100.0, 150.0), TOL), "on left edge");
        assert!(
            s.hit_test(Point::new(94.0, 150.0), TOL),
            "6 px outside: 1.5 + 5"
        );
        assert!(!s.hit_test(Point::new(92.0, 150.0), TOL), "8 px outside");
        assert!(
            s.hit_test(Point::new(200.0, 105.0), TOL),
            "just inside top edge"
        );
        assert!(
            !s.hit_test(Point::new(200.0, 150.0), TOL),
            "interior of unfilled rect"
        );
        s.style.fill = Some(Color::WHITE);
        assert!(
            s.hit_test(Point::new(200.0, 150.0), TOL),
            "interior of filled rect"
        );
    }

    #[test]
    fn ellipse_hit_on_outline_and_fill() {
        let mut s = shape(ShapeKind::Ellipse {
            rect: Rect::new(0.0, 0.0, 200.0, 100.0),
        });
        assert!(s.hit_test(Point::new(200.0, 50.0), TOL), "rightmost point");
        assert!(
            s.hit_test(Point::new(100.0, -4.0), TOL),
            "just above the top"
        );
        assert!(
            !s.hit_test(Point::new(100.0, 50.0), TOL),
            "center, unfilled"
        );
        assert!(
            !s.hit_test(Point::new(5.0, 5.0), TOL),
            "bounding-box corner is outside"
        );
        s.style.fill = Some(Color::WHITE);
        assert!(s.hit_test(Point::new(100.0, 50.0), TOL), "center, filled");
    }

    #[test]
    fn line_hit_has_tolerance() {
        let s = shape(ShapeKind::Line {
            from: Point::new(0.0, 0.0),
            to: Point::new(100.0, 100.0),
        });
        assert!(s.hit_test(Point::new(50.0, 50.0), TOL));
        assert!(
            s.hit_test(Point::new(54.0, 50.0), TOL),
            "~2.8 px off the line"
        );
        assert!(
            !s.hit_test(Point::new(60.0, 50.0), TOL),
            "~7 px off the line"
        );
        assert!(!s.hit_test(Point::new(110.0, 110.0), TOL), "beyond the end");
    }

    #[test]
    fn arrow_hit_includes_head() {
        let mut s = shape(ShapeKind::Arrow {
            from: Point::new(0.0, 0.0),
            to: Point::new(100.0, 0.0),
        });
        s.style.stroke_width = 4.0; // head length 22, half width 12
        assert!(s.hit_test(Point::new(30.0, 3.0), TOL), "shaft");
        assert!(
            s.hit_test(Point::new(85.0, 9.0), TOL),
            "inside the head, off the shaft"
        );
        assert!(
            !s.hit_test(Point::new(30.0, 12.0), TOL),
            "next to the shaft"
        );
        assert!(!s.hit_test(Point::new(110.0, 0.0), TOL), "beyond the tip");
    }

    #[test]
    fn freehand_hit_follows_segments() {
        let s = shape(ShapeKind::Freehand {
            points: vec![
                Point::new(0.0, 0.0),
                Point::new(50.0, 0.0),
                Point::new(50.0, 50.0),
            ],
        });
        assert!(s.hit_test(Point::new(25.0, 4.0), TOL));
        assert!(s.hit_test(Point::new(54.0, 25.0), TOL));
        assert!(
            !s.hit_test(Point::new(25.0, 25.0), TOL),
            "inside the corner, far from strokes"
        );
        let dot = shape(ShapeKind::Freehand {
            points: vec![Point::new(10.0, 10.0)],
        });
        assert!(dot.hit_test(Point::new(12.0, 12.0), TOL));
    }

    #[test]
    fn step_and_bubble_hits() {
        let mut step = shape(ShapeKind::Step {
            center: Point::new(50.0, 50.0),
        });
        step.style.font.size = 15.0; // radius 12
        assert!(step.hit_test(Point::new(62.0, 50.0), TOL));
        assert!(!step.hit_test(Point::new(70.0, 50.0), TOL));

        let bubble = shape(ShapeKind::Bubble {
            rect: Rect::new(0.0, 0.0, 100.0, 50.0),
            text: String::new(),
            tail: Point::new(50.0, 120.0),
            wrap: false,
        });
        assert!(
            bubble.hit_test(Point::new(50.0, 25.0), TOL),
            "inside the box"
        );
        assert!(
            bubble.hit_test(Point::new(50.0, 100.0), TOL),
            "inside the pointer"
        );
        assert!(!bubble.hit_test(Point::new(10.0, 100.0), TOL));
    }

    #[test]
    fn line_handles_win_over_box() {
        let s = shape(ShapeKind::Line {
            from: Point::new(0.0, 0.0),
            to: Point::new(100.0, 50.0),
        });
        assert_eq!(s.handle_at(Point::new(2.0, -1.0), 4.0), Some(Handle::Start));
        assert_eq!(s.handle_at(Point::new(99.0, 52.0), 4.0), Some(Handle::End));
        assert_eq!(s.handle_at(Point::new(50.0, 25.0), 4.0), None);
    }

    #[test]
    fn resize_flips_and_normalizes() {
        let mut s = rect_shape();
        s.resize(Handle::Left, Point::new(250.0, 0.0));
        assert_eq!(s.bounds(), Rect::new(300.0, 100.0, 50.0, 100.0));
        let mut s = rect_shape();
        s.resize(Handle::BottomRight, Point::new(10.0, -20.0));
        assert_eq!(s.bounds(), Rect::new(100.0, 100.0, 210.0, 80.0));
    }

    #[test]
    fn resize_scales_freehand_points() {
        let mut s = shape(ShapeKind::Freehand {
            points: vec![
                Point::new(0.0, 0.0),
                Point::new(10.0, 10.0),
                Point::new(20.0, 0.0),
            ],
        });
        s.resize(Handle::Right, Point::new(20.0, 0.0));
        let ShapeKind::Freehand { points } = &s.kind else {
            unreachable!()
        };
        assert_eq!(points[1], Point::new(20.0, 10.0));
        assert_eq!(points[2], Point::new(40.0, 0.0));
    }

    #[test]
    fn translate_moves_every_kind() {
        let d = Point::new(5.0, -5.0);
        let mut bubble = shape(ShapeKind::Bubble {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            text: "x".into(),
            tail: Point::new(20.0, 20.0),
            wrap: false,
        });
        bubble.translate(d);
        // Box (5, -5)–(15, 5) plus the tail at (25, 15).
        assert_eq!(bubble.bounds(), Rect::new(5.0, -5.0, 20.0, 20.0));
        let mut line = shape(ShapeKind::Line {
            from: Point::new(0.0, 0.0),
            to: Point::new(1.0, 1.0),
        });
        line.translate(d);
        assert_eq!(line.bounds(), Rect::new(5.0, -5.0, 1.0, 1.0));
    }
}
