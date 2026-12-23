//! Every pair between the audio formats: one reader into the audio hub,
//! one writer out of it. A pair is an `AudioPair` value naming its two
//! formats and its fidelity, generated from the codec table as the image
//! pairs are. Everything audio is reached from here: the registry asks
//! this module for its pairs and its formats and knows nothing else.

use std::io::Write;
use std::sync::OnceLock;

use crate::audio::checked::Checked;
use crate::audio::fit::Fitted;
use crate::audio::{
    AudioError, AudioSink, Block, Layout, Metadata, Notes, SampleFormat, Source, Spec,
};
use crate::converter::{
    ConvertError, Converter, Entry, Fidelity, FidelityKind, Input, Location, Tier,
};
use crate::converters::decoded::decode_into;
use crate::converters::source::File;
use crate::event::Context;
use crate::format::Format;
use crate::format::Setting;
use crate::format::formats;
use crate::io::aac::read_aac;
use crate::io::aacenc::{AdtsWriter, Options as AacOptions};
use crate::io::aiff::{AiffWriter, read_aiff};
use crate::io::flac::{FlacWriter, read_flac};
use crate::io::mp3::{Mp3Writer, Options as Mp3Options, Rate, read_mp3};
use crate::io::wav::{WavWriter, read_wav};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Wav,
    Aiff,
    Flac,
    Mp3,
    /// AAC in ADTS frames: read only.
    Aac,
    /// The sound of a Windows Media file (ASF): read only, by the
    /// streaming decoder (`converters::decoded`).
    Wma,
    /// The sound of an M4A file: read only, through its demuxer
    /// (`converters::m4a`), so with the media family too.
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    M4a,
}

pub struct AudioPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub read: AudioFormat,
    pub write: AudioFormat,
    pub fidelity: Fidelity,
}

impl Converter for AudioPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if self.read == AudioFormat::M4a && self.write == AudioFormat::Aac {
            return self.m4a_into_adts(input, output, context);
        }
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if self.read == AudioFormat::M4a && self.write == AudioFormat::Mp3 {
            return self.m4a_into_mp3(input, output, context);
        }
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if self.read == AudioFormat::M4a {
            return crate::converters::m4a::convert(self.name, self.write, input, output, context);
        }
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if self.read == AudioFormat::Aac && self.write == AudioFormat::M4a {
            return self.adts_into_m4a(input, output, context);
        }
        if self.read == AudioFormat::Wma {
            let mut rewound = input.into_rewindable()?;
            return decode_into(&mut rewound, self.write, self.name, output, context);
        }
        self.transcode(input, output, context)
    }

    /// The pairs out of M4A read the codec an earlier stream copy may
    /// have carried in, which they may not decode (Opus out of an Opus
    /// file): the planner takes them as it takes a copy, and puts none
    /// after another. So are the pairs into M4A, which write AAC: a copy
    /// after one could carry it nowhere an M4A file's AAC cannot go
    /// directly (an AAC track into WebM or Opus would be refused).
    fn copies_streams(&self) -> bool {
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        let touches_m4a = self.read == AudioFormat::M4a || self.write == AudioFormat::M4a;
        #[cfg(not(any(all(feature = "audio", feature = "media"), not(feature = "trimmed"))))]
        let touches_m4a = false;
        touches_m4a
    }

    /// M4A into ADTS copies an AAC track and leaves its edit list
    /// behind, and into MP3 copies an MP3 track: as the containers'
    /// pairs into ADTS and MP3, it ends a plan.
    fn ends_plans(&self) -> bool {
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        let copies = self.read == AudioFormat::M4a
            && matches!(self.write, AudioFormat::Aac | AudioFormat::Mp3);
        #[cfg(not(any(all(feature = "audio", feature = "media"), not(feature = "trimmed"))))]
        let copies = false;
        copies
    }

    /// An M4A file's track is chosen with `--audio-track`; a cut or
    /// leaving the tags out is a stream copy's: a FLAC track's into
    /// FLAC, an AAC track's into ADTS and an MP3 track's into MP3 (whose
    /// other tracks are decoded as the containers' are), and an ADTS
    /// stream's into M4A.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let mut options = from.read_options.to_vec();
        if from.id == formats::M4A.id {
            options = vec![Setting::AudioTrack];
            let copied = [&formats::FLAC, &formats::AAC, &formats::MP3];
            if copied.iter().any(|copied| copied.id == to.id) {
                options.extend([Setting::Start, Setting::End, Setting::StripMetadata]);
            }
        }
        if from.id == formats::AAC.id && to.id == formats::M4A.id {
            options.extend([Setting::Start, Setting::End]);
        }
        for setting in to.write_options {
            if !options.contains(setting) {
                options.push(*setting);
            }
        }
        options
    }
}

