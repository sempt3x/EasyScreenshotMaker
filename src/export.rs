//! Saving and copying finished images: flattened (annotations rasterized,
//! see [`crate::render::render_document`]) or as a layered PSD.

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat, RgbaImage};

use crate::editor::Document;
use crate::{psd_file, render};

/// File types offered by the save dialog: label and extensions.
pub const SAVE_FORMATS: &[(&str, &[&str])] = &[
    ("PNG", &["png"]),
    ("JPEG", &["jpg", "jpeg"]),
    ("BMP", &["bmp"]),
    ("PSD (layers, editable)", &["psd"]),
];

/// JPEG quality (0–100) for saved screenshots: sharp text, moderate size.
const JPEG_QUALITY: u8 = 92;

/// Why an image could not be saved or copied.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// The file could not be written.
    #[error("cannot write {}: {source}", path.display())]
    Io {
        /// Target file.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// Encoding failed.
    #[error("cannot encode the image: {0}")]
    Encode(#[from] image::ImageError),
    /// The extension is not one of [`SAVE_FORMATS`].
    #[error("unsupported file type \"{0}\" (use .png, .jpg, .bmp or .psd)")]
    UnsupportedType(String),
    /// The PSD could not be encoded (e.g. too large).
    #[error("cannot write the PSD: {0}")]
    Psd(std::io::Error),
    /// The clipboard could not be accessed.
    #[error("clipboard error: {0}")]
    Clipboard(String),
}

/// Saves `doc` in the format given by the path's extension: a layered PSD
/// (see [`crate::psd_file`]), or the flattened image (see [`save_image`]).
pub fn save_document(doc: &Document, path: &Path) -> Result<(), ExportError> {
    if psd_file::is_psd_path(path) {
        let bytes = psd_file::encode_document(doc).map_err(ExportError::Psd)?;
        return write_atomically(path, |temp| {
            let io_err = |source| ExportError::Io {
                path: temp.to_owned(),
                source,
            };
            let mut file = File::create(temp).map_err(io_err)?;
            file.write_all(&bytes).map_err(io_err)?;
            file.sync_all().map_err(io_err)
        });
    }
    save_image(&render::render_document(doc), path)
}

/// Saves `image` in the format given by the path's extension. JPEG has no
/// alpha channel; transparent areas become black there.
pub fn save_image(image: &RgbaImage, path: &Path) -> Result<(), ExportError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let format = match ext.as_str() {
        "png" => ImageFormat::Png,
        "bmp" => ImageFormat::Bmp,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        other => return Err(ExportError::UnsupportedType(other.to_owned())),
    };
    write_atomically(path, |temp| write_file(image, format, temp))
}

/// Writes a file with `write` to a temporary file next to `path`, then
/// renames it over `path`. A failed save (disk full, removed drive) reports
/// an error and leaves an existing file untouched.
fn write_atomically(
    path: &Path,
    write: impl FnOnce(&Path) -> Result<(), ExportError>,
) -> Result<(), ExportError> {
    let mut temp_name = path.file_name().unwrap_or_default().to_owned();
    temp_name.push(".part");
    let temp = path.with_file_name(temp_name);
    let result = write(&temp).and_then(|()| {
        // Replaces an existing target, on Windows too.
        std::fs::rename(&temp, path).map_err(|source| ExportError::Io {
            path: path.to_owned(),
            source,
        })
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Encodes `image` into a new file at `path` and makes sure it reached the disk.
fn write_file(image: &RgbaImage, format: ImageFormat, path: &Path) -> Result<(), ExportError> {
    let io_err = |source| ExportError::Io {
        path: path.to_owned(),
        source,
    };
    let mut writer = BufWriter::new(File::create(path).map_err(io_err)?);
    if format == ImageFormat::Jpeg {
        let rgb = DynamicImage::ImageRgba8(image.clone()).to_rgb8();
        JpegEncoder::new_with_quality(&mut writer, JPEG_QUALITY).encode_image(&rgb)?;
    } else {
        image.write_to(&mut writer, format)?;
    }
    // Dropping a BufWriter swallows write errors: flush and sync explicitly.
    let file = writer.into_inner().map_err(|e| io_err(e.into_error()))?;
    file.sync_all().map_err(io_err)
}

/// Puts `image` on the clipboard.
pub fn copy_to_clipboard(image: &RgbaImage) -> Result<(), ExportError> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| ExportError::Clipboard(e.to_string()))?;
    clipboard
        .set_image(arboard::ImageData {
            width: image.width() as usize,
            height: image.height() as usize,
            bytes: Cow::Borrowed(image.as_raw()),
        })
        .map_err(|e| ExportError::Clipboard(e.to_string()))
}

/// Puts `text` on the clipboard.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), ExportError> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| ExportError::Clipboard(e.to_string()))?;
    clipboard
        .set_text(text)
        .map_err(|e| ExportError::Clipboard(e.to_string()))
}

