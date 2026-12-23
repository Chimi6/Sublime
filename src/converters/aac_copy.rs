//! AAC copied, not decoded, between a container and an ADTS stream: a
//! container's AAC track (MP4, MOV, M4A, 3GP, Matroska, WebM, MPEG-TS)
//! into ADTS frames (`.aac`), and an ADTS stream's frames into an M4A
//! file. The access units are the source's byte for byte; only what is
//! around them is made here (`io::aac::adts`). The pairs into AAC and
//! between AAC and M4A run these first and decode and encode only what
//! they decline: a track of another codec, or a stream whose setup or
//! frames the other side cannot state.
//!
//! The packets come from the reading the decoding runs
//! (`audio::decode::Reading` with `Options::packets`), so the track is
//! chosen, sought and cut as a decoding would choose, seek and cut it:
//! `--start` and `--end` keep the whole frames from the one before the
//! frame the start falls in to the one the end falls in.
//!
//! What ADTS cannot say is said as a loss: the edit list of the source
//! (its encoder's priming and padding, which a decoder of the ADTS
//! stream then plays). Into M4A the ADTS stream states no priming, so
//! the file has no edit list and a player plays the priming as the ADTS
//! stream's player does: said as a warning.

use std::io::Write;

use crate::audio::decode::{Coding, Options, Reading, Step};
use crate::converter::{ConvertError, Fidelity, Location, RewindableRead};
use crate::converters::decode::{convert_error, feed, length_of};
use crate::event::Context;
use crate::io::aac::AdtsHeader;
use crate::io::aac::adts::{Framer, unframe};
use crate::io::id3::{MAX_TAG_BYTES, read_id3, tag_length, write_id3};
use crate::io::isobmff::mux::Brand;
use crate::media::{self, Audio, Data, Demuxer, Media, MediaError, Packet, Track, TrackKind};

/// What a copy into ADTS keeps and loses.
const INTO_ADTS: &str = "an AAC track (AAC-LC or HE-AAC; the first, or --audio-track's) is copied into ADTS frames access unit for access unit, not decoded: each behind a header that restates its setup (HE-AAC by its core, as the stream signals band replication itself), a program configuration put ahead of the first when the setup arranges the channels by one; the source's edit list (the encoder's priming and padding) is not kept, since ADTS cannot say it, so a decoder plays them; --start and --end cut at whole frames, from the frame before the one the start falls in (which the first frame asked for overlaps) to the one the end falls in; tags are dropped, as an ID3 tag ahead of the frames makes some players refuse the stream (--adts-tags writes one); other tracks are left out; a track of another codec, or an AAC setup an ADTS header cannot state (another object type, a rate not listed, 960-sample frames), is decoded and encoded again";

/// What a copy of an ADTS stream into M4A keeps and loses.
const INTO_M4A: &str = "the ADTS frames' access units are copied into the M4A file as they are, not decoded, their setup in the sample entry (a program configuration's, or with band replication restated as the first frame shows it); the frames' checksums are dropped; the stream does not say how much priming its encoder added, so the file has no edit list and a player plays the priming as the ADTS stream's does; the ID3 tag's tags are kept; a stream of frames of several raw data blocks is decoded and encoded again";

/// The fidelity of the pairs into ADTS from a container: a copy of an
/// AAC track, any other decoded and encoded.
pub fn into_adts_fidelity() -> Fidelity {
    let decoded = crate::converters::decode::READ;
    let read = match decoded {
        Fidelity::Lossless => "",
        Fidelity::Conditional(text) | Fidelity::Lossy(text) => text,
    };
    let write = crate::converters::audio::AAC_WRITE;
    let text = format!("{INTO_ADTS}: {read}; {write}");
    Fidelity::Conditional(Box::leak(text.into_boxed_str()))
}

/// The fidelity of ADTS into M4A: a copy, or what decoding and encoding
/// loses.
pub fn into_m4a_fidelity() -> Fidelity {
    let write = crate::converters::audio::M4A_WRITE;
    let text = format!("{INTO_M4A}: {write}");
    Fidelity::Conditional(Box::leak(text.into_boxed_str()))
}

