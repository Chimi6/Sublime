//! The sound of a container file decoded into the audio hub: the pairs
//! from Ogg, Opus, Matroska, WebM, MPEG-TS, MP4, MOV and 3GP to WAV,
//! AIFF, FLAC and MP3. The file is read by the streaming decoder the
//! browser's `decodeAudio` runs (`audio::decode`: the containers'
//! demuxers find one audio track's packets, a `PacketDecoder` makes
//! samples of them), so the command line and the browser decode a file
//! to the same samples; this module only feeds it the file and hands
//! its chunks to a writer, in the sample format the codec has.
//!
//! Into FLAC these pairs stand in for the stream copy of the same name
//! where there is one (Ogg, Matroska, MP4, MOV): a FLAC track is copied
//! by that pair, frames as they are, and anything else is decoded here.
//! Needs both the audio and the media family.

use std::io::Write;
use std::sync::OnceLock;

use crate::audio::checked::Checked;
use crate::audio::decode::{Coding, DecodeError, Options, Planar, Reading, Step};
use crate::audio::fit::Fitted;
use crate::audio::{AudioSink, Block, Metadata, Notes, SampleFormat, Spec};
use crate::converter::{
    ConvertError, Converter, Entry, Fidelity, Input, Location, RewindableRead, Tier,
};
use crate::converters::audio::{AudioFormat, combine, write_audio, writers};
use crate::event::Context;
use crate::format::{Format, Setting, formats};

/// What decoding loses, whatever the writer: the reader's half of a
/// pair's fidelity.
pub(crate) const READ: Fidelity = Fidelity::Conditional(
    "one audio track is decoded (the first, or --audio-track's), as the browser's decodeAudio decodes it, and other tracks (video, subtitles, further sound) and chapters are dropped; FLAC, ALAC and uncompressed samples are kept bit for bit to 24 bits (32-bit integers pass through 32-bit floats), AAC and MP3 are decoded to 16-bit samples (HE-AAC with band replication and parametric stereo, at twice the core's rate; band replication that first appears after the first frame, or keeps the core's rate, is left out), Vorbis and Opus to 32-bit floats (Opus at 48 kHz); the edit list, codec delay, pre-skip and Ogg start and end positions are applied; a chained Ogg file is decoded link by link and stops where the rate or channels change; --start and --end cut the sound; tags are kept; AMR, AC-3 and other codecs are refused",
);

/// The containers whose sound is decoded here.
const SOURCES: [&Format; 8] = [
    &formats::OGG,
    &formats::OPUS,
    &formats::MKV,
    &formats::WEBM,
    &formats::MPEGTS,
    &formats::MP4,
    &formats::MOV,
    &formats::THREE_GP,
];

pub struct DecodePair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    write: AudioFormat,
    fidelity: Fidelity,
}

/// Whether a file of `format` may carry AAC, and MP3: Ogg, Opus and WebM
/// files do not.
fn carries_aac(format: &Format) -> bool {
    let carriers = [
        &formats::MP4,
        &formats::MOV,
        &formats::THREE_GP,
        &formats::MKV,
        &formats::MPEGTS,
    ];
    carriers.iter().any(|carrier| carrier.id == format.id)
}

impl DecodePair {
    /// Whether the pair copies an AAC track into ADTS frames (and
    /// decodes and encodes only a track of another codec).
    fn copies_aac(&self) -> bool {
        self.write == AudioFormat::Aac && carries_aac(self.from)
    }

