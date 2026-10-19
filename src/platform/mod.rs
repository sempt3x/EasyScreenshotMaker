//! OS-specific functionality behind small portable functions.

pub mod autostart;
pub mod hotkeys;
pub mod tray;
#[cfg(windows)]
mod windows;

use crate::geometry::IRect;

/// A top-level window on the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    /// Window title (may be empty).
    pub title: String,
    /// Visible bounds in physical virtual-desktop pixels, excluding the
    /// invisible resize border / drop shadow.
    pub rect: IRect,
}

/// Disables the OS show/hide animations of a native window (Win32 `HWND`),
/// so a hidden window is gone from the screen immediately. No-op elsewhere.
pub fn disable_window_transitions(native_handle: isize) {
    #[cfg(windows)]
    windows::disable_window_transitions(native_handle);
    #[cfg(not(windows))]
    let _ = native_handle;
}

/// Hides (`true`) or reveals a native window (Win32 `HWND`) at the compositor
/// level. A cloaked window is still rendered, just not shown, so it can draw
/// fresh content before it becomes visible. No-op elsewhere.
pub fn set_cloaked(native_handle: isize, cloaked: bool) {
    #[cfg(windows)]
    windows::set_cloaked(native_handle, cloaked);
    #[cfg(not(windows))]
    let _ = (native_handle, cloaked);
}

/// Blocks until the compositor has presented the next frame, i.e. until
/// window changes made before the call are visible on screen (`DwmFlush`).
/// No-op elsewhere.
pub fn wait_for_compositor() {
    #[cfg(windows)]
    windows::wait_for_compositor();
}

/// Bounding box of all monitors in physical pixels, if the platform reports it.
pub fn virtual_screen() -> Option<IRect> {
    #[cfg(windows)]
    {
        windows::virtual_screen()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Rectangles of all monitors in physical pixels; empty if unknown.
pub fn monitors() -> Vec<IRect> {
    #[cfg(windows)]
    {
        windows::monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// How [`bring_to_foreground`] obtained (or failed to obtain) activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activation {
    /// The window already was the foreground window.
    Already,
    /// A plain `SetForegroundWindow` was allowed.
    Direct,
    /// Allowed after attaching to the foreground window's input queue.
    AttachedInput,
    /// Allowed after a synthetic Alt key press (last resort).
    AltKey,
    /// The OS refused; the window is shown but has no keyboard focus.
    Failed,
    /// Not supported on this platform.
    Unsupported,
}

impl Activation {
    /// Whether the window has keyboard focus now.
    pub fn acquired(self) -> bool {
        !matches!(self, Self::Failed | Self::Unsupported)
    }
}

/// Makes a native window (Win32 `HWND`) the foreground window with keyboard
/// focus, working around the foreground lock that Windows applies when
/// another application received the last input (e.g. our app was minimized
/// when a global hotkey was pressed). The window must be visible.
pub fn bring_to_foreground(native_handle: isize) -> Activation {
    #[cfg(windows)]
    {
        windows::bring_to_foreground(native_handle)
    }
    #[cfg(not(windows))]
    {
        let _ = native_handle;
        Activation::Unsupported
    }
}

/// Handle of the current foreground window, if any (Win32 `HWND`).
pub fn foreground_handle() -> Option<isize> {
    #[cfg(windows)]
    {
        windows::foreground_handle()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Whether a native window is actually on screen: visible and not minimized.
/// Unlike the toolkit's own visibility flag this also sees changes made from
/// outside (e.g. minimized via the taskbar). `true` where unknown.
pub fn is_on_screen(native_handle: isize) -> bool {
    #[cfg(windows)]
    {
        windows::is_on_screen(native_handle)
    }
    #[cfg(not(windows))]
    {
        let _ = native_handle;
        true
    }
}

/// Releases the mouse capture held by a window of this thread (no-op if none).
pub fn release_mouse_capture() {
    #[cfg(windows)]
    windows::release_mouse_capture();
}

/// The window that currently has keyboard focus, unless it is minimized.
pub fn foreground_window() -> Option<WindowInfo> {
    #[cfg(windows)]
    {
        windows::foreground_window()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// A top-level window of the calling thread with exactly this title (its
/// Win32 `HWND`); `None` if there is none or elsewhere.
pub fn find_thread_window(title: &str) -> Option<isize> {
    #[cfg(windows)]
    {
        windows::find_thread_window(title)
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        None
    }
}

/// Moves and sizes a native window (Win32 `HWND`) to `rect` in physical
/// pixels, topmost and without activating it. No-op elsewhere.
pub fn place_topmost(native_handle: isize, rect: IRect) {
    #[cfg(windows)]
    windows::place_topmost(native_handle, rect);
    #[cfg(not(windows))]
    let _ = (native_handle, rect);
}

/// Hides a native window (Win32 `HWND`) synchronously, so it is gone before
/// the next capture. No-op elsewhere.
pub fn hide_window(native_handle: isize) {
    #[cfg(windows)]
    windows::hide_window(native_handle);
    #[cfg(not(windows))]
    let _ = native_handle;
}
