//! LZW as GIF uses it: codes least significant bit first, starting one bit
//! wider than the image's minimum code size and growing to 12 bits, each
//! width one code later than in TIFF; a full table that stays in use until
//! a clear code comes; and data in pieces of up to 255 bytes. `io::lzw` is
//! the TIFF and PDF variant (most significant bit first, bytes only, whole
//! strips), too different to share a loop with.

/// Codes in a full table.
const TABLE: usize = 4096;
/// A code that is not one.
const NONE: u16 = u16::MAX;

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

/// Strings followed at once by `Encoder::encode_either`.
const EITHER: usize = 12;

/// Encodes indexes, one image after another with the same tables.
pub(super) struct Encoder {
    /// Each string's code by its first part's code and its last index, zero
    /// where there is none, and which of them are set.
    codes: Vec<u16>,
    used: Vec<u32>,
    /// The bits an index takes in a place of `codes`.
    index_bits: u32,
    bytes: Vec<u8>,
    buffer: u64,
    count: u32,
}

impl Encoder {
    pub(super) fn new() -> Encoder {
        Encoder {
            codes: Vec::new(),
            used: Vec::new(),
            index_bits: 0,
            bytes: Vec::new(),
            buffer: 0,
            count: 0,
        }
    }

    /// Empties the table of strings.
    fn forget(&mut self) {
        for slot in self.used.drain(..) {
            self.codes[slot as usize] = 0;
        }
    }

    #[inline]
    fn put(&mut self, code: u16, width: u32) {
        self.buffer |= u64::from(code) << self.count;
        self.count += width;
        while self.count >= 8 {
            self.bytes.push(self.buffer as u8);
            self.buffer >>= 8;
            self.count -= 8;
        }
    }

    /// The place of the string `prefix` then `index`.
    #[inline]
    fn slot(&self, prefix: u16, index: u8) -> usize {
        (usize::from(prefix) << self.index_bits) | usize::from(index)
    }

    /// The data of an image: its minimum code size and then the codes in
    /// blocks.
    pub(super) fn encode(&mut self, indexes: &[u8], code_size: u32, out: &mut Vec<u8>) {
        let code_size = code_size.max(2);
        let clear = 1u16 << code_size;
        self.start(code_size);
        let mut width = code_size + 1;
        let mut next = clear + 2;
        self.put(clear, width);
        let mut prefix = NONE;
        for index in indexes {
            if prefix == NONE {
                prefix = u16::from(*index);
                continue;
            }
            let slot = self.slot(prefix, *index);
            let longer = self.codes[slot];
            if longer != 0 {
                prefix = longer;
                continue;
            }
            self.put(prefix, width);
            prefix = u16::from(*index);
            self.codes[slot] = next;
            self.used.push(slot as u32);
            if next == 1 << width && width < 12 {
                width += 1;
            }
            next += 1;
            if usize::from(next) == TABLE {
                // Keeping a full table for as long as it serves was tried:
                // it gained half a percent on some pictures and lost as
                // much on others.
                self.put(clear, width);
                width = code_size + 1;
                next = clear + 2;
                self.forget();
            }
        }
        if prefix != NONE {
            self.put(prefix, width);
        }
        // The decoder adds a string for the last code too, which may widen
        // the end code.
        if next == 1 << width && width < 12 {
            width += 1;
        }
        self.put(clear + 1, width);
        self.finish(code_size, out);
    }

