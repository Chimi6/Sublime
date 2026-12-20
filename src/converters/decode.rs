//! The sound of an Ogg, Opus, Matroska or WebM file decoded into the
//! audio hub: the containers' readers (`io::ogg`, `io::matroska`) give
//! the first Vorbis, Opus or FLAC track's packets, its decoder
//! (`io::vorbis`, `io::opus`; a FLAC stream is put back together as a
//! FLAC file in memory and read by `io::flac`) makes samples of them,
//! and any audio writer takes those. A pair for each container and each writer, but
//! Ogg and Matroska into FLAC: those are the stream copy's pairs
//! (`media::MediaPair`, which copies a FLAC stream out of them), and
//! they hand a Vorbis or Opus stream here.
//! Needs both the audio and the media family.

use std::io::{self, Write};
use std::sync::OnceLock;

use crate::audio::checked::Checked;
use crate::audio::fit::Fitted;
use crate::audio::{AudioError, AudioSink, Block, Layout, Notes, SampleFormat, Source, Spec};
use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::audio::{AudioFormat, combine, write_audio, writers};
use crate::converters::media::{Container, read_media};
use crate::converters::source::File;
use crate::event::Context;
use crate::format::{Format, formats};
use crate::io::flac::read_flac;
use crate::io::flac::stream::FlacStreamWriter;
use crate::io::opus::Decoder as OpusDecoder;
use crate::io::vorbis::{Decoder as VorbisDecoder, wav_order};
use crate::media::stream::xiph::split_headers;
use crate::media::stream::{Codec, Header, Kind, MediaSink, Packet};

/// What decoding loses, whatever the writer: the reader's half of a
/// pair's fidelity.
const READ: Fidelity = Fidelity::Conditional(
    "the first Vorbis, Opus or FLAC track is decoded: FLAC bit for bit, Vorbis and Opus to 32-bit floats (Vorbis as libvorbis does, to within float rounding; Opus at 48 kHz, its SILK frames as libopus does to the sample and its CELT frames to within float rounding; an empty Opus frame, which libopus conceals, is silence); other tracks (video, subtitles, further sound) and chapters are dropped; the file's tags are kept",
);

/// The containers whose sound is decoded, how each is read, and
/// whether a copy into a FLAC file is its own pair (it may hold FLAC).
const SOURCES: [(&Format, Container, bool); 4] = [
    (&formats::OGG, Container::Ogg, true),
    (&formats::OPUS, Container::Opus, false),
    (&formats::MKV, Container::Matroska, true),
    (&formats::WEBM, Container::WebM, false),
];

pub struct DecodePair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    read: Container,
    write: AudioFormat,
    fidelity: Fidelity,
}

impl DecodePair {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: self.fidelity,
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for DecodePair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        decode_into(self.read, input, self.write, self.name, output, context)
    }

    /// Counted with the stream copies, so that the planner never puts a
    /// copy before it: a copy into Ogg or Matroska could only carry a
    /// Vorbis or Opus stream the source's own pair decodes directly, and
    /// for anything else (an MP4's or a transport stream's AAC) it would
    /// plan a path that fails.
    fn copies_streams(&self) -> bool {
        true
    }
}

/// Decodes the sound of a file of `read` from `input` and writes it as
/// `write`: what a pair does, and what the stream copy into a FLAC file
/// does with a stream a FLAC file cannot hold.
pub fn decode_into(
    read: Container,
    input: Input<'_>,
    write: AudioFormat,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut input = Some(input);
    let mut fill = |writer: &mut dyn AudioSink| match input.take() {
        Some(Input::Rewindable(reader)) => {
            let mut file = File(reader);
            let mut source = Source::seekable(&mut file);
            decode_media(read, &mut source, writer)
        }
        Some(Input::Stream(reader)) => {
            let mut source = Source::stream(reader);
            decode_media(read, &mut source, writer)
        }
        None => Ok(Notes::default()),
    };
    write_audio(write, name, output, context, &mut fill)
}

