//! Windows capture backend: DXGI desktop duplication, falling back to GDI.
//!
//! Measured on a 3-monitor 6400×1440 desktop: a GDI `BitBlt` of the virtual
//! screen takes ~55 ms, while duplicating every output and reading back one
//! frame each takes ~5 ms per monitor. The expensive part of DXGI is creating
//! the D3D11 device (~150 ms), so [`Backend::warm_up`] does that once at
//! startup and the device is reused for every capture.
//!
//! Duplication is set up per capture (about 1 ms per output): a long-lived
//! duplication would only deliver *changed* frames, so a static desktop would
//! leave nothing to read. The first frame after `DuplicateOutput` carries no
//! image (`LastPresentTime == 0`); the real one follows within a few ms.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use super::compose::{compose, PixelFormat, Source};
use super::CaptureError;
use crate::geometry::IRect;
use crate::platform;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_FLAG, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice3, IDXGIFactory1, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};

/// How long to wait for the first real frame of every output before giving
/// up on DXGI for this capture.
const FRAME_TIMEOUT: Duration = Duration::from_millis(150);

/// Capture backend state, kept between captures.
pub struct Backend {
    dxgi: Option<Dxgi>,
    /// DXGI cannot duplicate this system's outputs (e.g. some hybrid-GPU
    /// laptops); use GDI from now on.
    dxgi_unsupported: bool,
    /// Gives up on DXGI after repeated failures, so every capture does not
    /// pay for a failed attempt (and a ~150 ms device rebuild) before GDI.
    health: DxgiHealth,
}

/// When DXGI is worth trying: one failure may be transient (or a monitor
/// change, after which the device is rebuilt), but a second one in a row
/// switches to GDI until the monitor layout changes.
#[derive(Debug, Default)]
struct DxgiHealth {
    /// Consecutive failed DXGI captures.
    failures: u32,
    /// Monitor layout on which DXGI kept failing.
    disabled_for: Option<Vec<IRect>>,
}

impl DxgiHealth {
    const MAX_FAILURES: u32 = 2;

    /// Whether to try DXGI with the current monitor `layout`.
    fn allows(&mut self, layout: &[IRect]) -> bool {
        match &self.disabled_for {
            Some(disabled) if disabled == layout => false,
            Some(_) => {
                tracing::info!("monitor layout changed, trying DXGI capture again");
                *self = Self::default();
                true
            }
            None => true,
        }
    }

    fn succeeded(&mut self) {
        self.failures = 0;
    }

    /// Records a failure; returns `true` if DXGI is now disabled.
    fn failed(&mut self, layout: &[IRect]) -> bool {
        self.failures += 1;
        if self.failures < Self::MAX_FAILURES {
            return false;
        }
        self.disabled_for = Some(layout.to_vec());
        true
    }
}

impl Backend {
    /// Creates the backend without touching the GPU yet.
    pub fn new() -> Self {
        Self {
            dxgi: None,
            dxgi_unsupported: false,
            health: DxgiHealth::default(),
        }
    }

    /// Creates the D3D11 device(s) up front so the first capture is fast.
    pub fn warm_up(&mut self) {
        if self.dxgi.is_some() || self.dxgi_unsupported {
            return;
        }
        let start = Instant::now();
        match Dxgi::new() {
            Ok(dxgi) => {
                tracing::info!(
                    "DXGI capture ready ({} adapter(s)) in {:.1} ms",
                    dxgi.adapters.len(),
                    start.elapsed().as_secs_f64() * 1000.0
                );
                self.dxgi = Some(dxgi);
            }
            Err(err) => {
                tracing::warn!("DXGI capture unavailable, using GDI: {err}");
                self.dxgi_unsupported = true;
            }
        }
    }

