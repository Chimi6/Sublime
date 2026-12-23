//! JBIG2 (ITU-T T.88) as PDF files embed it: scanned pages of one bit a
//! pixel. Generic, refinement, symbol, text, pattern and halftone
//! regions, by arithmetic coding or by Huffman and fax codes.
//! Colour extensions and pages of unknown height striped past what the
//! file declares are not in what PDF allows and not here.

pub(crate) mod arith;
mod huffman;
mod regions;
mod symbols;

use arith::Arithmetic;
use huffman::Table;

/// Why an image cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jbig2Error(pub &'static str);

type Result<T> = std::result::Result<T, Jbig2Error>;

fn fail<T>(message: &'static str) -> Result<T> {
    Err(Jbig2Error(message))
}

/// The most pixels an image, or all its symbols, hold.
const MOST_PIXELS: u64 = 1 << 28;

/// A picture of one bit a pixel, a byte each (0 or 1).
#[derive(Debug, Clone, Default)]
pub struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub bits: Vec<u8>,
}

impl Bitmap {
    fn new(width: usize, height: usize, value: u8) -> Result<Bitmap> {
        if (width as u64).saturating_mul(height as u64) > MOST_PIXELS {
            return fail("a JBIG2 picture is too large");
        }
        Ok(Bitmap {
            width,
            height,
            bits: vec![value; width * height],
        })
    }

    #[inline(always)]
    fn at(&self, x: i64, y: i64) -> u8 {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return 0;
        }
        self.bits[y as usize * self.width + x as usize]
    }

    fn row(&self, y: usize) -> &[u8] {
        &self.bits[y * self.width..(y + 1) * self.width]
    }

    /// Sets `other` onto this with its corner at `x`, `y`.
    fn combine(&mut self, other: &Bitmap, x: i64, y: i64, how: Combine) {
        let first = (-x).clamp(0, other.width as i64) as usize;
        let last = (self.width as i64 - x).clamp(0, other.width as i64) as usize;
        if first >= last {
            return;
        }
        for row in 0..other.height {
            let target = y + row as i64;
            if target < 0 || target >= self.height as i64 {
                continue;
            }
            let start = target as usize * self.width + (x + first as i64) as usize;
            let into = &mut self.bits[start..start + last - first];
            for (bit, new) in into.iter_mut().zip(&other.row(row)[first..last]) {
                *bit = match how {
                    Combine::Or => *bit | new,
                    Combine::And => *bit & new,
                    Combine::Xor => *bit ^ new,
                    Combine::Xnor => 1 ^ *bit ^ new,
                    Combine::Replace => *new,
                };
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combine {
    Or,
    And,
    Xor,
    Xnor,
    Replace,
}

impl Combine {
    fn of(value: u32) -> Combine {
        match value {
            0 => Combine::Or,
            1 => Combine::And,
            2 => Combine::Xor,
            3 => Combine::Xnor,
            _ => Combine::Replace,
        }
    }
}

/// A segment's header and where its data lies.
struct Segment<'a> {
    number: u32,
    kind: u8,
    refers: Vec<u32>,
    data: &'a [u8],
}

/// What segments leave for others.
enum Kept {
    Symbols(Vec<std::rc::Rc<Bitmap>>),
    Patterns(Vec<Bitmap>),
    Table(Table),
    Region(Bitmap),
}

/// Big-endian numbers from the front of a segment's data.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, at: 0 }
    }

    fn number(&mut self, bytes: usize) -> Result<u32> {
        let Some(part) = self.data.get(self.at..self.at + bytes) else {
            return fail("a JBIG2 segment is cut short");
        };
        self.at += bytes;
        Ok(part
            .iter()
            .fold(0, |value, byte| value << 8 | u32::from(*byte)))
    }

    fn signed(&mut self) -> Result<i8> {
        Ok(self.number(1)? as u8 as i8)
    }

    fn rest(&self) -> &'a [u8] {
        &self.data[self.at.min(self.data.len())..]
    }

    /// Adaptive template pixels: pairs of signed bytes.
    fn pixels(&mut self, count: usize) -> Result<Vec<(i64, i64)>> {
        (0..count)
            .map(|_| Ok((i64::from(self.signed()?), i64::from(self.signed()?))))
            .collect()
    }
}

/// The segments of an embedded stream, in order.
fn segments(data: &[u8]) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut reader = Reader::new(data);
    while reader.at < data.len() && out.len() < 100_000 {
        let Ok(segment) = segment(&mut reader) else {
            break;
        };
        out.push(segment);
    }
    out
}

