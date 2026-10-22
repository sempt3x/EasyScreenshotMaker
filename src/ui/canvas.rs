//! The canvas: the active document's image with its annotations, its zoom
//! and scroll position, and the pointer input it forwards to the editor.
//!
//! At 100 % one image pixel maps to one physical screen pixel. The image
//! is centered when it is smaller than the view and scrolls when larger;
//! Ctrl+wheel zooms around the pointer and the middle button pans.
//!
//! What a shape looks like is cached per tab ([`CanvasCache`]) and only
//! rebuilt when the shape changes, so dragging one shape re-tessellates
//! one shape. Opaque shapes are drawn as vector meshes (sharp at any zoom);
//! translucent ones are rasterized like on export, as egui cannot apply an
//! opacity to a group of overlapping triangles. The meshes get a feathered
//! edge one physical pixel wide (as egui does for its own shapes), so they
//! are smooth without multisampling, whose buffers would cost a lot of
//! memory for the desktop-sized overlay.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, FontId, Mesh, Pos2, Rect, Sense, Shape as EguiShape,
    Stroke, StrokeKind, Vec2,
};
use image::RgbaImage;
use lyon_tessellation::path::Path as LyonPath;
use lyon_tessellation::{
    BuffersBuilder, FillOptions, FillRule, FillTessellator, FillVertex, LineCap, LineJoin,
    StrokeOptions, StrokeTessellator, StrokeVertex, VertexBuffers,
};

use super::patches::{Patches, PixelKey, ShownPatch, Slot};
use super::textures::{self, TiledImage};
use super::theme::{self, ACCENT};
use crate::editor::geom::{Point, Rect as ImageRect};
use crate::editor::vector::{visual, Segment, VectorPath, Visual};
use crate::editor::{Cursor, Editor, LayerImage, Shape, ShapeKind};
use crate::render::{rasterize_visual, render_label};

/// Space around the image inside the canvas (points).
pub const MARGIN: f32 = 16.0;
/// Hit tolerance for clicks on shapes, in points on screen.
const HIT_TOLERANCE: f32 = 5.0;

/// Zoom and scroll position of a tab's canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// Zoom level (1 = 100 %: one image pixel per physical pixel).
    pub zoom: f32,
    /// Scroll offset of the content (points, ≤ 0).
    pub x: f32,
    pub y: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            x: 0.0,
            y: 0.0,
        }
    }
}

/// A view change that needs the canvas size (applied when it is drawn).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ViewRequest {
    /// Fit the image if it is larger than the view, else 100 %; scrolled to the start.
    Reset,
    /// Keep the zoom and center the image (after rotating it).
    Center,
    /// Zoom to `level` keeping the point at `anchor` (relative to the
    /// canvas' top-left corner; `None`: its center) fixed.
    Zoom { level: f32, anchor: Option<Vec2> },
    /// Zoom to fit the whole image.
    Fit,
}

/// Where the image is on the canvas.
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    /// The canvas area on screen.
    pub rect: Rect,
    /// Image size in pixels.
    pub image: Vec2,
    /// Physical pixels per point.
    pub ppp: f32,
}

impl Geometry {
    /// Points per image pixel at `zoom`.
    pub fn scale(&self, zoom: f32) -> f32 {
        zoom / self.ppp
    }

    fn image_size(&self, zoom: f32) -> Vec2 {
        self.image * self.scale(zoom)
    }

    fn content_size(&self, zoom: f32) -> Vec2 {
        self.rect
            .size()
            .max(self.image_size(zoom) + Vec2::splat(2.0 * MARGIN))
    }

    /// The image's offset within the scrolled content (centered when small).
    fn image_offset(&self, zoom: f32) -> Vec2 {
        ((self.content_size(zoom) - self.image_size(zoom)) / 2.0).max(Vec2::splat(MARGIN))
    }

    /// `view` with its scroll position clamped to the content.
    pub fn clamped(&self, mut view: View) -> View {
        let min = (self.rect.size() - self.content_size(view.zoom)).min(Vec2::ZERO);
        view.x = view.x.clamp(min.x, 0.0);
        view.y = view.y.clamp(min.y, 0.0);
        view
    }

    /// Screen position of the image's top-left corner.
    pub fn origin(&self, view: &View) -> Pos2 {
        self.rect.min + vec2(view.x, view.y) + self.image_offset(view.zoom)
    }

    /// The image area on screen.
    pub fn image_rect(&self, view: &View) -> Rect {
        Rect::from_min_size(self.origin(view), self.image_size(view.zoom))
    }

