//! The app's own description of a document, stored inside saved PSDs so
//! they reopen with editable shapes.
//!
//! Stored as JSON in an image resource block (ID [`RESOURCE_ID`], in the
//! range the format reserves for plug-ins and ignores). The format is a set
//! of plain data types separate from the editor's, with a `version`, so
//! the editor can change without breaking old files: readers accept every
//! version up to [`VERSION`] and refuse newer ones.
//!
//! It also records a fingerprint of every layer, so a file whose layers
//! were changed in another program (with the block kept) is recognized.

use serde::{Deserialize, Serialize};

use crate::editor::geom::{Point, Rect};
use crate::editor::{
    Color, Font, LayerImage, LayerMeta, ObfuscateMode, Obfuscation, Shape, ShapeId, ShapeKind,
    Style,
};

/// Image resource ID of the block (plug-in range 4000–4999).
pub const RESOURCE_ID: u16 = 4000;
/// Name of the resource block (identifies it with the ID).
pub const RESOURCE_NAME: &str = "EasyScreenShotMaker";
/// [`RESOURCE_NAME`] and [`APP`] in files saved before the app was renamed.
pub const OLD_NAME: &str = "EasyScreenShot";
/// Current format version.
pub const VERSION: u32 = 1;
/// Value of [`NativeData::app`].
const APP: &str = "EasyScreenShotMaker";

/// Everything needed to restore the editable document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeData {
    /// Always "EasyScreenShotMaker".
    pub app: String,
    /// Format version (see [`VERSION`]).
    pub version: u32,
    /// Document size.
    pub width: u32,
    /// Document size.
    pub height: u32,
    /// Shapes, bottom to top (the layer above the background first).
    pub shapes: Vec<NativeShape>,
    /// Fingerprints of all layers as saved, bottom to top (background first).
    pub layers: Vec<LayerFingerprint>,
}

/// One shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeShape {
    /// Geometry.
    pub kind: NativeKind,
    /// Colors, widths, font, effect.
    pub style: NativeStyle,
    /// Layer name, visibility and lock.
    pub layer: NativeLayer,
}

/// `[x, y]`.
pub type XY = [f32; 2];
/// `[x, y, width, height]`.
pub type XYWH = [f32; 4];

/// Geometry of a shape. Image layers keep their pixels in their PSD layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum NativeKind {
    Rectangle {
        rect: XYWH,
    },
    Ellipse {
        rect: XYWH,
    },
    Cross {
        rect: XYWH,
    },
    Line {
        from: XY,
        to: XY,
    },
    Arrow {
        from: XY,
        to: XY,
    },
    Freehand {
        points: Vec<XY>,
    },
    Highlight {
        rect: XYWH,
    },
    Obfuscate {
        rect: XYWH,
    },
    Marker {
        points: Vec<XY>,
    },
    Text {
        rect: XYWH,
        text: String,
        wrap: bool,
    },
    Bubble {
        rect: XYWH,
        text: String,
        tail: XY,
        wrap: bool,
    },
    Step {
        center: XY,
    },
    Image {
        rect: XYWH,
    },
}

/// Style of a shape; colors as `#RRGGBB` / `#RRGGBBAA`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct NativeStyle {
    pub stroke: String,
    pub stroke_width: f32,
    pub fill: Option<String>,
    pub opacity: f32,
    pub corner_radius: f32,
    pub font_family: String,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    /// "pixelate" or "blur".
    pub obfuscation: String,
    pub pixel_size: u32,
    pub blur_radius: u32,
}

/// Layer properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct NativeLayer {
    pub number: u32,
    pub custom_name: Option<String>,
    pub copies: u32,
    pub visible: bool,
    pub locked: bool,
}

/// What a layer looked like when saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerFingerprint {
    /// Layer name.
    pub name: String,
    /// Bounds.
    pub left: i32,
    /// Bounds.
    pub top: i32,
    /// Bounds.
    pub width: u32,
    /// Bounds.
    pub height: u32,
    /// FNV-1a hash of the RGBA pixels, as hex.
    pub hash: String,
}

impl LayerFingerprint {
    /// Fingerprint of a layer with `rgba` pixels (`width` × `height`, row by row).
    pub fn new(name: &str, left: i32, top: i32, width: u32, height: u32, rgba: &[u8]) -> Self {
        // FNV-1a: stable across Rust versions (unlike std's hasher).
        // 64-bit offset basis and prime from the FNV specification.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in rgba {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            name: name.to_owned(),
            left,
            top,
            width,
            height,
            hash: format!("{hash:016x}"),
        }
    }
}

/// Why the block cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum NativeError {
    /// Not JSON of this format.
    #[error("the EasyScreenShotMaker data in this PSD is damaged: {0}")]
    Invalid(String),
    /// Written by a newer version of the app.
    #[error("this PSD was saved by a newer EasyScreenShotMaker (data version {0}); its layers are opened instead")]
    TooNew(u32),
}

