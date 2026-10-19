//! Undoable edits (command pattern) and the undo/redo stacks.
//!
//! Commands that replace a value ([`Command::ResizeShape`],
//! [`Command::ChangeStyle`], [`Command::Crop`]) hold the *other* version of
//! that value and swap it with the document's, so applying and reverting
//! are the same operation and no state is ever recomputed. [`Command::Reorder`]
//! and [`Command::ChangeLayer`] work the same way for the layer order and
//! a layer's name, visibility and lock. Rotate/flip
//! ([`Command::RotateImage`], [`Command::FlipImage`]) are exactly invertible
//! and revert by applying the inverse transform instead of keeping a copy.

use image::RgbaImage;

use super::document::Document;
use super::geom::Point;
use super::shape::{LayerMeta, Shape, ShapeId, ShapeKind};
use super::style::Style;
use super::transform::{needs_snapping, FlipAxis, ImageTransform};

/// Maximum number of undo steps kept (crops hold whole images).
const MAX_UNDO: usize = 200;

/// One undoable edit.
#[derive(Debug, Clone)]
pub enum Command {
    /// Inserts `shape` at z-order position `index`.
    AddShape {
        /// Z-order position.
        index: usize,
        /// The new shape.
        shape: Shape,
    },
    /// Removes the shape at `index` (`shape` is kept for undo).
    RemoveShape {
        /// Z-order position.
        index: usize,
        /// The removed shape.
        shape: Shape,
    },
    /// Moves shapes by `delta`.
    MoveShapes {
        /// Shapes to move.
        ids: Vec<ShapeId>,
        /// Offset in image pixels.
        delta: Point,
    },
    /// Swaps a shape's geometry/content (resize, handle drag, text edit).
    ResizeShape {
        /// The shape.
        id: ShapeId,
        /// The other version of its geometry.
        kind: ShapeKind,
    },
    /// Swaps a shape's style.
    ChangeStyle {
        /// The shape.
        id: ShapeId,
        /// The other version of its style.
        style: Style,
    },
    /// Swaps the base image and moves all shapes by `-offset` (cropping:
    /// `offset` is the crop rectangle's origin; after each swap it is
    /// negated so the next swap moves the shapes back).
    Crop {
        /// The other version of the base image.
        image: RgbaImage,
        /// Origin of the new image in the old image's coordinates.
        offset: Point,
    },
    /// Rotates the base image and all shapes clockwise by quarter turns
    /// (1 = 90° clockwise, 2 = 180°, 3 = 90° counter-clockwise). Reverting
    /// applies the inverse rotation; no image copy is kept.
    RotateImage {
        /// Clockwise quarter turns.
        quarter_turns: u8,
        /// Undo data and an optional precomputed result.
        state: TransformState,
    },
    /// Mirrors the base image and all shapes; its own inverse.
    FlipImage {
        /// Mirror axis.
        axis: FlipAxis,
        /// Undo data and an optional precomputed result.
        state: TransformState,
    },
    /// Puts the layers into the order `order` (ids, bottom to top); then
    /// holds the previous order, so the next swap restores it.
    Reorder {
        /// The other layer order.
        order: Vec<ShapeId>,
    },
    /// Swaps a shape's layer properties (rename, hide/show, lock/unlock).
    ChangeLayer {
        /// The shape.
        id: ShapeId,
        /// The other version of its layer properties.
        layer: LayerMeta,
        /// What changed, for the status bar.
        label: &'static str,
    },
    /// Inserts copies of shapes, each at its z-order position (applied in order).
    Duplicate {
        /// Position and copy, bottom to top.
        copies: Vec<(usize, Shape)>,
    },
    /// Inserts shapes copied from another document (dragged onto its
    /// tab), each at its z-order position (applied in order).
    Insert {
        /// Position and shape, bottom to top.
        copies: Vec<(usize, Shape)>,
    },
    /// Several commands as one undo step (applied in order, reverted in reverse).
    Batch(Vec<Command>),
}

