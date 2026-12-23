//! An M4A file's sound decoded into the audio hub: the pairs from M4A to
//! WAV, AIFF, FLAC and MP3. The ISO BMFF demuxer (the media family's)
//! finds the audio track's packets and the edit list that says which of
//! their samples play; the codec's decoder (the audio family's) turns
//! them into samples. So these pairs are in a build with both families.
//!
//! AAC and ALAC are decoded here, packet by packet. A FLAC or MP3 track
//! is handed to that format's own reader as the stream its packets make,
//! and a FLAC track into FLAC is copied as it is, by the stream copy this
//! pair stands in for.

use std::io::{Read, Write};

use crate::audio::checked::Checked;
use crate::audio::fit::Fitted;
use crate::audio::{AudioError, AudioSink, Block, Metadata, Notes, SampleFormat, Spec};
use crate::converter::{ConvertError, Input, Location};
use crate::converters::audio::{AudioFormat, read_audio, write_audio};
use crate::event::Context;
use crate::format::formats;
use crate::io::aac::{self, Pcm16};
use crate::io::alac;
use crate::io::isobmff::demux::Mp4Demuxer;
use crate::media::{self, Codec, Data, Demuxer, FileSource, Media, MediaError, TrackKind};

/// The largest packet read: far past any AAC or ALAC packet (an ALAC
/// packet of the longest frames, eight channels of 32 bits, is 2 MiB).
const MAX_PACKET: u64 = 1 << 24;

/// Converts `input`, an M4A file, into `write` through the hub.
pub fn convert(
    name: &'static str,
    write: AudioFormat,
    input: Input<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut rewound = input.into_rewindable()?;
    let (codec, shared) = {
        let held;
        let mut memory: &[u8];
        let mut file;
        let source: &mut dyn media::Source = match FileSource::new(&mut rewound) {
            Some(source) => {
                file = source;
                &mut file
            }
            None => {
                let mut bytes = Vec::new();
                rewound.read_to_end(&mut bytes)?;
                held = bytes;
                memory = &held;
                &mut memory
            }
        };
        let mut demuxer = Mp4Demuxer::open(source)?;
        let track = choose_track(demuxer.media(), context.options.copy.audio_track)?;
        let codec = demuxer.media().tracks[track].codec.clone();
        let copying = codec == Codec::Flac && write == AudioFormat::Flac;
        // Opus, uncompressed samples and the rest are the streaming
        // decoder's, which `decodeAudio` runs.
        let shared = !matches!(codec, Codec::Aac | Codec::Alac | Codec::Flac | Codec::Mp3);
        if !copying && !shared {
            let cut = &context.options.copy;
            if cut.start.is_some() || cut.end.is_some() || cut.strip_metadata {
                return Err(ConvertError::Unsupported(
                    "--start, --end and --strip-metadata are for a FLAC track copied into FLAC; a decoded track is converted whole, with its tags"
                        .to_string(),
                ));
            }
            let mut fill = |sink: &mut dyn AudioSink| -> Result<Notes, ConvertError> {
                read_track(&mut demuxer, source, track, sink)
            };
            return write_audio(write, name, output, context, &mut fill);
        }
        (codec, shared)
    };
    if shared {
        crate::converter::RewindableRead::rewind(&mut rewound)?;
        return crate::converters::decoded::decode_into(&mut rewound, write, name, output, context);
    }
    // A FLAC track into a FLAC file: its frames are copied, not decoded
    // and encoded again.
    debug_assert_eq!(codec, Codec::Flac);
    let copy = crate::converters::media::crossing_entries()
        .find(|entry| entry.from.id == formats::M4A.id && entry.to.id == formats::FLAC.id);
    let Some(copy) = copy else {
        return Err(ConvertError::Unsupported(
            "copying FLAC out of M4A is not in this build".to_string(),
        ));
    };
    crate::converter::RewindableRead::rewind(&mut rewound)?;
    copy.converter
        .convert(Input::Rewindable(&mut rewound), output, context)
}

/// Decodes the sound of the M4A file `source` holds into `sink`: the
/// `audio_track`th audio track (from one), or the first. What the
/// converters do but for copying a FLAC track into FLAC.
pub fn read_m4a(
    source: &mut dyn media::Source,
    audio_track: Option<u32>,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    let mut demuxer = Mp4Demuxer::open(source)?;
    let track = choose_track(demuxer.media(), audio_track)?;
    read_track(&mut demuxer, source, track, sink)
}

