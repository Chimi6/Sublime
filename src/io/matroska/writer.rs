//! Writes Matroska and WebM front to back, a cluster at a time: what is
//! held is one cluster and the list of seek points (the key frames, and
//! every subtitle), whatever the length.
//! Three things are known only at the end (the Segment's size, the
//! length, where the Cues are); they are written as "not known" or as
//! padding, which the format allows, and offered as amendments for an
//! output that can be rewound.

use std::io::{self, Write};

use super::ids;
use crate::io::ebml;
use crate::io::subtitle::{decode_text, split_webvtt};
use crate::media::language::{is_plain, three_letters};
use crate::media::stream::slices::Claim;
use crate::media::stream::{
    Codec, Header, Kind, MediaSink, Notes, Packet, TagKey, Track, Video, cannot_hold, rescale,
};

/// A cluster ends once it spans this many milliseconds.
const CLUSTER_SPAN: i64 = 5000;

/// A cluster ends once it holds this many bytes.
const CLUSTER_BYTES: usize = 5 << 20;

/// The bytes of one entry of the seek index, with fixed-width fields.
const SEEK_ENTRY_BYTES: usize = 21;

/// The name written as the muxing and writing application.
const APPLICATION: &str = "Sublime";

/// Whether a Matroska file (or, with `webm`, a WebM file) holds `track`.
pub fn holds(track: &Track, webm: bool) -> bool {
    if webm {
        return matches!(
            track.codec,
            Codec::Vp8 | Codec::Vp9 | Codec::Av1 | Codec::Opus | Codec::Vorbis | Codec::WebVtt
        );
    }
    track.codec.matroska().is_some_and(|id| !id.is_empty())
}

struct TrackOut {
    timescale: u32,
    /// Nanoseconds added to presentation times to make block times.
    delay: i64,
    kind: Kind,
    default_duration: Option<u64>,
    /// Whether a block of this track adds a seek point when it is a key
    /// frame.
    cued: bool,
    /// WebVTT in Matroska's own form: a cue's settings and identifier
    /// beside its block, not in it.
    beside: bool,
}

struct Cue {
    time: u64,
    track: usize,
    /// The cluster's start, from the Segment's body.
    cluster: u64,
}

/// A subtitle's entry of the Cues: a player that seeks into its time finds
/// by it that something is on the screen, and where that lies.
struct TextCue {
    cue: Cue,
    /// The block's start, from the cluster's body.
    relative: u32,
    /// Milliseconds; 0: not stated.
    duration: u64,
}

impl Cue {
    /// Adds the entry's point to the Cues' `body`, `more` after where its
    /// cluster lies.
    fn write(&self, body: &mut Vec<u8>, more: &[u8]) {
        let mut positions = Vec::with_capacity(32);
        ebml::uint_element(&mut positions, ids::CUE_TRACK, self.track as u64);
        ebml::uint_element(&mut positions, ids::CUE_CLUSTER_POSITION, self.cluster);
        positions.extend_from_slice(more);
        let mut point = Vec::with_capacity(48);
        ebml::uint_element(&mut point, ids::CUE_TIME, self.time);
        ebml::element(&mut point, ids::CUE_TRACK_POSITIONS, &positions);
        ebml::element(body, ids::CUE_POINT, &point);
    }
}

impl TextCue {
    fn write(&self, body: &mut Vec<u8>) {
        let mut more = Vec::with_capacity(16);
        ebml::uint_element(&mut more, ids::CUE_RELATIVE_POSITION, self.relative.into());
        if self.duration > 0 {
            ebml::uint_element(&mut more, ids::CUE_DURATION, self.duration);
        }
        self.cue.write(body, &more);
    }
}

