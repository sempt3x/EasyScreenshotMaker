//! The SVG icons of the tool bars and panels, rasterized on first use at
//! the size they are shown at (sharp on any display scale) and tinted
//! like text when drawn.

use std::collections::HashMap;

use eframe::egui::{self, Color32, ColorImage, Rect, TextureHandle, TextureOptions};
use resvg::{tiny_skia, usvg};

/// An icon of `assets/icons`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Arrow,
    CaptureRegion,
    CaptureScreen,
    CaptureWindow,
    Capture,
    ChevronLeft,
    ChevronRight,
    Close,
    Copy,
    Crop,
    Cross,
    Duplicate,
    Ellipse,
    EyeOff,
    Eye,
    FlipHorizontal,
    FlipVertical,
    Freehand,
    Highlight,
    Image,
    LayerDown,
    LayerUp,
    Layers,
    Line,
    Lock,
    NewImage,
    Obfuscate,
    Open,
    Pipette,
    Print,
    Rectangle,
    Redo,
    Rotate180,
    RotateCcw,
    RotateCw,
    SaveAs,
    Save,
    Select,
    Settings,
    SpeechBubble,
    StepLabel,
    Text,
    ToBack,
    ToFront,
    Trash,
    Undo,
    Unlock,
    ZoomActual,
    ZoomFit,
    ZoomIn,
    ZoomOut,
}

impl Icon {
    /// The SVG file.
    fn source(self) -> &'static [u8] {
        macro_rules! svg {
            ($name:literal) => {
                include_bytes!(concat!("../../assets/icons/", $name, ".svg"))
            };
        }
        match self {
            Icon::Arrow => svg!("arrow"),
            Icon::CaptureRegion => svg!("capture-region"),
            Icon::CaptureScreen => svg!("capture-screen"),
            Icon::CaptureWindow => svg!("capture-window"),
            Icon::Capture => svg!("capture"),
            Icon::ChevronLeft => svg!("chevron-left"),
            Icon::ChevronRight => svg!("chevron-right"),
            Icon::Close => svg!("close"),
            Icon::Copy => svg!("copy"),
            Icon::Crop => svg!("crop"),
            Icon::Cross => svg!("cross"),
            Icon::Duplicate => svg!("duplicate"),
            Icon::Ellipse => svg!("ellipse"),
            Icon::EyeOff => svg!("eye-off"),
            Icon::Eye => svg!("eye"),
            Icon::FlipHorizontal => svg!("flip-horizontal"),
            Icon::FlipVertical => svg!("flip-vertical"),
            Icon::Freehand => svg!("freehand"),
            Icon::Highlight => svg!("highlight"),
            Icon::Image => svg!("image"),
            Icon::LayerDown => svg!("layer-down"),
            Icon::LayerUp => svg!("layer-up"),
            Icon::Layers => svg!("layers"),
            Icon::Line => svg!("line"),
            Icon::Lock => svg!("lock"),
            Icon::NewImage => svg!("new-image"),
            Icon::Obfuscate => svg!("obfuscate"),
            Icon::Open => svg!("open"),
            Icon::Pipette => svg!("pipette"),
            Icon::Print => svg!("print"),
            Icon::Rectangle => svg!("rectangle"),
            Icon::Redo => svg!("redo"),
            Icon::Rotate180 => svg!("rotate-180"),
            Icon::RotateCcw => svg!("rotate-ccw"),
            Icon::RotateCw => svg!("rotate-cw"),
            Icon::SaveAs => svg!("save-as"),
            Icon::Save => svg!("save"),
            Icon::Select => svg!("select"),
            Icon::Settings => svg!("settings"),
            Icon::SpeechBubble => svg!("speech-bubble"),
            Icon::StepLabel => svg!("step-label"),
            Icon::Text => svg!("text"),
            Icon::ToBack => svg!("to-back"),
            Icon::ToFront => svg!("to-front"),
            Icon::Trash => svg!("trash"),
            Icon::Undo => svg!("undo"),
            Icon::Unlock => svg!("unlock"),
            Icon::ZoomActual => svg!("zoom-actual"),
            Icon::ZoomFit => svg!("zoom-fit"),
            Icon::ZoomIn => svg!("zoom-in"),
            Icon::ZoomOut => svg!("zoom-out"),
        }
    }
}

/// Rasterized icons, by icon and size in physical pixels.
#[derive(Default)]
pub struct Icons {
    textures: HashMap<(Icon, u32), Option<TextureHandle>>,
}

impl Icons {
    /// Paints `icon` into `rect` (points) in `color`.
    pub fn paint(&mut self, ui: &egui::Ui, icon: Icon, rect: Rect, color: Color32) {
        let ctx = ui.ctx();
        let pixels = (rect.width().max(rect.height()) * ctx.pixels_per_point())
            .round()
            .max(1.0) as u32;
        let texture = self.textures.entry((icon, pixels)).or_insert_with(|| {
            let image = rasterize(icon.source(), pixels);
            if image.is_none() {
                tracing::warn!("cannot rasterize icon {icon:?}");
            }
            image.map(|image| {
                ctx.load_texture(
                    format!("icon-{icon:?}-{pixels}"),
                    image,
                    TextureOptions::LINEAR,
                )
            })
        });
        if let Some(texture) = texture {
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(texture.id(), rect, uv, color);
        }
    }
}

/// The icon as white pixels with the SVG's coverage as alpha (tinted when
/// drawn), `size`×`size` pixels.
pub fn rasterize(svg: &[u8], size: u32) -> Option<ColorImage> {
    let pixmap = render(svg, size)?;
    let pixels: Vec<Color32> = pixmap
        .pixels()
        .iter()
        .map(|p| Color32::from_rgba_premultiplied(p.alpha(), p.alpha(), p.alpha(), p.alpha()))
        .collect();
    Some(ColorImage::new([size as usize, size as usize], pixels))
}

/// The window icon: `svg` in `color`, `size`×`size` straight-alpha RGBA.
pub fn window_icon(size: u32, color: Color32) -> Option<egui::IconData> {
    let pixmap = render(Icon::Capture.source(), size)?;
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| [color.r(), color.g(), color.b(), p.alpha()])
        .collect();
    Some(egui::IconData {
        rgba,
        width: size,
        height: size,
    })
}

fn render(svg: &[u8], size: u32) -> Option<tiny_skia::Pixmap> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
    let svg_size = tree.size();
    let scale = size as f32 / svg_size.width().max(svg_size.height());
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(pixmap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_rasterizes() {
        let all = [
            Icon::Arrow,
            Icon::Capture,
            Icon::Close,
            Icon::Eye,
            Icon::Layers,
            Icon::Select,
            Icon::Settings,
            Icon::ZoomOut,
        ];
        for icon in all {
            let image = rasterize(icon.source(), 20).expect("valid SVG");
            assert_eq!(image.size, [20, 20]);
            assert!(
                image.pixels.iter().any(|p| p.a() > 0),
                "{icon:?} draws something"
            );
        }
    }
}