/// Runs `decode` into `sink` through the hub's guard and its
/// sample-format adapter, as `read_audio` runs a reader.
fn guarded(
    sink: &mut dyn AudioSink,
    decode: impl FnOnce(&mut dyn AudioSink) -> Result<Notes, ConvertError>,
) -> Result<Notes, ConvertError> {
    let mut fitted = Fitted::new(sink);
    let mut checked = Checked::new(&mut fitted);
    let read = decode(&mut checked);
    let refused = match (checked.failure(), &read) {
        (Some(message), _) => Some(message),
        (None, Ok(_)) => checked.complete().err(),
        (None, Err(_)) => None,
    };
    if let Some(message) = refused {
        return Err(ConvertError::Malformed {
            location: Location::default(),
            message: message.to_string(),
        });
    }
    let mut notes = read?;
    checked.notes(&mut notes);
    Ok(notes)
}

/// The audio track to read: the `wanted`th (from one), or the first.
fn choose_track(media: &Media, wanted: Option<u32>) -> Result<usize, ConvertError> {
    let audio: Vec<usize> = media
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.kind == TrackKind::Audio)
        .map(|(index, _)| index)
        .collect();
    let number = wanted.unwrap_or(1);
    let found = usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|place| audio.get(place).copied());
    match found {
        Some(index) => Ok(index),
        None if audio.is_empty() => Err(ConvertError::Malformed {
            location: Location::default(),
            message: "the file has no audio track".to_string(),
        }),
        None => Err(ConvertError::Unsupported(format!(
            "--audio-track {number} names no track: the file has {} audio tracks",
            audio.len()
        ))),
    }
}

/// Which samples of the track play, by its edit list: how many to drop
/// from the start and how many to give, in the track's timescale.
fn played(media: &Media, track: &media::Track) -> (u64, Option<u64>) {
    let mut edits = track.edits.iter().filter(|edit| edit.media_time.is_some());
    let Some(edit) = edits.next() else {
        return (0, None);
    };
    let skip = edit.media_time.unwrap_or(0).max(0) as u64;
    let length = media::rescale(
        i64::try_from(edit.duration).unwrap_or(i64::MAX),
        media.timescale,
        track.timescale,
    );
    // An edit of no length is how some writers say "to the end".
    let mut length = (length > 0).then_some(length as u64);
    // Never more than the track's samples hold: a damaged edit list
    // does not make hours of silence.
    if let Some(duration) = track.duration {
        let held = duration.saturating_sub(skip);
        length = Some(length.map_or(held, |length| length.min(held)));
    }
    (skip, length)
}

