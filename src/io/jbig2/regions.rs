//! Regions of pixels: generic (each pixel from those before it),
//! refinement (each from another picture's too), patterns and halftones.

use super::arith::{Arithmetic, Context};
use super::{Bitmap, Combine, Place, Reader, Result, fail};
use crate::io::ccitt::{self, Coding};

/// The contexts of a generic region of any template.
pub fn generic_contexts() -> Vec<Context> {
    vec![0; 1 << 16]
}

/// How a generic region is coded.
pub struct Generic<'g> {
    pub template: u32,
    /// Whether a row like the one above is only said to be.
    pub typical: bool,
    pub adaptive: &'g [(i64, i64)],
    pub skip: Option<&'g Bitmap>,
}

/// The pixels a template looks at, the first the highest bit; `None`
/// stands for the next adaptive one.
type Shape = &'static [Option<(i64, i64)>];

const TEMPLATES: [Shape; 4] = [
    &[
        None,
        Some((-1, -2)),
        Some((0, -2)),
        Some((1, -2)),
        None,
        None,
        Some((-2, -1)),
        Some((-1, -1)),
        Some((0, -1)),
        Some((1, -1)),
        Some((2, -1)),
        None,
        Some((-4, 0)),
        Some((-3, 0)),
        Some((-2, 0)),
        Some((-1, 0)),
    ],
    &[
        Some((-1, -2)),
        Some((0, -2)),
        Some((1, -2)),
        Some((2, -2)),
        Some((-2, -1)),
        Some((-1, -1)),
        Some((0, -1)),
        Some((1, -1)),
        Some((2, -1)),
        None,
        Some((-3, 0)),
        Some((-2, 0)),
        Some((-1, 0)),
    ],
    &[
        Some((-1, -2)),
        Some((0, -2)),
        Some((1, -2)),
        Some((-2, -1)),
        Some((-1, -1)),
        Some((0, -1)),
        Some((1, -1)),
        None,
        Some((-2, 0)),
        Some((-1, 0)),
    ],
    &[
        Some((-3, -1)),
        Some((-2, -1)),
        Some((-1, -1)),
        Some((0, -1)),
        Some((1, -1)),
        None,
        Some((-4, 0)),
        Some((-3, 0)),
        Some((-2, 0)),
        Some((-1, 0)),
    ],
];

/// Where template 0's adaptive pixels go, in the order they are given:
/// the last of the shape is the first.
const ADAPTIVE_0: [usize; 4] = [3, 2, 1, 0];

/// The contexts the bit that says a row repeats is coded in.
const REPEATS: [usize; 4] = [0x9B25, 0x0795, 0x00E5, 0x0195];

pub fn generic(
    decoder: &mut Arithmetic<'_>,
    contexts: &mut [Context],
    (width, height): (usize, usize),
    coding: &Generic<'_>,
) -> Result<Bitmap> {
    let mut out = Bitmap::new(width, height, 0)?;
    let template = coding.template.min(3) as usize;
    let mut adaptive = 0;
    let mut pixels: Vec<(i64, i64)> = Vec::with_capacity(16);
    for pixel in TEMPLATES[template] {
        pixels.push(match pixel {
            Some(pixel) => *pixel,
            None => {
                let index = if template == 0 {
                    ADAPTIVE_0[adaptive]
                } else {
                    0
                };
                adaptive += 1;
                match coding.adaptive.get(index) {
                    Some(pixel) if pixel.1 < 0 || (pixel.1 == 0 && pixel.0 < 0) => *pixel,
                    _ => return fail("a JBIG2 template looks ahead"),
                }
            }
        });
    }
    // Runs of neighbours along a row move into the context together: each
    // pixel's bit is the one its right-hand neighbour had a step before.
    let count = pixels.len();
    let mut fresh: Vec<(usize, (i64, i64))> = Vec::new();
    let mut moved = 0usize;
    for (index, (x, y)) in pixels.iter().enumerate() {
        let bit = count - 1 - index;
        if bit > 0 && pixels.get(index + 1) == Some(&(x + 1, *y)) {
            moved |= 1 << bit;
        } else {
            fresh.push((bit, (*x, *y)));
        }
    }
    let mut repeats = false;
    for row in 0..height {
        if decoder.is_spent() {
            break;
        }
        if coding.typical {
            repeats ^= decoder.bit(&mut contexts[REPEATS[template]]) == 1;
            if repeats {
                if row > 0 {
                    out.bits
                        .copy_within((row - 1) * width..row * width, row * width);
                }
                continue;
            }
        }
        let y = row as i64;
        // The context as it would be before the first pixel.
        let mut context = 0usize;
        for (index, (x, dy)) in pixels.iter().enumerate() {
            let bit = count - 1 - index;
            context |= usize::from(out.at(x - 1, y + dy)) << bit;
        }
        for column in 0..width {
            let x = column as i64;
            context = context << 1 & moved;
            for (bit, (dx, dy)) in &fresh {
                context |= usize::from(out.at(x + dx, y + dy)) << bit;
            }
            if coding.skip.is_some_and(|skip| skip.at(x, y) == 1) {
                continue;
            }
            out.bits[row * width + column] = decoder.bit(&mut contexts[context]);
        }
    }
    Ok(out)
}