/// Reads a file of `container` from `source` and hands the samples of
/// its first Vorbis or Opus track to `sink`, through the hub's guard
/// and sample-format adapter.
pub fn decode_media(
    container: Container,
    source: &mut Source<'_>,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    let mut fitted = Fitted::new(sink);
    let mut checked = Checked::new(&mut fitted);
    let mut decoding = Decoding::new(&mut checked);
    let read = read_media(container, source, &mut decoding);
    let failure = decoding.failure.take();
    let mut notes = decoding.notes();
    if let Some(error) = failure {
        return Err(error.into());
    }
    let mut read_notes = read?;
    if let Some(message) = checked.failure() {
        return Err(ConvertError::Malformed {
            location: Location::default(),
            message: message.to_string(),
        });
    }
    checked
        .complete()
        .map_err(|message| ConvertError::Malformed {
            location: Location::default(),
            message: message.to_string(),
        })?;
    read_notes.append(notes);
    notes = read_notes;
    checked.notes(&mut notes);
    Ok(notes)
}

/// The track a file's sound is decoded from: its first Vorbis, Opus or
/// FLAC track, when it has one.
pub fn decodable(header: &Header) -> Option<usize> {
    header.tracks.iter().position(|track| {
        track.kind == Kind::Audio
            && matches!(track.codec, Codec::Vorbis | Codec::Opus | Codec::Flac)
    })
}

/// Bytes written through one handle and taken out through another: the
/// FLAC file a FLAC track's frames are put back together in.
#[derive(Clone, Default)]
struct Shared(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A FLAC track's frames, copied into a FLAC file to be read whole.
struct FlacCopy {
    writer: FlacStreamWriter<'static>,
    bytes: Shared,
}

enum TrackDecoder {
    Vorbis(Box<VorbisDecoder>),
    Opus(Box<OpusDecoder>),
    Flac(Box<FlacCopy>),
}

/// A media sink that decodes one track into an audio sink.
struct Decoding<'s> {
    sink: &'s mut dyn AudioSink,
    track: usize,
    decoder: Option<TrackDecoder>,
    /// The track's sample rate and timescale: frames are ticks times
    /// one over the other.
    rate: u64,
    timescale: u64,
    /// Output channel `n` takes decoded channel `order[n]`.
    order: [usize; 8],
    channels: usize,
    planes: Vec<Vec<f32>>,
    interleaved: Vec<f32>,
    failure: Option<AudioError>,
    notes: Notes,
    /// Packets whose framing was broken, dropped.
    broken: u64,
}

