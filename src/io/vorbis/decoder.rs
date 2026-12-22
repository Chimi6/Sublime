//! Decoding audio packets (section 4.3): the mode and window, each
//! channel's floor, the residues, the coupling undone, the floor
//! multiplied back in, the inverse transform, and the lap with the
//! block before.

use super::bits::{BitReader, ilog};
use super::mdct::Imdct;
use super::residue::{Scratch, Submap};
use super::setup::{Identification, Setup};
use crate::audio::AudioError;

/// A Vorbis I stream's decoder: built from the stream's header packets,
/// then given its audio packets in order.
///
/// ```text
/// let mut decoder = Decoder::new(identification, comment, setup)?;
/// let mut planes = Vec::new();
/// for packet in packets {
///     let frames = decoder.decode(packet, &mut planes)?;
///     // planes[channel][..frames]
/// }
/// ```
///
/// A block overlaps the one before it, so a packet completes the frames
/// from the middle of the previous block to the middle of its own: the
/// first packet (and the first after `reset`) yields none. The channels
/// are in Vorbis's order (for 5.1: front left, centre, front right,
/// rear left, rear right, LFE), and what a stream's granule positions
/// say about samples to drop at its start and end is the caller's to
/// apply.
pub struct Decoder {
    identification: Identification,
    setup: Setup,
    /// The transform of the short and of the long block.
    transforms: [Imdct; 2],
    /// The rising half of the short and of the long window.
    slopes: [Vec<f32>; 2],
    /// Each channel's floor curve, then its spectrum.
    floors: Vec<Vec<f32>>,
    spectra: Vec<Vec<f32>>,
    /// Whether each channel has a floor in the block at hand.
    used: Vec<bool>,
    /// The second half of each channel's last block, windowed.
    previous: Vec<Vec<f32>>,
    /// The size of the last block; `None` before the first.
    previous_size: Option<usize>,
    left: Vec<f32>,
    right: Vec<f32>,
    residue: Scratch,
    /// The channels of the submap at hand, and which of them carry no
    /// residue.
    submap_channels: Vec<usize>,
    submap_skip: Vec<bool>,
    coefficients: Vec<f32>,
}

/// The rising half of the Vorbis window of `size` samples:
/// `sin(pi/2 sin^2((i + 1/2) / size * pi))`.
fn slope(size: usize) -> Vec<f32> {
    (0..size / 2)
        .map(|index| {
            let inner = ((index as f64 + 0.5) / size as f64 * std::f64::consts::PI).sin();
            (std::f64::consts::FRAC_PI_2 * inner * inner).sin() as f32
        })
        .collect()
}

impl Decoder {
    /// A decoder for the stream whose three header packets these are:
    /// the identification, comment and setup headers, as an Ogg stream
    /// starts with them or as Matroska's CodecPrivate laces them. The
    /// comment header is only checked for being one.
    pub fn new(identification: &[u8], comment: &[u8], setup: &[u8]) -> Result<Decoder, AudioError> {
        let identification = Identification::read(identification)?;
        let is_comment = comment
            .strip_prefix(&[3])
            .is_some_and(|rest| rest.starts_with(b"vorbis"));
        if !is_comment {
            return Err(AudioError::malformed(
                "the Vorbis headers are damaged: the second packet is not a comment header",
            ));
        }
        let setup = Setup::read(setup, &identification)?;
        let [short, long] = identification.blocksizes;
        let channels = identification.channels;
        let half = long / 2;
        Ok(Decoder {
            identification,
            setup,
            transforms: [Imdct::new(short), Imdct::new(long)],
            slopes: [slope(short), slope(long)],
            floors: vec![vec![0.0; half]; channels],
            spectra: vec![vec![0.0; half]; channels],
            used: vec![false; channels],
            previous: vec![vec![0.0; half]; channels],
            previous_size: None,
            left: vec![0.0; half],
            right: vec![0.0; half],
            residue: Scratch::default(),
            submap_channels: Vec::with_capacity(channels),
            submap_skip: Vec::with_capacity(channels),
            coefficients: Vec::new(),
        })
    }

    /// Frames a second.
    pub fn sample_rate(&self) -> u32 {
        self.identification.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.identification.channels
    }

    /// The short and the long block size, in frames.
    pub fn blocksizes(&self) -> [usize; 2] {
        self.identification.blocksizes
    }

