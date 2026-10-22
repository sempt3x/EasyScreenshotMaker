//! How shapes look, as format-neutral vector paths.
//!
//! [`visual`] describes a shape as at most one filled and one stroked path
//! plus an optional text label. The live canvas tessellates the segments
//! into triangles; export feeds the very same segments to the rasterizer,
//! so what is shown is what gets saved.

use super::geom::{Point, Rect};
use super::shape::{
    bubble_tail_base, cross_diagonals, step_radius, ArrowHead, BubbleSide, LayerImage, Shape,
    ShapeKind, TEXT_PADDING,
};
use super::smooth;
use super::style::{Color, Font};

/// Cubic Bézier approximation constant for quarter circles.
const KAPPA: f32 = 0.552_284_8;

/// One path segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    /// Starts a new subpath.
    MoveTo(Point),
    /// Straight line.
    LineTo(Point),
    /// Cubic Bézier: two control points, end point.
    CubicTo(Point, Point, Point),
    /// Closes the subpath.
    Close,
}

/// A path made of [`Segment`]s, in image coordinates.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VectorPath {
    /// The segments.
    pub segments: Vec<Segment>,
}

impl VectorPath {
    fn move_to(&mut self, p: Point) {
        self.segments.push(Segment::MoveTo(p));
    }

    fn line_to(&mut self, p: Point) {
        self.segments.push(Segment::LineTo(p));
    }

    fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) {
        self.segments.push(Segment::CubicTo(c1, c2, p));
    }

    fn close(&mut self) {
        self.segments.push(Segment::Close);
    }

    /// `true` if the path has no segments.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Straight polyline through `points` (optionally closed).
    pub fn polyline(points: &[Point], closed: bool) -> Self {
        let mut path = Self::default();
        if let Some((first, rest)) = points.split_first() {
            path.move_to(*first);
            for p in rest {
                path.line_to(*p);
            }
            if closed {
                path.close();
            }
        }
        path
    }

    /// Smooth curve through `points` (Catmull-Rom).
    pub fn smooth(points: &[Point]) -> Self {
        let mut path = Self::default();
        if let Some(first) = points.first() {
            path.move_to(*first);
            for (c1, c2, p) in smooth::catmull_rom(points) {
                path.cubic_to(c1, c2, p);
            }
        }
        path
    }

    /// Ellipse inscribed in `rect`.
    pub fn ellipse(rect: &Rect) -> Self {
        let (rx, ry) = (rect.width / 2.0, rect.height / 2.0);
        let c = rect.center();
        let (kx, ky) = (rx * KAPPA, ry * KAPPA);
        let mut path = Self::default();
        path.move_to(Point::new(c.x + rx, c.y));
        path.cubic_to(
            Point::new(c.x + rx, c.y + ky),
            Point::new(c.x + kx, c.y + ry),
            Point::new(c.x, c.y + ry),
        );
        path.cubic_to(
            Point::new(c.x - kx, c.y + ry),
            Point::new(c.x - rx, c.y + ky),
            Point::new(c.x - rx, c.y),
        );
        path.cubic_to(
            Point::new(c.x - rx, c.y - ky),
            Point::new(c.x - kx, c.y - ry),
            Point::new(c.x, c.y - ry),
        );
        path.cubic_to(
            Point::new(c.x + kx, c.y - ry),
            Point::new(c.x + rx, c.y - ky),
            Point::new(c.x + rx, c.y),
        );
        path.close();
        path
    }

    /// Circle around `c`.
    pub fn circle(c: Point, r: f32) -> Self {
        Self::ellipse(&Rect::new(c.x - r, c.y - r, 2.0 * r, 2.0 * r))
    }

    /// Rectangle with corner radius `radius`.
    pub fn rounded_rect(rect: &Rect, radius: f32) -> Self {
        Self::bubble(rect, radius, None)
    }

    /// Rounded rectangle whose outline detours to `tail` (one closed
    /// outline, so the border is continuous around the pointer).
    pub fn bubble(rect: &Rect, radius: f32, tail: Option<Point>) -> Self {
        let r = radius.clamp(0.0, rect.width.min(rect.height) / 2.0);
        // Distance of a corner curve's control points from the corner itself.
        let k = r * (1.0 - KAPPA);
        let (l, t, rt, b) = (rect.x, rect.y, rect.right(), rect.bottom());
        let pointer = tail
            .and_then(|tip| bubble_tail_base(rect, tip, radius).map(|(s, a, b)| (s, a, b, tip)));
        // Visits the pointer if it is on `side`; `first`/`second` give the
        // traversal order of the base points along that edge.
        let detour = |path: &mut Self, side: BubbleSide, reversed: bool| {
            if let Some((s, a, b, tip)) = pointer {
                if s == side {
                    let (first, second) = if reversed { (b, a) } else { (a, b) };
                    path.line_to(first);
                    path.line_to(tip);
                    path.line_to(second);
                }
            }
        };

        // Clockwise from the top-left: bottom and left edges run against the
        // base points' order, hence `reversed` there.
        let mut path = Self::default();
        path.move_to(Point::new(l + r, t));
        detour(&mut path, BubbleSide::Top, false);
        path.line_to(Point::new(rt - r, t));
        if r > 0.0 {
            path.cubic_to(
                Point::new(rt - k, t),
                Point::new(rt, t + k),
                Point::new(rt, t + r),
            );
        }
        detour(&mut path, BubbleSide::Right, false);
        path.line_to(Point::new(rt, b - r));
        if r > 0.0 {
            path.cubic_to(
                Point::new(rt, b - k),
                Point::new(rt - k, b),
                Point::new(rt - r, b),
            );
        }
        detour(&mut path, BubbleSide::Bottom, true);
        path.line_to(Point::new(l + r, b));
        if r > 0.0 {
            path.cubic_to(
                Point::new(l + k, b),
                Point::new(l, b - k),
                Point::new(l, b - r),
            );
        }
        detour(&mut path, BubbleSide::Left, true);
        path.line_to(Point::new(l, t + r));
        if r > 0.0 {
            path.cubic_to(
                Point::new(l, t + k),
                Point::new(l + k, t),
                Point::new(l + r, t),
            );
        }
        path.close();
        path
    }
}