/// Writes a Matroska or WebM file a call at a time, to whatever output
/// each call is given: the state of `MatroskaWriter`, and of a muxer a
/// host pushes packets into and drains between calls.
pub struct MatroskaMuxer {
    webm: bool,
    /// Bytes written so far.
    position: u64,
    tracks: Vec<TrackOut>,
    /// Where the Segment's size field is.
    segment_size_at: u64,
    /// Where the Segment's body starts.
    segment_start: u64,
    /// Where the seek index is, and the bytes set aside for it.
    seek_at: u64,
    seek_bytes: usize,
    /// The index's entries: element ids and positions in the body.
    seeks: Vec<(u32, u64)>,
    /// Where the Duration element (or the padding kept for it) is.
    duration_at: u64,
    cluster: Vec<u8>,
    cluster_time: i64,
    cluster_open: bool,
    cues: Vec<Cue>,
    /// The subtitles' entries, 40 bytes each, apart from the key frames'.
    text_cues: Vec<TextCue>,
    /// Milliseconds: the latest end of any block.
    end: i64,
    amendments: Vec<(u64, Vec<u8>, &'static str)>,
    notes: Notes,
    scratch: Vec<u8>,
    /// For a file written as a plan (`stream::slices`): how the output
    /// is told that a frame is a run of the source, and the least
    /// bytes of a frame it is told of.
    plans: Option<(Claim, usize)>,
    /// The frames of the open cluster that are runs of the source:
    /// where each starts in `cluster`, its length, where it lies in
    /// the source.
    runs: Vec<(usize, usize, u64)>,
}

/// A `MediaSink` writing a Matroska or WebM file to `output`.
pub struct MatroskaWriter<'a> {
    output: &'a mut dyn Write,
    muxer: MatroskaMuxer,
}

impl<'a> MatroskaWriter<'a> {
    pub fn new(output: &'a mut dyn Write, webm: bool) -> MatroskaWriter<'a> {
        MatroskaWriter {
            output,
            muxer: MatroskaMuxer::new(webm),
        }
    }

    /// What to write over the start of the output once `finish` has
    /// run; see `MatroskaMuxer::amendments`.
    pub fn amendments(&mut self) -> Vec<(u64, Vec<u8>, &'static str)> {
        self.muxer.amendments()
    }
}

impl MediaSink for MatroskaWriter<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        self.muxer.start(self.output, header)
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        self.muxer.packet(self.output, packet)
    }

    fn finish(&mut self) -> io::Result<()> {
        self.muxer.finish(self.output)
    }

    fn notes(&mut self, notes: &mut Notes) {
        self.muxer.notes(notes);
    }
}

impl MatroskaMuxer {
    pub fn new(webm: bool) -> MatroskaMuxer {
        MatroskaMuxer {
            webm,
            position: 0,
            tracks: Vec::new(),
            segment_size_at: 0,
            segment_start: 0,
            seek_at: 0,
            seek_bytes: 0,
            seeks: Vec::new(),
            duration_at: 0,
            cluster: Vec::new(),
            cluster_time: 0,
            cluster_open: false,
            cues: Vec::new(),
            text_cues: Vec::new(),
            end: 0,
            amendments: Vec::new(),
            notes: Notes::default(),
            scratch: Vec::new(),
            plans: None,
            runs: Vec::new(),
        }
    }

    /// Has the muxer say, before it writes a frame of at least `least`
    /// bytes that is a run of the source (`Packet::origin`), that it
    /// is one (`claim`). The bytes written are the same either way.
    pub fn plan(&mut self, claim: Claim, least: usize) {
        self.plans = Some((claim, least));
    }

    /// Notes that the `length` bytes just added to the cluster, ending
    /// `after` bytes before its end, are the source's at `origin`.
    fn run(&mut self, packet: &Packet<'_>, after: usize) {
        let length = packet.data.len();
        if let (Some((_, least)), Some(origin)) = (&self.plans, packet.origin)
            && length >= *least
            && length > 0
            && let Some(start) = self.cluster.len().checked_sub(after + length)
        {
            self.runs.push((start, length, origin));
        }
    }

    /// What to write over the start of the output once `finish` has
    /// run, each with its offset and what it is: the Segment's size,
    /// the seek index with the Cues in it, and the length.
    pub fn amendments(&mut self) -> Vec<(u64, Vec<u8>, &'static str)> {
        std::mem::take(&mut self.amendments)
    }

    /// Bytes written so far: where the next byte goes in the output.
    pub fn position(&self) -> u64 {
        self.position
    }

    fn put(&mut self, output: &mut dyn Write, bytes: &[u8]) -> io::Result<()> {
        output.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }

    /// The seek index over `seeks`, padded to the bytes set aside.
    fn seek_head(&self, seeks: &[(u32, u64)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, position) in seeks {
            let mut entry = Vec::with_capacity(SEEK_ENTRY_BYTES);
            ebml::write_id(&mut entry, ids::SEEK_ID);
            ebml::write_size(&mut entry, 4);
            entry.extend_from_slice(&id.to_be_bytes());
            ebml::write_id(&mut entry, ids::SEEK_POSITION);
            ebml::write_size(&mut entry, 8);
            entry.extend_from_slice(&position.to_be_bytes());
            ebml::element(&mut body, ids::SEEK, &entry);
        }
        let mut out = Vec::with_capacity(self.seek_bytes);
        ebml::element(&mut out, ids::SEEK_HEAD, &body);
        let padding = self.seek_bytes.saturating_sub(out.len());
        if padding >= 2 {
            ebml::void(&mut out, padding);
        }
        out
    }

    /// The element a cluster's body starts with, ahead of its blocks.
    fn cluster_timestamp(&self) -> Vec<u8> {
        let mut time = Vec::with_capacity(10);
        ebml::uint_element(&mut time, ids::TIMESTAMP, self.cluster_time.max(0) as u64);
        time
    }

    fn flush_cluster(&mut self, output: &mut dyn Write) -> io::Result<()> {
        if !self.cluster_open {
            return Ok(());
        }
        let mut head = Vec::with_capacity(24);
        ebml::write_id(&mut head, ids::CLUSTER);
        let time = self.cluster_timestamp();
        ebml::write_size(&mut head, (time.len() + self.cluster.len()) as u64);
        head.extend_from_slice(&time);
        self.put(output, &head)?;
        let cluster = std::mem::take(&mut self.cluster);
        let runs = std::mem::take(&mut self.runs);
        // The cluster's bytes in order: between the frames that are
        // runs of the source, each of which is announced and then
        // written like the rest.
        let mut written = 0;
        for (start, length, origin) in &runs {
            let (Some(before), Some(frame)) = (
                cluster.get(written..*start),
                cluster.get(*start..start + length),
            ) else {
                continue;
            };
            self.put(output, before)?;
            if let Some((claim, _)) = &self.plans {
                claim.next(*origin, *length);
            }
            self.put(output, frame)?;
            written = start + length;
        }
        self.put(output, cluster.get(written..).unwrap_or(&[]))?;
        self.cluster = cluster;
        self.cluster.clear();
        self.runs = runs;
        self.runs.clear();
        self.cluster_open = false;
        Ok(())
    }
}

/// A track's language as Matroska's two elements: the ISO 639-2 code
/// every reader knows, and the BCP 47 tag when the language is one.
fn languages(language: &str) -> (&str, Option<&str>) {
    let letters = three_letters(language).unwrap_or("und");
    let tag = !language.is_empty() && !is_plain(language);
    (letters, tag.then_some(language))
}

/// The body of a track's Colour element: what is stated, and nothing
/// for what is not.
fn colour_fields(video: &Video) -> Vec<u8> {
    let mut fields = Vec::new();
    let colour = video.colour.unwrap_or_default();
    let [matrix, transfer, primaries] = colour.codes();
    let codes = [
        (ids::MATRIX_COEFFICIENTS, matrix),
        (ids::RANGE, Some(colour.range).filter(|range| *range != 0)),
        (ids::TRANSFER_CHARACTERISTICS, transfer),
        (ids::PRIMARIES, primaries),
    ];
    for (id, code) in codes {
        if let Some(code) = code {
            ebml::uint_element(&mut fields, id, u64::from(code));
        }
    }
    if let Some(light) = video.light {
        ebml::uint_element(&mut fields, ids::MAX_CLL, u64::from(light.max_cll));
        ebml::uint_element(&mut fields, ids::MAX_FALL, u64::from(light.max_fall));
    }
    if let Some(mastering) = video.mastering {
        let mut body = Vec::new();
        for (id, value) in (ids::PRIMARY_R_X..).zip(mastering.values()) {
            ebml::float_element(&mut body, id, value);
        }
        ebml::element(&mut fields, ids::MASTERING_METADATA, &body);
    }
    fields
}