    /// Captures the whole virtual desktop into the buffer returned by
    /// `alloc(width, height)`. Returns the captured desktop rectangle.
    pub fn capture<B: AsMut<[u8]>>(
        &mut self,
        alloc: impl FnOnce(u32, u32) -> B,
    ) -> Result<(IRect, B), CaptureError> {
        let layout = platform::monitors();
        if self.health.allows(&layout) {
            // Rebuilds the device dropped after an earlier failure (no-op if
            // it still exists or DXGI is unsupported).
            self.warm_up();
        }
        if let Some(dxgi) = &self.dxgi {
            let start = Instant::now();
            match dxgi.grab(&layout) {
                Ok(outputs) => {
                    self.health.succeeded();
                    let grabbed = start.elapsed();
                    let result = compose_outputs(&outputs, alloc);
                    let count = outputs.len();
                    drop(outputs);
                    dxgi.trim();
                    tracing::info!(
                        target: "latency",
                        "DXGI: {} output(s) read in {:.1} ms, composed in {:.1} ms",
                        count,
                        grabbed.as_secs_f64() * 1000.0,
                        (start.elapsed() - grabbed).as_secs_f64() * 1000.0
                    );
                    return result;
                }
                Err(err) => {
                    tracing::warn!("DXGI capture failed, falling back to GDI: {err}");
                    match err {
                        DxgiError::Api(e) if e.code() == DXGI_ERROR_UNSUPPORTED => {
                            self.dxgi = None;
                            self.dxgi_unsupported = true;
                        }
                        // Device lost or monitors changed: rebuild next time.
                        DxgiError::Api(e)
                            if [DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET]
                                .contains(&e.code()) =>
                        {
                            self.dxgi = None;
                        }
                        DxgiError::IncompleteCoverage => self.dxgi = None,
                        _ => {}
                    }
                    if self.health.failed(&layout) {
                        tracing::warn!(
                            "DXGI capture failed repeatedly, using GDI until the monitors change"
                        );
                        self.dxgi = None;
                    }
                }
            }
        }
        gdi_capture(alloc)
    }
}

/// Why a DXGI capture attempt failed (all cases fall back to GDI).
#[derive(Debug, thiserror::Error)]
enum DxgiError {
    #[error(transparent)]
    Api(#[from] windows::core::Error),
    #[error("an output is rotated")]
    Rotated,
    #[error("an output has an unexpected pixel format")]
    Format,
    #[error("no frame arrived within {FRAME_TIMEOUT:?}")]
    Timeout,
    #[error("the duplicated outputs do not cover the whole virtual desktop")]
    IncompleteCoverage,
}

/// A D3D11 device for one adapter that drives at least one monitor.
struct AdapterDevice {
    adapter: IDXGIAdapter1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}

struct Dxgi {
    adapters: Vec<AdapterDevice>,
}

// SAFETY: D3D11 devices and DXGI objects are free-threaded. The immediate
// context is not, but the backend sits behind the `Capturer`'s mutex, so only
// one thread at a time ever uses it.
unsafe impl Send for Dxgi {}

impl Dxgi {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: plain factory creation.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
        let mut adapters = Vec::new();
        for index in 0.. {
            // SAFETY: enumeration ends with DXGI_ERROR_NOT_FOUND.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
                break;
            };
            // SAFETY: as above; adapters without monitors need no device.
            if unsafe { adapter.EnumOutputs(0) }.is_err() {
                continue;
            }
            let (mut device, mut context) = (None, None);
            // With an explicit adapter, the driver type must be UNKNOWN. The
            // device has to live on the adapter that owns the outputs, because
            // `DuplicateOutput` only accepts a device of that adapter.
            // SAFETY: out pointers refer to live locals.
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    Default::default(),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut device),
                    None,
                    Some(&raw mut context),
                )
            }?;
            if let (Some(device), Some(context)) = (device, context) {
                adapters.push(AdapterDevice {
                    adapter,
                    device,
                    context,
                });
            }
        }
        if adapters.is_empty() {
            return Err(DXGI_ERROR_NOT_FOUND.into());
        }
        Ok(Self { adapters })
    }

    /// Lets the drivers release what they keep for reuse after a capture:
    /// the CPU-readable copies of all monitors, tens of megabytes of system
    /// memory (Microsoft recommends `Trim` whenever an app goes idle).
    fn trim(&self) {
        for adapter in &self.adapters {
            // SAFETY: the context and device are live; no capture is running
            // (the backend sits behind the capturer's mutex).
            unsafe {
                adapter.context.ClearState();
                adapter.context.Flush();
            }
            if let Ok(device) = adapter.device.cast::<IDXGIDevice3>() {
                // SAFETY: as above.
                unsafe { device.Trim() };
            }
        }
    }

    /// Reads one frame from every monitor in `layout` (see [`platform::monitors`]).
    fn grab(&self, layout: &[IRect]) -> Result<Vec<MappedOutput>, DxgiError> {
        // Duplicate all outputs first so their first frames are produced concurrently.
        let mut duplications = Vec::new();
        for adapter in &self.adapters {
            for index in 0.. {
                // SAFETY: enumeration ends with DXGI_ERROR_NOT_FOUND.
                let Ok(output) = (unsafe { adapter.adapter.EnumOutputs(index) }) else {
                    break;
                };
                // SAFETY: queries a live output.
                let desc = unsafe { output.GetDesc() }?;
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                // Frames of a rotated output arrive unrotated; `compose` only
                // copies rows, so let GDI (which sees the rotated desktop) handle it.
                if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                    && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED
                {
                    return Err(DxgiError::Rotated);
                }
                let r = desc.DesktopCoordinates;
                let rect = IRect::new(
                    r.left,
                    r.top,
                    r.right.abs_diff(r.left),
                    r.bottom.abs_diff(r.top),
                );
                let output: IDXGIOutput1 = output.cast()?;
                // SAFETY: the device belongs to the adapter owning this output.
                let duplication = unsafe { output.DuplicateOutput(&adapter.device) }?;
                duplications.push((adapter, rect, duplication));
            }
        }
        let rects: Vec<IRect> = duplications.iter().map(|(_, rect, _)| *rect).collect();
        if !covers_monitors(&rects, layout, platform::virtual_screen()) {
            return Err(DxgiError::IncompleteCoverage);
        }

        // Queue the GPU copies of all outputs before mapping any of them, so
        // the copies run concurrently instead of stalling one after another.
        let deadline = Instant::now() + FRAME_TIMEOUT;
        let copies = duplications
            .iter()
            .map(|(adapter, rect, duplication)| {
                copy_frame(adapter, duplication, deadline).map(|copy| (*adapter, *rect, copy))
            })
            .collect::<Result<Vec<_>, _>>()?;
        copies
            .into_iter()
            .map(|(adapter, rect, (staging, desc))| map_frame(adapter, rect, staging, &desc))
            .collect()
    }
}