impl AudioPair {
    /// Reads the input as its format and writes it as the pair's, the
    /// samples between: what every pair does that is not a copy.
    fn transcode(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        // Every pair streams: the reader hands blocks of frames to the
        // writer and no more than a block is held, whatever the length.
        let read = self.read;
        let mut input = Some(input);
        let mut fill = |writer: &mut dyn AudioSink| match input.take() {
            Some(Input::Rewindable(reader)) => {
                let mut file = File(reader);
                let mut source = Source::seekable(&mut file);
                read_audio(read, &mut source, writer)
            }
            Some(Input::Stream(reader)) => {
                let mut source = Source::stream(reader);
                read_audio(read, &mut source, writer)
            }
            None => Ok(Notes::default()),
        };
        write_audio(self.write, self.name, output, context, &mut fill)
    }

    /// An M4A file's AAC track copied into ADTS frames; any other track
    /// decoded and encoded, as the containers' tracks are.
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    fn m4a_into_adts(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::converters::aac_copy::{self, Copied};
        let mut rewound = input.into_rewindable()?;
        match aac_copy::into_adts(&mut rewound, self.name, output, context)? {
            Copied::Done => return Ok(()),
            Copied::Declined(why) => aac_copy::declined(self.name, why, context),
        }
        crate::converter::RewindableRead::rewind(&mut rewound)?;
        crate::converters::decoded::decode_into(
            &mut rewound,
            AudioFormat::Aac,
            self.name,
            output,
            context,
        )
    }

    /// An M4A file's MP3 track copied into an MP3 file; any other track
    /// decoded and encoded.
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    fn m4a_into_mp3(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::converters::aac_copy::Copied;
        use crate::converters::mp3_copy;
        let mut rewound = input.into_rewindable()?;
        let why = match mp3_copy::into_mp3(&mut rewound, self.name, output, context)? {
            Copied::Done => return Ok(()),
            Copied::Declined(why) => why,
        };
        crate::converter::RewindableRead::rewind(&mut rewound)?;
        let copy = &context.options.copy;
        if copy.start.is_some() || copy.end.is_some() || copy.strip_metadata {
            crate::converters::decoded::decode_into(
                &mut rewound,
                self.write,
                self.name,
                output,
                context,
            )?;
        } else {
            let input = Input::Rewindable(&mut rewound);
            crate::converters::m4a::convert(self.name, self.write, input, output, context)?;
        }
        mp3_copy::declined(self.name, why, context);
        Ok(())
    }

    /// An ADTS stream's frames copied into an M4A file; a stream the
    /// copy declines decoded and encoded.
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    fn adts_into_m4a(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::converters::sound_copy::{self, Sound, Target};
        use crate::io::isobmff::mux::Brand;
        let mut rewound = input.into_rewindable()?;
        let target = Target::Iso(Brand::M4a);
        let declined =
            sound_copy::run(&mut rewound, Sound::Aac, target, self.name, output, context)?;
        let Some(why) = declined else {
            return Ok(());
        };
        let copy = &context.options.copy;
        // `--codec copy` asks for no encoding.
        if copy.codec == Some(crate::media::options::AudioCodec::Copy) {
            return Err(sound_copy::refused(Sound::Aac, &why));
        }
        if copy.start.is_some() || copy.end.is_some() {
            return Err(ConvertError::Unsupported(format!(
                "the ADTS stream is not copied as it is ({why}), and a cut (--start, --end) is made of a copy: convert it whole, then cut the result"
            )));
        }
        crate::converters::aac_copy::declined(self.name, Some(why), context);
        crate::converter::RewindableRead::rewind(&mut rewound)?;
        self.transcode(Input::Rewindable(&mut rewound), output, context)
    }
}

