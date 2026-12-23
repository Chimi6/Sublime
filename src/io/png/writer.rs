//! Encodes an image as PNG: eight bits per channel, the hub's color type
//! as is, each row under the filter with the smallest absolute sum (the
//! heuristic every encoder uses), the rows deflated in 256 KiB parts
//! that each become an IDAT chunk, so the output streams; the parts are
//! deflated several at once, a thread each, where there are threads.

use std::io::{self, Write};

use crate::image::{ColorType, Image};
use crate::io::deflate::Level;
use crate::io::deflate::compress::deflate_part;
use crate::io::png::{RowSink, chosen_density};
use crate::io::png::{adler32_combine, adler32_update};
use crate::io::zip::crc32::crc32_update;

pub(super) const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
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
    if crate::threads::NONE {
        return 1;
    }
    // The machine's threads, or in the threaded WebAssembly module the
    // host's: the parts are the same bytes however many there are.
    crate::threads::count!().min(MOST_PARTS)
}

/// Rows filtered as PNG does (the filter chosen by trial every fourth
/// row) and deflated into a zlib stream in parts of about 256 KiB: what
/// a PNG's IDAT chunks hold and a PDF image's `/FlateDecode` stream with
/// PNG predictors holds. A part shares nothing with the others (deflate
/// starts each afresh and ends it on a byte), so several are gathered
/// and each is filtered, summed, and deflated on a thread of its own, to
/// the bytes one at a time gives; they are handed back in order as they
/// are made. A row arrives as a copy into its part; everything else
/// about it happens on the part's thread.
pub(crate) struct FilteredZlib {
    stride: usize,
    unit: usize,
    /// The parts waiting, the last of them the one rows go into: each
    /// row with a byte before it for its filter, unfiltered until the
    /// part is deflated. And what each deflates to.
    filtered: Vec<Vec<u8>>,
    deflated: Vec<Vec<u8>>,
    /// What a part needs from the rows before it: the row above its
    /// first, how many rows came before, and the filter the last trial
    /// before it chose. One more than the parts, for the part to come.
    above: Vec<Vec<u8>>,
    starts: Vec<(u64, u8)>,
    /// A part's working rows while it is filtered, and its checksum.
    scratch: Vec<Scratch>,
    /// The part rows go into, and how many deflate together.
    filling: usize,
    at_once: usize,
    /// How many of `deflated` the last batch made.
    made: usize,
    /// A batch as one run of bytes, for a caller that wants no parts.
    joined: Vec<u8>,
    /// A trial's residuals, for the one trial a part's end runs here.
    trial: Vec<u8>,
    adler: u32,
    first_part: bool,
    /// Rows between filter trials (0: no row is filtered), and the deflate
    /// level (`--effort`).
    trial_every: u64,
    level: Level,
}

/// What a part's thread works in: a copy of the row being filtered (it
/// is filtered where it lies), a trial's residuals, and the checksum of
/// the part once filtered.
#[derive(Default)]
struct Scratch {
    row: Vec<u8>,
    trial: Vec<u8>,
    adler: u32,
}

impl FilteredZlib {
    /// For rows of `stride` bytes, `unit` bytes a pixel.
    pub(crate) fn new(stride: usize, unit: usize) -> FilteredZlib {
        FilteredZlib {
            stride,
            unit,
            filtered: vec![Vec::with_capacity(PART_SIZE + stride + 1)],
            deflated: vec![Vec::new()],
            // The row above the first is zeros, as the filters define it.
            above: vec![vec![0; stride]],
            starts: vec![(0, 1)],
            scratch: vec![Scratch::default()],
            filling: 0,
            at_once: parts_at_once(),
            made: 0,
            joined: Vec::new(),
            trial: vec![0; stride],
            adler: 1,
            first_part: true,
            trial_every: 4,
            level: Level::Default,
        }
    }

    /// Sets how hard the rows are filtered and deflated: max tries
    /// filters on every row (balanced and fast every fourth) and takes
    /// deflate's longest search; fast takes its quick level, a third of
    /// balanced's time on a photograph for 2% more bytes.
    pub(crate) fn with_effort(mut self, effort: crate::format::Effort) -> FilteredZlib {
        self.trial_every = match effort {
            crate::format::Effort::Max => 1,
            crate::format::Effort::Fast | crate::format::Effort::Balanced => 4,
        };
        self.level = match effort {
            crate::format::Effort::Fast => Level::Quick,
            _ => Level::for_effort(Level::Default, effort),
        };
        self
    }