    /// As `encode`, where the pixels `is_left` tells of may be written as
    /// the index given or as `transparent`: both show the same, and the
    /// longest string made of either is coded.
    pub(super) fn encode_either(
        &mut self,
        indexes: &[u8],
        is_left: impl Fn(usize) -> bool,
        transparent: u8,
        code_size: u32,
        out: &mut Vec<u8>,
    ) {
        let code_size = code_size.max(2);
        let clear = 1u16 << code_size;
        self.start(code_size);
        let mut heads = [0u8; TABLE];
        for (code, head) in (0..=255u8).zip(&mut heads) {
            *head = code;
        }
        let mut width = code_size + 1;
        let mut next = clear + 2;
        self.put(clear, width);
        // The string added after a code ends in the first index of the code
        // after it, not chosen yet. It goes in as if that repeated this
        // one's, which makes runs cheap, and is put right then: nothing was
        // added since, so its slot can be emptied.
        let mut guessed: Option<(Option<usize>, u16, u8, u16)> = None;
        // The strings that match so far, and those an index longer: how many
        // of the pixels left are not transparent in each, and its code.
        // Runs of the transparent index are what repeats most, so of
        // strings as long the one with the most of it is written.
        let (mut matches, mut longer) = ([(0u32, NONE); EITHER], [(0u32, NONE); EITHER]);
        let mut at = 0;
        while at < indexes.len() {
            let has_two = is_left(at) && indexes[at] != transparent;
            matches[0] = (u32::from(has_two), u16::from(indexes[at]));
            matches[1] = (0, u16::from(transparent));
            let mut count = 1 + usize::from(has_two);
            at += 1;
            while at < indexes.len() {
                let index = indexes[at];
                let has_two = is_left(at) && index != transparent;
                let mut found = 0;
                for (cost, code) in &matches[..count] {
                    for (cost, index) in [(cost + u32::from(has_two), index), (*cost, transparent)]
                        .into_iter()
                        .take(1 + usize::from(has_two))
                    {
                        let code = self.codes[self.slot(*code, index)];
                        if code != 0 && found < EITHER {
                            longer[found] = (cost, code);
                            found += 1;
                        }
                    }
                }
                if found == 0 {
                    break;
                }
                std::mem::swap(&mut matches, &mut longer);
                count = found;
                at += 1;
            }
            let best = matches[..count].iter().min();
            let code = best.map_or(u16::from(transparent), |(_, code)| *code);
            let head = heads[usize::from(code)];
            if let Some((slot, before, wrong, added)) = guessed.take()
                && wrong != head
            {
                if let Some(slot) = slot {
                    self.codes[slot] = 0;
                    self.used.pop();
                }
                self.add(before, head, added);
            }
            self.put(code, width);
            if next == 1 << width && width < 12 {
                width += 1;
            }
            heads[usize::from(next)] = head;
            guessed = Some((self.add(code, head, next), code, head, next));
            next += 1;
            if usize::from(next) == TABLE {
                self.put(clear, width);
                width = code_size + 1;
                next = clear + 2;
                self.forget();
                guessed = None;
            }
        }
        self.put(clear + 1, width);
        self.finish(code_size, out);
    }

    /// Adds the string `prefix` then `index` as `code`, unless it has one;
    /// its slot if not.
    fn add(&mut self, prefix: u16, index: u8, code: u16) -> Option<usize> {
        let slot = self.slot(prefix, index);
        if self.codes[slot] != 0 {
            return None;
        }
        self.used.push(slot as u32);
        self.codes[slot] = code;
        Some(slot)
    }

    /// Forgets the last image, for one of indexes of `code_size` bits.
    fn start(&mut self, code_size: u32) {
        self.forget();
        self.index_bits = code_size;
        let slots = TABLE << code_size;
        if self.codes.len() < slots {
            self.codes.resize(slots, 0);
        }
        self.bytes.clear();
        self.buffer = 0;
        self.count = 0;
    }

    /// Writes the code size and the codes in blocks.
    fn finish(&mut self, code_size: u32, out: &mut Vec<u8>) {
        if self.count > 0 {
            self.bytes.push(self.buffer as u8);
        }
        out.push(code_size as u8);
        for block in self.bytes.chunks(255) {
            out.push(block.len() as u8);
            out.extend_from_slice(block);
        }
        out.push(0);
    }
}

/// A cost no pixel takes.
pub(super) const NEVER: u16 = u16::MAX;

