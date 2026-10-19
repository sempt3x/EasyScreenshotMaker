//! Obfuscation effects (pixelate, blur) on an area of an RGBA8 buffer.
//!
//! The functions work in place on raw 4-byte pixels in image coordinates,
//! so the result does not depend on zoom or pan. Buffers are expected to be
//! premultiplied (tiny-skia pixmaps, canvas patches): averaging premultiplied
//! values weights each color by its alpha, so transparent pixels do not
//! darken the result.

use crate::editor::geom::Rect;
use crate::editor::{ObfuscateMode, Obfuscation};

/// Obfuscates `rect` of the premultiplied `width` × `height` buffer `data`
/// as `settings` say. Strengths outside the allowed ranges are clamped, so
/// a bad value can never leave the area readable.
pub fn apply(data: &mut [u8], width: u32, height: u32, rect: &Rect, settings: &Obfuscation) {
    let area = PixelArea::from_rect(rect);
    match settings.mode {
        ObfuscateMode::Pixelate => {
            let (lo, hi) = Obfuscation::PIXEL_SIZE_RANGE;
            pixelate(data, width, height, area, settings.pixel_size.clamp(lo, hi));
        }
        ObfuscateMode::Blur => {
            let (lo, hi) = Obfuscation::BLUR_RADIUS_RANGE;
            blur(
                data,
                width,
                height,
                area,
                settings.blur_radius.clamp(lo, hi) as f32,
            );
        }
    }
}

/// How far around its area an effect with `settings` depends on pixels:
/// the blur's reach, or a pixel block (whose average may include pixels
/// outside a region that cuts through it).
pub fn context_margin(settings: &Obfuscation) -> u32 {
    match settings.mode {
        ObfuscateMode::Pixelate => settings.pixel_size.clamp(
            Obfuscation::PIXEL_SIZE_RANGE.0,
            Obfuscation::PIXEL_SIZE_RANGE.1,
        ),
        ObfuscateMode::Blur => {
            let (lo, hi) = Obfuscation::BLUR_RADIUS_RANGE;
            box_radii(settings.blur_radius.clamp(lo, hi) as f32)
                .iter()
                .sum::<usize>() as u32
        }
    }
}

/// A rectangle of whole pixels, `left..right` × `top..bottom` (exclusive
/// ends). May extend beyond the image or be empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelArea {
    /// First column.
    pub left: i32,
    /// First row.
    pub top: i32,
    /// Column after the last one.
    pub right: i32,
    /// Row after the last one.
    pub bottom: i32,
}

impl PixelArea {
    /// Pixels of `r`, with every edge rounded to the nearest pixel border.
    pub fn from_rect(r: &Rect) -> Self {
        // `as` saturates for huge or NaN coordinates.
        let round = |v: f32| v.round() as i32;
        Self {
            left: round(r.x.min(r.right())),
            top: round(r.y.min(r.bottom())),
            right: round(r.x.max(r.right())),
            bottom: round(r.y.max(r.bottom())),
        }
    }

    /// Width in pixels (0 if empty).
    pub fn width(&self) -> u32 {
        self.right.saturating_sub(self.left).max(0) as u32
    }

    /// Height in pixels (0 if empty).
    pub fn height(&self) -> u32 {
        self.bottom.saturating_sub(self.top).max(0) as u32
    }

