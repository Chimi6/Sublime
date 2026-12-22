//! Spectral band replication (ISO/IEC 14496-3 subpart 4, 4.6.18): the
//! upper half of an HE-AAC stream's spectrum, rebuilt from the core's
//! lower half and a little side information. Each channel element of
//! the core has an `Element`: its fill elements' payloads are read into
//! it (`read`, in `bitstream`), and each frame the core's 1024 samples
//! a channel go through it (`apply`) to come out as 2048 at twice the
//! rate:
//!
//! 1. a 32-band QMF analysis of the core's samples (`qmf`);
//! 2. high frequency generation: the low bands' QMF samples copied up in
//!    patches and whitened by a linear predictor whose strength the
//!    stream sets (`adjust`);
//! 3. high frequency adjustment: each envelope's bands brought to the
//!    energy the stream gives, with noise and sinusoids added and a
//!    limiter on the gains (`adjust`);
//! 4. parametric stereo, for a single channel that has it (`super::ps`);
//! 5. a 64-band QMF synthesis of everything.
//!
//! The order of operations follows FFmpeg's decoder, which is what the
//! output is held to; the QMF banks are computed by small FFTs rather
//! than by FFmpeg's transforms, and the covariances and energies summed
//! four at a time, so samples differ in their last bits.
//!
//! Between the banks everything is held band by band: a band's values
//! over the frame's slots are a row (`Row`), real and imaginary parts
//! apart (`Split`), so that the work on a band is loops over its slots
//! that the compiler turns into vector operations.

mod adjust;
mod bands;
mod bitstream;
mod qmf;
pub mod tables;

use self::bands::{Bands, Spectrum};
use self::qmf::{Analysis, Room, Synthesis, banks};
use super::ps::Ps;

pub use self::qmf::{Complex, columns_of, rows_of};

/// The samples a frame of the core gives a channel, and what band
/// replication makes of them.
pub const CORE_FRAME: usize = 1024;
pub const FRAME: usize = 2 * CORE_FRAME;

/// The QMF slots of a frame.
const SLOTS: usize = 32;
/// The slots of the low band kept for the high band's generator: the
/// frame's 32, and 8 of the frame before.
const LOW_SLOTS: usize = 40;
/// The slots of a frame's output assembled ahead of synthesis: the
/// frame's 32 and 6 more the envelopes of the next may reach into.
const OUT_SLOTS: usize = 38;
/// The slots of the frame before.
const OLD_SLOTS: usize = LOW_SLOTS - SLOTS;
/// The slots the high band lags the core's (t_HFAdj).
const ADJUST_OFFSET: usize = 2;
/// The slots gains are held for: four of the frame before's, and those
/// a frame's envelopes may reach.
const GAIN_SLOTS: usize = 42;
/// The most envelopes a frame has.
const MAX_ENVELOPES: usize = 5;
/// The most bands the high band has.
const HIGH_BANDS: usize = 48;

/// One band's values over the slots of a frame and those around it.
pub type Row = [f32; LOW_SLOTS];

/// One band's values over the slots of a frame.
pub type Lane = [f32; SLOTS];

/// The first slots of `values`, a frame of them; silence when there are
/// fewer, which no caller has.
#[inline(always)]
pub fn lane(values: &[f32]) -> &Lane {
    values.first_chunk().unwrap_or(&[0.0; SLOTS])
}

/// Bands of complex values: the rows of their real parts and of their
/// imaginary ones.
#[derive(Clone)]
pub struct Split<const BANDS: usize> {
    pub re: [Row; BANDS],
    pub im: [Row; BANDS],
}

impl<const BANDS: usize> Split<BANDS> {
    pub fn new() -> Box<Split<BANDS>> {
        Box::new(Split {
            re: [[0.0; LOW_SLOTS]; BANDS],
            im: [[0.0; LOW_SLOTS]; BANDS],
        })
    }
}

/// How a frame's envelopes are laid out in time (4.6.18.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameClass {
    FixFix,
    FixVar,
    VarFix,
    VarVar,
}

impl FrameClass {
    fn from_bits(bits: u32) -> FrameClass {
        match bits & 3 {
            0 => FrameClass::FixFix,
            1 => FrameClass::FixVar,
            2 => FrameClass::VarFix,
            _ => FrameClass::VarVar,
        }
    }
}

/// What the last header said.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    amp_res: bool,
    spectrum: Spectrum,
    limiter_bands: u8,
    limiter_gains: u8,
    interpolate: bool,
    smoothing: bool,
}

