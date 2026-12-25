//! Media in the browser without holding the media: a file too large for
//! the module's memory is never brought into it.
//!
//! A stream copy is *planned* here and carried out by the host. The host
//! says how long the file is and feeds the ranges asked for (the file's
//! index: some kilobytes to some megabytes); the plan that comes back is
//! the new file as a list of pieces, each either bytes made here or a
//! range of the source, which a browser copies without reading it (a
//! `Blob` of `File` slices).
//!
//! The push muxer takes encoded chunks as an encoder emits them and, for
//! the layouts that write the media in arrival order, only their sizes
//! and times: the host writes the chunk's bytes itself, straight to
//! where the file is going, and the module keeps the index. It writes
//! MP4, MOV and M4A (`Mp4Writer`) and WebM and Matroska (`PushMuxer`,
//! which takes the chunks' bytes: they go into clusters with a header
//! each), from tracks described once, by `media::webcodecs`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use sublime::audio::metadata::sniff_mime;
use sublime::audio::{Metadata, Picture, TagKey};
use sublime::converters::container;
use sublime::converters::media::Container;
use sublime::converters::sliced::{Failed, Outcome, Progress, Settings, Sliced};
use sublime::format::Format;
use sublime::io::isobmff::boxes::BoxWriter;
use sublime::io::isobmff::chapters;
use sublime::io::isobmff::demux;
use sublime::io::isobmff::mux::{
    Brand, Finished, Layout, Mp4Writer, PacketTime, Patch, WriterOptions,
};
use sublime::io::isobmff::remux::{Notes, Plan};
use sublime::io::matroska::push::{self, PushMuxer};
use sublime::io::subtitle::Cue;
use sublime::limits;
use sublime::media::Demuxer;
use sublime::media::options::CopyOptions;
use sublime::media::params::{self, Light, Mastering};
use sublime::media::stream::slices::Piece;
use sublime::media::stream::{Chapter, Colour};
use sublime::media::webcodecs::{self, DecoderConfig};
use sublime::media::{Codec, MediaError, Source, Track, TrackKind, configs, rescale};

use crate::text;

/// A file of which only the ranges fed so far are here. A read of
/// anything else fails, and the range it wanted is noted for the host.
pub struct Sparse {
    length: u64,
    pieces: BTreeMap<u64, Vec<u8>>,
    held: u64,
    missing: Vec<(u64, u64)>,
}

/// What a read of a header asks the host for beside the header: enough
/// that a small box after it (a fragment's index) is likely in hand too.
const WINDOW: u64 = 4096;

impl Sparse {
    /// A file of `length` bytes of which nothing is here yet.
    pub fn new(length: u64) -> Sparse {
        Sparse {
            length,
            pieces: BTreeMap::new(),
            held: 0,
            missing: Vec::new(),
        }
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    /// The bytes fed and not dropped.
    pub fn held(&self) -> u64 {
        self.held
    }

    /// The file's first bytes: what says which family it is of.
    pub fn window(&self) -> u64 {
        WINDOW.min(self.length)
    }

    /// Takes the file's bytes at `offset`.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), String> {
        let inside = offset
            .checked_add(bytes.len() as u64)
            .is_some_and(|end| end <= self.length);
        if !inside {
            return Err("the bytes fed lie past the end of the file".to_string());
        }
        self.held += bytes.len() as u64;
        if self.held > limits::BUDGET {
            return Err("the file's index is too large to hold".to_string());
        }
        if let Some(old) = self.pieces.insert(offset, bytes) {
            self.held -= old.len() as u64;
        }
        Ok(())
    }

    /// Drops everything fed.
    pub fn clear(&mut self) {
        self.pieces.clear();
        self.held = 0;
        self.missing.clear();
    }

    /// Forgets the reads that failed.
    pub fn forget_missing(&mut self) {
        self.missing.clear();
    }

    /// The last read that failed for bytes not fed.
    pub fn missing(&mut self) -> Option<(u64, u64)> {
        self.missing.pop()
    }

    /// The last read that failed, asked for with what follows it: a
    /// box's header with the small box after it.
    pub fn missing_widened(&mut self) -> Option<(u64, u64)> {
        let (offset, wanted) = self.missing.pop()?;
        Some((offset, wanted.max(WINDOW).min(self.length - offset)))
    }

    pub fn covers(&self, offset: u64, length: u64) -> Option<&[u8]> {
        let (start, piece) = self.pieces.range(..=offset).next_back()?;
        let from = usize::try_from(offset - start).ok()?;
        let to = from.checked_add(usize::try_from(length).ok()?)?;
        piece.get(from..to)
    }

    /// The bytes in hand from `offset` on, to the end of the piece
    /// that holds it.
    fn from(&self, offset: u64) -> Option<&[u8]> {
        let (start, piece) = self.pieces.range(..=offset).next_back()?;
        let from = usize::try_from(offset - start).ok()?;
        piece.get(from..).filter(|bytes| !bytes.is_empty())
    }
}

/// What a front-to-back reader of the file asks for at a time when the
/// bytes it wants are not in hand; it grows with what has been fed, so
/// that reading on costs a number of rounds that stays small.
const STREAM_WINDOW: u64 = 256 << 10;

/// The file begun, read from its start as the stream demuxers
/// (Matroska, Ogg, FLAC, MPEG-TS) read: a read of bytes not fed yet
/// fails, and notes what to feed.
struct Front<'a> {
    file: &'a mut Sparse,
    position: u64,
}

impl std::io::Read for Front<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.position >= self.file.length || buffer.is_empty() {
            return Ok(0);
        }
        let Some(bytes) = self.file.from(self.position) else {
            let wanted = STREAM_WINDOW.max(self.file.held);
            let wanted = wanted.min(self.file.length - self.position);
            self.file.missing.push((self.position, wanted));
            return Err(std::io::ErrorKind::WouldBlock.into());
        };
        let count = bytes.len().min(buffer.len());
        buffer[..count].copy_from_slice(&bytes[..count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl sublime::audio::source::Seekable for Front<'_> {
    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        self.position = position;
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.file.length)
    }
}

/// The container a file's first bytes show, of those read front to
/// back; `None` for anything else (the ISO BMFF family, by its index).
fn stream_container(start: &[u8]) -> Option<(Container, &'static str)> {
    let synced = |first: usize, step: usize| {
        start.get(first) == Some(&0x47) && start.get(first + step).is_none_or(|byte| *byte == 0x47)
    };
    if start.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        Some((Container::Matroska, "matroska"))
    } else if start.starts_with(b"OggS") {
        Some((Container::Ogg, "ogg"))
    } else if start.starts_with(b"fLaC") {
        Some((Container::Flac, "flac"))
    } else if synced(0, 188) || synced(4, 192) {
        Some((Container::MpegTs, "mpegts"))
    } else {
        None
    }
}

/// The name of the family of a file read front to back, by its first
/// bytes; `None` for anything else.
pub fn stream_family(start: &[u8]) -> Option<&'static str> {
    stream_container(start).map(|(_, name)| name)
}

