//! Interactive editing: tools, selection, gestures and keyboard commands.
//!
//! [`Editor`] is UI-independent: the UI forwards pointer events in image
//! coordinates (with a hit tolerance already converted from screen pixels)
//! and renders [`Editor::document`], [`Editor::preview`] and the selection.
//!
//! Gestures change the document live while the mouse moves (so rendering
//! needs no special cases) and record one already-applied command on
//! release, so every gesture is a single undo step. Esc restores the state
//! from the start of the gesture.

use std::collections::HashMap;

use image::RgbaImage;

use super::document::Document;
use super::geom::{snap_45, square_corner, Point, Rect};
use super::history::{Command, History};
use super::layers::{self, LayerMove};
use super::packed::PackedImage;
use super::shape::{resize_rect, Handle, LayerMeta, Shape, ShapeId, ShapeKind, TEXT_PADDING};
use super::smooth;
use super::style::{Color, Font, Style};
use super::transform::ImageTransform;

/// Annotation tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolKind {
    /// Select, move and resize shapes.
    Select,
    /// Rectangles.
    Rectangle,
    /// Ellipses.
    Ellipse,
    /// X marks (two crossing diagonals).
    Cross,
    /// Straight lines.
    Line,
    /// Arrows.
    Arrow,
    /// Freehand strokes.
    Freehand,
    /// Text boxes.
    Text,
    /// Speech bubbles.
    Bubble,
    /// Numbered step labels.
    Step,
    /// Highlighter (rectangle, or freehand marker).
    Highlight,
    /// Pixelate or blur an area.
    Obfuscate,
    /// Pick a color from the image (eyedropper).
    Pipette,
    /// Crop the image.
    Crop,
}

/// Keyboard modifiers held during a pointer event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Shift: square/circle, 45° snapping, add to selection, 10 px nudge.
    pub shift: bool,
    /// Control.
    pub ctrl: bool,
}

/// Keys the editor handles itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Cancel the gesture, else clear the selection.
    Escape,
    /// Delete the selection.
    Delete,
    /// Nudge left.
    Left,
    /// Nudge right.
    Right,
    /// Nudge up.
    Up,
    /// Nudge down.
    Down,
    /// Apply the crop.
    Enter,
}

/// How a layer row in the layers panel was clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerClick {
    /// Plain click: select only this layer.
    Single,
    /// Ctrl+click: add or remove it.
    Toggle,
    /// Shift+click: select the range from the last clicked layer.
    Range,
}

/// Mouse cursor the canvas should show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    /// Arrow.
    Default,
    /// Precise crosshair (drawing tools, point handles).
    Crosshair,
    /// Four-way move.
    Move,
    /// Diagonal resize ↖↘.
    ResizeNwse,
    /// Diagonal resize ↗↙.
    ResizeNesw,
    /// Vertical resize.
    ResizeNs,
    /// Horizontal resize.
    ResizeEw,
}

/// Where a color picked with the pipette goes (see [`Editor::pipette_target`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipetteTarget {
    /// The selected shapes (this many).
    Selection(usize),
    /// New shapes of this tool.
    Tool(ToolKind),
    /// New shapes of every drawing tool.
    AllTools,
}

/// Tools whose shapes have a line/text color.
const COLOR_TOOLS: [ToolKind; 10] = [
    ToolKind::Rectangle,
    ToolKind::Ellipse,
    ToolKind::Cross,
    ToolKind::Line,
    ToolKind::Arrow,
    ToolKind::Freehand,
    ToolKind::Text,
    ToolKind::Bubble,
    ToolKind::Step,
    ToolKind::Highlight,
];

/// Whether the shapes of `tool` have a fill color.
fn has_fill(tool: ToolKind) -> bool {
    matches!(
        tool,
        ToolKind::Rectangle | ToolKind::Ellipse | ToolKind::Text | ToolKind::Bubble
    )
}

impl Handle {
    /// Resize cursor pointing in the direction this handle drags.
    fn cursor(self) -> Cursor {
        match self {
            Handle::TopLeft | Handle::BottomRight => Cursor::ResizeNwse,
            Handle::TopRight | Handle::BottomLeft => Cursor::ResizeNesw,
            Handle::Top | Handle::Bottom => Cursor::ResizeNs,
            Handle::Left | Handle::Right => Cursor::ResizeEw,
            Handle::Start | Handle::End | Handle::Tail => Cursor::Crosshair,
        }
    }
}

/// Minimum extent (image pixels) of a drawn shape; smaller drags are
/// treated as accidental clicks and discarded.
const MIN_DRAW_SIZE: f32 = 3.0;

/// Default styles for new shapes, per tool, plus tool behavior settings.
/// Kept by the application across documents.
#[derive(Debug, Clone)]
pub struct ToolDefaults {
    styles: HashMap<ToolKind, Style>,
    /// Switch back to Select after drawing (the new shape is selected
    /// either way).
    pub select_after_draw: bool,
    /// The highlight tool draws freehand marker strokes instead of rectangles.
    pub highlight_marker: bool,
}

impl Default for ToolDefaults {
    fn default() -> Self {
        let base = Style::default();
        let mut styles = HashMap::new();
        for tool in [
            ToolKind::Rectangle,
            ToolKind::Ellipse,
            ToolKind::Cross,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Freehand,
        ] {
            styles.insert(tool, base.clone());
        }
        let mut text = base.clone();
        text.font.size = 24.0;
        styles.insert(ToolKind::Text, text);

        let mut bubble = base.clone();
        bubble.stroke = Color::BLACK;
        bubble.stroke_width = 2.0;
        bubble.fill = Some(Color::WHITE);
        bubble.corner_radius = 10.0;
        bubble.font.size = 18.0;
        styles.insert(ToolKind::Bubble, bubble);

        let mut step = base.clone();
        step.font.size = 18.0;
        step.font.bold = true;
        styles.insert(ToolKind::Step, step);

        let mut highlight = base;
        highlight.stroke = Color::YELLOW;
        highlight.stroke_width = 16.0;
        highlight.opacity = 0.4;
        styles.insert(ToolKind::Highlight, highlight);
        styles.insert(ToolKind::Obfuscate, Style::default());

        Self {
            styles,
            select_after_draw: false,
            highlight_marker: false,
        }
    }
}

impl ToolDefaults {
    /// Style for new shapes of `tool`.
    pub fn style(&self, tool: ToolKind) -> Style {
        self.styles.get(&tool).cloned().unwrap_or_default()
    }

    /// Sets the style for new shapes of `tool`.
    pub fn set_style(&mut self, tool: ToolKind, style: Style) {
        self.styles.insert(tool, style);
    }
}

/// The tool that draws shapes like `shape` (whose defaults it uses).
pub fn tool_for(shape: &Shape) -> ToolKind {
    match shape.kind {
        ShapeKind::Rect { .. } => ToolKind::Rectangle,
        ShapeKind::Ellipse { .. } => ToolKind::Ellipse,
        ShapeKind::Cross { .. } => ToolKind::Cross,
        ShapeKind::Line { .. } => ToolKind::Line,
        ShapeKind::Arrow { .. } => ToolKind::Arrow,
        ShapeKind::Freehand { .. } => ToolKind::Freehand,
        ShapeKind::Highlight { .. } | ShapeKind::Marker { .. } => ToolKind::Highlight,
        ShapeKind::Obfuscate { .. } => ToolKind::Obfuscate,
        ShapeKind::Text { .. } => ToolKind::Text,
        ShapeKind::Bubble { .. } => ToolKind::Bubble,
        ShapeKind::Step { .. } => ToolKind::Step,
        // No tool draws image layers; they only have an opacity (see the options bar).
        ShapeKind::Image { .. } => ToolKind::Select,
    }
}

/// A pointer interaction in progress.
#[derive(Debug, Clone)]
enum Gesture {
    /// Dragging the selected shapes.
    Move {
        start: Point,
        originals: Vec<Shape>,
        delta: Point,
    },
    /// Dragging a handle of the single selected shape.
    Resize {
        start: Point,
        handle: Handle,
        original: Shape,
    },
    /// Drawing a new shape (not yet in the document).
    Draw { start: Point, shape: Shape },
    /// Drawing, moving or resizing the crop rectangle.
    Crop {
        start: Point,
        mode: CropMode,
        original: Rect,
    },
}

/// What a crop gesture does with the crop rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CropMode {
    /// Draw a new rectangle from the press position.
    New,
    /// Move the rectangle.
    Move,
    /// Drag one of its handles.
    Resize(Handle),
}

/// Measures laid-out text. Implemented by the renderer (real fonts) and
/// faked in tests, so the editor needs no font access itself.
pub trait TextMeasure {
    /// Width and height of `text` set in `font`, wrapped at `max_width` if
    /// given. Empty text measures like one empty line.
    fn measure(&self, text: &str, font: &Font, max_width: Option<f32>) -> (f32, f32);
}

/// Inline editing of a text or speech bubble shape (which is in the
/// document while being edited, but recorded in the history only when the
/// edit finishes).
#[derive(Debug, Clone)]
struct TextEdit {
    id: ShapeId,
    /// Geometry and style before editing; `None` for a shape created by this edit.
    original: Option<(ShapeKind, Style)>,
    /// The box never shrinks below this height (the size it was dragged to).
    min_height: f32,
}

/// What the tool options bar shows and edits.
#[derive(Debug, Clone, PartialEq)]
pub struct OptionsTarget {
    /// Tool whose options apply (for a shape: the tool that draws it).
    pub tool: ToolKind,
    /// Current style values.
    pub style: Style,
    /// Number of shapes edited; 0 when editing the tool's defaults.
    pub shapes: usize,
}

/// The last style change, to merge a series of changes of the same option
/// (dragging a slider) into one undo step.
#[derive(Debug, Clone, PartialEq)]
struct StyleMerge {
    field: &'static str,
    ids: Vec<ShapeId>,
    revision: u64,
}

/// What a drag from the canvas onto another tab copies (see
/// [`Editor::take_drag_out`]).
#[derive(Debug, Clone)]
pub enum DragOut {
    /// The grabbed shapes as they were before the drag, bottom to top.
    Shapes(Vec<Shape>),
    /// Nothing was grabbed (empty area): the whole picture.
    Picture,
}

/// Default size of a text box created by a click (before typing).
const TEXT_CLICK_MIN: f32 = 10.0;

/// Editing state of one document.
pub struct Editor {
    doc: Document,
    history: History,
    selection: Vec<ShapeId>,
    tool: ToolKind,
    gesture: Option<Gesture>,
    text_edit: Option<TextEdit>,
    /// Pending crop rectangle (Crop tool), in image pixels.
    crop: Option<Rect>,
    style_merge: Option<StyleMerge>,
    /// Last layer clicked in the panel or on the canvas (start of a Shift+click range).
    layer_anchor: Option<ShapeId>,
    /// The tool active before the pipette: it receives the picked color
    /// (Esc switches back to it; a pick stays on the pipette).
    pipette_return: ToolKind,
    /// Default styles and tool settings.
    pub defaults: ToolDefaults,
}

impl Editor {
    /// Starts editing `doc`.
    pub fn new(doc: Document, defaults: ToolDefaults) -> Self {
        Self {
            doc,
            history: History::default(),
            selection: Vec::new(),
            tool: ToolKind::Select,
            gesture: None,
            text_edit: None,
            crop: None,
            style_merge: None,
            layer_anchor: None,
            pipette_return: ToolKind::Select,
            defaults,
        }
    }

    /// `true` if the options bar and style changes apply to the selection
    /// (with Select and the drawing tools, which select what they drew).
    fn edits_selection(&self) -> bool {
        !matches!(self.tool, ToolKind::Crop | ToolKind::Pipette)
    }

    /// What the options bar should show: the edited text, else the
    /// selection (first selected shape's values), else the drawing tool's
    /// defaults. `None` for Select without selection, Crop and the pipette.
    pub fn options_target(&self) -> Option<OptionsTarget> {
        if let Some(shape) = self.editing_text() {
            return Some(OptionsTarget {
                tool: tool_for(shape),
                style: shape.style.clone(),
                shapes: 1,
            });
        }
        if self.edits_selection() {
            if let Some(first) = self.selection.first().and_then(|&id| self.doc.shape(id)) {
                return Some(OptionsTarget {
                    tool: tool_for(first),
                    style: first.style.clone(),
                    shapes: self.selection.len(),
                });
            }
        }
        (!matches!(
            self.tool,
            ToolKind::Select | ToolKind::Crop | ToolKind::Pipette
        ))
        .then(|| OptionsTarget {
            tool: self.tool,
            style: self.defaults.style(self.tool),
            shapes: 0,
        })
    }

    /// Changes a style option (`f`) of the options target: the edited text,
    /// else the selected shapes (undoable; consecutive changes of the same
    /// `field` on the same shapes merge into one undo step), else the
    /// current tool's defaults for new shapes. With a drawing tool, changing
    /// shapes it draws (the one just drawn) also sets up the next ones.
    pub fn change_style(
        &mut self,
        field: &'static str,
        f: impl Fn(&mut Style),
        measure: &dyn TextMeasure,
    ) {
        if let Some(edit) = &self.text_edit {
            // Recorded together with the text when the edit finishes.
            let (id, is_new) = (edit.id, edit.original.is_none());
            if let Some(shape) = self.doc.shape_mut(id) {
                f(&mut shape.style);
                if is_new {
                    // Configuring the text being typed also sets up the next one.
                    self.defaults
                        .set_style(tool_for(shape), shape.style.clone());
                }
            }
            self.refit_edit(measure);
            return;
        }
        let targets: Vec<ShapeId> = if self.edits_selection() {
            let doc = &self.doc;
            self.selection
                .iter()
                .copied()
                .filter(|&id| doc.shape(id).is_some_and(|s| !s.layer.locked))
                .collect()
        } else {
            Vec::new()
        };
        if targets.is_empty() {
            if !matches!(
                self.tool,
                ToolKind::Select | ToolKind::Crop | ToolKind::Pipette
            ) {
                let mut style = self.defaults.style(self.tool);
                f(&mut style);
                self.defaults.set_style(self.tool, style);
            }
            return;
        }

        let mut commands = Vec::new();
        let mut changed = false;
        for &id in &targets {
            let Some(shape) = self.doc.shape_mut(id) else {
                continue;
            };
            let (old_style, old_kind) = (shape.style.clone(), shape.kind.clone());
            f(&mut shape.style);
            changed |= shape.style != old_style;
            let is_text = shape_text(shape).is_some();
            if is_text {
                fit_text_box(shape, measure, 0.0);
            }
            // Every target is recorded (even if unchanged now), so a merged
            // later change of it is undoable too.
            commands.push(Command::ChangeStyle {
                id,
                style: old_style,
            });
            if is_text {
                commands.push(Command::ResizeShape { id, kind: old_kind });
            }
        }
        if !changed {
            return;
        }
        let tool = self.tool;
        if tool != ToolKind::Select
            && targets
                .iter()
                .any(|&id| self.doc.shape(id).is_some_and(|s| tool_for(s) == tool))
        {
            let mut style = self.defaults.style(tool);
            f(&mut style);
            self.defaults.set_style(tool, style);
        }
        let merge = self.style_merge.as_ref().is_some_and(|m| {
            m.field == field && m.ids == targets && m.revision == self.history.revision()
        });
        // A merged change records nothing: the batch of the series' first
        // change still holds the styles from before the series.
        if !merge {
            self.history.record(Command::Batch(commands));
        }
        self.style_merge = Some(StyleMerge {
            field,
            ids: targets,
            revision: self.history.revision(),
        });
    }

