//! Small widgets shared by the tool bars and panels.

use eframe::egui::{self, vec2, Rect, Response, Sense, Stroke, StrokeKind, Vec2};

use super::icons::{Icon, Icons};
use super::theme;

/// A square icon button with hover, pressed and checked states. Disabled
/// buttons still show their tooltip (they explain themselves).
pub fn icon_button(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    icon: Icon,
    size: f32,
    tooltip: &str,
    enabled: bool,
    checked: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), sense);
    let visuals = ui.visuals();
    let fg = theme::foreground(visuals);
    let background = if checked {
        Some(theme::ACCENT.gamma_multiply(0.25))
    } else if enabled && response.is_pointer_button_down_on() {
        Some(fg.gamma_multiply(0.2))
    } else if enabled && response.hovered() {
        Some(fg.gamma_multiply(0.1))
    } else {
        None
    };
    if let Some(background) = background {
        ui.painter().rect_filled(rect, 4.0, background);
    }
    if checked {
        ui.painter().rect_stroke(
            rect,
            4.0,
            Stroke::new(1.0, theme::ACCENT),
            StrokeKind::Inside,
        );
    }
    let icon_size = (size * 0.625).round();
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
    icons.paint(
        ui,
        icon,
        icon_rect,
        if enabled { fg } else { fg.gamma_multiply(0.35) },
    );
    if tooltip.is_empty() {
        response
    } else {
        response
            .on_hover_text(tooltip)
            .on_disabled_hover_text(tooltip)
    }
}

/// A short vertical divider between button groups.
pub fn vertical_separator(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 24.0), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)],
        Stroke::new(1.0, theme::border(ui.visuals())),
    );
}

/// A short horizontal divider between button groups.
pub fn horizontal_separator(ui: &mut egui::Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [egui::pos2(rect.min.x, y), egui::pos2(rect.max.x, y)],
        Stroke::new(1.0, theme::border(ui.visuals())),
    );
}