impl Source for Sparse {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> std::io::Result<()> {
        let length = buffer.len() as u64;
        match self.covers(offset, length) {
            Some(bytes) => {
                buffer.copy_from_slice(bytes);
                Ok(())
            }
            None => {
                let inside = offset
                    .checked_add(length)
                    .is_some_and(|end| end <= self.length);
                if !inside {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                self.missing.push((offset, length));
                Err(std::io::ErrorKind::WouldBlock.into())
            }
        }
    }

    fn length(&self) -> u64 {
        self.length
    }
}

thread_local! {
    static FILE: RefCell<Option<Sparse>> = const { RefCell::new(None) };
    /// The copy of the file begun that is read through a slice at a
    /// time (`file_stream`), while it runs.
    static COPY: RefCell<Option<Sliced>> = const { RefCell::new(None) };
    static MUXERS: RefCell<Vec<Option<Muxer>>> = const { RefCell::new(Vec::new()) };
}

/// Starts on a file of `length` bytes; what was fed of the last is
/// dropped.
pub fn file_begin(length: u64) {
    FILE.with(|file| {
        *file.borrow_mut() = Some(Sparse {
            length,
            pieces: BTreeMap::new(),
            held: 0,
            missing: Vec::new(),
        });
    });
    COPY.with(|copy| *copy.borrow_mut() = None);
}

/// Drops the file.
pub fn file_end() {
    FILE.with(|file| *file.borrow_mut() = None);
    COPY.with(|copy| *copy.borrow_mut() = None);
}

/// Takes the bytes of the file at `offset`.
pub fn file_feed(offset: u64, bytes: Vec<u8>) -> Result<(), String> {
    // A copy read through in slices takes them itself, and lets each
    // go once it is passed: nothing of it is kept as an index is.
    let fed = COPY.with(|copy| match copy.borrow_mut().as_mut() {
        Some(copy) => Ok(copy.feed(offset, bytes).map_err(str::to_string)),
        None => Err(bytes),
    });
    let bytes = match fed {
        Ok(result) => return result,
        Err(bytes) => bytes,
    };
    FILE.with(|file| {
        let mut file = file.borrow_mut();
        let Some(file) = file.as_mut() else {
            return Err("no file was begun".to_string());
        };
        let inside = offset
            .checked_add(bytes.len() as u64)
            .is_some_and(|end| end <= file.length);
        if !inside {
            return Err("the bytes fed lie past the end of the file".to_string());
        }
        file.held += bytes.len() as u64;
        if file.held > limits::BUDGET {
            return Err("the file's index is too large to hold".to_string());
        }
        file.pieces.insert(offset, bytes);
        Ok(())
    })
}

/// The bytes of the source a copy read through asks for at a time:
/// what the host reads and the module holds, however long the file.
const STREAM_SLICE: u64 = 4 << 20;

/// Whether a copy read through in slices is running.
pub fn stream_running() -> bool {
    COPY.with(|copy| copy.borrow().is_some())
}

/// Starts the copy of the file begun from `from` to `to`, read through
/// a slice at a time. `keep`: its pieces are handed over (otherwise the
/// pass only measures); `least`: the least bytes of a frame planned as
/// a range of the source. `false` when the pair is not one copied this
/// way, or no file was begun.
pub fn stream_open(
    from: &'static Format,
    to: &'static Format,
    copy: &CopyOptions,
    keep: bool,
    least: usize,
) -> bool {
    let Some(length) = FILE.with(|file| file.borrow().as_ref().map(|file| file.length)) else {
        return false;
    };
    let settings = Settings {
        keep,
        least,
        chunk: STREAM_SLICE,
        reluctant: false,
    };
    let opened = Sliced::open(from, to, copy, length, settings);
    let running = opened.is_some();
    COPY.with(|copy| *copy.borrow_mut() = opened);
    running
}

/// What one round of a copy read through came to.
pub struct Round {
    /// The pieces made, in order, and the bytes of those that are
    /// bytes.
    pub pieces: Vec<Piece>,
    pub bytes: Vec<u8>,
    /// The range of the source to feed before the next round.
    pub need: Option<(u64, u64)>,
    /// The copy is whole.
    pub done: Option<Done>,
}

/// A finished copy read through.
pub struct Done {
    pub outcome: Outcome,
    /// Bytes of the source fed, and the most held at once.
    pub read: u64,
    pub held: u64,
    /// The pieces of the new file that are ranges of the source, and
    /// the bytes they stand for.
    pub ranges: u64,
    pub range_bytes: u64,
}

/// Runs the copy until it needs more of the source, has pieces to hand
/// over, or is done. After an error, and once done, the copy is
/// dropped.
pub fn stream_advance() -> Result<Round, Failed> {
    COPY.with(|copy| {
        let mut held = copy.borrow_mut();
        let Some(copy) = held.as_mut() else {
            return Err(Failed {
                error: MediaError::malformed("no copy was begun").into(),
                warnings: Vec::new(),
                losses: Vec::new(),
                refusal: None,
            });
        };
        let progress = match copy.advance() {
            Ok(progress) => progress,
            Err(failed) => {
                *held = None;
                return Err(failed);
            }
        };
        let (pieces, bytes) = copy.take();
        let mut round = Round {
            pieces,
            bytes,
            need: None,
            done: None,
        };
        match progress {
            Progress::Need { offset, length } => round.need = Some((offset, length)),
            Progress::More => {}
            Progress::Done => {
                let (read, most) = copy.read();
                let (ranges, range_bytes) = copy.copies();
                round.done = copy.outcome().map(|outcome| Done {
                    outcome,
                    read,
                    held: most,
                    ranges,
                    range_bytes,
                });
                *held = None;
            }
        }
        Ok(round)
    })
}

/// What planning came to.
pub enum Planned {
    /// The host is to feed these ranges (offset and length) and ask
    /// again.
    Need(Vec<(u64, u64)>),
    Done(Plan, Notes),
}

/// Plans the copy of the file begun into `brand`.
pub fn file_plan(brand: Brand, copy: &CopyOptions) -> Result<Planned, container::NotPlanned> {
    use container::NotPlanned;
    // A copy refused for streams the target cannot hold comes back as
    // the refusal itself, for the host to act on.
    let mut refused = None;
    let outcome = with_index(|file| match container::plan(file, brand, copy) {
        Ok(planned) => Ok(planned),
        Err(NotPlanned::Error(error)) => Err(error),
        Err(NotPlanned::Refused(refusal)) => {
            let message = refusal.to_string();
            refused = Some(refusal);
            Err(MediaError::unsupported(message))
        }
    });
    if let Some(refusal) = refused {
        return Err(NotPlanned::Refused(refusal));
    }
    match outcome {
        Ok(Ok((plan, notes))) => Ok(Planned::Done(plan, notes)),
        Ok(Err(ranges)) => Ok(Planned::Need(ranges)),
        Err(error) => Err(NotPlanned::Error(error)),
    }
}

/// What the file begun holds, as JSON (`describe`), or the ranges to
/// feed first.
pub fn file_info() -> Result<Result<String, Vec<(u64, u64)>>, MediaError> {
    // The file's first bytes say which family it is.
    let family = FILE.with(|file| {
        let mut file = file.borrow_mut();
        let Some(file) = file.as_mut() else {
            return Err(MediaError::malformed("no file was begun"));
        };
        let start = WINDOW.min(file.length);
        match file.covers(0, start) {
            Some(bytes) => Ok(Ok(stream_container(bytes))),
            None => Ok(Err(vec![(0, start)])),
        }
    })?;
    match family {
        Err(ranges) => Ok(Err(ranges)),
        Ok(None) => with_index(|file| demux::read(file).map(|movie| describe(&movie))),
        Ok(Some((container, name))) => stream_info(container, name),
    }
}

/// What a Matroska, WebM, Ogg, FLAC or MPEG-TS file holds, from its
/// start: the description its demuxer settles before the first packet.
/// The file is read from the front as far as that takes (the headers;
/// for MPEG-TS, until every stream has shown its configuration), each
/// round over from the start with more of it fed.
fn stream_info(
    container: Container,
    name: &str,
) -> Result<Result<String, Vec<(u64, u64)>>, MediaError> {
    FILE.with(|file| {
        let mut file = file.borrow_mut();
        let Some(file) = file.as_mut() else {
            return Err(MediaError::malformed("no file was begun"));
        };
        file.missing.clear();
        let described = {
            let mut front = Front {
                file: &mut *file,
                position: 0,
            };
            let mut source = sublime::audio::Source::seekable(&mut front);
            sublime::converters::media::pull(container, &mut source)
                .map(|pulled| describe_media(name, pulled.media()))
        };
        match (described, file.missing.pop()) {
            (Ok(json), _) => Ok(Ok(json)),
            (Err(_), Some(range)) => Ok(Err(vec![range])),
            (Err(error), None) => Err(error),
        }
    })
}

/// A file of the stream family as JSON for a page, in the shape of
/// `describe`: `{"brand","fragmented","duration" (seconds, or null when
/// the file does not state one),"tracks":[{"id","kind","codec",
/// "enabled","language", and "width","height","rotation" or
/// "sampleRate","channels" or "chapters"}],"tags":{...},"pictures":n}`. A track's
/// own duration and its sample and key frame counts are not here: they
/// are known only by reading the whole file.
fn describe_media(brand: &str, media: &sublime::media::Media) -> String {
    let mut json = String::from("{\"brand\":");
    json_text(&mut json, brand);
    json.push_str(",\"fragmented\":false,\"duration\":");
    match media.duration {
        Some(ticks) => json.push_str(&format!(
            "{}",
            ticks as f64 / f64::from(media.timescale.max(1))
        )),
        None => json.push_str("null"),
    }
    json.push_str(",\"tracks\":[");
    for (index, track) in media.tracks.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str(&format!("{{\"id\":{},\"kind\":", track.id));
        json_text(&mut json, track.kind.name());
        json.push_str(",\"codec\":");
        json_text(&mut json, track.codec.name());
        json.push_str(&format!(",\"enabled\":{},\"language\":", track.enabled));
        json_text(&mut json, &track.language);
        track_shape(&mut json, track);
        json.push('}');
    }
    json.push_str("],");
    tags_json(&mut json, &media.metadata);
    json
}