fn track_entry(track: &Track, number: usize, webm: bool) -> io::Result<Vec<u8>> {
    let webvtt = track.codec == Codec::WebVtt;
    let codec_id = if webvtt && webm {
        Some("D_WEBVTT/SUBTITLES")
    } else {
        track.codec.matroska()
    };
    let Some(codec_id) = codec_id else {
        return Err(cannot_hold(format!(
            "{}: Matroska has no name for the codec",
            track.describe()
        )));
    };
    let mut entry = Vec::new();
    ebml::uint_element(&mut entry, ids::TRACK_NUMBER, number as u64);
    ebml::uint_element(&mut entry, ids::TRACK_UID, number as u64);
    let kind = match track.kind {
        Kind::Video => 1,
        Kind::Audio => 2,
        Kind::Subtitle => 0x11,
        Kind::Other => 0x12,
    };
    ebml::uint_element(&mut entry, ids::TRACK_TYPE, kind);
    ebml::uint_element(&mut entry, ids::FLAG_LACING, 0);
    if !track.default {
        ebml::uint_element(&mut entry, ids::FLAG_DEFAULT, 0);
    }
    if track.forced {
        ebml::uint_element(&mut entry, ids::FLAG_FORCED, 1);
    }
    let (language, tag) = languages(&track.language);
    ebml::text_element(&mut entry, ids::LANGUAGE, language);
    if let Some(tag) = tag {
        ebml::text_element(&mut entry, ids::LANGUAGE_BCP47, tag);
    }
    if !track.name.is_empty() {
        ebml::text_element(&mut entry, ids::NAME, &track.name);
    }
    ebml::text_element(&mut entry, ids::CODEC_ID, codec_id);
    if webvtt && !webm {
        ebml::uint_element(&mut entry, ids::MAX_BLOCK_ADDITION_ID, 1);
    }
    // WebM has no place for a WebVTT file's header.
    if !track.private.is_empty() && !(webvtt && webm) {
        ebml::element(&mut entry, ids::CODEC_PRIVATE, &track.private);
    }
    if let Some(duration) = track.default_duration {
        ebml::uint_element(&mut entry, ids::DEFAULT_DURATION, duration);
    }
    if track.codec_delay > 0 {
        ebml::uint_element(&mut entry, ids::CODEC_DELAY, track.codec_delay);
    }
    let preroll = match (&track.codec, track.seek_preroll) {
        (Codec::Opus, 0) => 80_000_000,
        (_, preroll) => preroll,
    };
    if preroll > 0 {
        ebml::uint_element(&mut entry, ids::SEEK_PRE_ROLL, preroll);
    }
    if let Some(video) = &track.video {
        let mut body = Vec::new();
        ebml::uint_element(&mut body, ids::PIXEL_WIDTH, u64::from(video.width));
        ebml::uint_element(&mut body, ids::PIXEL_HEIGHT, u64::from(video.height));
        if video.display_width > 0 && video.display_height > 0 {
            ebml::uint_element(
                &mut body,
                ids::DISPLAY_WIDTH,
                u64::from(video.display_width),
            );
            ebml::uint_element(
                &mut body,
                ids::DISPLAY_HEIGHT,
                u64::from(video.display_height),
            );
        }
        let fields = colour_fields(video);
        if !fields.is_empty() {
            ebml::element(&mut body, ids::COLOUR, &fields);
        }
        ebml::element(&mut entry, ids::VIDEO, &body);
    }
    if let Some(audio) = &track.audio {
        let mut body = Vec::new();
        ebml::float_element(&mut body, ids::SAMPLING_FREQUENCY, audio.sample_rate);
        ebml::uint_element(&mut body, ids::CHANNELS, u64::from(audio.channels.max(1)));
        if audio.bit_depth > 0 {
            ebml::uint_element(&mut body, ids::BIT_DEPTH, u64::from(audio.bit_depth));
        }
        ebml::element(&mut entry, ids::AUDIO, &body);
    }
    Ok(entry)
}

/// A tag's name as Matroska spells it.
fn tag_name(key: &TagKey) -> &str {
    let neutral = key.name();
    super::TAG_NAMES
        .iter()
        .find(|(_, name)| *name == neutral)
        .map(|(matroska, _)| *matroska)
        .unwrap_or(neutral)
}

/// One Tag element: its target and its fields.
fn tag(out: &mut Vec<u8>, track_uid: Option<u64>, fields: &[(&str, &str)]) {
    let mut body = Vec::new();
    let mut targets = Vec::new();
    match track_uid {
        Some(uid) => ebml::uint_element(&mut targets, ids::TAG_TRACK_UID, uid),
        // 50: the whole file (an album's track, a film).
        None => ebml::uint_element(&mut targets, ids::TARGET_TYPE_VALUE, 50),
    }
    ebml::element(&mut body, ids::TARGETS, &targets);
    for (name, value) in fields {
        let mut simple = Vec::new();
        ebml::text_element(&mut simple, ids::TAG_NAME, name);
        ebml::text_element(&mut simple, ids::TAG_STRING, value);
        ebml::element(&mut body, ids::SIMPLE_TAG, &simple);
    }
    ebml::element(out, ids::TAG, &body);
}

