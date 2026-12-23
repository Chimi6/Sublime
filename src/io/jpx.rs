//! JPEG 2000 (ISO 15444-1), as PDF files embed it: a JP2 file or a bare
//! codestream, read into bytes, whole or at a half, a quarter and so on
//! of its size (its wavelet levels are its smaller sizes).
//!
//! `codestream` reads the headers and finds each code-block's data
//! through the packets, `block` decodes the blocks, `wavelet` puts the
//! levels together. Packed packet headers (PPM, PPT) and samples deeper
//! than 16 bits are not read.

mod block;
mod codestream;
mod wavelet;

/// Why an image cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpxError(pub &'static str);

type Result<T> = std::result::Result<T, JpxError>;

fn fail<T>(message: &'static str) -> Result<T> {
    Err(JpxError(message))
}

/// What the file says its colours are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colors {
    Unknown,
    Gray,
    Rgb,
    Cmyk,
}

pub struct JpxImage {
    pub width: usize,
    pub height: usize,
    /// Colour components a pixel, alpha left out.
    pub components: usize,
    /// Each component as 0 to 255, pixel by pixel.
    pub pixels: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
    pub colors: Colors,
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    let pair = data.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes([pair[0], pair[1]])))
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    let word = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([word[0], word[1], word[2], word[3]]) as usize)
}

/// What a JP2 file's boxes say beside the codestream.
#[derive(Default)]
struct Boxes {
    /// Where the codestream starts.
    stream: usize,
    /// The enumerated colour space.
    space: Option<usize>,
    /// Palette columns, each a byte an entry.
    palette: Vec<Vec<u8>>,
    /// For each channel: the component, and the palette column if any.
    mapping: Vec<(usize, Option<usize>)>,
    /// Channels that are alpha.
    alpha: Option<usize>,
}

fn boxes(data: &[u8], from: usize, to: usize, depth: usize, found: &mut Boxes) -> Option<()> {
    let mut at = from;
    while at + 8 <= to {
        let mut length = u32_at(data, at)?;
        let kind = data.get(at + 4..at + 8)?;
        let mut start = at + 8;
        if length == 1 {
            length = u32_at(data, at + 12)?;
            start = at + 16;
        }
        let end = match length {
            0 => to,
            length => at.checked_add(length)?.min(to),
        };
        if end <= at || start > end {
            return None;
        }
        let body = &data[start..end];
        match kind {
            b"jp2h" if depth == 0 => {
                boxes(data, start, end, 1, found);
            }
            b"colr" if found.space.is_none() && body.first() == Some(&1) => {
                found.space = u32_at(body, 3);
            }
            b"pclr" => {
                let entries = u16_at(body, 0)?.min(1024);
                let columns = usize::from(*body.get(2)?);
                let depths = body.get(3..3 + columns)?;
                let mut place = 3 + columns;
                found.palette = vec![Vec::with_capacity(entries); columns];
                for _ in 0..entries {
                    for (column, depth) in found.palette.iter_mut().zip(depths) {
                        let bits = (depth & 0x7F) + 1;
                        let value = if bits > 8 {
                            place += 2;
                            u16_at(body, place - 2)? >> (bits - 8)
                        } else {
                            place += 1;
                            let most = (1usize << bits) - 1;
                            usize::from(*body.get(place - 1)?) * 255 / most
                        };
                        column.push(value.min(255) as u8);
                    }
                }
            }
            b"cmap" => {
                found.mapping = body
                    .chunks_exact(4)
                    .map(|entry| {
                        let component = usize::from(entry[0]) << 8 | usize::from(entry[1]);
                        let column = (entry[2] == 1).then_some(usize::from(entry[3]));
                        (component, column)
                    })
                    .collect();
            }
            b"cdef" => {
                for entry in body.get(2..)?.chunks_exact(6) {
                    let (channel, kind) = (u16_at(entry, 0)?, u16_at(entry, 2)?);
                    if kind == 1 || kind == 2 {
                        found.alpha.get_or_insert(channel);
                    }
                }
            }
            b"jp2c" => {
                found.stream = start;
                return Some(());
            }
            _ => {}
        }
        at = end;
    }
    Some(())
}

