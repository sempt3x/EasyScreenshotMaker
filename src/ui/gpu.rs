//! Loss of the graphics device: Windows resets or removes the Direct3D
//! device when the driver times out, is updated or crashes, or the GPU goes
//! away. egui-wgpu cannot recover from that; its next frame panics ("Failed
//! to create staging buffer ..."). The app then saves the open tabs and
//! starts itself again (see [`super::run`]) instead of showing a crash.

use std::sync::atomic::{AtomicBool, Ordering};

use eframe::wgpu;

use crate::logging;

static LOST: AtomicBool = AtomicBool::new(false);
/// The editor was closed to the tray when the device was lost.
static IN_TRAY: AtomicBool = AtomicBool::new(false);

/// Watches `device` for its loss.
pub fn watch(device: &wgpu::Device) {
    device.set_device_lost_callback(|reason, message| {
        // Destroyed: dropped on purpose (at quit).
        if reason == wgpu::DeviceLostReason::Destroyed {
            return;
        }
        tracing::error!("graphics device lost ({reason:?}): {message}");
        LOST.store(true, Ordering::SeqCst);
        // The panic that follows is expected: no crash dialog.
        logging::expect_crash();
    });
}

/// Whether the graphics device was lost.
pub fn is_lost() -> bool {
    LOST.load(Ordering::SeqCst)
}

/// Records whether the restarted app should start in the tray.
pub fn set_in_tray(in_tray: bool) {
    IN_TRAY.store(in_tray, Ordering::SeqCst);
}

pub fn was_in_tray() -> bool {
    IN_TRAY.load(Ordering::SeqCst)
}
