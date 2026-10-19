//! Rasterization: fonts and text layout, and flattening a document with its
//! annotations into one image (for saving and copying).

mod export;
mod fonts;
pub mod obfuscate;
mod text;

pub use export::{
    color_at, obfuscation_inputs, rasterize_visual, render_document, render_obfuscation,
    render_shape_layers, ObfuscationInputs, ObfuscationJob, ObfuscationPatch, ShapeRaster,
};
pub use fonts::{font_data, font_families, warm_up as warm_up_fonts};
pub use text::{render_label, FontMeasure, LabelRaster};