    /// Leaves every row unfiltered: for a palette's indexes, whose
    /// differences mean nothing.
    pub(crate) fn without_filters(mut self) -> FilteredZlib {
        self.trial_every = 0;
        self.starts[0].1 = 0;
        self
    }

    /// Adds a row to the pending part, a byte ahead of it for its
    /// filter.
    #[inline]
    pub(crate) fn row(&mut self, pixels: &[u8]) {
        let part = &mut self.filtered[self.filling];
        part.push(0);
        part.extend_from_slice(pixels);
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
        self.hand_on();
        if self.filling + 1 < self.at_once {
            // Room for another part before the batch is deflated.
            self.filling += 1;
            if self.filling == self.filtered.len() {
                let capacity = self.filtered[0].capacity();
                self.filtered.push(Vec::with_capacity(capacity));
                self.deflated.push(Vec::new());
                self.scratch.push(Scratch::default());
            }
            return false;
        }
        self.deflate_parts(false);
        true
    }

    /// Leaves the part after the one just filled what it needs from the
    /// rows so far: the last row as the row above its first, the rows
    /// seen, and the filter its first rows keep. That filter is the
    /// choice of the last trial in the part just filled, so that one
    /// trial runs here (and again with the part's others, on its
    /// thread): no part waits for the one before it.
    fn hand_on(&mut self) {
        let row_length = self.stride + 1;
        let part = &self.filtered[self.filling];
        let rows = part.len() / row_length;
        let (first_row, mut filter) = self.starts[self.filling];
        let next = self.filling + 1;
        if self.above.len() == next {
            self.above.push(vec![0; self.stride]);
            self.starts.push((0, 1));
        }
        let Some(last) = rows.checked_sub(1) else {
            self.starts[next] = (first_row, filter);
            return;
        };
        if self.trial_every == 0 {
            self.starts[next] = (first_row + rows as u64, 0);
            return;
        }
        let last_seen = first_row + last as u64;
        let trial_seen = last_seen - last_seen % self.trial_every;
        if trial_seen >= first_row {
            let index = (trial_seen - first_row) as usize;
            let row = &part[index * row_length + 1..(index + 1) * row_length];
            let above = match index.checked_sub(1) {
                Some(before) => &part[before * row_length + 1..index * row_length],
                None => &self.above[self.filling],
            };
            (_, filter) = try_filters(row, above, self.unit, &mut self.trial, None);
        }
        self.above[next].copy_from_slice(&part[last * row_length + 1..(last + 1) * row_length]);
        self.starts[next] = (first_row + rows as u64, filter);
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

    /// Filters and deflates the pending parts, the first here and each
    /// other on a thread of its own. Each part's checksum is taken where
    /// it is filtered, and the stream's is joined from them.
    #[inline(never)]
    fn deflate_parts(&mut self, is_final: bool) {
        let count = self.filling + 1;
        let level = self.level;
        let first_part = self.first_part;
        let shape = (self.stride, self.unit, self.trial_every);
        let work = move |index: usize, job: PartJob<'_>| {
            filter_part(job.part, job.above, job.start, shape, job.scratch);
            job.scratch.adler = adler32_update(1, job.part);
            job.out.clear();
            if first_part && index == 0 {
                job.out.extend_from_slice(&[0x78, 0x9c]);
            }
            deflate_part(job.part, job.out, level, is_final && index + 1 == count);
        };
        let mut jobs = self.filtered[..count]
            .iter_mut()
            .zip(self.deflated.iter_mut())
            .zip(self.above.iter_mut())
            .zip(self.starts.iter())
            .zip(self.scratch.iter_mut())
            .map(|((((part, out), above), start), scratch)| PartJob {
                part,
                out,
                above,
                start: *start,
                scratch,
            })
            .enumerate();
        let own = jobs.next();
        if count == 1 {
            if let Some((index, job)) = own {
                work(index, job);
            }
        } else {
            std::thread::scope(|scope| {
                for (index, job) in jobs {
                    scope.spawn(move || work(index, job));
                }
                if let Some((index, job)) = own {
                    work(index, job);
                }
            });
        }
        for (part, scratch) in self.filtered[..count].iter_mut().zip(&self.scratch) {
            self.adler = adler32_combine(self.adler, scratch.adler, part.len());
            part.clear();
        }
        if is_final {
            let adler = self.adler;
            self.deflated[count - 1].extend_from_slice(&adler.to_be_bytes());
        } else {
            // What the last part handed on is the next batch's start.
            self.above.swap(0, count);
            self.starts[0] = self.starts[count];
        }
        self.first_part = false;
        self.filling = 0;
        self.made = count;
    }
}

