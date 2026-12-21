//! Parametric stereo (ISO/IEC 14496-3 subpart 8, 8.6.4): HE-AAC v2's
//! second channel, made from the one the core codes and a few
//! parameters a band: the intensity difference (IID), the coherence
//! (ICC) and, outside the baseline profile, the phase differences
//! (IPD, OPD). Its data rides in band replication's extension; each
//! frame works on band replication's QMF samples before synthesis:
//!
//! 1. the hybrid filterbank splits the lowest QMF bands further (to 71
//!    bands in the 20-band configuration, 91 in the 34);
//! 2. the decorrelator makes a second signal from the first: delayed,
//!    through three all-pass links, with transients softened;
//! 3. the stereo mix turns the two into left and right by each
//!    parameter band's matrix, interpolated across its envelope;
//! 4. the hybrid bands are joined again.
//!
//! The order of operations and the tables follow FFmpeg's decoder,
//! which the output is held to (its hybrid filter reads the six slots
//! band replication holds ahead rather than delaying).

use std::f64::consts::{PI, SQRT_2};
use std::sync::OnceLock;

use super::huffman::Table;
use super::sbr::Planes;
use super::sbr::tables::*;
use crate::io::mp3::bits::BitReader;

type Complex = [f32; 2];

/// The most envelopes a frame has, one made up included.
const MAX_ENVELOPES: usize = 5;
/// The most parameter bands.
const MAX_PARAMETERS: usize = 34;
/// The most hybrid bands.
const MAX_BANDS: usize = 91;
/// The most all-pass bands.
const MAX_ALLPASS: usize = 50;
/// The QMF slots of a frame.
const SLOTS: usize = 32;
/// The longest delay, in slots.
const MAX_DELAY: usize = 14;
/// The all-pass links and their longest delay.
const LINKS: usize = 3;
const MAX_LINK_DELAY: usize = 5;

/// What each configuration has: 20 parameter bands, or 34.
const PARAMETER_BANDS: [usize; 2] = [20, 34];
const PHASE_BANDS: [usize; 2] = [11, 17];
const HYBRID_BANDS: [usize; 2] = [71, 91];
const DECAY_CUTOFF: [i32; 2] = [10, 32];
const ALLPASS_BANDS: [usize; 2] = [30, 50];
const SHORT_DELAY_BAND: [usize; 2] = [42, 62];

/// Parameter bands for each IID and ICC mode (table 8.29).
const PARAMETER_COUNTS: [usize; 6] = [10, 20, 34, 10, 20, 34];
const PHASE_COUNTS: [usize; 6] = [5, 11, 17, 5, 11, 17];

/// The envelopes each frame class and code has.
const ENVELOPE_COUNTS: [[usize; 4]; 2] = [[0, 1, 2, 4], [1, 2, 3, 4]];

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

/// The tables parametric stereo computes once.
struct Tables {
    iid_freq: Book,
    iid_time: Book,
    iid_fine_freq: Book,
    iid_fine_time: Book,
    icc_freq: Book,
    icc_time: Book,
    ipd_freq: Book,
    ipd_time: Book,
    opd_freq: Book,
    opd_time: Book,
    /// Smoothed phases of three successive phase indices.
    phase_real: Vec<f32>,
    phase_imaginary: Vec<f32>,
    /// The mixing matrices by IID and ICC: method A and method B.
    mix_a: Vec<[[f32; 4]; 8]>,
    mix_b: Vec<[[f32; 4]; 8]>,
    /// The hybrid filters.
    filter_8: Vec<[Complex; 8]>,
    filter_12: Vec<[Complex; 8]>,
    filter_8_second: Vec<[Complex; 8]>,
    filter_4: Vec<[Complex; 8]>,
    /// The all-pass links' fractional delays and the decorrelator's
    /// phase, by configuration and band.
    link_phase: [Vec<[Complex; LINKS]>; 2],
    band_phase: [Vec<Complex>; 2],
}

