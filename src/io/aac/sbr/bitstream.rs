//! Reading band replication's data (ISO/IEC 14496-3, 4.4.2.8 and
//! 4.5.2.8): the header, a single channel's or a pair's data (the time
//! grid, how each envelope and noise floor is coded, inverse filtering,
//! the envelopes and noise floors, the added sinusoids) and the
//! extensions after it, of which parametric stereo is the one there is.
//!
//! What a value read may index is checked against the table it indexes;
//! data the standard forbids is an error, and band replication is then
//! off until the next header, as the reference decoders do.

use std::sync::OnceLock;

use super::super::huffman::Table;
use super::bands::{Bands, MAX_HIGH, Spectrum};
use super::tables::*;
use super::{ChannelData, Element, FrameClass};
use crate::io::mp3::bits::BitReader;

/// A Huffman table and what is added to its symbols.
struct Book {
    table: Table,
    offset: i32,
}

impl Book {
    fn new(codes: &[(u32, u8, u16)], offset: i32) -> Book {
        Book {
            table: Table::build(codes, 9),
            offset,
        }
    }

    fn read(&self, reader: &mut BitReader<'_>) -> Result<i32, Malformed> {
        let symbol = self.table.read(reader).ok_or(Malformed)?;
        Ok(symbol as i32 + self.offset)
    }
}

/// The envelope and noise floor codes.
struct Books {
    env_1_5_time: Book,
    env_1_5_freq: Book,
    balance_1_5_time: Book,
    balance_1_5_freq: Book,
    env_3_0_time: Book,
    env_3_0_freq: Book,
    balance_3_0_time: Book,
    balance_3_0_freq: Book,
    noise_time: Book,
    noise_balance_time: Book,
}

fn books() -> &'static Books {
    static BOOKS: OnceLock<Books> = OnceLock::new();
    BOOKS.get_or_init(|| Books {
        env_1_5_time: Book::new(&SBR_ENV_1_5DB_TIME, SBR_ENV_1_5DB_TIME_OFFSET),
        env_1_5_freq: Book::new(&SBR_ENV_1_5DB_FREQ, SBR_ENV_1_5DB_FREQ_OFFSET),
        balance_1_5_time: Book::new(
            &SBR_ENV_BALANCE_1_5DB_TIME,
            SBR_ENV_BALANCE_1_5DB_TIME_OFFSET,
        ),
        balance_1_5_freq: Book::new(
            &SBR_ENV_BALANCE_1_5DB_FREQ,
            SBR_ENV_BALANCE_1_5DB_FREQ_OFFSET,
        ),
        env_3_0_time: Book::new(&SBR_ENV_3_0DB_TIME, SBR_ENV_3_0DB_TIME_OFFSET),
        env_3_0_freq: Book::new(&SBR_ENV_3_0DB_FREQ, SBR_ENV_3_0DB_FREQ_OFFSET),
        balance_3_0_time: Book::new(
            &SBR_ENV_BALANCE_3_0DB_TIME,
            SBR_ENV_BALANCE_3_0DB_TIME_OFFSET,
        ),
        balance_3_0_freq: Book::new(
            &SBR_ENV_BALANCE_3_0DB_FREQ,
            SBR_ENV_BALANCE_3_0DB_FREQ_OFFSET,
        ),
        noise_time: Book::new(&SBR_NOISE_3_0DB_TIME, SBR_NOISE_3_0DB_TIME_OFFSET),
        noise_balance_time: Book::new(
            &SBR_NOISE_BALANCE_3_0DB_TIME,
            SBR_NOISE_BALANCE_3_0DB_TIME_OFFSET,
        ),
    })
}

/// Data the standard does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

/// ceil(log2(n + 1)): the bits of a pointer into n envelopes.
const POINTER_BITS: [u32; 6] = [0, 1, 2, 2, 3, 3];

/// The time slots of a frame, a slot two QMF samples.
const SLOTS: i32 = 16;

/// The extension of band replication's data that is parametric stereo.
const EXTENSION_PS: u32 = 2;

impl Element {
    /// Reads a fill element's band replication payload: `bits` of it
    /// after the extension type, `crc` when it starts with a checksum.
    /// The reader is left past the payload whatever is read.
    #[inline(never)]
    pub fn read(&mut self, reader: &mut BitReader<'_>, bits: usize, crc: bool) {
        let start = reader.position();
        self.reset = false;
        self.kx[0] = self.kx[1];
        self.m[0] = self.m[1];
        self.pushed = true;
        if crc {
            reader.skip(10);
        }
        if reader.read_bool() {
            self.read_header(reader);
        }
        if self.reset {
            self.rebuild();
        }
        if self.start {
            self.ready = true;
            let end = start + bits;
            if self.read_data(reader, end).is_err() {
                self.turn_off();
            }
        }
        if reader.position() > start + bits {
            self.turn_off();
        }
        reader.set_position(start + bits);
    }