/// `value` of the track's timescale as frames at `rate`.
fn to_rate(value: u64, timescale: u32, rate: u32) -> u64 {
    if timescale == rate || timescale == 0 {
        return value;
    }
    let scaled = u128::from(value) * u128::from(rate) / u128::from(timescale);
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// Reads the track's packets into `sink`.
fn read_track(
    demuxer: &mut Mp4Demuxer,
    source: &mut dyn media::Source,
    track: usize,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    let media = demuxer.media().clone();
    let packet_count = demuxer
        .movie()
        .tracks
        .get(track)
        .map_or(0, |table| table.samples.len() as u64);
    let description = &media.tracks[track];
    let mut notes = Notes::default();
    let others = media
        .tracks
        .iter()
        .enumerate()
        .filter(|(index, other)| *index != track && other.kind != TrackKind::Other)
        .count();
    if others > 0 {
        notes.lose(format!(
            "only one audio track is decoded: {others} other tracks of the file (video, other audio, subtitles) are left out"
        ));
    }
    if description
        .edits
        .iter()
        .filter(|edit| edit.media_time.is_some())
        .count()
        > 1
    {
        notes.warn("the track's edit list has several edits: only the first is applied");
    }
    let mut packets = Packets {
        demuxer,
        source,
        track,
        buffer: Vec::new(),
    };
    let read = match &description.codec {
        Codec::Aac => guarded(sink, |sink| {
            decode_aac(&media, description, packet_count, &mut packets, sink)
        }),
        Codec::Alac => guarded(sink, |sink| {
            decode_alac(&media, description, packet_count, &mut packets, sink)
        }),
        Codec::Flac | Codec::Mp3 => {
            let (format, prefix) = match description.codec {
                Codec::Flac => (AudioFormat::Flac, description.config.clone()),
                _ => (AudioFormat::Mp3, Vec::new()),
            };
            let mut stream = Stream {
                packets,
                pending: prefix,
                at: 0,
            };
            let mut source = crate::audio::Source::stream(&mut stream);
            let (skip, length) = played(&media, description);
            let mut tagged = Tagged {
                sink,
                metadata: &media.metadata,
                skip,
                left: length,
                channels: 1,
            };
            return read_audio(format, &mut source, &mut tagged).map(|mut read| {
                read.append(notes);
                read
            });
        }
        other => {
            return Err(ConvertError::Unsupported(format!(
                "the M4A file's audio is {}, which is not decoded: AAC, ALAC, FLAC and MP3 are",
                other.name()
            )));
        }
    };
    let read = read?;
    notes.append(read);
    Ok(notes)
}

/// The packets of one track, read one at a time.
struct Packets<'d, 's> {
    demuxer: &'d mut Mp4Demuxer,
    source: &'s mut dyn media::Source,
    track: usize,
    buffer: Vec<u8>,
}

impl Packets<'_, '_> {
    /// The next packet's bytes, or None after the last.
    fn next(&mut self) -> Result<Option<&[u8]>, MediaError> {
        loop {
            let Some(packet) = self.demuxer.next_packet()? else {
                return Ok(None);
            };
            if packet.track != self.track {
                continue;
            }
            match packet.data {
                Data::Bytes(bytes) => self.buffer = bytes,
                Data::Range { offset, length } => {
                    if length > MAX_PACKET {
                        return Err(MediaError::malformed(
                            "an audio packet of the file is larger than any is",
                        ));
                    }
                    self.buffer.resize(length as usize, 0);
                    self.source.read_at(offset, &mut self.buffer)?;
                }
            }
            return Ok(Some(&self.buffer));
        }
    }
}

/// A track's packets as one byte stream, after `pending`: a FLAC or MP3
/// stream for that format's reader.
struct Stream<'d, 's> {
    packets: Packets<'d, 's>,
    pending: Vec<u8>,
    at: usize,
}

impl Read for Stream<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.at >= self.pending.len() {
            let next = self.packets.next().map_err(|error| match error {
                MediaError::Io(error) => error,
                other => std::io::Error::new(std::io::ErrorKind::InvalidData, other.to_string()),
            })?;
            let Some(next) = next else {
                return Ok(0);
            };
            self.pending.clear();
            self.pending.extend_from_slice(next);
            self.at = 0;
        }
        let rest = &self.pending[self.at..];
        let count = rest.len().min(buffer.len());
        buffer[..count].copy_from_slice(&rest[..count]);
        self.at += count;
        Ok(count)
    }
}

/// A sink between a FLAC or MP3 stream's reader and the writer: it
/// gives the M4A file's tags in place of the stream's own when the
/// stream has none (a stream in an MP4 file carries its tags in the
/// file, not in itself), and plays the frames the edit list says, in
/// the track's timescale, which is the stream's rate.
struct Tagged<'a> {
    sink: &'a mut dyn AudioSink,
    metadata: &'a Metadata,
    skip: u64,
    left: Option<u64>,
    channels: usize,
}

impl AudioSink for Tagged<'_> {
    fn holds(&self, spec: &Spec) -> SampleFormat {
        self.sink.holds(spec)
    }

    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> std::io::Result<()> {
        self.channels = usize::from(spec.channels.max(1));
        let mut spec = *spec;
        spec.frames = match (spec.frames, self.left) {
            (Some(frames), Some(left)) => Some(frames.saturating_sub(self.skip).min(left)),
            (Some(frames), None) => Some(frames.saturating_sub(self.skip)),
            // How long the stream is is not known: what the edit list
            // says may be more than it holds.
            (None, _) => None,
        };
        let metadata = if metadata.is_empty() {
            self.metadata
        } else {
            metadata
        };
        self.sink.start(&spec, metadata)
    }

    fn block(&mut self, block: Block<'_>) -> std::io::Result<()> {
        let frames = (block.samples() / self.channels) as u64;
        let dropped = self.skip.min(frames);
        self.skip -= dropped;
        let mut end = frames;
        if let Some(left) = self.left.as_mut() {
            let given = (*left).min(frames - dropped);
            *left -= given;
            end = dropped + given;
        }
        if end <= dropped {
            return Ok(());
        }
        let range = dropped as usize * self.channels..end as usize * self.channels;
        let part = match block {
            Block::Int(samples) => Block::Int(&samples[range]),
            Block::Float32(samples) => Block::Float32(&samples[range]),
            Block::Float64(samples) => Block::Float64(&samples[range]),
        };
        self.sink.block(part)
    }

    fn finish(&mut self) -> std::io::Result<()> {
        self.sink.finish()
    }

    fn notes(&mut self, notes: &mut Notes) {
        self.sink.notes(notes);
    }
}