/// The hybrid filters of a prototype: `bands` complex modulations.
fn modulate(prototype: &[f32; 7], bands: usize) -> Vec<[Complex; 8]> {
    (0..bands)
        .map(|band| {
            let mut filter = [[0.0f32; 2]; 8];
            for (tap, slot) in filter.iter_mut().take(7).enumerate() {
                let angle = 2.0 * PI * (band as f64 + 0.5) * (tap as f64 - 6.0) / bands as f64;
                let weight = f64::from(prototype[tap]);
                *slot = [
                    (weight * angle.cos()) as f32,
                    (weight * -angle.sin()) as f32,
                ];
            }
            filter
        })
        .collect()
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
        let phase_sin: [f32; 8] = [0.0, HALF, 1.0, HALF, 0.0, -HALF, -1.0, -HALF];
        let phase_cos: [f32; 8] = [1.0, HALF, 0.0, -HALF, -1.0, -HALF, 0.0, HALF];
        let mut phase_real = vec![0.0f32; 512];
        let mut phase_imaginary = vec![0.0f32; 512];
        for first in 0..8 {
            for second in 0..8 {
                for third in 0..8 {
                    let real = 0.25 * phase_cos[first] + 0.5 * phase_cos[second] + phase_cos[third];
                    let imaginary =
                        0.25 * phase_sin[first] + 0.5 * phase_sin[second] + phase_sin[third];
                    let magnitude = (1.0 / f64::from(imaginary).hypot(f64::from(real))) as f32;
                    let index = first * 64 + second * 8 + third;
                    phase_real[index] = real * magnitude;
                    phase_imaginary[index] = imaginary * magnitude;
                }
            }
        }
        let mut mix_a = vec![[[0.0f32; 4]; 8]; IID_DEQUANT.len()];
        let mut mix_b = vec![[[0.0f32; 4]; 8]; IID_DEQUANT.len()];
        for (iid, c) in IID_DEQUANT.iter().enumerate() {
            let c = *c;
            let c1 = std::f32::consts::SQRT_2 / (1.0 + c * c).sqrt();
            let c2 = c * c1;
            for icc in 0..8 {
                let alpha = 0.5 * ICC_ACOS[icc];
                let beta = alpha * (c1 - c2) * HALF;
                mix_a[iid][icc] = [
                    c2 * (beta + alpha).cos(),
                    c1 * (beta - alpha).cos(),
                    c2 * (beta + alpha).sin(),
                    c1 * (beta - alpha).sin(),
                ];
                let rho = ICC_DEQUANT[icc].max(0.05);
                let mut alpha = 0.5 * (2.0 * c * rho).atan2(c * c - 1.0);
                let mu = c + 1.0 / c;
                let mu = (1.0 + (4.0 * rho * rho - 4.0) / (mu * mu)).sqrt();
                let gamma = ((1.0 - mu) / (1.0 + mu)).sqrt().atan();
                if alpha < 0.0 {
                    alpha = (f64::from(alpha) + PI / 2.0) as f32;
                }
                let (alpha_c, alpha_s) = (f64::from(alpha.cos()), f64::from(alpha.sin()));
                let (gamma_c, gamma_s) = (f64::from(gamma.cos()), f64::from(gamma.sin()));
                mix_b[iid][icc] = [
                    (SQRT_2 * alpha_c * gamma_c) as f32,
                    (SQRT_2 * alpha_s * gamma_c) as f32,
                    (-SQRT_2 * alpha_s * gamma_s) as f32,
                    (SQRT_2 * alpha_c * gamma_s) as f32,
                ];
            }
        }
        const LINK_DELAYS: [f32; LINKS] = [0.43, 0.75, 0.347];
        const PHASE_DELAY: f32 = 0.39;
        let phases = |count: usize, centre: &dyn Fn(usize) -> f64| {
            let mut links = Vec::with_capacity(count);
            let mut bands = Vec::with_capacity(count);
            for band in 0..count {
                let centre = centre(band);
                let mut link = [[0.0f32; 2]; LINKS];
                for (slot, delay) in link.iter_mut().zip(LINK_DELAYS) {
                    let angle = -PI * f64::from(delay) * centre;
                    *slot = [angle.cos() as f32, angle.sin() as f32];
                }
                links.push(link);
                let angle = -PI * f64::from(PHASE_DELAY) * centre;
                bands.push([angle.cos() as f32, angle.sin() as f32]);
            }
            (links, bands)
        };
        let centre_20 = |band: usize| match CENTRE_20.get(band) {
            Some(centre) => f64::from(*centre) * 0.125,
            None => f64::from(band as f32 - 6.5),
        };
        let centre_34 = |band: usize| match CENTRE_34.get(band) {
            Some(centre) => f64::from(*centre) / 24.0,
            None => f64::from(band as f32 - 26.5),
        };
        let (links_20, bands_20) = phases(ALLPASS_BANDS[0], &centre_20);
        let (links_34, bands_34) = phases(ALLPASS_BANDS[1], &centre_34);
        Tables {
            iid_freq: Book::new(&PS_IID_FREQ, PS_IID_FREQ_OFFSET),
            iid_time: Book::new(&PS_IID_TIME, PS_IID_TIME_OFFSET),
            iid_fine_freq: Book::new(&PS_IID_FINE_FREQ, PS_IID_FINE_FREQ_OFFSET),
            iid_fine_time: Book::new(&PS_IID_FINE_TIME, PS_IID_FINE_TIME_OFFSET),
            icc_freq: Book::new(&PS_ICC_FREQ, PS_ICC_FREQ_OFFSET),
            icc_time: Book::new(&PS_ICC_TIME, PS_ICC_TIME_OFFSET),
            ipd_freq: Book::new(&PS_IPD_FREQ, PS_IPD_FREQ_OFFSET),
            ipd_time: Book::new(&PS_IPD_TIME, PS_IPD_TIME_OFFSET),
            opd_freq: Book::new(&PS_OPD_FREQ, PS_OPD_FREQ_OFFSET),
            opd_time: Book::new(&PS_OPD_TIME, PS_OPD_TIME_OFFSET),
            phase_real,
            phase_imaginary,
            mix_a,
            mix_b,
            filter_8: modulate(&PROTO_8, 8),
            filter_12: modulate(&PROTO_12, 12),
            filter_8_second: modulate(&PROTO_8_SECOND, 8),
            filter_4: modulate(&PROTO_4, 4),
            link_phase: [links_20, links_34],
            band_phase: [bands_20, bands_34],
        }
    })
}

/// Data the standard does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Malformed;

/// Which parameter a run of values is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parameter {
    Iid,
    Icc,
    Ipd,
    Opd,
}

type Values = [[i8; MAX_PARAMETERS]; MAX_ENVELOPES];
type Matrix = [[[f32; MAX_PARAMETERS]; MAX_ENVELOPES + 1]; 2];

/// Parametric stereo's data and state for one channel.
pub struct Ps {
    started: bool,
    enable_iid: bool,
    iid_fine: bool,
    iid_count: usize,
    phase_count: usize,
    enable_icc: bool,
    icc_mode: u8,
    icc_count: usize,
    enable_ext: bool,
    num_env_old: usize,
    num_env: usize,
    enable_phase: bool,
    borders: [i32; MAX_ENVELOPES + 1],
    iid: Values,
    icc: Values,
    ipd: Values,
    opd: Values,
    is34: bool,
    is34_old: bool,
    /// The hybrid filters' history: six slots of each of the low bands.
    history: [[Complex; 44]; 5],
    delay: Box<[[Complex; SLOTS + MAX_DELAY]; MAX_BANDS]>,
    link_delay: Box<[[[Complex; SLOTS + MAX_LINK_DELAY]; LINKS]; MAX_ALLPASS]>,
    peak_decay: [f32; MAX_PARAMETERS],
    power_smooth: [f32; MAX_PARAMETERS],
    peak_difference_smooth: [f32; MAX_PARAMETERS],
    h11: Matrix,
    h12: Matrix,
    h21: Matrix,
    h22: Matrix,
    left: Box<[[Complex; SLOTS]; MAX_BANDS]>,
    right: Box<[[Complex; SLOTS]; MAX_BANDS]>,
    opd_history: [i8; MAX_PARAMETERS],
    ipd_history: [i8; MAX_PARAMETERS],
}

impl Default for Ps {
    fn default() -> Ps {
        Ps::new()
    }
}

