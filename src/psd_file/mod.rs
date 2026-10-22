//! Layered image files (.psd): saving a document with one layer per annotation,
//! and opening PSDs.
//!
//! Layers of a saved file, bottom to top: `Background` (the base image after
//! crop/rotate/flip), then one layer per shape in z-order, named like in the
//! layers panel, rasterized at full resolution and cropped to what it
//! covers in the image. The merged composite is what PNG export produces.
//! The shapes themselves are stored too ([`native`]), so the app reopens
//! the file with editable shapes; other programs ignore that data.

pub mod native;
pub mod reader;
pub mod writer;

use std::path::Path;

use image::RgbaImage;

use crate::editor::{Document, ShapeKind};
use crate::render;
use native::{LayerFingerprint, NativeData};
use writer::{Blend, Layer, PsdDocument, Resource};

pub use reader::{read_psd, OpenedPsd, PsdContent, ReadError};

/// Name of the bottom layer (the base image).
pub const BACKGROUND_NAME: &str = "Background";

/// The layered PSD content of `doc`, with its native data.
pub fn document_to_psd(doc: &Document) -> PsdDocument {
    let (width, height) = doc.image().dimensions();
    // The unobfuscated base image: why saving a PSD with blur/pixelate
    // areas asks first (see [`has_obfuscation`]).
    let mut layers = vec![Layer {
        name: BACKGROUND_NAME.to_owned(),
        left: 0,
        top: 0,
        image: doc.image().clone(),
        opacity: 255,
        visible: true,
        blend: Blend::Normal,
    }];
    let rasters = render::render_shape_layers(doc);
    for (shape, raster) in doc.shapes().iter().zip(rasters) {
        let opacity = (shape.style.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut layer = Layer {
            name: shape.layer_name(),
            left: 0,
            top: 0,
            // Nothing of it is inside the image: an empty layer keeps it listed.
            image: RgbaImage::new(0, 0),
            opacity,
            visible: shape.layer.visible,
            blend: Blend::Normal,
        };
        match (&shape.kind, raster) {
            // An unscaled image layer at whole pixels: its own pixels, exactly.
            (ShapeKind::Image { rect, image }, _)
                if rect.x.fract() == 0.0
                    && rect.y.fract() == 0.0
                    && (rect.width, rect.height)
                        == (image.0.width() as f32, image.0.height() as f32) =>
            {
                if let Some((left, top, pixels)) =
                    crop_to(&image.0, rect.x as i32, rect.y as i32, width, height)
                {
                    (layer.left, layer.top, layer.image) = (left, top, pixels);
                }
            }
            (_, Some(r)) => {
                (layer.left, layer.top, layer.image) = (r.left, r.top, r.image);
                layer.opacity = (r.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
                layer.blend = if r.multiply {
                    Blend::Multiply
                } else {
                    Blend::Normal
                };
            }
            (_, None) => {}
        }
        layers.push(layer);
    }
    let fingerprints = layers.iter().map(fingerprint).collect();
    let native = NativeData::new(width, height, doc.shapes(), fingerprints);
    PsdDocument {
        layers,
        composite: render::render_document(doc),
        resources: vec![Resource {
            id: native::RESOURCE_ID,
            name: native::RESOURCE_NAME.to_owned(),
            data: native.to_json(),
        }],
    }
}

/// Fingerprint of a layer as written.
fn fingerprint(layer: &Layer) -> LayerFingerprint {
    let (w, h) = layer.image.dimensions();
    LayerFingerprint::new(
        &layer.name,
        layer.left,
        layer.top,
        w,
        h,
        layer.image.as_raw(),
    )
}

/// The part of `image` placed at (`left`, `top`) that lies inside a
/// `width` × `height` document, with its position; `None` if nothing does.
fn crop_to(
    image: &RgbaImage,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
) -> Option<(i32, i32, RgbaImage)> {
    let x0 = left.max(0);
    let y0 = top.max(0);
    let x1 = (left + image.width() as i32).min(width as i32);
    let y1 = (top + image.height() as i32).min(height as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let part = image::imageops::crop_imm(
        image,
        (x0 - left) as u32,
        (y0 - top) as u32,
        (x1 - x0) as u32,
        (y1 - y0) as u32,
    );
    Some((x0, y0, part.to_image()))
}

/// Whether `doc` has blur/pixelate areas: a PSD keeps the original pixels
/// below them (in the background layer), so it must not be shared as is.
pub fn has_obfuscation(doc: &Document) -> bool {
    doc.shapes()
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Obfuscate { .. }))
}

/// Encodes `doc` as a layered PSD file.
pub fn encode_document(doc: &Document) -> std::io::Result<Vec<u8>> {
    writer::encode(&document_to_psd(doc))
}

/// Whether a layer read by the `psd` crate is hidden. Its `visible()`
/// returns the raw flag bit 1, which image editors set for *hidden* layers
/// (GIMP and psd-tools read it that way too); the crate version is pinned
/// and a test guards this.
pub(crate) fn is_hidden(layer: &psd::PsdLayer) -> bool {
    layer.visible()
}

/// Whether `path` has the `.psd` extension.
pub fn is_psd_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("psd"))
}

