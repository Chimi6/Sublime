//! The bridge between the two halves of `src/media`: the shared model
//! (`media::Media`, `Track`, `Packet`, the pull trait `Demuxer`) that
//! every container converts through, and this module's streaming half
//! (`Header`, `Track`, `Packet<'_>`, the push trait `MediaSink`) that
//! the Matroska, Ogg, FLAC-packet and MPEG-TS code is written against.
//!
//! - `shared_media` and `stream_header` convert the descriptions.
//! - `Pull` makes a stream demuxer a `media::Demuxer`: it steps the
//!   reader (`Steps`) until a packet can be handed out, and gives each
//!   packet what the shared model asks for and the stream model leaves
//!   open: a decode time that never goes back, a duration, and an order
//!   by decode time across tracks.
//! - `drain` goes the other way: any `media::Demuxer` into a
//!   `MediaSink`.
//!
//! `DOCS/formats/media.md` (the streaming half) says what crosses and
//! what does not.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::io;

use super::{Audio, Codec, Header, Kind, MediaError, MediaSink, Notes, Packet, Steps, Track};
use crate::io::isobmff;
use crate::io::isobmff::text::SampleReader;
use crate::io::ogg::codecs::opus_samples;
use crate::io::subtitle::{self, Cue, Lost};
use crate::media::{self, Data, Demuxer, Edit, Media, TrackKind};

/// The most packets, and bytes of them, `Pull` holds while a track has
/// none to compare against: tracks are interleaved in the file, so the
/// next packet of every track is normally a few packets away. Past
/// either bound the earliest packet in hand goes out, and a track that
/// shows up later with an earlier one is out of order across tracks
/// (never within itself).
pub const LOOKAHEAD_PACKETS: usize = 1024;
pub const LOOKAHEAD_BYTES: usize = 64 << 20;

/// The packets of a video track looked at before its first leaves, to
/// learn how far its frames are reordered.
const REORDER_WINDOW: usize = 64;

/// Packets at the end of that window whose place in presentation order
/// is not yet certain (later ones may be shown before them).
const REORDER_TAIL: usize = 16;

/// Ticks a second given to a video track whose source counts in
/// nanoseconds: a millisecond is 90 of them, exactly.
const VIDEO_TIMESCALE: u32 = 90_000;

/// A stream timescale past this is a clock (nanoseconds), not a rate.
const FINEST_KEPT: u32 = 1_000_000;

/// The shared model's error for a stream one.
pub fn shared_error(error: MediaError) -> media::MediaError {
    match error {
        MediaError::Malformed(message) => media::MediaError::Malformed(message),
        MediaError::Unsupported(message) => media::MediaError::Unsupported(message),
        // A sink's refusal of what its container cannot hold.
        MediaError::Io(error) if error.kind() == io::ErrorKind::Unsupported => {
            media::MediaError::Unsupported(error.to_string())
        }
        MediaError::Io(error) => media::MediaError::Io(error),
    }
}

/// The stream model's error for a shared one.
pub fn stream_error(error: media::MediaError) -> MediaError {
    match error {
        media::MediaError::Malformed(message) => MediaError::Malformed(message),
        media::MediaError::Unsupported(message) => MediaError::Unsupported(message),
        unheld @ (media::MediaError::Unheld(_) | media::MediaError::NothingLeft(_)) => {
            MediaError::Unsupported(unheld.to_string())
        }
        media::MediaError::Io(error) => MediaError::Io(error),
    }
}

/// The shared model's codec for a stream one. Every codec both name
/// maps one to one; the rest go by their Matroska CodecID (`mkv:`) or
/// their MP4 fourcc (`mp4:`), as `media::Codec::Unknown` asks.
pub fn shared_codec(codec: &Codec) -> media::Codec {
    match codec {
        Codec::Vp8 => media::Codec::Vp8,
        Codec::Vp9 => media::Codec::Vp9,
        Codec::Av1 => media::Codec::Av1,
        Codec::H264 => media::Codec::H264,
        Codec::Hevc => media::Codec::Hevc,
        Codec::Opus => media::Codec::Opus,
        Codec::Vorbis => media::Codec::Vorbis,
        Codec::Flac => media::Codec::Flac,
        Codec::Aac => media::Codec::Aac,
        Codec::Mp3 => media::Codec::Mp3,
        Codec::Ac3 => media::Codec::Ac3,
        Codec::Eac3 => media::Codec::Eac3,
        Codec::Alac => media::Codec::Alac,
        Codec::SubRip => media::Codec::Text,
        Codec::WebVtt => media::Codec::WebVtt,
        Codec::Other(id) => match id.strip_prefix("MP4/") {
            Some(fourcc) => media::Codec::Unknown(format!("mp4:{fourcc}")),
            None => media::Codec::Unknown(format!("mkv:{id}")),
        },
        named => match named.matroska() {
            Some(id) => media::Codec::Unknown(format!("mkv:{id}")),
            None => media::Codec::Unknown(format!("mkv:{}", named.name())),
        },
    }
}

/// The stream model's codec for a shared one; `None` for one neither
/// Matroska nor Ogg has a name for (big-endian float PCM).
pub fn stream_codec(codec: &media::Codec) -> Option<Codec> {
    Some(match codec {
        media::Codec::Vp8 => Codec::Vp8,
        media::Codec::Vp9 => Codec::Vp9,
        media::Codec::Av1 => Codec::Av1,
        media::Codec::H264 => Codec::H264,
        media::Codec::Hevc => Codec::Hevc,
        media::Codec::Opus => Codec::Opus,
        media::Codec::Vorbis => Codec::Vorbis,
        media::Codec::Flac => Codec::Flac,
        media::Codec::Aac => Codec::Aac,
        media::Codec::Mp3 => Codec::Mp3,
        media::Codec::Ac3 => Codec::Ac3,
        media::Codec::Eac3 => Codec::Eac3,
        media::Codec::Alac => Codec::Alac,
        media::Codec::Text => Codec::SubRip,
        media::Codec::WebVtt => Codec::WebVtt,
        media::Codec::Pcm {
            float, big_endian, ..
        } => match (float, big_endian) {
            (false, false) => Codec::Other("A_PCM/INT/LIT".to_string()),
            (false, true) => Codec::Other("A_PCM/INT/BIG".to_string()),
            (true, false) => Codec::Other("A_PCM/FLOAT/IEEE".to_string()),
            (true, true) => return None,
        },
        media::Codec::Unknown(id) => match (id.strip_prefix("mkv:"), id.strip_prefix("mp4:")) {
            (Some(matroska), _) => Codec::from_matroska(matroska),
            (None, Some(fourcc)) => Codec::Other(format!("MP4/{fourcc}")),
            (None, None) => Codec::Other(id.clone()),
        },
    })
}

