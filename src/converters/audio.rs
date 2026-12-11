//! Every pair between the audio formats: one reader into the audio hub,
//! one writer out of it. A pair is an `AudioPair` value naming its two
//! formats and its fidelity, generated from the codec table as the image
//! pairs are. Everything audio is reached from here: the registry asks
//! this module for its pairs and its formats and knows nothing else.

use std::io::{Read, Write};
use std::sync::OnceLock;

use crate::audio::checked::Checked;
use crate::audio::fit::Fitted;
use crate::audio::source::Seekable;
use crate::audio::{AudioError, AudioSink, Notes, Source};
use crate::converter::{
    ConvertError, Converter, Entry, Fidelity, FidelityKind, Input, Location, RewindableRead, Tier,
};
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::aiff::{AiffWriter, read_aiff};
use crate::io::flac::{FlacWriter, read_flac};
use crate::io::mp3::read_mp3;
use crate::io::wav::{WavWriter, read_wav};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Wav,
    Aiff,
    Flac,
    Mp3,
}

pub struct AudioPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub read: AudioFormat,
    pub write: AudioFormat,
    pub fidelity: Fidelity,
}

/// A converter's file input as the hub's seekable source.
struct File<'a>(&'a mut dyn RewindableRead);

impl Read for File<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Seekable for File<'_> {
    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        self.0.seek_to(position)
    }

    fn length(&self) -> Option<u64> {
        self.0.length()
    }
}

impl Converter for AudioPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        // Every pair streams: the reader hands blocks of frames to the
        // writer and no more than a block is held, whatever the length.
        match self.write {
            AudioFormat::Wav => {
                let mut writer = WavWriter::new(output);
                self.read_into(input, &mut writer, context)
            }
            AudioFormat::Aiff => {
                let mut writer = AiffWriter::new(output);
                self.read_into(input, &mut writer, context)
            }
            AudioFormat::Flac => {
                let effort = context.options.effort.unwrap_or_default();
                let mut writer = FlacWriter::new(output, effort);
                self.read_into(input, &mut writer, context)?;
                // The stream's signature and sizes, known only now, go
                // over the description the file started with.
                if let Some((offset, bytes)) = writer.amendment() {
                    context.amend(
                        offset,
                        bytes,
                        "the FLAC stream's MD5 signature (and its length, if the input did not state one)",
                    );
                }
                Ok(())
            }
            AudioFormat::Mp3 => Err(ConvertError::Unsupported(
                "MP3 is not written yet".to_string(),
            )),
        }
    }
}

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

    /// Reads the input into `writer` and reports what the reader and the
    /// writer had to say.
    fn read_into(
        &self,
        input: Input<'_>,
        writer: &mut dyn AudioSink,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let notes = match input {
            Input::Rewindable(reader) => {
                let mut file = File(reader);
                let mut source = Source::seekable(&mut file);
                read_audio(self.read, &mut source, writer)?
            }
            Input::Stream(reader) => {
                let mut source = Source::stream(reader);
                read_audio(self.read, &mut source, writer)?
            }
        };
        for warning in notes.warnings {
            context.warning(warning);
        }
        for loss in notes.losses {
            context.loss(self.name, Location::default(), loss);
        }
        Ok(())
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

impl From<AudioError> for ConvertError {
    fn from(error: AudioError) -> Self {
        match error {
            AudioError::Malformed(message) => ConvertError::Malformed {
                location: Location::default(),
                message,
            },
            AudioError::Unsupported(message) => ConvertError::Unsupported(message),
            // A sink's refusal of a stream its format cannot hold.
            AudioError::Io(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                ConvertError::Unsupported(error.to_string())
            }
            AudioError::Io(error) => ConvertError::Io(error),
        }
    }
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

static CODECS: [Codec; 4] = [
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
        write: None,
    },
];

/// The worse of two fidelities, carrying both texts when both lose.
fn combine(read: &Fidelity, write: &Fidelity) -> Fidelity {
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

/// Every pair between two codecs, built once.
pub fn pairs() -> &'static [AudioPair] {
    static PAIRS: OnceLock<Vec<AudioPair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in &CODECS {
            let Some(read) = &from.read else {
                continue;
            };
            for to in &CODECS {
                let Some(write) = &to.write else {
                    continue;
                };
                if from.format.id == to.format.id {
                    continue;
                }
                let name = format!("{}-to-{}", from.format.id, to.format.id);
                pairs.push(AudioPair {
                    name: Box::leak(name.into_boxed_str()),
                    from: from.format,
                    to: to.format,
                    read: from.kind,
                    write: to.kind,
                    fidelity: combine(read, write),
                });
            }
        }
        pairs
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
