//! The open documents, one per tab (as in common image editors): each has its own
//! editing state (history, selection), canvas cache, view and file.

use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;

use super::canvas::{CanvasCache, View, ViewRequest};
use super::textures::{self, TiledImage};
use crate::editor::{DocumentSource, Editor};

/// One open document.
pub struct Tab {
    /// Unique for the app's lifetime: background work (save, rotate)
    /// finds its tab by it, or knows it was closed.
    pub id: u64,
    /// "Screenshot 3" or the file name.
    pub title: String,
    /// The document with its editing state (history, selection, tool).
    pub editor: Editor,
    /// What the canvas draws for `editor` (tessellated shapes, textures).
    pub canvas: CanvasCache,
    /// The base image as the canvas shows it, and the image revision it
    /// shows. Released while the tab is in the background (see
    /// [`Self::shown_image`]).
    pub image: Option<TiledImage>,
    pub image_revision: u64,
    /// Since when the tab is in the background (`None` while it is shown).
    pub background_since: Option<Instant>,
    /// Its base image is being compressed on a worker thread.
    pub packing: bool,
    /// Zoom and scroll position (kept while other tabs are shown).
    pub view: View,
    /// A view change to apply when the canvas is drawn next (it needs the
    /// canvas size); a new tab starts fitted to the window.
    pub view_request: Option<ViewRequest>,
    /// Where the document was last saved (Save reuses it).
    pub save_path: Option<PathBuf>,
    /// History revision of the last save (or of opening the document).
    pub saved_revision: u64,
}

impl Tab {
    /// A new tab showing `editor`'s document, whose canvas copy is `image`.
    pub fn new(
        id: u64,
        title: String,
        editor: Editor,
        canvas: CanvasCache,
        image: TiledImage,
    ) -> Self {
        Self {
            id,
            title,
            image_revision: editor.document().image_revision(),
            saved_revision: editor.history_revision(),
            editor,
            canvas,
            image: Some(image),
            background_since: None,
            packing: false,
            view: View::default(),
            view_request: Some(ViewRequest::Reset),
            save_path: None,
        }
    }

    /// The base image's textures, uploaded again if they were released.
    pub fn shown_image(&mut self, ctx: &egui::Context) -> &TiledImage {
        let doc = self.editor.document();
        self.image.get_or_insert_with(|| {
            TiledImage::new(ctx, "document", doc.image(), textures::PIXELATED)
        })
    }

    /// Whether the document has changes that are not saved. An undo back to
    /// the saved state still counts as a change (the history only counts).
    pub fn is_modified(&self) -> bool {
        self.editor.history_revision() != self.saved_revision || self.editor.has_pending_edit()
    }

    /// Where the image came from, or where it was saved (status bar, tooltip).
    pub fn source_text(&self) -> String {
        match &self.save_path {
            Some(path) => format!("Saved to: {}", path.display()),
            None => self.editor.document().source().describe(),
        }
    }

    /// Marks the document as changed since its last save (restored with
    /// unsaved changes from the last session).
    pub fn mark_modified(&mut self) {
        self.saved_revision = u64::MAX;
    }

    /// Records a successful save of history revision `revision` to `path`;
    /// the tab is then named after the file.
    pub fn saved(&mut self, path: PathBuf, revision: u64) {
        self.title = file_title(&path);
        self.save_path = Some(path);
        self.saved_revision = revision;
    }
}

/// The title of a new tab: the file name for a file, "Untitled n" for a new
/// empty image, else "Screenshot n" (`number` is only called for numbered titles).
pub fn title_for(source: &DocumentSource, number: impl FnOnce() -> u32) -> String {
    match source {
        DocumentSource::File(path) => file_title(path),
        DocumentSource::Blank => format!("Untitled {}", number()),
        DocumentSource::Capture { .. } | DocumentSource::Clipboard => {
            format!("Screenshot {}", number())
        }
    }
}

