//! A file opened for its packets (`sublime::io::isobmff::index`): the
//! host says how long the file is and feeds the ranges asked for (the
//! index; then, where the flags of a track are checked, the first bytes
//! of its samples), and takes the description as JSON, a track's sample
//! index as columns of numbers, and where samples lie. The samples
//! themselves never come here: the host reads them from the file by the
//! index. Several files may be open at once, each by its handle.

use std::cell::RefCell;

use sublime::io::isobmff::demux;
use sublime::io::isobmff::index::Indexed;
use sublime::media::index::{Level, TrackInfo, VideoInfo};
use sublime::media::{MediaError, TrackKind};

use crate::media::{Sparse, json_text, stream_family, tags_json};

/// The most files open at once.
const MAX_OPEN: usize = 64;

/// What `Sparse` may hold of a file's samples while their kinds are
/// read: past it, what was fed for the samples already read is dropped.
const MOST_HELD: u64 = 8 << 20;

/// The most reads one sample is asked for before the file is given up
/// on: a sample is read in a few.
const MOST_ASKS: u32 = 512;

thread_local! {
    static OPEN: RefCell<Vec<Option<Opened>>> = const { RefCell::new(Vec::new()) };
}

struct Opened {
    file: Sparse,
    indexed: Option<Indexed>,
    /// Whether the samples the description needs have been read.
    refined: bool,
    /// The sample `verify` was at when it last asked for bytes, and how
    /// often it has asked for that one.
    asked: (usize, usize, u32),
}

/// What a call answers.
pub enum Answer {
    /// Feed these ranges and call again.
    Need(Vec<(u64, u64)>),
    /// Done: JSON.
    Ready(String),
    /// Failed: `{"code","message"}` and what else the code comes with.
    Failed(String),
}

fn error_json(code: &str, message: &str, extra: Option<(&str, &str)>) -> String {
    let mut json = String::from("{\"code\":");
    json_text(&mut json, code);
    json.push_str(",\"message\":");
    json_text(&mut json, message);
    if let Some((key, value)) = extra {
        json.push(',');
        json_text(&mut json, key);
        json.push(':');
        json_text(&mut json, value);
    }
    json.push('}');
    json
}

/// A reader's error as the page is told it: `damaged` for a file that
/// is not what it says, `not-video` for one that is no file of this
/// family at all, `failed` for the rest.
fn failed(error: &MediaError) -> String {
    let message = error.to_string();
    let code = match error {
        MediaError::Malformed(text) if text.starts_with("not an MP4") => "not-video",
        MediaError::Malformed(text) if text == "the file is empty" => "not-video",
        MediaError::Malformed(_) => "damaged",
        _ => "failed",
    };
    error_json(code, &message, None)
}

/// Opens a file of `length` bytes; its handle, or why not.
pub fn open(length: u64) -> Result<usize, String> {
    let opened = Opened {
        file: Sparse::new(length),
        indexed: None,
        refined: false,
        asked: (usize::MAX, 0, 0),
    };
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        if let Some(free) = open.iter().position(Option::is_none) {
            open[free] = Some(opened);
            return Ok(free);
        }
        if open.len() >= MAX_OPEN {
            return Err(error_json(
                "failed",
                "too many files are open for their packets at once: close some",
                None,
            ));
        }
        open.push(Some(opened));
        Ok(open.len() - 1)
    })
}

fn with<T>(handle: usize, work: impl FnOnce(&mut Opened) -> T) -> Option<T> {
    OPEN.with(|open| {
        let mut open = open.borrow_mut();
        open.get_mut(handle)?.as_mut().map(work)
    })
}

/// Takes the file's bytes at `offset`.
pub fn feed(handle: usize, offset: u64, bytes: Vec<u8>) -> Result<(), String> {
    match with(handle, |opened| opened.file.feed(offset, bytes)) {
        Some(result) => result,
        None => Err("no such file is open".to_string()),
    }
}

/// Drops file `handle`.
pub fn close(handle: usize) {
    OPEN.with(|open| {
        if let Some(slot) = open.borrow_mut().get_mut(handle) {
            *slot = None;
        }
    });
}

fn gone() -> Answer {
    Answer::Failed(error_json("failed", "no such file is open", None))
}

