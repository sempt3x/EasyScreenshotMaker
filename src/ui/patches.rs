//! Obfuscation patches for the canvas: cached per shape, computed right
//! away for small areas and on a background thread for large ones.
//!
//! A patch is only recomputed when its [`PatchKey`] changes, i.e. the
//! area, its mode or strength, the base image or a shape below it within
//! reach. Large areas go to a worker that keeps only the newest request
//! per shape; until its result arrives the canvas shows the previous patch
//! stretched over the new area, so dragging never waits for the effect.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use eframe::egui;

use super::textures::{self, TiledImage};
use crate::editor::{Document, ObfuscateMode, Obfuscation, Shape, ShapeId, ShapeKind};
use crate::render::{
    obfuscation_inputs, render_obfuscation, ObfuscationInputs, ObfuscationJob, ObfuscationPatch,
};

/// Areas composing more pixels than this are computed on the worker
/// (about 512 × 512: a few milliseconds at most when done right away).
const ASYNC_MIN_PIXELS: usize = 1 << 18;

/// Which patch: a document shape's or the one of the area being drawn.
/// The first field is the document (tab) it belongs to, as shape ids are
/// only unique within one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// A shape of the document.
    Shape(u64, ShapeId),
    /// The area being drawn.
    Preview(u64),
}

impl Slot {
    /// The document the slot belongs to.
    pub fn doc(self) -> u64 {
        match self {
            Self::Shape(doc, _) | Self::Preview(doc) => doc,
        }
    }
}

/// Everything an obfuscation area's pixels depend on besides the shape itself.
#[derive(Debug, Clone, PartialEq)]
pub struct PixelKey {
    image_revision: u64,
    /// Area, region and the shapes below in reach.
    pub inputs: ObfuscationInputs,
    /// The shapes in `inputs.layers` with their step numbers.
    layers: Vec<(Shape, Option<usize>)>,
}

impl PixelKey {
    /// Key of obfuscation `shape` with `below` document shapes beneath it;
    /// `None` for other shapes and for areas outside the image.
    pub fn new(
        doc: &Document,
        below: usize,
        shape: &Shape,
        numbers: &[Option<usize>],
    ) -> Option<Self> {
        let inputs = obfuscation_inputs(doc, below, shape)?;
        let layers = inputs
            .layers
            .iter()
            .filter_map(|&i| {
                Some((
                    doc.shapes().get(i)?.clone(),
                    numbers.get(i).copied().flatten(),
                ))
            })
            .collect();
        Some(Self {
            image_revision: doc.image_revision(),
            inputs,
            layers,
        })
    }
}

/// What a patch was computed from. Independent of the shape's id and layer
/// name, so a finished drawing reuses the preview's patch.
#[derive(Debug, Clone, PartialEq)]
struct PatchKey {
    kind: ShapeKind,
    settings: Obfuscation,
    pixels: PixelKey,
}

impl PatchKey {
    fn new(shape: &Shape, pixels: &PixelKey) -> Self {
        Self {
            kind: shape.kind.clone(),
            settings: shape.style.obfuscation,
            pixels: pixels.clone(),
        }
    }
}

/// The patch the canvas shows for a slot.
#[derive(Clone)]
pub struct ShownPatch {
    /// The pixels (possibly of an earlier state of the area); `None` if the
    /// area covers nothing.
    pub texture: Option<TiledImage>,
    /// Changes whenever `image` does.
    pub version: u64,
}

/// A slot's cached patch.
#[derive(Default)]
struct Entry {
    /// Key of `image`; `None` until a patch was computed.
    key: Option<PatchKey>,
    texture: Option<TiledImage>,
    /// Sequence number of the request that produced `image`.
    shown_seq: u64,
    /// The key last sent to the worker (not sent again while it runs).
    requested: Option<PatchKey>,
    version: u64,
}

/// Patch cache of the canvas.
pub struct Patches {
    ctx: egui::Context,
    entries: RefCell<HashMap<Slot, Entry>>,
    /// Numbers requests (and versions), so late results never replace newer ones.
    next_seq: Cell<u64>,
    worker: Worker,
}