    /// Ends a series of merged style changes: the next change is a new undo
    /// step (a slider was released).
    pub fn end_style_merge(&mut self) {
        self.style_merge = None;
    }

    /// Where a color picked with the pipette goes: the shapes selected
    /// before it was picked (also the one just drawn), else the tool active
    /// before it, else (Select,
    /// Crop, Blur / Pixelate) every drawing tool.
    pub fn pipette_target(&self) -> PipetteTarget {
        let tool = self.pipette_return;
        let doc = &self.doc;
        let n = self
            .selection
            .iter()
            .filter(|&&id| doc.shape(id).is_some_and(Shape::is_editable))
            .count();
        if n > 0 {
            return PipetteTarget::Selection(n);
        }
        if COLOR_TOOLS.contains(&tool) {
            PipetteTarget::Tool(tool)
        } else {
            PipetteTarget::AllTools
        }
    }

    /// Applies `color`, picked with the pipette, as the line/text color (or
    /// with `fill` the fill color) of the [`pipette_target`](Self::pipette_target).
    /// The pipette stays active, so several colors can be picked in a row.
    /// Recoloring shapes is one undo step. Returns where the color went, or
    /// `None` if nothing there has a fill.
    pub fn apply_picked_color(
        &mut self,
        color: Color,
        fill: bool,
        measure: &dyn TextMeasure,
    ) -> Option<PipetteTarget> {
        if self.tool != ToolKind::Pipette {
            return None;
        }
        let set = move |s: &mut Style| {
            if fill {
                s.fill = Some(color);
            } else {
                s.stroke = color;
            }
        };
        match self.pipette_target() {
            PipetteTarget::Selection(_) => {
                let selection = self.selection.clone();
                let doc = &self.doc;
                // Image layers have no color.
                self.selection.retain(|&id| {
                    doc.shape(id).is_some_and(|s| {
                        s.is_editable()
                            && !matches!(s.kind, ShapeKind::Image { .. })
                            && (!fill || has_fill(tool_for(s)))
                    })
                });
                let n = self.selection.len();
                if n > 0 {
                    // Its own undo step, also right after another pick.
                    self.end_style_merge();
                    // change_style recolors the selection only in Select.
                    self.tool = ToolKind::Select;
                    self.change_style("pipette", set, measure);
                    self.tool = ToolKind::Pipette;
                    self.end_style_merge();
                }
                self.selection = selection;
                (n > 0).then_some(PipetteTarget::Selection(n))
            }
            PipetteTarget::Tool(tool) => (!fill || has_fill(tool)).then(|| {
                let mut style = self.defaults.style(tool);
                set(&mut style);
                self.defaults.set_style(tool, style);
                PipetteTarget::Tool(tool)
            }),
            PipetteTarget::AllTools => {
                for tool in COLOR_TOOLS.into_iter().filter(|&t| !fill || has_fill(t)) {
                    let mut style = self.defaults.style(tool);
                    set(&mut style);
                    self.defaults.set_style(tool, style);
                }
                Some(PipetteTarget::AllTools)
            }
        }
    }

    /// Ctrl+wheel at `p`: if it lies on a selected obfuscation area,
    /// changes the strength of the selected areas by `steps` (undoable;
    /// consecutive steps merge into one undo step). Returns `false` if `p`
    /// is not on one (the wheel then zooms).
    pub fn adjust_strength_at(&mut self, p: Point, steps: i32) -> bool {
        if !self.edits_selection() || self.gesture.is_some() || self.text_edit.is_some() {
            return false;
        }
        let doc = &self.doc;
        let on_area = self
            .selection
            .iter()
            .filter_map(|&id| doc.shape(id))
            .any(|s| {
                matches!(s.kind, ShapeKind::Obfuscate { .. })
                    && s.is_editable()
                    && s.bounds().contains(p)
            });
        if !on_area {
            return false;
        }
        // The text measure is only used for text shapes, which an area is not.
        struct NoText;
        impl TextMeasure for NoText {
            fn measure(&self, _: &str, _: &Font, _: Option<f32>) -> (f32, f32) {
                (0.0, 0.0)
            }
        }
        self.change_style(
            "obfuscation-wheel",
            |s| {
                let value = i64::from(s.obfuscation.strength()) + i64::from(steps);
                s.obfuscation
                    .set_strength(value.clamp(0, i64::from(u32::MAX)) as u32);
            },
            &NoText,
        );
        true
    }

    /// The pending crop rectangle (Crop tool).
    pub fn crop_rect(&self) -> Option<Rect> {
        self.crop
    }

    /// Crops the image to the pending crop rectangle (one undo step) and
    /// switches to the Select tool. Shapes keep their position relative to
    /// the image content; shapes outside are kept (clipped on export),
    /// except obfuscation areas: they are clipped to the new image, or
    /// removed if entirely outside it (part of the same undo step).
    /// Returns `false` if there was nothing to crop.
    pub fn apply_crop(&mut self) -> bool {
        // Enter during a crop drag applies the rectangle as shown; cancelling
        // that gesture would bring back the pre-drag rectangle afterwards.
        if matches!(self.gesture, Some(Gesture::Crop { .. })) {
            self.gesture = None;
        } else {
            self.cancel_gesture();
        }
        let Some(rect) = self.crop.take() else {
            return false;
        };
        let image = self.doc.image();
        // Whole pixels only: snap the edges outwards to include partly covered pixels.
        let left = rect.x.floor().max(0.0) as u32;
        let top = rect.y.floor().max(0.0) as u32;
        let right = (rect.right().ceil().max(0.0) as u32).min(image.width());
        let bottom = (rect.bottom().ceil().max(0.0) as u32).min(image.height());
        if right <= left || bottom <= top {
            return false;
        }
        if (left, top, right, bottom) == (0, 0, image.width(), image.height()) {
            self.tool = ToolKind::Select;
            return false;
        }
        let cropped =
            image::imageops::crop_imm(image, left, top, right - left, bottom - top).to_image();
        let kept = Rect::new(
            left as f32,
            top as f32,
            (right - left) as f32,
            (bottom - top) as f32,
        );
        // Obfuscation areas are clipped to the new image, or removed if they
        // lie entirely outside it; in the same undo step.
        let mut commands = Vec::new();
        let mut outside = Vec::new();
        for shape in self.doc.shapes() {
            let ShapeKind::Obfuscate { rect } = shape.kind else {
                continue;
            };
            match rect.intersect(&kept) {
                Some(clipped) if clipped != rect => commands.push(Command::ResizeShape {
                    id: shape.id,
                    kind: ShapeKind::Obfuscate { rect: clipped },
                }),
                Some(_) => {}
                None => outside.push(shape.id),
            }
        }
        commands.extend(Command::remove_shapes(&self.doc, &outside));
        commands.push(Command::Crop {
            image: cropped,
            offset: Point::new(left as f32, top as f32),
        });
        let command = if commands.len() == 1 {
            commands.remove(0)
        } else {
            Command::Batch(commands)
        };
        self.history.execute(command, &mut self.doc);
        self.selection.clear();
        self.tool = ToolKind::Select;
        true
    }

    /// Rotates or flips the image with all annotations (one undo step).
    /// `prepared` is the transformed image if already computed (worker
    /// thread); otherwise it is computed here.
    ///
    /// A text being typed is committed first. A pending crop rectangle is
    /// discarded rather than transformed (simpler, and a crop is quickly
    /// redrawn). The selection is kept; its handles follow the shapes.
    pub fn transform_image(&mut self, transform: ImageTransform, prepared: Option<RgbaImage>) {
        self.cancel_gesture();
        self.finish_text_edit();
        self.crop = None;
        let mut command = Command::transform_image(transform);
        if let Some(image) = prepared {
            command.prepare_image(image);
        }
        self.history.execute(command, &mut self.doc);
    }

    /// The image transform the next undo (`undo == true`) or redo would
    /// run, if that step is a rotate/flip (to compute it ahead of time).
    pub fn next_image_transform(&self, undo: bool) -> Option<ImageTransform> {
        self.history.next(undo)?.image_transform(!undo)
    }

    /// Hands the next undo/redo step its precomputed image (see
    /// [`Self::next_image_transform`]).
    pub fn prepare_undo_redo(&mut self, undo: bool, image: RgbaImage) {
        if let Some(command) = self.history.next_mut(undo) {
            command.prepare_image(image);
        }
    }

    /// Changes whenever the undo history changes (to detect that a
    /// background computation is stale).
    pub fn history_revision(&self) -> u64 {
        self.history.revision()
    }

    /// Whether the document has a change that is not in the history yet
    /// (a text being typed).
    pub fn has_pending_edit(&self) -> bool {
        let Some(edit) = &self.text_edit else {
            return false;
        };
        let Some(shape) = self.doc.shape(edit.id) else {
            return false;
        };
        match &edit.original {
            None => shape_text(shape).is_some_and(|t| !t.trim().is_empty()),
            Some((kind, style)) => shape.kind != *kind || shape.style != *style,
        }
    }

    /// Ends whatever is in progress before the document goes to the
    /// background (another tab is shown): a gesture is cancelled, a text
    /// being typed is committed, merged style changes end.
    pub fn suspend(&mut self) {
        self.cancel_gesture();
        self.finish_text_edit();
        self.style_merge = None;
    }

    /// The image area, which bounds the crop rectangle.
    fn image_rect(&self) -> Rect {
        Rect::new(0.0, 0.0, self.doc.width() as f32, self.doc.height() as f32)
    }

    /// Starts a crop gesture at `p` (clamped into the image): on a handle of
    /// the pending rectangle it resizes it, inside it moves it, elsewhere a
    /// new rectangle is drawn.
    fn crop_press(&mut self, p: Point, tolerance: f32) {
        let p = clamp_point(p, &self.image_rect());
        let mode = match self.crop {
            Some(rect) => {
                let probe = Shape::new(ShapeId(0), ShapeKind::Rect { rect }, Style::default());
                match probe.handle_at(p, tolerance) {
                    Some(handle) => CropMode::Resize(handle),
                    None if rect.contains(p) => CropMode::Move,
                    None => CropMode::New,
                }
            }
            None => CropMode::New,
        };
        let original = match mode {
            CropMode::New => Rect::new(p.x, p.y, 0.0, 0.0),
            _ => self.crop.unwrap_or_default(),
        };
        self.crop = Some(original);
        self.gesture = Some(Gesture::Crop {
            start: p,
            mode,
            original,
        });
    }

    /// The text or speech bubble shape being edited inline.
    pub fn editing_text(&self) -> Option<&Shape> {
        self.text_edit.as_ref().and_then(|e| self.doc.shape(e.id))
    }

    /// Updates the text being edited and fits its box to it.
    pub fn set_edit_text(&mut self, text: &str, measure: &dyn TextMeasure) {
        let Some(edit) = &self.text_edit else {
            return;
        };
        let min_height = edit.min_height;
        if let Some(shape) = self.doc.shape_mut(edit.id) {
            if let ShapeKind::Text { text: t, .. } | ShapeKind::Bubble { text: t, .. } =
                &mut shape.kind
            {
                t.clear();
                t.push_str(text);
            }
            fit_text_box(shape, measure, min_height);
        }
    }

    /// Re-fits the edited box (e.g. after a font change).
    pub fn refit_edit(&mut self, measure: &dyn TextMeasure) {
        if let Some(text) = self
            .editing_text()
            .and_then(|s| shape_text(s).map(str::to_owned))
        {
            self.set_edit_text(&text, measure);
        }
    }

    /// Ends inline text editing, recording the edit as one undo step.
    /// Returns `false` if no text was being edited.
    pub fn finish_text_edit(&mut self) -> bool {
        let Some(edit) = self.text_edit.take() else {
            return false;
        };
        let Some(index) = self.doc.index_of(edit.id) else {
            return true;
        };
        let shape = self.doc.shapes[index].clone();
        let empty = shape_text(&shape).is_none_or(|t| t.trim().is_empty());
        match edit.original {
            // A new box left empty disappears without a trace.
            None if empty => {
                self.doc.shapes.remove(index);
            }
            None => {
                self.history.record(Command::AddShape { index, shape });
                self.select_drawn(edit.id);
            }
            // Clearing an existing text deletes it; undo brings the old text back.
            Some((kind, style)) if empty => {
                self.doc.shapes[index].kind = kind;
                self.doc.shapes[index].style = style;
                if let Some(command) = Command::remove_shapes(&self.doc, &[edit.id]) {
                    self.history.execute(command, &mut self.doc);
                }
            }
            Some((kind, style)) => {
                let mut commands = Vec::new();
                if shape.kind != kind {
                    commands.push(Command::ResizeShape { id: edit.id, kind });
                }
                if shape.style != style {
                    commands.push(Command::ChangeStyle { id: edit.id, style });
                }
                if !commands.is_empty() {
                    self.history.record(Command::Batch(commands));
                }
            }
        }
        true
    }

