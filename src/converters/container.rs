//! Every pair between the media containers: MP4, MOV, M4A and 3GP read,
//! MP4, MOV and M4A written. Nothing is decoded: a pair copies the
//! tracks' samples from one file to the other and writes a new index
//! around them (`io::isobmff::remux`), so a gigabyte converts at the
//! speed of the disk in the memory of its index. The stream-copy options
//! (`--no-audio`, `--no-video`, `--no-subtitles`, `--strip-metadata`, `--rotate`, `--start`, `--end`,
//! `--layout`) are honoured by every pair, and by a format into itself.

use std::io::Write;
use std::sync::OnceLock;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::event::Context;
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::isobmff::demux;
use crate::io::isobmff::mux::Brand;
use crate::io::isobmff::remux::{self, Notes, Options, Plan};
use crate::io::isobmff::text;
use crate::io::subtitle::{self, Dialect, Form, Lost};
use crate::media::options::{CopyOptions, Layout, StreamsUnsupported};
use crate::media::{FileSource, MediaError, Source, said};

/// The length of a fragmented file's pieces, in milliseconds.
const FRAGMENT_MILLIS: u32 = 2000;

pub struct ContainerPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub brand: Brand,
    pub fidelity: Fidelity,
}

impl From<MediaError> for ConvertError {
    fn from(error: MediaError) -> Self {
        match error {
            MediaError::Malformed(message) => ConvertError::Malformed {
                location: Location::default(),
                message,
            },
            MediaError::Unsupported(message) => ConvertError::Unsupported(message),
            unheld @ (MediaError::Unheld(_) | MediaError::NothingLeft(_)) => {
                ConvertError::Unsupported(unheld.to_string())
            }
            MediaError::Io(error) => ConvertError::Io(error),
        }
    }
}

/// The remux options a conversion's stream-copy options ask for.
pub fn remux_options(brand: Brand, copy: &CopyOptions) -> Options {
    let seconds = |micros: u64| micros as f64 / 1e6;
    Options {
        brand,
        keep_video: !copy.no_video,
        keep_audio: !copy.no_audio,
        keep_subtitles: !copy.no_subtitles,
        audio_track: copy.audio_track,
        strip: copy.strip_metadata,
        rotate: copy.rotate.filter(|turn| *turn != 0),
        start: copy.start.map(seconds),
        end: copy.end.map(seconds),
        drop_unsupported: copy.drop_unsupported,
    }
}

/// The container a format id writes, when it is one of ours.
pub fn brand_of(format: &Format) -> Option<Brand> {
    match format.id {
        "mp4" => Some(Brand::Mp4),
        "mov" => Some(Brand::Mov),
        "m4a" => Some(Brand::M4a),
        _ => None,
    }
}

/// Why a planned copy was not planned: an error, or the refusal of a
/// copy with streams the target cannot hold.
#[derive(Debug)]
pub enum NotPlanned {
    Error(MediaError),
    Refused(StreamsUnsupported),
}

impl From<MediaError> for NotPlanned {
    fn from(error: MediaError) -> NotPlanned {
        NotPlanned::Error(error)
    }
}

impl std::fmt::Display for NotPlanned {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotPlanned::Error(error) => write!(formatter, "{error}"),
            NotPlanned::Refused(refusal) => write!(formatter, "{refusal}"),
        }
    }
}

/// `prepare` on `movie`, with a copy refused for tracks `brand` cannot
/// describe told apart from any other failure.
fn prepared(
    movie: demux::Movie,
    brand: Brand,
    copy: &CopyOptions,
) -> Result<remux::Prepared, NotPlanned> {
    let flavor = movie.flavor;
    match remux::prepare(movie, &remux_options(brand, copy)) {
        Ok(prepared) => Ok(prepared),
        Err(MediaError::Unheld(tracks)) => Err(NotPlanned::Refused(
            crate::converters::media::refusal(brand.id(), &tracks, Some(flavor)),
        )),
        Err(MediaError::NothingLeft(tracks)) => Err(NotPlanned::Refused(
            crate::converters::media::refusal(brand.id(), &tracks, Some(flavor)).left_nothing(),
        )),
        Err(error) => Err(NotPlanned::Error(error)),
    }
}