    /// Whether the pair copies an MP3 track into an MP3 file (and
    /// decodes and encodes only a track of another codec). A WebM file
    /// is not to hold one, but some do; Ogg has no form for it.
    fn copies_mp3(&self) -> bool {
        self.write == AudioFormat::Mp3
            && (carries_aac(self.from) || self.from.id == formats::WEBM.id)
    }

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
        let mut rewound = input.into_rewindable()?;
        if self.copies_aac() {
            // An AAC track into ADTS: its access units are copied, not
            // decoded and encoded again.
            use crate::converters::aac_copy::{self, Copied};
            match aac_copy::into_adts(&mut rewound, self.name, output, context)? {
                Copied::Done => return Ok(()),
                Copied::Declined(why) => aac_copy::declined(self.name, why, context),
            }
            rewound.rewind()?;
        }
        if self.copies_mp3() {
            use crate::converters::aac_copy::Copied;
            use crate::converters::mp3_copy;
            match mp3_copy::into_mp3(&mut rewound, self.name, output, context)? {
                Copied::Done => return Ok(()),
                Copied::Declined(why) => {
                    rewound.rewind()?;
                    decode_into(&mut rewound, self.write, self.name, output, context)?;
                    mp3_copy::declined(self.name, why, context);
                    return Ok(());
                }
            }
        }
        if self.write == AudioFormat::Flac
            && let Some(copy) = stream_copy(self.from)
        {
            // A FLAC track into a FLAC file: its frames are copied, not
            // decoded and encoded again.
            let probed = probe(&mut rewound, context.options.copy.audio_track);
            rewound.rewind()?;
            if probed.is_some_and(|coding| coding == Coding::Flac) {
                return copy
                    .converter
                    .convert(Input::Rewindable(&mut rewound), output, context);
            }
        }
        decode_into(&mut rewound, self.write, self.name, output, context)
    }

    /// Counted with the stream copies, so that the planner puts no copy
    /// before it: every container it reads has its own pair to each
    /// audio format, and a copy into one would only carry what the
    /// source's pair decodes directly.
    fn copies_streams(&self) -> bool {
        true
    }

    /// Into ADTS an AAC track is copied, its edit list left behind, and
    /// into MP3 an MP3 track (and any other encoded): a pair after it
    /// would decode what this pair's source decodes better directly.
    fn ends_plans(&self) -> bool {
        self.copies_aac() || self.copies_mp3()
    }

    /// The track decoded, the stretch kept and leaving the tags out;
    /// into FLAC, what the stream copy of a FLAC track takes too.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let mut options = vec![
            Setting::AudioTrack,
            Setting::Start,
            Setting::End,
            Setting::StripMetadata,
        ];
        if self.write == AudioFormat::Flac
            && let Some(copy) = stream_copy(from)
        {
            for setting in copy.converter.options(from, to) {
                if !options.contains(&setting) {
                    options.push(setting);
                }
            }
        }
        for setting in to.write_options {
            if !options.contains(setting) {
                options.push(*setting);
            }
        }
        options
    }
}

/// The stream copy from `from` into a FLAC file, when there is one: the
/// pair a FLAC track is copied by.
fn stream_copy(from: &'static Format) -> Option<Entry> {
    let flac = formats::FLAC.id;
    let stream = crate::converters::media::pairs()
        .find(|pair| pair.from.id == from.id && pair.to.id == flac)
        .map(|pair| pair.entry());
    stream.or_else(|| {
        crate::converters::media::crossing_entries()
            .find(|entry| entry.from.id == from.id && entry.to.id == flac)
    })
}

/// What the track a conversion would decode is coded with, when the
/// file can be read that far.
fn probe(reader: &mut dyn RewindableRead, track: Option<u32>) -> Option<Coding> {
    let options = Options {
        probe: true,
        track,
        ..Options::default()
    };
    let mut reading = Reading::new(length_of(reader).ok()?, options);
    loop {
        match reading.advance().ok()? {
            Step::Need { offset, length } => feed(&mut reading, reader, offset, length).ok()?,
            Step::Info => {
                return reading
                    .described()
                    .map(|described| described.coding.clone());
            }
            Step::Chunk | Step::Packet | Step::Done => return None,
        }
    }
}

/// Decodes the sound of the container file `reader` holds and writes
/// it as `write`: the conversion's track, stretch and tags as its
/// options say.
pub fn decode_into(
    reader: &mut dyn RewindableRead,
    write: AudioFormat,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let copy = &context.options.copy;
    let seconds = |microseconds: u64| microseconds as f64 / 1_000_000.0;
    let options = Options {
        start: copy.start.map(seconds),
        end: copy.end.map(seconds),
        track: copy.audio_track,
        ..Options::default()
    };
    let strip = copy.strip_metadata;
    let mut fill = |sink: &mut dyn AudioSink| -> Result<Notes, ConvertError> {
        let mut fitted = Fitted::new(sink);
        let mut checked = Checked::new(&mut fitted);
        let read = decode_file(reader, options, strip, &mut checked);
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
    };
    write_audio(write, name, output, context, &mut fill)
}