/// Makes `format`'s writer over `output`, lets `fill` give it a stream,
/// and reports what was said along the way.
pub(crate) fn write_audio(
    format: AudioFormat,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
    fill: &mut dyn FnMut(&mut dyn AudioSink) -> Result<Notes, ConvertError>,
) -> Result<(), ConvertError> {
    let notes = match format {
        AudioFormat::Wav => {
            let mut writer = if context.output_rewindable {
                WavWriter::rewindable(output)
            } else {
                WavWriter::new(output)
            };
            let notes = fill(&mut writer)?;
            // The sizes of a stream of unknown length, known only now.
            if let Some((offset, bytes)) = writer.amendment() {
                context.amend(offset, bytes, "the WAV's sizes");
            }
            notes
        }
        AudioFormat::Aiff => {
            let mut writer = if context.output_rewindable {
                AiffWriter::rewindable(output)
            } else {
                AiffWriter::new(output)
            };
            let notes = fill(&mut writer)?;
            if let Some((offset, bytes)) = writer.amendment() {
                context.amend(offset, bytes, "the AIFF's sizes");
            }
            notes
        }
        AudioFormat::Flac => {
            let effort = context.options.effort.unwrap_or_default();
            let mut writer = FlacWriter::new(output, effort);
            let notes = fill(&mut writer)?;
            // The stream's signature and sizes, known only now, go
            // over the description the file started with.
            if let Some((offset, bytes)) = writer.amendment() {
                context.amend(
                    offset,
                    bytes,
                    "the FLAC stream's MD5 signature (and its length, if the input did not state one)",
                );
            }
            notes
        }
        AudioFormat::Mp3 => {
            let quality = context.options.quality.unwrap_or(MP3_QUALITY);
            // A bitrate asks for a constant rate; a quality (or
            // neither) for whatever each frame needs.
            let rate = match context.options.bitrate {
                Some(kilobits) => Rate::Constant(kilobits),
                None => Rate::Variable((100.0 - f32::from(quality)) / 10.0),
            };
            if context.options.bitrate.is_some() && context.options.quality.is_some() {
                context.warning(
                    "a bitrate sets a constant rate; the quality is not used with it".to_string(),
                );
            }
            let options = Mp3Options {
                rate,
                effort: context.options.effort.unwrap_or_default(),
            };
            let mut writer = Mp3Writer::new(output, options);
            let notes = fill(&mut writer)?;
            // The frame and byte counts and the padding, known only
            // now, go over the description the audio started with.
            if let Some((offset, bytes)) = writer.amendment() {
                context.amend(
                    offset,
                    bytes,
                    "the MP3's description frame (its length, seek table and the samples to cut from its end)",
                );
            }
            notes
        }
        AudioFormat::Aac => {
            let options = aac_options(context);
            let tags = context.options.adts_tags && !context.options.copy.strip_metadata;
            fill(&mut AdtsWriter::new(output, options).with_tags(tags))?
        }
        AudioFormat::Wma => {
            return Err(ConvertError::Unsupported(
                "Windows Media Audio is not written".to_string(),
            ));
        }
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        AudioFormat::M4a => {
            use crate::io::aacenc::{M4aWriter, Placement};
            use crate::media::options::Layout;
            let options = aac_options(context);
            let placement = match context.options.copy.layout {
                Some(Layout::End) => Placement::End,
                Some(Layout::Fragmented) => Placement::Fragmented(2000),
                Some(Layout::FastStart) | None => Placement::FastStart,
            };
            let mut writer = M4aWriter::new(output, options, placement);
            let mut notes = if context.options.copy.strip_metadata {
                let mut stripped = StripTags { sink: &mut writer };
                fill(&mut stripped)?
            } else {
                fill(&mut writer)?
            };
            for (offset, bytes, what) in writer.amendments() {
                context.amend(*offset, bytes.clone(), what);
            }
            let mut own = Notes::default();
            writer.notes(&mut own);
            notes.append(own);
            notes
        }
    };
    for remark in notes.remarks {
        context.debug(remark);
    }
    for warning in notes.warnings {
        context.warning(warning);
    }
    for loss in notes.losses {
        context.loss(name, Location::default(), loss);
    }
    Ok(())
}

