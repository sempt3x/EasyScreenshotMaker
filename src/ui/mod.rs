//! egui UI: owns the windows and routes UI input to the application logic.

mod app;
mod canvas;
mod drag;
mod editor_window;
mod gpu;
mod icons;
mod keys;
mod layers;
mod new_image;
mod options;
mod overlay;
mod patches;
mod session;
mod settings_window;
mod tabs;
mod textures;
mod theme;
mod widgets;
mod zoom;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::ViewportBuilder;

use crate::platform::autostart;

/// Command-line flag of the restart after the graphics device was lost:
/// reopen the saved tabs even if that is switched off.
pub const RECOVER_FLAG: &str = "--recover";
/// A restarted app that loses the device again this soon gives up (the
/// driver is broken rather than reset once).
const RECOVER_GRACE: Duration = Duration::from_secs(60);

/// Creates the windows, optionally opens `initial_file`, and runs the UI
/// event loop until the app quits. `start_in_tray`: start with the editor
/// hidden behind the tray icon (autostart). `recovered`: started again
/// after the graphics device was lost (see [`gpu`]).
pub fn run(
    initial_file: Option<PathBuf>,
    start_in_tray: bool,
    recovered: bool,
) -> anyhow::Result<()> {
    let started = Instant::now();
    // The root viewport is an invisible host window; the editor and the
    // region overlay are child viewports (see `app`).
    let host = ViewportBuilder::default()
        .with_title(app::HOST_TITLE)
        .with_decorations(false)
        .with_taskbar(false)
        .with_active(false)
        .with_inner_size([1.0, 1.0])
        .with_position([0.0, 0.0]);
    let options = eframe::NativeOptions {
        viewport: host,
        // No multisampling: its buffers cost a lot of memory, above all for
        // the overlay over the whole desktop (hundreds of MB). The canvas
        // feathers the edges of its meshes itself (see `canvas`).
        multisampling: 1,
        // Ctrl+C/V/X are shortcuts of the app (see `keys`).
        clipboard_shortcuts: false,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eframe::run_native(
            "EasyScreenShotMaker",
            options,
            Box::new(move |cc| {
                Ok(Box::new(app::App::new(
                    cc,
                    initial_file,
                    start_in_tray,
                    recovered,
                )))
            }),
        )
    }));
    match result {
        Ok(result) => result.map_err(|err| anyhow::anyhow!("{err}")),
        // The app (and with it the hotkeys and the tray icon) is gone and
        // the tabs are saved: start again.
        Err(_) if gpu::is_lost() && !(recovered && started.elapsed() < RECOVER_GRACE) => {
            restart()
        }
        Err(_) if gpu::is_lost() => Err(anyhow::anyhow!(
            "The graphics device was lost again right after a restart.              Updating the graphics driver may help."
        )),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// Starts the app again after the graphics device was lost.
fn restart() -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    command.arg(RECOVER_FLAG);
    if gpu::was_in_tray() {
        command.arg(autostart::FLAG);
    }
    command.spawn()?;
    tracing::info!("restarted after the graphics device was lost");
    Ok(())
}

/// The renderer setup. On Windows only Direct3D 12: wgpu would otherwise
/// also probe Vulkan, and some Intel Vulkan drivers (igvk64.dll) crash the
/// process while doing so. `WGPU_BACKEND` still overrides this.
///
/// GPU memory is suballocated from small blocks: wgpu's default reserves
/// 128 MB of video memory and 64 MB of system memory up front, which is
/// most of what an idle app would otherwise hold.
fn wgpu_options() -> eframe::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;

    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if cfg!(windows) && wgpu::Backends::from_env().is_none() {
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
    }
    let device_descriptor = setup.device_descriptor.clone();
    setup.device_descriptor = std::sync::Arc::new(move |adapter| wgpu::DeviceDescriptor {
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..device_descriptor(adapter)
    });
    eframe::WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}
