//! The editor window: tool bars, tab bar, canvas, layers panel and status
//! bar (Greenshot-style layout), drawn every frame from the app state.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CursorIcon, Event, FontId, Id, Layout, Order, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};

use super::app::{App, DROP_FILE_TEXT};
use super::canvas::{self, Decorations, Geometry};
use super::icons::Icon;
use super::keys;
use super::layers::{self, PanelInput};
use super::new_image;
use super::options;
use super::theme::{self, ACCENT};
use super::widgets::{horizontal_separator, icon_button, vertical_separator};
use crate::editor::geom::Point;
use crate::editor::{Modifiers, ToolKind};
use crate::import;
use crate::keymap::Command;
use crate::settings::LAYERS_WIDTH_RANGE;

/// The tools of the palette, top to bottom.
const TOOLS: [(ToolKind, Icon); 14] = [
    (ToolKind::Select, Icon::Select),
    (ToolKind::Rectangle, Icon::Rectangle),
    (ToolKind::Ellipse, Icon::Ellipse),
    (ToolKind::Cross, Icon::Cross),
    (ToolKind::Line, Icon::Line),
    (ToolKind::Arrow, Icon::Arrow),
    (ToolKind::Freehand, Icon::Freehand),
    (ToolKind::Text, Icon::Text),
    (ToolKind::Bubble, Icon::SpeechBubble),
    (ToolKind::Step, Icon::StepLabel),
    (ToolKind::Highlight, Icon::Highlight),
    (ToolKind::Obfuscate, Icon::Obfuscate),
    (ToolKind::Pipette, Icon::Pipette),
    (ToolKind::Crop, Icon::Crop),
];

/// Tab widths: tabs shrink down to the minimum, beyond that the strip scrolls.
const MIN_TAB_WIDTH: f32 = 110.0;
const MAX_TAB_WIDTH: f32 = 200.0;
/// Space between the tool palette and the first document tab.
const TAB_BAR_LEFT_GAP: f32 = 6.0;
const TAB_BAR_HEIGHT: f32 = 30.0;
/// Zoom presets of the status bar (0: fit to window).
const ZOOM_PRESETS: [(&str, f32); 10] = [
    ("Fit", 0.0),
    ("25%", 0.25),
    ("50%", 0.5),
    ("75%", 0.75),
    ("100%", 1.0),
    ("150%", 1.5),
    ("200%", 2.0),
    ("300%", 3.0),
    ("400%", 4.0),
    ("800%", 8.0),
];

