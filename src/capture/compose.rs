//! Composes per-monitor pixel data into one RGBA desktop image in a single
//! pass: channel swizzle, opaque alpha and gap filling happen while copying,
//! so every destination byte is written exactly once.

use crate::geometry::IRect;

/// Channel order of a source buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Blue, green, red, (ignored) alpha: GDI DIBs and DXGI duplication frames.
    Bgra,
    /// Red, green, blue, (ignored) alpha: xcap images (non-Windows backend).
    #[cfg_attr(windows, allow(dead_code))]
    Rgba,
}

/// One monitor image to be placed into the destination.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    /// Position and size in destination pixels.
    pub rect: IRect,
    /// Pixel rows; row `y` starts at `y * pitch`.
    pub data: &'a [u8],
    /// Bytes per source row (at least `rect.width * 4`).
    pub pitch: usize,
    /// Channel order of `data`.
    pub format: PixelFormat,
}

/// Color of destination pixels not covered by any source (opaque black).
const GAP: [u8; 4] = [0, 0, 0, 255];

/// Below this many pixels the work is not worth spreading over threads.
const PARALLEL_THRESHOLD: usize = 1 << 20;

/// Writes `sources` into the RGBA buffer `dst` of `width`×`height` pixels
/// (`width * 4` bytes per row). Pixels covered by no source become opaque
/// black; all alpha values are set to 255. Later sources win where they overlap.
///
/// Panics if `dst` is smaller than `width * height * 4` bytes or a source's
/// data is shorter than its rectangle requires; callers construct both.
pub fn compose(dst: &mut [u8], width: u32, height: u32, sources: &[Source<'_>]) {
    let stride = width as usize * 4;
    let dst = &mut dst[..stride * height as usize];
    if stride == 0 {
        return;
    }
    let threads = if dst.len() / 4 >= PARALLEL_THRESHOLD {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    } else {
        1
    };
    let band_rows = (height as usize).div_ceil(threads).max(1);
    if threads == 1 {
        compose_rows(dst, 0, width, sources);
        return;
    }
    std::thread::scope(|scope| {
        for (band, rows) in dst.chunks_mut(band_rows * stride).enumerate() {
            scope.spawn(move || compose_rows(rows, band * band_rows, width, sources));
        }
    });
}

/// Composes the destination rows starting at row `first_row` (`rows` holds
/// whole rows only).
fn compose_rows(rows: &mut [u8], first_row: usize, width: u32, sources: &[Source<'_>]) {
    let stride = width as usize * 4;
    let mut spans: Vec<(usize, usize, &Source<'_>)> = Vec::with_capacity(sources.len());
    for (i, row) in rows.chunks_exact_mut(stride).enumerate() {
        let y = (first_row + i) as i32;
        // Horizontal spans [x0, x1) of the sources covering this row, clipped.
        spans.clear();
        for source in sources {
            let r = source.rect;
            if y < r.y || y >= r.bottom() {
                continue;
            }
            let x0 = r.x.clamp(0, width as i32) as usize;
            let x1 = r.right().clamp(0, width as i32) as usize;
            if x0 < x1 {
                spans.push((x0, x1, source));
            }
        }
        fill_gaps(row, &spans);
        for &(x0, x1, source) in &spans {
            let src_y = (y - source.rect.y) as usize;
            // Non-negative: `x0` was clamped to at least `rect.x`.
            let src_x = (x0 as i64 - i64::from(source.rect.x)) as usize;
            let start = src_y * source.pitch + src_x * 4;
            let src = &source.data[start..start + (x1 - x0) * 4];
            convert(&mut row[x0 * 4..x1 * 4], src, source.format);
        }
    }
}

/// Fills the parts of `row` that no span covers. Works on a sorted copy so the
/// spans keep their draw order (later sources win on overlap).
fn fill_gaps(row: &mut [u8], spans: &[(usize, usize, &Source<'_>)]) {
    let mut order: Vec<(usize, usize)> = spans.iter().map(|&(a, b, _)| (a, b)).collect();
    order.sort_by_key(|&(a, _)| a);
    let mut covered = 0;
    let width = row.len() / 4;
    // The empty sentinel span at the row end fills a trailing gap.
    for (x0, x1) in order.into_iter().chain(std::iter::once((width, width))) {
        if x0 > covered {
            for px in row[covered * 4..x0 * 4].chunks_exact_mut(4) {
                px.copy_from_slice(&GAP);
            }
        }
        covered = covered.max(x1);
    }
}

/// Copies one span of pixels, converting to RGBA with opaque alpha.
fn convert(dst: &mut [u8], src: &[u8], format: PixelFormat) {
    match format {
        PixelFormat::Bgra => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                // B G R A (little-endian) -> R G B 0xFF.
                let rgba = ((v >> 16) & 0xFF) | (v & 0xFF00) | ((v & 0xFF) << 16) | 0xFF00_0000;
                d.copy_from_slice(&rgba.to_le_bytes());
            }
        }
        PixelFormat::Rgba => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d.copy_from_slice(&[s[0], s[1], s[2], 255]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn swizzles_bgra_and_forces_opaque_alpha() {
        let src = [1, 2, 3, 0, 10, 20, 30, 7];
        let mut dst = vec![0; 8];
        let source = Source {
            rect: IRect::new(0, 0, 2, 1),
            data: &src,
            pitch: 8,
            format: PixelFormat::Bgra,
        };
        compose(&mut dst, 2, 1, &[source]);
        assert_eq!(dst, [3, 2, 1, 255, 30, 20, 10, 255]);
    }

    #[test]
    fn places_sources_respects_pitch_and_fills_gaps() {
        // 4×2 destination; a 1×1 RGBA source at (1, 0) with a padded row and
        // a 2×1 BGRA source at (2, 1). Everything else is a gap.
        let red = [255, 0, 0, 9, 0xEE, 0xEE, 0xEE, 0xEE];
        let blue_bgra = [255, 0, 0, 0, 255, 0, 0, 0];
        let sources = [
            Source {
                rect: IRect::new(1, 0, 1, 1),
                data: &red,
                pitch: 8,
                format: PixelFormat::Rgba,
            },
            Source {
                rect: IRect::new(2, 1, 2, 1),
                data: &blue_bgra,
                pitch: 8,
                format: PixelFormat::Bgra,
            },
        ];
        let mut dst = vec![7; 4 * 2 * 4];
        compose(&mut dst, 4, 2, &sources);
        assert_eq!(pixel(&dst, 4, 0, 0), GAP);
        assert_eq!(pixel(&dst, 4, 1, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&dst, 4, 3, 0), GAP);
        assert_eq!(pixel(&dst, 4, 1, 1), GAP);
        assert_eq!(pixel(&dst, 4, 2, 1), [0, 0, 255, 255]);
        assert_eq!(pixel(&dst, 4, 3, 1), [0, 0, 255, 255]);
    }

    #[test]
    fn sources_are_clipped_to_destination() {
        let src = vec![50; 4 * 4 * 4];
        let source = Source {
            rect: IRect::new(-2, -2, 4, 4),
            data: &src,
            pitch: 16,
            format: PixelFormat::Rgba,
        };
        let mut dst = vec![0; 3 * 3 * 4];
        compose(&mut dst, 3, 3, &[source]);
        assert_eq!(pixel(&dst, 3, 0, 0), [50, 50, 50, 255]);
        assert_eq!(pixel(&dst, 3, 1, 1), [50, 50, 50, 255]);
        assert_eq!(pixel(&dst, 3, 2, 0), GAP);
        assert_eq!(pixel(&dst, 3, 0, 2), GAP);
    }

    #[test]
    fn parallel_bands_match_sequential_result() {
        // Large enough to take the multi-threaded path; height not divisible
        // by typical thread counts.
        let (w, h) = (1031u32, 1021u32);
        let src: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        let sources = [Source {
            rect: IRect::new(3, 5, w - 10, h - 7),
            data: &src,
            pitch: w as usize * 4,
            format: PixelFormat::Bgra,
        }];
        let mut parallel = vec![0; (w * h * 4) as usize];
        compose(&mut parallel, w, h, &sources);
        let mut sequential = vec![0; (w * h * 4) as usize];
        compose_rows(&mut sequential, 0, w, &sources);
        assert!(parallel == sequential);
    }
}
