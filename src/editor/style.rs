//! Visual style of annotation shapes.

/// An sRGB color with straight (non-premultiplied) alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha (255 = opaque).
    pub a: u8,
}

impl Color {
    /// Opaque color.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Color with alpha.
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque black.
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    /// Opaque white.
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    /// Default annotation red.
    pub const RED: Color = Color::rgb(0xE5, 0x39, 0x35);
    /// Default highlighter yellow.
    pub const YELLOW: Color = Color::rgb(0xFF, 0xEB, 0x3B);

    /// `#RRGGBB`, or `#RRGGBBAA` if not opaque.
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }

    /// CSS notation without alpha: `rgb(r, g, b)`.
    pub fn to_rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    /// Parses `#RGB`, `#RRGGBB` or `#RRGGBBAA` (the `#` is optional).
    pub fn from_hex(text: &str) -> Option<Self> {
        let hex = text.trim().trim_start_matches('#');
        if !hex.is_ascii() {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        match hex.len() {
            3 => {
                let nibble =
                    |i: usize| u8::from_str_radix(hex.get(i..=i)?, 16).ok().map(|v| v * 17);
                Some(Self::rgb(nibble(0)?, nibble(1)?, nibble(2)?))
            }
            6 => Some(Self::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Some(Self::rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }

    /// Black or white, whichever is more readable on top of this color.
    pub fn contrasting(self) -> Color {
        // Rec. 601 luma; the threshold sits a bit above mid-gray.
        let luma =
            0.299 * f32::from(self.r) + 0.587 * f32::from(self.g) + 0.114 * f32::from(self.b);
        if luma > 150.0 {
            Color::BLACK
        } else {
            Color::WHITE
        }
    }
}

/// Font settings for text shapes.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    /// Family name, e.g. "Segoe UI".
    pub family: String,
    /// Size in image pixels.
    pub size: f32,
    /// Bold weight.
    pub bold: bool,
    /// Italic style.
    pub italic: bool,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: "Segoe UI".into(),
            size: 20.0,
            bold: false,
            italic: false,
        }
    }
}

/// How an obfuscation area hides its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ObfuscateMode {
    /// Square blocks of the average color (hides text reliably).
    #[default]
    Pixelate,
    /// Gaussian blur.
    Blur,
}

/// Settings of obfuscation areas. Both strengths are kept, so switching the
/// mode back and forth restores the previous value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Obfuscation {
    /// Pixelate or blur.
    pub mode: ObfuscateMode,
    /// Block size of [`ObfuscateMode::Pixelate`], in image pixels.
    pub pixel_size: u32,
    /// Standard deviation of [`ObfuscateMode::Blur`], in image pixels.
    pub blur_radius: u32,
}

impl Obfuscation {
    /// Allowed block sizes.
    pub const PIXEL_SIZE_RANGE: (u32, u32) = (2, 64);
    /// Allowed blur radii.
    pub const BLUR_RADIUS_RANGE: (u32, u32) = (1, 50);

    /// Strength of the current mode (block size or blur radius).
    pub fn strength(&self) -> u32 {
        match self.mode {
            ObfuscateMode::Pixelate => self.pixel_size,
            ObfuscateMode::Blur => self.blur_radius,
        }
    }

    /// Allowed strengths of the current mode.
    pub fn strength_range(&self) -> (u32, u32) {
        match self.mode {
            ObfuscateMode::Pixelate => Self::PIXEL_SIZE_RANGE,
            ObfuscateMode::Blur => Self::BLUR_RADIUS_RANGE,
        }
    }

    /// Sets the strength of the current mode, clamped to its range.
    pub fn set_strength(&mut self, value: u32) {
        let (lo, hi) = self.strength_range();
        match self.mode {
            ObfuscateMode::Pixelate => self.pixel_size = value.clamp(lo, hi),
            ObfuscateMode::Blur => self.blur_radius = value.clamp(lo, hi),
        }
    }
}

impl Default for Obfuscation {
    fn default() -> Self {
        Self {
            mode: ObfuscateMode::Pixelate,
            pixel_size: 12,
            blur_radius: 10,
        }
    }
}

/// Style properties shared by all shapes; each shape uses the ones that
/// apply to it (e.g. text shapes use `stroke` as text color and `fill` as
/// background).
#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    /// Outline / line / text color.
    pub stroke: Color,
    /// Outline / line width in image pixels.
    pub stroke_width: f32,
    /// Fill (or background) color; `None` = not filled.
    pub fill: Option<Color>,
    /// Opacity of the whole shape, 0–1.
    pub opacity: f32,
    /// Corner radius of rectangles and speech bubbles, in image pixels.
    pub corner_radius: f32,
    /// Font of text shapes.
    pub font: Font,
    /// Mode and strength of obfuscation areas.
    pub obfuscation: Obfuscation,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            stroke: Color::RED,
            stroke_width: 3.0,
            fill: None,
            opacity: 1.0,
            corner_radius: 0.0,
            font: Font::default(),
            obfuscation: Obfuscation::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        for c in [Color::RED, Color::rgba(1, 2, 3, 4), Color::WHITE] {
            assert_eq!(Color::from_hex(&c.to_hex()), Some(c));
        }
        assert_eq!(Color::from_hex("#f80"), Some(Color::rgb(0xFF, 0x88, 0x00)));
        assert_eq!(Color::from_hex(" 00ff00 "), Some(Color::rgb(0, 255, 0)));
        assert_eq!(Color::from_hex("#12345"), None);
        assert_eq!(Color::from_hex("#gg0000"), None);
        assert_eq!(Color::from_hex("#ä0000"), None);
    }

    #[test]
    fn color_codes_for_copying() {
        let c = Color::rgb(0x1E, 0x90, 0xFF);
        assert_eq!(c.to_hex(), "#1E90FF");
        assert_eq!(c.to_rgb_css(), "rgb(30, 144, 255)");
    }

    #[test]
    fn contrasting_text_color() {
        assert_eq!(Color::YELLOW.contrasting(), Color::BLACK);
        assert_eq!(Color::RED.contrasting(), Color::WHITE);
    }
}
