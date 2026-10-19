//! Dragging content from one tab onto another (as in common image editors): what is
//! dragged, which tab the pointer is over, and the layers the content
//! becomes in the target document. The source document never changes.
//!
//! Pointer positions are in window coordinates, like the tab strip's
//! geometry ([`TabStrip`]); the hit-testing is done here.

use std::sync::Arc;

use chrono::Local;
use image::RgbaImage;

use crate::editor::geom::Rect;
use crate::editor::{Document, DocumentSource, LayerImage, Shape, ShapeId, ShapeKind, Style};
use crate::render;

/// Where the tabs are, in window coordinates (points): tab `i` starts at
/// `x + i * tab_width - offset`. Updated by the tab bar every frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TabStrip {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub tab_width: f32,
    /// How far the strip is scrolled.
    pub offset: f32,
}

/// Largest side of the preview shown next to the pointer (pixels).
pub const PREVIEW_SIZE: u32 = 160;

/// What is dragged.
pub enum Payload {
    /// Copies of shapes (they stay editable), bottom to top.
    Shapes(Vec<Shape>),
    /// A picture that becomes one image layer named `name`.
    Picture {
        /// The pixels (shared, not copied, until inserted).
        image: Arc<RgbaImage>,
        /// Layer name: after the source tab.
        name: String,
    },
}

/// A drag onto another tab in progress.
pub struct TabDrag {
    /// Id of the tab the content comes from.
    pub source: u64,
    /// The content.
    pub payload: Payload,
    /// Started in the layers panel (its rows must stay while the pointer
    /// is held, or the drag would lose its events).
    pub from_panel: bool,
    /// The tab under the pointer.
    pub hover: Option<usize>,
}

impl Payload {
    /// For status messages: `"Rectangle 1"`, `3 layers`, `"Screenshot 2"`.
    pub fn describe(&self) -> String {
        match self {
            Payload::Shapes(shapes) if shapes.len() == 1 => {
                format!("\"{}\"", shapes[0].layer_name())
            }
            Payload::Shapes(shapes) => format!("{} layers", shapes.len()),
            Payload::Picture { name, .. } => format!("\"{name}\""),
        }
    }

    /// The layers to insert into a document of `size` (width, height).
    /// Shapes are copied as they are; a picture larger than the document
    /// is scaled down to fit (it can be resized freely afterwards).
    pub fn layers(&self, size: (u32, u32)) -> Vec<Shape> {
        match self {
            Payload::Shapes(shapes) => shapes.clone(),
            Payload::Picture { image, name } => {
                let (w, h) = (image.width() as f32, image.height() as f32);
                let scale = (size.0 as f32 / w).min(size.1 as f32 / h).min(1.0);
                let rect = Rect::new(
                    0.0,
                    0.0,
                    (w * scale).round().max(1.0),
                    (h * scale).round().max(1.0),
                );
                let kind = ShapeKind::Image {
                    rect,
                    image: LayerImage(image.clone()),
                };
                let mut layer = Shape::new(ShapeId(0), kind, Style::default());
                layer.layer.custom_name = Some(name.clone());
                vec![layer]
            }
        }
    }

    /// A small picture of the content (at most `max` pixels on each side).
    pub fn preview(&self, max: u32) -> RgbaImage {
        let full = match self {
            Payload::Picture { image, .. } => return thumbnail(image, max),
            Payload::Shapes(shapes) => render_shapes(shapes),
        };
        thumbnail(&full, max)
    }
}

/// The shapes alone on a transparent background, cropped to their bounds.
fn render_shapes(shapes: &[Shape]) -> RgbaImage {
    let Some(bounds) = shapes
        .iter()
        .map(Shape::visual_bounds)
        .reduce(|a, b| a.union(&b))
    else {
        return RgbaImage::new(1, 1);
    };
    // Large selections only need a preview: cap the canvas size.
    let (w, h) = (
        bounds.width.ceil().clamp(1.0, 4096.0),
        bounds.height.ceil().clamp(1.0, 4096.0),
    );
    let origin = crate::editor::geom::Point::new(bounds.x, bounds.y);
    let moved = shapes
        .iter()
        .map(|shape| {
            let mut shape = shape.clone();
            shape.translate(origin * -1.0);
            shape
        })
        .collect();
    let doc = Document::with_shapes(
        RgbaImage::new(w as u32, h as u32),
        DocumentSource::Clipboard,
        Local::now(),
        moved,
    );
    render::render_document(&doc)
}

