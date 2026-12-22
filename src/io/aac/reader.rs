//! Reading a file of ADTS frames (`.aac`): the frames found one after
//! another, each decoded and handed to the sink as 16-bit samples.

use super::config::{AdtsHeader, Config, Program};
use super::decode::Decoder;
use crate::audio::metadata::MAX_BYTES;
use crate::audio::{AudioError, AudioSink, Block, Metadata, Notes, SampleFormat, Source, Spec};
use crate::io::id3;
use crate::io::mp3::bits::BitReader;

/// The bytes read from the file at a time: several of the largest
/// frames (8191 bytes).
const WINDOW: usize = 1 << 16;

/// Decoded planes on their way to a sink as interleaved 16-bit samples:
/// rounded, clipped at full scale, without the frames at the start that
/// are not the audio's and none past the stream's stated length.
pub struct Pcm16 {
    /// Frames still to drop from the start.
    skip: u64,
    /// Frames still to give, when the length is known.
    left: Option<u64>,
    pending: Vec<i32>,
    pub clipped: u64,
}

impl Pcm16 {
    pub fn new(skip: u64, frames: Option<u64>) -> Pcm16 {
        Pcm16 {
            skip,
            left: frames,
            pending: Vec::new(),
            clipped: 0,
        }
    }

    /// Hands the first `frames` of each of `planes` to `sink`.
    pub fn take(
        &mut self,
        planes: &[Vec<f32>],
        frames: usize,
        sink: &mut dyn AudioSink,
    ) -> Result<(), AudioError> {
        let dropped = self.skip.min(frames as u64) as usize;
        self.skip -= dropped as u64;
        let mut end = frames;
        if let Some(left) = self.left.as_mut() {
            let given = (*left).min((frames - dropped) as u64);
            *left -= given;
            end = dropped + given as usize;
        }
        if end <= dropped || planes.is_empty() {
            return Ok(());
        }
        self.pending.clear();
        self.pending.resize((end - dropped) * planes.len(), 0);
        let width = planes.len();
        let mut clipped = 0u64;
        if let [left, right] = planes
            && let (Some(left), Some(right)) = (left.get(dropped..end), right.get(dropped..end))
        {
            // A pair in one pass, with no stride to get in the way.
            // The clipped are counted in 32 bits over a run of it.
            const RUN: usize = 1024;
            let runs = self.pending.chunks_mut(2 * RUN);
            for ((pairs, left), right) in runs.zip(left.chunks(RUN)).zip(right.chunks(RUN)) {
                let mut run_clipped = 0u32;
                let pairs = pairs.chunks_exact_mut(2);
                for ((pair, left), right) in pairs.zip(left).zip(right) {
                    let (first, first_clipped) = to_16_bits(*left);
                    let (second, second_clipped) = to_16_bits(*right);
                    pair[0] = first;
                    pair[1] = second;
                    run_clipped += first_clipped + second_clipped;
                }
                clipped += u64::from(run_clipped);
            }
        } else {
            for (channel, plane) in planes.iter().enumerate() {
                let Some(samples) = plane.get(dropped..end) else {
                    continue;
                };
                let slots = self.pending.iter_mut().skip(channel).step_by(width);
                for (slot, sample) in slots.zip(samples) {
                    let (value, was_clipped) = to_16_bits(*sample);
                    *slot = value;
                    clipped += u64::from(was_clipped);
                }
            }
        }
        self.clipped += clipped;
        sink.block(Block::Int(&self.pending))?;
        Ok(())
    }

    /// Frames the stream stated and the decoder did not give: silence
    /// to end the stream at its length.
    pub fn pad(&mut self, channels: usize, sink: &mut dyn AudioSink) -> Result<(), AudioError> {
        let Some(mut left) = self.left.take() else {
            return Ok(());
        };
        let silence = vec![0i32; 4096 * channels.max(1)];
        while left > 0 {
            let frames = left.min(4096) as usize;
            sink.block(Block::Int(&silence[..frames * channels]))?;
            left -= frames as u64;
        }
        Ok(())
    }
}

/// The file's bytes, a window at a time.
struct Feed<'s, 'a> {
    source: &'s mut Source<'a>,
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    at_end: bool,
}