    /// Image pixel position of screen point `p`.
    pub fn image_point(&self, view: &View, p: Pos2) -> Point {
        let v = (p - self.origin(view)) / self.scale(view.zoom);
        Point::new(v.x, v.y)
    }

    /// Screen position of image point `p`.
    pub fn screen_point(&self, view: &View, p: Point) -> Pos2 {
        self.origin(view) + vec2(p.x, p.y) * self.scale(view.zoom)
    }

    /// Zoom that fits the whole image into the view (never above 100 %).
    pub fn fit_zoom(&self) -> f32 {
        if self.image.x <= 0.0 || self.image.y <= 0.0 {
            return 1.0;
        }
        let room = self.rect.size() - Vec2::splat(2.0 * MARGIN);
        let fit = (room / (self.image / self.ppp)).min_elem();
        fit.clamp(0.01, 1.0)
    }

    /// `view` after `request`.
    pub fn apply(&self, view: View, request: ViewRequest) -> View {
        match request {
            ViewRequest::Reset => self.clamped(View {
                zoom: self.fit_zoom(),
                x: 0.0,
                y: 0.0,
            }),
            ViewRequest::Fit => self.zoom_at(view, self.fit_zoom(), self.rect.size() / 2.0),
            ViewRequest::Center => {
                let center = self.rect.size() / 2.0
                    - self.image_offset(view.zoom)
                    - self.image_size(view.zoom) / 2.0;
                self.clamped(View {
                    x: center.x,
                    y: center.y,
                    ..view
                })
            }
            ViewRequest::Zoom { level, anchor } => {
                self.zoom_at(view, level, anchor.unwrap_or(self.rect.size() / 2.0))
            }
        }
    }

    /// Zooms to `level` keeping the image point at `anchor` (relative to
    /// the canvas' top-left corner) where it is.
    fn zoom_at(&self, view: View, level: f32, anchor: Vec2) -> View {
        // The anchored image point, in points at zoom 1.
        let fixed = (anchor - vec2(view.x, view.y) - self.image_offset(view.zoom)) / view.zoom;
        let scroll = anchor - self.image_offset(level) - fixed * level;
        self.clamped(View {
            zoom: level,
            x: scroll.x,
            y: scroll.y,
        })
    }

    /// The tolerance for hitting shapes, in image pixels.
    pub fn tolerance(&self, view: &View) -> f32 {
        HIT_TOLERANCE / self.scale(view.zoom)
    }
}

/// Inputs of one cached shape.
#[derive(Debug, Clone, PartialEq)]
struct RowKey {
    shape: Shape,
    step_number: Option<usize>,
    /// Text hidden (shown by the inline editor instead).
    hide_text: bool,
    /// Obfuscation areas: what their pixels depend on, and the version of
    /// the patch shown.
    pixels: Option<PixelKey>,
    patch_version: Option<u64>,
}

/// What a shape draws.
enum Item {
    /// Fill and stroke paths, tessellated (lazily) for a zoom range.
    Vector {
        fill: Option<(LyonPath, Color32)>,
        stroke: Option<(LyonPath, Color32, f32, bool)>,
        /// Tessellation and the zoom bucket it was made for.
        mesh: Option<(f32, Arc<Feathered>)>,
    },
    /// Pixels over an image rectangle (text, image layers, patches,
    /// translucent shapes); `tint` carries the shape's opacity.
    Texture {
        image: TiledImage,
        rect: Rect,
        tint: Color32,
    },
}

struct Row {
    key: RowKey,
    items: Vec<Item>,
}

/// What the canvas draws for one document, rebuilt only where it changed.
pub struct CanvasCache {
    /// The document (tab) id, which keys its obfuscation patches.
    doc: u64,
    rows: Vec<Row>,
    preview: Option<Row>,
    /// Textures of image layers, by pixel buffer: moving a layer must not
    /// upload its pixels again.
    layer_images: Vec<(Weak<RgbaImage>, TiledImage)>,
    /// The image area (translucent shapes are rasterized within it).
    image: ImageRect,
    /// The document changed since the rows were built.
    pub dirty: bool,
}

impl CanvasCache {
    /// An empty cache for document `doc`.
    pub fn new(doc: u64) -> Self {
        Self {
            doc,
            rows: Vec::new(),
            preview: None,
            layer_images: Vec::new(),
            image: ImageRect::new(0.0, 0.0, 0.0, 0.0),
            dirty: true,
        }
    }

