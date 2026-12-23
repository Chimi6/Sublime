//! Packets to samples: the frames of a packet found, with the one that
//! runs over from the packet before, and each frame's blocks joined where
//! their windows overlap.
//!
//! What a packet decodes to is read off its header: with the bit
//! reservoir, as many frames as start in it, else one. The first of them
//! is the frame the packet before began, so where there is none before
//! (the file's start, or a seek) that frame is silence; it is still
//! given, so that a packet's frames are the same number wherever the
//! decoding started. An empty packet, handed over after the last, gives
//! one frame more: what the last block's overlap leaves.

use super::block::{Damaged, Spectra};
use super::setup::Setup;
use crate::audio::AudioError;
use crate::io::aac::transform::{Imdct, sine_window};
use crate::io::asf::WaveFormat;
use crate::io::mp3::bits::BitReader;

/// The most bytes a frame may run over several packets; no real one
/// takes a second whole packet.
const LARGEST_CARRY: usize = 1 << 16;

/// The packets after a reset whose frames may not decode for want of
/// what came before, with nothing wrong with them.
const SETTLING: u32 = 4;

/// What the transform's sums are multiplied by: samples are 16-bit to it,
/// and a spectrum's sign is the other way round.
const SCALE: f64 = -1.0 / 32768.0;

/// A frame begun in the packets before.
#[derive(Default)]
struct Carry {
    bytes: Vec<u8>,
    /// Where in the first byte it starts.
    start: usize,
    /// Whether there is one.
    there: bool,
    /// The number the packet after states.
    next: u32,
}

/// The joining of one channel's blocks.
struct Joint {
    /// Samples finished and not yet given.
    ready: Vec<f32>,
    /// The second half of the last block, before its window; nothing for
    /// a silent one.
    tail: Vec<f32>,
}

pub struct Decoder {
    setup: Setup,
    spectra: Spectra,
    /// The transform and the rising half of the window for each block
    /// length, the frame's first.
    transforms: Vec<(Imdct, Vec<f32>)>,
    joints: Vec<Joint>,
    /// The length of the last block; none when the next does not follow
    /// one.
    before: Option<usize>,
    /// The lengths, as shifts, of the block now and the next, as the
    /// stream has announced them.
    announced: Option<(usize, usize)>,
    carry: Carry,
    /// Frames given since the stream's start: what the noise goes by, so
    /// that a frame's is the same wherever the decoding started.
    frame: u64,
    settling: u32,
    damaged: u64,
    middle: Vec<f32>,
}

/// The samples between the middles of two blocks that follow each other,
/// added to `ready`: `tail` is the first's second half and `middle` the
/// middle half of the second's transform (`Imdct::middle`), either empty
/// for silence; `before` and `length` are their lengths and `window` the
/// rising half of the shorter one's window.
fn join(
    ready: &mut Vec<f32>,
    tail: &[f32],
    middle: &[f32],
    before: usize,
    length: usize,
    window: &[f32],
) {
    let start = ready.len();
    let span = (before + length) / 2;
    ready.resize(start + span, 0.0);
    let target = &mut ready[start..];
    let overlap = window.len();
    let overlap_at = (before - overlap) / 2;
    if !tail.is_empty() {
        target[..overlap_at].copy_from_slice(&tail[..overlap_at]);
        let falling = tail[overlap_at..overlap_at + overlap].iter();
        for ((target, sample), window) in target[overlap_at..]
            .iter_mut()
            .zip(falling)
            .zip(window.iter().rev())
        {
            *target = sample * window;
        }
    }
    if !middle.is_empty() {
        // The block's first half is odd about its middle: its second
        // quarter is the start of `middle`, its first that one mirrored
        // and turned over.
        let (near, _) = middle.split_at(length / 2);
        let from = (length - overlap) / 2;
        let half = overlap / 2;
        let (rising, risen) = window.split_at(half);
        let overlapped = &mut target[overlap_at..];
        // `from` samples of the first quarter lie before the window.
        let mirrored = near.iter().rev().skip(from);
        for ((target, sample), window) in overlapped.iter_mut().zip(mirrored).zip(rising) {
            *target -= sample * window;
        }
        let onward = overlapped[half..].iter_mut().zip(near);
        for ((target, sample), window) in onward.zip(risen) {
            *target += sample * window;
        }
        target[overlap_at + overlap..].copy_from_slice(&near[half..]);
    }
}

