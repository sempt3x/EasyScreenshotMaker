//! Flattens a document into one image: the base image with all annotations
//! rasterized on top (anti-aliased, with tiny-skia).
//!
//! Every shape is drawn into its own layer first and then composited with
//! its opacity, so overlapping fill and stroke of a translucent shape do not
//! double up, and highlighters can use a true multiply blend.
//!
//! Obfuscation areas are raster effects applied, in z-order, to the pixels
//! composed so far: they hide the base image and every annotation *below*
//! them, while annotations above stay sharp. The result is a plain RGBA
//! buffer, so nothing of the hidden pixels survives in a saved or copied
//! image. The canvas shows each area as a patch computed by the same code
//! ([`obfuscation_inputs`], [`render_obfuscation`]).

use std::sync::Arc;

use image::RgbaImage;
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, IntSize, LineCap, LineJoin, Paint, PathBuilder, Pixmap,
    PixmapPaint, Stroke, Transform,
};

use super::obfuscate::{self, PixelArea};
use super::text::render_label;
use crate::editor::geom::{Point, Rect};
use crate::editor::vector::{visual, Segment, VectorPath, Visual};
use crate::editor::{Color, Document, Shape, ShapeKind};

/// The document's image with all annotations drawn in (what Save and Copy produce).
pub fn render_document(doc: &Document) -> RgbaImage {
    let base = doc.image();
    let (width, height) = base.dimensions();
    let full = PixelArea {
        left: 0,
        top: 0,
        right: i32::try_from(width).unwrap_or(i32::MAX),
        bottom: i32::try_from(height).unwrap_or(i32::MAX),
    };
    // Hidden layers are left out of everything saved or copied.
    let layers = doc
        .shapes()
        .iter()
        .zip(doc.step_numbers())
        .filter(|(shape, _)| shape.layer.visible);
    match compose(base, full, layers) {
        Some(canvas) => image_from_pixmap(canvas),
        // Zero-sized image: nothing to draw on.
        None => base.clone(),
    }
}

/// The color of pixel `(x, y)` of `image` (straight alpha, e.g. from
/// [`render_document`]) as an opaque color: what the pipette picks. `None`
/// outside the image and for a fully transparent pixel.
pub fn color_at(image: &RgbaImage, x: i32, y: i32) -> Option<Color> {
    let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
    let [r, g, b, a] = image.get_pixel_checked(x, y)?.0;
    (a > 0).then_some(Color::rgb(r, g, b))
}

/// What an obfuscation area depends on (see [`obfuscation_inputs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObfuscationInputs {
    /// The area's pixels within the image.
    pub area: PixelArea,
    /// The part of the image composed to compute it: the area plus the
    /// context the effects read.
    pub region: PixelArea,
    /// Visible shapes below the area that reach into `region` (document
    /// indices, bottom to top).
    pub layers: Vec<usize>,
}

/// The pixels an obfuscation area's result depends on, if `shape` is one
/// and covers part of the image. `below` is the number of document shapes
/// beneath it (its z-index; the shape count for one being drawn).
pub fn obfuscation_inputs(
    doc: &Document,
    below: usize,
    shape: &Shape,
) -> Option<ObfuscationInputs> {
    let ShapeKind::Obfuscate { rect } = &shape.kind else {
        return None;
    };
    let (width, height) = doc.image().dimensions();
    let area = PixelArea::from_rect(rect).clamp(width, height)?;
    let mut margin = obfuscate::context_margin(&shape.style.obfuscation) as i32;
    let mut layers = Vec::new();
    // Top to bottom: an obfuscation area below widens the region by the
    // context it reads in turn.
    for (i, s) in doc.shapes().iter().enumerate().take(below).rev() {
        let reach = area.inflate(margin).to_rect();
        // 2 px: the anti-aliasing margin `rasterize_visual` adds as well.
        if !s.layer.visible || s.visual_bounds().inflate(2.0).intersect(&reach).is_none() {
            continue;
        }
        layers.push(i);
        if matches!(s.kind, ShapeKind::Obfuscate { .. }) {
            margin = margin.saturating_add(obfuscate::context_margin(&s.style.obfuscation) as i32);
        }
    }
    layers.reverse();
    let region = area.inflate(margin).clamp(width, height).unwrap_or(area);
    Some(ObfuscationInputs {
        area,
        region,
        layers,
    })
}

/// An obfuscation area as shown on the canvas.
#[derive(Debug, Clone)]
pub struct ObfuscationPatch {
    /// Position and size in image pixels.
    pub area: PixelArea,
    /// The composed region around the area (cut out only when copied, to
    /// save copying large patches twice).
    region: PixelArea,
    canvas: Pixmap,
}

