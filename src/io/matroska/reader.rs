//! Reads Matroska and WebM as a stream of elements. Segment and Cluster
//! are passed through as headers only, so a file whose sizes are "not
//! known" (a browser's MediaRecorder writes its Segment and Clusters
//! that way) reads like any other; every other master element is held
//! whole, within a cap, and parsed from memory. Blocks are read into one
//! buffer that is reused.

use super::ids;
use crate::audio::Source;
use crate::audio::metadata::MAX_BYTES as MAX_ATTACHMENT_BYTES;
use crate::io::ebml::{self, Elements, UNKNOWN};
use crate::io::ogg::codecs::{self, VorbisModes};
use crate::limits::{Depth, EBML_HELD};
use crate::media::params::{Light, Mastering};
use crate::media::stream::bridge;
use crate::media::stream::buffer::{Buffered, Held};
use crate::media::stream::{
    Attachment, Audio, Chapter, Codec, Colour, Header, Kind, Landmarks, MAX_ENTRIES,
    MAX_PACKET_BYTES, MAX_PRIVATE_BYTES, MAX_TRACKS, MediaError, MediaSink, Notes, Packet, Steps,
    Tag, TagKey, Track, Video, awaits, rescale, xiph,
};

/// The most bytes passed over looking for a cluster after damage.
const RESYNC_BYTES: u64 = 64 << 20;

/// The most bytes one zlib-compressed frame may inflate to: the tracks
/// stored that way are subtitles and their pictures.
const INFLATED_BYTES: usize = 32 << 20;

/// Seconds from 1970 to 2001, where Matroska's dates count from.
const EPOCH: i64 = 978_307_200;

/// The types of block addition that are a Dolby Vision configuration:
/// the names of its boxes in an MP4 file.
const DOLBY: [u64; 3] = [0x6476_6343, 0x6476_7643, 0x6476_7743];

/// Tags a writer computes from the streams (mkvmerge's statistics,
/// ffmpeg's per-track duration): not carried, since any change to the
/// streams makes them wrong.
const STATISTICS: [&str; 7] = [
    "BPS",
    "DURATION",
    "NUMBER_OF_FRAMES",
    "NUMBER_OF_BYTES",
    "_STATISTICS_WRITING_APP",
    "_STATISTICS_WRITING_DATE_UTC",
    "_STATISTICS_TAGS",
];

/// How a track's frames are stored beyond the codec's own coding.
#[derive(Clone, PartialEq, Eq)]
enum Packing {
    Plain,
    /// Each frame lost these leading bytes (header stripping).
    Stripped(Vec<u8>),
    Zlib,
}

/// How long a packet lasts when its block does not say: counted from
/// the packet itself, for the codecs whose blocks are usually written
/// without a duration.
enum Counting {
    Opus,
    Vorbis(VorbisModes),
    Flac,
}

struct TrackState {
    number: u64,
    uid: u64,
    /// The track's index in the header handed to the sink.
    output: usize,
    /// Nanoseconds a block's time is ahead of its presentation.
    delay: i64,
    default_duration: Option<u64>,
    packing: Packing,
    /// How packets are counted, and the samples a second they count in.
    counting: Option<(Counting, u64)>,
    /// WebVTT in Matroska's own form: a cue's settings and identifier
    /// come beside its block (`BlockNotes::addition`), and go on in the
    /// packet, as the stream model has them.
    beside: bool,
}

/// Reads a Matroska or WebM file from `source` into `sink`.
pub fn read_matroska(
    source: &mut Source<'_>,
    sink: &mut dyn MediaSink,
) -> Result<Notes, MediaError> {
    let mut reader = MatroskaReader::new(source);
    crate::media::stream::run(&mut reader, sink)
}

/// A Matroska or WebM file being read, an element a step.
pub struct MatroskaReader<'s, 'a> {
    input: Buffered<'s, 'a>,
    notes: Notes,
    /// Nanoseconds a tick.
    scale: u64,
    /// The length Info states, in ticks.
    duration: Option<f64>,
    title: Option<String>,
    header: Header,
    tracks: Vec<TrackState>,
    /// Where the Segment's body starts: what seek positions count from.
    segment_start: Option<u64>,
    /// The seek index: element ids and where they start in the file.
    seeks: Vec<(u32, u64)>,
    /// Where each held element already parsed starts.
    parsed: Vec<u64>,
    started: bool,
    /// Where the first cluster's header starts, once it is met.
    first_cluster: Option<u64>,
    /// The document type is `webm`.
    webm: bool,
    /// The file ended inside an element that was being held.
    cut: bool,
    cluster_time: u64,
    block: Vec<u8>,
    scratch: Vec<u8>,
    laces: Vec<usize>,
}

impl<'s, 'a> MatroskaReader<'s, 'a> {
    pub fn new(source: &'s mut Source<'a>) -> MatroskaReader<'s, 'a> {
        MatroskaReader::over(Held::Lent(source))
    }

    /// A reader that keeps its source: one stepped as slices of the
    /// file arrive (`media::stream::slices`).
    pub fn owning(source: Source<'a>) -> MatroskaReader<'s, 'a> {
        MatroskaReader::over(Held::Owned(Box::new(source)))
    }

    fn over(source: Held<'s, 'a>) -> MatroskaReader<'s, 'a> {
        MatroskaReader {
            input: Buffered::over(source),
            notes: Notes::default(),
            scale: super::TIMESTAMP_SCALE,
            duration: None,
            title: None,
            header: Header::default(),
            tracks: Vec::new(),
            segment_start: None,
            seeks: Vec::new(),
            parsed: Vec::new(),
            started: false,
            first_cluster: None,
            webm: false,
            cut: false,
            cluster_time: 0,
            block: Vec::new(),
            scratch: Vec::new(),
            laces: Vec::new(),
        }
    }
}