/// Bookkeeping of a rotate/flip command.
#[derive(Debug, Clone, Default)]
pub struct TransformState {
    /// The image the next apply/revert produces, computed ahead of time (on
    /// a worker thread) so the UI thread does not touch the pixels. Must be
    /// exactly that result; set it with [`Command::prepare_image`].
    prepared: Option<RgbaImage>,
    /// Geometry of shapes whose coordinates the transform snapped to its
    /// grid (see [`super::transform`]), restored on revert so undo is exact.
    originals: Vec<(ShapeId, ShapeKind)>,
}

impl Command {
    /// Applies the command to `doc`.
    pub fn apply(&mut self, doc: &mut Document) {
        match self {
            Command::AddShape { index, shape } => {
                let at = (*index).min(doc.shapes.len());
                doc.shapes.insert(at, shape.clone());
            }
            Command::RemoveShape { index, shape } => {
                if doc.shapes.get(*index).is_some_and(|s| s.id == shape.id) {
                    doc.shapes.remove(*index);
                } else if let Some(i) = doc.index_of(shape.id) {
                    doc.shapes.remove(i);
                }
            }
            Command::MoveShapes { ids, delta } => translate_shapes(doc, ids, *delta),
            Command::Duplicate { copies } | Command::Insert { copies } => {
                for (index, shape) in copies.iter() {
                    let at = (*index).min(doc.shapes.len());
                    doc.shapes.insert(at, shape.clone());
                }
            }
            Command::Batch(commands) => commands.iter_mut().for_each(|c| c.apply(doc)),
            Command::RotateImage { .. } | Command::FlipImage { .. } => self.transform(doc, true),
            Command::ResizeShape { .. }
            | Command::ChangeStyle { .. }
            | Command::Crop { .. }
            | Command::Reorder { .. }
            | Command::ChangeLayer { .. } => {
                self.swap(doc);
            }
        }
    }

    /// Undoes the command on `doc` (which must be in the state `apply` left).
    pub fn revert(&mut self, doc: &mut Document) {
        match self {
            Command::AddShape { shape, .. } => {
                if let Some(i) = doc.index_of(shape.id) {
                    doc.shapes.remove(i);
                }
            }
            Command::RemoveShape { index, shape } => {
                let at = (*index).min(doc.shapes.len());
                doc.shapes.insert(at, shape.clone());
            }
            Command::MoveShapes { ids, delta } => translate_shapes(doc, ids, *delta * -1.0),
            Command::Duplicate { copies } | Command::Insert { copies } => {
                doc.shapes
                    .retain(|s| !copies.iter().any(|(_, c)| c.id == s.id));
            }
            Command::Batch(commands) => commands.iter_mut().rev().for_each(|c| c.revert(doc)),
            Command::RotateImage { .. } | Command::FlipImage { .. } => self.transform(doc, false),
            Command::ResizeShape { .. }
            | Command::ChangeStyle { .. }
            | Command::Crop { .. }
            | Command::Reorder { .. }
            | Command::ChangeLayer { .. } => {
                self.swap(doc);
            }
        }
    }

