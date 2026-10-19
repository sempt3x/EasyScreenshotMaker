//! Screen capture: modes, captured image data and the capture backend.
//!
//! [`Capturer`] keeps the OS capture backend warm between captures (on
//! Windows a D3D11 device for DXGI desktop duplication, see `windows.rs`).
//! Captures block for a few to tens of milliseconds and must run on a worker
//! thread.
//!
//! Region capture is two-phase because it needs the UI: the caller freezes
//! the desktop with [`Capturer::capture_desktop`] directly into the memory it
//! will display (no intermediate copies), lets the user select on an overlay,
//! then cuts out the selection with [`DesktopFrame::crop`].

mod clock;
mod compose;
mod desktop;
#[cfg(not(windows))]
mod portable;
mod selection;
#[cfg(windows)]
mod windows;

use std::sync::Mutex;

use chrono::{DateTime, Local};
use image::RgbaImage;

pub use clock::CaptureClock;
pub use desktop::VirtualDesktop;
pub use selection::{Selection, MIN_SELECTION};

use crate::geometry::{IPoint, IRect};
use crate::platform;
#[cfg(not(windows))]
use portable::Backend;
#[cfg(windows)]
use windows::Backend;

/// How a screenshot is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    /// User drags a rectangle on a frozen fullscreen overlay.
    Region,
    /// The entire virtual desktop (all monitors).
    FullScreen,
    /// The currently focused window, without its drop shadow.
    ActiveWindow,
}

impl CaptureMode {
    /// Lower-case label used in status messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::FullScreen => "full screen",
            Self::ActiveWindow => "window",
        }
    }
}

/// Why a capture failed.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// The OS capture API reported an error.
    #[error("screen capture failed: {0}")]
    Backend(String),
    /// No monitors were reported.
    #[error("no monitors found")]
    NoMonitors,
    /// There is no foreground window.
    #[error("there is no active window to capture")]
    NoActiveWindow,
    /// The window lies completely outside the visible desktop.
    #[error("the active window is not on any screen")]
    WindowOffscreen,
}

/// A finished screenshot.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    /// The pixels (physical resolution).
    pub image: RgbaImage,
    /// Top-left corner of the image in virtual desktop coordinates.
    pub origin: IPoint,
    /// When the capture was taken.
    pub timestamp: DateTime<Local>,
    /// Title of the captured window, if known.
    pub source_title: Option<String>,
}

/// The whole virtual desktop, captured into caller-provided memory `B`.
#[derive(Debug, Clone)]
pub struct DesktopFrame<B> {
    /// RGBA pixels, row-major, `width * 4` bytes per row (the buffer may be longer).
    pub pixels: B,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Top-left corner in virtual desktop coordinates.
    pub origin: IPoint,
    /// When the capture was taken.
    pub timestamp: DateTime<Local>,
}

impl<B: AsRef<[u8]>> DesktopFrame<B> {
    /// Cuts out `rect` (frame coordinates, clipped to the frame).
    /// Returns `None` if nothing remains.
    pub fn crop(&self, rect: IRect) -> Option<CapturedImage> {
        let r = rect.intersect(&IRect::new(0, 0, self.width, self.height))?;
        let stride = self.width as usize * 4;
        let row_len = r.width as usize * 4;
        let pixels = self.pixels.as_ref();
        let mut out = Vec::with_capacity(row_len * r.height as usize);
        for y in r.y..r.bottom() {
            let start = y as usize * stride + r.x as usize * 4;
            out.extend_from_slice(pixels.get(start..start + row_len)?);
        }
        Some(CapturedImage {
            image: RgbaImage::from_raw(r.width, r.height, out)?,
            origin: IPoint::new(self.origin.x + r.x, self.origin.y + r.y),
            timestamp: self.timestamp,
            source_title: None,
        })
    }
}

impl DesktopFrame<Vec<u8>> {
    /// Converts the frame into a screenshot without copying the pixels.
    pub fn into_captured(self) -> Option<CapturedImage> {
        let mut pixels = self.pixels;
        pixels.truncate(self.width as usize * self.height as usize * 4);
        Some(CapturedImage {
            image: RgbaImage::from_raw(self.width, self.height, pixels)?,
            origin: self.origin,
            timestamp: self.timestamp,
            source_title: None,
        })
    }
}