/// Says why an AAC stream that could have been copied is decoded and
/// encoded instead; nothing for a track of another codec.
pub fn declined(name: &'static str, why: Option<String>, context: &mut Context<'_>) {
    if let Some(why) = why {
        context.loss(
            name,
            Location::default(),
            format!(
                "the AAC stream is not copied as it is: {why}; it is decoded and encoded again"
            ),
        );
    }
}

/// What a copy came to.
pub enum Copied {
    /// The file is written.
    Done,
    /// Nothing was written: the track is not AAC (`None`), or it is and
    /// the other side cannot state it (why, in words).
    Declined(Option<String>),
}

/// The packets of `reader`'s audio track as the conversion's options
/// choose and cut them, `preroll` of them before the one a start falls
/// in.
pub(crate) fn reading(
    reader: &mut dyn RewindableRead,
    preroll: u32,
    context: &Context<'_>,
) -> Result<Reading, ConvertError> {
    let copy = &context.options.copy;
    let seconds = |microseconds: u64| microseconds as f64 / 1_000_000.0;
    let options = Options {
        start: copy.start.map(seconds),
        end: copy.end.map(seconds),
        track: copy.audio_track,
        packets: true,
        preroll,
        ..Options::default()
    };
    let length = length_of(reader)?;
    reader.rewind()?;
    Ok(Reading::new(length, options))
}

/// Runs `reading` to its next step that is not a request for bytes.
pub(crate) fn next_step(
    reading: &mut Reading,
    reader: &mut dyn RewindableRead,
) -> Result<Step, ConvertError> {
    loop {
        match reading.advance().map_err(convert_error)? {
            Step::Need { offset, length } => feed(reading, reader, offset, length)?,
            step => return Ok(step),
        }
    }
}

/// Says that the encoding options do nothing to a copy of `codec`.
pub(crate) fn unused_settings(codec: &str, context: &mut Context<'_>) {
    let options = &context.options;
    let set = options.quality.is_some() || options.bitrate.is_some() || options.effort.is_some();
    if set {
        context.warning(format!(
            "the {codec} is copied as it is, not encoded: the quality, bitrate and effort are not used"
        ));
    }
}