    /// Rebuilds the rows of shapes that changed.
    pub fn sync(&mut self, ctx: &egui::Context, editor: &Editor, patches: &Patches) {
        self.dirty = false;
        let doc = editor.document();
        self.image = ImageRect::new(0.0, 0.0, doc.width() as f32, doc.height() as f32);
        let numbers = doc.step_numbers();
        let editing = editor.editing_text().map(|s| s.id);
        // Hidden layers get no row.
        let shapes: Vec<_> = doc
            .shapes()
            .iter()
            .zip(numbers.iter().copied())
            .enumerate()
            .filter(|(_, (shape, _))| shape.layer.visible)
            .collect();
        self.rows.truncate(shapes.len());
        // Rows are compared by position: a change only rebuilds its row, an
        // insert or delete rebuilds the rows after it.
        for (row, (index, (shape, number))) in shapes.into_iter().enumerate() {
            let hide_text = editing == Some(shape.id);
            // `index` (document index, hidden shapes included) is the number
            // of shapes below this one.
            let pixels = PixelKey::new(doc, index, shape, &numbers);
            let patch = pixels
                .as_ref()
                .and_then(|p| patches.get(Slot::Shape(self.doc, shape.id), doc, shape, p));
            let key = RowKey {
                shape: shape.clone(),
                step_number: number,
                hide_text,
                patch_version: patch.as_ref().map(|p| p.version),
                pixels,
            };
            if self.rows.get(row).is_some_and(|r| r.key == key) {
                continue;
            }
            let items = self.items(ctx, &key, patch);
            let built = Row { key, items };
            if row < self.rows.len() {
                self.rows[row] = built;
            } else {
                self.rows.push(built);
            }
        }

        // The shape being drawn, on top of everything.
        self.preview = editor.preview().map(|shape| {
            let pixels = PixelKey::new(doc, doc.shapes().len(), shape, &numbers);
            let patch = pixels
                .as_ref()
                .and_then(|p| patches.get(Slot::Preview(self.doc), doc, shape, p));
            let key = RowKey {
                shape: shape.clone(),
                step_number: Some(doc.next_step_number()),
                hide_text: false,
                patch_version: patch.as_ref().map(|p| p.version),
                pixels,
            };
            let items = self.items(ctx, &key, patch);
            Row { key, items }
        });

        // Patches of deleted, hidden or finished shapes are not needed anymore
        // (other tabs keep theirs).
        let drawing = editor.preview().is_some();
        let this = self.doc;
        patches.retain(|slot| match slot {
            Slot::Shape(d, id) if d == this => doc.shape(id).is_some_and(|s| s.layer.visible),
            Slot::Preview(d) if d == this => drawing,
            _ => true,
        });
        self.layer_images
            .retain(|(weak, _)| weak.strong_count() > 0);
    }

    /// The items a shape draws.
    fn items(&mut self, ctx: &egui::Context, key: &RowKey, patch: Option<ShownPatch>) -> Vec<Item> {
        let shape = &key.shape;
        if matches!(shape.kind, ShapeKind::Obfuscate { .. }) {
            return obfuscation_items(key, patch);
        }
        let mut v = visual(shape, key.step_number);
        if key.hide_text {
            v.label = None;
        }
        if v.opacity < 1.0 {
            return translucent_items(ctx, &v, shape, &self.image);
        }
        let mut items = Vec::new();
        if let Some((image, rect)) = &v.raster {
            items.push(Item::Texture {
                image: self.layer_texture(ctx, image),
                rect: to_rect(rect),
                tint: Color32::WHITE,
            });
        }
        let fill = v
            .fill
            .as_ref()
            .map(|(path, color)| (lyon_path(path), theme::to_egui(*color)));
        let stroke = v
            .stroke
            .as_ref()
            .map(|(path, color, width)| (lyon_path(path), theme::to_egui(*color), *width, v.round));
        if fill.is_some() || stroke.is_some() {
            items.push(Item::Vector {
                fill,
                stroke,
                mesh: None,
            });
        }
        if let Some(raster) = v.label.as_ref().and_then(render_label) {
            let (w, h) = (raster.pixmap.width(), raster.pixmap.height());
            items.push(Item::Texture {
                image: TiledImage::from_premultiplied(
                    ctx,
                    "label",
                    w,
                    h,
                    raster.pixmap.data(),
                    textures::SMOOTH,
                ),
                rect: Rect::from_min_size(
                    pos2(raster.x as f32, raster.y as f32),
                    vec2(w as f32, h as f32),
                ),
                tint: Color32::WHITE,
            });
        }
        items
    }

