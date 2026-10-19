//! The options bar: settings of the active tool or of the selected shapes.

use eframe::egui::{self, vec2, Color32, Rect, RichText, Sense, Stroke, StrokeKind};

use super::icons::{Icon, Icons};
use super::keys;
use super::theme;
use crate::editor::{Color, Editor, ObfuscateMode, PipetteTarget, ShapeKind, ToolKind};
use crate::keymap::Command;

/// The palette of the color buttons.
const PALETTE: [[u32; 8]; 2] = [
    [
        0xE53935, 0xFB8C00, 0xFFEB3B, 0x43A047, 0x00ACC1, 0x1E88E5, 0x3949AB, 0x8E24AA,
    ],
    [
        0xD81B60, 0x6D4C41, 0x000000, 0x424242, 0x9E9E9E, 0xE0E0E0, 0xFFFFFF, 0xFFF59D,
    ],
];

/// One change in the options bar.
#[derive(Debug, Clone, PartialEq)]
pub enum OptionChange {
    StrokeColor(Color),
    /// A color typed as text (validated by the app).
    StrokeHex(String),
    FillColor(Color),
    FillHex(String),
    FillEnabled(bool),
    Width(f32),
    Radius(f32),
    /// Percent.
    Opacity(f32),
    FontFamily(String),
    FontSize(f32),
    Bold(bool),
    Italic(bool),
    Marker(bool),
    SelectAfterDraw(bool),
    /// Blur (`true`) or pixelate.
    ObfuscateBlur(bool),
    /// Strength slider moved (live; merged into one undo step).
    StrengthSlider(f32),
    /// Strength slider released (ends the undo step).
    StrengthReleased,
    /// Strength typed or stepped in the number field.
    StrengthSpin(f32),
    CropApply,
    CropCancel,
    /// Copy a color code to the clipboard.
    CopyText(String),
}

/// What the options bar shows (for the active tool or selection).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOptions {
    pub visible: bool,
    pub title: String,
    pub has_color: bool,
    pub color: Color,
    pub has_width: bool,
    pub width: i32,
    pub has_fill: bool,
    pub fill_enabled: bool,
    pub fill: Color,
    pub has_radius: bool,
    pub radius: i32,
    pub has_opacity: bool,
    pub opacity: i32,
    pub has_font: bool,
    pub font_family: String,
    pub font_size: i32,
    pub bold: bool,
    pub italic: bool,
    /// Step labels: only a size (the number's font size).
    pub has_size: bool,
    pub has_marker: bool,
    pub marker: bool,
    pub has_select_after: bool,
    pub select_after: bool,
    /// Blur / Pixelate: mode and the strength of that mode.
    pub has_obfuscation: bool,
    pub obfuscate_blur: bool,
    pub strength: i32,
    pub strength_min: i32,
    pub strength_max: i32,
    pub is_crop: bool,
    pub can_apply: bool,
    /// Color picker: the last picked color (codes to copy) and where a pick goes.
    pub is_pipette: bool,
    pub pipette_color: Option<Color>,
    pub pipette_hint: String,
}

impl Default for ToolOptions {
    /// Nothing to show.
    fn default() -> Self {
        Self {
            visible: false,
            title: String::new(),
            has_color: false,
            color: Color::BLACK,
            has_width: false,
            width: 0,
            has_fill: false,
            fill_enabled: false,
            fill: Color::WHITE,
            has_radius: false,
            radius: 0,
            has_opacity: false,
            opacity: 100,
            has_font: false,
            font_family: String::new(),
            font_size: 0,
            bold: false,
            italic: false,
            has_size: false,
            has_marker: false,
            marker: false,
            has_select_after: false,
            select_after: false,
            has_obfuscation: false,
            obfuscate_blur: false,
            strength: 0,
            strength_min: 0,
            strength_max: 0,
            is_crop: false,
            can_apply: false,
            is_pipette: false,
            pipette_color: None,
            pipette_hint: String::new(),
        }
    }
}