impl MatroskaMuxer {
    pub fn start(&mut self, output: &mut dyn Write, header: &Header) -> io::Result<()> {
        // A block names its track in one byte here: numbers to 126.
        if header.tracks.is_empty() || header.tracks.len() > 126 {
            return Err(cannot_hold(
                "a Matroska file is written with between 1 and 126 tracks",
            ));
        }
        let mut entries = Vec::new();
        let has_video = header.tracks.iter().any(|track| track.kind == Kind::Video);
        // Without a picture the first track leads, one of sound if any is.
        let leading = header
            .tracks
            .iter()
            .position(|track| track.kind != Kind::Subtitle)
            .unwrap_or(0);
        for (index, track) in header.tracks.iter().enumerate() {
            if !holds(track, self.webm) {
                let container = if self.webm { "WebM" } else { "Matroska" };
                return Err(cannot_hold(format!(
                    "{}: {container} does not hold the codec",
                    track.describe()
                )));
            }
            if track.video.is_some_and(|video| video.rotation != 0) {
                self.notes.lose("the picture's rotation is left out");
            }
            if self.webm && track.codec == Codec::WebVtt && !track.private.trim_ascii().is_empty() {
                let bare = track.private.trim_ascii() == b"WEBVTT";
                if !bare {
                    self.notes.lose("the style sheets and regions of the WebVTT subtitles are left out: WebM has no place for them");
                }
            }
            let entry = track_entry(track, index + 1, self.webm)?;
            ebml::element(&mut entries, ids::TRACK_ENTRY, &entry);
            self.tracks.push(TrackOut {
                timescale: track.timescale,
                delay: track.codec_delay.min(i64::MAX as u64) as i64,
                kind: track.kind,
                default_duration: track.default_duration,
                cued: if has_video {
                    track.kind == Kind::Video
                } else {
                    index == leading && track.kind != Kind::Subtitle
                },
                beside: track.codec == Codec::WebVtt && !self.webm,
            });
        }

        let mut head = Vec::new();
        let mut document = Vec::new();
        ebml::uint_element(&mut document, ids::EBML_VERSION, 1);
        ebml::uint_element(&mut document, ids::EBML_READ_VERSION, 1);
        ebml::uint_element(&mut document, ids::EBML_MAX_ID_LENGTH, 4);
        ebml::uint_element(&mut document, ids::EBML_MAX_SIZE_LENGTH, 8);
        let doc_type = if self.webm { "webm" } else { "matroska" };
        ebml::text_element(&mut document, ids::DOC_TYPE, doc_type);
        ebml::uint_element(&mut document, ids::DOC_TYPE_VERSION, 4);
        ebml::uint_element(&mut document, ids::DOC_TYPE_READ_VERSION, 2);
        ebml::element(&mut head, ids::EBML, &document);
        ebml::write_id(&mut head, ids::SEGMENT);
        self.segment_size_at = head.len() as u64;
        head.extend_from_slice(&ebml::UNKNOWN_SIZE);
        self.segment_start = head.len() as u64;

        // The elements after the seek index, built first so the index
        // can say where each starts.
        let mut info = Vec::new();
        ebml::uint_element(&mut info, ids::TIMESTAMP_SCALE, super::TIMESTAMP_SCALE);
        ebml::text_element(&mut info, ids::MUXING_APP, APPLICATION);
        ebml::text_element(&mut info, ids::WRITING_APP, APPLICATION);
        let duration_in_info = info.len();
        match header.duration {
            Some(duration) => {
                let ticks = duration as f64 / super::TIMESTAMP_SCALE as f64;
                ebml::float_element(&mut info, ids::DURATION, ticks);
            }
            // Padding the size of a Duration, for the amendment.
            None => ebml::void(&mut info, 11),
        }
        let mut info_element = Vec::new();
        ebml::element(&mut info_element, ids::INFO, &info);
        let duration_in_element = info_element.len() - info.len() + duration_in_info;

        let mut tracks_element = Vec::new();
        ebml::element(&mut tracks_element, ids::TRACKS, &entries);

        let mut chapters_element = Vec::new();
        if !header.chapters.is_empty() {
            let mut edition = Vec::new();
            for (index, chapter) in header.chapters.iter().enumerate() {
                let mut atom = Vec::new();
                ebml::uint_element(&mut atom, ids::CHAPTER_UID, index as u64 + 1);
                ebml::uint_element(&mut atom, ids::CHAPTER_TIME_START, chapter.start);
                if let Some(end) = chapter.end {
                    ebml::uint_element(&mut atom, ids::CHAPTER_TIME_END, end);
                }
                if !chapter.title.is_empty() {
                    let mut display = Vec::new();
                    ebml::text_element(&mut display, ids::CHAP_STRING, &chapter.title);
                    let (language, _) = languages(&chapter.language);
                    ebml::text_element(&mut display, ids::CHAP_LANGUAGE, language);
                    ebml::element(&mut atom, ids::CHAPTER_DISPLAY, &display);
                }
                ebml::element(&mut edition, ids::CHAPTER_ATOM, &atom);
            }
            let mut body = Vec::new();
            ebml::element(&mut body, ids::EDITION_ENTRY, &edition);
            ebml::element(&mut chapters_element, ids::CHAPTERS, &body);
        }

        // Cover pictures travel as attachments, as Matroska keeps them.
        let mut attachments_element = Vec::new();
        let pictures = header.metadata.pictures.len();
        if self.webm && (pictures > 0 || !header.attachments.is_empty()) {
            self.notes
                .lose("attachments and cover pictures are dropped: WebM does not hold them");
        } else if pictures > 0 || !header.attachments.is_empty() {
            let mut body = Vec::new();
            let mut uid = 0u64;
            let mut attach = |name: &str, mime: &str, description: &str, data: &[u8]| {
                uid += 1;
                let mut file = Vec::with_capacity(data.len() + 64);
                if !description.is_empty() {
                    ebml::text_element(&mut file, ids::FILE_DESCRIPTION, description);
                }
                ebml::text_element(&mut file, ids::FILE_NAME, name);
                ebml::text_element(&mut file, ids::FILE_MIME_TYPE, mime);
                ebml::element(&mut file, ids::FILE_DATA, data);
                ebml::uint_element(&mut file, ids::FILE_UID, uid);
                ebml::element(&mut body, ids::ATTACHED_FILE, &file);
            };
            for attachment in &header.attachments {
                attach(
                    &attachment.name,
                    &attachment.mime,
                    &attachment.description,
                    &attachment.data,
                );
            }
            for (index, picture) in header.metadata.pictures.iter().enumerate() {
                let mime = if picture.mime.is_empty() {
                    crate::audio::metadata::sniff_mime(&picture.data)
                } else {
                    &picture.mime
                };
                let extension = match mime {
                    "image/png" => "png",
                    "image/jpeg" => "jpg",
                    _ => "bin",
                };
                let name = if index == 0 {
                    format!("cover.{extension}")
                } else {
                    format!("cover{}.{extension}", index + 1)
                };
                attach(&name, mime, &picture.description, &picture.data);
            }
            ebml::element(&mut attachments_element, ids::ATTACHMENTS, &body);
        }

        let mut tags_element = Vec::new();
        let mut tags_body = Vec::new();
        if !header.metadata.tags.is_empty() {
            let fields: Vec<(&str, &str)> = header
                .metadata
                .tags
                .iter()
                .map(|tag| (tag_name(&tag.key), tag.value.as_str()))
                .collect();
            tag(&mut tags_body, None, &fields);
        }
        for (index, track) in header.tracks.iter().enumerate() {
            if track.tags.is_empty() {
                continue;
            }
            let fields: Vec<(&str, &str)> = track
                .tags
                .iter()
                .map(|tag| (tag_name(&tag.key), tag.value.as_str()))
                .collect();
            tag(&mut tags_body, Some(index as u64 + 1), &fields);
        }
        if !tags_body.is_empty() {
            ebml::element(&mut tags_element, ids::TAGS, &tags_body);
        }

        let after_index = [
            (ids::INFO, &info_element),
            (ids::TRACKS, &tracks_element),
            (ids::CHAPTERS, &chapters_element),
            (ids::ATTACHMENTS, &attachments_element),
            (ids::TAGS, &tags_element),
        ];
        let present = after_index
            .iter()
            .filter(|(_, bytes)| !bytes.is_empty())
            .count();
        // The index is a SeekHead of one-byte size (under 127 bytes of
        // entries: at most six) with room for the Cues' entry.
        self.seek_bytes = 5 + SEEK_ENTRY_BYTES * (present + 1);
        self.seek_at = head.len() as u64;
        let mut at = self.seek_bytes as u64;
        for (id, bytes) in after_index {
            if bytes.is_empty() {
                continue;
            }
            self.seeks.push((id, at));
            if id == ids::INFO {
                self.duration_at = self.segment_start + at + duration_in_element as u64;
            }
            at += bytes.len() as u64;
        }
        let index = self.seek_head(&self.seeks);
        head.extend_from_slice(&index);
        self.put(output, &head)?;
        for (_, bytes) in after_index {
            self.put(output, bytes)?;
        }
        Ok(())
    }