impl Patches {
    /// Creates an empty cache; whenever the worker finished a patch it asks
    /// `ctx` for a repaint, and the canvas then picks the patch up.
    pub fn new(ctx: egui::Context) -> Self {
        let notify: Notify = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint_of(egui::ViewportId::ROOT))
        };
        Self {
            ctx,
            entries: RefCell::new(HashMap::new()),
            next_seq: Cell::new(0),
            worker: Worker::new(notify),
        }
    }

    fn seq(&self) -> u64 {
        let seq = self.next_seq.get() + 1;
        self.next_seq.set(seq);
        seq
    }

    /// The patch to show for obfuscation `shape` in `slot` with `pixels`:
    /// the cached one, one computed right now (small areas), or the
    /// previous one while the worker computes the new one (`None` if there
    /// is none yet).
    pub fn get(
        &self,
        slot: Slot,
        doc: &Document,
        shape: &Shape,
        pixels: &PixelKey,
    ) -> Option<ShownPatch> {
        self.take_results();
        let key = PatchKey::new(shape, pixels);
        let mut entries = self.entries.borrow_mut();
        if !entries.contains_key(&slot) {
            // A finished drawing takes over the preview's patch.
            let preview = Slot::Preview(slot.doc());
            let from_preview = entries
                .get(&preview)
                .is_some_and(|e| e.key.as_ref() == Some(&key));
            let entry = if from_preview {
                entries.remove(&preview)
            } else {
                None
            };
            entries.insert(slot, entry.unwrap_or_default());
        }
        let entry = entries.entry(slot).or_default();
        if entry.key.as_ref() != Some(&key) {
            let region = pixels.inputs.region;
            if (region.width() as usize) * (region.height() as usize) < ASYNC_MIN_PIXELS {
                let seq = self.seq();
                let patch = render_obfuscation(doc, &pixels.inputs, shape);
                show(&self.ctx, entry, seq, key, patch.as_ref().map(to_image));
            } else if entry.requested.as_ref() != Some(&key) {
                entry.requested = Some(key.clone());
                let job = ObfuscationJob::new(
                    doc,
                    pixels.inputs.clone(),
                    pixels.layers.clone(),
                    shape.clone(),
                );
                self.worker.submit(Request {
                    slot,
                    seq: self.seq(),
                    key,
                    job,
                });
            }
        }
        entry.key.as_ref().map(|_| ShownPatch {
            texture: entry.texture.clone(),
            version: entry.version,
        })
    }

    /// Drops the patches of slots for which `keep` is `false`.
    pub fn retain(&self, keep: impl Fn(Slot) -> bool) {
        self.entries.borrow_mut().retain(|&slot, _| keep(slot));
    }

    /// Whether the worker finished patches that the canvas has not shown yet.
    pub fn has_new_results(&self) -> bool {
        !self.worker.lock().done.is_empty()
    }

    /// Drops the patches of document `doc` (its tab was closed).
    pub fn forget(&self, doc: u64) {
        self.retain(|slot| slot.doc() != doc);
    }

    /// Moves finished worker results into the cache.
    fn take_results(&self) {
        let done = std::mem::take(&mut self.worker.lock().done);
        let mut entries = self.entries.borrow_mut();
        for Done {
            slot,
            seq,
            key,
            patch,
        } in done
        {
            let Some(entry) = entries.get_mut(&slot) else {
                continue;
            };
            if entry.requested.as_ref() == Some(&key) {
                entry.requested = None;
            }
            if seq > entry.shown_seq {
                show(&self.ctx, entry, seq, key, patch);
            }
        }
    }
}

/// Puts a computed patch into `entry`, as a texture: pixelated areas show
/// their blocks sharply when zoomed in, blurred ones stay smooth.
fn show(
    ctx: &egui::Context,
    entry: &mut Entry,
    seq: u64,
    key: PatchKey,
    pixels: Option<PatchPixels>,
) {
    let options = match key.settings.mode {
        ObfuscateMode::Pixelate => textures::PIXELATED,
        ObfuscateMode::Blur => textures::SMOOTH,
    };
    entry.texture = pixels.map(|p| {
        TiledImage::from_premultiplied(
            ctx,
            &format!("patch-{seq}"),
            p.width,
            p.height,
            &p.rgba,
            options,
        )
    });
    entry.key = Some(key);
    entry.shown_seq = seq;
    // Sequence numbers are unique across slots, so they double as versions.
    entry.version = seq;
}

