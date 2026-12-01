//! The layers panel (as in common image editors), docked right of the
//! canvas: topmost layer first, the background image fixed at the bottom.
//!
//! The panel reports what the user did as [`LayerEvent`]s; the app applies
//! them to the document. Rows are dragged to reorder them, or out onto the
//! tab bar to copy them into another document.

use eframe::egui::{self, pos2, vec2, Align, Color32, Id, Layout, Pos2, Rect, RichText, Sense};

use super::icons::{Icon, Icons};
use super::keys;
use super::theme;
use super::widgets::icon_button;
use crate::editor::{Editor, Shape, ShapeId, ShapeKind};
use crate::keymap::Command;

const ROW_HEIGHT: f32 = 28.0;

/// Layer context menu entries that act on the selection (the right-clicked
/// layer is selected first if it is not part of it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerMenuAction {
    Duplicate,
    Delete,
    BringToFront,
    SendToBack,
}

/// What the user did in the panel.
#[derive(Debug, Clone, PartialEq)]
pub enum LayerEvent {
    /// Row clicked (Ctrl: toggle, Shift: range).
    Clicked {
        id: ShapeId,
        ctrl: bool,
        shift: bool,
    },
    /// Click on empty space or the background row.
    Deselect,
    SetVisible(ShapeId, bool),
    SetLocked(ShapeId, bool),
    /// Inline rename confirmed (an empty name restores the automatic one).
    Renamed(ShapeId, String),
    /// The selection was dropped into gap `n` of the list (0 = above the top row).
    Dropped(usize),
    Menu(ShapeId, LayerMenuAction),
    /// A button below the list.
    Command(Command),
    /// The panel's collapse button.
    Collapse,
    /// Rows (or the background, `background`) dragged to a window position.
    DragMoved {
        background: bool,
        pos: Pos2,
    },
    /// Such a drag was released at a window position.
    DragReleased(Pos2),
    /// A rename started or ended (the shortcuts pause while typing).
    Renaming(bool),
}

/// One row of the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerRow {
    pub id: ShapeId,
    pub name: String,
    pub icon: Icon,
    pub visible: bool,
    pub locked: bool,
    pub selected: bool,
}

/// The rows for `editor`'s document, topmost layer first.
pub fn rows(editor: &Editor) -> Vec<LayerRow> {
    let selection = editor.selection();
    editor
        .document()
        .shapes()
        .iter()
        .rev()
        .map(|shape| LayerRow {
            id: shape.id,
            name: shape.layer_name(),
            icon: layer_icon(shape),
            visible: shape.layer.visible,
            locked: shape.layer.locked,
            selected: selection.contains(&shape.id),
        })
        .collect()
}

/// The icon of a layer's shape type (the same icons as the tool palette).
fn layer_icon(shape: &Shape) -> Icon {
    match shape.kind {
        ShapeKind::Rect { .. } => Icon::Rectangle,
        ShapeKind::Ellipse { .. } => Icon::Ellipse,
        ShapeKind::Cross { .. } => Icon::Cross,
        ShapeKind::Line { .. } => Icon::Line,
        ShapeKind::Arrow { .. } => Icon::Arrow,
        ShapeKind::Freehand { .. } => Icon::Freehand,
        ShapeKind::Text { .. } => Icon::Text,
        ShapeKind::Bubble { .. } => Icon::SpeechBubble,
        ShapeKind::Step { .. } => Icon::StepLabel,
        ShapeKind::Obfuscate { .. } => Icon::Obfuscate,
        ShapeKind::Image { .. } => Icon::Image,
        ShapeKind::Highlight { .. } | ShapeKind::Marker { .. } => Icon::Highlight,
    }
}

/// State of the panel between frames.
#[derive(Default)]
pub struct PanelState {
    /// The row being renamed, its text, and whether it has had the focus.
    renaming: Option<(ShapeId, String, bool)>,
    /// Rows are being dragged: the gap they would drop into.
    drag_gap: Option<usize>,
    dragging: bool,
    /// Whether the pressed row was already selected (a plain click on it
    /// then selects it alone on release, so a multi-selection can be dragged).
    press_was_selected: bool,
    /// Selection when the list was last scrolled to it.
    scrolled_to: Vec<ShapeId>,
}

impl PanelState {
    /// Forgets per-document state (another tab is shown).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Starts renaming row `id` (also from the context menu).
    fn start_rename(&mut self, row: &LayerRow, events: &mut Vec<LayerEvent>) {
        self.renaming = Some((row.id, row.name.clone(), false));
        events.push(LayerEvent::Renaming(true));
    }
}

