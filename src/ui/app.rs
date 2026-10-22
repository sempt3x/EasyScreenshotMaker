//! Application controller: owns the windows and the open documents (one
//! per tab), and routes UI input, background work results and OS events
//! to the active one.
//!
//! The eframe root viewport is an invisible host window (1×1, cloaked, not
//! in the taskbar). eframe treats it as visible, so the app keeps running at
//! full speed while the editor is hidden (eframe throttles hidden root
//! windows to one pass per 100 ms). The editor and the region overlay are
//! child viewports that can be shown and hidden freely.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{
    self, CursorIcon, Pos2, TextureHandle, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
};
use image::RgbaImage;

use super::canvas::{CanvasCache, Geometry, ViewRequest};
use super::drag::{self, Payload, TabDrag, TabStrip};
use super::icons::{self, Icons};
use super::layers::{LayerEvent, LayerMenuAction, PanelState};
use super::new_image;
use super::options::{self, OptionChange};
use super::overlay::{FrozenDesktop, FrozenPixels, RegionOverlay};
use super::patches::Patches;
use super::session::{self, TabSnapshot};
use super::settings_window::{Outcome, SettingsDialog};
use super::tabs::{self, Tab, Tabs};
use super::textures::{self, TiledImage};
use super::theme;
use super::zoom;
use crate::capture::{CaptureClock, CaptureError, CaptureMode, CapturedImage, Capturer};
use crate::editor::geom::Point;
use crate::editor::{
    Color, Document, DocumentSource, DragOut, Editor, Font, ImageTransform, Key, LayerClick,
    LayerMove, Modifiers, ObfuscateMode, PackedImage, PipetteTarget, ShapeId, ShapeKind, Style,
    ToolDefaults, ToolKind, TEXT_PADDING,
};
use crate::export;
use crate::import::{self, ClipboardImage};
use crate::keymap::{self, Chord, Command, KeyCode, Keymap};
use crate::platform;
use crate::platform::autostart;
use crate::platform::hotkeys::{self, Hotkeys, Trigger};
use crate::platform::tray::{self, TrayEvent, TrayIcon};
use crate::psd_file::{self, OpenedPsd, PsdContent};
use crate::render::{self, FontMeasure};
use crate::settings::{Settings, Theme};

/// Shown before saving a PSD with blur/pixelate areas.
const PSD_OBFUSCATION_WARNING: &str =
    "This PSD contains the original unblurred image so it stays editable. Use PNG/JPG export to share images safely.";
/// Buttons of the PSD dialogs.
const SAVE_PSD: &str = "Save PSD";
const APP_SHAPES: &str = "App shapes";
/// Buttons of the dialog before closing a tab with unsaved changes.
const SAVE: &str = "Save";
const DISCARD: &str = "Discard";
const CANCEL: &str = "Cancel";

/// Hovering a tab this long while dragging content shows it (to drop onto its canvas).
const DRAG_HOVER: Duration = Duration::from_millis(500);
/// How long a short feedback message stays in the status bar.
const FLASH: Duration = Duration::from_secs(2);
/// The start-up card closes by itself after this time.
const SPLASH: Duration = Duration::from_secs(6);
/// A tab this long in the background gives up its raw pixels and textures
/// (keeping its image compressed); while the editor is in the tray, every
/// tab does so at once.
const PACK_DELAY: Duration = Duration::from_secs(3);
/// Canvas overlay text while content from another tab can be dropped.
pub const DROP_LAYER_TEXT: &str = "Drop to insert as a new layer";
/// Canvas overlay text while a file is dragged over the window.
pub const DROP_FILE_TEXT: &str = "Drop image to open";

/// Window titles; they also find the native windows.
pub const EDITOR_TITLE: &str = "EasyScreenShotMaker";
pub const HOST_TITLE: &str = "EasyScreenShotMaker host";
const SETTINGS_TITLE: &str = "EasyScreenShotMaker Settings";
/// Width of the separate settings window (the content plus margins).
const SETTINGS_WIDTH: f32 = 616.0;

/// Work for the UI thread, sent from workers and OS callbacks.
type Task = Box<dyn FnOnce(&mut App) + Send>;

/// Sends tasks to the UI thread and wakes it up.
#[derive(Clone)]
pub struct UiSender {
    tx: Sender<Task>,
    ctx: egui::Context,
}

impl UiSender {
    /// Runs `task` on the UI thread soon (ignored if the app is quitting).
    pub fn send(&self, task: impl FnOnce(&mut App) + Send + 'static) {
        if self.tx.send(Box::new(task)).is_ok() {
            self.ctx.request_repaint_of(ViewportId::ROOT);
        }
    }
}

/// A document plus its textures, prepared off the UI thread.
pub struct PreparedDocument {
    document: Document,
    image: TiledImage,
}

impl PreparedDocument {
    /// Uploads the document image (can run on any thread).
    pub fn new(ctx: &egui::Context, document: Document) -> Self {
        let image = TiledImage::new(ctx, "document", document.image(), textures::PIXELATED);
        Self { document, image }
    }
}

/// Result of the background part of a capture.
enum CaptureOutcome {
    /// Finished screenshot, ready to open in the editor.
    Document(PreparedDocument),
    /// Frozen desktop for the region overlay.
    Frozen(FrozenDesktop),
}

/// The status bar message.
#[derive(Default)]
pub struct Status {
    pub message: String,
    pub error: bool,
    /// A short feedback message is shown until then; afterwards the
    /// message (and error flag) before it come back.
    flash: Option<(Instant, String, bool)>,
}

/// The "New image" card.
pub struct NewImageDialog {
    pub width: String,
    pub height: String,
    /// Why the last entry was rejected (empty: no error).
    pub error: String,
    /// The width field still has to take the focus.
    pub focus: bool,
}

/// The About card: closes by itself at `auto_close` (start-up splash).
pub struct About {
    pub auto_close: Option<Instant>,
}

/// The inline text editor over a text shape or speech bubble.
pub struct TextEditor {
    pub shape: ShapeId,
    pub text: String,
    /// The text field still has to take the focus (caret at the end).
    pub focus: bool,
}

/// Tab id and history revision: changes with every edit.
type DocState = (u64, u64);

/// Answer to "Save the changes before closing?".
enum CloseChoice {
    Save,
    Discard,
    Cancel,
}

/// What a background rotate/flip does with the history.
#[derive(Debug, Clone, Copy)]
enum ImageStep {
    /// A new rotate/flip.
    Apply(ImageTransform),
    /// Undo of a rotate/flip step.
    Undo,
    /// Redo of a rotate/flip step.
    Redo,
}

/// Application state living on the UI thread.
pub struct App {
    pub(super) ctx: egui::Context,
    sender: UiSender,
    tasks: Receiver<Task>,
    /// The open documents, one per tab, each with its editing state
    /// (history, selection), canvas cache, view and file.
    pub(super) tabs: Tabs,
    /// Obfuscation patches of all tabs (one background worker).
    pub(super) patches: Patches,
    /// Number of the last "Screenshot n" / "Untitled n" tab.
    screenshot_number: u32,
    untitled_number: u32,
    /// Persisted user settings (layers panel, Blur/Pixelate defaults).
    settings: Settings,
    pub(super) icons: Icons,
    /// The tool selected in the palette (the active tab follows it).
    pub(super) tool: ToolKind,
    pub(super) status: Status,
    pub(super) layers_panel: PanelState,
    pub(super) layers_visible: bool,
    pub(super) layers_width: f32,
    pub(super) about: Option<About>,
    pub(super) new_image: Option<NewImageDialog>,
    /// The open settings window.
    pub(super) settings_dialog: Option<SettingsDialog>,
    /// The size last entered in the "New image" card.
    new_image_size: (String, String),
    /// Installed font families (for the options bar), once scanned.
    pub(super) font_families: Vec<String>,
    /// Families registered with egui for the inline text editor.
    edit_fonts: HashSet<String>,
    pub(super) text_edit: Option<TextEditor>,
    /// Content being dragged onto another tab, and its preview.
    pub(super) tab_drag: Option<TabDrag>,
    pub(super) drag_preview: Option<TextureHandle>,
    /// Where the tabs are this frame (drag hit-testing).
    pub(super) tab_strip: TabStrip,
    /// Scroll offset of the tab bar.
    pub(super) tab_offset: f32,
    /// A tab hovered during a drag since then (it is shown after [`DRAG_HOVER`]).
    drag_hover_since: Option<(usize, Instant)>,
    /// The left button is held on the canvas (a drag may leave it for the tab bar).
    pub(super) canvas_pressed: bool,
    /// Where the pointer was last seen over the window (a release outside
    /// it ends the gesture there).
    pub(super) canvas_last_pointer: Option<Pos2>,
    /// A drag onto another tab was cancelled (Esc): none starts again
    /// until the button is released.
    drag_blocked: bool,
    /// Something can be dropped on the canvas: the overlay text.
    pub(super) drop_hover: Option<&'static str>,
    /// The canvas as last drawn.
    pub(super) canvas_geometry: Option<Geometry>,
    /// Middle-button panning: where it started and the view then.
    pub(super) panning: Option<(Pos2, super::canvas::View)>,
    pub(super) canvas_cursor: CursorIcon,
    /// Screen capture backend, kept warm for the app's lifetime.
    capturer: Arc<Capturer>,
    /// A capture is in progress; further triggers are ignored.
    capture_busy: bool,
    /// Whether the editor was on screen when the current capture started.
    restore_editor: bool,
    /// The region selection overlay (hidden between captures).
    pub(super) overlay: RegionOverlay,
    /// Registered global hotkeys (kept alive for the app's lifetime).
    hotkeys: Option<Hotkeys>,
    /// A rotate/flip is being computed on a worker thread.
    transform_busy: bool,
    /// Pipette: the flattened document it samples (what Save produces),
    /// with the tab and history revision it shows.
    pipette_image: Option<(DocState, Arc<RgbaImage>)>,
    /// Pipette: the color under the pointer (shown next to the cursor).
    pub(super) pipette_hover: Option<Color>,
    /// Pipette: the last picked color (codes to copy in the options bar).
    pub(super) pipette_picked: Option<Color>,
    /// The PSD warning (blur/pixelate) was confirmed for this tab and file.
    psd_warning_confirmed: Option<(u64, PathBuf)>,
    /// The editor window is shown (it is hidden during captures and while
    /// closed to the tray).
    pub(super) editor_visible: bool,
    /// Icon in the notification area, shown while the editor is closed to
    /// it (`None` where unsupported).
    tray: Option<TrayIcon>,
    /// The editor was closed to the tray icon.
    in_tray: bool,
    editor_hwnd: Option<isize>,
    host_hwnd: Option<isize>,
    /// Bring the editor to the front then (after it was shown again).
    focus_editor_at: Option<Instant>,
    /// The settings window is a window of its own (opened from the tray
    /// icon while the editor is hidden) instead of a modal in the editor.
    pub(super) settings_alone: bool,
    settings_hwnd: Option<isize>,
    /// Bring the separate settings window to the front.
    focus_settings: bool,
    /// The window icon (the capture icon in the accent color), made once.
    window_icon: Option<Arc<egui::IconData>>,
}

