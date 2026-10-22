//! File logging and crash reporting.
//!
//! The app has no console window, so diagnostics go to `app.log` in the
//! per-user data directory (`%APPDATA%\EasyScreenShotMaker` on Windows). The file
//! is rotated at startup once it exceeds [`MAX_LOG_SIZE`]; one previous
//! generation is kept as `app.old.log`.
//!
//! The filter can be overridden with the `EASYSCREENSHOT_LOG` environment
//! variable (same syntax as `RUST_LOG`, e.g. `debug` or `easyscreenshot=trace`).

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;

/// Application directory name below the platform data directory.
const APP_DIR: &str = "EasyScreenShotMaker";
/// The directory's name before the app was renamed (moved on start-up).
const OLD_APP_DIR: &str = "EasyScreenShot";
/// Log file size that triggers rotation at startup.
const MAX_LOG_SIZE: u64 = 2 * 1024 * 1024;
/// Environment variable with the log filter.
const FILTER_ENV: &str = "EASYSCREENSHOT_LOG";
/// Filter used when [`FILTER_ENV`] is unset or invalid.
const DEFAULT_FILTER: &str = "info";

/// Per-user directory for logs, settings and the saved tabs.
pub fn data_dir() -> PathBuf {
    base_dir().join(APP_DIR)
}

/// Per-user directory for data that must stay on this computer: on Windows
/// `%LOCALAPPDATA%`, which (unlike `%APPDATA%`) is not copied to the server
/// with a roaming profile. Elsewhere the same as [`data_dir`].
pub fn local_data_dir() -> PathBuf {
    let local = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        None
    };
    local.map_or_else(data_dir, |base| base.join(APP_DIR))
}

/// The platform's per-user data directory.
fn base_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/state")))
    };
    base.unwrap_or_else(std::env::temp_dir)
}

/// Moves the data directory of the app's old name to the new one, so the
/// settings and saved tabs are kept (once; never over an existing one).
fn migrate_data_dir() {
    let (old, new) = (base_dir().join(OLD_APP_DIR), data_dir());
    if old.is_dir() && !new.exists() {
        // A failed move just starts with default settings.
        let _ = fs::rename(old, new);
    }
}

/// Path of the current log file.
pub fn log_path() -> PathBuf {
    data_dir().join("app.log")
}

/// Sets up file logging and the panic hook. Returns the log file path, or
/// `None` if the file could not be opened (logging is then disabled, but the
/// panic hook still shows a dialog).
pub fn init() -> Option<PathBuf> {
    install_panic_hook();
    migrate_data_dir();
    let path = log_path();
    let file = open_log_file(&path).ok()?;
    let filter =
        EnvFilter::try_from_env(FILTER_ENV).unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    let installed = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .with_thread_names(true)
        .try_init();
    installed.is_ok().then_some(path)
}

/// Opens the log file for appending, rotating it first if it is too large.
fn open_log_file(path: &Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_SIZE) {
        // Losing the previous generation is fine; a failed rename just keeps appending.
        let _ = fs::rename(path, path.with_extension("old.log"));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// Set by [`expect_crash`].
static CRASH_EXPECTED: AtomicBool = AtomicBool::new(false);

/// Panics from now on are expected and handled by the caller (the app
/// restarts itself): they are logged, but no dialog is shown.
pub fn expect_crash() {
    CRASH_EXPECTED.store(true, Ordering::SeqCst);
}

/// Logs panics with a backtrace and tells the user where to find the details;
/// without a console a panic would otherwise vanish silently.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic payload".to_owned());
        let location = info
            .location()
            .map_or_else(String::new, |loc| format!(" at {loc}"));
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("unnamed");
        // Regardless of RUST_BACKTRACE, which a GUI user never sets.
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic in thread '{thread}'{location}: {message}\n{backtrace}");

        if CRASH_EXPECTED.load(Ordering::SeqCst) {
            return;
        }
        show_error_dialog(&format!(
            "EasyScreenShotMaker encountered an unexpected error and may need to close.\n\n\
             {message}{location}\n\nDetails were written to:\n{}",
            log_path().display()
        ));
    }));
}

/// Shows a blocking native error dialog.
///
/// Runs on a fresh thread so the dialog's modal message loop cannot re-enter
/// the UI thread's event handlers (which may be mid-callback when this is called).
pub fn show_error_dialog(text: &str) {
    let text = text.to_owned();
    let shown = std::thread::Builder::new()
        .name("error-dialog".into())
        .spawn(move || {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("EasyScreenShotMaker")
                .set_description(text)
                .set_buttons(rfd::MessageButtons::Ok)
                .show();
        });
    if let Ok(handle) = shown {
        // A panic inside the dialog thread leaves nothing more to report.
        let _ = handle.join();
    }
}