    /// `true` if the area contains no pixel.
    pub fn is_empty(&self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    /// The area grown by `d` pixels on every side.
    pub fn inflate(&self, d: i32) -> Self {
        Self {
            left: self.left.saturating_sub(d),
            top: self.top.saturating_sub(d),
            right: self.right.saturating_add(d),
            bottom: self.bottom.saturating_add(d),
        }
    }

    /// The area as a rectangle.
    pub fn to_rect(&self) -> Rect {
        Rect::new(
            self.left as f32,
            self.top as f32,
            self.width() as f32,
            self.height() as f32,
        )
    }

    /// The part inside a `width` × `height` image; `None` if nothing is.
    pub fn clamp(&self, width: u32, height: u32) -> Option<Self> {
        let w = i32::try_from(width).unwrap_or(i32::MAX);
        let h = i32::try_from(height).unwrap_or(i32::MAX);
        let clamped = Self {
            left: self.left.clamp(0, w),
            top: self.top.clamp(0, h),
            right: self.right.clamp(0, w),
            bottom: self.bottom.clamp(0, h),
        };
        (!clamped.is_empty()).then_some(clamped)
    }
}

/// Largest pixel block (keeps the per-block sums within `u32`).
// 4096² × 255 = 4 278 190 080 < 2³².
const MAX_BLOCK: u32 = 4096;

/// Replaces `area` of the `width` × `height` buffer `data` with square
/// blocks of `block` pixels, each filled with the average of its pixels.
///
/// The block grid starts at `area`'s own top-left corner (before clipping to
/// the image), so it stays put when the area is dragged partly off the
/// image. Blocks cut by the image or the area's edges are averaged over the
/// pixels they actually cover. Does nothing if `data` does not hold exactly
/// `width × height` pixels.
pub fn pixelate(data: &mut [u8], width: u32, height: u32, area: PixelArea, block: u32) {
    if data.len() != width as usize * height as usize * 4 {
        return;
    }
    let Some(clip) = area.clamp(width, height) else {
        return;
    };
    let block = block.clamp(1, MAX_BLOCK) as i32;
    let stride = width as usize * 4;
    // Byte ranges (within a row) of the block columns, clipped to the area.
    // The first column starts on the area's grid at or left of the clip
    // (`clip.left >= area.left`, so the division rounds down).
    let grid_x = area.left + (clip.left - area.left) / block * block;
    let columns: Vec<(usize, usize)> = (grid_x..clip.right)
        .step_by(block as usize)
        .map(|x0| {
            (
                x0.max(clip.left) as usize * 4,
                (x0 + block).min(clip.right) as usize * 4,
            )
        })
        .collect();
    // The first block row may be cut by the image or area top; the rest
    // start on the grid, so they can be handed out to threads in whole blocks.
    let grid_y = area.top + (clip.top - area.top) / block * block;
    let first = ((grid_y + block).min(clip.bottom) - clip.top) as usize;
    let rows = &mut data[clip.top as usize * stride..clip.bottom as usize * stride];
    let (head, tail) = rows.split_at_mut(first * stride);
    let band = block as usize * stride;
    pixelate_bands(head, stride, band, &columns);
    let tail_rows = tail.len() / stride;
    let threads = thread_count(
        tail_rows * clip.width() as usize,
        tail_rows.div_ceil(block as usize),
    );
    par_units(tail, band, threads, |_, chunk| {
        pixelate_bands(chunk, stride, band, &columns)
    });
}

/// Pixelates `rows` (whole image rows of `stride` bytes) band by band, each
/// band `band` bytes (one block row; the last may be shorter), within the
/// block `columns`.
fn pixelate_bands(rows: &mut [u8], stride: usize, band: usize, columns: &[(usize, usize)]) {
    let mut sums = vec![[0u32; 4]; columns.len()];
    for band in rows.chunks_mut(band) {
        sums.fill([0; 4]);
        for row in band.chunks_exact(stride) {
            for (sum, &(a, b)) in sums.iter_mut().zip(columns) {
                for px in row[a..b].chunks_exact(4) {
                    sum[0] += u32::from(px[0]);
                    sum[1] += u32::from(px[1]);
                    sum[2] += u32::from(px[2]);
                    sum[3] += u32::from(px[3]);
                }
            }
        }
        let rows = (band.len() / stride) as u32;
        let averages: Vec<[u8; 4]> = sums
            .iter()
            .zip(columns)
            .map(|(sum, &(a, b))| {
                let n = (b - a) as u32 / 4 * rows;
                sum.map(|s| ((s + n / 2) / n) as u8)
            })
            .collect();
        for row in band.chunks_exact_mut(stride) {
            for (avg, &(a, b)) in averages.iter().zip(columns) {
                for px in row[a..b].chunks_exact_mut(4) {
                    px.copy_from_slice(avg);
                }
            }
        }
    }
}

/// Number of box blur passes approximating a Gaussian.
const BOX_PASSES: usize = 3;

/// Width of the column strips the vertical blur works on: small enough
/// that a strip of a 4K-high area stays in the CPU cache across passes.
const STRIP: usize = 16;

/// Below this many pixels a single thread is faster than spawning more.
const PARALLEL_MIN_PIXELS: usize = 1 << 16;

thread_local! {
    /// The blur's intermediate buffers (after the horizontal and vertical
    /// passes), kept per thread: a live preview blurs the same area again
    /// and again, and fresh buffers of that size cost milliseconds in page
    /// faults alone. Grows to the largest area blurred on the thread.
    static BLUR_SCRATCH: std::cell::RefCell<(Vec<u8>, Vec<u8>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// The first `len` bytes of `buffer`, grown if needed (contents unspecified).
fn scratch(buffer: &mut Vec<u8>, len: usize) -> &mut [u8] {
    if buffer.len() < len {
        buffer.resize(len, 0);
    }
    &mut buffer[..len]
}

/// Blurs `area` of the `width` × `height` buffer `data` with a Gaussian of
/// standard deviation `sigma`, approximated by three box blurs per axis
/// (cost independent of `sigma`).
///
/// Pixels around the area are read as context, so its edges blend in
/// naturally; beyond the image border the edge pixels are repeated (nothing
/// outside the image is read). Only pixels inside the area are changed.
/// Does nothing if `data` does not hold exactly `width × height` pixels.
pub fn blur(data: &mut [u8], width: u32, height: u32, area: PixelArea, sigma: f32) {
    if data.len() != width as usize * height as usize * 4 || sigma.is_nan() || sigma <= 0.0 {
        return;
    }
    let Some(clip) = area.clamp(width, height) else {
        return;
    };
    let radii = box_radii(sigma);
    // Everything the area depends on: the passes' reaches add up.
    let margin = radii.iter().sum::<usize>().min(i32::MAX as usize) as i32;
    let region = clip.inflate(margin).clamp(width, height).unwrap_or(clip);
    let (rw, rh) = (region.width() as usize, region.height() as usize);
    let (cw, ch) = (clip.width() as usize, clip.height() as usize);
    let (dx, dy) = (
        (clip.left - region.left) as usize,
        (clip.top - region.top) as usize,
    );
    let stride = width as usize * 4;
    let threads = thread_count(rw * rh, rh);

    // Horizontal: all three passes per row in scratch rows; keeps the area's
    // columns of every region row (the vertical passes need the margin rows).
    BLUR_SCRATCH.with_borrow_mut(|(horizontal, vertical)| {
        let horizontal = scratch(horizontal, cw * rh * 4);
        let source = &*data;
        par_units(horizontal, cw * 4, threads, |y0, out| {
            let (mut s1, mut s2) = (vec![0u8; rw * 4], vec![0u8; rw * 4]);
            for (i, out_row) in out.chunks_exact_mut(cw * 4).enumerate() {
                let y = region.top as usize + y0 + i;
                let row = &source[y * stride + region.left as usize * 4..][..rw * 4];
                box_blur_row(row, &mut s1, radii[0]);
                box_blur_row(&s1, &mut s2, radii[1]);
                box_blur_row(&s2, &mut s1, radii[2]);
                out_row.copy_from_slice(&s1[dx * 4..][..cw * 4]);
            }
        });

        // Vertical: strips of STRIP columns, each stored contiguously
        // (strip-major) so threads own disjoint strips; area rows only.
        let strip_len = STRIP * 4 * ch;
        let vertical = scratch(vertical, cw * ch * 4);
        let horizontal = &*horizontal;
        par_units(
            vertical,
            strip_len,
            threads.min(cw.div_ceil(STRIP)),
            |s0, out| {
                let (mut t1, mut t2) = (Vec::new(), Vec::new());
                for (k, out_strip) in out.chunks_mut(strip_len).enumerate() {
                    let x0 = (s0 + k) * STRIP;
                    let sw = (cw - x0).min(STRIP);
                    t1.clear();
                    for y in 0..rh {
                        t1.extend_from_slice(&horizontal[(y * cw + x0) * 4..][..sw * 4]);
                    }
                    t2.resize(t1.len(), 0);
                    box_blur_columns(&t1, &mut t2, sw, rh, 0, radii[0]);
                    box_blur_columns(&t2, &mut t1, sw, rh, 0, radii[1]);
                    box_blur_columns(&t1, out_strip, sw, rh, dy, radii[2]);
                }
            },
        );

        // Back into the area; the margin was context only.
        let vertical = &*vertical;
        let rows = &mut data[clip.top as usize * stride..clip.bottom as usize * stride];
        par_units(rows, stride, threads.min(ch), |y0, chunk| {
            // Strip by strip, so each strip is read sequentially.
            for (k, x0) in (0..cw).step_by(STRIP).enumerate() {
                let len = (cw - x0).min(STRIP) * 4;
                let strip = &vertical[k * strip_len + y0 * len..];
                let left = (clip.left as usize + x0) * 4;
                for (row, src) in chunk.chunks_exact_mut(stride).zip(strip.chunks_exact(len)) {
                    row[left..left + len].copy_from_slice(src);
                }
            }
        });
    });
}

/// Radii of the box blurs whose succession approximates a Gaussian of
/// `sigma` (W. M. Wells, "Efficient synthesis of Gaussian filters by
/// cascaded uniform filters", 1986).
fn box_radii(sigma: f32) -> [usize; BOX_PASSES] {
    let n = BOX_PASSES as f32;
    let var12 = 12.0 * sigma * sigma;
    // Ideal (odd) box width, rounded down to odd; some boxes get the next odd width.
    // n boxes of width w have variance n (w² − 1) / 12; solved for w.
    let ideal = (var12 / n + 1.0).sqrt();
    let mut lower = ideal.floor().max(1.0);
    if lower % 2.0 == 0.0 {
        lower -= 1.0;
    }
    // How many boxes get `lower` (the rest `lower + 2`) so the summed
    // variance comes closest to sigma².
    let smaller =
        ((var12 - n * lower * lower - 4.0 * n * lower - 3.0 * n) / (-4.0 * lower - 4.0)).round();
    std::array::from_fn(|i| {
        let width = if (i as f32) < smaller {
            lower
        } else {
            lower + 2.0
        };
        ((width - 1.0) / 2.0) as usize
    })
}

/// Threads worth using for `pixels` of work split into `units`.
pub(crate) fn thread_count(pixels: usize, units: usize) -> usize {
    if pixels < PARALLEL_MIN_PIXELS {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(units)
        .max(1)
}

/// Runs `f(first_unit, chunk)` on `threads` consecutive groups of the units
/// of `unit_len` bytes that make up `out` (the last unit may be shorter).
pub(crate) fn par_units(
    out: &mut [u8],
    unit_len: usize,
    threads: usize,
    f: impl Fn(usize, &mut [u8]) + Sync,
) {
    let units = out.len().div_ceil(unit_len.max(1));
    if threads <= 1 || units <= 1 {
        f(0, out);
        return;
    }
    let per = units.div_ceil(threads);
    std::thread::scope(|scope| {
        for (i, chunk) in out.chunks_mut(per * unit_len).enumerate() {
            let f = &f;
            scope.spawn(move || f(i * per, chunk));
        }
    });
}

/// Divides by a box width with a multiplication (`(sum * mul) >> 16`).
fn reciprocal(width: usize) -> u32 {
    // A window sum is at most width × 255, so sum × mul stays near
    // 255 × 2¹⁶: no `u32` overflow for any box width.
    let width = width as u32;
    ((1 << 16) + width / 2) / width
}

/// Horizontal box blur of radius `r` of one row of pixels; the edge pixels
/// are repeated.
fn box_blur_row(src: &[u8], out: &mut [u8], r: usize) {
    let Some(last) = (src.len() / 4).checked_sub(1) else {
        return;
    };
    let mul = reciprocal(2 * r + 1);
    let px = |x: usize| &src[x.min(last) * 4..][..4];
    let mut sum = [0u32; 4];
    // Window -r..=r around x = 0, with the left edge pixel repeated.
    for i in 0..=2 * r {
        let p = px(i.saturating_sub(r));
        for c in 0..4 {
            sum[c] += u32::from(p[c]);
        }
    }
    // Writes the average and slides the window by one pixel. `1 << 15` is
    // one half in 16.16 fixed point: the division rounds to nearest.
    let mut step = |o: &mut [u8], add: &[u8], sub: &[u8]| {
        for c in 0..4 {
            o[c] = ((sum[c] * mul + (1 << 15)) >> 16).min(255) as u8;
            sum[c] = sum[c] + u32::from(add[c]) - u32::from(sub[c]);
        }
    };
    // Edge pixels are repeated near the ends only; the interior
    // (r <= x < last - r) needs no clamping.
    let n = last + 1;
    let lo = r.min(n);
    let hi = (last.saturating_sub(r)).max(lo);
    for x in 0..lo {
        step(
            &mut out[x * 4..][..4],
            px(x + r + 1),
            px(x.saturating_sub(r)),
        );
    }
    let adds = src[((lo + r + 1).min(n) * 4)..].chunks_exact(4);
    let subs = src[(lo - r.min(lo)) * 4..].chunks_exact(4);
    for ((o, add), sub) in out[lo * 4..hi * 4].chunks_exact_mut(4).zip(adds).zip(subs) {
        step(o, add, sub);
    }
    for x in hi..n {
        step(
            &mut out[x * 4..][..4],
            px(x + r + 1),
            px(x.saturating_sub(r)),
        );
    }
}

/// Vertical box blur of radius `r` from `src` (`w` × `h`) into the rows
/// starting at `y0` held in `out`; the edge rows are repeated. Keeps one
/// running sum per column and walks down row by row (cache friendly).
fn box_blur_columns(src: &[u8], out: &mut [u8], w: usize, h: usize, y0: usize, r: usize) {
    let mul = reciprocal(2 * r + 1);
    let row = |y: isize| {
        let y = y.clamp(0, h as isize - 1) as usize;
        &src[y * w * 4..][..w * 4]
    };
    let mut sums = vec![0u32; w * 4];
    for dy in -(r as isize)..=r as isize {
        for (s, &v) in sums.iter_mut().zip(row(y0 as isize + dy)) {
            *s += u32::from(v);
        }
    }
    for (i, out_row) in out.chunks_exact_mut(w * 4).enumerate() {
        let y = (y0 + i) as isize;
        for (o, &s) in out_row.iter_mut().zip(&sums) {
            *o = ((s * mul + (1 << 15)) >> 16).min(255) as u8;
        }
        let (add, sub) = (row(y + r as isize + 1), row(y - r as isize));
        for ((s, &a), &b) in sums.iter_mut().zip(add).zip(sub) {
            *s = *s + u32::from(a) - u32::from(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opaque gray image whose pixel value is `f(x, y)`.
    fn image(width: u32, height: u32, f: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let v = f(x, y);
                data.extend_from_slice(&[v, v, v, 255]);
            }
        }
        data
    }

    fn gray(data: &[u8], width: u32, x: u32, y: u32) -> u8 {
        data[((y * width + x) * 4) as usize]
    }

    fn area(left: i32, top: i32, right: i32, bottom: i32) -> PixelArea {
        PixelArea {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn full_blocks_get_their_average() {
        // 4×4 image, values 0..15; 2 px blocks.
        let mut data = image(4, 4, |x, y| (y * 4 + x) as u8);
        pixelate(&mut data, 4, 4, area(0, 0, 4, 4), 2);
        // Top-left block: 0, 1, 4, 5 → 2.5 → 3 (rounded).
        assert_eq!(gray(&data, 4, 0, 0), 3);
        assert_eq!(gray(&data, 4, 1, 1), 3);
        // Bottom-right block: 10, 11, 14, 15 → 12.5 → 13.
        assert_eq!(gray(&data, 4, 3, 3), 13);
        assert_eq!(data[3], 255, "alpha averaged too");
    }

    #[test]
    fn partial_edge_blocks_average_their_actual_pixels() {
        // 5×1 image, 3 px blocks: [10, 20, 30] and the partial [100, 200].
        let values = [10, 20, 30, 100, 200];
        let mut data = image(5, 1, |x, _| values[x as usize]);
        pixelate(&mut data, 5, 1, area(0, 0, 5, 1), 3);
        let out: Vec<u8> = (0..5).map(|x| gray(&data, 5, x, 0)).collect();
        assert_eq!(out, [20, 20, 20, 150, 150], "not diluted by missing pixels");
    }

    #[test]
    fn grid_is_aligned_to_the_area_not_the_image() {
        // Area starts at x = 1: blocks are [1, 2] and [3, 4]; pixel 0 untouched.
        let mut data = image(5, 1, |x, _| (x * 10) as u8);
        pixelate(&mut data, 5, 1, area(1, 0, 5, 1), 2);
        let out: Vec<u8> = (0..5).map(|x| gray(&data, 5, x, 0)).collect();
        assert_eq!(out, [0, 15, 15, 35, 35]);
    }

    #[test]
    fn grid_stays_put_when_the_area_leaves_the_image() {
        // Area from x = -3 with 4 px blocks: the first block covers -3..1, so
        // only pixel 0 of it lies in the image; the next block is 1..5.
        let mut data = image(6, 1, |x, _| (x * 10) as u8);
        pixelate(&mut data, 6, 1, area(-3, 0, 6, 1), 4);
        let out: Vec<u8> = (0..6).map(|x| gray(&data, 6, x, 0)).collect();
        assert_eq!(out, [0, 25, 25, 25, 25, 50]);
    }

    #[test]
    fn pixels_outside_the_area_are_untouched() {
        let original = image(8, 8, |x, y| (x * 7 + y * 13) as u8);
        let mut data = original.clone();
        pixelate(&mut data, 8, 8, area(2, 3, 6, 7), 3);
        for y in 0..8 {
            for x in 0..8 {
                if !(2..6).contains(&x) || !(3..7).contains(&y) {
                    assert_eq!(gray(&data, 8, x, y), gray(&original, 8, x, y), "({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn premultiplied_average_weights_by_alpha() {
        // Opaque white (255) next to fully transparent (premultiplied 0, 0, 0, 0).
        let mut data = vec![255, 255, 255, 255, 0, 0, 0, 0];
        pixelate(&mut data, 2, 1, area(0, 0, 2, 1), 2);
        // Half-transparent white, premultiplied: color = alpha.
        assert_eq!(&data[..4], &[128, 128, 128, 128]);
        assert_eq!(&data[4..], &[128, 128, 128, 128]);
    }

    #[test]
    fn area_outside_the_image_or_bad_buffer_does_nothing() {
        let original = image(4, 4, |x, _| x as u8);
        let mut data = original.clone();
        pixelate(&mut data, 4, 4, area(10, 10, 20, 20), 2);
        pixelate(&mut data, 4, 4, area(-5, 0, 0, 4), 2);
        pixelate(&mut data[..8], 4, 4, area(0, 0, 4, 4), 2);
        assert_eq!(data, original);
    }

    /// Straightforward separable box blurs (edge-extended) for comparison.
    fn reference_blur(data: &[u8], w: usize, h: usize, sigma: f32) -> Vec<u8> {
        let mut cur: Vec<f64> = data.iter().map(|&v| f64::from(v)).collect();
        for vertical in [false, true] {
            for r in box_radii(sigma) {
                let r = r as isize;
                let mut next = vec![0.0; cur.len()];
                for y in 0..h as isize {
                    for x in 0..w as isize {
                        for c in 0..4 {
                            let mut sum = 0.0;
                            for d in -r..=r {
                                let (sx, sy) = if vertical { (x, y + d) } else { (x + d, y) };
                                let (sx, sy) =
                                    (sx.clamp(0, w as isize - 1), sy.clamp(0, h as isize - 1));
                                sum += cur[(sy as usize * w + sx as usize) * 4 + c];
                            }
                            next[(y as usize * w + x as usize) * 4 + c] = sum / (2 * r + 1) as f64;
                        }
                    }
                }
                cur = next;
            }
        }
        cur.iter().map(|&v| v.round() as u8).collect()
    }

    /// Deterministic noise.
    fn noise(width: u32, height: u32) -> Vec<u8> {
        image(width, height, |x, y| {
            (x.wrapping_mul(2_654_435_761)
                .wrapping_add(y.wrapping_mul(40_503))
                >> 7) as u8
        })
    }

    #[test]
    fn box_radii_approximate_the_gaussian_variance() {
        for sigma in [1.0f32, 2.5, 10.0, 50.0] {
            // Variance of a box of width 2r + 1 is ((2r + 1)² - 1) / 12 = r(r + 1) / 3.
            let variance: f32 = box_radii(sigma)
                .iter()
                .map(|&r| (r * (r + 1)) as f32 / 3.0)
                .sum();
            let rel = (variance.sqrt() - sigma).abs() / sigma;
            assert!(rel < 0.2, "sigma {sigma}: got {}", variance.sqrt());
        }
    }

    #[test]
    fn blur_matches_a_straightforward_implementation() {
        // Large enough for the multi-threaded path (> 65 536 pixels).
        let (w, h) = (400u32, 200u32);
        let original = noise(w, h);
        let mut data = original.clone();
        blur(&mut data, w, h, area(0, 0, w as i32, h as i32), 3.0);
        let expected = reference_blur(&original, w as usize, h as usize, 3.0);
        let worst = data
            .iter()
            .zip(&expected)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(worst <= 2, "max deviation {worst}");
    }

    #[test]
    fn blur_does_not_read_outside_the_image() {
        // A uniform image stays uniform up to its borders: reading anything
        // outside (e.g. zeros) would darken the edges.
        let mut data = image(40, 30, |_, _| 200);
        blur(&mut data, 40, 30, area(-20, -20, 60, 50), 10.0);
        assert!(data.chunks_exact(4).all(|p| p == [200, 200, 200, 255]));
    }

    #[test]
    fn blur_changes_only_the_area_and_uses_context_around_it() {
        // Left half black, right half white; blur 10..20 × 0..10 across the edge at x = 15.
        let original = image(30, 10, |x, _| if x < 15 { 0 } else { 255 });
        let mut data = original.clone();
        blur(&mut data, 30, 10, area(10, 0, 20, 10), 2.0);
        for y in 0..10 {
            for x in 0..30 {
                if !(10..20).contains(&x) {
                    assert_eq!(
                        gray(&data, 30, x, y),
                        gray(&original, 30, x, y),
                        "({x}, {y})"
                    );
                }
            }
        }
        assert!(
            (100..156).contains(&gray(&data, 30, 15, 5))
                || (100..156).contains(&gray(&data, 30, 14, 5))
        );
        // Context: the area's left edge sees only black around it, so stays black.
        assert_eq!(gray(&data, 30, 10, 5), 0);
    }

    #[test]
    fn blur_ignores_bad_input() {
        let original = noise(8, 8);
        let mut data = original.clone();
        blur(&mut data, 8, 8, area(0, 0, 8, 8), 0.0);
        blur(&mut data, 8, 8, area(0, 0, 8, 8), f32::NAN);
        blur(&mut data, 8, 8, area(20, 20, 30, 30), 5.0);
        blur(&mut data[..16], 8, 8, area(0, 0, 8, 8), 5.0);
        assert_eq!(data, original);
    }

    /// `cargo test --release --lib bench_obfuscation -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_obfuscation() {
        use std::time::Instant;
        let (w, h) = (3840u32, 2160u32);
        let original = noise(w, h);
        let time = |name: &str, f: &dyn Fn(&mut Vec<u8>)| {
            let runs = 5;
            let mut best = f64::MAX;
            for _ in 0..runs {
                let mut data = original.clone();
                let start = Instant::now();
                f(&mut data);
                best = best.min(start.elapsed().as_secs_f64() * 1000.0);
            }
            println!("{name:<44} {best:>8.1} ms");
        };
        let full = area(0, 0, w as i32, h as i32);
        let half = area(500, 300, 2420, 1380);
        for block in [2, 12, 64] {
            time(&format!("pixelate 4K full, block {block}"), &|d| {
                pixelate(d, w, h, full, block)
            });
        }
        time("pixelate 1920×1080 area, block 12", &|d| {
            pixelate(d, w, h, half, 12)
        });
        for sigma in [1.0, 10.0, 50.0] {
            time(&format!("blur 4K full, sigma {sigma}"), &|d| {
                blur(d, w, h, full, sigma)
            });
        }
        time("blur 1920×1080 area, sigma 10", &|d| {
            blur(d, w, h, half, 10.0)
        });
        let img = image::RgbaImage::from_raw(w, h, original.clone()).unwrap();
        for sigma in [1.0f32, 10.0] {
            let start = Instant::now();
            let _ = image::imageops::blur(&img, sigma);
            println!(
                "{:<44} {:>8.1} ms",
                format!("image::imageops::blur 4K, sigma {sigma}"),
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    #[test]
    fn rect_is_rounded_and_clamped_to_the_image() {
        let a = PixelArea::from_rect(&Rect::new(-10.4, 5.6, 30.0, 200.0));
        assert_eq!(a, area(-10, 6, 20, 206));
        assert_eq!(a.clamp(100, 50), Some(area(0, 6, 20, 50)));
        // Negative size (unnormalized) is handled like the normalized rect.
        assert_eq!(
            PixelArea::from_rect(&Rect::new(10.0, 10.0, -5.0, -5.0)),
            area(5, 5, 10, 10)
        );
        // Entirely outside, or too thin to cover a pixel.
        assert_eq!(area(100, 0, 120, 10).clamp(100, 50), None);
        assert_eq!(
            PixelArea::from_rect(&Rect::new(3.2, 3.0, 0.2, 10.0)).clamp(100, 50),
            None
        );
    }
}