/// Rewrites the subtitles of `movie` that a file of `brand` cannot
/// describe as they are, where they are kept: what that loses.
fn cross_text(
    movie: &mut demux::Movie,
    source: &mut dyn Source,
    brand: Brand,
    copy: &CopyOptions,
) -> Result<Vec<String>, MediaError> {
    if copy.no_subtitles || brand == Brand::M4a {
        return Ok(Vec::new());
    }
    text::cross(movie, brand.flavor(), source)
}

/// Puts subtitle files into `movie`, a track each, as a file of `brand`
/// holds them: what that loses.
fn put_in(
    movie: &mut demux::Movie,
    files: Vec<crate::converters::subtitles::Added>,
    brand: Brand,
) -> Result<Vec<String>, MediaError> {
    let mut lost = Lost::default();
    for file in files {
        let mut track = file.shared();
        track.codec = crate::media::Codec::Text;
        track.config = Vec::new();
        let last = movie.tracks.iter().map(|table| table.track.id).max();
        track.id = last.unwrap_or(0).saturating_add(1);
        let cues = file.cues(&mut lost);
        let table = text::add_track(movie, track, cues, brand.flavor(), &mut lost)?;
        movie.tracks.push(table);
    }
    Ok(lost.sentences())
}

/// The file to write for `source` copied into `brand` with `copy`'s
/// options, as pieces (bytes made here and ranges of the source), and
/// what the copy leaves out. For a host that does the copying itself:
/// the fragmented layout, which interleaves, is not planned this way.
pub fn plan(
    source: &mut dyn Source,
    brand: Brand,
    copy: &CopyOptions,
) -> Result<(Plan, Notes), NotPlanned> {
    if copy.layout == Some(Layout::Fragmented) {
        return Err(MediaError::unsupported(
            "a fragmented file is written through the converter, not planned",
        )
        .into());
    }
    let mut movie = demux::read(source)?;
    remux::settle_starts(&mut movie);
    let mut losses = cross_text(&mut movie, source, brand, copy)?;
    let mut said = crate::media::stream::Notes::default();
    if !copy.subtitles.is_empty() && brand != Brand::M4a {
        let files = crate::converters::subtitles::read_files(&copy.subtitles, &mut said)?;
        losses.extend(put_in(&mut movie, files, brand)?);
    }
    let mut prepared = prepared(movie, brand, copy)?;
    let plan = prepared.plan(copy.layout == Some(Layout::End));
    // As a conversion says them: the subtitle files' first.
    said.losses.append(&mut losses);
    said.losses.append(&mut prepared.notes.losses);
    said.warnings.append(&mut prepared.notes.warnings);
    prepared.notes = Notes {
        warnings: said.warnings,
        losses: said.losses,
    };
    Ok((plan, prepared.notes))
}

/// Why `start_writer` made no muxer: an error, or the tracks asked for
/// that the file cannot describe.
pub enum NotStarted {
    Error(ConvertError),
    Refused(crate::media::options::StreamsUnsupported),
}

impl From<MediaError> for NotStarted {
    fn from(error: MediaError) -> NotStarted {
        NotStarted::Error(error.into())
    }
}