/// Whether the duplicated outputs are exactly the monitors: a missing one in
/// the middle of a row would otherwise go unnoticed (same bounding box) and
/// end up black. Without a monitor list, only the bounding box is compared.
fn covers_monitors(outputs: &[IRect], monitors: &[IRect], virtual_screen: Option<IRect>) -> bool {
    let normalized = |rects: &[IRect]| {
        let mut rects: Vec<_> = rects
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect();
        rects.sort_unstable();
        rects.dedup(); // cloned displays share one rectangle
        rects
    };
    if monitors.is_empty() {
        let union = outputs.iter().copied().reduce(|a, b| a.union(&b));
        return union.is_some() && union == virtual_screen;
    }
    normalized(outputs) == normalized(monitors)
}

/// Copies the next real frame of `duplication` into a CPU-readable texture.
fn copy_frame(
    adapter: &AdapterDevice,
    duplication: &IDXGIOutputDuplication,
    deadline: Instant,
) -> Result<(ID3D11Texture2D, D3D11_TEXTURE2D_DESC), DxgiError> {
    let resource = acquire_first_frame(duplication, deadline)?;
    let copied = copy_to_staging(adapter, &resource);
    // SAFETY: a frame is held (acquired above); release it whatever happened.
    let released = unsafe { duplication.ReleaseFrame() };
    let copy = copied?;
    released?;
    Ok(copy)
}

/// Maps a staging texture for reading (waits for its GPU copy to finish).
fn map_frame(
    adapter: &AdapterDevice,
    rect: IRect,
    staging: ID3D11Texture2D,
    desc: &D3D11_TEXTURE2D_DESC,
) -> Result<MappedOutput, DxgiError> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: the staging texture has CPU read access; the out pointer is live.
    unsafe {
        adapter
            .context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
    }?;
    Ok(MappedOutput {
        context: adapter.context.clone(),
        staging,
        rect,
        data: mapped.pData.cast_const().cast::<u8>(),
        pitch: mapped.RowPitch as usize,
        rows: desc.Height as usize,
    })
}

/// Waits for the first frame that actually contains an image.
fn acquire_first_frame(
    duplication: &IDXGIOutputDuplication,
    deadline: Instant,
) -> Result<IDXGIResource, DxgiError> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: out pointers refer to live locals.
        match unsafe { duplication.AcquireNextFrame(timeout_ms, &raw mut info, &raw mut resource) }
        {
            Ok(()) => {}
            Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => return Err(DxgiError::Timeout),
            Err(err) => return Err(err.into()),
        }
        if info.LastPresentTime != 0 {
            if let Some(resource) = resource {
                return Ok(resource);
            }
        }
        // SAFETY: the empty frame acquired above is still held.
        unsafe { duplication.ReleaseFrame() }?;
    }
}