/// Screen capture service, shared by all captures of the app's lifetime.
pub struct Capturer {
    backend: Mutex<Backend>,
}

impl Default for Capturer {
    fn default() -> Self {
        Self::new()
    }
}

impl Capturer {
    /// Creates the service; call [`Capturer::warm_up`] on a worker thread
    /// soon after so the first capture does not pay the setup cost.
    pub fn new() -> Self {
        Self {
            backend: Mutex::new(Backend::new()),
        }
    }

    /// Initializes the OS capture backend (blocking, can take ~150 ms).
    pub fn warm_up(&self) {
        self.lock().warm_up();
    }

    /// Captures all monitors into the buffer returned by `alloc(width, height)`,
    /// which must hold at least `width * height * 4` bytes.
    pub fn capture_desktop<B: AsMut<[u8]>>(
        &self,
        alloc: impl FnOnce(u32, u32) -> B,
    ) -> Result<DesktopFrame<B>, CaptureError> {
        let timestamp = Local::now();
        let (bounds, pixels) = self.lock().capture(alloc)?;
        Ok(DesktopFrame {
            pixels,
            width: bounds.width,
            height: bounds.height,
            origin: bounds.origin(),
            timestamp,
        })
    }

    /// Captures all monitors as one image.
    pub fn capture_screen(&self) -> Result<CapturedImage, CaptureError> {
        self.capture_desktop(|w, h| vec![0; w as usize * h as usize * 4])?
            .into_captured()
            .ok_or_else(|| CaptureError::Backend("captured buffer has the wrong size".into()))
    }

    /// Captures the focused window (visible frame only, without drop shadow).
    ///
    /// The window area is cut from a desktop capture, which also works for
    /// GPU-rendered windows where per-window APIs return black images.
    pub fn capture_active_window(&self) -> Result<CapturedImage, CaptureError> {
        let window = platform::foreground_window().ok_or(CaptureError::NoActiveWindow)?;
        let frame = self.capture_desktop(|w, h| vec![0; w as usize * h as usize * 4])?;
        let rect_in_frame = window.rect.translated(-frame.origin.x, -frame.origin.y);
        let mut captured = frame
            .crop(rect_in_frame)
            .ok_or(CaptureError::WindowOffscreen)?;
        captured.source_title = Some(window.title).filter(|title| !title.is_empty());
        Ok(captured)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Backend> {
        // A panic during a capture leaves no broken invariants in the backend.
        self.backend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32) -> DesktopFrame<Vec<u8>> {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                pixels.extend_from_slice(&[x as u8, y as u8, 0, 255]);
            }
        }
        DesktopFrame {
            pixels,
            width,
            height,
            origin: IPoint::new(-100, -50),
            timestamp: Local::now(),
        }
    }

    #[test]
    fn crop_keeps_pixels_and_desktop_origin() {
        let shot = frame(20, 10);
        let cut = shot.crop(IRect::new(5, 2, 4, 3)).expect("inside");
        assert_eq!(cut.image.dimensions(), (4, 3));
        assert_eq!(cut.image.get_pixel(0, 0).0, [5, 2, 0, 255]);
        assert_eq!(cut.image.get_pixel(3, 2).0, [8, 4, 0, 255]);
        assert_eq!(cut.origin, IPoint::new(-95, -48));
    }

    #[test]
    fn crop_is_clipped_to_frame() {
        let shot = frame(20, 10);
        let cut = shot.crop(IRect::new(15, -5, 10, 10)).expect("overlaps");
        assert_eq!(cut.image.dimensions(), (5, 5));
        assert!(shot.crop(IRect::new(30, 0, 5, 5)).is_none());
        assert!(shot.crop(IRect::new(3, 3, 0, 5)).is_none());
    }

    #[test]
    fn into_captured_ignores_excess_buffer() {
        let mut shot = frame(3, 2);
        shot.pixels.extend_from_slice(&[9; 8]);
        let captured = shot.into_captured().expect("valid size");
        assert_eq!(captured.image.dimensions(), (3, 2));
        assert_eq!(captured.origin, IPoint::new(-100, -50));
    }
}