    fn read_header(&mut self, reader: &mut BitReader<'_>) {
        self.start = true;
        self.ready = false;
        let header = &mut self.header;
        header.amp_res = reader.read_bool();
        let old = header.spectrum;
        let mut spectrum = Spectrum {
            start: reader.read(4) as u8,
            stop: reader.read(4) as u8,
            crossover: reader.read(3) as u8,
            scale: 2,
            alter: 1,
            noise_bands: 2,
        };
        reader.skip(2);
        let extra_1 = reader.read_bool();
        let extra_2 = reader.read_bool();
        if extra_1 {
            spectrum.scale = reader.read(2) as u8;
            spectrum.alter = reader.read(1) as u8;
            spectrum.noise_bands = reader.read(2) as u8;
        }
        header.spectrum = spectrum;
        if spectrum != old || self.stale {
            self.reset = true;
            self.stale = false;
        }
        let old_limiter = header.limiter_bands;
        if extra_2 {
            header.limiter_bands = reader.read(2) as u8;
            header.limiter_gains = reader.read(2) as u8;
            header.interpolate = reader.read_bool();
            header.smoothing = reader.read_bool();
        } else {
            header.limiter_bands = 2;
            header.limiter_gains = 2;
            header.interpolate = true;
            header.smoothing = true;
        }
        if header.limiter_bands != old_limiter && !self.reset {
            let limiter_bands = header.limiter_bands;
            if let Some(bands) = self.bands.as_mut() {
                bands.make_limiter(limiter_bands);
            }
        }
    }

    /// The tables a new header's spectrum makes, or band replication
    /// off when it makes none.
    fn rebuild(&mut self) {
        match Bands::new(self.rate, &self.header.spectrum, self.header.limiter_bands) {
            Ok(bands) => {
                self.kx[1] = bands.kx;
                self.m[1] = bands.m;
                self.bands = Some(bands);
                for data in self.data.iter_mut() {
                    data.noise_index = 0;
                }
            }
            Err(_) => self.turn_off(),
        }
    }

    fn read_data(&mut self, reader: &mut BitReader<'_>, end: usize) -> Result<(), Malformed> {
        let Some(bands) = self.bands.as_ref() else {
            return Err(Malformed);
        };
        let amp_res = self.header.amp_res;
        let [first, second] = &mut self.data;
        if self.pair {
            if reader.read_bool() {
                reader.skip(8);
            }
            self.coupling = reader.read_bool();
            if self.coupling {
                first.read_grid(reader, amp_res)?;
                second.copy_grid(first);
                first.read_deltas(reader);
                second.read_deltas(reader);
                first.read_inverse(reader, bands);
                second.invf[1] = second.invf[0];
                second.invf[0] = first.invf[0];
                first.read_envelope(reader, bands, false)?;
                first.read_noise(reader, bands, false)?;
                second.read_envelope(reader, bands, true)?;
                second.read_noise(reader, bands, true)?;
            } else {
                first.read_grid(reader, amp_res)?;
                second.read_grid(reader, amp_res)?;
                first.read_deltas(reader);
                second.read_deltas(reader);
                first.read_inverse(reader, bands);
                second.read_inverse(reader, bands);
                first.read_envelope(reader, bands, false)?;
                second.read_envelope(reader, bands, false)?;
                first.read_noise(reader, bands, false)?;
                second.read_noise(reader, bands, false)?;
            }
            first.read_harmonics(reader, bands);
            second.read_harmonics(reader, bands);
        } else {
            if reader.read_bool() {
                reader.skip(4);
            }
            first.read_grid(reader, amp_res)?;
            first.read_deltas(reader);
            first.read_inverse(reader, bands);
            first.read_envelope(reader, bands, false)?;
            first.read_noise(reader, bands, false)?;
            first.read_harmonics(reader, bands);
        }
        if reader.read_bool() {
            let mut size = reader.read(4) as usize;
            if size == 15 {
                size += reader.read(8) as usize;
            }
            let mut left = (size * 8) as isize;
            let limit = end.saturating_sub(reader.position()) as isize;
            if left > limit {
                return Err(Malformed);
            }
            while left > 7 {
                left -= 2;
                let id = reader.read(2);
                let parametric = self.ps.as_mut().filter(|_| id == EXTENSION_PS);
                if let Some(ps) = parametric {
                    let available = left.max(0) as usize;
                    let used = ps.read(reader, available);
                    self.found_ps = true;
                    left -= used as isize;
                } else {
                    reader.skip(left.max(0) as usize);
                    left = 0;
                }
            }
            if left > 0 {
                reader.skip(left as usize);
            }
        }
        Ok(())
    }
}