    /// The texture of an image layer's pixels (uploaded once while they exist).
    fn layer_texture(&mut self, ctx: &egui::Context, image: &LayerImage) -> TiledImage {
        if let Some((_, shown)) = self
            .layer_images
            .iter()
            .find(|(weak, _)| weak.as_ptr() == Arc::as_ptr(&image.0))
        {
            return shown.clone();
        }
        let shown = TiledImage::new(ctx, "layer-image", &image.0, textures::PIXELATED);
        self.layer_images
            .push((Arc::downgrade(&image.0), shown.clone()));
        shown
    }

    /// Paints the shapes (image coordinates → screen via `origin` and
    /// `scale`), clipped by the painter.
    pub fn paint(&mut self, painter: &egui::Painter, origin: Pos2, scale: f32, zoom: f32) {
        // Coarser zoom steps than every frame: re-tessellate only when the
        // zoom crosses a power of two.
        let bucket = zoom.max(1.0).log2().ceil().exp2();
        let rows = self.rows.iter_mut().chain(self.preview.as_mut());
        for row in rows {
            for item in &mut row.items {
                paint_item(painter, item, origin, scale, bucket);
            }
        }
    }
}

/// The patch of an obfuscation area, stretched over the area while a newer
/// one is computed (nothing if the area lies outside the image or no patch
/// is ready yet).
fn obfuscation_items(key: &RowKey, patch: Option<ShownPatch>) -> Vec<Item> {
    let (Some(pixels), Some(image)) = (key.pixels.as_ref(), patch.and_then(|p| p.texture)) else {
        return Vec::new();
    };
    let area = pixels.inputs.area;
    let rect = Rect::from_min_size(
        pos2(area.left as f32, area.top as f32),
        vec2(area.width() as f32, area.height() as f32),
    );
    vec![Item::Texture {
        image,
        rect,
        tint: Color32::WHITE,
    }]
}

/// A translucent shape, rasterized at image resolution like on export (so
/// overlapping parts of it do not add up), within the image area `image`.
fn translucent_items(
    ctx: &egui::Context,
    v: &Visual,
    shape: &Shape,
    image: &ImageRect,
) -> Vec<Item> {
    let Some((x, y, pixmap)) = rasterize_visual(v, &shape.visual_bounds(), image) else {
        return Vec::new();
    };
    let (w, h) = (pixmap.width(), pixmap.height());
    let alpha = (v.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    vec![Item::Texture {
        image: TiledImage::from_premultiplied(
            ctx,
            "translucent-shape",
            w,
            h,
            pixmap.data(),
            textures::SMOOTH,
        ),
        rect: Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32)),
        tint: Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha),
    }]
}

fn paint_item(painter: &egui::Painter, item: &mut Item, origin: Pos2, scale: f32, bucket: f32) {
    match item {
        Item::Texture { image, rect, tint } => {
            let screen =
                Rect::from_min_size(origin + rect.min.to_vec2() * scale, rect.size() * scale);
            image.paint_stretched(painter, screen, *tint);
        }
        Item::Vector { fill, stroke, mesh } => {
            if mesh.as_ref().is_none_or(|(b, _)| *b != bucket) {
                *mesh = Some((
                    bucket,
                    Arc::new(tessellate(fill.as_ref(), stroke.as_ref(), bucket)),
                ));
            }
            let Some((_, feathered)) = mesh else {
                return;
            };
            let mut shown = Mesh::clone(&feathered.mesh);
            for vertex in &mut shown.vertices {
                vertex.pos = origin + vertex.pos.to_vec2() * scale;
            }
            // The fringe one physical pixel wide, whatever the zoom, centered
            // on the outline (as egui does), so the shape keeps its size.
            let half = 0.5 / painter.ctx().pixels_per_point();
            for &(index, normal) in &feathered.inner {
                shown.vertices[index as usize].pos -= normal * half;
            }
            for &(index, normal) in &feathered.outer {
                shown.vertices[index as usize].pos += normal * half;
            }
            painter.add(EguiShape::mesh(shown));
        }
    }
}

/// A tessellated shape with a feathered edge: the outline's vertices
/// (`inner`) and their transparent copies (`outer`), with the outward
/// direction in which they are moved apart by one physical pixel when painted.
struct Feathered {
    mesh: Mesh,
    inner: Vec<(u32, Vec2)>,
    outer: Vec<(u32, Vec2)>,
}