    /// The size of the block `packet` holds, from its first bits;
    /// `None` for a packet `decode` passes over.
    pub fn block_size(&self, packet: &[u8]) -> Option<usize> {
        let shape = self.start(&mut BitReader::new(packet))?;
        Some(self.identification.blocksizes[usize::from(shape.long)])
    }

    /// Forgets the block before: the next packet yields no frames, as
    /// the first did. For a seek, after which the packets no longer
    /// follow one another.
    pub fn reset(&mut self) {
        self.previous_size = None;
    }

    /// Decodes one audio packet. `out` is made one vector a channel,
    /// each holding the frames this packet completes: none for the
    /// first packet after `new` or `reset`, and a quarter of the last
    /// block's size plus a quarter of this one's after that. Samples
    /// are floats with full scale at 1.0 and are not clipped. The count
    /// of frames is returned.
    ///
    /// A packet that is not audio (a header), is empty, or names a mode
    /// the stream does not have is passed over: no frames, and the
    /// decoder as it was. A packet that ends early is decoded as far as
    /// it goes, as the format defines.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<Vec<f32>>) -> Result<usize, AudioError> {
        let channels = self.identification.channels;
        out.resize_with(channels, Vec::new);
        for plane in out.iter_mut() {
            plane.clear();
        }
        let mut reader = BitReader::new(packet);
        let Some(shape) = self.start(&mut reader) else {
            return Ok(0);
        };
        let size = self.identification.blocksizes[usize::from(shape.long)];
        let half = size / 2;
        self.decode_spectra(&mut reader, &shape, half);

