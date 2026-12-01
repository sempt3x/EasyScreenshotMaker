//! Opening PSD files: files saved by this app (with their native data) and
//! files from GIMP, Photopea and other image editors.
//!
//! Pixels come from the `psd` crate (layers and merged composite); the
//! native data block is read here, since the crate does not expose unknown
//! image resources.

use std::borrow::Cow;
use std::panic::{catch_unwind, AssertUnwindSafe};

use image::{imageops, RgbaImage};

use super::native::{self, LayerFingerprint, NativeData, NativeError};
use crate::editor::geom::Rect;
use crate::editor::{LayerImage, LayerMeta, Shape, ShapeId, ShapeKind, Style};

/// Why a PSD cannot be opened.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// Not a PSD file.
    #[error("not a PSD file")]
    NotPsd,
    /// A variant we cannot read.
    #[error("unsupported PSD: {0}")]
    Unsupported(String),
    /// Broken data.
    #[error("the PSD is damaged or uses features that cannot be read: {0}")]
    Corrupt(String),
}

/// A pixel layer, cropped to its bounds within the document.
#[derive(Debug, Clone)]
pub struct ReadLayer {
    /// Name.
    pub name: String,
    /// Position in the document.
    pub left: i32,
    /// Position in the document.
    pub top: i32,
    /// Pixels (straight alpha); empty for layers without pixels.
    pub image: RgbaImage,
    /// Opacity, 0–255.
    pub opacity: u8,
    /// Hidden in the file.
    pub hidden: bool,
    /// Blend mode Normal (others are shown as Normal).
    pub normal_blend: bool,
}

/// What a PSD contains.
#[derive(Debug)]
pub struct PsdContent {
    /// Document size.
    pub width: u32,
    /// Document size.
    pub height: u32,
    /// The merged image.
    pub composite: RgbaImage,
    /// Pixel layers, bottom to top; `Err` with the reason if they cannot be used.
    pub layers: Result<Vec<ReadLayer>, String>,
    /// The file has layer groups (their settings are not applied to the layers).
    pub has_groups: bool,
    /// The app's native data, if the file has it.
    pub native: Option<Result<NativeData, NativeError>>,
}

/// Reads a PSD file.
pub fn read_psd(bytes: &[u8]) -> Result<PsdContent, ReadError> {
    let header = Header::parse(bytes)?;
    let native = native_block(bytes).map(NativeData::from_json);
    let parsed = without_slices(bytes);
    // The crate may panic (index out of bounds and the like) on damaged or
    // unusual files instead of returning an error: contain that here.
    let psd = catch_unwind(AssertUnwindSafe(|| psd::Psd::from_bytes(&parsed)))
        .map_err(|_| ReadError::Corrupt("the file could not be parsed".into()))?
        .map_err(|e| ReadError::Corrupt(e.to_string()))?;
    let (width, height) = (psd.width(), psd.height());
    let composite = catch_unwind(AssertUnwindSafe(|| psd.rgba()))
        .ok()
        .and_then(|rgba| RgbaImage::from_raw(width, height, rgba))
        .ok_or_else(|| ReadError::Corrupt("the merged image could not be read".into()))?;

    let layers = if header.depth != 8 || header.color_mode != COLOR_MODE_RGB {
        Err(format!(
            "layers are only read from 8-bit RGB files (this one: {})",
            header.describe()
        ))
    } else {
        catch_unwind(AssertUnwindSafe(|| read_layers(&psd)))
            .map_err(|_| "the layers could not be read".to_owned())
    };
    let has_groups = !psd.groups().is_empty();
    Ok(PsdContent {
        width,
        height,
        composite,
        layers,
        has_groups,
        native,
    })
}