/// Fill and stroke as triangles in image coordinates, fine enough for a
/// zoom up to `bucket`.
fn tessellate(
    fill: Option<&(LyonPath, Color32)>,
    stroke: Option<&(LyonPath, Color32, f32, bool)>,
    bucket: f32,
) -> Feathered {
    let tolerance = 0.15 / bucket;
    let mut mesh = Mesh::default();
    let mut inner = Vec::new();
    let mut outer = Vec::new();
    let mut append = |buffers: VertexBuffers<[f32; 2], u32>, color: Color32| {
        let base = mesh.vertices.len() as u32;
        for [x, y] in buffers.vertices {
            mesh.colored_vertex(pos2(x, y), color);
        }
        let first = mesh.indices.len();
        mesh.indices
            .extend(buffers.indices.into_iter().map(|i| i + base));
        add_fringe(&mut mesh, &mut inner, &mut outer, first);
    };
    if let Some((path, color)) = fill {
        let mut buffers = VertexBuffers::new();
        // Non-zero like the export renderer (tiny-skia `FillRule::Winding`).
        let options = FillOptions::tolerance(tolerance).with_fill_rule(FillRule::NonZero);
        let result = FillTessellator::new().tessellate_path(
            path,
            &options,
            &mut BuffersBuilder::new(&mut buffers, |v: FillVertex| v.position().to_array()),
        );
        if result.is_ok() {
            append(buffers, *color);
        }
    }
    if let Some((path, color, width, round)) = stroke {
        let mut buffers = VertexBuffers::new();
        let (cap, join) = if *round {
            (LineCap::Round, LineJoin::Round)
        } else {
            (LineCap::Butt, LineJoin::Miter)
        };
        let options = StrokeOptions::tolerance(tolerance)
            .with_line_width(*width)
            .with_line_cap(cap)
            .with_line_join(join);
        let result = StrokeTessellator::new().tessellate_path(
            path,
            &options,
            &mut BuffersBuilder::new(&mut buffers, |v: StrokeVertex| v.position().to_array()),
        );
        if result.is_ok() {
            append(buffers, *color);
        }
    }
    Feathered { mesh, inner, outer }
}

/// Adds a fringe along the outline of the triangles from index `first` on:
/// for every edge that only one triangle has, a strip from the edge (its
/// color) to a transparent copy of it, moved outwards when painted.
fn add_fringe(
    mesh: &mut Mesh,
    inner: &mut Vec<(u32, Vec2)>,
    outer: &mut Vec<(u32, Vec2)>,
    first: usize,
) {
    // Edge (lower, higher index) -> how many triangles have it, and the
    // third vertex of the last one.
    let mut edges: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    for triangle in mesh.indices[first..].chunks_exact(3) {
        for k in 0..3 {
            let (a, b, c) = (triangle[k], triangle[(k + 1) % 3], triangle[(k + 2) % 3]);
            let entry = edges.entry((a.min(b), a.max(b))).or_insert((0, c));
            entry.0 += 1;
            entry.1 = c;
        }
    }
    let pos = |i: u32| mesh.vertices[i as usize].pos;
    // Outline edges with their outward normals, summed per vertex.
    let mut boundary = Vec::new();
    let mut normals: HashMap<u32, Vec2> = HashMap::new();
    for (&(a, b), &(count, c)) in &edges {
        if count != 1 {
            continue;
        }
        let (pa, pb) = (pos(a), pos(b));
        let mut normal = vec2(pb.y - pa.y, pa.x - pb.x).normalized();
        if !normal.is_finite() {
            continue;
        }
        if normal.dot(pos(c) - pa) > 0.0 {
            normal = -normal;
        }
        boundary.push((a, b));
        *normals.entry(a).or_insert(Vec2::ZERO) += normal;
        *normals.entry(b).or_insert(Vec2::ZERO) += normal;
    }
    let mut copies: HashMap<u32, u32> = HashMap::with_capacity(normals.len());
    for (&vertex, &sum) in &normals {
        let normal = sum.normalized();
        if !normal.is_finite() {
            continue;
        }
        let copy = mesh.vertices.len() as u32;
        let at = mesh.vertices[vertex as usize].pos;
        mesh.colored_vertex(at, Color32::TRANSPARENT);
        inner.push((vertex, normal));
        outer.push((copy, normal));
        copies.insert(vertex, copy);
    }
    for (a, b) in boundary {
        let (Some(&a2), Some(&b2)) = (copies.get(&a), copies.get(&b)) else {
            continue;
        };
        mesh.indices.extend([a, b, b2, a, b2, a2]);
    }
}

/// A vector path as a lyon path.
fn lyon_path(path: &VectorPath) -> LyonPath {
    let point = |p: Point| lyon_tessellation::math::point(p.x, p.y);
    let mut builder = LyonPath::builder();
    let mut open = false;
    for segment in &path.segments {
        match *segment {
            Segment::MoveTo(p) => {
                if open {
                    builder.end(false);
                }
                builder.begin(point(p));
                open = true;
            }
            Segment::LineTo(p) => {
                if open {
                    builder.line_to(point(p));
                }
            }
            Segment::CubicTo(c1, c2, p) => {
                if open {
                    builder.cubic_bezier_to(point(c1), point(c2), point(p));
                }
            }
            Segment::Close => {
                if open {
                    builder.end(true);
                    open = false;
                }
            }
        }
    }
    if open {
        builder.end(false);
    }
    builder.build()
}