/// A track's picture or sound, or of a text track whether it names the
/// file's chapters, as `describe` and `describe_media` say it.
fn track_shape(json: &mut String, track: &Track) {
    if track.kind == TrackKind::Subtitle {
        json.push_str(&format!(",\"chapters\":{}", track.chapters));
    }
    if let Some(video) = track.video {
        json.push_str(&format!(
            ",\"width\":{},\"height\":{},\"rotation\":{}",
            video.width, video.height, video.rotation
        ));
    }
    if let Some(audio) = track.audio {
        json.push_str(&format!(
            ",\"sampleRate\":{},\"channels\":{}",
            audio.sample_rate, audio.channels
        ));
    }
}

/// `"tags":{...},"pictures":n}`: the end of a description.
pub fn tags_json(json: &mut String, metadata: &Metadata) {
    json.push_str("\"tags\":{");
    let mut seen: Vec<&str> = Vec::new();
    for tag in &metadata.tags {
        let name = tag.key.name();
        if seen.contains(&name) {
            continue;
        }
        if !seen.is_empty() {
            json.push(',');
        }
        seen.push(name);
        json_text(json, name);
        json.push(':');
        json_text(json, &tag.value);
    }
    json.push_str(&format!("}},\"pictures\":{}}}", metadata.pictures.len()));
}

pub fn json_text(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32))
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

/// A movie as JSON for a page: `{"brand","fragmented","duration"
/// (seconds),"tracks":[{"id","kind","codec","duration","samples",
/// "keyframes","language","enabled", and "width","height","rotation" or
/// "sampleRate","channels" or "chapters"}],"tags":{...},"pictures":n}`.
fn describe(movie: &demux::Movie) -> String {
    let media = movie.media();
    let mut json = String::from("{\"brand\":");
    json_text(
        &mut json,
        String::from_utf8_lossy(&movie.major_brand).trim(),
    );
    json.push_str(&format!(
        ",\"fragmented\":{},\"duration\":{},\"tracks\":[",
        movie.fragmented,
        movie.duration as f64 / f64::from(movie.timescale)
    ));
    for (index, table) in movie.tracks.iter().enumerate() {
        let track = &table.track;
        if index > 0 {
            json.push(',');
        }
        let ticks: u64 = table
            .samples
            .iter()
            .map(|sample| u64::from(sample.duration))
            .sum();
        let keyframes = table.samples.iter().filter(|sample| sample.sync).count();
        json.push_str(&format!("{{\"id\":{},\"kind\":", track.id));
        json_text(&mut json, track.kind.name());
        json.push_str(",\"codec\":");
        json_text(&mut json, track.codec.name());
        json.push_str(&format!(
            ",\"duration\":{},\"samples\":{},\"keyframes\":{},\"enabled\":{},\"language\":",
            ticks as f64 / f64::from(track.timescale),
            table.samples.len(),
            keyframes,
            track.enabled
        ));
        json_text(&mut json, &track.language);
        track_shape(&mut json, track);
        json.push('}');
    }
    json.push_str("],");
    tags_json(&mut json, &media.metadata);
    json
}