fn copy_to_staging(
    adapter: &AdapterDevice,
    resource: &IDXGIResource,
) -> Result<(ID3D11Texture2D, D3D11_TEXTURE2D_DESC), DxgiError> {
    let texture: ID3D11Texture2D = resource.cast()?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: the out pointer refers to a live local.
    unsafe { texture.GetDesc(&raw mut desc) };
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
        return Err(DxgiError::Format);
    }
    // Same size and format as the frame, but CPU-readable: staging textures
    // must not have bind or misc flags (the frame texture has both).
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    let mut staging = None;
    // SAFETY: valid descriptor and out pointer.
    unsafe {
        adapter
            .device
            .CreateTexture2D(&raw const desc, None, Some(&raw mut staging))
    }?;
    // Success without a texture should not happen; report it as a transient
    // error, which keeps the device (see `Backend::capture`).
    let staging = staging.ok_or(DxgiError::Api(DXGI_ERROR_ACCESS_LOST.into()))?;
    // SAFETY: both textures have the same size and format.
    unsafe { adapter.context.CopyResource(&staging, &texture) };
    Ok((staging, desc))
}

/// A monitor frame mapped into CPU memory; unmapped on drop.
struct MappedOutput {
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    /// Desktop rectangle of the monitor.
    rect: IRect,
    data: *const u8,
    pitch: usize,
    rows: usize,
}

impl MappedOutput {
    fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping stays valid until `drop` unmaps it and spans
        // `pitch * rows` bytes.
        unsafe { std::slice::from_raw_parts(self.data, self.pitch * self.rows) }
    }
}

impl Drop for MappedOutput {
    fn drop(&mut self) {
        // SAFETY: subresource 0 was mapped in `map_frame`.
        unsafe { self.context.Unmap(&self.staging, 0) };
    }
}