/// The options bar content for the editor's current state.
pub fn tool_options(editor: &Editor) -> ToolOptions {
    if editor.tool() == ToolKind::Crop {
        return ToolOptions {
            visible: true,
            title: "Crop".into(),
            is_crop: true,
            can_apply: editor.crop_rect().is_some(),
            ..ToolOptions::default()
        };
    }
    let Some(target) = editor.options_target() else {
        return ToolOptions::default();
    };
    let style = &target.style;
    // Image layers (no tool draws them): only their opacity.
    let name = if target.tool == ToolKind::Select {
        "Image"
    } else {
        tool_name(target.tool)
    };
    let title = match target.shapes {
        0 => name.to_owned(),
        1 => format!("{name} (selected)"),
        n => format!("{n} shapes"),
    };
    use ToolKind as T;
    let t = target.tool;
    // Tool settings stay visible while the drawing tool's last shape is selected.
    let drawing = editor.tool() == t;
    let marker = if target.shapes == 0 {
        editor.defaults.highlight_marker
    } else {
        let doc = editor.document();
        editor
            .selection()
            .first()
            .and_then(|&id| doc.shape(id))
            .is_some_and(|s| matches!(s.kind, ShapeKind::Marker { .. }))
    };
    if t == T::Select {
        return ToolOptions {
            visible: true,
            title,
            has_opacity: true,
            opacity: (style.opacity * 100.0).round() as i32,
            ..ToolOptions::default()
        };
    }
    ToolOptions {
        visible: true,
        title,
        has_color: t != T::Obfuscate,
        color: style.stroke,
        has_width: matches!(
            t,
            T::Rectangle | T::Ellipse | T::Cross | T::Line | T::Arrow | T::Freehand | T::Bubble
        ) || (t == T::Highlight && marker),
        width: style.stroke_width.round() as i32,
        has_fill: matches!(t, T::Rectangle | T::Ellipse | T::Text | T::Bubble),
        fill_enabled: style.fill.is_some(),
        fill: style.fill.unwrap_or(Color::WHITE),
        has_radius: matches!(t, T::Rectangle | T::Text | T::Bubble),
        radius: style.corner_radius.round() as i32,
        has_opacity: t != T::Obfuscate,
        opacity: (style.opacity * 100.0).round() as i32,
        has_font: matches!(t, T::Text | T::Bubble),
        font_family: style.font.family.clone(),
        font_size: style.font.size.round() as i32,
        bold: style.font.bold,
        italic: style.font.italic,
        has_size: t == T::Step,
        has_marker: t == T::Highlight && drawing,
        marker: editor.defaults.highlight_marker,
        has_select_after: drawing,
        select_after: editor.defaults.select_after_draw,
        has_obfuscation: t == T::Obfuscate,
        obfuscate_blur: style.obfuscation.mode == ObfuscateMode::Blur,
        strength: style.obfuscation.strength() as i32,
        strength_min: style.obfuscation.strength_range().0 as i32,
        strength_max: style.obfuscation.strength_range().1 as i32,
        ..ToolOptions::default()
    }
}

/// Options bar of the pipette: the last picked color (with its codes to
/// copy) and where a click puts it. The color under the pointer is shown
/// next to the cursor instead (it changes on the way to the copy buttons).
pub fn pipette_options(editor: &Editor, picked: Option<Color>) -> ToolOptions {
    let target = match editor.pipette_target() {
        PipetteTarget::Selection(1) => "the selected shape".to_owned(),
        PipetteTarget::Selection(n) => format!("the {n} selected shapes"),
        PipetteTarget::Tool(tool) => format!("new {} shapes", tool_name(tool)),
        PipetteTarget::AllTools => "all drawing tools".to_owned(),
    };
    ToolOptions {
        visible: true,
        title: tool_name(ToolKind::Pipette).into(),
        is_pipette: true,
        pipette_color: picked,
        pipette_hint: format!("Click: color, Shift+click: fill – for {target}"),
        ..ToolOptions::default()
    }
}

