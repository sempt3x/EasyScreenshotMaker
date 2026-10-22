//! Icon in the notification area (next to the clock) while the editor is
//! closed to it: left click opens the editor, right click shows a menu
//! with "Settings" and "Close".
//!
//! On Windows the icon belongs to a hidden window on its own thread with its
//! own message loop, so the context menu works independently of the UI
//! thread. Elsewhere there is no tray icon ([`TrayIcon::new`] returns `None`).

/// What the user did with the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Left click: show the editor again.
    Open,
    /// "Settings" in the context menu: show the settings window.
    Settings,
    /// "Close" in the context menu: quit the application.
    Quit,
    /// Windows is shutting down or the user logs off: the process ends
    /// soon. The tray thread holds the shutdown (up to a few seconds) until
    /// [`end_session_handled`] is called.
    EndSession,
}

/// Reports that [`TrayEvent::EndSession`] was handled (the shutdown goes on).
pub fn end_session_handled() {
    #[cfg(windows)]
    imp::END_SESSION_HANDLED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// The tray icon; hidden until [`TrayIcon::set_visible`]. Removed on drop.
pub struct TrayIcon {
    #[cfg(windows)]
    inner: imp::Tray,
}

impl TrayIcon {
    /// Creates the (hidden) icon. `render_icon` draws the icon as straight
    /// RGBA pixels at the given edge length; `on_event` is called on the
    /// tray thread.
    pub fn new(
        tooltip: &str,
        render_icon: impl FnOnce(u32) -> Option<Vec<u8>>,
        on_event: impl Fn(TrayEvent) + Send + 'static,
    ) -> Option<Self> {
        #[cfg(windows)]
        {
            imp::Tray::new(tooltip, render_icon, Box::new(on_event)).map(|inner| Self { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = (tooltip, render_icon, on_event);
            None
        }
    }

    /// Shows or removes the icon in the notification area (returns once done).
    pub fn set_visible(&self, visible: bool) {
        #[cfg(windows)]
        self.inner.set_visible(visible);
        #[cfg(not(windows))]
        let _ = visible;
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use windows::core::w;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
        DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
        PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SendMessageW,
        SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON, MF_STRING, MSG, SM_CXSMICON,
        TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP,
        WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_LBUTTONUP, WM_NULL, WM_QUERYENDSESSION,
        WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
    };

    use super::TrayEvent;

    /// The shell reports clicks on the icon with this message.
    const WM_TRAY: u32 = WM_APP + 1;
    /// Sent by [`Tray::set_visible`]; `wparam` 1 shows, 0 removes the icon.
    const WM_SET_VISIBLE: u32 = WM_APP + 2;
    /// Menu command ids of "Settings" and "Close".
    const CMD_SETTINGS: usize = 1;
    const CMD_CLOSE: usize = 2;
    /// How long the end of the Windows session waits for the app.
    const END_SESSION_TIMEOUT: Duration = Duration::from_secs(8);

    /// Set by [`super::end_session_handled`].
    pub static END_SESSION_HANDLED: AtomicBool = AtomicBool::new(false);

    /// State of the tray thread, used by its window procedure.
    struct State {
        icon: HICON,
        tooltip: Vec<u16>,
        on_event: Box<dyn Fn(TrayEvent) + Send>,
        visible: bool,
        /// Broadcast when Explorer (re)starts; the icon must be added again.
        taskbar_created: u32,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    pub struct Tray {
        hwnd: isize,
        thread: Option<JoinHandle<()>>,
    }

    impl Tray {
        pub fn new(
            tooltip: &str,
            render_icon: impl FnOnce(u32) -> Option<Vec<u8>>,
            on_event: Box<dyn Fn(TrayEvent) + Send>,
        ) -> Option<Self> {
            // SAFETY: no preconditions.
            let size = u32::try_from(unsafe { GetSystemMetrics(SM_CXSMICON) })
                .ok()
                .filter(|&s| s > 0)
                .unwrap_or(16);
            let rgba = render_icon(size)?;
            let tooltip: Vec<u16> = tooltip.encode_utf16().collect();
            let (tx, rx) = mpsc::channel();
            let thread = std::thread::Builder::new()
                .name("tray".into())
                .spawn(move || run(size, rgba, tooltip, on_event, tx))
                .ok()?;
            match rx.recv() {
                Ok(Some(hwnd)) => Some(Self {
                    hwnd,
                    thread: Some(thread),
                }),
                _ => {
                    let _ = thread.join();
                    None
                }
            }
        }

        pub fn set_visible(&self, visible: bool) {
            // SAFETY: the window lives until drop; SendMessage waits for the
            // tray thread, so the icon state is current when this returns.
            unsafe {
                SendMessageW(
                    hwnd(self.hwnd),
                    WM_SET_VISIBLE,
                    Some(WPARAM(usize::from(visible))),
                    None,
                )
            };
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            // SAFETY: the window belongs to the tray thread, which ends its
            // loop once the window is destroyed.
            let _ = unsafe { PostMessageW(Some(hwnd(self.hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn hwnd(handle: isize) -> HWND {
        HWND(handle as *mut c_void)
    }

    /// The tray thread: creates the window, reports it, pumps messages.
    fn run(
        size: u32,
        rgba: Vec<u8>,
        tooltip: Vec<u16>,
        on_event: Box<dyn Fn(TrayEvent) + Send>,
        created: mpsc::Sender<Option<isize>>,
    ) {
        let Some((window, icon)) = create(size, &rgba) else {
            let _ = created.send(None);
            return;
        };
        STATE.with_borrow_mut(|state| {
            *state = Some(State {
                icon,
                tooltip,
                on_event,
                visible: false,
                // SAFETY: plain registration of a named message.
                taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            })
        });
        let _ = created.send(Some(window.0 as isize));
        let mut msg = MSG::default();
        // SAFETY: standard message loop of this thread; ends with WM_QUIT.
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(state) = STATE.take() {
            // SAFETY: the icon was created by this thread and is no longer used.
            let _ = unsafe { DestroyIcon(state.icon) };
        }
    }

    /// The hidden window that receives the icon's messages, and the icon.
    fn create(size: u32, rgba: &[u8]) -> Option<(HWND, HICON)> {
        let side = i32::try_from(size).ok()?;
        if rgba.len() != (size * size * 4) as usize {
            return None;
        }
        // SAFETY: module handle of this executable.
        let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
        let class = w!("EasyScreenShotMaker tray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        // SAFETY: the class data is valid for the call; registering twice
        // fails harmlessly (the class then already exists).
        unsafe { RegisterClassW(&wc) };
        // A normal (never shown) top-level window rather than a message-only
        // one: the context menu needs it as foreground window to close when
        // the user clicks elsewhere.
        // SAFETY: the class was registered above.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                class,
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .ok()?;
        // 32-bit icon: BGRA color plane, all-zero AND mask (alpha decides).
        let bgra: Vec<u8> = rgba
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect();
        let mask = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
        // SAFETY: both planes have the size CreateIcon reads for these dimensions.
        let icon = unsafe {
            CreateIcon(
                Some(instance),
                side,
                side,
                1,
                32,
                mask.as_ptr(),
                bgra.as_ptr(),
            )
        };
        match icon {
            Ok(icon) => Some((window, icon)),
            Err(err) => {
                tracing::warn!("cannot create tray icon: {err}");
                // SAFETY: the window was created by this thread.
                let _ = unsafe { DestroyWindow(window) };
                None
            }
        }
    }

    /// Adds or removes the shell icon.
    fn notify(window: HWND, add: bool) {
        let data = STATE.with_borrow(|state| {
            let state = state.as_ref()?;
            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: window,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: state.icon,
                ..Default::default()
            };
            let len = state.tooltip.len().min(data.szTip.len() - 1);
            data.szTip[..len].copy_from_slice(&state.tooltip[..len]);
            Some(data)
        });
        let Some(data) = data else { return };
        // SAFETY: `data` is fully initialized and outlives the call.
        let ok = unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &data) };
        if add && !ok.as_bool() {
            tracing::warn!("cannot add the tray icon");
        }
    }

    fn set_visible(window: HWND, visible: bool) {
        let changed = STATE.with_borrow_mut(|state| {
            state
                .as_mut()
                .is_some_and(|s| std::mem::replace(&mut s.visible, visible) != visible)
        });
        if changed {
            notify(window, visible);
        }
    }

    fn emit(event: TrayEvent) {
        STATE.with_borrow(|state| {
            if let Some(state) = state {
                (state.on_event)(event);
            }
        });
    }

    /// The context menu at the pointer; the chosen entry, if any.
    fn context_menu(window: HWND) -> Option<TrayEvent> {
        // SAFETY: menu calls on a menu owned by this function; the window is
        // this thread's. The foreground window and the trailing WM_NULL make
        // the menu close when the user clicks elsewhere (documented quirk).
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return None;
            };
            let _ = AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("Settings"));
            let _ = AppendMenuW(menu, MF_STRING, CMD_CLOSE, w!("Close"));
            let mut pos = POINT::default();
            let _ = GetCursorPos(&mut pos);
            let _ = SetForegroundWindow(window);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pos.x,
                pos.y,
                None,
                window,
                None,
            );
            let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            match command.0 as usize {
                CMD_SETTINGS => Some(TrayEvent::Settings),
                CMD_CLOSE => Some(TrayEvent::Quit),
                _ => None,
            }
        }
    }

    unsafe extern "system" fn window_proc(
        window: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY => {
                // Default (version 0) callback: the mouse message is in lparam.
                match lparam.0 as u32 {
                    WM_LBUTTONUP => emit(TrayEvent::Open),
                    WM_RBUTTONUP => {
                        if let Some(event) = context_menu(window) {
                            emit(event);
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_QUERYENDSESSION => LRESULT(1),
            WM_ENDSESSION if wparam.0 != 0 => {
                END_SESSION_HANDLED.store(false, Ordering::SeqCst);
                emit(TrayEvent::EndSession);
                let deadline = Instant::now() + END_SESSION_TIMEOUT;
                while !END_SESSION_HANDLED.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                LRESULT(0)
            }
            WM_SET_VISIBLE => {
                set_visible(window, wparam.0 != 0);
                LRESULT(0)
            }
            WM_DESTROY => {
                set_visible(window, false);
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => {
                let restart = STATE.with_borrow(|state| {
                    state
                        .as_ref()
                        .is_some_and(|s| s.visible && s.taskbar_created == msg)
                });
                if restart {
                    notify(window, true);
                    return LRESULT(0);
                }
                // SAFETY: default handling with the original arguments.
                unsafe { DefWindowProcW(window, msg, wparam, lparam) }
            }
        }
    }
}