/// The ids of the features Matroska's `V_VP9` CodecPrivate lists, each
/// with a one-byte length and value.
const VP9_PROFILE: u8 = 1;
const VP9_LEVEL: u8 = 2;
const VP9_BIT_DEPTH: u8 = 3;
const VP9_CHROMA: u8 = 4;

/// A VP9 track's configuration in the shared form (the eight bytes of
/// `vpcC` after its version and flags) from Matroska's CodecPrivate: a
/// list of features, usually absent. Empty when there is none to
/// convert; the MP4 muxer then writes its default record.
fn shared_vp9(private: &[u8]) -> Vec<u8> {
    if private.len() == 8 {
        // Already a record (a source that stored one).
        return private.to_vec();
    }
    let (mut profile, mut level, mut depth, mut chroma) = (0u8, 10u8, 8u8, 1u8);
    let mut any = false;
    let mut rest = private;
    while let [id, 1, value, tail @ ..] = rest {
        match *id {
            VP9_PROFILE => profile = *value,
            VP9_LEVEL => level = *value,
            VP9_BIT_DEPTH => depth = *value,
            VP9_CHROMA => chroma = *value,
            _ => return Vec::new(),
        }
        any = true;
        rest = tail;
    }
    if !any || !rest.is_empty() {
        return Vec::new();
    }
    let packed = (depth & 15) << 4 | (chroma & 7) << 1;
    // Colour is not stated by the features: 2 is "unspecified".
    vec![profile, level, packed, 2, 2, 2, 0, 0]
}

/// Matroska's CodecPrivate for a VP9 track from the shared record.
fn stream_vp9(config: &[u8]) -> Vec<u8> {
    let [profile, level, packed, ..] = config else {
        return Vec::new();
    };
    vec![
        VP9_PROFILE,
        1,
        *profile,
        VP9_LEVEL,
        1,
        *level,
        VP9_BIT_DEPTH,
        1,
        packed >> 4,
        VP9_CHROMA,
        1,
        (packed >> 1) & 7,
    ]
}

/// The ticks a second the shared model counts a stream track's times
/// in: the track's own where it is a rate (Ogg's and FLAC's sample
/// rate, MPEG-TS's 90 kHz), and for a track counted in nanoseconds
/// (Matroska) the sample rate of its sound or 90 kHz for its pictures.
pub fn shared_timescale(track: &Track) -> u32 {
    if track.timescale <= FINEST_KEPT {
        return track.timescale.max(1);
    }
    match (track.kind, &track.codec, track.audio) {
        (Kind::Audio, Codec::Opus, _) => 48_000,
        (Kind::Audio, _, Some(audio)) if audio.sample_rate >= 1.0 => {
            (audio.sample_rate.round() as u32).clamp(1, FINEST_KEPT)
        }
        (Kind::Video, _, _) => VIDEO_TIMESCALE,
        _ => 1000,
    }
}

fn shared_kind(kind: Kind) -> TrackKind {
    match kind {
        Kind::Video => TrackKind::Video,
        Kind::Audio => TrackKind::Audio,
        Kind::Subtitle => TrackKind::Subtitle,
        Kind::Other => TrackKind::Other,
    }
}

/// The shared model's track for the stream track at `index`. A codec
/// delay becomes one edit whose `media_time` is the delay, as
/// `DOCS/formats/media.md` prescribes for Matroska; `presentation` is
/// the file's length in milliseconds, when known, for that edit.
pub fn shared_track(track: &Track, index: usize, presentation: Option<u64>) -> media::Track {
    let timescale = shared_timescale(track);
    let mut shared = media::Track::new(
        index as u32 + 1,
        shared_kind(track.kind),
        shared_codec(&track.codec),
        timescale,
    );
    shared.config = match track.codec {
        Codec::Vp9 => shared_vp9(&track.private),
        // No configuration in the shared form for these.
        Codec::Vp8 | Codec::Mp3 | Codec::Ac3 | Codec::Eac3 => Vec::new(),
        _ => track.private.clone(),
    };
    if !track.language.is_empty() {
        shared.language = track.language.clone();
    }
    shared.name = track.name.clone();
    // Matroska's default flag is a preference among tracks, not whether
    // a track plays at all: every track read is one to play.
    shared.enabled = true;
    shared.default = track.default;
    shared.forced = track.forced;
    shared.added = track.added;
    shared.video = track.video.map(|video| media::Video {
        width: video.width,
        height: video.height,
        rotation: video.rotation,
        colour: video.colour,
        mastering: video.mastering,
        light: video.light,
    });
    shared.audio = track.audio.map(|audio| media::Audio {
        sample_rate: audio.sample_rate.round().clamp(0.0, f64::from(u32::MAX)) as u32,
        channels: audio.channels,
        bits: audio.bit_depth,
    });
    let delay = delay_ticks(track, timescale);
    if delay > 0 {
        shared.edits = vec![Edit {
            duration: presentation.unwrap_or(0),
            media_time: Some(delay),
        }];
    }
    shared.duration = None;
    shared
}

/// A track's codec delay in ticks of `timescale`.
fn delay_ticks(track: &Track, timescale: u32) -> i64 {
    let delay = track.codec_delay.min(i64::MAX as u64) as i64;
    media::rescale(delay, 1_000_000_000, timescale)
}