fn decode_aac(
    media: &Media,
    track: &media::Track,
    packet_count: u64,
    packets: &mut Packets<'_, '_>,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    // The first packet settles what a setup leaves to the stream: band
    // replication and parametric stereo.
    let first = packets.next()?.map(<[u8]>::to_vec);
    let mut config = aac::Config::parse(&track.config)?;
    if let Some(first) = &first {
        config.settle(first);
    }
    let mut decoder = aac::Decoder::with_config(config)?;
    let channels = usize::from(decoder.channels());
    let rate = decoder.sample_rate();
    let (skip, length) = played(media, track);
    // The track counts samples in its own timescale; the decoder gives
    // its core's rate, or twice it with band replication.
    let skip = to_rate(skip, track.timescale, rate);
    // No more than the packets decode to, whatever the tables say.
    let block_frames = decoder.max_frames();
    let most = (packet_count * block_frames as u64).saturating_sub(skip);
    let length = length.map(|length| to_rate(length, track.timescale, rate).min(most));
    let spec = Spec {
        channels: decoder.channels(),
        sample_rate: rate,
        format: SampleFormat::Int(16),
        layout: decoder.layout(),
        frames: length,
    };
    sink.start(&spec, &media.metadata)?;
    let mut output = Pcm16::new(skip, length);
    let mut planes = vec![Vec::new(); channels];
    let mut damaged = 0u64;
    let mut notes = Notes::default();
    let mut decode_one = |packet: &[u8], output: &mut Pcm16| -> Result<(), ConvertError> {
        let frames = match decoder.decode(packet, &mut planes) {
            Ok(frames) => frames,
            Err(AudioError::Unsupported(message)) => {
                return Err(ConvertError::Unsupported(message));
            }
            Err(_) => {
                damaged += 1;
                for plane in &mut planes {
                    plane.clear();
                    plane.resize(block_frames, 0.0);
                }
                block_frames
            }
        };
        output.take(&planes, frames, sink)?;
        Ok(())
    };
    if let Some(first) = &first {
        decode_one(first, &mut output)?;
    }
    while let Some(packet) = packets.next()? {
        decode_one(packet, &mut output)?;
    }
    output.pad(channels, sink)?;
    sink.finish()?;
    if damaged > 0 {
        notes.warn(format!("{damaged} damaged AAC packets are silence"));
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

fn decode_alac(
    media: &Media,
    track: &media::Track,
    packet_count: u64,
    packets: &mut Packets<'_, '_>,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    let mut decoder = alac::Decoder::new(&track.config)?;
    let channels = usize::from(decoder.channels());
    let (mut skip, mut left) = played(media, track);
    let rate = decoder.sample_rate();
    skip = to_rate(skip, track.timescale, rate);
    let most = (packet_count * decoder.max_frames() as u64).saturating_sub(skip);
    left = left.map(|left| to_rate(left, track.timescale, rate).min(most));
    let spec = Spec {
        channels: decoder.channels(),
        sample_rate: rate,
        format: SampleFormat::Int(decoder.bits() as u8),
        layout: decoder.layout(),
        frames: left,
    };
    sink.start(&spec, &media.metadata)?;
    let mut planes = vec![Vec::new(); channels];
    let mut woven: Vec<i32> = Vec::new();
    while let Some(packet) = packets.next()? {
        let frames = decoder.decode_int(packet, &mut planes)?;
        let dropped = skip.min(frames as u64) as usize;
        skip -= dropped as u64;
        let mut end = frames;
        if let Some(left) = left.as_mut() {
            let given = (*left).min((frames - dropped) as u64);
            *left -= given;
            end = dropped + given as usize;
        }
        if end <= dropped {
            continue;
        }
        woven.clear();
        for frame in dropped..end {
            for plane in &planes {
                woven.push(plane[frame]);
            }
        }
        sink.block(Block::Int(&woven))?;
    }
    if left.is_some_and(|left| left > 0) {
        return Err(ConvertError::Malformed {
            location: Location::default(),
            message: "the file ends before its audio does".to_string(),
        });
    }
    sink.finish()?;
    Ok(Notes::default())
}