/// A computed patch's pixels (premultiplied RGBA).
struct PatchPixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Cuts a patch out of its composed region (on the worker for large ones,
/// so the UI thread does not copy large patches).
fn to_image(patch: &ObfuscationPatch) -> PatchPixels {
    PatchPixels {
        width: patch.area.width(),
        height: patch.area.height(),
        rgba: patch.pixels(),
    }
}

/// A patch to compute on the worker.
struct Request {
    slot: Slot,
    seq: u64,
    key: PatchKey,
    job: ObfuscationJob,
}

/// A patch the worker computed.
struct Done {
    slot: Slot,
    seq: u64,
    key: PatchKey,
    patch: Option<PatchPixels>,
}

#[derive(Default)]
struct State {
    /// At most one request per slot (the newest).
    pending: Vec<Request>,
    done: Vec<Done>,
    running: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

/// Called by the worker after each finished patch.
type Notify = Arc<dyn Fn() + Send + Sync>;

/// One background thread computing large patches, started on first use.
struct Worker {
    shared: Arc<Shared>,
    notify: Notify,
}

impl Worker {
    fn new(notify: Notify) -> Self {
        Self {
            shared: Arc::default(),
            notify,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic in a job leaves the state consistent (it is only touched
        // under the lock), so a poisoned lock is still usable.
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `request`, replacing an older one for the same slot.
    fn submit(&self, request: Request) {
        let mut state = self.lock();
        state.pending.retain(|r| r.slot != request.slot);
        state.pending.push(request);
        if !state.running {
            state.running = true;
            let (shared, notify) = (self.shared.clone(), self.notify.clone());
            let spawned = std::thread::Builder::new()
                .name("obfuscation".into())
                .spawn(move || run_worker(&shared, notify));
            if let Err(err) = spawned {
                tracing::error!("cannot start the obfuscation worker: {err}");
                state.running = false;
            }
        }
        self.shared.wake.notify_one();
    }
}

fn run_worker(shared: &Shared, notify: Notify) {
    loop {
        let request = {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            while state.pending.is_empty() {
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            state.pending.remove(0)
        };
        let patch = request.job.run().as_ref().map(to_image);
        let done = Done {
            slot: request.slot,
            seq: request.seq,
            key: request.key,
            patch,
        };
        shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .done
            .push(done);
        notify();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use chrono::Local;
    use image::RgbaImage;

    use super::*;
    use crate::editor::geom::Rect;
    use crate::editor::{DocumentSource, Style};

    fn doc(size: u32) -> Document {
        let image = RgbaImage::from_fn(size, size, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 0, 255])
        });
        Document::new(image, DocumentSource::Clipboard, Local::now())
    }

    fn area(id: u64, rect: Rect) -> Shape {
        Shape::new(ShapeId(id), ShapeKind::Obfuscate { rect }, Style::default())
    }

    fn get(p: &Patches, slot: Slot, doc: &Document, shape: &Shape) -> Option<ShownPatch> {
        let key =
            PixelKey::new(doc, doc.shapes().len(), shape, &doc.step_numbers()).expect("inside");
        p.get(slot, doc, shape, &key)
    }

    /// Polls until the slot shows a patch newer than `after`.
    fn wait_newer(
        p: &Patches,
        slot: Slot,
        doc: &Document,
        shape: &Shape,
        after: Option<u64>,
    ) -> u64 {
        let start = Instant::now();
        loop {
            if let Some(v) = get(p, slot, doc, shape)
                .map(|s| s.version)
                .filter(|&v| Some(v) > after)
            {
                return v;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker result did not arrive"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn small_areas_are_computed_at_once_and_cached() {
        let (p, doc) = (Patches::new(egui::Context::default()), doc(200));
        let mut shape = area(1, Rect::new(10.0, 10.0, 50.0, 50.0));
        let first = get(&p, Slot::Shape(0, ShapeId(1)), &doc, &shape)
            .expect("computed at once")
            .version;
        assert_eq!(
            get(&p, Slot::Shape(0, ShapeId(1)), &doc, &shape).map(|s| s.version),
            Some(first),
            "cache hit"
        );
        shape.translate(crate::editor::geom::Point::new(5.0, 0.0));
        let moved = get(&p, Slot::Shape(0, ShapeId(1)), &doc, &shape)
            .expect("recomputed")
            .version;
        assert!(moved > first);
    }

    #[test]
    fn documents_keep_separate_patches() {
        let (p, doc) = (Patches::new(egui::Context::default()), doc(200));
        let shape = area(1, Rect::new(10.0, 10.0, 50.0, 50.0));
        let a = get(&p, Slot::Shape(1, ShapeId(1)), &doc, &shape)
            .expect("computed")
            .version;
        let b = get(&p, Slot::Shape(2, ShapeId(1)), &doc, &shape)
            .expect("computed")
            .version;
        assert_ne!(
            a, b,
            "the same shape id in another document is its own slot"
        );
        p.forget(1);
        assert!(!p.entries.borrow().contains_key(&Slot::Shape(1, ShapeId(1))));
        assert!(p.entries.borrow().contains_key(&Slot::Shape(2, ShapeId(1))));
    }

    #[test]
    fn a_finished_drawing_reuses_the_preview_patch() {
        let (p, doc) = (Patches::new(egui::Context::default()), doc(200));
        let drawn = area(0, Rect::new(10.0, 10.0, 50.0, 50.0));
        let preview = get(&p, Slot::Preview(0), &doc, &drawn)
            .expect("computed")
            .version;
        let committed = area(7, Rect::new(10.0, 10.0, 50.0, 50.0));
        assert_eq!(
            get(&p, Slot::Shape(0, ShapeId(7)), &doc, &committed).map(|s| s.version),
            Some(preview)
        );
    }

    #[test]
    fn large_areas_are_computed_in_the_background_showing_the_old_patch_meanwhile() {
        let (p, doc) = (Patches::new(egui::Context::default()), doc(1200));
        let slot = Slot::Shape(0, ShapeId(1));
        let mut shape = area(1, Rect::new(0.0, 0.0, 1000.0, 1000.0));
        assert!(
            get(&p, slot, &doc, &shape).is_none(),
            "nothing to show yet; not blocking"
        );
        let first = wait_newer(&p, slot, &doc, &shape, None);
        shape.translate(crate::editor::geom::Point::new(100.0, 100.0));
        assert_eq!(
            get(&p, slot, &doc, &shape).map(|s| s.version),
            Some(first),
            "old patch while computing"
        );
        assert!(wait_newer(&p, slot, &doc, &shape, Some(first)) > first);
    }

    #[test]
    fn a_late_background_result_does_not_replace_a_newer_patch() {
        let (p, doc) = (Patches::new(egui::Context::default()), doc(1200));
        let slot = Slot::Shape(0, ShapeId(1));
        let large = area(1, Rect::new(0.0, 0.0, 1000.0, 1000.0));
        assert!(get(&p, slot, &doc, &large).is_none());
        // Shrunk before the worker is done: computed at once.
        let small = area(1, Rect::new(0.0, 0.0, 40.0, 40.0));
        let shown = get(&p, slot, &doc, &small)
            .expect("computed at once")
            .version;
        let start = Instant::now();
        while p.worker.lock().done.is_empty() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker result did not arrive"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(get(&p, slot, &doc, &small).map(|s| s.version), Some(shown));
    }

    #[test]
    fn only_the_newest_request_per_slot_is_kept() {
        let (p, doc) = (Patches::new(egui::Context::default()), doc(1200));
        let slot = Slot::Shape(0, ShapeId(1));
        for x in 0..5 {
            let shape = area(1, Rect::new(x as f32, 0.0, 1000.0, 1000.0));
            get(&p, slot, &doc, &shape);
        }
        assert!(p.worker.lock().pending.len() <= 1);
        let last = area(1, Rect::new(4.0, 0.0, 1000.0, 1000.0));
        let key = PatchKey::new(&last, &PixelKey::new(&doc, 0, &last, &[]).expect("inside"));
        let start = Instant::now();
        while p.entries.borrow().get(&slot).and_then(|e| e.key.clone()) != Some(key.clone()) {
            get(&p, slot, &doc, &last);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "newest request not computed"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