/// Runs `run` on the file begun once its index is in hand; until then,
/// the ranges the host is to feed.
fn with_index<T>(
    run: impl FnOnce(&mut Sparse) -> Result<T, MediaError>,
) -> Result<Result<T, Vec<(u64, u64)>>, MediaError> {
    FILE.with(|file| {
        let mut file = file.borrow_mut();
        let Some(file) = file.as_mut() else {
            return Err(MediaError::malformed("no file was begun"));
        };
        file.missing.clear();
        let length = file.length;
        // The walk over the top-level boxes: a header at a time, each
        // asked for with what follows it.
        let ranges = match demux::index_ranges(file) {
            Ok(ranges) => ranges,
            Err(error) => {
                return match file.missing.pop() {
                    Some((offset, wanted)) => {
                        let wanted = wanted.max(WINDOW).min(length - offset);
                        Ok(Err(vec![(offset, wanted)]))
                    }
                    None => Err(error),
                };
            }
        };
        // Then the index itself, all of it at once.
        let needed: Vec<(u64, u64)> = ranges
            .into_iter()
            .filter(|(offset, length)| file.covers(*offset, *length).is_none())
            .collect();
        if !needed.is_empty() {
            return Ok(Err(needed));
        }
        file.missing.clear();
        match run(file) {
            // Subtitles the target holds in another form are read to be
            // rewritten: all their samples were asked for.
            Err(MediaError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                match std::mem::take(&mut file.missing) {
                    missing if missing.is_empty() => Err(MediaError::Io(error)),
                    missing => Ok(Err(missing)),
                }
            }
            result => result.map(Ok),
        }
    })
}

/// What a muxer writes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// MP4, MOV or M4A, through `Mp4Writer`.
    Iso(Brand),
    /// Matroska, or WebM when `webm`, through `PushMuxer`.
    Matroska { webm: bool },
}

/// A chunk held until the file can start.
struct Waiting {
    track: usize,
    timestamp: i64,
    duration: Option<u64>,
    key: bool,
    data: Vec<u8>,
}

/// What a track asks of the file beside the model's `Track`.
#[derive(Default, Clone, Copy)]
struct Extras {
    /// The encoder's delay and padding, in samples (audio) or the
    /// track's ticks (video).
    encoder_delay: Option<u64>,
    padding: Option<u64>,
    /// The pixel aspect ratio, horizontal to vertical spacing.
    pixel_aspect: Option<(u32, u32)>,
    /// Whether the samples carry parameter sets of their own (an `avc3`
    /// or `hev1` sample entry).
    in_band: bool,
}

impl Extras {
    /// The boxes a video track's sample entry ends with beside those of
    /// the model (its colour): `pasp`.
    fn entry_boxes(&self) -> Vec<u8> {
        let mut boxes = BoxWriter::new();
        if let Some((horizontal, vertical)) = self.pixel_aspect {
            boxes.open(b"pasp");
            boxes.u32(horizontal);
            boxes.u32(vertical);
            boxes.close();
        }
        boxes.finish()
    }
}

/// A push muxer the host holds by number.
struct Muxer {
    target: Target,
    layout: Layout,
    metadata: Metadata,
    /// The tracks, until the first chunk makes the writer of them.
    tracks: Vec<Track>,
    extras: Vec<Extras>,
    /// Each audio track's sample rate, which its padding is counted in.
    rates: Vec<Option<u32>>,
    writer: Option<Mp4Writer>,
    /// The Matroska or WebM file once it has started: its header names
    /// every track's configuration, so it starts when each has one.
    pusher: Option<PushMuxer>,
    /// Chunks that came before an AV1 track's first key frame, where
    /// its configuration is read.
    waiting: Vec<Waiting>,
    waiting_bytes: usize,
    /// Descriptions added to a track beside its own, until the writer
    /// is made, and how many each track has with it.
    descriptions: Vec<(usize, Track, Extras)>,
    described: Vec<usize>,
    chapters: Vec<Chapter>,
    /// The cues given before the file has started, and their bytes.
    cues: Vec<(usize, Cue)>,
    cue_bytes: u64,
    /// The subtitle tracks, by number.
    texts: Vec<usize>,
    /// What `finish` says beside the writer's own warnings.
    warnings: Vec<String>,
}

/// The most bytes of chunks held while an AV1 track's first key frame
/// has not come.
const MOST_WAITING_BYTES: usize = 32 << 20;

/// The most bytes of a cover picture, and the most chapters.
const MOST_COVER_BYTES: usize = 32 << 20;
const MOST_CHAPTERS: usize = 10_000;

impl Muxer {
    /// Whether every AV1 track has its configuration.
    fn described(&self) -> bool {
        self.tracks
            .iter()
            .all(|track| track.codec != Codec::Av1 || !track.config.is_empty())
    }

    /// Starts the Matroska or WebM file: the header, then the chunks
    /// that waited for it.
    fn start_pusher(&mut self, webm: bool) -> Result<(), String> {
        let mut tracks = Vec::with_capacity(self.tracks.len());
        for (index, track) in self.tracks.iter().enumerate() {
            let mut made = push::track_from(track, index as u32 + 1, webm)?;
            let delay = self.extras.get(index).and_then(|own| own.encoder_delay);
            let rate = self.rates.get(index).copied().flatten();
            if let (Some(delay), Some(rate)) = (delay, rate) {
                push::set_delay(&mut made, delay, rate);
                if delay > 0 && track.codec != Codec::Opus {
                    // Measured: ffmpeg cuts it to the sample and Chrome
                    // 158 within one; Firefox 162 passes over it.
                    self.warnings.push(format!(
                        "track {index}: Firefox plays this sound {} ms late: it cuts no codec delay from {} in Matroska (Chrome and ffmpeg do); MP4 is in step in all three",
                        rescale(delay.min(1 << 40) as i64, rate, 1000),
                        track.codec.name()
                    ));
                }
            }
            tracks.push(made);
        }
        let metadata = std::mem::take(&mut self.metadata);
        let chapters = std::mem::take(&mut self.chapters);
        let mut pusher = PushMuxer::with_chapters(webm, tracks, metadata, chapters)
            .map_err(|error| error.to_string())?;
        for (track, cue) in std::mem::take(&mut self.cues) {
            pusher
                .add_cue(track, &cue)
                .map_err(|error| error.to_string())?;
        }
        self.waiting_bytes = 0;
        for chunk in std::mem::take(&mut self.waiting) {
            pusher
                .add(
                    chunk.track,
                    chunk.timestamp,
                    chunk.duration,
                    chunk.key,
                    &chunk.data,
                )
                .map_err(|error| error.to_string())?;
        }
        self.pusher = Some(pusher);
        Ok(())
    }

    /// Takes a chunk of a Matroska or WebM file.
    fn push_chunk(
        &mut self,
        webm: bool,
        track: usize,
        data: &[u8],
        time: &ChunkTime,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        if track >= self.tracks.len() {
            return Err(format!("there is no track {track}"));
        }
        if !time.timestamp.is_finite() || time.timestamp.abs() > 9.0e15 {
            return Err("a chunk's timestamp is not a number".to_string());
        }
        let timestamp = time.timestamp.round() as i64;
        let duration = (0.0..9.0e15)
            .contains(&time.duration)
            .then_some(time.duration.round() as u64);
        if self.pusher.is_none() {
            // AV1 from an encoder brings no record: the first key
            // frame's sequence header is where it is read.
            if let Some(found) = self.tracks.get_mut(track)
                && found.codec == Codec::Av1
                && found.config.is_empty()
                && time.key
                && let Some(record) = configs::av1_record(data)
            {
                found.config = record;
            }
            if !self.described() {
                self.waiting_bytes += data.len();
                if self.waiting_bytes > MOST_WAITING_BYTES {
                    return Err(
                        "the AV1 track has no description and its first key frame has not come: nothing can be written yet"
                            .to_string(),
                    );
                }
                self.waiting.push(Waiting {
                    track,
                    timestamp,
                    duration,
                    key: time.key,
                    data: data.to_vec(),
                });
                return Ok(());
            }
            self.start_pusher(webm)?;
        }
        let Some(pusher) = self.pusher.as_mut() else {
            return Err("the muxer could not start".to_string());
        };
        let added = pusher.add(track, timestamp, duration, time.key, data);
        out.extend_from_slice(&pusher.take().1);
        added.map_err(|error| error.to_string())
    }
}

