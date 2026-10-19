//! egui UI: owns the windows and routes UI input to the application logic.

mod app;
mod canvas;
mod drag;
mod editor_window;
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

use eframe::egui::ViewportBuilder;

/// Creates the windows, optionally opens `initial_file`, and runs the UI
/// event loop until the app quits. `start_in_tray`: start with the editor
/// hidden behind the tray icon (autostart).
pub fn run(initial_file: Option<PathBuf>, start_in_tray: bool) -> anyhow::Result<()> {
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
        // Smooth edges for the tessellated annotations.
        multisampling: 4,
        // Ctrl+C/V/X are shortcuts of the app (see `keys`).
        clipboard_shortcuts: false,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    eframe::run_native(
        "EasyScreenShot",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, initial_file, start_in_tray)))),
    )
    .map_err(|err| anyhow::anyhow!("{err}"))
}

/// The renderer setup. On Windows only Direct3D 12: wgpu would otherwise
/// also probe Vulkan, and some Intel Vulkan drivers (igvk64.dll) crash the
/// process while doing so. `WGPU_BACKEND` still overrides this.
fn wgpu_options() -> eframe::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;

    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if cfg!(windows) && wgpu::Backends::from_env().is_none() {
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
    }
    eframe::WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}