/// The shared model's description of a file the stream model
/// describes, and what of it the shared model has no place for.
pub fn shared_media(header: &Header) -> (Media, Vec<String>) {
    let duration = header.duration.map(|nanoseconds| nanoseconds / 1_000_000);
    let tracks = header
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| shared_track(track, index, duration))
        .collect();
    let mut losses = Vec::new();
    if !header.chapters.is_empty() {
        losses.push("chapters are left out: the target has no place for them".to_string());
    }
    let (metadata, attached) = header.pictures_as_tags();
    if !attached.is_empty() {
        let names = attached.iter().map(|attachment| attachment.name.as_str());
        losses.push(media::said::attachments_left_out(names));
    }
    // Tags that only restate the track entry of an older file are no
    // loss; the others are named.
    let mut of_tracks: Vec<&str> = Vec::new();
    for tag in header.tracks.iter().flat_map(|track| &track.tags) {
        let name = tag.key.name();
        if media::carried::track_tag_crosses(&tag.key) && !of_tracks.contains(&name) {
            of_tracks.push(name);
        }
    }
    if !of_tracks.is_empty() {
        losses.push(format!(
            "tags of single tracks are left out: {}",
            of_tracks.join(", ")
        ));
    }
    let shaped = header
        .tracks
        .iter()
        .filter_map(|track| track.video)
        .any(|video| {
            video.display_width > 0
                && video.display_height > 0
                && (video.display_width, video.display_height) != (video.width, video.height)
        });
    if shaped {
        losses.push("the display size of the video is left to the stream itself".to_string());
    }
    let media = Media {
        timescale: 1000,
        duration,
        tracks,
        metadata,
    };
    (media, losses)
}

/// How a shared track's packets become a stream track's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lane {
    /// The track's index in the stream header.
    pub output: usize,
    /// Ticks subtracted from the shared times: the stream model's times
    /// are presentation times, so what an edit list skips at the start
    /// (a decoder's priming, the offset of reordered pictures) comes
    /// off, and a leading gap goes on.
    pub shift: i64,
    /// Opus: the track's length in ticks when stated, to find what the
    /// last packet decodes past it.
    opus_end: Option<i64>,
    is_opus: bool,
    /// Subtitles: the last tick shown, when an edit list ends before the
    /// track's media does.
    text_end: Option<i64>,
}

/// What a copy says when it leaves a Dolby Vision configuration behind.
pub const DOLBY_LEFT_OUT: &str = "the Dolby Vision configuration is left out";

/// What a video track's MP4 sample `entry` says of its colour that the
/// stream model has no place for.
fn entry_losses(entry: &[u8]) -> Vec<String> {
    let mut losses = Vec::new();
    for found in isobmff::index::entry_children(entry) {
        if isobmff::colour::DOLBY.contains(&&found.kind) {
            losses.push(DOLBY_LEFT_OUT.to_string());
        }
        let profile = matches!(found.payload.get(..4), Some(b"prof" | b"rICC"));
        if &found.kind == b"colr" && profile {
            losses.push("the video's colour profile (ICC) is left out".to_string());
        }
    }
    losses
}

/// The stream model's track for a shared one, and how its packets'
/// times move (`Lane`, its `output` left at zero); `None` for a track
/// that does not cross (data, chapters' names, a codec neither Matroska
/// nor Ogg names). An MP4's `tx3g` samples cross as SubRip text, its
/// `wvtt` ones as WebVTT cues (`Drain` reads them). `movie_timescale` is what the track's edits are counted
/// in; what cannot be said on the other side is added to `losses`.
pub fn stream_track(
    shared: &media::Track,
    movie_timescale: u32,
    losses: &mut Vec<String>,
) -> Option<(Track, Lane)> {
    let kind = match shared.kind {
        TrackKind::Video => Kind::Video,
        TrackKind::Audio => Kind::Audio,
        TrackKind::Subtitle if shared.codec.dialect().is_some() && !shared.chapters => {
            Kind::Subtitle
        }
        _ => return None,
    };
    let codec = stream_codec(&shared.codec)?;
    let mut track = Track::new(shared.id, kind, codec, shared.timescale);
    track.private = match shared.codec {
        media::Codec::Vp9 => stream_vp9(&shared.config),
        // Matroska keeps no configuration for these.
        media::Codec::Ac3 | media::Codec::Eac3 => Vec::new(),
        _ => shared.config.clone(),
    };
    if shared.language != "und" {
        track.language = shared.language.clone();
    }
    track.name = shared.name.clone();
    track.default = match kind {
        Kind::Subtitle => shared.default,
        _ => shared.enabled,
    };
    track.forced = shared.forced;
    track.video = shared.video.map(|video| super::Video {
        width: video.width,
        height: video.height,
        colour: video.colour,
        mastering: video.mastering,
        light: video.light,
        ..Default::default()
    });
    if let Some(media::Native::SampleEntry(entry)) = &shared.native
        && kind == Kind::Video
    {
        losses.extend(entry_losses(entry));
    }
    if shared.video.is_some_and(|video| video.rotation != 0) {
        losses
            .push("the picture's rotation is left out: the target has no place for it".to_string());
    }
    track.audio = shared.audio.map(|audio| Audio {
        sample_rate: f64::from(audio.sample_rate),
        channels: audio.channels,
        bit_depth: audio.bits,
    });
    // The edit list: a gap first, then where in the media the track
    // starts; anything more is not said in Matroska or Ogg.
    let mut gap = 0i64;
    let mut skipped = 0i64;
    let mut text_end = None;
    let mut edits = shared.edits.iter();
    for edit in edits.by_ref() {
        match edit.media_time {
            None => {
                let ticks = edit.duration.min(i64::MAX as u64) as i64;
                let ticks = media::rescale(ticks, movie_timescale, shared.timescale);
                gap = gap.saturating_add(ticks);
            }
            Some(media_time) => {
                skipped = media_time.max(0);
                if kind == Kind::Subtitle && edit.duration > 0 {
                    let ticks = edit.duration.min(i64::MAX as u64) as i64;
                    let ticks = media::rescale(ticks, movie_timescale, shared.timescale);
                    text_end = Some(skipped.saturating_add(ticks));
                }
                break;
            }
        }
    }
    if edits.next().is_some() {
        losses.push(
            "an edit list of several pieces is flattened: the track plays from its first piece on"
                .to_string(),
        );
    }
    let is_opus = track.codec == Codec::Opus;
    if is_opus {
        // The pre-skip the header states, unless an edit says where
        // the sound starts.
        let stated = track
            .private
            .get(10..12)
            .map(|field| i64::from(u16::from_le_bytes([field[0], field[1]])))
            .unwrap_or(0);
        let stated = media::rescale(stated, 48_000, shared.timescale);
        if skipped == 0 {
            skipped = stated;
        }
        let samples = media::rescale(skipped, shared.timescale, 48_000);
        let samples = samples.clamp(0, i64::from(u16::MAX)) as u16;
        if let Some(field) = track.private.get_mut(10..12) {
            field.copy_from_slice(&samples.to_le_bytes());
        }
        track.seek_preroll = 80_000_000;
    }
    if kind == Kind::Audio {
        track.codec_delay = media::rescale(skipped, shared.timescale, 1_000_000_000) as u64;
    }
    let lane = Lane {
        output: 0,
        shift: skipped.saturating_sub(gap),
        opus_end: shared
            .duration
            .map(|ticks| ticks.min(i64::MAX as u64) as i64),
        is_opus,
        text_end,
    };
    Some((track, lane))
}

