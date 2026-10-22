//! The settings window (gear button, Ctrl+,): appearance, start-up and the
//! keyboard shortcuts. Changes are made on a copy and take effect with OK.

use eframe::egui::{self, vec2, Align, Id, Layout, RichText};

use super::icons::{Icon, Icons};
use super::theme;
use super::widgets::icon_button;
use crate::keymap::{self, Chord, Command, KeyCode, Keymap};
use crate::platform::autostart;
use crate::settings::{Settings, Theme};

/// Width of the window's content and of the action names in the list.
const WIDTH: f32 = 600.0;
const NAME_WIDTH: f32 = 230.0;
/// Width of the shortcut buttons (fits `Ctrl+Shift+PgUp  +2`).
const CHORD_WIDTH: f32 = 200.0;

/// The pages of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Shortcuts,
}

/// How the window was left this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Still open.
    Open,
    /// Closed without applying the changes.
    Cancel,
    /// Closed with OK: apply [`SettingsDialog::result`].
    Save,
}

/// State of the open settings window: the edited copy of the settings.
pub struct SettingsDialog {
    page: Page,
    theme: Theme,
    show_splash: bool,
    restore_tabs: bool,
    layers_visible: bool,
    /// Start with Windows (not part of [`Settings`]: the registry entry
    /// is the record, see [`autostart`]).
    pub autostart: bool,
    /// The shortcuts as edited (not yet in effect).
    keymap: Keymap,
    /// The command whose new shortcut is being recorded (the next key
    /// press goes to [`Self::key_recorded`]).
    pub recording: Option<Command>,
    filter: String,
    /// Feedback on the last change (text, is an error).
    message: Option<(String, bool)>,
}

impl SettingsDialog {
    /// Opens the window on the current settings.
    pub fn new(settings: &Settings, layers_visible: bool) -> Self {
        Self {
            page: Page::General,
            theme: settings.theme,
            show_splash: settings.show_splash,
            restore_tabs: settings.restore_tabs,
            layers_visible,
            autostart: autostart::is_enabled(),
            keymap: Keymap::new(settings.shortcuts.clone()),
            recording: None,
            filter: String::new(),
            message: None,
        }
    }

    /// `base` with the changes made in the window.
    pub fn result(&self, base: &Settings) -> Settings {
        Settings {
            theme: self.theme,
            show_splash: self.show_splash,
            restore_tabs: self.restore_tabs,
            layers_visible: self.layers_visible,
            shortcuts: self.keymap.overrides().clone(),
            ..base.clone()
        }
    }

    /// Stops recording a shortcut (Esc, or a click elsewhere).
    pub fn cancel_recording(&mut self) {
        self.recording = None;
    }

    /// A key press while recording; `None`: a key shortcuts cannot use.
    pub fn key_recorded(&mut self, chord: Option<Chord>) {
        let Some(command) = self.recording else {
            return;
        };
        match chord {
            Some(chord) => {
                if self.assign(command, chord) {
                    self.recording = None;
                }
            }
            None => self.message = Some(("This key cannot be used for shortcuts.".into(), true)),
        }
    }

    /// Binds `chord` to `command`, taking it away from any other command.
    /// Returns false (with a message) if the chord cannot be used.
    fn assign(&mut self, command: Command, chord: Chord) -> bool {
        let owner = self.keymap.owner(chord);
        let reserved = owner
            .filter(|c| !c.is_rebindable())
            .map(|c| keymap::info(c).0);
        let reserved = reserved
            .or((chord == Chord::new(KeyCode::Tab, false, false, false))
                .then_some("moving the focus"));
        if let Some(what) = reserved {
            self.message = Some((format!("{} is reserved for {what}.", chord.label()), true));
            return false;
        }
        if command.is_global() && !chord.can_be_global() {
            self.message = Some((
                "Capture shortcuts work in every application, so they need Ctrl or Alt with a letter, digit or key, a function key or Print."
                    .into(),
                true,
            ));
            return false;
        }
        let name = keymap::info(command).0;
        let mut overrides = self.keymap.overrides().clone();
        overrides.retain(|(c, _)| *c != command);
        // Another changed shortcut with this chord loses it.
        for (_, other) in overrides.iter_mut() {
            if *other == Some(chord) {
                *other = None;
            }
        }
        overrides.push((command, Some(chord)));
        self.keymap = Keymap::new(overrides);
        self.message = Some(match owner {
            Some(other) if other != command => (
                format!(
                    "{name}: {}. It was removed from {}.",
                    chord.label(),
                    keymap::info(other).0
                ),
                false,
            ),
            _ => (format!("{name}: {}", chord.label()), false),
        });
        true
    }