/// The room left for the index by `layout=reserve` when the host names
/// none: about three quarters of an hour of video at 30 frames a second
/// taking turns with its audio.
const DEFAULT_RESERVE: u64 = 4 << 20;

fn lines(text: &str) -> impl Iterator<Item = Result<(&str, &str), String>> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.split_once('=')
                .ok_or_else(|| format!("'{line}' is not key=value"))
        })
}

fn number<T: std::str::FromStr>(key: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("'{value}' is not a valid {key}"))
}

/// `COUNT` numbers with commas between them.
fn listed<T: std::str::FromStr + Copy + Default, const COUNT: usize>(
    key: &str,
    value: &str,
) -> Result<[T; COUNT], String> {
    let mut numbers = [T::default(); COUNT];
    let mut parts = value.split(',');
    for place in &mut numbers {
        *place = number(key, parts.next().unwrap_or("").trim())?;
    }
    Ok(numbers)
}

/// Opens a muxer from `format=` (`mp4`, `mov`, `m4a`, `webm`, `mkv`),
/// `layout=` (`end`, `reserve`, `front`: the index handed back at the
/// end to be put in before the media, for a host that still holds the
/// file; `fragmented`), `reserve=`, `fragment=`, `tag.NAME=` and
/// `chapter=` (microseconds, a space, the title) lines; its number. WebM and Matroska have one layout (`end`: clusters as they
/// fill, the seek index last).
pub fn mux_open(text: &str) -> Result<usize, String> {
    let mut target = Target::Iso(Brand::Mp4);
    let mut layout = "end";
    let mut reserve = DEFAULT_RESERVE;
    let mut fragment = 2000u32;
    let mut metadata = Metadata::default();
    let mut chapters = Vec::new();
    for line in lines(text) {
        let (key, value) = line?;
        // A tag's name is the caller's own: it is not an option's.
        if let Some(tag) = key.strip_prefix("tag.") {
            metadata.add(TagKey::from_name(tag), value);
            continue;
        }
        if key == "chapter" {
            let (micros, title) = value.split_once(' ').unwrap_or((value, ""));
            let micros: u64 = number("chapter time", micros)?;
            if chapters.len() >= MOST_CHAPTERS {
                return Err(format!("a file takes at most {MOST_CHAPTERS} chapters"));
            }
            chapters.push(Chapter {
                start: micros.saturating_mul(1000).min(i64::MAX as u64),
                title: title.trim().to_string(),
                ..Chapter::default()
            });
            continue;
        }
        let name = crate::option_name(key);
        match name.as_str() {
            "format" => {
                target = match value {
                    "mp4" => Target::Iso(Brand::Mp4),
                    "mov" => Target::Iso(Brand::Mov),
                    "m4a" => Target::Iso(Brand::M4a),
                    "webm" => Target::Matroska { webm: true },
                    "mkv" => Target::Matroska { webm: false },
                    _ => {
                        return Err(format!(
                            "a muxer writes mp4, mov, m4a, webm or mkv, not '{value}'"
                        ));
                    }
                };
            }
            "layout" => layout = value,
            "reserve" => reserve = number(key, value)?,
            "fragment" => fragment = number::<u32>(key, value)?.max(1),
            _ => return Err(format!("unknown muxer option '{key}'")),
        }
    }
    sublime::order::sort_by_key(&mut chapters, |chapter| chapter.start);
    let layout = match layout {
        "end" => Layout::End,
        "reserve" => Layout::Reserve(reserve),
        "front" => Layout::Front,
        "fragmented" => Layout::Fragmented(fragment),
        other => {
            return Err(format!(
                "a layout is end, reserve, front or fragmented, not '{other}'"
            ));
        }
    };
    if matches!(target, Target::Matroska { .. }) && layout != Layout::End {
        return Err(
            "a WebM or Matroska file has one layout: leave out faststart and fragmented"
                .to_string(),
        );
    }
    let muxer = Muxer {
        target,
        layout,
        metadata,
        tracks: Vec::new(),
        extras: Vec::new(),
        rates: Vec::new(),
        writer: None,
        pusher: None,
        waiting: Vec::new(),
        waiting_bytes: 0,
        descriptions: Vec::new(),
        described: Vec::new(),
        chapters,
        cues: Vec::new(),
        cue_bytes: 0,
        texts: Vec::new(),
        warnings: Vec::new(),
    };
    MUXERS.with(|muxers| {
        let mut muxers = muxers.borrow_mut();
        let free = muxers.iter().position(Option::is_none);
        match free {
            Some(slot) => {
                muxers[slot] = Some(muxer);
                Ok(slot)
            }
            None if muxers.len() < 64 => {
                muxers.push(Some(muxer));
                Ok(muxers.len() - 1)
            }
            None => Err("too many muxers are open; finish or close one".to_string()),
        }
    })
}

fn with_muxer<T>(
    handle: usize,
    run: impl FnOnce(&mut Muxer) -> Result<T, String>,
) -> Result<T, String> {
    MUXERS.with(|muxers| {
        let mut muxers = muxers.borrow_mut();
        match muxers.get_mut(handle).and_then(Option::as_mut) {
            Some(muxer) => run(muxer),
            None => Err("this muxer is finished or was never opened".to_string()),
        }
    })
}

/// Adds a track from a decoder config's fields as lines (`codec=`,
/// `width=`, `height=`, `rotation=`, `sampleRate=` or `sample-rate=`,
/// `channels=`, `timescale=`, `language=`, `name=`) and its
/// `description`; the track's number.
///
/// `sample-entry=` (`avc1`, `avc3`, `hvc1`, `hev1`) says whether the
/// samples carry parameter sets of their own.
pub fn mux_track(handle: usize, text: &str, description: &[u8]) -> Result<usize, String> {
    with_muxer(handle, |muxer| {
        if muxer.writer.is_some() || muxer.pusher.is_some() || !muxer.waiting.is_empty() {
            return Err("tracks are added before the first chunk".to_string());
        }
        let (track, mut extras) = read_track(text, description)?;
        if muxer.tracks.len() >= 32 {
            return Err("a muxer holds at most 32 tracks".to_string());
        }
        if let Target::Matroska { webm } = muxer.target {
            // What the container cannot hold is refused here, before
            // anything is written. An AV1 track's record may come with
            // its first key frame.
            push::track_from(&track, muxer.tracks.len() as u32 + 1, webm)?;
        }
        if track.kind == TrackKind::Video && extras.encoder_delay.take().is_some() {
            // A video encoder primes nothing: its first chunk's
            // timestamp is when the first frame is shown. An edit list
            // skipping ticks would only hide that frame.
            muxer.warnings.push(format!(
                "track {}: encoderDelay is for audio and was ignored on this video track (its first frame is shown at its timestamp)",
                muxer.tracks.len()
            ));
        }
        muxer.rates.push(track.audio.map(|audio| audio.sample_rate));
        muxer.tracks.push(track);
        muxer.extras.push(extras);
        muxer.described.push(1);
        Ok(muxer.tracks.len() - 1)
    })
}