    pub fn packet(&mut self, output: &mut dyn Write, packet: &Packet<'_>) -> io::Result<()> {
        let Some(track) = self.tracks.get(packet.track) else {
            return Ok(());
        };
        if track.beside {
            // The stream model's packet: identifier, settings, text.
            let whole = decode_text(packet.data);
            let (id, settings, text) = split_webvtt(&whole);
            let addition = if id.is_empty() && settings.is_empty() {
                String::new()
            } else {
                format!("{settings}\n{id}\n")
            };
            let block = Packet {
                data: text.as_bytes(),
                origin: None,
                ..*packet
            };
            return self.block(output, &block, addition.as_bytes());
        }
        self.block(output, packet, &[])
    }

    /// Writes a packet as a block, with `addition` beside it.
    fn block(
        &mut self,
        output: &mut dyn Write,
        packet: &Packet<'_>,
        addition: &[u8],
    ) -> io::Result<()> {
        let Some(track) = self.tracks.get(packet.track) else {
            return Ok(());
        };
        let presentation = rescale(packet.pts, 1_000_000_000, u64::from(track.timescale));
        let nanoseconds = presentation.saturating_add(track.delay);
        let mut time = rescale(nanoseconds, 1, super::TIMESTAMP_SCALE);
        if time < 0 {
            self.notes
                .warn("a packet is timed before the start of the file: it is moved to the start");
            time = 0;
        }
        let duration = packet
            .duration
            .map(|ticks| rescale(ticks as i64, 1_000_000_000, u64::from(track.timescale)))
            .or(track.default_duration.map(|each| each as i64));
        let is_video = track.kind == Kind::Video;
        let is_subtitle = track.kind == Kind::Subtitle;
        let cued = track.cued && packet.keyframe;
        let relative = time - self.cluster_time;
        let full = self.cluster.len() >= CLUSTER_BYTES || relative >= CLUSTER_SPAN;
        let unreachable = !(i64::from(i16::MIN)..=i64::from(i16::MAX)).contains(&relative);
        let starts = !self.cluster_open
            || unreachable
            || full
            || (is_video && packet.keyframe && !self.cluster.is_empty());
        if starts {
            self.flush_cluster(output)?;
            self.cluster_open = true;
            self.cluster_time = time;
        }
        let Some(track) = self.tracks.get(packet.track) else {
            return Ok(());
        };
        if cued && (is_video || self.cluster.is_empty()) {
            self.cues.push(Cue {
                time: time as u64,
                track: packet.track + 1,
                cluster: self.position - self.segment_start,
            });
        }
        if is_subtitle {
            let before = self.cluster_timestamp().len() + self.cluster.len();
            let length = duration.map_or(0, |length| rescale(length, 1, super::TIMESTAMP_SCALE));
            self.text_cues.push(TextCue {
                cue: Cue {
                    time: time as u64,
                    track: packet.track + 1,
                    cluster: self.position - self.segment_start,
                },
                relative: u32::try_from(before).unwrap_or(u32::MAX),
                duration: length.max(0) as u64,
            });
        }
        let relative = (time - self.cluster_time) as i16;

        // The block: track number, time in the cluster, flags, frame.
        let mut block_head = [0u8; 4];
        block_head[0] = 0x80 | (packet.track as u8 + 1);
        block_head[1..3].copy_from_slice(&relative.to_be_bytes());
        let discard = if packet.discard_end > 0 {
            rescale(
                packet.discard_end as i64,
                1_000_000_000,
                u64::from(track.timescale),
            )
        } else {
            0
        };
        // What plays of the packet: its length less what is discarded.
        let played = duration.map(|duration| (duration - discard).max(0));
        // The file lasts to the latest presentation: block times less
        // the track's delay.
        let end = presentation.saturating_add(played.unwrap_or(0)) / super::TIMESTAMP_SCALE as i64;
        self.end = self.end.max(end);
        let grouped = discard > 0 || (is_subtitle && duration.is_some()) || !addition.is_empty();
        if !grouped {
            block_head[3] = if packet.keyframe { 0x80 } else { 0 };
            ebml::write_id(&mut self.cluster, ids::SIMPLE_BLOCK);
            ebml::write_size(&mut self.cluster, (4 + packet.data.len()) as u64);
            self.cluster.extend_from_slice(&block_head);
            self.cluster.extend_from_slice(packet.data);
            self.run(packet, 0);
            return Ok(());
        }
        let mut group = std::mem::take(&mut self.scratch);
        group.clear();
        ebml::write_id(&mut group, ids::BLOCK);
        ebml::write_size(&mut group, (4 + packet.data.len()) as u64);
        group.extend_from_slice(&block_head);
        group.extend_from_slice(packet.data);
        let frame_end = group.len();
        if let Some(duration) = played {
            let ticks = rescale(duration, 1, super::TIMESTAMP_SCALE).max(0) as u64;
            ebml::uint_element(&mut group, ids::BLOCK_DURATION, ticks);
        }
        if !packet.keyframe {
            // A block that names another is not a key frame; which one
            // it names is not read by anything.
            ebml::int_element(&mut group, ids::REFERENCE_BLOCK, -1);
        }
        if discard > 0 {
            ebml::int_element(&mut group, ids::DISCARD_PADDING, discard);
        }
        if !addition.is_empty() {
            let mut more = Vec::with_capacity(addition.len() + 16);
            ebml::uint_element(&mut more, ids::BLOCK_ADD_ID, 1);
            ebml::element(&mut more, ids::BLOCK_ADDITIONAL, addition);
            let mut additions = Vec::with_capacity(more.len() + 8);
            ebml::element(&mut additions, ids::BLOCK_MORE, &more);
            ebml::element(&mut group, ids::BLOCK_ADDITIONS, &additions);
        }
        ebml::element(&mut self.cluster, ids::BLOCK_GROUP, &group);
        self.run(packet, group.len() - frame_end);
        self.scratch = group;
        Ok(())
    }

