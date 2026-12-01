//! Text layout (explicit line breaks plus optional word wrapping) and
//! rasterization of shape labels.
//!
//! The same rasters are shown on the canvas and composited on export, so
//! line breaks and glyph positions always match.

use ab_glyph::{point, Font as _, FontArc, Glyph, PxScale, ScaleFont as _};
use tiny_skia::{Pixmap, PremultipliedColorU8};

use super::fonts::{font_set, FontSet};
use crate::editor::vector::Label;
use crate::editor::{Font, TextMeasure};

/// Scale at which `face` draws `size` pixels per em (the usual meaning of a
/// font size, as in CSS).
fn px_scale(face: &FontArc, size: f32) -> PxScale {
    // ab_glyph's scale is the height from descent to ascent, not the em.
    let units_per_em = face.units_per_em().unwrap_or(1000.0);
    PxScale::from(size * face.height_unscaled() / units_per_em)
}

/// A glyph positioned relative to the layout's top-left corner.
struct Placed {
    face: FontArc,
    glyph: Glyph,
}

/// Laid-out text.
pub struct TextLayout {
    glyphs: Vec<Placed>,
    /// Width of the longest line (trailing spaces excluded).
    pub width: f32,
    /// Height of all lines.
    pub height: f32,
    /// Distance from the top to the first baseline.
    pub ascent: f32,
}

/// Lays out `text` in `font`, wrapping words at `max_width` if given.
/// `None` only if no font is installed at all.
pub fn layout(text: &str, font: &Font, max_width: Option<f32>) -> Option<TextLayout> {
    let set = font_set(font)?;
    let size = font.size.max(1.0);
    let primary = set.primary.as_scaled(px_scale(&set.primary, size));
    let ascent = primary.ascent();
    let line_height = primary.height() + primary.line_gap();

    let width_of = |s: &str| place_line(&set, s, size, 0.0).1;
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        match max_width {
            Some(max) => lines.extend(wrap(paragraph, max, &width_of)),
            None => lines.push(paragraph.to_owned()),
        }
    }

    let mut glyphs = Vec::new();
    let mut width = 0.0f32;
    for (i, line) in lines.iter().enumerate() {
        let baseline = ascent + i as f32 * line_height;
        let (placed, _) = place_line(&set, line, size, baseline);
        glyphs.extend(placed);
        width = width.max(width_of(line.trim_end()));
    }
    Some(TextLayout {
        glyphs,
        width,
        height: line_height * lines.len().max(1) as f32,
        ascent,
    })
}

/// Places the glyphs of one line on `baseline`; returns them and the advance width.
fn place_line(set: &FontSet, line: &str, size: f32, baseline: f32) -> (Vec<Placed>, f32) {
    let mut placed = Vec::with_capacity(line.len());
    let mut x = 0.0;
    // Previous glyph, if it came from the primary face (kerning applies within one face).
    let mut previous = None;
    for c in line.chars() {
        let face = set.face_for(c);
        let scaled = face.as_scaled(px_scale(&face, size));
        let id = face.glyph_id(c);
        let from_primary = c.is_whitespace() || set.primary.glyph_id(c).0 != 0;
        if let (true, Some(prev)) = (from_primary, previous) {
            x += scaled.kern(prev, id);
        }
        placed.push(Placed {
            glyph: id.with_scale_and_position(scaled.scale(), point(x, baseline)),
            face: face.clone(),
        });
        x += scaled.h_advance(id);
        previous = from_primary.then_some(id);
    }
    (placed, x)
}

/// Greedy word wrap of one paragraph: lines as wide as fit into `max_width`
/// (measured by `width_of`, trailing spaces ignored). Words wider than a
/// line are broken between characters.
pub fn wrap(paragraph: &str, max_width: f32, width_of: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in paragraph.split_inclusive(' ') {
        let candidate = format!("{line}{word}");
        if line.is_empty() || width_of(candidate.trim_end()) <= max_width {
            line = candidate;
        } else {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        }
        while line.chars().count() > 1 && width_of(line.trim_end()) > max_width {
            let chars: Vec<char> = line.chars().collect();
            // Longest prefix that fits, but at least one character.
            let mut n = 1;
            while n < chars.len() && width_of(&chars[..=n].iter().collect::<String>()) <= max_width
            {
                n += 1;
            }
            lines.push(chars[..n].iter().collect());
            line = chars[n..].iter().collect();
        }
    }
    lines.push(line);
    lines
}

/// A rasterized label: premultiplied RGBA, placed at integer image pixel
/// `(x, y)` so it lines up with the image's pixel grid.
pub struct LabelRaster {
    /// The pixels.
    pub pixmap: Pixmap,
    /// Left edge in image pixels.
    pub x: i32,
    /// Top edge in image pixels.
    pub y: i32,
}

/// Largest text raster drawn, in pixels (256 MiB of coverage values).
const MAX_LABEL_PIXELS: u64 = 64 * 1024 * 1024;