impl Feed<'_, '_> {
    fn held(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    /// Reads until `count` bytes are held, or the file ends. Whether
    /// they are.
    fn ensure(&mut self, count: usize) -> Result<bool, AudioError> {
        if self.end - self.start >= count {
            return Ok(true);
        }
        if self.at_end {
            return Ok(false);
        }
        self.bytes.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        let read = self.source.fill(&mut self.bytes[self.end..])?;
        self.at_end = self.end + read < self.bytes.len();
        self.end += read;
        Ok(self.end >= count)
    }

    fn skip(&mut self, count: usize) {
        self.start = (self.start + count).min(self.end);
    }
}

/// The decoder for the stream a first frame starts: its header says
/// the arrangement, or its first element does; the frame says whether
/// the stream has band replication and parametric stereo.
fn decoder_for(header: &AdtsHeader, payload: &[u8]) -> Result<Decoder, AudioError> {
    let setup = Config::from_adts(header);
    if header.channel_config != 0 {
        let mut config = Config::parse(&setup)?;
        config.settle(payload);
        return Decoder::with_config(config);
    }
    // No numbered arrangement: the frame starts with a program
    // configuration.
    let mut reader = BitReader::new(payload);
    if reader.read(3) != 5 {
        return Err(AudioError::unsupported(
            "the AAC stream does not say how its channels are arranged",
        ));
    }
    let program = Program::read(&mut reader, 0);
    if reader.position() > payload.len() * 8 {
        return Err(AudioError::malformed(
            "the AAC stream's program configuration is cut short",
        ));
    }
    // The setup of a stereo stream, for its other fields.
    let mut stereo = setup;
    stereo[1] |= 2 << 3;
    let mut config = Config::parse(&stereo)?;
    config.channel_config = 0;
    config.program = Some(program);
    config.settle(payload);
    Decoder::with_config(config)
}

/// Finds the frames of one stream: what passes for a header, held
/// whole, and followed by another (or the file's end) where it is the
/// first.
#[derive(Default)]
struct Framer {
    first: Option<AdtsHeader>,
    /// Bytes passed over that were no frame of the stream.
    passed: u64,
    cut_short: bool,
}

impl Framer {
    /// The next frame's header, the frame held whole at the feed's
    /// start; None after the last.
    fn next(&mut self, feed: &mut Feed<'_, '_>) -> Result<Option<AdtsHeader>, AudioError> {
        loop {
            if !feed.ensure(AdtsHeader::BYTES)? {
                self.passed += feed.held().len() as u64;
                let rest = feed.held().len();
                feed.skip(rest);
                return Ok(None);
            }
            let first = self.first;
            let header = AdtsHeader::parse(feed.held())
                .filter(|header| first.is_none_or(|first| first.same_stream(header)));
            let Some(header) = header else {
                // On to the next byte that could start a header.
                let held = feed.held();
                let onward = held[1..].iter().position(|byte| *byte == 0xFF);
                let step = onward.map_or(held.len(), |position| position + 1);
                self.passed += step as u64;
                feed.skip(step);
                continue;
            };
            // A frame is one when another, or the file's end, follows it.
            let whole = feed.ensure(header.frame_bytes + AdtsHeader::BYTES)?;
            let held = feed.held();
            if held.len() < header.frame_bytes {
                if self.first.is_some() {
                    self.cut_short = true;
                    let rest = held.len();
                    feed.skip(rest);
                    return Ok(None);
                }
                self.passed += 1;
                feed.skip(1);
                continue;
            }
            if whole && self.first.is_none() {
                let next = AdtsHeader::parse(&held[header.frame_bytes..]);
                if !next.is_some_and(|next| next.same_stream(&header)) {
                    self.passed += 1;
                    feed.skip(1);
                    continue;
                }
            }
            self.first.get_or_insert(header);
            return Ok(Some(header));
        }
    }
}

/// Reads an ADTS file from `source` into `sink`.
pub fn read_aac(source: &mut Source<'_>, sink: &mut dyn AudioSink) -> Result<Notes, AudioError> {
    let mut notes = Notes::default();
    let mut metadata = Metadata::default();
    let mut feed = Feed {
        source,
        bytes: vec![0; WINDOW],
        start: 0,
        end: 0,
        at_end: false,
    };
    // Some files start with an ID3 tag.
    feed.ensure(10)?;
    if let Some(length) = id3::tag_length(feed.held()) {
        if length as u64 > MAX_BYTES {
            return Err(AudioError::malformed(
                "the file's ID3 tag declares a size too large to hold",
            ));
        }
        let mut tag = feed.held().to_vec();
        if tag.len() < length {
            let rest = feed
                .source
                .read_bytes((length - tag.len()) as u64, MAX_BYTES)?;
            tag.extend_from_slice(&rest);
            feed.start = 0;
            feed.end = 0;
        } else {
            tag.truncate(length);
            feed.skip(length);
        }
        metadata = id3::read_id3(&tag, &mut notes);
    }
    // A file that can be read twice is counted first, so that the
    // writer knows the length before the samples come.
    let mut total = None;
    if feed.source.can_seek() {
        let held = (feed.end - feed.start) as u64;
        let start = feed.source.position() - held;
        let mut census = Framer::default();
        let mut blocks = 0u64;
        while let Some(header) = census.next(&mut feed)? {
            blocks += header.blocks as u64;
            feed.skip(header.frame_bytes);
        }
        total = Some(blocks);
        feed.source.seek_to(start)?;
        feed.start = 0;
        feed.end = 0;
        feed.at_end = false;
    }
    let mut framer = Framer::default();
    let mut decoder: Option<Decoder> = None;
    let mut output: Option<Pcm16> = None;
    let mut planes: Vec<Vec<f32>> = Vec::new();
    let mut damaged = 0u64;
    while let Some(header) = framer.next(&mut feed)? {
        let frame = &feed.held()[..header.frame_bytes];
        let payload = frame.get(header.payload_start()..).unwrap_or(&[]);
        if decoder.is_none() {
            decoder = Some(decoder_for(&header, payload)?);
        }
        let Some(decoder) = decoder.as_mut() else {
            break;
        };
        if planes.is_empty() {
            planes = vec![Vec::new(); usize::from(decoder.channels())];
        }
        let frames = match decoder.decode_blocks(payload, header.blocks, &mut planes) {
            Ok(frames) => frames,
            Err(AudioError::Unsupported(message)) => return Err(AudioError::Unsupported(message)),
            Err(_) => {
                damaged += 1;
                let frames = decoder.max_frames() * header.blocks;
                for plane in &mut planes {
                    plane.clear();
                    plane.resize(frames, 0.0);
                }
                frames
            }
        };
        if output.is_none() {
            // The decoder knows the stream's shape once it has decoded
            // a frame of it, and the frames a block gives.
            let block_frames = decoder.max_frames() as u64;
            total = total.map(|blocks| blocks * block_frames);
            let spec = Spec {
                channels: decoder.channels(),
                sample_rate: decoder.sample_rate(),
                format: SampleFormat::Int(16),
                layout: decoder.layout(),
                frames: total,
            };
            sink.start(&spec, &metadata)?;
            output = Some(Pcm16::new(0, total));
        }
        if let Some(output) = output.as_mut() {
            output.take(&planes, frames, sink)?;
        }
        feed.skip(header.frame_bytes);
    }
    let passed = framer.passed;
    let cut_short = framer.cut_short;
    let (Some(decoder), Some(mut output)) = (decoder, output) else {
        return Err(AudioError::malformed("the file holds no AAC audio"));
    };
    output.pad(usize::from(decoder.channels()), sink)?;
    sink.finish()?;
    if passed > 0 {
        notes.warn(format!(
            "{passed} bytes between the AAC file's frames are not audio and are passed over"
        ));
    }
    if cut_short {
        notes.warn("the AAC file's last frame is cut short and is dropped");
    }
    if damaged > 0 {
        notes.warn(format!("{damaged} damaged AAC frames are silence"));
    }
    if output.clipped > 0 {
        notes.warn(format!(
            "{} samples beyond full scale were clipped",
            output.clipped
        ));
    }
    for note in decoder.notes() {
        notes.lose(*note);
    }
    Ok(notes)
}

/// A sample at full scale 1.0 as a 16-bit integer, rounded half to
/// even, and one where it had to be clipped, zero where not
/// (not-a-number is silence, and clipped). As `(sample *
/// 32768.0).round_ties_even()` clamped and cast, with no call, no
/// conversion and no branch: x86-64's baseline has no instruction for the
/// rounding, and the call was a tenth of decoding. Held to 16 bits'
/// range first, adding 1.5 * 2^23 leaves the integer, rounded ties to
/// even (the default rounding), in the low bits of the float's mantissa.
/// Written as comparisons that are one instruction each, which
/// `f32::clamp` and `f32::max` are not.
#[inline]
fn to_16_bits(sample: f32) -> (i32, u32) {
    const SHIFT: f32 = 12_582_912.0;
    const LEAST: f32 = -32768.0;
    const MOST: f32 = 32767.0;
    let scaled = sample * 32768.0;
    // What rounds to a value in range; -32768.5 does, to even.
    let fits = (LEAST - 0.5..MOST + 0.5).contains(&scaled);
    let held = if scaled.is_nan() { 0.0 } else { scaled };
    let held = if held > LEAST { held } else { LEAST };
    let held = if held < MOST { held } else { MOST };
    let rounded = ((held + SHIFT).to_bits() as i32).wrapping_sub(SHIFT.to_bits() as i32);
    (rounded, u32::from(!fits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_round_half_to_even_and_clip() {
        let step = 1.0 / 32768.0;
        let ends = [0.0f32, 1.0, -1.0, 32766.5 * step, 32767.5 * step];
        let ends = ends
            .into_iter()
            .chain([-32767.5 * step, -32768.5 * step, -32769.0 * step]);
        let far = [2.0f32, -2.0, 1e30, -1e30, f32::INFINITY, f32::NEG_INFINITY];
        // Every sixteenth of a step around zero, for the ties.
        let near = (-400..400).map(|at| at as f32 * step / 16.0);
        for sample in ends.chain(far).chain(near) {
            for sample in [
                sample,
                sample * (1.0 + f32::EPSILON),
                sample * (1.0 - f32::EPSILON),
            ] {
                let rounded = (sample * 32768.0).round_ties_even();
                let held = rounded.clamp(-32768.0, 32767.0);
                let expected = (held as i32, u32::from(held != rounded));
                assert_eq!(to_16_bits(sample), expected, "{sample}");
            }
        }
        assert_eq!(to_16_bits(f32::NAN), (0, 1));
    }
}
