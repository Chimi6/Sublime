//! Encodes an image as PNG: eight bits per channel, the hub's color type
//! as is, each row under the filter with the smallest absolute sum (the
//! heuristic every encoder uses), the rows deflated in 256 KiB parts
//! that each become an IDAT chunk, so the output streams; the parts are
//! deflated several at once, a thread each, where there are threads.

use std::io::{self, Write};

use crate::image::{ColorType, Image};
use crate::io::deflate::Level;
use crate::io::deflate::compress::deflate_part;
use crate::io::png::RowSink;
use crate::io::png::adler32_update;
use crate::io::zip::crc32::crc32_update;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
const PART_SIZE: usize = 256 * 1024;

pub fn write_png(image: &Image, sink: &mut dyn Write) -> io::Result<()> {
    write_png_with(image, sink, crate::format::Effort::default())
}

/// `write_png` at an effort.
pub fn write_png_with(
    image: &Image,
    sink: &mut dyn Write,
    effort: crate::format::Effort,
) -> io::Result<()> {
    let mut rows = PngRows::new(sink).with_effort(effort);
    rows.start(image.width, image.height, image.color)?;
    for y in 0..image.height {
        rows.row(image.row(y))?;
    }
    Ok(())
}

/// Parts deflated at once at most: each waits as 256 KiB of filtered
/// rows and takes about 0.6 MB more while it is compressed.
const MOST_PARTS: usize = 8;