/// The stream model's description of a file the shared model
/// describes: the header, where each shared track goes (`None`: left
/// out), and what was left out or lost.
pub fn stream_header(media: &Media) -> (Header, Vec<Option<Lane>>, Vec<String>) {
    let mut header = Header {
        metadata: media.metadata.clone(),
        duration: media.duration.map(|ticks| {
            let nanoseconds =
                u128::from(ticks) * 1_000_000_000 / u128::from(media.timescale.max(1));
            nanoseconds.min(u128::from(u64::MAX)) as u64
        }),
        ..Header::default()
    };
    let mut lanes = Vec::with_capacity(media.tracks.len());
    let mut losses = Vec::new();
    for shared in &media.tracks {
        let Some((track, mut lane)) = stream_track(shared, media.timescale, &mut losses) else {
            // Data tracks are described differently by every family;
            // none crosses.
            losses.push(if shared.chapters {
                media::said::CHAPTERS_LEFT_OUT.to_string()
            } else {
                media::said::left_out(shared.kind.name(), shared.codec.name())
            });
            lanes.push(None);
            continue;
        };
        lane.output = header.tracks.len();
        lanes.push(Some(lane));
        header.tracks.push(track);
    }
    (header, lanes, losses)
}

/// Moves every packet `demuxer` hands out into `sink`: the way from
/// any container of the shared model (MP4, MOV, M4A) into a muxer of
/// the stream model, usually through `filter::Filter`, which carries
/// out the stream-copy options. `source` is where packets that name a
/// range are read. Data tracks do not cross; what is left out is in the
/// notes returned.
pub fn drain(
    demuxer: &mut dyn Demuxer,
    source: &mut dyn media::Source,
    sink: &mut dyn MediaSink,
) -> Result<Notes, MediaError> {
    let mut draining = Drain::start(demuxer.media(), sink)?;
    while draining.step(demuxer, source, sink)? {}
    draining.finish(sink)
}

/// `drain` a packet at a time, for a copy fed its source in slices
/// (`converters::sliced`): a packet whose bytes are not in yet waits
/// (the read fails with `WouldBlock`), and the same packet is taken
/// again by the next `step`.
pub struct Drain {
    header: Header,
    lanes: Vec<Option<Lane>>,
    notes: Notes,
    buffer: Vec<u8>,
    /// The packet taken from the demuxer whose bytes were not in.
    pending: Option<media::Packet>,
    /// A packet of at least this many bytes, not Opus, is handed on
    /// with its length and origin and without its bytes: the muxer
    /// behind names it as a range of the source (`slices::Claim`) or
    /// only counts it, and never writes what it was given.
    blind: Option<u64>,
    /// For each track of the stream header, whether the sink drops its
    /// packets unread (`MediaSink::wants`): they are handed on without their
    /// bytes.
    ignored: Vec<bool>,
    /// The subtitle tracks whose packets are an MP4's samples, by their
    /// place in the source: read as cues, each of which goes on as a
    /// packet of its own.
    texts: Vec<Option<SampleReader>>,
    cues: Vec<Cue>,
    lost: Lost,
}

impl Drain {
    /// Describes `media` in the stream model and starts `sink`.
    pub fn start(media: &Media, sink: &mut dyn MediaSink) -> Result<Drain, MediaError> {
        let (header, lanes, losses) = stream_header(media);
        let mut notes = Notes::default();
        for loss in losses {
            notes.lose(loss);
        }
        Drain::over(media, header, lanes, notes, sink)
    }

    /// `start`, for a sink that takes one track of the file: what does
    /// not reach it is not said.
    pub fn quiet(media: &Media, sink: &mut dyn MediaSink) -> Result<Drain, MediaError> {
        let (header, lanes, _) = stream_header(media);
        Drain::over(media, header, lanes, Notes::default(), sink)
    }

    fn over(
        media: &Media,
        header: Header,
        lanes: Vec<Option<Lane>>,
        notes: Notes,
        sink: &mut dyn MediaSink,
    ) -> Result<Drain, MediaError> {
        if header.tracks.is_empty() {
            return Err(MediaError::unsupported(
                "the file has no video or audio track to copy",
            ));
        }
        sink.start(&header)?;
        let ignored = (0..header.tracks.len())
            .map(|track| !sink.wants(track))
            .collect();
        Ok(Drain {
            header,
            lanes,
            notes,
            buffer: Vec::new(),
            pending: None,
            blind: None,
            ignored,
            texts: media
                .tracks
                .iter()
                .map(|track| match (track.kind, &track.native) {
                    (TrackKind::Subtitle, Some(media::Native::SampleEntry(_))) => {
                        SampleReader::new(track)
                    }
                    _ => None,
                })
                .collect(),
            cues: Vec::new(),
            lost: Lost::default(),
        })
    }

    fn is_text(&self, track: usize) -> bool {
        self.texts.get(track).is_some_and(Option::is_some)
    }