    /// Starts editing the text or speech bubble at `p` (double-click).
    /// Returns `false` if there is none.
    pub fn edit_text_at(&mut self, p: Point, tolerance: f32) -> bool {
        let Some(id) = self.doc.hit_test(p, tolerance) else {
            return false;
        };
        let is_text = self
            .doc
            .shape(id)
            .is_some_and(|s| matches!(s.kind, ShapeKind::Text { .. } | ShapeKind::Bubble { .. }));
        if !is_text {
            return false;
        }
        self.cancel_gesture();
        self.finish_text_edit();
        self.begin_text_edit(id);
        true
    }

    fn begin_text_edit(&mut self, id: ShapeId) {
        self.selection.clear();
        self.text_edit = Some(TextEdit {
            id,
            original: self
                .doc
                .shape(id)
                .map(|s| (s.kind.clone(), s.style.clone())),
            min_height: 0.0,
        });
    }

    /// The document.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Stores the compressed copy of the base image (see
    /// [`Document::image_to_pack`]).
    pub fn set_packed_image(&mut self, revision: u64, packed: PackedImage) {
        self.doc.set_packed_image(revision, packed);
    }

    /// Gives up the base image's raw pixels while the tab is in the
    /// background (see [`Document::release_pixels`]).
    pub fn release_image_pixels(&mut self) -> bool {
        self.doc.release_pixels()
    }

    /// Selected shapes, in selection order.
    pub fn selection(&self) -> &[ShapeId] {
        &self.selection
    }

    /// The active tool.
    pub fn tool(&self) -> ToolKind {
        self.tool
    }

    /// The shape being drawn (not yet part of the document).
    pub fn preview(&self) -> Option<&Shape> {
        match &self.gesture {
            Some(Gesture::Draw { shape, .. }) => Some(shape),
            _ => None,
        }
    }

    /// `true` while a mouse gesture is in progress.
    pub fn is_dragging(&self) -> bool {
        self.gesture.is_some()
    }

    /// `true` if there is something to undo.
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// `true` if there is something to redo.
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Resize handles to show: only for a single selected shape with the
    /// Select or a drawing tool, and not while moving it.
    pub fn handles(&self) -> Vec<(Handle, Point)> {
        if self.tool == ToolKind::Crop {
            return self
                .crop
                .map(|rect| {
                    Shape::new(ShapeId(0), ShapeKind::Rect { rect }, Style::default()).handles()
                })
                .unwrap_or_default();
        }
        if !self.edits_selection()
            || self.text_edit.is_some()
            || matches!(self.gesture, Some(Gesture::Move { .. }))
        {
            return Vec::new();
        }
        self.single_selected()
            .map(Shape::handles)
            .unwrap_or_default()
    }

    /// Switches tools (cancels a gesture; drawing tools clear the selection,
    /// the pipette keeps it to recolor it).
    pub fn set_tool(&mut self, tool: ToolKind) {
        self.cancel_gesture();
        self.finish_text_edit();
        self.crop = None;
        if !matches!(tool, ToolKind::Select | ToolKind::Pipette) {
            self.selection.clear();
        }
        if tool == ToolKind::Pipette && self.tool != ToolKind::Pipette {
            self.pipette_return = self.tool;
        }
        self.tool = tool;
    }

    /// Left button pressed at `p` (image coordinates).
    pub fn pointer_down(&mut self, p: Point, mods: Modifiers, tolerance: f32) {
        // A lost button-up (e.g. released outside the window) ends the old gesture.
        self.finish_gesture();
        // Clicking outside the text being edited just finishes the edit.
        if self.finish_text_edit() {
            return;
        }
        match self.tool {
            ToolKind::Select => self.select_press(p, mods, tolerance),
            ToolKind::Crop => self.crop_press(p, tolerance),
            // The UI samples the color (it needs the rendered image) and
            // calls `apply_picked_color`.
            ToolKind::Pipette => {}
            tool @ (ToolKind::Text | ToolKind::Bubble) => {
                // Clicking an existing text (or bubble, with the bubble tool) edits it.
                let hit = self
                    .doc
                    .hit_test(p, tolerance)
                    .filter(|&id| self.doc.shape(id).is_some_and(|s| tool_for(s) == tool));
                if self.press_handle(p, mods, tolerance) {
                    return;
                }
                if let Some(id) = hit {
                    self.begin_text_edit(id);
                    return;
                }
                self.selection.clear();
                self.gesture = Some(Gesture::Draw {
                    start: p,
                    shape: Shape::new(
                        ShapeId(0),
                        self.new_kind(tool, p),
                        self.defaults.style(tool),
                    ),
                });
            }
            tool => {
                // The handles of the shape just drawn still resize it.
                if self.press_handle(p, mods, tolerance) {
                    return;
                }
                let style = self.defaults.style(tool);
                let kind = self.new_kind(tool, p);
                self.selection.clear();
                self.gesture = Some(Gesture::Draw {
                    start: p,
                    shape: Shape::new(ShapeId(0), kind, style),
                });
            }
        }
    }