fn read_layers(psd: &psd::Psd) -> Vec<ReadLayer> {
    let (width, height) = (psd.width(), psd.height());
    // The crate lists layers top first.
    psd.layers()
        .iter()
        .rev()
        .map(|layer| {
            let canvas = RgbaImage::from_raw(width, height, layer.rgba())
                .unwrap_or_else(|| RgbaImage::new(width, height));
            // The crate places the layer on a document-sized canvas; cut out
            // its bounds. It reports right/bottom inclusive (one less than
            // in the file), so an empty layer looks like 1 × 1 at (0, 0).
            let x0 = layer.layer_left().clamp(0, width as i32);
            let y0 = layer.layer_top().clamp(0, height as i32);
            let x1 = layer
                .layer_right()
                .saturating_add(1)
                .clamp(x0, width as i32);
            let y1 = layer
                .layer_bottom()
                .saturating_add(1)
                .clamp(y0, height as i32);
            let mut image = imageops::crop_imm(
                &canvas,
                x0 as u32,
                y0 as u32,
                (x1 - x0) as u32,
                (y1 - y0) as u32,
            )
            .to_image();
            if image.dimensions() == (1, 1) && (x0, y0) == (0, 0) && image.get_pixel(0, 0).0[3] == 0
            {
                image = RgbaImage::new(0, 0);
            }
            let (left, top) = if image.width() == 0 || image.height() == 0 {
                (0, 0)
            } else {
                (x0, y0)
            };
            ReadLayer {
                name: layer.name().to_owned(),
                left,
                top,
                image,
                opacity: layer.opacity(),
                hidden: super::is_hidden(layer),
                // PassThrough (the default of layer groups) counts as Normal.
                normal_blend: matches!(
                    format!("{:?}", layer.blend_mode()).as_str(),
                    "Normal" | "PassThrough"
                ),
            }
        })
        .collect()
}

const COLOR_MODE_RGB: u16 = 3;

/// Largest document read, in pixels: one RGBA buffer of it is 512 MiB, the
/// image crate's default allocation limit for the other formats. The PSD
/// crate allocates document-sized buffers without any limit, so a file
/// claiming a huge size would exhaust the memory, which aborts the process
/// (`catch_unwind` cannot contain that).
pub(crate) const MAX_PIXELS: u64 = 512 * 1024 * 1024 / 4;

/// The fields of the file header we check.
struct Header {
    depth: u16,
    color_mode: u16,
}

impl Header {
    fn parse(bytes: &[u8]) -> Result<Self, ReadError> {
        // Header layout: "8BPS", version (u16 at 4), 6 reserved bytes,
        // channels (u16 at 12), height and width (u32 at 14 and 18), depth
        // (u16 at 22), color mode (u16 at 24); 26 bytes, big-endian.
        if bytes.len() < 26 || &bytes[..4] != b"8BPS" {
            return Err(ReadError::NotPsd);
        }
        let u16_at = |i: usize| u16::from_be_bytes([bytes[i], bytes[i + 1]]);
        match u16_at(4) {
            1 => {}
            2 => return Err(ReadError::Unsupported("large document format (PSB)".into())),
            v => return Err(ReadError::Unsupported(format!("version {v}"))),
        }
        let u32_at =
            |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let (height, width) = (u32_at(14), u32_at(18));
        if width == 0 || height == 0 {
            return Err(ReadError::Corrupt(format!("size {width} × {height}")));
        }
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(ReadError::Unsupported(format!(
                "too large ({width} × {height} pixels)"
            )));
        }
        Ok(Self {
            depth: u16_at(22),
            color_mode: u16_at(24),
        })
    }

    fn describe(&self) -> String {
        let mode = match self.color_mode {
            0 => "bitmap",
            1 => "grayscale",
            2 => "indexed",
            3 => "RGB",
            4 => "CMYK",
            7 => "multichannel",
            8 => "duotone",
            9 => "Lab",
            _ => "unknown color mode",
        };
        format!("{}-bit {mode}", self.depth)
    }
}

/// Image resource ID of slices, the only resource the crate parses.
const SLICES_ID: u16 = 1050;

