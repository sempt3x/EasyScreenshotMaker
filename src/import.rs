//! Loading images from files, raw bytes and the clipboard.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError, ImageReader, RgbaImage};

use crate::psd_file::{self, PsdContent};

/// File extensions accepted by the open dialog and drag & drop.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff", "psd",
];

/// Why an image could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// The file could not be read.
    #[error("cannot read {}: {source}", path.display())]
    Io {
        /// File that failed to load.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The data is not in a format we can decode.
    #[error("unsupported or unrecognized image format")]
    Unsupported,
    /// The format was recognized but the data is broken.
    #[error("the image data is corrupt: {0}")]
    Corrupt(String),
    /// A PSD file that cannot be read.
    #[error("{0}")]
    Psd(#[from] psd_file::ReadError),
    /// The clipboard could not be accessed.
    #[error("clipboard error: {0}")]
    Clipboard(String),
    /// The clipboard holds neither an image nor an image file.
    #[error("the clipboard does not contain an image")]
    ClipboardEmpty,
}

/// Returns `true` if the path has an image extension we can open.
pub fn has_supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Reads and decodes an image file (format detected from content, not extension).
pub fn load_file(path: &Path) -> Result<RgbaImage, LoadError> {
    let bytes = std::fs::read(path).map_err(|source| LoadError::Io {
        path: path.to_owned(),
        source,
    })?;
    decode(&bytes)
}

/// Whether `path` is a PSD file (by extension; opened with its layers).
pub fn is_psd(path: &Path) -> bool {
    psd_file::is_psd_path(path)
}

/// Reads a PSD file with its layers and the app's native data.
pub fn load_psd_file(path: &Path) -> Result<PsdContent, LoadError> {
    let bytes = std::fs::read(path).map_err(|source| LoadError::Io {
        path: path.to_owned(),
        source,
    })?;
    load_psd(&bytes)
}

/// Reads PSD file data with its layers and the app's native data.
pub fn load_psd(bytes: &[u8]) -> Result<PsdContent, LoadError> {
    Ok(psd_file::read_psd(bytes)?)
}

/// Decodes an encoded image, applying the EXIF orientation if present. A
/// PSD file gives its merged image (see [`load_psd`] for its layers).
pub fn decode(bytes: &[u8]) -> Result<RgbaImage, LoadError> {
    // The image crate has no PSD decoder: recognized by the signature here.
    if bytes.starts_with(b"8BPS") {
        return load_psd(bytes).map(|content| content.composite);
    }
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| LoadError::Corrupt(err.to_string()))?;
    if reader.format().is_none() {
        return Err(LoadError::Unsupported);
    }
    let mut decoder = reader.into_decoder().map_err(map_image_error)?;
    // The decoder's own limit only covers its native buffer: a small
    // grayscale file can still need gigabytes once converted to RGBA.
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > psd_file::reader::MAX_PIXELS {
        return Err(LoadError::Unsupported);
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(map_image_error)?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

fn map_image_error(err: ImageError) -> LoadError {
    match err {
        ImageError::Unsupported(_) => LoadError::Unsupported,
        other => LoadError::Corrupt(other.to_string()),
    }
}

/// What a clipboard paste yielded.
#[derive(Debug)]
pub enum ClipboardImage {
    /// Raw bitmap data.
    Image(RgbaImage),
    /// An image file copied in the file manager.
    File(PathBuf, RgbaImage),
}

/// Reads an image from the clipboard: bitmap data first, then copied image files.
pub fn from_clipboard() -> Result<ClipboardImage, LoadError> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|err| LoadError::Clipboard(err.to_string()))?;

    match clipboard.get_image() {
        Ok(data) => {
            let width = u32::try_from(data.width).map_err(|_| LoadError::Unsupported)?;
            let height = u32::try_from(data.height).map_err(|_| LoadError::Unsupported)?;
            let image = RgbaImage::from_raw(width, height, data.bytes.into_owned())
                .ok_or_else(|| LoadError::Corrupt("clipboard bitmap has wrong size".into()))?;
            return Ok(ClipboardImage::Image(image));
        }
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(err) => return Err(LoadError::Clipboard(err.to_string())),
    }

    let files = clipboard.get().file_list().unwrap_or_default();
    let path = files
        .into_iter()
        .find(|path| has_supported_extension(path))
        .ok_or(LoadError::ClipboardEmpty)?;
    let image = load_file(&path)?;
    Ok(ClipboardImage::File(path, image))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let image = RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encoding a PNG in memory cannot fail");
        bytes
    }

    #[test]
    fn decodes_valid_png() {
        let image = decode(&tiny_png()).expect("valid PNG");
        assert_eq!(image.dimensions(), (3, 2));
        assert_eq!(image.get_pixel(0, 0).0, [10, 20, 30, 255]);
    }

    #[test]
    fn empty_data_is_unsupported() {
        assert!(matches!(decode(&[]), Err(LoadError::Unsupported)));
    }

    #[test]
    fn text_data_is_unsupported() {
        assert!(matches!(
            decode(b"definitely not an image"),
            Err(LoadError::Unsupported)
        ));
    }

    #[test]
    fn truncated_png_is_corrupt() {
        let bytes = tiny_png();
        let truncated = &bytes[..bytes.len() / 2];
        assert!(matches!(decode(truncated), Err(LoadError::Corrupt(_))));
    }

    #[test]
    fn missing_file_reports_path() {
        let path = Path::new("this/file/does/not/exist.png");
        match load_file(path) {
            Err(LoadError::Io { path: p, .. }) => assert_eq!(p, path),
            other => panic!("expected Io error, got {other:?}"),
        }
    }

    #[test]
    fn extension_check_is_case_insensitive() {
        assert!(has_supported_extension(Path::new("a/B.PNG")));
        assert!(has_supported_extension(Path::new("photo.JpEg")));
        assert!(!has_supported_extension(Path::new("notes.txt")));
        assert!(!has_supported_extension(Path::new("no_extension")));
    }
}