impl NativeData {
    /// The native data of `shapes` on a `width` × `height` document, with
    /// the fingerprints of the saved layers.
    pub fn new(width: u32, height: u32, shapes: &[Shape], layers: Vec<LayerFingerprint>) -> Self {
        Self {
            app: APP.to_owned(),
            version: VERSION,
            width,
            height,
            shapes: shapes.iter().map(to_native).collect(),
            layers,
        }
    }

    /// Serialized form (the resource block's content).
    pub fn to_json(&self) -> Vec<u8> {
        // Serializing plain data cannot fail.
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Parses a resource block's content.
    pub fn from_json(bytes: &[u8]) -> Result<Self, NativeError> {
        // Check the version before the full structure, so a newer file is
        // reported as such rather than as damaged.
        #[derive(Deserialize)]
        struct Header {
            app: String,
            version: u32,
        }
        let header: Header =
            serde_json::from_slice(bytes).map_err(|e| NativeError::Invalid(e.to_string()))?;
        if header.app != APP && header.app != OLD_NAME {
            return Err(NativeError::Invalid(format!(
                "unknown application \"{}\"",
                header.app
            )));
        }
        if header.version > VERSION {
            return Err(NativeError::TooNew(header.version));
        }
        serde_json::from_slice(bytes).map_err(|e| NativeError::Invalid(e.to_string()))
    }

    /// The shapes as editor shapes (ids are assigned by the document).
    /// `image_layer(i)` gives the pixels and bounds of the PSD layer of
    /// shape `i` (image layers keep their pixels there); an image shape
    /// without them is left out.
    pub fn to_shapes(
        &self,
        image_layer: impl Fn(usize) -> Option<(LayerImage, Rect)>,
    ) -> Vec<Shape> {
        self.shapes
            .iter()
            .enumerate()
            .filter_map(|(i, native)| {
                let kind = match &native.kind {
                    NativeKind::Image { .. } => {
                        let (image, rect) = image_layer(i)?;
                        ShapeKind::Image { rect, image }
                    }
                    other => from_native_kind(other)?,
                };
                let mut shape = Shape::new(ShapeId(0), kind, from_native_style(&native.style));
                let l = &native.layer;
                shape.layer = LayerMeta {
                    number: l.number,
                    custom_name: l.custom_name.clone(),
                    copies: l.copies,
                    visible: l.visible,
                    locked: l.locked,
                };
                Some(shape)
            })
            .collect()
    }
}

fn xy(p: Point) -> XY {
    [p.x, p.y]
}

fn xywh(r: &Rect) -> XYWH {
    [r.x, r.y, r.width, r.height]
}

/// Largest coordinate accepted from a file: far beyond any real document
/// (the reader caps documents at 30000 px), small enough that no geometry
/// derived from it overflows.
const MAX_COORD: f32 = 1.0e6;

/// A coordinate read from a file: NaN and infinities (a JSON number beyond
/// the `f32` range) become 0, everything else is kept within `MAX_COORD`.
fn coord(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-MAX_COORD, MAX_COORD)
    } else {
        0.0
    }
}

fn point(p: XY) -> Point {
    Point::new(coord(p[0]), coord(p[1]))
}

fn rect(r: XYWH) -> Rect {
    Rect::new(coord(r[0]), coord(r[1]), coord(r[2]), coord(r[3]))
}

/// A style value read from a file, kept within the range the options bar
/// allows (a huge font size would make the text raster exhaust the memory).
fn in_range(v: f32, min: f32, max: f32, default: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        default
    }
}