/// How many parts are gathered and deflated together, a thread each:
/// one (each part as it fills, nothing held) where there are no threads.
fn parts_at_once() -> usize {
    if cfg!(target_family = "wasm") {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(MOST_PARTS)
}

/// Rows filtered as PNG does (the filter chosen by trial every fourth
/// row) and deflated into a zlib stream in parts of about 256 KiB: what
/// a PNG's IDAT chunks hold and a PDF image's `/FlateDecode` stream with
/// PNG predictors holds. A part shares nothing with the others (deflate
/// starts each afresh and ends it on a byte), so several are gathered
/// and deflated on a thread each, to the bytes one at a time gives; they
/// are handed back in order as they are made.
pub(crate) struct FilteredZlib {
    unit: usize,
    /// The filtered parts waiting, the last of them the one rows go
    /// into, and what each deflates to.
    filtered: Vec<Vec<u8>>,
    deflated: Vec<Vec<u8>>,
    /// The part rows go into, and how many deflate together.
    filling: usize,
    at_once: usize,
    /// How many of `deflated` the last batch made.
    made: usize,
    /// A batch as one run of bytes, for a caller that wants no parts.
    joined: Vec<u8>,
    scratch: Vec<u8>,
    previous: Vec<u8>,
    adler: u32,
    first_part: bool,
    rows_seen: u32,
    last_filter: u8,
    /// Rows between filter trials, and the deflate level (`--effort`).
    trial_every: u32,
    level: Level,
}

impl FilteredZlib {
    /// For rows of `stride` bytes, `unit` bytes a pixel.
    pub(crate) fn new(stride: usize, unit: usize) -> FilteredZlib {
        FilteredZlib {
            unit,
            filtered: vec![Vec::with_capacity(PART_SIZE + stride + 1)],
            deflated: vec![Vec::new()],
            filling: 0,
            at_once: parts_at_once(),
            made: 0,
            joined: Vec::new(),
            scratch: vec![0; stride],
            // The row above the first is zeros, as the filters define it.
            previous: vec![0; stride],
            adler: 1,
            first_part: true,
            rows_seen: 0,
            last_filter: 1,
            trial_every: 4,
            level: Level::Default,
        }
    }

    /// Sets how hard the rows are filtered and deflated: max tries
    /// filters on every row (balanced and fast every fourth) and takes
    /// deflate's longest search.
    pub(crate) fn with_effort(mut self, effort: crate::format::Effort) -> FilteredZlib {
        self.trial_every = match effort {
            crate::format::Effort::Max => 1,
            crate::format::Effort::Fast | crate::format::Effort::Balanced => 4,
        };
        self.level = Level::for_effort(Level::Default, effort);
        self
    }

    /// Filters a row into the pending part.
    #[inline]
    pub(crate) fn row(&mut self, pixels: &[u8]) {
        // The filter is chosen by trial every few rows (four at balanced
        // effort) and kept for the rows between: image statistics change
        // slowly down the rows, and the trials cost four passes a row.
        let keep = if self.rows_seen % self.trial_every == 0 {
            None
        } else {
            Some(self.last_filter)
        };
        self.rows_seen += 1;
        self.last_filter = filter_row(
            keep,
            pixels,
            &self.previous,
            self.unit,
            &mut self.scratch,
            &mut self.filtered[self.filling],
        );
        self.previous.copy_from_slice(pixels);
    }

    /// Compressed bytes when enough rows are pending (call `finish`
    /// instead after the last row, so the stream ends in one part).
    #[inline]
    pub(crate) fn take_part(&mut self) -> Option<&[u8]> {
        if self.take_parts() {
            return Some(self.join());
        }
        None
    }

    /// The last bytes, ending the stream.
    pub(crate) fn finish(&mut self) -> &[u8] {
        self.finish_parts();
        self.join()
    }

    /// True when enough rows were pending and have been deflated:
    /// `parts` then gives the compressed parts, in order.
    #[inline]
    pub(crate) fn take_parts(&mut self) -> bool {
        if self.filtered[self.filling].len() < PART_SIZE {
            return false;
        }
        if self.filling + 1 < self.at_once {
            // Room for another part before the batch is deflated.
            self.filling += 1;
            if self.filling == self.filtered.len() {
                let capacity = self.filtered[0].capacity();
                self.filtered.push(Vec::with_capacity(capacity));
                self.deflated.push(Vec::new());
            }
            return false;
        }
        self.deflate_parts(false);
        true
    }

    /// Deflates what is pending as the stream's end: `parts` gives it.
    pub(crate) fn finish_parts(&mut self) {
        self.deflate_parts(true);
    }

    /// The compressed parts the last `take_parts` or `finish_parts` made.
    pub(crate) fn parts(&self) -> &[Vec<u8>] {
        &self.deflated[..self.made]
    }

    fn join(&mut self) -> &[u8] {
        self.joined.clear();
        for part in &self.deflated[..self.made] {
            self.joined.extend_from_slice(part);
        }
        &self.joined
    }

    /// Deflates the pending parts, the first here and each other on a
    /// thread of its own; the checksum runs over them here meanwhile.
    #[inline(never)]
    fn deflate_parts(&mut self, is_final: bool) {
        let count = self.filling + 1;
        let level = self.level;
        let first_part = self.first_part;
        let filtered = &self.filtered[..count];
        let mut adler = self.adler;
        let deflate = move |index: usize, input: &[u8], out: &mut Vec<u8>| {
            out.clear();
            if first_part && index == 0 {
                out.extend_from_slice(&[0x78, 0x9c]);
            }
            deflate_part(input, out, level, is_final && index + 1 == count);
        };
        let mut jobs = filtered.iter().zip(self.deflated.iter_mut()).enumerate();
        let own = jobs.next();
        let own_work = || {
            for input in filtered {
                adler = adler32_update(adler, input);
            }
            if let Some((index, (input, out))) = own {
                deflate(index, input, out);
            }
        };
        if count == 1 {
            own_work();
        } else {
            std::thread::scope(|scope| {
                for (index, (input, out)) in jobs {
                    scope.spawn(move || deflate(index, input, out));
                }
                own_work();
            });
        }
        self.adler = adler;
        if is_final {
            self.deflated[count - 1].extend_from_slice(&adler.to_be_bytes());
        }
        for part in &mut self.filtered[..count] {
            part.clear();
        }
        self.first_part = false;
        self.filling = 0;
        self.made = count;
    }
}

/// Writes a PNG row by row as a `RowSink`: each row is filtered against
/// the one before and deflated into IDAT chunks of about 256 KiB, so a
/// decoder can hand rows over as it produces them and no image is held.
pub struct PngRows<'a> {
    sink: &'a mut dyn Write,
    rows_left: u32,
    stream: Option<FilteredZlib>,
    icc_profile: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
    /// Rows of 16-bit samples, as a deep reader hands them.
    deep: bool,
    effort: crate::format::Effort,
}