/// What the panel shows besides the rows.
pub struct PanelInput<'a> {
    pub rows: &'a [LayerRow],
    pub has_image: bool,
    pub has_selection: bool,
    pub can_delete: bool,
    /// Rows are being dragged onto another tab (no reordering then).
    pub tab_drag: bool,
}

/// Draws the panel; returns what the user did.
pub fn show(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    state: &mut PanelState,
    input: &PanelInput<'_>,
) -> Vec<LayerEvent> {
    let mut events = Vec::new();
    let fg = theme::foreground(ui.visuals());

    // Header.
    ui.horizontal(|ui| {
        ui.set_height(30.0);
        ui.add_space(8.0);
        ui.label(RichText::new("Layers").strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(2.0);
            if icon_button(
                ui,
                icons,
                Icon::Layers,
                26.0,
                &keys::tip(Command::ToggleLayers),
                true,
                false,
            )
            .clicked()
            {
                events.push(LayerEvent::Collapse);
            }
        });
    });
    ui.separator();

    // Bottom up: the buttons, the background row, then the list in the
    // space that is left.
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let buttons = [
                (Icon::LayerUp, Command::BringForward, input.has_selection),
                (Icon::LayerDown, Command::SendBackward, input.has_selection),
                (Icon::ToFront, Command::BringToFront, input.has_selection),
                (Icon::ToBack, Command::SendToBack, input.has_selection),
                (Icon::Duplicate, Command::Duplicate, input.has_selection),
                (Icon::Trash, Command::Delete, input.can_delete),
            ];
            let width = buttons.len() as f32 * 30.0;
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            ui.spacing_mut().item_spacing.x = 2.0;
            for (icon, command, enabled) in buttons {
                if icon_button(ui, icons, icon, 28.0, &keys::tip(command), enabled, false).clicked()
                {
                    events.push(LayerEvent::Command(command));
                }
            }
        });
        ui.separator();
        // The image itself: always at the bottom, locked and visible.
        if input.has_image {
            background_row(ui, icons, fg, &mut events);
            ui.separator();
        }
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            layer_list(ui, icons, state, input, &mut events)
        });
    });
    events
}

/// The scrolling list of layer rows (with the drop indicator while rows
/// are dragged).
fn layer_list(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    state: &mut PanelState,
    input: &PanelInput<'_>,
    events: &mut Vec<LayerEvent>,
) {
    let mut row_rects: Vec<Rect> = Vec::with_capacity(input.rows.len());
    let scroll_to = first_selected_changed(state, input.rows);
    let list = egui::ScrollArea::vertical()
        .id_salt("layers-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if input.has_image && input.rows.is_empty() {
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("No layers yet – draw a shape")
                            .italics()
                            .color(theme::weak(ui.visuals())),
                    );
                });
            }
            for row in input.rows {
                let rect = layer_row(ui, icons, state, row, input, events);
                if scroll_to == Some(row.id) {
                    ui.scroll_to_rect(rect, None);
                }
                row_rects.push(rect);
            }
            // Clicks below the last row clear the selection.
            let rest = ui.available_size().max(vec2(0.0, 0.0));
            let (_, empty) =
                ui.allocate_exact_size(vec2(ui.available_width(), rest.y.max(4.0)), Sense::click());
            if empty.clicked() {
                events.push(LayerEvent::Deselect);
            }
        });

    // Drop position while dragging rows.
    if state.dragging && !input.tab_drag {
        if let Some(pointer) = ui.ctx().pointer_latest_pos() {
            let gap = row_rects
                .iter()
                .filter(|r| r.center().y < pointer.y)
                .count();
            state.drag_gap = Some(gap);
            let y = match row_rects.get(gap) {
                Some(r) => r.min.y,
                None => row_rects.last().map_or(list.inner_rect.min.y, |r| r.max.y),
            };
            let clip = list.inner_rect;
            if (clip.min.y - 1.0..=clip.max.y + 1.0).contains(&y) {
                let line = Rect::from_min_max(
                    pos2(clip.min.x + 4.0, y - 1.0),
                    pos2(clip.max.x - 4.0, y + 1.0),
                );
                ui.painter().rect_filled(line, 0.0, theme::ACCENT);
            }
        }
    } else {
        state.drag_gap = None;
    }
}

/// The first selected layer, if the selection changed since the list was
/// last scrolled to it.
fn first_selected_changed(state: &mut PanelState, rows: &[LayerRow]) -> Option<ShapeId> {
    let selection: Vec<ShapeId> = rows.iter().filter(|r| r.selected).map(|r| r.id).collect();
    if selection == state.scrolled_to {
        return None;
    }
    state.scrolled_to = selection;
    state.scrolled_to.first().copied()
}