fn to_native(shape: &Shape) -> NativeShape {
    let points = |ps: &[Point]| ps.iter().copied().map(xy).collect();
    let kind = match &shape.kind {
        ShapeKind::Rect { rect } => NativeKind::Rectangle { rect: xywh(rect) },
        ShapeKind::Ellipse { rect } => NativeKind::Ellipse { rect: xywh(rect) },
        ShapeKind::Cross { rect } => NativeKind::Cross { rect: xywh(rect) },
        ShapeKind::Line { from, to } => NativeKind::Line {
            from: xy(*from),
            to: xy(*to),
        },
        ShapeKind::Arrow { from, to } => NativeKind::Arrow {
            from: xy(*from),
            to: xy(*to),
        },
        ShapeKind::Freehand { points: ps } => NativeKind::Freehand { points: points(ps) },
        ShapeKind::Highlight { rect } => NativeKind::Highlight { rect: xywh(rect) },
        ShapeKind::Obfuscate { rect } => NativeKind::Obfuscate { rect: xywh(rect) },
        ShapeKind::Marker { points: ps } => NativeKind::Marker { points: points(ps) },
        ShapeKind::Text { rect, text, wrap } => NativeKind::Text {
            rect: xywh(rect),
            text: text.clone(),
            wrap: *wrap,
        },
        ShapeKind::Bubble {
            rect,
            text,
            tail,
            wrap,
        } => NativeKind::Bubble {
            rect: xywh(rect),
            text: text.clone(),
            tail: xy(*tail),
            wrap: *wrap,
        },
        ShapeKind::Step { center } => NativeKind::Step {
            center: xy(*center),
        },
        ShapeKind::Image { rect, .. } => NativeKind::Image { rect: xywh(rect) },
    };
    let s = &shape.style;
    let l = &shape.layer;
    NativeShape {
        kind,
        style: NativeStyle {
            stroke: s.stroke.to_hex(),
            stroke_width: s.stroke_width,
            fill: s.fill.map(Color::to_hex),
            opacity: s.opacity,
            corner_radius: s.corner_radius,
            font_family: s.font.family.clone(),
            font_size: s.font.size,
            bold: s.font.bold,
            italic: s.font.italic,
            obfuscation: match s.obfuscation.mode {
                ObfuscateMode::Pixelate => "pixelate",
                ObfuscateMode::Blur => "blur",
            }
            .to_owned(),
            pixel_size: s.obfuscation.pixel_size,
            blur_radius: s.obfuscation.blur_radius,
        },
        layer: NativeLayer {
            number: l.number,
            custom_name: l.custom_name.clone(),
            copies: l.copies,
            visible: l.visible,
            locked: l.locked,
        },
    }
}

/// The editor geometry; `None` for image layers (built from their pixels).
fn from_native_kind(kind: &NativeKind) -> Option<ShapeKind> {
    let points = |ps: &[XY]| ps.iter().copied().map(point).collect();
    Some(match kind {
        NativeKind::Rectangle { rect: r } => ShapeKind::Rect { rect: rect(*r) },
        NativeKind::Ellipse { rect: r } => ShapeKind::Ellipse { rect: rect(*r) },
        NativeKind::Cross { rect: r } => ShapeKind::Cross { rect: rect(*r) },
        NativeKind::Line { from, to } => ShapeKind::Line {
            from: point(*from),
            to: point(*to),
        },
        NativeKind::Arrow { from, to } => ShapeKind::Arrow {
            from: point(*from),
            to: point(*to),
        },
        NativeKind::Freehand { points: ps } => ShapeKind::Freehand { points: points(ps) },
        NativeKind::Highlight { rect: r } => ShapeKind::Highlight { rect: rect(*r) },
        NativeKind::Obfuscate { rect: r } => ShapeKind::Obfuscate { rect: rect(*r) },
        NativeKind::Marker { points: ps } => ShapeKind::Marker { points: points(ps) },
        NativeKind::Text {
            rect: r,
            text,
            wrap,
        } => ShapeKind::Text {
            rect: rect(*r),
            text: text.clone(),
            wrap: *wrap,
        },
        NativeKind::Bubble {
            rect: r,
            text,
            tail,
            wrap,
        } => ShapeKind::Bubble {
            rect: rect(*r),
            text: text.clone(),
            tail: point(*tail),
            wrap: *wrap,
        },
        NativeKind::Step { center } => ShapeKind::Step {
            center: point(*center),
        },
        NativeKind::Image { .. } => return None,
    })
}

fn from_native_style(s: &NativeStyle) -> Style {
    let defaults = Style::default();
    let color = |hex: &str, fallback: Color| Color::from_hex(hex).unwrap_or(fallback);
    let mut obfuscation = Obfuscation {
        mode: if s.obfuscation == "blur" {
            ObfuscateMode::Blur
        } else {
            ObfuscateMode::Pixelate
        },
        ..Obfuscation::default()
    };
    // Through the setters: they keep the strengths in range.
    let mode = obfuscation.mode;
    obfuscation.mode = ObfuscateMode::Pixelate;
    obfuscation.set_strength(s.pixel_size);
    obfuscation.mode = ObfuscateMode::Blur;
    obfuscation.set_strength(s.blur_radius);
    obfuscation.mode = mode;
    Style {
        stroke: color(&s.stroke, defaults.stroke),
        // Generous bounds around what the options bar sets (1–60, 0–100,
        // 6–200), so files from other versions keep their values.
        stroke_width: in_range(s.stroke_width, 0.0, 500.0, defaults.stroke_width),
        fill: s.fill.as_deref().map(|hex| color(hex, Color::WHITE)),
        opacity: in_range(s.opacity, 0.0, 1.0, defaults.opacity),
        corner_radius: in_range(s.corner_radius, 0.0, 1000.0, defaults.corner_radius),
        font: Font {
            family: s.font_family.clone(),
            size: in_range(s.font_size, 1.0, 500.0, defaults.font.size),
            bold: s.bold,
            italic: s.italic,
        },
        obfuscation,
    }
}