    /// Hands the cues read on.
    fn hand_cues(&mut self, lane: Lane, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let Some(out) = self.header.tracks.get(lane.output) else {
            return Ok(());
        };
        let Some(dialect) = out.codec.dialect() else {
            return Ok(());
        };
        for cue in self.cues.drain(..) {
            // The reader's times are the track's ticks.
            let end = lane.text_end.map_or(cue.end, |end| cue.end.min(end));
            let start = cue.start.saturating_sub(lane.shift).max(0);
            let end = end.saturating_sub(lane.shift);
            if end <= start {
                continue;
            }
            self.lost.next_cue();
            let data = subtitle::encode(dialect, &cue, &mut self.lost);
            sink.packet(&Packet {
                track: lane.output,
                pts: start,
                dts: None,
                duration: Some((end - start) as u64),
                keyframe: true,
                discard_end: 0,
                data: &data,
                origin: None,
            })?;
        }
        Ok(())
    }

    /// Whether a packet of `length` bytes of the demuxer's track `track`
    /// is read from the source.
    pub fn reads(&self, track: usize, length: u64) -> bool {
        let Some(lane) = self.lanes.get(track).copied().flatten() else {
            return false;
        };
        if self.ignored.get(lane.output).copied().unwrap_or(false) {
            return false;
        }
        lane.is_opus || self.is_text(track) || self.blind.is_none_or(|least| length < least)
    }

    /// Hands packets of `least` bytes and more on without reading them
    /// (see `blind`); for a muxer that writes none of their bytes.
    pub fn blind(&mut self, least: u64) {
        self.blind = Some(least.max(1));
    }

    /// Where the packet waiting for its bytes lies, if one does.
    pub fn waiting_at(&self) -> Option<u64> {
        match self.pending.as_ref().map(|packet| &packet.data) {
            Some(Data::Range { offset, .. }) => Some(*offset),
            _ => None,
        }
    }

    /// Moves the next packet into `sink`; `false` when there are no
    /// more, or the sink wants none.
    pub fn step(
        &mut self,
        demuxer: &mut dyn Demuxer,
        source: &mut dyn media::Source,
        sink: &mut dyn MediaSink,
    ) -> Result<bool, MediaError> {
        if sink.done() {
            return Ok(false);
        }
        let packet = match self.pending.take() {
            Some(packet) => packet,
            None => match demuxer.next_packet().map_err(stream_error)? {
                Some(packet) => packet,
                None => return Ok(false),
            },
        };
        let Some(lane) = self.lanes.get(packet.track).copied().flatten() else {
            return Ok(true);
        };
        let mut origin = None;
        let data: &[u8] = match &packet.data {
            Data::Bytes(bytes) => bytes,
            Data::Range { offset, length } => {
                origin = Some(*offset);
                if *length > super::MAX_PACKET_BYTES {
                    return Err(MediaError::malformed(
                        "a packet declares a size too large to hold",
                    ));
                }
                let unread = !self.reads(packet.track, *length);
                self.buffer.resize(*length as usize, 0);
                if !unread && let Err(error) = source.read_at(*offset, &mut self.buffer) {
                    self.pending = Some(packet);
                    return Err(error.into());
                }
                &self.buffer
            }
        };
        if let Some(Some(reader)) = self.texts.get_mut(packet.track) {
            let ignored = self.ignored.get(lane.output).copied().unwrap_or(false);
            if !ignored {
                let end = packet.pts.saturating_add(i64::from(packet.duration));
                reader.sample(packet.pts, end, data, &mut self.cues);
                self.hand_cues(lane, sink)?;
            }
            return Ok(true);
        }
        let header = &self.header;
        // An Opus packet that decodes past the track's stated end: the
        // rest is to be discarded (the end of a stream cut mid-packet).
        let mut discard_end = 0u64;
        if lane.is_opus
            && let Some(end) = lane.opus_end
        {
            let scale = header
                .tracks
                .get(lane.output)
                .map_or(48_000, |track| track.timescale);
            let decoded = media::rescale(i64::from(opus_samples(data)), 48_000, scale);
            let over = packet.dts.saturating_add(decoded).saturating_sub(end);
            if over > 0 && over < decoded {
                discard_end = over as u64;
            }
        }
        let duration = u64::from(packet.duration).max(discard_end);
        sink.packet(&Packet {
            track: lane.output,
            pts: packet.pts.saturating_sub(lane.shift),
            dts: Some(packet.dts.saturating_sub(lane.shift)),
            duration: (duration > 0).then_some(duration.max(discard_end)),
            keyframe: packet.keyframe,
            discard_end,
            data,
            origin,
        })?;
        Ok(true)
    }

    /// Finishes `sink` and says what was left out and what the sink
    /// said.
    pub fn finish(mut self, sink: &mut dyn MediaSink) -> Result<Notes, MediaError> {
        for track in 0..self.texts.len() {
            let Some(Some(reader)) = self.texts.get_mut(track) else {
                continue;
            };
            reader.finish(&mut self.cues);
            self.lost.append(&reader.lost);
            if let Some(lane) = self.lanes.get(track).copied().flatten() {
                self.hand_cues(lane, sink)?;
            }
        }
        for loss in self.lost.sentences() {
            self.notes.lose(loss);
        }
        sink.finish()?;
        sink.notes(&mut self.notes);
        Ok(self.notes)
    }
}

/// A packet on its way through `Pull`: its times in the shared track's
/// timescale, what is still to be worked out left open.
struct Waiting {
    pts: i64,
    dts: Option<i64>,
    duration: Option<u32>,
    keyframe: bool,
    /// The packet's bytes, or where they lie in the source when `Pull`
    /// hands out ranges and the packet has one (`Pull::ranges`).
    data: Data,
    /// The order of arrival, for ties.
    sequence: u64,
}