/// `bytes` with the slices resources renamed to an ID the crate ignores.
/// Their content holds counts the crate reserves memory for unchecked, so
/// a damaged or crafted file would exhaust the memory and abort the process;
/// the app does not use slices. Every "8BIM" + ID pattern in the resource
/// section is renamed, not only those at block boundaries, so a parse that
/// differs from the crate's cannot leave one behind.
fn without_slices(bytes: &[u8]) -> Cow<'_, [u8]> {
    let Some(section) = resource_section(bytes) else {
        return Cow::Borrowed(bytes);
    };
    let mut pattern = *b"8BIM\0\0";
    pattern[4..].copy_from_slice(&SLICES_ID.to_be_bytes());
    let found: Vec<usize> = bytes[section.clone()]
        .windows(pattern.len())
        .enumerate()
        .filter(|(_, w)| *w == pattern)
        .map(|(i, _)| section.start + i + 4)
        .collect();
    if found.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let mut copy = bytes.to_vec();
    for at in found {
        // Plug-in range, like the app's own block; the crate skips it.
        copy[at..at + 2].copy_from_slice(&4999u16.to_be_bytes());
    }
    Cow::Owned(copy)
}

/// Byte range of the image resource blocks (after the section's length),
/// clamped to the file.
fn resource_section(bytes: &[u8]) -> Option<std::ops::Range<usize>> {
    let u32_at = |i: usize| -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(i..i + 4)?.try_into().ok()?) as usize)
    };
    // Header (26 bytes), then the color mode data section.
    let resources_at = 26usize.checked_add(4)?.checked_add(u32_at(26)?)?;
    let len = u32_at(resources_at)?;
    let start = resources_at + 4;
    Some(start..start.saturating_add(len).min(bytes.len()))
}

/// The content of the app's resource block, if present.
fn native_block(bytes: &[u8]) -> Option<&[u8]> {
    let u32_at = |i: usize| -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(i..i + 4)?.try_into().ok()?) as usize)
    };
    let std::ops::Range { start: mut i, end } = resource_section(bytes)?;
    // The smallest block: signature (4), ID (2), empty name (2), size (4).
    while i + 12 <= end {
        if bytes.get(i..i + 4)? != b"8BIM" {
            return None;
        }
        let id = u16::from_be_bytes([bytes[i + 4], bytes[i + 5]]);
        // Pascal name, padded to an even length (including the length byte).
        let name_len = usize::from(*bytes.get(i + 6)?);
        let name = bytes.get(i + 7..i + 7 + name_len)?;
        let mut j = i + 6 + 1 + name_len;
        j += j % 2;
        let size = u32_at(j)?;
        let data = bytes.get(j + 4..j + 4 + size)?;
        if id == native::RESOURCE_ID
            && [native::RESOURCE_NAME, native::OLD_NAME]
                .iter()
                .any(|known| name == known.as_bytes())
        {
            return Some(data);
        }
        // The data is padded to an even length.
        i = j + 4 + size + size % 2;
    }
    None
}

/// A PSD turned into a document.
#[derive(Debug)]
pub struct OpenedPsd {
    /// The base image.
    pub image: RgbaImage,
    /// Shapes on it, bottom to top.
    pub shapes: Vec<Shape>,
    /// The shapes are the editable ones saved by this app.
    pub editable: bool,
    /// What the user should know about the conversion.
    pub notes: Vec<String>,
}

impl PsdContent {
    /// The document to open: the editable shapes if the file was saved by
    /// this app, else its layers (see [`Self::layered_document`]). If the
    /// layers were changed in another program since, `use_app_shapes` asks
    /// which to use.
    pub fn open(&self, use_app_shapes: impl FnOnce() -> bool) -> OpenedPsd {
        let mut notes = Vec::new();
        match &self.native {
            Some(Ok(native)) => {
                let editable = self
                    .native_document(native)
                    .filter(|_| self.layers_match(native) || use_app_shapes());
                if let Some((image, shapes)) = editable {
                    return OpenedPsd {
                        image,
                        shapes,
                        editable: true,
                        notes,
                    };
                }
            }
            Some(Err(err)) => notes.push(err.to_string()),
            None => {}
        }
        let (image, shapes, more) = self.layered_document();
        notes.extend(more);
        OpenedPsd {
            image,
            shapes,
            editable: false,
            notes,
        }
    }

