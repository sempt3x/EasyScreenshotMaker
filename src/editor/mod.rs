//! Editor document model (UI-independent): the document with its
//! annotation shapes, undoable commands and the interactive tool controller.

mod controller;
mod document;
pub mod geom;
mod history;
mod layers;
mod packed;
mod shape;
pub mod smooth;
mod style;
mod transform;
pub mod vector;

pub use controller::{
    tool_for, Cursor, DragOut, Editor, Key, LayerClick, Modifiers, OptionsTarget, PipetteTarget,
    TextMeasure, ToolDefaults, ToolKind,
};
pub use document::{Document, DocumentSource};
pub use history::{Command, History, TransformState};
pub use layers::LayerMove;
pub use packed::PackedImage;
pub use shape::{
    bubble_tail_base, step_radius, ArrowHead, BubbleSide, Handle, LayerImage, LayerMeta, Shape,
    ShapeId, ShapeKind, TEXT_PADDING,
};
pub use style::{Color, Font, ObfuscateMode, Obfuscation, Style};
pub use transform::{FlipAxis, ImageTransform};