impl Steps for MatroskaReader<'_, '_> {
    /// One element: a header, a held master element, or a block and its
    /// frames. A step stopped by a source whose bytes have not arrived
    /// (`awaits`) goes back to where it began: an element's bytes are
    /// all read before anything is made of them, so nothing was passed
    /// on or kept, and the step is taken again whole.
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError> {
        let began = self.input.position();
        let stepped = match self.element(sink) {
            // Once packets have gone out, a file that ends inside an
            // element is one cut short: what was read stands.
            Err(_) if self.cut && self.started => {
                self.notes
                    .warn("the file ends inside an element: it is cut short");
                Ok(false)
            }
            stepped => stepped,
        };
        self.cut = false;
        self.again(began, stepped)
    }

    fn end(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let began = self.input.position();
        let ended = self.close(sink);
        self.again(began, ended)
    }

    fn take_notes(&mut self) -> Notes {
        std::mem::take(&mut self.notes)
    }

    fn landmarks(&self) -> Option<Landmarks> {
        let first_unit = self.first_cluster.filter(|_| self.started)?;
        let cues = self
            .seeks
            .iter()
            .find(|(id, _)| *id == ids::CUES)
            .map(|(_, position)| *position);
        Some(Landmarks {
            first_unit,
            stride: 0,
            segment: self.segment_start.unwrap_or(0),
            cues,
            scale: self.scale,
            webm: self.webm,
        })
    }

    /// Goes on from the cluster whose header starts at `offset`.
    fn jump(&mut self, offset: u64) -> Result<bool, MediaError> {
        if !self.started || !self.input.can_seek() {
            return Ok(false);
        }
        self.input.seek_to(offset)?;
        self.cluster_time = 0;
        Ok(true)
    }
}

impl MatroskaReader<'_, '_> {
    /// `result`, with the input put back at `began` when it is a wait
    /// for bytes.
    fn again<T>(&mut self, began: u64, result: Result<T, MediaError>) -> Result<T, MediaError> {
        if let Err(error) = &result
            && awaits(error)
            && self.input.can_seek()
        {
            self.input.seek_to(began)?;
        }
        result
    }

    fn element(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError> {
        let Some((id, size, position)) = self.next_header()? else {
            return Ok(false);
        };
        match id {
            ids::EBML => {
                let body = self.hold(size, EBML_HELD)?;
                self.document_type(&body);
                // A second header starts another file appended to
                // the first: its segment is read as more of the same.
                if self.segment_start.is_none() {
                    self.segment_start = Some(0);
                }
            }
            ids::SEGMENT => {
                if !self.started {
                    self.segment_start = Some(self.input.position());
                }
            }
            ids::CLUSTER => {
                if self.segment_start.is_none() {
                    return Err(MediaError::malformed(
                        "not a Matroska or WebM file: a cluster comes before the EBML header",
                    ));
                }
                if !self.started {
                    self.begin(sink)?;
                    self.first_cluster = Some(position);
                }
                self.cluster_time = 0;
                sink.unit(position);
            }
            ids::TIMESTAMP if size <= 8 => {
                let body = self.hold(size, 8)?;
                self.cluster_time = ebml::uint(&body);
            }
            ids::SIMPLE_BLOCK | ids::BLOCK_GROUP => {
                if size == UNKNOWN || size > MAX_PACKET_BYTES {
                    return Err(MediaError::malformed(
                        "a block declares a size too large to hold",
                    ));
                }
                let mut block = std::mem::take(&mut self.block);
                let at = self.input.position();
                let read = match self.input.read_into(&mut block, size as usize) {
                    Ok(read) => read,
                    Err(error) => {
                        self.block = block;
                        return Err(error.into());
                    }
                };
                if (read as u64) < size {
                    self.notes
                        .warn("the file ends inside a block: it is cut short");
                    self.block = block;
                    return Ok(false);
                }
                let result = if id == ids::SIMPLE_BLOCK {
                    let notes = BlockNotes {
                        keyframe: None,
                        duration: None,
                        discard: 0,
                        addition: None,
                    };
                    self.frames(&block, at, &notes, sink)
                } else {
                    self.group(&block, at, sink)
                };
                self.block = block;
                result?;
            }
            ids::INFO | ids::TRACKS | ids::TAGS | ids::CHAPTERS | ids::SEEK_HEAD => {
                if self.parsed.contains(&position) {
                    self.pass(size)?;
                    return Ok(true);
                }
                if self.started && id != ids::SEEK_HEAD {
                    self.late(id);
                    self.pass(size)?;
                    return Ok(true);
                }
                let body = self.hold(size, EBML_HELD)?;
                self.level_one(id, &body, position)?;
            }
            ids::ATTACHMENTS => {
                if self.parsed.contains(&position) {
                    self.pass(size)?;
                    return Ok(true);
                }
                if self.started {
                    self.late(id);
                    self.pass(size)?;
                    return Ok(true);
                }
                let body = self.hold(size, MAX_ATTACHMENT_BYTES)?;
                self.level_one(id, &body, position)?;
            }
            // The index of key frames, positions, checksums, padding
            // and anything newer than this reader.
            _ => self.pass(size)?,
        }
        Ok(true)
    }

    fn close(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        if !self.started {
            self.begin(sink)?;
        }
        sink.finish()?;
        Ok(())
    }
}

/// What a block says of its frames beside the bytes.
struct BlockNotes<'b> {
    /// From a SimpleBlock's flag or a BlockGroup's lack of references;
    /// `None` reads the flag.
    keyframe: Option<bool>,
    /// Ticks the block lasts.
    duration: Option<u64>,
    /// Nanoseconds to drop from the end of what it decodes to.
    discard: i64,
    /// What stands beside a WebVTT cue's block.
    addition: Option<&'b [u8]>,
}