impl ChannelData {
    /// The time grid (4.5.2.8, sbr_grid).
    fn read_grid(
        &mut self,
        reader: &mut BitReader<'_>,
        header_amp_res: bool,
    ) -> Result<(), Malformed> {
        let old_count = self.num_env;
        self.freq_res[0] = self.freq_res[old_count];
        self.amp_res = header_amp_res;
        self.t_env_old = self.t_env[old_count];
        let class = FrameClass::from_bits(reader.read(2));
        let mut trail = SLOTS;
        let mut pointer = 0usize;
        let mut borders = [0i32; 9];
        let count;
        match class {
            FrameClass::FixFix => {
                count = 1usize << reader.read(2);
                if count > 5 {
                    return Err(Malformed);
                }
                if count == 1 {
                    self.amp_res = false;
                }
                borders[count] = trail;
                let step = (trail + (count as i32 >> 1)) / count as i32;
                for index in 0..count - 1 {
                    borders[index + 1] = borders[index] + step;
                }
                let resolution = reader.read_bool();
                for slot in self.freq_res.iter_mut().skip(1).take(count) {
                    *slot = resolution;
                }
            }
            FrameClass::FixVar => {
                trail += reader.read(2) as i32;
                let relative = reader.read(2) as usize;
                count = relative + 1;
                borders[count] = trail;
                for index in 0..relative {
                    borders[count - 1 - index] =
                        borders[count - index] - 2 * reader.read(2) as i32 - 2;
                }
                pointer = reader.read(POINTER_BITS[count]) as usize;
                for index in 0..count {
                    self.freq_res[count - index] = reader.read_bool();
                }
            }
            FrameClass::VarFix => {
                borders[0] = reader.read(2) as i32;
                let relative = reader.read(2) as usize;
                count = relative + 1;
                borders[count] = trail;
                for index in 0..relative {
                    borders[index + 1] = borders[index] + 2 * reader.read(2) as i32 + 2;
                }
                pointer = reader.read(POINTER_BITS[count]) as usize;
                for slot in self.freq_res.iter_mut().skip(1).take(count) {
                    *slot = reader.read_bool();
                }
            }
            FrameClass::VarVar => {
                borders[0] = reader.read(2) as i32;
                trail += reader.read(2) as i32;
                let lead = reader.read(2) as usize;
                let relative = reader.read(2) as usize;
                count = lead + relative + 1;
                if count > 5 {
                    return Err(Malformed);
                }
                borders[count] = trail;
                for index in 0..lead {
                    borders[index + 1] = borders[index] + 2 * reader.read(2) as i32 + 2;
                }
                for index in 0..relative {
                    borders[count - 1 - index] =
                        borders[count - index] - 2 * reader.read(2) as i32 - 2;
                }
                pointer = reader.read(POINTER_BITS[count]) as usize;
                for slot in self.freq_res.iter_mut().skip(1).take(count) {
                    *slot = reader.read_bool();
                }
            }
        }
        self.num_env = count;
        self.class = class;
        if pointer > count + 1 {
            return Err(Malformed);
        }
        for index in 1..=count {
            if borders[index - 1] >= borders[index] || borders[index - 1] < 0 {
                return Err(Malformed);
            }
        }
        for (target, border) in self.t_env.iter_mut().zip(borders) {
            *target = border as usize;
        }
        self.num_noise = if count > 1 { 2 } else { 1 };
        self.t_q[0] = self.t_env[0];
        self.t_q[self.num_noise] = self.t_env[count];
        if self.num_noise > 1 {
            let index = match class {
                FrameClass::FixFix => count >> 1,
                FrameClass::FixVar | FrameClass::VarVar => {
                    count - (pointer.saturating_sub(1)).max(1)
                }
                FrameClass::VarFix => match pointer {
                    0 => 1,
                    1 => count - 1,
                    _ => pointer - 1,
                },
            };
            self.t_q[1] = self.t_env[index.min(count)];
        }
        self.e_a[0] = if self.e_a[1] != old_count as i32 {
            -1
        } else {
            0
        };
        self.e_a[1] = -1;
        let variable_end = matches!(class, FrameClass::FixVar | FrameClass::VarVar);
        if variable_end && pointer > 0 {
            self.e_a[1] = (count + 1 - pointer) as i32;
        } else if class == FrameClass::VarFix && pointer > 1 {
            self.e_a[1] = pointer as i32 - 1;
        }
        Ok(())
    }