/// Reads the index of file `handle` and describes it: the ranges to
/// feed first, or the description (`describe`).
pub fn advance(handle: usize) -> Answer {
    with(handle, |opened| {
        if opened.indexed.is_none() {
            // The first bytes say which family the file is of.
            let start = opened.file.window();
            let Some(first) = opened.file.covers(0, start) else {
                return Answer::Need(vec![(0, start)]);
            };
            if let Some(name) = stream_family(first) {
                return Answer::Failed(error_json(
                    "container-unsupported",
                    &format!(
                        "{name} files are not opened for their packets yet: MP4, MOV, M4A and 3GP are"
                    ),
                    Some(("container", name)),
                ));
            }
            opened.file.forget_missing();
            let ranges = match demux::index_ranges(&mut opened.file) {
                Ok(ranges) => ranges,
                Err(error) => {
                    return match opened.file.missing_widened() {
                        Some(range) => Answer::Need(vec![range]),
                        None => Answer::Failed(failed(&error)),
                    };
                }
            };
            let needed: Vec<(u64, u64)> = ranges
                .into_iter()
                .filter(|(offset, length)| opened.file.covers(*offset, *length).is_none())
                .collect();
            if !needed.is_empty() {
                return Answer::Need(needed);
            }
            match Indexed::open(&mut opened.file) {
                Ok(indexed) => opened.indexed = Some(indexed),
                Err(error) => return Answer::Failed(failed(&error)),
            }
            // The index is read: nothing of it is kept as bytes.
            opened.file.clear();
        }
        let Some(indexed) = opened.indexed.as_mut() else {
            return gone();
        };
        if !opened.refined {
            opened.file.forget_missing();
            match indexed.refine(&mut opened.file) {
                Ok(()) => {}
                Err(error) => match opened.file.missing_widened() {
                    Some(range) => return Answer::Need(vec![range]),
                    // A first sample that cannot be read only leaves
                    // the description without what it would have said.
                    None => drop(error),
                },
            }
            opened.refined = true;
            opened.file.clear();
        }
        Answer::Ready(describe(indexed))
    })
    .unwrap_or_else(gone)
}

/// Checks the flags of track `track` (its place among the tracks)
/// against its samples as far as `level` asks: the range to feed next,
/// or `{"flagsFrom":...}` once done.
pub fn verify(handle: usize, track: usize, level: &str) -> Answer {
    let Some(level) = Level::named(level) else {
        return Answer::Failed(error_json(
            "failed",
            "flags are checked as far as \"container\", \"keys\" or \"all\"",
            None,
        ));
    };
    with(handle, |opened| {
        let Some(indexed) = opened.indexed.as_mut() else {
            return gone();
        };
        opened.file.forget_missing();
        match indexed.verify(track, level, &mut opened.file) {
            Ok(()) => {
                opened.file.clear();
                opened.asked = (usize::MAX, 0, 0);
                Answer::Ready(format!(
                    "{{\"flagsFrom\":\"{}\"}}",
                    indexed.level(track).name()
                ))
            }
            Err(error) => {
                let Some(missing) = opened.file.missing() else {
                    return Answer::Failed(failed(&error));
                };
                let at = indexed.cursor(track);
                if opened.asked.0 == track && opened.asked.1 == at {
                    opened.asked.2 += 1;
                    if opened.asked.2 > MOST_ASKS {
                        return Answer::Failed(error_json(
                            "failed",
                            "a sample could not be read for its kind",
                            None,
                        ));
                    }
                } else {
                    // On to another sample: what the ones before it
                    // were fed may go.
                    opened.asked = (track, at, 0);
                    if opened.file.held() > MOST_HELD {
                        opened.file.clear();
                    }
                }
                let (offset, length) = indexed.ahead(track, level, missing);
                let length = length.min(opened.file.length().saturating_sub(offset));
                Answer::Need(vec![(offset, length)])
            }
        }
    })
    .unwrap_or_else(gone)
}