/// The AAC encoder's options from the conversion's: a bitrate asks for
/// a constant rate, a quality (or neither) for a variable one.
pub(crate) fn aac_options(context: &mut Context<'_>) -> AacOptions {
    if context.options.bitrate.is_some() && context.options.quality.is_some() {
        context
            .warning("a bitrate sets a constant rate; the quality is not used with it".to_string());
    }
    aac_settings(
        context.options.quality,
        context.options.bitrate,
        context.options.effort,
    )
}

pub use crate::io::aacenc::{QUALITY as AAC_QUALITY, settings as aac_settings};

/// A sink that passes everything on but the tags (`--strip-metadata`).
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
struct StripTags<'a> {
    sink: &'a mut dyn AudioSink,
}

#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
impl AudioSink for StripTags<'_> {
    fn start(&mut self, spec: &Spec, _metadata: &Metadata) -> std::io::Result<()> {
        self.sink.start(spec, &Metadata::default())
    }

    fn block(&mut self, block: Block<'_>) -> std::io::Result<()> {
        self.sink.block(block)
    }

    fn finish(&mut self) -> std::io::Result<()> {
        self.sink.finish()
    }

    fn notes(&mut self, notes: &mut Notes) {
        self.sink.notes(notes);
    }
}

/// Samples a caller holds, with no file around them.
pub enum Samples<'a> {
    /// Interleaved 16-bit integers.
    Int16(&'a [i16]),
    /// Interleaved floats, full scale at one.
    Float32(&'a [f32]),
    /// Floats a channel after another: the first channel whole, then
    /// the second.
    Planar32(&'a [f32]),
}

/// Writes `samples` (of `channels` channels at `sample_rate`) as `to`,
/// with no container read first: what `convert` does with a WAV of the
/// same samples. The fidelity the writer declares.
pub fn encode_samples(
    to: &'static Format,
    sample_rate: u32,
    channels: u16,
    samples: &Samples<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<Fidelity, ConvertError> {
    encode_samples_reporting(
        to,
        sample_rate,
        channels,
        samples,
        output,
        context,
        &mut |_| {},
    )
}

/// `encode_samples`, telling `progress` how much of the samples the
/// writer has taken (0 to 1) after each block of them: what a host shows
/// of a long encoding.
pub fn encode_samples_reporting(
    to: &'static Format,
    sample_rate: u32,
    channels: u16,
    samples: &Samples<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
    progress: &mut dyn FnMut(f64),
) -> Result<Fidelity, ConvertError> {
    let Some(codec) = CODECS.iter().find(|codec| codec.format.id == to.id) else {
        return Err(ConvertError::Unsupported(format!(
            "{} is not an audio format",
            to.id
        )));
    };
    let Some(fidelity) = codec.write else {
        return Err(ConvertError::Unsupported(format!(
            "{} is not written",
            to.id
        )));
    };
    let count = match samples {
        Samples::Int16(samples) => samples.len(),
        Samples::Float32(samples) | Samples::Planar32(samples) => samples.len(),
    };
    let width = usize::from(channels.max(1));
    let malformed = |message: &str| ConvertError::Malformed {
        location: Location::default(),
        message: message.to_string(),
    };
    if channels == 0 || count % width != 0 {
        return Err(malformed(
            "the samples are not whole frames of the channels given",
        ));
    }
    let spec = Spec {
        channels,
        sample_rate,
        format: match samples {
            Samples::Int16(_) => SampleFormat::Int(16),
            Samples::Float32(_) | Samples::Planar32(_) => SampleFormat::Float32,
        },
        layout: Layout::UNSPECIFIED,
        frames: Some((count / width) as u64),
    };
    let mut fill = |writer: &mut dyn AudioSink| -> Result<Notes, ConvertError> {
        let mut fitted = Fitted::new(writer);
        let mut checked = Checked::new(&mut fitted);
        let fed = feed(&spec, samples, &mut checked, progress);
        if let Some(message) = checked.failure() {
            return Err(malformed(message));
        }
        fed.map_err(AudioError::from)?;
        let mut notes = Notes::default();
        checked.notes(&mut notes);
        Ok(notes)
    };
    write_audio(codec.kind, "samples", output, context, &mut fill)?;
    Ok(fidelity)
}

/// Hands `samples` to `sink` a block at a time, telling `progress` how
/// much was handed after each.
fn feed(
    spec: &Spec,
    samples: &Samples<'_>,
    sink: &mut dyn AudioSink,
    progress: &mut dyn FnMut(f64),
) -> std::io::Result<()> {
    let width = usize::from(spec.channels);
    let block = crate::audio::BLOCK_FRAMES * width;
    let total = match samples {
        Samples::Int16(samples) => samples.len(),
        Samples::Float32(samples) | Samples::Planar32(samples) => samples.len(),
    };
    let mut handed = 0usize;
    let mut told = |count: usize| {
        handed += count;
        progress(handed as f64 / total.max(1) as f64);
    };
    sink.start(spec, &Metadata::default())?;
    match samples {
        Samples::Int16(samples) => {
            let mut wide = Vec::with_capacity(block);
            for part in samples.chunks(block) {
                wide.clear();
                wide.extend(part.iter().map(|sample| i32::from(*sample)));
                sink.block(Block::Int(&wide))?;
                told(part.len());
            }
        }
        Samples::Float32(samples) => {
            for part in samples.chunks(block) {
                sink.block(Block::Float32(part))?;
                told(part.len());
            }
        }
        Samples::Planar32(samples) => {
            let frames = samples.len() / width;
            let mut woven = Vec::with_capacity(block);
            for start in (0..frames).step_by(crate::audio::BLOCK_FRAMES) {
                let end = (start + crate::audio::BLOCK_FRAMES).min(frames);
                woven.clear();
                for frame in start..end {
                    for channel in 0..width {
                        woven.push(samples[channel * frames + frame]);
                    }
                }
                sink.block(Block::Float32(&woven))?;
                told(woven.len());
            }
        }
    }
    sink.finish()?;
    progress(1.0);
    Ok(())
}

/// The quality an MP3 is written at when none is asked for: LAME's
/// `-V 2`.
pub const MP3_QUALITY: u8 = 80;

impl AudioPair {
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

/// Reads `format` from `source` into `sink` through the hub's guard and
/// its sample-format adapter, and gathers everyone's notes. The sink is
/// guarded: a stream that never starts or ends, or samples that are not
/// the stream's, is the file's fault, whichever reader let it through.
pub fn read_audio(
    format: AudioFormat,
    source: &mut Source<'_>,
    sink: &mut dyn AudioSink,
) -> Result<Notes, ConvertError> {
    let mut fitted = Fitted::new(sink);
    let mut checked = Checked::new(&mut fitted);
    let read = match format {
        AudioFormat::Wav => read_wav(source, &mut checked),
        AudioFormat::Aiff => read_aiff(source, &mut checked),
        AudioFormat::Flac => read_flac(source, &mut checked),
        AudioFormat::Mp3 => read_mp3(source, &mut checked),
        AudioFormat::Aac => read_aac(source, &mut checked),
        AudioFormat::Wma => Err(AudioError::unsupported(
            "a Windows Media file is read by the streaming decoder",
        )),
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        AudioFormat::M4a => Err(AudioError::unsupported(
            "an M4A file is read through its demuxer, not as a stream",
        )),
    };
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

/// One audio format: what its reader and its writer lose. Every pair
/// between two codecs is generated from this table, its fidelity the
/// worse of the reader's and the writer's with both texts.
struct Codec {
    format: &'static Format,
    kind: AudioFormat,
    read: Option<Fidelity>,
    write: Option<Fidelity>,
}

static CODECS: &[Codec] = &[
    Codec {
        format: &formats::WAV,
        kind: AudioFormat::Wav,
        read: Some(Fidelity::Conditional(
            "samples, channel layout and tags (INFO and ID3) are kept as they are; other chunks (cue points, sampler and broadcast data) are dropped, as are tags stored after the samples when the input is a stream",
        )),
        write: Some(Fidelity::Lossless),
    },
    Codec {
        format: &formats::AIFF,
        kind: AudioFormat::Aiff,
        read: Some(Fidelity::Conditional(
            "samples and tags (the text chunks and ID3) are kept as they are; markers, instrument and application chunks are dropped, a fractional sample rate is rounded, and tags stored after the samples are dropped when the input is a stream",
        )),
        write: Some(Fidelity::Conditional(
            "the speaker layout of more than two channels is not stored; audio past 4 GiB does not fit",
        )),
    },
    Codec {
        format: &formats::FLAC,
        kind: AudioFormat::Flac,
        read: Some(Fidelity::Conditional(
            "samples are decoded bit for bit and checked against the stream's MD5 signature; tags and pictures are kept; cue sheets, seek tables and application blocks are dropped",
        )),
        write: Some(Fidelity::Conditional(
            "integer samples are kept bit for bit; float samples become integers (32-bit float to 24 bits, 64-bit to 32), clipped at full scale; more than 8 channels or a rate past 1,048,575 Hz does not fit",
        )),
    },
    Codec {
        format: &formats::MP3,
        kind: AudioFormat::Mp3,
        read: Some(Fidelity::Conditional(
            "the audio is decoded to 16-bit samples, without the samples the encoder added around it when the file says how many; tags and pictures (ID3v2, and ID3v1 and APE when the input is a file) are kept; damaged frames become silence",
        )),
        write: Some(Fidelity::Lossy(
            "the audio is encoded with loss: what the ear would not hear is left out, more of it the lower the quality or bitrate, and nothing above a cutoff (18.5 kHz at the default quality); tags and pictures are kept; one or two channels at 8 to 48 kHz only",
        )),
    },
    Codec {
        format: &formats::AAC,
        kind: AudioFormat::Aac,
        read: Some(Fidelity::Conditional(
            "AAC-LC and HE-AAC (band replication and parametric stereo, at twice the core's rate) are decoded to 16-bit samples, the encoder's priming at the start kept (an ADTS stream does not say how long it is); band replication that first appears after the first frame, or keeps the core's rate, is left out (a loss); an ID3 tag is kept; damaged frames become silence",
        )),
        write: Some(Fidelity::Lossy(AAC_WRITE)),
    },
    #[cfg(any(feature = "wma", not(feature = "trimmed")))]
    Codec {
        format: &formats::WMA,
        kind: AudioFormat::Wma,
        read: Some(Fidelity::Conditional(
            "one audio track is decoded (the first, or --audio-track's) and other tracks (video, further sound), chapters and script commands are dropped; Windows Media Audio 1 and 2 are decoded to 16-bit samples, from the first packet's time to the end the header states; --start and --end cut the sound; tags and cover art are kept; damaged frames become silence; Windows Media Audio 9 Professional, Lossless and Voice, other codecs and protected (DRM) files are refused",
        )),
        write: None,
    },
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    Codec {
        format: &formats::M4A,
        kind: AudioFormat::M4a,
        read: Some(Fidelity::Conditional(
            "one audio track is decoded (the first, or --audio-track's) and other tracks are left out; AAC-LC and HE-AAC (band replication and parametric stereo, at twice the core's rate) are decoded to 16-bit samples with the encoder's priming cut as the edit list says (band replication that first appears after the first frame, or keeps the core's rate, is left out, a loss); ALAC and FLAC are decoded bit for bit and MP3 as an MP3 file is, and a FLAC track into FLAC is copied as it is; tags and cover art are kept; Opus and other codecs are refused",
        )),
        write: Some(Fidelity::Lossy(M4A_WRITE)),
    },
];

/// What writing AAC loses, in an ADTS stream or an M4A file.
pub(crate) const AAC_WRITE: &str = "the audio is encoded as AAC-LC with loss: what the ear would not hear is left out, more of it the lower the quality or bitrate, and nothing above a cutoff (19 kHz at the default quality); 1, 2, 3, 5 or 6 channels at the standard's rates (8 to 96 kHz) only; tags and pictures are dropped, as an ID3 tag ahead of the frames makes some players refuse the stream (--adts-tags writes one); the stream starts with the encoder's 1024 samples of priming, which ADTS has no way to say to cut";

/// What writing an M4A file loses.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub(crate) const M4A_WRITE: &str = "the audio is encoded as AAC-LC with loss: what the ear would not hear is left out, more of it the lower the quality or bitrate, and nothing above a cutoff (19 kHz at the default quality); 1, 2, 3, 5 or 6 channels at the standard's rates (8 to 96 kHz) only; the encoder's priming and padding are cut by the edit list; tags and cover art are kept";

/// The worse of two fidelities, carrying both texts when both lose.
pub(crate) fn combine(read: &Fidelity, write: &Fidelity) -> Fidelity {
    let text = |fidelity: &Fidelity| match fidelity {
        Fidelity::Lossless => None,
        Fidelity::Conditional(text) | Fidelity::Lossy(text) => Some(*text),
    };
    let joined: &'static str = match (text(read), text(write)) {
        (None, None) => return Fidelity::Lossless,
        (Some(one), None) | (None, Some(one)) => one,
        (Some(first), Some(second)) => {
            // Built once per pair when the table is first read.
            Box::leak(format!("{first}; {second}").into_boxed_str())
        }
    };
    if read.kind() == FidelityKind::Lossy || write.kind() == FidelityKind::Lossy {
        Fidelity::Lossy(joined)
    } else {
        Fidelity::Conditional(joined)
    }
}

/// The fidelity of a pair that copies what it can: M4A into ADTS and
/// MP3, and ADTS into M4A. `decoded` is what the pair loses otherwise.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
fn copied(read: AudioFormat, write: AudioFormat, decoded: &Fidelity) -> Option<Fidelity> {
    use crate::converters::aac_copy;
    match (read, write) {
        (AudioFormat::M4a, AudioFormat::Aac) => Some(aac_copy::into_adts_fidelity()),
        (AudioFormat::Aac, AudioFormat::M4a) => {
            Some(crate::converters::sound_copy::aac_into_m4a_fidelity())
        }
        (AudioFormat::M4a, AudioFormat::Mp3) => {
            Some(crate::converters::mp3_copy::fidelity(decoded, true))
        }
        _ => None,
    }
}

#[cfg(not(any(all(feature = "audio", feature = "media"), not(feature = "trimmed"))))]
fn copied(_read: AudioFormat, _write: AudioFormat, _decoded: &Fidelity) -> Option<Fidelity> {
    None
}

/// Every pair between two codecs, built once.
pub fn pairs() -> &'static [AudioPair] {
    static PAIRS: OnceLock<Vec<AudioPair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in CODECS {
            let Some(read) = &from.read else {
                continue;
            };
            for to in CODECS {
                let Some(write) = &to.write else {
                    continue;
                };
                if from.format.id == to.format.id {
                    continue;
                }
                let name = format!("{}-to-{}", from.format.id, to.format.id);
                let decoded = combine(read, write);
                let fidelity = copied(from.kind, to.kind, &decoded).unwrap_or(decoded);
                pairs.push(AudioPair {
                    name: Box::leak(name.into_boxed_str()),
                    from: from.format,
                    to: to.format,
                    read: from.kind,
                    write: to.kind,
                    fidelity,
                });
            }
        }
        pairs
    })
}

/// Every writer: its format, its kind and what it loses.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub(crate) fn writers() -> impl Iterator<Item = (&'static Format, AudioFormat, &'static Fidelity)> {
    CODECS.iter().filter_map(|codec| {
        let write = codec.write.as_ref()?;
        Some((codec.format, codec.kind, write))
    })
}

/// Every codec's format: what the registry lists.
pub fn codecs() -> impl Iterator<Item = &'static Format> {
    CODECS.iter().map(|codec| codec.format)
}

/// Whether an audio codec reads or writes `format`.
pub fn is_audio_format(format: &'static Format) -> bool {
    CODECS.iter().any(|codec| codec.format.id == format.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_codec_reaches_every_other() {
        let readers = CODECS.iter().filter(|codec| codec.read.is_some()).count();
        let writers = CODECS.iter().filter(|codec| codec.write.is_some()).count();
        let both = CODECS
            .iter()
            .filter(|codec| codec.read.is_some() && codec.write.is_some())
            .count();
        assert_eq!(pairs().len(), readers * writers - both);
    }
}