    /// Exchanges the value a swapping command holds with the document's (see
    /// the module docs): applying and reverting are both this call.
    fn swap(&mut self, doc: &mut Document) {
        match self {
            Command::Reorder { order } => {
                let previous = doc.shapes.iter().map(|s| s.id).collect();
                let mut shapes = std::mem::take(&mut doc.shapes);
                for id in order.iter() {
                    if let Some(i) = shapes.iter().position(|s| s.id == *id) {
                        doc.shapes.push(shapes.remove(i));
                    }
                }
                // Shapes missing from `order` (none in practice) stay on top.
                doc.shapes.append(&mut shapes);
                *order = previous;
            }
            Command::ChangeLayer { id, layer, .. } => {
                if let Some(shape) = doc.shape_mut(*id) {
                    std::mem::swap(&mut shape.layer, layer);
                }
            }
            Command::ResizeShape { id, kind } => {
                if let Some(shape) = doc.shape_mut(*id) {
                    std::mem::swap(&mut shape.kind, kind);
                }
            }
            Command::ChangeStyle { id, style } => {
                if let Some(shape) = doc.shape_mut(*id) {
                    std::mem::swap(&mut shape.style, style);
                }
            }
            Command::Crop { image, offset } => {
                let previous = doc.swap_image(std::mem::take(image));
                *image = previous;
                let shift = *offset * -1.0;
                for shape in &mut doc.shapes {
                    shape.translate(shift);
                }
                *offset = shift;
            }
            _ => {}
        }
    }

    /// A rotate/flip command for `transform`.
    pub fn transform_image(transform: ImageTransform) -> Command {
        let state = TransformState::default();
        match transform {
            ImageTransform::Rotate { quarter_turns } => Command::RotateImage {
                quarter_turns,
                state,
            },
            ImageTransform::Flip(axis) => Command::FlipImage { axis, state },
        }
    }

    /// The transform this command applies to the image when applied
    /// (`forward`) or reverted; `None` for other commands.
    pub fn image_transform(&self, forward: bool) -> Option<ImageTransform> {
        let transform = match self {
            Command::RotateImage { quarter_turns, .. } => ImageTransform::Rotate {
                quarter_turns: *quarter_turns,
            },
            Command::FlipImage { axis, .. } => ImageTransform::Flip(*axis),
            _ => return None,
        };
        Some(if forward {
            transform
        } else {
            transform.inverse()
        })
    }

    /// Hands a rotate/flip command the image its next apply or revert will
    /// produce (see [`TransformState::prepared`]). Ignored by other commands.
    pub fn prepare_image(&mut self, image: RgbaImage) {
        if let Command::RotateImage { state, .. } | Command::FlipImage { state, .. } = self {
            state.prepared = Some(image);
        }
    }

    /// Rotates/flips the image and every shape (`forward`: apply, else revert).
    fn transform(&mut self, doc: &mut Document, forward: bool) {
        let Some(transform) = self.image_transform(forward) else {
            return;
        };
        let (Command::RotateImage { state, .. } | Command::FlipImage { state, .. }) = self else {
            return;
        };
        let (width, height) = (doc.width(), doc.height());
        // Captured before mapping on apply; on revert, restored after the
        // inverse mapping, overwriting its (snapped) result.
        if forward {
            state.originals = doc
                .shapes
                .iter()
                .filter(|s| needs_snapping(&s.kind))
                .map(|s| (s.id, s.kind.clone()))
                .collect();
        }
        for shape in &mut doc.shapes {
            transform.apply_shape(shape, width as f32, height as f32);
        }
        if !forward {
            for (id, kind) in state.originals.drain(..) {
                if let Some(shape) = doc.shape_mut(id) {
                    shape.kind = kind;
                }
            }
        }
        // A prepared image of the wrong size is stale (computed for another
        // state); fall back to transforming here.
        let expected = transform.output_size(width, height);
        let image = match state.prepared.take() {
            Some(image) if image.dimensions() == expected => image,
            _ => transform.apply_image(doc.image()),
        };
        doc.swap_image(image);
    }

    /// Removes the shapes `ids` from `doc` as one command (`None` if none exist).
    pub fn remove_shapes(doc: &Document, ids: &[ShapeId]) -> Option<Command> {
        // Remove from the top down so recorded indices stay valid on undo
        // (reverted bottom-up, each insert restores the original position).
        let mut found: Vec<(usize, &Shape)> = doc
            .shapes()
            .iter()
            .enumerate()
            .filter(|(_, s)| ids.contains(&s.id))
            .collect();
        found.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
        let commands: Vec<Command> = found
            .into_iter()
            .map(|(index, shape)| Command::RemoveShape {
                index,
                shape: shape.clone(),
            })
            .collect();
        (!commands.is_empty()).then_some(Command::Batch(commands))
    }