impl MatroskaReader<'_, '_> {
    /// The next element's id, size and where its header starts; `None`
    /// at the end of the file.
    fn next_header(&mut self) -> Result<Option<(u32, u64, u64)>, MediaError> {
        let position = self.input.position();
        let head = self.input.peek(ebml::MAX_HEADER_BYTES)?;
        if head.is_empty() {
            return Ok(None);
        }
        let parsed = ebml::read_id(head).and_then(|(id, id_length)| {
            let (size, size_length) = ebml::read_size(head.get(id_length..)?)?;
            Some((id, size, id_length + size_length))
        });
        match parsed {
            Some((id, size, length)) => {
                self.input.consume(length);
                Ok(Some((id, size, position)))
            }
            None if head.len() < ebml::MAX_HEADER_BYTES && ebml::read_id(head).is_some() => {
                // The file ends inside a header.
                self.notes
                    .warn("the file ends inside an element: it is cut short");
                let rest = head.len();
                self.input.consume(rest);
                Ok(None)
            }
            None => self.resync(),
        }
    }

    /// Passes damaged bytes up to the next Cluster.
    fn resync(&mut self) -> Result<Option<(u32, u64, u64)>, MediaError> {
        if self.segment_start.is_none() {
            return Err(MediaError::malformed(
                "not a Matroska or WebM file: it does not start with an EBML header",
            ));
        }
        self.notes
            .warn("the file is damaged: bytes are passed over up to the next cluster");
        let cluster = ids::CLUSTER.to_be_bytes();
        let mut passed = 0u64;
        loop {
            let position = self.input.position();
            let window = self.input.peek(1 << 16)?;
            if window.len() < ebml::MAX_HEADER_BYTES {
                let rest = window.len();
                self.input.consume(rest);
                return Ok(None);
            }
            let found = window
                .windows(4)
                .take(window.len() - ebml::MAX_HEADER_BYTES + 1)
                .position(|bytes| bytes == cluster);
            let Some(offset) = found else {
                let advance = window.len() - ebml::MAX_HEADER_BYTES + 1;
                self.input.consume(advance);
                passed += advance as u64;
                if passed > RESYNC_BYTES {
                    return Err(MediaError::malformed(
                        "the file is damaged: no cluster follows the damage",
                    ));
                }
                continue;
            };
            let Some((size, size_length)) = ebml::read_size(&window[offset + 4..]) else {
                self.input.consume(offset + 1);
                passed += offset as u64 + 1;
                continue;
            };
            self.input.consume(offset + 4 + size_length);
            return Ok(Some((ids::CLUSTER, size, position + offset as u64)));
        }
    }

    /// Reads an element's body whole, refusing one larger than `most`.
    fn hold(&mut self, size: u64, most: u64) -> Result<Vec<u8>, MediaError> {
        if size == UNKNOWN {
            return Err(MediaError::malformed(
                "an element other than the Segment and its Clusters does not state its size",
            ));
        }
        if size > most {
            return Err(MediaError::malformed(
                "an element declares a size too large to hold",
            ));
        }
        let mut body = Vec::new();
        let read = self.input.read_into(&mut body, size as usize)?;
        if (read as u64) < size {
            self.cut = true;
            return Err(MediaError::malformed("the file ends inside an element"));
        }
        Ok(body)
    }

    fn pass(&mut self, size: u64) -> Result<(), MediaError> {
        if size == UNKNOWN {
            return Err(MediaError::malformed(
                "an element other than the Segment and its Clusters does not state its size",
            ));
        }
        self.input.skip(size)?;
        Ok(())
    }

    fn document_type(&mut self, body: &[u8]) {
        for (id, value) in Elements::new(body) {
            if id == ids::DOC_TYPE {
                let name = ebml::text(value);
                self.webm = name == "webm";
                if name != "matroska" && name != "webm" {
                    self.notes.warn(format!(
                        "the file's document type is `{name}`, neither matroska nor webm: it is read as Matroska"
                    ));
                }
            }
        }
    }

    /// A held element met after the first packet went out.
    fn late(&mut self, id: u32) {
        let what = match id {
            ids::TAGS => "tags",
            ids::CHAPTERS => "chapters",
            ids::ATTACHMENTS => "attachments",
            ids::TRACKS => "a second set of track descriptions",
            _ => return,
        };
        self.notes.lose(format!(
            "{what} stored after the streams are dropped when the input cannot be rewound"
        ));
    }

    fn level_one(&mut self, id: u32, body: &[u8], position: u64) -> Result<(), MediaError> {
        self.parsed.push(position);
        match id {
            ids::SEEK_HEAD => self.seek_head(body),
            ids::INFO => self.info(body),
            ids::TRACKS => self.track_entries(body)?,
            ids::TAGS => self.tags(body),
            ids::CHAPTERS => {
                let mut depth = Depth::default();
                self.chapters(body, &mut depth);
            }
            ids::ATTACHMENTS => self.attachments(body),
            _ => {}
        }
        Ok(())
    }

    fn seek_head(&mut self, body: &[u8]) {
        let base = self.segment_start.unwrap_or(0);
        for (id, seek) in Elements::new(body) {
            if id != ids::SEEK || self.seeks.len() >= MAX_ENTRIES {
                continue;
            }
            let mut target = None;
            let mut offset = None;
            for (field, value) in Elements::new(seek) {
                match field {
                    ids::SEEK_ID => target = ebml::read_id(value).map(|(id, _)| id),
                    ids::SEEK_POSITION => offset = Some(ebml::uint(value)),
                    _ => {}
                }
            }
            if let (Some(target), Some(offset)) = (target, offset) {
                self.seeks.push((target, base.saturating_add(offset)));
            }
        }
    }