impl Ps {
    pub fn new() -> Ps {
        tables();
        Ps {
            started: false,
            enable_iid: false,
            iid_fine: false,
            iid_count: 0,
            phase_count: 0,
            enable_icc: false,
            icc_mode: 0,
            icc_count: 0,
            enable_ext: false,
            num_env_old: 0,
            num_env: 0,
            enable_phase: false,
            borders: [0; MAX_ENVELOPES + 1],
            iid: [[0; MAX_PARAMETERS]; MAX_ENVELOPES],
            icc: [[0; MAX_PARAMETERS]; MAX_ENVELOPES],
            ipd: [[0; MAX_PARAMETERS]; MAX_ENVELOPES],
            opd: [[0; MAX_PARAMETERS]; MAX_ENVELOPES],
            is34: false,
            is34_old: false,
            history: [[[0.0; 2]; 44]; 5],
            delay: Box::new([[[0.0; 2]; SLOTS + MAX_DELAY]; MAX_BANDS]),
            link_delay: Box::new([[[[0.0; 2]; SLOTS + MAX_LINK_DELAY]; LINKS]; MAX_ALLPASS]),
            peak_decay: [0.0; MAX_PARAMETERS],
            power_smooth: [0.0; MAX_PARAMETERS],
            peak_difference_smooth: [0.0; MAX_PARAMETERS],
            h11: [[[0.0; MAX_PARAMETERS]; MAX_ENVELOPES + 1]; 2],
            h12: [[[0.0; MAX_PARAMETERS]; MAX_ENVELOPES + 1]; 2],
            h21: [[[0.0; MAX_PARAMETERS]; MAX_ENVELOPES + 1]; 2],
            h22: [[[0.0; MAX_PARAMETERS]; MAX_ENVELOPES + 1]; 2],
            left: Box::new([[[0.0; 2]; SLOTS]; MAX_BANDS]),
            right: Box::new([[[0.0; 2]; SLOTS]; MAX_BANDS]),
            opd_history: [0; MAX_PARAMETERS],
            ipd_history: [0; MAX_PARAMETERS],
        }
    }

    /// Forgets the signal carried from frame to frame, for after a seek;
    /// what the last header said is kept.
    pub fn reset(&mut self) {
        let kept = Ps {
            started: self.started,
            enable_iid: self.enable_iid,
            iid_fine: self.iid_fine,
            iid_count: self.iid_count,
            phase_count: self.phase_count,
            enable_icc: self.enable_icc,
            icc_mode: self.icc_mode,
            icc_count: self.icc_count,
            enable_ext: self.enable_ext,
            is34: self.is34,
            is34_old: self.is34,
            ..Ps::new()
        };
        *self = kept;
    }

    /// Whether a header has been read: the data can be applied.
    pub fn started(&self) -> bool {
        self.started
    }

    /// Reads parametric stereo's data (8.4.1, ps_data), of at most
    /// `available` bits; the bits taken. Data that is not sound takes
    /// them all and stops the stereo until the next header.
    pub fn read(&mut self, reader: &mut BitReader<'_>, available: usize) -> usize {
        let start = reader.position();
        let read = self.read_data(reader);
        let used = reader.position().saturating_sub(start);
        if read.is_ok() && used <= available {
            return used;
        }
        self.started = false;
        reader.set_position(start + available);
        self.iid = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        self.icc = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        self.ipd = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        self.opd = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        available
    }

    fn read_data(&mut self, reader: &mut BitReader<'_>) -> Result<(), Malformed> {
        let tables = tables();
        let header = reader.read_bool();
        if header {
            self.enable_iid = reader.read_bool();
            if self.enable_iid {
                let mode = reader.read(3) as usize;
                if mode > 5 {
                    return Err(Malformed);
                }
                self.iid_count = PARAMETER_COUNTS[mode];
                self.iid_fine = mode > 2;
                self.phase_count = PHASE_COUNTS[mode];
            }
            self.enable_icc = reader.read_bool();
            if self.enable_icc {
                let mode = reader.read(3) as usize;
                if mode > 5 {
                    return Err(Malformed);
                }
                self.icc_mode = mode as u8;
                self.icc_count = PARAMETER_COUNTS[mode];
            }
            self.enable_ext = reader.read_bool();
        }
        let frame_class = usize::from(reader.read_bool());
        self.num_env_old = self.num_env;
        self.num_env = ENVELOPE_COUNTS[frame_class][reader.read(2) as usize];
        self.borders[0] = -1;
        if frame_class == 1 {
            for envelope in 1..=self.num_env {
                self.borders[envelope] = reader.read(5) as i32;
                if self.borders[envelope] < self.borders[envelope - 1] {
                    return Err(Malformed);
                }
            }
        } else {
            let shift = match self.num_env {
                1 => 0,
                2 | 3 => 1,
                _ => 2,
            };
            for envelope in 1..=self.num_env {
                self.borders[envelope] = ((envelope as i32 * SLOTS as i32) >> shift) - 1;
            }
        }
        if self.enable_iid {
            for envelope in 0..self.num_env {
                let time = reader.read_bool();
                let book = match (time, self.iid_fine) {
                    (false, false) => &tables.iid_freq,
                    (false, true) => &tables.iid_fine_freq,
                    (true, false) => &tables.iid_time,
                    (true, true) => &tables.iid_fine_time,
                };
                self.read_values(reader, Parameter::Iid, book, envelope, time)?;
            }
        } else {
            self.iid = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        }
        if self.enable_icc {
            for envelope in 0..self.num_env {
                let time = reader.read_bool();
                let book = if time {
                    &tables.icc_time
                } else {
                    &tables.icc_freq
                };
                self.read_values(reader, Parameter::Icc, book, envelope, time)?;
            }
        } else {
            self.icc = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        }
        if self.enable_ext {
            let mut count = reader.read(4) as i64;
            if count == 15 {
                count += i64::from(reader.read(8));
            }
            count *= 8;
            while count > 7 {
                let id = reader.read(2);
                count -= 2 + self.read_extension(reader, id)? as i64;
            }
            if count < 0 {
                return Err(Malformed);
            }
            reader.skip(count as usize);
        }
        let last = *self.borders.get(self.num_env).unwrap_or(&0);
        if self.num_env == 0 || last < SLOTS as i32 - 1 {
            // An envelope made up to reach the frame's end, with the
            // values of the one before.
            let source = if self.num_env > 0 {
                Some(self.num_env - 1)
            } else {
                self.num_env_old.checked_sub(1)
            };
            let target = self.num_env;
            if let Some(source) = source.filter(|source| *source != target) {
                if self.enable_iid {
                    self.iid[target] = self.iid[source];
                }
                if self.enable_icc {
                    self.icc[target] = self.icc[source];
                }
                if self.enable_phase {
                    self.ipd[target] = self.ipd[source];
                    self.opd[target] = self.opd[source];
                }
            }
            let limit = if self.iid_fine { 15 } else { 7 };
            let count = self.iid_count.min(MAX_PARAMETERS);
            if self.enable_iid
                && self.iid[target][..count]
                    .iter()
                    .any(|value| i32::from(*value).abs() > limit)
            {
                return Err(Malformed);
            }
            if self.enable_icc
                && self.icc[target][..count]
                    .iter()
                    .any(|value| !(0..=7).contains(value))
            {
                return Err(Malformed);
            }
            self.num_env += 1;
            self.borders[self.num_env] = SLOTS as i32 - 1;
        }
        self.is34_old = self.is34;
        if self.enable_iid || self.enable_icc {
            self.is34 = (self.enable_iid && self.iid_count == 34)
                || (self.enable_icc && self.icc_count == 34);
        }
        if !self.enable_phase {
            self.ipd = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
            self.opd = [[0; MAX_PARAMETERS]; MAX_ENVELOPES];
        }
        if header {
            self.started = true;
        }
        Ok(())
    }

