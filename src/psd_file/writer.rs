//! A minimal PSD writer: 8-bit RGB with RGBA pixel layers.
//!
//! Writes what image editors (GIMP, Photopea and others) need to open a layered file:
//! the file header, an empty color mode section, image resources, the layer
//! and mask information (layer records with RGBA channels, Pascal and
//! Unicode (`luni`) names, opacity, visibility and blend mode) and the
//! merged composite image. Pixel data is PackBits (RLE) compressed.
//! Layout per the published PSD file format specification (version 1).

use std::io::{self, Write};

use image::RgbaImage;

/// Largest width/height of a PSD (PSB, the large format, is not written).
pub const MAX_SIZE: u32 = 30_000;

/// How a layer combines with the layers below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    /// Normal (source over).
    Normal,
    /// Multiply (highlighters).
    Multiply,
}

impl Blend {
    fn key(self) -> &'static [u8; 4] {
        match self {
            Blend::Normal => b"norm",
            Blend::Multiply => b"mul ",
        }
    }
}

/// One pixel layer.
#[derive(Debug, Clone)]
pub struct Layer {
    /// Name shown in the layers panel.
    pub name: String,
    /// Position of the layer's top-left pixel in the document.
    pub left: i32,
    /// Position of the layer's top-left pixel in the document.
    pub top: i32,
    /// Pixels (straight alpha); may be empty (0 × 0).
    pub image: RgbaImage,
    /// Opacity, 0–255.
    pub opacity: u8,
    /// Hidden layers are kept but not shown.
    pub visible: bool,
    /// Blend mode.
    pub blend: Blend,
}

/// An image resource block (readers ignore IDs they do not know).
#[derive(Debug, Clone)]
pub struct Resource {
    /// Resource ID.
    pub id: u16,
    /// Name (ASCII; usually empty).
    pub name: String,
    /// Content.
    pub data: Vec<u8>,
}

/// A layered RGB document.
#[derive(Debug, Clone)]
pub struct PsdDocument {
    /// Layers, bottom to top.
    pub layers: Vec<Layer>,
    /// The merged result (what viewers without layer support show); its
    /// size is the document size.
    pub composite: RgbaImage,
    /// Image resources.
    pub resources: Vec<Resource>,
}

/// Encodes `psd` as a PSD file.
pub fn encode(psd: &PsdDocument) -> io::Result<Vec<u8>> {
    let (width, height) = psd.composite.dimensions();
    if width == 0 || height == 0 || width > MAX_SIZE || height > MAX_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a PSD must be 1 to {MAX_SIZE} pixels wide and high (this image: {width} × {height})"),
        ));
    }
    let composite_alpha = psd.composite.pixels().any(|p| p.0[3] < 255);
    let channels: u16 = if composite_alpha { 4 } else { 3 };
    let mut out = Vec::with_capacity(psd.composite.as_raw().len() / 2);

    // File header (26 bytes): signature, version (1 = PSD; 2 would be
    // PSB), 6 reserved zero bytes, channel count, height, width, depth and
    // color mode.
    out.extend_from_slice(b"8BPS");
    put_u16(&mut out, 1);
    out.extend_from_slice(&[0; 6]);
    put_u16(&mut out, channels);
    put_u32(&mut out, height);
    put_u32(&mut out, width);
    put_u16(&mut out, 8); // bits per channel
    put_u16(&mut out, 3); // RGB

    // Color mode data: none for RGB.
    put_u32(&mut out, 0);

    // Image resources: a length, then blocks of "8BIM", ID, Pascal name
    // (padded to an even length), data size and data (padded to even).
    let mut resources = Vec::new();
    for resource in &psd.resources {
        resources.extend_from_slice(b"8BIM");
        put_u16(&mut resources, resource.id);
        put_pascal(&mut resources, &resource.name, 2);
        put_u32(&mut resources, len_u32(resource.data.len())?);
        resources.extend_from_slice(&resource.data);
        if resource.data.len() % 2 == 1 {
            resources.push(0);
        }
    }
    put_u32(&mut out, len_u32(resources.len())?);
    out.extend_from_slice(&resources);

    // Layer and mask information.
    let layer_info = layer_info(&psd.layers, composite_alpha)?;
    // Section length: the layer info's own length field, the layer info and
    // the (empty) global layer mask info's length field.
    put_u32(&mut out, len_u32(4 + layer_info.len() + 4)?);
    put_u32(&mut out, len_u32(layer_info.len())?);
    out.extend_from_slice(&layer_info);
    put_u32(&mut out, 0); // global layer mask info

    // Merged image: one compression flag, then all rows of all channels.
    let planes: Vec<usize> = (0..usize::from(channels)).collect();
    let encoded = rle_channels(&psd.composite, &planes);
    // Compression 1 (PackBits): the byte counts of every row of every
    // channel come first, then the packed rows in the same order.
    put_u16(&mut out, 1);
    for (counts, _) in &encoded {
        for &count in counts {
            put_u16(&mut out, count);
        }
    }
    for (_, data) in &encoded {
        out.extend_from_slice(data);
    }
    Ok(out)
}

