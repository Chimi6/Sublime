//! The WebP container (RIFF): the simple forms (one `VP8 ` or `VP8L`
//! chunk) and the extended form (`VP8X` with alpha, metadata, and
//! animation chunks). Metadata is skipped and reported by name; of an
//! animation, the first frame is decoded and the rest reported.

use std::io::Read;

use super::animation::WebpReader;
use super::{WebpError, lossless, lossy, to_rows};
use crate::image::{ColorType, Image};
use crate::io::png::{Collect, RowSink, RowsError};

fn fail<T>(message: &str) -> Result<T, WebpError> {
    Err(WebpError(message.to_string()))
}

/// What the reader skipped or noticed, for the converter to report.
#[derive(Debug, Default)]
pub struct WebpNotes {
    /// Metadata chunks left out (ICC profile, Exif, XMP), one name each.
    pub dropped: Vec<String>,
    /// Frames of an animation after the first, which are not decoded.
    pub frames_dropped: usize,
    pub lossy: bool,
}

pub fn read_webp(bytes: &[u8]) -> Result<(Image, WebpNotes), WebpError> {
    let mut sink = Collect::default();
    let notes = match decode(bytes, &mut sink) {
        Ok(notes) => notes,
        Err(RowsError::Png(error)) => return Err(WebpError(error.0)),
        Err(RowsError::Io(error)) => return Err(WebpError(format!("row sink failed: {error}"))),
    };
    Ok((sink.image, notes))
}

pub fn read_webp_from(reader: &mut dyn Read) -> Result<(Image, WebpNotes), WebpError> {
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| WebpError(format!("read failed: {error}")))?;
    read_webp(&bytes)
}

/// Reads a WebP from a stream into `sink`, one row at a time. The file
/// is read whole (its bitstreams are not row-aligned).
pub fn read_webp_rows(
    reader: &mut dyn Read,
    sink: &mut dyn RowSink,
) -> Result<WebpNotes, RowsError> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map_err(RowsError::Io)?;
    decode(&bytes, sink)
}

/// `read_webp_rows` for a file already in memory: nothing is copied.
pub fn read_webp_bytes_rows(bytes: &[u8], sink: &mut dyn RowSink) -> Result<WebpNotes, RowsError> {
    decode(bytes, sink)
}

/// One chunk: its type, and its payload with where that is in what was read.
pub(super) struct Chunk<'a> {
    pub(super) kind: [u8; 4],
    pub(super) at: usize,
    pub(super) data: &'a [u8],
}

pub(super) fn chunks(body: &[u8]) -> Result<Vec<Chunk<'_>>, WebpError> {
    let (chunks, is_whole) = whole_chunks(body);
    if !is_whole {
        return fail("chunk runs past the file");
    }
    Ok(chunks)
}

/// The chunks that are there whole, and whether that is all of them.
pub(super) fn whole_chunks(body: &[u8]) -> (Vec<Chunk<'_>>, bool) {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(head) = body.get(at..at + 8) {
        let kind = [head[0], head[1], head[2], head[3]];
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        at += 8;
        let Some(data) = body[at..].get(..size) else {
            return (out, false);
        };
        out.push(Chunk { kind, at, data });
        at = (at + size + (size & 1)).min(body.len());
    }
    (out, true)
}

/// The size of the picture in a `VP8 ` or `VP8L` chunk, from its header.
pub(super) fn picture_size(chunk: &Chunk<'_>) -> Option<(u32, u32)> {
    match (&chunk.kind, chunk.data) {
        (b"VP8 ", [_, _, _, 0x9d, 0x01, 0x2a, a, b, c, d, ..]) => {
            let side = |low: u8, high: u8| u32::from(u16::from_le_bytes([low, high]) & 0x3fff);
            Some((side(*a, *b), side(*c, *d)))
        }
        (b"VP8L", [0x2f, a, b, c, d, ..]) => {
            let bits = u32::from_le_bytes([*a, *b, *c, *d]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        _ => None,
    }
}

/// The part of a WebP file its chunks are in, after the RIFF header.
pub(super) fn body(bytes: &[u8]) -> Result<std::ops::Range<usize>, WebpError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return fail("not a WebP: bad RIFF header");
    }
    let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    // The size counts the "WEBP" tag too; one that stops short of it
    // (damage) holds no chunks.
    Ok(12..declared.saturating_add(8).clamp(12, bytes.len()))
}