    /// The extension's phase data (8.4.1, ps_extension); the bits taken.
    fn read_extension(&mut self, reader: &mut BitReader<'_>, id: u32) -> Result<usize, Malformed> {
        if id != 0 {
            return Ok(0);
        }
        let tables = tables();
        let start = reader.position();
        self.enable_phase = reader.read_bool();
        if self.enable_phase {
            for envelope in 0..self.num_env {
                let time = reader.read_bool();
                let book = if time {
                    &tables.ipd_time
                } else {
                    &tables.ipd_freq
                };
                self.read_values(reader, Parameter::Ipd, book, envelope, time)?;
                let time = reader.read_bool();
                let book = if time {
                    &tables.opd_time
                } else {
                    &tables.opd_freq
                };
                self.read_values(reader, Parameter::Opd, book, envelope, time)?;
            }
        }
        reader.skip(1);
        Ok(reader.position() - start)
    }

    /// One envelope's values of a parameter, coded across frequency or
    /// across time.
    fn read_values(
        &mut self,
        reader: &mut BitReader<'_>,
        parameter: Parameter,
        book: &Book,
        envelope: usize,
        time: bool,
    ) -> Result<(), Malformed> {
        let (count, fine) = match parameter {
            Parameter::Iid => (self.iid_count, self.iid_fine),
            Parameter::Icc => (self.icc_count, false),
            Parameter::Ipd | Parameter::Opd => (self.phase_count, false),
        };
        let count = count.min(MAX_PARAMETERS);
        let previous_envelope = if envelope > 0 {
            envelope - 1
        } else {
            self.num_env_old.saturating_sub(1)
        };
        let values = match parameter {
            Parameter::Iid => &mut self.iid,
            Parameter::Icc => &mut self.icc,
            Parameter::Ipd => &mut self.ipd,
            Parameter::Opd => &mut self.opd,
        };
        let previous = values[previous_envelope.min(MAX_ENVELOPES - 1)];
        let mut value = 0i32;
        for band in 0..count {
            let code = book.read(reader)?;
            value = if time {
                i32::from(previous[band]) + code
            } else {
                value + code
            };
            match parameter {
                Parameter::Iid => {
                    let limit = if fine { 15 } else { 7 };
                    if value.abs() > limit {
                        return Err(Malformed);
                    }
                }
                Parameter::Icc => {
                    if !(0..=7).contains(&value) {
                        return Err(Malformed);
                    }
                }
                Parameter::Ipd | Parameter::Opd => value &= 7,
            }
            values[envelope.min(MAX_ENVELOPES - 1)][band] = value as i8;
        }
        Ok(())
    }

    /// Makes `right` from `left` (both band replication's QMF samples of
    /// one frame) and mixes the two; `top` the band past band
    /// replication's highest.
    pub fn apply(&mut self, left: &mut Planes, right: &mut Planes, top: usize) {
        let is34 = usize::from(self.is34);
        let bands = HYBRID_BANDS[is34];
        let top = (top + bands).saturating_sub(64).min(bands);
        for row in self.delay.iter_mut().take(bands).skip(top) {
            row.fill([0.0; 2]);
        }
        if top < ALLPASS_BANDS[is34] {
            for band in self
                .link_delay
                .iter_mut()
                .take(ALLPASS_BANDS[is34])
                .skip(top)
            {
                for link in band.iter_mut() {
                    link.fill([0.0; 2]);
                }
            }
        }
        self.analyse(left, is34 == 1);
        self.decorrelate(is34 == 1);
        self.mix(is34 == 1);
        synthesise(left, &self.left, is34 == 1);
        synthesise(right, &self.right, is34 == 1);
    }

    /// The hybrid analysis (8.6.4.3): the lowest QMF bands split, the
    /// rest taken as they are.
    fn analyse(&mut self, planes: &Planes, is34: bool) {
        let tables = tables();
        let [real, imaginary] = planes;
        for (band, history) in self.history.iter_mut().enumerate() {
            for slot in 0..38 {
                history[slot + 6] = [real[slot][band], imaginary[slot][band]];
            }
        }
        let out = &mut self.left;
        if is34 {
            hybrid_complex(&self.history[0], &tables.filter_12, &mut out[..], 0);
            hybrid_complex(&self.history[1], &tables.filter_8_second, &mut out[..], 12);
            hybrid_complex(&self.history[2], &tables.filter_4, &mut out[..], 20);
            hybrid_complex(&self.history[3], &tables.filter_4, &mut out[..], 24);
            hybrid_complex(&self.history[4], &tables.filter_4, &mut out[..], 28);
            take_bands(planes, out, 5, 27);
        } else {
            hybrid_six(&self.history[0], &tables.filter_8, out);
            hybrid_real(&self.history[1], out, 6, true);
            hybrid_real(&self.history[2], out, 8, false);
            take_bands(planes, out, 3, 7);
        }
        for history in self.history.iter_mut() {
            history.copy_within(32..38, 0);
        }
    }