/// Copies the AAC track of the container file `reader` holds into ADTS
/// frames, behind an ID3 tag of its tags when asked (`adts_tags`).
pub fn into_adts(
    reader: &mut dyn RewindableRead,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<Copied, ConvertError> {
    let mut reading = reading(reader, 1, context)?;
    let malformed = |message: String| ConvertError::Malformed {
        location: Location::default(),
        message,
    };
    let lose = |context: &mut Context<'_>, message: String| {
        context.loss(name, Location::default(), message);
    };
    let mut framer: Option<Framer> = None;
    let mut frame = Vec::new();
    // The decoder's notes at the description are of decoding, which a
    // copy does not do; the source's found later are said.
    let mut said_already = 0;
    let mut rate = 1u32;
    let mut lead = 0u64;
    let mut stated: Option<u64> = None;
    let mut span: Option<(u64, u64)> = None;
    loop {
        match next_step(&mut reading, reader)? {
            Step::Need { .. } | Step::Chunk => {}
            Step::Info => {
                let (Some(described), Some(info)) = (reading.described(), reading.info()) else {
                    return Err(malformed("the file was not described".to_string()));
                };
                if described.coding != (Coding::Aac { adts: false }) {
                    return Ok(Copied::Declined(None));
                }
                match Framer::new(&described.private) {
                    Ok(made) => framer = Some(made),
                    Err(why) => return Ok(Copied::Declined(Some(why))),
                }
                said_already = info.warnings.len();
                rate = info.sample_rate.max(1);
                lead = described.lead;
                stated = described.frames;
                unused_settings("AAC", context);
                let beside = reading.beside();
                for left in beside.left_out {
                    // The reading words it for a decoding.
                    let copied = left.replace("one audio track is decoded", "one is copied");
                    lose(context, copied);
                }
                let tagged = !context.options.copy.strip_metadata && !beside.metadata.is_empty();
                if tagged && !context.options.adts_tags {
                    lose(context, crate::io::aacenc::TAGS_DROPPED.to_string());
                } else if tagged {
                    let tag = write_id3(&beside.metadata);
                    if tag.len() > MAX_TAG_BYTES {
                        lose(
                            context,
                            "the tags and pictures are too large for an ID3 tag and are dropped"
                                .to_string(),
                        );
                    } else {
                        output.write_all(&tag)?;
                    }
                }
            }
            Step::Packet => {
                let Some(framer) = framer.as_mut() else {
                    return Err(malformed("a packet before the description".to_string()));
                };
                let (unit, at, frames) = reading.packet();
                frame.clear();
                framer.frame(unit, &mut frame).map_err(malformed)?;
                output.write_all(&frame)?;
                let first = span.map_or(at, |(first, _)| first);
                span = Some((first, at + frames));
            }
            Step::Done => break,
        }
    }
    for remark in reading.remarks() {
        context.debug(remark.clone());
    }
    for warning in reading.warnings().iter().skip(said_already) {
        lose(context, warning.clone());
    }
    let copy = &context.options.copy;
    let cut = copy.start.is_some() || copy.end.is_some();
    let Some((first, last)) = span else {
        return Ok(Copied::Done);
    };
    if cut {
        let seconds = |frame: u64| (frame as f64 - lead as f64) / f64::from(rate);
        context.warning(format!(
            "the copy is cut at whole AAC frames: it runs from {:.3} s to {:.3} s of the source (the frame before the one the start falls in is kept, which the first frame asked for overlaps)",
            seconds(first),
            seconds(last)
        ));
    } else {
        let padding = stated.map_or(0, |frames| last.saturating_sub(lead + frames));
        let mut cuts = Vec::new();
        if lead > 0 {
            cuts.push(format!(
                "{lead} frames of the encoder's priming from the start"
            ));
        }
        if padding > 0 {
            cuts.push(format!("{padding} frames of padding from the end"));
        }
        if !cuts.is_empty() {
            lose(
                context,
                format!(
                    "the source's edit list, which cuts {}, is not kept: ADTS has no way to say it, so a decoder plays them",
                    cuts.join(" and ")
                ),
            );
        }
    }
    Ok(Copied::Done)
}

/// An ADTS stream read as one AAC track whose packets are its frames'
/// access units, headers left behind: what an M4A file is written from.
struct AdtsDemuxer<'a> {
    reading: Reading,
    reader: &'a mut dyn RewindableRead,
    media: Media,
}

fn media_error(error: ConvertError) -> MediaError {
    match error {
        ConvertError::Io(error) => MediaError::Io(error),
        ConvertError::Malformed { message, .. } => MediaError::Malformed(message),
        ConvertError::Unsupported(message) => MediaError::Unsupported(message),
    }
}

impl Demuxer for AdtsDemuxer<'_> {
    fn media(&self) -> &Media {
        &self.media
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, MediaError> {
        loop {
            match next_step(&mut self.reading, self.reader).map_err(media_error)? {
                Step::Packet => {
                    let (frame, at, frames) = self.reading.packet();
                    let Some(unit) = unframe(frame) else {
                        return Err(MediaError::Malformed(
                            "an ADTS frame holds several raw data blocks".to_string(),
                        ));
                    };
                    let time = i64::try_from(at).unwrap_or(i64::MAX);
                    return Ok(Some(Packet {
                        track: 0,
                        dts: time,
                        pts: time,
                        duration: u32::try_from(frames).unwrap_or(u32::MAX),
                        keyframe: true,
                        data: Data::Bytes(unit.to_vec()),
                    }));
                }
                Step::Done => return Ok(None),
                Step::Need { .. } | Step::Info | Step::Chunk => {}
            }
        }
    }
}

