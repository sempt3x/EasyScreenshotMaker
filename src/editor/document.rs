//! The document being edited: a raster base image, annotation shapes and
//! metadata. Undo/redo lives in [`super::History`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Local};
use image::RgbaImage;

use super::geom::Point;
use super::packed::{BaseImage, PackedImage};
use super::shape::{Shape, ShapeId, ShapeKind};
use crate::capture::{CaptureMode, CapturedImage};

/// Where a document's image came from.
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentSource {
    /// Taken with one of the capture modes; `title` is the window title if known.
    Capture {
        /// Capture mode that produced the image.
        mode: CaptureMode,
        /// Title of the captured window, if any.
        title: Option<String>,
    },
    /// Opened from a file on disk.
    File(PathBuf),
    /// Pasted from the clipboard.
    Clipboard,
    /// Created empty with "New image".
    Blank,
}

impl DocumentSource {
    /// Short human-readable description for the status bar.
    pub fn describe(&self) -> String {
        match self {
            Self::Capture { mode, title } => match title {
                Some(title) if !title.is_empty() => format!("Captured {}: {title}", mode.label()),
                _ => format!("Captured {}", mode.label()),
            },
            Self::File(path) => format!("Loaded from: {}", path.display()),
            Self::Clipboard => "Pasted from clipboard".to_owned(),
            Self::Blank => "New image".to_owned(),
        }
    }
}

/// An image document open in the editor: the base raster image plus
/// annotation shapes on top of it, in z-order (last = topmost).
///
/// Modify it through [`super::Command`]s so every change is undoable.
#[derive(Debug, Clone)]
pub struct Document {
    /// Shared, so background work (obfuscation patches) can read it without
    /// a copy; compressed while the tab is in the background.
    image: BaseImage,
    source: DocumentSource,
    timestamp: DateTime<Local>,
    pub(super) shapes: Vec<Shape>,
    next_id: u64,
    /// Last automatic layer number per shape type (only ever increases).
    layer_numbers: HashMap<&'static str, u32>,
    /// Incremented whenever the base image is replaced.
    image_revision: u64,
}

impl Document {
    /// Creates a document from an image, stamped with the given time.
    pub fn new(image: RgbaImage, source: DocumentSource, timestamp: DateTime<Local>) -> Self {
        Self {
            image: BaseImage::new(image),
            source,
            timestamp,
            shapes: Vec::new(),
            next_id: 1,
            layer_numbers: HashMap::new(),
            image_revision: 0,
        }
    }

    /// A fresh id for a new shape (never reused within this document).
    pub fn allocate_id(&mut self) -> ShapeId {
        let id = ShapeId(self.next_id);
        self.next_id += 1;
        id
    }

    /// Gives a new shape its id and the next automatic layer number of its
    /// type ("Rectangle 3"). Numbers are not reused, even after a delete or undo.
    pub fn register_shape(&mut self, shape: &mut Shape) {
        shape.id = self.allocate_id();
        let number = self
            .layer_numbers
            .entry(shape.kind.type_name())
            .or_default();
        // Saturating: the number may come from a file.
        *number = number.saturating_add(1);
        shape.layer.number = *number;
    }

    /// All shapes, bottom to top.
    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    /// The shape with `id`.
    pub fn shape(&self, id: ShapeId) -> Option<&Shape> {
        self.shapes.iter().find(|s| s.id == id)
    }

    /// Mutable access to the shape with `id`.
    pub(super) fn shape_mut(&mut self, id: ShapeId) -> Option<&mut Shape> {
        self.shapes.iter_mut().find(|s| s.id == id)
    }

    /// Z-order position of the shape with `id`.
    pub fn index_of(&self, id: ShapeId) -> Option<usize> {
        self.shapes.iter().position(|s| s.id == id)
    }

    /// Topmost shape hit at `p` (image coordinates, tolerance in image
    /// pixels). Hidden and locked layers cannot be picked.
    pub fn hit_test(&self, p: Point, tolerance: f32) -> Option<ShapeId> {
        self.shapes
            .iter()
            .rev()
            .filter(|s| s.is_editable())
            .find(|s| s.hit_test(p, tolerance))
            .map(|s| s.id)
    }

    /// Number shown on a step label: its position among all step labels in
    /// creation order (ids increase), starting at 1. Reordering layers keeps
    /// the numbers; deleting a label renumbers the later ones, and undo
    /// restores the old numbering.
    pub fn step_number(&self, id: ShapeId) -> Option<usize> {
        let shape = self.shape(id)?;
        matches!(shape.kind, ShapeKind::Step { .. }).then(|| {
            1 + self
                .shapes
                .iter()
                .filter(|s| matches!(s.kind, ShapeKind::Step { .. }) && s.id < id)
                .count()
        })
    }