    /// The decorrelated signal (8.6.4.5) into `right`, from `left`.
    fn decorrelate(&mut self, is34: bool) {
        let tables = tables();
        let config = usize::from(is34);
        let map: &[u8] = if is34 { &K_TO_I_34 } else { &K_TO_I_20 };
        if is34 != self.is34_old {
            self.peak_decay = [0.0; MAX_PARAMETERS];
            self.power_smooth = [0.0; MAX_PARAMETERS];
            self.peak_difference_smooth = [0.0; MAX_PARAMETERS];
            for row in self.delay.iter_mut() {
                row.fill([0.0; 2]);
            }
            for band in self.link_delay.iter_mut() {
                for link in band.iter_mut() {
                    link.fill([0.0; 2]);
                }
            }
        }
        let mut power = [[0.0f32; SLOTS]; MAX_PARAMETERS];
        for band in 0..HYBRID_BANDS[config] {
            let parameter = usize::from(map[band]);
            for (sum, value) in power[parameter].iter_mut().zip(&self.left[band]) {
                *sum += value[0] * value[0] + value[1] * value[1];
            }
        }
        let mut gain = [[0.0f32; SLOTS]; MAX_PARAMETERS];
        const PEAK_DECAY: f32 = 0.765_928_338_364_65_f64 as f32;
        const SMOOTH: f32 = 0.25;
        const IMPACT: f32 = 1.5;
        for parameter in 0..PARAMETER_BANDS[config] {
            for slot in 0..SLOTS {
                let now = power[parameter][slot];
                let decayed = PEAK_DECAY * self.peak_decay[parameter];
                self.peak_decay[parameter] = if decayed > now { decayed } else { now };
                self.power_smooth[parameter] += SMOOTH * (now - self.power_smooth[parameter]);
                self.peak_difference_smooth[parameter] += SMOOTH
                    * (self.peak_decay[parameter] - now - self.peak_difference_smooth[parameter]);
                let denominator = IMPACT * self.peak_difference_smooth[parameter];
                gain[parameter][slot] = if denominator > self.power_smooth[parameter] {
                    self.power_smooth[parameter] / denominator
                } else {
                    1.0
                };
            }
        }
        const ALLPASS: [f32; LINKS] = [
            0.651_439_057_531_06_f64 as f32,
            0.564_718_122_007_76_f64 as f32,
            0.489_541_659_556_95_f64 as f32,
        ];
        const DECAY_SLOPE: f32 = 0.05;
        for band in 0..ALLPASS_BANDS[config] {
            let parameter = usize::from(map[band]);
            let decay =
                (1.0 - DECAY_SLOPE * (band as i32 - DECAY_CUTOFF[config]) as f32).clamp(0.0, 1.0);
            let delay = &mut self.delay[band];
            delay.copy_within(SLOTS..SLOTS + MAX_DELAY, 0);
            delay[MAX_DELAY..].copy_from_slice(&self.left[band]);
            let links = &mut self.link_delay[band];
            for link in links.iter_mut() {
                link.copy_within(SLOTS..SLOTS + MAX_LINK_DELAY, 0);
            }
            let phase = tables.band_phase[config][band];
            let fractions = tables.link_phase[config][band];
            let mut weights = [0.0f32; LINKS];
            for (weight, coefficient) in weights.iter_mut().zip(ALLPASS) {
                *weight = coefficient * decay;
            }
            let out = &mut self.right[band];
            for slot in 0..SLOTS {
                let input = delay[MAX_DELAY - 2 + slot];
                let mut value_re = input[0] * phase[0] - input[1] * phase[1];
                let mut value_im = input[0] * phase[1] + input[1] * phase[0];
                for link in 0..LINKS {
                    let feed_re = weights[link] * value_re;
                    let feed_im = weights[link] * value_im;
                    let delayed = links[link][slot + 2 - link];
                    let fraction = fractions[link];
                    let entered_re = value_re;
                    let entered_im = value_im;
                    value_re = delayed[0] * fraction[0] - delayed[1] * fraction[1];
                    value_re -= feed_re;
                    value_im = delayed[0] * fraction[1] + delayed[1] * fraction[0];
                    value_im -= feed_im;
                    links[link][slot + MAX_LINK_DELAY] = [
                        entered_re + weights[link] * value_re,
                        entered_im + weights[link] * value_im,
                    ];
                }
                let transient = gain[parameter][slot];
                out[slot] = [transient * value_re, transient * value_im];
            }
        }
        for band in ALLPASS_BANDS[config]..HYBRID_BANDS[config] {
            let parameter = usize::from(map[band]);
            let delay = &mut self.delay[band];
            delay.copy_within(SLOTS..SLOTS + MAX_DELAY, 0);
            delay[MAX_DELAY..].copy_from_slice(&self.left[band]);
            let lag = if band < SHORT_DELAY_BAND[config] {
                MAX_DELAY
            } else {
                1
            };
            let out = &mut self.right[band];
            for slot in 0..SLOTS {
                let value = delay[MAX_DELAY - lag + slot];
                let transient = gain[parameter][slot];
                out[slot] = [value[0] * transient, value[1] * transient];
            }
        }
    }