impl ObfuscationPatch {
    /// Copies the area's premultiplied RGBA pixels, row by row, into `out`
    /// (`area.width() × area.height() × 4` bytes; does nothing otherwise).
    pub fn copy_to(&self, out: &mut [u8]) {
        let (area, region) = (self.area, self.region);
        let row_len = area.width() as usize * 4;
        if out.len() != row_len * area.height() as usize {
            return;
        }
        let stride = region.width() as usize * 4;
        let offset =
            (area.top - region.top) as usize * stride + (area.left - region.left) as usize * 4;
        let src = &self.canvas.data()[offset..];
        let threads = obfuscate::thread_count(out.len() / 4, area.height() as usize);
        obfuscate::par_units(out, row_len, threads, |y0, rows| {
            for (i, row) in rows.chunks_exact_mut(row_len).enumerate() {
                row.copy_from_slice(&src[(y0 + i) * stride..][..row_len]);
            }
        });
    }

    /// The area's premultiplied RGBA pixels, row by row.
    pub fn pixels(&self) -> Vec<u8> {
        let mut out = vec![0; self.area.width() as usize * self.area.height() as usize * 4];
        self.copy_to(&mut out);
        out
    }
}

/// Computes what obfuscation shape `shape` shows over the pixels described
/// by `inputs` (exactly what [`render_document`] produces there).
pub fn render_obfuscation(
    doc: &Document,
    inputs: &ObfuscationInputs,
    shape: &Shape,
) -> Option<ObfuscationPatch> {
    let numbers = doc.step_numbers();
    let layers = inputs
        .layers
        .iter()
        .filter_map(|&i| Some((doc.shapes().get(i)?, numbers.get(i).copied().flatten())));
    patch(doc.image(), inputs, layers, shape)
}

/// [`render_obfuscation`] as a self-contained job that can run on another
/// thread: it shares the base image and holds copies of the shapes.
#[derive(Debug, Clone)]
pub struct ObfuscationJob {
    inputs: ObfuscationInputs,
    image: Arc<RgbaImage>,
    /// The shapes of `inputs.layers` with their step numbers.
    layers: Vec<(Shape, Option<usize>)>,
    shape: Shape,
}

impl ObfuscationJob {
    /// Job for `shape`, with `inputs` from [`obfuscation_inputs`] and
    /// `layers` the shapes (and step numbers) of `inputs.layers`.
    pub fn new(
        doc: &Document,
        inputs: ObfuscationInputs,
        layers: Vec<(Shape, Option<usize>)>,
        shape: Shape,
    ) -> Self {
        Self {
            inputs,
            image: doc.shared_image(),
            layers,
            shape,
        }
    }

    /// Computes the patch (the same result as [`render_obfuscation`]).
    pub fn run(&self) -> Option<ObfuscationPatch> {
        let layers = self.layers.iter().map(|(s, n)| (s, *n));
        patch(&self.image, &self.inputs, layers, &self.shape)
    }
}

/// Composes `inputs.region` with `layers` and `shape` on top and cuts out
/// the area.
fn patch<'a>(
    base: &RgbaImage,
    inputs: &ObfuscationInputs,
    layers: impl Iterator<Item = (&'a Shape, Option<usize>)>,
    shape: &'a Shape,
) -> Option<ObfuscationPatch> {
    let canvas = compose(
        base,
        inputs.region,
        layers.chain(std::iter::once((shape, None))),
    )?;
    Some(ObfuscationPatch {
        area: inputs.area,
        region: inputs.region,
        canvas,
    })
}

/// Extra pixels around a region that shape layers cover (see [`compose`]).
const LAYER_PAD: i32 = 8;

/// Composes `region` of `base` with `layers` (shape and step number,
/// bottom to top) drawn or applied on top; `None` if the region is empty.
fn compose<'a>(
    base: &RgbaImage,
    region: PixelArea,
    layers: impl IntoIterator<Item = (&'a Shape, Option<usize>)>,
) -> Option<Pixmap> {
    let mut canvas = pixmap_from_region(base, region)?;
    let (width, height) = (canvas.width(), canvas.height());
    // Shape layers reach a little past the region: rasterizing a path cut
    // right at a pixel changes anti-aliasing there, and the canvas patches
    // must match the export exactly.
    let image = Rect::new(0.0, 0.0, base.width() as f32, base.height() as f32);
    let clip = region.inflate(LAYER_PAD).to_rect().intersect(&image)?;
    let to_region = Point::new(-region.left as f32, -region.top as f32);
    for (shape, number) in layers {
        if let ShapeKind::Obfuscate { rect } = &shape.kind {
            // Whole-pixel offset, so block alignment is unchanged.
            obfuscate::apply(
                canvas.data_mut(),
                width,
                height,
                &rect.translate(to_region),
                &shape.style.obfuscation,
            );
            continue;
        }
        let v = visual(shape, number);
        draw_visual(
            &mut canvas,
            &v,
            &shape.visual_bounds(),
            &clip,
            (region.left, region.top),
        );
    }
    Some(canvas)
}

