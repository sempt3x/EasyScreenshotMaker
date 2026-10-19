//! "New image": validating the size entered in the dialog and creating the
//! empty image.

use image::{Rgba, RgbaImage};

/// Largest width/height of a new image. A 10000×10000 image already takes
/// 400 MB, and the canvas keeps a second copy for display.
pub const MAX_SIZE: u32 = 10_000;

/// Size shown in the dialog the first time.
pub const DEFAULT_SIZE: (u32, u32) = (800, 600);

/// Parses the dialog's width and height fields; the error is shown in the dialog.
pub fn parse_size(width: &str, height: &str) -> Result<(u32, u32), String> {
    Ok((parse_side("Width", width)?, parse_side("Height", height)?))
}

fn parse_side(name: &str, text: &str) -> Result<u32, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{name} is missing."));
    }
    // Digits only: "12.5", "-3" or "1e3" are not a pixel count.
    if !text.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("{name} must be a whole number of pixels."));
    }
    match text.parse::<u32>() {
        Ok(value @ 1..=MAX_SIZE) => Ok(value),
        Ok(0) => Err(format!("{name} must be at least 1 px.")),
        // Too large, including numbers that overflow u32.
        _ => Err(format!("{name} can be at most {MAX_SIZE} px.")),
    }
}

/// An opaque white image of `width`×`height` pixels.
pub fn blank_image(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_sizes_are_accepted() {
        assert_eq!(parse_size("800", "600"), Ok((800, 600)));
        assert_eq!(parse_size(" 1 ", "10000"), Ok((1, MAX_SIZE)));
    }

    #[test]
    fn invalid_sizes_name_the_field() {
        assert!(parse_size("", "600").unwrap_err().starts_with("Width"));
        assert!(parse_size("800", "0").unwrap_err().starts_with("Height"));
        assert!(parse_size("12.5", "600").is_err());
        assert!(parse_size("-3", "600").is_err());
        assert!(parse_size("800", "10001").unwrap_err().contains("at most"));
        assert!(parse_size("99999999999", "600")
            .unwrap_err()
            .contains("at most"));
    }

    #[test]
    fn blank_images_are_white() {
        let image = blank_image(3, 2);
        assert_eq!(image.dimensions(), (3, 2));
        assert!(image.pixels().all(|p| *p == Rgba([255, 255, 255, 255])));
    }
}