    fn set_override(&mut self, command: Command, chord: Option<Option<Chord>>) {
        let mut overrides = self.keymap.overrides().clone();
        overrides.retain(|(c, _)| *c != command);
        if let Some(chord) = chord {
            overrides.push((command, chord));
        }
        self.keymap = Keymap::new(overrides);
    }

    /// Draws the window as a modal over the editor; returns how it was left.
    pub fn show(&mut self, ctx: &egui::Context, icons: &mut Icons) -> Outcome {
        if self.escape_pressed(ctx) {
            return Outcome::Cancel;
        }
        let mut outcome = Outcome::Open;
        // Clicks on the backdrop are ignored: they would throw away the changes.
        egui::Modal::new(Id::unique("settings")).show(ctx, |ui| {
            ui.set_width(WIDTH);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings").size(18.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(
                        ui,
                        icons,
                        Icon::Close,
                        24.0,
                        "Close without saving (Esc)",
                        true,
                        false,
                    )
                    .clicked()
                    {
                        outcome = Outcome::Cancel;
                    }
                });
            });
            ui.add_space(4.0);
            self.contents(ui, &mut outcome);
        });
        outcome
    }

    /// Draws the window's content into `ui` (a window of its own, opened
    /// from the tray icon; its title bar has the close button).
    pub fn show_in(&mut self, ui: &mut egui::Ui) -> Outcome {
        if self.escape_pressed(ui.ctx()) {
            return Outcome::Cancel;
        }
        let mut outcome = Outcome::Open;
        ui.set_width(WIDTH);
        self.contents(ui, &mut outcome);
        outcome
    }

    /// The keyboard handler takes Esc while recording, so it only reaches
    /// the window when it means "close".
    fn escape_pressed(&self, ctx: &egui::Context) -> bool {
        self.recording.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape))
    }

    /// The pages and the buttons below them.
    fn contents(&mut self, ui: &mut egui::Ui, outcome: &mut Outcome) {
        ui.horizontal(|ui| {
            for (page, name) in [
                (Page::General, "General"),
                (Page::Shortcuts, "Keyboard shortcuts"),
            ] {
                if ui
                    .selectable_label(self.page == page, RichText::new(name).size(14.0))
                    .clicked()
                {
                    self.page = page;
                    self.recording = None;
                }
            }
        });
        ui.separator();
        match self.page {
            Page::General => self.general_page(ui),
            Page::Shortcuts => self.shortcuts_page(ui),
        }
        ui.separator();
        ui.horizontal(|ui| {
            if self.page == Page::Shortcuts
                && ui
                    .add_enabled(
                        !self.keymap.overrides().is_empty(),
                        egui::Button::new("Reset all shortcuts"),
                    )
                    .on_hover_text("Back to the default shortcuts.")
                    .clicked()
            {
                self.keymap = Keymap::new(Vec::new());
                self.recording = None;
                self.message = Some(("All shortcuts are back to their defaults.".into(), false));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new("OK").min_size(vec2(80.0, 26.0)))
                    .clicked()
                {
                    *outcome = Outcome::Save;
                }
                if ui
                    .add(egui::Button::new("Cancel").min_size(vec2(80.0, 26.0)))
                    .clicked()
                {
                    *outcome = Outcome::Cancel;
                }
            });
        });
    }

    fn general_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.label(RichText::new("Appearance").strong());
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.theme, Theme::System, "Like the system");
            ui.radio_value(&mut self.theme, Theme::Light, "Light");
            ui.radio_value(&mut self.theme, Theme::Dark, "Dark");
        });
        ui.add_space(10.0);
        ui.label(RichText::new("Start-up").strong());
        ui.add_enabled(
            autostart::is_supported(),
            egui::Checkbox::new(
                &mut self.autostart,
                "Start EasyScreenShotMaker with Windows (in the notification area)",
            ),
        );
        ui.checkbox(
            &mut self.restore_tabs,
            "Reopen the open images at the next start",
        )
        .on_hover_text("Unsaved changes are kept too; the undo history is not.");
        ui.add_space(10.0);
        ui.label(RichText::new("Window").strong());
        ui.checkbox(&mut self.show_splash, "Show the About card at start-up");
        let layers = keymap::shortcut(Command::ToggleLayers)
            .map(|c| format!(" ({})", c.label()))
            .unwrap_or_default();
        ui.checkbox(
            &mut self.layers_visible,
            format!("Show the layers panel{layers}"),
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new(format!(
                "Settings are stored in {}",
                crate::logging::data_dir().join("settings.ini").display()
            ))
            .size(11.0)
            .color(theme::weak(ui.visuals())),
        );
        ui.add_space(4.0);
    }

    fn shortcuts_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Search actions or keys")
                    .desired_width(220.0),
            );
            if !self.filter.is_empty()
                && ui
                    .small_button("×")
                    .on_hover_text("Clear the search")
                    .clicked()
            {
                self.filter.clear();
            }
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new("Click a shortcut, then press the new keys (Esc cancels). Esc, Enter and the arrow keys are fixed.")
                .size(11.0)
                .color(theme::weak(ui.visuals())),
        );
        ui.add_space(4.0);
        let filter = self.filter.trim().to_lowercase();
        let mut actions = Vec::new();
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .max_width(WIDTH)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (group, commands) in keymap::GROUPS {
                    let rows: Vec<Command> = commands
                        .iter()
                        .copied()
                        .filter(|&c| {
                            filter.is_empty()
                                || keymap::info(c).0.to_lowercase().contains(&filter)
                                || self
                                    .keymap
                                    .chords(c)
                                    .iter()
                                    .any(|k| k.label().to_lowercase().contains(&filter))
                        })
                        .collect();
                    if rows.is_empty() {
                        continue;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new(*group).strong().color(theme::ACCENT));
                    egui::Grid::new(("shortcuts", *group))
                        .num_columns(4)
                        .spacing(vec2(8.0, 4.0))
                        .min_col_width(0.0)
                        .show(ui, |ui| {
                            for command in rows {
                                let (name, description) = keymap::info(command);
                                let changed = self.keymap.is_overridden(command);
                                let text = if changed {
                                    RichText::new(name).strong()
                                } else {
                                    RichText::new(name)
                                };
                                ui.allocate_ui_with_layout(
                                    vec2(NAME_WIDTH, 22.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_width(NAME_WIDTH);
                                        ui.add(egui::Label::new(text).truncate())
                                            .on_hover_text(description);
                                    },
                                );

                                let recording = self.recording == Some(command);
                                let chords = self.keymap.chords(command);
                                let label = if recording {
                                    RichText::new("Press keys…").color(egui::Color32::WHITE)
                                } else if chords.is_empty() {
                                    RichText::new("—").color(theme::weak(ui.visuals()))
                                } else {
                                    // The primary chord only (three alternatives would
                                    // widen the list); all of them are in the tooltip.
                                    let more = match chords.len() {
                                        1 => String::new(),
                                        n => format!("  +{}", n - 1),
                                    };
                                    RichText::new(format!("{}{more}", chords[0].label()))
                                        .monospace()
                                };
                                let mut button =
                                    egui::Button::new(label).min_size(vec2(CHORD_WIDTH, 22.0));
                                if recording {
                                    button = button.fill(theme::ACCENT);
                                }
                                let tip = if recording {
                                    "Press the new keys; Esc cancels.".to_string()
                                } else if chords.len() > 1 {
                                    let all: Vec<String> =
                                        chords.iter().map(Chord::label).collect();
                                    format!(
                                        "{}\nClick to record a new shortcut (replaces all).",
                                        all.join(" / ")
                                    )
                                } else {
                                    "Click to record a new shortcut.".to_string()
                                };
                                if ui.add(button).on_hover_text(tip).clicked() {
                                    actions.push(if recording {
                                        RowAction::StopRecording
                                    } else {
                                        RowAction::Record(command)
                                    });
                                }

                                // Separate cells: a horizontal layout in the last column would take
                                // all the width offered and widen the window frame by frame.
                                if ui
                                    .add_enabled(
                                        !chords.is_empty(),
                                        egui::Button::new("Clear").small(),
                                    )
                                    .on_hover_text("No shortcut")
                                    .clicked()
                                {
                                    actions.push(RowAction::Clear(command));
                                }
                                if ui
                                    .add_enabled(changed, egui::Button::new("Default").small())
                                    .on_hover_text(default_hint(command))
                                    .clicked()
                                {
                                    actions.push(RowAction::Reset(command));
                                }
                                ui.end_row();
                            }
                        });
                }
            });
        for action in actions {
            match action {
                RowAction::Record(command) => {
                    self.recording = Some(command);
                    self.message = None;
                    // A focused search field would get the keys as text.
                    ui.memory_mut(|m| {
                        if let Some(id) = m.focused() {
                            m.surrender_focus(id);
                        }
                    });
                }
                RowAction::StopRecording => self.recording = None,
                RowAction::Clear(command) => {
                    self.recording = None;
                    self.set_override(command, Some(None));
                    self.message =
                        Some((format!("{}: no shortcut", keymap::info(command).0), false));
                }
                RowAction::Reset(command) => {
                    self.recording = None;
                    self.set_override(command, None);
                    self.message = Some((
                        format!("{}: default shortcut", keymap::info(command).0),
                        false,
                    ));
                }
            }
        }
        ui.add_space(4.0);
        let (text, color) = match &self.message {
            Some((text, true)) => (text.as_str(), theme::ERROR),
            Some((text, false)) => (text.as_str(), theme::foreground(ui.visuals())),
            None => ("", theme::foreground(ui.visuals())),
        };
        // Fixed size, so the window does not jump when a message appears.
        // Not `available_width`: in the modal's sizing pass that is unbounded,
        // and the window would keep the width it measured then.
        let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, 18.0), egui::Sense::hover());
        ui.put(
            rect,
            egui::Label::new(RichText::new(text).color(color)).truncate(),
        );
    }
}