/// One annotation rasterized on its own, for layered formats (PSD).
#[derive(Debug, Clone)]
pub struct ShapeRaster {
    /// Position of the top-left pixel in the image.
    pub left: i32,
    /// Position of the top-left pixel in the image.
    pub top: i32,
    /// The shape's pixels (straight alpha), cropped to what it covers in the image.
    pub image: RgbaImage,
    /// Opacity to composite it with (not applied to `image`).
    pub opacity: f32,
    /// Composite with a multiply blend (highlighters).
    pub multiply: bool,
}

/// Every shape of `doc` (bottom to top) rasterized on its own; `None` for
/// shapes that cover nothing of the image. Composited in order over the
/// base image with their opacity and blend mode, the visible ones give
/// [`render_document`].
///
/// An obfuscation area becomes an opaque patch of what it shows: the
/// pixels below it (visible shapes only) pixelated or blurred.
pub fn render_shape_layers(doc: &Document) -> Vec<Option<ShapeRaster>> {
    let base = doc.image();
    let image = Rect::new(0.0, 0.0, base.width() as f32, base.height() as f32);
    let numbers = doc.step_numbers();
    doc.shapes()
        .iter()
        .enumerate()
        .map(|(i, shape)| {
            if matches!(shape.kind, ShapeKind::Obfuscate { .. }) {
                let inputs = obfuscation_inputs(doc, i, shape)?;
                let patch = render_obfuscation(doc, &inputs, shape)?;
                let mut pixmap = Pixmap::new(patch.area.width(), patch.area.height())?;
                patch.copy_to(pixmap.data_mut());
                return Some(ShapeRaster {
                    left: patch.area.left,
                    top: patch.area.top,
                    image: image_from_pixmap(pixmap),
                    opacity: 1.0,
                    multiply: false,
                });
            }
            let v = visual(shape, numbers.get(i).copied().flatten());
            let (left, top, layer) = rasterize_visual(&v, &shape.visual_bounds(), &image)?;
            Some(ShapeRaster {
                left,
                top,
                image: image_from_pixmap(layer),
                opacity: v.opacity,
                multiply: v.multiply,
            })
        })
        .collect()
}

/// Draws `v` (image coordinates) into `canvas`, which holds the image
/// pixels from `origin`; only the part inside `clip` is drawn.
fn draw_visual(canvas: &mut Pixmap, v: &Visual, bounds: &Rect, clip: &Rect, origin: (i32, i32)) {
    let Some((lx, ly, layer)) = rasterize_visual(v, bounds, clip) else {
        return;
    };
    let paint = PixmapPaint {
        opacity: v.opacity,
        blend_mode: if v.multiply {
            BlendMode::Multiply
        } else {
            BlendMode::SourceOver
        },
        ..PixmapPaint::default()
    };
    canvas.draw_pixmap(
        lx - origin.0,
        ly - origin.1,
        layer.as_ref(),
        &paint,
        Transform::identity(),
        None,
    );
}

