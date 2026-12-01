//! User settings that survive restarts, stored as `key=value` lines in
//! `settings.ini` next to the log file (see [`crate::logging::data_dir`]).
//!
//! Unknown keys and unreadable values are ignored, so older and newer
//! versions of the app can share the file.

use std::path::{Path, PathBuf};

use crate::editor::{ObfuscateMode, Obfuscation};
use crate::keymap::{Chord, Command, Overrides};

/// Light or dark look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// Follow the operating system.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

/// Width limits of the layers panel, in logical pixels.
pub const LAYERS_WIDTH_RANGE: (f32, f32) = (180.0, 400.0);

/// Persisted settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The layers panel is shown (F7 toggles it).
    pub layers_visible: bool,
    /// Width of the layers panel.
    pub layers_width: f32,
    /// Last used mode and strengths of the Blur / Pixelate tool.
    pub obfuscation: Obfuscation,
    /// Light or dark look.
    pub theme: Theme,
    /// The About card is shown for a moment at start-up.
    pub show_splash: bool,
    /// The open tabs are saved at quit and opened again at the next start.
    pub restore_tabs: bool,
    /// Shortcuts the user changed (see [`crate::keymap::Keymap`]).
    pub shortcuts: Overrides,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            layers_visible: true,
            layers_width: 240.0,
            obfuscation: Obfuscation::default(),
            theme: Theme::System,
            show_splash: true,
            restore_tabs: true,
            shortcuts: Overrides::new(),
        }
    }
}

impl Settings {
    /// Reads the settings file; defaults if it is missing or unreadable.
    pub fn load() -> Self {
        std::fs::read_to_string(path())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Writes the settings file. Failures are logged; the app keeps working.
    pub fn save(&self) {
        let path = path();
        if let Err(err) = write(&path, &self.to_text()) {
            tracing::warn!("cannot save settings to {}: {err}", path.display());
        }
    }

    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "layers_visible" => {
                    if let Ok(v) = value.parse() {
                        settings.layers_visible = v;
                    }
                }
                "layers_width" => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            settings.layers_width =
                                v.clamp(LAYERS_WIDTH_RANGE.0, LAYERS_WIDTH_RANGE.1);
                        }
                    }
                }
                "obfuscate_mode" => match value {
                    "pixelate" => settings.obfuscation.mode = ObfuscateMode::Pixelate,
                    "blur" => settings.obfuscation.mode = ObfuscateMode::Blur,
                    _ => {}
                },
                "obfuscate_pixel_size" => {
                    if let Ok(v) = value.parse::<u32>() {
                        let (lo, hi) = Obfuscation::PIXEL_SIZE_RANGE;
                        settings.obfuscation.pixel_size = v.clamp(lo, hi);
                    }
                }
                "obfuscate_blur_radius" => {
                    if let Ok(v) = value.parse::<u32>() {
                        let (lo, hi) = Obfuscation::BLUR_RADIUS_RANGE;
                        settings.obfuscation.blur_radius = v.clamp(lo, hi);
                    }
                }
                "theme" => match value {
                    "system" => settings.theme = Theme::System,
                    "light" => settings.theme = Theme::Light,
                    "dark" => settings.theme = Theme::Dark,
                    _ => {}
                },
                "show_splash" => {
                    if let Ok(v) = value.parse() {
                        settings.show_splash = v;
                    }
                }
                "restore_tabs" => {
                    if let Ok(v) = value.parse() {
                        settings.restore_tabs = v;
                    }
                }
                key => {
                    // `shortcut.<command>=<keys>`, or `=none` for no shortcut.
                    let Some(command) = key.strip_prefix("shortcut.").and_then(Command::from_id)
                    else {
                        continue;
                    };
                    let chord = match value {
                        "none" => None,
                        keys => match Chord::parse(keys) {
                            Some(chord) => Some(chord),
                            None => continue,
                        },
                    };
                    settings.shortcuts.retain(|(c, _)| *c != command);
                    settings.shortcuts.push((command, chord));
                }
            }
        }
        settings
    }

    fn to_text(&self) -> String {
        let o = &self.obfuscation;
        let mode = match o.mode {
            ObfuscateMode::Pixelate => "pixelate",
            ObfuscateMode::Blur => "blur",
        };
        let theme = match self.theme {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        };
        let mut text = format!(
            "layers_visible={}\nlayers_width={}\nobfuscate_mode={mode}\nobfuscate_pixel_size={}\nobfuscate_blur_radius={}\ntheme={theme}\nshow_splash={}\nrestore_tabs={}\n",
            self.layers_visible,
            self.layers_width.round(),
            o.pixel_size,
            o.blur_radius,
            self.show_splash,
            self.restore_tabs,
        );
        for (command, chord) in &self.shortcuts {
            let keys = chord.map_or_else(|| "none".to_string(), |c| c.label());
            text.push_str(&format!("shortcut.{}={keys}\n", command.id()));
        }
        text
    }
}

fn path() -> PathBuf {
    crate::logging::data_dir().join("settings.ini")
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Through a temporary file: a crash while writing must not leave an
    // empty settings file behind (all settings would fall back to defaults).
    let mut temp_name = path.file_name().unwrap_or_default().to_owned();
    temp_name.push(".part");
    let temp = path.with_file_name(temp_name);
    let result = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_tolerates_bad_input() {
        let settings = Settings {
            layers_visible: false,
            layers_width: 300.0,
            obfuscation: Obfuscation {
                mode: ObfuscateMode::Blur,
                pixel_size: 20,
                blur_radius: 33,
            },
            theme: Theme::Dark,
            show_splash: false,
            restore_tabs: false,
            shortcuts: vec![
                (Command::Copy, Chord::parse("Ctrl+Shift+K")),
                (Command::Redo, None),
                (Command::CaptureRegion, Chord::parse("F9")),
                (Command::ZoomIn, Chord::parse("Ctrl++")),
            ],
        };
        assert_eq!(Settings::parse(&settings.to_text()), settings);
        let odd = Settings::parse("junk\nlayers_width=9999\nlayers_visible=maybe\nother=1");
        assert_eq!(
            odd,
            Settings {
                layers_visible: true,
                layers_width: 400.0,
                ..Settings::default()
            }
        );
        assert_eq!(Settings::parse(""), Settings::default());
    }

    #[test]
    fn bad_shortcuts_are_ignored() {
        let s = Settings::parse("shortcut.save=Ctrl+Foo\nshortcut.nope=F2\nshortcut.escape=F3\nshortcut.copy=F4\nshortcut.copy=F5\ntheme=pink");
        assert_eq!(
            s.shortcuts,
            vec![(Command::Copy, Chord::parse("F5"))],
            "last value wins; unknown and fixed commands ignored"
        );
        assert_eq!(s.theme, Theme::System);
    }

    #[test]
    fn obfuscation_values_are_clamped_and_bad_ones_ignored() {
        let s = Settings::parse(
            "obfuscate_mode=sepia\nobfuscate_pixel_size=1000\nobfuscate_blur_radius=0",
        );
        assert_eq!(
            s.obfuscation.mode,
            ObfuscateMode::Pixelate,
            "unknown mode ignored"
        );
        assert_eq!(s.obfuscation.pixel_size, 64);
        assert_eq!(
            s.obfuscation.blur_radius, 1,
            "never 0: that would leave the area readable"
        );
        let s = Settings::parse("obfuscate_pixel_size=-3\nobfuscate_blur_radius=abc");
        assert_eq!(s.obfuscation, Obfuscation::default());
    }
}