    fn info(&mut self, body: &[u8]) {
        for (id, value) in Elements::new(body) {
            match id {
                ids::TIMESTAMP_SCALE => {
                    let scale = ebml::uint(value);
                    // A tick of zero, or of more than a minute, is damage.
                    if (1..=60_000_000_000).contains(&scale) {
                        self.scale = scale;
                    }
                }
                ids::DURATION => self.duration = Some(ebml::float(value)),
                ids::TITLE => self.title = Some(ebml::text(value)),
                ids::DATE_UTC if value.len() == 8 => {
                    let seconds = ebml::int(value).div_euclid(1_000_000_000);
                    self.header.created = Some(seconds + EPOCH);
                }
                _ => {}
            }
        }
    }

    fn track_entries(&mut self, body: &[u8]) -> Result<(), MediaError> {
        for (id, entry) in Elements::new(body) {
            if id != ids::TRACK_ENTRY {
                continue;
            }
            if self.tracks.len() >= MAX_TRACKS {
                return Err(MediaError::malformed("the file declares too many tracks"));
            }
            self.track_entry(entry);
        }
        Ok(())
    }

    fn track_entry(&mut self, entry: &[u8]) {
        let mut number = 0u64;
        let mut uid = 0u64;
        let mut kind = Kind::Other;
        let mut codec_id = String::new();
        let mut track = Track::new(0, Kind::Other, Codec::Other(String::new()), 1_000_000_000);
        let mut language = None;
        let mut language_tag = None;
        let mut packing = Packing::Plain;
        let mut unreadable = None;
        for (id, value) in Elements::new(entry) {
            match id {
                ids::TRACK_NUMBER => number = ebml::uint(value),
                ids::TRACK_UID => uid = ebml::uint(value),
                ids::TRACK_TYPE => {
                    kind = match ebml::uint(value) {
                        1 => Kind::Video,
                        2 => Kind::Audio,
                        0x11 => Kind::Subtitle,
                        _ => Kind::Other,
                    }
                }
                ids::FLAG_DEFAULT => track.default = ebml::uint(value) != 0,
                ids::FLAG_FORCED => track.forced = ebml::uint(value) != 0,
                ids::DEFAULT_DURATION => {
                    let duration = ebml::uint(value);
                    track.default_duration = (duration > 0).then_some(duration);
                }
                ids::NAME => track.name = ebml::text(value),
                ids::LANGUAGE => language = Some(ebml::text(value)),
                ids::LANGUAGE_BCP47 => language_tag = Some(ebml::text(value)),
                ids::CODEC_ID => codec_id = ebml::text(value),
                ids::CODEC_PRIVATE => {
                    if value.len() as u64 <= MAX_PRIVATE_BYTES {
                        track.private = value.to_vec();
                    }
                }
                ids::CODEC_DELAY => track.codec_delay = ebml::uint(value),
                ids::SEEK_PRE_ROLL => track.seek_preroll = ebml::uint(value),
                ids::VIDEO => track.video = Some(video(value)),
                ids::AUDIO => track.audio = Some(audio(value)),
                ids::BLOCK_ADDITION_MAPPING => {
                    let dolby = Elements::new(value).any(|(field, kind)| {
                        field == ids::BLOCK_ADD_ID_TYPE && DOLBY.contains(&ebml::uint(kind))
                    });
                    if dolby {
                        self.notes.lose(bridge::DOLBY_LEFT_OUT);
                    }
                }
                ids::CONTENT_ENCODINGS => match content_encoding(value) {
                    Ok(found) => packing = found,
                    Err(reason) => unreadable = Some(reason),
                },
                _ => {}
            }
        }
        track.id = number.min(u64::from(u32::MAX)) as u32;
        track.kind = kind;
        track.codec = Codec::from_matroska(&codec_id);
        // A track that does not name its language is in English, the
        // specification says.
        track.language = language_tag
            .or(language)
            .unwrap_or_else(|| "eng".to_string());
        if track.kind == Kind::Audio && track.audio.is_none() {
            track.audio = Some(audio(&[]));
        }
        if let Some(reason) = unreadable {
            self.notes
                .lose(format!("{} is dropped: {reason}", track.describe()));
            return;
        }
        if number == 0 || self.tracks.iter().any(|state| state.number == number) {
            self.notes
                .warn("a track description repeats a track number: it is ignored");
            return;
        }
        let rate = track
            .audio
            .map(|audio| audio.sample_rate as u64)
            .unwrap_or(0);
        let counting = match &track.codec {
            Codec::Opus => Some((Counting::Opus, 48_000)),
            Codec::Flac if rate > 0 => Some((Counting::Flac, rate)),
            Codec::Vorbis if rate > 0 => xiph::split_headers(&track.private)
                .and_then(|headers| VorbisModes::parse(headers.first()?, headers.get(2)?))
                .map(|modes| (Counting::Vorbis(modes), rate)),
            _ => None,
        };
        self.tracks.push(TrackState {
            number,
            uid,
            output: self.header.tracks.len(),
            delay: track.codec_delay.min(i64::MAX as u64) as i64,
            default_duration: track.default_duration,
            packing,
            counting,
            beside: codec_id == "S_TEXT/WEBVTT",
        });
        self.header.tracks.push(track);
    }

