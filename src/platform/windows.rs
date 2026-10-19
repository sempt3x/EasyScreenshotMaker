//! Win32 implementations.
//!
//! Coordinates are physical pixels because the process is per-monitor DPI
//! aware (winit enables this at startup).

use std::ffi::c_void;

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmFlush, DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAK,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, ReleaseCapture, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SW_HIDE,
};

use super::{Activation, WindowInfo};
use crate::geometry::IRect;

pub fn bring_to_foreground(hwnd: isize) -> Activation {
    let hwnd = HWND(hwnd as *mut c_void);
    let is_foreground = || unsafe { GetForegroundWindow() } == hwnd;
    if is_foreground() {
        focus(hwnd);
        return Activation::Already;
    }
    // SAFETY (all calls below): plain window-manager calls on a window
    // handle; failures are detected by re-checking the foreground window.
    if unsafe { SetForegroundWindow(hwnd) }.as_bool() && is_foreground() {
        focus(hwnd);
        return Activation::Direct;
    }

    // Sharing the foreground thread's input state lets this thread activate
    // windows as if it had received the last input.
    let foreground = unsafe { GetForegroundWindow() };
    let foreground_thread = unsafe { GetWindowThreadProcessId(foreground, None) };
    let this_thread = unsafe { GetCurrentThreadId() };
    // Thread 0: no foreground window to attach to. Attaching a thread to
    // itself fails, and our own thread needs no workaround anyway.
    if foreground_thread != 0 && foreground_thread != this_thread {
        let attached = unsafe { AttachThreadInput(this_thread, foreground_thread, true) }.as_bool();
        let _ = unsafe { BringWindowToTop(hwnd) };
        let _ = unsafe { SetForegroundWindow(hwnd) };
        focus(hwnd);
        if attached {
            let _ = unsafe { AttachThreadInput(this_thread, foreground_thread, false) };
        }
        if is_foreground() {
            return Activation::AttachedInput;
        }
    }

    // Last resort: a synthetic Alt press makes this process the receiver of
    // the last input event, which lifts the foreground lock. Side effect: the
    // previously active app may see a lone Alt (menu bar highlight).
    send_alt_tap();
    if unsafe { SetForegroundWindow(hwnd) }.as_bool() && is_foreground() {
        focus(hwnd);
        return Activation::AltKey;
    }
    Activation::Failed
}

/// Gives keyboard focus to `hwnd` (a window of this thread).
fn focus(hwnd: HWND) {
    // SAFETY: plain call on a window handle; failure leaves focus unchanged.
    let _ = unsafe { SetFocus(Some(hwnd)) };
}

fn send_alt_tap() {
    // SAFETY: plain key code mapping.
    let scan = unsafe { MapVirtualKeyW(u32::from(VK_MENU.0), MAPVK_VK_TO_VSC) } as u16;
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_MENU,
                wScan: scan,
                dwFlags: if up {
                    KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_EXTENDEDKEY
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: the slice holds initialized INPUT structures of the given size.
    unsafe { SendInput(&[key(false), key(true)], size_of::<INPUT>() as i32) };
}

pub fn foreground_handle() -> Option<isize> {
    // SAFETY: no arguments; returns a null handle if there is no foreground window.
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(hwnd.0 as isize)
}

pub fn is_on_screen(hwnd: isize) -> bool {
    let hwnd = HWND(hwnd as *mut c_void);
    // SAFETY: state queries on a window handle.
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

pub fn release_mouse_capture() {
    // SAFETY: no arguments; fails harmlessly if this thread holds no capture.
    let _ = unsafe { ReleaseCapture() };
}

pub fn foreground_window() -> Option<WindowInfo> {
    // SAFETY: no arguments; returns a null handle if there is no foreground window.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }
    // SAFETY: `hwnd` is a window handle; the call only queries its state.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    Some(WindowInfo {
        title: window_title(hwnd),
        rect: frame_bounds(hwnd)?,
    })
}

pub fn disable_window_transitions(hwnd: isize) {
    set_bool_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, true);
}

pub fn set_cloaked(hwnd: isize, cloaked: bool) {
    set_bool_attribute(hwnd, DWMWA_CLOAK, cloaked);
}

pub fn wait_for_compositor() {
    // SAFETY: no arguments. Fails only if composition is off, in which case
    // window changes are on screen immediately anyway.
    let _ = unsafe { DwmFlush() };
}