    /// Short description for the status bar ("Undo: …").
    pub fn label(&self) -> &'static str {
        match self {
            Command::AddShape { .. } => "add shape",
            Command::RemoveShape { .. } => "delete",
            Command::MoveShapes { .. } => "move",
            Command::ResizeShape { .. } => "edit shape",
            Command::ChangeStyle { .. } => "change style",
            Command::Crop { .. } => "crop",
            Command::Reorder { .. } => "reorder layers",
            Command::ChangeLayer { label, .. } => label,
            Command::Duplicate { .. } => "duplicate",
            Command::Insert { .. } => "insert layers",
            Command::RotateImage { .. } | Command::FlipImage { .. } => self
                .image_transform(true)
                .map_or("transform", ImageTransform::label),
            // A crop with its clipped obfuscation areas.
            Command::Batch(commands)
                if commands.iter().any(|c| matches!(c, Command::Crop { .. })) =>
            {
                "crop"
            }
            Command::Batch(commands) => match commands.first() {
                Some(first) if commands.iter().all(|c| c.label() == first.label()) => first.label(),
                _ => "edit",
            },
        }
    }
}

fn translate_shapes(doc: &mut Document, ids: &[ShapeId], delta: Point) {
    for shape in doc.shapes.iter_mut().filter(|s| ids.contains(&s.id)) {
        shape.translate(delta);
    }
}

/// Undo and redo stacks of one document.
#[derive(Debug, Default)]
pub struct History {
    undo: Vec<Command>,
    redo: Vec<Command>,
    /// Incremented on every change of the stacks.
    revision: u64,
}

impl History {
    /// Applies `command` to `doc` and records it.
    pub fn execute(&mut self, mut command: Command, doc: &mut Document) {
        command.apply(doc);
        self.record(command);
    }

    /// Records a command whose effect is already in the document (live
    /// edits such as dragging, which change the document while the mouse moves).
    pub fn record(&mut self, command: Command) {
        self.undo.push(command);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.revision += 1;
    }

    /// Reverts the last command. Returns it (for status messages) if there was one.
    pub fn undo(&mut self, doc: &mut Document) -> Option<&Command> {
        let mut command = self.undo.pop()?;
        command.revert(doc);
        self.redo.push(command);
        self.revision += 1;
        self.redo.last()
    }

    /// Re-applies the last undone command, if any.
    pub fn redo(&mut self, doc: &mut Document) -> Option<&Command> {
        let mut command = self.redo.pop()?;
        command.apply(doc);
        self.undo.push(command);
        self.revision += 1;
        self.undo.last()
    }

    /// Changes whenever a command is recorded, undone or redone. Lets a
    /// caller recognize that its last recorded command is still on top
    /// (to merge a series of small edits into one undo step).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The command the next undo (`undo == true`) or redo would run.
    pub fn next(&self, undo: bool) -> Option<&Command> {
        if undo {
            self.undo.last()
        } else {
            self.redo.last()
        }
    }

    /// Mutable access to the command the next undo or redo would run.
    pub fn next_mut(&mut self, undo: bool) -> Option<&mut Command> {
        if undo {
            self.undo.last_mut()
        } else {
            self.redo.last_mut()
        }
    }

    /// `true` if there is something to undo.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// `true` if there is something to redo.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use chrono::Local;

    use super::*;
    use crate::editor::document::DocumentSource;
    use crate::editor::geom::Rect;
    use crate::editor::style::Color;

    fn doc() -> Document {
        Document::new(
            RgbaImage::new(100, 80),
            DocumentSource::Clipboard,
            Local::now(),
        )
    }