/// What `write_from` settles before the first packet: the muxer of a
/// file of `brand` for the tracks of `media` the options keep, and
/// where each of `media`'s tracks lands in it (`None`: left out).
/// `lose` is told of each thing left out, as it is decided. A cut is
/// refused, and so is a copy with a track asked for that the file
/// cannot describe. Apart from `write_from`, this is for a copy that
/// is fed its source a slice at a time (`converters::sliced`) and so
/// cannot stay inside one call.
pub fn start_writer(
    media: &crate::media::Media,
    brand: Brand,
    copy: &CopyOptions,
    lose: &mut dyn FnMut(String),
) -> Result<(crate::io::isobmff::mux::Mp4Writer, Vec<Option<usize>>), NotStarted> {
    use crate::io::isobmff::mux::{Layout as Where, Mp4Writer, WriterOptions};
    use crate::media::TrackKind;
    if copy.start.is_some() || copy.end.is_some() {
        return Err(NotStarted::Error(ConvertError::Unsupported(
            "a cut (--start, --end) is not made while changing between these containers; change the container first, then cut the result".to_string(),
        )));
    }
    // Which tracks stay, and where each lands in the file written. A
    // video, audio or subtitle track asked for that this file cannot
    // describe is not dropped unasked: the copy is refused for all of
    // them at once, before anything is written.
    let target = brand.id();
    let mut places: Vec<Option<usize>> = Vec::with_capacity(media.tracks.len());
    let mut kept = Vec::new();
    let mut unheld = Vec::new();
    let mut dropped = Vec::new();
    let mut texts = Vec::new();
    let mut audio_number = 0u32;
    for (index, track) in media.tracks.iter().enumerate() {
        let asked = match track.kind {
            // M4A is sound alone: pictures and text stay out of it.
            TrackKind::Video => brand != Brand::M4a && !copy.no_video,
            TrackKind::Audio => {
                audio_number += 1;
                !copy.no_audio && copy.audio_track.is_none_or(|wanted| wanted == audio_number)
            }
            TrackKind::Subtitle => brand != Brand::M4a && (track.added || !copy.no_subtitles),
            // Data tracks are described differently by every family;
            // none crosses.
            TrackKind::Other => false,
        };
        if !asked {
            let chosen = track.kind == TrackKind::Audio && !copy.no_audio;
            let said = if chosen {
                said::audio_left_out(audio_number, track.codec.name())
            } else {
                said::left_out(track.kind.name(), track.codec.name())
            };
            lose(said);
            places.push(None);
            continue;
        }
        // Text is written as `tx3g`, whatever it was: the one form of it
        // that MP4's players and QuickTime show.
        let described = match track.kind {
            TrackKind::Subtitle => track.codec.dialect().is_some(),
            _ => crate::io::isobmff::entry::write(track, brand.flavor(), false).is_ok(),
        };
        if !described {
            if copy.drop_unsupported {
                let said = said::dropped(index + 1, track.kind.name(), track.codec.name(), target);
                lose(said);
                dropped.push((index, track.clone()));
            } else {
                unheld.push((index, track.clone()));
            }
            places.push(None);
            continue;
        }
        let mut track = track.clone();
        track.native = None;
        if let Some(dialect) = track
            .codec
            .dialect()
            .filter(|_| track.kind == TrackKind::Subtitle)
        {
            let private = String::from_utf8_lossy(&track.config);
            if dialect == Dialect::Ass {
                lose(subtitle::STYLES_LOST.to_string());
            } else if private.contains("STYLE") || private.contains("REGION") {
                lose("the style sheets of the subtitles are left out".to_string());
            }
            texts.push((kept.len(), Form::new(dialect, &track.config)));
            track.codec = crate::media::Codec::Text;
            track.config = Vec::new();
            if copy.strip_metadata {
                track.name = String::new();
            }
        }
        if let (Some(turn), Some(video)) = (copy.rotate, &mut track.video) {
            video.rotation = (video.rotation + turn) % 360;
        }
        let colour = track.video.and_then(|video| video.colour);
        let full = colour.is_some_and(|colour| colour.full_range() == Some(true));
        // VP8's and VP9's record states the range beside the `colr`.
        let recorded = matches!(
            track.codec,
            crate::media::Codec::Vp8 | crate::media::Codec::Vp9
        );
        if full && brand == Brand::Mov && !recorded {
            lose("the full range of the video's colour is left to the stream itself: a MOV file has no place for it".to_string());
        }
        places.push(Some(kept.len()));
        kept.push(track);
    }
    if !unheld.is_empty() {
        let refusal = crate::converters::media::refusal(target, &unheld, None);
        return Err(NotStarted::Refused(refusal));
    }
    if kept.is_empty() && !dropped.is_empty() {
        let refusal = crate::converters::media::refusal(target, &dropped, None);
        return Err(NotStarted::Refused(refusal.left_nothing()));
    }
    if kept.is_empty() {
        return Err(NotStarted::Error(ConvertError::Unsupported(
            "no track is left to write".to_string(),
        )));
    }
    let mut metadata = media.metadata.clone();
    if copy.strip_metadata {
        if !metadata.is_empty() {
            lose(said::TAGS_REMOVED.to_string());
        }
        metadata = Default::default();
    }
    let (_, unwritten) = crate::io::isobmff::tags::write(&metadata, brand.flavor());
    for loss in unwritten.losses(brand.flavor()) {
        lose(loss);
    }
    let layout = match copy.layout {
        Some(Layout::Fragmented) => Where::Fragmented(FRAGMENT_MILLIS),
        _ => Where::End,
    };
    let options = WriterOptions {
        brand,
        layout,
        metadata,
    };
    // What an audio track's edit list skips at its start (Opus
    // pre-skip, as a Matroska demuxer states it) is said again in the
    // file written; a video track's is made from its packets' times.
    let priming: Vec<i64> = kept
        .iter()
        .map(|track| {
            let first = track.edits.iter().find_map(|edit| edit.media_time);
            match track.kind {
                TrackKind::Audio => first.unwrap_or(0),
                _ => 0,
            }
        })
        .collect();
    let mut writer = Mp4Writer::new(kept, options)?;
    for (track, ticks) in priming.into_iter().enumerate() {
        writer.set_priming(track, ticks);
    }
    for (track, form) in texts {
        writer.read_cues_as(track, form);
    }
    Ok((writer, places))
}