    fn tags(&mut self, body: &[u8]) {
        for (id, tag) in Elements::new(body) {
            if id != ids::TAG {
                continue;
            }
            let mut track_uids = Vec::new();
            let mut elsewhere = false;
            for (field, value) in Elements::new(tag) {
                if field != ids::TARGETS {
                    continue;
                }
                for (target, target_value) in Elements::new(value) {
                    let aimed = ebml::uint(target_value) != 0;
                    match target {
                        ids::TAG_TRACK_UID if aimed => track_uids.push(ebml::uint(target_value)),
                        ids::TAG_CHAPTER_UID | ids::TAG_ATTACHMENT_UID | ids::TAG_EDITION_UID
                            if aimed =>
                        {
                            elsewhere = true
                        }
                        _ => {}
                    }
                }
            }
            if elsewhere {
                self.notes
                    .lose("tags of single chapters and attachments are dropped");
                continue;
            }
            let mut fields = Vec::new();
            let mut depth = Depth::default();
            self.simple_tags(tag, &mut fields, &mut depth);
            if track_uids.is_empty() {
                for (key, value) in fields {
                    self.header.metadata.add(key, value);
                }
                continue;
            }
            for uid in track_uids {
                let output = self
                    .tracks
                    .iter()
                    .find(|state| state.uid == uid)
                    .map(|state| state.output);
                let Some(track) = output.and_then(|output| self.header.tracks.get_mut(output))
                else {
                    continue;
                };
                for (key, value) in &fields {
                    if STATISTICS.contains(&key.name()) {
                        continue;
                    }
                    track.tags.push(Tag {
                        key: key.clone(),
                        value: value.clone(),
                    });
                }
            }
        }
    }

    /// The name and text of each SimpleTag under `body`, nested ones
    /// after their parent.
    fn simple_tags(&mut self, body: &[u8], fields: &mut Vec<(TagKey, String)>, depth: &mut Depth) {
        if ebml::enter(depth).is_err() {
            self.notes
                .warn("tags are nested too deep: the deepest are dropped");
            return;
        }
        for (id, simple) in Elements::new(body) {
            if id != ids::SIMPLE_TAG || fields.len() >= MAX_ENTRIES {
                continue;
            }
            let mut name = None;
            let mut value = None;
            let mut binary = false;
            for (field, field_value) in Elements::new(simple) {
                match field {
                    ids::TAG_NAME => name = Some(ebml::text(field_value)),
                    ids::TAG_STRING => value = Some(ebml::text(field_value)),
                    ids::TAG_BINARY => binary = true,
                    _ => {}
                }
            }
            if binary {
                self.notes
                    .lose("tags that hold bytes and not text are dropped");
            }
            if let (Some(name), Some(value)) = (name, value) {
                let neutral = super::TAG_NAMES
                    .iter()
                    .find(|(matroska, _)| name.eq_ignore_ascii_case(matroska))
                    .map(|(_, neutral)| *neutral)
                    .unwrap_or(&name);
                fields.push((TagKey::from_name(neutral), value));
            }
            self.simple_tags(simple, fields, depth);
        }
        depth.leave();
    }