/// One part's work: its rows (filtered where they lie), where it
/// deflates to, the row above its first (used up as the rows go), the
/// rows before it with the filter they left, and its working rows.
struct PartJob<'a> {
    part: &'a mut Vec<u8>,
    out: &'a mut Vec<u8>,
    above: &'a mut Vec<u8>,
    start: (u64, u8),
    scratch: &'a mut Scratch,
}

/// Filters a part's rows where they lie, each under the filter a trial
/// chooses every `trial_every` rows and the rows between keep: image
/// statistics change slowly down the rows, and the trials cost four
/// passes a row.
fn filter_part(
    part: &mut [u8],
    above: &mut Vec<u8>,
    (first_row, mut filter): (u64, u8),
    (stride, unit, trial_every): (usize, usize, u64),
    scratch: &mut Scratch,
) {
    if trial_every == 0 {
        // Each row's filter byte is 0 as it was put.
        return;
    }
    scratch.row.resize(stride, 0);
    scratch.trial.resize(stride, 0);
    for (seen, slot) in (first_row..).zip(part.chunks_exact_mut(stride + 1)) {
        let (kind, residuals) = slot.split_at_mut(1);
        scratch.row.copy_from_slice(residuals);
        let row = &scratch.row;
        if seen % trial_every == 0 {
            (kind[0], filter) = try_filters(row, above, unit, &mut scratch.trial, Some(residuals));
        } else {
            kind[0] = filter;
            if filter != 0 {
                apply_filter(filter, row, above, unit, residuals);
            }
        }
        // This row is the next one's row above.
        std::mem::swap(above, &mut scratch.row);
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
    density: Option<(f64, f64)>,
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
            density: None,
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

/// The resolution as a `pHYs` chunk: pixels per metre, and that unit.
#[inline(never)]
fn write_density(sink: &mut dyn Write, density: (f64, f64)) -> io::Result<()> {
    let per_metre = |per_inch: f64| ((per_inch / 0.0254).round() as u32).to_be_bytes();
    let [a, b, c, d] = per_metre(density.0);
    let [e, f, g, h] = per_metre(density.1);
    write_chunk(sink, b"pHYs", &[a, b, c, d, e, f, g, h, 1])
}

impl RowSink for PngRows<'_> {
    fn keeps_density(&self) -> bool {
        true
    }

    fn density(&mut self, across: f64, down: f64) {
        self.density = chosen_density(across, down);
    }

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
        if let Some(density) = self.density {
            write_density(self.sink, density)?;
        }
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

/// The filter with the smallest sum of absolute residuals for `row`,
/// by trial. Each filter is its own tight loop; a trial writes the
/// residuals to `scratch` and sums them, and the best so far is copied
/// to `keep`. Returns the filter `keep` was left under and the filter
/// the rows after this one keep. They differ when no filter at all
/// scores best: the row itself stays under the best of the four (it
/// always has), and only the rows after it go unfiltered.
fn try_filters(
    row: &[u8],
    above: &[u8],
    unit: usize,
    scratch: &mut [u8],
    mut keep: Option<&mut [u8]>,
) -> (u8, u8) {
    let mut best_filter = 0u8;
    let mut stored_filter = 0u8;
    let mut best_sum = u64::MAX;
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
                stored_filter = filter;
                if let Some(keep) = keep.as_deref_mut() {
                    keep.copy_from_slice(scratch);
                }
            }
            // A filter whose residuals average under a sixteenth leaves
            // nothing worth another pass (a flat area or a repeated row);
            // the remaining filters are skipped.
            if sum <= row.len() as u64 / 16 {
                break;
            }
        }
    }
    (stored_filter, best_filter)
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
/// running sum passes `limit`. A byte's magnitude is the smaller of it
/// and its negation, at most 128, so 256 of them sum in sixteen bits:
/// eight lanes of a vector register, where a sum kept in 64 bits took
/// two (four instructions a byte against one).
fn residual_cost(residuals: &[u8], limit: u64) -> u64 {
    let mut sum = 0u64;
    for piece in residuals.chunks(256) {
        let magnitudes = piece
            .iter()
            .map(|byte| u16::from((*byte).min(byte.wrapping_neg())))
            .sum::<u16>();
        sum += u64::from(magnitudes);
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

pub(super) fn write_chunk(sink: &mut dyn Write, kind: &[u8; 4], data: &[u8]) -> io::Result<()> {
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