    /// Pointer moved to `p` (with or without a button pressed).
    pub fn pointer_move(&mut self, p: Point, mods: Modifiers) {
        let image_rect = self.image_rect();
        let Some(gesture) = &mut self.gesture else {
            return;
        };
        match gesture {
            Gesture::Crop {
                start,
                mode,
                original,
            } => {
                let p = clamp_point(p, &image_rect);
                let rect = match *mode {
                    CropMode::New => Rect::from_corners(*start, p),
                    CropMode::Move => {
                        // Keep the whole rectangle inside the image.
                        let d = p - *start;
                        let x = (original.x + d.x)
                            .clamp(0.0, (image_rect.width - original.width).max(0.0));
                        let y = (original.y + d.y)
                            .clamp(0.0, (image_rect.height - original.height).max(0.0));
                        Rect::new(x, y, original.width, original.height)
                    }
                    CropMode::Resize(handle) => resize_rect(original, handle, p - *start),
                };
                self.crop = rect
                    .intersect(&image_rect)
                    .or(Some(Rect::new(p.x, p.y, 0.0, 0.0)));
            }
            Gesture::Move {
                start,
                originals,
                delta,
            } => {
                *delta = p - *start;
                for original in originals.iter() {
                    if let Some(shape) = self.doc.shape_mut(original.id) {
                        let mut moved = original.clone();
                        moved.translate(*delta);
                        *shape = moved;
                    }
                }
            }
            Gesture::Resize {
                start,
                handle,
                original,
            } => {
                let mut resized = original.clone();
                let delta = match (&original.kind, *handle) {
                    // Shift keeps line/arrow ends on 45° angles around the other end.
                    (
                        ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to },
                        Handle::Start | Handle::End,
                    ) if mods.shift => {
                        let (fixed, moving) = if *handle == Handle::Start {
                            (*to, *from)
                        } else {
                            (*from, *to)
                        };
                        snap_45(fixed, p) - moving
                    }
                    _ => p - *start,
                };
                resized.resize(*handle, delta);
                if let Some(shape) = self.doc.shape_mut(original.id) {
                    shape.kind = resized.kind;
                }
            }
            Gesture::Draw { start, shape } => update_drawing(shape, *start, p, mods),
        }
    }

    /// Left button released at `p`: completes the gesture as one undo step.
    pub fn pointer_up(&mut self, p: Point, mods: Modifiers) {
        self.pointer_move(p, mods);
        self.finish_gesture();
    }

    /// Cursor to show at `p` when no button is pressed.
    pub fn cursor_at(&self, p: Point, tolerance: f32) -> Cursor {
        match &self.gesture {
            Some(Gesture::Move { .. }) => return Cursor::Move,
            Some(Gesture::Resize { handle, .. }) => return handle.cursor(),
            Some(Gesture::Draw { .. }) => return Cursor::Crosshair,
            Some(Gesture::Crop { mode, .. }) => {
                return match mode {
                    CropMode::Move => Cursor::Move,
                    CropMode::Resize(handle) => handle.cursor(),
                    CropMode::New => Cursor::Crosshair,
                };
            }
            None => {}
        }
        if self.tool == ToolKind::Crop {
            let Some(rect) = self.crop else {
                return Cursor::Crosshair;
            };
            let probe = Shape::new(ShapeId(0), ShapeKind::Rect { rect }, Style::default());
            return match probe.handle_at(p, tolerance) {
                Some(handle) => handle.cursor(),
                None if rect.contains(p) => Cursor::Move,
                None => Cursor::Crosshair,
            };
        }
        if self.tool == ToolKind::Pipette {
            return Cursor::Crosshair;
        }
        if let Some(handle) = self
            .single_selected()
            .and_then(|s| s.handle_at(p, tolerance))
        {
            return handle.cursor();
        }
        if self.tool != ToolKind::Select {
            return Cursor::Crosshair;
        }
        if self.doc.hit_test(p, tolerance).is_some() {
            Cursor::Move
        } else {
            Cursor::Default
        }
    }

    /// Handles a key; returns `false` if it was not used (the UI may then
    /// apply its own meaning, e.g. Esc switching to the Select tool).
    pub fn key(&mut self, key: Key, mods: Modifiers) -> bool {
        let step = if mods.shift { 10.0 } else { 1.0 };
        match key {
            Key::Enter => self.apply_crop(),
            Key::Escape => {
                if self.tool == ToolKind::Pipette {
                    // Back to the tool the pipette was picked from.
                    self.tool = self.pipette_return;
                    true
                } else if self.finish_text_edit() {
                    true
                } else if self.gesture.is_some() {
                    self.cancel_gesture();
                    true
                } else if self.crop.take().is_some() {
                    true
                } else if !self.selection.is_empty() {
                    self.selection.clear();
                    true
                } else {
                    false
                }
            }
            Key::Delete => self.delete_selection(),
            Key::Left => self.nudge(Point::new(-step, 0.0)),
            Key::Right => self.nudge(Point::new(step, 0.0)),
            Key::Up => self.nudge(Point::new(0.0, -step)),
            Key::Down => self.nudge(Point::new(0.0, step)),
        }
    }

    /// Deletes the selected shapes. Returns `false` if nothing was selected.
    /// Locked layers are kept (and stay selected).
    pub fn delete_selection(&mut self) -> bool {
        if self.gesture.is_some() || self.text_edit.is_some() {
            return false;
        }
        let doc = &self.doc;
        let unlocked: Vec<ShapeId> = self
            .selection
            .iter()
            .copied()
            .filter(|&id| doc.shape(id).is_some_and(|s| !s.layer.locked))
            .collect();
        let Some(command) = Command::remove_shapes(&self.doc, &unlocked) else {
            return false;
        };
        self.history.execute(command, &mut self.doc);
        self.selection.retain(|id| !unlocked.contains(id));
        true
    }

    /// `true` if [`Self::delete_selection`] would delete something.
    pub fn can_delete(&self) -> bool {
        self.selection
            .iter()
            .any(|&id| self.doc.shape(id).is_some_and(|s| !s.layer.locked))
    }

    /// Selects every shape that can be edited on the canvas (switching to
    /// the Select tool); hidden and locked layers are left out.
    pub fn select_all(&mut self) {
        self.set_tool(ToolKind::Select);
        self.selection = self
            .doc
            .shapes()
            .iter()
            .filter(|s| s.is_editable())
            .map(|s| s.id)
            .collect();
    }

    /// A click on a layer in the layers panel: selects it alone, toggles it
    /// (Ctrl) or selects the range from the last clicked layer (Shift).
    /// Locked and hidden layers can be selected here (to reorder them).
    pub fn select_layer(&mut self, id: ShapeId, click: LayerClick) {
        if self.doc.shape(id).is_none() {
            return;
        }
        self.cancel_gesture();
        self.finish_text_edit();
        if self.tool != ToolKind::Select {
            self.set_tool(ToolKind::Select);
        }
        match click {
            LayerClick::Single => self.selection = vec![id],
            LayerClick::Toggle => match self.selection.iter().position(|&s| s == id) {
                Some(i) => {
                    self.selection.remove(i);
                }
                None => self.selection.push(id),
            },
            LayerClick::Range => {
                let anchor = self.layer_anchor.and_then(|a| self.doc.index_of(a));
                let (Some(from), Some(to)) = (anchor, self.doc.index_of(id)) else {
                    self.selection = vec![id];
                    self.layer_anchor = Some(id);
                    return;
                };
                let (lo, hi) = (from.min(to), from.max(to));
                self.selection = self.doc.shapes()[lo..=hi].iter().map(|s| s.id).collect();
                // The anchor stays, so the next Shift+click redraws the range from it.
                return;
            }
        }
        self.layer_anchor = Some(id);
    }

    /// Clears the selection (click on empty panel space).
    pub fn clear_selection(&mut self) {
        self.cancel_gesture();
        self.finish_text_edit();
        self.selection.clear();
    }

    /// Restacks the selected layers (one undo step). `false` if nothing moved.
    pub fn move_layers(&mut self, movement: LayerMove) -> bool {
        self.cancel_gesture();
        self.finish_text_edit();
        let order: Vec<ShapeId> = self.doc.shapes().iter().map(|s| s.id).collect();
        let Some(order) = layers::reorder(&order, &self.selection, movement) else {
            return false;
        };
        self.history
            .execute(Command::Reorder { order }, &mut self.doc);
        true
    }

    /// Copies the selected layers, each directly above its original, and
    /// selects the copies (one undo step). `false` if nothing was selected.
    pub fn duplicate_selection(&mut self) -> bool {
        self.cancel_gesture();
        self.finish_text_edit();
        let mut copies = Vec::new();
        // Bottom-up, so every earlier insert shifts the later positions by one.
        for (index, shape) in self.doc.shapes().iter().enumerate() {
            if !self.selection.contains(&shape.id) {
                continue;
            }
            let mut copy = shape.clone();
            copy.layer.locked = false;
            match &mut copy.layer.custom_name {
                Some(name) => name.push_str(" copy"),
                None => copy.layer.copies = copy.layer.copies.saturating_add(1),
            }
            copies.push((index + copies.len() + 1, copy));
        }
        if copies.is_empty() {
            return false;
        }
        for (_, copy) in &mut copies {
            copy.id = self.doc.allocate_id();
        }
        self.selection = copies.iter().map(|(_, c)| c.id).collect();
        self.history
            .execute(Command::Duplicate { copies }, &mut self.doc);
        true
    }

    /// Copies of the selected shapes, bottom to top (to copy them into
    /// another document).
    pub fn selected_shapes(&self) -> Vec<Shape> {
        self.doc
            .shapes()
            .iter()
            .filter(|s| self.selection.contains(&s.id))
            .cloned()
            .collect()
    }

    /// A Select tool drag left the canvas towards another tab: ends the
    /// gesture without changing anything (moved or resized shapes go back)
    /// and says what to copy. `None` for other tools and gestures.
    pub fn take_drag_out(&mut self) -> Option<DragOut> {
        if self.tool != ToolKind::Select {
            return None;
        }
        let grabbed: Vec<ShapeId> = match &self.gesture {
            Some(Gesture::Move { originals, .. }) => originals.iter().map(|s| s.id).collect(),
            Some(Gesture::Resize { original, .. }) => vec![original.id],
            None => return Some(DragOut::Picture),
            Some(_) => return None,
        };
        self.cancel_gesture();
        let shapes: Vec<Shape> = self
            .doc
            .shapes()
            .iter()
            .filter(|s| grabbed.contains(&s.id))
            .cloned()
            .collect();
        (!shapes.is_empty()).then_some(DragOut::Shapes(shapes))
    }

    /// Inserts `shapes` from another document on top, as one undo step,
    /// moved (by whole pixels) so their bounds are centered on `at`, or on
    /// the image; if they fit into the image, they are kept fully inside.
    /// They get this document's ids and automatic layer numbers, keep
    /// custom names, are unlocked, and end up selected with the Select
    /// tool. Returns how many were inserted.
    pub fn insert_shapes(&mut self, shapes: Vec<Shape>, at: Option<Point>) -> usize {
        let Some(bounds) = shapes
            .iter()
            .map(Shape::visual_bounds)
            .reduce(|a, b| a.union(&b))
        else {
            return 0;
        };
        self.set_tool(ToolKind::Select);
        let image = self.image_rect();
        let target = at.unwrap_or_else(|| image.center());
        let d = target - bounds.center();
        // Whole pixels, shifted back inside along each axis where the content fits.
        let inside = |offset: f32, start: f32, size: f32, limit: f32| {
            let (offset, low, high) = (
                offset.round(),
                (-start).ceil(),
                (limit - size - start).floor(),
            );
            if size <= limit && low <= high {
                offset.clamp(low, high)
            } else {
                offset
            }
        };
        let delta = Point::new(
            inside(d.x, bounds.x, bounds.width, image.width),
            inside(d.y, bounds.y, bounds.height, image.height),
        );
        let base = self.doc.shapes().len();
        let mut copies = Vec::with_capacity(shapes.len());
        for (offset, mut shape) in shapes.into_iter().enumerate() {
            shape.translate(delta);
            shape.layer.locked = false;
            shape.layer.copies = 0;
            self.doc.register_shape(&mut shape);
            copies.push((base + offset, shape));
        }
        self.selection = copies.iter().map(|(_, s)| s.id).collect();
        self.layer_anchor = self.selection.last().copied();
        let count = copies.len();
        self.history
            .execute(Command::Insert { copies }, &mut self.doc);
        count
    }

    /// Shows or hides a layer (undoable). A hidden layer stays selectable
    /// in the panel but gets no handles on the canvas.
    pub fn set_layer_visible(&mut self, id: ShapeId, visible: bool) -> bool {
        let label = if visible { "show layer" } else { "hide layer" };
        self.change_layer(id, label, |layer| layer.visible = visible)
    }

    /// Locks or unlocks a layer (undoable).
    pub fn set_layer_locked(&mut self, id: ShapeId, locked: bool) -> bool {
        let label = if locked { "lock layer" } else { "unlock layer" };
        self.change_layer(id, label, |layer| layer.locked = locked)
    }

    /// Renames a layer (undoable); an empty name brings back the automatic one.
    pub fn rename_layer(&mut self, id: ShapeId, name: &str) -> bool {
        let name = name.trim();
        let auto = self.doc.shape(id).map(|s| {
            let mut s = s.clone();
            s.layer.custom_name = None;
            s.layer_name()
        });
        // Typing the automatic name again keeps it automatic.
        let custom = (!name.is_empty() && auto.as_deref() != Some(name)).then(|| name.to_owned());
        self.change_layer(id, "rename layer", |layer| {
            layer.custom_name = custom.clone()
        })
    }

    /// Applies `f` to the layer properties of `id` as one undo step labeled
    /// `label`. Returns `false` (and records nothing) if they do not change.
    fn change_layer(
        &mut self,
        id: ShapeId,
        label: &'static str,
        f: impl Fn(&mut LayerMeta),
    ) -> bool {
        let Some(shape) = self.doc.shape(id) else {
            return false;
        };
        let mut layer = shape.layer.clone();
        f(&mut layer);
        if layer == shape.layer {
            return false;
        }
        // Hiding/locking stops a gesture or text edit on that layer.
        self.cancel_gesture();
        self.finish_text_edit();
        self.history
            .execute(Command::ChangeLayer { id, layer, label }, &mut self.doc);
        true
    }

    /// Undoes the last edit; returns its description.
    pub fn undo(&mut self) -> Option<&'static str> {
        self.cancel_gesture();
        self.finish_text_edit();
        let label = self.history.undo(&mut self.doc).map(Command::label);
        self.prune_selection();
        label
    }

    /// Redoes the last undone edit; returns its description.
    pub fn redo(&mut self) -> Option<&'static str> {
        self.cancel_gesture();
        self.finish_text_edit();
        let label = self.history.redo(&mut self.doc).map(Command::label);
        self.prune_selection();
        label
    }

    /// Starts resizing the single selected shape if `p` is on one of its
    /// handles (not with Shift). Returns `false` if it is not.
    fn press_handle(&mut self, p: Point, mods: Modifiers, tolerance: f32) -> bool {
        if mods.shift {
            return false;
        }
        let Some(shape) = self.single_selected() else {
            return false;
        };
        let Some(handle) = shape.handle_at(p, tolerance) else {
            return false;
        };
        self.gesture = Some(Gesture::Resize {
            start: p,
            handle,
            original: shape.clone(),
        });
        true
    }

    /// Select tool press: a handle starts a resize; otherwise the topmost
    /// shape at `p` is selected (Shift adds or removes it) and a move of the
    /// whole selection starts. Empty space clears the selection unless Shift
    /// is held.
    fn select_press(&mut self, p: Point, mods: Modifiers, tolerance: f32) {
        if self.press_handle(p, mods, tolerance) {
            return;
        }
        let Some(hit) = self.doc.hit_test(p, tolerance) else {
            if !mods.shift {
                self.selection.clear();
            }
            return;
        };
        self.layer_anchor = Some(hit);
        if mods.shift {
            if let Some(i) = self.selection.iter().position(|&id| id == hit) {
                self.selection.remove(i);
                return;
            }
            self.selection.push(hit);
        } else if !self.selection.contains(&hit) {
            self.selection = vec![hit];
        }
        let originals = self
            .selection
            .iter()
            .filter_map(|&id| self.doc.shape(id).filter(|s| s.is_editable()).cloned())
            .collect();
        self.gesture = Some(Gesture::Move {
            start: p,
            originals,
            delta: Point::default(),
        });
    }

    /// Ends the gesture: records the change it already made to the document
    /// as one undo step (nothing if it changed nothing).
    fn finish_gesture(&mut self) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        match gesture {
            Gesture::Move {
                originals, delta, ..
            } => {
                if delta != Point::default() {
                    self.history.record(Command::MoveShapes {
                        ids: originals.iter().map(|s| s.id).collect(),
                        delta,
                    });
                }
            }
            Gesture::Resize { original, .. } => {
                let changed = self
                    .doc
                    .shape(original.id)
                    .is_some_and(|s| s.kind != original.kind);
                if changed {
                    self.history.record(Command::ResizeShape {
                        id: original.id,
                        kind: original.kind,
                    });
                }
            }
            Gesture::Draw { shape, .. } => self.commit_drawing(shape),
            Gesture::Crop { .. } => {
                // A click (or tiny drag) clears the crop rectangle.
                if self
                    .crop
                    .is_some_and(|r| r.width < MIN_DRAW_SIZE || r.height < MIN_DRAW_SIZE)
                {
                    self.crop = None;
                }
            }
        }
    }

    /// Adds the finished preview shape to the document. Text and speech
    /// bubbles instead start inline editing (recorded when it finishes);
    /// accidental tiny drags are dropped.
    fn commit_drawing(&mut self, mut shape: Shape) {
        if let ShapeKind::Freehand { points } | ShapeKind::Marker { points } = &mut shape.kind {
            *points = smooth::simplify(points, 0.75);
        }
        if let ShapeKind::Text { rect, wrap, .. } | ShapeKind::Bubble { rect, wrap, .. } =
            &mut shape.kind
        {
            // A dragged box keeps its width and wraps; a click makes a box
            // that grows with its text.
            let dragged = rect.width >= TEXT_CLICK_MIN && rect.height >= TEXT_CLICK_MIN;
            let min_height = if dragged { rect.height } else { 0.0 };
            if !dragged {
                // Roughly one character by one line (line height ~1.3× the
                // font size); fit_text_box sets the real size while typing.
                let size = shape.style.font.size;
                *rect = Rect::new(
                    rect.x,
                    rect.y,
                    size + 2.0 * TEXT_PADDING,
                    size * 1.3 + 2.0 * TEXT_PADDING,
                );
            }
            *wrap = dragged;
            let rect = *rect;
            if let ShapeKind::Bubble { tail, .. } = &mut shape.kind {
                *tail = default_tail(&rect);
            }
            // In the document while editing; recorded when the edit finishes.
            self.doc.register_shape(&mut shape);
            let id = shape.id;
            self.doc.shapes.push(shape);
            self.text_edit = Some(TextEdit {
                id,
                original: None,
                min_height,
            });
            return;
        }
        if !big_enough(&shape) {
            return;
        }
        self.doc.register_shape(&mut shape);
        let id = shape.id;
        let index = self.doc.shapes().len();
        self.history
            .execute(Command::AddShape { index, shape }, &mut self.doc);
        self.select_drawn(id);
    }

    /// Selects a newly drawn shape, so its options can be changed right
    /// away. The drawing tool stays active unless "select after drawing"
    /// switches back to Select.
    fn select_drawn(&mut self, id: ShapeId) {
        self.selection = vec![id];
        self.layer_anchor = Some(id);
        self.style_merge = None;
        if self.defaults.select_after_draw {
            self.tool = ToolKind::Select;
        }
    }

    /// Restores the state from the start of the gesture (Esc, tool switch,
    /// undo); a shape being drawn is simply dropped.
    fn cancel_gesture(&mut self) {
        match self.gesture.take() {
            Some(Gesture::Move { originals, .. }) => {
                for original in originals {
                    if let Some(shape) = self.doc.shape_mut(original.id) {
                        *shape = original;
                    }
                }
            }
            Some(Gesture::Resize { original, .. }) => {
                if let Some(shape) = self.doc.shape_mut(original.id) {
                    *shape = original;
                }
            }
            Some(Gesture::Crop { mode, original, .. }) => {
                self.crop = (mode != CropMode::New).then_some(original);
            }
            Some(Gesture::Draw { .. }) | None => {}
        }
    }

    /// Moves the editable selected shapes by `delta` (arrow keys), one undo
    /// step per key press. `false` during a gesture or without such shapes.
    fn nudge(&mut self, delta: Point) -> bool {
        let doc = &self.doc;
        let ids: Vec<ShapeId> = self
            .selection
            .iter()
            .copied()
            .filter(|&id| doc.shape(id).is_some_and(Shape::is_editable))
            .collect();
        if self.gesture.is_some() || ids.is_empty() {
            return false;
        }
        self.history
            .execute(Command::MoveShapes { ids, delta }, &mut self.doc);
        true
    }

    /// The only selected shape, if it can be edited on the canvas.
    fn single_selected(&self) -> Option<&Shape> {
        match self.selection.as_slice() {
            [id] => self.doc.shape(*id).filter(|s| s.is_editable()),
            _ => None,
        }
    }

    /// Drops selected ids whose shapes are no longer in the document (after
    /// an undo or redo removed them).
    fn prune_selection(&mut self) {
        let doc = &self.doc;
        self.selection.retain(|&id| doc.shape(id).is_some());
    }

    /// Initial geometry of a shape drawn with `tool` starting at `p`.
    fn new_kind(&self, tool: ToolKind, p: Point) -> ShapeKind {
        let rect = Rect::new(p.x, p.y, 0.0, 0.0);
        match tool {
            ToolKind::Ellipse => ShapeKind::Ellipse { rect },
            ToolKind::Cross => ShapeKind::Cross { rect },
            ToolKind::Line => ShapeKind::Line { from: p, to: p },
            ToolKind::Arrow => ShapeKind::Arrow { from: p, to: p },
            ToolKind::Freehand => ShapeKind::Freehand { points: vec![p] },
            ToolKind::Highlight if self.defaults.highlight_marker => {
                ShapeKind::Marker { points: vec![p] }
            }
            ToolKind::Highlight => ShapeKind::Highlight { rect },
            ToolKind::Obfuscate => ShapeKind::Obfuscate { rect },
            ToolKind::Step => ShapeKind::Step { center: p },
            ToolKind::Text => ShapeKind::Text {
                rect,
                text: String::new(),
                wrap: false,
            },
            ToolKind::Bubble => ShapeKind::Bubble {
                rect,
                text: String::new(),
                tail: default_tail(&rect),
                wrap: false,
            },
            _ => ShapeKind::Rect { rect },
        }
    }
}

/// `p` moved into `r` (edges inclusive).
fn clamp_point(p: Point, r: &Rect) -> Point {
    Point::new(p.x.clamp(r.x, r.right()), p.y.clamp(r.y, r.bottom()))
}

/// Initial pointer tip of a new speech bubble: below its box, left of center.
fn default_tail(rect: &Rect) -> Point {
    Point::new(
        rect.x + rect.width * 0.3,
        rect.bottom() + (rect.height * 0.6).max(30.0),
    )
}