    /// The stereo mix (8.6.4.6): each parameter band's matrix, from its
    /// IID and ICC (and phases), interpolated across each envelope.
    fn mix(&mut self, is34: bool) {
        let tables = tables();
        let config = usize::from(is34);
        let map: &[u8] = if is34 { &K_TO_I_34 } else { &K_TO_I_20 };
        let lookup = if self.icc_mode < 3 {
            &tables.mix_a
        } else {
            &tables.mix_b
        };
        let old = self.num_env_old.min(MAX_ENVELOPES);
        if old > 0 {
            for matrix in [&mut self.h11, &mut self.h12, &mut self.h21, &mut self.h22] {
                for part in matrix.iter_mut() {
                    part[0] = part[old];
                }
            }
        }
        let num_env = self.num_env.min(MAX_ENVELOPES);
        let mut iid = self.iid;
        let mut icc = self.icc;
        let mut ipd = self.ipd;
        let mut opd = self.opd;
        if is34 {
            remap_to_34(&mut iid, &self.iid, self.iid_count, num_env, true);
            remap_to_34(&mut icc, &self.icc, self.icc_count, num_env, true);
            if self.enable_phase {
                remap_to_34(&mut ipd, &self.ipd, self.phase_count, num_env, false);
                remap_to_34(&mut opd, &self.opd, self.phase_count, num_env, false);
            }
            if !self.is34_old {
                for matrix in [&mut self.h11, &mut self.h12, &mut self.h21, &mut self.h22] {
                    for part in matrix.iter_mut() {
                        values_20_to_34(&mut part[0]);
                    }
                }
                self.ipd_history = [0; MAX_PARAMETERS];
                self.opd_history = [0; MAX_PARAMETERS];
            }
        } else {
            remap_to_20(&mut iid, &self.iid, self.iid_count, num_env, true);
            remap_to_20(&mut icc, &self.icc, self.icc_count, num_env, true);
            if self.enable_phase {
                remap_to_20(&mut ipd, &self.ipd, self.phase_count, num_env, false);
                remap_to_20(&mut opd, &self.opd, self.phase_count, num_env, false);
            }
            if self.is34_old {
                for matrix in [&mut self.h11, &mut self.h12, &mut self.h21, &mut self.h22] {
                    for part in matrix.iter_mut() {
                        values_34_to_20(&mut part[0]);
                    }
                }
                self.ipd_history = [0; MAX_PARAMETERS];
                self.opd_history = [0; MAX_PARAMETERS];
            }
        }
        let fine_offset = if self.iid_fine { 23 } else { 0 };
        for envelope in 0..num_env {
            for band in 0..PARAMETER_BANDS[config] {
                let row = (i32::from(iid[envelope][band]) + 7 + fine_offset).clamp(0, 45) as usize;
                let column = icc[envelope][band].clamp(0, 7) as usize;
                let [mut h11, mut h12, mut h21, mut h22] = lookup[row][column];
                if self.enable_phase && band < PHASE_BANDS[config] {
                    let opd_index = (i32::from(self.opd_history[band]) * 8
                        + i32::from(opd[envelope][band]))
                    .clamp(0, 511) as usize;
                    let ipd_index = (i32::from(self.ipd_history[band]) * 8
                        + i32::from(ipd[envelope][band]))
                    .clamp(0, 511) as usize;
                    let opd_re = tables.phase_real[opd_index];
                    let opd_im = tables.phase_imaginary[opd_index];
                    let ipd_re = tables.phase_real[ipd_index];
                    let ipd_im = tables.phase_imaginary[ipd_index];
                    self.opd_history[band] = (opd_index & 0x3F) as i8;
                    self.ipd_history[band] = (ipd_index & 0x3F) as i8;
                    let adjust_re = opd_re * ipd_re + opd_im * ipd_im;
                    let adjust_im = opd_im * ipd_re - opd_re * ipd_im;
                    let h11i = h11 * opd_im;
                    h11 *= opd_re;
                    let h12i = h12 * adjust_im;
                    h12 *= adjust_re;
                    let h21i = h21 * opd_im;
                    h21 *= opd_re;
                    let h22i = h22 * adjust_im;
                    h22 *= adjust_re;
                    self.h11[1][envelope + 1][band] = h11i;
                    self.h12[1][envelope + 1][band] = h12i;
                    self.h21[1][envelope + 1][band] = h21i;
                    self.h22[1][envelope + 1][band] = h22i;
                }
                self.h11[0][envelope + 1][band] = h11;
                self.h12[0][envelope + 1][band] = h12;
                self.h21[0][envelope + 1][band] = h21;
                self.h22[0][envelope + 1][band] = h22;
            }
            let start = self.borders[envelope];
            let stop = self.borders[envelope + 1];
            let length = stop - start;
            if length <= 0 {
                continue;
            }
            let width = 1.0 / length as f32;
            for band in 0..HYBRID_BANDS[config] {
                let parameter = usize::from(map[band]);
                let mut h = [
                    [
                        self.h11[0][envelope][parameter],
                        self.h12[0][envelope][parameter],
                        self.h21[0][envelope][parameter],
                        self.h22[0][envelope][parameter],
                    ],
                    [0.0; 4],
                ];
                let next = [
                    [
                        self.h11[0][envelope + 1][parameter],
                        self.h12[0][envelope + 1][parameter],
                        self.h21[0][envelope + 1][parameter],
                        self.h22[0][envelope + 1][parameter],
                    ],
                    [
                        self.h11[1][envelope + 1][parameter],
                        self.h12[1][envelope + 1][parameter],
                        self.h21[1][envelope + 1][parameter],
                        self.h22[1][envelope + 1][parameter],
                    ],
                ];
                if self.enable_phase {
                    let turned = (is34 && (9..=13).contains(&band)) || (!is34 && band <= 1);
                    let sign = if turned { -1.0 } else { 1.0 };
                    h[1] = [
                        sign * self.h11[1][envelope][parameter],
                        sign * self.h12[1][envelope][parameter],
                        sign * self.h21[1][envelope][parameter],
                        sign * self.h22[1][envelope][parameter],
                    ];
                }
                let mut step = [[0.0f32; 4]; 2];
                for part in 0..2 {
                    for entry in 0..4 {
                        step[part][entry] = (next[part][entry] - h[part][entry]) * width;
                    }
                }
                let first = (start + 1).max(0) as usize;
                let last = (stop + 1).clamp(0, SLOTS as i32) as usize;
                let left = &mut self.left[band][first..last];
                let right = &mut self.right[band][first..last];
                if self.enable_phase {
                    interpolate_phase(left, right, h, step);
                } else {
                    interpolate(left, right, h[0], step[0]);
                }
            }
        }
    }
}

/// Mixing without phases: s and d to left and right.
fn interpolate(left: &mut [Complex], right: &mut [Complex], mut h: [f32; 4], step: [f32; 4]) {
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        let (l_re, l_im, r_re, r_im) = (l[0], l[1], r[0], r[1]);
        for (value, delta) in h.iter_mut().zip(step) {
            *value += delta;
        }
        *l = [h[0] * l_re + h[2] * r_re, h[0] * l_im + h[2] * r_im];
        *r = [h[1] * l_re + h[3] * r_re, h[1] * l_im + h[3] * r_im];
    }
}