    fn add(doc: &mut Document, history: &mut History, kind: ShapeKind) -> ShapeId {
        let id = doc.allocate_id();
        let shape = Shape::new(id, kind, Style::default());
        history.execute(
            Command::AddShape {
                index: doc.shapes().len(),
                shape,
            },
            doc,
        );
        id
    }

    fn rect(x: f32) -> ShapeKind {
        ShapeKind::Rect {
            rect: Rect::new(x, 0.0, 10.0, 10.0),
        }
    }

    fn step(x: f32) -> ShapeKind {
        ShapeKind::Step {
            center: Point::new(x, 10.0),
        }
    }

    fn ids(doc: &Document) -> Vec<ShapeId> {
        doc.shapes().iter().map(|s| s.id).collect()
    }

    #[test]
    fn add_undo_redo() {
        let (mut d, mut h) = (doc(), History::default());
        let a = add(&mut d, &mut h, rect(0.0));
        let b = add(&mut d, &mut h, rect(20.0));
        assert_eq!(ids(&d), [a, b]);
        assert!(h.undo(&mut d).is_some());
        assert_eq!(ids(&d), [a]);
        assert!(h.can_redo());
        assert!(h.redo(&mut d).is_some());
        assert_eq!(ids(&d), [a, b]);
        assert!(h.redo(&mut d).is_none());
    }

    #[test]
    fn new_command_clears_redo() {
        let (mut d, mut h) = (doc(), History::default());
        add(&mut d, &mut h, rect(0.0));
        h.undo(&mut d);
        assert!(h.can_redo());
        add(&mut d, &mut h, rect(5.0));
        assert!(!h.can_redo());
    }

    #[test]
    fn delete_several_restores_z_order_on_undo() {
        let (mut d, mut h) = (doc(), History::default());
        let ids_before: Vec<_> = (0..5)
            .map(|i| add(&mut d, &mut h, rect(i as f32)))
            .collect();
        let remove = Command::remove_shapes(&d, &[ids_before[1], ids_before[3]]).expect("found");
        h.execute(remove, &mut d);
        assert_eq!(ids(&d), [ids_before[0], ids_before[2], ids_before[4]]);
        h.undo(&mut d);
        assert_eq!(ids(&d), ids_before);
        h.redo(&mut d);
        assert_eq!(ids(&d), [ids_before[0], ids_before[2], ids_before[4]]);
    }

    #[test]
    fn move_resize_and_style_round_trip() {
        let (mut d, mut h) = (doc(), History::default());
        let a = add(&mut d, &mut h, rect(0.0));
        let original = d.shape(a).cloned().expect("exists");

        h.execute(
            Command::MoveShapes {
                ids: vec![a],
                delta: Point::new(5.0, 7.0),
            },
            &mut d,
        );
        assert_eq!(
            d.shape(a).map(Shape::bounds),
            Some(Rect::new(5.0, 7.0, 10.0, 10.0))
        );

        // A live resize: the document is already changed, the command holds the old geometry.
        let before = d.shape(a).map(|s| s.kind.clone()).expect("exists");
        if let Some(s) = d.shape_mut(a) {
            s.kind = ShapeKind::Rect {
                rect: Rect::new(5.0, 7.0, 40.0, 30.0),
            };
        }
        h.record(Command::ResizeShape {
            id: a,
            kind: before,
        });

        let style = Style {
            stroke: Color::BLACK,
            ..Style::default()
        };
        h.execute(Command::ChangeStyle { id: a, style }, &mut d);
        assert_eq!(d.shape(a).map(|s| s.style.stroke), Some(Color::BLACK));

        h.undo(&mut d);
        h.undo(&mut d);
        h.undo(&mut d);
        assert_eq!(d.shape(a), Some(&original));
        h.redo(&mut d);
        h.redo(&mut d);
        h.redo(&mut d);
        let s = d.shape(a).expect("exists");
        assert_eq!(s.bounds(), Rect::new(5.0, 7.0, 40.0, 30.0));
        assert_eq!(s.style.stroke, Color::BLACK);
    }