/// The text of a text or speech bubble shape.
fn shape_text(shape: &Shape) -> Option<&str> {
    match &shape.kind {
        ShapeKind::Text { text, .. } | ShapeKind::Bubble { text, .. } => Some(text),
        _ => None,
    }
}

/// Sizes a text box to its content: auto-width boxes get the width of the
/// longest line, wrapping boxes keep their width; both get the content
/// height (at least `min_height`).
fn fit_text_box(shape: &mut Shape, measure: &dyn TextMeasure, min_height: f32) {
    let font = shape.style.font.clone();
    let (ShapeKind::Text { rect, text, wrap }
    | ShapeKind::Bubble {
        rect, text, wrap, ..
    }) = &mut shape.kind
    else {
        return;
    };
    let pad = 2.0 * TEXT_PADDING;
    let max_width = wrap.then(|| (rect.width - pad).max(font.size));
    let (width, height) = measure.measure(text, &font, max_width);
    if !*wrap {
        // Room for the caret even when empty.
        rect.width = width.max(font.size * 0.5) + pad;
    }
    rect.height = (height + pad).max(min_height);
}

/// Updates the shape being drawn for the pointer at `p`.
fn update_drawing(shape: &mut Shape, start: Point, p: Point, mods: Modifiers) {
    let corner = if mods.shift {
        square_corner(start, p)
    } else {
        p
    };
    match &mut shape.kind {
        ShapeKind::Rect { rect }
        | ShapeKind::Ellipse { rect }
        | ShapeKind::Cross { rect }
        | ShapeKind::Highlight { rect }
        | ShapeKind::Obfuscate { rect } => {
            *rect = Rect::from_corners(start, corner);
        }
        ShapeKind::Line { to, .. } | ShapeKind::Arrow { to, .. } => {
            *to = if mods.shift { snap_45(start, p) } else { p };
        }
        ShapeKind::Freehand { points } | ShapeKind::Marker { points } => {
            // Skip sub-pixel jitter; the stroke is simplified on release anyway.
            if points.last().is_none_or(|last| last.distance(p) >= 0.5) {
                points.push(p);
            }
        }
        ShapeKind::Step { center } => *center = p,
        ShapeKind::Image { .. } => {}
        ShapeKind::Text { rect, .. } => *rect = Rect::from_corners(start, p),
        ShapeKind::Bubble { rect, tail, .. } => {
            *rect = Rect::from_corners(start, p);
            *tail = default_tail(rect);
        }
    }
}