fn to_rect(r: &ImageRect) -> Rect {
    Rect::from_min_size(pos2(r.x, r.y), vec2(r.width, r.height))
}

/// The selection decorations of the canvas, in image coordinates.
pub struct Decorations {
    /// Bounds of the selected shapes; dashed for obfuscation areas (their
    /// content must stay visible).
    pub outlines: Vec<(ImageRect, bool)>,
    /// Resize handles.
    pub handles: Vec<Point>,
    /// Pending crop rectangle.
    pub crop: Option<ImageRect>,
}

impl Decorations {
    /// What `editor` shows around its selection.
    pub fn of(editor: &Editor) -> Self {
        let doc = editor.document();
        let selected = editor
            .selection()
            .iter()
            .filter_map(|&id| doc.shape(id))
            .filter(|s| {
                s.layer.visible
                    && !matches!(s.kind, ShapeKind::Line { .. } | ShapeKind::Arrow { .. })
            });
        // The area being drawn is outlined too, as its content is no help to see its extent.
        let drawn = editor
            .preview()
            .filter(|s| matches!(s.kind, ShapeKind::Obfuscate { .. }));
        let outlines = selected
            .chain(drawn)
            // Around the stroke, so the outline does not cover the shape.
            .map(|s| {
                (
                    s.visual_bounds(),
                    matches!(s.kind, ShapeKind::Obfuscate { .. }),
                )
            })
            .collect();
        Self {
            outlines,
            handles: editor.handles().into_iter().map(|(_, p)| p).collect(),
            crop: editor.crop_rect(),
        }
    }

    /// Paints the decorations over the canvas (constant size on screen).
    pub fn paint(&self, painter: &egui::Painter, geometry: &Geometry, view: &View) {
        let screen = |r: &ImageRect| {
            Rect::from_min_max(
                geometry.screen_point(view, Point::new(r.x, r.y)),
                geometry.screen_point(view, Point::new(r.right(), r.bottom())),
            )
        };
        if let Some(crop) = &self.crop {
            paint_crop(painter, geometry.image_rect(view), screen(crop), crop);
        }
        for (bounds, dashed) in &self.outlines {
            let rect = screen(bounds).expand(1.0);
            if *dashed {
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.0, Color32::WHITE),
                    StrokeKind::Middle,
                );
                paint_dashed(painter, rect);
            } else {
                painter.rect_stroke(rect, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Middle);
            }
        }
        for p in &self.handles {
            let rect = Rect::from_center_size(geometry.screen_point(view, *p), Vec2::splat(8.0));
            painter.rect_filled(rect, 0.0, Color32::WHITE);
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
        }
    }
}

/// Dims the image outside the crop rectangle and labels its size.
fn paint_crop(painter: &egui::Painter, image: Rect, crop: Rect, area: &ImageRect) {
    let dim = theme::DIM;
    let clipped = painter.with_clip_rect(painter.clip_rect().intersect(image));
    for part in [
        Rect::from_min_max(image.min, pos2(image.max.x, crop.min.y)),
        Rect::from_min_max(pos2(image.min.x, crop.max.y), image.max),
        Rect::from_min_max(pos2(image.min.x, crop.min.y), pos2(crop.min.x, crop.max.y)),
        Rect::from_min_max(pos2(crop.max.x, crop.min.y), pos2(image.max.x, crop.max.y)),
    ] {
        if part.is_positive() {
            clipped.rect_filled(part, 0.0, dim);
        }
    }
    clipped.rect_stroke(
        crop,
        0.0,
        Stroke::new(1.0, Color32::WHITE),
        StrokeKind::Middle,
    );
    // Same whole-pixel snapping as the crop itself.
    let w = area.right().ceil() - area.x.floor();
    let h = area.bottom().ceil() - area.y.floor();
    let text = format!("{w} × {h} – Enter to apply, Esc to cancel");
    let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), Color32::WHITE);
    let size = galley.size() + vec2(12.0, 6.0);
    // Above the crop rectangle, inside it if there is no room above.
    let above = crop.min.y - size.y - 4.0;
    let y = if above >= image.min.y {
        above
    } else {
        crop.min.y + 4.0
    };
    let label = Rect::from_min_size(pos2(crop.min.x, y), size);
    painter.rect_filled(label, 3.0, theme::LABEL_BG);
    painter.galley(label.min + vec2(6.0, 3.0), galley, Color32::WHITE);
}