/// The user's pictures folder (falls back to the home directory).
pub fn pictures_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let home = PathBuf::from(home);
    let pictures = home.join("Pictures");
    Some(if pictures.is_dir() { pictures } else { home })
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    #[test]
    fn saves_by_extension_and_round_trips() {
        let dir = std::env::temp_dir().join(format!("ess-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let image = RgbaImage::from_pixel(4, 3, Rgba([10, 200, 30, 255]));
        for name in ["a.png", "b.JPG", "c.bmp"] {
            let path = dir.join(name);
            save_image(&image, &path).expect("saved");
            let back = image::open(&path).expect("readable").to_rgba8();
            assert_eq!(back.dimensions(), (4, 3), "{name}");
            if !name.ends_with("JPG") {
                assert_eq!(back.get_pixel(1, 1), &Rgba([10, 200, 30, 255]), "{name}");
            }
        }
        assert!(matches!(
            save_image(&image, &dir.join("d.gif")),
            Err(ExportError::UnsupportedType(t)) if t == "gif"
        ));
        // Overwriting replaces the file and leaves no temporary file behind.
        let other = RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]));
        save_image(&other, &dir.join("a.png")).expect("overwritten");
        assert_eq!(
            image::open(dir.join("a.png")).expect("readable").to_rgba8(),
            other
        );
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .expect("listable")
            .map(|e| e.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["a.png", "b.JPG", "c.bmp"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_file_holds_only_the_flattened_obfuscated_pixels() {
        use crate::editor::geom::Rect;
        use crate::editor::{
            Command, Document, DocumentSource, History, Shape, ShapeId, ShapeKind, Style,
        };

        // 1 px checkerboard: any original pixel in the area would be 0 or 255.
        let original = RgbaImage::from_fn(64, 48, |x, y| {
            let v = if (x + y) % 2 == 0 { 0 } else { 255 };
            Rgba([v, v, v, 255])
        });
        let mut doc = Document::new(original, DocumentSource::Clipboard, chrono::Local::now());
        let area = Shape::new(
            ShapeId(1),
            ShapeKind::Obfuscate {
                rect: Rect::new(8.0, 8.0, 32.0, 24.0),
            },
            Style::default(), // pixelate, 12 px
        );
        History::default().execute(
            Command::AddShape {
                index: 0,
                shape: area,
            },
            &mut doc,
        );

        let dir =
            std::env::temp_dir().join(format!("ess-export-obfuscated-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("out.png");
        save_image(&crate::render::render_document(&doc), &path).expect("saved");

        let back = image::open(&path).expect("readable").to_rgba8();
        for y in 8..32 {
            for x in 8..40 {
                let [r, g, b, a] = back.get_pixel(x, y).0;
                assert!(
                    r == g && g == b && (100..156).contains(&r) && a == 255,
                    "({x}, {y}): {r}"
                );
            }
        }
        // Nothing besides the one flattened image: only the PNG's essential chunks.
        let bytes = std::fs::read(&path).expect("readable");
        let mut chunks = Vec::new();
        let mut at = 8; // signature
        while at + 8 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
            chunks.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
            at += 12 + len;
        }
        chunks.dedup();
        assert_eq!(chunks, ["IHDR", "IDAT", "IEND"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_reports_an_error() {
        let dir = std::env::temp_dir().join(format!("ess-export-missing-{}", std::process::id()));
        let image = RgbaImage::new(2, 2);
        let err = save_image(&image, &dir.join("x.png")).expect_err("folder does not exist");
        assert!(matches!(err, ExportError::Io { .. }), "{err}");
    }
}
