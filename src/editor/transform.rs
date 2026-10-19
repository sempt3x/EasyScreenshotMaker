//! Rotating and flipping the whole image together with its annotations.
//!
//! Shape coordinates are mapped with the same transform as the pixels, so
//! every annotation stays on the image content it marks. Text, speech
//! bubbles and step labels stay upright and readable: only their position
//! (box center, bubble tail) is transformed, never the glyphs.
//!
//! Exactness: before mapping, coordinates are snapped to a
//! 1/[`GRID`] pixel grid (an invisible change of at most 1/256 px). On that
//! grid, `W - x` and friends are exact in `f32` for images up to 32768 px, so
//! rotating four times or flipping twice returns exactly the same shapes.

use image::{imageops, RgbaImage};

use super::geom::{Point, Rect};
use super::shape::{LayerImage, Shape, ShapeKind};

/// Subdivisions per pixel of the grid shape coordinates are snapped to.
const GRID: f32 = 128.0;

/// Mirror axis of a flip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlipAxis {
    /// Mirror left ↔ right.
    Horizontal,
    /// Mirror top ↔ bottom.
    Vertical,
}

/// A rotation by quarter turns or a flip of the whole image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageTransform {
    /// Clockwise rotation by `quarter_turns` × 90° (taken modulo 4).
    Rotate {
        /// Number of clockwise quarter turns.
        quarter_turns: u8,
    },
    /// Mirror image.
    Flip(FlipAxis),
}

impl ImageTransform {
    /// 90° clockwise.
    pub const ROTATE_CW: Self = Self::Rotate { quarter_turns: 1 };
    /// 90° counter-clockwise.
    pub const ROTATE_CCW: Self = Self::Rotate { quarter_turns: 3 };
    /// 180°.
    pub const ROTATE_180: Self = Self::Rotate { quarter_turns: 2 };
    /// Mirror left ↔ right.
    pub const FLIP_HORIZONTAL: Self = Self::Flip(FlipAxis::Horizontal);
    /// Mirror top ↔ bottom.
    pub const FLIP_VERTICAL: Self = Self::Flip(FlipAxis::Vertical);

    /// The transform that undoes this one.
    pub fn inverse(self) -> Self {
        match self {
            Self::Rotate { quarter_turns } => Self::Rotate {
                quarter_turns: (4 - quarter_turns % 4) % 4,
            },
            flip @ Self::Flip(_) => flip,
        }
    }

