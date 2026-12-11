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
//! where the file is going, and the module keeps the index.

use std::cell::RefCell;
use std::collections::BTreeMap;

use sublime::audio::{Metadata, TagKey};
use sublime::converters::container;
use sublime::io::isobmff::demux;
use sublime::io::isobmff::mux::{Brand, Finished, Layout, Mp4Writer, PacketTime, WriterOptions};
use sublime::io::isobmff::remux::{Notes, Plan};
use sublime::limits;
use sublime::media::options::CopyOptions;
use sublime::media::webcodecs::{self, DecoderConfig};
use sublime::media::{Codec, MediaError, Source, Track, configs};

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
    fn covers(&self, offset: u64, length: u64) -> Option<&[u8]> {
        let (start, piece) = self.pieces.range(..=offset).next_back()?;
        let from = usize::try_from(offset - start).ok()?;
        let to = from.checked_add(usize::try_from(length).ok()?)?;
        piece.get(from..to)
    }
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
}

/// Drops the file.
pub fn file_end() {
    FILE.with(|file| *file.borrow_mut() = None);
}

/// Takes the bytes of the file at `offset`.
pub fn file_feed(offset: u64, bytes: Vec<u8>) -> Result<(), String> {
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

/// What planning came to.
pub enum Planned {
    /// The host is to feed these ranges (offset and length) and ask
    /// again.
    Need(Vec<(u64, u64)>),
    Done(Plan, Notes),
}

/// Plans the copy of the file begun into `brand`.
pub fn file_plan(brand: Brand, copy: &CopyOptions) -> Result<Planned, MediaError> {
    with_index(|file| container::plan(file, brand, copy)).map(|outcome| match outcome {
        Ok((plan, notes)) => Planned::Done(plan, notes),
        Err(ranges) => Planned::Need(ranges),
    })
}

/// What the file begun holds, as JSON (`describe`), or the ranges to
/// feed first.
pub fn file_info() -> Result<Result<String, Vec<(u64, u64)>>, MediaError> {
    with_index(|file| demux::read(file).map(|movie| describe(&movie)))
}

fn json_text(out: &mut String, text: &str) {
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
/// "sampleRate","channels"}],"tags":{...},"pictures":n}`.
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
        json.push('}');
    }
    json.push_str("],\"tags\":{");
    let mut seen: Vec<&str> = Vec::new();
    for tag in &media.metadata.tags {
        let name = tag.key.name();
        if seen.contains(&name) {
            continue;
        }
        if !seen.is_empty() {
            json.push(',');
        }
        seen.push(name);
        json_text(&mut json, name);
        json.push(':');
        json_text(&mut json, &tag.value);
    }
    json.push_str(&format!(
        "}},\"pictures\":{}}}",
        media.metadata.pictures.len()
    ));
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
        run(file).map(Ok)
    })
}

/// A push muxer the host holds by number.
struct Muxer {
    brand: Brand,
    layout: Layout,
    metadata: Metadata,
    /// The tracks, until the first chunk makes the writer of them.
    tracks: Vec<Track>,
    writer: Option<Mp4Writer>,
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

/// Opens a muxer from `format=`, `layout=`, `reserve=`, `fragment=` and
/// `tag.NAME=` lines; its number.
pub fn mux_open(text: &str) -> Result<usize, String> {
    let mut brand = Brand::Mp4;
    let mut layout = "end";
    let mut reserve = DEFAULT_RESERVE;
    let mut fragment = 2000u32;
    let mut metadata = Metadata::default();
    for line in lines(text) {
        let (key, value) = line?;
        match key {
            "format" => {
                brand = match value {
                    "mp4" => Brand::Mp4,
                    "mov" => Brand::Mov,
                    "m4a" => Brand::M4a,
                    _ => return Err(format!("a muxer writes mp4, mov or m4a, not '{value}'")),
                };
            }
            "layout" => layout = value,
            "reserve" => reserve = number(key, value)?,
            "fragment" => fragment = number::<u32>(key, value)?.max(1),
            tag if tag.starts_with("tag.") => {
                metadata.add(TagKey::from_name(&tag[4..]), value);
            }
            other => return Err(format!("unknown muxer option '{other}'")),
        }
    }
    let layout = match layout {
        "end" => Layout::End,
        "reserve" => Layout::Reserve(reserve),
        "fragmented" => Layout::Fragmented(fragment),
        other => {
            return Err(format!(
                "a layout is end, reserve or fragmented, not '{other}'"
            ));
        }
    };
    let muxer = Muxer {
        brand,
        layout,
        metadata,
        tracks: Vec::new(),
        writer: None,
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
/// `width=`, `height=`, `rotation=`, `sampleRate=`, `channels=`,
/// `timescale=`, `language=`, `name=`) and its `description`; the
/// track's number.
pub fn mux_track(handle: usize, text: &str, description: &[u8]) -> Result<usize, String> {
    with_muxer(handle, |muxer| {
        if muxer.writer.is_some() {
            return Err("tracks are added before the first chunk".to_string());
        }
        let mut config = DecoderConfig {
            description,
            ..DecoderConfig::default()
        };
        let mut timescale = None;
        let mut language = None;
        let mut name = None;
        for line in lines(text) {
            let (key, value) = line?;
            match key {
                "codec" => config.codec = value,
                "width" => config.width = number(key, value)?,
                "height" => config.height = number(key, value)?,
                "rotation" => config.rotation = number(key, value)?,
                "sampleRate" => config.sample_rate = number(key, value)?,
                "channels" => config.channels = number(key, value)?,
                "timescale" => {
                    timescale = Some(number::<u32>(key, value)?).filter(|scale| *scale > 0)
                }
                "language" => language = Some(value),
                "name" => name = Some(value),
                other => return Err(format!("unknown track option '{other}'")),
            }
        }
        let mut track = webcodecs::track(&config, timescale).map_err(|error| error.to_string())?;
        if let Some(language) = language {
            track.language = language.to_string();
        }
        if let Some(name) = name {
            track.name = name.to_string();
        }
        if muxer.tracks.len() >= 32 {
            return Err("a muxer holds at most 32 tracks".to_string());
        }
        muxer.tracks.push(track);
        Ok(muxer.tracks.len() - 1)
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
        if muxer.writer.is_none() {
            let options = WriterOptions {
                brand: muxer.brand,
                layout: muxer.layout,
                metadata: std::mem::take(&mut muxer.metadata),
            };
            let tracks = std::mem::take(&mut muxer.tracks);
            muxer.writer =
                Some(Mp4Writer::new(tracks, options).map_err(|error| error.to_string())?);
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
        Ok(!matches!(muxer.layout, Layout::Fragmented(_)))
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
    let mut writer = match muxer.writer.take() {
        Some(writer) => writer,
        None => {
            let options = WriterOptions {
                brand: muxer.brand,
                layout: muxer.layout,
                metadata: muxer.metadata,
            };
            Mp4Writer::new(muxer.tracks, options).map_err(|error| error.to_string())?
        }
    };
    writer.finish(out).map_err(|error| error.to_string())
}

/// Drops a muxer without finishing its file.
pub fn mux_close(handle: usize) {
    MUXERS.with(|muxers| {
        if let Some(slot) = muxers.borrow_mut().get_mut(handle) {
            *slot = None;
        }
    });
}