/// An image's width, height and components, from its header alone.
pub fn shape(data: &[u8]) -> Option<(usize, usize, usize)> {
    let start = data
        .windows(4)
        .position(|marker| marker == [0xFF, 0x4F, 0xFF, 0x51])?;
    let size = &data[start + 4..];
    let sides = |at: usize| Some(u32_at(size, at)?.checked_sub(u32_at(size, at + 8)?)?);
    Some((sides(4)?, sides(8)?, u16_at(size, 36)?))
}

/// Decodes an image, halved `reduce` times or as often as it can be.
/// Data that breaks off gives what came before it.
pub fn decode(data: &[u8], reduce: u32) -> Result<JpxImage> {
    let mut found = Boxes::default();
    if data.starts_with(&[0xFF, 0x4F]) {
        found.stream = 0;
    } else {
        boxes(data, 0, data.len(), 0, &mut found);
        if found.stream == 0 {
            // Boxes that are wrong around a codestream that is not.
            let start = data
                .windows(4)
                .position(|marker| marker == [0xFF, 0x4F, 0xFF, 0x51]);
            found.stream = start.ok_or(JpxError("no JPEG 2000 codestream"))?;
        }
    }
    let picture = codestream::decode(&data[found.stream..], reduce)?;
    let (width, height) = (picture.width, picture.height);
    let mut channels: Vec<Vec<u8>> = picture.planes;
    if !found.palette.is_empty() {
        let mapping = if found.mapping.is_empty() {
            (0..found.palette.len())
                .map(|column| (0, Some(column)))
                .collect()
        } else {
            found.mapping
        };
        let depth = picture.depth.min(8);
        let most = (1usize << depth) - 1;
        channels = mapping
            .iter()
            .filter_map(|(component, column)| {
                let plane = channels.get(*component)?;
                let Some(column) = column else {
                    return Some(plane.clone());
                };
                let palette = found.palette.get(*column)?;
                let color = |sample: &u8| {
                    let index = (usize::from(*sample) * most + 127) / 255;
                    palette.get(index).copied().unwrap_or(0)
                };
                Some(plane.iter().map(color).collect())
            })
            .collect();
    }
    let alpha = found
        .alpha
        .filter(|alpha| *alpha < channels.len() && channels.len() > 1)
        .map(|alpha| channels.remove(alpha));
    if channels.is_empty() || channels.len() > 32 {
        return fail("a JPEG 2000 image of no known components");
    }
    if found.space == Some(18) && channels.len() >= 3 {
        to_rgb(&mut channels);
    }
    let components = channels.len();
    let mut pixels = vec![0u8; width * height * components];
    for (index, plane) in channels.iter().enumerate() {
        for (pixel, sample) in pixels.chunks_exact_mut(components).zip(plane) {
            pixel[index] = *sample;
        }
    }
    let colors = match (found.space, components) {
        (Some(16 | 18), 3) => Colors::Rgb,
        (Some(17), 1) => Colors::Gray,
        (Some(12), 4) => Colors::Cmyk,
        _ => Colors::Unknown,
    };
    Ok(JpxImage {
        width,
        height,
        components,
        pixels,
        alpha,
        colors,
    })
}

/// Luma and chroma planes to red, green and blue ones.
fn to_rgb(planes: &mut [Vec<u8>]) {
    let [luma, blue, red, ..] = planes else {
        return;
    };
    for ((y, cb), cr) in luma.iter_mut().zip(blue).zip(red) {
        let (light, b, r) = (
            f32::from(*y),
            f32::from(*cb) - 128.0,
            f32::from(*cr) - 128.0,
        );
        let byte = |value: f32| (value + 0.5).clamp(0.0, 255.0) as u8;
        *y = byte(light + 1.402 * r);
        *cb = byte(light - 0.344136 * b - 0.714136 * r);
        *cr = byte(light + 1.772 * b);
    }
}