/// One channel's data and state.
pub(crate) struct ChannelData {
    class: FrameClass,
    num_env: usize,
    /// Each envelope's resolution, high or low; [0] the last frame's
    /// last envelope's.
    freq_res: [bool; 9],
    num_noise: usize,
    df_env: [bool; 8],
    df_noise: [bool; 2],
    /// Inverse filtering's levels, this frame's and the last's.
    invf: [[u8; 5]; 2],
    add_harmonic_flag: bool,
    add_harmonic: [bool; HIGH_BANDS],
    amp_res: bool,
    /// The envelopes' borders in slots, and the noise floors'.
    t_env: [usize; 9],
    t_env_old: usize,
    t_q: [usize; 3],
    /// The envelopes as read ([0] the last frame's last) and their
    /// energies.
    env_q: [[i32; HIGH_BANDS]; 9],
    env: [[f32; HIGH_BANDS]; 9],
    noise_q: [[i32; 5]; 3],
    noise: [[f32; 5]; 3],
    /// The transient envelope of the last frame and of this one.
    e_a: [i32; 2],
    /// The chirp factors of each noise band.
    bw: [f32; 5],
    analysis: Box<Analysis>,
    synthesis: Box<Synthesis>,
    /// The analysis's last slots of the last frame, real and imaginary.
    low_last: Box<[[[f32; OLD_SLOTS]; 32]; 2]>,
    /// The adjusted high band from its first band (kx) on, this frame's
    /// and the last's.
    y_now: Box<Split<HIGH_BANDS>>,
    y_last: Box<Split<HIGH_BANDS>>,
    /// The gains and noise levels of each band over the slots, the
    /// smoothing filter's reach ahead of them.
    g_temp: Box<[[f32; GAIN_SLOTS]; HIGH_BANDS]>,
    q_temp: Box<[[f32; GAIN_SLOTS]; HIGH_BANDS]>,
    s_index: [[bool; HIGH_BANDS]; 9],
    noise_index: usize,
    sine_index: usize,
}

impl ChannelData {
    fn new() -> Box<ChannelData> {
        Box::new(ChannelData {
            class: FrameClass::FixFix,
            num_env: 0,
            freq_res: [false; 9],
            num_noise: 0,
            df_env: [false; 8],
            df_noise: [false; 2],
            invf: [[0; 5]; 2],
            add_harmonic_flag: false,
            add_harmonic: [false; HIGH_BANDS],
            amp_res: false,
            t_env: [0; 9],
            t_env_old: 0,
            t_q: [0; 3],
            env_q: [[0; HIGH_BANDS]; 9],
            env: [[0.0; HIGH_BANDS]; 9],
            noise_q: [[0; 5]; 3],
            noise: [[0.0; 5]; 3],
            e_a: [0, -1],
            bw: [0.0; 5],
            analysis: Analysis::new(),
            synthesis: Synthesis::new(),
            low_last: Box::new([[[0.0; OLD_SLOTS]; 32]; 2]),
            y_now: Split::new(),
            y_last: Split::new(),
            g_temp: Box::new([[0.0; GAIN_SLOTS]; HIGH_BANDS]),
            q_temp: Box::new([[0.0; GAIN_SLOTS]; HIGH_BANDS]),
            s_index: [[false; HIGH_BANDS]; 9],
            noise_index: 0,
            sine_index: 0,
        })
    }
}

/// A channel's QMF samples ahead of synthesis: 38 slots of 64 bands, as
/// parametric stereo takes them.
pub type Planes = Split<64>;

/// Room shared by an element's channels while a frame is worked out.
struct Scratch {
    room: Box<Room>,
    x_low: Box<Split<32>>,
    x_high: Box<Split<64>>,
    x: [Box<Planes>; 2],
    alpha0: [Complex; 64],
    alpha1: [Complex; 64],
    e_orig: [[f32; HIGH_BANDS]; MAX_ENVELOPES],
    q_mapped: [[f32; HIGH_BANDS]; MAX_ENVELOPES],
    s_mapped: [[bool; HIGH_BANDS]; MAX_ENVELOPES],
    e_curr: [[f32; HIGH_BANDS]; MAX_ENVELOPES],
    q_m: [[f32; HIGH_BANDS]; MAX_ENVELOPES],
    s_m: [[f32; HIGH_BANDS]; MAX_ENVELOPES],
    gain: [[f32; HIGH_BANDS]; MAX_ENVELOPES],
}

