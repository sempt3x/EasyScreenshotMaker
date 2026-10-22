//! Starting the app when the user logs in to Windows: a value in the
//! user's `Run` registry key. The registry is the only record of the
//! setting, so the settings window always shows what Windows will do.
//! Elsewhere autostart is not supported.

/// Command-line flag of the autostart entry: start in the notification
/// area instead of showing the editor.
pub const FLAG: &str = "--autostart";

/// Whether autostart can be switched on this platform.
pub fn is_supported() -> bool {
    cfg!(windows)
}

/// Whether the app starts with Windows (the entry runs this executable).
pub fn is_enabled() -> bool {
    #[cfg(windows)]
    {
        imp::is_enabled()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Renames an entry made under the app's old name, so it still shows as
/// switched on (and is not left behind). Call once at start-up.
pub fn migrate() {
    #[cfg(windows)]
    imp::migrate();
}

/// Adds or removes the autostart entry.
pub fn set_enabled(enabled: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        imp::set_enabled(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::path::PathBuf;

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const VALUE: PCWSTR = w!("EasyScreenShotMaker");
    /// The value's name before the app was renamed.
    const OLD_VALUE: PCWSTR = w!("EasyScreenShot");

    fn check(err: WIN32_ERROR) -> io::Result<()> {
        if err.is_ok() {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(err.0 as i32))
        }
    }

    /// The `Run` key, closed on drop.
    struct RunKey(HKEY);

    impl RunKey {
        fn open() -> io::Result<Self> {
            let mut key = HKEY::default();
            // SAFETY: valid key path; `key` receives the handle.
            check(unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    RUN_KEY,
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_QUERY_VALUE | KEY_SET_VALUE,
                    None,
                    &mut key,
                    None,
                )
            })?;
            Ok(Self(key))
        }

        /// The value's text, `None` if it does not exist.
        fn read(&self) -> io::Result<Option<String>> {
            self.read_value(VALUE)
        }

        /// The text of value `name`, `None` if it does not exist.
        fn read_value(&self, name: PCWSTR) -> io::Result<Option<String>> {
            let mut size = 0u32;
            // SAFETY: size query only.
            let err = unsafe { RegQueryValueExW(self.0, name, None, None, None, Some(&mut size)) };
            if err == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            check(err)?;
            let mut data = vec![0u16; (size as usize).div_ceil(2)];
            // SAFETY: `data` holds `size` bytes.
            check(unsafe {
                RegQueryValueExW(
                    self.0,
                    name,
                    None,
                    None,
                    Some(data.as_mut_ptr().cast()),
                    Some(&mut size),
                )
            })?;
            data.truncate(size as usize / 2);
            while data.last() == Some(&0) {
                data.pop();
            }
            Ok(Some(String::from_utf16_lossy(&data)))
        }
    }

    impl Drop for RunKey {
        fn drop(&mut self) {
            // SAFETY: the handle was opened by `open`.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    fn exe() -> io::Result<PathBuf> {
        std::env::current_exe()
    }

    /// The command the entry runs.
    fn command() -> io::Result<String> {
        Ok(format!("\"{}\" {}", exe()?.display(), super::FLAG))
    }

    pub fn migrate() {
        let Ok(key) = RunKey::open() else {
            return;
        };
        if !matches!(key.read_value(OLD_VALUE), Ok(Some(_))) {
            return;
        }
        if let Err(err) = set_enabled(true) {
            tracing::warn!("cannot rename the autostart entry: {err}");
            return;
        }
        // SAFETY: valid key and value name.
        let _ = unsafe { RegDeleteValueW(key.0, OLD_VALUE) };
        tracing::info!("autostart entry renamed");
    }

    pub fn is_enabled() -> bool {
        let entry = RunKey::open().and_then(|key| key.read());
        match (entry, command()) {
            (Ok(Some(entry)), Ok(command)) => entry.eq_ignore_ascii_case(&command),
            _ => false,
        }
    }

    pub fn set_enabled(enabled: bool) -> io::Result<()> {
        let key = RunKey::open()?;
        if enabled {
            let mut data: Vec<u16> = command()?.encode_utf16().collect();
            data.push(0);
            // SAFETY: `data` is a NUL-terminated UTF-16 string, viewed as bytes.
            let bytes =
                unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
            // SAFETY: valid key and value name.
            check(unsafe { RegSetValueExW(key.0, VALUE, None, REG_SZ, Some(bytes)) })
        } else {
            // SAFETY: valid key and value name.
            match unsafe { RegDeleteValueW(key.0, VALUE) } {
                err if err == ERROR_FILE_NOT_FOUND => Ok(()),
                err => check(err),
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    /// `cargo test --lib autostart -- --ignored` (writes and removes the entry).
    #[test]
    #[ignore = "changes the user's autostart entry"]
    fn enable_and_disable() {
        let before = super::is_enabled();
        super::set_enabled(true).unwrap();
        assert!(super::is_enabled());
        super::set_enabled(false).unwrap();
        assert!(!super::is_enabled());
        super::set_enabled(false).unwrap();
        super::set_enabled(before).unwrap();
    }
}