impl App {
    /// Draws the editor window for this frame and handles its input.
    pub(super) fn editor_ui(&mut self, ui: &mut egui::Ui) {
        self.keyboard(ui);
        self.file_drop(ui);
        let has_image = self.tabs.active().is_some();

        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui, has_image));
        egui::Panel::top("options")
            .exact_size(38.0)
            .show(ui, |ui| self.options_bar(ui));
        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show(ui, |ui| self.status_bar(ui, has_image));
        egui::Panel::left("palette")
            .exact_size(42.0)
            .resizable(false)
            .show(ui, |ui| self.palette(ui, has_image));
        if self.layers_visible {
            let (min, max) = LAYERS_WIDTH_RANGE;
            let panel = egui::Panel::right("layers")
                .resizable(true)
                .default_size(self.layers_width)
                .size_range(min..=max)
                .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(0))
                .show(ui, |ui| self.layers_panel_ui(ui, has_image));
            let width = panel.response.rect.width();
            if (width - self.layers_width).abs() > 0.5 && !ui.input(|i| i.pointer.any_down()) {
                self.layers_width = width;
                self.layers_panel_changed();
            }
        } else {
            egui::Panel::right("layers-collapsed")
                .exact_size(34.0)
                .resizable(false)
                .show(ui, |ui| {
                    ui.add_space(2.0);
                    if icon_button(
                        ui,
                        &mut self.icons,
                        Icon::Layers,
                        30.0,
                        &keys::tip(Command::ToggleLayers),
                        true,
                        false,
                    )
                    .clicked()
                    {
                        self.handle_command(Command::ToggleLayers);
                    }
                });
        }
        let frame = egui::Frame::NONE.fill(theme::canvas_background(ui.visuals()));
        egui::CentralPanel::no_frame().frame(frame).show(ui, |ui| {
            if self.tabs.len() > 0 {
                self.tab_bar(ui);
            }
            self.canvas_ui(ui);
        });

        self.drag_preview_ui(ui);
        self.about_card(ui);
        self.new_image_card(ui);
        self.settings_window(&ui.ctx().clone());
    }

    /// Keyboard shortcuts. Runs before the widgets, so a used key does not
    /// reach them (egui would move the focus on Tab, for example).
    fn keyboard(&mut self, ui: &mut egui::Ui) {
        // The settings in a window of their own handle their keys there.
        let settings_modal = self.settings_dialog.is_some() && !self.settings_alone;
        if settings_modal
            && self
                .settings_dialog
                .as_ref()
                .is_some_and(|d| d.recording.is_some())
        {
            self.record_shortcut(ui);
            return;
        }
        let typing = ui.ctx().egui_wants_keyboard_input();
        let inline_text = self.text_edit.is_some();
        let events = ui.input(|i| i.events.clone());
        let mut consumed = Vec::new();
        let mut replaced = Vec::new();
        for (index, event) in events.iter().enumerate() {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            // Any key closes the About card (and does nothing else).
            if self.about.is_some() {
                self.about = None;
                consumed.push(index);
                continue;
            }
            // The "New image" card handles its keys itself.
            if self.new_image.is_some() {
                continue;
            }
            if typing {
                if let Some(clipboard) = keys::text_clipboard_event(*key, *modifiers, || {
                    arboard::Clipboard::new().ok()?.get_text().ok()
                }) {
                    replaced.push((index, clipboard));
                    continue;
                }
            }
            // The settings window: no shortcuts behind it (Esc closes it).
            if settings_modal {
                continue;
            }
            let Some(chord) = keys::chord(*key, *modifiers) else {
                continue;
            };
            // Esc in a focused field (number, name) ends the editing there;
            // in the inline text editor it is the editor's Esc.
            if typing && !inline_text && chord.key == crate::keymap::KeyCode::Escape {
                continue;
            }
            if self.shortcut(chord, typing) {
                consumed.push(index);
            }
        }
        if !consumed.is_empty() || !replaced.is_empty() {
            ui.input_mut(|i| {
                for (index, event) in replaced {
                    if let Some(slot) = i.events.get_mut(index) {
                        *slot = event;
                    }
                }
                let mut index = 0;
                i.events.retain(|_| {
                    let keep = !consumed.contains(&index);
                    index += 1;
                    keep
                });
            });
        }
    }

    /// The settings window records a shortcut: the first key press is the
    /// new shortcut (Esc cancels), and no key reaches anything else.
    pub(super) fn record_shortcut(&mut self, ui: &mut egui::Ui) {
        let events = ui.input(|i| i.events.clone());
        let Some(dialog) = self.settings_dialog.as_mut() else {
            return;
        };
        for event in &events {
            let Event::Key {
                key,
                pressed,
                repeat: false,
                modifiers,
                ..
            } = *event
            else {
                continue;
            };
            // Windows reports only the release of Print.
            if !pressed && key != egui::Key::PrintScreen {
                continue;
            }
            // Modifiers arrive as keys of their own; wait for the key they go with.
            if keys::is_modifier(key) {
                continue;
            }
            if key == egui::Key::Escape && modifiers.is_none() {
                dialog.cancel_recording();
            } else {
                dialog.key_recorded(keys::chord(key, modifiers));
            }
            break;
        }
        ui.input_mut(|i| {
            i.events.retain(|e| {
                !matches!(
                    e,
                    Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
                )
            })
        });
    }

    /// Files dragged over the window: the drop overlay, and opening them.
    fn file_drop(&mut self, ui: &mut egui::Ui) {
        let (hovered, dropped) = ui.input(|i| {
            let hovered = i.raw.hovered_files.iter().any(|f| {
                f.path
                    .as_deref()
                    .is_some_and(import::has_supported_extension)
            });
            let dropped: Vec<_> = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (hovered, dropped)
        });
        if self.tab_drag.is_none() {
            self.drop_hover = hovered.then_some(DROP_FILE_TEXT);
        }
        for path in dropped {
            self.file_dropped(path);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, has_image: bool) {
        let can_undo = self.tabs.editor().is_some_and(|e| e.can_undo());
        let can_redo = self.tabs.editor().is_some_and(|e| e.can_redo());
        let groups: [&[(Icon, Command, bool)]; 4] = [
            &[
                (Icon::CaptureRegion, Command::CaptureRegion, true),
                (Icon::CaptureScreen, Command::CaptureScreen, true),
                (Icon::CaptureWindow, Command::CaptureWindow, true),
            ],
            &[
                (Icon::NewImage, Command::NewImage, true),
                (Icon::Open, Command::OpenFile, true),
                (Icon::Save, Command::Save, has_image),
                (Icon::SaveAs, Command::SaveAs, has_image),
                (Icon::Copy, Command::Copy, has_image),
                (Icon::Print, Command::Print, has_image),
            ],
            &[
                (Icon::Undo, Command::Undo, can_undo),
                (Icon::Redo, Command::Redo, can_redo),
            ],
            &[
                (Icon::ZoomIn, Command::ZoomIn, has_image),
                (Icon::ZoomOut, Command::ZoomOut, has_image),
                (Icon::ZoomFit, Command::ZoomFit, has_image),
                (Icon::ZoomActual, Command::ZoomActual, has_image),
            ],
        ];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_space(2.0);
            for (index, group) in groups.iter().enumerate() {
                if index > 0 {
                    vertical_separator(ui);
                }
                for &(icon, command, enabled) in *group {
                    if icon_button(
                        ui,
                        &mut self.icons,
                        icon,
                        32.0,
                        &keys::tip(command),
                        enabled,
                        false,
                    )
                    .clicked()
                    {
                        self.handle_command(command);
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(2.0);
                let open = self.settings_dialog.is_some();
                if icon_button(
                    ui,
                    &mut self.icons,
                    Icon::Settings,
                    32.0,
                    &keys::tip(Command::Settings),
                    true,
                    open,
                )
                .clicked()
                {
                    self.handle_command(Command::Settings);
                }
            });
        });
        ui.add_space(2.0);
    }

    fn options_bar(&mut self, ui: &mut egui::Ui) {
        let tool_options = match self.tabs.editor() {
            Some(editor) if editor.tool() == ToolKind::Pipette => {
                options::pipette_options(editor, self.pipette_picked)
            }
            Some(editor) => options::tool_options(editor),
            None => options::ToolOptions::default(),
        };
        let changes = options::show(ui, &mut self.icons, &tool_options, &self.font_families);
        for change in changes {
            self.option_changed(change);
        }
    }

    fn palette(&mut self, ui: &mut egui::Ui, has_image: bool) {
        egui::ScrollArea::vertical()
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(3.0);
                for (tool, icon) in TOOLS {
                    let tip = keys::tip(Command::Tool(tool));
                    if icon_button(
                        ui,
                        &mut self.icons,
                        icon,
                        32.0,
                        &tip,
                        true,
                        self.tool == tool,
                    )
                    .clicked()
                    {
                        self.set_tool(tool);
                    }
                }
                horizontal_separator(ui, 32.0);
                let image_commands = [
                    (Icon::RotateCw, Command::RotateCw),
                    (Icon::RotateCcw, Command::RotateCcw),
                    (Icon::Rotate180, Command::Rotate180),
                    (Icon::FlipHorizontal, Command::FlipHorizontal),
                    (Icon::FlipVertical, Command::FlipVertical),
                ];
                for (icon, command) in image_commands {
                    if icon_button(
                        ui,
                        &mut self.icons,
                        icon,
                        32.0,
                        &keys::tip(command),
                        has_image,
                        false,
                    )
                    .clicked()
                    {
                        self.handle_command(command);
                    }
                }
            });
    }

    fn layers_panel_ui(&mut self, ui: &mut egui::Ui, has_image: bool) {
        let rows = self.tabs.editor().map(layers::rows).unwrap_or_default();
        let input = PanelInput {
            rows: &rows,
            has_image,
            has_selection: self
                .tabs
                .editor()
                .is_some_and(|e| !e.selection().is_empty()),
            can_delete: self.tabs.editor().is_some_and(|e| e.can_delete()),
            tab_drag: self.tab_drag.is_some(),
        };
        let events = layers::show(ui, &mut self.icons, &mut self.layers_panel, &input);
        for event in events {
            self.layer_event(event);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, has_image: bool) {
        let (size, timestamp, source, zoom) = match self.tabs.active() {
            Some(tab) => {
                let doc = tab.editor.document();
                (
                    format!("{}x{}", doc.width(), doc.height()),
                    doc.timestamp().format("%Y-%m-%d %H:%M:%S").to_string(),
                    tab.source_text(),
                    tab.view.zoom,
                )
            }
            None => ("–".into(), "–".into(), "No image".into(), 1.0),
        };
        ui.horizontal_centered(|ui| {
            ui.add_space(4.0);
            let color = if self.status.error {
                theme::ERROR
            } else {
                theme::foreground(ui.visuals())
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                // Zoom level with the preset menu.
                // Room on the right for the drop-down chevron.
                let label = format!("{}%    ", (zoom * 100.0).round());
                let button = ui
                    .add_enabled(
                        has_image,
                        egui::Button::new(label)
                            .frame(false)
                            .min_size(vec2(64.0, 20.0)),
                    )
                    .on_hover_text(
                        "Zoom level – choose a preset. Ctrl+mouse wheel zooms at the pointer.",
                    );
                let tip = pos2(button.rect.max.x - 12.0, button.rect.center().y);
                let chevron = [
                    tip + vec2(-4.0, -2.0),
                    tip + vec2(0.0, 2.0),
                    tip + vec2(4.0, -2.0),
                ];
                let chevron_color = theme::foreground(ui.visuals()).gamma_multiply(if has_image {
                    1.0
                } else {
                    0.4
                });
                ui.painter().add(egui::Shape::line(
                    chevron.to_vec(),
                    Stroke::new(1.2, chevron_color),
                ));
                egui::Popup::menu(&button).show(|ui| {
                    for (name, level) in ZOOM_PRESETS {
                        if ui.button(name).clicked() {
                            self.zoom_preset(level);
                            ui.close();
                        }
                    }
                });
                // Right to left: the source (at most 320 points), the
                // timestamp and the size; the message gets the rest.
                for (field, max_width) in [(source, 320.0), (timestamp, 200.0), (size, 120.0)] {
                    ui.separator();
                    let width = ui
                        .painter()
                        .layout_no_wrap(field.clone(), FontId::proportional(14.0), Color32::WHITE)
                        .size()
                        .x;
                    let size = vec2(width.min(max_width), ui.available_height());
                    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(field.as_str()).truncate())
                            .on_hover_text(field.as_str());
                    });
                }
                ui.separator();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&self.status.message).color(color))
                            .truncate(),
                    );
                });
            });
        });
    }

    /// Document tabs (as in common image editors) above the canvas. Tabs
    /// shrink down to a minimum width; beyond that the strip scrolls (mouse
    /// wheel or the arrow buttons), and the active tab is scrolled into view.
    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let (bar, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), TAB_BAR_HEIGHT), Sense::hover());
        let visuals = ui.visuals().clone();
        let fg = theme::foreground(&visuals);
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, 0.0, visuals.panel_fill);
        painter.line_segment(
            [
                bar.left_bottom() - vec2(0.0, 0.5),
                bar.right_bottom() - vec2(0.0, 0.5),
            ],
            Stroke::new(1.0, theme::border(&visuals)),
        );

        let count = self.tabs.len();
        let available = (bar.width() - TAB_BAR_LEFT_GAP).max(0.0);
        let arrow_width = 24.0;
        let overflow = count as f32 * MIN_TAB_WIDTH > available;
        let strip = Rect::from_min_size(
            pos2(bar.min.x + TAB_BAR_LEFT_GAP, bar.min.y),
            vec2(
                (available - if overflow { 2.0 * arrow_width } else { 0.0 }).max(0.0),
                bar.height(),
            ),
        );
        let tab_width = (strip.width() / count.max(1) as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH);
        let max_offset = (count as f32 * tab_width - strip.width()).max(0.0);
        // The active tab fully visible.
        if let Some(active) = self.tabs.active_index() {
            let left = active as f32 * tab_width;
            if left < self.tab_offset {
                self.tab_offset = left;
            } else if left + tab_width > self.tab_offset + strip.width() {
                self.tab_offset = left + tab_width - strip.width();
            }
        }
        // Mouse wheel over the strip scrolls it.
        let strip_response = ui.interact(strip, Id::unique("tab-strip"), Sense::hover());
        if strip_response.hovered() && max_offset > 0.0 {
            let delta = ui.input(|i| i.smooth_scroll_delta);
            let delta = if delta.x.abs() > delta.y.abs() {
                delta.x
            } else {
                delta.y
            };
            self.tab_offset -= delta;
        }
        self.tab_offset = self.tab_offset.clamp(0.0, max_offset);
        let offset = self.tab_offset;
        self.tab_strip = super::drag::TabStrip {
            x: strip.min.x,
            y: strip.min.y,
            width: strip.width(),
            height: strip.height(),
            tab_width,
            offset,
        };

        let active = self.tabs.active_index();
        let drop_target = self.tab_drag.as_ref().and_then(|d| d.hover);
        let tabs: Vec<(u64, String, bool, String)> = self
            .tabs
            .iter()
            .map(|t| (t.id, t.title.clone(), t.is_modified(), t.source_text()))
            .collect();
        let strip_painter = ui.painter_at(strip);
        let mut select = None;
        let mut close = None;
        let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
        for (index, (id, title, modified, tooltip)) in tabs.iter().enumerate() {
            let rect = Rect::from_min_size(
                pos2(strip.min.x + index as f32 * tab_width - offset, strip.min.y),
                vec2(tab_width, strip.height()),
            );
            if !rect.intersects(strip) {
                continue;
            }
            let is_active = active == Some(index);
            let response = ui.interact(
                rect.intersect(strip),
                Id::unique(("tab", id)),
                Sense::click(),
            );
            let close_rect = Rect::from_center_size(
                pos2(rect.max.x - 5.0 - 9.0, rect.center().y),
                vec2(18.0, 18.0),
            );
            let close_response = ui.interact(
                close_rect.intersect(strip),
                Id::unique(("tab-close", id)),
                Sense::click(),
            );

            let background = if drop_target == Some(index) {
                Some(ACCENT.gamma_multiply(0.4))
            } else if is_active {
                Some(theme::canvas_background(&visuals))
            } else if response.hovered() {
                Some(fg.gamma_multiply(0.08))
            } else {
                None
            };
            if let Some(background) = background {
                strip_painter.rect_filled(rect, 0.0, background);
            }
            if drop_target == Some(index) {
                strip_painter.rect_stroke(rect, 0.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            }
            if is_active {
                strip_painter.rect_filled(
                    Rect::from_min_size(rect.min, vec2(rect.width(), 2.0)),
                    0.0,
                    ACCENT,
                );
            } else {
                let x = rect.max.x - 0.5;
                strip_painter.line_segment(
                    [pos2(x, rect.min.y + 7.0), pos2(x, rect.max.y - 7.0)],
                    Stroke::new(1.0, theme::border(&visuals)),
                );
            }
            let text_color = if is_active {
                fg
            } else {
                fg.gamma_multiply(0.65)
            };
            // The `*` separately, so a long (elided) title never hides it.
            let star_width = if *modified { 10.0 } else { 0.0 };
            let title_rect = Rect::from_min_max(
                pos2(rect.min.x + 10.0, rect.min.y),
                pos2(close_rect.min.x - 4.0 - star_width, rect.max.y),
            );
            let galley = ui.painter().layout(
                title.clone(),
                FontId::proportional(13.0),
                text_color,
                f32::INFINITY,
            );
            let text_width = galley.size().x.min(title_rect.width());
            strip_painter
                .with_clip_rect(title_rect.intersect(strip))
                .galley(
                    pos2(title_rect.min.x, rect.center().y - galley.size().y / 2.0),
                    galley,
                    text_color,
                );
            if *modified {
                strip_painter.text(
                    pos2(title_rect.min.x + text_width + 2.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    "*",
                    FontId::proportional(13.0),
                    text_color,
                );
            }
            if close_response.hovered() {
                strip_painter.rect_filled(close_rect, 3.0, fg.gamma_multiply(0.15));
            }
            let close_icon = Rect::from_center_size(close_rect.center(), vec2(12.0, 12.0));
            let close_color = fg.gamma_multiply(if is_active || response.hovered() {
                0.9
            } else {
                0.45
            });
            if close_icon.intersects(strip) {
                self.icons.paint(ui, Icon::Close, close_icon, close_color);
            }

            // The close button, or a middle click on the tab.
            if close_response
                .on_hover_text(keys::tip(Command::CloseTab))
                .clicked()
                || response.middle_clicked()
            {
                close = Some(index);
            } else if primary_pressed && response.hovered() {
                select = Some(index);
            }
            if !tooltip.is_empty() {
                response.on_hover_text(tooltip);
            }
        }

        if overflow {
            let arrows = [
                (Icon::ChevronLeft, -tab_width, offset > 0.0),
                (Icon::ChevronRight, tab_width, offset < max_offset),
            ];
            let mut x = strip.max.x;
            for (icon, delta, enabled) in arrows {
                let rect =
                    Rect::from_min_size(pos2(x, bar.min.y), vec2(arrow_width, bar.height() - 1.0));
                let response = ui.put(rect, |ui: &mut egui::Ui| {
                    icon_button(ui, &mut self.icons, icon, arrow_width, "", enabled, false)
                });
                if response.clicked() {
                    self.tab_offset = (self.tab_offset + delta).clamp(0.0, max_offset);
                }
                x += arrow_width;
            }
        }

        if let Some(index) = close {
            self.close_tab(index);
        } else if let Some(index) = select {
            self.tab_selected(index);
        }
    }

    /// The canvas: image, annotations, decorations and pointer input.
    fn canvas_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let visuals = ui.visuals().clone();

        let Some(tab) = self.tabs.active_mut() else {
            self.canvas_geometry = None;
            let weak = theme::weak(&visuals);
            painter.text(
                rect.center() - vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                "No image",
                FontId::proportional(18.0),
                weak,
            );
            painter.text(
                rect.center() + vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                "Capture a screenshot, open a file (Ctrl+O), paste (Ctrl+V) or drop an image here.",
                FontId::proportional(13.0),
                weak.gamma_multiply(0.7),
            );
            self.paint_drop_hover(&painter, rect);
            return;
        };
        let image = tab.shown_image(&ctx).clone();
        let [w, h] = image.size();
        let geometry = Geometry {
            rect,
            image: vec2(w as f32, h as f32),
            ppp: ctx.pixels_per_point(),
        };
        tab.view = match tab.view_request.take() {
            Some(request) => geometry.apply(tab.view, request),
            None => geometry.clamped(tab.view),
        };
        self.canvas_geometry = Some(geometry);

        self.canvas_input(ui, &response, &geometry);

        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        if tab.canvas.dirty || self.patches.has_new_results() {
            tab.canvas.sync(&ctx, &tab.editor, &self.patches);
        }
        let view = tab.view;
        let image_rect = geometry.image_rect(&view);
        let scale = geometry.scale(view.zoom);
        canvas::paint_image(&painter, &image, image_rect, scale);
        // Annotations are clipped to the image like the exported result.
        let clipped = painter.with_clip_rect(rect.intersect(image_rect));
        tab.canvas.paint(&clipped, image_rect.min, scale, view.zoom);
        Decorations::of(&tab.editor).paint(&painter, &geometry, &view);
        let pipette = tab.editor.tool() == ToolKind::Pipette;
        tab.view = canvas::scroll_bars(ui, &geometry, view);

        if pipette && response.hovered() {
            if let (Some(color), Some(pointer)) = (self.pipette_hover, response.hover_pos()) {
                paint_pick_preview(&ctx, rect, pointer, color);
            }
        }
        self.text_editor(ui, &geometry);
        self.paint_drop_hover(&painter, rect);
    }

    /// Forwards the pointer to the editor: left button, double clicks,
    /// middle-button panning and the wheel (Ctrl: zoom or strength).
    fn canvas_input(&mut self, ui: &mut egui::Ui, response: &egui::Response, geometry: &Geometry) {
        let Some(view) = self.tabs.active().map(|t| t.view) else {
            return;
        };
        let (
            pointer,
            modifiers,
            primary_pressed,
            primary_released,
            middle_pressed,
            middle_down,
            moved,
        ) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.modifiers,
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.button_pressed(egui::PointerButton::Middle),
                i.pointer.middle_down(),
                i.pointer.delta() != Vec2::ZERO || i.pointer.is_moving(),
            )
        });
        let mods = Modifiers {
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
        };
        let tolerance = geometry.tolerance(&view);
        let hovered = response.hovered();

        // Middle-button panning.
        if let Some(p) = pointer {
            if hovered && middle_pressed {
                self.panning = Some((p, view));
            }
        }
        if let Some((start, start_view)) = self.panning {
            match pointer.filter(|_| middle_down) {
                Some(p) => {
                    let panned = canvas::scroll_by(geometry, start_view, p - start);
                    if let Some(tab) = self.tabs.active_mut() {
                        tab.view = panned;
                    }
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                None => self.panning = None,
            }
            return;
        }

        if let Some(p) = pointer {
            self.canvas_last_pointer = Some(p);
            let at = geometry.image_point(&view, p);
            if hovered && primary_pressed {
                self.canvas_pointer_down(at, mods, tolerance);
            } else if self.canvas_pressed && primary_released {
                self.canvas_pointer_up(at, mods, p);
            } else if moved && (hovered || self.canvas_pressed) {
                self.canvas_pointer_move(at, mods, tolerance, p);
            }
            if response.double_clicked() {
                self.canvas_double_clicked(at, tolerance);
            }
        } else if self.canvas_pressed && primary_released {
            // Released outside the window: where the pointer was last seen.
            if let Some(p) = self.canvas_last_pointer {
                let at = geometry.image_point(&view, p);
                self.canvas_pointer_up(at, mods, p);
            } else {
                self.canvas_pressed = false;
            }
        }

        if hovered {
            // The wheel: Ctrl zooms (or changes a selected area's strength), else scrolls.
            let wheel: Vec<(Vec2, bool, egui::MouseWheelUnit)> = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        Event::MouseWheel {
                            unit,
                            delta,
                            modifiers,
                            ..
                        } => Some((*delta, modifiers.ctrl, *unit)),
                        _ => None,
                    })
                    .collect()
            });
            for (delta, ctrl, unit) in wheel {
                let Some(p) = pointer else {
                    break;
                };
                if ctrl {
                    if delta.y != 0.0 {
                        let at = geometry.image_point(&view, p);
                        self.canvas_ctrl_wheel(at, p - geometry.rect.min, delta.y > 0.0);
                    }
                    continue;
                }
                let points = match unit {
                    egui::MouseWheelUnit::Point => delta,
                    egui::MouseWheelUnit::Line => delta * 40.0,
                    egui::MouseWheelUnit::Page => delta * geometry.rect.height(),
                };
                // Shift turns the wheel sideways.
                let points = if modifiers.shift && points.x == 0.0 {
                    vec2(points.y, 0.0)
                } else {
                    points
                };
                if let Some(tab) = self.tabs.active_mut() {
                    tab.view = canvas::scroll_by(geometry, tab.view, points);
                }
            }
            ui.ctx().set_cursor_icon(self.canvas_cursor);
        }
    }

    /// The inline text editor over the text being edited.
    fn text_editor(&mut self, ui: &mut egui::Ui, geometry: &Geometry) {
        let Some((area, wrap, font, color)) = self.text_edit_area() else {
            return;
        };
        let Some(view) = self.tabs.active().map(|t| t.view) else {
            return;
        };
        let family = self.edit_font_family(&font);
        let Some(edit) = self.text_edit.as_mut() else {
            return;
        };
        let scale = geometry.scale(view.zoom);
        let size = font.size * scale;
        let font_id = FontId::new(size.max(1.0), family);
        let origin = geometry.screen_point(&view, Point::new(area.x, area.y));
        // Unwrapped text grows with its content; at least about one
        // character wide and one line high, so an empty box can be clicked.
        let width = if wrap {
            area.width * scale
        } else {
            area.width * scale + size
        };
        let height = (area.height * scale).max(size * 1.2);
        let rect = Rect::from_min_size(origin, vec2(width.max(size * 0.5), height));
        let text_color = theme::to_egui(color);
        let wrap_width = if wrap { rect.width() } else { f32::INFINITY };
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _width: f32| {
            let mut job = egui::text::LayoutJob::simple(
                text.as_str().to_owned(),
                font_id.clone(),
                text_color,
                wrap_width,
            );
            if font.italic {
                for section in &mut job.sections {
                    section.format.italics = true;
                }
            }
            ui.ctx().fonts_mut(|f| f.layout_job(job))
        };
        let widget = egui::TextEdit::multiline(&mut edit.text)
            .frame(egui::Frame::NONE)
            .margin(0.0)
            .desired_width(rect.width())
            .layouter(&mut layouter);
        let response = ui.put(rect, widget);
        if edit.focus {
            edit.focus = false;
            response.request_focus();
            // Caret at the end.
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                let end = egui::text::CCursor::new(edit.text.chars().count());
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), response.id);
            }
        }
        if response.changed() {
            let text = edit.text.clone();
            self.edit_text_changed(&text);
        }
    }

    /// The overlay while something can be dropped onto the canvas.
    fn paint_drop_hover(&self, painter: &egui::Painter, rect: Rect) {
        let Some(text) = self.drop_hover else {
            return;
        };
        painter.rect_filled(rect, 0.0, ACCENT.gamma_multiply(0.2));
        painter.rect_stroke(rect, 0.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(18.0),
            theme::foreground(&painter.ctx().global_style().visuals),
        );
    }

    /// Preview of what is dragged onto another tab, next to the pointer.
    fn drag_preview_ui(&self, ui: &mut egui::Ui) {
        let (Some(texture), Some(pointer)) = (&self.drag_preview, ui.ctx().pointer_latest_pos())
        else {
            return;
        };
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            Order::Tooltip,
            Id::unique("drag-preview"),
        ));
        let size = texture.size_vec2() / ui.ctx().pixels_per_point();
        let rect = Rect::from_min_size(pointer + vec2(16.0, 16.0), size);
        painter.rect_filled(rect.expand(1.0), 0.0, ACCENT);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id(), rect, uv, Color32::WHITE.gamma_multiply(0.6));
    }

    /// "About" card: shown at start-up (splash) and on F1.
    fn about_card(&mut self, ui: &mut egui::Ui) {
        if self.about.is_none() {
            return;
        }
        let modal = egui::Modal::new(Id::unique("about")).show(ui.ctx(), |ui| {
            ui.set_width(340.0);
            let mut close = false;
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 230.0).max(0.0) / 2.0);
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                    self.icons
                        .paint(ui, Icon::Capture, rect, theme::foreground(ui.visuals()));
                    ui.label(RichText::new("EasyScreenShotMaker").size(22.0).strong());
                });
                ui.add_space(6.0);
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.label(env!("CARGO_PKG_DESCRIPTION"));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "MIT License. Provided \"as is\", without warranty of any kind.",
                    )
                    .size(11.0)
                    .color(theme::weak(ui.visuals())),
                );
                ui.label(
                    RichText::new(
                        "Open-source components and their licenses:\nTHIRD-PARTY-LICENSES.md",
                    )
                    .size(11.0)
                    .color(theme::weak(ui.visuals())),
                );
                ui.separator();
                ui.label(
                    RichText::new("Built with egui")
                        .size(11.0)
                        .color(theme::weak(ui.visuals())),
                );
                ui.add_space(6.0);
                if ui
                    .add(egui::Button::new("OK").min_size(vec2(80.0, 26.0)))
                    .clicked()
                {
                    close = true;
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("F1 shows this window again.")
                        .size(11.0)
                        .color(theme::weak(ui.visuals())),
                );
            });
            close
        });
        if modal.inner || modal.should_close() {
            self.about = None;
        }
    }

    /// "New image" card: asks for the size of an empty image.
    fn new_image_card(&mut self, ui: &mut egui::Ui) {
        let Some(dialog) = self.new_image.as_mut() else {
            return;
        };
        let mut create = false;
        let mut cancel = false;
        let modal = egui::Modal::new(Id::unique("new-image")).show(ui.ctx(), |ui| {
            ui.set_width(280.0);
            ui.label(RichText::new("New image").size(16.0).strong());
            ui.add_space(6.0);
            egui::Grid::new("new-image-grid")
                .num_columns(3)
                .spacing(vec2(8.0, 8.0))
                .show(ui, |ui| {
                    ui.label("Width");
                    let width =
                        ui.add(egui::TextEdit::singleline(&mut dialog.width).desired_width(150.0));
                    ui.label("px");
                    ui.end_row();
                    ui.label("Height");
                    let height =
                        ui.add(egui::TextEdit::singleline(&mut dialog.height).desired_width(150.0));
                    ui.label("px");
                    ui.end_row();
                    if dialog.focus {
                        dialog.focus = false;
                        width.request_focus();
                        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), width.id) {
                            let all = egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(dialog.width.chars().count()),
                            );
                            state.cursor.set_char_range(Some(all));
                            state.store(ui.ctx(), width.id);
                        }
                    }
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if enter && (width.lost_focus() || height.lost_focus()) {
                        create = true;
                    }
                });
            ui.add_space(4.0);
            let (hint, color) = if dialog.error.is_empty() {
                (
                    format!(
                        "1 – {} px each; the image starts white.",
                        new_image::MAX_SIZE
                    ),
                    theme::weak(ui.visuals()),
                )
            } else {
                (dialog.error.clone(), theme::ERROR)
            };
            ui.label(RichText::new(hint).size(11.0).color(color));
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Create").clicked() {
                    create = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if create {
            self.new_image_create();
        } else if cancel {
            self.new_image = None;
        }
    }
}