pub(super) fn decode(bytes: &[u8], sink: &mut dyn RowSink) -> Result<WebpNotes, RowsError> {
    let list = chunks(&bytes[body(bytes).map_err(to_rows)?]).map_err(to_rows)?;
    let mut notes = WebpNotes::default();
    let first = list
        .first()
        .ok_or_else(|| to_rows(WebpError("an empty WebP".to_string())))?;
    match &first.kind {
        b"VP8L" => {
            decode_lossless(first.data, sink)?;
        }
        b"VP8 " => {
            notes.lossy = true;
            decode_lossy(first.data, None, sink)?;
        }
        b"VP8X" => {
            let mut alpha: Option<&[u8]> = None;
            let mut image: Option<&Chunk<'_>> = None;
            let mut frames = 0usize;
            for chunk in &list[1..] {
                match &chunk.kind {
                    b"ICCP" => note(&mut notes, "ICC profile"),
                    b"EXIF" => note(&mut notes, "Exif"),
                    b"XMP " => note(&mut notes, "XMP"),
                    b"ALPH" => alpha = Some(chunk.data),
                    b"VP8 " | b"VP8L" => {
                        if image.is_none() {
                            image = Some(chunk);
                        }
                    }
                    b"ANMF" => frames += 1,
                    _ => {}
                }
            }
            if frames > 0 {
                notes.frames_dropped = frames - 1;
                let mut animation = WebpReader::new(bytes)?;
                crate::io::gif::reader::first_frame_rows(&mut animation, sink)?;
            } else {
                let image = image.ok_or_else(|| {
                    to_rows(WebpError("no image data in an extended WebP".to_string()))
                })?;
                if &image.kind == b"VP8L" {
                    decode_lossless(image.data, sink)?;
                } else {
                    notes.lossy = true;
                    decode_lossy(image.data, alpha, sink)?;
                }
            }
        }
        _ => {
            return Err(to_rows(WebpError(
                "no image chunk where a WebP starts".to_string(),
            )));
        }
    }
    Ok(notes)
}

fn note(notes: &mut WebpNotes, name: &str) {
    if !notes.dropped.iter().any(|seen| seen == name) {
        notes.dropped.push(name.to_string());
    }
}

pub(super) fn decode_lossless(data: &[u8], sink: &mut dyn RowSink) -> Result<(), RowsError> {
    let image = lossless::decode_indexed(data).map_err(to_rows)?;
    let (width, height, alpha) = (image.width, image.height, image.alpha);
    match &image.palette {
        Some(palette) => emit_indexed(width, height, alpha, &image.pixels, palette, sink),
        None => emit_argb(width, height, alpha, &image.pixels, sink),
    }
}

/// Hands a palette image to the sink as RGB or RGBA rows, straight
/// from its packed indexes: each coded pixel holds the indexes of one,
/// two, four, or eight pixels.
fn emit_indexed(
    width: u32,
    height: u32,
    alpha: bool,
    packed: &[u32],
    palette: &lossless::Palette,
    sink: &mut dyn RowSink,
) -> Result<(), RowsError> {
    let color = if alpha {
        ColorType::Rgba
    } else {
        ColorType::Rgb
    };
    sink.start(width, height, color)?;
    let width = width as usize;
    let group = 1usize << palette.width_bits;
    let packed_width = width.div_ceil(group).max(1);
    // The palette in the sink's byte order.
    let colors = palette.colors.map(|argb| {
        [
            (argb >> 16) as u8,
            (argb >> 8) as u8,
            argb as u8,
            (argb >> 24) as u8,
        ]
    });
    let mut row = vec![0u8; width * color.channels()];
    for packed_row in packed.chunks_exact(packed_width) {
        if alpha {
            expand_indexes::<4>(&mut row, packed_row, &colors, palette);
        } else {
            expand_indexes::<3>(&mut row, packed_row, &colors, palette);
        }
        sink.row(&row)?;
    }
    Ok(())
}

/// One row of `N`-byte pixels from a row of packed indexes.
fn expand_indexes<const N: usize>(
    row: &mut [u8],
    packed_row: &[u32],
    colors: &[[u8; 4]; 256],
    palette: &lossless::Palette,
) {
    let group = 1usize << palette.width_bits;
    let (bits, mask) = palette.index_bits();
    for (cells, packed) in row.chunks_mut(group * N).zip(packed_row) {
        let mut indexes = *packed >> 8;
        for cell in cells.chunks_exact_mut(N) {
            let color = &colors[((indexes & mask) & 0xff) as usize];
            cell.copy_from_slice(&color[..N]);
            indexes >>= bits;
        }
    }
}

/// Hands an ARGB buffer to the sink as RGB or RGBA rows.
fn emit_argb(
    width: u32,
    height: u32,
    alpha: bool,
    pixels: &[u32],
    sink: &mut dyn RowSink,
) -> Result<(), RowsError> {
    let color = if alpha {
        ColorType::Rgba
    } else {
        ColorType::Rgb
    };
    sink.start(width, height, color)?;
    let channels = color.channels();
    let mut row = vec![0u8; width as usize * channels];
    for line in pixels.chunks_exact(width as usize) {
        // A loop for each pixel width: with the width a constant the
        // bytes are stored unchecked, and nothing asks about alpha at
        // every pixel.
        if alpha {
            for (cell, argb) in row.chunks_exact_mut(4).zip(line) {
                cell[0] = (argb >> 16) as u8;
                cell[1] = (argb >> 8) as u8;
                cell[2] = *argb as u8;
                cell[3] = (argb >> 24) as u8;
            }
        } else {
            for (cell, argb) in row.chunks_exact_mut(3).zip(line) {
                cell[0] = (argb >> 16) as u8;
                cell[1] = (argb >> 8) as u8;
                cell[2] = *argb as u8;
            }
        }
        sink.row(&row)?;
    }
    Ok(())
}

pub(super) fn decode_lossy(
    data: &[u8],
    alpha: Option<&[u8]>,
    sink: &mut dyn RowSink,
) -> Result<(), RowsError> {
    lossy::decode(data, alpha, sink)
}