/// Writes what `demuxer` reads as a file of `brand`, a packet at a time
/// through the push muxer: the way in for a converter whose source is
/// another family of container (Matroska, Ogg, MPEG-TS), which has no
/// index to plan a copy from. `source` is where the packets' ranges are
/// read. The stream-copy options that choose tracks, remove tags and
/// turn the picture are honoured; a cut is not (it needs the index
/// first), and is refused. The index is written last, or in pieces with
/// `--layout fragmented`: with it last, the media's length is written
/// back over the file's start (`Context::amend`), which a file allows
/// and a pipe does not. A file copied into its own format afterwards
/// has its index first.
pub fn write_from(
    demuxer: &mut dyn crate::media::Demuxer,
    source: &mut dyn Source,
    brand: Brand,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    use crate::io::isobmff::mux::PacketTime;
    use crate::media::Data;
    let copy = context.options.copy.clone();
    let mut with;
    let demuxer: &mut dyn crate::media::Demuxer =
        if copy.subtitles.is_empty() || brand == Brand::M4a {
            demuxer
        } else {
            let added = crate::converters::subtitles::read_added(&copy.subtitles, name, context)?;
            with = crate::converters::subtitles::WithCues::new(demuxer, added);
            &mut with
        };
    let media = demuxer.media().clone();
    let started = start_writer(&media, brand, &copy, &mut |loss| {
        context.loss(name, Location::default(), loss);
    });
    let (mut writer, places) = match started {
        Ok(started) => started,
        Err(NotStarted::Error(error)) => return Err(error),
        Err(NotStarted::Refused(refusal)) => {
            return Err(crate::converters::media::refuse(context, name, refusal));
        }
    };
    let mut buffer = Vec::new();
    while let Some(packet) = demuxer.next_packet()? {
        let Some(track) = places.get(packet.track).copied().flatten() else {
            continue;
        };
        let time = PacketTime {
            dts: packet.dts,
            pts: packet.pts,
            duration: Some(packet.duration),
            keyframe: packet.keyframe,
        };
        match &packet.data {
            Data::Bytes(bytes) => writer.write(track, time, bytes, output)?,
            Data::Range { offset, length } => {
                buffer.resize(
                    crate::limits::bytes(*length, 1).map_err(MediaError::from)?,
                    0,
                );
                source.read_at(*offset, &mut buffer)?;
                writer.write(track, time, &buffer, output)?;
            }
        }
    }
    let finished = writer.finish(output)?;
    for warning in finished.warnings {
        context.warning(warning);
    }
    for loss in finished.losses {
        context.loss(name, Location::default(), loss);
    }
    for patch in finished.patches {
        context.amend(patch.offset, patch.bytes, patch.what);
    }
    Ok(())
}

impl Converter for ContainerPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        // A file is read where it lies; a pipe has to be held to be
        // read from both ends.
        let mut rewound = input.into_rewindable()?;
        let held;
        let mut memory: &[u8];
        let mut file;
        let source: &mut dyn Source = match FileSource::new(&mut rewound) {
            Some(source) => {
                file = source;
                &mut file
            }
            None => {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut rewound, &mut bytes)?;
                held = bytes;
                memory = &held;
                &mut memory
            }
        };
        let copy = context.options.copy.clone();
        let mut movie = demux::read(source)?;
        remux::settle_starts(&mut movie);
        let mut losses = cross_text(&mut movie, source, self.brand, &copy)?;
        if !copy.subtitles.is_empty() && self.brand != Brand::M4a {
            let files =
                crate::converters::subtitles::read_added(&copy.subtitles, self.name, context)?;
            losses.extend(put_in(&mut movie, files, self.brand)?);
        }
        let copy = &copy;
        let prepared = match prepared(movie, self.brand, copy) {
            Ok(prepared) => prepared,
            Err(NotPlanned::Error(error)) => return Err(error.into()),
            Err(NotPlanned::Refused(refusal)) => {
                return Err(crate::converters::media::refuse(
                    context, self.name, refusal,
                ));
            }
        };
        let notes = if copy.layout == Some(Layout::Fragmented) {
            prepared.write_fragmented(source, FRAGMENT_MILLIS, output)?
        } else {
            let plan = prepared.plan(copy.layout == Some(Layout::End));
            remux::execute(&plan, source, output)?;
            prepared.notes
        };
        for warning in notes.warnings {
            context.warning(warning);
        }
        for loss in losses.into_iter().chain(notes.losses) {
            context.loss(self.name, Location::default(), loss);
        }
        Ok(())
    }

    /// A stream copy: the planner never follows one with another.
    fn copies_streams(&self) -> bool {
        true
    }

    /// What the two formats honour, but the AAC encoder's settings that
    /// M4A lists as written: a copy encodes nothing.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let mut options = from.read_options.to_vec();
        options.extend(to.write_options.iter().filter(|option| {
            !matches!(
                option,
                Setting::Quality { .. } | Setting::Bitrate | Setting::Effort
            )
        }));
        options
    }
}