/// One track's packets inside `Pull`.
struct Queue {
    /// Ticks a second of the stream track and of the shared one.
    source_scale: u32,
    timescale: u32,
    /// Ticks added to the stream's times: its codec delay.
    delay: i64,
    /// The track's packets may be stored out of presentation order and
    /// the source gives no decode time: one is worked out.
    reorders: bool,
    /// The source has stated a decode time for the track.
    dated: bool,
    /// Sound whose source rounds its times (to Matroska's millisecond):
    /// each packet starts where the one before ended, while the stated
    /// time stays within `tolerance` of that.
    smooth: bool,
    tolerance: i64,
    /// A packet's length when nothing else says, in ticks.
    default_duration: Option<u32>,
    /// Packets held until the reordering depth is known.
    window: VecDeque<Waiting>,
    /// How many packets a frame may be decoded ahead of its turn to be
    /// shown, once known.
    depth: Option<usize>,
    /// Presentation times seen and not yet given out as decode times.
    pool: BinaryHeap<Reverse<i64>>,
    /// Packets given a decode time so far.
    timed: usize,
    /// The first presentation time and a frame's length, for the decode
    /// times of the first `depth` packets.
    first: i64,
    frame: i64,
    /// Ticks every time of the track is moved on by, so that its first
    /// decode time is where its first picture is shown and the edit
    /// list says how far the pictures are shown after they are decoded
    /// (the way an MP4 file states reordering). Known with the track's
    /// first packet, or once the reordering is measured.
    offset: Option<i64>,
    last_dts: Option<i64>,
    /// Where the next packet of smoothed sound starts.
    next: Option<i64>,
    /// The packet whose length is the gap to the one after it.
    held: Option<Waiting>,
    last_gap: u32,
    ready: VecDeque<media::Packet>,
    /// The order each ready packet arrived in.
    sequences: VecDeque<u64>,
    /// The first key packet's first bytes, for a configuration made
    /// from the stream (AV1).
    wants_key: bool,
    key: Option<Vec<u8>>,
    /// Subtitles: a cue is read by who takes it, never named as a range.
    is_text: bool,
}

impl Queue {
    fn new(track: &Track) -> Queue {
        let timescale = shared_timescale(track);
        let rounded = track.timescale > FINEST_KEPT;
        // Codecs whose packets are stored in decoding order with
        // presentation times that go back and forth. VP8, VP9 and AV1
        // packets come in presentation order.
        let reorders = track.kind == Kind::Video
            && !matches!(
                track.codec,
                Codec::Vp8 | Codec::Vp9 | Codec::Av1 | Codec::Theora
            );
        let default_duration = track.default_duration.map(|nanoseconds| {
            let ticks = media::rescale(
                nanoseconds.min(i64::MAX as u64) as i64,
                1_000_000_000,
                timescale,
            );
            ticks.clamp(0, i64::from(u32::MAX)) as u32
        });
        Queue {
            source_scale: track.timescale.max(1),
            timescale,
            delay: delay_ticks(track, timescale),
            reorders,
            dated: false,
            smooth: rounded && track.kind == Kind::Audio,
            // Two milliseconds: a rounded time is within half of one.
            tolerance: i64::from(timescale / 500).max(1),
            default_duration,
            window: VecDeque::new(),
            depth: None,
            pool: BinaryHeap::new(),
            timed: 0,
            first: 0,
            frame: 1,
            offset: (track.kind != Kind::Video).then_some(0),
            last_dts: None,
            next: None,
            held: None,
            last_gap: 0,
            ready: VecDeque::new(),
            sequences: VecDeque::new(),
            wants_key: track.codec == Codec::Av1 && track.private.is_empty(),
            key: None,
            is_text: track.kind == Kind::Subtitle,
        }
    }

    fn ticks(&self, value: i64) -> i64 {
        media::rescale(value, self.source_scale, self.timescale)
    }

    /// Takes a packet as the stream demuxer hands it over. With
    /// `ranges`, a packet of at least that many bytes that is a run of
    /// the source is kept as its range.
    fn arrive(&mut self, packet: &Packet<'_>, sequence: u64, ranges: Option<usize>) {
        if self.wants_key && self.key.is_none() && packet.keyframe {
            self.key = Some(packet.data.to_vec());
        }
        let duration = packet.duration.map(|ticks| {
            let played = ticks.saturating_sub(packet.discard_end);
            let ticks = self.ticks(played.min(i64::MAX as u64) as i64);
            ticks.clamp(0, i64::from(u32::MAX)) as u32
        });
        let mut pts = self.ticks(packet.pts).saturating_add(self.delay);
        if self.smooth
            && let Some(duration) = duration
        {
            if let Some(next) = self.next
                && (pts - next).abs() <= self.tolerance
            {
                pts = next;
            }
            // What the packet decodes to, not what of it plays: the
            // next one starts after all of it.
            let whole = packet.duration.unwrap_or(0).min(i64::MAX as u64) as i64;
            let whole = self.ticks(whole).max(i64::from(duration));
            self.next = Some(pts.saturating_add(whole));
        }
        if packet.dts.is_some() && !self.dated {
            // The source states decode times (MPEG-TS), and states one
            // only where it differs from the presentation time: what
            // was held without one is decoded when it is shown.
            self.dated = true;
            while let Some(mut held) = self.window.pop_front() {
                held.dts = Some(held.pts);
                self.offset.get_or_insert(0);
                self.timed(held);
            }
        }
        let dts = match (packet.dts, self.reorders && !self.dated) {
            (Some(dts), _) => Some(self.ticks(dts).saturating_add(self.delay)),
            (None, false) => Some(pts),
            (None, true) => None,
        };
        let waiting = Waiting {
            pts,
            dts,
            duration,
            keyframe: packet.keyframe,
            data: match (packet.origin, ranges.filter(|_| !self.is_text)) {
                (Some(offset), Some(least))
                    if packet.data.len() >= least && !packet.data.is_empty() =>
                {
                    Data::Range {
                        offset,
                        length: packet.data.len() as u64,
                    }
                }
                _ => Data::Bytes(packet.data.to_vec()),
            },
            sequence,
        };
        if let Some(dts) = waiting.dts {
            // A source with decode times of its own (MPEG-TS): how far
            // its first picture is shown after it is decoded.
            if self.offset.is_none() {
                self.offset = Some(waiting.pts.saturating_sub(dts).max(0));
            }
            self.timed(waiting);
            return;
        }
        if self.depth.is_some() {
            self.reorder(waiting);
            return;
        }
        self.window.push_back(waiting);
        if self.window.len() >= REORDER_WINDOW {
            self.settle_depth(false);
        }
    }