/// Text drawn as part of a shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    /// Area the text is laid out in (image coordinates).
    pub rect: Rect,
    /// Content; lines separated by `\n`.
    pub text: String,
    /// Font.
    pub font: Font,
    /// Text color.
    pub color: Color,
    /// Center the text in `rect` (step numbers) instead of top-left aligning it.
    pub centered: bool,
    /// Wrap words at `rect.width`.
    pub wrap: bool,
}

/// How a shape is painted.
#[derive(Debug, Clone, PartialEq)]
pub struct Visual {
    /// Filled area, painted first.
    pub fill: Option<(VectorPath, Color)>,
    /// Stroked path: color and width in image pixels, painted on top of the fill.
    pub stroke: Option<(VectorPath, Color, f32)>,
    /// Round line caps/joins (lines, strokes) instead of square/miter (boxes).
    pub round: bool,
    /// Opacity of the whole shape.
    pub opacity: f32,
    /// Multiply blend on export (highlighter); shown as plain translucency live.
    pub multiply: bool,
    /// Text on top of the paths.
    pub label: Option<Label>,
    /// Pixels stretched over a rectangle (image layers).
    pub raster: Option<(LayerImage, Rect)>,
}

/// Describes how `shape` looks. `step_number` is the number of a step label
/// (see [`super::Document::step_number`]).
pub fn visual(shape: &Shape, step_number: Option<usize>) -> Visual {
    let style = &shape.style;
    let mut v = Visual {
        fill: None,
        stroke: None,
        round: false,
        opacity: style.opacity.clamp(0.0, 1.0),
        multiply: false,
        label: None,
        raster: None,
    };
    let stroke = |path: VectorPath| Some((path, style.stroke, style.stroke_width));
    match &shape.kind {
        ShapeKind::Rect { rect } => {
            let path = VectorPath::rounded_rect(rect, style.corner_radius);
            v.fill = style.fill.map(|c| (path.clone(), c));
            v.stroke = stroke(path);
        }
        ShapeKind::Ellipse { rect } => {
            let path = VectorPath::ellipse(rect);
            v.fill = style.fill.map(|c| (path.clone(), c));
            v.stroke = stroke(path);
        }
        ShapeKind::Cross { rect } => {
            let ((a1, a2), (b1, b2)) = cross_diagonals(rect);
            let mut path = VectorPath::polyline(&[a1, a2], false);
            path.segments
                .extend(VectorPath::polyline(&[b1, b2], false).segments);
            v.round = true;
            v.stroke = stroke(path);
        }
        ShapeKind::Line { from, to } => {
            v.round = true;
            v.stroke = stroke(VectorPath::polyline(&[*from, *to], false));
        }
        ShapeKind::Arrow { from, to } => {
            let head = ArrowHead::new(*from, *to, style.stroke_width);
            v.round = true;
            v.stroke = stroke(VectorPath::polyline(&[*from, head.base], false));
            v.fill = Some((
                VectorPath::polyline(&[head.tip, head.left, head.right], true),
                style.stroke,
            ));
        }
        ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
            v.round = true;
            v.multiply = matches!(shape.kind, ShapeKind::Marker { .. });
            if let [dot] = points.as_slice() {
                // A click leaves a round dot of the stroke width.
                v.fill = Some((
                    VectorPath::circle(*dot, style.stroke_width / 2.0),
                    style.stroke,
                ));
            } else {
                v.stroke = stroke(VectorPath::smooth(points));
            }
        }
        ShapeKind::Highlight { rect } => {
            v.multiply = true;
            v.fill = Some((VectorPath::rounded_rect(rect, 0.0), style.stroke));
        }
        ShapeKind::Image { rect, image } => v.raster = Some((image.clone(), *rect)),
        // Raster effect, computed by the renderer from the pixels below.
        ShapeKind::Obfuscate { .. } => {}
        ShapeKind::Text { rect, text, wrap } => {
            v.fill = style
                .fill
                .map(|c| (VectorPath::rounded_rect(rect, style.corner_radius), c));
            v.label = Some(Label {
                rect: rect.inflate(-TEXT_PADDING),
                text: text.clone(),
                font: style.font.clone(),
                color: style.stroke,
                centered: false,
                wrap: *wrap,
            });
        }
        ShapeKind::Bubble {
            rect,
            text,
            tail,
            wrap,
        } => {
            let path = VectorPath::bubble(rect, style.corner_radius, Some(*tail));
            v.fill = style.fill.map(|c| (path.clone(), c));
            if style.stroke_width > 0.0 {
                v.stroke = stroke(path);
            }
            v.label = Some(Label {
                rect: rect.inflate(-TEXT_PADDING),
                text: text.clone(),
                font: style.font.clone(),
                color: style.stroke,
                centered: false,
                wrap: *wrap,
            });
        }
        ShapeKind::Step { center } => {
            let r = step_radius(style);
            v.fill = Some((VectorPath::circle(*center, r), style.stroke));
            v.label = Some(Label {
                rect: Rect::new(center.x - r, center.y - r, 2.0 * r, 2.0 * r),
                text: step_number.unwrap_or(0).to_string(),
                font: style.font.clone(),
                color: style.stroke.contrasting(),
                centered: true,
                wrap: false,
            });
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::shape::ShapeId;
    use crate::editor::style::Style;

    #[test]
    fn closed_polyline_segments() {
        let path = VectorPath::polyline(&[Point::new(1.0, 2.0), Point::new(3.5, -4.0)], true);
        assert_eq!(
            path.segments,
            [
                Segment::MoveTo(Point::new(1.0, 2.0)),
                Segment::LineTo(Point::new(3.5, -4.0)),
                Segment::Close,
            ]
        );
    }

    #[test]
    fn rounded_rect_has_four_corner_curves() {
        let path = VectorPath::rounded_rect(&Rect::new(0.0, 0.0, 100.0, 50.0), 10.0);
        let curves = path
            .segments
            .iter()
            .filter(|s| matches!(s, Segment::CubicTo(..)))
            .count();
        assert_eq!(curves, 4);
        let sharp = VectorPath::rounded_rect(&Rect::new(0.0, 0.0, 100.0, 50.0), 0.0);
        assert!(!sharp
            .segments
            .iter()
            .any(|s| matches!(s, Segment::CubicTo(..))));
    }

    #[test]
    fn bubble_outline_visits_the_tail() {
        let tip = Point::new(50.0, 120.0);
        let path = VectorPath::bubble(&Rect::new(0.0, 0.0, 100.0, 50.0), 8.0, Some(tip));
        assert!(path.segments.contains(&Segment::LineTo(tip)));
        let inside = VectorPath::bubble(
            &Rect::new(0.0, 0.0, 100.0, 50.0),
            8.0,
            Some(Point::new(50.0, 20.0)),
        );
        assert!(!inside
            .segments
            .contains(&Segment::LineTo(Point::new(50.0, 20.0))));
    }

    #[test]
    fn arrow_visual_has_shaft_and_head() {
        let shape = Shape::new(
            ShapeId(1),
            ShapeKind::Arrow {
                from: Point::new(0.0, 0.0),
                to: Point::new(100.0, 0.0),
            },
            Style::default(),
        );
        let v = visual(&shape, None);
        let (shaft, ..) = v.stroke.expect("shaft");
        assert_eq!(
            shaft.segments.last(),
            Some(&Segment::LineTo(Point::new(82.0, 0.0)))
        );
        assert!(v.fill.is_some());
    }

    #[test]
    fn step_visual_shows_number_in_contrasting_color() {
        let shape = Shape::new(
            ShapeId(1),
            ShapeKind::Step {
                center: Point::new(50.0, 50.0),
            },
            Style::default(),
        );
        let label = visual(&shape, Some(3)).label.expect("label");
        assert_eq!(label.text, "3");
        assert_eq!(label.color, Color::WHITE);
        assert!(label.centered);
    }
}