impl Scratch {
    fn new() -> Box<Scratch> {
        Box::new(Scratch {
            room: Room::new(),
            x_low: Split::new(),
            x_high: Split::new(),
            x: [Split::new(), Split::new()],
            alpha0: [[0.0; 2]; 64],
            alpha1: [[0.0; 2]; 64],
            e_orig: [[0.0; HIGH_BANDS]; MAX_ENVELOPES],
            q_mapped: [[0.0; HIGH_BANDS]; MAX_ENVELOPES],
            s_mapped: [[false; HIGH_BANDS]; MAX_ENVELOPES],
            e_curr: [[0.0; HIGH_BANDS]; MAX_ENVELOPES],
            q_m: [[0.0; HIGH_BANDS]; MAX_ENVELOPES],
            s_m: [[0.0; HIGH_BANDS]; MAX_ENVELOPES],
            gain: [[0.0; HIGH_BANDS]; MAX_ENVELOPES],
        })
    }
}

/// Band replication for one channel element of the core: a single
/// channel (with parametric stereo, when the stream has it), a pair, or
/// a low-frequency channel (which no data comes for, and which is only
/// brought to the output rate).
pub struct Element {
    /// The output's sampling rate.
    rate: u32,
    pair: bool,
    /// A header has been read and the tables made from it.
    start: bool,
    /// This frame's data has been read.
    ready: bool,
    /// This frame's header changed the spectrum.
    reset: bool,
    header: Header,
    bands: Option<Bands>,
    /// kx and M of the last frame and of this one.
    kx: [usize; 2],
    m: [usize; 2],
    pushed: bool,
    coupling: bool,
    data: [Box<ChannelData>; 2],
    ps: Option<Box<Ps>>,
    /// Whether parametric stereo's data has been seen.
    found_ps: bool,
    /// The header was kept through a reset: the next one read rebuilds
    /// the tables whatever it says, as a fresh element's first does.
    stale: bool,
    scratch: Box<Scratch>,
    output: [Vec<f32>; 2],
}

impl Element {
    /// The element of a single channel or of a `pair`; `rate` the
    /// output's. With `parametric`, a single channel reads parametric
    /// stereo's data when the stream has it.
    pub fn new(rate: u32, pair: bool, parametric: bool) -> Element {
        let ps = (parametric && !pair).then(|| Box::new(Ps::new()));
        let mut element = Element {
            rate,
            pair,
            start: false,
            ready: false,
            reset: false,
            header: Header {
                amp_res: false,
                spectrum: Spectrum::NONE,
                limiter_bands: 0,
                limiter_gains: 0,
                interpolate: false,
                smoothing: false,
            },
            bands: None,
            kx: [0, 32],
            m: [0, 0],
            pushed: false,
            coupling: false,
            data: [ChannelData::new(), ChannelData::new()],
            ps,
            found_ps: false,
            stale: false,
            scratch: Scratch::new(),
            output: [vec![0.0; FRAME], vec![0.0; FRAME]],
        };
        element.turn_off();
        element
    }

    /// Whether parametric stereo's data has been read.
    pub fn found_ps(&self) -> bool {
        self.found_ps
    }

    /// The output of the last frame: a channel's 2048 samples.
    pub fn output(&self, channel: usize) -> &[f32] {
        &self.output[channel.min(1)]
    }

    /// Band replication off until the next header: what the core gives
    /// is only brought to the output rate (pure upsampling).
    fn turn_off(&mut self) {
        self.start = false;
        self.ready = false;
        self.kx[1] = 32;
        self.m[1] = 0;
        self.data[0].e_a[1] = -1;
        self.data[1].e_a[1] = -1;
        self.header.spectrum = Spectrum::NONE;
    }

    /// Forgets the signal carried from frame to frame, for after a
    /// seek: the filterbanks, the envelopes and the noise. The last
    /// header and the tables made from it are kept (a stream restates
    /// them only now and then, and they do not change), so that the
    /// next frame's data is decoded without waiting for the next header.
    pub fn reset(&mut self) {
        let rate = self.rate;
        let pair = self.pair;
        let parametric = self.ps.is_some();
        let header = self.header;
        let bands = self.bands.take();
        let start = self.start;
        let (kx, m) = (self.kx[1], self.m[1]);
        let ps = self.ps.take();
        *self = Element::new(rate, pair, parametric);
        if start && bands.is_some() {
            self.header = header;
            self.bands = bands;
            self.start = true;
            self.stale = true;
            self.kx = [kx, kx];
            self.m = [m, m];
        }
        if let (Some(mut ps), true) = (ps, parametric) {
            ps.reset();
            self.ps = Some(ps);
        }
    }