    #[test]
    fn crop_shifts_shapes_and_swaps_image() {
        let (mut d, mut h) = (doc(), History::default());
        let a = add(&mut d, &mut h, rect(30.0));
        let outside = add(&mut d, &mut h, rect(-50.0));
        h.execute(
            Command::Crop {
                image: RgbaImage::new(40, 30),
                offset: Point::new(20.0, 10.0),
            },
            &mut d,
        );
        assert_eq!((d.width(), d.height()), (40, 30));
        assert_eq!(
            d.shape(a).map(Shape::bounds),
            Some(Rect::new(10.0, -10.0, 10.0, 10.0))
        );
        // Shapes outside the crop are kept (clipped on export).
        assert_eq!(
            d.shape(outside).map(Shape::bounds),
            Some(Rect::new(-70.0, -10.0, 10.0, 10.0))
        );

        h.undo(&mut d);
        assert_eq!((d.width(), d.height()), (100, 80));
        assert_eq!(
            d.shape(a).map(Shape::bounds),
            Some(Rect::new(30.0, 0.0, 10.0, 10.0))
        );
        h.redo(&mut d);
        assert_eq!((d.width(), d.height()), (40, 30));
        assert_eq!(
            d.shape(a).map(Shape::bounds),
            Some(Rect::new(10.0, -10.0, 10.0, 10.0))
        );
    }

    #[test]
    fn step_labels_renumber_on_delete_and_undo() {
        let (mut d, mut h) = (doc(), History::default());
        let s1 = add(&mut d, &mut h, step(10.0));
        let r = add(&mut d, &mut h, rect(0.0));
        let s2 = add(&mut d, &mut h, step(30.0));
        let s3 = add(&mut d, &mut h, step(50.0));
        assert_eq!(d.step_number(s1), Some(1));
        assert_eq!(d.step_number(s2), Some(2));
        assert_eq!(d.step_number(s3), Some(3));
        assert_eq!(d.step_number(r), None);
        assert_eq!(d.next_step_number(), 4);

        let remove = Command::remove_shapes(&d, &[s1]).expect("found");
        h.execute(remove, &mut d);
        assert_eq!(d.step_number(s2), Some(1));
        assert_eq!(d.step_number(s3), Some(2));
        assert_eq!(d.next_step_number(), 3);

        h.undo(&mut d);
        assert_eq!(d.step_number(s1), Some(1));
        assert_eq!(d.step_number(s3), Some(3));
    }