/// One layer row; returns its rect.
fn layer_row(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    state: &mut PanelState,
    row: &LayerRow,
    input: &PanelInput<'_>,
    events: &mut Vec<LayerEvent>,
) -> Rect {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW_HEIGHT),
        Sense::click_and_drag(),
    );
    let visuals = ui.visuals();
    let accent_fg = visuals.selection.stroke.color;
    let fg = if row.selected {
        accent_fg
    } else {
        theme::foreground(visuals)
    };
    if row.selected {
        ui.painter()
            .rect_filled(rect, 0.0, visuals.selection.bg_fill);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, 0.0, theme::foreground(visuals).gamma_multiply(0.08));
    }

    let renaming = state
        .renaming
        .as_ref()
        .is_some_and(|(id, _, _)| *id == row.id);
    let (pressed, modifiers) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers));
    if !renaming {
        if pressed && response.contains_pointer() {
            state.press_was_selected = row.selected;
            // Select right away so the row can be dragged.
            if !row.selected && !modifiers.ctrl && !modifiers.shift {
                events.push(LayerEvent::Clicked {
                    id: row.id,
                    ctrl: false,
                    shift: false,
                });
            }
        }
        if response.drag_started() {
            state.dragging = true;
        }
        if response.dragged() && state.dragging {
            if let Some(pos) = response.interact_pointer_pos() {
                events.push(LayerEvent::DragMoved {
                    background: false,
                    pos,
                });
            }
        }
        if response.drag_stopped() && state.dragging {
            state.dragging = false;
            if input.tab_drag {
                if let Some(pos) = ui.ctx().pointer_latest_pos() {
                    events.push(LayerEvent::DragReleased(pos));
                }
            } else if let Some(gap) = state.drag_gap.take() {
                events.push(LayerEvent::Dropped(gap));
            }
        } else if response.double_clicked() {
            state.start_rename(row, events);
        } else if response.clicked() {
            if modifiers.ctrl || modifiers.shift {
                events.push(LayerEvent::Clicked {
                    id: row.id,
                    ctrl: modifiers.ctrl,
                    shift: modifiers.shift,
                });
            } else if state.press_was_selected {
                events.push(LayerEvent::Clicked {
                    id: row.id,
                    ctrl: false,
                    shift: false,
                });
            }
        }
    }

    response.context_menu(|ui| {
        if ui.button("Rename").clicked() {
            state.start_rename(row, events);
            ui.close();
        }
        let menu = [
            ("Duplicate", LayerMenuAction::Duplicate, true),
            ("Delete", LayerMenuAction::Delete, !row.locked),
        ];
        for (label, action, enabled) in menu {
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                events.push(LayerEvent::Menu(row.id, action));
                ui.close();
            }
        }
        ui.separator();
        for (label, action) in [
            ("Bring to front", LayerMenuAction::BringToFront),
            ("Send to back", LayerMenuAction::SendToBack),
        ] {
            if ui.button(label).clicked() {
                events.push(LayerEvent::Menu(row.id, action));
                ui.close();
            }
        }
        ui.separator();
        if ui
            .button(if row.visible { "Hide" } else { "Show" })
            .clicked()
        {
            events.push(LayerEvent::SetVisible(row.id, !row.visible));
            ui.close();
        }
        if ui
            .button(if row.locked { "Unlock" } else { "Lock" })
            .clicked()
        {
            events.push(LayerEvent::SetLocked(row.id, !row.locked));
            ui.close();
        }
    });

    // Contents: visibility and lock toggles, type icon, name.
    let mut x = rect.min.x + 4.0;
    let toggle_rect =
        |x: f32| Rect::from_min_size(pos2(x, rect.center().y - 11.0), vec2(22.0, 22.0));
    let eye_tip = if row.visible {
        "Hide layer"
    } else {
        "Show layer"
    };
    if row_toggle(
        ui,
        icons,
        toggle_rect(x),
        if row.visible { Icon::Eye } else { Icon::EyeOff },
        fg,
        !row.visible,
        eye_tip,
        true,
        Id::unique(("eye", row.id.0)),
    ) {
        events.push(LayerEvent::SetVisible(row.id, !row.visible));
    }
    x += 24.0;
    let lock_tip = if row.locked {
        "Unlock layer (allow editing on the canvas)"
    } else {
        "Lock layer (protect it on the canvas)"
    };
    if row_toggle(
        ui,
        icons,
        toggle_rect(x),
        if row.locked { Icon::Lock } else { Icon::Unlock },
        fg,
        !row.locked,
        lock_tip,
        true,
        Id::unique(("lock", row.id.0)),
    ) {
        events.push(LayerEvent::SetLocked(row.id, !row.locked));
    }
    x += 24.0;
    let icon_rect = Rect::from_center_size(pos2(x + 11.0, rect.center().y), vec2(16.0, 16.0));
    icons.paint(
        ui,
        row.icon,
        icon_rect,
        fg.gamma_multiply(if row.visible { 1.0 } else { 0.45 }),
    );
    x += 26.0;
    let name_rect = Rect::from_min_max(
        pos2(x, rect.min.y + 3.0),
        pos2(rect.max.x - 6.0, rect.max.y - 3.0),
    );

    if renaming {
        rename_field(ui, state, row, name_rect, events);
    } else {
        let color = fg.gamma_multiply(if row.visible { 1.0 } else { 0.55 });
        // One line, cut off with "…": a wrapped second line would be clipped
        // by the row height.
        let mut job = egui::text::LayoutJob::single_section(
            row.name.clone(),
            egui::TextFormat::simple(egui::FontId::proportional(14.0), color),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(name_rect.width());
        let galley = ui.painter().layout_job(job);
        let text_pos = pos2(name_rect.min.x, rect.center().y - galley.size().y / 2.0);
        ui.painter()
            .with_clip_rect(name_rect)
            .galley(text_pos, galley, color);
    }
    rect
}