/// What each pixel of an image may be written as, for `Searcher`.
pub(super) struct Choices<'a> {
    /// The index each pixel is wanted as.
    pub(super) indexes: &'a [u8],
    /// What leaving the pixel as it is shown costs (the transparent index):
    /// 0 where it did not change, and there no other colour stands in for
    /// the wanted one; `NEVER` where it must be drawn.
    pub(super) leave: &'a [u16],
    pub(super) transparent: Option<u8>,
    /// How far each index's colour is from each other's, 256 a row, `NEVER`
    /// where the one may not stand for the other.
    pub(super) costs: &'a [u16],
    /// For each index those that may stand for it, itself first.
    pub(super) near: &'a [Vec<u8>],
    /// What coding one more pixel in a string may cost: without this a flat
    /// ground would turn into a near colour for good, for the sake of one
    /// longer string.
    pub(super) worth: i64,
}

impl Choices<'_> {
    #[inline]
    fn cost(&self, at: usize, symbol: u8) -> u16 {
        let wanted = self.indexes[at];
        if Some(symbol) == self.transparent {
            self.leave[at]
        } else if symbol == wanted {
            // Between strings as long, a pixel that is left goes in as the
            // transparent index: runs of it are what repeats most.
            u16::from(self.leave[at] == 0)
        } else if self.leave[at] == 0 {
            NEVER
        } else {
            self.costs[usize::from(wanted) * 256 + usize::from(symbol)]
        }
    }
}

/// Strings followed at once by `Searcher`.
const WIDEST: usize = 32;

/// Encodes an image whose pixels may each be written as one of several
/// indexes: every code is the longest string in the table made of such
/// indexes, the cheapest of those as long (gifsicle's `--lossy` is the idea
/// where the indexes differ in colour). The table is a tree of lists, since
/// any child of a string may match.
pub(super) struct Searcher {
    first: Vec<u16>,
    sibling: Vec<u16>,
    parent: Vec<u16>,
    /// The last index of a code's string, and the first.
    symbol: Vec<u8>,
    head: Vec<u8>,
    /// The strings that match so far, what each costs and its code; and
    /// those an index longer.
    matches: Vec<(u32, u16)>,
    longer: Vec<(u32, u16)>,
}