        let short = self.identification.blocksizes[0];
        let frames = match self.previous_size {
            Some(previous) => previous / 4 + size / 4,
            None => 0,
        };
        for channel in 0..channels {
            let left = &mut self.left[..half];
            let right = &mut self.right[..half];
            if self.used[channel] {
                let transform = &mut self.transforms[usize::from(shape.long)];
                transform.inverse(&self.spectra[channel][..half], left, right);
                // The window: the slope of this block's own size, or of
                // the short one where the neighbour is short.
                if shape.long && !shape.previous_long {
                    let start = size / 4 - short / 4;
                    left[..start].fill(0.0);
                    let lapped = &mut left[start..start + short / 2];
                    for (sample, weight) in lapped.iter_mut().zip(&self.slopes[0]) {
                        *sample *= weight;
                    }
                } else {
                    let slope = &self.slopes[usize::from(shape.long)];
                    for (sample, weight) in left.iter_mut().zip(slope) {
                        *sample *= weight;
                    }
                }
                if shape.long && !shape.next_long {
                    let start = size / 4 - short / 4;
                    let lapped = &mut right[start..start + short / 2];
                    for (sample, weight) in lapped.iter_mut().zip(self.slopes[0].iter().rev()) {
                        *sample *= weight;
                    }
                    right[start + short / 2..].fill(0.0);
                } else {
                    let slope = &self.slopes[usize::from(shape.long)];
                    for (sample, weight) in right.iter_mut().zip(slope.iter().rev()) {
                        *sample *= weight;
                    }
                }
            } else {
                left.fill(0.0);
                right.fill(0.0);
            }
            if let Some(previous_size) = self.previous_size {
                // The blocks meet with the three-quarter point of the
                // last on the quarter point of this one; what is
                // finished runs from the middle of the last to the
                // middle of this.
                let plane = &mut out[channel];
                let before = &self.previous[channel][..previous_size / 2];
                if previous_size > size {
                    let alone = previous_size / 4 - size / 4;
                    plane.extend_from_slice(&before[..alone]);
                    let lapped = before[alone..alone + half].iter().zip(left.iter());
                    plane.extend(lapped.map(|(before, now)| before + now));
                } else {
                    let skipped = size / 4 - previous_size / 4;
                    let lapped = before.iter().zip(left[skipped..].iter());
                    plane.extend(lapped.map(|(before, now)| before + now));
                    plane.extend_from_slice(&left[skipped + previous_size / 2..]);
                }
            }
            self.previous[channel][..half].copy_from_slice(right);
        }
        self.previous_size = Some(size);
        Ok(frames)
    }

    /// The packet's first bits: that it is audio, its mode, and for a
    /// long block whether its neighbours are long. `None` for a packet
    /// to pass over.
    fn start(&self, reader: &mut BitReader<'_>) -> Option<Shape> {
        if reader.flag()? {
            return None;
        }
        let mode_bits = ilog(self.setup.modes.len() as u32 - 1);
        let number = reader.read(mode_bits)? as usize;
        let mode = self.setup.modes.get(number)?;
        let mut shape = Shape {
            long: mode.long,
            mapping: usize::from(mode.mapping),
            previous_long: false,
            next_long: false,
        };
        if mode.long {
            shape.previous_long = reader.flag()?;
            shape.next_long = reader.flag()?;
        }
        Some(shape)
    }

    /// Sections 4.3.2 to 4.3.6: every channel's spectrum for the block,
    /// in `spectra`, and whether it has one, in `used`.
    fn decode_spectra(&mut self, reader: &mut BitReader<'_>, shape: &Shape, half: usize) {
        let setup = &self.setup;
        let Some(mapping) = setup.mappings.get(shape.mapping) else {
            self.used.fill(false);
            return;
        };
        let channels = self.identification.channels;
        for channel in 0..channels {
            let (floor, _) = mapping.submaps[usize::from(mapping.mux[channel])];
            self.used[channel] = setup.floors[usize::from(floor)].decode(
                reader,
                &setup.codebooks,
                shape.long,
                &mut self.coefficients,
                &mut self.floors[channel][..half],
            );
            self.spectra[channel][..half].fill(0.0);
        }
        // A channel without a floor still has a residue to read when it
        // is coupled with one that has.
        self.submap_skip.clear();
        self.submap_skip.extend(self.used.iter().map(|used| !*used));
        let no_residue = &mut self.submap_skip;
        for (magnitude, angle) in &mapping.coupling {
            let magnitude = usize::from(*magnitude);
            let angle = usize::from(*angle);
            if !no_residue[magnitude] || !no_residue[angle] {
                no_residue[magnitude] = false;
                no_residue[angle] = false;
            }
        }
        let mut skip_of_submap = [false; 256];
        for (number, (_, residue)) in mapping.submaps.iter().enumerate() {
            self.submap_channels.clear();
            let mut count = 0;
            for channel in 0..channels {
                if usize::from(mapping.mux[channel]) == number {
                    self.submap_channels.push(channel);
                    skip_of_submap[count] = self.submap_skip[channel];
                    count += 1;
                }
            }
            let submap = Submap {
                channels: &self.submap_channels,
                skip: &skip_of_submap[..count],
                half,
            };
            setup.residues[usize::from(*residue)].decode(
                reader,
                &setup.codebooks,
                &mut self.spectra,
                &submap,
                &mut self.residue,
            );
        }
        for (magnitude, angle) in mapping.coupling.iter().rev() {
            let magnitude = usize::from(*magnitude);
            let angle = usize::from(*angle);
            // Two different channels: the setup header was held to it.
            let (low, high) = (magnitude.min(angle), magnitude.max(angle));
            let (head, tail) = self.spectra.split_at_mut(high);
            let (first, second) = (&mut head[low][..half], &mut tail[0][..half]);
            let (magnitudes, angles) = if magnitude < angle {
                (first, second)
            } else {
                (second, first)
            };
            for (magnitude, angle) in magnitudes.iter_mut().zip(angles.iter_mut()) {
                let stated_magnitude = *magnitude;
                let stated_angle = *angle;
                if stated_magnitude > 0.0 {
                    if stated_angle > 0.0 {
                        *angle = stated_magnitude - stated_angle;
                    } else {
                        *angle = stated_magnitude;
                        *magnitude = stated_magnitude + stated_angle;
                    }
                } else if stated_angle > 0.0 {
                    *angle = stated_magnitude + stated_angle;
                } else {
                    *angle = stated_magnitude;
                    *magnitude = stated_magnitude - stated_angle;
                }
            }
        }
        for channel in 0..channels {
            if !self.used[channel] {
                continue;
            }
            let spectrum = &mut self.spectra[channel][..half];
            for (value, floor) in spectrum.iter_mut().zip(&self.floors[channel][..half]) {
                *value *= floor;
            }
        }
    }
}

/// What a packet's first bits say of its block.
struct Shape {
    long: bool,
    mapping: usize,
    /// For a long block: whether the block before and the block after
    /// are long too. A short neighbour is met with the short slope.
    previous_long: bool,
    next_long: bool,
}
