//! System font lookup and caching.
//!
//! The system font database is scanned once (tens of milliseconds; call
//! [`warm_up`] early on a worker thread). Faces are loaded on demand and
//! shared; characters missing from the chosen font are taken from a short
//! list of fallback families.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use ab_glyph::{Font as _, FontArc, FontVec};
use fontdb::{Database, Family, Query, Style, Weight};

use crate::editor::Font;

/// Families tried, in order, for characters the chosen font lacks.
const FALLBACK_FAMILIES: &[&str] = &[
    "Segoe UI",
    "Segoe UI Symbol",
    "Microsoft YaHei",
    "Arial",
    "DejaVu Sans",
    "Noto Sans",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FaceKey {
    family: String,
    bold: bool,
    italic: bool,
}

struct FontStore {
    db: Database,
    faces: HashMap<FaceKey, Option<FontArc>>,
}

static STORE: OnceLock<Mutex<FontStore>> = OnceLock::new();

fn store() -> MutexGuard<'static, FontStore> {
    let store = STORE.get_or_init(|| {
        let start = std::time::Instant::now();
        let mut db = Database::new();
        db.load_system_fonts();
        tracing::info!(
            "loaded {} system font faces in {:.1} ms",
            db.len(),
            start.elapsed().as_secs_f64() * 1000.0
        );
        Mutex::new(FontStore {
            db,
            faces: HashMap::new(),
        })
    });
    // A panic while loading a face leaves the cache consistent.
    store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Scans the system fonts now (blocking), so the first text is fast.
pub fn warm_up() {
    drop(store());
}

/// Installed font family names, sorted and deduplicated.
pub fn font_families() -> Vec<String> {
    let store = store();
    let mut families: Vec<String> = store
        .db
        .faces()
        .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
        .collect();
    families.sort_by_key(|name| name.to_lowercase());
    families.dedup();
    families
}

/// The fonts used to draw text in a given [`Font`] style.
#[derive(Clone)]
pub struct FontSet {
    /// The requested family (or the closest available face).
    pub primary: FontArc,
    bold: bool,
    italic: bool,
}

impl FontSet {
    /// The face that has a glyph for `c`: the primary one, else the first
    /// fallback family that has it (loaded on first need), else the primary
    /// one (which then draws its "missing glyph" box).
    pub fn face_for(&self, c: char) -> FontArc {
        // Glyph 0 is `.notdef`: the face has no glyph for the character.
        if c.is_whitespace() || self.primary.glyph_id(c).0 != 0 {
            return self.primary.clone();
        }
        let mut store = store();
        FALLBACK_FAMILIES
            .iter()
            .filter_map(|name| store.face(name, self.bold, self.italic))
            .find(|f| f.glyph_id(c).0 != 0)
            .unwrap_or_else(|| self.primary.clone())
    }
}

/// Resolves `font` to loaded faces; `None` only if no font is installed at all.
pub fn font_set(font: &Font) -> Option<FontSet> {
    let mut store = store();
    let primary = store
        .face(&font.family, font.bold, font.italic)
        .or_else(|| store.generic_sans(font.bold, font.italic))?;
    Some(FontSet {
        primary,
        bold: font.bold,
        italic: font.italic,
    })
}

impl FontStore {
    fn face(&mut self, family: &str, bold: bool, italic: bool) -> Option<FontArc> {
        let key = FaceKey {
            family: family.to_owned(),
            bold,
            italic,
        };
        if let Some(cached) = self.faces.get(&key) {
            return cached.clone();
        }
        let loaded = self.load(&[Family::Name(family)], bold, italic);
        self.faces.insert(key, loaded.clone());
        loaded
    }

    fn generic_sans(&mut self, bold: bool, italic: bool) -> Option<FontArc> {
        self.load(&[Family::SansSerif], bold, italic)
    }

    fn load(&self, families: &[Family<'_>], bold: bool, italic: bool) -> Option<FontArc> {
        let query = Query {
            families,
            weight: if bold { Weight::BOLD } else { Weight::NORMAL },
            style: if italic { Style::Italic } else { Style::Normal },
            ..Query::default()
        };
        let id = self.db.query(&query)?;
        self.db
            .with_face_data(id, |data, index| {
                FontVec::try_from_vec_and_index(data.to_vec(), index).ok()
            })
            .flatten()
            .map(FontArc::new)
    }
}

/// The raw font file data and face index of `font`'s primary face (for UI
/// toolkits that load fonts themselves, e.g. the inline text editor). Same
/// lookup as [`font_set`], including the sans-serif fallback.
pub fn font_data(font: &Font) -> Option<(Vec<u8>, u32)> {
    fn query<'a>(families: &'a [Family<'a>], font: &Font) -> Query<'a> {
        Query {
            families,
            weight: if font.bold {
                Weight::BOLD
            } else {
                Weight::NORMAL
            },
            style: if font.italic {
                Style::Italic
            } else {
                Style::Normal
            },
            ..Query::default()
        }
    }
    let store = store();
    let id = store
        .db
        .query(&query(&[Family::Name(&font.family)], font))
        .or_else(|| store.db.query(&query(&[Family::SansSerif], font)))?;
    store
        .db
        .with_face_data(id, |data, index| (data.to_vec(), index))
}