/// Writes `psd` to `out` (see [`encode`]).
pub fn write(out: &mut impl Write, psd: &PsdDocument) -> io::Result<()> {
    out.write_all(&encode(psd)?)
}

/// The layer info section content (records and channel image data).
fn layer_info(layers: &[Layer], composite_alpha: bool) -> io::Result<Vec<u8>> {
    let count = i16::try_from(layers.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a PSD holds at most 32767 layers",
        )
    })?;
    let mut records = Vec::new();
    // Negative: the merged image's extra channel is its transparency.
    put_u16(
        &mut records,
        if composite_alpha {
            (-count) as u16
        } else {
            count as u16
        },
    );
    let mut channel_data = Vec::new();
    for layer in layers {
        let (w, h) = layer.image.dimensions();
        let (w, h) = (
            i32::try_from(w).unwrap_or(i32::MAX),
            i32::try_from(h).unwrap_or(i32::MAX),
        );
        // Layer record: bounds as top, left, bottom, right (exclusive), then
        // the channel count and per channel its ID and data length.
        put_i32(&mut records, layer.top);
        put_i32(&mut records, layer.left);
        put_i32(&mut records, layer.top.saturating_add(h));
        put_i32(&mut records, layer.left.saturating_add(w));
        put_u16(&mut records, 4);
        // Channel order in the data: alpha, red, green, blue.
        let encoded = if w > 0 && h > 0 {
            Some(rle_channels(&layer.image, &[3, 0, 1, 2]))
        } else {
            None
        };
        // Channel IDs: -1 is the transparency mask, 0–2 are R, G, B. Each
        // channel's data starts with its own compression flag, which counts
        // towards the length in the record.
        for (i, id) in [-1i16, 0, 1, 2].into_iter().enumerate() {
            put_u16(&mut records, id as u16);
            let start = channel_data.len();
            match &encoded {
                Some(encoded) => {
                    let (counts, data) = &encoded[i];
                    put_u16(&mut channel_data, 1);
                    for &count in counts {
                        put_u16(&mut channel_data, count);
                    }
                    channel_data.extend_from_slice(data);
                }
                // An empty layer: raw, no pixels.
                None => put_u16(&mut channel_data, 0),
            }
            put_u32(&mut records, len_u32(channel_data.len() - start)?);
        }
        records.extend_from_slice(b"8BIM");
        records.extend_from_slice(layer.blend.key());
        records.push(layer.opacity);
        records.push(0); // clipping: base
                         // Bit 1 set means hidden (the spec's "visible" bit is inverted in practice).
        records.push(if layer.visible { 0 } else { 0b10 });
        records.push(0); // filler

        // Extra data: mask and blending ranges (both empty), the legacy
        // Pascal name (padded to 4 bytes) and additional info blocks.
        let mut extra = Vec::new();
        put_u32(&mut extra, 0); // no layer mask
        put_u32(&mut extra, 0); // no blending ranges
        put_pascal(&mut extra, &layer.name, 4);
        // Unicode name: number of UTF-16 code units, then the units (no
        // terminator), the block padded to 4 bytes.
        let utf16: Vec<u16> = layer.name.encode_utf16().collect();
        let mut luni = Vec::new();
        put_u32(&mut luni, len_u32(utf16.len())?);
        for unit in utf16 {
            put_u16(&mut luni, unit);
        }
        while luni.len() % 4 != 0 {
            luni.push(0);
        }
        extra.extend_from_slice(b"8BIMluni");
        put_u32(&mut extra, len_u32(luni.len())?);
        extra.extend_from_slice(&luni);

        put_u32(&mut records, len_u32(extra.len())?);
        records.extend_from_slice(&extra);
    }
    // All records first, then the channel data of all layers in record order.
    records.extend_from_slice(&channel_data);
    // The spec asks for an even length; a multiple of 4 satisfies it too.
    while records.len() % 4 != 0 {
        records.push(0);
    }
    Ok(records)
}