    /// Short description for the status bar and undo labels.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rotate { quarter_turns } => match quarter_turns % 4 {
                0 => "rotate 0°",
                1 => "rotate clockwise",
                2 => "rotate 180°",
                _ => "rotate counter-clockwise",
            },
            Self::Flip(FlipAxis::Horizontal) => "flip horizontally",
            Self::Flip(FlipAxis::Vertical) => "flip vertically",
        }
    }

    /// Size of the result for a `width`×`height` input.
    pub fn output_size(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Odd quarter turns exchange width and height.
    fn swaps_axes(self) -> bool {
        matches!(self, Self::Rotate { quarter_turns } if quarter_turns % 2 == 1)
    }

    /// The transformed pixels.
    pub fn apply_image(self, image: &RgbaImage) -> RgbaImage {
        match self {
            Self::Rotate { quarter_turns } => match quarter_turns % 4 {
                0 => image.clone(),
                1 => imageops::rotate90(image),
                2 => imageops::rotate180(image),
                _ => imageops::rotate270(image),
            },
            Self::Flip(FlipAxis::Horizontal) => imageops::flip_horizontal(image),
            Self::Flip(FlipAxis::Vertical) => imageops::flip_vertical(image),
        }
    }

    /// Maps a point of a `width`×`height` image to the transformed image.
    /// Pixel `(x, y)` covers `[x, x+1)`, so continuous coordinates map
    /// exactly like the pixel areas (e.g. a horizontal flip is `x → W - x`).
    pub fn map_point(self, p: Point, width: f32, height: f32) -> Point {
        let p = snap_point(p);
        match self {
            Self::Rotate { quarter_turns } => match quarter_turns % 4 {
                0 => p,
                1 => Point::new(height - p.y, p.x),
                2 => Point::new(width - p.x, height - p.y),
                _ => Point::new(p.y, width - p.x),
            },
            Self::Flip(FlipAxis::Horizontal) => Point::new(width - p.x, p.y),
            Self::Flip(FlipAxis::Vertical) => Point::new(p.x, height - p.y),
        }
    }

    /// Maps a rectangle (its corners) to the transformed image; width and
    /// height swap for quarter turns.
    pub fn map_rect(self, r: &Rect, width: f32, height: f32) -> Rect {
        let r = snap_rect(r);
        let a = self.map_point(Point::new(r.x, r.y), width, height);
        let b = self.map_point(Point::new(r.right(), r.bottom()), width, height);
        Rect::from_corners(a, b)
    }

    /// Moves a box whose content stays upright (text): its center is mapped,
    /// its size kept, so the text layout does not change.
    fn map_upright_box(self, r: &Rect, width: f32, height: f32) -> Rect {
        let r = snap_rect(r);
        let (half_w, half_h) = (r.width / 2.0, r.height / 2.0);
        let c = self.map_point(Point::new(r.x + half_w, r.y + half_h), width, height);
        Rect::new(c.x - half_w, c.y - half_h, r.width, r.height)
    }

    /// Transforms a shape of a `width`×`height` image in place.
    pub fn apply_shape(self, shape: &mut Shape, width: f32, height: f32) {
        let point = |p: &mut Point| *p = self.map_point(*p, width, height);
        match &mut shape.kind {
            ShapeKind::Rect { rect }
            | ShapeKind::Ellipse { rect }
            | ShapeKind::Cross { rect }
            | ShapeKind::Highlight { rect }
            | ShapeKind::Obfuscate { rect } => {
                *rect = self.map_rect(rect, width, height);
            }
            ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => {
                point(from);
                point(to);
            }
            ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
                points.iter_mut().for_each(point);
            }
            ShapeKind::Text { rect, .. } => *rect = self.map_upright_box(rect, width, height),
            ShapeKind::Bubble { rect, tail, .. } => {
                *rect = self.map_upright_box(rect, width, height);
                point(tail);
            }
            ShapeKind::Step { center } => point(center),
            ShapeKind::Image { rect, image } => {
                *rect = self.map_rect(rect, width, height);
                *image = LayerImage::new(self.apply_image(&image.0));
            }
        }
    }
}

/// `true` if transforming the shape will snap (slightly move) a coordinate,
/// i.e. undo needs the original geometry to restore it exactly.
pub fn needs_snapping(kind: &ShapeKind) -> bool {
    let off = |v: f32| snap(v) != v;
    let off_point = |p: &Point| off(p.x) || off(p.y);
    let off_rect = |r: &Rect| off(r.x) || off(r.y) || off(r.width) || off(r.height);
    match kind {
        ShapeKind::Rect { rect }
        | ShapeKind::Ellipse { rect }
        | ShapeKind::Cross { rect }
        | ShapeKind::Highlight { rect }
        | ShapeKind::Obfuscate { rect }
        | ShapeKind::Text { rect, .. }
        | ShapeKind::Image { rect, .. } => off_rect(rect),
        ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => {
            off_point(from) || off_point(to)
        }
        ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
            points.iter().any(off_point)
        }
        ShapeKind::Bubble { rect, tail, .. } => off_rect(rect) || off_point(tail),
        ShapeKind::Step { center } => off_point(center),
    }
}

/// `v` rounded to the 1/[`GRID`] pixel grid (see the module docs).
fn snap(v: f32) -> f32 {
    (v * GRID).round() / GRID
}

fn snap_point(p: Point) -> Point {
    Point::new(snap(p.x), snap(p.y))
}

