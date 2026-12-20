//! Reading an MP3 file: the tags around the audio, the frames found one
//! after another (past whatever lies between them), each decoded and
//! handed to the sink. What the encoder added to fill its first and last
//! frames is cut away when the file says how much that was, so the
//! samples that come out are the samples that went in.

use super::decode::Decoder;
use super::header::{Header, Info, read_info};
use super::tags::{APE_FOOTER_BYTES, ID3V1_BYTES, ape_size, read_ape, read_id3v1};
use crate::audio::metadata::MAX_BYTES;
use crate::audio::{AudioError, AudioSink, Block, Layout, Metadata, Notes, SampleFormat};
use crate::audio::{Source, Spec};
use crate::io::id3;

/// The samples a decoder's filters hold back: what comes out first is
/// this much older than what went in.
pub const DECODER_DELAY: u64 = 529;

/// The bytes read from the file at a time.
const WINDOW: usize = 1 << 16;

/// The most bytes one frame takes: a free-format frame at the highest
/// rate anything writes.
const MAX_FRAME: usize = 1 << 13;

/// The frames gathered before the sink is handed a block.
const BLOCK_SAMPLES: usize = 1152 * 4;

/// The file's bytes, a window at a time. The source is lent to each
/// call, so a feed outlives a borrow of it (`packets`: a file read as
/// its slices arrive). A read that has to wait (`audio::window`) leaves
/// the feed as it was: the call is made again.
pub(super) struct Feed {
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    at_end: bool,
}

impl Feed {
    pub(super) fn new() -> Feed {
        Feed {
            bytes: vec![0; WINDOW],
            start: 0,
            end: 0,
            at_end: false,
        }
    }

    pub(super) fn held(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    /// Forgets what is held: the source was moved.
    pub(super) fn restart(&mut self) {
        self.start = 0;
        self.end = 0;
        self.at_end = false;
    }

    /// Reads until `count` bytes are held, or the file ends. Whether
    /// they are.
    fn ensure(&mut self, source: &mut Source<'_>, count: usize) -> Result<bool, AudioError> {
        if self.end - self.start >= count {
            return Ok(true);
        }
        if self.at_end {
            return Ok(false);
        }
        self.bytes.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        let read = source.fill(&mut self.bytes[self.end..])?;
        self.at_end = self.end + read < self.bytes.len();
        self.end += read;
        Ok(self.end >= count)
    }

    /// Passes over `count` bytes, held or not.
    pub(super) fn skip(&mut self, source: &mut Source<'_>, count: u64) -> Result<(), AudioError> {
        let held = (self.end - self.start) as u64;
        if count <= held {
            self.start += count as usize;
            return Ok(());
        }
        self.start = self.end;
        if !self.at_end {
            let wanted = count - held;
            let passed = source.skip(wanted)?;
            self.at_end = passed < wanted;
        }
        Ok(())
    }
}

/// Finds the frames of one stream in a file.
#[derive(Default, Clone)]
pub(super) struct Framer {
    /// The first frame's header: every later frame is of its stream.
    pub(super) first: Option<Header>,
    /// Whether the bytes at hand follow a frame directly.
    adjacent: bool,
    /// A free-format stream's frame size, without padding.
    free_bytes: Option<usize>,
    /// Bytes passed over that were neither frames nor tags.
    passed: u64,
    /// Headers of Layer I or II met where a frame was looked for.
    other_layers: u32,
    /// The last frame is cut short.
    cut_short: bool,
}

pub(super) fn header_at(bytes: &[u8], at: usize) -> Option<Header> {
    let field = bytes.get(at..at + 4)?;
    Header::parse([field[0], field[1], field[2], field[3]])
}

impl Framer {
    /// The header of the next frame and its length; the frame's bytes
    /// are then the first held. None at the end of the file.
    pub(super) fn next(
        &mut self,
        feed: &mut Feed,
        source: &mut Source<'_>,
    ) -> Result<Option<(Header, usize)>, AudioError> {
        loop {
            if !feed.ensure(source, 4)? {
                return Ok(None);
            }
            if self.pass_tag(feed, source)? {
                continue;
            }
            match self.frame_here(feed, source)? {
                Some(found) => {
                    self.adjacent = true;
                    if self.first.is_none() {
                        self.first = Some(found.0);
                    }
                    return Ok(Some(found));
                }
                None if self.cut_short => return Ok(None),
                None => {
                    // On to the next byte that could start a header.
                    let held = feed.held();
                    let onward = held[1..].iter().position(|byte| *byte == 0xFF);
                    let step = onward.map_or(held.len(), |position| position + 1);
                    self.passed += step as u64;
                    self.adjacent = false;
                    feed.skip(source, step as u64)?;
                }
            }
        }
    }