    /// [`Self::step_number`] of every shape, in z-order (`None` for other
    /// shapes); for drawing all shapes without quadratic cost.
    pub fn step_numbers(&self) -> Vec<Option<usize>> {
        let mut steps: Vec<ShapeId> = self
            .shapes
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::Step { .. }))
            .map(|s| s.id)
            .collect();
        steps.sort_unstable();
        self.shapes
            .iter()
            .map(|s| match s.kind {
                ShapeKind::Step { .. } => steps.binary_search(&s.id).ok().map(|i| i + 1),
                _ => None,
            })
            .collect()
    }

    /// Number the next new step label will get.
    pub fn next_step_number(&self) -> usize {
        1 + self
            .shapes
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::Step { .. }))
            .count()
    }

    /// Changes whenever the base image is replaced (crop, undo of a crop).
    pub fn image_revision(&self) -> u64 {
        self.image_revision
    }

    /// Replaces the base image, returning the previous one.
    pub(super) fn swap_image(&mut self, image: RgbaImage) -> RgbaImage {
        self.image_revision += 1;
        let previous = std::mem::replace(&mut self.image, BaseImage::new(image));
        let previous = previous.shared().clone();
        // Copied only if a background job still reads the old image.
        Arc::try_unwrap(previous).unwrap_or_else(|shared| (*shared).clone())
    }

    /// Creates a document with `shapes` (bottom to top) already on it, e.g.
    /// restored from a file. The shapes get fresh ids; their layer numbers
    /// are kept, and new shapes continue after the highest of each type.
    pub fn with_shapes(
        image: RgbaImage,
        source: DocumentSource,
        timestamp: DateTime<Local>,
        shapes: Vec<Shape>,
    ) -> Self {
        let mut doc = Self::new(image, source, timestamp);
        for mut shape in shapes {
            shape.id = doc.allocate_id();
            let number = doc.layer_numbers.entry(shape.kind.type_name()).or_default();
            *number = (*number).max(shape.layer.number);
            doc.shapes.push(shape);
        }
        doc
    }

    /// Creates a document from a screenshot taken with `mode`.
    pub fn from_capture(captured: CapturedImage, mode: CaptureMode) -> Self {
        Self::new(
            captured.image,
            DocumentSource::Capture {
                mode,
                title: captured.source_title,
            },
            captured.timestamp,
        )
    }

    /// The base raster image (unpacked first if it was packed, see
    /// [`Self::release_pixels`]).
    pub fn image(&self) -> &RgbaImage {
        self.image.shared()
    }

    /// The base raster image, shared (for use on other threads).
    pub fn shared_image(&self) -> Arc<RgbaImage> {
        self.image.shared().clone()
    }

    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.image.width()
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.image.height()
    }

    /// The pixels to compress before they can be released (`None` if they
    /// are packed already or not in memory), with the image revision they
    /// belong to.
    pub fn image_to_pack(&self) -> Option<(u64, Arc<RgbaImage>)> {
        Some((self.image_revision, self.image.to_pack()?))
    }

    /// Stores the compressed copy made from [`Self::image_to_pack`] (ignored
    /// if the image was replaced meanwhile).
    pub fn set_packed_image(&mut self, revision: u64, packed: PackedImage) {
        if revision == self.image_revision {
            self.image.set_packed(packed);
        }
    }

    /// Gives up the raw pixels of the base image, keeping only its
    /// compressed copy (the next access unpacks it). Returns whether they
    /// are released, which needs a packed copy.
    pub fn release_pixels(&mut self) -> bool {
        self.image.release_pixels()
    }

    /// Whether the raw pixels of the base image are in memory.
    pub fn has_pixels(&self) -> bool {
        self.image.has_pixels()
    }

    /// Origin of the image.
    pub fn source(&self) -> &DocumentSource {
        &self.source
    }

    /// When the image was captured or loaded.
    pub fn timestamp(&self) -> DateTime<Local> {
        self.timestamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_exposes_image_dimensions() {
        let doc = Document::new(
            RgbaImage::new(30, 20),
            DocumentSource::Clipboard,
            Local::now(),
        );
        assert_eq!((doc.width(), doc.height()), (30, 20));
    }

    #[test]
    fn source_descriptions() {
        let file = DocumentSource::File(PathBuf::from("shot.png"));
        assert_eq!(file.describe(), "Loaded from: shot.png");

        let window = DocumentSource::Capture {
            mode: CaptureMode::ActiveWindow,
            title: Some("Notepad".into()),
        };
        assert_eq!(window.describe(), "Captured window: Notepad");

        let region = DocumentSource::Capture {
            mode: CaptureMode::Region,
            title: None,
        };
        assert_eq!(region.describe(), "Captured region");
    }
}