fn segment<'a>(reader: &mut Reader<'a>) -> Result<Segment<'a>> {
    let number = reader.number(4)?;
    let flags = reader.number(1)?;
    let first = reader.number(1)?;
    let count = if first >> 5 == 7 {
        reader.at -= 1;
        let count = reader.number(4)? & 0x1FFF_FFFF;
        reader.at += (count as usize + 1).div_ceil(8);
        count
    } else {
        first >> 5
    };
    if count as usize > reader.data.len() {
        return fail("a JBIG2 segment refers to more than there is");
    }
    let size = match number {
        0..=256 => 1,
        257..=65536 => 2,
        _ => 4,
    };
    let refers = (0..count)
        .map(|_| reader.number(size))
        .collect::<Result<Vec<u32>>>()?;
    reader.number(if flags & 0x40 != 0 { 4 } else { 1 })?;
    let length = reader.number(4)?;
    let rest = reader.rest();
    // An unknown length, allowed for a generic region: all that is left.
    let length = match length {
        u32::MAX => rest.len(),
        length => (length as usize).min(rest.len()),
    };
    reader.at += length;
    Ok(Segment {
        number,
        kind: (flags & 0x3F) as u8,
        refers,
        data: &rest[..length],
    })
}

/// A region's place on the page.
struct Place {
    width: usize,
    height: usize,
    x: i64,
    y: i64,
    how: Combine,
}

fn place(reader: &mut Reader<'_>) -> Result<Place> {
    Ok(Place {
        width: reader.number(4)? as usize,
        height: reader.number(4)? as usize,
        x: i64::from(reader.number(4)? as i32),
        y: i64::from(reader.number(4)? as i32),
        how: Combine::of(reader.number(1)? & 7),
    })
}

/// Decodes an image of `width` by `height`, with the segments shared
/// between images (`globals`) before its own. What breaks part way
/// through leaves what came before it.
pub fn decode(data: &[u8], globals: &[u8], width: usize, height: usize) -> Result<Bitmap> {
    let mut page = Bitmap::new(width, height, 0)?;
    let mut kept: Vec<(u32, Kept)> = Vec::new();
    let mut is_drawn = false;
    for segment in segments(globals).iter().chain(&segments(data)) {
        let done = run(segment, &mut kept, &mut page);
        if let Err(error) = done {
            if is_drawn {
                return Ok(page);
            }
            return Err(error);
        }
        is_drawn |= matches!(segment.kind, 6 | 7 | 22 | 23 | 38 | 39 | 42 | 43);
    }
    Ok(page)
}

fn run(segment: &Segment<'_>, kept: &mut Vec<(u32, Kept)>, page: &mut Bitmap) -> Result<()> {
    let mut reader = Reader::new(segment.data);
    let made = match segment.kind {
        0 => Kept::Symbols(symbols::dictionary(&mut reader, &segment.refers, kept)?),
        4 | 6 | 7 => {
            let place = place(&mut reader)?;
            let region = symbols::text_region(&mut reader, &place, &segment.refers, kept)?;
            return finish(segment, region, &place, kept, page, segment.kind == 4);
        }
        16 => Kept::Patterns(regions::patterns(&mut reader)?),
        20 | 22 | 23 => {
            let place = place(&mut reader)?;
            let patterns = kept.iter().find_map(|(number, kept)| match kept {
                Kept::Patterns(patterns) if segment.refers.contains(number) => Some(patterns),
                _ => None,
            });
            let Some(patterns) = patterns else {
                return fail("a JBIG2 halftone has no patterns");
            };
            let region = regions::halftone(&mut reader, &place, patterns)?;
            return finish(segment, region, &place, kept, page, segment.kind == 20);
        }
        36 | 38 | 39 => {
            let place = place(&mut reader)?;
            let region = regions::generic_segment(&mut reader, &place)?;
            return finish(segment, region, &place, kept, page, segment.kind == 36);
        }
        40 | 42 | 43 => {
            let place = place(&mut reader)?;
            let under = kept.iter().find_map(|(number, kept)| match kept {
                Kept::Region(region) if segment.refers.contains(number) => Some(region.clone()),
                _ => None,
            });
            let under = match under {
                Some(under) => under,
                None => {
                    // With nothing named, the page itself is refined.
                    let mut under = Bitmap::new(place.width, place.height, 0)?;
                    under.combine(page, -place.x, -place.y, Combine::Replace);
                    under
                }
            };
            let region = regions::refinement_segment(&mut reader, &place, &under)?;
            return finish(segment, region, &place, kept, page, segment.kind == 40);
        }
        48 => {
            reader.at = 16;
            let flags = reader.number(1)?;
            if flags & 4 != 0 {
                page.bits.fill(1);
            }
            return Ok(());
        }
        53 => Kept::Table(huffman::custom(segment.data)?),
        // Ends of pages, stripes and files, profiles and extensions.
        _ => return Ok(()),
    };
    kept.push((segment.number, made));
    Ok(())
}

/// Sets a region on the page, or keeps it for one that refines it.
fn finish(
    segment: &Segment<'_>,
    region: Bitmap,
    place: &Place,
    kept: &mut Vec<(u32, Kept)>,
    page: &mut Bitmap,
    is_kept: bool,
) -> Result<()> {
    if is_kept {
        kept.push((segment.number, Kept::Region(region)));
    } else {
        page.combine(&region, place.x, place.y, place.how);
    }
    Ok(())
}