impl Decoder {
    /// A decoder of the stream `format` (a WAVEFORMATEX and what follows
    /// it) describes.
    pub fn new(format: &[u8]) -> Result<Decoder, AudioError> {
        let format = WaveFormat::parse(format)
            .ok_or_else(|| AudioError::malformed("the WMA stream's description is cut short"))?;
        let setup = Setup::new(&format)?;
        let transforms = (0..setup.block_sizes)
            .map(|shift| {
                let length = setup.frame_length() >> shift;
                (Imdct::new(length, SCALE), sine_window(2 * length))
            })
            .collect();
        let joints = (0..setup.channels)
            .map(|_| Joint {
                ready: Vec::new(),
                tail: Vec::new(),
            })
            .collect();
        Ok(Decoder {
            spectra: Spectra::new(&setup),
            transforms,
            joints,
            before: None,
            announced: None,
            carry: Carry::default(),
            frame: 0,
            settling: 0,
            damaged: 0,
            middle: vec![0.0; setup.frame_length()],
            setup,
        })
    }

    pub fn setup(&self) -> &Setup {
        &self.setup
    }

    /// Frames given as silence because they could not be decoded.
    pub fn damaged(&self) -> u64 {
        self.damaged
    }

    /// The next packet does not follow the last: its first sample is
    /// number `sample` of what the stream decodes to.
    pub fn reset(&mut self, sample: u64) {
        self.spectra.reset();
        self.interrupt();
        for joint in &mut self.joints {
            joint.ready.clear();
        }
        self.carry.there = false;
        self.frame = sample / self.setup.frame_length() as u64;
        // From the first packet on nothing is missing.
        self.settling = if sample == 0 { 0 } else { SETTLING };
    }

    /// The next block follows none.
    fn interrupt(&mut self) {
        self.before = None;
        self.announced = None;
        for joint in &mut self.joints {
            joint.tail.clear();
        }
    }

    /// Decodes the packets in `bytes` (one, or several end to end) and
    /// adds their samples to `planes`, one a channel. Bytes after the last
    /// whole packet are left; no bytes at all give the last overlap.
    pub fn decode(&mut self, bytes: &[u8], planes: &mut [Vec<f32>]) {
        if bytes.is_empty() {
            self.last_overlap();
            self.give(planes);
            return;
        }
        for packet in bytes.chunks_exact(self.setup.packet_bytes) {
            if self.setup.reservoir {
                self.reservoir_packet(packet, planes);
            } else {
                self.announced = None;
                let mut reader = BitReader::new(packet);
                let sound = self.frame(&mut reader, packet.len() * 8);
                self.settle(sound, planes);
            }
            self.settling = self.settling.saturating_sub(1);
        }
    }

    /// Gives the frame just decoded, or silence where it is damaged.
    fn settle(&mut self, sound: Result<(), Damaged>, planes: &mut [Vec<f32>]) -> bool {
        if sound.is_err() {
            if self.settling == 0 {
                self.damaged += 1;
            }
            self.interrupt();
        }
        self.give(planes);
        sound.is_ok()
    }

    fn reservoir_packet(&mut self, packet: &[u8], planes: &mut [Vec<f32>]) {
        let limit = packet.len() * 8;
        let mut reader = BitReader::new(packet);
        let number = reader.read(4);
        let frames = reader.read(4);
        if self.carry.there && self.carry.next != number {
            // A packet is missing: what was begun has no end.
            self.carry.there = false;
            if frames > 0 && self.settling == 0 {
                self.damaged += 1;
            }
        }
        self.carry.next = (number + 1) % 16;
        if frames == 0 {
            // The middle of a frame longer than a packet.
            if self.carry.bytes.len() + packet.len() > LARGEST_CARRY {
                self.carry.there = false;
            }
            if self.carry.there {
                self.carry.bytes.extend_from_slice(&packet[1..]);
            }
            return;
        }
        let offset = reader.read(self.setup.offset_bits) as usize;
        let first = reader.position() + offset;
        let mut whole = first <= limit;
        if self.carry.there && whole {
            let mut carry = std::mem::take(&mut self.carry);
            let end = carry.bytes.len() * 8 + offset;
            let mut left = offset;
            while left > 0 {
                let count = left.min(8);
                let bits = reader.read(count as u32) << (8 - count);
                carry.bytes.push(bits as u8);
                left -= count;
            }
            let mut carried = BitReader::new(&carry.bytes);
            carried.set_position(carry.start);
            let sound = self.frame(&mut carried, end);
            carry.there = false;
            self.carry = carry;
            self.settle(sound, planes);
        } else {
            self.interrupt();
            self.give(planes);
        }
        reader.set_position(first);
        self.announced = None;
        for _ in 1..frames {
            let sound = if whole {
                self.frame(&mut reader, limit)
            } else {
                Err(Damaged)
            };
            // Where the next starts is not known after a damaged one.
            whole &= self.settle(sound, planes);
        }
        self.carry.bytes.clear();
        self.carry.there = whole;
        if whole {
            let position = reader.position();
            self.carry
                .bytes
                .extend_from_slice(packet.get(position / 8..).unwrap_or(&[]));
            self.carry.start = position % 8;
        }
    }

