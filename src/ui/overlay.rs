//! Region capture overlay: shows the frozen desktop and lets the user select.
//!
//! The overlay is a borderless, always-on-top viewport covering the whole
//! virtual desktop. It is created hidden at startup and reused for every
//! capture: showing an existing native window is far cheaper than creating
//! a window and its GPU surface each time. Between captures it shrinks to a
//! single pixel: a surface the size of the virtual desktop (swap chain plus
//! multisampling buffer) holds hundreds of megabytes, which on integrated
//! graphics is system RAM. A capture resizes it before its first frame.
//! (After the first capture the graphics driver may keep that memory for
//! reuse; only destroying the window would return it, at about 150 ms more
//! latency per capture.)
//!
//! A re-shown window would briefly display its last frame (the previous
//! screenshot), so the overlay is shown *cloaked* and revealed once it has
//! drawn the new frame.
//!
//! All geometry is in physical pixels (= frozen image pixels); egui works
//! in points, so positions are converted with the window's scale factor.
//! The selection logic lives in [`crate::capture::Selection`].

use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, ColorImage, CursorIcon, FontId, Pos2, Rect, Stroke,
    StrokeKind, ViewportBuilder, ViewportId,
};

use super::textures::TiledImage;
use super::theme::{self, ACCENT};
use crate::capture::{CaptureClock, CapturedImage, DesktopFrame, Selection};
use crate::geometry::{IPoint, IRect};
use crate::platform;

/// Title of the overlay window (also used to find its native handle).
const TITLE: &str = "EasyScreenShotMaker – select a region";
/// Pixels shown in the magnifier (square, the pointer's pixel in the middle).
const ZOOM_SOURCE: i32 = 15;

/// Pixel storage of a frozen desktop: captured straight into the memory
/// the overlay's texture is made of, so no copy is needed between capture
/// and screen.
pub struct FrozenPixels(Vec<Color32>);

impl FrozenPixels {
    /// A zeroed buffer of `width`×`height` pixels (allocated as zeroed
    /// memory, which costs nothing until the capture writes it).
    pub fn new(width: u32, height: u32) -> Self {
        let zeroed = vec![0u32; width as usize * height as usize];
        Self(bytemuck::cast_vec(zeroed))
    }
}

impl AsMut<[u8]> for FrozenPixels {
    fn as_mut(&mut self) -> &mut [u8] {
        bytemuck::cast_slice_mut(&mut self.0)
    }
}

/// The frozen pixels, shared by the texture and the crop of the selection.
pub struct SharedPixels(Arc<ColorImage>);

impl AsRef<[u8]> for SharedPixels {
    fn as_ref(&self) -> &[u8] {
        bytemuck::cast_slice(&self.0.pixels)
    }
}

/// A frozen desktop with its texture, prepared off the UI thread.
pub struct FrozenDesktop {
    pub frame: DesktopFrame<SharedPixels>,
    pub image: TiledImage,
}

impl FrozenDesktop {
    /// Uploads a captured desktop (can run on any thread). The capture is
    /// opaque, so its straight-alpha pixels are valid premultiplied ones.
    pub fn new(ctx: &egui::Context, frame: DesktopFrame<FrozenPixels>) -> Self {
        let DesktopFrame {
            pixels,
            width,
            height,
            origin,
            timestamp,
        } = frame;
        let pixels = Arc::new(ColorImage::new([width as usize, height as usize], pixels.0));
        // Uploaded as is (no smoothing or mipmaps needed at 1:1, and the
        // magnifier shows whole pixels); tiled only beyond the GPU limit.
        let options = egui::TextureOptions::NEAREST;
        let image =
            TiledImage::shared(ctx, "frozen", pixels.clone(), options).unwrap_or_else(|| {
                TiledImage::from_premultiplied(
                    ctx,
                    "frozen",
                    width,
                    height,
                    bytemuck::cast_slice(&pixels.pixels),
                    options,
                )
            });
        Self {
            frame: DesktopFrame {
                pixels: SharedPixels(pixels),
                width,
                height,
                origin,
                timestamp,
            },
            image,
        }
    }
}

/// One region selection, from showing the overlay to confirm/cancel.
struct Session {
    frozen: FrozenDesktop,
    selection: Selection,
    clock: CaptureClock,
    /// Frames drawn since the overlay was shown.
    frames: u32,
    /// The overlay is on screen (no longer cloaked).
    revealed: bool,
}