/// The bytes `reader` holds.
pub(crate) fn length_of(reader: &mut dyn RewindableRead) -> std::io::Result<u64> {
    if let Some(length) = reader.length() {
        return Ok(length);
    }
    let mut counted = 0u64;
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        counted += read as u64;
    }
    reader.rewind()?;
    Ok(counted)
}

/// Hands the reading the bytes it asked for.
pub(crate) fn feed(
    reading: &mut Reading,
    reader: &mut dyn RewindableRead,
    offset: u64,
    length: u64,
) -> Result<(), ConvertError> {
    let bytes = fetch(reader, offset, length)?;
    reading
        .feed(offset, bytes)
        .map_err(|message| ConvertError::Io(std::io::Error::other(message)))
}

/// The `length` bytes of the file at `offset`, or as many as it has.
pub(crate) fn fetch(
    reader: &mut dyn RewindableRead,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, ConvertError> {
    reader.seek_to(offset)?;
    let wanted = usize::try_from(length).map_err(|_| {
        ConvertError::Io(std::io::Error::other(
            "a read larger than memory was asked for",
        ))
    })?;
    let mut bytes = vec![0u8; wanted];
    let mut filled = 0;
    while filled < wanted {
        let read = reader.read(&mut bytes[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    bytes.truncate(filled);
    Ok(bytes)
}

/// What a decoding error is to a conversion.
pub(crate) fn convert_error(error: DecodeError) -> ConvertError {
    match error {
        DecodeError::Io(error) => ConvertError::Io(error),
        DecodeError::Unsupported { message, .. } | DecodeError::RangeInvalid(message) => {
            ConvertError::Unsupported(message)
        }
        other => ConvertError::Malformed {
            location: Location::default(),
            message: other.to_string(),
        },
    }
}

/// How the decoded floats are written: as integers of the bits the
/// codec carries, or as they are.
#[derive(Clone, Copy)]
enum Written {
    /// Lossless integers: back to the integers they were, exactly to 24
    /// bits.
    Exact(u8),
    /// AAC's 16 bits, rounded half to even as the M4A pairs round them.
    AacSixteen,
    /// MP3's 16 bits, rounded half away from zero as `read_mp3` does.
    Mp3Sixteen,
    Float,
}

/// The integer bits a lossless codec's setup states.
fn stated_bits(coding: &Coding, private: &[u8], stated: Option<u16>) -> Option<u8> {
    let bits = match coding {
        Coding::Pcm(layout) => match layout.format {
            SampleFormat::Int(bits) => u16::from(bits),
            _ => return None,
        },
        Coding::Flac => {
            let body = match private.strip_prefix(b"fLaC") {
                Some(blocks) => blocks.get(4..)?,
                None => private,
            };
            let info = crate::io::flac::meta::StreamInfo::parse(body).ok()?;
            u16::from(info.bits)
        }
        Coding::Alac => {
            let cookie = crate::io::alac::Cookie::parse(private).ok()?;
            u16::from(cookie.bit_depth)
        }
        _ => stated?,
    };
    u8::try_from(bits)
        .ok()
        .filter(|bits| (1..=32).contains(bits))
}

/// Runs a reading of `reader` into `sink`.
fn decode_file(
    reader: &mut dyn RewindableRead,
    options: Options,
    strip: bool,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    let mut notes = Notes::default();
    let length = length_of(reader)?;
    reader.rewind()?;
    let mut reading = Reading::new(length, options);
    let mut written = Written::Float;
    let mut interleaved: Vec<f32> = Vec::new();
    let mut integers: Vec<i32> = Vec::new();
    let mut clipped = 0u64;
    let mut stated: Option<u64> = None;
    let mut given = 0u64;
    let mut channels = 1usize;
    loop {
        let step = reading.advance().map_err(convert_error)?;
        match step {
            Step::Need { offset, length } => feed(&mut reading, reader, offset, length)?,
            Step::Info => {
                let (Some(info), Some(described)) = (reading.info(), reading.described()) else {
                    return Err(convert_error(DecodeError::damaged(
                        "the file was not described",
                    )));
                };
                if !info.decodable {
                    // The reading refuses it, by name, at its next step.
                    continue;
                }
                written = match &described.coding {
                    Coding::Aac { .. } => Written::AacSixteen,
                    Coding::Mp3 => Written::Mp3Sixteen,
                    Coding::Vorbis | Coding::Opus | Coding::Other(_) => Written::Float,
                    coding => match stated_bits(coding, &described.private, described.bits) {
                        Some(bits) => Written::Exact(bits),
                        None => Written::Float,
                    },
                };
                if let Written::Exact(bits) = written
                    && bits > 24
                {
                    notes.lose(format!(
                        "the {bits}-bit samples are decoded through 32-bit floats: what lies below their 24th bit is lost"
                    ));
                }
                if let Coding::Pcm(layout) = &described.coding
                    && layout.format == SampleFormat::Float64
                {
                    notes.lose("64-bit float samples are decoded to 32-bit floats".to_string());
                }
                let format = match written {
                    Written::Exact(bits) => SampleFormat::Int(bits),
                    Written::AacSixteen | Written::Mp3Sixteen => SampleFormat::Int(16),
                    Written::Float => SampleFormat::Float32,
                };
                // The frames the file counts, not those its stated
                // seconds come to (`Info::frames`), which a decoding
                // may fall short of or pass.
                stated = span_frames(described.frames, info.sample_rate, &options);
                channels = usize::from(info.channels.max(1));
                let spec = Spec {
                    channels: info.channels,
                    sample_rate: info.sample_rate,
                    format,
                    layout: reading.layout(),
                    frames: stated,
                };
                let beside = reading.beside();
                for left in &beside.left_out {
                    notes.lose(left.clone());
                }
                let metadata = if strip {
                    Metadata::default()
                } else {
                    beside.metadata
                };
                sink.start(&spec, &metadata)?;
            }
            Step::Chunk => {
                let (chunk, _) = reading.chunk();
                let mut frames = chunk.frames() as u64;
                if let Some(stated) = stated {
                    frames = frames.min(stated.saturating_sub(given));
                }
                given += frames;
                write_chunk(
                    chunk,
                    frames as usize,
                    written,
                    &mut interleaved,
                    &mut integers,
                    &mut clipped,
                    sink,
                )?;
            }
            Step::Packet => {}
            Step::Done => break,
        }
    }
    if let Some(stated) = stated
        && given < stated
    {
        // The file ends before what it says of itself: the frames it
        // stated are written, the rest silence.
        let missing = stated - given;
        notes.lose(format!(
            "the file ends {missing} frames before the length it states: they are silence"
        ));
        let silence = Planar::new(channels);
        let mut left = missing;
        while left > 0 {
            let part = left.min(1 << 14);
            let mut padded = silence.clone();
            for channel in &mut padded.channels {
                channel.resize(part as usize, 0.0);
            }
            write_chunk(
                &padded,
                part as usize,
                written,
                &mut interleaved,
                &mut integers,
                &mut clipped,
                sink,
            )?;
            left -= part;
        }
    }
    sink.finish()?;
    for warning in reading.warnings() {
        notes.lose(warning.clone());
    }
    notes.remarks.extend_from_slice(reading.remarks());
    if clipped > 0 {
        notes.warn(format!("{clipped} samples beyond full scale were clipped"));
    }
    Ok(notes)
}

/// The frames a reading of `options` gives of audio that lasts `frames`
/// at `rate`, as the reading settles them; `None` when the file does
/// not say.
fn span_frames(frames: Option<u64>, rate: u32, options: &Options) -> Option<u64> {
    let frames = frames?;
    let rate = f64::from(rate);
    let frame_at = |seconds: f64| (seconds * rate).round().min(u64::MAX as f64) as u64;
    let start = options.start.map_or(0, frame_at);
    let end = options.end.map_or(frames, |end| frame_at(end).min(frames));
    Some(end.saturating_sub(start))
}

/// Interleaves the first `frames` of `chunk` and hands them on as
/// `written` says.
fn write_chunk(
    chunk: &Planar,
    frames: usize,
    written: Written,
    interleaved: &mut Vec<f32>,
    integers: &mut Vec<i32>,
    clipped: &mut u64,
    sink: &mut dyn AudioSink,
) -> std::io::Result<()> {
    if frames == 0 {
        return Ok(());
    }
    let channels = chunk.channels.len().max(1);
    interleaved.clear();
    interleaved.resize(frames * channels, 0.0);
    if let [left, right] = &chunk.channels[..] {
        let pairs = interleaved.chunks_exact_mut(2);
        for ((pair, left), right) in pairs.zip(left).zip(right) {
            pair[0] = *left;
            pair[1] = *right;
        }
    } else {
        for (slot, plane) in chunk.channels.iter().enumerate() {
            let targets = interleaved[slot..].iter_mut().step_by(channels);
            for (target, sample) in targets.zip(plane.iter().take(frames)) {
                *target = *sample;
            }
        }
    }
    let (scale, top) = match written {
        Written::Float => return sink.block(Block::Float32(interleaved)),
        Written::Exact(bits) => {
            let scale = (1u64 << (bits.clamp(1, 32) - 1)) as f64;
            (scale, scale - 1.0)
        }
        Written::AacSixteen | Written::Mp3Sixteen => (32768.0, 32767.0),
    };
    integers.clear();
    for sample in interleaved.iter() {
        let scaled = f64::from(*sample) * scale;
        let rounded = match written {
            Written::AacSixteen => scaled.round_ties_even(),
            _ => scaled.round(),
        };
        if rounded > top || rounded < -scale {
            *clipped += 1;
        }
        integers.push(rounded.clamp(-scale, top) as i32);
    }
    sink.block(Block::Int(integers))
}

/// Every pair from a container to an audio writer, built once.
pub fn pairs() -> &'static [DecodePair] {
    static PAIRS: OnceLock<Vec<DecodePair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in SOURCES {
            for (to, write, fidelity) in writers() {
                // Into M4A is the stream copy's: an Opus or FLAC track
                // goes in as it is, and Vorbis is encoded as AAC there.
                if write == AudioFormat::M4a {
                    continue;
                }
                let name = format!("{}-to-{}", from.id, to.id);
                let mut pair = DecodePair {
                    name: Box::leak(name.into_boxed_str()),
                    from,
                    to,
                    write,
                    fidelity: Fidelity::Lossless,
                };
                // Into ADTS an AAC track is copied, into MP3 an MP3 one.
                pair.fidelity = if pair.copies_aac() {
                    crate::converters::aac_copy::into_adts_fidelity()
                } else if pair.copies_mp3() {
                    let decoded = combine(&READ, fidelity);
                    crate::converters::mp3_copy::fidelity(&decoded, carries_aac(from))
                } else {
                    combine(&READ, fidelity)
                };
                pairs.push(pair);
            }
        }
        pairs
    })
}

/// Whether a pair here reads `from` and writes `to`: the stream copies
/// of the same name stand aside for it.
pub fn stands_in_for(from: &Format, to: &Format) -> bool {
    pairs()
        .iter()
        .any(|pair| pair.from.id == from.id && pair.to.id == to.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_reaches_every_writer() {
        let writers = writers().count();
        assert_eq!(pairs().len(), SOURCES.len() * (writers - 1));
        assert!(stands_in_for(&formats::MP4, &formats::FLAC));
        assert!(stands_in_for(&formats::MPEGTS, &formats::WAV));
        assert!(!stands_in_for(&formats::M4A, &formats::WAV));
        assert!(!stands_in_for(&formats::MKV, &formats::M4A));
    }

    #[test]
    fn integers_come_back_as_they_were() {
        let mut planar = Planar::new(1);
        let samples: Vec<i32> = vec![-8_388_608, -1, 0, 1, 8_388_607];
        planar.channels[0] = samples
            .iter()
            .map(|sample| *sample as f32 / 8_388_608.0)
            .collect();
        let mut collect = crate::audio::Collect::default();
        let spec = Spec {
            channels: 1,
            sample_rate: 8000,
            format: SampleFormat::Int(24),
            layout: crate::audio::Layout::implied(1),
            frames: None,
        };
        collect.start(&spec, &Metadata::default()).unwrap();
        let mut interleaved = Vec::new();
        let mut integers = Vec::new();
        let mut clipped = 0;
        write_chunk(
            &planar,
            samples.len(),
            Written::Exact(24),
            &mut interleaved,
            &mut integers,
            &mut clipped,
            &mut collect,
        )
        .unwrap();
        assert_eq!(collect.ints, samples);
        assert_eq!(clipped, 0);
    }
}