impl<'a> PngRows<'a> {
    /// Sets how hard rows are filtered and deflated (balanced by default).
    pub fn with_effort(mut self, effort: crate::format::Effort) -> PngRows<'a> {
        self.effort = effort;
        self
    }

    pub fn new(sink: &'a mut dyn Write) -> PngRows<'a> {
        PngRows {
            sink,
            rows_left: 0,
            stream: None,
            icc_profile: None,
            exif: None,
            deep: false,
            effort: crate::format::Effort::default(),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(stream) = self.stream.as_mut() {
            stream.finish_parts();
            for part in stream.parts() {
                write_chunk(self.sink, b"IDAT", part)?;
            }
        }
        write_chunk(self.sink, b"IEND", &[])?;
        self.sink.flush()
    }
}

impl RowSink for PngRows<'_> {
    fn icc_profile(&mut self, profile: &[u8]) -> bool {
        self.icc_profile = Some(profile.to_vec());
        true
    }

    fn exif(&mut self, exif: &[u8]) -> bool {
        self.exif = Some(exif.to_vec());
        true
    }

    fn accept_deep(&mut self, _color: ColorType) -> bool {
        self.deep = true;
        true
    }

    fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
        self.sink.write_all(&SIGNATURE)?;
        let mut header = Vec::with_capacity(13);
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        header.push(if self.deep { 16 } else { 8 });
        header.push(match color {
            ColorType::Gray => 0,
            ColorType::GrayAlpha => 4,
            ColorType::Rgb => 2,
            ColorType::Rgba => 6,
        });
        header.extend_from_slice(&[0, 0, 0]);
        write_chunk(self.sink, b"IHDR", &header)?;
        if let Some(profile) = self.icc_profile.take() {
            // iCCP: a name, a compression method of 0, the zlib profile.
            let mut chunk = b"ICC Profile\0\0".to_vec();
            chunk.extend_from_slice(&[0x78, 0x9C]);
            crate::io::deflate::compress::deflate(&profile, &mut chunk);
            chunk.extend_from_slice(&adler32_update(1, &profile).to_be_bytes());
            write_chunk(self.sink, b"iCCP", &chunk)?;
        }
        if let Some(exif) = self.exif.take() {
            write_chunk(self.sink, b"eXIf", &exif)?;
        }
        let bytes = if self.deep { 2 } else { 1 };
        let stride = width as usize * color.channels() * bytes;
        self.stream =
            Some(FilteredZlib::new(stride, color.channels() * bytes).with_effort(self.effort));
        self.rows_left = height;
        if height == 0 {
            self.finish()?;
        }
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        self.rows_left = self.rows_left.saturating_sub(1);
        let Some(stream) = self.stream.as_mut() else {
            return Ok(());
        };
        stream.row(pixels);
        if self.rows_left == 0 {
            return self.finish();
        }
        if stream.take_parts() {
            for part in stream.parts() {
                write_chunk(self.sink, b"IDAT", part)?;
            }
        }
        Ok(())
    }
}

/// Appends the row under the filter with the smallest sum of absolute
/// residuals, filter byte first, or under `keep` with no trial. Each
/// filter is its own tight loop; a trial writes the residuals to
/// `scratch` and sums them, and the best row is kept.
fn filter_row(
    keep: Option<u8>,
    row: &[u8],
    above: &[u8],
    unit: usize,
    scratch: &mut [u8],
    out: &mut Vec<u8>,
) -> u8 {
    let start = out.len();
    if let Some(filter) = keep {
        // No trial: the filter chosen on a recent row, written straight
        // into the part, unsummed.
        out.push(filter);
        if filter == 0 {
            out.extend_from_slice(row);
        } else {
            out.resize(start + 1 + row.len(), 0);
            apply_filter(filter, row, above, unit, &mut out[start + 1..]);
        }
        return filter;
    }
    let mut best_filter = 0u8;
    let mut best_sum = u64::MAX;
    out.push(0);
    out.extend_from_slice(row);
    // Sub first: it wins most rows, and a low early bar lets the other
    // trials stop after a few hundred bytes. None goes last for the same
    // reason (it rarely wins and its sum is the largest). Scoring all
    // five in one pass was tried and lost: the combined loop does not
    // vectorize, the separate ones do.
    for filter in [1u8, 2, 3, 4, 0] {
        // Each trial's sum stops as soon as it passes the best
        // (libpng's rule).
        let sum = if filter == 0 {
            residual_cost(row, best_sum)
        } else {
            apply_filter(filter, row, above, unit, scratch);
            residual_cost(scratch, best_sum)
        };
        if sum < best_sum {
            best_sum = sum;
            best_filter = filter;
            if filter > 0 {
                out[start] = filter;
                out[start + 1..].copy_from_slice(scratch);
            }
            // A filter whose residuals average under a sixteenth leaves
            // nothing worth another pass (a flat area or a repeated row);
            // the remaining filters are skipped.
            if sum <= row.len() as u64 / 16 {
                break;
            }
        }
    }
    best_filter
}

/// Writes `row` under `filter` (1 to 4) into `out`. One copy of the
/// four loops serves the trials and the rows between them.
#[inline(never)]
fn apply_filter(filter: u8, row: &[u8], above: &[u8], unit: usize, out: &mut [u8]) {
    match filter {
        1 => filter_sub(row, unit, out),
        2 => filter_up(row, above, out),
        3 => filter_average(row, above, unit, out),
        _ => filter_paeth(row, above, unit, out),
    }
}

/// The sum of the residuals' magnitudes (as signed bytes), the standard
/// guide to which filter compresses best; `u64::MAX` as soon as the
/// running sum passes `limit`.
fn residual_cost(residuals: &[u8], limit: u64) -> u64 {
    let mut sum = 0u64;
    for piece in residuals.chunks(1024) {
        sum += piece
            .iter()
            .map(|byte| u64::from((*byte as i8).unsigned_abs()))
            .sum::<u64>();
        if sum > limit {
            return u64::MAX;
        }
    }
    sum
}