/// `image` scaled down to at most `max` pixels on each side, keeping the
/// aspect ratio (a smaller image is returned as is).
fn thumbnail(image: &RgbaImage, max: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w <= max && h <= max {
        return image.clone();
    }
    let scale = f64::from(max) / f64::from(w.max(h));
    let (tw, th) = (
        (f64::from(w) * scale).round().max(1.0),
        (f64::from(h) * scale).round().max(1.0),
    );
    image::imageops::thumbnail(image, tw as u32, th as u32)
}

/// Whether window point (`x`, `y`) is on the tab strip.
pub fn in_strip(strip: &TabStrip, x: f32, y: f32) -> bool {
    strip.width > 0.0
        && x >= strip.x
        && x < strip.x + strip.width
        && y >= strip.y
        && y < strip.y + strip.height
}

/// The tab (of `count`) at window point (`x`, `y`), if any.
pub fn tab_at(strip: &TabStrip, count: usize, x: f32, y: f32) -> Option<usize> {
    if !in_strip(strip, x, y) || strip.tab_width <= 0.0 {
        return None;
    }
    // All tabs have the same width; `offset` is how far the strip is scrolled.
    let index = ((x - strip.x + strip.offset) / strip.tab_width).floor();
    (index >= 0.0 && (index as usize) < count).then_some(index as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(offset: f32) -> TabStrip {
        TabStrip {
            x: 50.0,
            y: 100.0,
            width: 400.0,
            height: 30.0,
            tab_width: 110.0,
            offset,
        }
    }

    #[test]
    fn tabs_are_hit_by_position() {
        let s = strip(0.0);
        assert_eq!(tab_at(&s, 3, 51.0, 110.0), Some(0));
        assert_eq!(tab_at(&s, 3, 50.0 + 110.0, 110.0), Some(1));
        assert_eq!(
            tab_at(&s, 3, 50.0 + 330.0, 110.0),
            None,
            "right of the last tab"
        );
        assert_eq!(tab_at(&s, 3, 100.0, 99.0), None, "above the strip");
        assert_eq!(tab_at(&s, 3, 100.0, 130.0), None, "below the strip");
        assert_eq!(tab_at(&s, 3, 49.0, 110.0), None, "left of the strip");
        assert_eq!(tab_at(&s, 0, 51.0, 110.0), None, "no tabs");
    }

    #[test]
    fn scrolled_tabs_are_hit_where_they_are_drawn() {
        // 5 tabs of 110 px in 400 px, scrolled to the end (150 px): the
        // strip starts inside tab 1.
        let s = strip(150.0);
        assert_eq!(tab_at(&s, 5, 51.0, 110.0), Some(1));
        assert_eq!(tab_at(&s, 5, 50.0 + 70.0, 110.0), Some(2));
        assert_eq!(tab_at(&s, 5, 50.0 + 399.0, 110.0), Some(4));
    }

    #[test]
    fn a_large_picture_is_scaled_to_fit_and_named_after_its_source() {
        let payload = Payload::Picture {
            image: Arc::new(RgbaImage::new(2000, 1000)),
            name: "Screenshot 2".into(),
        };
        let layers = payload.layers((800, 600));
        let [layer] = &layers[..] else {
            panic!("one layer")
        };
        let ShapeKind::Image { rect, .. } = &layer.kind else {
            panic!("an image layer")
        };
        assert_eq!((rect.width, rect.height), (800.0, 400.0));
        assert_eq!(layer.layer_name(), "Screenshot 2");
        // A small one keeps its size.
        let small = Payload::Picture {
            image: Arc::new(RgbaImage::new(40, 30)),
            name: "x".into(),
        };
        let ShapeKind::Image { rect, .. } = &small.layers((800, 600))[0].kind else {
            panic!("an image layer")
        };
        assert_eq!((rect.width, rect.height), (40.0, 30.0));
    }

    #[test]
    fn previews_are_small_and_keep_the_aspect_ratio() {
        let payload = Payload::Picture {
            image: Arc::new(RgbaImage::new(1600, 800)),
            name: "x".into(),
        };
        assert_eq!(payload.preview(PREVIEW_SIZE).dimensions(), (160, 80));
        let rect = Shape::new(
            ShapeId(1),
            ShapeKind::Rect {
                rect: Rect::new(500.0, 400.0, 100.0, 50.0),
            },
            Style::default(),
        );
        let shapes = Payload::Shapes(vec![rect]);
        let preview = shapes.preview(PREVIEW_SIZE);
        assert!(preview.width() <= 160 && preview.height() <= 160);
        assert!(
            preview.pixels().any(|p| p.0[3] > 0),
            "the shape is drawn (not off-canvas)"
        );
        assert_eq!(shapes.describe(), "\"Rectangle\"");
    }
}