/// `false` for drags too small to be intentional.
fn big_enough(shape: &Shape) -> bool {
    match &shape.kind {
        ShapeKind::Rect { rect }
        | ShapeKind::Ellipse { rect }
        | ShapeKind::Cross { rect }
        | ShapeKind::Highlight { rect } => {
            rect.width >= MIN_DRAW_SIZE || rect.height >= MIN_DRAW_SIZE
        }
        // An area must cover something in both directions to hide anything.
        ShapeKind::Obfuscate { rect } => {
            rect.width >= MIN_DRAW_SIZE && rect.height >= MIN_DRAW_SIZE
        }
        ShapeKind::Line { from, to } | ShapeKind::Arrow { from, to } => {
            from.distance(*to) >= MIN_DRAW_SIZE
        }
        // A click with the freehand tool leaves a dot.
        ShapeKind::Freehand { points } | ShapeKind::Marker { points } => !points.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use chrono::Local;
    use image::RgbaImage;

    use super::*;
    use crate::editor::document::DocumentSource;

    const TOL: f32 = 5.0;
    const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ctrl: false,
    };

    fn editor() -> Editor {
        let doc = Document::new(
            RgbaImage::new(800, 600),
            DocumentSource::Clipboard,
            Local::now(),
        );
        Editor::new(doc, ToolDefaults::default())
    }

    fn drag(e: &mut Editor, from: (f32, f32), to: (f32, f32), mods: Modifiers) {
        let (a, b) = (Point::new(from.0, from.1), Point::new(to.0, to.1));
        e.pointer_down(a, mods, TOL);
        e.pointer_move((a + b) * 0.5, mods);
        e.pointer_up(b, mods);
    }

    fn draw_rect(e: &mut Editor, from: (f32, f32), to: (f32, f32)) -> ShapeId {
        e.set_tool(ToolKind::Rectangle);
        drag(e, from, to, NONE);
        e.document().shapes().last().expect("drawn").id
    }

    fn bounds(e: &Editor, id: ShapeId) -> Rect {
        e.document().shape(id).expect("exists").bounds()
    }

    #[test]
    fn drawing_normalizes_and_is_one_undo_step() {
        let mut e = editor();
        let id = draw_rect(&mut e, (300.0, 200.0), (100.0, 100.0));
        assert_eq!(bounds(&e, id), Rect::new(100.0, 100.0, 200.0, 100.0));
        assert!(e.preview().is_none());
        assert_eq!(e.undo(), Some("add shape"));
        assert!(e.document().shapes().is_empty());
        e.redo();
        assert_eq!(e.document().shapes().len(), 1);
    }

    #[test]
    fn shift_draws_squares_and_snapped_lines() {
        let mut e = editor();
        e.set_tool(ToolKind::Ellipse);
        drag(&mut e, (100.0, 100.0), (140.0, 120.0), SHIFT);
        let circle = e.document().shapes()[0].bounds();
        assert_eq!((circle.width, circle.height), (40.0, 40.0));

        e.set_tool(ToolKind::Arrow);
        drag(&mut e, (0.0, 0.0), (100.0, 8.0), SHIFT);
        let ShapeKind::Arrow { to, .. } = e.document().shapes()[1].kind else {
            unreachable!()
        };
        assert!(to.y.abs() < 1e-3, "snapped horizontal");
    }

    #[test]
    fn tiny_drags_are_discarded() {
        let mut e = editor();
        e.set_tool(ToolKind::Rectangle);
        drag(&mut e, (100.0, 100.0), (101.0, 102.0), NONE);
        e.set_tool(ToolKind::Line);
        drag(&mut e, (100.0, 100.0), (101.0, 101.0), NONE);
        assert!(e.document().shapes().is_empty());
        assert!(!e.can_undo());
    }

    #[test]
    fn obfuscation_area_is_drawn_in_any_direction_with_the_tool_settings() {
        let mut e = editor();
        e.set_tool(ToolKind::Obfuscate);
        drag(&mut e, (300.0, 250.0), (100.0, 150.0), NONE);
        let shape = &e.document().shapes()[0];
        assert_eq!(
            shape.kind,
            ShapeKind::Obfuscate {
                rect: Rect::new(100.0, 150.0, 200.0, 100.0)
            }
        );
        assert_eq!(
            shape.style.obfuscation,
            crate::editor::Obfuscation::default(),
            "pixelate, 12 px"
        );
        assert_eq!(shape.layer_name(), "Obfuscation 1");
        assert_eq!(tool_for(shape), ToolKind::Obfuscate);
        assert_eq!(e.undo(), Some("add shape"));
        assert!(e.document().shapes().is_empty());
        e.redo();
        assert_eq!(e.document().shapes().len(), 1);
    }

    #[test]
    fn obfuscation_area_needs_a_drag_in_both_directions() {
        let mut e = editor();
        e.set_tool(ToolKind::Obfuscate);
        drag(&mut e, (100.0, 100.0), (101.0, 101.0), NONE);
        drag(&mut e, (100.0, 100.0), (300.0, 102.0), NONE);
        assert!(
            e.document().shapes().is_empty(),
            "click and 2 px high strip ignored"
        );
        drag(&mut e, (100.0, 100.0), (103.0, 103.0), NONE);
        assert_eq!(e.document().shapes().len(), 1);
    }

    #[test]
    fn obfuscation_area_is_selected_moved_resized_and_deleted_like_a_box() {
        let mut e = editor();
        e.set_tool(ToolKind::Obfuscate);
        drag(&mut e, (100.0, 100.0), (200.0, 200.0), NONE);
        let id = e.document().shapes()[0].id;
        e.set_tool(ToolKind::Select);
        // Hit anywhere inside (the content is replaced, so it is a filled area).
        drag(&mut e, (150.0, 150.0), (150.0, 150.0), NONE);
        assert_eq!(e.selection(), [id]);
        assert_eq!(e.handles().len(), 8);
        drag(&mut e, (150.0, 150.0), (170.0, 160.0), NONE);
        assert_eq!(bounds(&e, id), Rect::new(120.0, 110.0, 100.0, 100.0));
        drag(&mut e, (220.0, 210.0), (250.0, 260.0), NONE);
        assert_eq!(bounds(&e, id), Rect::new(120.0, 110.0, 130.0, 150.0));
        assert!(e.delete_selection());
        assert!(e.document().shapes().is_empty());
        e.undo();
        assert_eq!(bounds(&e, id), Rect::new(120.0, 110.0, 130.0, 150.0));
        e.undo();
        e.undo();
        assert_eq!(bounds(&e, id), Rect::new(100.0, 100.0, 100.0, 100.0));
    }

    /// Measures nothing (style changes of non-text shapes).
    struct NoMeasure;
    impl TextMeasure for NoMeasure {
        fn measure(&self, _: &str, _: &Font, _: Option<f32>) -> (f32, f32) {
            (0.0, 0.0)
        }
    }

    /// Draws an obfuscation area and selects it.
    fn selected_area(e: &mut Editor) -> ShapeId {
        e.set_tool(ToolKind::Obfuscate);
        drag(e, (100.0, 100.0), (200.0, 200.0), NONE);
        e.set_tool(ToolKind::Select);
        drag(e, (150.0, 150.0), (150.0, 150.0), NONE);
        e.selection()[0]
    }

    fn settings(e: &Editor, id: ShapeId) -> crate::editor::Obfuscation {
        e.document().shape(id).expect("exists").style.obfuscation
    }

    #[test]
    fn a_slider_drag_is_one_undo_step_per_release() {
        let mut e = editor();
        let id = selected_area(&mut e);
        let undo_steps = |e: &mut Editor| {
            let mut n = 0;
            while e.undo().is_some() {
                n += 1;
            }
            n
        };
        // First drag: live values 13..=20, then released.
        for v in 13..=20 {
            e.change_style(
                "obfuscation-slider",
                |s| s.obfuscation.set_strength(v),
                &NoMeasure,
            );
            assert_eq!(settings(&e, id).pixel_size, v, "applied live");
        }
        e.end_style_merge();
        // Second drag: a new undo step even though nothing happened in between.
        for v in [30, 40] {
            e.change_style(
                "obfuscation-slider",
                |s| s.obfuscation.set_strength(v),
                &NoMeasure,
            );
        }
        e.end_style_merge();
        assert_eq!(e.undo(), Some("change style"));
        assert_eq!(
            settings(&e, id).pixel_size,
            20,
            "back to the end of the first drag"
        );
        assert_eq!(e.undo(), Some("change style"));
        assert_eq!(settings(&e, id).pixel_size, 12, "back to the start");
        e.redo();
        e.redo();
        assert_eq!(settings(&e, id).pixel_size, 40);
        // Draw + the two drags.
        assert_eq!(undo_steps(&mut e), 3);
    }

    #[test]
    fn ctrl_wheel_over_a_selected_area_changes_its_strength_in_one_step() {
        let mut e = editor();
        let id = selected_area(&mut e);
        assert!(
            !e.adjust_strength_at(Point::new(400.0, 400.0), 1),
            "not over the area: zoom instead"
        );
        for _ in 0..3 {
            assert!(e.adjust_strength_at(Point::new(150.0, 150.0), 2));
        }
        assert_eq!(settings(&e, id).pixel_size, 18);
        assert!(e.adjust_strength_at(Point::new(150.0, 150.0), -100));
        assert_eq!(settings(&e, id).pixel_size, 2, "clamped to the range");
        e.undo();
        assert_eq!(
            settings(&e, id).pixel_size,
            12,
            "all wheel steps undone at once"
        );
    }

    #[test]
    fn mode_change_of_a_selected_area_is_undoable_and_keeps_both_strengths() {
        let mut e = editor();
        let id = selected_area(&mut e);
        e.change_style(
            "obfuscation-slider",
            |s| s.obfuscation.set_strength(30),
            &NoMeasure,
        );
        e.end_style_merge();
        e.change_style(
            "obfuscation-mode",
            |s| s.obfuscation.mode = crate::editor::ObfuscateMode::Blur,
            &NoMeasure,
        );
        let o = settings(&e, id);
        assert_eq!(
            (o.mode, o.strength(), o.pixel_size),
            (crate::editor::ObfuscateMode::Blur, 10, 30)
        );
        e.undo();
        assert_eq!(
            settings(&e, id).mode,
            crate::editor::ObfuscateMode::Pixelate
        );
        assert_eq!(
            e.defaults.style(ToolKind::Obfuscate).obfuscation,
            crate::editor::Obfuscation::default(),
            "defaults untouched"
        );
    }

    #[test]
    fn strength_without_selection_sets_the_tool_default_without_undo() {
        let mut e = editor();
        e.set_tool(ToolKind::Obfuscate);
        e.change_style(
            "obfuscation-slider",
            |s| s.obfuscation.set_strength(40),
            &NoMeasure,
        );
        assert!(!e.can_undo());
        drag(&mut e, (10.0, 10.0), (100.0, 100.0), NONE);
        assert_eq!(
            e.document().shapes()[0].style.obfuscation.pixel_size,
            40,
            "new areas use it"
        );
    }

    #[test]
    fn select_click_topmost_and_deselect_on_empty() {
        let mut e = editor();
        let below = draw_rect(&mut e, (100.0, 100.0), (300.0, 200.0));
        let above = draw_rect(&mut e, (100.0, 100.0), (250.0, 250.0));
        e.set_tool(ToolKind::Select);
        e.pointer_down(Point::new(100.0, 150.0), NONE, TOL);
        e.pointer_up(Point::new(100.0, 150.0), NONE);
        assert_eq!(e.selection(), [above]);
        e.pointer_down(Point::new(300.0, 150.0), NONE, TOL);
        e.pointer_up(Point::new(300.0, 150.0), NONE);
        assert_eq!(e.selection(), [below]);
        e.pointer_down(Point::new(600.0, 500.0), NONE, TOL);
        e.pointer_up(Point::new(600.0, 500.0), NONE);
        assert!(e.selection().is_empty());
        assert!(!e.document().shapes().is_empty(), "clicks do not edit");
    }

    #[test]
    fn shift_click_toggles_multi_selection_and_moves_together() {
        let mut e = editor();
        let a = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        let b = draw_rect(&mut e, (300.0, 100.0), (400.0, 200.0));
        e.set_tool(ToolKind::Select);
        drag(&mut e, (100.0, 150.0), (100.0, 150.0), NONE);
        drag(&mut e, (300.0, 150.0), (300.0, 150.0), SHIFT);
        assert_eq!(e.selection(), [a, b]);
        drag(&mut e, (300.0, 150.0), (310.0, 170.0), NONE);
        assert_eq!(bounds(&e, a), Rect::new(110.0, 120.0, 100.0, 100.0));
        assert_eq!(bounds(&e, b), Rect::new(310.0, 120.0, 100.0, 100.0));
        e.undo();
        assert_eq!(bounds(&e, a), Rect::new(100.0, 100.0, 100.0, 100.0));
        drag(&mut e, (100.0, 150.0), (100.0, 150.0), SHIFT);
        assert_eq!(
            e.selection(),
            [b],
            "shift-click on a selected shape deselects it"
        );
    }

    #[test]
    fn resize_via_handle_and_escape_cancels() {
        let mut e = editor();
        let id = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        e.set_tool(ToolKind::Select);
        drag(&mut e, (150.0, 100.0), (150.0, 100.0), NONE);
        assert_eq!(e.handles().len(), 8);
        drag(&mut e, (200.0, 200.0), (250.0, 220.0), NONE);
        assert_eq!(bounds(&e, id), Rect::new(100.0, 100.0, 150.0, 120.0));

        e.pointer_down(Point::new(250.0, 220.0), NONE, TOL);
        e.pointer_move(Point::new(400.0, 400.0), NONE);
        assert!(e.key(Key::Escape, NONE));
        assert_eq!(bounds(&e, id), Rect::new(100.0, 100.0, 150.0, 120.0));

        e.undo();
        assert_eq!(bounds(&e, id), Rect::new(100.0, 100.0, 100.0, 100.0));
    }

    #[test]
    fn escape_cancels_drawing() {
        let mut e = editor();
        e.set_tool(ToolKind::Rectangle);
        e.pointer_down(Point::new(10.0, 10.0), NONE, TOL);
        e.pointer_move(Point::new(100.0, 100.0), NONE);
        assert!(e.preview().is_some());
        assert!(e.key(Key::Escape, NONE));
        e.pointer_up(Point::new(100.0, 100.0), NONE);
        assert!(e.document().shapes().is_empty());
        assert!(!e.key(Key::Escape, NONE), "nothing left to cancel");
    }

    #[test]
    fn nudge_and_delete() {
        let mut e = editor();
        let id = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        e.set_tool(ToolKind::Select);
        drag(&mut e, (100.0, 150.0), (100.0, 150.0), NONE);
        assert!(e.key(Key::Right, NONE));
        assert!(e.key(Key::Down, SHIFT));
        assert_eq!(bounds(&e, id), Rect::new(101.0, 110.0, 100.0, 100.0));
        assert!(e.key(Key::Delete, NONE));
        assert!(e.document().shapes().is_empty());
        assert!(!e.key(Key::Delete, NONE));
        e.undo();
        assert_eq!(bounds(&e, id), Rect::new(101.0, 110.0, 100.0, 100.0));
        assert!(
            e.selection().is_empty(),
            "undo does not resurrect the selection"
        );
    }

    #[test]
    fn freehand_is_simplified() {
        let mut e = editor();
        e.set_tool(ToolKind::Freehand);
        e.pointer_down(Point::new(0.0, 0.0), NONE, TOL);
        for i in 1..=100 {
            e.pointer_move(Point::new(i as f32, (i % 2) as f32 * 0.3), NONE);
        }
        e.pointer_up(Point::new(100.0, 0.0), NONE);
        let ShapeKind::Freehand { points } = &e.document().shapes()[0].kind else {
            unreachable!()
        };
        assert_eq!(points.len(), 2);
    }

    #[test]
    fn select_after_draw_setting() {
        let mut e = editor();
        e.defaults.select_after_draw = true;
        let id = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        assert_eq!(e.tool(), ToolKind::Select);
        assert_eq!(e.selection(), [id]);
    }

    #[test]
    fn cursors() {
        let mut e = editor();
        draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        assert_eq!(e.cursor_at(Point::new(5.0, 5.0), TOL), Cursor::Crosshair);
        assert_eq!(
            e.cursor_at(Point::new(100.0, 150.0), TOL),
            Cursor::ResizeEw,
            "handle of the new shape"
        );
        e.set_tool(ToolKind::Select);
        e.clear_selection();
        assert_eq!(e.cursor_at(Point::new(100.0, 150.0), TOL), Cursor::Move);
        assert_eq!(e.cursor_at(Point::new(5.0, 5.0), TOL), Cursor::Default);
        drag(&mut e, (100.0, 150.0), (100.0, 150.0), NONE);
        assert_eq!(
            e.cursor_at(Point::new(200.0, 100.0), TOL),
            Cursor::ResizeNesw
        );
    }

    /// Each character is half an em wide, each line 1.2 em high; wrapping
    /// breaks lines by character count.
    struct FakeMeasure;

    impl TextMeasure for FakeMeasure {
        fn measure(&self, text: &str, font: &Font, max_width: Option<f32>) -> (f32, f32) {
            let char_w = font.size * 0.5;
            let per_line = max_width.map(|w| ((w / char_w).floor() as usize).max(1));
            let mut lines = 0;
            let mut widest = 0usize;
            for line in text.split('\n') {
                let n = line.chars().count();
                let (count, width) = match per_line {
                    Some(per) if n > per => (n.div_ceil(per), per),
                    _ => (1, n),
                };
                lines += count;
                widest = widest.max(width);
            }
            (widest as f32 * char_w, lines as f32 * font.size * 1.2)
        }
    }

    fn texts(e: &Editor) -> Vec<String> {
        e.document()
            .shapes()
            .iter()
            .filter_map(|s| shape_text(s).map(str::to_owned))
            .collect()
    }

    #[test]
    fn click_creates_auto_width_text_as_one_undo_step() {
        let mut e = editor();
        e.set_tool(ToolKind::Text); // font size 24: 12 px per char, 28.8 px per line
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        assert!(e.editing_text().is_some());
        e.set_edit_text("Hello", &FakeMeasure);
        let rect = e.editing_text().expect("editing").bounds();
        assert_eq!(rect.width, 60.0 + 2.0 * TEXT_PADDING);
        e.set_edit_text("Hello\nWorld!", &FakeMeasure);
        let rect = e.editing_text().expect("editing").bounds();
        assert_eq!(rect.width, 72.0 + 2.0 * TEXT_PADDING);
        assert!((rect.height - (57.6 + 2.0 * TEXT_PADDING)).abs() < 1e-3);
        assert!(!e.can_undo(), "nothing recorded while typing");

        assert!(e.key(Key::Escape, NONE), "Esc finishes the edit");
        assert!(e.editing_text().is_none());
        assert_eq!(texts(&e), ["Hello\nWorld!"]);
        e.undo();
        assert!(texts(&e).is_empty());
        e.redo();
        assert_eq!(texts(&e), ["Hello\nWorld!"]);
    }

    #[test]
    fn dragged_text_box_wraps_and_keeps_its_width() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (100.0, 100.0), (172.0, 160.0), NONE); // 60 px of text width
        e.set_edit_text("abcdefghij", &FakeMeasure); // 5 chars per line -> 2 lines
        let rect = e.editing_text().expect("editing").bounds();
        assert_eq!(rect.width, 72.0);
        assert!(
            (rect.height - (57.6 + 2.0 * TEXT_PADDING)).abs() < 1e-3,
            "grows with the text"
        );
        e.set_edit_text("ab", &FakeMeasure); // one line: 40.8 px with padding
        assert_eq!(
            e.editing_text().expect("editing").bounds().height,
            60.0,
            "not below the dragged height"
        );
    }

    #[test]
    fn empty_new_text_leaves_no_trace_and_click_outside_finishes() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        // Clicking elsewhere finishes the (empty) edit and does nothing else.
        drag(&mut e, (400.0, 400.0), (400.0, 400.0), NONE);
        assert!(e.editing_text().is_none());
        assert!(e.document().shapes().is_empty());
        assert!(!e.can_undo());
    }

    #[test]
    fn re_editing_and_clearing_existing_text() {
        let mut e = editor();
        e.set_tool(ToolKind::Bubble);
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        e.set_edit_text("first", &FakeMeasure);
        e.finish_text_edit();

        // Double-click with the select tool re-edits it.
        e.set_tool(ToolKind::Select);
        assert!(e.edit_text_at(Point::new(110.0, 110.0), TOL));
        e.set_edit_text("second", &FakeMeasure);
        e.finish_text_edit();
        assert_eq!(texts(&e), ["second"]);
        e.undo();
        assert_eq!(texts(&e), ["first"]);

        // Clearing the text deletes the bubble; undo restores the old text.
        assert!(e.edit_text_at(Point::new(110.0, 110.0), TOL));
        e.set_edit_text("  ", &FakeMeasure);
        e.finish_text_edit();
        assert!(e.document().shapes().is_empty());
        e.undo();
        assert_eq!(texts(&e), ["first"]);
        assert!(
            !e.edit_text_at(Point::new(700.0, 500.0), TOL),
            "nothing there"
        );
    }

    #[test]
    fn crop_clips_obfuscation_areas_and_removes_those_outside_in_one_step() {
        let mut e = editor(); // 800 × 600
        e.set_tool(ToolKind::Obfuscate);
        drag(&mut e, (50.0, 50.0), (150.0, 150.0), NONE); // partly inside
        drag(&mut e, (300.0, 300.0), (350.0, 350.0), NONE); // inside
        drag(&mut e, (600.0, 500.0), (700.0, 580.0), NONE); // outside
        let ids: Vec<ShapeId> = e.document().shapes().iter().map(|s| s.id).collect();
        let other = draw_rect(&mut e, (600.0, 500.0), (700.0, 580.0)); // not an area: kept
        let before = e.document().shapes().to_vec();

        e.set_tool(ToolKind::Crop);
        drag(&mut e, (100.0, 100.0), (500.0, 400.0), NONE);
        assert!(e.key(Key::Enter, NONE));
        let kinds: Vec<_> = e
            .document()
            .shapes()
            .iter()
            .map(|s| (s.id, s.kind.clone()))
            .collect();
        assert_eq!(
            kinds,
            [
                (
                    ids[0],
                    ShapeKind::Obfuscate {
                        rect: Rect::new(0.0, 0.0, 50.0, 50.0)
                    }
                ),
                (
                    ids[1],
                    ShapeKind::Obfuscate {
                        rect: Rect::new(200.0, 200.0, 50.0, 50.0)
                    }
                ),
                (
                    other,
                    ShapeKind::Rect {
                        rect: Rect::new(500.0, 400.0, 100.0, 80.0)
                    }
                ),
            ]
        );
        assert_eq!(e.undo(), Some("crop"), "one undo step");
        assert_eq!(
            e.document().shapes(),
            before.as_slice(),
            "areas and order restored"
        );
        assert_eq!((e.document().width(), e.document().height()), (800, 600));
        e.redo();
        assert_eq!(e.document().shapes().len(), 3);
    }

    #[test]
    fn crop_shifts_shapes_and_is_undoable() {
        let mut e = editor(); // 800 × 600
        let id = draw_rect(&mut e, (300.0, 200.0), (400.0, 300.0));
        e.set_tool(ToolKind::Crop);
        // Drawn past the image edge: clamped to the image.
        drag(&mut e, (250.5, 150.2), (900.0, 450.0), NONE);
        assert_eq!(e.crop_rect(), Some(Rect::new(250.5, 150.2, 549.5, 299.8)));
        assert_eq!(e.handles().len(), 8);
        assert!(e.key(Key::Enter, NONE));
        // Edges snap outwards to whole pixels: x 250..800, y 150..450.
        assert_eq!((e.document().width(), e.document().height()), (550, 300));
        assert_eq!(bounds(&e, id), Rect::new(50.0, 50.0, 100.0, 100.0));
        assert_eq!(e.tool(), ToolKind::Select);
        assert!(e.crop_rect().is_none());

        e.undo();
        assert_eq!((e.document().width(), e.document().height()), (800, 600));
        assert_eq!(bounds(&e, id), Rect::new(300.0, 200.0, 100.0, 100.0));
        e.redo();
        assert_eq!(bounds(&e, id), Rect::new(50.0, 50.0, 100.0, 100.0));
    }

    #[test]
    fn transform_keeps_selection_and_discards_pending_crop() {
        let mut e = editor(); // 800 × 600
        let id = draw_rect(&mut e, (300.0, 200.0), (400.0, 300.0));
        e.set_tool(ToolKind::Select);
        drag(&mut e, (300.0, 250.0), (300.0, 250.0), NONE); // click selects
        assert_eq!(e.selection(), [id]);

        e.transform_image(ImageTransform::ROTATE_CW, None);
        assert_eq!((e.document().width(), e.document().height()), (600, 800));
        assert_eq!(bounds(&e, id), Rect::new(300.0, 300.0, 100.0, 100.0));
        assert_eq!(e.selection(), [id], "selection survives");
        assert!(
            e.handles()
                .iter()
                .any(|(_, p)| *p == Point::new(300.0, 300.0)),
            "handles follow"
        );

        e.set_tool(ToolKind::Crop);
        drag(&mut e, (10.0, 10.0), (100.0, 100.0), NONE);
        assert!(e.crop_rect().is_some());
        e.transform_image(ImageTransform::FLIP_HORIZONTAL, None);
        assert!(e.crop_rect().is_none(), "pending crop is discarded");
        assert_eq!(bounds(&e, id), Rect::new(200.0, 300.0, 100.0, 100.0));

        // rotate → draw → flip → undo → undo → undo
        let second = draw_rect(&mut e, (0.0, 0.0), (50.0, 50.0));
        e.transform_image(ImageTransform::FLIP_VERTICAL, None);
        assert_eq!(e.undo(), Some("flip vertically"));
        assert_eq!(bounds(&e, second), Rect::new(0.0, 0.0, 50.0, 50.0));
        e.undo(); // draw
        e.undo(); // flip horizontally
        assert_eq!(e.undo(), Some("rotate clockwise"));
        assert_eq!((e.document().width(), e.document().height()), (800, 600));
        assert_eq!(bounds(&e, id), Rect::new(300.0, 200.0, 100.0, 100.0));
    }

    fn order(e: &Editor) -> Vec<ShapeId> {
        e.document().shapes().iter().map(|s| s.id).collect()
    }

    fn name(e: &Editor, id: ShapeId) -> String {
        e.document().shape(id).expect("exists").layer_name()
    }

    #[test]
    fn layers_get_per_type_names_that_are_never_reused() {
        let mut e = editor();
        let r1 = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        let r2 = draw_rect(&mut e, (60.0, 10.0), (90.0, 50.0));
        e.set_tool(ToolKind::Ellipse);
        drag(&mut e, (10.0, 100.0), (50.0, 150.0), NONE);
        let el = *order(&e).last().expect("drawn");
        assert_eq!(
            (name(&e, r1), name(&e, r2), name(&e, el)),
            (
                "Rectangle 1".into(),
                "Rectangle 2".into(),
                "Ellipse 1".into()
            )
        );

        e.select_layer(r2, LayerClick::Single);
        assert!(e.delete_selection());
        let r3 = draw_rect(&mut e, (10.0, 200.0), (50.0, 250.0));
        assert_eq!(
            name(&e, r3),
            "Rectangle 3",
            "deleting Rectangle 2 frees no number"
        );
        e.undo(); // the drawing of Rectangle 3
        e.undo(); // the delete
        assert_eq!(name(&e, r2), "Rectangle 2", "undo restores the same layer");
        e.redo();
        e.redo();
        assert_eq!(name(&e, r3), "Rectangle 3", "redo restores id and name");
    }

    #[test]
    fn text_layer_names_follow_the_text_until_renamed() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (10.0, 10.0), (10.0, 10.0), NONE);
        e.set_edit_text("Hello   world\nthis is a long text", &FakeMeasure);
        assert!(e.finish_text_edit());
        let id = order(&e)[0];
        assert_eq!(name(&e, id), "Text \"Hello world this is \u{2026}\"");
        assert!(e.rename_layer(id, "Title"));
        assert_eq!(name(&e, id), "Title");
        assert!(e.edit_text_at(Point::new(15.0, 15.0), TOL));
        e.set_edit_text("Changed", &FakeMeasure);
        e.finish_text_edit();
        assert_eq!(name(&e, id), "Title", "a custom name is kept");
        assert!(e.rename_layer(id, "  "), "empty name: automatic again");
        assert_eq!(name(&e, id), "Text \"Changed\"");
        e.undo();
        assert_eq!(name(&e, id), "Title");
    }

    #[test]
    fn reorder_keeps_id_based_selection_and_is_undoable() {
        let mut e = editor();
        let a = draw_rect(&mut e, (10.0, 10.0), (100.0, 100.0));
        let b = draw_rect(&mut e, (10.0, 10.0), (100.0, 100.0));
        let c = draw_rect(&mut e, (10.0, 10.0), (100.0, 100.0));
        e.select_layer(a, LayerClick::Single);
        e.select_layer(b, LayerClick::Toggle);
        assert!(e.move_layers(LayerMove::ToFront));
        assert_eq!(order(&e), [c, a, b]);
        assert_eq!(
            e.selection(),
            [a, b],
            "selection follows the layers, not the rows"
        );
        // The topmost shape at a point shared by all three is now b.
        assert_eq!(e.document().hit_test(Point::new(10.0, 50.0), TOL), Some(b));
        assert!(!e.move_layers(LayerMove::Forward), "already on top");
        assert!(e.move_layers(LayerMove::Backward));
        assert_eq!(order(&e), [a, b, c]);
        assert_eq!(e.undo(), Some("reorder layers"));
        assert_eq!(order(&e), [c, a, b]);
        e.undo();
        assert_eq!(order(&e), [a, b, c]);
        e.redo();
        assert_eq!(order(&e), [c, a, b]);
    }

    #[test]
    fn multi_delete_is_one_step_restoring_original_positions() {
        let mut e = editor();
        let ids: Vec<ShapeId> = (0..5)
            .map(|i| draw_rect(&mut e, (10.0 * i as f32, 0.0), (10.0 * i as f32 + 8.0, 8.0)))
            .collect();
        e.select_layer(ids[0], LayerClick::Single);
        e.select_layer(ids[2], LayerClick::Toggle);
        e.select_layer(ids[4], LayerClick::Toggle);
        assert!(e.key(Key::Delete, NONE));
        assert_eq!(order(&e), [ids[1], ids[3]]);
        assert_eq!(e.undo(), Some("delete"));
        assert_eq!(order(&e), ids, "every layer back at its old position");
    }

    #[test]
    fn range_and_toggle_selection_in_the_panel() {
        let mut e = editor();
        let ids: Vec<ShapeId> = (0..5)
            .map(|i| draw_rect(&mut e, (10.0 * i as f32, 0.0), (10.0 * i as f32 + 8.0, 8.0)))
            .collect();
        e.select_layer(ids[3], LayerClick::Single);
        e.select_layer(ids[1], LayerClick::Range);
        assert_eq!(e.selection(), &ids[1..=3]);
        e.select_layer(ids[4], LayerClick::Range);
        assert_eq!(
            e.selection(),
            &ids[3..=4],
            "range starts at the anchor again"
        );
        e.select_layer(ids[0], LayerClick::Toggle);
        e.select_layer(ids[3], LayerClick::Toggle);
        assert_eq!(e.selection(), [ids[4], ids[0]]);
        e.clear_selection();
        assert!(e.selection().is_empty());
    }

    #[test]
    fn hidden_and_locked_layers_are_out_of_reach_on_the_canvas() {
        let mut e = editor();
        let low = draw_rect(&mut e, (10.0, 10.0), (100.0, 100.0));
        let high = draw_rect(&mut e, (10.0, 10.0), (100.0, 100.0));
        let p = Point::new(10.0, 50.0); // on both outlines
        assert!(e.set_layer_locked(high, true));
        assert_eq!(
            e.document().hit_test(p, TOL),
            Some(low),
            "locked layer is skipped"
        );
        assert!(e.set_layer_visible(low, false));
        assert_eq!(e.document().hit_test(p, TOL), None);
        e.select_all();
        assert!(
            e.selection().is_empty(),
            "select all skips hidden and locked layers"
        );

        // Selected in the panel: no handles, no nudging, no deleting.
        e.select_layer(high, LayerClick::Single);
        assert!(e.handles().is_empty());
        assert!(!e.key(Key::Right, NONE));
        assert!(!e.can_delete());
        assert!(!e.key(Key::Delete, NONE));
        // Reordering still works.
        assert!(e.move_layers(LayerMove::ToBack));
        assert_eq!(order(&e), [high, low]);

        assert_eq!(e.undo(), Some("reorder layers"));
        assert_eq!(e.undo(), Some("hide layer"));
        assert_eq!(e.undo(), Some("lock layer"));
        assert_eq!(e.document().hit_test(p, TOL), Some(high));
    }

    #[test]
    fn duplicate_puts_copies_above_their_originals() {
        let mut e = editor();
        let a = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        let b = draw_rect(&mut e, (20.0, 20.0), (60.0, 60.0));
        let c = draw_rect(&mut e, (30.0, 30.0), (70.0, 70.0));
        e.select_layer(a, LayerClick::Single);
        e.select_layer(c, LayerClick::Toggle);
        assert!(e.duplicate_selection());
        let o = order(&e);
        assert_eq!(o.len(), 5);
        assert_eq!((o[0], o[2], o[3]), (a, b, c));
        assert_eq!(e.selection(), [o[1], o[4]], "the copies are selected");
        assert_eq!(name(&e, o[1]), "Rectangle 1 copy");
        assert_eq!(bounds(&e, o[4]), bounds(&e, c), "in place");
        assert_eq!(e.undo(), Some("duplicate"));
        assert_eq!(order(&e), [a, b, c]);
        e.redo();
        assert_eq!(order(&e), o);
    }

    #[test]
    fn layer_state_survives_rotate_crop_and_mixed_undo() {
        let mut e = editor(); // 800 × 600
        let a = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        let b = draw_rect(&mut e, (100.0, 100.0), (150.0, 150.0));
        assert!(e.rename_layer(a, "Box"));
        assert!(e.set_layer_visible(b, false));
        e.select_layer(a, LayerClick::Single);
        assert!(e.move_layers(LayerMove::ToFront));
        e.transform_image(ImageTransform::ROTATE_CW, None);
        e.set_tool(ToolKind::Crop);
        drag(&mut e, (0.0, 0.0), (300.0, 300.0), NONE);
        assert!(e.key(Key::Enter, NONE));
        let c = draw_rect(&mut e, (5.0, 5.0), (40.0, 40.0));
        let state = |e: &Editor| -> Vec<(ShapeId, String, bool)> {
            e.document()
                .shapes()
                .iter()
                .map(|s| (s.id, s.layer_name(), s.layer.visible))
                .collect()
        };
        assert_eq!(
            state(&e),
            [
                (b, "Rectangle 2".into(), false),
                (a, "Box".into(), true),
                (c, "Rectangle 3".into(), true)
            ]
        );
        let after = state(&e);
        for _ in 0..6 {
            e.undo();
        }
        assert_eq!(
            state(&e),
            [
                (a, "Rectangle 1".into(), true),
                (b, "Rectangle 2".into(), true)
            ]
        );
        for _ in 0..6 {
            e.redo();
        }
        assert_eq!(state(&e), after);
    }

    #[test]
    fn step_numbers_follow_creation_not_stacking() {
        let mut e = editor();
        e.set_tool(ToolKind::Step);
        for x in [100.0, 200.0, 300.0] {
            drag(&mut e, (x, 100.0), (x, 100.0), NONE);
        }
        let o = order(&e);
        e.select_layer(o[0], LayerClick::Single);
        assert!(e.move_layers(LayerMove::ToFront));
        let doc = e.document();
        assert_eq!(doc.step_number(o[0]), Some(1), "still number 1 on top");
        assert_eq!(doc.step_numbers(), [Some(2), Some(3), Some(1)]);
    }

    #[test]
    fn enter_during_crop_drag_applies_the_shown_rect() {
        let mut e = editor(); // 800 × 600
        e.set_tool(ToolKind::Crop);
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), NONE);
        // Resize with the right handle, Enter before releasing the mouse.
        e.pointer_down(Point::new(300.0, 150.0), NONE, TOL);
        e.pointer_move(Point::new(400.0, 150.0), NONE);
        assert!(e.key(Key::Enter, NONE));
        assert_eq!((e.document().width(), e.document().height()), (300, 100));
        assert!(e.crop_rect().is_none(), "no stale crop rect left behind");
        e.pointer_up(Point::new(400.0, 150.0), NONE);
        assert!(e.crop_rect().is_none());
        assert_eq!((e.document().width(), e.document().height()), (300, 100));
    }

    #[test]
    fn crop_rect_moves_resizes_and_cancels() {
        let mut e = editor();
        e.set_tool(ToolKind::Crop);
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), NONE);
        // Move inside, kept within the image.
        drag(&mut e, (200.0, 150.0), (900.0, 150.0), NONE);
        assert_eq!(e.crop_rect(), Some(Rect::new(600.0, 100.0, 200.0, 100.0)));
        // Resize with the left handle.
        drag(&mut e, (600.0, 150.0), (500.0, 150.0), NONE);
        assert_eq!(e.crop_rect(), Some(Rect::new(500.0, 100.0, 300.0, 100.0)));
        // A click outside clears it; Esc cancels a pending one.
        drag(&mut e, (50.0, 500.0), (50.0, 500.0), NONE);
        assert!(e.crop_rect().is_none());
        drag(&mut e, (100.0, 100.0), (300.0, 200.0), NONE);
        assert!(e.key(Key::Escape, NONE));
        assert!(e.crop_rect().is_none());
        assert!(!e.key(Key::Enter, NONE), "nothing to apply");
        assert!(!e.can_undo());
    }

    #[test]
    fn options_change_defaults_without_selection() {
        let mut e = editor();
        e.set_tool(ToolKind::Rectangle);
        e.change_style("color", |s| s.stroke = Color::BLACK, &FakeMeasure);
        assert!(!e.can_undo(), "defaults are not document edits");
        let target = e.options_target().expect("drawing tool");
        assert_eq!(
            (target.tool, target.shapes, target.style.stroke),
            (ToolKind::Rectangle, 0, Color::BLACK)
        );
        let id = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        assert_eq!(
            e.document().shape(id).map(|s| s.style.stroke),
            Some(Color::BLACK)
        );
        e.set_tool(ToolKind::Select);
        e.clear_selection();
        assert!(e.options_target().is_none(), "nothing selected");
    }

    #[test]
    fn drawn_shapes_are_selected_and_edited_live_with_the_tool_kept() {
        let mut e = editor();
        let a = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        assert_eq!((e.tool(), e.selection()), (ToolKind::Rectangle, &[a][..]));
        assert_eq!(e.handles().len(), 8, "handles of the new shape");
        let target = e.options_target().expect("the new shape");
        assert_eq!((target.tool, target.shapes), (ToolKind::Rectangle, 1));

        // A slider drag on the new shape is one undo step and sets up the next shape.
        for w in [4.0, 5.0, 6.0] {
            e.change_style("width", move |s| s.stroke_width = w, &FakeMeasure);
        }
        e.end_style_merge();
        e.change_style("color", |s| s.stroke = Color::BLACK, &FakeMeasure);
        let style = |e: &Editor, id| {
            e.document()
                .shape(id)
                .map(|s| (s.style.stroke_width, s.style.stroke))
        };
        assert_eq!(style(&e, a), Some((6.0, Color::BLACK)));
        e.undo();
        assert_eq!(style(&e, a), Some((6.0, Color::RED)));
        e.undo();
        assert_eq!(style(&e, a), Some((3.0, Color::RED)));
        e.redo();
        e.redo();

        // The next shape moves the selection and uses the changed options.
        let b = draw_rect(&mut e, (300.0, 100.0), (400.0, 200.0));
        assert_eq!(e.selection(), [b]);
        assert_eq!(style(&e, b), Some((6.0, Color::BLACK)));

        // Its handles still resize it with the drawing tool.
        drag(&mut e, (400.0, 200.0), (450.0, 250.0), NONE);
        assert_eq!(e.document().shapes().len(), 2, "resized, not drawn");
        assert_eq!(bounds(&e, b), Rect::new(300.0, 100.0, 150.0, 150.0));

        // Esc deselects and keeps the tool; so does a click on empty space.
        assert!(e.key(Key::Escape, NONE));
        assert!(e.selection().is_empty());
        assert_eq!(e.tool(), ToolKind::Rectangle);
        assert_eq!(
            e.options_target().map(|t| t.shapes),
            Some(0),
            "back to the tool's defaults"
        );
        draw_rect(&mut e, (100.0, 300.0), (200.0, 400.0));
        drag(&mut e, (600.0, 500.0), (600.0, 500.0), NONE);
        assert!(e.selection().is_empty());
        assert_eq!(e.document().shapes().len(), 3, "a click draws nothing");
    }

    #[test]
    fn finished_text_and_steps_are_selected() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        e.set_edit_text("Hi", &FakeMeasure);
        assert!(e.key(Key::Escape, NONE), "finishes typing");
        let text = e.document().shapes()[0].id;
        assert_eq!((e.tool(), e.selection()), (ToolKind::Text, &[text][..]));
        e.change_style("color", |s| s.stroke = Color::BLACK, &FakeMeasure);
        assert_eq!(
            e.document().shape(text).map(|s| s.style.stroke),
            Some(Color::BLACK)
        );
        assert!(e.can_undo());

        e.set_tool(ToolKind::Step);
        drag(&mut e, (300.0, 300.0), (300.0, 300.0), NONE);
        let step = e.document().shapes()[1].id;
        assert_eq!((e.tool(), e.selection()), (ToolKind::Step, &[step][..]));
    }

    #[test]
    fn options_change_selection_and_merge_slider_series() {
        let mut e = editor();
        let a = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        let b = draw_rect(&mut e, (300.0, 100.0), (400.0, 200.0));
        e.select_all();
        let width = |e: &Editor, id| e.document().shape(id).map(|s| s.style.stroke_width);
        // A slider drag: many changes of one option, one undo step.
        for w in [4.0, 5.0, 6.0] {
            e.change_style("width", move |s| s.stroke_width = w, &FakeMeasure);
        }
        e.change_style("color", |s| s.stroke = Color::BLACK, &FakeMeasure);
        assert_eq!((width(&e, a), width(&e, b)), (Some(6.0), Some(6.0)));
        assert_eq!(e.options_target().map(|t| t.shapes), Some(2));
        e.undo();
        assert_eq!(
            e.document().shape(a).map(|s| s.style.stroke),
            Some(Color::RED)
        );
        assert_eq!(width(&e, b), Some(6.0));
        e.undo();
        assert_eq!((width(&e, a), width(&e, b)), (Some(3.0), Some(3.0)));
        assert_eq!(
            e.defaults.style(ToolKind::Rectangle).stroke_width,
            3.0,
            "defaults untouched"
        );
    }

    #[test]
    fn font_change_refits_text_box_undoably() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        e.set_edit_text("abcd", &FakeMeasure);
        e.finish_text_edit();
        let id = e.document().shapes()[0].id;
        e.set_tool(ToolKind::Select);
        drag(&mut e, (110.0, 110.0), (110.0, 110.0), NONE);
        assert_eq!(e.selection(), [id]);
        let before = bounds(&e, id);
        e.change_style("size", |s| s.font.size = 48.0, &FakeMeasure);
        assert_eq!(
            bounds(&e, id).width,
            4.0 * 24.0 + 2.0 * TEXT_PADDING,
            "box fits the larger font"
        );
        e.undo();
        assert_eq!(bounds(&e, id), before);
        assert_eq!(
            e.document().shape(id).map(|s| s.style.font.size),
            Some(24.0)
        );
    }

    #[test]
    fn text_tool_click_on_existing_text_edits_it() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        e.set_edit_text("abc", &FakeMeasure);
        e.finish_text_edit();
        drag(&mut e, (110.0, 110.0), (110.0, 110.0), NONE);
        assert!(e.editing_text().is_some());
        assert_eq!(e.document().shapes().len(), 1, "no second box");
    }

    #[test]
    fn typing_is_a_pending_edit_until_suspended() {
        let mut e = editor();
        e.set_tool(ToolKind::Text);
        drag(&mut e, (100.0, 100.0), (100.0, 100.0), NONE);
        assert!(!e.has_pending_edit(), "an empty new box changes nothing");
        e.set_edit_text("abc", &FakeMeasure);
        assert!(e.has_pending_edit());
        let revision = e.history_revision();
        e.suspend();
        assert!(e.editing_text().is_none() && !e.has_pending_edit());
        assert_ne!(e.history_revision(), revision, "the text was recorded");
        // Re-editing without a change is not pending.
        drag(&mut e, (110.0, 110.0), (110.0, 110.0), NONE);
        assert!(e.editing_text().is_some() && !e.has_pending_edit());
    }

    #[test]
    fn dragging_out_leaves_the_source_unchanged() {
        let mut e = editor();
        let id = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        let before = e.document().shapes().to_vec();
        let revision = e.history_revision();
        e.set_tool(ToolKind::Select);
        e.pointer_down(Point::new(100.0, 150.0), NONE, TOL);
        e.pointer_move(Point::new(140.0, 150.0), NONE);
        let Some(DragOut::Shapes(shapes)) = e.take_drag_out() else {
            panic!("the moved shape")
        };
        assert_eq!(shapes.len(), 1);
        assert_eq!(
            shapes[0].bounds(),
            before[0].bounds(),
            "copied as it was before the drag"
        );
        assert_eq!(e.document().shapes(), &before[..], "moved back");
        assert_eq!(e.history_revision(), revision, "nothing recorded");
        assert_eq!(e.selection(), [id]);
        e.pointer_up(Point::new(140.0, 150.0), NONE);
        assert_eq!(e.document().shapes(), &before[..]);
        // An empty area: the whole picture; other tools: nothing.
        e.pointer_down(Point::new(500.0, 500.0), NONE, TOL);
        assert!(matches!(e.take_drag_out(), Some(DragOut::Picture)));
        e.set_tool(ToolKind::Rectangle);
        assert!(e.take_drag_out().is_none());
    }

    #[test]
    fn inserted_shapes_are_centered_selected_and_one_undo_step() {
        let mut source = editor();
        draw_rect(&mut source, (10.0, 10.0), (50.0, 30.0));
        let shapes = source.document().shapes().to_vec();
        let mut e = editor();
        draw_rect(&mut e, (0.0, 0.0), (5.0, 5.0));
        e.set_tool(ToolKind::Ellipse);
        assert_eq!(
            e.insert_shapes(shapes.clone(), Some(Point::new(300.0, 200.0))),
            1
        );
        let inserted = e.document().shapes().last().expect("inserted").clone();
        assert_eq!(inserted.bounds().center(), Point::new(300.0, 200.0));
        assert_eq!(
            inserted.layer_name(),
            "Rectangle 2",
            "numbered in this document"
        );
        assert_eq!(
            (e.tool(), e.selection()),
            (ToolKind::Select, &[inserted.id][..])
        );
        assert_eq!(e.undo(), Some("insert layers"));
        assert_eq!(e.document().shapes().len(), 1);
        e.redo();
        assert_eq!(e.document().shapes().len(), 2);
        // Without a position: centered on the image (800 × 600).
        e.insert_shapes(shapes.clone(), None);
        assert_eq!(
            e.document().shapes().last().map(|s| s.bounds().center()),
            Some(Point::new(400.0, 300.0))
        );
        // Dropped at the corner: kept inside the image, as it fits.
        e.insert_shapes(shapes, Some(Point::new(795.0, 598.0)));
        let corner = e
            .document()
            .shapes()
            .last()
            .expect("inserted")
            .visual_bounds();
        assert!(
            corner.right() <= 800.0 && corner.bottom() <= 600.0,
            "{corner:?}"
        );
        assert!(
            corner.right() >= 799.0 && corner.bottom() >= 599.0,
            "only as far as needed: {corner:?}"
        );
    }

    #[test]
    fn suspend_cancels_a_drag() {
        let mut e = editor();
        let id = draw_rect(&mut e, (100.0, 100.0), (200.0, 200.0));
        let before = bounds(&e, id);
        e.set_tool(ToolKind::Select);
        e.pointer_down(Point::new(100.0, 150.0), NONE, TOL);
        e.pointer_move(Point::new(130.0, 150.0), NONE);
        assert_ne!(bounds(&e, id), before);
        e.suspend();
        assert_eq!(bounds(&e, id), before);
        assert!(!e.is_dragging());
    }

    #[test]
    fn pipette_recolors_the_selection_as_one_undo_step() {
        let mut e = editor();
        let a = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        let b = draw_rect(&mut e, (100.0, 10.0), (150.0, 50.0));
        e.set_tool(ToolKind::Select);
        e.select_all();
        e.set_tool(ToolKind::Pipette);
        assert_eq!(e.selection().len(), 2, "the pipette keeps the selection");
        assert!(e.options_target().is_none());
        assert_eq!(e.pipette_target(), PipetteTarget::Selection(2));
        let green = Color::rgb(0, 200, 0);
        assert_eq!(
            e.apply_picked_color(green, false, &FakeMeasure),
            Some(PipetteTarget::Selection(2))
        );
        assert_eq!(e.tool(), ToolKind::Pipette, "stays on the pipette");
        assert_eq!(e.selection().len(), 2);
        let stroke = |e: &Editor, id| e.document().shape(id).map(|s| s.style.stroke);
        assert_eq!((stroke(&e, a), stroke(&e, b)), (Some(green), Some(green)));
        // A second pick right away is its own undo step.
        assert_eq!(
            e.pipette_target(),
            PipetteTarget::Selection(2),
            "same target again"
        );
        e.apply_picked_color(Color::BLACK, false, &FakeMeasure);
        e.undo();
        assert_eq!((stroke(&e, a), stroke(&e, b)), (Some(green), Some(green)));
        e.undo();
        assert_eq!(
            (stroke(&e, a), stroke(&e, b)),
            (Some(Color::RED), Some(Color::RED))
        );
        assert_eq!(
            e.defaults.style(ToolKind::Rectangle).stroke,
            Color::RED,
            "defaults untouched"
        );
    }

    #[test]
    fn pipette_sets_the_previous_tools_defaults() {
        let mut e = editor();
        e.set_tool(ToolKind::Arrow);
        e.set_tool(ToolKind::Pipette);
        assert_eq!(e.pipette_target(), PipetteTarget::Tool(ToolKind::Arrow));
        e.apply_picked_color(Color::BLACK, false, &FakeMeasure);
        assert_eq!(e.tool(), ToolKind::Pipette, "stays on the pipette");
        assert_eq!(e.defaults.style(ToolKind::Arrow).stroke, Color::BLACK);
        assert_eq!(
            e.defaults.style(ToolKind::Line).stroke,
            Color::RED,
            "other tools untouched"
        );
        assert!(!e.can_undo(), "defaults are not document edits");
    }

    #[test]
    fn pipette_fill_only_where_shapes_have_one() {
        let mut e = editor();
        e.set_tool(ToolKind::Line);
        e.set_tool(ToolKind::Pipette);
        assert_eq!(
            e.apply_picked_color(Color::BLACK, true, &FakeMeasure),
            None,
            "lines have no fill"
        );
        assert_eq!(e.tool(), ToolKind::Pipette, "stays on the pipette");
        assert_eq!(e.defaults.style(ToolKind::Line).fill, None);

        // A mixed selection: only the rectangle gets the fill.
        let rect = draw_rect(&mut e, (10.0, 10.0), (50.0, 50.0));
        e.set_tool(ToolKind::Line);
        drag(&mut e, (100.0, 100.0), (200.0, 150.0), NONE);
        let line = e.document().shapes().last().expect("line").id;
        e.set_tool(ToolKind::Select);
        e.select_all();
        e.set_tool(ToolKind::Pipette);
        let blue = Color::rgb(0, 0, 255);
        assert_eq!(
            e.apply_picked_color(blue, true, &FakeMeasure),
            Some(PipetteTarget::Selection(1))
        );
        assert_eq!(
            e.document().shape(rect).and_then(|s| s.style.fill),
            Some(blue)
        );
        assert_eq!(e.document().shape(line).and_then(|s| s.style.fill), None);
        assert_eq!(e.selection().len(), 2, "selection restored");
    }

    #[test]
    fn pipette_without_a_target_sets_every_drawing_tool() {
        let mut e = editor();
        e.set_tool(ToolKind::Pipette);
        assert_eq!(e.pipette_target(), PipetteTarget::AllTools);
        e.apply_picked_color(Color::BLACK, false, &FakeMeasure);
        assert_eq!(e.tool(), ToolKind::Pipette);
        for tool in COLOR_TOOLS {
            assert_eq!(e.defaults.style(tool).stroke, Color::BLACK, "{tool:?}");
        }
        assert_eq!(e.defaults.style(ToolKind::Obfuscate), Style::default());
    }

    #[test]
    fn escape_leaves_the_pipette_for_the_previous_tool() {
        let mut e = editor();
        e.set_tool(ToolKind::Ellipse);
        e.set_tool(ToolKind::Pipette);
        e.pointer_down(Point::new(10.0, 10.0), NONE, TOL);
        assert!(
            e.document().shapes().is_empty(),
            "the pipette draws nothing"
        );
        assert!(e.key(Key::Escape, NONE));
        assert_eq!(e.tool(), ToolKind::Ellipse);
    }
}