pub fn virtual_screen() -> Option<IRect> {
    // SAFETY: plain metric queries.
    let (x, y, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let rect = IRect::new(
        x,
        y,
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
    );
    (!rect.is_empty()).then_some(rect)
}

pub fn monitors() -> Vec<IRect> {
    unsafe extern "system" fn collect(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec passed below, alive for the whole
        // enumeration; `rect` points to the monitor's rectangle.
        let (monitors, r) = unsafe { (&mut *(data.0 as *mut Vec<IRect>), *rect) };
        monitors.push(IRect::new(
            r.left,
            r.top,
            r.right.abs_diff(r.left),
            r.bottom.abs_diff(r.top),
        ));
        BOOL::from(true)
    }
    let mut monitors = Vec::new();
    // SAFETY: the callback only runs during this call, while `monitors` lives.
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&raw mut monitors as isize),
        )
    };
    if !ok.as_bool() {
        monitors.clear();
    }
    monitors
}

fn set_bool_attribute(hwnd: isize, attribute: DWMWINDOWATTRIBUTE, value: bool) {
    let hwnd = HWND(hwnd as *mut c_void);
    let value = BOOL::from(value);
    // SAFETY: the value pointer refers to a live BOOL and the size matches it.
    // Failure only means the window keeps its default behavior.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute,
            (&raw const value).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        )
    };
}

/// Visible window bounds. `GetWindowRect` includes the invisible resize
/// border (~7 px) on Windows 10/11, so prefer DWM's extended frame bounds.
fn frame_bounds(hwnd: HWND) -> Option<IRect> {
    let mut rect = RECT::default();
    // SAFETY: the out pointer refers to a live RECT and the size matches it.
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() {
        // SAFETY: the out pointer refers to a live RECT.
        unsafe { GetWindowRect(hwnd, &raw mut rect) }.ok()?;
    }
    let width = u32::try_from(rect.right - rect.left).ok()?;
    let height = u32::try_from(rect.bottom - rect.top).ok()?;
    Some(IRect::new(rect.left, rect.top, width, height))
}

fn window_title(hwnd: HWND) -> String {
    // SAFETY: queries the title length of a window handle.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    let Ok(len) = usize::try_from(len) else {
        return String::new();
    };
    // +1: GetWindowTextW always writes a terminating NUL and would truncate
    // the last character without room for it.
    let mut buffer = vec![0u16; len + 1];
    // SAFETY: the buffer is valid for writes of its full length.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    let copied = usize::try_from(copied).unwrap_or(0).min(len);
    String::from_utf16_lossy(&buffer[..copied])
}

/// Finds a top-level window of the calling thread by its exact title. Only
/// this thread's windows are asked for their title: `GetWindowTextW` sends
/// a message, which blocks on windows of threads that do not pump messages.
pub fn find_thread_window(title: &str) -> Option<isize> {
    struct Search {
        title: Vec<u16>,
        thread: u32,
        found: Option<isize>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `Search` passed to EnumWindows below, alive for the call.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        // SAFETY: plain query on a window handle from EnumWindows.
        if unsafe { GetWindowThreadProcessId(hwnd, None) } != search.thread {
            return BOOL(1);
        }
        let mut buffer = [0u16; 256];
        // SAFETY: the buffer outlives the call.
        let len = usize::try_from(unsafe { GetWindowTextW(hwnd, &mut buffer) }).unwrap_or(0);
        if buffer[..len] == search.title[..] {
            search.found = Some(hwnd.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut search = Search {
        title: title.encode_utf16().collect(),
        // SAFETY: no preconditions.
        thread: unsafe { GetCurrentThreadId() },
        found: None,
    };
    // SAFETY: the callback only uses `search`, which outlives the call. The
    // "error" when the callback stops early is expected.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    search.found
}

/// Moves and sizes a window to `rect` (physical pixels) on top of all
/// other windows, without activating it.
pub fn place_topmost(hwnd: isize, rect: IRect) {
    // SAFETY: plain window call; a stale handle only makes it fail.
    let result = unsafe {
        SetWindowPos(
            HWND(hwnd as *mut c_void),
            Some(HWND_TOPMOST),
            rect.x,
            rect.y,
            i32::try_from(rect.width).unwrap_or(i32::MAX),
            i32::try_from(rect.height).unwrap_or(i32::MAX),
            SWP_NOACTIVATE,
        )
    };
    if let Err(err) = result {
        tracing::warn!("cannot place window: {err}");
    }
}

/// Hides a window right away (`ShowWindow(SW_HIDE)`).
pub fn hide_window(hwnd: isize) {
    // SAFETY: plain window call; the return value is the previous visibility.
    let _ = unsafe { ShowWindow(HWND(hwnd as *mut c_void), SW_HIDE) };
}