impl<'s> Decoding<'s> {
    fn new(sink: &'s mut dyn AudioSink) -> Decoding<'s> {
        Decoding {
            sink,
            track: usize::MAX,
            decoder: None,
            rate: 1,
            timescale: 1,
            order: [0, 1, 2, 3, 4, 5, 6, 7],
            channels: 0,
            planes: Vec::new(),
            interleaved: Vec::new(),
            failure: None,
            notes: Notes::default(),
            broken: 0,
        }
    }

    fn notes(&mut self) -> Notes {
        let mut notes = std::mem::take(&mut self.notes);
        if self.broken > 0 {
            notes.lose(format!(
                "{} packets whose framing is damaged are dropped",
                self.broken
            ));
        }
        if let Some(TrackDecoder::Opus(decoder)) = &self.decoder {
            let concealed = decoder.concealed();
            if concealed > 0 {
                notes.lose(format!(
                    "{concealed} Opus frames were empty or switched modes without a redundant frame; libopus conceals them, here they are silence or start cold"
                ));
            }
        }
        notes
    }

    /// Says what of the file is left behind: every track but `track`,
    /// and the chapters.
    fn note_dropped(&mut self, header: &Header, track: usize) {
        for (index, other) in header.tracks.iter().enumerate() {
            if index == track {
                continue;
            }
            let kind = match other.kind {
                Kind::Audio => "sound",
                Kind::Video => "video",
                _ => "other",
            };
            self.notes.lose(format!(
                "a {kind} track ({:?}) is dropped: only the first Vorbis, Opus or FLAC track is decoded",
                other.codec
            ));
        }
        if !header.chapters.is_empty() {
            self.notes.lose("the chapters are dropped".to_string());
        }
    }

    /// Reads the FLAC file a FLAC track's frames made into the sink.
    fn finish_flac(&mut self, copy: FlacCopy) -> io::Result<()> {
        let FlacCopy { mut writer, bytes } = copy;
        writer.finish()?;
        let amendment = writer.amendment();
        drop(writer);
        let mut file = bytes.0.take();
        if let Some((offset, replacement)) = amendment {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let end = start.saturating_add(replacement.len());
            if let Some(target) = file.get_mut(start..end) {
                target.copy_from_slice(&replacement);
            }
        }
        let mut cursor = io::Cursor::new(file);
        let mut source = Source::stream(&mut cursor);
        match read_flac(&mut source, self.sink) {
            Ok(notes) => {
                self.notes.append(notes);
                Ok(())
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Stops the read with `error`, kept to be reported as itself.
    fn fail(&mut self, error: AudioError) -> io::Error {
        let message = error.to_string();
        self.failure = Some(error);
        io::Error::new(io::ErrorKind::InvalidData, message)
    }
}

impl MediaSink for Decoding<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        let Some(track) = decodable(header) else {
            let found: Vec<String> = header
                .tracks
                .iter()
                .filter(|track| track.kind == Kind::Audio)
                .map(|track| format!("{:?}", track.codec))
                .collect();
            let message = if found.is_empty() {
                "the file has no sound to decode".to_string()
            } else {
                format!(
                    "the file's sound is {}; only Vorbis, Opus and FLAC are decoded here",
                    found.join(", ")
                )
            };
            return Err(self.fail(AudioError::unsupported(message)));
        };
        let chosen = &header.tracks[track];
        self.note_dropped(header, track);
        self.track = track;
        if chosen.codec == Codec::Flac {
            // Its frames make a FLAC file, read whole at the end.
            let bytes = Shared::default();
            let mut writer = FlacStreamWriter::owning(Box::new(bytes.clone()));
            let mut alone = header.clone();
            alone.tracks = vec![chosen.clone()];
            writer.start(&alone)?;
            self.decoder = Some(TrackDecoder::Flac(Box::new(FlacCopy { writer, bytes })));
            return Ok(());
        }
        let decoder = match chosen.codec {
            Codec::Opus => OpusDecoder::new(&chosen.private)
                .map(|decoder| TrackDecoder::Opus(Box::new(decoder))),
            _ => match split_headers(&chosen.private) {
                Some(headers) if headers.len() == 3 => {
                    VorbisDecoder::new(headers[0], headers[1], headers[2])
                        .map(|decoder| TrackDecoder::Vorbis(Box::new(decoder)))
                }
                _ => Err(AudioError::malformed(
                    "the Vorbis track's three header packets are damaged",
                )),
            },
        };
        let decoder = match decoder {
            Ok(decoder) => decoder,
            Err(error) => return Err(self.fail(error)),
        };
        let (channels, sample_rate, family_ordered) = match &decoder {
            TrackDecoder::Vorbis(decoder) => (decoder.channels(), decoder.sample_rate(), true),
            TrackDecoder::Opus(decoder) => (
                decoder.channels(),
                decoder.sample_rate(),
                decoder.head().mapping_family <= 1,
            ),
            TrackDecoder::Flac(_) => (0, 0, false),
        };
        if channels > 8 {
            let message =
                format!("the {channels} channels of the stream are more than this writes");
            return Err(self.fail(AudioError::unsupported(message)));
        }
        let mut layout = Layout::implied(channels as u16);
        match wav_order(channels) {
            Some(order) if family_ordered => self.order = order,
            Some(_) => layout = Layout::UNSPECIFIED,
            None => {}
        }
        let mut metadata = header.metadata.clone();
        if metadata.tags.is_empty() {
            metadata.tags = chosen.tags.clone();
        }
        self.channels = channels;
        self.rate = u64::from(sample_rate);
        self.timescale = u64::from(chosen.timescale.max(1));
        self.decoder = Some(decoder);
        let spec = Spec {
            channels: channels as u16,
            sample_rate,
            format: SampleFormat::Float32,
            layout,
            frames: None,
        };
        self.sink.start(&spec, &metadata)
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        if packet.track != self.track {
            return Ok(());
        }
        let decoded = match self.decoder.as_mut() {
            None => return Ok(()),
            Some(TrackDecoder::Flac(copy)) => {
                let mut alone = *packet;
                alone.track = 0;
                return copy.writer.packet(&alone);
            }
            Some(TrackDecoder::Vorbis(decoder)) => decoder.decode(packet.data, &mut self.planes),
            Some(TrackDecoder::Opus(decoder)) => decoder.decode(packet.data, &mut self.planes),
        };
        let frames = match decoded {
            Ok(frames) => frames,
            Err(_) => {
                // A damaged packet is passed over: the sound around it
                // decodes, as a player would play it.
                self.broken += 1;
                return Ok(());
            }
        };
        let dropped = (u128::from(packet.discard_end) * u128::from(self.rate))
            .div_ceil(u128::from(self.timescale));
        let kept = frames.saturating_sub(usize::try_from(dropped).unwrap_or(usize::MAX));
        if kept == 0 {
            return Ok(());
        }
        let channels = self.channels;
        self.interleaved.clear();
        self.interleaved.resize(kept * channels, 0.0);
        if let [first, second] = self.order[..channels]
            && let (Some(left), Some(right)) = (self.planes.get(first), self.planes.get(second))
        {
            let pairs = self.interleaved.chunks_exact_mut(2);
            for ((pair, left), right) in pairs.zip(left).zip(right) {
                pair[0] = *left;
                pair[1] = *right;
            }
            return self.sink.block(Block::Float32(&self.interleaved));
        }
        for (slot, source) in self.order[..channels].iter().enumerate() {
            let Some(plane) = self.planes.get(*source) else {
                continue;
            };
            let targets = self.interleaved[slot..].iter_mut().step_by(channels);
            for (target, sample) in targets.zip(plane.iter().take(kept)) {
                *target = *sample;
            }
        }
        self.sink.block(Block::Float32(&self.interleaved))
    }

    fn finish(&mut self) -> io::Result<()> {
        if matches!(self.decoder, Some(TrackDecoder::Flac(_)))
            && let Some(TrackDecoder::Flac(copy)) = self.decoder.take()
        {
            return self.finish_flac(*copy);
        }
        self.sink.finish()
    }
}

/// Every pair from a container to an audio writer, but the copies into
/// FLAC, built once.
pub fn pairs() -> &'static [DecodePair] {
    static PAIRS: OnceLock<Vec<DecodePair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for (from, read, flac_by_copy) in SOURCES {
            for (to, write, fidelity) in writers() {
                if write == AudioFormat::Flac && flac_by_copy {
                    continue;
                }
                let name = format!("{}-to-{}", from.id, to.id);
                pairs.push(DecodePair {
                    name: Box::leak(name.into_boxed_str()),
                    from,
                    to,
                    read,
                    write,
                    fidelity: combine(&READ, fidelity),
                });
            }
        }
        pairs
    })
}