/// A generic region coded as Group 4 fax; the picture and the bytes taken.
pub fn fax(data: &[u8], width: usize, height: usize) -> Result<(Bitmap, usize)> {
    let mut out = Bitmap::new(width, height, 0)?;
    let coding = Coding {
        k: -1,
        columns: width,
        rows: height,
        byte_aligned: false,
    };
    let mut row = 0;
    let (_, taken) = ccitt::decode(data, &coding, &mut |packed| {
        for column in 0..width {
            out.bits[row * width + column] = packed[column / 8] >> (7 - column % 8) & 1;
        }
        row += 1;
    });
    // The codes that end the picture, when they are there.
    let rest = &data[taken.min(data.len())..];
    let end = if rest.starts_with(&[0x00, 0x10, 0x01]) {
        3
    } else {
        0
    };
    Ok((out, taken + end))
}

pub fn generic_segment(reader: &mut Reader<'_>, place: &Place) -> Result<Bitmap> {
    let flags = reader.number(1)?;
    if flags & 1 != 0 {
        return Ok(fax(reader.rest(), place.width, place.height)?.0);
    }
    let template = flags >> 1 & 3;
    let adaptive = reader.pixels(if template == 0 { 4 } else { 1 })?;
    let mut decoder = Arithmetic::new(reader.rest());
    generic(
        &mut decoder,
        &mut generic_contexts(),
        (place.width, place.height),
        &Generic {
            template,
            typical: flags & 8 != 0,
            adaptive: &adaptive,
            skip: None,
        },
    )
}

pub fn refinement_contexts() -> Vec<Context> {
    vec![0; 1 << 13]
}

/// A picture coded by how it differs from another, set `dx`, `dy` off.
#[allow(clippy::too_many_arguments)]
pub fn refine(
    decoder: &mut Arithmetic<'_>,
    contexts: &mut [Context],
    (width, height): (usize, usize),
    under: &Bitmap,
    (dx, dy): (i64, i64),
    template: u32,
    typical: bool,
    adaptive: &[(i64, i64)],
) -> Result<Bitmap> {
    let mut out = Bitmap::new(width, height, 0)?;
    let (own, other) = match adaptive {
        [own, other, ..] => (*own, *other),
        _ => ((-1, -1), (-1, -1)),
    };
    let mut repeats = false;
    for row in 0..height {
        if decoder.is_spent() {
            break;
        }
        let y = row as i64;
        if typical {
            let context = if template == 0 { 0x0010 } else { 0x0008 };
            repeats ^= decoder.bit(&mut contexts[context]) == 1;
        }
        for column in 0..width {
            let x = column as i64;
            let (ux, uy) = (x - dx, y - dy);
            if repeats {
                // Where the other picture is even all around, so is this.
                let middle = under.at(ux, uy);
                let is_even = (-1..=1)
                    .all(|down| (-1..=1).all(|across| under.at(ux + across, uy + down) == middle));
                if is_even {
                    out.bits[row * width + column] = middle;
                    continue;
                }
            }
            let mut context = 0usize;
            let mut add = |bit: u8| context = context << 1 | usize::from(bit);
            if template == 0 {
                add(out.at(x + own.0, y + own.1));
                add(out.at(x, y - 1));
                add(out.at(x + 1, y - 1));
                add(out.at(x - 1, y));
                add(under.at(ux + other.0, uy + other.1));
                add(under.at(ux, uy - 1));
                add(under.at(ux + 1, uy - 1));
                add(under.at(ux - 1, uy));
                add(under.at(ux, uy));
                add(under.at(ux + 1, uy));
                add(under.at(ux - 1, uy + 1));
                add(under.at(ux, uy + 1));
                add(under.at(ux + 1, uy + 1));
            } else {
                add(out.at(x - 1, y - 1));
                add(out.at(x, y - 1));
                add(out.at(x + 1, y - 1));
                add(out.at(x - 1, y));
                add(under.at(ux, uy - 1));
                add(under.at(ux - 1, uy));
                add(under.at(ux, uy));
                add(under.at(ux + 1, uy));
                add(under.at(ux, uy + 1));
                add(under.at(ux + 1, uy + 1));
            }
            out.bits[row * width + column] = decoder.bit(&mut contexts[context]);
        }
    }
    Ok(out)
}