    fn chapters(&mut self, body: &[u8], depth: &mut Depth) {
        if ebml::enter(depth).is_err() {
            self.notes
                .warn("chapters are nested too deep: the deepest are dropped");
            return;
        }
        for (id, value) in Elements::new(body) {
            match id {
                ids::EDITION_ENTRY => self.chapters(value, depth),
                ids::CHAPTER_ATOM => {
                    let mut chapter = Chapter::default();
                    for (field, field_value) in Elements::new(value) {
                        match field {
                            ids::CHAPTER_TIME_START => chapter.start = ebml::uint(field_value),
                            ids::CHAPTER_TIME_END => chapter.end = Some(ebml::uint(field_value)),
                            ids::CHAPTER_DISPLAY if chapter.title.is_empty() => {
                                for (part, part_value) in Elements::new(field_value) {
                                    match part {
                                        ids::CHAP_STRING => chapter.title = ebml::text(part_value),
                                        ids::CHAP_LANGUAGE => {
                                            chapter.language = ebml::text(part_value)
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if self.header.chapters.len() < MAX_ENTRIES {
                        self.header.chapters.push(chapter);
                    }
                    // Chapters within a chapter follow it, flattened.
                    self.chapters(value, depth);
                }
                _ => {}
            }
        }
        depth.leave();
    }

    fn attachments(&mut self, body: &[u8]) {
        for (id, file) in Elements::new(body) {
            if id != ids::ATTACHED_FILE || self.header.attachments.len() >= MAX_ENTRIES {
                continue;
            }
            let mut attachment = Attachment::default();
            for (field, value) in Elements::new(file) {
                match field {
                    ids::FILE_NAME => attachment.name = ebml::text(value),
                    ids::FILE_MIME_TYPE => attachment.mime = ebml::text(value),
                    ids::FILE_DESCRIPTION => attachment.description = ebml::text(value),
                    ids::FILE_DATA => attachment.data = value.to_vec(),
                    _ => {}
                }
            }
            self.header.attachments.push(attachment);
        }
    }

    /// The first cluster is here: gathers what the file keeps after its
    /// clusters, when it can be reached, and starts the sink.
    fn begin(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        if self.input.can_seek() {
            let here = self.input.position();
            let length = self.input.length().unwrap_or(u64::MAX);
            let wanted = self.seeks.clone();
            for (id, position) in wanted {
                let held = matches!(
                    id,
                    ids::INFO | ids::TRACKS | ids::TAGS | ids::CHAPTERS | ids::ATTACHMENTS
                );
                if !held || position >= length || self.parsed.contains(&position) {
                    continue;
                }
                self.input.seek_to(position)?;
                let (found, size) = match self.next_header() {
                    Ok(Some((found, size, _))) => (found, size),
                    // Not a refusal: the bytes there have not come yet.
                    Err(error) if awaits(&error) => return Err(error),
                    _ => continue,
                };
                if found != id {
                    self.notes
                        .warn("the file's seek index points at something else: it is ignored");
                    continue;
                }
                let most = if id == ids::ATTACHMENTS {
                    MAX_ATTACHMENT_BYTES
                } else {
                    EBML_HELD
                };
                if size != UNKNOWN && self.input.position().saturating_add(size) > length {
                    // The file was cut short inside what it keeps after
                    // its clusters: the packets before are still read.
                    self.notes.warn(
                        "an element the file keeps after its clusters is cut short: it is left out",
                    );
                    continue;
                }
                let body = self.hold(size, most)?;
                self.level_one(id, &body, position)?;
            }
            self.input.seek_to(here)?;
        }
        if self.header.tracks.is_empty() {
            // The tracks it did describe could not be read: say why.
            if let Some(reason) = self.notes.losses.first() {
                return Err(MediaError::unsupported(format!(
                    "none of the file's tracks can be read: {reason}"
                )));
            }
            return Err(MediaError::malformed(
                "the file describes no tracks before its first cluster",
            ));
        }
        if let Some(title) = self.title.take() {
            self.header.metadata.add_if_absent(TagKey::Title, title);
        }
        if let Some(ticks) = self.duration
            && ticks.is_finite()
            && ticks > 0.0
        {
            let nanoseconds = ticks * self.scale as f64;
            if nanoseconds < 9.0e18 {
                self.header.duration = Some(nanoseconds as u64);
            }
        }
        self.started = true;
        sink.start(&self.header)?;
        Ok(())
    }

    /// `group` is a BlockGroup's body, which lies at `at` in the file.
    fn group(&mut self, group: &[u8], at: u64, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let mut block = None;
        let mut additions = None;
        let mut notes = BlockNotes {
            keyframe: Some(true),
            duration: None,
            discard: 0,
            addition: None,
        };
        for (id, value) in Elements::new(group) {
            match id {
                ids::BLOCK => block = Some(value),
                ids::BLOCK_DURATION => notes.duration = Some(ebml::uint(value)),
                ids::REFERENCE_BLOCK => notes.keyframe = Some(false),
                ids::DISCARD_PADDING => notes.discard = ebml::int(value),
                ids::BLOCK_ADDITIONS => additions = Some(value),
                _ => {}
            }
        }
        if let Some(additions) = additions {
            let number = block.and_then(ebml::read_size).map(|(number, _)| number);
            let beside = self
                .tracks
                .iter()
                .any(|state| state.beside && Some(state.number) == number);
            if beside {
                notes.addition = Elements::new(additions)
                    .filter(|(id, _)| *id == ids::BLOCK_MORE)
                    .flat_map(|(_, more)| Elements::new(more))
                    .find(|(id, _)| *id == ids::BLOCK_ADDITIONAL)
                    .map(|(_, addition)| addition);
            } else {
                self.notes.lose(
                    "data added to blocks (an alpha channel, HDR10+ or other side data) is dropped",
                );
            }
        }
        match block {
            Some(block) => {
                // Where the Block's body starts inside the group's.
                let inside = (block.as_ptr() as usize).saturating_sub(group.as_ptr() as usize);
                self.frames(block, at + inside as u64, &notes, sink)
            }
            None => Ok(()),
        }
    }

    /// Hands the frames of one block to the sink.
    /// `block` is a block's body, which lies at `at` in the file.
    fn frames(
        &mut self,
        block: &[u8],
        at: u64,
        notes: &BlockNotes<'_>,
        sink: &mut dyn MediaSink,
    ) -> Result<(), MediaError> {
        let damaged = "a block is damaged: it is passed over";
        let Some((number, number_length)) = ebml::read_size(block) else {
            self.notes.warn(damaged);
            return Ok(());
        };
        let Some(fixed) = block.get(number_length..number_length + 3) else {
            self.notes.warn(damaged);
            return Ok(());
        };
        let relative = i64::from(i16::from_be_bytes([fixed[0], fixed[1]]));
        let flags = fixed[2];
        let payload = &block[number_length + 3..];
        let Some(state) = self.tracks.iter_mut().find(|state| state.number == number) else {
            // A track that was dropped, or never described.
            return Ok(());
        };
        let output = state.output;
        let default_duration = state.default_duration;
        let ticks = (self.cluster_time.min(i64::MAX as u64) as i64).saturating_add(relative);
        let scale = self.scale as i64;
        let time = ticks.saturating_mul(scale).saturating_sub(state.delay);
        let keyframe = notes.keyframe.unwrap_or(flags & 0x80 != 0);
        let lacing = (flags >> 1) & 3;
        let mut laces = std::mem::take(&mut self.laces);
        laces.clear();
        let frames_start = if lacing == 0 {
            laces.push(payload.len());
            Some(0)
        } else {
            lace_sizes(lacing, payload, &mut laces)
        };
        let payload_at = at + (number_length + 3) as u64;
        let Some(mut at) = frames_start else {
            self.laces = laces;
            self.notes.warn(damaged);
            return Ok(());
        };
        let count = laces.len() as u64;
        let block_duration = notes.duration.map(|ticks| ticks.saturating_mul(self.scale));
        let frame_duration = match (default_duration, block_duration) {
            (Some(each), _) if count > 1 => Some(each),
            (_, Some(whole)) => Some(whole / count.max(1)),
            (each, None) => each,
        };
        let packing = state.packing.clone();
        let beside = state.beside;
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut result = Ok(());
        let mut pts = time;
        for (index, size) in laces.iter().enumerate() {
            let Some(frame) = payload.get(at..at + size) else {
                self.notes.warn(damaged);
                break;
            };
            // A frame stored plainly is a run of the file; one that is
            // unpacked here is not.
            let origin = (packing == Packing::Plain && !beside).then_some(payload_at + at as u64);
            at += size;
            let data = match &packing {
                Packing::Plain => frame,
                Packing::Stripped(lead) => {
                    scratch.clear();
                    scratch.extend_from_slice(lead);
                    scratch.extend_from_slice(frame);
                    &scratch[..]
                }
                Packing::Zlib => {
                    scratch.clear();
                    let deflated = frame.get(2..).unwrap_or(&[]);
                    let limit = INFLATED_BYTES;
                    if crate::io::deflate::inflate(deflated, &mut scratch, limit).is_err() {
                        self.notes
                            .warn("a compressed frame does not inflate: it is passed over");
                        continue;
                    }
                    &scratch[..]
                }
            };
            let joined;
            let data = if beside {
                joined = webvtt_packet(notes.addition, data);
                &joined
            } else {
                data
            };
            // Every packet of a counted codec is counted, in order: a
            // Vorbis packet's length depends on the one before it.
            let counted = state.counting.as_mut().map(|(counting, rate)| {
                let samples = match counting {
                    Counting::Opus => codecs::opus_samples(data),
                    Counting::Vorbis(modes) => modes.samples(data),
                    Counting::Flac => codecs::flac_samples(data),
                };
                rescale(i64::from(samples), 1_000_000_000, *rate) as u64
            });
            // What the packet decodes to, where it can be counted: a
            // block's own duration leaves out what is discarded.
            let duration = counted.filter(|counted| *counted > 0).or(frame_duration);
            let is_last = index + 1 == laces.len();
            let discard = if is_last {
                notes.discard.max(0) as u64
            } else {
                0
            };
            let packet = Packet {
                track: output,
                pts,
                dts: None,
                duration,
                keyframe,
                discard_end: discard,
                data,
                origin,
            };
            if let Err(error) = sink.packet(&packet) {
                result = Err(MediaError::from(error));
                break;
            }
            pts = pts.saturating_add(duration.unwrap_or(0).min(i64::MAX as u64) as i64);
        }
        self.scratch = scratch;
        self.laces = laces;
        result
    }
}

/// The stream model's packet of a WebVTT cue: its identifier, its
/// settings and its text, a line end between them. `addition` is what
/// Matroska keeps beside the block: settings, identifier, comments.
fn webvtt_packet(addition: Option<&[u8]>, text: &[u8]) -> Vec<u8> {
    let mut lines = addition
        .unwrap_or_default()
        .split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let settings = lines.next().unwrap_or_default();
    let id = lines.next().unwrap_or_default();
    [id, b"\n", settings, b"\n", text].concat()
}

/// The sizes of a laced block's frames into `sizes`; where the frames
/// start in `payload`. `None` when the lacing does not fit the block.
fn lace_sizes(lacing: u8, payload: &[u8], sizes: &mut Vec<usize>) -> Option<usize> {
    let count = usize::from(*payload.first()?) + 1;
    let mut at = 1usize;
    let mut total = 0usize;
    match lacing {
        // Xiph: each size is a run of 255s and a last byte.
        1 => {
            for _ in 1..count {
                let mut size = 0usize;
                loop {
                    let byte = *payload.get(at)?;
                    at += 1;
                    size += usize::from(byte);
                    if byte != 255 {
                        break;
                    }
                }
                total = total.checked_add(size)?;
                sizes.push(size);
            }
        }
        // EBML: the first size, then each as a signed difference.
        3 => {
            let mut size = 0i64;
            for index in 1..count {
                let (value, length) = ebml::read_size(payload.get(at..)?)?;
                if value == UNKNOWN {
                    return None;
                }
                at += length;
                if index == 1 {
                    size = value as i64;
                } else {
                    let bias = (1i64 << (7 * length - 1)) - 1;
                    size = size.checked_add(value as i64 - bias)?;
                }
                let size_now = usize::try_from(size).ok()?;
                total = total.checked_add(size_now)?;
                sizes.push(size_now);
            }
        }
        // Fixed: the frames share the block equally.
        _ => {
            let rest = payload.len() - at;
            if rest % count != 0 {
                return None;
            }
            for _ in 0..count {
                sizes.push(rest / count);
            }
            return Some(at);
        }
    }
    let last = payload.len().checked_sub(at)?.checked_sub(total)?;
    sizes.push(last);
    Some(at)
}

fn video(body: &[u8]) -> Video {
    let mut video = Video::default();
    let mut display = (0u64, 0u64);
    let mut unit = 0;
    for (id, value) in Elements::new(body) {
        match id {
            ids::PIXEL_WIDTH => video.width = ebml::uint(value).min(u64::from(u32::MAX)) as u32,
            ids::PIXEL_HEIGHT => video.height = ebml::uint(value).min(u64::from(u32::MAX)) as u32,
            ids::DISPLAY_WIDTH => display.0 = ebml::uint(value),
            ids::DISPLAY_HEIGHT => display.1 = ebml::uint(value),
            ids::DISPLAY_UNIT => unit = ebml::uint(value),
            ids::COLOUR => {
                let mut colour = Colour::default();
                let mut light = (None, None);
                for (field, field_value) in Elements::new(value) {
                    let number = ebml::uint(field_value);
                    let code = number.min(255) as u8;
                    let level = Some(number.min(u64::from(u16::MAX)) as u16);
                    match field {
                        ids::MATRIX_COEFFICIENTS => colour.matrix = code,
                        ids::TRANSFER_CHARACTERISTICS => colour.transfer = code,
                        ids::PRIMARIES => colour.primaries = code,
                        ids::RANGE => colour.range = code,
                        ids::MAX_CLL => light.0 = level,
                        ids::MAX_FALL => light.1 = level,
                        ids::MASTERING_METADATA => video.mastering = mastering(field_value),
                        _ => {}
                    }
                }
                video.colour = Some(colour).filter(Colour::states);
                video.light = (light != (None, None)).then_some(Light {
                    max_cll: light.0.unwrap_or(0),
                    max_fall: light.1.unwrap_or(0),
                });
            }
            ids::PROJECTION => video.rotation = rotation(value),
            _ => {}
        }
    }
    let differs = (display.0, display.1) != (u64::from(video.width), u64::from(video.height));
    let fits = display.0 <= u64::from(u32::MAX) && display.1 <= u64::from(u32::MAX);
    if unit == 0 && display.0 > 0 && display.1 > 0 && differs && fits {
        video.display_width = display.0 as u32;
        video.display_height = display.1 as u32;
    }
    video
}

/// The mastering display a MasteringMetadata element describes; zero
/// ("not known", as in the boxes of an MP4) for each number it leaves
/// out, and `None` when it gives none or one that cannot be.
fn mastering(body: &[u8]) -> Option<Mastering> {
    let mut values = [0f64; 10];
    let mut any = false;
    for (id, value) in Elements::new(body) {
        if !(ids::PRIMARY_R_X..=ids::LUMINANCE_MIN).contains(&id) {
            continue;
        }
        if let Some(place) = values.get_mut((id - ids::PRIMARY_R_X) as usize) {
            *place = ebml::float(value);
            any = true;
        }
    }
    Mastering::from_values(values).filter(|_| any)
}

/// The quarter turns clockwise a flat picture's Projection asks for (its
/// roll, which counts the other way); 0 for any other pose or projection.
fn rotation(body: &[u8]) -> u16 {
    let mut kind = 0;
    let mut roll = 0.0;
    let mut turned = false;
    for (id, value) in Elements::new(body) {
        match id {
            ids::PROJECTION_TYPE => kind = ebml::uint(value),
            ids::PROJECTION_POSE_ROLL => roll = ebml::float(value),
            ids::PROJECTION_POSE_YAW | ids::PROJECTION_POSE_PITCH => {
                turned |= ebml::float(value) != 0.0;
            }
            _ => {}
        }
    }
    if kind != 0 || turned {
        return 0;
    }
    match roll {
        -90.0 | 270.0 => 90,
        180.0 | -180.0 => 180,
        90.0 | -270.0 => 270,
        _ => 0,
    }
}

fn audio(body: &[u8]) -> Audio {
    // What the specification gives a track that states neither.
    let mut audio = Audio {
        sample_rate: 8000.0,
        channels: 1,
        bit_depth: 0,
    };
    for (id, value) in Elements::new(body) {
        match id {
            ids::SAMPLING_FREQUENCY => {
                let rate = ebml::float(value);
                if rate.is_finite() && rate > 0.0 {
                    audio.sample_rate = rate;
                }
            }
            ids::CHANNELS => audio.channels = ebml::uint(value).min(u64::from(u16::MAX)) as u16,
            ids::BIT_DEPTH => audio.bit_depth = ebml::uint(value).min(u64::from(u16::MAX)) as u16,
            _ => {}
        }
    }
    audio
}

/// How a track's frames are packed, or why they cannot be read.
fn content_encoding(body: &[u8]) -> Result<Packing, &'static str> {
    let mut packing = Packing::Plain;
    let mut encodings = 0;
    for (id, encoding) in Elements::new(body) {
        if id != ids::CONTENT_ENCODING {
            continue;
        }
        encodings += 1;
        if encodings > 1 {
            return Err("its frames are encoded more than once");
        }
        let mut scope = 1;
        for (field, value) in Elements::new(encoding) {
            match field {
                ids::CONTENT_ENCODING_SCOPE => scope = ebml::uint(value),
                ids::CONTENT_ENCRYPTION => return Err("it is encrypted"),
                ids::CONTENT_COMPRESSION => {
                    let mut algorithm = 0;
                    let mut settings: &[u8] = &[];
                    for (part, part_value) in Elements::new(value) {
                        match part {
                            ids::CONTENT_COMP_ALGO => algorithm = ebml::uint(part_value),
                            ids::CONTENT_COMP_SETTINGS => settings = part_value,
                            _ => {}
                        }
                    }
                    packing = match algorithm {
                        0 => Packing::Zlib,
                        3 => Packing::Stripped(settings.to_vec()),
                        _ => return Err("its frames are compressed with bzip2 or LZO"),
                    };
                }
                _ => {}
            }
        }
        if scope & 1 == 0 {
            // Only the codec's configuration is encoded; frames are not.
            return Err("its codec configuration is compressed");
        }
    }
    Ok(packing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lacing_sizes() {
        let mut sizes = Vec::new();
        // Xiph: three frames of 300, 2 and the rest.
        let mut payload = vec![2u8, 255, 45, 2];
        payload.resize(4 + 300 + 2 + 7, 0);
        assert_eq!(lace_sizes(1, &payload, &mut sizes), Some(4));
        assert_eq!(sizes, [300, 2, 7]);
        // EBML: 800, then -300 (0x5ED3 in two bytes), then the rest.
        sizes.clear();
        let mut payload = vec![2u8, 0x43, 0x20, 0x5E, 0xD3];
        payload.resize(5 + 800 + 500 + 9, 0);
        assert_eq!(lace_sizes(3, &payload, &mut sizes), Some(5));
        assert_eq!(sizes, [800, 500, 9]);
        // Fixed: four equal frames.
        sizes.clear();
        let payload = vec![3u8, 1, 1, 2, 2, 3, 3, 4, 4];
        assert_eq!(lace_sizes(2, &payload, &mut sizes), Some(1));
        assert_eq!(sizes, [2, 2, 2, 2]);
        // Sizes past the block.
        sizes.clear();
        assert_eq!(lace_sizes(1, &[1, 200, 0, 0], &mut sizes), None);
        sizes.clear();
        assert_eq!(lace_sizes(2, &[2, 0, 0], &mut sizes), None);
        sizes.clear();
        assert_eq!(lace_sizes(3, &[1, 0x40, 0x05, 1], &mut sizes), None);
    }
}