/// The filters run over zipped slices rather than indices, so each is
/// one pass the compiler vectorizes; the first pixel, with nothing to
/// its left, is handled apart.
fn filter_sub(row: &[u8], unit: usize, out: &mut [u8]) {
    let head = unit.min(row.len());
    out[..head].copy_from_slice(&row[..head]);
    for ((target, byte), left) in out[head..].iter_mut().zip(&row[head..]).zip(row) {
        *target = byte.wrapping_sub(*left);
    }
}

fn filter_up(row: &[u8], above: &[u8], out: &mut [u8]) {
    for ((target, byte), up) in out.iter_mut().zip(row).zip(above) {
        *target = byte.wrapping_sub(*up);
    }
}

fn filter_average(row: &[u8], above: &[u8], unit: usize, out: &mut [u8]) {
    let head = unit.min(row.len());
    for ((target, byte), up) in out[..head].iter_mut().zip(row).zip(above) {
        *target = byte.wrapping_sub(*up / 2);
    }
    let rest = out[head..]
        .iter_mut()
        .zip(&row[head..])
        .zip(row)
        .zip(&above[head..]);
    for (((target, byte), left), up) in rest {
        let predicted = ((u16::from(*left) + u16::from(*up)) / 2) as u8;
        *target = byte.wrapping_sub(predicted);
    }
}

fn filter_paeth(row: &[u8], above: &[u8], unit: usize, out: &mut [u8]) {
    let head = unit.min(row.len());
    for ((target, byte), up) in out[..head].iter_mut().zip(row).zip(above) {
        *target = byte.wrapping_sub(*up);
    }
    let rest = out[head..]
        .iter_mut()
        .zip(&row[head..])
        .zip(row)
        .zip(&above[head..])
        .zip(above);
    for ((((target, byte), left), up), up_left) in rest {
        *target = byte.wrapping_sub(paeth(*left, *up, *up_left));
    }
}

fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    // stb_image's formulation of the predictor: the same choice as the
    // specification's, written as a threshold against three times the
    // corner and two selects, which the compiler makes branch-free (a
    // noisy row mispredicts the textbook form once per pixel).
    let threshold = i16::from(up_left) * 3 - (i16::from(left) + i16::from(up));
    let low = left.min(up);
    let high = left.max(up);
    let first = if i16::from(high) <= threshold {
        low
    } else {
        up_left
    };
    if threshold <= i16::from(low) {
        high
    } else {
        first
    }
}

fn write_chunk(sink: &mut dyn Write, kind: &[u8; 4], data: &[u8]) -> io::Result<()> {
    sink.write_all(&(data.len() as u32).to_be_bytes())?;
    sink.write_all(kind)?;
    sink.write_all(data)?;
    let checksum = crc32_update(crc32_update(0, kind), data);
    sink.write_all(&checksum.to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_deflated_together_are_the_bytes_of_one_at_a_time() {
        // 700 rows of 2,101 filtered bytes: five full parts and a tail.
        let stride = 3 * 700;
        let height = 700usize;
        let mut one = FilteredZlib::new(stride, 3);
        one.at_once = 1;
        let mut four = FilteredZlib::new(stride, 3);
        four.at_once = 4;
        let mut bytes_one = Vec::new();
        let mut bytes_four = Vec::new();
        let mut batches = Vec::new();
        let mut state = 9u32;
        for y in 0..height {
            let row: Vec<u8> = (0..stride)
                .map(|x| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    ((x / 7 + y) as u8) ^ ((state >> 29) as u8)
                })
                .collect();
            one.row(&row);
            four.row(&row);
            if y + 1 == height {
                bytes_one.extend_from_slice(one.finish());
                bytes_four.extend_from_slice(four.finish());
                batches.push(four.parts().len());
                continue;
            }
            if let Some(part) = one.take_part() {
                bytes_one.extend_from_slice(part);
            }
            if let Some(parts) = four.take_part() {
                bytes_four.extend_from_slice(parts);
                batches.push(four.parts().len());
            }
        }
        assert_eq!(batches, [4, 2]);
        assert_eq!(bytes_one, bytes_four);
        // A zlib stream of every row, a filter byte before each.
        let mut rows = Vec::new();
        crate::io::deflate::inflate(&bytes_one[2..], &mut rows, 1 << 24).unwrap();
        assert_eq!(rows.len(), height * (stride + 1));
        let checksum = &bytes_one[bytes_one.len() - 4..];
        assert_eq!(checksum, adler32_update(1, &rows).to_be_bytes());
    }
}