/// The sample index of track `track` as columns in `out`, end to end
/// and little-endian: every offset (a 64-bit float; -1 for a sample
/// that is not one run of bytes), every decode time (a 64-bit float),
/// every size (32 bits), every presentation offset (32 bits, signed),
/// every duration (32 bits), every flag byte. The JSON says how many
/// samples there are and what is counted once.
pub fn index(handle: usize, track: usize, out: &mut Vec<u8>) -> Result<String, String> {
    let found = with(handle, |opened| {
        let index = opened.indexed.as_ref()?.index(track)?;
        let count = index.offset.len();
        out.reserve_exact(count * 29);
        for offset in &index.offset {
            out.extend_from_slice(&(*offset as f64).to_le_bytes());
        }
        for time in &index.dts {
            out.extend_from_slice(&(*time as f64).to_le_bytes());
        }
        for size in &index.size {
            out.extend_from_slice(&size.to_le_bytes());
        }
        for offset in &index.pts_offset {
            out.extend_from_slice(&offset.to_le_bytes());
        }
        for duration in &index.duration {
            out.extend_from_slice(&duration.to_le_bytes());
        }
        out.extend_from_slice(&index.flags);
        Some(format!(
            "{{\"count\":{count},\"timescale\":{},\"startTicks\":{},\"presentedTicks\":{},\"reorderDepth\":{},\"flagsFrom\":\"{}\"}}",
            index.timescale,
            index.start_ticks,
            index.presented_ticks,
            index.reorder_depth,
            index.level.name()
        ))
    });
    found
        .flatten()
        .ok_or_else(|| "no such track of a file that is open".to_string())
}