/// What a container's copy into a FLAC file declares when a Vorbis or
/// Opus stream is decoded into it instead: decoding's loss and the FLAC
/// writer's.
pub fn into_flac_fidelity() -> Fidelity {
    static FIDELITY: OnceLock<Fidelity> = OnceLock::new();
    *FIDELITY.get_or_init(|| {
        let flac = writers()
            .find(|(_, write, _)| *write == AudioFormat::Flac)
            .map_or(Fidelity::Lossless, |(_, _, fidelity)| *fidelity);
        combine(&READ, &flac)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_reaches_every_writer_but_the_copies_into_flac() {
        let writers = writers().count();
        let copies = SOURCES.iter().filter(|source| source.2).count();
        assert_eq!(pairs().len(), SOURCES.len() * writers - copies);
        let into_flac: Vec<&str> = pairs()
            .iter()
            .filter(|pair| pair.to.id == "flac")
            .map(|pair| pair.from.id)
            .collect();
        assert_eq!(into_flac, ["opus", "webm"]);
    }

    #[test]
    fn surround_is_put_in_wav_order() {
        // Vorbis's 5.1: front left, centre, front right, rear left,
        // rear right, LFE.
        let order = wav_order(6).unwrap();
        assert_eq!(&order[..6], &[0, 2, 1, 5, 3, 4]);
        assert!(wav_order(2).is_none());
    }
}
