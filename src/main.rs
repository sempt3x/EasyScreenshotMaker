//! EasyScreenShotMaker application entry point.
//!
//! Usage: `easyscreenshot [--autostart] [IMAGE]`: optionally opens an image
//! file directly; `--autostart` (the Windows autostart entry) starts in the
//! notification area. `--recover` is the restart after the graphics
//! device was lost (it reopens the saved tabs).

// GUI-only in every build profile: no console window on Windows. Diagnostics
// go to the log file instead (see `easyscreenshot::logging`).
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use easyscreenshot::logging;
use easyscreenshot::platform::autostart;

fn main() -> ExitCode {
    let log_path = logging::init();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        log = ?log_path,
        "EasyScreenShotMaker starting"
    );

    autostart::migrate();

    let mut start_in_tray = false;
    let mut recovered = false;
    let mut initial_file = None;
    for arg in std::env::args_os().skip(1) {
        if arg == autostart::FLAG {
            start_in_tray = true;
        } else if arg == easyscreenshot::ui::RECOVER_FLAG {
            recovered = true;
        } else if initial_file.is_none() {
            initial_file = Some(PathBuf::from(arg));
        }
    }
    match easyscreenshot::ui::run(initial_file, start_in_tray, recovered) {
        Ok(()) => {
            tracing::info!("EasyScreenShotMaker exiting");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!("fatal error: {err:#}");
            logging::show_error_dialog(&format!(
                "EasyScreenShotMaker could not continue:\n\n{err:#}\n\nLog file:\n{}",
                logging::log_path().display()
            ));
            ExitCode::FAILURE
        }
    }
}