/// Mixing with phases: the matrix complex.
fn interpolate_phase(
    left: &mut [Complex],
    right: &mut [Complex],
    mut h: [[f32; 4]; 2],
    step: [[f32; 4]; 2],
) {
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        let (l_re, l_im, r_re, r_im) = (l[0], l[1], r[0], r[1]);
        for part in 0..2 {
            for entry in 0..4 {
                h[part][entry] += step[part][entry];
            }
        }
        let [h00, h01, h02, h03] = h[0];
        let [h10, h11, h12, h13] = h[1];
        *l = [
            h00 * l_re + h02 * r_re - h10 * l_im - h12 * r_im,
            h00 * l_im + h02 * r_im + h10 * l_re + h12 * r_re,
        ];
        *r = [
            h01 * l_re + h03 * r_re - h11 * l_im - h13 * r_im,
            h01 * l_im + h03 * r_im + h11 * l_re + h13 * r_re,
        ];
    }
}

/// One low QMF band split by complex filters into `filters.len()`
/// hybrid bands from `first`.
fn hybrid_complex(
    history: &[Complex; 44],
    filters: &[[Complex; 8]],
    out: &mut [[Complex; SLOTS]],
    first: usize,
) {
    for slot in 0..SLOTS {
        let window = &history[slot..slot + 13];
        let (real_sum, imaginary_sum, real_difference, imaginary_difference) = folds(window);
        for (index, filter) in filters.iter().enumerate() {
            let mut sum_re = filter[6][0] * window[6][0];
            let mut sum_im = filter[6][0] * window[6][1];
            for tap in 0..6 {
                sum_re +=
                    filter[tap][0] * real_sum[tap] - filter[tap][1] * imaginary_difference[tap];
                sum_im +=
                    filter[tap][0] * imaginary_sum[tap] + filter[tap][1] * real_difference[tap];
            }
            if let Some(band) = out.get_mut(first + index) {
                band[slot] = [sum_re, sum_im];
            }
        }
    }
}

/// The sums and differences of a window's mirrored taps.
fn folds(window: &[Complex]) -> ([f32; 6], [f32; 6], [f32; 6], [f32; 6]) {
    let mut real_sum = [0.0f32; 6];
    let mut imaginary_sum = [0.0f32; 6];
    let mut real_difference = [0.0f32; 6];
    let mut imaginary_difference = [0.0f32; 6];
    for tap in 0..6 {
        let near = window[tap];
        let far = window[12 - tap];
        real_sum[tap] = near[0] + far[0];
        imaginary_difference[tap] = near[1] - far[1];
        imaginary_sum[tap] = near[1] + far[1];
        real_difference[tap] = near[0] - far[0];
    }
    (
        real_sum,
        imaginary_sum,
        real_difference,
        imaginary_difference,
    )
}

/// The lowest QMF band split into six hybrid bands (20-band
/// configuration): eight filters, two pairs of them joined.
fn hybrid_six(
    history: &[Complex; 44],
    filters: &[[Complex; 8]],
    out: &mut [[Complex; SLOTS]; MAX_BANDS],
) {
    let mut temporary = [[[0.0f32; 2]; SLOTS]; 8];
    hybrid_complex(history, filters, &mut temporary, 0);
    for slot in 0..SLOTS {
        let value = |index: usize| temporary[index][slot];
        out[0][slot] = value(6);
        out[1][slot] = value(7);
        out[2][slot] = value(0);
        out[3][slot] = value(1);
        out[4][slot] = [value(2)[0] + value(5)[0], value(2)[1] + value(5)[1]];
        out[5][slot] = [value(3)[0] + value(4)[0], value(3)[1] + value(4)[1]];
    }
}

/// A QMF band split in two by the real filter (20-band configuration);
/// `reversed` swaps the halves.
fn hybrid_real(
    history: &[Complex; 44],
    out: &mut [[Complex; SLOTS]; MAX_BANDS],
    first: usize,
    reversed: bool,
) {
    let filter = &PROTO_2;
    for slot in 0..SLOTS {
        let window = &history[slot..slot + 13];
        let re_in = filter[6] * window[6][0];
        let im_in = filter[6] * window[6][1];
        let mut re_op = 0.0f32;
        let mut im_op = 0.0f32;
        for tap in (0..6).step_by(2) {
            re_op += filter[tap + 1] * (window[tap + 1][0] + window[12 - tap - 1][0]);
            im_op += filter[tap + 1] * (window[tap + 1][1] + window[12 - tap - 1][1]);
        }
        let (sum_at, difference_at) = if reversed {
            (first + 1, first)
        } else {
            (first, first + 1)
        };
        out[sum_at][slot] = [re_in + re_op, im_in + im_op];
        out[difference_at][slot] = [re_in - re_op, im_in - im_op];
    }
}

/// QMF bands from `from` on taken as hybrid bands, `offset` added to
/// their number.
fn take_bands(
    planes: &Planes,
    out: &mut [[Complex; SLOTS]; MAX_BANDS],
    from: usize,
    offset: usize,
) {
    let [real, imaginary] = planes;
    for band in from..64 {
        let Some(target) = out.get_mut(band + offset) else {
            break;
        };
        for slot in 0..SLOTS {
            target[slot] = [real[slot][band], imaginary[slot][band]];
        }
    }
}

/// The hybrid synthesis: the split bands added back into their QMF
/// band.
fn synthesise(planes: &mut Planes, bands: &[[Complex; SLOTS]; MAX_BANDS], is34: bool) {
    let [real, imaginary] = planes;
    let groups: &[(usize, usize)] = if is34 {
        &[(0, 12), (12, 20), (20, 24), (24, 28), (28, 32)]
    } else {
        &[(0, 6), (6, 8), (8, 10)]
    };
    for slot in 0..SLOTS {
        for (qmf, (from, to)) in groups.iter().enumerate() {
            let mut sum_re = 0.0f32;
            let mut sum_im = 0.0f32;
            for band in &bands[*from..*to] {
                sum_re += band[slot][0];
                sum_im += band[slot][1];
            }
            real[slot][qmf] = sum_re;
            imaginary[slot][qmf] = sum_im;
        }
    }
    let (first, offset) = if is34 { (5, 27) } else { (3, 7) };
    for band in first..64 {
        let Some(source) = bands.get(band + offset) else {
            break;
        };
        for slot in 0..SLOTS {
            real[slot][band] = source[slot][0];
            imaginary[slot][band] = source[slot][1];
        }
    }
}