/// A 1 px dashed accent outline (over the white line already drawn).
fn paint_dashed(painter: &egui::Painter, rect: Rect) {
    let (dash, period) = (5.0, 9.0);
    let stroke = Stroke::new(1.0, ACCENT);
    let mut segments = Vec::new();
    let mut x = rect.min.x;
    while x < rect.max.x {
        let end = (x + dash).min(rect.max.x);
        segments.push([pos2(x, rect.min.y), pos2(end, rect.min.y)]);
        segments.push([pos2(x, rect.max.y), pos2(end, rect.max.y)]);
        x += period;
    }
    let mut y = rect.min.y;
    while y < rect.max.y {
        let end = (y + dash).min(rect.max.y);
        segments.push([pos2(rect.min.x, y), pos2(rect.min.x, end)]);
        segments.push([pos2(rect.max.x, y), pos2(rect.max.x, end)]);
        y += period;
    }
    for segment in segments {
        painter.line_segment(segment, stroke);
    }
}

/// Paints the image with its page shadow and white backdrop (which keeps
/// transparent pixels readable).
pub fn paint_image(painter: &egui::Painter, image: &TiledImage, rect: Rect, scale: f32) {
    let shadow = egui::epaint::Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(77),
    };
    painter.add(shadow.as_shape(rect, 0.0));
    painter.rect_filled(rect, 0.0, Color32::WHITE);
    image.paint(painter, rect.min, scale, Color32::WHITE);
}

/// The egui cursor for an editor cursor.
pub fn cursor_icon(cursor: Cursor) -> CursorIcon {
    match cursor {
        Cursor::Default => CursorIcon::Default,
        Cursor::Crosshair => CursorIcon::Crosshair,
        Cursor::Move => CursorIcon::Move,
        Cursor::ResizeNwse => CursorIcon::ResizeNwSe,
        Cursor::ResizeNesw => CursorIcon::ResizeNeSw,
        Cursor::ResizeNs => CursorIcon::ResizeVertical,
        Cursor::ResizeEw => CursorIcon::ResizeHorizontal,
    }
}

/// Thin scroll bars along the right and bottom edge; dragging them
/// scrolls. Returns the view after a drag.
pub fn scroll_bars(ui: &mut egui::Ui, geometry: &Geometry, view: View) -> View {
    let content = geometry.content_size(view.zoom);
    let visible = geometry.rect.size();
    let mut view = view;
    let color = ui
        .visuals()
        .widgets
        .inactive
        .fg_stroke
        .color
        .gamma_multiply(0.5);
    let thickness = 6.0;
    for vertical in [false, true] {
        let (len, total, offset) = if vertical {
            (visible.y, content.y, -view.y)
        } else {
            (visible.x, content.x, -view.x)
        };
        if total <= len + 0.5 {
            continue;
        }
        let track = if vertical {
            Rect::from_min_max(
                pos2(geometry.rect.max.x - thickness - 2.0, geometry.rect.min.y),
                pos2(
                    geometry.rect.max.x - 2.0,
                    geometry.rect.max.y - thickness - 2.0,
                ),
            )
        } else {
            Rect::from_min_max(
                pos2(geometry.rect.min.x, geometry.rect.max.y - thickness - 2.0),
                pos2(
                    geometry.rect.max.x - thickness - 2.0,
                    geometry.rect.max.y - 2.0,
                ),
            )
        };
        let track_len = if vertical {
            track.height()
        } else {
            track.width()
        };
        let thumb_len = (track_len * len / total).max(20.0);
        let thumb_pos = (track_len - thumb_len) * offset / (total - len);
        let thumb = if vertical {
            Rect::from_min_size(
                pos2(track.min.x, track.min.y + thumb_pos),
                vec2(thickness, thumb_len),
            )
        } else {
            Rect::from_min_size(
                pos2(track.min.x + thumb_pos, track.min.y),
                vec2(thumb_len, thickness),
            )
        };
        let id = ui.scope_id().with(("scroll-bar", vertical));
        let response = ui.interact(thumb, id, Sense::drag());
        let fill = if response.hovered() || response.dragged() {
            color.gamma_multiply(1.6)
        } else {
            color
        };
        ui.painter().rect_filled(thumb, thickness / 2.0, fill);
        if response.dragged() {
            let delta = response.drag_delta();
            let moved = if vertical { delta.y } else { delta.x };
            let per_point = (total - len) / (track_len - thumb_len).max(1.0);
            if vertical {
                view.y -= moved * per_point;
            } else {
                view.x -= moved * per_point;
            }
            view = geometry.clamped(view);
        }
    }
    view
}

