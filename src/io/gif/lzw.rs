//! LZW as GIF uses it: codes least significant bit first, starting one bit
//! wider than the image's minimum code size and growing to 12 bits, each
//! width one code later than in TIFF; a full table that stays in use until
//! a clear code comes; and data in pieces of up to 255 bytes. `io::lzw` is
//! the TIFF and PDF variant (most significant bit first, bytes only, whole
//! strips), too different to share a loop with.

/// Codes in a full table.
pub(super) const TABLE: usize = 4096;
/// Decodes an image's indexes a piece of data at a time. A string in the
/// table is a place in the indexes already decoded: every string a GIF
/// encoder adds stands there, the last code's string and one index more.
pub(super) struct Decoder {
    clear: u16,
    next: u16,
    width: u32,
    least_width: u32,
    buffer: u64,
    count: u32,
    /// Where the last code's string starts and how long it is; length 0
    /// after a clear.
    last_start: usize,
    last_length: usize,
    starts: Vec<u32>,
    lengths: Vec<u16>,
    /// The end code came, or the image is full.
    pub(super) is_done: bool,
}

/// A code that names no string.
pub(super) struct BadCode;

impl Decoder {
    /// `code_size` is the image's minimum code size, 1 to 8.
    pub(super) fn new(code_size: u32) -> Decoder {
        let clear = 1u16 << code_size;
        Decoder {
            clear,
            next: clear + 2,
            width: code_size + 1,
            least_width: code_size + 1,
            buffer: 0,
            count: 0,
            last_start: 0,
            last_length: 0,
            starts: vec![0; TABLE],
            lengths: vec![0; TABLE],
            is_done: false,
        }
    }

    /// Decodes `data` into `out` from `filled` on; returns how much of
    /// `out` is filled. Stops when it is full.
    pub(super) fn feed(
        &mut self,
        data: &[u8],
        out: &mut [u8],
        mut filled: usize,
    ) -> Result<usize, BadCode> {
        let mut rest = data;
        while !self.is_done {
            while self.count < self.width {
                if let Some((word, after)) = rest.split_first_chunk::<4>() {
                    self.buffer |= u64::from(u32::from_le_bytes(*word)) << self.count;
                    self.count += 32;
                    rest = after;
                } else if let Some((byte, after)) = rest.split_first() {
                    self.buffer |= u64::from(*byte) << self.count;
                    self.count += 8;
                    rest = after;
                } else {
                    return Ok(filled);
                }
            }
            let code = (self.buffer & ((1 << self.width) - 1)) as u16;
            self.buffer >>= self.width;
            self.count -= self.width;
            if code < self.clear {
                self.add_string();
                self.last_start = filled;
                self.last_length = 1;
                out[filled] = code as u8;
                filled += 1;
            } else if code == self.clear {
                self.next = self.clear + 2;
                self.width = self.least_width;
                self.last_length = 0;
                continue;
            } else if code == self.clear + 1 {
                self.is_done = true;
                return Ok(filled);
            } else {
                // The string the last code began is added first, so that a
                // code for it (it starts with its own last index) is found.
                if self.last_length == 0 {
                    return Err(BadCode);
                }
                self.add_string();
                if code >= self.next {
                    return Err(BadCode);
                }
                let start = self.starts[usize::from(code)] as usize;
                let length = usize::from(self.lengths[usize::from(code)]);
                self.last_start = filled;
                self.last_length = length;
                filled = copy_within(out, start, filled, length);
            }
            self.is_done = filled == out.len();
        }
        Ok(filled)
    }

    /// Adds the last code's string and the index that follows it, which the
    /// caller is about to write.
    #[inline]
    fn add_string(&mut self) {
        if self.last_length == 0 || usize::from(self.next) >= TABLE {
            return;
        }
        let slot = usize::from(self.next);
        self.starts[slot] = self.last_start as u32;
        self.lengths[slot] = (self.last_length + 1) as u16;
        self.next += 1;
        if self.next >= 1 << self.width && self.width < 12 {
            self.width += 1;
        }
    }
}

/// Copies `length` indexes from `start` to `at`, one after another (the
/// two may overlap), as far as `out` goes; returns where the copy ends.
#[inline]
fn copy_within(out: &mut [u8], start: usize, at: usize, length: usize) -> usize {
    let end = (at + length).min(out.len());
    if at - start >= 16 && at + 16 <= out.len() && length <= 16 {
        // Most strings are short: sixteen are copied whatever the length,
        // and what is past it is written over by the next.
        let mut held = [0u8; 16];
        held.copy_from_slice(&out[start..start + 16]);
        out[at..at + 16].copy_from_slice(&held);
        return end;
    }
    if start + (end - at) <= at {
        let (before, after) = out.split_at_mut(at);
        after[..end - at].copy_from_slice(&before[start..start + end - at]);
        return end;
    }
    for to in at..end {
        out[to] = out[to - (at - start)];
    }
    end
}