/// Adds a subtitle track from lines (`text::track`), before the first
/// chunk: its number. A WebM file's is WebVTT whatever was asked for, the
/// one form it holds.
pub fn mux_subtitles(handle: usize, text: &str) -> Result<usize, String> {
    with_muxer(handle, |muxer| {
        if muxer.writer.is_some() || muxer.pusher.is_some() || !muxer.waiting.is_empty() {
            return Err("tracks are added before the first chunk".to_string());
        }
        let mut track = text::track(text)?;
        match muxer.target {
            Target::Iso(Brand::M4a) => return Err("an M4A file holds no subtitles".to_string()),
            Target::Iso(Brand::Mov) if track.codec == Codec::WebVtt => {
                return Err(
                    "a MOV file holds no WebVTT: leave codec out (its players show timed text)"
                        .to_string(),
                );
            }
            Target::Matroska { webm: true } => track.codec = Codec::WebVtt,
            _ => {}
        }
        if muxer.tracks.len() >= 32 {
            return Err("a muxer holds at most 32 tracks".to_string());
        }
        let number = muxer.tracks.len();
        muxer.rates.push(None);
        muxer.tracks.push(track);
        muxer.extras.push(Extras::default());
        muxer.described.push(1);
        muxer.texts.push(number);
        Ok(number)
    })
}

/// Gives subtitle track `track` cues (`text::read`), sorted among
/// themselves; they come after those given before. They are written among
/// the chunks of their time.
pub fn mux_cues(handle: usize, track: usize, bytes: &[u8]) -> Result<(), String> {
    let mut cues = text::read(bytes)?;
    sublime::order::sort_by_key(&mut cues, |cue| cue.start);
    with_muxer(handle, |muxer| {
        if !muxer.texts.contains(&track) {
            return Err(format!("track {track} is no subtitle track"));
        }
        if let Some(writer) = muxer.writer.as_mut() {
            for cue in cues {
                writer.cue(track, cue).map_err(|error| error.to_string())?;
            }
        } else if let Some(pusher) = muxer.pusher.as_mut() {
            for cue in cues {
                pusher
                    .add_cue(track, &cue)
                    .map_err(|error| error.to_string())?;
            }
        } else {
            muxer.cue_bytes += bytes.len() as u64;
            if muxer.cue_bytes > limits::SUBTITLES_HELD {
                return Err("too many cues before the first chunk".to_string());
            }
            muxer.cues.extend(cues.into_iter().map(|cue| (track, cue)));
        }
        Ok(())
    })
}

/// Adds a description to track `track` beside its own, from the lines
/// and the record `mux_track` takes: its number, from 1 (the track's
/// own), for `mux_use`. MP4 and MOV only. A track whose parameter sets
/// are in band gets no entry for it: only how far it reorders is noted.
pub fn mux_description(
    handle: usize,
    track: usize,
    text: &str,
    description: &[u8],
) -> Result<usize, String> {
    with_muxer(handle, |muxer| {
        let Target::Iso(_) = muxer.target else {
            return Err(
                "a WebM or Matroska track has one configuration: give the track sampleEntry \"avc3\" (or \"hev1\"), so that other parameter sets go into its key frames"
                    .to_string(),
            );
        };
        let (described, extras) = read_track(text, description)?;
        let in_band = muxer.extras.get(track).is_some_and(|own| own.in_band);
        if !in_band {
            let warning = format!(
                "track {track} has several sample descriptions: Chrome and Firefox stop at the first change of one, and ffmpeg loses it when seeking or in a fragmented file; one description plays in each: sampleEntry \"avc3\" (\"hev1\" for HEVC), or for H.264 joinDescriptions"
            );
            if !muxer.warnings.contains(&warning) {
                muxer.warnings.push(warning);
            }
        }
        let Some(count) = muxer.described.get_mut(track) else {
            return Err(format!("there is no track {track}"));
        };
        match muxer.writer.as_mut() {
            Some(writer) if in_band => writer.expect_reordering(track, reordering(&described)),
            Some(writer) => {
                writer.expect_reordering(track, reordering(&described));
                writer
                    .add_description(track, &described, extras.entry_boxes())
                    .map_err(|error| error.to_string())?;
            }
            None => {
                let same = muxer.tracks.get(track).is_some_and(|own| {
                    own.codec == described.codec && own.kind == TrackKind::Video
                });
                if !same {
                    return Err(format!(
                        "track {track} is not {}: a description is of the track's own codec",
                        described.codec.name()
                    ));
                }
                if *count >= 256 {
                    return Err("a track takes at most 256 descriptions".to_string());
                }
                muxer.descriptions.push((track, described, extras));
            }
        }
        *count += 1;
        Ok(*count)
    })
}

/// Says which of its descriptions (from 1) the chunks of track `track`
/// to come are coded as.
pub fn mux_use(handle: usize, track: usize, number: u32) -> Result<(), String> {
    with_muxer(handle, |muxer| {
        let Target::Iso(brand) = muxer.target else {
            return Err("a WebM or Matroska track has one configuration".to_string());
        };
        if muxer.writer.is_none() {
            muxer.writer = Some(make_writer(muxer, brand)?);
        }
        match muxer.writer.as_mut() {
            Some(writer) => writer
                .use_description(track, number)
                .map_err(|error| error.to_string()),
            None => Err("the muxer could not start".to_string()),
        }
    })
}

/// Gives the file a cover picture, a JPEG or a PNG, before its first
/// chunk. A MOV or WebM file has no place for one: a warning at the end
/// says so.
pub fn mux_cover(handle: usize, data: &[u8]) -> Result<(), String> {
    with_muxer(handle, |muxer| {
        if muxer.writer.is_some() || muxer.pusher.is_some() {
            return Err("a cover is given before the first chunk".to_string());
        }
        let mime = sniff_mime(data);
        if !matches!(mime, "image/jpeg" | "image/png") {
            return Err("a cover is a JPEG or a PNG".to_string());
        }
        if data.len() > MOST_COVER_BYTES {
            return Err(format!(
                "a cover of {} bytes is more than the {MOST_COVER_BYTES} taken",
                data.len()
            ));
        }
        match muxer.target {
            Target::Iso(Brand::Mov) => muxer
                .warnings
                .push("the cover was left out: a MOV file has no place for one".to_string()),
            Target::Matroska { webm: true } => muxer
                .warnings
                .push("the cover was left out: a WebM file has no place for one".to_string()),
            _ => muxer.metadata.pictures.push(Picture {
                kind: Picture::FRONT_COVER,
                mime: mime.to_string(),
                data: data.to_vec(),
                ..Picture::default()
            }),
        }
        Ok(())
    })
}