    /// The body of the Cues: the key frames' points, and among them the
    /// subtitles', in order of time, which readers count on.
    fn cue_points(&mut self) -> Vec<u8> {
        // Two subtitles may come out of their order; key frames do not.
        crate::order::sort_by_key(&mut self.text_cues, |text| text.cue.time);
        let mut body = Vec::new();
        let mut texts = self.text_cues.iter().peekable();
        for cue in &self.cues {
            while let Some(text) = texts.next_if(|text| text.cue.time < cue.time) {
                text.write(&mut body);
            }
            cue.write(&mut body, &[]);
        }
        for text in texts {
            text.write(&mut body);
        }
        body
    }

    pub fn finish(&mut self, output: &mut dyn Write) -> io::Result<()> {
        self.flush_cluster(output)?;
        let mut seeks = self.seeks.clone();
        if !self.cues.is_empty() || !self.text_cues.is_empty() {
            let body = self.cue_points();
            let mut cues = Vec::with_capacity(body.len() + 12);
            ebml::element(&mut cues, ids::CUES, &body);
            seeks.push((ids::CUES, self.position - self.segment_start));
            self.put(output, &cues)?;
        }
        let mut size = Vec::with_capacity(8);
        ebml::write_size_in(&mut size, self.position - self.segment_start, 8);
        self.amendments
            .push((self.segment_size_at, size, "the Matroska segment's size"));
        let index = self.seek_head(&seeks);
        self.amendments.push((
            self.seek_at,
            index,
            "the entry for the Cues in the Matroska seek index",
        ));
        let mut duration = Vec::with_capacity(11);
        ebml::float_element(&mut duration, ids::DURATION, self.end as f64);
        self.amendments
            .push((self.duration_at, duration, "the Matroska file's duration"));
        output.flush()
    }

    pub fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