    /// Passes over a tag that lies between or after the frames.
    fn pass_tag(&mut self, feed: &mut Feed, source: &mut Source<'_>) -> Result<bool, AudioError> {
        let held = feed.held();
        let old_tag = held.starts_with(b"TAG") && self.adjacent;
        let new_tag = held.starts_with(b"ID3");
        let ape_tag = held.starts_with(b"APET");
        if old_tag {
            feed.skip(source, ID3V1_BYTES as u64)?;
            return Ok(true);
        }
        if new_tag {
            feed.ensure(source, 10)?;
            if let Some(length) = id3::tag_length(feed.held()) {
                feed.skip(source, length as u64)?;
                return Ok(true);
            }
        }
        if ape_tag {
            feed.ensure(source, APE_FOOTER_BYTES)?;
            if let Some(size) = ape_size(feed.held()) {
                feed.skip(source, (APE_FOOTER_BYTES + size) as u64)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The frame that starts at the first byte held, when one does.
    fn frame_here(
        &mut self,
        feed: &mut Feed,
        source: &mut Source<'_>,
    ) -> Result<Option<(Header, usize)>, AudioError> {
        let Some(header) = header_at(feed.held(), 0) else {
            return Ok(None);
        };
        if header.layer != 3 {
            self.other_layers += 1;
            return Ok(None);
        }
        if self.first.is_some_and(|first| !first.same_stream(&header)) {
            return Ok(None);
        }
        feed.ensure(source, 2 * MAX_FRAME)?;
        let held = feed.held();
        let length = match header.frame_bytes() {
            Some(length) => length,
            None => match self.free_length(&header, held) {
                Some(length) => length,
                None => return Ok(None),
            },
        };
        if length < header.main_offset() {
            return Ok(None);
        }
        let follows = self.adjacent && self.first.is_some();
        if held.len() < length {
            self.cut_short = follows;
            return Ok(None);
        }
        // A frame is one when another of its stream follows it, when it
        // follows one itself, or when the file ends with it.
        let next = header_at(held, length);
        let confirmed = next.is_some_and(|next| next.layer == 3 && header.same_stream(&next));
        let last = held.len() < length + 4;
        let rest = &held[length..];
        let tagged = [&b"TAG"[..], b"APET", b"ID3"]
            .iter()
            .any(|tag| rest.starts_with(tag));
        if confirmed || follows || last || tagged {
            return Ok(Some((header, length)));
        }
        Ok(None)
    }

    /// A free-format frame's length: the distance to the next header of
    /// its kind, which every frame of the stream then keeps.
    fn free_length(&mut self, header: &Header, held: &[u8]) -> Option<usize> {
        let padding = usize::from(header.padding);
        if let Some(base) = self.free_bytes {
            return Some(base + padding);
        }
        let matches = |at: usize| {
            header_at(held, at).filter(|next| {
                next.layer == 3
                    && next.bitrate_index == 0
                    && header.same_stream(next)
                    && next.mode == header.mode
            })
        };
        for distance in header.main_offset()..MAX_FRAME {
            let Some(next) = matches(distance) else {
                continue;
            };
            if distance < padding {
                continue;
            }
            let base = distance - padding;
            // The frame after must be where this size puts it, if the
            // file goes on that far.
            let after = distance + base + usize::from(next.padding);
            if held.len() >= after + 4 && matches(after).is_none() {
                continue;
            }
            self.free_bytes = Some(base);
            return Some(distance);
        }
        None
    }
}

/// What the scan before decoding learns: the audio frames, and whether
/// the first frame of the file describes the stream.
struct Census {
    frames: u64,
    first: Option<Header>,
}

/// Counts the stream's frames from the first byte held to the end of
/// the file.
fn count_frames(source: &mut Source<'_>) -> Result<Census, AudioError> {
    let mut feed = Feed::new();
    let mut framer = Framer::default();
    let mut frames = 0u64;
    let mut first = true;
    while let Some((header, length)) = framer.next(&mut feed, source)? {
        let describes = first && read_info(&header, &feed.held()[..length]).is_some();
        first = false;
        if !describes {
            frames += 1;
        }
        feed.skip(source, length as u64)?;
    }
    Ok(Census {
        frames,
        first: framer.first,
    })
}

/// Reads the tags a file keeps after its audio, by going there.
fn read_tail(source: &mut Source<'_>, metadata: &mut Metadata) -> Result<(), AudioError> {
    let Some(length) = source.length() else {
        return Ok(());
    };
    let mut end = length;
    let mut last = Metadata::default();
    if end >= ID3V1_BYTES as u64 {
        let mut tag = [0u8; ID3V1_BYTES];
        source.seek_to(end - ID3V1_BYTES as u64)?;
        source.read_exact(&mut tag)?;
        if tag.starts_with(b"TAG") {
            read_id3v1(&tag, &mut last);
            end -= ID3V1_BYTES as u64;
        }
    }
    if end >= APE_FOOTER_BYTES as u64 {
        let mut footer = [0u8; APE_FOOTER_BYTES];
        source.seek_to(end - APE_FOOTER_BYTES as u64)?;
        source.read_exact(&mut footer)?;
        let size = ape_size(&footer).map(|size| size as u64);
        if let Some(size) = size.filter(|size| *size >= APE_FOOTER_BYTES as u64 && *size <= end) {
            source.seek_to(end - size)?;
            let body = source.read_bytes(size - APE_FOOTER_BYTES as u64, MAX_BYTES)?;
            read_ape(&body, metadata);
        }
    }
    for tag in last.tags {
        metadata.add_if_absent(tag.key, tag.value);
    }
    Ok(())
}

/// How the reader treats the samples an encoder added around the audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trim {
    /// Cut away what the file's description frame says was added.
    Stated,
    /// Give every sample every frame decodes to.
    Nothing,
}

/// Reads an MP3 file into `sink` as 16-bit samples.
pub fn read_mp3(source: &mut Source<'_>, sink: &mut dyn AudioSink) -> Result<Notes, AudioError> {
    read_mp3_with(source, sink, Trim::Stated)
}

pub fn read_mp3_with(
    source: &mut Source<'_>,
    sink: &mut dyn AudioSink,
    trim: Trim,
) -> Result<Notes, AudioError> {
    let mut notes = Notes::default();
    let mut metadata = Metadata::default();
    // The tag at the front.
    let mut front = [0u8; 10];
    let got = source.fill(&mut front)?;
    let mut audio_start = 0u64;
    let mut carried: Vec<u8> = front[..got].to_vec();
    if let Some(length) = id3::tag_length(&front[..got]) {
        let rest = source.read_bytes((length - 10) as u64, MAX_BYTES)?;
        let mut tag = front.to_vec();
        tag.extend_from_slice(&rest);
        metadata = id3::read_id3(&tag, &mut notes);
        audio_start = length as u64;
        carried.clear();
    }
    let mut census = None;
    if source.can_seek() {
        read_tail(source, &mut metadata)?;
        source.seek_to(audio_start)?;
        carried.clear();
        census = Some(count_frames(source)?);
        source.seek_to(audio_start)?;
    }
    let mut feed = Feed::new();
    feed.bytes[..carried.len()].copy_from_slice(&carried);
    feed.end = carried.len();
    let mut framer = Framer::default();
    let mut stream: Option<Stream> = None;
    let mut decoder = Decoder::new();
    let mut info: Option<Info> = None;
    let mut first = true;
    let mut floats: Vec<f32> = Vec::new();
    while let Some((header, length)) = framer.next(&mut feed, source)? {
        let frame = &feed.held()[..length];
        if first {
            first = false;
            info = read_info(&header, frame);
            if info.is_some() {
                feed.skip(source, length as u64)?;
                continue;
            }
        }
        if stream.is_none() {
            let frames = census.as_ref().map(|census| census.frames);
            let started = Stream::start(&header, info, trim, frames, &metadata, sink)?;
            stream = Some(started);
        }
        let Some(stream) = stream.as_mut() else {
            continue;
        };
        floats.clear();
        let outcome = decoder.decode(&header, frame, &mut floats);
        stream.undecoded += u64::from(!outcome.decoded);
        stream.unchecked += u64::from(outcome.check_failed);
        stream.take(&floats, header.channels(), sink)?;
        feed.skip(source, length as u64)?;
    }
    let Some(mut stream) = stream else {
        if framer.other_layers > 1 {
            return Err(AudioError::unsupported(
                "MPEG audio Layer I and Layer II are not read, only Layer III (MP3)",
            ));
        }
        return Err(AudioError::malformed("the file holds no MP3 audio"));
    };
    if census.is_some_and(|census| census.first != framer.first) {
        return Err(AudioError::malformed("the MP3 changed while it was read"));
    }
    stream.finish(sink)?;
    if framer.passed > 0 {
        notes.warn(format!(
            "{} bytes between the MP3's frames are not audio and are passed over",
            framer.passed
        ));
    }
    if framer.cut_short {
        notes.warn("the MP3's last frame is cut short and is dropped");
    }
    if stream.undecoded > 0 {
        notes.warn(format!(
            "{} damaged MP3 frames are silence",
            stream.undecoded
        ));
    }
    if stream.unchecked > 0 {
        notes.warn(format!(
            "{} MP3 frames fail their checksum and are decoded as they are",
            stream.unchecked
        ));
    }
    if stream.clipped > 0 {
        notes.warn(format!(
            "{} samples beyond full scale were clipped",
            stream.clipped
        ));
    }
    if stream.remixed {
        notes.warn("the MP3 changes between mono and stereo; every frame is given the channels of the first");
    }
    Ok(notes)
}

/// A sample rounded to the nearest 16-bit value (halves away from zero),
/// and whether it was beyond full scale and clipped. The same as
/// `round` then `clamp`, in steps the compiler can vectorise: `round`
/// is a library call on the baseline x86-64, and so is a conversion to
/// an integer that saturates.
#[inline]
fn to_sixteen(sample: f32) -> (i32, bool) {
    /// One and a half times 2^23: added to a number within 2^22 it
    /// leaves the nearest whole number (halves to even) in the low bits.
    const MAGIC: f32 = 12_582_912.0;
    // Not a number is zero, and counted as clipped, as `round` and
    // `clamp` then a conversion make it.
    let missing = sample.is_nan();
    let limited = if missing {
        0.0
    } else {
        sample.clamp(-40_000.0, 40_000.0)
    };
    let even = (limited + MAGIC) - MAGIC;
    // Exact: what rounding to even took off, at most a half.
    let taken = limited - even;
    let up = f32::from(u8::from(taken == 0.5 && limited > 0.0));
    let down = f32::from(u8::from(taken == -0.5 && limited < 0.0));
    let rounded = even + up - down;
    let clipped = rounded.clamp(-32_768.0, 32_767.0);
    let value = (clipped + MAGIC).to_bits() as i32 - MAGIC.to_bits() as i32;
    (value, clipped != rounded || missing)
}

/// The decoded stream on its way to the sink.
struct Stream {
    channels: usize,
    /// Frames (of samples) still to drop from the front.
    skip: u64,
    /// Frames to hold back at the end.
    tail: usize,
    pending: Vec<i32>,
    undecoded: u64,
    unchecked: u64,
    clipped: u64,
    remixed: bool,
}

impl Stream {
    fn start(
        header: &Header,
        info: Option<Info>,
        trim: Trim,
        frames: Option<u64>,
        metadata: &Metadata,
        sink: &mut dyn AudioSink,
    ) -> Result<Stream, AudioError> {
        let stated = info
            .and_then(|info| info.delay)
            .filter(|delay| *delay != (0, 0));
        let (skip, tail) = match (trim, stated) {
            (Trim::Stated, Some((delay, padding))) => {
                let skip = u64::from(delay) + DECODER_DELAY;
                let tail = u64::from(padding).saturating_sub(DECODER_DELAY);
                (skip, tail)
            }
            _ => (0, 0),
        };
        let channels = header.channels();
        let total = frames.map(|frames| {
            let decoded = frames * header.samples() as u64;
            decoded.saturating_sub(skip).saturating_sub(tail)
        });
        let spec = Spec {
            channels: channels as u16,
            sample_rate: header.sample_rate(),
            format: SampleFormat::Int(16),
            layout: Layout::UNSPECIFIED,
            frames: total,
        };
        sink.start(&spec, metadata)?;
        Ok(Stream {
            channels,
            skip,
            tail: tail as usize,
            pending: Vec::new(),
            undecoded: 0,
            unchecked: 0,
            clipped: 0,
            remixed: false,
        })
    }

    #[inline]
    fn push(&mut self, sample: f32) {
        let (value, clipped) = to_sixteen(sample);
        self.clipped += u64::from(clipped);
        self.pending.push(value);
    }

    /// Takes one frame's samples, of `channels` channels.
    fn take(
        &mut self,
        samples: &[f32],
        channels: usize,
        sink: &mut dyn AudioSink,
    ) -> Result<(), AudioError> {
        let frames = (samples.len() / channels) as u64;
        let dropped = self.skip.min(frames);
        self.skip -= dropped;
        let samples = &samples[dropped as usize * channels..];
        if channels == self.channels {
            let from = self.pending.len();
            self.pending.resize(from + samples.len(), 0);
            let mut clipped = 0u32;
            for (target, sample) in self.pending[from..].iter_mut().zip(samples) {
                let (value, beyond) = to_sixteen(*sample);
                *target = value;
                clipped += u32::from(beyond);
            }
            self.clipped += u64::from(clipped);
        } else if channels == 1 {
            self.remixed = true;
            for sample in samples {
                self.push(*sample);
                self.push(*sample);
            }
        } else {
            self.remixed = true;
            for pair in samples.chunks_exact(2) {
                self.push((pair[0] + pair[1]) * 0.5);
            }
        }
        let held = self.tail * self.channels;
        if self.pending.len() >= held + BLOCK_SAMPLES * self.channels {
            let ready = self.pending.len() - held;
            sink.block(Block::Int(&self.pending[..ready]))?;
            self.pending.drain(..ready);
        }
        Ok(())
    }

    fn finish(&mut self, sink: &mut dyn AudioSink) -> Result<(), AudioError> {
        let held = self.tail * self.channels;
        let ready = self.pending.len().saturating_sub(held);
        if ready > 0 {
            sink.block(Block::Int(&self.pending[..ready]))?;
        }
        sink.finish()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vectorisable rounding is `round` then `clamp`, halves and the
    /// edges of the range included.
    #[test]
    fn rounding_to_sixteen_bits_is_round_then_clamp() {
        let mut values = vec![
            0.0,
            -0.0,
            0.5,
            -0.5,
            1.5,
            -1.5,
            2.5,
            -2.5,
            0.499_999_97,
            -0.499_999_97,
            32_766.5,
            32_767.0,
            32_767.5,
            32_768.0,
            -32_768.0,
            -32_768.5,
            -32_769.0,
            1e9,
            -1e9,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut state = 0x1234_5678u32;
        for _ in 0..100_000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let value = (state as i32) as f32 / 32_768.0;
            values.push(value);
            values.push(value.trunc() + 0.5);
        }
        for value in values {
            let rounded = value.round();
            let clipped = rounded.clamp(-32_768.0, 32_767.0);
            assert_eq!(
                to_sixteen(value),
                (clipped as i32, clipped != rounded),
                "{value}"
            );
        }
    }
}