#[cfg(test)]
mod tests {
    use chrono::Local;
    use image::{Rgba, RgbaImage};

    use super::*;
    use crate::editor::geom::{Point, Rect};
    use crate::editor::{
        Color, Command, DocumentSource, History, LayerImage, LayerMeta, ObfuscateMode, Obfuscation,
        Shape, ShapeId, ShapeKind, Style,
    };

    pub(crate) fn sample_document(width: u32, height: u32) -> Document {
        let image = RgbaImage::from_fn(width, height, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        });
        let mut doc = Document::new(image, DocumentSource::Clipboard, Local::now());
        let mut history = History::default();
        let blur = Style {
            obfuscation: Obfuscation {
                mode: ObfuscateMode::Blur,
                ..Obfuscation::default()
            },
            ..Style::default()
        };
        let kinds = vec![
            (
                ShapeKind::Rect {
                    rect: Rect::new(10.0, 10.0, 80.0, 40.0),
                },
                Style {
                    fill: Some(Color::WHITE),
                    ..Style::default()
                },
            ),
            (
                ShapeKind::Arrow {
                    from: Point::new(20.0, 90.0),
                    to: Point::new(150.0, 60.0),
                },
                Style::default(),
            ),
            (
                ShapeKind::Highlight {
                    rect: Rect::new(5.0, 5.0, 60.0, 20.0),
                },
                Style {
                    stroke: Color::YELLOW,
                    opacity: 0.4,
                    ..Style::default()
                },
            ),
            (
                ShapeKind::Obfuscate {
                    rect: Rect::new(100.0, 20.0, 50.0, 30.0),
                },
                blur,
            ),
            (
                ShapeKind::Text {
                    rect: Rect::new(30.0, 100.0, 80.0, 30.0),
                    text: "Hello".into(),
                    wrap: false,
                },
                Style::default(),
            ),
            (
                ShapeKind::Step {
                    center: Point::new(170.0, 120.0),
                },
                Style::default(),
            ),
        ];
        for (kind, style) in kinds {
            let mut shape = Shape::new(doc.allocate_id(), kind, style);
            doc.register_shape(&mut shape);
            let index = doc.shapes().len();
            history.execute(Command::AddShape { index, shape }, &mut doc);
        }
        doc
    }

    /// The psd crate lists layers top first (it reverses the file order).
    fn bottom_up(psd: &psd::Psd) -> Vec<&psd::PsdLayer> {
        psd.layers().iter().rev().collect()
    }

    #[test]
    fn saved_psd_opens_in_the_psd_crate() {
        let doc = sample_document(200, 150);
        let bytes = encode_document(&doc).expect("encode");
        let psd = psd::Psd::from_bytes(&bytes).expect("the psd crate parses our file");
        assert_eq!((psd.width(), psd.height()), (200, 150));
        let layers = bottom_up(&psd);
        let names: Vec<&str> = layers.iter().map(|l| l.name()).collect();
        assert_eq!(
            names,
            [
                "Background",
                "Rectangle 1",
                "Arrow 1",
                "Highlight 1",
                "Obfuscation 1",
                "Text \"Hello\"",
                "Step 1"
            ]
        );
        // The composite is the flattened document.
        let flat = render::render_document(&doc);
        assert_eq!(psd.rgba(), flat.as_raw().as_slice());
        // Layer offsets and transparency: the rectangle layer starts at its
        // outline (10, 10) minus half the 3 px stroke and the anti-aliasing margin.
        let rect = layers[1];
        assert!(
            (5..=9).contains(&rect.layer_left()) && (5..=9).contains(&rect.layer_top()),
            "{} {}",
            rect.layer_left(),
            rect.layer_top()
        );
        let rgba = rect.rgba();
        let at = |x: usize, y: usize| &rgba[(y * 200 + x) * 4..][..4];
        assert_eq!(at(50, 30), [255, 255, 255, 255], "white fill");
        assert_eq!(at(150, 100)[3], 0, "transparent outside the layer");
        let highlight = layers[3];
        assert_eq!(highlight.opacity(), 102, "40 %");
        assert_eq!(format!("{:?}", highlight.blend_mode()), "Multiply");
    }

    #[test]
    fn hidden_shapes_are_hidden_layers() {
        let mut doc = sample_document(200, 150);
        let id = doc.shapes()[0].id;
        let mut layer = doc.shapes()[0].layer.clone();
        layer.visible = false;
        History::default().execute(
            Command::ChangeLayer {
                id,
                layer,
                label: "hide",
            },
            &mut doc,
        );
        let bytes = encode_document(&doc).expect("encode");
        let psd = psd::Psd::from_bytes(&bytes).expect("parse");
        assert!(is_hidden(bottom_up(&psd)[1]));
        assert!(!is_hidden(bottom_up(&psd)[2]));
    }

    /// `sample_document` plus an image layer and layers renamed, hidden and locked.
    fn rich_document() -> Document {
        let mut doc = sample_document(200, 150);
        let mut history = History::default();
        let pixels = RgbaImage::from_fn(4, 3, |x, y| {
            Rgba([10 * x as u8, 20 * y as u8, 200, 60 + 40 * x as u8])
        });
        let kind = ShapeKind::Image {
            rect: Rect::new(20.0, 30.0, 4.0, 3.0),
            image: LayerImage::new(pixels),
        };
        let mut image = Shape::new(
            doc.allocate_id(),
            kind,
            Style {
                opacity: 0.5,
                ..Style::default()
            },
        );
        doc.register_shape(&mut image);
        history.execute(
            Command::AddShape {
                index: 2,
                shape: image,
            },
            &mut doc,
        );
        let change = |doc: &mut Document, i: usize, f: &dyn Fn(&mut LayerMeta)| {
            let id = doc.shapes()[i].id;
            let mut layer = doc.shapes()[i].layer.clone();
            f(&mut layer);
            History::default().execute(
                Command::ChangeLayer {
                    id,
                    layer,
                    label: "test",
                },
                doc,
            );
        };
        change(&mut doc, 0, &|l| l.custom_name = Some("Größe – Ω".into()));
        change(&mut doc, 1, &|l| l.visible = false);
        change(&mut doc, 4, &|l| l.locked = true);
        doc
    }

    /// What must survive a round trip (ids are assigned anew).
    fn shape_data(shapes: &[Shape]) -> Vec<(ShapeKind, Style, LayerMeta)> {
        shapes
            .iter()
            .map(|s| (s.kind.clone(), s.style.clone(), s.layer.clone()))
            .collect()
    }

    #[test]
    fn files_saved_under_the_old_app_name_stay_editable() {
        let doc = sample_document(120, 90);
        let mut psd = document_to_psd(&doc);
        let resource = &mut psd.resources[0];
        let mut data = NativeData::from_json(&resource.data).expect("native data");
        data.app = native::OLD_NAME.to_owned();
        resource.name = native::OLD_NAME.to_owned();
        resource.data = data.to_json();
        let bytes = writer::encode(&psd).expect("encode");
        let content = read_psd(&bytes).expect("read");
        let native = content
            .native
            .as_ref()
            .expect("found")
            .as_ref()
            .expect("valid");
        assert_eq!(native.shapes.len(), doc.shapes().len());
    }

    #[test]
    fn oversized_documents_are_refused_before_parsing() {
        let mut bytes = encode_document(&sample_document(4, 4)).expect("encode");
        // Height and width in the header: 30000 × 30000.
        bytes[14..18].copy_from_slice(&30_000u32.to_be_bytes());
        bytes[18..22].copy_from_slice(&30_000u32.to_be_bytes());
        assert!(matches!(read_psd(&bytes), Err(ReadError::Unsupported(_))));
        bytes[14..18].copy_from_slice(&0u32.to_be_bytes());
        assert!(matches!(read_psd(&bytes), Err(ReadError::Corrupt(_))));
    }

    #[test]
    fn slices_resources_with_huge_counts_are_not_parsed() {
        // A version 7 slices resource whose descriptor claims 2^32 - 1
        // fields: the crate would reserve memory for all of them and abort.
        let mut data = Vec::new();
        data.extend_from_slice(&7i32.to_be_bytes()); // version
        data.extend_from_slice(&16i32.to_be_bytes()); // descriptor version
        data.extend_from_slice(&0u32.to_be_bytes()); // empty name
        data.extend_from_slice(&0u32.to_be_bytes()); // class ID: 4-byte key
        data.extend_from_slice(b"null");
        data.extend_from_slice(&u32::MAX.to_be_bytes()); // field count
        let doc = sample_document(30, 20);
        let mut psd = document_to_psd(&doc);
        psd.resources.insert(
            0,
            writer::Resource {
                id: 1050,
                name: String::new(),
                data,
            },
        );
        let content = read_psd(&writer::encode(&psd).expect("encode")).expect("read");
        assert_eq!((content.width, content.height), (30, 20));
        assert!(
            matches!(content.native, Some(Ok(_))),
            "own block still found"
        );
    }

    #[test]
    fn psd_round_trip_restores_editable_shapes() {
        let doc = rich_document();
        let bytes = encode_document(&doc).expect("encode");
        let content = read_psd(&bytes).expect("read");
        let native = content
            .native
            .as_ref()
            .expect("native data")
            .as_ref()
            .expect("valid");
        assert_eq!(native.version, native::VERSION);
        assert!(content.layers_match(native), "unchanged layers");
        let (background, shapes) = content.native_document(native).expect("document");
        assert_eq!(background, *doc.image(), "original background pixels");
        assert_eq!(
            shape_data(&shapes),
            shape_data(doc.shapes()),
            "type, geometry, style, text, layer, z-order"
        );

        // The restored document numbers new shapes after the old ones.
        let mut restored =
            Document::with_shapes(background, DocumentSource::Clipboard, Local::now(), shapes);
        let mut rect = Shape::new(
            ShapeId(0),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 5.0, 5.0),
            },
            Style::default(),
        );
        restored.register_shape(&mut rect);
        assert_eq!(rect.layer.number, 2, "after Rectangle 1");
    }

    #[test]
    fn layers_changed_elsewhere_are_detected() {
        let doc = rich_document();
        let mut psd = document_to_psd(&doc);
        psd.layers[2].image.put_pixel(0, 0, Rgba([1, 2, 3, 255]));
        let content = read_psd(&writer::encode(&psd).expect("encode")).expect("read");
        let native = content
            .native
            .as_ref()
            .expect("native data")
            .as_ref()
            .expect("valid");
        assert!(!content.layers_match(native));

        let mut psd = document_to_psd(&doc);
        psd.layers.pop();
        let content = read_psd(&writer::encode(&psd).expect("encode")).expect("read");
        assert!(
            !content.layers_match(content.native.as_ref().unwrap().as_ref().unwrap()),
            "a layer deleted"
        );
    }

    #[test]
    fn newer_native_data_falls_back_to_the_layers() {
        let doc = sample_document(200, 150);
        let mut psd = document_to_psd(&doc);
        let json = String::from_utf8(psd.resources[0].data.clone()).expect("utf8");
        psd.resources[0].data = json
            .replacen("\"version\":1", "\"version\":99", 1)
            .into_bytes();
        let content = read_psd(&writer::encode(&psd).expect("encode")).expect("read");
        assert!(matches!(
            content.native,
            Some(Err(native::NativeError::TooNew(99)))
        ));
        let (_, shapes, _) = content.layered_document();
        assert_eq!(
            shapes.len(),
            doc.shapes().len(),
            "every layer as an image layer"
        );
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/psd")
            .join(name);
        std::fs::read(path).expect("fixture")
    }

    #[test]
    fn foreign_psd_opens_with_its_layers() {
        let content = read_psd(&fixture("rle-3-layer-8x8.psd")).expect("read");
        assert!(content.native.is_none());
        assert_eq!((content.width, content.height), (8, 8));
        let (background, shapes, notes) = content.layered_document();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(background.dimensions(), (8, 8));
        assert_eq!(
            background.get_pixel(3, 3).0,
            [255, 0, 0, 255],
            "red bottom layer"
        );
        let names: Vec<String> = shapes.iter().map(Shape::layer_name).collect();
        assert_eq!(names, ["Green Layer", "Blue Layer"]);
        let ShapeKind::Image { rect, image } = &shapes[1].kind else {
            panic!("image layer")
        };
        assert_eq!(*rect, Rect::new(0.0, 0.0, 8.0, 8.0));
        assert_eq!(image.0.get_pixel(0, 0).0, [0, 0, 255, 255]);
        // Flattened again, the layers give the file's composite.
        let doc =
            Document::with_shapes(background, DocumentSource::Clipboard, Local::now(), shapes);
        assert_eq!(render::render_document(&doc), content.composite);
    }

    #[test]
    fn foreign_psd_keeps_transparency_and_order() {
        let content = read_psd(&fixture("transparent-top-layer-2x1.psd")).expect("read");
        let (background, shapes, _) = content.layered_document();
        assert_eq!(shapes.len(), 2);
        let doc =
            Document::with_shapes(background, DocumentSource::Clipboard, Local::now(), shapes);
        let flat = render::render_document(&doc);
        // Top layer: left pixel transparent (green shows through), right pixel blue.
        assert_eq!(flat.get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert_eq!(flat.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }

    #[test]
    fn layer_groups_are_reported() {
        let content = read_psd(&fixture(
            "green-1x1-one-group-one-layer-inside-one-outside.psd",
        ))
        .expect("read");
        let (_, _, notes) = content.layered_document();
        assert!(notes.iter().any(|n| n.contains("groups")), "{notes:?}");
    }

    #[test]
    fn other_files_are_not_psds() {
        assert!(matches!(
            read_psd(b"\x89PNG\r\n\x1a\n...."),
            Err(ReadError::NotPsd)
        ));
        let mut psb = encode_document(&sample_document(10, 10)).expect("encode");
        psb[5] = 2;
        assert!(matches!(read_psd(&psb), Err(ReadError::Unsupported(_))));
    }

    #[test]
    fn blur_and_pixelate_are_detected_for_the_warning() {
        assert!(has_obfuscation(&sample_document(50, 40)));
        let plain = Document::new(
            RgbaImage::new(5, 5),
            DocumentSource::Clipboard,
            Local::now(),
        );
        assert!(!has_obfuscation(&plain));
    }

    /// Writes a sample PSD for checks in other programs:
    /// `PSD_SAMPLE_OUT=sample.psd cargo test --lib write_sample_psd -- --ignored`
    #[test]
    #[ignore = "writes a file"]
    fn write_sample_psd() {
        let path = std::env::var_os("PSD_SAMPLE_OUT").expect("PSD_SAMPLE_OUT");
        std::fs::write(path, encode_document(&rich_document()).expect("encode")).expect("write");
    }

    /// `cargo test --release --lib psd_4k -- --ignored --nocapture`
    #[test]
    #[ignore = "timing"]
    fn psd_4k_saves_quickly() {
        let doc = sample_document(3840, 2160);
        let start = std::time::Instant::now();
        let bytes = encode_document(&doc).expect("encode");
        let elapsed = start.elapsed();
        println!(
            "4K PSD with 6 shapes: {} KB in {elapsed:?}",
            bytes.len() / 1024
        );
        assert!(elapsed.as_secs_f32() < 3.0);
    }
}
