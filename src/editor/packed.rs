//! A document's base image, which can also be kept compressed: a tab in
//! the background (or every tab while the editor is closed to the tray)
//! gives up its raw pixels, often tens of megabytes for a multi-monitor
//! screenshot, and keeps only the LZ4-compressed copy. The next access
//! unpacks them again, so the rest of the editor never sees the difference.

use std::fmt;
use std::sync::{Arc, OnceLock};

use image::RgbaImage;

/// An image compressed with LZ4 (fast enough to unpack on a tab switch).
pub struct PackedImage {
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}

impl PackedImage {
    /// Compresses `image` (takes a few tens of milliseconds for a large
    /// screenshot: run it on a worker thread).
    pub fn new(image: &RgbaImage) -> Self {
        Self {
            width: image.width(),
            height: image.height(),
            bytes: lz4_flex::block::compress_prepend_size(image.as_raw()),
        }
    }

    /// Size of the compressed data in bytes.
    pub fn compressed_size(&self) -> usize {
        self.bytes.len()
    }

    fn unpack(&self) -> RgbaImage {
        let pixels = lz4_flex::block::decompress_size_prepended(&self.bytes)
            .expect("packed image data is produced by this module");
        RgbaImage::from_raw(self.width, self.height, pixels)
            .expect("packed image data matches its dimensions")
    }
}

impl fmt::Debug for PackedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PackedImage({}x{}, {} bytes)",
            self.width,
            self.height,
            self.bytes.len()
        )
    }
}

/// The pixels, the compressed copy, or both. Without pixels the packed copy
/// is always there.
#[derive(Debug, Clone)]
pub(super) struct BaseImage {
    width: u32,
    height: u32,
    pixels: OnceLock<Arc<RgbaImage>>,
    packed: Option<Arc<PackedImage>>,
}

impl BaseImage {
    pub(super) fn new(image: RgbaImage) -> Self {
        Self {
            width: image.width(),
            height: image.height(),
            pixels: OnceLock::from(Arc::new(image)),
            packed: None,
        }
    }

    pub(super) fn width(&self) -> u32 {
        self.width
    }

    pub(super) fn height(&self) -> u32 {
        self.height
    }

    /// The pixels, unpacked first if they were given up.
    pub(super) fn shared(&self) -> &Arc<RgbaImage> {
        self.pixels.get_or_init(|| {
            let packed = self
                .packed
                .as_ref()
                .expect("an image without pixels keeps its packed copy");
            let start = std::time::Instant::now();
            let image = packed.unpack();
            tracing::debug!(
                "unpacked {}x{} image in {:.1} ms",
                image.width(),
                image.height(),
                start.elapsed().as_secs_f64() * 1000.0
            );
            Arc::new(image)
        })
    }

    /// The pixels to compress, if there is no packed copy yet.
    pub(super) fn to_pack(&self) -> Option<Arc<RgbaImage>> {
        match &self.packed {
            Some(_) => None,
            None => self.pixels.get().cloned(),
        }
    }

    /// Stores the packed copy of the current pixels.
    pub(super) fn set_packed(&mut self, packed: PackedImage) {
        if (packed.width, packed.height) == (self.width, self.height) {
            self.packed = Some(Arc::new(packed));
        }
    }

    /// Gives up the raw pixels if a packed copy exists; returns whether the
    /// image is packed now.
    pub(super) fn release_pixels(&mut self) -> bool {
        if self.packed.is_none() {
            return false;
        }
        self.pixels = OnceLock::new();
        true
    }

    /// Whether the raw pixels are in memory.
    pub(super) fn has_pixels(&self) -> bool {
        self.pixels.get().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_pixels_come_back_unchanged() {
        let image = RgbaImage::from_fn(7, 5, |x, y| image::Rgba([x as u8, y as u8, 3, 255]));
        let mut base = BaseImage::new(image.clone());
        assert!(!base.release_pixels(), "nothing to fall back on yet");
        let packed = PackedImage::new(&base.to_pack().unwrap());
        base.set_packed(packed);
        assert!(base.to_pack().is_none());
        assert!(base.release_pixels());
        assert!(!base.has_pixels());
        assert_eq!((base.width(), base.height()), (7, 5));
        assert_eq!(**base.shared(), image);
        assert!(base.has_pixels());
    }
}
