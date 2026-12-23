//! A file's sound decoded into the audio hub by the streaming decoder
//! the browser's `decodeAudio` runs (`audio::decode`): it is fed the file
//! and its chunks go to a writer, in the sample format the codec has.
//! The container pairs (`converters::decode`) and the ones from Windows
//! Media Audio (`converters::audio`) are read this way.

use std::io::Write;

use crate::audio::checked::Checked;
use crate::audio::decode::{Coding, DecodeError, Options, Planar, Reading, Step};
use crate::audio::fit::Fitted;
use crate::audio::{AudioSink, Block, Metadata, Notes, SampleFormat, Spec};
use crate::converter::{ConvertError, Location, RewindableRead};
use crate::converters::audio::{AudioFormat, write_audio};
use crate::event::Context;
use crate::io::aac::Pcm16;

/// Decodes the sound of the file `reader` holds and writes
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
    /// The 16 bits AAC and WMA are made from, rounded half to even as the
    /// M4A pairs round them.
    Sixteen,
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
    let mut sixteen = Pcm16::new(0, None);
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
                    Coding::Aac { .. } | Coding::Wma => Written::Sixteen,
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
                    Written::Sixteen | Written::Mp3Sixteen => SampleFormat::Int(16),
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
                if matches!(written, Written::Sixteen) {
                    // As the M4A pairs round, whole runs at a time.
                    sixteen.take(&chunk.channels, frames as usize, sink)?;
                    continue;
                }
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
    clipped += sixteen.clipped;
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
        Written::Sixteen | Written::Mp3Sixteen => (32768.0, 32767.0),
    };
    integers.clear();
    for sample in interleaved.iter() {
        let scaled = f64::from(*sample) * scale;
        let rounded = match written {
            Written::Sixteen => scaled.round_ties_even(),
            _ => scaled.round(),
        };
        if rounded > top || rounded < -scale {
            *clipped += 1;
        }
        integers.push(rounded.clamp(-scale, top) as i32);
    }
    sink.block(Block::Int(integers))
}

#[cfg(test)]
mod tests {
    use super::*;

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