/// The color under the pointer next to the cursor (flipped to the other
/// side near the canvas edges).
fn paint_pick_preview(
    ctx: &egui::Context,
    canvas: Rect,
    pointer: Pos2,
    color: crate::editor::Color,
) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        Order::Tooltip,
        Id::unique("pick-preview"),
    ));
    let visuals = ctx.global_style().visuals.clone();
    let text = color.to_hex();
    let galley = painter.layout_no_wrap(text, FontId::monospace(13.0), theme::foreground(&visuals));
    let size = vec2(4.0 + 18.0 + 6.0 + galley.size().x + 4.0, 26.0);
    let gap = 16.0;
    let x = if pointer.x + gap + size.x > canvas.max.x {
        pointer.x - gap - size.x
    } else {
        pointer.x + gap
    };
    let y = if pointer.y + gap + size.y > canvas.max.y {
        pointer.y - gap - size.y
    } else {
        pointer.y + gap
    };
    let rect = Rect::from_min_size(pos2(x, y), size);
    painter.rect_filled(rect, 4.0, visuals.panel_fill);
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, theme::border(&visuals)),
        StrokeKind::Inside,
    );
    let swatch = Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(18.0, 18.0));
    painter.rect_filled(swatch, 2.0, theme::to_egui(color));
    painter.rect_stroke(
        swatch,
        2.0,
        Stroke::new(1.0, theme::border(&visuals)),
        StrokeKind::Inside,
    );
    painter.galley(
        pos2(swatch.max.x + 6.0, rect.center().y - galley.size().y / 2.0),
        galley,
        Color32::PLACEHOLDER,
    );
}