/// The track a decoder config's lines and record describe, and what it
/// asks of the file beside.
fn read_track(text: &str, description: &[u8]) -> Result<(Track, Extras), String> {
    let mut config = DecoderConfig {
        description,
        ..DecoderConfig::default()
    };
    let mut timescale = None;
    let mut language = None;
    let mut name = None;
    let mut extras = Extras::default();
    let mut entry_kind = None;
    let (mut colour, mut mastering, mut light) = (None, None, None);
    for line in lines(text) {
        let (key, value) = line?;
        let option = crate::option_name(key);
        match option.as_str() {
            "codec" => config.codec = value,
            "width" => config.width = number(key, value)?,
            "height" => config.height = number(key, value)?,
            "rotation" => config.rotation = number(key, value)?,
            "sample-rate" => config.sample_rate = number(key, value)?,
            "channels" => config.channels = number(key, value)?,
            "timescale" => timescale = Some(number::<u32>(key, value)?).filter(|scale| *scale > 0),
            "language" => language = Some(value),
            "name" => name = Some(value),
            "encoder-delay" => extras.encoder_delay = Some(number(key, value)?),
            "padding" => extras.padding = Some(number(key, value)?),
            "colour" | "color" => {
                let [primaries, transfer, matrix, full] = listed::<u8, 4>(key, value)?;
                colour = Some(Colour {
                    matrix,
                    transfer,
                    primaries,
                    range: if full != 0 { 2 } else { 1 },
                });
            }
            "mastering" => {
                let display = Mastering::from_values(listed::<f64, 10>(key, value)?);
                mastering = Some(display.ok_or_else(|| {
                    format!("'{value}' is not a mastering display: x and y of red, green, blue and white from 0 to 1, then the brightest and darkest light in cd/m²")
                })?);
            }
            "light" => {
                let [max_cll, max_fall] = listed::<u16, 2>(key, value)?;
                light = Some(Light { max_cll, max_fall });
            }
            "pixel-aspect" => {
                let (horizontal, vertical) = value
                    .split_once(':')
                    .ok_or_else(|| format!("'{value}' is not a pixel aspect (h:v)"))?;
                let horizontal: u32 = number(key, horizontal)?;
                let vertical: u32 = number(key, vertical)?;
                if horizontal == 0 || vertical == 0 {
                    return Err(format!("'{value}' is not a pixel aspect (h:v)"));
                }
                extras.pixel_aspect = Some((horizontal, vertical));
            }
            "sample-entry" => entry_kind = Some(value),
            _ => return Err(format!("unknown track option '{key}'")),
        }
    }
    let mut track = webcodecs::track(&config, timescale).map_err(|error| error.to_string())?;
    if let Some(video) = &mut track.video {
        video.colour = colour;
        video.mastering = mastering;
        video.light = light;
    }
    if let Some(language) = language {
        track.language = language.to_string();
    }
    if let Some(name) = name {
        track.name = name.to_string();
    }
    extras.in_band = match (entry_kind, &track.codec) {
        (None, _) | (Some("avc1"), Codec::H264) | (Some("hvc1"), Codec::Hevc) => false,
        (Some("avc3"), Codec::H264) | (Some("hev1"), Codec::Hevc) => true,
        (Some(kind), codec) => {
            return Err(format!(
                "'{kind}' is not a sample entry of {} (H.264 has avc1 and avc3, HEVC hvc1 and hev1)",
                codec.name()
            ));
        }
    };
    Ok((track, extras))
}

/// Gives track `track` the padding its encoder put after its last
/// sample (`samples` of a channel, or a video track's ticks), at any
/// time before `finish`: an encoder that streams knows it only at its
/// end.
pub fn mux_padding(handle: usize, track: usize, samples: u64) -> Result<(), String> {
    with_muxer(handle, |muxer| {
        match muxer.writer.as_mut() {
            Some(writer) => {
                let Some(scale) = writer.timescale(track) else {
                    return Err(format!("there is no track {track}"));
                };
                let rate = muxer.rates.get(track).copied().flatten();
                let ticks = match rate {
                    Some(rate) => rescale(samples as i64, rate, scale),
                    None => samples as i64,
                };
                writer.set_padding(track, ticks);
            }
            None => {
                let Some(extras) = muxer.extras.get_mut(track) else {
                    return Err(format!("there is no track {track}"));
                };
                extras.padding = Some(samples);
            }
        }
        Ok(())
    })
}

/// A chunk's times as the host gives them: microseconds, `NaN` for a
/// decode time or a duration it does not state.
pub struct ChunkTime {
    pub timestamp: f64,
    pub decode: f64,
    pub duration: f64,
    pub key: bool,
}

/// The most frames a video stream's configuration says it reorders.
fn reordering(track: &Track) -> u32 {
    params::describe(&track.codec, &track.config, b"    ")
        .reorder
        .unwrap_or(0)
}

/// The MP4, MOV or M4A writer of a muxer's tracks, with what each
/// asked for beside them.
fn make_writer(muxer: &mut Muxer, brand: Brand) -> Result<Mp4Writer, String> {
    let options = WriterOptions {
        brand,
        layout: muxer.layout,
        metadata: std::mem::take(&mut muxer.metadata),
    };
    let tracks = std::mem::take(&mut muxer.tracks);
    let reorders: Vec<u32> = tracks.iter().map(reordering).collect();
    let shapes: Vec<(Codec, bool, u32)> = tracks
        .iter()
        .map(|track| {
            let rate = track
                .audio
                .map_or(track.timescale, |audio| audio.sample_rate);
            (track.codec.clone(), track.video.is_some(), rate)
        })
        .collect();
    let mut writer = Mp4Writer::new(tracks, options).map_err(|error| error.to_string())?;
    // A chunk's timestamp is when it is shown.
    writer.set_shown_times();
    writer.count_edits_in_samples();
    for (index, ((codec, video, rate), extras)) in shapes.iter().zip(&muxer.extras).enumerate() {
        let scale = writer.timescale(index).unwrap_or(1);
        // Audio's delay and padding are samples; video's are ticks.
        let ticks = |samples: u64| {
            if *video {
                samples as i64
            } else {
                rescale(samples as i64, *rate, scale)
            }
        };
        if let Some(delay) = extras.encoder_delay {
            writer.set_priming(index, ticks(delay));
        }
        if let Some(padding) = extras.padding {
            writer.set_padding(index, ticks(padding));
        }
        if *codec == Codec::Aac {
            writer.set_roll(index, -1);
        }
        if *video {
            writer.set_entry_boxes(index, extras.entry_boxes(), true);
        }
        if extras.in_band {
            writer.set_in_band(index);
        }
        writer.expect_reordering(index, reorders.get(index).copied().unwrap_or(0));
    }
    for (track, described, extras) in std::mem::take(&mut muxer.descriptions) {
        writer.expect_reordering(track, reordering(&described));
        if muxer.extras.get(track).is_some_and(|own| own.in_band) {
            continue;
        }
        writer
            .add_description(track, &described, extras.entry_boxes())
            .map_err(|error| error.to_string())?;
    }
    if !muxer.chapters.is_empty() {
        if matches!(muxer.layout, Layout::Fragmented(_)) {
            muxer.warnings.push(
                "a fragmented file has its chapters as a list only (chpl), without the text track QuickTime reads"
                    .to_string(),
            );
        } else if muxer.chapters.len() > chapters::MOST_LISTED {
            muxer.warnings.push(format!(
                "the chapter list (chpl) holds the first {} of {} chapters; the text track holds them all",
                chapters::MOST_LISTED,
                muxer.chapters.len()
            ));
        }
        writer.set_chapters(std::mem::take(&mut muxer.chapters));
    }
    for (track, cue) in std::mem::take(&mut muxer.cues) {
        writer.cue(track, cue).map_err(|error| error.to_string())?;
    }
    Ok(writer)
}