impl Searcher {
    pub(super) fn new() -> Searcher {
        Searcher {
            first: vec![NONE; TABLE],
            sibling: vec![NONE; TABLE],
            parent: vec![NONE; TABLE],
            symbol: vec![0; TABLE],
            head: vec![0; TABLE],
            matches: Vec::new(),
            longer: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.first.fill(NONE);
        for code in 0..=255u8 {
            self.symbol[usize::from(code)] = code;
            self.head[usize::from(code)] = code;
            self.parent[usize::from(code)] = NONE;
        }
    }

    /// The best string from pixel `at` on, its code and its length: the most
    /// pixels coded for what they cost, each being `Choices::worth`. The
    /// strings that match so far are followed an index at a time, the
    /// cheapest `WIDEST` of them.
    fn longest(&mut self, choices: &Choices<'_>, at: usize) -> (u16, u32) {
        let wanted = choices.indexes[at];
        self.matches.clear();
        let mut start = |symbol: u8| {
            let cost = choices.cost(at, symbol);
            if cost != NEVER {
                self.matches.push((u32::from(cost), u16::from(symbol)));
            }
        };
        match choices.near.get(usize::from(wanted)) {
            Some(near) if choices.leave[at] != 0 => near.iter().for_each(|symbol| start(*symbol)),
            _ => start(wanted),
        }
        match choices.transparent {
            Some(transparent) if transparent != wanted => start(transparent),
            _ => {}
        }
        let mut length = 0;
        let mut best = (0, u16::from(wanted), 1);
        while !self.matches.is_empty() {
            length += 1;
            if self.matches.len() > WIDEST {
                self.matches.select_nth_unstable(WIDEST);
                self.matches.truncate(WIDEST);
            }
            if let Some((cost, code)) = self.matches.iter().min() {
                let score = i64::from(length) * choices.worth - i64::from(*cost);
                if score > best.0 || length == 1 {
                    best = (score, *code, length);
                }
            }
            let next = at + length as usize;
            if next >= choices.indexes.len() {
                break;
            }
            // One that costs more than it codes is not followed.
            let most = i64::from(length + 1) * choices.worth;
            self.longer.clear();
            for (cost, code) in &self.matches {
                let mut child = self.first[usize::from(*code)];
                while child != NONE {
                    let step = choices.cost(next, self.symbol[usize::from(child)]);
                    let total = cost + u32::from(step);
                    if step != NEVER && i64::from(total) <= most {
                        self.longer.push((total, child));
                    }
                    child = self.sibling[usize::from(child)];
                }
            }
            std::mem::swap(&mut self.matches, &mut self.longer);
        }
        (best.1, best.2)
    }

    /// As `Encoder::encode`, whose buffers it uses; the index written for
    /// each pixel is left in `chosen`.
    pub(super) fn encode(
        &mut self,
        bits: &mut Encoder,
        choices: &Choices<'_>,
        code_size: u32,
        chosen: &mut Vec<u8>,
        out: &mut Vec<u8>,
    ) {
        let code_size = code_size.max(2);
        let clear = 1u16 << code_size;
        let length = choices.indexes.len();
        chosen.clear();
        chosen.resize(length, 0);
        bits.start(code_size);
        self.clear();
        let mut width = code_size + 1;
        let mut next = clear + 2;
        bits.put(clear, width);
        // The string added after a code ends in the first index of the code
        // after it, not chosen yet: it goes in as if that repeated this
        // one's (which makes runs cheap) and is put right then.
        let mut guessed = NONE;
        let mut at = 0;
        while at < length {
            let (code, matched) = self.longest(choices, at);
            let mut link = code;
            for index in chosen[at..at + matched as usize].iter_mut().rev() {
                *index = self.symbol[usize::from(link)];
                link = self.parent[usize::from(link)];
            }
            at += matched as usize;
            let head = self.head[usize::from(code)];
            if guessed != NONE {
                self.symbol[usize::from(guessed)] = head;
            }
            bits.put(code, width);
            if next == 1 << width && width < 12 {
                width += 1;
            }
            let slot = usize::from(next);
            self.symbol[slot] = head;
            self.head[slot] = head;
            self.parent[slot] = code;
            self.first[slot] = NONE;
            self.sibling[slot] = self.first[usize::from(code)];
            self.first[usize::from(code)] = next;
            guessed = next;
            next += 1;
            if usize::from(next) == TABLE {
                bits.put(clear, width);
                width = code_size + 1;
                next = clear + 2;
                self.clear();
                guessed = NONE;
            }
        }
        bits.put(clear + 1, width);
        bits.finish(code_size, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes what `Encoder::encode` wrote.
    fn decoded(data: &[u8], length: usize) -> Vec<u8> {
        let mut out = vec![0; length];
        let mut decoder = Decoder::new(u32::from(data[0]));
        let mut filled = 0;
        let mut rest = &data[1..];
        while rest[0] != 0 {
            let (block, after) = rest[1..].split_at(usize::from(rest[0]));
            filled = decoder.feed(block, &mut out, filled).ok().unwrap();
            rest = after;
        }
        assert_eq!(filled, length);
        out
    }

    fn noise(length: usize, colors: u32) -> Vec<u8> {
        let mut state = 7u32;
        (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                ((state >> 16) % colors) as u8
            })
            .collect()
    }

    #[test]
    fn indexes_come_back_at_every_code_size_and_length() {
        let mut encoder = Encoder::new();
        for bits in 1..=8u32 {
            for length in [1, 2, 3, 5, 100, 5000, 200_000] {
                let runs = vec![1u8; length];
                for indexes in [noise(length, 1 << bits), runs] {
                    let mut data = Vec::new();
                    encoder.encode(&indexes, bits, &mut data);
                    assert_eq!(decoded(&data, length), indexes, "{bits} bits, {length}");
                }
            }
        }
    }

    #[test]
    fn a_change_of_picture_starts_the_table_again() {
        let mut indexes = noise(60_000, 4);
        indexes.extend(noise(60_000, 256));
        indexes.extend((0..60_000u32).map(|index| (index / 700) as u8));
        let mut data = Vec::new();
        Encoder::new().encode(&indexes, 8, &mut data);
        assert_eq!(decoded(&data, indexes.len()), indexes);
    }

    #[test]
    fn either_index_is_written_where_both_show_the_same() {
        let picture = noise(40_000, 9);
        // Left for a while, drawn for a while, in rows of some length.
        let is_left = |at: usize| (at / 97) % 3 != 0;
        let mut data = Vec::new();
        Encoder::new().encode_either(&picture, is_left, 15, 4, &mut data);
        for (at, index) in decoded(&data, picture.len()).iter().enumerate() {
            assert!(
                *index == picture[at] || (is_left(at) && *index == 15),
                "{at}"
            );
        }
        // Runs, and pictures shorter than a string.
        for length in [1, 2, 3, 10, 5000, 300_000] {
            let picture = vec![3; length];
            let mut data = Vec::new();
            Encoder::new().encode_either(&picture, |at| at % 1000 > 500, 4, 3, &mut data);
            for (at, index) in decoded(&data, length).iter().enumerate() {
                assert!(*index == 3 || (at % 1000 > 500 && *index == 4), "{at}");
            }
        }
    }

    /// Costs between indexes that are gray levels, none past `most`.
    fn grays(most: u16) -> (Vec<u16>, Vec<Vec<u8>>) {
        let cost = |one: u16, other: u16| {
            let apart = one.abs_diff(other);
            if apart <= most { apart } else { NEVER }
        };
        let costs = (0..=255u16)
            .flat_map(|one| (0..=255u16).map(move |other| cost(one, other)))
            .collect();
        let near = (0..=255u8)
            .map(|one| {
                let mut near: Vec<u8> = (0..=255u8)
                    .filter(|other| u16::from(one.abs_diff(*other)) <= most)
                    .collect();
                near.sort_by_key(|other| one.abs_diff(*other));
                near
            })
            .collect();
        (costs, near)
    }

    #[test]
    fn a_searched_image_is_what_it_was_allowed_to_be_and_smaller() {
        for (most, colors) in [(0, 16), (3, 60), (20, 200)] {
            let indexes = noise(30_000, colors);
            // A third did not change, a third may be left at a cost.
            let leave: Vec<u16> = (0..indexes.len())
                .map(|at| [0, 7, NEVER][at / 50 % 3])
                .collect();
            let (costs, near) = grays(most);
            let choices = Choices {
                indexes: &indexes,
                leave: &leave,
                transparent: Some(255),
                costs: &costs,
                near: &near,
                worth: 5,
            };
            let mut encoder = Encoder::new();
            let (mut data, mut chosen, mut plain) = (Vec::new(), Vec::new(), Vec::new());
            Searcher::new().encode(&mut encoder, &choices, 8, &mut chosen, &mut data);
            encoder.encode(&indexes, 8, &mut plain);
            assert_eq!(decoded(&data, indexes.len()), chosen);
            for (at, index) in chosen.iter().enumerate() {
                assert_ne!(choices.cost(at, *index), NEVER, "{at}");
            }
            assert!(data.len() < plain.len(), "{} {}", data.len(), plain.len());
        }
    }

    #[test]
    fn a_code_past_the_table_is_refused() {
        // Three bits a code: clear (4), then 6, which nothing has added.
        let mut out = [0; 8];
        assert!(Decoder::new(2).feed(&[0b0011_0100], &mut out, 0).is_err());
    }
}