/// Rasterizes a label at image resolution. `None` for empty text (or if no
/// font is installed, or if the text would be too large to draw).
pub fn render_label(label: &Label) -> Option<LabelRaster> {
    if label.text.trim().is_empty() {
        return None;
    }
    let layout = layout(
        &label.text,
        &label.font,
        label.wrap.then_some(label.rect.width),
    )?;
    let size = label.font.size;
    let (ox, oy) = if label.centered {
        // Center the digits' cap height (about 0.7 em), not the line box,
        // which would leave them visibly high.
        let c = label.rect.center();
        (c.x - layout.width / 2.0, c.y + size * 0.35 - layout.ascent)
    } else {
        (label.rect.x, label.rect.y)
    };
    // Margin for glyphs reaching beyond their advance (italics, accents).
    let margin = (size * 0.5).ceil();
    let x0 = (ox - margin).floor();
    let y0 = (oy - margin).floor();
    let width = (layout.width + 2.0 * margin + 2.0).ceil() as u32;
    let height = (layout.height + 2.0 * margin + 2.0).ceil() as u32;
    // A label this large (e.g. a very long unwrapped line from a crafted
    // file) would need gigabytes; an allocation failure aborts the process.
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_LABEL_PIXELS {
        return None;
    }

    let mut coverage = vec![0.0f32; width as usize * height as usize];
    for placed in &layout.glyphs {
        let mut glyph = placed.glyph.clone();
        glyph.position.x += ox - x0;
        glyph.position.y += oy - y0;
        let Some(outlined) = placed.face.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, c| {
            let x = bounds.min.x as i64 + i64::from(gx);
            let y = bounds.min.y as i64 + i64::from(gy);
            if (0..i64::from(width)).contains(&x) && (0..i64::from(height)).contains(&y) {
                let i = y as usize * width as usize + x as usize;
                // Overlapping glyphs (tight kerning) add up, capped at full.
                coverage[i] = (coverage[i] + c).min(1.0);
            }
        });
    }

    let mut pixmap = Pixmap::new(width, height)?;
    let color = label.color;
    for (pixel, c) in pixmap.pixels_mut().iter_mut().zip(coverage) {
        if c <= 0.0 {
            continue;
        }
        let a = (c * f32::from(color.a)).round().clamp(0.0, 255.0) as u8;
        let premultiply = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
        if let Some(p) = PremultipliedColorU8::from_rgba(
            premultiply(color.r),
            premultiply(color.g),
            premultiply(color.b),
            a,
        ) {
            *pixel = p;
        }
    }
    Some(LabelRaster {
        pixmap,
        x: x0 as i32,
        y: y0 as i32,
    })
}

/// [`TextMeasure`] with the installed fonts.
pub struct FontMeasure;

impl TextMeasure for FontMeasure {
    fn measure(&self, text: &str, font: &Font, max_width: Option<f32>) -> (f32, f32) {
        layout(text, font, max_width).map_or_else(
            // No fonts at all: a rough estimate keeps boxes usable.
            || {
                let lines = text.split('\n').count().max(1) as f32;
                let longest = text
                    .split('\n')
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or(0);
                (longest as f32 * font.size * 0.55, lines * font.size * 1.3)
            },
            |l| (l.width, l.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character is 10 px wide.
    fn width_of(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    #[test]
    fn wraps_at_word_boundaries() {
        let lines = wrap("the quick brown fox", 100.0, &width_of);
        assert_eq!(lines, ["the quick ", "brown fox"]);
    }

    #[test]
    fn breaks_words_longer_than_a_line() {
        let lines = wrap("abcdefghijklmnop xy", 50.0, &width_of);
        assert_eq!(lines, ["abcde", "fghij", "klmno", "p xy"]);
    }

    #[test]
    fn keeps_short_and_empty_paragraphs() {
        assert_eq!(wrap("hi", 100.0, &width_of), ["hi"]);
        assert_eq!(wrap("", 100.0, &width_of), [""]);
        assert_eq!(
            wrap("a", 1.0, &width_of),
            ["a"],
            "a single character always fits"
        );
    }

    #[test]
    fn real_font_layout_is_sane() {
        // Only meaningful where fonts are installed (developer machines).
        let font = Font::default();
        let Some(one) = layout("Hello", &font, None) else {
            return;
        };
        let two = layout("Hello\nHello", &font, None).expect("same fonts");
        assert!(one.width > 20.0 && one.width < 100.0, "width {}", one.width);
        assert!((two.height - 2.0 * one.height).abs() < 0.01);
        assert!((two.width - one.width).abs() < 0.01);
        let wrapped = layout("Hello Hello", &font, Some(one.width + 5.0)).expect("same fonts");
        assert!(
            (wrapped.height - two.height).abs() < 0.01,
            "wrapped onto two lines"
        );
    }
}