fn compose_outputs<B: AsMut<[u8]>>(
    outputs: &[MappedOutput],
    alloc: impl FnOnce(u32, u32) -> B,
) -> Result<(IRect, B), CaptureError> {
    let bounds = outputs
        .iter()
        .map(|o| o.rect)
        .reduce(|a, b| a.union(&b))
        .ok_or(CaptureError::NoMonitors)?;
    let sources: Vec<Source<'_>> = outputs
        .iter()
        .map(|o| Source {
            rect: o.rect.translated(-bounds.x, -bounds.y),
            data: o.bytes(),
            pitch: o.pitch,
            format: PixelFormat::Bgra,
        })
        .collect();
    let start = Instant::now();
    let mut buffer = alloc(bounds.width, bounds.height);
    tracing::debug!(
        target: "latency",
        "capture buffer allocated in {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    check_len(buffer.as_mut(), bounds)?;
    compose(buffer.as_mut(), bounds.width, bounds.height, &sources);
    Ok((bounds, buffer))
}

fn check_len(buffer: &[u8], bounds: IRect) -> Result<(), CaptureError> {
    let needed = bounds.width as usize * bounds.height as usize * 4;
    if buffer.len() < needed {
        return Err(CaptureError::Backend(format!(
            "capture buffer holds {} bytes, {needed} needed",
            buffer.len()
        )));
    }
    Ok(())
}

/// Captures the virtual screen with a single GDI `BitBlt` into a DIB section.
fn gdi_capture<B: AsMut<[u8]>>(
    alloc: impl FnOnce(u32, u32) -> B,
) -> Result<(IRect, B), CaptureError> {
    let bounds = platform::virtual_screen().ok_or(CaptureError::NoMonitors)?;
    let (w, h) = (bounds.width as i32, bounds.height as i32);
    let gdi_err = |what: &str| CaptureError::Backend(format!("GDI {what} failed"));

    let screen = ScreenDc::get().ok_or_else(|| gdi_err("GetDC"))?;
    let memory = MemoryDc::new(screen.0).ok_or_else(|| gdi_err("CreateCompatibleDC"))?;
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = -h; // top-down rows
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid DC, header and out pointer.
    let dib = unsafe {
        CreateDIBSection(
            Some(memory.0),
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            None,
            0,
        )
    }
    .map_err(|err| CaptureError::Backend(err.to_string()))?;
    let dib = Bitmap(dib);
    if bits.is_null() {
        return Err(gdi_err("CreateDIBSection"));
    }
    // SAFETY: both handles are live; the previous object is restored on drop.
    let _selected = Selected {
        dc: memory.0,
        previous: unsafe { SelectObject(memory.0, dib.0.into()) },
    };
    // The screen DC spans the whole virtual screen in desktop coordinates,
    // so the source origin is the (possibly negative) virtual screen corner.
    // SAFETY: both DCs are live; the bitmap covers the target rectangle.
    unsafe {
        BitBlt(
            memory.0,
            0,
            0,
            w,
            h,
            Some(screen.0),
            bounds.x,
            bounds.y,
            SRCCOPY,
        )
    }
    .map_err(|err| CaptureError::Backend(err.to_string()))?;

    let pitch = bounds.width as usize * 4;
    // SAFETY: the DIB section holds `h` top-down rows of `pitch` bytes and
    // lives until `dib` is dropped at the end of this function.
    let data =
        unsafe { std::slice::from_raw_parts(bits.cast_const().cast::<u8>(), pitch * h as usize) };
    let source = Source {
        rect: IRect::new(0, 0, bounds.width, bounds.height),
        data,
        pitch,
        format: PixelFormat::Bgra,
    };
    let mut buffer = alloc(bounds.width, bounds.height);
    check_len(buffer.as_mut(), bounds)?;
    compose(buffer.as_mut(), bounds.width, bounds.height, &[source]);
    // `_selected`, `dib`, `memory` and `screen` are released in reverse
    // declaration order, i.e. the bitmap is deselected before it is deleted.
    Ok((bounds, buffer))
}

/// Screen device context, released on drop.
struct ScreenDc(HDC);

impl ScreenDc {
    fn get() -> Option<Self> {
        // SAFETY: obtains the screen DC; released in `drop`.
        let dc = unsafe { GetDC(None) };
        (!dc.is_invalid()).then_some(Self(dc))
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: the DC was obtained with GetDC(None).
        unsafe { ReleaseDC(None, self.0) };
    }
}

/// Memory device context, deleted on drop.
struct MemoryDc(HDC);

impl MemoryDc {
    fn new(screen: HDC) -> Option<Self> {
        // SAFETY: `screen` is a live DC.
        let dc = unsafe { CreateCompatibleDC(Some(screen)) };
        (!dc.is_invalid()).then_some(Self(dc))
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: created by CreateCompatibleDC; failure leaks one DC at worst.
        let _ = unsafe { DeleteDC(self.0) };
    }
}

/// GDI bitmap, deleted on drop.
struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: the bitmap is no longer selected into a DC (see `Selected`).
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// Restores a DC's previously selected object on drop.
struct Selected {
    dc: HDC,
    previous: HGDIOBJ,
}

impl Drop for Selected {
    fn drop(&mut self) {
        // SAFETY: `previous` came from SelectObject on this DC.
        unsafe { SelectObject(self.dc, self.previous) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: IRect = IRect::new(0, 0, 1920, 1080);
    const MIDDLE: IRect = IRect::new(1920, 0, 2560, 1440);
    const RIGHT: IRect = IRect::new(4480, 0, 1920, 1080);

    #[test]
    fn coverage_needs_every_monitor() {
        let all = [LEFT, MIDDLE, RIGHT];
        let screen = Some(IRect::new(0, 0, 6400, 1440));
        assert!(covers_monitors(&[RIGHT, LEFT, MIDDLE], &all, screen));
        // Same bounding box, but the middle monitor is missing.
        assert!(!covers_monitors(&[LEFT, RIGHT], &all, screen));
        assert!(!covers_monitors(&[], &all, screen));
        // Cloned displays report the same rectangle twice.
        assert!(covers_monitors(&[LEFT, LEFT], &[LEFT], Some(LEFT)));
        // Unknown monitor list: bounding box only.
        assert!(covers_monitors(
            &[LEFT, RIGHT],
            &[],
            screen.map(|_| IRect::new(0, 0, 6400, 1080))
        ));
        assert!(!covers_monitors(&[], &[], screen));
    }

    #[test]
    fn dxgi_is_disabled_after_repeated_failures_until_the_layout_changes() {
        let one = [LEFT];
        let two = [LEFT, MIDDLE];
        let mut health = DxgiHealth::default();
        assert!(health.allows(&one));
        assert!(!health.failed(&one), "one failure is retried");
        health.succeeded();
        assert!(!health.failed(&one), "count starts over after a success");
        assert!(health.failed(&one), "second failure in a row disables");
        assert!(!health.allows(&one));
        assert!(!health.allows(&one), "stays disabled");
        assert!(
            health.allows(&two),
            "a new monitor layout gets a new chance"
        );
        assert!(!health.failed(&two));
    }
}