/// The inline name editor of a row being renamed.
fn rename_field(
    ui: &mut egui::Ui,
    state: &mut PanelState,
    row: &LayerRow,
    rect: Rect,
    events: &mut Vec<LayerEvent>,
) {
    let Some((_, text, focused)) = state.renaming.as_mut() else {
        return;
    };
    let edit = egui::TextEdit::singleline(text).desired_width(rect.width());
    let response = ui.put(rect, edit);
    if !*focused {
        response.request_focus();
        if let Some(mut edit_state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            edit_state.cursor.set_char_range(Some(all));
            edit_state.store(ui.ctx(), response.id);
        }
        *focused = true;
        return;
    }
    if response.lost_focus() {
        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let name = std::mem::take(text);
        state.renaming = None;
        if !cancelled {
            // Enter or a click elsewhere keeps the new name.
            events.push(LayerEvent::Renamed(row.id, name));
        }
        events.push(LayerEvent::Renaming(false));
    }
}

/// A small icon toggle in a row; returns whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn row_toggle(
    ui: &mut egui::Ui,
    icons: &mut Icons,
    rect: Rect,
    icon: Icon,
    color: Color32,
    dimmed: bool,
    tip: &str,
    enabled: bool,
    id: Id,
) -> bool {
    let response = ui.interact(
        rect,
        id,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if enabled && response.hovered() {
        ui.painter().rect_filled(
            rect,
            3.0,
            theme::foreground(ui.visuals()).gamma_multiply(0.15),
        );
    }
    let icon_rect = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
    icons.paint(
        ui,
        icon,
        icon_rect,
        color.gamma_multiply(if dimmed { 0.3 } else { 1.0 }),
    );
    response.on_hover_text(tip).clicked()
}

/// The background row: dragging it onto another tab copies the image.
fn background_row(ui: &mut egui::Ui, icons: &mut Icons, fg: Color32, events: &mut Vec<LayerEvent>) {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW_HEIGHT),
        Sense::click_and_drag(),
    );
    if response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            events.push(LayerEvent::DragMoved {
                background: true,
                pos,
            });
        }
    }
    if response.drag_stopped() {
        if let Some(pos) = ui.ctx().pointer_latest_pos() {
            events.push(LayerEvent::DragReleased(pos));
        }
    } else if response.clicked() {
        events.push(LayerEvent::Deselect);
    }
    let toggle = |x: f32| Rect::from_min_size(pos2(x, rect.center().y - 11.0), vec2(22.0, 22.0));
    let x = rect.min.x + 4.0;
    row_toggle(
        ui,
        icons,
        toggle(x),
        Icon::Eye,
        fg,
        true,
        "The background is always visible",
        false,
        Id::unique("bg-eye"),
    );
    row_toggle(
        ui,
        icons,
        toggle(x + 24.0),
        Icon::Lock,
        fg,
        false,
        "The background is always locked",
        false,
        Id::unique("bg-lock"),
    );
    icons.paint(
        ui,
        Icon::Image,
        Rect::from_center_size(pos2(x + 48.0 + 11.0, rect.center().y), vec2(16.0, 16.0)),
        fg,
    );
    let format = egui::TextFormat {
        font_id: egui::FontId::proportional(14.0),
        color: fg,
        italics: true,
        ..Default::default()
    };
    let job = egui::text::LayoutJob::single_section("Background".into(), format);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(x + 74.0, rect.center().y - galley.size().y / 2.0),
        galley,
        fg,
    );
}