/// The region overlay window, hidden between captures.
#[derive(Default)]
pub struct RegionOverlay {
    session: Option<Session>,
    /// Native window handle, once the window exists.
    hwnd: Option<isize>,
    /// The window that was active before the overlay opened (to hand
    /// activation back on cancel).
    previous_foreground: Option<isize>,
    /// The selection ended: the captured region, or `None` if cancelled.
    finished: Option<Option<CapturedImage>>,
}

impl RegionOverlay {
    fn id() -> ViewportId {
        ViewportId::from_hash_of("region-overlay")
    }

    /// Shows `frozen` over the virtual desktop area it covers. The result
    /// is picked up with [`Self::take_result`].
    pub fn open(&mut self, frozen: FrozenDesktop, clock: CaptureClock) {
        self.previous_foreground = platform::foreground_handle();
        self.finished = None;
        let area = area_of(&frozen.frame);
        if let Some(hwnd) = self.hwnd {
            platform::set_cloaked(hwnd, true);
            platform::place_topmost(hwnd, area);
        }
        clock.mark("overlay placed");
        self.session = Some(Session {
            selection: Selection::new(area.width, area.height),
            frozen,
            clock,
            frames: 0,
            revealed: false,
        });
        tracing::info!("overlay shown");
    }

    /// Cancels the open selection because Esc arrived through the global
    /// hotkey (the overlay may not have keyboard focus).
    pub fn cancel_from_hotkey(&mut self) {
        if self.session.is_some() && self.finished.is_none() {
            tracing::info!("esc received via: global hotkey");
            self.finished = Some(None);
        }
    }

    /// The outcome once the selection was confirmed or cancelled.
    pub fn take_result(&mut self) -> Option<Option<CapturedImage>> {
        self.finished.take()
    }

    /// Hides the overlay and releases the frozen image. With `refocus`, the
    /// window that was active before the overlay opened gets activation back.
    pub fn close(&mut self, refocus: bool) {
        // A drag cancelled by Esc still holds the mouse capture.
        platform::release_mouse_capture();
        let was_open = self.session.take().is_some();
        self.finished = None;
        if let Some(hwnd) = self.hwnd {
            // Hidden at once; the viewport follows with the next frame.
            platform::set_cloaked(hwnd, true);
            shrink(hwnd);
        }
        let previous = self.previous_foreground.take();
        if refocus {
            // Allowed: the overlay (this process) held the foreground until now.
            if let Some(handle) = previous {
                platform::bring_to_foreground(handle);
            }
        }
        if was_open {
            tracing::info!("overlay closed");
        }
    }

    /// Keeps the overlay viewport alive (call every frame) and draws the
    /// selection while one is in progress.
    pub fn show(&mut self, ctx: &egui::Context) {
        let open = self.session.is_some() && self.finished.is_none();
        let builder = ViewportBuilder::default()
            .with_title(TITLE)
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(open);
        ctx.show_viewport_immediate(Self::id(), builder, |ui, _| self.frame(ui));
    }