/// PackBits-encodes channels `planes` (0–3: R, G, B, A) of `image`, row by
/// row: per channel the compressed size of each row and the data. Channels
/// are encoded in parallel (large screenshots).
fn rle_channels(image: &RgbaImage, planes: &[usize]) -> Vec<(Vec<u16>, Vec<u8>)> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let raw = image.as_raw();
    let encode = |plane: usize| {
        let mut counts = Vec::with_capacity(height);
        let mut data = Vec::with_capacity(width * height / 2);
        let mut row = vec![0u8; width];
        for y in 0..height {
            for (x, value) in row.iter_mut().enumerate() {
                *value = raw[(y * width + x) * 4 + plane];
            }
            let before = data.len();
            packbits(&row, &mut data);
            // A row of at most MAX_SIZE bytes packs into fewer than 65536.
            counts.push((data.len() - before) as u16);
        }
        (counts, data)
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = planes
            .iter()
            .map(|&p| scope.spawn(move || encode(p)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// Appends the PackBits encoding of `row` to `out`: runs of 2–128 equal
/// bytes as (257 − n, byte), other bytes as literals of up to 128 (n − 1, bytes…).
pub(super) fn packbits(row: &[u8], out: &mut Vec<u8>) {
    let n = row.len();
    let mut i = 0;
    while i < n {
        let mut run = 1;
        while i + run < n && run < 128 && row[i + run] == row[i] {
            run += 1;
        }
        if run >= 2 {
            // 257 − n as a byte is −(n − 1) in two's complement.
            out.push((257 - run) as u8);
            out.push(row[i]);
            i += run;
            continue;
        }
        let start = i;
        // Literal bytes up to the start of the next run of two or more.
        while i < n && i - start < 128 && !(i + 1 < n && row[i] == row[i + 1]) {
            i += 1;
        }
        // The last byte of the row may be left over by the check above.
        if i == start {
            i += 1;
        }
        out.push((i - start - 1) as u8);
        out.extend_from_slice(&row[start..i]);
    }
}

fn len_u32(len: usize) -> io::Result<u32> {
    u32::try_from(len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the PSD would exceed 4 GB"))
}

/// Appends `v` big-endian, like every integer in a PSD.
fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// A Pascal string (length byte, at most 255 ASCII bytes, others as `_`),
/// padded with zeros so its total length is a multiple of `align`.
fn put_pascal(out: &mut Vec<u8>, text: &str, align: usize) {
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() {
                c as u8
            } else {
                b'_'
            }
        })
        .take(255)
        .collect();
    out.push(bytes.len() as u8);
    out.extend_from_slice(&bytes);
    let mut total = 1 + bytes.len();
    while total % align != 0 {
        out.push(0);
        total += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PackBits decoder (as readers implement it).
    fn unpack(mut data: &[u8], len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < len {
            let header = data[0] as i8;
            if header >= 0 {
                let n = header as usize + 1;
                out.extend_from_slice(&data[1..=n]);
                data = &data[1 + n..];
            } else if header != -128 {
                let n = (1 - i32::from(header)) as usize;
                out.extend(std::iter::repeat_n(data[1], n));
                data = &data[2..];
            } else {
                data = &data[1..];
            }
        }
        assert!(data.is_empty(), "trailing bytes");
        out
    }

    #[test]
    fn packbits_round_trips() {
        let mut rows: Vec<Vec<u8>> = vec![
            vec![],
            vec![7],
            vec![1, 2],
            vec![5, 5],
            vec![1, 2, 3, 3, 3, 3, 4, 5, 5],
            vec![9; 300],
            (0..=255).chain(0..=255).collect(),
        ];
        // Pseudo-random bytes with short runs.
        let mut seed = 12345u32;
        rows.push(
            (0..1000)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (seed >> 28) as u8
                })
                .collect(),
        );
        for row in rows {
            let mut packed = Vec::new();
            packbits(&row, &mut packed);
            assert_eq!(unpack(&packed, row.len()), row);
        }
        let mut packed = Vec::new();
        packbits(&[0; 1000], &mut packed);
        assert!(packed.len() <= 16, "runs compress: {}", packed.len());
    }

    #[test]
    fn rejects_sizes_a_psd_cannot_hold() {
        let psd = PsdDocument {
            layers: Vec::new(),
            composite: RgbaImage::new(0, 0),
            resources: Vec::new(),
        };
        assert!(encode(&psd).is_err());
    }

    #[test]
    fn header_and_sections() {
        let composite = RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]));
        let psd = PsdDocument {
            layers: vec![Layer {
                name: "Größe".into(),
                left: 1,
                top: 0,
                image: RgbaImage::new(2, 2),
                opacity: 128,
                visible: false,
                blend: Blend::Multiply,
            }],
            composite,
            resources: vec![Resource {
                id: 4000,
                name: String::new(),
                data: b"abc".to_vec(),
            }],
        };
        let bytes = encode(&psd).expect("encode");
        assert_eq!(&bytes[..6], b"8BPS\0\x01");
        assert_eq!(
            u16::from_be_bytes([bytes[12], bytes[13]]),
            3,
            "opaque composite: RGB"
        );
        assert_eq!(
            u32::from_be_bytes(bytes[14..18].try_into().unwrap()),
            2,
            "height"
        );
        assert_eq!(
            u32::from_be_bytes(bytes[18..22].try_into().unwrap()),
            3,
            "width"
        );
        assert_eq!(&bytes[26..30], &0u32.to_be_bytes(), "no color mode data");
        assert_eq!(
            &bytes[30..34],
            &16u32.to_be_bytes(),
            "resources section length"
        );
        // Resource block: 8BIM, id, empty name (2 bytes), size, data + pad.
        assert_eq!(&bytes[34..40], b"8BIM\x0f\xa0");
        assert_eq!(&bytes[40..42], b"\0\0");
        assert_eq!(&bytes[42..46], &3u32.to_be_bytes());
        assert_eq!(&bytes[46..50], b"abc\0");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("8BIMmul "), "blend mode");
        assert!(text.contains("8BIMluni"), "unicode name");
        assert!(text.contains("Gr__e"), "ASCII fallback name");
    }
}