    /// An image whose every pixel is distinct, to detect any misplaced pixel.
    fn numbered_image(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([x as u8, y as u8, (x * y) as u8, 255])
        })
    }

    fn rotate(quarter_turns: u8) -> Command {
        Command::transform_image(ImageTransform::Rotate { quarter_turns })
    }

    #[test]
    fn rotate_swaps_size_and_undo_redo_round_trip() {
        let mut d = Document::new(
            numbered_image(100, 80),
            DocumentSource::Clipboard,
            Local::now(),
        );
        let mut h = History::default();
        let a = add(&mut d, &mut h, rect(30.0));
        let original = (d.image().clone(), d.shapes().to_vec());

        h.execute(rotate(1), &mut d);
        assert_eq!((d.width(), d.height()), (80, 100));
        assert_eq!(
            d.shape(a).map(Shape::bounds),
            Some(Rect::new(70.0, 30.0, 10.0, 10.0))
        );
        assert_eq!(h.next(true).map(Command::label), Some("rotate clockwise"));

        h.undo(&mut d);
        assert_eq!((d.image().clone(), d.shapes().to_vec()), original);
        h.redo(&mut d);
        assert_eq!((d.width(), d.height()), (80, 100));
        assert_eq!(
            d.shape(a).map(Shape::bounds),
            Some(Rect::new(70.0, 30.0, 10.0, 10.0))
        );
    }

    #[test]
    fn mixed_transform_sequence_undoes_exactly() {
        // rotate → draw → flip → undo → undo, with off-grid coordinates.
        let mut d = Document::new(
            numbered_image(100, 80),
            DocumentSource::Clipboard,
            Local::now(),
        );
        let mut h = History::default();
        let a = add(
            &mut d,
            &mut h,
            ShapeKind::Line {
                from: Point::new(0.1, 0.2),
                to: Point::new(33.333, 77.7),
            },
        );
        let start = (d.image().clone(), d.shapes().to_vec());

        h.execute(rotate(1), &mut d);
        let rotated = (d.image().clone(), d.shapes().to_vec());
        let b = add(&mut d, &mut h, rect(5.0));
        h.execute(
            Command::transform_image(ImageTransform::FLIP_VERTICAL),
            &mut d,
        );
        assert_eq!((d.width(), d.height()), (80, 100));
        assert_eq!(
            d.shape(b).map(Shape::bounds),
            Some(Rect::new(5.0, 90.0, 10.0, 10.0))
        );

        h.undo(&mut d); // flip
        h.undo(&mut d); // draw
        assert_eq!((d.image().clone(), d.shapes().to_vec()), rotated);
        h.undo(&mut d); // rotate
        assert_eq!(
            (d.image().clone(), d.shapes().to_vec()),
            start,
            "exact, including off-grid {a:?}"
        );
        // And forward again.
        h.redo(&mut d);
        h.redo(&mut d);
        h.redo(&mut d);
        assert_eq!(
            d.shape(b).map(Shape::bounds),
            Some(Rect::new(5.0, 90.0, 10.0, 10.0))
        );
    }

    #[test]
    fn four_rotations_and_two_flips_restore_the_document() {
        let mut d = Document::new(
            numbered_image(100, 80),
            DocumentSource::Clipboard,
            Local::now(),
        );
        let mut h = History::default();
        add(&mut d, &mut h, rect(30.25));
        add(&mut d, &mut h, step(12.5));
        let original = (d.image().clone(), d.shapes().to_vec());
        for _ in 0..4 {
            h.execute(rotate(3), &mut d);
        }
        assert_eq!((d.image().clone(), d.shapes().to_vec()), original);
        for _ in 0..2 {
            h.execute(
                Command::transform_image(ImageTransform::FLIP_HORIZONTAL),
                &mut d,
            );
        }
        assert_eq!((d.image().clone(), d.shapes().to_vec()), original);
    }

    #[test]
    fn prepared_images_are_used_for_apply_and_undo() {
        let mut d = Document::new(
            numbered_image(4, 2),
            DocumentSource::Clipboard,
            Local::now(),
        );
        let mut h = History::default();
        let original = d.image().clone();
        let mut command = rotate(2);
        // A marker image proves the prepared result is taken as is.
        let marker = RgbaImage::from_pixel(4, 2, image::Rgba([1, 2, 3, 4]));
        command.prepare_image(marker.clone());
        h.execute(command, &mut d);
        assert_eq!(d.image(), &marker);

        // The worker computes the undo result from the current image.
        let inverse = h
            .next(true)
            .and_then(|c| c.image_transform(false))
            .expect("transform");
        let undone = inverse.apply_image(&ImageTransform::ROTATE_180.apply_image(&original));
        if let Some(c) = h.next_mut(true) {
            c.prepare_image(undone);
        }
        h.undo(&mut d);
        assert_eq!(d.image(), &original);
    }

    #[test]
    fn history_is_bounded() {
        let (mut d, mut h) = (doc(), History::default());
        for i in 0..(MAX_UNDO + 10) {
            add(&mut d, &mut h, rect(i as f32));
        }
        let mut undone = 0;
        while h.undo(&mut d).is_some() {
            undone += 1;
        }
        assert_eq!(undone, MAX_UNDO);
        assert_eq!(d.shapes().len(), 10);
    }
}