/// Display name of a tool.
pub fn tool_name(tool: ToolKind) -> &'static str {
    match tool {
        ToolKind::Select => "Select",
        ToolKind::Rectangle => "Rectangle",
        ToolKind::Ellipse => "Ellipse",
        ToolKind::Cross => "Cross",
        ToolKind::Line => "Line",
        ToolKind::Arrow => "Arrow",
        ToolKind::Freehand => "Freehand",
        ToolKind::Text => "Text",
        ToolKind::Bubble => "Speech bubble",
        ToolKind::Step => "Step label",
        ToolKind::Highlight => "Highlight",
        ToolKind::Obfuscate => "Blur / Pixelate",
        ToolKind::Pipette => "Color picker",
        ToolKind::Crop => "Crop",
    }
}

/// Draws the options bar; returns the changes the user made.
pub fn show(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    options: &ToolOptions,
    families: &[String],
) -> Vec<OptionChange> {
    let mut changes = Vec::new();
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(4.0);
        if !options.visible {
            ui.label(RichText::new("Select a shape or a drawing tool to see its options").color(theme::weak(ui.visuals())));
            return;
        }
        ui.label(RichText::new(&options.title).strong());
        let gap = |ui: &mut egui::Ui| ui.add_space(8.0);

        if options.has_color {
            gap(ui);
            let text = options.has_font;
            ui.label(if text { "Text" } else { "Color" });
            let tip = if text {
                "Text color – pick from the palette or enter #RRGGBB."
            } else {
                "Color – pick from the palette or enter #RRGGBB."
            };
            color_button(ui, "stroke", options.color, true, tip, &mut changes, OptionChange::StrokeColor, OptionChange::StrokeHex);
        }

        if options.has_width {
            gap(ui);
            let text = options.has_font;
            let tip = if text { "Border – width of the bubble outline in pixels." } else { "Width – line width in pixels." };
            ui.label(if text { "Border" } else { "Width" }).on_hover_text(tip);
            let mut width = options.width;
            if ui.add(egui::DragValue::new(&mut width).range(1..=60).suffix(" px")).on_hover_text(tip).changed() {
                changes.push(OptionChange::Width(width as f32));
            }
        }

        if options.has_fill {
            gap(ui);
            let text = options.has_font;
            let mut enabled = options.fill_enabled;
            let tip = if text { "Background – fill the box behind the text." } else { "Fill – fill the shape with a color." };
            if ui.checkbox(&mut enabled, if text { "Background" } else { "Fill" }).on_hover_text(tip).changed() {
                changes.push(OptionChange::FillEnabled(enabled));
            }
            let tip = if options.fill_enabled {
                "Fill color – pick from the palette or enter #RRGGBB."
            } else {
                "Fill color – turn on the fill first."
            };
            color_button(ui, "fill", options.fill, options.fill_enabled, tip, &mut changes, OptionChange::FillColor, OptionChange::FillHex);
        }

        if options.has_radius {
            gap(ui);
            let tip = "Corners – corner radius in pixels (0: square corners).";
            ui.label("Corners").on_hover_text(tip);
            let mut radius = options.radius;
            if ui.add(egui::DragValue::new(&mut radius).range(0..=100).suffix(" px")).on_hover_text(tip).changed() {
                changes.push(OptionChange::Radius(radius as f32));
            }
        }

        if options.has_font {
            gap(ui);
            let mut family = options.font_family.clone();
            egui::ComboBox::from_id_salt("font-family")
                .selected_text(&family)
                .width(170.0)
                .height(400.0)
                .show_ui(ui, |ui| {
                    for name in families {
                        if ui.selectable_value(&mut family, name.clone(), name).clicked() {
                            changes.push(OptionChange::FontFamily(name.clone()));
                        }
                    }
                })
                .response
                .on_hover_text("Font family");
            let mut bold = options.bold;
            if ui.checkbox(&mut bold, "Bold").on_hover_text("Bold text").changed() {
                changes.push(OptionChange::Bold(bold));
            }
            let mut italic = options.italic;
            if ui.checkbox(&mut italic, "Italic").on_hover_text("Italic text").changed() {
                changes.push(OptionChange::Italic(italic));
            }
        }

        if options.has_font || options.has_size {
            gap(ui);
            let tip = if options.has_font { "Size – font size in pixels." } else { "Size – size of the step numbers in pixels." };
            ui.label("Size").on_hover_text(tip);
            let mut size = options.font_size;
            if ui.add(egui::DragValue::new(&mut size).range(6..=200).suffix(" px")).on_hover_text(tip).changed() {
                changes.push(OptionChange::FontSize(size as f32));
            }
        }

        if options.has_opacity {
            gap(ui);
            let tip = "Opacity – how much the shape covers the image (10–100 %).";
            ui.label("Opacity").on_hover_text(tip);
            let mut opacity = options.opacity;
            let slider = egui::Slider::new(&mut opacity, 10..=100).suffix(" %");
            if ui.add(slider).on_hover_text(tip).changed() {
                changes.push(OptionChange::Opacity(opacity as f32));
            }
        }

        if options.has_obfuscation {
            gap(ui);
            ui.label("Mode");
            let mut blur = options.obfuscate_blur;
            egui::ComboBox::from_id_salt("obfuscate-mode")
                .selected_text(if blur { "Blur" } else { "Pixelate" })
                .width(100.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut blur, false, "Pixelate").clicked() {
                        changes.push(OptionChange::ObfuscateBlur(false));
                    }
                    if ui.selectable_value(&mut blur, true, "Blur").clicked() {
                        changes.push(OptionChange::ObfuscateBlur(true));
                    }
                })
                .response
                .on_hover_text("Mode – Pixelate: coarse blocks. Blur: a soft blur.");
            let tip = if options.obfuscate_blur {
                "Blur radius in pixels: higher hides more. Ctrl+mouse wheel over a selected area changes it too."
            } else {
                "Pixel size in pixels: bigger blocks hide more. Ctrl+mouse wheel over a selected area changes it too."
            };
            ui.label(if options.obfuscate_blur { "Blur radius" } else { "Pixel size" }).on_hover_text(tip);
            let range = options.strength_min..=options.strength_max;
            let mut strength = options.strength;
            // Live while dragging; one undo step per drag.
            let slider = ui.add(egui::Slider::new(&mut strength, range.clone()).show_value(false)).on_hover_text(tip);
            if slider.changed() {
                changes.push(OptionChange::StrengthSlider(strength as f32));
            }
            if slider.drag_stopped() {
                changes.push(OptionChange::StrengthReleased);
            }
            let mut typed = options.strength;
            if ui.add(egui::DragValue::new(&mut typed).range(range).suffix(" px")).on_hover_text(tip).changed() {
                changes.push(OptionChange::StrengthSpin(typed as f32));
            }
        }

        if options.has_marker {
            gap(ui);
            let mut marker = options.marker;
            let tip = "Freehand marker – paint the highlight like a text marker instead of a rectangle.";
            if ui.checkbox(&mut marker, "Freehand marker").on_hover_text(tip).changed() {
                changes.push(OptionChange::Marker(marker));
            }
        }

        if options.has_select_after {
            gap(ui);
            let mut select = options.select_after;
            let tip = "Select after drawing – switch to the Select tool after each shape (the new shape is always selected).";
            if ui.checkbox(&mut select, "Select after drawing").on_hover_text(tip).changed() {
                changes.push(OptionChange::SelectAfterDraw(select));
            }
        }

        if options.is_pipette {
            gap(ui);
            let (rect, _) = ui.allocate_exact_size(vec2(30.0, 22.0), Sense::hover());
            let border = theme::border(ui.visuals());
            if let Some(color) = options.pipette_color {
                ui.painter().rect_filled(rect, 3.0, theme::to_egui(color));
            }
            ui.painter().rect_stroke(rect, 3.0, Stroke::new(1.0, border), StrokeKind::Inside);
            match options.pipette_color {
                None => {
                    ui.label(RichText::new("No color picked yet").color(theme::weak(ui.visuals())));
                }
                Some(color) => {
                    for code in [color.to_hex(), color.to_rgb_css()] {
                        if copy_code(ui, icons, &code) {
                            changes.push(OptionChange::CopyText(code));
                        }
                    }
                }
            }
            ui.label(RichText::new(&options.pipette_hint).color(theme::weak(ui.visuals())));
        }

        if options.is_crop {
            gap(ui);
            ui.label(if options.can_apply { "Adjust the rectangle, then apply (Enter)" } else { "Drag a rectangle to crop to" });
            let apply = ui.add_enabled(options.can_apply, egui::Button::new("Apply"));
            if apply.on_hover_text(keys::tip(Command::Enter)).on_disabled_hover_text(keys::tip(Command::Enter)).clicked() {
                changes.push(OptionChange::CropApply);
            }
            let cancel = ui.add_enabled(options.can_apply, egui::Button::new("Cancel"));
            if cancel.on_hover_text(keys::tip(Command::Escape)).on_disabled_hover_text(keys::tip(Command::Escape)).clicked() {
                changes.push(OptionChange::CropCancel);
            }
        }
    });
    changes
}