    /// Works out how far the track's frames are reordered from the
    /// packets held, and lets them go. `whole`: the track has no more.
    fn settle_depth(&mut self, whole: bool) {
        if self.depth.is_some() {
            return;
        }
        let times: Vec<i64> = self.window.iter().map(|waiting| waiting.pts).collect();
        // The last packets' places are not certain: frames shown before
        // them may still be on their way.
        let certain = if whole {
            times.len()
        } else {
            times.len().saturating_sub(REORDER_TAIL)
        };
        let mut depth = 0usize;
        for (index, time) in times.iter().enumerate().take(certain) {
            let rank = times.iter().filter(|other| *other < time).count();
            depth = depth.max(index.saturating_sub(rank));
        }
        let mut sorted = times;
        crate::order::sort(&mut sorted);
        self.first = sorted.first().copied().unwrap_or(0);
        let smallest_step = sorted
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .filter(|step| *step > 0)
            .min();
        self.frame = self
            .default_duration
            .map(i64::from)
            .filter(|ticks| *ticks > 0)
            .or(smallest_step)
            .unwrap_or(1);
        self.depth = Some(depth);
        self.offset
            .get_or_insert((depth as i64).saturating_mul(self.frame));
        while let Some(waiting) = self.window.pop_front() {
            self.reorder(waiting);
        }
    }

    /// Gives a packet of a reordered track its decode time: the
    /// presentation times in order, `depth` packets late, so that each
    /// is decoded no later than it is shown and decode times step
    /// evenly from frame to frame.
    fn reorder(&mut self, mut waiting: Waiting) {
        let depth = self.depth.unwrap_or(0);
        self.pool.push(Reverse(waiting.pts));
        let dts = if self.timed < depth {
            let early = (depth - self.timed) as i64;
            self.first.saturating_sub(early.saturating_mul(self.frame))
        } else {
            self.pool.pop().map_or(waiting.pts, |Reverse(time)| time)
        };
        // A frame reordered further than the first packets showed: it
        // is decoded when it is shown, and never before the last.
        let dts = dts.min(waiting.pts);
        waiting.dts = Some(dts);
        self.timed(waiting);
    }

    /// Takes a packet whose decode time is known: the one held gets its
    /// length, and this one waits for the next when it states none.
    fn timed(&mut self, mut waiting: Waiting) {
        let mut dts = waiting.dts.unwrap_or(waiting.pts);
        if let Some(last) = self.last_dts {
            dts = dts.max(last);
        }
        waiting.dts = Some(dts);
        self.timed += 1;
        if let Some(mut held) = self.held.take() {
            let gap = dts.saturating_sub(held.dts.unwrap_or(dts));
            let gap = gap.clamp(0, i64::from(u32::MAX)) as u32;
            held.duration = Some(gap);
            self.last_gap = gap;
            self.release(held);
        } else if let Some(last) = self.last_dts {
            self.last_gap = dts.saturating_sub(last).clamp(0, i64::from(u32::MAX)) as u32;
        }
        self.last_dts = Some(dts);
        if waiting.duration.is_some() {
            self.release(waiting);
        } else {
            self.held = Some(waiting);
        }
    }

    fn release(&mut self, waiting: Waiting) {
        let offset = self.offset.unwrap_or(0);
        let dts = waiting.dts.unwrap_or(waiting.pts);
        self.ready.push_back(media::Packet {
            // Set by `Pull`, which knows the track's index.
            track: 0,
            dts: dts.saturating_add(offset),
            pts: waiting.pts.saturating_add(offset),
            duration: waiting.duration.unwrap_or(0),
            keyframe: waiting.keyframe,
            data: waiting.data,
        });
        self.sequences.push_back(waiting.sequence);
    }

    /// What an edit list says of the track once its offset is known:
    /// the ticks of its media before the first thing presented.
    fn skipped(&self) -> i64 {
        self.delay.saturating_add(self.offset.unwrap_or(0))
    }

    /// The input is over: everything held goes out.
    fn flush(&mut self) {
        self.settle_depth(true);
        self.offset.get_or_insert(0);
        if let Some(mut held) = self.held.take() {
            let last = self.default_duration.unwrap_or(self.last_gap);
            held.duration = Some(last);
            self.release(held);
        }
    }

    fn held_bytes(&self) -> usize {
        let ready: usize = self
            .ready
            .iter()
            .map(|packet| packet.data.length() as usize)
            .sum();
        let window: usize = self
            .window
            .iter()
            .map(|waiting| waiting.data.length() as usize)
            .sum();
        let held = self.held.as_ref();
        ready + window + held.map_or(0, |held| held.data.length() as usize)
    }
}

/// What the stream demuxer writes into while `Pull` steps it: the
/// header once, then each packet into its track's queue.
#[derive(Default)]
struct Inbox {
    header: Option<Header>,
    queues: Vec<Queue>,
    finished: bool,
    arrived: u64,
    /// Packets and bytes in the queues.
    packets: usize,
    bytes: usize,
    /// The least bytes of a packet kept as a range of the source.
    ranges: Option<usize>,
}

impl MediaSink for Inbox {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        self.queues = header.tracks.iter().map(Queue::new).collect();
        self.header = Some(header.clone());
        Ok(())
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        let Some(queue) = self.queues.get_mut(packet.track) else {
            return Ok(());
        };
        queue.arrive(packet, self.arrived, self.ranges);
        self.arrived += 1;
        self.packets += 1;
        self.bytes += packet.data.len();
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        for queue in &mut self.queues {
            queue.flush();
        }
        self.finished = true;
        Ok(())
    }
}

/// A stream demuxer as a `media::Demuxer`: the packets of
/// `MatroskaReader`, `OggReader`, `FlacPacketReader` or `MpegTsReader`
/// pulled one at a time, by decode time across tracks.
///
/// Memory is the look-ahead, not the file: the packets between one
/// track's next and another's (a cluster's worth in a file interleaved
/// as files are), at most `LOOKAHEAD_PACKETS` or `LOOKAHEAD_BYTES`;
/// for a video track whose frames are reordered, its first 64 packets
/// while the reordering is measured; and one packet a track whose
/// length is the gap to the next.
pub struct Pull<'r> {
    reader: Box<dyn Steps + 'r>,
    inbox: Inbox,
    media: Media,
    losses: Vec<String>,
    /// The reader has been run to its end.
    ended: bool,
    /// The description is settled: packets can be asked for.
    settled: bool,
}

