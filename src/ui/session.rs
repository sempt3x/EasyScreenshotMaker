//! The open tabs across restarts: on quit (and when the editor goes to the
//! tray) every tab is written to `session/` in the local data directory as a PSD
//! with the app's editable shapes, plus `session.json` with titles, files
//! and the active tab; the next start opens them again. The undo history is
//! not kept.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};

use chrono::Local;
use serde::{Deserialize, Serialize};

use crate::capture::CaptureMode;
use crate::editor::{Document, DocumentSource};
use crate::psd_file;

/// Version of `session.json`; other versions are ignored.
const VERSION: u32 = 1;
const INDEX: &str = "session.json";

/// Saving runs on workers and on the UI thread at quit: one at a time.
static SAVING: Mutex<()> = Mutex::new(());

/// One tab to save.
pub struct TabSnapshot {
    pub document: Document,
    pub title: String,
    pub save_path: Option<PathBuf>,
    pub modified: bool,
}

/// One tab read back.
pub struct RestoredTab {
    pub document: Document,
    pub title: String,
    pub save_path: Option<PathBuf>,
    pub modified: bool,
}

#[derive(Serialize, Deserialize)]
struct Index {
    version: u32,
    active: Option<usize>,
    tabs: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    file: String,
    title: String,
    source: Source,
    save_path: Option<PathBuf>,
    modified: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Source {
    Capture { mode: String, title: Option<String> },
    File { path: PathBuf },
    Clipboard,
    Blank,
}

impl Source {
    fn of(source: &DocumentSource) -> Self {
        match source {
            DocumentSource::Capture { mode, title } => Source::Capture {
                mode: match mode {
                    CaptureMode::Region => "region",
                    CaptureMode::FullScreen => "screen",
                    CaptureMode::ActiveWindow => "window",
                }
                .into(),
                title: title.clone(),
            },
            DocumentSource::File(path) => Source::File { path: path.clone() },
            DocumentSource::Clipboard => Source::Clipboard,
            DocumentSource::Blank => Source::Blank,
        }
    }

    fn to_document_source(&self) -> DocumentSource {
        match self {
            Source::Capture { mode, title } => DocumentSource::Capture {
                mode: match mode.as_str() {
                    "screen" => CaptureMode::FullScreen,
                    "window" => CaptureMode::ActiveWindow,
                    _ => CaptureMode::Region,
                },
                title: title.clone(),
            },
            Source::File { path } => DocumentSource::File(path.clone()),
            Source::Clipboard => DocumentSource::Clipboard,
            Source::Blank => DocumentSource::Blank,
        }
    }
}

/// The saved tabs, in the local data directory: they hold the unobfuscated
/// images (the blur/pixelate areas stay editable), which must not travel
/// with a roaming profile.
fn dir() -> PathBuf {
    let dir = crate::logging::local_data_dir().join("session");
    static MIGRATE: Once = Once::new();
    MIGRATE.call_once(|| {
        let old = crate::logging::data_dir().join("session");
        if old != dir && old.is_dir() && !dir.exists() {
            let moved = dir
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::rename(&old, &dir));
            if let Err(err) = moved {
                tracing::warn!("cannot move the saved tabs to {}: {err}", dir.display());
            }
        }
    });
    dir
}

/// Replaces the saved session with `tabs` (`active`: index of the shown tab).
pub fn save(tabs: &[TabSnapshot], active: Option<usize>) {
    let _guard = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = dir();
    if let Err(err) = write(&dir, tabs, active) {
        tracing::warn!("cannot save the open tabs to {}: {err}", dir.display());
    }
}

/// Forgets the saved session (restoring is switched off).
pub fn clear() {
    let _guard = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = dir();
    if dir.exists() {
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            tracing::warn!("cannot remove {}: {err}", dir.display());
        }
    }
}

fn write(dir: &Path, tabs: &[TabSnapshot], active: Option<usize>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    // The index goes first, so a crash halfway leaves no index pointing at
    // missing or half-written files.
    let index_path = dir.join(INDEX);
    if index_path.exists() {
        std::fs::remove_file(&index_path)?;
    }
    for entry in std::fs::read_dir(dir)?.flatten() {
        if psd_file::is_psd_path(&entry.path()) {
            std::fs::remove_file(entry.path())?;
        }
    }
    let mut entries = Vec::with_capacity(tabs.len());
    for (i, tab) in tabs.iter().enumerate() {
        let file = format!("tab-{i}.psd");
        std::fs::write(dir.join(&file), psd_file::encode_document(&tab.document)?)?;
        entries.push(Entry {
            file,
            title: tab.title.clone(),
            source: Source::of(tab.document.source()),
            save_path: tab.save_path.clone(),
            modified: tab.modified,
        });
    }
    let index = Index {
        version: VERSION,
        active,
        tabs: entries,
    };
    let json = serde_json::to_vec_pretty(&index).map_err(std::io::Error::other)?;
    std::fs::write(&index_path, json)
}

/// The saved tabs and the index of the shown one; empty if there are none.
/// Tabs that cannot be read are skipped (logged).
pub fn load() -> (Vec<RestoredTab>, Option<usize>) {
    let _guard = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = dir();
    let Ok(bytes) = std::fs::read(dir.join(INDEX)) else {
        return (Vec::new(), None);
    };
    let index: Index = match serde_json::from_slice(&bytes) {
        Ok(index) => index,
        Err(err) => {
            tracing::warn!("ignoring unreadable session index: {err}");
            return (Vec::new(), None);
        }
    };
    if index.version != VERSION {
        return (Vec::new(), None);
    }
    let mut tabs = Vec::new();
    let mut active = None;
    for (i, entry) in index.tabs.into_iter().enumerate() {
        let path = dir.join(&entry.file);
        let content = match std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| psd_file::read_psd(&bytes).map_err(|e| e.to_string()))
        {
            Ok(content) => content,
            Err(err) => {
                tracing::warn!("cannot restore tab from {}: {err}", path.display());
                continue;
            }
        };
        // Written by this app: its own shapes are what was open.
        let opened = content.open(|| true);
        if index.active == Some(i) {
            active = Some(tabs.len());
        }
        tabs.push(RestoredTab {
            document: Document::with_shapes(
                opened.image,
                entry.source.to_document_source(),
                Local::now(),
                opened.shapes,
            ),
            title: entry.title,
            save_path: entry.save_path,
            modified: entry.modified,
        });
    }
    (tabs, active)
}

/// The number in a "`prefix` n" tab title.
pub fn title_number(title: &str, prefix: &str) -> Option<u32> {
    title.strip_prefix(prefix)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_round_trip() {
        for source in [
            DocumentSource::Capture {
                mode: CaptureMode::ActiveWindow,
                title: Some("Notes".into()),
            },
            DocumentSource::Capture {
                mode: CaptureMode::FullScreen,
                title: None,
            },
            DocumentSource::File(PathBuf::from("C:/a/b.png")),
            DocumentSource::Clipboard,
            DocumentSource::Blank,
        ] {
            let json = serde_json::to_string(&Source::of(&source)).unwrap();
            let back: Source = serde_json::from_str(&json).unwrap();
            assert_eq!(back.to_document_source(), source);
        }
    }

    #[test]
    fn title_numbers() {
        assert_eq!(title_number("Screenshot 12", "Screenshot "), Some(12));
        assert_eq!(title_number("photo.png", "Screenshot "), None);
    }
}