/// Parameters of 10 or 34 bands mapped to 20 (table 8.46).
fn remap_to_20(mapped: &mut Values, values: &Values, count: usize, envelopes: usize, full: bool) {
    for envelope in 0..envelopes {
        let par = &values[envelope];
        let out = &mut mapped[envelope];
        match count {
            34 | 17 => {
                let p = |index: usize| i32::from(par[index]);
                out[0] = ((2 * p(0) + p(1)) / 3) as i8;
                out[1] = ((p(1) + 2 * p(2)) / 3) as i8;
                out[2] = ((2 * p(3) + p(4)) / 3) as i8;
                out[3] = ((p(4) + 2 * p(5)) / 3) as i8;
                out[4] = ((p(6) + p(7)) / 2) as i8;
                out[5] = ((p(8) + p(9)) / 2) as i8;
                out[6] = par[10];
                out[7] = par[11];
                out[8] = ((p(12) + p(13)) / 2) as i8;
                out[9] = ((p(14) + p(15)) / 2) as i8;
                out[10] = par[16];
                if full {
                    out[11] = par[17];
                    out[12] = par[18];
                    out[13] = par[19];
                    out[14] = ((p(20) + p(21)) / 2) as i8;
                    out[15] = ((p(22) + p(23)) / 2) as i8;
                    out[16] = ((p(24) + p(25)) / 2) as i8;
                    out[17] = ((p(26) + p(27)) / 2) as i8;
                    out[18] = ((p(28) + p(29) + p(30) + p(31)) / 4) as i8;
                    out[19] = ((p(32) + p(33)) / 2) as i8;
                }
            }
            10 | 5 => {
                let last = if full {
                    9
                } else {
                    out[10] = 0;
                    4
                };
                for band in (0..=last).rev() {
                    out[2 * band] = par[band];
                    out[2 * band + 1] = par[band];
                }
            }
            _ => *out = *par,
        }
    }
}

/// Parameters of 10 or 20 bands mapped to 34 (table 8.47).
fn remap_to_34(mapped: &mut Values, values: &Values, count: usize, envelopes: usize, full: bool) {
    for envelope in 0..envelopes {
        let par = &values[envelope];
        let out = &mut mapped[envelope];
        match count {
            20 | 11 => {
                const FROM_20: [u8; 34] = [
                    0, 0, 1, 2, 2, 3, 4, 4, 5, 5, 6, 7, 8, 8, 9, 9, 10, 11, 12, 13, 14, 14, 15, 15,
                    16, 16, 17, 17, 18, 18, 18, 18, 19, 19,
                ];
                let limit = if full { 34 } else { 17 };
                for band in 0..limit {
                    out[band] = par[usize::from(FROM_20[band])];
                }
                out[1] = ((i32::from(par[0]) + i32::from(par[1])) / 2) as i8;
                out[4] = ((i32::from(par[2]) + i32::from(par[3])) / 2) as i8;
            }
            10 | 5 => {
                const FROM_10: [u8; 34] = [
                    0, 0, 0, 1, 1, 1, 2, 2, 2, 2, 3, 3, 4, 4, 4, 4, 5, 5, 6, 6, 7, 7, 7, 7, 8, 8,
                    8, 8, 9, 9, 9, 9, 9, 9,
                ];
                if full {
                    for band in 0..34 {
                        out[band] = par[usize::from(FROM_10[band])];
                    }
                } else {
                    for band in 0..16 {
                        out[band] = par[usize::from(FROM_10[band])];
                    }
                    out[16] = 0;
                }
            }
            _ => *out = *par,
        }
    }
}

/// A matrix row of 20 bands spread over 34.
fn values_20_to_34(par: &mut [f32; MAX_PARAMETERS]) {
    let old = *par;
    const FROM_20: [usize; 34] = [
        0, 0, 1, 2, 2, 3, 4, 4, 5, 5, 6, 7, 8, 8, 9, 9, 10, 11, 12, 13, 14, 14, 15, 15, 16, 16, 17,
        17, 18, 18, 18, 18, 19, 19,
    ];
    for band in 2..34 {
        par[band] = old[FROM_20[band]];
    }
    par[1] = (old[0] + old[1]) * 0.5;
    par[4] = (old[2] + old[3]) * 0.5;
}

/// A matrix row of 34 bands folded into 20.
fn values_34_to_20(par: &mut [f32; MAX_PARAMETERS]) {
    let old = *par;
    let half = |first: usize, second: usize| (old[first] + old[second]) * 0.5;
    par[0] = (2.0 * old[0] + old[1]) * 0.333_333_33;
    par[1] = (old[1] + 2.0 * old[2]) * 0.333_333_33;
    par[2] = (2.0 * old[3] + old[4]) * 0.333_333_33;
    par[3] = (old[4] + 2.0 * old[5]) * 0.333_333_33;
    par[4] = half(6, 7);
    par[5] = half(8, 9);
    par[6] = old[10];
    par[7] = old[11];
    par[8] = half(12, 13);
    par[9] = half(14, 15);
    par[10] = old[16];
    par[11] = old[17];
    par[12] = old[18];
    par[13] = old[19];
    par[14] = half(20, 21);
    par[15] = half(22, 23);
    par[16] = half(24, 25);
    par[17] = half(26, 27);
    par[18] = (old[28] + old[29] + old[30] + old[31]) * 0.25;
    par[19] = half(32, 33);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_sound() {
        let tables = tables();
        assert_eq!(tables.mix_a.len(), 46);
        // No difference and full coherence: both channels the mono
        // signal, as a matrix of ones scaled by the square root of two
        // over two.
        let [h11, h12, h21, h22] = tables.mix_a[7][0];
        assert!((h11 - 1.0).abs() < 1e-5 && (h12 - 1.0).abs() < 1e-5);
        assert!(h21.abs() < 1e-5 && h22.abs() < 1e-5);
    }

    #[test]
    fn a_map_from_20_to_34_and_back_keeps_flat_values() {
        let mut values: Values = [[3; MAX_PARAMETERS]; MAX_ENVELOPES];
        let source = values;
        remap_to_34(&mut values, &source, 20, 1, true);
        assert!(values[0].iter().all(|value| *value == 3));
        let mut row = [2.0f32; MAX_PARAMETERS];
        values_34_to_20(&mut row);
        assert!(row[..20].iter().all(|value| (value - 2.0).abs() < 1e-5));
    }
}