/// Rasterizes `v` (image coordinates) into its own pixmap covering its
/// bounds within `clip`, without its opacity; returns the pixmap's position.
pub fn rasterize_visual(v: &Visual, bounds: &Rect, clip: &Rect) -> Option<(i32, i32, Pixmap)> {
    let label = v.label.as_ref().and_then(render_label);
    let mut area = bounds.inflate(2.0);
    if let Some(l) = &label {
        let r = Rect::new(
            l.x as f32,
            l.y as f32,
            l.pixmap.width() as f32,
            l.pixmap.height() as f32,
        );
        area = area.union(&r);
    }
    // Shapes are clipped to the image (e.g. those left outside by a crop).
    let area = area.intersect(clip)?;
    let (lx, ly) = (area.x.floor() as i32, area.y.floor() as i32);
    let lw = (area.right().ceil() as i32 - lx).max(1) as u32;
    let lh = (area.bottom().ceil() as i32 - ly).max(1) as u32;
    let mut layer = Pixmap::new(lw, lh)?;
    let to_layer = Transform::from_translate(-lx as f32, -ly as f32);

    if let Some((image, rect)) = &v.raster {
        let (w, h) = image.0.dimensions();
        let full = PixelArea {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        if let Some(pixels) = pixmap_from_region(&image.0, full) {
            let (sx, sy) = (rect.width / w as f32, rect.height / h as f32);
            let paint = PixmapPaint {
                // Unscaled at whole pixels: the pixels as they are.
                quality: if sx == 1.0 && sy == 1.0 && rect.x.fract() == 0.0 && rect.y.fract() == 0.0
                {
                    FilterQuality::Nearest
                } else {
                    FilterQuality::Bilinear
                },
                ..PixmapPaint::default()
            };
            let transform =
                Transform::from_row(sx, 0.0, 0.0, sy, rect.x - lx as f32, rect.y - ly as f32);
            layer.draw_pixmap(0, 0, pixels.as_ref(), &paint, transform, None);
        }
    }

    if let Some((path, color)) = &v.fill {
        if let Some(path) = skia_path(path) {
            layer.fill_path(&path, &paint(*color), FillRule::Winding, to_layer, None);
        }
    }
    if let Some((path, color, width)) = &v.stroke {
        if let Some(path) = skia_path(path) {
            let stroke = Stroke {
                width: *width,
                line_cap: if v.round {
                    LineCap::Round
                } else {
                    LineCap::Butt
                },
                line_join: if v.round {
                    LineJoin::Round
                } else {
                    LineJoin::Miter
                },
                ..Stroke::default()
            };
            layer.stroke_path(&path, &paint(*color), &stroke, to_layer, None);
        }
    }
    if let Some(l) = &label {
        layer.draw_pixmap(
            l.x - lx,
            l.y - ly,
            l.pixmap.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
    Some((lx, ly, layer))
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint.anti_alias = true;
    paint
}

/// Converts a vector path; `None` if it is empty or degenerate.
pub fn skia_path(path: &VectorPath) -> Option<tiny_skia::Path> {
    let mut builder = PathBuilder::new();
    for segment in &path.segments {
        match *segment {
            Segment::MoveTo(p) => builder.move_to(p.x, p.y),
            Segment::LineTo(p) => builder.line_to(p.x, p.y),
            Segment::CubicTo(c1, c2, p) => builder.cubic_to(c1.x, c1.y, c2.x, c2.y, p.x, p.y),
            Segment::Close => builder.close(),
        }
    }
    builder.finish()
}

/// Premultiplied pixmap of `region` (inside the image) of a straight-alpha image.
fn pixmap_from_region(image: &RgbaImage, region: PixelArea) -> Option<Pixmap> {
    let region = region.clamp(image.width(), image.height())?;
    let size = IntSize::from_wh(region.width(), region.height())?;
    let stride = image.width() as usize * 4;
    let (left, right) = (region.left as usize * 4, region.right as usize * 4);
    let row_len = right - left;
    let mut data = vec![0u8; row_len * size.height() as usize];
    let threads = obfuscate::thread_count(data.len() / 4, size.height() as usize);
    obfuscate::par_units(&mut data, row_len, threads, |y0, rows| {
        for (i, out) in rows.chunks_exact_mut(row_len).enumerate() {
            out.copy_from_slice(
                &image.as_raw()[(region.top as usize + y0 + i) * stride + left..][..row_len],
            );
            // c × a / 255, rounded to nearest; opaque pixels stay as they are.
            for px in out.chunks_exact_mut(4) {
                let a = u16::from(px[3]);
                if a < 255 {
                    for c in &mut px[..3] {
                        *c = ((u16::from(*c) * a + 127) / 255) as u8;
                    }
                }
            }
        }
    });
    Pixmap::from_vec(data, size)
}

/// Straight-alpha image from a premultiplied pixmap.
fn image_from_pixmap(pixmap: Pixmap) -> RgbaImage {
    let (width, height) = (pixmap.width(), pixmap.height());
    let mut data = pixmap.take();
    // c × 255 / a, rounded to nearest; opaque and fully transparent pixels
    // need no change.
    for px in data.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    // The buffer has exactly width × height pixels.
    RgbaImage::from_raw(width, height, data).unwrap_or_else(|| RgbaImage::new(width, height))
}

#[cfg(test)]
mod tests {
    use chrono::Local;
    use image::Rgba;

    use super::*;
    use crate::editor::geom::Point;
    use crate::editor::{
        Command, DocumentSource, History, ObfuscateMode, Obfuscation, Shape, ShapeKind, Style,
    };

    fn doc_with(kinds: Vec<(ShapeKind, Style)>) -> Document {
        doc_on(
            RgbaImage::from_pixel(100, 60, Rgba([255, 255, 255, 255])),
            kinds,
        )
    }

    fn doc_on(image: RgbaImage, kinds: Vec<(ShapeKind, Style)>) -> Document {
        let mut doc = Document::new(image, DocumentSource::Clipboard, Local::now());
        let mut history = History::default();
        for (kind, style) in kinds {
            let id = doc.allocate_id();
            let index = doc.shapes().len();
            history.execute(
                Command::AddShape {
                    index,
                    shape: Shape::new(id, kind, style),
                },
                &mut doc,
            );
        }
        doc
    }

    #[test]
    fn rectangle_outline_is_drawn_and_interior_untouched() {
        let doc = doc_with(vec![(
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 50.0, 30.0),
            },
            Style::default(), // red, 3 px
        )]);
        let out = render_document(&doc);
        assert_eq!(out.dimensions(), (100, 60));
        assert_eq!(
            out.get_pixel(10, 25).0,
            [0xE5, 0x39, 0x35, 255],
            "on the left edge"
        );
        assert_eq!(out.get_pixel(35, 25).0, [255, 255, 255, 255], "interior");
        assert_eq!(out.get_pixel(90, 50).0, [255, 255, 255, 255], "outside");
    }

    #[test]
    fn highlight_multiplies_with_opacity() {
        let style = Style {
            stroke: Color::YELLOW, // FF EB 3B
            opacity: 0.4,
            ..Style::default()
        };
        let doc = doc_with(vec![(
            ShapeKind::Highlight {
                rect: Rect::new(0.0, 0.0, 100.0, 60.0),
            },
            style,
        )]);
        let px = render_document(&doc).get_pixel(50, 30).0;
        // White × yellow = yellow, mixed 40 % into white.
        assert_eq!(px[0], 255);
        let expected_blue = 255 - (0.4 * f32::from(255u8 - 0x3B)) as i32;
        assert!((i32::from(px[2]) - expected_blue).abs() <= 2, "{px:?}");
    }

    #[test]
    fn hidden_layers_are_not_rasterized() {
        let mut doc = doc_with(vec![(
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 50.0, 30.0),
            },
            Style::default(),
        )]);
        let id = doc.shapes()[0].id;
        let mut hidden = doc.shapes()[0].layer.clone();
        hidden.visible = false;
        History::default().execute(
            Command::ChangeLayer {
                id,
                layer: hidden,
                label: "hide layer",
            },
            &mut doc,
        );
        let out = render_document(&doc);
        assert!(out.pixels().all(|p| p.0 == [255, 255, 255, 255]));
    }

    #[test]
    fn shapes_outside_the_image_are_clipped() {
        let doc = doc_with(vec![(
            ShapeKind::Line {
                from: Point::new(-50.0, -50.0),
                to: Point::new(-10.0, -10.0),
            },
            Style::default(),
        )]);
        let out = render_document(&doc);
        assert!(out.pixels().all(|p| p.0 == [255, 255, 255, 255]));
    }

    #[test]
    fn pipette_picks_the_flattened_color() {
        let image = RgbaImage::from_fn(20, 20, |x, _| match x {
            0..10 => Rgba([10, 20, 30, 255]),
            10..15 => Rgba([200, 100, 50, 128]),
            _ => Rgba([0, 0, 0, 0]),
        });
        let mut doc = doc_on(
            image,
            vec![(
                ShapeKind::Rect {
                    rect: Rect::new(0.0, 0.0, 5.0, 5.0),
                },
                Style {
                    fill: Some(Color::WHITE),
                    ..Style::default()
                },
            )],
        );
        let out = render_document(&doc);
        assert_eq!(color_at(&out, 2, 2), Some(Color::WHITE), "the shape on top");
        assert_eq!(color_at(&out, 7, 12), Some(Color::rgb(10, 20, 30)));
        // Translucent: its color (as exported, after premultiplied rounding), opaque.
        let [r, g, b, a] = out.get_pixel(12, 12).0;
        assert_eq!((r.abs_diff(200) <= 1, g, b, a), (true, 100, 50, 128));
        assert_eq!(color_at(&out, 12, 12), Some(Color::rgb(r, g, b)));
        assert_eq!(color_at(&out, 17, 12), None, "fully transparent");
        for (x, y) in [(-1, 0), (0, -1), (20, 0), (0, 20)] {
            assert_eq!(color_at(&out, x, y), None, "outside ({x}, {y})");
        }
        // Hidden layers are not part of the flattened image.
        let id = doc.shapes()[0].id;
        let mut hidden = doc.shapes()[0].layer.clone();
        hidden.visible = false;
        History::default().execute(
            Command::ChangeLayer {
                id,
                layer: hidden,
                label: "hide layer",
            },
            &mut doc,
        );
        assert_eq!(
            color_at(&render_document(&doc), 2, 2),
            Some(Color::rgb(10, 20, 30))
        );
    }

    /// Black and white 1 px checkerboard: any surviving original pixel shows.
    fn checkerboard(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let v = if (x + y) % 2 == 0 { 0 } else { 255 };
            Rgba([v, v, v, 255])
        })
    }

    fn obfuscation(rect: Rect, mode: ObfuscateMode, strength: u32) -> (ShapeKind, Style) {
        let mut style = Style {
            obfuscation: Obfuscation {
                mode,
                ..Obfuscation::default()
            },
            ..Style::default()
        };
        style.obfuscation.set_strength(strength);
        (ShapeKind::Obfuscate { rect }, style)
    }

    #[test]
    fn shape_layers_composite_to_the_flattened_image() {
        let text = Style {
            fill: Some(Color::WHITE),
            ..Style::default()
        };
        let highlight = Style {
            stroke: Color::YELLOW,
            opacity: 0.4,
            ..Style::default()
        };
        let translucent = Style {
            opacity: 0.5,
            ..Style::default()
        };
        let doc = doc_on(
            checkerboard(100, 60),
            vec![
                (
                    ShapeKind::Rect {
                        rect: Rect::new(5.0, 5.0, 40.0, 30.0),
                    },
                    translucent,
                ),
                (
                    ShapeKind::Highlight {
                        rect: Rect::new(20.0, 20.0, 60.0, 20.0),
                    },
                    highlight,
                ),
                obfuscation(Rect::new(30.0, 10.0, 30.0, 30.0), ObfuscateMode::Blur, 3),
                (
                    ShapeKind::Arrow {
                        from: Point::new(80.0, 50.0),
                        to: Point::new(150.0, 10.0),
                    },
                    Style::default(),
                ),
                (
                    ShapeKind::Text {
                        rect: Rect::new(2.0, 40.0, 60.0, 18.0),
                        text: "Hi".into(),
                        wrap: false,
                    },
                    text,
                ),
            ],
        );
        let layers = render_shape_layers(&doc);
        assert_eq!(layers.len(), 5);
        let arrow = layers[3].as_ref().expect("arrow layer");
        assert!(
            arrow.left + arrow.image.width() as i32 <= 100,
            "cropped to the image"
        );
        let blur = layers[2].as_ref().expect("blur layer");
        assert_eq!(
            (blur.left, blur.top, blur.image.dimensions()),
            (30, 10, (30, 30))
        );
        assert!(blur.image.pixels().all(|p| p.0[3] == 255), "opaque patch");

        let mut canvas = pixmap_from_region(
            doc.image(),
            PixelArea {
                left: 0,
                top: 0,
                right: 100,
                bottom: 60,
            },
        )
        .expect("canvas");
        for layer in layers.iter().flatten() {
            let (w, h) = layer.image.dimensions();
            let area = PixelArea {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
            let pixmap = pixmap_from_region(&layer.image, area).expect("layer pixmap");
            let paint = PixmapPaint {
                opacity: layer.opacity,
                blend_mode: if layer.multiply {
                    BlendMode::Multiply
                } else {
                    BlendMode::SourceOver
                },
                ..PixmapPaint::default()
            };
            canvas.draw_pixmap(
                layer.left,
                layer.top,
                pixmap.as_ref(),
                &paint,
                Transform::identity(),
                None,
            );
        }
        let composed = image_from_pixmap(canvas);
        let flat = render_document(&doc);
        let worst = composed
            .pixels()
            .zip(flat.pixels())
            .flat_map(|(a, b)| a.0.into_iter().zip(b.0).map(|(x, y)| x.abs_diff(y)))
            .max();
        // Straight-alpha round trips of translucent layers may round differently.
        assert!(worst <= Some(2), "max difference {worst:?}");
    }

    #[test]
    fn exported_pixelated_area_contains_no_original_pixels() {
        let doc = doc_on(
            checkerboard(100, 60),
            vec![obfuscation(
                Rect::new(10.0, 10.0, 40.0, 20.0),
                ObfuscateMode::Pixelate,
                4,
            )],
        );
        let out = render_document(&doc);
        for y in 10..30 {
            for x in 10..50 {
                let [r, g, b, a] = out.get_pixel(x, y).0;
                // 4×4 blocks of a 1 px checkerboard average to mid gray.
                assert!(
                    (127..=128).contains(&r) && r == g && g == b && a == 255,
                    "({x}, {y}): {r}"
                );
            }
        }
        assert_eq!(
            out.get_pixel(9, 10).0,
            [255, 255, 255, 255],
            "outside unchanged"
        );
        assert_eq!(out.get_pixel(50, 10).0, [0, 0, 0, 255], "outside unchanged");
    }

    #[test]
    fn obfuscation_hides_shapes_below_but_not_above() {
        let filled = |rect: Rect| {
            let style = Style {
                fill: Some(Color::BLACK),
                stroke: Color::rgba(0, 0, 0, 0),
                ..Style::default()
            };
            (ShapeKind::Rect { rect }, style)
        };
        let doc = doc_with(vec![
            // Below: a black 2 px bar, averaged into its 8 px block.
            filled(Rect::new(0.0, 0.0, 2.0, 8.0)),
            obfuscation(Rect::new(0.0, 0.0, 16.0, 8.0), ObfuscateMode::Pixelate, 8),
            // Above: a black bar that must stay sharp.
            filled(Rect::new(8.0, 0.0, 2.0, 8.0)),
        ]);
        let out = render_document(&doc);
        let gray = 255 - 255 * 2 / 8;
        assert!(
            out.get_pixel(0, 4).0[0].abs_diff(gray as u8) <= 2,
            "{:?}",
            out.get_pixel(0, 4)
        );
        assert!(
            out.get_pixel(5, 4).0[0].abs_diff(gray as u8) <= 2,
            "the block, not the bar"
        );
        assert_eq!(
            out.get_pixel(8, 4).0,
            [0, 0, 0, 255],
            "shape above stays sharp"
        );
        assert_eq!(out.get_pixel(12, 4).0, [255, 255, 255, 255]);
    }

    #[test]
    fn canvas_patch_matches_the_export() {
        let image = RgbaImage::from_fn(100, 60, |x, y| {
            Rgba([(x * 7 % 256) as u8, (y * 11 % 256) as u8, 90, 255])
        });
        let doc = doc_on(
            image,
            vec![
                (
                    ShapeKind::Line {
                        from: Point::new(0.0, 0.0),
                        to: Point::new(100.0, 60.0),
                    },
                    Style::default(),
                ),
                obfuscation(Rect::new(20.0, 10.0, 50.0, 30.0), ObfuscateMode::Blur, 3),
                // Overlaps the blur below it: its region must include the blur's context.
                obfuscation(
                    Rect::new(-5.2, 25.0, 60.0, 50.0),
                    ObfuscateMode::Pixelate,
                    6,
                ),
            ],
        );
        let out = render_document(&doc);
        for (index, shape) in doc
            .shapes()
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s.kind, ShapeKind::Obfuscate { .. }))
        {
            let inputs = obfuscation_inputs(&doc, index, shape).expect("inside the image");
            let patch = render_obfuscation(&doc, &inputs, shape).expect("not empty");
            let numbers = doc.step_numbers();
            let layers = inputs
                .layers
                .iter()
                .map(|&i| (doc.shapes()[i].clone(), numbers[i]))
                .collect();
            let job = ObfuscationJob::new(&doc, inputs.clone(), layers, shape.clone());
            assert_eq!(
                job.run().map(|p| p.pixels()),
                Some(patch.pixels()),
                "background job computes the same"
            );
            let a = patch.area;
            for (i, px) in patch.pixels().chunks_exact(4).enumerate() {
                let (x, y) = (
                    a.left as u32 + i as u32 % a.width(),
                    a.top as u32 + i as u32 / a.width(),
                );
                // Where an area above covers it, the canvas shows that one.
                let covered = doc.shapes()[index + 1..].iter().any(|s| {
                    s.bounds()
                        .contains(Point::new(x as f32 + 0.5, y as f32 + 0.5))
                });
                if covered {
                    continue;
                }
                // Opaque image: premultiplied equals straight alpha. Anti-aliased
                // shapes below may differ by one step: tiny-skia rasterizes a path
                // cut by a smaller layer very slightly differently.
                let expected = out.get_pixel(x, y).0;
                let close = px.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1);
                assert!(close, "shape {index} at ({x}, {y}): {px:?} vs {expected:?}");
            }
        }
    }

    #[test]
    fn obfuscation_outside_the_image_renders_nothing() {
        let doc = doc_on(
            checkerboard(20, 20),
            vec![obfuscation(
                Rect::new(30.0, 30.0, 10.0, 10.0),
                ObfuscateMode::Blur,
                5,
            )],
        );
        assert_eq!(render_document(&doc), checkerboard(20, 20));
        assert!(obfuscation_inputs(&doc, 0, &doc.shapes()[0]).is_none());
    }

    /// The canvas patch of the shape at `index` as (area, pixels).
    fn canvas_patch(doc: &Document, index: usize) -> (PixelArea, Vec<u8>) {
        let shape = &doc.shapes()[index];
        let inputs = obfuscation_inputs(doc, index, shape).expect("inside");
        let patch = render_obfuscation(doc, &inputs, shape).expect("not empty");
        (patch.area, patch.pixels())
    }

    /// Pixel (x, y) of a canvas patch, if it covers it.
    fn patch_pixel((a, p): &(PixelArea, Vec<u8>), x: u32, y: u32) -> Option<[u8; 4]> {
        let (dx, dy) = (x.checked_sub(a.left as u32)?, y.checked_sub(a.top as u32)?);
        (dx < a.width() && dy < a.height()).then(|| {
            let i = ((dy * a.width() + dx) * 4) as usize;
            [p[i], p[i + 1], p[i + 2], p[i + 3]]
        })
    }

    #[test]
    fn rotate_and_flip_recompute_obfuscation_from_the_transformed_image() {
        use crate::editor::ImageTransform as T;
        let image = RgbaImage::from_fn(60, 36, |x, y| {
            Rgba([
                (x * 13 % 256) as u8,
                (y * 29 % 256) as u8,
                ((x * y) % 256) as u8,
                255,
            ])
        });
        let transforms = [
            T::ROTATE_CW,
            T::ROTATE_CCW,
            T::ROTATE_180,
            T::FLIP_HORIZONTAL,
            T::FLIP_VERTICAL,
        ];
        for t in transforms {
            for (mode, strength, tolerance) in
                [(ObfuscateMode::Pixelate, 4, 0), (ObfuscateMode::Blur, 3, 2)]
            {
                // Whole 4 px blocks: transforming the result equals the result on the transformed image.
                let mut doc = doc_on(
                    image.clone(),
                    vec![obfuscation(Rect::new(8.0, 4.0, 40.0, 24.0), mode, strength)],
                );
                let expected = t.apply_image(&render_document(&doc));
                History::default().execute(Command::transform_image(t), &mut doc);
                let out = render_document(&doc);
                let patch = canvas_patch(&doc, 0);
                assert_eq!(out.dimensions(), expected.dimensions());
                for (x, y, px) in out.enumerate_pixels() {
                    let e = expected.get_pixel(x, y).0;
                    let close = px.0.iter().zip(e).all(|(&a, b)| a.abs_diff(b) <= tolerance);
                    assert!(close, "{t:?} {mode:?} at ({x}, {y}): {:?} vs {e:?}", px.0);
                    // The canvas shows the same.
                    if let Some(p) = patch_pixel(&patch, x, y) {
                        assert!(
                            p.iter().zip(px.0).all(|(&a, b)| a.abs_diff(b) <= 1),
                            "{t:?} canvas at ({x}, {y})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn block_grid_follows_the_area_corner_after_a_flip() {
        let values = [0u8, 10, 20, 30, 40, 50];
        let image = RgbaImage::from_fn(6, 1, |x, _| Rgba([values[x as usize], 0, 0, 255]));
        let mut doc = doc_on(
            image,
            vec![obfuscation(
                Rect::new(0.0, 0.0, 6.0, 1.0),
                ObfuscateMode::Pixelate,
                4,
            )],
        );
        let red = |img: &RgbaImage| img.pixels().map(|p| p.0[0]).collect::<Vec<_>>();
        assert_eq!(red(&render_document(&doc)), [15, 15, 15, 15, 45, 45]);
        History::default().execute(
            Command::transform_image(crate::editor::ImageTransform::FLIP_HORIZONTAL),
            &mut doc,
        );
        // Recomputed from the flipped pixels, blocks again from the area's left
        // edge, not the mirrored old result ([45, 45, 15, 15, 15, 15]).
        assert_eq!(red(&render_document(&doc)), [35, 35, 35, 35, 5, 5]);
    }

    /// `cargo test --release --lib bench_flatten_for_pipette -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_flatten_for_pipette() {
        use std::time::Instant;
        let image = RgbaImage::from_fn(3840, 2160, |x, y| {
            Rgba([(x % 251) as u8, (y % 241) as u8, ((x ^ y) % 256) as u8, 255])
        });
        let filled = Style {
            fill: Some(Color::WHITE),
            ..Style::default()
        };
        let doc = doc_on(
            image,
            vec![
                (
                    ShapeKind::Rect {
                        rect: Rect::new(100.0, 100.0, 1200.0, 800.0),
                    },
                    filled.clone(),
                ),
                (
                    ShapeKind::Ellipse {
                        rect: Rect::new(1500.0, 300.0, 900.0, 600.0),
                    },
                    filled,
                ),
                (
                    ShapeKind::Arrow {
                        from: Point::new(200.0, 1800.0),
                        to: Point::new(3000.0, 1200.0),
                    },
                    Style::default(),
                ),
                obfuscation(
                    Rect::new(2500.0, 1200.0, 1000.0, 700.0),
                    ObfuscateMode::Blur,
                    10,
                ),
            ],
        );
        let mut best = f64::MAX;
        for _ in 0..5 {
            let start = Instant::now();
            let _ = render_document(&doc);
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
        }
        println!("flatten 4K with 4 shapes (pipette, once per document state): {best:5.1} ms");
    }

    /// `cargo test --release --lib bench_obfuscation_patch -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_obfuscation_patch() {
        use std::time::Instant;
        let image = RgbaImage::from_fn(3840, 2160, |x, y| {
            Rgba([(x % 251) as u8, (y % 241) as u8, ((x ^ y) % 256) as u8, 255])
        });
        for (name, rect) in [
            ("full 4K", Rect::new(0.0, 0.0, 3840.0, 2160.0)),
            ("1920×1080", Rect::new(500.0, 300.0, 1920.0, 1080.0)),
        ] {
            for (mode, strength) in [
                (ObfuscateMode::Pixelate, 12),
                (ObfuscateMode::Blur, 10),
                (ObfuscateMode::Blur, 50),
            ] {
                let doc = doc_on(image.clone(), vec![obfuscation(rect, mode, strength)]);
                let shape = doc.shapes()[0].clone();
                let (mut snapshot, mut run) = (f64::MAX, f64::MAX);
                for _ in 0..5 {
                    let start = Instant::now();
                    let inputs = obfuscation_inputs(&doc, 0, &shape).expect("inside");
                    let job = ObfuscationJob::new(&doc, inputs, Vec::new(), shape.clone());
                    let t = start.elapsed();
                    let _ = job.run();
                    snapshot = snapshot.min(t.as_secs_f64() * 1000.0);
                    run = run.min((start.elapsed() - t).as_secs_f64() * 1000.0);
                }
                println!("{name:<10} {mode:?} {strength:>2}: snapshot (UI thread) {snapshot:5.1} ms, job (worker) {run:5.1} ms");
            }
        }
    }
}