    /// Runs a frame: `left` (and `right` for a pair) the core's 1024
    /// samples a channel; `stereo` makes a single channel two, by
    /// parametric stereo when the stream has given its data and as two
    /// copies when not. The samples are in `output`.
    pub fn apply(&mut self, left: &[f32], right: &[f32], stereo: bool) {
        if self.start && !self.ready {
            self.turn_off();
        }
        if self.pushed {
            self.pushed = false;
        } else {
            self.kx[0] = self.kx[1];
            self.m[0] = self.m[1];
        }
        if self.start {
            self.dequantise();
            self.ready = false;
        }
        let channels = if self.pair { 2 } else { 1 };
        let banks = banks();
        for channel in 0..channels {
            let input = if channel == 0 { left } else { right };
            let data = &mut self.data[channel];
            banks.analyse(
                &mut data.analysis,
                &mut self.scratch.room,
                input,
                &mut self.scratch.x_low,
                OLD_SLOTS,
            );
            std::mem::swap(&mut data.y_now, &mut data.y_last);
            self.low_band(channel);
            if self.start {
                self.generate(channel);
            }
            self.gather(channel);
        }
        let mut outputs = channels;
        if stereo && !self.pair {
            let [first, second] = &mut self.scratch.x;
            match self.ps.as_mut().filter(|ps| ps.started()) {
                Some(ps) => {
                    let before = self.kx[0] + self.m[0];
                    ps.apply(first, second, self.kx[1] + self.m[1], before);
                }
                None => second.clone_from(first),
            }
            outputs = 2;
        }
        for channel in 0..outputs {
            let data = &mut self.data[channel];
            let output = &mut self.output[channel];
            let Scratch { room, x, .. } = &mut *self.scratch;
            banks.synthesise(&x[channel], &mut data.synthesis, room, output);
        }
    }

    /// High frequency generation and adjustment of one channel.
    fn generate(&mut self, channel: usize) {
        let Some(bands) = self.bands.as_ref() else {
            return;
        };
        let data = &mut self.data[channel];
        let scratch = &mut self.scratch;
        adjust::inverse_filter(scratch, bands.k0);
        adjust::chirp(data, bands.noise_count());
        adjust::generate(scratch, data, bands, self.kx[1], self.m[1]);
        if adjust::map(scratch, data, bands, self.kx[1]).is_err() {
            self.turn_off();
            return;
        }
        adjust::estimate(scratch, data, bands, &self.header, self.kx[1], self.m[1]);
        adjust::gains(scratch, data, bands, &self.header, self.kx[1]);
        adjust::assemble(
            scratch,
            data,
            &self.header,
            self.reset,
            self.kx[1],
            self.m[1],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::mp3::bits::BitReader;

    fn noise(state: &mut u32) -> u32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *state >> 8
    }

    /// Payloads of noise, every one starting with a header so that the
    /// data after it is read: an element of each kind takes them and
    /// runs a frame after each, never panicking, its samples finite.
    #[test]
    fn noise_for_data_never_panics() {
        let mut state = 0x9E37_79B9u32;
        let input: Vec<f32> = (0..CORE_FRAME)
            .map(|index| (index as f32 * 0.05).sin() * 0.5)
            .collect();
        for (pair, parametric) in [(false, false), (false, true), (true, false)] {
            let mut element = Element::new(44100, pair, parametric);
            for round in 0..400 {
                let length = 1 + noise(&mut state) as usize % 80;
                let mut payload: Vec<u8> = (0..length).map(|_| noise(&mut state) as u8).collect();
                // A header flag, and a header whose spectrum is sound
                // half the time.
                payload[0] |= 0x80;
                if round % 2 == 0 && payload.len() > 2 {
                    payload[1] = 0x59;
                    payload[2] &= 0x1F;
                }
                let mut reader = BitReader::new(&payload);
                element.read(&mut reader, payload.len() * 8, round % 5 == 0);
                element.apply(&input, &input, parametric);
                assert!(element.output(0).iter().all(|sample| sample.is_finite()));
                if round % 50 == 0 {
                    element.reset();
                }
            }
        }
    }
}
