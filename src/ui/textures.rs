//! Large images as GPU textures: split into tiles, since the GPU limits
//! the texture size (8192 px with egui's default limits) and multi-monitor
//! screenshots are larger.
//!
//! Every tile also holds a margin of its neighbors' pixels, so filtering
//! (smooth when zoomed out, also from the smaller mipmap levels) samples
//! the right pixels at the tile edges and no seams show.

use eframe::egui::{
    self, pos2, vec2, Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions,
};
use image::RgbaImage;

/// Largest side of a tile's inner area in pixels (smaller if the GPU
/// limit, as egui knows it, is lower: before the first frame it assumes
/// 2048 px).
const MAX_TILE: u32 = 4096;
/// Pixels of the neighbors kept around each tile (enough for 1 px at the
/// 1/16 mipmap level).
const PAD: u32 = 16;

/// How an image is filtered: zoomed out it is smoothed, zoomed in its
/// pixels are shown as squares (as image editors do).
pub const PIXELATED: TextureOptions = TextureOptions {
    magnification: egui::TextureFilter::Nearest,
    minification: egui::TextureFilter::Linear,
    wrap_mode: egui::TextureWrapMode::ClampToEdge,
    mipmap_mode: Some(egui::TextureFilter::Linear),
};

/// Smooth in both directions (blurred areas, text).
pub const SMOOTH: TextureOptions = TextureOptions {
    mipmap_mode: Some(egui::TextureFilter::Linear),
    ..TextureOptions::LINEAR
};

struct Tile {
    texture: TextureHandle,
    /// The inner area in image pixels: x, y, width, height.
    area: [u32; 4],
    /// The inner area within the (padded) texture.
    uv: Rect,
}

/// An image uploaded as textures. Cheap to clone (the textures are shared).
#[derive(Clone)]
pub struct TiledImage {
    size: [u32; 2],
    tiles: std::sync::Arc<Vec<Tile>>,
}

impl TiledImage {
    /// Uploads `image`. Can run on any thread (the upload itself happens
    /// with the next frame), so large images are prepared off the UI thread.
    pub fn new(
        ctx: &egui::Context,
        name: &str,
        image: &RgbaImage,
        options: TextureOptions,
    ) -> Self {
        Self::from_rgba(
            ctx,
            name,
            image.width(),
            image.height(),
            image.as_raw(),
            options,
        )
    }

    /// Like [`Self::new`] for straight-alpha RGBA rows of `width` pixels.
    pub fn from_rgba(
        ctx: &egui::Context,
        name: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
        options: TextureOptions,
    ) -> Self {
        Self::build(
            ctx,
            name,
            [width, height],
            rgba,
            options,
            Color32::from_rgba_unmultiplied,
        )
    }

    /// Like [`Self::from_rgba`] for premultiplied RGBA (tiny-skia pixmaps).
    pub fn from_premultiplied(
        ctx: &egui::Context,
        name: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
        options: TextureOptions,
    ) -> Self {
        Self::build(
            ctx,
            name,
            [width, height],
            rgba,
            options,
            Color32::from_rgba_premultiplied,
        )
    }

    fn build(
        ctx: &egui::Context,
        name: &str,
        [width, height]: [u32; 2],
        rgba: &[u8],
        options: TextureOptions,
        color: fn(u8, u8, u8, u8) -> Color32,
    ) -> Self {
        let mut tiles = Vec::new();
        let tile = tile_size(ctx);
        for y in (0..height).step_by(tile as usize) {
            for x in (0..width).step_by(tile as usize) {
                let area = [x, y, tile.min(width - x), tile.min(height - y)];
                // The padded area, clamped to the image.
                let (px, py) = (x.saturating_sub(PAD), y.saturating_sub(PAD));
                let pr = (x + area[2] + PAD).min(width);
                let pb = (y + area[3] + PAD).min(height);
                let (pw, ph) = (pr - px, pb - py);
                let mut pixels = Vec::with_capacity(pw as usize * ph as usize);
                for row in py..pb {
                    let start = (row as usize * width as usize + px as usize) * 4;
                    let bytes = &rgba[start..start + pw as usize * 4];
                    pixels.extend(bytes.chunks_exact(4).map(|p| color(p[0], p[1], p[2], p[3])));
                }
                let texture = ctx.load_texture(
                    format!("{name}-{x}-{y}"),
                    ColorImage::new([pw as usize, ph as usize], pixels),
                    options,
                );
                let uv = Rect::from_min_max(
                    pos2((x - px) as f32 / pw as f32, (y - py) as f32 / ph as f32),
                    pos2(
                        (x + area[2] - px) as f32 / pw as f32,
                        (y + area[3] - py) as f32 / ph as f32,
                    ),
                );
                tiles.push(Tile { texture, area, uv });
            }
        }
        Self {
            size: [width, height],
            tiles: std::sync::Arc::new(tiles),
        }
    }