impl ContainerPair {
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

const KEPT: &str = "every track's samples are copied bit for bit, with their timing, edit lists, rotation and tags";
const UNKNOWN: &str = "boxes outside the tracks that this converter does not know (application data such as XMP) are left out";

/// What a pair keeps and loses.
fn fidelity(from: &Format, to: &Format) -> Fidelity {
    let text = if to.id == "m4a" && from.id != "m4a" {
        format!(
            "only the audio is kept: its samples are copied bit for bit with their timing and tags, and video and other tracks are left out; {UNKNOWN}"
        )
    } else if (from.id == "mov") != (to.id == "mov") {
        format!(
            "{KEPT}; a file with a codec, or subtitles that are no text, the other container has no description for is refused unless the track is left out or --drop-unsupported drops it (a loss); QuickTime's own text and WebVTT are rewritten as the timed text (tx3g) both hold; timecode and timed-metadata tracks do not cross between QuickTime and MP4, and QuickTime holds neither cover art nor tags without an atom of their own; {UNKNOWN}"
        )
    } else {
        format!("{KEPT}; {UNKNOWN}")
    };
    Fidelity::Conditional(Box::leak(text.into_boxed_str()))
}

static READ: [&Format; 4] = [
    &formats::MP4,
    &formats::MOV,
    &formats::M4A,
    &formats::THREE_GP,
];

fn build(from: &'static Format, to: &'static Format, brand: Brand) -> ContainerPair {
    let name = format!("{}-to-{}", from.id, to.id);
    ContainerPair {
        name: Box::leak(name.into_boxed_str()),
        from,
        to,
        brand,
        fidelity: fidelity(from, to),
    }
}

/// Every pair between two containers, built once.
pub fn pairs() -> &'static [ContainerPair] {
    static PAIRS: OnceLock<Vec<ContainerPair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in READ {
            for to in READ {
                let Some(brand) = brand_of(to) else {
                    continue;
                };
                if from.id != to.id {
                    pairs.push(build(from, to, brand));
                }
            }
        }
        pairs
    })
}

/// The pair that copies `format` into itself: a rewrite with the index
/// first, and with whatever the stream-copy options ask. Not in the
/// registry: the planner joins different formats.
pub fn same_format(format: &'static Format) -> Option<&'static Entry> {
    static SAME: OnceLock<Vec<Entry>> = OnceLock::new();
    let entries = SAME.get_or_init(|| {
        READ.iter()
            .filter_map(|format| {
                let brand = brand_of(format)?;
                let pair: &'static ContainerPair =
                    Box::leak(Box::new(build(format, format, brand)));
                Some(pair.entry())
            })
            .collect()
    });
    entries.iter().find(|entry| entry.from.id == format.id)
}

/// Every container's format: what the registry lists.
pub fn formats() -> impl Iterator<Item = &'static Format> {
    READ.into_iter()
}

/// Whether a container converter reads or writes `format`.
pub fn is_container(format: &'static Format) -> bool {
    READ.iter().any(|known| known.id == format.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_container_reaches_every_written_one() {
        assert_eq!(pairs().len(), 4 * 3 - 3);
        assert!(same_format(&formats::MP4).is_some());
        assert!(same_format(&formats::THREE_GP).is_none());
        assert!(pairs().iter().all(|pair| pair.to.id != "3gp"));
    }
}