impl App {
    /// Creates the application state, registers the hotkeys and starts the
    /// capture backend's warm-up. Called by eframe once its window exists.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_file: Option<PathBuf>,
        start_in_tray: bool,
        recovered: bool,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        if let Some(render_state) = &cc.wgpu_render_state {
            super::gpu::watch(&render_state.device);
        }
        theme::apply(&ctx);
        let (tx, tasks) = channel();
        let sender = UiSender {
            tx,
            ctx: ctx.clone(),
        };
        let settings = Settings::load();
        keymap::set_active(Keymap::new(settings.shortcuts.clone()));
        ctx.set_theme(theme_preference(settings.theme));
        let show_splash = settings.show_splash;
        let (width, height) = new_image::DEFAULT_SIZE;
        let mut app = Self {
            patches: Patches::new(ctx.clone()),
            ctx,
            sender,
            tasks,
            tabs: Tabs::default(),
            screenshot_number: 0,
            untitled_number: 0,
            layers_visible: settings.layers_visible,
            layers_width: settings.layers_width,
            settings,
            icons: Icons::default(),
            tool: ToolKind::Select,
            status: Status {
                message: "Ready".into(),
                ..Status::default()
            },
            layers_panel: PanelState::default(),
            // Start-up card (not on later captures).
            about: show_splash.then(|| About {
                auto_close: Some(Instant::now() + SPLASH),
            }),
            new_image: None,
            settings_dialog: None,
            new_image_size: (width.to_string(), height.to_string()),
            font_families: Vec::new(),
            edit_fonts: HashSet::new(),
            text_edit: None,
            tab_drag: None,
            drag_preview: None,
            tab_strip: TabStrip::default(),
            tab_offset: 0.0,
            drag_hover_since: None,
            canvas_pressed: false,
            canvas_last_pointer: None,
            drag_blocked: false,
            drop_hover: None,
            canvas_geometry: None,
            panning: None,
            canvas_cursor: CursorIcon::Default,
            capturer: Arc::new(Capturer::new()),
            capture_busy: false,
            restore_editor: false,
            overlay: RegionOverlay::default(),
            hotkeys: None,
            transform_busy: false,
            pipette_image: None,
            pipette_hover: None,
            pipette_picked: None,
            psd_warning_confirmed: None,
            editor_visible: true,
            tray: None,
            in_tray: false,
            editor_hwnd: None,
            host_hwnd: None,
            focus_editor_at: None,
            settings_alone: false,
            settings_hwnd: None,
            focus_settings: false,
            window_icon: icons::window_icon(64, theme::ACCENT).map(Arc::new),
        };
        app.warm_up_capture();
        app.register_hotkeys();
        app.create_tray();
        if start_in_tray {
            if let Some(tray) = &app.tray {
                tray.set_visible(true);
                app.editor_visible = false;
                app.in_tray = true;
                app.about = None;
            }
        }
        if recovered {
            tracing::info!("started again after the graphics device was lost");
        }
        if app.settings.restore_tabs || recovered {
            app.restore_session();
        }
        if let Some(path) = initial_file {
            app.load_path(path);
        }
        app
    }

    /// Runs `work` on a background thread and then `done` on the UI thread.
    pub fn spawn_worker<T: Send + 'static>(
        &self,
        name: &str,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        self.spawn_worker_with_recovery(name, work, done, |_| {});
    }

    /// Like [`Self::spawn_worker`], but if `work` panics or the thread
    /// cannot be started, `recover` runs on the UI thread instead of `done`
    /// (to reset busy flags and the like). The panic itself is logged by
    /// the panic hook.
    pub fn spawn_worker_with_recovery<T: Send + 'static>(
        &self,
        name: &str,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
        recover: impl FnOnce(&mut App) + Send + 'static,
    ) {
        // Shared so it can still be called here if the thread never starts.
        let recover = Arc::new(Mutex::new(Some(recover)));
        let take_recover = |recover: &Mutex<Option<_>>| {
            recover
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        };
        let worker_recover = recover.clone();
        let task = name.to_owned();
        let sender = self.sender.clone();
        let spawned = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
                sender.send(move |app| match result {
                    Ok(result) => done(app, result),
                    Err(_) => {
                        app.set_error(format!("Background task \"{task}\" failed unexpectedly"));
                        if let Some(recover) = take_recover(&worker_recover) {
                            recover(app);
                        }
                    }
                });
            });
        if let Err(err) = spawned {
            let message = format!("Could not start background task: {err}");
            let sender = self.sender.clone();
            if let Some(recover) = take_recover(&recover) {
                sender.send(move |app| {
                    app.set_error(message);
                    recover(app);
                });
            }
        }
    }

    /// Prepares everything a capture needs ahead of time, so the first
    /// hotkey press is as fast as later ones: the capture backend and the
    /// fonts (on a worker thread). The overlay window is created hidden
    /// with the first frame.
    fn warm_up_capture(&self) {
        let capturer = self.capturer.clone();
        let sender = self.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("capture-warm-up".into())
            .spawn(move || {
                capturer.warm_up();
                // Text tools then start without scanning the system fonts.
                render::warm_up_fonts();
                let families = render::font_families();
                sender.send(move |app| app.font_families = families);
            });
        if let Err(err) = spawned {
            tracing::warn!("cannot warm up capture backend: {err}");
        }
    }

    /// Registers the global capture hotkeys and reports the outcome in the status bar.
    fn register_hotkeys(&mut self) {
        let sender = self.sender.clone();
        let result = hotkeys::register(keymap::active().global(), move |trigger| {
            // Started right away, so the latency includes the way to the UI thread.
            let clock = CaptureClock::start();
            sender.send(move |app| match trigger {
                Trigger::Capture(mode) => app.capture_hotkey(mode, clock),
                Trigger::CancelOverlay => app.overlay.cancel_from_hotkey(),
            });
        });
        match result {
            Ok(hotkeys) => {
                self.hotkeys = Some(hotkeys);
                self.report_hotkeys();
            }
            Err(err) => {
                tracing::warn!("global hotkeys unavailable: {err}");
                self.set_error(format!("Global hotkeys unavailable: {err}"));
            }
        }
    }

    /// Creates the (hidden) tray icon: a left click opens the editor, its
    /// menu opens the settings or quits the app.
    fn create_tray(&mut self) {
        let sender = self.sender.clone();
        self.tray = TrayIcon::new(
            EDITOR_TITLE,
            |size| icons::window_icon(size, theme::ACCENT).map(|icon| icon.rgba),
            move |event| {
                sender.send(move |app| match event {
                    TrayEvent::Open => app.present_editor(),
                    TrayEvent::Settings => app.settings_from_tray(),
                    TrayEvent::Quit => app.quit(),
                    TrayEvent::EndSession => {
                        app.save_session();
                        tray::end_session_handled();
                    }
                });
            },
        );
        if self.tray.is_none() {
            tracing::warn!("no tray icon: closing the editor quits the app");
        }
    }

    /// The editor's close button: the window leaves the screen and the
    /// taskbar, the app keeps running behind the tray icon. Without a tray
    /// icon it quits.
    fn close_to_tray(&mut self) {
        let (Some(tray), Some(hwnd)) = (&self.tray, self.editor_hwnd) else {
            self.quit();
            return;
        };
        if self.capture_busy || !self.editor_visible {
            return;
        }
        tray.set_visible(true);
        platform::hide_window(hwnd);
        self.editor_visible = false;
        self.in_tray = true;
        // A frame to pack the tabs (see `pack_background_tabs`).
        self.ctx.request_repaint_of(ViewportId::ROOT);
        // The app may not be quit through the menu (shutdown, crash).
        if self.settings.restore_tabs {
            let (tabs, active) = self.session_snapshot();
            self.spawn_worker(
                "save-session",
                move || session::save(&tabs, active),
                |_, ()| {},
            );
        }
    }

    /// Quits the application ("Close" in the tray menu).
    fn quit(&mut self) {
        if let Some(tray) = &self.tray {
            tray.set_visible(false);
        }
        self.save_session();
        self.ctx
            .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
    }

    /// The open tabs as they are to be restored at the next start.
    fn session_snapshot(&self) -> (Vec<TabSnapshot>, Option<usize>) {
        let tabs = self
            .tabs
            .iter()
            .map(|tab| TabSnapshot {
                document: tab.editor.document().clone(),
                title: tab.title.clone(),
                save_path: tab.save_path.clone(),
                modified: tab.is_modified(),
            })
            .collect();
        (tabs, self.tabs.active_index())
    }

    /// Saves the open tabs for the next start (or forgets the saved ones
    /// if that is switched off). Blocks until written.
    fn save_session(&self) {
        if self.settings.restore_tabs {
            let (tabs, active) = self.session_snapshot();
            session::save(&tabs, active);
        } else {
            session::clear();
        }
    }

    /// Opens the tabs saved at the last quit (in the background).
    fn restore_session(&mut self) {
        let ctx = self.ctx.clone();
        let restore_tabs = self.settings.restore_tabs;
        self.spawn_worker(
            "restore-session",
            move || {
                let (tabs, active) = session::load();
                // Saved only for the restart after a lost graphics device.
                if !restore_tabs {
                    session::clear();
                }
                let tabs: Vec<_> = tabs
                    .into_iter()
                    .map(|t| {
                        let prepared = PreparedDocument::new(&ctx, t.document);
                        (prepared, t.title, t.save_path, t.modified)
                    })
                    .collect();
                (tabs, active)
            },
            |app, (tabs, active)| app.open_restored(tabs, active),
        );
    }

    /// Second half of [`Self::restore_session`]: the tabs, in their order.
    #[allow(clippy::type_complexity)]
    fn open_restored(
        &mut self,
        tabs: Vec<(PreparedDocument, String, Option<PathBuf>, bool)>,
        active: Option<usize>,
    ) {
        if tabs.is_empty() {
            return;
        }
        let count = tabs.len();
        let first = self.tabs.len();
        for (prepared, title, save_path, modified) in tabs {
            self.open_document(prepared);
            for (prefix, counter) in [
                ("Screenshot ", &mut self.screenshot_number),
                ("Untitled ", &mut self.untitled_number),
            ] {
                if let Some(n) = session::title_number(&title, prefix) {
                    *counter = (*counter).max(n);
                }
            }
            if let Some(tab) = self.tabs.active_mut() {
                tab.title = title;
                tab.save_path = save_path;
                if modified {
                    tab.mark_modified();
                }
            }
        }
        if let Some(index) = active {
            self.activate_tab(first + index);
        }
        self.set_status(format!(
            "Reopened {count} image{} from the last session",
            if count == 1 { "" } else { "s" }
        ));
    }

    /// Lets tabs in the background give up their raw pixels and textures:
    /// their image is compressed on a worker first, then the pixels are
    /// released (unpacked again when the tab is shown, see [`Tab::shown_image`]).
    fn pack_background_tabs(&mut self) {
        let now = Instant::now();
        let active = self.tabs.active_index();
        let in_tray = self.in_tray;
        let mut jobs = Vec::new();
        let mut next_check: Option<Instant> = None;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if !in_tray && Some(index) == active {
                tab.background_since = None;
                continue;
            }
            let since = *tab.background_since.get_or_insert(now);
            if !in_tray && now < since + PACK_DELAY {
                let at = since + PACK_DELAY;
                next_check = Some(next_check.map_or(at, |t| t.min(at)));
                continue;
            }
            tab.image = None;
            if tab.packing || !tab.editor.document().has_pixels() {
                continue;
            }
            if !tab.editor.release_image_pixels() {
                if let Some((revision, pixels)) = tab.editor.document().image_to_pack() {
                    tab.packing = true;
                    jobs.push((tab.id, revision, pixels));
                }
            }
        }
        if let Some(at) = next_check {
            self.ctx.request_repaint_after(at - now);
        }
        for (tab_id, revision, pixels) in jobs {
            self.spawn_worker_with_recovery(
                "pack-image",
                move || {
                    let start = Instant::now();
                    let packed = PackedImage::new(&pixels);
                    tracing::info!(
                        "packed {}x{} tab image: {:.1} MB -> {:.1} MB in {:.1} ms",
                        pixels.width(),
                        pixels.height(),
                        pixels.as_raw().len() as f64 / 1e6,
                        packed.compressed_size() as f64 / 1e6,
                        start.elapsed().as_secs_f64() * 1000.0
                    );
                    packed
                },
                move |app, packed| {
                    if let Some(tab) = app.tabs.by_id_mut(tab_id) {
                        tab.packing = false;
                        tab.editor.set_packed_image(revision, packed);
                    }
                    // The next frame releases the pixels (if still in the background).
                    app.ctx.request_repaint_of(ViewportId::ROOT);
                },
                move |app| {
                    if let Some(tab) = app.tabs.by_id_mut(tab_id) {
                        tab.packing = false;
                    }
                },
            );
        }
    }

    /// Shows in the status bar which capture hotkeys work.
    fn report_hotkeys(&mut self) {
        let Some(hotkeys) = &self.hotkeys else {
            return;
        };
        tracing::info!("hotkeys registered: {}", hotkeys.registered.join(", "));
        for (label, err) in &hotkeys.failed {
            tracing::warn!("hotkey {label} unavailable: {err}");
        }
        let failed: Vec<String> = hotkeys
            .failed
            .iter()
            .map(|(label, err)| match err {
                global_hotkey::Error::AlreadyRegistered(_) => {
                    format!("{label} (used by another app)")
                }
                other => format!("{label} ({other})"),
            })
            .collect();
        let registered = if hotkeys.registered.is_empty() {
            "none".to_string()
        } else {
            hotkeys.registered.join(", ")
        };
        if failed.is_empty() {
            self.set_status(format!("Ready – hotkeys: {registered}"));
        } else {
            self.set_error(format!("Hotkeys unavailable: {}", failed.join(", ")));
        }
    }

    /// A capture hotkey was pressed. While the settings window records a
    /// shortcut, the keys are the new shortcut instead (the OS hands
    /// registered hotkeys to us, not to the focused window).
    fn capture_hotkey(&mut self, mode: CaptureMode, clock: CaptureClock) {
        if let Some(dialog) = self
            .settings_dialog
            .as_mut()
            .filter(|d| d.recording.is_some())
        {
            let command = match mode {
                CaptureMode::Region => Command::CaptureRegion,
                CaptureMode::FullScreen => Command::CaptureScreen,
                CaptureMode::ActiveWindow => Command::CaptureWindow,
            };
            dialog.key_recorded(keymap::active().shortcut(command));
            self.ctx.request_repaint();
            return;
        }
        self.start_capture(mode, clock);
    }

    // ----------------------------------------------------------------------
    // Settings window.

    fn show_settings(&mut self) {
        // Already open in a window of its own: bring that to the front.
        if self.settings_alone {
            self.focus_settings = true;
            self.ctx.request_repaint_of(ViewportId::ROOT);
            return;
        }
        self.about = None;
        self.new_image = None;
        self.settings_dialog = Some(SettingsDialog::new(&self.settings, self.layers_visible));
    }

    /// "Settings" in the tray menu: with the editor on screen the usual
    /// modal there, otherwise only the settings window, on its own.
    fn settings_from_tray(&mut self) {
        if self.editor_visible {
            self.present_editor();
            self.show_settings();
            return;
        }
        if self.capture_busy {
            return;
        }
        if !self.settings_alone {
            self.settings_dialog = Some(SettingsDialog::new(&self.settings, self.layers_visible));
            self.settings_alone = true;
            self.settings_hwnd = None;
        }
        self.focus_settings = true;
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// Draws the settings modal in the editor and applies it when closed with OK.
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if self.settings_alone {
            return;
        }
        let Some(dialog) = self.settings_dialog.as_mut() else {
            return;
        };
        let outcome = dialog.show(ctx, &mut self.icons);
        self.settings_closed(outcome);
    }

    /// The settings in a window of their own (see [`Self::settings_from_tray`]).
    fn settings_viewport(&mut self, ctx: &egui::Context) {
        if !self.settings_alone {
            return;
        }
        let builder = ViewportBuilder::default()
            .with_title(SETTINGS_TITLE)
            .with_inner_size([SETTINGS_WIDTH, 520.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_minimize_button(false);
        let builder = match &self.window_icon {
            Some(icon) => builder.with_icon(icon.clone()),
            None => builder,
        };
        ctx.show_viewport_immediate(settings_id(), builder, |ui, _| {
            if self.settings_hwnd.is_none() {
                self.settings_hwnd = platform::find_thread_window(SETTINGS_TITLE);
            }
            if self.focus_settings {
                match self.settings_hwnd {
                    Some(hwnd) => {
                        self.focus_settings = false;
                        platform::bring_to_foreground(hwnd);
                    }
                    None => ui.ctx().request_repaint(),
                }
            }
            if self
                .settings_dialog
                .as_ref()
                .is_some_and(|d| d.recording.is_some())
            {
                self.record_shortcut(ui);
            }
            let close = ui.input(|i| i.viewport().close_requested());
            let outcome = egui::CentralPanel::default()
                .show(ui, |ui| {
                    let content = ui.vertical(|ui| {
                        self.settings_dialog
                            .as_mut()
                            .map_or(Outcome::Cancel, |d| d.show_in(ui))
                    });
                    // The window fits the page shown (the shortcuts are taller).
                    let height = content.response.rect.max.y + content.response.rect.min.y;
                    let current = ui.input(|i| i.viewport().inner_rect.map(|r| r.height()));
                    if current.is_some_and(|h| (h - height).abs() > 1.0) {
                        ui.ctx()
                            .send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(
                                SETTINGS_WIDTH,
                                height,
                            )));
                    }
                    content.inner
                })
                .inner;
            self.settings_closed(if close { Outcome::Cancel } else { outcome });
        });
        if self.settings_dialog.is_none() {
            self.settings_alone = false;
            self.settings_hwnd = None;
            self.focus_settings = false;
        }
    }

    /// Ends the settings window if it was left; applies it with OK.
    fn settings_closed(&mut self, outcome: Outcome) {
        let Some(dialog) = self.settings_dialog.as_ref() else {
            return;
        };
        match outcome {
            Outcome::Open => {}
            Outcome::Cancel => self.settings_dialog = None,
            Outcome::Save => {
                let settings = dialog.result(&self.settings);
                let start_with_windows = dialog.autostart;
                self.settings_dialog = None;
                self.apply_settings(settings);
                if autostart::is_supported() && start_with_windows != autostart::is_enabled() {
                    if let Err(err) = autostart::set_enabled(start_with_windows) {
                        tracing::warn!("cannot change autostart: {err}");
                        self.set_error(format!("Could not change the Windows autostart: {err}"));
                    }
                }
            }
        }
    }

    /// Puts changed settings into effect and saves them.
    fn apply_settings(&mut self, settings: Settings) {
        self.ctx.set_theme(theme_preference(settings.theme));
        if settings.shortcuts != self.settings.shortcuts {
            keymap::set_active(Keymap::new(settings.shortcuts.clone()));
            if let Some(hotkeys) = self.hotkeys.as_mut() {
                hotkeys.set_bindings(keymap::active().global());
            }
            self.report_hotkeys();
        }
        self.layers_visible = settings.layers_visible;
        if settings != self.settings {
            settings.save();
            self.settings = settings;
        }
    }

    // ----------------------------------------------------------------------
    // Frame handling.

    /// Runs once per frame before the windows are drawn: results of
    /// background work, timers.
    fn logic(&mut self) {
        while let Ok(task) = self.tasks.try_recv() {
            task(self);
        }
        let now = Instant::now();
        if let Some((until, previous, error)) = self.status.flash.take() {
            if now >= until {
                self.status.message = previous;
                self.status.error = error;
            } else {
                self.status.flash = Some((until, previous, error));
                self.ctx.request_repaint_after(until - now);
            }
        }
        if let Some(About {
            auto_close: Some(at),
        }) = self.about
        {
            if now >= at {
                self.about = None;
            } else {
                self.ctx.request_repaint_after(at - now);
            }
        }
        if let Some((index, since)) = self.drag_hover_since {
            if now >= since + DRAG_HOVER {
                self.drag_hover_since = None;
                self.drag_hover_elapsed(index);
            } else {
                self.ctx.request_repaint_after(since + DRAG_HOVER - now);
            }
        }
        self.pack_background_tabs();
        if let Some(at) = self.focus_editor_at {
            if now >= at {
                self.focus_editor_at = None;
                if let Some(hwnd) = self.editor_hwnd {
                    self.ctx
                        .send_viewport_cmd_to(editor_id(), ViewportCommand::Minimized(false));
                    platform::bring_to_foreground(hwnd);
                }
            } else {
                self.ctx.request_repaint_after(at - now);
            }
        }
    }

    /// The host window's pass: shows the editor and the overlay.
    fn host_ui(&mut self, ui: &mut egui::Ui) {
        if self.host_hwnd.is_none() {
            self.host_hwnd = platform::find_thread_window(HOST_TITLE);
            if let Some(hwnd) = self.host_hwnd {
                platform::set_cloaked(hwnd, true);
            }
        }
        let ctx = ui.ctx().clone();
        let builder = ViewportBuilder::default()
            .with_title(EDITOR_TITLE)
            .with_inner_size([1100.0, 750.0])
            .with_min_inner_size([640.0, 420.0])
            .with_visible(self.editor_visible);
        let builder = match &self.window_icon {
            Some(icon) => builder.with_icon(icon.clone()),
            None => builder,
        };
        ctx.show_viewport_immediate(editor_id(), builder, |ui, _| {
            if self.editor_hwnd.is_none() {
                self.editor_hwnd = platform::find_thread_window(EDITOR_TITLE);
            }
            if ui.input(|i| i.viewport().close_requested()) {
                ui.ctx()
                    .send_viewport_cmd_to(editor_id(), ViewportCommand::CancelClose);
                self.close_to_tray();
            }
            // Behind the tray icon nothing is drawn: the canvas would unpack
            // and upload the image of the active tab again (see `pack_background_tabs`).
            if !self.in_tray {
                self.editor_ui(ui);
            }
        });
        self.settings_viewport(&ctx);
        self.overlay.show(&ctx);
        if let Some(result) = self.overlay.take_result() {
            self.region_finished(result);
        }
    }

    // ----------------------------------------------------------------------
    // Status bar.

    /// Shows an informational message in the status bar.
    pub fn set_status(&mut self, message: impl Into<String>) {
        self.status.message = message.into();
        self.status.error = false;
        self.status.flash = None;
    }

    /// Shows `message` in the status bar for about two seconds, then the
    /// previous message again (unless another message replaced it).
    pub fn flash_status(&mut self, message: impl Into<String>) {
        // Several flashes in a row return to the message before the first.
        let (previous, error) = match self.status.flash.take() {
            Some((_, previous, error)) => (previous, error),
            None => (std::mem::take(&mut self.status.message), self.status.error),
        };
        self.status.message = message.into();
        self.status.error = false;
        self.status.flash = Some((Instant::now() + FLASH, previous, error));
        self.ctx.request_repaint_after(FLASH);
    }

    /// Shows an error message in the status bar.
    pub fn set_error(&mut self, message: impl Into<String>) {
        self.status.message = message.into();
        self.status.error = true;
        self.status.flash = None;
    }

    // ----------------------------------------------------------------------
    // Commands.

    /// Runs a toolbar/shortcut command.
    pub fn handle_command(&mut self, command: Command) {
        match command {
            Command::CaptureRegion => {
                self.start_capture(CaptureMode::Region, CaptureClock::start())
            }
            Command::CaptureScreen => {
                self.start_capture(CaptureMode::FullScreen, CaptureClock::start())
            }
            Command::CaptureWindow => {
                self.start_capture(CaptureMode::ActiveWindow, CaptureClock::start())
            }
            Command::NewImage => self.show_new_image_dialog(),
            Command::OpenFile => self.open_file_dialog(),
            Command::Paste => self.paste(),
            Command::ZoomIn => self.zoom_by_step(true),
            Command::ZoomOut => self.zoom_by_step(false),
            Command::ZoomFit => self.request_view(ViewRequest::Fit),
            Command::ZoomActual => self.request_view(ViewRequest::Zoom {
                level: 1.0,
                anchor: None,
            }),
            Command::Save => self.save(false, false),
            Command::SaveAs => self.save(true, false),
            Command::Copy => self.copy_image(),
            Command::Undo => self.undo_redo(true),
            Command::Redo => self.undo_redo(false),
            Command::RotateCw => self.transform_image(ImageStep::Apply(ImageTransform::ROTATE_CW)),
            Command::RotateCcw => {
                self.transform_image(ImageStep::Apply(ImageTransform::ROTATE_CCW))
            }
            Command::Rotate180 => {
                self.transform_image(ImageStep::Apply(ImageTransform::ROTATE_180))
            }
            Command::FlipHorizontal => {
                self.transform_image(ImageStep::Apply(ImageTransform::FLIP_HORIZONTAL))
            }
            Command::FlipVertical => {
                self.transform_image(ImageStep::Apply(ImageTransform::FLIP_VERTICAL))
            }
            Command::Delete => {
                self.edit(Editor::delete_selection);
            }
            Command::SelectAll => {
                self.edit(Editor::select_all);
            }
            Command::BringForward => self.move_layers(LayerMove::Forward),
            Command::SendBackward => self.move_layers(LayerMove::Backward),
            Command::BringToFront => self.move_layers(LayerMove::ToFront),
            Command::SendToBack => self.move_layers(LayerMove::ToBack),
            Command::Duplicate => {
                if self.edit(Editor::duplicate_selection) == Some(false) {
                    self.set_status("Select the layers to duplicate first");
                }
            }
            Command::ToggleLayers => {
                self.layers_visible = !self.layers_visible;
                self.layers_panel_changed();
            }
            Command::NextTab => self.switch_tab(true),
            Command::PreviousTab => self.switch_tab(false),
            Command::CloseTab => {
                if let Some(index) = self.tabs.active_index() {
                    self.close_tab(index);
                }
            }
            Command::About => self.about = Some(About { auto_close: None }),
            Command::Settings => self.show_settings(),
            Command::Tool(tool) => self.set_tool(tool),
            Command::Escape => {
                // Cancel the gesture / finish typing / clear the selection
                // first; else leave the tool.
                if !self.editor_key(Key::Escape, false) {
                    self.set_tool(ToolKind::Select);
                }
            }
            Command::Enter => {
                self.editor_key(Key::Enter, false);
            }
            Command::NudgeLeft | Command::NudgeRight | Command::NudgeUp | Command::NudgeDown => {}
            Command::Print => self.set_status("Print: not implemented yet"),
        }
    }

    /// An editing key for the active document; returns whether it was used.
    fn editor_key(&mut self, key: Key, shift: bool) -> bool {
        // The editing keys are only bound without Ctrl (see `keymap::WINDOW_BINDINGS`).
        let mods = Modifiers { shift, ctrl: false };
        self.edit(|e| e.key(key, mods)).unwrap_or(false)
    }

    /// A key press in the editor window, looked up in the keymap. `typing`:
    /// a text field has the keyboard; plain keys are then left to it.
    /// Returns whether the key was used.
    pub fn shortcut(&mut self, chord: Chord, typing: bool) -> bool {
        // Esc (with any modifiers) cancels a drag onto another tab before the keymap.
        if chord.key == KeyCode::Escape && self.cancel_tab_drag() {
            return true;
        }
        if typing && chord.is_plain() {
            return false;
        }
        let Some(command) = keymap::lookup(chord) else {
            return false;
        };
        tracing::debug!("shortcut {} -> {command:?}", chord.label());
        let nudge = match command {
            Command::NudgeLeft => Some(Key::Left),
            Command::NudgeRight => Some(Key::Right),
            Command::NudgeUp => Some(Key::Up),
            Command::NudgeDown => Some(Key::Down),
            _ => None,
        };
        if let Some(key) = nudge {
            return self.editor_key(key, chord.shift);
        }
        if command == Command::Enter {
            return self.editor_key(Key::Enter, false);
        }
        self.handle_command(command);
        true
    }

    /// The user picked a tool in the palette or by shortcut.
    pub fn set_tool(&mut self, tool: ToolKind) {
        self.tool = tool;
        let unchanged = self.tabs.editor().is_none_or(|e| e.tool() == tool);
        if !unchanged {
            self.edit(|e| e.set_tool(tool));
        }
        if tool != ToolKind::Select {
            self.canvas_cursor = CursorIcon::Crosshair;
        }
    }

    /// Restacks the selected layers.
    fn move_layers(&mut self, movement: LayerMove) {
        if self.edit(|e| e.move_layers(movement)) == Some(false) {
            let has_selection = self
                .tabs
                .editor()
                .is_some_and(|e| !e.selection().is_empty());
            self.set_status(if has_selection {
                "The layers cannot move further"
            } else {
                "Select the layers to move first"
            });
        }
    }

    // ----------------------------------------------------------------------
    // Layers panel.

    /// Applies what the user did in the layers panel.
    pub fn layer_event(&mut self, event: LayerEvent) {
        match event {
            LayerEvent::Clicked { id, ctrl, shift } => {
                let click = match (ctrl, shift) {
                    (_, true) => LayerClick::Range,
                    (true, false) => LayerClick::Toggle,
                    (false, false) => LayerClick::Single,
                };
                self.edit(|e| e.select_layer(id, click));
            }
            LayerEvent::Deselect => {
                self.edit(Editor::clear_selection);
            }
            LayerEvent::SetVisible(id, visible) => {
                self.edit(|e| e.set_layer_visible(id, visible));
            }
            LayerEvent::SetLocked(id, locked) => {
                self.edit(|e| e.set_layer_locked(id, locked));
            }
            LayerEvent::Renamed(id, name) => {
                self.edit(|e| e.rename_layer(id, &name));
            }
            LayerEvent::Dropped(gap) => {
                let count = self
                    .tabs
                    .editor()
                    .map_or(0, |e| e.document().shapes().len());
                // The panel lists the topmost layer first; the document stacks bottom to top.
                self.move_layers(LayerMove::ToGap(count.saturating_sub(gap)));
            }
            LayerEvent::Menu(id, action) => self.layer_menu(id, action),
            LayerEvent::Command(command) => self.handle_command(command),
            LayerEvent::Collapse => self.handle_command(Command::ToggleLayers),
            LayerEvent::DragMoved { background, pos } => {
                if self.tab_drag.is_some() {
                    self.tab_drag_move(pos);
                } else {
                    self.begin_tab_drag(pos, true, |app| app.panel_payload(background));
                }
            }
            LayerEvent::DragReleased(pos) => {
                self.drag_blocked = false;
                self.tab_drag_release(pos);
            }
            LayerEvent::Renaming(_) => {}
        }
    }

    /// A layer context menu entry acting on the selection (the clicked
    /// layer joins it first if it was not selected).
    fn layer_menu(&mut self, id: ShapeId, action: LayerMenuAction) {
        let selected = self
            .tabs
            .editor()
            .is_some_and(|e| e.selection().contains(&id));
        if !selected {
            self.edit(|e| e.select_layer(id, LayerClick::Single));
        }
        match action {
            LayerMenuAction::Duplicate => self.handle_command(Command::Duplicate),
            LayerMenuAction::Delete => self.handle_command(Command::Delete),
            LayerMenuAction::BringToFront => self.move_layers(LayerMove::ToFront),
            LayerMenuAction::SendToBack => self.move_layers(LayerMove::ToBack),
        }
    }

    /// The layers panel was shown/hidden or resized: remember it.
    pub fn layers_panel_changed(&mut self) {
        let settings = Settings {
            layers_visible: self.layers_visible,
            layers_width: self.layers_width,
            ..self.settings.clone()
        };
        if self.settings != settings {
            settings.save();
            self.settings = settings;
        }
    }

    // ----------------------------------------------------------------------
    // Zoom.

    /// A view change for the active tab, applied when the canvas is drawn.
    pub fn request_view(&mut self, request: ViewRequest) {
        if let Some(tab) = self.tabs.active_mut() {
            tab.view_request = Some(request);
        }
    }

    /// One zoom step in or out around the center of the canvas.
    fn zoom_by_step(&mut self, up: bool) {
        if let Some(tab) = self.tabs.active() {
            let level = zoom::step(tab.view.zoom, up);
            self.request_view(ViewRequest::Zoom {
                level,
                anchor: None,
            });
        }
    }

    /// Ctrl+wheel on the canvas at image point `at` (anchor relative to the
    /// canvas): changes the strength of a selected obfuscation area there,
    /// else zooms around the pointer.
    pub fn canvas_ctrl_wheel(&mut self, at: Point, anchor: Vec2, up: bool) {
        let used = self
            .tabs
            .editor_mut()
            .is_some_and(|e| e.adjust_strength_at(at, if up { 1 } else { -1 }));
        if used {
            self.refresh_canvas();
            return;
        }
        if let Some(tab) = self.tabs.active() {
            let level = zoom::step(tab.view.zoom, up);
            self.request_view(ViewRequest::Zoom {
                level,
                anchor: Some(anchor),
            });
        }
    }

    /// Status bar zoom preset; `0` means fit to window.
    pub fn zoom_preset(&mut self, level: f32) {
        if level <= 0.0 {
            self.request_view(ViewRequest::Fit);
        } else {
            let level = level.clamp(zoom::MIN_ZOOM, zoom::MAX_ZOOM);
            self.request_view(ViewRequest::Zoom {
                level,
                anchor: None,
            });
        }
    }

    // ----------------------------------------------------------------------
    // New image.

    /// Shows the "New image" card (with the last used size).
    fn show_new_image_dialog(&mut self) {
        // The card replaces the start-up card.
        self.about = None;
        self.new_image = Some(NewImageDialog {
            width: self.new_image_size.0.clone(),
            height: self.new_image_size.1.clone(),
            error: String::new(),
            focus: true,
        });
    }

    /// "Create" in the "New image" card: opens an empty white image of the
    /// entered size in a new tab, or keeps the card open with the error.
    pub fn new_image_create(&mut self) {
        let Some(dialog) = self.new_image.as_mut() else {
            return;
        };
        let (width, height) = match new_image::parse_size(&dialog.width, &dialog.height) {
            Ok(size) => size,
            Err(err) => {
                dialog.error = err;
                return;
            }
        };
        self.new_image_size = (width.to_string(), height.to_string());
        self.new_image = None;
        self.set_status(format!("Creating {width}x{height} image…"));
        // Large images take a moment to fill and upload.
        let ctx = self.ctx.clone();
        self.spawn_worker(
            "new-image",
            move || {
                let image = new_image::blank_image(width, height);
                PreparedDocument::new(
                    &ctx,
                    Document::new(image, DocumentSource::Blank, Local::now()),
                )
            },
            |app, prepared| app.open_document(prepared),
        );
    }

    // ----------------------------------------------------------------------
    // Tabs.

    /// Opens a document in a new tab, which becomes the active one.
    pub fn open_document(&mut self, prepared: PreparedDocument) {
        let PreparedDocument { document, image } = prepared;
        let opened = format!("Opened {}x{} image", document.width(), document.height());
        // "Untitled n" and "Screenshot n" are numbered separately.
        let counter = match document.source() {
            DocumentSource::Blank => &mut self.untitled_number,
            _ => &mut self.screenshot_number,
        };
        let title = tabs::title_for(document.source(), || {
            *counter += 1;
            *counter
        });
        // Tool defaults (colors, widths) are shared by all tabs.
        let defaults = self
            .leave_active_tab()
            .unwrap_or_else(|| self.initial_defaults());
        let mut session = Editor::new(document, defaults);
        session.set_tool(self.tool);
        let id = self.tabs.allocate_id();
        let index = self
            .tabs
            .push(Tab::new(id, title, session, CanvasCache::new(id), image));
        self.tabs.set_active(index);
        self.show_active_tab();
        self.set_status(opened);
    }

    /// A tab was clicked.
    pub fn tab_selected(&mut self, index: usize) {
        self.activate_tab(index);
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab: the next / previous tab, wrapping around.
    fn switch_tab(&mut self, forward: bool) {
        if let Some(index) = self.tabs.neighbor(forward) {
            self.activate_tab(index);
        }
    }

    /// Shows the tab at `index`.
    fn activate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || self.tabs.active_index() == Some(index) {
            return;
        }
        let defaults = self.leave_active_tab();
        self.tabs.set_active(index);
        self.adopt_tool_state(defaults);
        self.show_active_tab();
    }

    /// Puts the active tab into the background before another one is
    /// shown: ends what is in progress there. Returns its tool defaults,
    /// which the next tab takes over.
    fn leave_active_tab(&mut self) -> Option<ToolDefaults> {
        let tab = self.tabs.active_mut()?;
        tab.editor.suspend();
        tab.canvas.dirty = true;
        Some(tab.editor.defaults.clone())
    }

    /// The newly active tab continues with the tool and the tool defaults
    /// of the previous one (`defaults`), as they belong to the app.
    fn adopt_tool_state(&mut self, defaults: Option<ToolDefaults>) {
        let tool = self.tool;
        let Some(session) = self.tabs.editor_mut() else {
            return;
        };
        if let Some(defaults) = defaults {
            session.defaults = defaults;
        }
        if session.tool() != tool {
            session.set_tool(tool);
        }
    }

    /// Prepares the window for the active tab: per-document state starts
    /// over (shape ids are per document).
    fn show_active_tab(&mut self) {
        // While layer rows are dragged onto another tab, the panel keeps
        // its drag state.
        if !self.layers_frozen() {
            self.layers_panel.reset();
        }
        self.text_edit = None;
        self.pipette_image = None;
        self.pipette_hover = None;
        self.refresh_canvas();
    }

    /// Closes the tab at `index`. With unsaved changes it is shown and the
    /// user asked first: Save closes it once saved, Cancel keeps it.
    pub fn close_tab(&mut self, index: usize) {
        match self.tabs.get(index).map(Tab::is_modified) {
            None => return,
            Some(false) => {}
            Some(true) => {
                self.activate_tab(index);
                let title = self
                    .tabs
                    .get(index)
                    .map(|tab| tab.title.clone())
                    .unwrap_or_default();
                match self.ask_save_before_close(&title) {
                    CloseChoice::Save => {
                        // Saving runs in the background; `saved` closes the tab.
                        self.save(false, true);
                        return;
                    }
                    CloseChoice::Discard => {}
                    CloseChoice::Cancel => return,
                }
            }
        }
        self.remove_tab(index);
    }

    /// Closes the tab at `index` without asking.
    fn remove_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let was_active = self.tabs.active_index() == Some(index);
        let removed = self.tabs.remove(index);
        let status = format!("Closed {}", removed.title);
        self.patches.forget(removed.id);
        if was_active {
            self.adopt_tool_state(Some(removed.editor.defaults.clone()));
            // Frees its image, history and caches before the next tab shows.
            drop(removed);
            self.show_active_tab();
        }
        self.set_status(status);
    }

    /// "Save the changes before closing?" for the tab named `title`. The
    /// question also fits plain Yes / No / Cancel buttons, which backends
    /// without custom labels show instead.
    fn ask_save_before_close(&self, title: &str) -> CloseChoice {
        let mut dialog = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Unsaved changes")
            .set_description(format!(
                "\"{title}\" has unsaved changes.\n\nSave them before closing?"
            ))
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                SAVE.into(),
                DISCARD.into(),
                CANCEL.into(),
            ));
        if let Some(parent) = self.dialog_parent() {
            dialog = dialog.set_parent(&parent);
        }
        match dialog.show() {
            rfd::MessageDialogResult::Yes => CloseChoice::Save,
            rfd::MessageDialogResult::No => CloseChoice::Discard,
            rfd::MessageDialogResult::Custom(choice) if choice == SAVE => CloseChoice::Save,
            rfd::MessageDialogResult::Custom(choice) if choice == DISCARD => CloseChoice::Discard,
            _ => CloseChoice::Cancel,
        }
    }

    /// The editor window as the parent of native dialogs.
    fn dialog_parent(&self) -> Option<ParentWindow> {
        self.editor_hwnd.map(ParentWindow)
    }

    // ----------------------------------------------------------------------
    // Dragging content onto other tabs.

    /// What dragging out of the layers panel copies: the selected layers,
    /// or the background image.
    fn panel_payload(&self, background: bool) -> Option<Payload> {
        let tab = self.tabs.active()?;
        if background {
            let image = Arc::new(tab.editor.document().image().clone());
            return Some(Payload::Picture {
                image,
                name: format!("{} (background)", tab.title),
            });
        }
        let shapes = tab.editor.selected_shapes();
        (!shapes.is_empty()).then_some(Payload::Shapes(shapes))
    }

    /// What a canvas drag copies once it reaches the tab bar: the grabbed
    /// shapes (they go back to where they were), or with nothing grabbed
    /// the whole picture as Save would produce it. Select tool only.
    fn canvas_payload(&mut self) -> Option<Payload> {
        let tab = self.tabs.active_mut()?;
        Some(match tab.editor.take_drag_out()? {
            DragOut::Shapes(shapes) => Payload::Shapes(shapes),
            DragOut::Picture => Payload::Picture {
                image: Arc::new(render::render_document(tab.editor.document())),
                name: tab.title.clone(),
            },
        })
    }

    /// Starts dragging onto another tab once the pointer reached the tab
    /// bar at window point `pos` and there is another tab; `payload` is
    /// only taken then. Returns whether the drag started.
    fn begin_tab_drag(
        &mut self,
        pos: Pos2,
        from_panel: bool,
        payload: impl FnOnce(&mut Self) -> Option<Payload>,
    ) -> bool {
        if self.drag_blocked || self.tab_drag.is_some() || self.tabs.len() < 2 {
            return false;
        }
        if !drag::in_strip(&self.tab_strip, pos.x, pos.y) {
            return false;
        }
        let Some(source) = self.active_tab_id() else {
            return false;
        };
        let Some(payload) = payload(self) else {
            return false;
        };
        let preview = payload.preview(drag::PREVIEW_SIZE);
        let what = payload.describe();
        let size = [preview.width() as usize, preview.height() as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, preview.as_raw());
        self.drag_preview = Some(
            self.ctx
                .load_texture("drag-preview", image, textures::SMOOTH),
        );
        self.tab_drag = Some(TabDrag {
            source,
            payload,
            from_panel,
            hover: None,
        });
        // Shapes grabbed on the canvas went back to their places.
        self.refresh_canvas();
        self.set_status(format!("Copying {what} – drop it on another tab, or hold it over a tab to drop it on the image"));
        self.tab_drag_move(pos);
        true
    }

    /// The pointer moved to window point `pos` while dragging onto another
    /// tab: target highlight, canvas overlay and the hover timer follow.
    pub fn tab_drag_move(&mut self, pos: Pos2) {
        let hover = drag::tab_at(&self.tab_strip, self.tabs.len(), pos.x, pos.y);
        let active = self.tabs.active_index();
        let active_id = self.active_tab_id();
        let canvas = self.canvas_contains(pos);
        let Some(tab_drag) = self.tab_drag.as_mut() else {
            return;
        };
        if tab_drag.hover != hover {
            tab_drag.hover = hover;
            self.drag_hover_since = match hover {
                Some(index) if Some(index) != active => Some((index, Instant::now())),
                _ => None,
            };
        }
        let over_target_canvas = hover.is_none() && active_id != Some(tab_drag.source) && canvas;
        self.drop_hover = over_target_canvas.then_some(DROP_LAYER_TEXT);
    }

    /// Content was held over tab `index` long enough: show it, so the
    /// content can be dropped onto its image.
    fn drag_hover_elapsed(&mut self, index: usize) {
        if self
            .tab_drag
            .as_ref()
            .is_some_and(|d| d.hover == Some(index))
        {
            self.activate_tab(index);
        }
    }

    /// Whether window point `pos` is on the visible canvas (with an image).
    fn canvas_contains(&self, pos: Pos2) -> bool {
        self.tabs.active().is_some() && self.canvas_geometry.is_some_and(|g| g.rect.contains(pos))
    }

    /// The button was released at window point `pos`. On a tab: the content
    /// goes to the middle of its image; on the image of a tab other than
    /// the source: centered at the pointer. Elsewhere nothing happens.
    /// Returns whether a drag onto another tab was in progress.
    pub fn tab_drag_release(&mut self, pos: Pos2) -> bool {
        let Some(tab_drag) = self.tab_drag.take() else {
            return false;
        };
        self.end_drag_feedback();
        self.layers_panel.reset();
        let target = match drag::tab_at(&self.tab_strip, self.tabs.len(), pos.x, pos.y) {
            Some(index) => Some((index, None)),
            None if self.canvas_contains(pos) => {
                let at = self
                    .tabs
                    .active()
                    .zip(self.canvas_geometry)
                    .map(|(tab, geometry)| geometry.image_point(&tab.view, pos));
                self.tabs.active_index().map(|index| (index, at))
            }
            None => None,
        };
        let target = target.filter(|&(index, _)| {
            self.tabs
                .get(index)
                .is_some_and(|t| t.id != tab_drag.source)
        });
        let Some((index, at)) = target else {
            self.refresh_canvas();
            self.set_status("Not copied – drop it on another tab or on its image");
            return true;
        };
        self.activate_tab(index);
        let Some((size, title)) = self.tabs.active().map(|tab| {
            let doc = tab.editor.document();
            ((doc.width(), doc.height()), tab.title.clone())
        }) else {
            return true;
        };
        let layers = tab_drag.payload.layers(size);
        if self.edit(|e| e.insert_shapes(layers, at)).unwrap_or(0) > 0 {
            self.set_status(format!(
                "Copied {} to {title} as a new layer (Ctrl+Z undoes it)",
                tab_drag.payload.describe()
            ));
        }
        true
    }

    /// Esc while dragging onto another tab: nothing is copied, and no drag
    /// starts again until the button is released.
    fn cancel_tab_drag(&mut self) -> bool {
        if self.tab_drag.take().is_none() {
            return false;
        }
        self.drag_blocked = true;
        self.end_drag_feedback();
        self.layers_panel.reset();
        self.refresh_canvas();
        self.set_status("Copying cancelled");
        true
    }

    /// Hides the drag preview, the target highlight and the canvas overlay.
    fn end_drag_feedback(&mut self) {
        self.drag_hover_since = None;
        self.drag_preview = None;
        self.drop_hover = None;
    }

    /// While layer rows are dragged onto another tab, the panel keeps its state.
    fn layers_frozen(&self) -> bool {
        self.tab_drag.as_ref().is_some_and(|d| d.from_panel)
    }

    /// The active tab's id.
    fn active_tab_id(&self) -> Option<u64> {
        self.tabs.active().map(|tab| tab.id)
    }

    // ----------------------------------------------------------------------
    // Save, copy, paste, open.

    /// The active tab's id and a copy of its document for export, with a
    /// text being typed committed first so it is included. `None` without
    /// a document.
    fn document_for_export(&mut self) -> Option<(u64, Document)> {
        let result = self.tabs.active_mut().map(|tab| {
            tab.editor.finish_text_edit();
            // A slider moved after saving must not merge into a saved step
            // (the history revision would not change).
            tab.editor.end_style_merge();
            (tab.id, tab.editor.document().clone())
        });
        self.refresh_canvas();
        result
    }

    /// Saves the active tab's image with its annotations: to its last used
    /// file (Save), or to a file chosen in a dialog (Save as, or the first
    /// Save). `close_after`: close the tab once saved (from the close dialog).
    fn save(&mut self, choose_file: bool, close_after: bool) {
        let Some((tab_id, doc)) = self.document_for_export() else {
            self.set_status("Nothing to save");
            return;
        };
        let Some((known, revision)) = self.tabs.active().map(|tab| {
            (
                tab.save_path.clone().filter(|_| !choose_file),
                tab.editor.history_revision(),
            )
        }) else {
            return;
        };
        let Some(path) = known.or_else(|| self.ask_save_path(&doc)) else {
            return;
        };
        if !self.confirm_psd_with_obfuscation(tab_id, &doc, &path) {
            self.set_status("Not saved");
            return;
        }
        self.set_status(format!("Saving {}…", path.display()));
        self.spawn_worker(
            "save",
            move || export::save_document(&doc, &path).map(|()| path),
            move |app, result| match result {
                Ok(path) => app.saved(tab_id, path, revision, close_after),
                Err(err) => app.set_error(format!("Could not save: {err}")),
            },
        );
    }

    /// A save of tab `tab_id` at history `revision` to `path` succeeded.
    fn saved(&mut self, tab_id: u64, path: PathBuf, revision: u64, close_after: bool) {
        self.set_status(format!("Saved {}", path.display()));
        let index = self.tabs.index_of(tab_id);
        // The tab may have been closed meanwhile.
        let Some((tab, index)) = self.tabs.by_id_mut(tab_id).zip(index) else {
            return;
        };
        tab.saved(path, revision);
        let modified = tab.is_modified();
        if close_after && !modified {
            self.remove_tab(index);
        } else if close_after {
            self.set_status("Saved, but not closed: the image was changed meanwhile");
        }
    }

    /// Asks where to save `doc`: proposes a timestamped PNG name in the
    /// folder of its source file (else the Pictures folder). Without an
    /// extension, `.png` is added. `None` if the dialog was cancelled.
    fn ask_save_path(&self, doc: &Document) -> Option<PathBuf> {
        let name = format!(
            "Screenshot_{}.png",
            doc.timestamp().format("%Y-%m-%d_%H-%M-%S")
        );
        let folder = match doc.source() {
            DocumentSource::File(path) => path.parent().map(PathBuf::from),
            _ => None,
        }
        .or_else(export::pictures_dir);
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save image")
            .set_file_name(name);
        if let Some(parent) = self.dialog_parent() {
            dialog = dialog.set_parent(&parent);
        }
        if let Some(folder) = folder {
            dialog = dialog.set_directory(folder);
        }
        for (label, extensions) in export::SAVE_FORMATS {
            dialog = dialog.add_filter(*label, extensions);
        }
        let mut path = dialog.save_file()?;
        if path.extension().is_none() {
            path.set_extension("png");
        }
        Some(path)
    }

    /// Copies the image with its annotations to the clipboard.
    fn copy_image(&mut self) {
        let Some((_, doc)) = self.document_for_export() else {
            self.set_status("Nothing to copy");
            return;
        };
        self.set_status("Copying…");
        self.spawn_worker(
            "copy",
            move || export::copy_to_clipboard(&render::render_document(&doc)),
            |app, result| match result {
                Ok(()) => app.set_status("Image with annotations copied to the clipboard"),
                Err(err) => app.set_error(format!("Could not copy: {err}")),
            },
        );
    }

    /// Opens the clipboard image (or a copied image file) in a new tab; the
    /// clipboard is read and decoded on a worker thread.
    fn paste(&mut self) {
        self.set_status("Reading clipboard…");
        let ctx = self.ctx.clone();
        self.spawn_worker(
            "paste",
            move || {
                import::from_clipboard().map(|content| {
                    let (image, source) = match content {
                        ClipboardImage::Image(image) => (image, DocumentSource::Clipboard),
                        ClipboardImage::File(path, image) => (image, DocumentSource::File(path)),
                    };
                    PreparedDocument::new(&ctx, Document::new(image, source, Local::now()))
                })
            },
            |app, result| match result {
                Ok(prepared) => app.open_document(prepared),
                Err(err) => app.set_error(format!("Cannot paste: {err}")),
            },
        );
    }

    /// Opens a PSD read by [`Self::load_path`]: with its editable shapes if
    /// this app saved it, else with its layers as image layers.
    fn open_psd(&mut self, path: PathBuf, content: &PsdContent) {
        let opened = content.open(|| self.ask_use_app_shapes());
        let OpenedPsd {
            image,
            shapes,
            editable,
            notes,
        } = opened;
        let count = shapes.len();
        let document =
            Document::with_shapes(image, DocumentSource::File(path), Local::now(), shapes);
        self.open_document(PreparedDocument::new(&self.ctx, document));
        let what = if editable {
            format!(
                "Opened PSD with {count} editable shape{}",
                if count == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "Opened PSD with {count} image layer{}",
                if count == 1 { "" } else { "s" }
            )
        };
        if notes.is_empty() {
            self.set_status(what);
        } else {
            self.set_status(format!("{what} – note: {}", notes.join("; ")));
        }
    }

    /// The PSD's layers were changed in another program after this app
    /// saved it: use the app's editable shapes (`true`) or the layers?
    fn ask_use_app_shapes(&self) -> bool {
        let mut dialog = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Info)
            .set_title("PSD changed in another program")
            .set_description(
                "The layers of this PSD were changed after it was saved by EasyScreenShotMaker.\n\n\
                 App shapes: the editable shapes as EasyScreenShotMaker saved them; changes made in \
                 the other program are not included.\n\n\
                 PSD layers: the layers as they are now, as movable image layers (not editable as shapes).",
            )
            .set_buttons(rfd::MessageButtons::OkCancelCustom(APP_SHAPES.into(), "PSD layers".into()));
        if let Some(parent) = self.dialog_parent() {
            dialog = dialog.set_parent(&parent);
        }
        matches!(dialog.show(), rfd::MessageDialogResult::Custom(ref choice) if choice == APP_SHAPES)
    }

    /// A PSD keeps the original pixels below blur/pixelate areas: warns
    /// before saving one with such areas. Returns whether to save.
    fn confirm_psd_with_obfuscation(&mut self, tab_id: u64, doc: &Document, path: &Path) -> bool {
        if !psd_file::is_psd_path(path) || !psd_file::has_obfuscation(doc) {
            return true;
        }
        let key = (tab_id, path.to_owned());
        if self.psd_warning_confirmed.as_ref() == Some(&key) {
            return true;
        }
        let mut dialog = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Save as PSD")
            .set_description(PSD_OBFUSCATION_WARNING)
            .set_buttons(rfd::MessageButtons::OkCancelCustom(
                SAVE_PSD.into(),
                "Cancel".into(),
            ));
        if let Some(parent) = self.dialog_parent() {
            dialog = dialog.set_parent(&parent);
        }
        let save = matches!(dialog.show(), rfd::MessageDialogResult::Custom(ref choice) if choice == SAVE_PSD);
        if save {
            self.psd_warning_confirmed = Some(key);
        }
        save
    }

    /// Shows the Open dialog (blocking, modal to the editor) and loads the chosen file.
    fn open_file_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open image")
            .add_filter("Images", import::SUPPORTED_EXTENSIONS)
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .add_filter("BMP", &["bmp"])
            .add_filter("GIF", &["gif"])
            .add_filter("WebP", &["webp"])
            .add_filter("TIFF", &["tif", "tiff"])
            .add_filter("Layered image (PSD)", &["psd"]);
        if let Some(parent) = self.dialog_parent() {
            dialog = dialog.set_parent(&parent);
        }
        if let Some(path) = dialog.pick_file() {
            self.load_path(path);
        }
    }

    /// Loads an image file in the background and opens it in the editor.
    pub fn load_path(&mut self, path: PathBuf) {
        self.set_status(format!("Loading {}…", path.display()));
        if import::is_psd(&path) {
            self.spawn_worker(
                "load-psd",
                move || {
                    let result = import::load_psd_file(&path);
                    (path, result)
                },
                |app, (path, result)| match result {
                    Ok(content) => app.open_psd(path, &content),
                    Err(err) => app.set_error(format!("Could not open {}: {err}", path.display())),
                },
            );
            return;
        }
        let ctx = self.ctx.clone();
        self.spawn_worker(
            "load-image",
            move || {
                let result = import::load_file(&path).map(|image| {
                    PreparedDocument::new(
                        &ctx,
                        Document::new(image, DocumentSource::File(path.clone()), Local::now()),
                    )
                });
                (path, result)
            },
            |app, (path, result)| match result {
                Ok(prepared) => app.open_document(prepared),
                Err(err) => app.set_error(format!("Could not open {}: {err}", path.display())),
            },
        );
    }

    /// A file was dropped onto the editor window.
    pub fn file_dropped(&mut self, path: PathBuf) {
        if import::has_supported_extension(&path) {
            self.load_path(path);
        } else {
            self.set_error(format!("Not a supported image file: {}", path.display()));
        }
    }

    // ----------------------------------------------------------------------
    // Editing.

    /// Runs `f` on the editing session (if a document is open) and updates
    /// the canvas afterwards.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Editor) -> R) -> Option<R> {
        let result = self.tabs.editor_mut().map(f);
        self.refresh_canvas();
        result
    }

    /// Updates what the window shows for the active tab after a change: the
    /// canvas cache, the base image (after crop/undo), the inline text
    /// editor and the palette's tool.
    pub fn refresh_canvas(&mut self) {
        let ctx = self.ctx.clone();
        let Some(tab) = self.tabs.active_mut() else {
            self.text_edit = None;
            return;
        };
        tab.canvas.dirty = true;
        let doc = tab.editor.document();
        if doc.image_revision() != tab.image_revision {
            tab.image = Some(TiledImage::new(
                &ctx,
                "document",
                doc.image(),
                textures::PIXELATED,
            ));
            tab.image_revision = doc.image_revision();
            // The image size changed (crop or its undo): show it whole again.
            tab.view_request = Some(ViewRequest::Reset);
        }
        let tool = tab.editor.tool();
        let editing = tab
            .editor
            .editing_text()
            .and_then(|shape| match &shape.kind {
                ShapeKind::Text { text, .. } | ShapeKind::Bubble { text, .. } => {
                    Some((shape.id, text.clone(), shape.style.font.clone()))
                }
                _ => None,
            });
        match editing {
            None => self.text_edit = None,
            Some((id, text, font)) => {
                self.ensure_edit_font(&font);
                if self.text_edit.as_ref().is_none_or(|e| e.shape != id) {
                    // A new edit: the field starts with the current text.
                    self.text_edit = Some(TextEditor {
                        shape: id,
                        text,
                        focus: true,
                    });
                }
            }
        }
        if tool != ToolKind::Pipette {
            // Frees the flattened image. Also needed for correctness:
            // merged style changes (sliders) keep the history revision.
            self.pipette_image = None;
            self.pipette_hover = None;
        }
        // The editor may switch tools itself (select after drawing).
        self.tool = tool;
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// The egui font family showing `font` in the inline text editor:
    /// the system font if it was registered, else egui's own font.
    pub fn edit_font_family(&self, font: &Font) -> egui::FontFamily {
        let name = edit_font_name(font);
        if self.edit_fonts.contains(&name) {
            egui::FontFamily::Name(name.into())
        } else {
            egui::FontFamily::Proportional
        }
    }

    /// Registers `font` with egui for the inline text editor (once).
    fn ensure_edit_font(&mut self, font: &Font) {
        let name = edit_font_name(font);
        if self.edit_fonts.contains(&name) {
            return;
        }
        let Some((bytes, index)) = render::font_data(font) else {
            return;
        };
        self.ctx.add_font(egui::epaint::text::FontInsert::new(
            &name,
            egui::FontData {
                index,
                ..egui::FontData::from_owned(bytes)
            },
            vec![egui::epaint::text::InsertFontFamily {
                family: egui::FontFamily::Name(name.as_str().into()),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
        self.edit_fonts.insert(name);
    }

    /// An option in the options bar changed.
    pub fn option_changed(&mut self, change: OptionChange) {
        let hex = |app: &mut Self, text: &str| {
            let parsed = Color::from_hex(text);
            if parsed.is_none() {
                app.set_error(format!("Not a color: \"{text}\" (use #RRGGBB)"));
            }
            parsed
        };
        match change {
            OptionChange::StrokeColor(color) => self.style(move |s| s.stroke = color, "stroke"),
            OptionChange::StrokeHex(text) => {
                if let Some(c) = hex(self, &text) {
                    self.style(move |s| s.stroke = c, "stroke");
                }
            }
            OptionChange::FillColor(color) => self.style(move |s| s.fill = Some(color), "fill"),
            OptionChange::FillHex(text) => {
                if let Some(c) = hex(self, &text) {
                    self.style(move |s| s.fill = Some(c), "fill");
                }
            }
            OptionChange::FillEnabled(flag) => {
                // Re-enabling restores white; the color can be changed right after.
                self.style(
                    move |s| s.fill = flag.then(|| s.fill.unwrap_or(Color::WHITE)),
                    "fill-enabled",
                );
            }
            OptionChange::Width(number) => self.style(move |s| s.stroke_width = number, "width"),
            OptionChange::Radius(number) => self.style(move |s| s.corner_radius = number, "radius"),
            OptionChange::Opacity(number) => self.style(
                move |s| s.opacity = (number / 100.0).clamp(0.0, 1.0),
                "opacity",
            ),
            OptionChange::FontFamily(family) => {
                self.style(move |s| s.font.family.clone_from(&family), "font-family")
            }
            OptionChange::FontSize(number) => {
                self.style(move |s| s.font.size = number, "font-size")
            }
            OptionChange::Bold(flag) => self.style(move |s| s.font.bold = flag, "bold"),
            OptionChange::Italic(flag) => self.style(move |s| s.font.italic = flag, "italic"),
            OptionChange::Marker(flag) => {
                self.edit(|e| e.defaults.highlight_marker = flag);
            }
            OptionChange::SelectAfterDraw(flag) => {
                self.edit(|e| e.defaults.select_after_draw = flag);
            }
            OptionChange::ObfuscateBlur(blur) => {
                let mode = if blur {
                    ObfuscateMode::Blur
                } else {
                    ObfuscateMode::Pixelate
                };
                self.style(move |s| s.obfuscation.mode = mode, "obfuscation-mode");
                self.remember_obfuscation();
            }
            // Dragging: applied live, merged into one undo step until released.
            OptionChange::StrengthSlider(number) => {
                self.style(
                    move |s| s.obfuscation.set_strength(number.round().max(0.0) as u32),
                    "obfuscation-slider",
                );
            }
            OptionChange::StrengthReleased => {
                self.edit(Editor::end_style_merge);
                self.remember_obfuscation();
            }
            OptionChange::StrengthSpin(number) => {
                self.style(
                    move |s| s.obfuscation.set_strength(number.round().max(0.0) as u32),
                    "obfuscation-spin",
                );
                self.remember_obfuscation();
            }
            OptionChange::CropApply => {
                self.edit(|e| e.key(Key::Enter, Modifiers::default()));
            }
            OptionChange::CropCancel => {
                self.edit(|e| e.key(Key::Escape, Modifiers::default()));
            }
            OptionChange::CopyText(text) => match export::copy_text_to_clipboard(&text) {
                Ok(()) => self.flash_status(format!("Copied {text}")),
                Err(err) => self.set_error(format!("Could not copy: {err}")),
            },
        }
    }

    /// Tool defaults for the first document: built-in, with the last used
    /// Blur / Pixelate settings.
    fn initial_defaults(&self) -> ToolDefaults {
        let mut defaults = ToolDefaults::default();
        let mut style = defaults.style(ToolKind::Obfuscate);
        style.obfuscation = self.settings.obfuscation;
        defaults.set_style(ToolKind::Obfuscate, style);
        defaults
    }

    /// Saves the Blur / Pixelate tool settings if they changed (not on every
    /// slider step: on release).
    fn remember_obfuscation(&mut self) {
        let Some(obfuscation) = self
            .tabs
            .editor()
            .map(|e| e.defaults.style(ToolKind::Obfuscate).obfuscation)
        else {
            return;
        };
        let settings = Settings {
            obfuscation,
            ..self.settings.clone()
        };
        if self.settings != settings {
            settings.save();
            self.settings = settings;
        }
    }

    /// Applies a style change through the editor (see [`Editor::change_style`]).
    fn style(&mut self, f: impl Fn(&mut Style), field: &'static str) {
        self.edit(|e| e.change_style(field, f, &FontMeasure));
    }

    /// The inline text editor's content changed.
    pub fn edit_text_changed(&mut self, text: &str) {
        self.edit(|e| e.set_edit_text(text, &FontMeasure));
    }

    /// Double-click on the canvas: edit the text or speech bubble there.
    pub fn canvas_double_clicked(&mut self, at: Point, tolerance: f32) {
        self.edit(|e| e.edit_text_at(at, tolerance));
    }

    /// The text area of the shape being edited (image coordinates), whether
    /// it wraps, and its font and color.
    pub fn text_edit_area(&self) -> Option<(crate::editor::geom::Rect, bool, Font, Color)> {
        let shape = self.tabs.editor()?.editing_text()?;
        match &shape.kind {
            ShapeKind::Text { rect, wrap, .. } | ShapeKind::Bubble { rect, wrap, .. } => Some((
                rect.inflate(-TEXT_PADDING),
                *wrap,
                shape.style.font.clone(),
                shape.style.stroke,
            )),
            _ => None,
        }
    }

    // ----------------------------------------------------------------------
    // Canvas pointer input (image coordinates).

    /// Left button pressed on the canvas.
    pub fn canvas_pointer_down(&mut self, at: Point, mods: Modifiers, tolerance: f32) {
        self.canvas_pressed = true;
        if self.tabs.editor().map(Editor::tool) == Some(ToolKind::Pipette) {
            self.pick_color(at, mods.shift);
        } else {
            self.edit(|e| e.pointer_down(at, mods, tolerance));
        }
        self.update_cursor(at, tolerance);
    }

    /// Pipette click: applies the color at `at` (with `fill` as fill color).
    fn pick_color(&mut self, at: Point, fill: bool) {
        let Some(color) = self.sample_color(at) else {
            self.set_status("No color here – click on the image");
            return;
        };
        self.pipette_picked = Some(color);
        let target = self
            .edit(|e| e.apply_picked_color(color, fill, &FontMeasure))
            .flatten();
        let (what, hex) = (if fill { "Fill" } else { "Color" }, color.to_hex());
        self.set_status(match target {
            Some(PipetteTarget::Selection(1)) => {
                format!("{what} {hex} applied to the selected shape")
            }
            Some(PipetteTarget::Selection(n)) => format!("{what} {hex} applied to {n} shapes"),
            Some(PipetteTarget::Tool(tool)) => format!(
                "{what} {hex} set for new {} shapes",
                options::tool_name(tool)
            ),
            Some(PipetteTarget::AllTools) => format!("{what} {hex} set for all drawing tools"),
            None => "Nothing there has a fill – click without Shift to pick the color".to_owned(),
        });
    }

    /// The color of the flattened document (exactly what Save produces) at
    /// image point `at`. The document is flattened once and again only
    /// after it changed, so hovering costs one pixel lookup.
    fn sample_color(&mut self, at: Point) -> Option<Color> {
        let tab = self.tabs.active()?;
        let state = (tab.id, tab.editor.history_revision());
        let image = match &self.pipette_image {
            Some((shown, image)) if *shown == state => image.clone(),
            _ => {
                let image = Arc::new(render::render_document(tab.editor.document()));
                self.pipette_image = Some((state, image.clone()));
                image
            }
        };
        render::color_at(&image, at.x.floor() as i32, at.y.floor() as i32)
    }

    /// Pointer moved over the canvas (button pressed or not); also at
    /// window point `pos` for drags onto another tab.
    pub fn canvas_pointer_move(&mut self, at: Point, mods: Modifiers, tolerance: f32, pos: Pos2) {
        if self.tab_drag.is_some() {
            self.tab_drag_move(pos);
            return;
        }
        if self.canvas_pressed && self.begin_tab_drag(pos, false, Self::canvas_payload) {
            return;
        }
        if self.tabs.editor().map(Editor::tool) == Some(ToolKind::Pipette) {
            // Live preview of the color under the pointer, next to the cursor.
            self.pipette_hover = self.sample_color(at);
            return;
        }
        let dragging = {
            let Some(session) = self.tabs.editor_mut() else {
                return;
            };
            session.pointer_move(at, mods);
            session.is_dragging()
        };
        // Hovering only changes the cursor; dragging changes shapes.
        if dragging {
            self.refresh_canvas();
        }
        self.update_cursor(at, tolerance);
    }

    /// Left button released on the canvas (at window point `pos`).
    pub fn canvas_pointer_up(&mut self, at: Point, mods: Modifiers, pos: Pos2) {
        self.canvas_pressed = false;
        self.drag_blocked = false;
        if self.tab_drag_release(pos) {
            return;
        }
        self.edit(|e| e.pointer_up(at, mods));
    }

    /// Sets the canvas cursor for image point `at` as the editor decides it
    /// (resize handle, move, crosshair…).
    fn update_cursor(&mut self, at: Point, tolerance: f32) {
        if let Some(cursor) = self.tabs.editor().map(|e| e.cursor_at(at, tolerance)) {
            self.canvas_cursor = super::canvas::cursor_icon(cursor);
        }
    }

    // ----------------------------------------------------------------------
    // Undo, rotate, flip.

    /// Undo (`undo`) or redo of the active tab's last step; rotate/flip
    /// steps go through [`Self::transform_image`].
    fn undo_redo(&mut self, undo: bool) {
        if self.transform_busy {
            self.set_status("Please wait – transforming the image…");
            return;
        }
        // Rotate/flip steps transform the pixels on a worker thread.
        if self
            .tabs
            .editor()
            .and_then(|e| e.next_image_transform(undo))
            .is_some()
        {
            self.transform_image(if undo {
                ImageStep::Undo
            } else {
                ImageStep::Redo
            });
            return;
        }
        let label = self
            .edit(|e| if undo { e.undo() } else { e.redo() })
            .flatten();
        match (label, undo) {
            (Some(label), true) => self.set_status(format!("Undo: {label}")),
            (Some(label), false) => self.set_status(format!("Redo: {label}")),
            (None, true) => self.set_status("Nothing to undo"),
            (None, false) => self.set_status("Nothing to redo"),
        }
    }

    /// Rotates/flips the image with its annotations, or undoes/redoes such a
    /// step. The pixels (up to hundreds of MB for multi-monitor shots) are
    /// transformed and uploaded on a worker thread; the document is updated
    /// when they are ready (also if its tab is in the background by then).
    /// If the document changes meanwhile (another edit) or its tab is
    /// closed, the result is dropped.
    fn transform_image(&mut self, step: ImageStep) {
        if self.transform_busy {
            self.set_status("Please wait – transforming the image…");
            return;
        }
        let prepared = self.edit(|e| {
            // Commit typing first: the history must not change while the worker runs.
            e.finish_text_edit();
            let transform = match step {
                ImageStep::Apply(transform) => Some(transform),
                ImageStep::Undo => e.next_image_transform(true),
                ImageStep::Redo => e.next_image_transform(false),
            }?;
            Some((transform, e.document().shared_image(), e.history_revision()))
        });
        let Some(Some((transform, image, revision))) = prepared else {
            return;
        };
        let Some(tab_id) = self.active_tab_id() else {
            return;
        };
        self.transform_busy = true;
        let ctx = self.ctx.clone();
        self.spawn_worker_with_recovery(
            "transform",
            move || {
                let start = Instant::now();
                let image = transform.apply_image(&image);
                let shown = TiledImage::new(&ctx, "document", &image, textures::PIXELATED);
                tracing::info!(
                    "{} ({step:?}): {}x{} in {:.1} ms",
                    transform.label(),
                    image.width(),
                    image.height(),
                    start.elapsed().as_secs_f64() * 1000.0
                );
                (image, shown)
            },
            move |app, (image, shown)| {
                app.transform_busy = false;
                app.finish_transform(step, transform, image, shown, tab_id, revision);
            },
            |app| app.transform_busy = false,
        );
    }

    /// Second half of [`Self::transform_image`], on the UI thread. The
    /// tab may be in the background by now; it is then updated unseen.
    fn finish_transform(
        &mut self,
        step: ImageStep,
        transform: ImageTransform,
        image: RgbaImage,
        shown: TiledImage,
        tab_id: u64,
        revision: u64,
    ) {
        let active = self.active_tab_id() == Some(tab_id);
        let Some(tab) = self.tabs.by_id_mut(tab_id) else {
            return;
        };
        let editor = &mut tab.editor;
        if revision != editor.history_revision() {
            self.set_status("Image changed meanwhile – rotate/flip skipped");
            return;
        }
        match step {
            ImageStep::Apply(transform) => editor.transform_image(transform, Some(image)),
            ImageStep::Undo | ImageStep::Redo => {
                let undo = matches!(step, ImageStep::Undo);
                editor.prepare_undo_redo(undo, image);
                if undo {
                    editor.undo();
                } else {
                    editor.redo();
                }
            }
        }
        let doc = editor.document();
        let (width, height) = (doc.width(), doc.height());
        // The textures are ready too: shown without uploading the pixels again.
        tab.image_revision = doc.image_revision();
        tab.image = Some(shown);
        tab.canvas.dirty = true;
        // Keep the zoom level; the image may have changed its shape.
        tab.view_request = Some(ViewRequest::Center);
        if active {
            self.refresh_canvas();
        }
        // `transform` is what was done to the pixels; an undo names the step it reverted.
        let action = match step {
            ImageStep::Apply(_) => format!("Done: {}", transform.label()),
            ImageStep::Undo => format!("Undo: {}", transform.inverse().label()),
            ImageStep::Redo => format!("Redo: {}", transform.label()),
        };
        self.set_status(format!("{action} – image is now {width}x{height}"));
    }

    // ----------------------------------------------------------------------
    // Capture.

    /// Starts a capture on a worker thread. If the editor is on screen it is
    /// hidden first, and the worker waits for the compositor to remove it
    /// (one `DwmFlush`, typically under one frame) instead of a fixed delay.
    pub fn start_capture(&mut self, mode: CaptureMode, clock: CaptureClock) {
        if self.capture_busy {
            return;
        }
        self.capture_busy = true;
        clock.mark("event loop reached");
        // The capture result replaces the start-up card.
        self.about = None;
        // Ask the OS: the flag misses minimizing from outside.
        let on_screen = self.editor_visible && self.editor_hwnd.is_none_or(platform::is_on_screen);
        self.restore_editor = on_screen;
        if let Some(hwnd) = self.editor_hwnd.filter(|_| on_screen) {
            if mode == CaptureMode::Region {
                // Cloaking is instant, while hiding blocks ~25 ms (Windows hands
                // activation to another app). The topmost overlay covers the
                // editor anyway; `present_editor` uncloaks it afterwards.
                platform::set_cloaked(hwnd, true);
                clock.mark("editor cloaked");
            } else {
                // Window capture needs the editor really gone, so that the
                // window behind it becomes the active one.
                platform::disable_window_transitions(hwnd);
                platform::hide_window(hwnd);
                self.editor_visible = false;
                clock.mark("editor hidden");
            }
        }
        let capturer = self.capturer.clone();
        let ctx = self.ctx.clone();
        self.spawn_worker_with_recovery(
            "capture",
            move || {
                if on_screen {
                    platform::wait_for_compositor();
                    clock.mark("editor gone from screen");
                }
                run_capture(&ctx, &capturer, mode, clock)
            },
            move |app, result| app.capture_finished(mode, result, clock),
            // Without this, every further capture would be ignored as "busy".
            move |app| {
                app.capture_busy = false;
                if on_screen {
                    app.present_editor();
                }
            },
        );
    }

    /// Second half of [`Self::start_capture`], on the UI thread: opens the
    /// screenshot, or for a region capture the overlay (the capture stays
    /// busy until [`Self::region_finished`]).
    fn capture_finished(
        &mut self,
        mode: CaptureMode,
        result: Result<CaptureOutcome, CaptureError>,
        clock: CaptureClock,
    ) {
        clock.mark("back on UI thread");
        match result {
            Ok(CaptureOutcome::Document(prepared)) => {
                self.capture_busy = false;
                self.present_editor();
                self.open_document(prepared);
            }
            Ok(CaptureOutcome::Frozen(frozen)) => {
                self.overlay.open(frozen, clock);
                self.set_overlay_escape(true);
            }
            Err(err) => {
                self.capture_busy = false;
                self.present_editor();
                self.set_error(format!("Capture ({}) failed: {err}", mode.label()));
            }
        }
    }

    /// The region overlay was confirmed (`Some`) or cancelled (`None`).
    fn region_finished(&mut self, result: Option<CapturedImage>) {
        // On cancel, a hidden/minimized editor stays so; the app that was
        // active before gets activation back instead.
        let refocus_previous = result.is_none() && !self.restore_editor;
        self.close_overlay(refocus_previous);
        self.capture_busy = false;
        match result {
            Some(captured) => {
                tracing::info!(
                    "region captured: {}x{} at ({}, {})",
                    captured.image.width(),
                    captured.image.height(),
                    captured.origin.x,
                    captured.origin.y
                );
                self.present_editor();
                let document = Document::from_capture(captured, CaptureMode::Region);
                self.open_document(PreparedDocument::new(&self.ctx, document));
            }
            None => {
                tracing::info!("region capture cancelled");
                if self.restore_editor {
                    self.present_editor();
                }
            }
        }
    }

    /// Hides the region overlay; every exit path (confirm, cancel, failure)
    /// goes through here so the temporary Esc hotkey never outlives it.
    fn close_overlay(&mut self, refocus_previous: bool) {
        self.overlay.close(refocus_previous);
        self.set_overlay_escape(false);
    }

    /// Registers/unregisters Esc as a global hotkey for the region overlay.
    fn set_overlay_escape(&self, active: bool) {
        if let Some(hotkeys) = &self.hotkeys {
            hotkeys.set_escape(active);
        }
    }

    /// Shows the editor (if it should be visible) and brings it to the front.
    fn present_editor(&mut self) {
        if let Some(hwnd) = self.editor_hwnd {
            platform::set_cloaked(hwnd, false);
        }
        if std::mem::take(&mut self.in_tray) {
            if let Some(tray) = &self.tray {
                tray.set_visible(false);
            }
        }
        self.editor_visible = true;
        // The visibility change is applied with the next frame; focus afterwards.
        self.focus_editor_at = Some(Instant::now() + Duration::from_millis(30));
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }
}

impl Drop for App {
    /// After the graphics device was lost the app is dropped by the panic
    /// that follows (see [`super::gpu`]): keep the tabs for the restart.
    fn drop(&mut self) {
        if !super::gpu::is_lost() {
            return;
        }
        super::gpu::set_in_tray(self.in_tray);
        let (tabs, active) = self.session_snapshot();
        session::save(&tabs, active);
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.logic();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.host_ui(ui);
    }
}

/// The editor viewport's id.
pub fn editor_id() -> ViewportId {
    ViewportId::from_hash_of("editor")
}

/// The id of the settings window opened from the tray icon.
fn settings_id() -> ViewportId {
    ViewportId::from_hash_of("settings")
}

/// Name of the egui font registered for `font`.
/// The egui theme for the setting.
fn theme_preference(theme: Theme) -> egui::ThemePreference {
    match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    }
}

fn edit_font_name(font: &Font) -> String {
    format!("edit:{}:{}:{}", font.family, font.bold, font.italic)
}

/// Background part of a capture (runs on a worker thread).
fn run_capture(
    ctx: &egui::Context,
    capturer: &Capturer,
    mode: CaptureMode,
    clock: CaptureClock,
) -> Result<CaptureOutcome, CaptureError> {
    let captured = match mode {
        CaptureMode::Region => {
            // Captured straight into the buffer the overlay will display.
            let frame = capturer.capture_desktop(FrozenPixels::new)?;
            clock.mark("desktop captured");
            let frozen = FrozenDesktop::new(ctx, frame);
            clock.mark("desktop prepared");
            return Ok(CaptureOutcome::Frozen(frozen));
        }
        CaptureMode::FullScreen => capturer.capture_screen()?,
        CaptureMode::ActiveWindow => capturer.capture_active_window()?,
    };
    clock.mark("desktop captured");
    Ok(CaptureOutcome::Document(PreparedDocument::new(
        ctx,
        Document::from_capture(captured, mode),
    )))
}

/// A native window (Win32 `HWND`) as the parent of a dialog.
pub struct ParentWindow(isize);

impl raw_window_handle::HasWindowHandle for ParentWindow {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        #[cfg(windows)]
        {
            let hwnd = std::num::NonZeroIsize::new(self.0)
                .ok_or(raw_window_handle::HandleError::Unavailable)?;
            let raw = raw_window_handle::RawWindowHandle::Win32(
                raw_window_handle::Win32WindowHandle::new(hwnd),
            );
            // SAFETY: the handle belongs to the editor window, which lives
            // as long as the app (the dialog is modal and returns first).
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
        }
        #[cfg(not(windows))]
        {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }
}

impl raw_window_handle::HasDisplayHandle for ParentWindow {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        #[cfg(windows)]
        {
            Ok(raw_window_handle::DisplayHandle::windows())
        }
        #[cfg(not(windows))]
        {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }
}