    /// One texture sharing `image`'s pixels (no copy), if it fits the GPU
    /// limit egui knows; `None` for larger images (use the tiled constructors).
    pub fn shared(
        ctx: &egui::Context,
        name: &str,
        image: std::sync::Arc<ColorImage>,
        options: TextureOptions,
    ) -> Option<Self> {
        let [w, h] = image.size;
        let limit = ctx.input(|i| i.max_texture_side);
        if w > limit || h > limit {
            return None;
        }
        let area = [0, 0, u32::try_from(w).ok()?, u32::try_from(h).ok()?];
        let texture = ctx.load_texture(name, image, options);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        Some(Self {
            size: [area[2], area[3]],
            tiles: std::sync::Arc::new(vec![Tile { texture, area, uv }]),
        })
    }

    /// Width and height in pixels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Paints the image with its top-left corner at `origin`, `scale`
    /// points per image pixel; only tiles within the painter's clip.
    pub fn paint(&self, painter: &egui::Painter, origin: Pos2, scale: f32, tint: Color32) {
        let clip = painter.clip_rect();
        for tile in self.tiles.iter() {
            let [x, y, w, h] = tile.area.map(|v| v as f32 * scale);
            let rect = Rect::from_min_size(origin + vec2(x, y), vec2(w, h));
            if rect.intersects(clip) {
                painter.image(tile.texture.id(), rect, tile.uv, tint);
            }
        }
    }

    /// Paints the whole image stretched over `target`.
    pub fn paint_stretched(&self, painter: &egui::Painter, target: Rect, tint: Color32) {
        if target.intersects(painter.clip_rect()) {
            let [w, h] = self.size.map(|v| v as f32);
            self.paint_part(
                painter,
                Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h)),
                target,
                tint,
            );
        }
    }

    /// Paints the image part `source` (image pixels) into `target`.
    pub fn paint_part(&self, painter: &egui::Painter, source: Rect, target: Rect, tint: Color32) {
        let scale = vec2(
            target.width() / source.width(),
            target.height() / source.height(),
        );
        for tile in self.tiles.iter() {
            let [x, y, w, h] = tile.area.map(|v| v as f32);
            let area = Rect::from_min_size(pos2(x, y), vec2(w, h));
            let part = area.intersect(source);
            if !part.is_positive() {
                continue;
            }
            let to_uv = |p: Pos2| {
                let t = (p - area.min) / area.size();
                pos2(
                    tile.uv.min.x + t.x * tile.uv.width(),
                    tile.uv.min.y + t.y * tile.uv.height(),
                )
            };
            let screen = Rect::from_min_max(
                target.min + (part.min - source.min) * scale,
                target.min + (part.max - source.min) * scale,
            );
            painter.image(
                tile.texture.id(),
                screen,
                Rect::from_min_max(to_uv(part.min), to_uv(part.max)),
                tint,
            );
        }
    }
}

/// The inner tile size: padded tiles must fit the GPU limit egui knows.
fn tile_size(ctx: &egui::Context) -> u32 {
    let limit = u32::try_from(ctx.input(|i| i.max_texture_side)).unwrap_or(u32::MAX);
    MAX_TILE.min(limit.saturating_sub(2 * PAD)).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_images_are_split_into_padded_tiles() {
        let ctx = egui::Context::default();
        let tile = tile_size(&ctx);
        let (w, h) = (tile + 100, 50);
        let image =
            TiledImage::from_rgba(&ctx, "t", w, h, &vec![255; (w * h * 4) as usize], PIXELATED);
        assert_eq!(image.size(), [w, h]);
        assert_eq!(image.tiles.len(), 2);
        let second = &image.tiles[1];
        assert_eq!(second.area, [tile, 0, 100, 50]);
        assert!(
            image.tiles[0].texture.size()[0] as u32 <= ctx.input(|i| i.max_texture_side) as u32
        );
        assert_eq!(second.texture.size(), [(100 + PAD) as usize, 50]);
        assert!((second.uv.min.x - PAD as f32 / (100 + PAD) as f32).abs() < 1e-6);
        assert_eq!(second.uv.max.x, 1.0);
    }
}