impl<'r> Pull<'r> {
    /// Steps `reader` until the file's description is known (and, for
    /// an AV1 track without its configuration record, until its first
    /// key frame has been seen to make one from).
    pub fn open(reader: Box<dyn Steps + 'r>) -> Result<Pull<'r>, media::MediaError> {
        let mut pull = Pull::over(reader);
        pull.settle()?;
        Ok(pull)
    }

    /// A demuxer over `reader` with nothing read yet: `settle` before
    /// anything else is asked of it. For a reader whose source may
    /// have to wait for its bytes (`stream::slices`): `open` would lose
    /// the reader with the first wait.
    pub fn over(reader: Box<dyn Steps + 'r>) -> Pull<'r> {
        Pull {
            reader,
            inbox: Inbox::default(),
            media: Media::default(),
            losses: Vec::new(),
            ended: false,
            settled: false,
        }
    }

    /// Hands out a packet of at least `least` bytes that is a run of
    /// the source file (`Packet::origin`) as `Data::Range`, without
    /// keeping its bytes: for a consumer that plans a copy. The
    /// look-ahead counts such a packet's length as if it were held, so
    /// the order of the packets is the same either way.
    pub fn ranges(&mut self, least: usize) {
        self.inbox.ranges = Some(least);
    }

    /// Steps the reader until the description is known; what `open`
    /// does. After an error that is a wait for bytes (`stream::awaits`)
    /// it is called again and goes on from where it was.
    pub fn settle(&mut self) -> Result<(), media::MediaError> {
        if self.settled {
            return Ok(());
        }
        let pull = self;
        while pull.inbox.header.is_none() && !pull.ended {
            pull.step()?;
        }
        let Some(header) = pull.inbox.header.clone() else {
            return Err(media::MediaError::malformed("the file describes no tracks"));
        };
        // The description is fixed once handed out, so what the first
        // packets settle is waited for: how far each video track's
        // pictures are reordered, and an AV1 track's first key frame.
        loop {
            let waiting =
                pull.inbox.queues.iter().any(|queue| {
                    queue.offset.is_none() || (queue.wants_key && queue.key.is_none())
                });
            if !waiting || pull.ended || pull.full() {
                break;
            }
            pull.step()?;
        }
        let (mut described, losses) = shared_media(&header);
        pull.losses = losses;
        for (track, queue) in described.tracks.iter_mut().zip(&mut pull.inbox.queues) {
            if let Some(key) = &queue.key
                && let Some(record) = media::configs::av1_record(key)
            {
                track.config = record;
            }
            // A track still without its offset has shown nothing within
            // the look-ahead: it plays from where it starts.
            queue.offset.get_or_insert(0);
            let skipped = queue.skipped();
            track.edits = if skipped > 0 {
                vec![Edit {
                    duration: described.duration.unwrap_or(0),
                    media_time: Some(skipped),
                }]
            } else {
                Vec::new()
            };
        }
        pull.media = described;
        pull.settled = true;
        Ok(())
    }

    /// What the reader tolerated and lost, and what the shared model
    /// has no place for (chapters, attachments): asked after the last
    /// packet.
    pub fn take_notes(&mut self) -> Notes {
        let mut notes = self.reader.take_notes();
        for loss in self.losses.drain(..) {
            notes.lose(loss);
        }
        notes
    }

    fn full(&self) -> bool {
        self.inbox.packets >= LOOKAHEAD_PACKETS || self.inbox.bytes >= LOOKAHEAD_BYTES
    }

    /// One step of the reader, or its end.
    fn step(&mut self) -> Result<(), media::MediaError> {
        if self.ended {
            return Ok(());
        }
        let more = self.reader.step(&mut self.inbox).map_err(shared_error)?;
        if !more {
            self.reader.end(&mut self.inbox).map_err(shared_error)?;
            self.ended = true;
        }
        Ok(())
    }

    /// The track whose next packet is the earliest, when one can be
    /// told: every track has a packet ready, or no more are coming, or
    /// the look-ahead is full.
    fn earliest(&self) -> Option<usize> {
        let queues = &self.inbox.queues;
        let every = queues.iter().all(|queue| !queue.ready.is_empty());
        if !(every || self.ended || self.full()) {
            return None;
        }
        let mut best: Option<(usize, &media::Packet, u64)> = None;
        for (index, queue) in queues.iter().enumerate() {
            let (Some(packet), Some(sequence)) = (queue.ready.front(), queue.sequences.front())
            else {
                continue;
            };
            let sooner = best.is_none_or(|(other_index, other, other_sequence)| {
                let other_scale = queues[other_index].timescale;
                media::earlier(packet.dts, queue.timescale, other.dts, other_scale)
                    .then(sequence.cmp(&other_sequence))
                    .is_lt()
            });
            if sooner {
                best = Some((index, packet, *sequence));
            }
        }
        best.map(|(index, _, _)| index)
    }
}

impl Demuxer for Pull<'_> {
    fn media(&self) -> &Media {
        &self.media
    }

    fn next_packet(&mut self) -> Result<Option<media::Packet>, media::MediaError> {
        loop {
            if let Some(index) = self.earliest() {
                let queue = &mut self.inbox.queues[index];
                queue.sequences.pop_front();
                let Some(mut packet) = queue.ready.pop_front() else {
                    continue;
                };
                packet.track = index;
                self.inbox.packets = self.inbox.packets.saturating_sub(1);
                let length = packet.data.length() as usize;
                self.inbox.bytes = self.inbox.bytes.saturating_sub(length);
                return Ok(Some(packet));
            }
            if self.ended {
                return Ok(None);
            }
            if self.full() {
                // Everything in hand is held back (a video track's
                // window, a packet waiting for its length): nothing can
                // go out, so the bound gives way to the next step.
                let held: usize = self.inbox.queues.iter().map(Queue::held_bytes).sum();
                if held > 2 * LOOKAHEAD_BYTES {
                    return Err(media::MediaError::malformed(
                        "the file's tracks are too far apart to put in order",
                    ));
                }
            }
            self.step()?;
        }
    }
}
