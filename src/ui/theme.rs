//! Colors and the look of the editor shared by all parts of the UI.

use eframe::egui::{self, Color32, Visuals};

use crate::editor::Color;

/// Selection outlines, handles and highlights on the canvas and overlay.
pub const ACCENT: Color32 = Color32::from_rgb(0x1e, 0x88, 0xe5);
/// Error messages in the status bar and dialogs.
pub const ERROR: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);
/// Dims what is outside the crop rectangle or the region selection.
pub const DIM: Color32 = Color32::from_black_alpha(0x90);
/// Background of small labels over images (sizes, hints, coordinates).
pub const LABEL_BG: Color32 = Color32::from_black_alpha(0xc0);

/// Applies the app's tweaks to the default egui look (both themes).
pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.5;
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    });
    // Ctrl+plus/minus zoom the image, not the whole UI.
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
}

/// Border lines between the panels.
pub fn border(visuals: &Visuals) -> Color32 {
    visuals.widgets.noninteractive.bg_stroke.color
}

/// Background behind the image.
pub fn canvas_background(visuals: &Visuals) -> Color32 {
    visuals.extreme_bg_color
}

/// Text and icon color for normal content.
pub fn foreground(visuals: &Visuals) -> Color32 {
    visuals.text_color()
}

/// Secondary text (hints, placeholders).
pub fn weak(visuals: &Visuals) -> Color32 {
    visuals.weak_text_color()
}

/// An editor color as an egui color.
pub fn to_egui(c: Color) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}