/// The tags of the ID3 tag an ADTS file starts with.
fn leading_tags(
    reader: &mut dyn RewindableRead,
    context: &mut Context<'_>,
) -> Result<crate::audio::Metadata, ConvertError> {
    let mut head = [0u8; 10];
    reader.rewind()?;
    let mut filled = 0;
    while filled < head.len() {
        let read = reader.read(&mut head[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    let Some(length) = tag_length(&head[..filled]) else {
        reader.rewind()?;
        return Ok(crate::audio::Metadata::default());
    };
    let wanted = length.min(MAX_TAG_BYTES);
    reader.rewind()?;
    let mut tag = vec![0u8; wanted];
    reader.read_exact(&mut tag)?;
    reader.rewind()?;
    let mut notes = crate::audio::Notes::default();
    let metadata = read_id3(&tag, &mut notes);
    for warning in notes.warnings {
        context.warning(warning);
    }
    Ok(metadata)
}

/// Copies the frames of the ADTS stream `reader` holds into an M4A
/// file, their access units as they are.
pub fn into_m4a(
    reader: &mut dyn RewindableRead,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<Copied, ConvertError> {
    // Every frame is looked at first: one of several raw data blocks
    // cannot be one sample, and the copy is declined before anything is
    // written.
    let mut reading = reading(reader, 1, context)?;
    let mut checksums = false;
    loop {
        match next_step(&mut reading, reader)? {
            Step::Info => {
                let coding = reading
                    .described()
                    .map(|described| described.coding.clone());
                if coding != Some(Coding::Aac { adts: true }) {
                    return Ok(Copied::Declined(None));
                }
            }
            Step::Packet => {
                let (frame, _, _) = reading.packet();
                if unframe(frame).is_none() {
                    return Ok(Copied::Declined(Some(
                        "a frame holds several raw data blocks, which an M4A sample cannot hold as one".to_string(),
                    )));
                }
                checksums |= AdtsHeader::parse(frame).is_some_and(|header| header.protected);
            }
            Step::Done => break,
            Step::Need { .. } | Step::Chunk => {}
        }
    }
    let metadata = leading_tags(reader, context)?;
    let reading = reading_described(reader, context)?;
    let (Some(described), Some(info)) = (reading.described(), reading.info()) else {
        return Err(ConvertError::Malformed {
            location: Location::default(),
            message: "the file was not described".to_string(),
        });
    };
    let rate = info.sample_rate;
    let mut track = Track::new(1, TrackKind::Audio, media::Codec::Aac, rate);
    track.config = described.private.clone();
    track.audio = Some(Audio {
        sample_rate: rate,
        channels: info.channels,
        bits: 16,
    });
    let media = Media {
        timescale: rate,
        duration: None,
        tracks: vec![track],
        metadata,
    };
    unused_settings("AAC", context);
    if checksums {
        context.warning(
            "the ADTS frames' checksums are dropped: an M4A file does not keep them".to_string(),
        );
    }
    context.warning(
        "an ADTS stream does not say how many samples of priming its encoder added: the M4A file has no edit list to cut them, and a player plays them as it plays the ADTS stream's".to_string(),
    );
    let mut demuxer = AdtsDemuxer {
        reading,
        reader,
        media,
    };
    let mut nothing: &[u8] = &[];
    crate::converters::container::write_from(
        &mut demuxer,
        &mut nothing,
        Brand::M4a,
        name,
        output,
        context,
    )?;
    Ok(Copied::Done)
}

/// A fresh reading of `reader`'s packets, run to its description.
fn reading_described(
    reader: &mut dyn RewindableRead,
    context: &Context<'_>,
) -> Result<Reading, ConvertError> {
    let mut reading = reading(reader, 1, context)?;
    loop {
        match next_step(&mut reading, reader)? {
            Step::Info => return Ok(reading),
            Step::Done => {
                return Err(ConvertError::Malformed {
                    location: Location::default(),
                    message: "the file was not described".to_string(),
                });
            }
            Step::Need { .. } | Step::Chunk | Step::Packet => {}
        }
    }
}