/// Takes a chunk: its bytes (`data`), or for a layout that writes chunks
/// as they come only its `size`, the host writing the bytes itself after
/// whatever this leaves in `out`.
pub fn mux_chunk(
    handle: usize,
    track: usize,
    data: Option<&[u8]>,
    size: u64,
    time: &ChunkTime,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    with_muxer(handle, |muxer| {
        if muxer.texts.contains(&track) {
            return Err(format!(
                "track {track} is a subtitle track: it takes cues, not chunks"
            ));
        }
        let brand = match muxer.target {
            Target::Iso(brand) => brand,
            Target::Matroska { webm } => {
                let Some(data) = data else {
                    return Err(
                        "a WebM or Matroska muxer takes each chunk's bytes, not its size"
                            .to_string(),
                    );
                };
                return muxer.push_chunk(webm, track, data, time, out);
            }
        };
        if muxer.writer.is_none() {
            muxer.writer = Some(make_writer(muxer, brand)?);
        }
        let Some(writer) = muxer.writer.as_mut() else {
            return Err("the muxer could not start".to_string());
        };
        let Some(scale) = writer.timescale(track) else {
            return Err(format!("there is no track {track}"));
        };
        let bad_time = || "a chunk's timestamp is not a number".to_string();
        let pts = webcodecs::ticks(time.timestamp, scale).ok_or_else(bad_time)?;
        let dts = if time.decode.is_nan() {
            // A browser's encoder states no decode times: its chunks
            // come in decoding order, B-frames shown before frames
            // decoded ahead of them, and the decode times are worked out
            // from the shown ones.
            if writer.kind(track) == Some(TrackKind::Video) {
                writer.derive_decode_times(track);
            }
            pts
        } else {
            webcodecs::ticks(time.decode, scale).ok_or_else(bad_time)?
        };
        let duration = if time.duration.is_nan() || time.duration < 0.0 {
            None
        } else {
            webcodecs::ticks(time.duration, scale).and_then(|ticks| u32::try_from(ticks).ok())
        };
        let packet = PacketTime {
            dts,
            pts,
            duration,
            keyframe: time.key,
        };
        // AV1 from an encoder brings no record: the first key frame's
        // sequence header is where it is read.
        if writer.awaits_config(track) {
            let record = match (writer.codec(track), data) {
                (Some(Codec::Av1), Some(data)) => configs::av1_record(data),
                _ => None,
            };
            let Some(record) = record else {
                return Err(
                    "the AV1 track has no description: its first chunk must be a key frame, given with its bytes, to read the configuration from"
                        .to_string(),
                );
            };
            writer
                .set_config(track, record)
                .map_err(|error| error.to_string())?;
        }
        let result = match data {
            Some(data) => writer.write(track, packet, data, out),
            None => writer.account(track, packet, size, out),
        };
        result.map_err(|error| error.to_string())
    })
}

/// Whether the muxer writes chunks as they come (the host may then keep
/// the bytes and give only sizes) or gathers them into pieces.
pub fn mux_takes_sizes(handle: usize) -> Result<bool, String> {
    with_muxer(handle, |muxer| {
        let gathers = matches!(muxer.layout, Layout::Fragmented(_))
            || matches!(muxer.target, Target::Matroska { .. });
        Ok(!gathers)
    })
}

/// Ends the file: what is left to write goes to `out`, and what must be
/// written back over the file's start is returned. The muxer is gone
/// after this, whatever the outcome.
pub fn mux_finish(handle: usize, out: &mut Vec<u8>) -> Result<Finished, String> {
    let muxer = MUXERS.with(|muxers| muxers.borrow_mut().get_mut(handle).and_then(Option::take));
    let Some(mut muxer) = muxer else {
        return Err("this muxer is finished or was never opened".to_string());
    };
    let brand = match muxer.target {
        Target::Iso(brand) => brand,
        Target::Matroska { webm } => {
            if muxer.pusher.is_none() {
                // No chunk started the file, or an AV1 track's key
                // frame never came: what there is is written, that
                // track without a record.
                muxer.start_pusher(webm)?;
            }
            let Some(mut pusher) = muxer.pusher.take() else {
                return Err("the muxer could not start".to_string());
            };
            for (index, extras) in muxer.extras.iter().enumerate() {
                let rate = muxer.rates.get(index).copied().flatten();
                let (Some(padding @ 1..), Some(rate)) = (extras.padding, rate) else {
                    continue;
                };
                let samples = i64::try_from(padding).unwrap_or(i64::MAX);
                let micros = rescale(samples, rate, 1_000_000).max(0) as u64;
                if !pusher.cut_end(index, micros) {
                    muxer.warnings.push(format!(
                        "track {index}: its {padding} samples of padding at the end are played: the chunks they lie in were written before the padding was known (the other tracks went on for seconds after it)"
                    ));
                }
            }
            let amendments = pusher.finish().map_err(|error| error.to_string())?;
            muxer.warnings.extend(pusher.losses());
            out.extend_from_slice(&pusher.take().1);
            let patches = amendments
                .into_iter()
                .map(|(offset, bytes)| Patch {
                    offset,
                    bytes,
                    what: "the file's size, its seek index's place and its duration",
                })
                .collect();
            return Ok(Finished {
                patches,
                warnings: muxer.warnings,
                ..Finished::default()
            });
        }
    };
    let mut writer = match muxer.writer.take() {
        Some(writer) => writer,
        None => make_writer(&mut muxer, brand)?,
    };
    let mut finished = writer.finish(out).map_err(|error| error.to_string())?;
    let mut warnings = std::mem::take(&mut muxer.warnings);
    warnings.append(&mut finished.warnings);
    warnings.append(&mut finished.losses);
    finished.warnings = warnings;
    Ok(finished)
}

/// Drops a muxer without finishing its file.
pub fn mux_close(handle: usize) {
    MUXERS.with(|muxers| {
        if let Some(slot) = muxers.borrow_mut().get_mut(handle) {
            *slot = None;
        }
    });
}
