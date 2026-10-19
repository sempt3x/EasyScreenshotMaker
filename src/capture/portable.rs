//! Capture backend for non-Windows platforms, based on xcap.

use super::compose::{compose, PixelFormat, Source};
use super::{CaptureError, VirtualDesktop};
use crate::geometry::IRect;

/// Capture backend state (xcap needs none).
pub struct Backend;

impl Backend {
    /// Creates the backend.
    pub fn new() -> Self {
        Self
    }

    /// Nothing to prepare for xcap.
    pub fn warm_up(&mut self) {}

    /// Captures the whole virtual desktop into the buffer returned by
    /// `alloc(width, height)`. Returns the captured desktop rectangle.
    pub fn capture<B: AsMut<[u8]>>(
        &mut self,
        alloc: impl FnOnce(u32, u32) -> B,
    ) -> Result<(IRect, B), CaptureError> {
        let mut parts = Vec::new();
        for monitor in xcap::Monitor::all()? {
            let (x, y) = (monitor.x()?, monitor.y()?);
            let image = monitor.capture_image()?;
            // The captured bitmap size is authoritative (physical pixels).
            parts.push((IRect::new(x, y, image.width(), image.height()), image));
        }
        let rects: Vec<IRect> = parts.iter().map(|(rect, _)| *rect).collect();
        let desktop = VirtualDesktop::from_monitors(&rects).ok_or(CaptureError::NoMonitors)?;
        let bounds = desktop.bounds();
        let sources: Vec<Source<'_>> = parts
            .iter()
            .map(|(rect, image)| Source {
                rect: rect.translated(-bounds.x, -bounds.y),
                data: image.as_raw(),
                pitch: image.width() as usize * 4,
                format: PixelFormat::Rgba,
            })
            .collect();
        let mut buffer = alloc(bounds.width, bounds.height);
        if buffer.as_mut().len() < bounds.width as usize * bounds.height as usize * 4 {
            return Err(CaptureError::Backend("capture buffer too small".into()));
        }
        compose(buffer.as_mut(), bounds.width, bounds.height, &sources);
        Ok((bounds, buffer))
    }
}

impl From<xcap::XCapError> for CaptureError {
    fn from(err: xcap::XCapError) -> Self {
        Self::Backend(err.to_string())
    }
}