/// Where samples `first` to `first + count - 1` of track `track` lie,
/// in `out`: for each, its offset (a 64-bit float) and its size (32
/// bits), little-endian. Fewer where the track ends first.
pub fn ranges(handle: usize, track: usize, first: usize, count: usize, out: &mut Vec<u8>) {
    with(handle, |opened| {
        let Some(indexed) = opened.indexed.as_ref() else {
            return;
        };
        for (offset, size) in indexed.ranges(track, first, count) {
            out.extend_from_slice(&(offset as f64).to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
        }
    });
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// A real number as JSON: `null` for one that is not finite.
fn real(value: f64) -> String {
    if value.is_finite() {
        format!("{value}")
    } else {
        "null".to_string()
    }
}

fn video_json(json: &mut String, video: &VideoInfo) {
    json.push_str(&format!(
        ",\"codedWidth\":{},\"codedHeight\":{},\"displayWidth\":{},\"displayHeight\":{},\"pixelAspect\":[{},{}],\"rotation\":{},\"flip\":{}",
        video.coded_width,
        video.coded_height,
        video.display_width,
        video.display_height,
        video.pixel_aspect.0,
        video.pixel_aspect.1,
        video.rotation,
        video.flip
    ));
    if let Some(matrix) = &video.matrix {
        let values: Vec<String> = matrix.iter().map(|value| real(*value)).collect();
        json.push_str(&format!(",\"matrix\":[{}]", values.join(",")));
    }
    match video.frame_rate {
        Some((num, den)) => {
            json.push_str(&format!(",\"frameRate\":{{\"num\":{num},\"den\":{den}}}"))
        }
        None => json.push_str(",\"frameRate\":null"),
    }
    json.push_str(&format!(
        ",\"vfr\":{},\"minFrameTicks\":{},\"maxFrameTicks\":{},\"profile\":",
        video.variable, video.min_frame_ticks, video.max_frame_ticks
    ));
    let stream = &video.stream;
    json_text(json, &stream.profile);
    json.push_str(&format!(
        ",\"level\":{},\"bitDepth\":{},\"chroma\":\"{}\",\"interlaced\":{}",
        real(f64::from(stream.level_tenths) / 10.0),
        stream.bit_depth,
        stream.chroma.name(),
        stream.interlaced
    ));
    match video.colour {
        Some(colour) => json.push_str(&format!(
            ",\"colour\":{{\"primaries\":{},\"transfer\":{},\"matrix\":{},\"fullRange\":{}}}",
            colour.primaries, colour.transfer, colour.matrix, colour.full_range
        )),
        None => json.push_str(",\"colour\":null"),
    }
    match &video.high_range {
        Some(range) => {
            json.push_str(&format!(",\"hdr\":{{\"kind\":\"{}\"", range.kind));
            if let Some(display) = range.mastering {
                let values = [
                    display.red[0],
                    display.red[1],
                    display.green[0],
                    display.green[1],
                    display.blue[0],
                    display.blue[1],
                    display.white[0],
                    display.white[1],
                    display.brightest,
                    display.darkest,
                ];
                let values: Vec<String> = values.iter().map(|value| real(*value)).collect();
                json.push_str(&format!(",\"masteringDisplay\":[{}]", values.join(",")));
            }
            if let Some(light) = range.light {
                json.push_str(&format!(
                    ",\"maxCll\":{},\"maxFall\":{}",
                    light.max_cll, light.max_fall
                ));
            }
            if let Some((profile, level, compatibility)) = range.dolby {
                json.push_str(&format!(
                    ",\"dolbyVision\":{{\"profile\":{profile},\"level\":{level},\"compatibility\":{compatibility}}}"
                ));
            }
            json.push('}');
        }
        None => json.push_str(",\"hdr\":null"),
    }
    match stream.reorder {
        Some(reorder) => json.push_str(&format!(",\"maxReorder\":{reorder}")),
        None => json.push_str(",\"maxReorder\":null"),
    }
    json.push_str(&format!(
        ",\"hasBFrames\":{},\"closedGops\":{}",
        video.has_b_frames, video.closed_groups
    ));
}

fn track_json(json: &mut String, at: usize, track: &TrackInfo) {
    json.push_str(&format!("{{\"id\":{},\"index\":{at},\"kind\":", track.id));
    json_text(json, track.kind.name());
    json.push_str(",\"codec\":");
    json_text(json, track.codec.name());
    json.push_str(",\"codecString\":");
    json_text(json, &track.codec_string);
    if track.description.is_empty() {
        json.push_str(",\"description\":null");
    } else {
        json.push_str(&format!(",\"description\":\"{}\"", hex(&track.description)));
    }
    json.push_str(&format!(
        ",\"timescale\":{},\"sampleCount\":{},\"keyframeCount\":{},\"bitrate\":{},\"durationTicks\":{},\"enabled\":{},\"startUs\":{}",
        track.timescale,
        track.sample_count,
        track.keyframe_count,
        track.bitrate.map_or("null".to_string(), |bitrate| bitrate.to_string()),
        track.duration_ticks,
        track.enabled,
        track.start_us
    ));
    if track.language != "und" && !track.language.is_empty() {
        json.push_str(",\"language\":");
        json_text(json, &track.language);
    }
    if !track.name.is_empty() {
        json.push_str(",\"name\":");
        json_text(json, &track.name);
    }
    json.push_str(",\"edits\":[");
    for (number, edit) in track.edits.iter().enumerate() {
        if number > 0 {
            json.push(',');
        }
        json.push_str(&format!(
            "{{\"mediaTicks\":{},\"durationTicks\":{},\"rate\":{}}}",
            edit.media_ticks,
            edit.duration_ticks,
            real(edit.rate)
        ));
    }
    json.push(']');
    if let Some(video) = &track.video {
        video_json(json, video);
    }
    if let Some(audio) = track.audio {
        json.push_str(&format!(
            ",\"sampleRate\":{},\"channels\":{},\"encoderDelay\":{},\"padding\":{}",
            audio.sample_rate, audio.channels, audio.encoder_delay, audio.padding
        ));
    }
    json.push('}');
}

/// A file as JSON for a page: `{"container","brand","fragmented",
/// "duration" (seconds),"timescale","durationTicks","creationTime"
/// (seconds from 1970, or null),"indexAtFront","warnings":[{"code",
/// "message"}],"tracks":[...],"tags":{...},"pictures":n}`. A track has
/// what `wasm/README.md` lists under `openDemuxer`; its `description`
/// is in hexadecimal here.
fn describe(indexed: &Indexed) -> String {
    let facts = &indexed.facts;
    let mut json = format!("{{\"container\":\"{}\",\"brand\":", facts.container);
    json_text(&mut json, &facts.brand);
    json.push_str(&format!(
        ",\"fragmented\":{},\"duration\":{},\"timescale\":{},\"durationTicks\":{},\"creationTime\":{},\"indexAtFront\":{},\"warnings\":[",
        facts.fragmented,
        real(facts.duration as f64 / f64::from(facts.timescale.max(1))),
        facts.timescale,
        facts.duration,
        facts.created.map_or("null".to_string(), |seconds| seconds.to_string()),
        facts.index_first
    ));
    for (number, (code, message)) in indexed.warnings.iter().enumerate() {
        if number > 0 {
            json.push(',');
        }
        json.push_str(&format!("{{\"code\":\"{code}\",\"message\":"));
        json_text(&mut json, message);
        json.push('}');
    }
    json.push_str("],\"tracks\":[");
    let listed = indexed
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.kind != TrackKind::Other);
    for (number, (at, track)) in listed.enumerate() {
        if number > 0 {
            json.push(',');
        }
        track_json(&mut json, at, track);
    }
    json.push_str("],");
    tags_json(&mut json, &indexed.movie.media().metadata);
    json
}