fn snap_rect(r: &Rect) -> Rect {
    Rect::new(snap(r.x), snap(r.y), snap(r.width), snap(r.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::shape::ShapeId;
    use crate::editor::style::Style;
    use image::Rgba;

    const W: f32 = 800.0;
    const H: f32 = 600.0;
    const ALL: [ImageTransform; 5] = [
        ImageTransform::ROTATE_CW,
        ImageTransform::ROTATE_CCW,
        ImageTransform::ROTATE_180,
        ImageTransform::FLIP_HORIZONTAL,
        ImageTransform::FLIP_VERTICAL,
    ];

    fn shape(kind: ShapeKind) -> Shape {
        Shape::new(ShapeId(1), kind, Style::default())
    }

    /// Image size after `t` (as floats).
    fn size_after(t: ImageTransform, w: f32, h: f32) -> (f32, f32) {
        if t.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Applies `t` `n` times to `s` on a `W`×`H` image (tracking the size).
    fn repeat(t: ImageTransform, n: usize, mut s: Shape) -> Shape {
        let (mut w, mut h) = (W, H);
        for _ in 0..n {
            t.apply_shape(&mut s, w, h);
            (w, h) = size_after(t, w, h);
        }
        s
    }

    fn image_layer() -> Shape {
        let pixels = RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        shape(ShapeKind::Image {
            rect: Rect::new(30.0, 40.0, 3.0, 2.0),
            image: LayerImage::new(pixels),
        })
    }

    #[test]
    fn image_layers_turn_with_their_pixels() {
        let turned = repeat(ImageTransform::ROTATE_CW, 1, image_layer());
        let ShapeKind::Image { rect, image } = &turned.kind else {
            panic!("image layer")
        };
        assert_eq!((rect.width, rect.height), (2.0, 3.0));
        assert_eq!(image.0.dimensions(), (2, 3));
        // Clockwise: the bottom-left pixel (0, 1) ends up top-left.
        assert_eq!(image.0.get_pixel(0, 0).0, [0, 1, 7, 255]);
    }

    fn samples() -> Vec<Shape> {
        vec![
            image_layer(),
            shape(ShapeKind::Rect {
                rect: Rect::new(10.25, 20.5, 100.0, 50.75),
            }),
            shape(ShapeKind::Ellipse {
                rect: Rect::new(0.0, 0.0, 800.0, 1.5),
            }),
            shape(ShapeKind::Highlight {
                rect: Rect::new(700.0, 500.0, 99.5, 99.5),
            }),
            shape(ShapeKind::Line {
                from: Point::new(1.0, 2.0),
                to: Point::new(799.5, 599.25),
            }),
            shape(ShapeKind::Arrow {
                from: Point::new(-20.0, 30.0),
                to: Point::new(400.125, 900.0),
            }),
            shape(ShapeKind::Freehand {
                points: vec![
                    Point::new(5.0, 5.0),
                    Point::new(6.5, 7.25),
                    Point::new(100.0, 3.0),
                ],
            }),
            shape(ShapeKind::Marker {
                points: vec![Point::new(300.0, 300.0)],
            }),
            shape(ShapeKind::Text {
                rect: Rect::new(50.0, 60.0, 120.5, 30.0),
                text: "Hi".into(),
                wrap: false,
            }),
            shape(ShapeKind::Bubble {
                rect: Rect::new(200.0, 100.0, 80.0, 40.0),
                text: "Note".into(),
                tail: Point::new(150.0, 250.5),
                wrap: true,
            }),
            shape(ShapeKind::Step {
                center: Point::new(42.5, 17.0),
            }),
            shape(ShapeKind::Obfuscate {
                rect: Rect::new(33.0, 44.5, 120.25, 60.0),
            }),
        ]
    }

    #[test]
    fn point_mapping_of_each_transform() {
        let p = Point::new(10.0, 20.0);
        // Pixel areas: (10, 20) is the top-left of pixel (10, 20).
        assert_eq!(
            ImageTransform::ROTATE_CW.map_point(p, W, H),
            Point::new(580.0, 10.0)
        );
        assert_eq!(
            ImageTransform::ROTATE_CCW.map_point(p, W, H),
            Point::new(20.0, 790.0)
        );
        assert_eq!(
            ImageTransform::ROTATE_180.map_point(p, W, H),
            Point::new(790.0, 580.0)
        );
        assert_eq!(
            ImageTransform::FLIP_HORIZONTAL.map_point(p, W, H),
            Point::new(790.0, 20.0)
        );
        assert_eq!(
            ImageTransform::FLIP_VERTICAL.map_point(p, W, H),
            Point::new(10.0, 580.0)
        );
    }

    #[test]
    fn rect_mapping_swaps_size_on_quarter_turns() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(
            ImageTransform::ROTATE_CW.map_rect(&r, W, H),
            Rect::new(530.0, 10.0, 50.0, 100.0)
        );
        assert_eq!(
            ImageTransform::ROTATE_CCW.map_rect(&r, W, H),
            Rect::new(20.0, 690.0, 50.0, 100.0)
        );
        assert_eq!(
            ImageTransform::ROTATE_180.map_rect(&r, W, H),
            Rect::new(690.0, 530.0, 100.0, 50.0)
        );
        assert_eq!(
            ImageTransform::FLIP_HORIZONTAL.map_rect(&r, W, H),
            Rect::new(690.0, 20.0, 100.0, 50.0)
        );
        assert_eq!(
            ImageTransform::FLIP_VERTICAL.map_rect(&r, W, H),
            Rect::new(10.0, 530.0, 100.0, 50.0)
        );
    }

    #[test]
    fn obfuscation_area_is_mapped_like_a_box_under_every_transform() {
        let area = shape(ShapeKind::Obfuscate {
            rect: Rect::new(10.0, 20.0, 100.0, 50.0),
        });
        let cases = [
            (
                ImageTransform::ROTATE_CW,
                Rect::new(530.0, 10.0, 50.0, 100.0),
            ),
            (
                ImageTransform::ROTATE_CCW,
                Rect::new(20.0, 690.0, 50.0, 100.0),
            ),
            (
                ImageTransform::ROTATE_180,
                Rect::new(690.0, 530.0, 100.0, 50.0),
            ),
            (
                ImageTransform::FLIP_HORIZONTAL,
                Rect::new(690.0, 20.0, 100.0, 50.0),
            ),
            (
                ImageTransform::FLIP_VERTICAL,
                Rect::new(10.0, 530.0, 100.0, 50.0),
            ),
        ];
        for (t, expected) in cases {
            assert_eq!(
                repeat(t, 1, area.clone()).kind,
                ShapeKind::Obfuscate { rect: expected },
                "{t:?}"
            );
        }
    }

    #[test]
    fn line_and_freehand_follow_their_points() {
        let t = ImageTransform::ROTATE_CW;
        let line = repeat(
            t,
            1,
            shape(ShapeKind::Line {
                from: Point::new(0.0, 0.0),
                to: Point::new(100.0, 10.0),
            }),
        );
        assert_eq!(
            line.kind,
            ShapeKind::Line {
                from: Point::new(600.0, 0.0),
                to: Point::new(590.0, 100.0)
            }
        );
        let free = repeat(
            ImageTransform::FLIP_HORIZONTAL,
            1,
            shape(ShapeKind::Freehand {
                points: vec![Point::new(0.0, 1.0), Point::new(800.0, 2.0)],
            }),
        );
        assert_eq!(
            free.kind,
            ShapeKind::Freehand {
                points: vec![Point::new(800.0, 1.0), Point::new(0.0, 2.0)]
            }
        );
    }

    #[test]
    fn text_keeps_its_size_and_stays_upright() {
        let text = shape(ShapeKind::Text {
            rect: Rect::new(10.0, 20.0, 100.0, 30.0),
            text: "abc".into(),
            wrap: false,
        });
        // Rotated: the center (60, 35) moves to (565, 60); the box keeps 100×30.
        let rotated = repeat(ImageTransform::ROTATE_CW, 1, text.clone());
        assert_eq!(rotated.bounds(), Rect::new(515.0, 45.0, 100.0, 30.0));
        // Flipped: the box is mirrored as a whole; the text itself is not.
        let flipped = repeat(ImageTransform::FLIP_HORIZONTAL, 1, text);
        assert_eq!(flipped.bounds(), Rect::new(690.0, 20.0, 100.0, 30.0));
        let ShapeKind::Text { text, .. } = &flipped.kind else {
            unreachable!()
        };
        assert_eq!(text, "abc");
    }

    #[test]
    fn bubble_tail_and_step_center_are_mapped() {
        let bubble = shape(ShapeKind::Bubble {
            rect: Rect::new(100.0, 100.0, 80.0, 40.0),
            text: String::new(),
            tail: Point::new(50.0, 300.0),
            wrap: false,
        });
        let ShapeKind::Bubble { rect, tail, .. } =
            repeat(ImageTransform::FLIP_VERTICAL, 1, bubble).kind
        else {
            unreachable!()
        };
        assert_eq!(
            (rect, tail),
            (Rect::new(100.0, 460.0, 80.0, 40.0), Point::new(50.0, 300.0))
        );
        let step = repeat(
            ImageTransform::ROTATE_180,
            1,
            shape(ShapeKind::Step {
                center: Point::new(42.5, 17.0),
            }),
        );
        assert_eq!(
            step.kind,
            ShapeKind::Step {
                center: Point::new(757.5, 583.0)
            }
        );
    }

    #[test]
    fn four_quarter_turns_and_double_flips_are_exact() {
        for s in samples() {
            assert_eq!(repeat(ImageTransform::ROTATE_CW, 4, s.clone()), s, "4× cw");
            assert_eq!(
                repeat(ImageTransform::ROTATE_CCW, 4, s.clone()),
                s,
                "4× ccw"
            );
            assert_eq!(
                repeat(ImageTransform::ROTATE_180, 2, s.clone()),
                s,
                "2× 180"
            );
            assert_eq!(
                repeat(ImageTransform::FLIP_HORIZONTAL, 2, s.clone()),
                s,
                "2× flip h"
            );
            assert_eq!(
                repeat(ImageTransform::FLIP_VERTICAL, 2, s.clone()),
                s,
                "2× flip v"
            );
        }
    }

    #[test]
    fn inverse_restores_every_shape() {
        for t in ALL {
            let (w, h) = size_after(t, W, H);
            for s in samples() {
                let mut moved = s.clone();
                t.apply_shape(&mut moved, W, H);
                t.inverse().apply_shape(&mut moved, w, h);
                assert_eq!(moved, s, "{t:?}");
            }
        }
    }

    #[test]
    fn off_grid_coordinates_move_invisibly_once_then_stay_exact() {
        let s = shape(ShapeKind::Line {
            from: Point::new(0.1, 333.333),
            to: Point::new(1.0 / 3.0, 7.77),
        });
        assert!(needs_snapping(&s.kind));
        let once = repeat(ImageTransform::ROTATE_CW, 4, s.clone());
        let ShapeKind::Line { from, .. } = once.kind else {
            unreachable!()
        };
        assert!((from.x - 0.1).abs() <= 0.5 / GRID && (from.y - 333.333).abs() <= 0.5 / GRID);
        assert!(!needs_snapping(&once.kind));
        assert_eq!(repeat(ImageTransform::ROTATE_CW, 4, once.clone()), once);
    }

    #[test]
    fn image_transforms_match_point_mapping() {
        // A 3×2 image with one marked pixel at (0, 1).
        let mut image = RgbaImage::new(3, 2);
        image.put_pixel(0, 1, Rgba([255, 0, 0, 255]));
        for t in ALL {
            let out = t.apply_image(&image);
            assert_eq!(out.dimensions(), t.output_size(3, 2), "{t:?}");
            // The pixel's center (0.5, 1.5) maps to the center of its new position.
            let c = t.map_point(Point::new(0.5, 1.5), 3.0, 2.0);
            let (x, y) = ((c.x - 0.5) as u32, (c.y - 0.5) as u32);
            assert_eq!(out.get_pixel(x, y), &Rgba([255, 0, 0, 255]), "{t:?}");
            assert_eq!(t.inverse().apply_image(&out), image, "{t:?} inverse");
        }
    }
}