/// A color well that opens a palette with a hex input.
#[allow(clippy::too_many_arguments)]
fn color_button(
    ui: &mut egui::Ui,
    id: &str,
    value: Color,
    enabled: bool,
    tip: &str,
    changes: &mut Vec<OptionChange>,
    picked: fn(Color) -> OptionChange,
    hex: fn(String) -> OptionChange,
) {
    let (rect, response) = ui.allocate_exact_size(
        vec2(30.0, 24.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let visuals = ui.visuals();
    let border = if response.hovered() && enabled {
        theme::ACCENT
    } else {
        theme::border(visuals)
    };
    let fade = if enabled { 1.0 } else { 0.4 };
    ui.painter().rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0, border.gamma_multiply(fade)),
        StrokeKind::Inside,
    );
    ui.painter().rect_filled(
        rect.shrink(4.0),
        2.0,
        theme::to_egui(value).gamma_multiply(fade),
    );
    let response = response.on_hover_text(tip);
    let popup = egui::Popup::menu(&response).id(ui.scope_id().with(("color-popup", id)));
    popup.show(|ui| {
        ui.set_width(186.0);
        for row in PALETTE {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for rgb in row {
                    let color = Color::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                    if swatch(ui, color) {
                        changes.push(picked(color));
                        ui.close();
                    }
                }
            });
        }
        let text_id = ui.scope_id().with("hex");
        let mut text = ui.data_mut(|d| d.get_temp::<String>(text_id).unwrap_or_default());
        let edit = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text("#RRGGBB, Enter")
                .desired_width(f32::INFINITY),
        );
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            changes.push(hex(std::mem::take(&mut text)));
            ui.close();
        }
        ui.data_mut(|d| d.insert_temp(text_id, text));
    });
}