    /// The second channel of a coupled pair takes the first's grid.
    fn copy_grid(&mut self, from: &ChannelData) {
        self.freq_res[0] = self.freq_res[self.num_env];
        self.t_env_old = self.t_env[self.num_env];
        self.e_a[0] = if self.e_a[1] != self.num_env as i32 {
            -1
        } else {
            0
        };
        self.freq_res[1..].copy_from_slice(&from.freq_res[1..]);
        self.t_env = from.t_env;
        self.t_q = from.t_q;
        self.num_env = from.num_env;
        self.amp_res = from.amp_res;
        self.num_noise = from.num_noise;
        self.class = from.class;
        self.e_a[1] = from.e_a[1];
    }

    /// Whether each envelope and noise floor is coded across time or
    /// across frequency.
    fn read_deltas(&mut self, reader: &mut BitReader<'_>) {
        for slot in self.df_env.iter_mut().take(self.num_env) {
            *slot = reader.read_bool();
        }
        for slot in self.df_noise.iter_mut().take(self.num_noise) {
            *slot = reader.read_bool();
        }
    }

    fn read_inverse(&mut self, reader: &mut BitReader<'_>, bands: &Bands) {
        self.invf[1] = self.invf[0];
        for slot in self.invf[0].iter_mut().take(bands.noise_count()) {
            *slot = reader.read(2) as u8;
        }
    }

    /// The envelopes; `balance` for the second channel of a coupled
    /// pair, whose values are the balance between the two.
    fn read_envelope(
        &mut self,
        reader: &mut BitReader<'_>,
        bands: &Bands,
        balance: bool,
    ) -> Result<(), Malformed> {
        let books = books();
        let delta = if balance { 2 } else { 1 };
        let (bits, time, freq) = match (balance, self.amp_res) {
            (true, true) => (5, &books.balance_3_0_time, &books.balance_3_0_freq),
            (true, false) => (6, &books.balance_1_5_time, &books.balance_1_5_freq),
            (false, true) => (6, &books.env_3_0_time, &books.env_3_0_freq),
            (false, false) => (7, &books.env_1_5_time, &books.env_1_5_freq),
        };
        let odd = bands.count(true) & 1;
        for envelope in 0..self.num_env {
            let resolution = self.freq_res[envelope + 1];
            let count = bands.count(resolution).min(MAX_HIGH);
            let (before, after) = self.env_q.split_at_mut(envelope + 1);
            let previous = &before[envelope];
            let current = &mut after[0];
            if self.df_env[envelope] {
                let previous_resolution = self.freq_res[envelope];
                for (band, slot) in current.iter_mut().enumerate().take(count) {
                    let source = if resolution == previous_resolution {
                        band
                    } else if resolution {
                        (band + odd) >> 1
                    } else if band == 0 {
                        0
                    } else {
                        2 * band - odd
                    };
                    let value = previous[source.min(MAX_HIGH - 1)] + delta * time.read(reader)?;
                    if !(0..=127).contains(&value) {
                        return Err(Malformed);
                    }
                    *slot = value;
                }
            } else {
                current[0] = delta * reader.read(bits) as i32;
                for band in 1..count {
                    let value = current[band - 1] + delta * freq.read(reader)?;
                    if !(0..=127).contains(&value) {
                        return Err(Malformed);
                    }
                    current[band] = value;
                }
            }
        }
        self.env_q[0] = self.env_q[self.num_env];
        Ok(())
    }

    fn read_noise(
        &mut self,
        reader: &mut BitReader<'_>,
        bands: &Bands,
        balance: bool,
    ) -> Result<(), Malformed> {
        let books = books();
        let delta = if balance { 2 } else { 1 };
        let (time, freq) = if balance {
            (&books.noise_balance_time, &books.balance_3_0_freq)
        } else {
            (&books.noise_time, &books.env_3_0_freq)
        };
        let count = bands.noise_count();
        for floor in 0..self.num_noise {
            let (before, after) = self.noise_q.split_at_mut(floor + 1);
            let previous = &before[floor];
            let current = &mut after[0];
            if self.df_noise[floor] {
                for band in 0..count {
                    let value = previous[band] + delta * time.read(reader)?;
                    if !(0..=30).contains(&value) {
                        return Err(Malformed);
                    }
                    current[band] = value;
                }
            } else {
                current[0] = delta * reader.read(5) as i32;
                for band in 1..count {
                    let value = current[band - 1] + delta * freq.read(reader)?;
                    if !(0..=30).contains(&value) {
                        return Err(Malformed);
                    }
                    current[band] = value;
                }
            }
        }
        self.noise_q[0] = self.noise_q[self.num_noise];
        Ok(())
    }

    fn read_harmonics(&mut self, reader: &mut BitReader<'_>, bands: &Bands) {
        self.add_harmonic_flag = reader.read_bool();
        if self.add_harmonic_flag {
            for slot in self.add_harmonic.iter_mut().take(bands.count(true)) {
                *slot = reader.read_bool();
            }
        }
    }
}