    fn frame(&mut self, ui: &mut egui::Ui) {
        if self.hwnd.is_none() {
            self.hwnd = platform::find_thread_window(TITLE);
            if let Some(hwnd) = self.hwnd {
                platform::disable_window_transitions(hwnd);
                shrink(hwnd);
                if let Some(session) = &self.session {
                    platform::set_cloaked(hwnd, true);
                    platform::place_topmost(hwnd, area_of(&session.frozen.frame));
                }
                tracing::debug!("region overlay window ready");
            }
        }
        if self.finished.is_some() {
            return;
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let frame = &session.frozen.frame;
        let area = area_of(frame);

        // Wait until the window covers the desktop at the right size.
        let size = ctx
            .input(|i| i.viewport().inner_rect)
            .map(|r| r.size() * ppp);
        let placed =
            size.is_some_and(|s| (s - vec2(area.width as f32, area.height as f32)).length() < 1.5);
        if !placed {
            if let Some(hwnd) = self.hwnd {
                platform::place_topmost(hwnd, area);
            }
        }
        session.frames += 1;

        let result = draw_and_select(ui, session, ppp);
        if result.is_some() {
            self.finished = result;
            return;
        }

        if placed && !session.revealed {
            if session.frames >= 2 {
                // The previous frame (this capture, right size) is presented by now.
                if let Some(hwnd) = self.hwnd {
                    platform::wait_for_compositor();
                    platform::set_cloaked(hwnd, false);
                    session.clock.mark("overlay visible");
                    let activation = platform::bring_to_foreground(hwnd);
                    tracing::info!(
                        "foreground acquired: {} ({activation:?})",
                        activation.acquired()
                    );
                    session.clock.mark("overlay interactive");
                }
                session.revealed = true;
            } else {
                session.clock.mark("overlay first frame drawn");
            }
        }
        if !session.revealed {
            ctx.request_repaint();
        }
    }
}

/// The desktop area a frame covers.
fn area_of<B>(frame: &DesktopFrame<B>) -> IRect {
    IRect::new(frame.origin.x, frame.origin.y, frame.width, frame.height)
}

/// Shrinks the (cloaked) overlay to one pixel between captures, so its GPU
/// surface no longer holds a desktop-sized frame.
fn shrink(hwnd: isize) {
    let origin = platform::virtual_screen().map_or((0, 0), |desktop| (desktop.x, desktop.y));
    platform::place_topmost(hwnd, IRect::new(origin.0, origin.1, 1, 1));
}

/// Draws the frozen desktop and the selection, and handles the input.
/// Returns the outcome once the user confirmed (`Some(Some)`) or
/// cancelled (`Some(None)`).
fn draw_and_select(
    ui: &mut egui::Ui,
    session: &mut Session,
    ppp: f32,
) -> Option<Option<CapturedImage>> {
    let screen = ui.max_rect();
    let response = ui.interact(
        screen,
        ui.scope_id().with("overlay"),
        egui::Sense::click_and_drag(),
    );
    let to_points = |px: f32| px / ppp;
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let pixel =
        pointer.map(|p| IPoint::new((p.x * ppp).floor() as i32, (p.y * ppp).floor() as i32));

    // Input.
    let (pressed, released, secondary, escape) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.secondary_pressed(),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if escape {
        tracing::info!("esc received via: focus");
        return Some(None);
    }
    if secondary {
        return Some(None);
    }
    if let Some(p) = pixel {
        if pressed {
            session.selection.press(p);
        } else if session.selection.is_dragging() {
            if released {
                // Too small (an accidental click): keep the overlay open.
                if let Some(rect) = session.selection.release(p) {
                    return Some(session.frozen.frame.crop(rect));
                }
            } else {
                session.selection.drag_to(p);
            }
        }
    }
    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    let _ = response;

    // Frozen desktop, 1 image pixel = 1 physical pixel.
    let painter = ui.painter();
    session
        .frozen
        .image
        .paint(painter, pos2(0.0, 0.0), 1.0 / ppp, Color32::WHITE);

    // Dimming outside the selection (a translucent layer; the frozen
    // pixels are never touched).
    let dim = Color32::from_black_alpha(0x80);
    let selection = session.selection.rect().map(|r| {
        Rect::from_min_size(
            pos2(to_points(r.x as f32), to_points(r.y as f32)),
            vec2(to_points(r.width as f32), to_points(r.height as f32)),
        )
    });
    match selection {
        None => {
            painter.rect_filled(screen, 0.0, dim);
        }
        Some(sel) => {
            for part in [
                Rect::from_min_max(screen.min, pos2(screen.max.x, sel.min.y)),
                Rect::from_min_max(pos2(screen.min.x, sel.max.y), screen.max),
                Rect::from_min_max(pos2(screen.min.x, sel.min.y), pos2(sel.min.x, sel.max.y)),
                Rect::from_min_max(pos2(sel.max.x, sel.min.y), pos2(screen.max.x, sel.max.y)),
            ] {
                if part.is_positive() {
                    painter.rect_filled(part, 0.0, dim);
                }
            }
        }
    }

    // Crosshair guides through the pointer's pixel.
    let one = to_points(1.0);
    if let Some(p) = pixel {
        let guide = ACCENT.gamma_multiply(0.6);
        let (gx, gy) = (to_points(p.x as f32), to_points(p.y as f32));
        painter.rect_filled(
            Rect::from_min_size(pos2(gx, screen.min.y), vec2(one, screen.height())),
            0.0,
            guide,
        );
        painter.rect_filled(
            Rect::from_min_size(pos2(screen.min.x, gy), vec2(screen.width(), one)),
            0.0,
            guide,
        );
    }

    // Selection border (outside the selected pixels) and its size.
    if let (Some(sel), Some(r)) = (selection, session.selection.rect()) {
        painter.rect_stroke(
            sel.expand(one / 2.0),
            0.0,
            Stroke::new(one, ACCENT),
            StrokeKind::Middle,
        );
        let text = format!("{} × {}", r.width, r.height);
        let label = label_size(painter, &text);
        let above = sel.min.y - label.y - 4.0;
        let y = if above >= 0.0 { above } else { sel.min.y + 4.0 };
        let x = sel.min.x.min(screen.max.x - label.x).max(0.0);
        paint_label(painter, pos2(x, y), &text);
    }

    // Magnifier and pixel position next to the pointer.
    if let (Some(pointer), Some(p)) = (pointer, pixel) {
        let frame = &session.frozen.frame;
        let size = vec2(120.0, 142.0);
        let offset = 24.0;
        let x = if pointer.x + offset + size.x > screen.max.x {
            pointer.x - offset - size.x
        } else {
            pointer.x + offset
        };
        let y = if pointer.y + offset + size.y > screen.max.y {
            pointer.y - offset - size.y
        } else {
            pointer.y + offset
        };
        let card = Rect::from_min_size(pos2(x, y), size);
        painter.rect_filled(card, 4.0, Color32::from_black_alpha(0xd0));
        let zoom = Rect::from_min_size(card.min, vec2(size.x, size.x));
        // Shifted inwards at the image edges.
        let sx = (p.x - ZOOM_SOURCE / 2).clamp(0, (frame.width as i32 - ZOOM_SOURCE).max(0));
        let sy = (p.y - ZOOM_SOURCE / 2).clamp(0, (frame.height as i32 - ZOOM_SOURCE).max(0));
        let source = Rect::from_min_size(
            pos2(sx as f32, sy as f32),
            vec2(ZOOM_SOURCE as f32, ZOOM_SOURCE as f32),
        );
        session.frozen.image.paint_part(
            &painter.with_clip_rect(zoom),
            source,
            zoom,
            Color32::WHITE,
        );
        let cell = size.x / ZOOM_SOURCE as f32;
        let marker = Rect::from_min_size(
            zoom.min + vec2((p.x - sx) as f32 * cell, (p.y - sy) as f32 * cell),
            vec2(cell, cell),
        );
        painter.rect_stroke(marker, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
        painter.text(
            pos2(card.center().x, zoom.max.y + 3.0),
            Align2::CENTER_TOP,
            format!("{}, {}", frame.origin.x + p.x, frame.origin.y + p.y),
            FontId::proportional(12.0),
            Color32::WHITE,
        );
    }

    // Usage hint in the top-left corner of the primary monitor, i.e. at
    // desktop (0, 0), which may be anywhere in a multi-monitor image.
    if !session.selection.is_dragging() {
        let origin = session.frozen.frame.origin;
        let at = pos2(
            to_points(-origin.x as f32) + 12.0,
            to_points(-origin.y as f32) + 12.0,
        );
        paint_label(
            painter,
            at,
            "Drag to select, release to capture · Esc / right-click to cancel",
        );
    }
    None
}

fn label_size(painter: &egui::Painter, text: &str) -> egui::Vec2 {
    painter
        .layout_no_wrap(text.to_owned(), FontId::proportional(12.0), Color32::WHITE)
        .size()
        + vec2(12.0, 6.0)
}

/// White text on a dark rounded box with its top-left corner at `at`.
fn paint_label(painter: &egui::Painter, at: Pos2, text: &str) {
    let galley =
        painter.layout_no_wrap(text.to_owned(), FontId::proportional(12.0), Color32::WHITE);
    let rect = Rect::from_min_size(at, galley.size() + vec2(12.0, 6.0));
    painter.rect_filled(rect, 3.0, theme::LABEL_BG);
    painter.galley(at + vec2(6.0, 3.0), galley, Color32::WHITE);
}