/// The file name of `path` (the whole path if it has none).
fn file_title(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The open tabs, in tab bar order, and which one is shown.
#[derive(Default)]
pub struct Tabs {
    tabs: Vec<Tab>,
    active: Option<usize>,
    last_id: u64,
}

impl Tabs {
    /// A fresh tab id.
    pub fn allocate_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Adds `tab` at the end and returns its index (it is not activated).
    pub fn push(&mut self, tab: Tab) -> usize {
        self.tabs.push(tab);
        self.tabs.len() - 1
    }

    /// Removes the tab at `index`. If it was the active one, its right
    /// neighbor becomes active (else the new last tab).
    pub fn remove(&mut self, index: usize) -> Tab {
        let tab = self.tabs.remove(index);
        self.active = active_after_remove(self.active, index, self.tabs.len());
        tab
    }

    /// Number of open tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Index of the active tab (`None` without tabs).
    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// Makes the tab at `index` the active one (ignored if out of range).
    pub fn set_active(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = Some(index);
        }
    }

    /// The active tab.
    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active?)
    }

    /// The active tab, mutable.
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active?)
    }

    /// The active tab's editing session.
    pub fn editor(&self) -> Option<&Editor> {
        self.active().map(|tab| &tab.editor)
    }

    /// The active tab's editing session, mutable.
    pub fn editor_mut(&mut self) -> Option<&mut Editor> {
        self.active_mut().map(|tab| &mut tab.editor)
    }

    /// The tab at `index`.
    pub fn get(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    /// Position of the tab with `id` (`None` once it was closed).
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// The tab with `id`, mutable.
    pub fn by_id_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    /// The tab after (`forward`) or before the active one, wrapping around.
    pub fn neighbor(&self, forward: bool) -> Option<usize> {
        Some(cycle(self.active?, self.tabs.len(), forward))
    }

    /// The open tabs, in tab bar order.
    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    /// The open tabs, mutable.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.tabs.iter_mut()
    }
}

/// The active index after removing tab `removed`, with `len` tabs left.
fn active_after_remove(active: Option<usize>, removed: usize, len: usize) -> Option<usize> {
    let active = active?;
    if len == 0 {
        None
    } else if removed < active {
        Some(active - 1)
    } else {
        Some(active.min(len - 1))
    }
}

/// The index after (`forward`) or before `index` among `len`, wrapping around.
fn cycle(index: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if forward {
        (index + 1) % len
    } else {
        (index + len - 1) % len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::CaptureMode;

    #[test]
    fn closing_the_active_tab_activates_its_right_neighbor() {
        // Tabs 0..4, the active one (2) is closed: the next one moves into its place.
        assert_eq!(active_after_remove(Some(2), 2, 3), Some(2));
        // The last tab is closed: its left neighbor.
        assert_eq!(active_after_remove(Some(3), 3, 3), Some(2));
        // The only tab is closed.
        assert_eq!(active_after_remove(Some(0), 0, 0), None);
    }

    #[test]
    fn closing_another_tab_keeps_the_active_one() {
        assert_eq!(
            active_after_remove(Some(2), 0, 3),
            Some(1),
            "a tab before it"
        );
        assert_eq!(
            active_after_remove(Some(1), 3, 3),
            Some(1),
            "a tab after it"
        );
        assert_eq!(active_after_remove(None, 0, 2), None);
    }

    #[test]
    fn switching_wraps_around() {
        assert_eq!(cycle(2, 3, true), 0);
        assert_eq!(cycle(0, 3, false), 2);
        assert_eq!(cycle(1, 3, true), 2);
        assert_eq!(cycle(0, 1, true), 0);
    }

    #[test]
    fn titles() {
        let file = DocumentSource::File(PathBuf::from("C:/shots/login.png"));
        assert_eq!(
            title_for(&file, || unreachable!("files keep their name")),
            "login.png"
        );
        let capture = DocumentSource::Capture {
            mode: CaptureMode::Region,
            title: None,
        };
        assert_eq!(title_for(&capture, || 3), "Screenshot 3");
        assert_eq!(title_for(&DocumentSource::Clipboard, || 4), "Screenshot 4");
        assert_eq!(title_for(&DocumentSource::Blank, || 1), "Untitled 1");
    }
}