/// Scrolls `view` by `delta` points (wheel, panning).
pub fn scroll_by(geometry: &Geometry, view: View, delta: Vec2) -> View {
    geometry.clamped(View {
        x: view.x + delta.x,
        y: view.y + delta.y,
        ..view
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(w: f32, h: f32, image: (f32, f32)) -> Geometry {
        Geometry {
            rect: Rect::from_min_size(pos2(100.0, 50.0), vec2(w, h)),
            image: vec2(image.0, image.1),
            ppp: 1.0,
        }
    }

    #[test]
    fn small_images_are_centered_and_large_ones_fitted() {
        let g = geometry(800.0, 600.0, (200.0, 100.0));
        let view = g.apply(View::default(), ViewRequest::Reset);
        assert_eq!(view.zoom, 1.0, "never above 100 %");
        assert_eq!(g.origin(&view), pos2(100.0 + 300.0, 50.0 + 250.0));

        let g = geometry(800.0, 600.0, (3200.0, 1000.0));
        let view = g.apply(View::default(), ViewRequest::Reset);
        assert!((view.zoom - (800.0 - 2.0 * MARGIN) / 3200.0).abs() < 1e-6);
        assert_eq!(g.origin(&view).x, 100.0 + MARGIN);
    }

    #[test]
    fn zooming_keeps_the_anchored_point() {
        let g = geometry(800.0, 600.0, (2000.0, 2000.0));
        let view = View {
            zoom: 1.0,
            x: -500.0,
            y: -400.0,
        };
        let anchor = vec2(300.0, 200.0);
        let before = g.image_point(&view, g.rect.min + anchor);
        let zoomed = g.apply(
            view,
            ViewRequest::Zoom {
                level: 2.0,
                anchor: Some(anchor),
            },
        );
        let after = g.image_point(&zoomed, g.rect.min + anchor);
        assert!((before.x - after.x).abs() < 1e-3 && (before.y - after.y).abs() < 1e-3);
    }

    #[test]
    fn scrolling_stays_within_the_content() {
        let g = geometry(800.0, 600.0, (2000.0, 1000.0));
        let view = scroll_by(&g, View::default(), vec2(500.0, -10_000.0));
        assert_eq!(view.x, 0.0);
        assert_eq!(view.y, 600.0 - (1000.0 + 2.0 * MARGIN));
    }

    #[test]
    fn physical_pixels_map_one_to_one_at_100_percent() {
        let g = Geometry {
            ppp: 1.5,
            ..geometry(800.0, 600.0, (300.0, 150.0))
        };
        let view = View::default();
        assert_eq!(g.image_rect(&view).width(), 200.0);
        assert!((g.tolerance(&view) - 7.5).abs() < 1e-6);
    }

    #[test]
    fn concave_paths_tessellate_to_triangles() {
        let star: Vec<Point> = (0..10)
            .map(|i| {
                let a = std::f32::consts::PI * i as f32 / 5.0;
                let r = if i % 2 == 0 { 50.0 } else { 20.0 };
                Point::new(r * a.cos(), r * a.sin())
            })
            .collect();
        let path = lyon_path(&VectorPath::polyline(&star, true));
        let mesh = tessellate(
            Some(&(path.clone(), Color32::RED)),
            Some(&(path, Color32::BLACK, 2.0, false)),
            1.0,
        )
        .mesh;
        assert!(!mesh.indices.is_empty() && mesh.indices.len() % 3 == 0);
        assert!(mesh.vertices.iter().any(|v| v.color == Color32::RED));
    }

    #[test]
    fn a_square_gets_a_fringe_along_its_outline() {
        let square = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(0.0, 10.0),
        ];
        let path = lyon_path(&VectorPath::polyline(&square, true));
        let Feathered { mesh, inner, outer } = tessellate(Some(&(path, Color32::RED)), None, 1.0);
        assert_eq!(inner.len(), 4);
        // One transparent copy per corner, pointing away from the center.
        assert_eq!(outer.len(), 4);
        for &(index, normal) in &outer {
            let vertex = mesh.vertices[index as usize];
            assert_eq!(vertex.color, Color32::TRANSPARENT);
            assert!(
                normal.dot(vertex.pos - pos2(5.0, 5.0)) > 0.0,
                "points outwards"
            );
        }
        // Two fill triangles plus two per outline edge.
        assert_eq!(mesh.indices.len(), 3 * (2 + 2 * 4));
    }
}