pub fn refinement_segment(
    reader: &mut Reader<'_>,
    place: &Place,
    under: &Bitmap,
) -> Result<Bitmap> {
    let flags = reader.number(1)?;
    let template = flags & 1;
    let adaptive = reader.pixels(if template == 0 { 2 } else { 0 })?;
    let mut decoder = Arithmetic::new(reader.rest());
    refine(
        &mut decoder,
        &mut refinement_contexts(),
        (place.width, place.height),
        under,
        (0, 0),
        template,
        flags & 2 != 0,
        &adaptive,
    )
}

/// A dictionary of patterns: one wide picture, cut up.
pub fn patterns(reader: &mut Reader<'_>) -> Result<Vec<Bitmap>> {
    let flags = reader.number(1)?;
    let (width, height) = (reader.number(1)? as usize, reader.number(1)? as usize);
    let count = reader.number(4)? as usize + 1;
    if width == 0 || height == 0 || count > 1 << 16 {
        return fail("a JBIG2 pattern dictionary is out of range");
    }
    let whole = (width * count, height);
    let picture = if flags & 1 != 0 {
        fax(reader.rest(), whole.0, whole.1)?.0
    } else {
        let template = flags >> 1 & 3;
        let adaptive = [(-(width as i64), 0), (-3, -1), (2, -2), (-2, -2)];
        let mut decoder = Arithmetic::new(reader.rest());
        generic(
            &mut decoder,
            &mut generic_contexts(),
            whole,
            &Generic {
                template,
                typical: false,
                adaptive: &adaptive,
                skip: None,
            },
        )?
    };
    (0..count)
        .map(|index| {
            let mut pattern = Bitmap::new(width, height, 0)?;
            pattern.combine(&picture, -((index * width) as i64), 0, Combine::Replace);
            Ok(pattern)
        })
        .collect()
}

pub fn halftone(reader: &mut Reader<'_>, place: &Place, patterns: &[Bitmap]) -> Result<Bitmap> {
    let flags = reader.number(1)?;
    let (columns, rows) = (reader.number(4)? as usize, reader.number(4)? as usize);
    let x = i64::from(reader.number(4)? as i32);
    let y = i64::from(reader.number(4)? as i32);
    let (across, down) = (i64::from(reader.number(2)?), i64::from(reader.number(2)?));
    let is_fax = flags & 1 != 0;
    let template = flags >> 1 & 3;
    let Some(first) = patterns.first() else {
        return fail("a JBIG2 halftone has no patterns");
    };
    let mut out = Bitmap::new(place.width, place.height, (flags >> 7 & 1) as u8)?;
    let corner = |row: usize, column: usize| {
        let (row, column) = (row as i64, column as i64);
        (
            (x + row * down + column * across) >> 8,
            (y + row * across - column * down) >> 8,
        )
    };
    let mut gray = Bitmap::new(columns, rows, 0)?;
    let skip = if flags & 8 != 0 {
        for row in 0..rows {
            for column in 0..columns {
                let (left, top) = corner(row, column);
                let is_out = left + first.width as i64 <= 0
                    || top + first.height as i64 <= 0
                    || left >= place.width as i64
                    || top >= place.height as i64;
                gray.bits[row * columns + column] = u8::from(is_out);
            }
        }
        Some(gray)
    } else {
        None
    };
    // Which pattern goes where, a plane of bits at a time from the top,
    // each told by how it differs from the one above it.
    let planes = usize::BITS - (patterns.len() - 1).leading_zeros();
    let mut values = vec![0usize; columns * rows];
    let mut before = Bitmap::new(columns, rows, 0)?;
    let adaptive = [
        (if template <= 1 { 3 } else { 2 }, -1),
        (-3, -1),
        (2, -2),
        (-2, -2),
    ];
    let data = reader.rest();
    let mut decoder = Arithmetic::new(data);
    let mut contexts = generic_contexts();
    let mut taken = 0;
    for _ in 0..planes {
        let mut plane = if is_fax {
            let (plane, bytes) = fax(&data[taken.min(data.len())..], columns, rows)?;
            taken += bytes;
            plane
        } else {
            generic(
                &mut decoder,
                &mut contexts,
                (columns, rows),
                &Generic {
                    template,
                    typical: false,
                    adaptive: &adaptive,
                    skip: skip.as_ref(),
                },
            )?
        };
        for ((value, bit), above) in values.iter_mut().zip(&mut plane.bits).zip(&before.bits) {
            *bit ^= above;
            *value = *value << 1 | usize::from(*bit);
        }
        before = plane;
    }
    let how = Combine::of(flags >> 4 & 7);
    let work = (columns * rows) as u64 * (first.width * first.height) as u64;
    if work > 16 * super::MOST_PIXELS {
        return fail("a JBIG2 halftone is too large");
    }
    for row in 0..rows {
        for column in 0..columns {
            let value = values[row * columns + column].min(patterns.len() - 1);
            let (left, top) = corner(row, column);
            out.combine(&patterns[value], left, top, how);
        }
    }
    Ok(out)
}