    /// Whether the layers are the ones the native data was saved with (not
    /// changed in another program).
    pub fn layers_match(&self, native: &NativeData) -> bool {
        let Ok(layers) = &self.layers else {
            return false;
        };
        layers.len() == native.layers.len()
            && layers
                .iter()
                .zip(&native.layers)
                .all(|(layer, saved)| fingerprint(layer) == *saved)
    }

    /// The editable document saved by this app: the bottom layer as the
    /// background and the shapes from the native data. Needs the layers.
    pub fn native_document(&self, native: &NativeData) -> Option<(RgbaImage, Vec<Shape>)> {
        let layers = self.layers.as_ref().ok()?;
        let background = self.place(layers.first()?);
        let shapes = native.to_shapes(|i| {
            let layer = layers
                .get(i + 1)
                .filter(|l| l.image.width() > 0 && l.image.height() > 0)?;
            let (w, h) = layer.image.dimensions();
            Some((
                LayerImage::new(layer.image.clone()),
                Rect::new(layer.left as f32, layer.top as f32, w as f32, h as f32),
            ))
        });
        Some((background, shapes))
    }

    /// The document from the file's layers: the bottom layer as the
    /// background and every other layer as a movable image layer; or, if
    /// the layers cannot be used, the merged image. Also returns what the
    /// user should know about the conversion.
    pub fn layered_document(&self) -> (RgbaImage, Vec<Shape>, Vec<String>) {
        let mut notes = Vec::new();
        let layers = match &self.layers {
            Ok(layers) if !layers.is_empty() => layers,
            Ok(_) => return (self.composite.clone(), Vec::new(), notes),
            Err(reason) => {
                notes.push(format!("Opened as one flattened image: {reason}."));
                return (self.composite.clone(), Vec::new(), notes);
            }
        };
        if self.has_groups {
            notes.push("layer groups were dissolved".into());
        }
        if layers.iter().any(|l| !l.normal_blend) {
            notes.push("blend modes are shown as Normal".into());
        }
        let background = self.place(&layers[0]);
        let shapes = layers[1..]
            .iter()
            .filter(|l| l.image.width() > 0 && l.image.height() > 0)
            .map(|layer| {
                let (w, h) = layer.image.dimensions();
                let kind = ShapeKind::Image {
                    rect: Rect::new(layer.left as f32, layer.top as f32, w as f32, h as f32),
                    image: LayerImage::new(layer.image.clone()),
                };
                let style = Style {
                    opacity: f32::from(layer.opacity) / 255.0,
                    ..Style::default()
                };
                let mut shape = Shape::new(ShapeId(0), kind, style);
                shape.layer = LayerMeta {
                    custom_name: Some(layer.name.clone()).filter(|n| !n.is_empty()),
                    visible: !layer.hidden,
                    ..LayerMeta::default()
                };
                shape
            })
            .collect();
        (background, shapes, notes)
    }

    /// `layer` on a document-sized transparent canvas (with its opacity).
    fn place(&self, layer: &ReadLayer) -> RgbaImage {
        let mut canvas = RgbaImage::new(self.width, self.height);
        imageops::replace(
            &mut canvas,
            &layer.image,
            i64::from(layer.left),
            i64::from(layer.top),
        );
        if layer.opacity < 255 {
            for p in canvas.pixels_mut() {
                p.0[3] = ((u16::from(p.0[3]) * u16::from(layer.opacity) + 127) / 255) as u8;
            }
        }
        canvas
    }
}

fn fingerprint(layer: &ReadLayer) -> LayerFingerprint {
    let (w, h) = layer.image.dimensions();
    LayerFingerprint::new(
        &layer.name,
        layer.left,
        layer.top,
        w,
        h,
        layer.image.as_raw(),
    )
}