/// What a click in the shortcut list asks for.
enum RowAction {
    Record(Command),
    StopRecording,
    Clear(Command),
    Reset(Command),
}

/// Tooltip of the "Default" button: the default keys.
fn default_hint(command: Command) -> String {
    let defaults = Keymap::new(Vec::new()).chords(command);
    if defaults.is_empty() {
        "Default: no shortcut".into()
    } else {
        format!(
            "Default: {}",
            defaults
                .iter()
                .map(Chord::label)
                .collect::<Vec<_>>()
                .join(" / ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialog() -> SettingsDialog {
        SettingsDialog::new(&Settings::default(), true)
    }

    fn ctrl(c: char) -> Chord {
        Chord::new(KeyCode::Char(c), true, false, false)
    }

    #[test]
    fn recording_assigns_and_takes_the_chord_away() {
        let mut d = dialog();
        d.recording = Some(Command::Copy);
        d.key_recorded(Some(ctrl('s')));
        assert_eq!(d.recording, None);
        assert_eq!(d.keymap.lookup(ctrl('s')), Some(Command::Copy));
        assert_eq!(d.keymap.shortcut(Command::Save), None);
        assert!(d
            .message
            .as_ref()
            .is_some_and(|(m, error)| m.contains("removed from Save") && !error));
        // Giving it to Save again takes it from Copy's override.
        d.recording = Some(Command::Save);
        d.key_recorded(Some(ctrl('s')));
        assert_eq!(d.keymap.shortcut(Command::Copy), None);
        assert_eq!(d.keymap.shortcut(Command::Save), Some(ctrl('s')));
    }

    #[test]
    fn fixed_keys_and_bad_global_chords_are_refused() {
        let mut d = dialog();
        d.recording = Some(Command::Save);
        d.key_recorded(Some(Chord::new(KeyCode::Enter, false, false, false)));
        assert_eq!(d.recording, Some(Command::Save), "still recording");
        assert!(d.message.as_ref().is_some_and(|(_, error)| *error));
        d.recording = Some(Command::CaptureRegion);
        d.key_recorded(Some(Chord::new(KeyCode::Char('k'), false, false, false)));
        assert_eq!(d.recording, Some(Command::CaptureRegion));
        d.key_recorded(Some(Chord::new(KeyCode::F(9), false, false, false)));
        assert_eq!(d.recording, None);
        let settings = d.result(&Settings::default());
        assert_eq!(
            settings.shortcuts,
            vec![(
                Command::CaptureRegion,
                Some(Chord::new(KeyCode::F(9), false, false, false))
            )]
        );
    }

    #[test]
    fn clear_and_reset() {
        let mut d = dialog();
        d.set_override(Command::Undo, Some(None));
        assert_eq!(d.keymap.shortcut(Command::Undo), None);
        d.set_override(Command::Undo, None);
        assert_eq!(d.keymap.shortcut(Command::Undo), Some(ctrl('z')));
        assert!(d.result(&Settings::default()).shortcuts.is_empty());
    }
}