/// One palette color; returns whether it was clicked.
fn swatch(ui: &mut egui::Ui, color: Color) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    ui.painter().rect_filled(rect, 3.0, theme::to_egui(color));
    let border = if response.hovered() {
        theme::ACCENT
    } else {
        theme::border(ui.visuals())
    };
    ui.painter()
        .rect_stroke(rect, 3.0, Stroke::new(1.0, border), StrokeKind::Inside);
    response.clicked()
}

/// A color code in monospace with a copy icon; returns whether it was clicked.
fn copy_code(ui: &mut egui::Ui, icons: &mut Icons, code: &str) -> bool {
    let galley = ui.painter().layout_no_wrap(
        code.to_owned(),
        egui::FontId::monospace(13.0),
        theme::foreground(ui.visuals()),
    );
    let size = vec2(galley.size().x + 5.0 + 14.0 + 10.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(
            rect,
            3.0,
            theme::foreground(ui.visuals()).gamma_multiply(0.1),
        );
    }
    let text_pos = rect.left_center() + vec2(5.0, -galley.size().y / 2.0);
    let icon = Rect::from_center_size(rect.right_center() - vec2(5.0 + 7.0, 0.0), vec2(14.0, 14.0));
    ui.painter().galley(text_pos, galley, Color32::PLACEHOLDER);
    let fg = theme::foreground(ui.visuals()).gamma_multiply(if hovered { 1.0 } else { 0.6 });
    icons.paint(ui, Icon::Copy, icon, fg);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("Copy {code} to the clipboard"))
        .clicked()
}