    /// Decodes the frame at `reader`, which must end before bit `limit`:
    /// its samples, but for the last overlap, go to each channel's
    /// `ready`.
    fn frame(&mut self, reader: &mut BitReader<'_>, limit: usize) -> Result<(), Damaged> {
        let length = self.setup.frame_length();
        let unstarted = u64::from(self.setup.reservoir);
        let frames = self.frame.wrapping_sub(unstarted);
        let mut noise_at = (frames as usize).wrapping_mul(length * self.setup.channels);
        let mut position = 0;
        while position < length {
            let shift = self.block_shift(reader)?;
            let block = length >> shift;
            if position + block > length {
                return Err(Damaged);
            }
            self.spectra.read(reader, &self.setup, shift, noise_at)?;
            if reader.position() > limit {
                return Err(Damaged);
            }
            self.transform(shift);
            position += block;
            noise_at = noise_at.wrapping_add(block * self.setup.channels);
        }
        Ok(())
    }

    /// The length of the next block, as a shift from the frame's. Each
    /// states the one after it; a packet's first frame starts by stating
    /// the one before and its own.
    fn block_shift(&mut self, reader: &mut BitReader<'_>) -> Result<usize, Damaged> {
        if self.setup.size_bits == 0 {
            return Ok(0);
        }
        let sizes = self.setup.block_sizes;
        let mut stated = || {
            let shift = reader.read(self.setup.size_bits) as usize;
            if shift < sizes {
                Ok(shift)
            } else {
                Err(Damaged)
            }
        };
        let shift = match self.announced {
            Some((_, next)) => next,
            None => {
                stated()?;
                stated()?
            }
        };
        let next = stated()?;
        self.announced = Some((shift, next));
        Ok(shift)
    }

    /// Turns the block just read to samples and joins it to the one
    /// before.
    fn transform(&mut self, shift: usize) {
        let frame_length = self.setup.frame_length();
        let length = frame_length >> shift;
        // A block that follows none starts at its middle; before it is
        // silence.
        let before = self.before;
        let overlap_shift = before.map_or(shift, |before| {
            shift.max((frame_length / before).ilog2() as usize)
        });
        for (channel, joint) in self.joints.iter_mut().enumerate() {
            let coded = self.spectra.coded[channel];
            let Some((transform, _)) = self.transforms.get_mut(shift) else {
                return;
            };
            if coded {
                transform.middle(&self.spectra.channels[channel], &mut self.middle);
            }
            let middle = if coded { &self.middle[..length] } else { &[] };
            match before {
                Some(before) => join(
                    &mut joint.ready,
                    &joint.tail,
                    middle,
                    before,
                    length,
                    &self.transforms[overlap_shift].1,
                ),
                None => joint.ready.resize((frame_length + length) / 2, 0.0),
            }
            joint.tail.clear();
            if coded {
                // The second half is even about its middle.
                let far = &middle[length / 2..];
                joint.tail.extend_from_slice(far);
                joint.tail.extend(far.iter().rev());
            }
        }
        self.before = Some(length);
    }

    /// After the last block: its second half under its window.
    fn last_overlap(&mut self) {
        let Some(before) = self.before else {
            return;
        };
        let shift = (self.setup.frame_length() / before).ilog2() as usize;
        let next = self.announced.map_or(shift, |(_, next)| next).max(shift);
        let length = self.setup.frame_length() >> next;
        for joint in &mut self.joints {
            let window = &self.transforms[next].1;
            join(&mut joint.ready, &joint.tail, &[], before, length, window);
        }
        self.interrupt();
    }

    /// Moves a frame of finished samples to `planes`, silence where there
    /// are too few.
    fn give(&mut self, planes: &mut [Vec<f32>]) {
        let length = self.setup.frame_length();
        for (joint, plane) in self.joints.iter_mut().zip(planes) {
            if joint.ready.len() < length {
                joint.ready.resize(length, 0.0);
            }
            plane.extend_from_slice(&joint.ready[..length]);
            joint.ready.drain(..length);
        }
        self.frame += 1;
    }
}
