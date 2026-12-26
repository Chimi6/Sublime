//! Sublime in the browser. This crate is the WebAssembly face of the
//! library: a handful of exported functions that move bytes across the
//! module's linear memory and run the same planner and converters the
//! command line runs. Nothing here touches a file system, a thread, or a
//! clock, and nothing leaves the visitor's machine.
//!
//! The contract, in the host's terms (`sublime.js` implements it):
//!
//! - `alloc(len)` returns a place to write `len` bytes; `dealloc(ptr, len)`
//!   gives it back.
//! - `convert(from, from_len, to, to_len, input, input_len)` converts and
//!   returns a status: 0 converted with nothing of this file lost, 2 converted with loss (the
//!   message says what), 1 a conversion error, 3 no path between the
//!   formats, 4 an unknown format id. The result is read through
//!   `output_ptr()` and `output_len()`, the message through `message_ptr()`
//!   and `message_len()`.
//! - `convert_with(from, from_len, to, to_len, input, input_len,
//!   options, options_len)` is `convert` with options: lines of
//!   `key=value`, the command line's flags without their dashes (`quality`,
//!   `effort`, `sheet`, `page`, `delimiter`, and for images `width`,
//!   `height`, `fit`, `scale`, `sizes`). With a resize, an image converts
//!   to its own format too. An option the conversion does
//!   not use comes back as a warning, read through `warnings_ptr()` and
//!   `warnings_len()` (one a line), as the command line warns of it.
//!   What the converters reported of this file comes back the same way:
//!   their warnings after those, and through `report_ptr()` and
//!   `report_len()` the JSON `{"losses":[...],"uncovered":...,"error":...}`:
//!   each loss (the message carries them too), the characters a written
//!   PDF had no font for, shaped as `uncovered` returns them, or `null`,
//!   and, when a stream copy was refused because the target container
//!   cannot hold some of the file's streams (status 1), which:
//!   `{"code":"stream-unsupported","target","streams":[{"index","kind",
//!   "codec","holdableIn":[...]}]}` (`"code":"no-streams"` with the
//!   streams dropped, when dropping them left nothing to write), `null`
//!   otherwise. `file_plan` reports the same.
//!   The input is read where the host wrote it: no reader is handed a
//!   copy, and one that wants the file whole borrows it.
//! - `encode_audio(sample_rate, channels, kind, samples, samples_len, to,
//!   to_len, options, options_len)` writes samples the host already
//!   holds (a decoded `AudioBuffer`) as an audio file, with no WAV made
//!   first: little-endian 16-bit integers a frame after another (`kind`
//!   0), 32-bit floats a frame after another (1), or 32-bit floats a
//!   channel after another (2). Statuses, options, and the result are
//!   `convert_with`'s.
//! - `encode_pixels(width, height, channels, pixels, pixels_len, to,
//!   to_len, options, options_len)` writes pixels the host already holds
//!   (a canvas's `ImageData`) as an image, with no container to parse:
//!   `height` rows of `width` pixels, `channels` bytes each (1 gray, 2
//!   gray and alpha, 3 RGB, 4 RGBA), eight bits a channel, top row first,
//!   no padding, alpha not premultiplied. Statuses, options, and the
//!   result are `convert_with`'s (the resize options too). Each row goes
//!   to the writer from the host's buffer; pixels opaque throughout are
//!   written without alpha.
//! - `probe_image(from, from_len, input, input_len)` describes an image
//!   file without converting it: 0 and `{"format","width","height",
//!   "storedWidth","storedHeight","orientation","color"}` in the message
//!   buffer (`width` and `height` as displayed, the stored size turned by
//!   `orientation`, Exif's 1 to 8 or `null`), or `convert`'s statuses.
//! - `add_font(ptr, len, face)` gives the module a font file for the
//!   scripts the standard PDF fonts lack: nothing is installed here, so
//!   the host supplies what the command line finds on the machine. The
//!   buffer (from `alloc(len)`) becomes the module's: it is kept, not
//!   copied, and the host does not `dealloc` it. Returns 0 and the font
//!   as JSON in the message buffer, or 1 and why it was refused.
//!   `fonts()` lists them, `clear_fonts()` drops them, and
//!   `uncovered(text, len)` says which characters of a text no font
//!   here covers, by script, so a host fetches a font only when needed.
//! - `formats()` and `paths()` write JSON into the message buffer and
//!   return its length.
//! - Media files too large to bring in are copied by plan (`file_begin`,
//!   `file_feed`, `file_plan`) and written by the push muxer (`mux_open`,
//!   `mux_track`, `mux_chunk`, `mux_finish`: MP4, MOV and M4A, and WebM
//!   and Matroska; `mux_description` and `mux_use` for a track of several
//!   encoders' chunks, `mux_cover`); `media.rs` says how, and each export
//!   below what it takes and leaves. `video_config` and
//!   `video_description` read a video codec's configuration
//!   (`bitstream.rs`).
//! - Audio files are decoded to samples a chunk at a time without being
//!   held (`decode_open`, `decode_feed`, `decode_advance`, the chunk's
//!   `decode_chunk_*`, `decode_close`), in a build with the audio
//!   family: `decode.rs`.
//! - A picture is held and traced into SVG as often as its options change
//!   (`trace_open`, `trace_open_pixels`, `trace_begin`, `trace_step`,
//!   `trace_close`), in a build with the svg family: `trace.rs`.
//! - AAC is encoded a piece at a time into raw packets for a host that
//!   muxes them itself (`aac_open`, `aac_encode`, `aac_finish`,
//!   `aac_close`), in a build with the audio or the media family:
//!   `encode.rs`.
//! - Animations (GIF, APNG, WebP) are read and written a frame at a time
//!   (`anim_open`, `anim_next`, `anim_rewind`, `anim_close`;
//!   `frames_open`, `frames_add`, `frames_finish`, `frames_close`), in a
//!   build with the animation family: `animation.rs`.
//!
//! This is the one place in Sublime with `unsafe`: the lines that turn the
//! host's pointers and lengths into slices, and the one that reclaims a
//! buffer the host was given. Everything past them is safe library code.

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
mod animation;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
mod bitstream;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod decode;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
mod demux;
#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
mod encode;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
mod media;
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
mod pages;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
mod text;
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
mod trace;

use std::cell::RefCell;
use std::sync::Arc;

use sublime::converter::{ConvertOptions, Fidelity};
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
use sublime::converters::frames as image_frames;
use sublime::converters::image;
use sublime::event::{Context, Event, Sink};
use sublime::format::{Dither, Effort, Setting, find_by_id};
use sublime::image::ColorType;
use sublime::image::size;
use sublime::image::tracing::{self, TraceOptions};
use sublime::io::font::Font;
use sublime::io::pdf::compose::Uncovered;
use sublime::media::options as copy_options;
use sublime::planner::{self, PlanError, PlanOptions};
use sublime::registry;

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// How many files the last result holds (more than one: a ZIP of them).
    static PARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MESSAGE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static WARNINGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static REPORT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The fonts the host added, in the order they are searched. Each
    /// holds the bytes the host wrote, once, for as long as it is listed.
    static FONTS: RefCell<Vec<AddedFont>> = const { RefCell::new(Vec::new()) };
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
thread_local! {
    /// What a media call leaves beside its output: the ranges a plan
    /// needs, a plan's pieces, a finished muxer's patches. Lines of text.
    static AUX: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// A font the host added: the parsed face and which face of its file.
struct AddedFont {
    font: Arc<Font>,
    face: u32,
}

/// The most fonts held at once: a guard against a page adding one per
/// conversion without end, far above what covering every script takes.
const MAX_FONTS: usize = 64;

/// Keeps what the converters say of this file: losses, warnings, and the
/// characters a written PDF had no font for (as JSON).
#[derive(Default)]
struct Report {
    losses: Vec<String>,
    warnings: Vec<String>,
    uncovered: Option<String>,
    /// Why a stream copy was refused: as JSON in the report
    /// (`refusal_json`), in a page's words as the message
    /// (`refusal_message`).
    error: Option<copy_options::StreamsUnsupported>,
}

impl Sink for Report {
    fn emit(&mut self, event: &Event) {
        match event {
            Event::LossDetected { description, .. } => self.losses.push(one_line(description)),
            Event::Warning { message } => self.warnings.push(one_line(message)),
            Event::UncoveredCharacters {
                characters,
                scripts,
                sample,
                ..
            } => self.uncovered = Some(uncovered_json(*characters, scripts, sample)),
            Event::StreamsUnsupported { refusal, .. } => {
                self.error = Some(refusal.clone());
            }
            _ => {}
        }
    }
}

impl Report {
    /// `{"losses":[...],"uncovered":{...},"error":{...}}`: `uncovered`
    /// null when every character had a font, `error` null unless the
    /// conversion was refused for a reason a caller can act on.
    fn json(&self) -> String {
        let mut json = String::from("{\"losses\":[");
        for (index, loss) in self.losses.iter().enumerate() {
            if index > 0 {
                json.push(',');
            }
            json_string(&mut json, loss);
        }
        json.push_str("],\"uncovered\":");
        json.push_str(self.uncovered.as_deref().unwrap_or("null"));
        json.push_str(",\"error\":");
        match &self.error {
            Some(refusal) => json.push_str(&refusal_json(refusal)),
            None => json.push_str("null"),
        }
        json.push('}');
        json
    }
}

/// A refused stream copy for a person, naming the options a page passes
/// (`noAudio`, `dropUnsupported`), not the command line's flags.
fn refusal_message(refusal: &copy_options::StreamsUnsupported) -> String {
    use copy_options::Remedy;
    refusal.message(|remedy| match remedy {
        Remedy::NoVideo => "noVideo",
        Remedy::NoAudio => "noAudio",
        Remedy::NoSubtitles => "noSubtitles",
        Remedy::DropUnsupported => "dropUnsupported",
    })
}

/// A refused stream copy as JSON:
/// `{"code":"stream-unsupported","target","streams":[{"index","kind","codec","holdableIn":[...]}]}`,
/// or `"code":"no-streams"` for streams dropped that left nothing.
fn refusal_json(refusal: &copy_options::StreamsUnsupported) -> String {
    let mut json = String::from("{\"code\":");
    json_string(&mut json, refusal.code());
    json.push_str(",\"target\":");
    json_string(&mut json, refusal.target);
    json.push_str(",\"streams\":[");
    for (place, stream) in refusal.streams.iter().enumerate() {
        if place > 0 {
            json.push(',');
        }
        json.push_str(&format!("{{\"index\":{},\"kind\":", stream.index));
        json_string(&mut json, stream.kind);
        json.push_str(",\"codec\":");
        json_string(&mut json, &stream.codec);
        json.push_str(",\"holdableIn\":[");
        for (position, id) in stream.holdable_in.iter().enumerate() {
            if position > 0 {
                json.push(',');
            }
            json_string(&mut json, id);
        }
        json.push_str("]}");
    }
    json.push_str("]}");
    json
}

/// `text` without line breaks, since the warnings buffer holds one a line.
fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

/// Characters without a font as JSON:
/// `{"characters","scripts":[{"script","characters"}],"sample"}`.
fn uncovered_json(characters: usize, scripts: &[(&'static str, usize)], sample: &str) -> String {
    let mut json = format!("{{\"characters\":{characters},\"scripts\":[");
    for (index, (script, count)) in scripts.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"script\":");
        json_string(&mut json, script);
        json.push_str(&format!(",\"characters\":{count}}}"));
    }
    json.push_str("],\"sample\":");
    json_string(&mut json, sample);
    json.push('}');
    json
}

/// Statuses `convert` returns.
const CONVERTED: u32 = 0;
const FAILED: u32 = 1;
const CONVERTED_WITH_LOSS: u32 = 2;
const NO_PATH: u32 = 3;
const UNKNOWN_FORMAT: u32 = 4;

/// Reserves `len` bytes for the host to fill.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len.max(1));
    let pointer = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    pointer
}

/// Releases a buffer `alloc` returned, of the same `len`.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)` and must not be released twice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: `alloc` forgot a vector of exactly this capacity; rebuilding
    // it here frees it once.
    let buffer = unsafe { Vec::from_raw_parts(ptr, 0, len.max(1)) };
    drop(buffer);
}

/// Converts `input` from one format id to another. See the module notes
/// for the statuses and where the result and message are read.
///
/// # Safety
///
/// The three pointer and length pairs must describe regions the host
/// wrote into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert(
    from_ptr: *const u8,
    from_len: usize,
    to_ptr: *const u8,
    to_len: usize,
    input_ptr: *const u8,
    input_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (from, to, input) = unsafe {
        (
            std::slice::from_raw_parts(from_ptr, from_len),
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(input_ptr, input_len),
        )
    };
    run(from, to, input, b"")
}

/// `convert`, with options (see the module notes).
///
/// # Safety
///
/// As `convert`, for all four pointer and length pairs.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn convert_with(
    from_ptr: *const u8,
    from_len: usize,
    to_ptr: *const u8,
    to_len: usize,
    input_ptr: *const u8,
    input_len: usize,
    options_ptr: *const u8,
    options_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (from, to, input, options) = unsafe {
        (
            std::slice::from_raw_parts(from_ptr, from_len),
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(input_ptr, input_len),
            std::slice::from_raw_parts(options_ptr, options_len),
        )
    };
    run(from, to, input, options)
}

/// An option's name as the module knows it, from either way a page may
/// write it: `no-audio`, the command line's flag without its dashes, or
/// `noAudio`, the same in camel case. Every entry point that takes
/// options (`convert_with`, `encode_pixels`, `encode_audio`, `file_plan`,
/// `mux_open`, `mux_track`) reads their names through this, so a name
/// one of them takes, all of them take.
pub(crate) fn option_name(given: &str) -> String {
    let mut name = String::with_capacity(given.len() + 2);
    for letter in given.chars() {
        if letter.is_ascii_uppercase() {
            name.push('-');
            name.push(letter.to_ascii_lowercase());
        } else {
            name.push(letter);
        }
    }
    name
}

/// The options text (`key=value` lines) as conversion options and the
/// settings given, or what is wrong with it.
fn parse_options(text: &[u8]) -> Result<(ConvertOptions, Vec<Setting>), String> {
    let text = std::str::from_utf8(text).map_err(|_| "options must be UTF-8".to_string())?;
    let mut options = ConvertOptions::default();
    let mut given = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (given_name, value) = line
            .split_once('=')
            .ok_or_else(|| format!("'{line}' is not key=value"))?;
        let name = option_name(given_name);
        let key = name.as_str();
        let invalid =
            |expected: &str| format!("'{value}' is not a valid {key}; expected {expected}");
        match key {
            "quality" => {
                let quality = value
                    .parse::<u8>()
                    .ok()
                    .filter(|quality| (1..=100).contains(quality))
                    .ok_or_else(|| invalid("a number from 1 to 100"))?;
                options.quality = Some(quality);
                given.push(Setting::Quality { default: 0 });
            }
            "effort" => {
                options.effort =
                    Some(Effort::parse(value).ok_or_else(|| invalid("fast, balanced, or max"))?);
                given.push(Setting::Effort);
            }
            "dither" => {
                options.dither = Some(
                    Dither::parse(value).ok_or_else(|| invalid("none, ordered, or diffusion"))?,
                );
                given.push(Setting::Dither);
            }
            "sheet" => {
                options.sheet = Some(value.to_string());
                given.push(Setting::Sheet);
            }
            "page" => {
                let page = value
                    .parse::<u32>()
                    .ok()
                    .filter(|page| *page > 0)
                    .ok_or_else(|| invalid("a page number from 1"))?;
                options.page = Some(page);
                given.push(Setting::Page);
            }
            "pages" => {
                let pages = size::PageRanges::parse(value)
                    .ok_or_else(|| invalid("page numbers and ranges, such as 1-3,7, or all"))?;
                options.pages = Some(pages);
                given.push(Setting::Pages);
            }
            "dpi" => {
                let dpi =
                    size::parse_dpi(value).ok_or_else(|| invalid("a number from 1 to 10000"))?;
                options.dpi = Some(dpi);
                given.push(Setting::Dpi);
            }
            "bitrate" => {
                let bitrate = value
                    .parse::<u32>()
                    .ok()
                    .filter(|bitrate| (1..=1000).contains(bitrate))
                    .ok_or_else(|| invalid("kilobits a second, such as 128 or 320"))?;
                options.bitrate = Some(bitrate);
                given.push(Setting::Bitrate);
            }
            "delimiter" => {
                let delimiter = match value {
                    "tab" => b'\t',
                    one if one.len() == 1
                        && one.is_ascii()
                        && !matches!(one, "\"" | "\n" | "\r") =>
                    {
                        one.as_bytes()[0]
                    }
                    _ => return Err(invalid("one character or tab")),
                };
                options.delimiter = Some(delimiter);
                given.push(Setting::Delimiter);
            }
            "width" | "height" | "fit" | "scale" | "sizes" => {
                let resize = &mut options.resize;
                let parsed = match key {
                    "width" => size::parse_side(value).map(|width| {
                        resize.width = Some(width);
                        Setting::Width
                    }),
                    "height" => size::parse_side(value).map(|height| {
                        resize.height = Some(height);
                        Setting::Height
                    }),
                    "fit" => size::Fit::parse(value).map(|fit| {
                        resize.fit = Some(fit);
                        Setting::Fit
                    }),
                    "scale" => size::parse_scale(value).map(|scale| {
                        resize.scale = Some(scale);
                        Setting::Scale
                    }),
                    _ => size::parse_sizes(value).map(|sizes| {
                        resize.sizes = Some(sizes);
                        Setting::Sizes
                    }),
                };
                let expected = match key {
                    "width" | "height" => "a whole number of pixels from 1 to 1048576",
                    "fit" => "contain, cover, fill, or inside",
                    "scale" => "a number above 0, such as 0.5",
                    _ => "sizes from 1 to 256 between commas, such as 16,32,48",
                };
                given.push(parsed.ok_or_else(|| invalid(expected))?);
            }
            "no-audio" | "no-video" | "no-subtitles" | "strip-metadata" | "drop-unsupported" => {
                let on = match value {
                    "true" | "1" | "" => true,
                    "false" | "0" => false,
                    _ => return Err(invalid("true or false")),
                };
                let (flag, setting) = match key {
                    "no-audio" => (&mut options.copy.no_audio, Setting::NoAudio),
                    "no-video" => (&mut options.copy.no_video, Setting::NoVideo),
                    "no-subtitles" => (&mut options.copy.no_subtitles, Setting::NoSubtitles),
                    "drop-unsupported" => {
                        (&mut options.copy.drop_unsupported, Setting::DropUnsupported)
                    }
                    _ => (&mut options.copy.strip_metadata, Setting::StripMetadata),
                };
                *flag = on;
                if on {
                    given.push(setting);
                }
            }
            "adts-tags" => {
                options.adts_tags = match value {
                    "true" | "1" | "" => true,
                    "false" | "0" => false,
                    _ => return Err(invalid("true or false")),
                };
                if options.adts_tags {
                    given.push(Setting::AdtsTags);
                }
            }
            "images" => {
                let images = sublime::format::Images::parse(value)
                    .ok_or_else(|| invalid("embed or names"))?;
                options.images = Some(images);
                given.push(Setting::Images);
            }
            "audio-track" | "subtitle-track" => {
                let track = value
                    .parse::<u32>()
                    .ok()
                    .filter(|track| *track > 0)
                    .ok_or_else(|| invalid("a track number from 1"))?;
                if key == "audio-track" {
                    options.copy.audio_track = Some(track);
                    given.push(Setting::AudioTrack);
                } else {
                    options.copy.subtitle_track = Some(track);
                    given.push(Setting::SubtitleTrack);
                }
            }
            "rotate" => {
                let turn =
                    copy_options::parse_rotate(value).ok_or_else(|| invalid("90, 180 or 270"))?;
                options.copy.rotate = Some(turn);
                given.push(Setting::Rotate);
            }
            "start" | "end" => {
                let time = copy_options::parse_time(value)
                    .ok_or_else(|| invalid("seconds (12.5) or [hours:]minutes:seconds (1:30)"))?;
                if key == "start" {
                    options.copy.start = Some(time);
                    given.push(Setting::Start);
                } else {
                    options.copy.end = Some(time);
                    given.push(Setting::End);
                }
            }
            "codec" => {
                let codec = copy_options::AudioCodec::parse(value)
                    .ok_or_else(|| invalid("auto, copy, aac, or flac"))?;
                options.copy.codec = Some(codec);
                given.push(Setting::Codec);
            }
            "layout" => {
                let layout = copy_options::Layout::parse(value)
                    .ok_or_else(|| invalid("faststart, end, or fragmented"))?;
                options.copy.layout = Some(layout);
                given.push(Setting::Layout);
            }
            "shapes" | "colors" | "threshold" | "smoothing" | "corners" | "despeckle" => {
                options
                    .trace
                    .set(key, value)
                    .ok_or_else(|| invalid(TraceOptions::expected(key)))?;
            }
            "subtitles" => {
                if value.is_empty() {
                    return Err(invalid("a subtitle file's name, such as film.en.srt"));
                }
                if options.copy.subtitles.is_empty() {
                    given.push(Setting::Subtitles);
                }
                options.copy.subtitles.push(copy_options::SubtitleFile {
                    file: value.to_string(),
                    ..Default::default()
                });
            }
            "subtitles-language" | "subtitles-name" | "subtitles-default" | "subtitles-forced"
            | "subtitles-bytes" => {
                let Some(file) = options.copy.subtitles.last_mut() else {
                    return Err(format!("{key} is said of a file: subtitles comes first"));
                };
                match key {
                    "subtitles-language" => {
                        let tag = sublime::media::language::tidy(value).ok_or_else(|| {
                            format!(
                                "{}: '{value}' is not a language (en, eng, pt-BR)",
                                file.file
                            )
                        })?;
                        file.language = Some(tag);
                    }
                    "subtitles-name" => file.name = value.to_string(),
                    "subtitles-default" => file.default = value == "true",
                    "subtitles-forced" => file.forced = value == "true",
                    _ => {
                        sublime::io::base64::decode(value, &mut file.bytes)
                            .ok_or_else(|| format!("{}: its bytes are not base64", file.file))?;
                    }
                }
            }
            "font" => {
                return Err(
                    "font is not an option here: the module reads no files; add fonts with addFont (add_font)"
                        .to_string(),
                );
            }
            _ => return Err(format!("unknown option '{given_name}'")),
        }
    }
    if let Some(conflict) = options.resize.conflict() {
        // The command line's words, without the dashes.
        return Err(conflict.replace("--", ""));
    }
    for file in &mut options.copy.subtitles {
        file.read_name();
    }
    if let Some(conflict) = options.copy.conflict() {
        return Err(conflict.replace("--", ""));
    }
    if let Some(conflict) = options.trace.conflict() {
        return Err(conflict.replace("--", ""));
    }
    given.extend(options.trace.given());
    Ok((options, given))
}

/// Empties what the last call left for the host to read. The output's
/// memory is given back, not kept: the next result is sized by its own
/// writer.
fn reset() {
    set_message("");
    WARNINGS.with(|warnings| warnings.borrow_mut().clear());
    REPORT.with(|report| report.borrow_mut().clear());
    OUTPUT.with(|output| *output.borrow_mut() = Vec::new());
    #[cfg(any(feature = "media", not(feature = "trimmed")))]
    AUX.with(|aux| aux.borrow_mut().clear());
    PARTS.with(|parts| parts.set(0));
}

/// Writes pixels the host holds as an image (see the module notes).
///
/// # Safety
///
/// The three pointer and length pairs must describe regions the host
/// wrote into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn encode_pixels(
    width: u32,
    height: u32,
    channels: u32,
    pixels_ptr: *const u8,
    pixels_len: usize,
    to_ptr: *const u8,
    to_len: usize,
    options_ptr: *const u8,
    options_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (pixels, to, options) = unsafe {
        (
            std::slice::from_raw_parts(pixels_ptr, pixels_len),
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(options_ptr, options_len),
        )
    };
    encode(width, height, channels, pixels, to, options)
}

/// Describes an image file without converting it (see the module notes):
/// 0 and its size and orientation as JSON in the message buffer, or a
/// status of `convert`'s and why not.
///
/// # Safety
///
/// Both pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn probe_image(
    from_ptr: *const u8,
    from_len: usize,
    input_ptr: *const u8,
    input_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (from, input) = unsafe {
        (
            std::slice::from_raw_parts(from_ptr, from_len),
            std::slice::from_raw_parts(input_ptr, input_len),
        )
    };
    probe(from, input)
}

/// `probe_image` past the pointers.
fn probe(from: &[u8], input: &[u8]) -> u32 {
    reset();
    let known = registry::all_formats();
    let Ok(from) = std::str::from_utf8(from) else {
        set_message("format ids must be UTF-8");
        return UNKNOWN_FORMAT;
    };
    let from = match find_by_id(from, &known) {
        Ok(format) => format,
        Err(error) => {
            set_message(&error.to_string());
            return UNKNOWN_FORMAT;
        }
    };
    let Some(reader) = image::reader_for(from.id) else {
        set_message(&format!(
            "{} is not an image format that is read in this build",
            from.id
        ));
        return NO_PATH;
    };
    let options = ConvertOptions::default();
    let mut sink = Report::default();
    let mut context = Context::new(&mut sink, &options);
    match image::probe_image(reader, input, &mut context) {
        Ok(found) => {
            let orientation = found
                .orientation
                .map_or_else(|| "null".to_string(), |turn| turn.to_string());
            let mut json = String::from("{\"format\":");
            json_string(&mut json, from.id);
            json.push_str(&format!(
                ",\"width\":{},\"height\":{},\"storedWidth\":{},\"storedHeight\":{},\"orientation\":{},\"color\":",
                found.width, found.height, found.stored_width, found.stored_height, orientation
            ));
            json_string(&mut json, found.color.label());
            json.push('}');
            set_message(&json);
            CONVERTED
        }
        Err(error) => {
            set_message(&error.to_string());
            FAILED
        }
    }
}

/// Writes samples the host holds as an audio file (see the module
/// notes).
///
/// # Safety
///
/// The three pointer and length pairs must describe regions the host
/// wrote into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn encode_audio(
    sample_rate: u32,
    channels: u32,
    kind: u32,
    samples_ptr: *const u8,
    samples_len: usize,
    to_ptr: *const u8,
    to_len: usize,
    options_ptr: *const u8,
    options_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (samples, to, options) = unsafe {
        (
            std::slice::from_raw_parts(samples_ptr, samples_len),
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(options_ptr, options_len),
        )
    };
    encode_samples(sample_rate, channels, kind, samples, to, options)
}

// The host's progress callback (`onProgress`): how much of a long call
// is done, from 0 to 1. Every loader defines it.
#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "sublime")]
unsafe extern "C" {
    #[link_name = "progress"]
    fn host_progress(fraction: f64);
}

/// Tells the host how far a call has come, once each whole percent at
/// most: a hundred calls to the host however long the work.
struct Told {
    percent: i32,
}

impl Told {
    fn new() -> Told {
        Told { percent: -1 }
    }

    fn tell(&mut self, fraction: f64) {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0).floor() as i32;
        if percent <= self.percent {
            return;
        }
        self.percent = percent;
        #[cfg(target_arch = "wasm32")]
        // SAFETY: the import takes a number and returns nothing; the
        // loaders define it (a page's callback behind it, or nothing).
        unsafe {
            host_progress(fraction.clamp(0.0, 1.0));
        }
    }
}

/// The input of a conversion, which tells the host how much of it was
/// read (`Told`): the bytes read so far over the input's, whatever the
/// order (a reader that looks at the end first has read little).
struct Reporting<'a> {
    inner: std::io::Cursor<&'a [u8]>,
    read: u64,
    told: Told,
}

impl std::io::Read for Reporting<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = std::io::Read::read(&mut self.inner, buffer)?;
        self.read = self.read.saturating_add(read as u64);
        let length = self.inner.get_ref().len().max(1) as f64;
        // The last byte read is not the end of the work: that is said
        // when the conversion returns.
        let fraction = self.read as f64 / length;
        self.told.tell(fraction.min(0.99));
        Ok(read)
    }
}

impl sublime::converter::RewindableRead for Reporting<'_> {
    fn rewind(&mut self) -> std::io::Result<()> {
        self.inner.set_position(0);
        Ok(())
    }

    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        self.inner.set_position(position);
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.inner.get_ref().len() as u64)
    }

    fn in_memory(&self) -> Option<&[u8]> {
        Some(self.inner.get_ref())
    }
}

fn encode_samples(
    sample_rate: u32,
    channels: u32,
    kind: u32,
    bytes: &[u8],
    to: &[u8],
    options_text: &[u8],
) -> u32 {
    use sublime::converters::audio::{self, Samples};
    reset();
    let known = registry::all_formats();
    let Ok(to) = std::str::from_utf8(to) else {
        set_message("format ids must be UTF-8");
        return UNKNOWN_FORMAT;
    };
    let to = match find_by_id(to, &known) {
        Ok(format) => format,
        Err(error) => {
            set_message(&error.to_string());
            return UNKNOWN_FORMAT;
        }
    };
    if !audio::is_audio_format(to) {
        set_message(&format!(
            "samples cannot be written as {}: it is not an audio format",
            to.id
        ));
        return NO_PATH;
    }
    let (options, given) = match parse_options(options_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            set_message(&message);
            return FAILED;
        }
    };
    // The host's bytes are little-endian and may lie at any address:
    // they are read into samples, not reinterpreted.
    let ints: Vec<i16>;
    let floats: Vec<f32>;
    let samples = match kind {
        0 => {
            let pairs = bytes.chunks_exact(2);
            ints = pairs
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            Samples::Int16(&ints)
        }
        1 | 2 => {
            let quads = bytes.chunks_exact(4);
            floats = quads
                .map(|quad| f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]))
                .collect();
            if kind == 1 {
                Samples::Float32(&floats)
            } else {
                Samples::Planar32(&floats)
            }
        }
        _ => {
            set_message(
                "the sample kind must be 0 (16-bit, interleaved), 1 (float, interleaved), or 2 (float, a channel after another)",
            );
            return FAILED;
        }
    };
    let Ok(channels) = u16::try_from(channels) else {
        set_message("too many channels");
        return FAILED;
    };
    let mut unused: Vec<String> = given
        .iter()
        .filter(|setting| !to.write_options.iter().any(|other| other.same(setting)))
        .map(|setting| {
            format!(
                "{} has no effect on samples -> {}",
                setting.flag().trim_start_matches('-'),
                to.id
            )
        })
        .collect();
    let mut sink = Report::default();
    let mut context = Context::new(&mut sink, &options);
    // The output is a buffer: the amendments are written below.
    context.output_rewindable = true;
    let mut result = Vec::new();
    let mut told = Told::new();
    let outcome = audio::encode_samples_reporting(
        to,
        sample_rate,
        channels,
        &samples,
        &mut result,
        &mut context,
        &mut |fraction| told.tell(fraction),
    );
    let amendments = std::mem::take(&mut context.amendments);
    sublime::event::amend_bytes(&mut result, &amendments);
    unused.append(&mut sink.warnings);
    WARNINGS.with(|warnings| *warnings.borrow_mut() = unused.join("\n").into_bytes());
    let fidelity = match outcome {
        Ok(fidelity) => fidelity,
        Err(error) => {
            set_message(&error.to_string());
            return FAILED;
        }
    };
    REPORT.with(|report| *report.borrow_mut() = sink.json().into_bytes());
    PARTS.with(|cell| cell.set(1));
    OUTPUT.with(|output| *output.borrow_mut() = result);
    let declared = match fidelity {
        Fidelity::Lossless => "",
        Fidelity::Conditional(text) | Fidelity::Lossy(text) => text,
    };
    let always = matches!(fidelity, Fidelity::Lossy(_));
    finish_message(declared.to_string(), &sink.losses, always)
}

fn encode(
    width: u32,
    height: u32,
    channels: u32,
    pixels: &[u8],
    to: &[u8],
    options_text: &[u8],
) -> u32 {
    reset();
    let known = registry::all_formats();
    let Ok(to) = std::str::from_utf8(to) else {
        set_message("format ids must be UTF-8");
        return UNKNOWN_FORMAT;
    };
    let to = match find_by_id(to, &known) {
        Ok(format) => format,
        Err(error) => {
            set_message(&error.to_string());
            return UNKNOWN_FORMAT;
        }
    };
    let Some((writer, fidelity)) = image::writer_for(to.id) else {
        set_message(&format!(
            "pixels cannot be written as {}: it is not an image format that is written",
            to.id
        ));
        return NO_PATH;
    };
    let color = match channels {
        1 => ColorType::Gray,
        2 => ColorType::GrayAlpha,
        3 => ColorType::Rgb,
        4 => ColorType::Rgba,
        _ => {
            set_message("channels must be 1 (gray), 2 (gray and alpha), 3 (RGB), or 4 (RGBA)");
            return FAILED;
        }
    };
    let (options, given) = match parse_options(options_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            set_message(&message);
            return FAILED;
        }
    };
    let mut unused: Vec<String> = given
        .iter()
        .filter(|setting| !to.write_options.iter().any(|other| other.same(setting)))
        .map(|setting| {
            format!(
                "{} has no effect on pixels -> {}",
                setting.flag().trim_start_matches('-'),
                to.id
            )
        })
        .collect();
    let mut sink = Report::default();
    let mut context = Context::new(&mut sink, &options);
    let mut result = Vec::new();
    let outcome = image::encode_pixels(
        pixels,
        width,
        height,
        color,
        writer,
        &mut result,
        &mut context,
    );
    unused.append(&mut sink.warnings);
    WARNINGS.with(|warnings| *warnings.borrow_mut() = unused.join("\n").into_bytes());
    if let Err(error) = outcome {
        set_message(&error.to_string());
        return FAILED;
    }
    REPORT.with(|report| *report.borrow_mut() = sink.json().into_bytes());
    PARTS.with(|cell| cell.set(1));
    OUTPUT.with(|output| *output.borrow_mut() = result);
    let declared = match fidelity {
        Fidelity::Lossless => "",
        Fidelity::Conditional(text) | Fidelity::Lossy(text) => text,
    };
    let always = matches!(fidelity, Fidelity::Lossy(_));
    finish_message(declared.to_string(), &sink.losses, always)
}

/// Sets the message of a conversion that came out, what it may lose (as
/// declared) and then what was reported lost, and returns its status.
///
/// The status follows this file: with loss when a converter reported one,
/// or when the path is declared lossy (`always`: it loses something of
/// every file, a JPEG's re-encoding, a document's layout). A path that is
/// lossless for some files and not others, and lost nothing of this one,
/// is `CONVERTED`, as the command line exits 0; its message still says
/// what the path may lose.
fn finish_message(mut message: String, losses: &[String], always: bool) -> u32 {
    if !losses.is_empty() {
        if !message.is_empty() {
            message.push_str(". ");
        }
        message.push_str("In this file: ");
        message.push_str(&losses.join("; "));
    }
    if !message.is_empty() {
        set_message(&message);
    }
    if losses.is_empty() && !always {
        CONVERTED
    } else {
        CONVERTED_WITH_LOSS
    }
}

fn run(from: &[u8], to: &[u8], input: &[u8], options_text: &[u8]) -> u32 {
    reset();
    let known = registry::all_formats();
    let (Ok(from), Ok(to)) = (std::str::from_utf8(from), std::str::from_utf8(to)) else {
        set_message("format ids must be UTF-8");
        return UNKNOWN_FORMAT;
    };
    let from = match find_by_id(from, &known) {
        Ok(format) => format,
        Err(error) => {
            set_message(&error.to_string());
            return UNKNOWN_FORMAT;
        }
    };
    let to = match find_by_id(to, &known) {
        Ok(format) => format,
        Err(error) => {
            set_message(&error.to_string());
            return UNKNOWN_FORMAT;
        }
    };
    let plan_options = PlanOptions {
        strict: false,
        via: None,
    };
    let (mut options, given) = match parse_options(options_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            set_message(&message);
            return FAILED;
        }
    };
    let plan = match registry::plan_with(
        from,
        to,
        &plan_options,
        options.resize.is_set() || options.copy.is_set(),
        &options.copy,
        false,
    ) {
        Ok(plan) => plan,
        Err(error @ (PlanError::NoPath { .. } | PlanError::Refused(_))) => {
            set_message(&error.to_string());
            return NO_PATH;
        }
        Err(error) => {
            set_message(&error.to_string());
            return FAILED;
        }
    };
    let honoured = plan.options();
    options.fonts = FONTS.with(|fonts| {
        let fonts = fonts.borrow();
        fonts.iter().map(|added| added.font.clone()).collect()
    });
    let mut unused: Vec<String> = given
        .iter()
        .filter(|setting| !honoured.iter().any(|other| other.same(setting)))
        .map(|setting| {
            format!(
                "{} has no effect on {} -> {}",
                setting.flag().trim_start_matches('-'),
                from.id,
                to.id
            )
        })
        .collect();
    let mut sink = Report::default();
    let mut context = Context::new(&mut sink, &options);
    // The output is a buffer: the amendments are written below.
    context.output_rewindable = true;
    // The host's bytes as a file in memory: a reader that goes back over
    // its input, or wants it whole, borrows them; as a stream each such
    // reader took a copy of the file first.
    let mut source = Reporting {
        inner: std::io::Cursor::new(input),
        read: 0,
        told: Told::new(),
    };
    let mut parts = sublime::converter::MemoryParts::default();
    let outcome = planner::execute_parts(
        &plan,
        sublime::converter::Input::Rewindable(&mut source),
        &mut parts,
        &mut context,
    );
    if outcome.is_ok() {
        source.told.tell(1.0);
    }
    // What the last converter asked to have written over its output (a
    // FLAC stream's signature): the output is a buffer, so it is.
    let amendments = std::mem::take(&mut context.amendments);
    if let [(_, bytes)] = parts.parts.as_mut_slice() {
        sublime::event::amend_bytes(bytes, &amendments);
    }
    unused.append(&mut sink.warnings);
    WARNINGS.with(|warnings| *warnings.borrow_mut() = unused.join("\n").into_bytes());
    REPORT.with(|report| *report.borrow_mut() = sink.json().into_bytes());
    if let Err(error) = outcome {
        // A refusal names the options in a page's words.
        match &sink.error {
            Some(refusal) => set_message(&refusal_message(refusal)),
            None => set_message(&error.to_string()),
        }
        return FAILED;
    }
    // Several parts (a workbook's sheets as CSVs) come back as one ZIP.
    let count = parts.parts.len().max(1);
    PARTS.with(|cell| cell.set(count));
    let result = if parts.parts.len() > 1 {
        let extension = to.extensions.first().copied().unwrap_or(to.id);
        match parts.zip(extension) {
            Ok(bytes) => bytes,
            Err(error) => {
                set_message(&error.to_string());
                return FAILED;
            }
        }
    } else {
        parts
            .parts
            .pop()
            .map(|(_, bytes)| bytes)
            .unwrap_or_default()
    };
    OUTPUT.with(|output| *output.borrow_mut() = result);
    // The message: what the path may lose (as declared), then what the
    // converters reported losing from this file.
    let always = plan.worst_fidelity() == sublime::converter::FidelityKind::Lossy;
    finish_message(plan.loss_descriptions().join("; "), &sink.losses, always)
}

/// Adds a font file (TrueType or OpenType; `face` picks one of a
/// collection's) for the characters the standard PDF fonts lack. See the
/// module notes: 0 and the font as JSON in the message buffer, or 1 and
/// the reason.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)` with `len` bytes written, and
/// the host must not use or release it afterwards: the module owns it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_font(ptr: *mut u8, len: usize, face: u32) -> u32 {
    if ptr.is_null() {
        set_message("no font was given");
        return FAILED;
    }
    // SAFETY: `alloc` forgot a vector of capacity `len.max(1)` at `ptr`,
    // the host wrote `len` bytes into it, and by the contract above it is
    // rebuilt (and so freed, or kept as the font's bytes) only here.
    let data = unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) };
    match register_font(data, face) {
        Ok(json) => {
            set_message(&json);
            CONVERTED
        }
        Err(reason) => {
            set_message(&reason);
            FAILED
        }
    }
}

/// Checks a font and lists it: its description as JSON, or why not.
fn register_font(data: Vec<u8>, face: u32) -> Result<String, String> {
    if data.starts_with(b"wOFF") || data.starts_with(b"wOF2") {
        return Err(
            "the font is WOFF, a compressed wrapper; give the TrueType or OpenType file (.ttf, .otf, .ttc)"
                .to_string(),
        );
    }
    let font = Font::parse(Arc::new(data), face).map_err(|error| error.to_string())?;
    font.check_embeddable().map_err(|error| error.to_string())?;
    FONTS.with(|fonts| {
        let mut fonts = fonts.borrow_mut();
        // The same file again is the font already held, not a second copy.
        let held = fonts
            .iter()
            .find(|added| added.face == face && added.font.data() == font.data());
        if let Some(held) = held {
            return Ok(font_json(held));
        }
        if fonts.len() >= MAX_FONTS {
            return Err(format!(
                "{MAX_FONTS} fonts are held already; clear them before adding more"
            ));
        }
        let added = AddedFont {
            font: Arc::new(font),
            face,
        };
        let json = font_json(&added);
        fonts.push(added);
        Ok(json)
    })
}

/// `{"family","outlines","glyphs","bytes","face"}`: `outlines` is
/// `truetype` or `cff`, `bytes` what the font holds of the module's memory.
fn font_json(added: &AddedFont) -> String {
    let mut json = String::from("{\"family\":");
    json_string(&mut json, &added.font.family);
    json.push_str(",\"outlines\":");
    json_string(
        &mut json,
        if added.font.has_glyf() {
            "truetype"
        } else {
            "cff"
        },
    );
    json.push_str(&format!(
        ",\"glyphs\":{},\"bytes\":{},\"face\":{}}}",
        added.font.glyph_count,
        added.font.data().len(),
        added.face
    ));
    json
}

/// The fonts held, in the order they are searched, as JSON in the message
/// buffer: `[{"family","outlines","glyphs","bytes","face"}]`.
#[unsafe(no_mangle)]
pub extern "C" fn fonts() -> usize {
    let json = FONTS.with(|fonts| {
        let listed: Vec<String> = fonts.borrow().iter().map(font_json).collect();
        format!("[{}]", listed.join(","))
    });
    set_message(&json);
    json.len()
}

/// Drops every font held; their memory is free for the next ones.
#[unsafe(no_mangle)]
pub extern "C" fn clear_fonts() {
    FONTS.with(|fonts| fonts.borrow_mut().clear());
}

/// Which characters of a UTF-8 text would be set as `?` in a PDF with the
/// fonts held now, as JSON in the message buffer:
/// `{"characters","scripts":[{"script","characters"}],"sample"}`, the
/// scripts with the most characters first.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory
/// from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uncovered(ptr: *const u8, len: usize) -> usize {
    // SAFETY: the caller upholds the contract above.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = String::from_utf8_lossy(bytes);
    let held: Vec<Arc<Font>> = FONTS.with(|fonts| {
        let fonts = fonts.borrow();
        fonts.iter().map(|added| added.font.clone()).collect()
    });
    let found = Uncovered::of(&text, &held);
    let json = uncovered_json(found.count, &found.ranked(), &found.sample);
    set_message(&json);
    json.len()
}

/// How many files the last result holds: 1, or more when the input's parts
/// (a workbook's sheets into CSV) came back as a ZIP of a file each.
#[unsafe(no_mangle)]
pub extern "C" fn output_parts() -> usize {
    PARTS.with(|parts| parts.get())
}

#[unsafe(no_mangle)]
pub extern "C" fn output_ptr() -> *const u8 {
    OUTPUT.with(|output| output.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn output_len() -> usize {
    OUTPUT.with(|output| output.borrow().len())
}

#[unsafe(no_mangle)]
pub extern "C" fn warnings_ptr() -> *const u8 {
    WARNINGS.with(|warnings| warnings.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn warnings_len() -> usize {
    WARNINGS.with(|warnings| warnings.borrow().len())
}

#[unsafe(no_mangle)]
pub extern "C" fn report_ptr() -> *const u8 {
    REPORT.with(|report| report.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn report_len() -> usize {
    REPORT.with(|report| report.borrow().len())
}

#[unsafe(no_mangle)]
pub extern "C" fn message_ptr() -> *const u8 {
    MESSAGE.with(|message| message.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn message_len() -> usize {
    MESSAGE.with(|message| message.borrow().len())
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
#[unsafe(no_mangle)]
pub extern "C" fn aux_ptr() -> *const u8 {
    AUX.with(|aux| aux.borrow().as_ptr())
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
#[unsafe(no_mangle)]
pub extern "C" fn aux_len() -> usize {
    AUX.with(|aux| aux.borrow().len())
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// The status of a plan that needs more of the file first: the ranges
/// are in the aux buffer, a line each of `offset length`.
const NEED: u32 = 5;

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Starts planning the copy of a file of `length` bytes that stays with
/// the host. The host then calls `file_plan`, feeds what it asks for
/// with `file_feed`, and calls it again until it answers.
#[unsafe(no_mangle)]
pub extern "C" fn file_begin(length: f64) {
    media::file_begin(if length >= 0.0 { length as u64 } else { 0 });
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Gives the module the file's bytes at `offset`. 0, or 1 and why not.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)` with `len` bytes written, and
/// the host must not use or release it afterwards: the module owns it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn file_feed(offset: f64, ptr: *mut u8, len: usize) -> u32 {
    if ptr.is_null() {
        set_message("no bytes were fed");
        return FAILED;
    }
    // SAFETY: the caller upholds the contract above; `alloc` made this
    // buffer with exactly this length and capacity.
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) };
    match media::file_feed(
        if offset >= 0.0 {
            offset as u64
        } else {
            u64::MAX
        },
        bytes,
    ) {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Forgets the file begun.
#[unsafe(no_mangle)]
pub extern "C" fn file_end() {
    media::file_end();
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Plans the copy of the file begun from one container format to
/// another (or into its own), with `convert_with`'s options. Statuses
/// are `convert`'s, and one more: 5, the plan needs the ranges listed in
/// the aux buffer (`offset length` a line) fed first. Once converted, the
/// aux buffer lists the new file's pieces in order, a line each:
/// `copy offset length` for a range of the source the host copies
/// itself, `bytes length` for the next `length` bytes of the output
/// buffer. Losses, warnings and the message are `convert_with`'s.
///
/// # Safety
///
/// As `convert_with`, for the three pointer and length pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn file_plan(
    from_ptr: *const u8,
    from_len: usize,
    to_ptr: *const u8,
    to_len: usize,
    options_ptr: *const u8,
    options_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (from, to, options) = unsafe {
        (
            std::slice::from_raw_parts(from_ptr, from_len),
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(options_ptr, options_len),
        )
    };
    plan_copy(from, to, options)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
fn plan_copy(from: &[u8], to: &[u8], options_text: &[u8]) -> u32 {
    reset();
    let known = registry::all_formats();
    let found = |id: &[u8]| {
        std::str::from_utf8(id)
            .map_err(|_| "format ids must be UTF-8".to_string())
            .and_then(|id| find_by_id(id, &known).map_err(|error| error.to_string()))
    };
    let (from, to) = match (found(from), found(to)) {
        (Ok(from), Ok(to)) => (from, to),
        (Err(message), _) | (_, Err(message)) => {
            set_message(&message);
            return UNKNOWN_FORMAT;
        }
    };
    let (options, given) = match parse_options(options_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            set_message(&message);
            return FAILED;
        }
    };
    let plan = match registry::plan(from, to, &PlanOptions::default(), false) {
        Ok(plan) => plan,
        Err(error) => {
            set_message(&error.to_string());
            return NO_PATH;
        }
    };
    let brand = sublime::converters::container::brand_of(to)
        .filter(|_| sublime::converters::container::is_container(from) && plan.hops.len() == 1);
    let Some(brand) = brand else {
        set_message(
            "only a copy between the containers with an index (mp4, mov, m4a, 3gp) is planned; the other copies are read through (file_stream)",
        );
        return NO_PATH;
    };
    let honoured = plan.options();
    let mut warnings: Vec<String> = given
        .iter()
        .filter(|setting| !honoured.iter().any(|other| other.same(setting)))
        .map(|setting| {
            format!(
                "{} has no effect on {} -> {}",
                setting.flag().trim_start_matches('-'),
                from.id,
                to.id
            )
        })
        .collect();
    let planned = match media::file_plan(brand, &options.copy) {
        Ok(planned) => planned,
        Err(sublime::converters::container::NotPlanned::Refused(refusal)) => {
            // As `convert_with` reports it: the refusal in the report,
            // and in a page's words as the message.
            set_message(&refusal_message(&refusal));
            let report = Report {
                error: Some(refusal),
                ..Report::default()
            };
            REPORT.with(|buffer| *buffer.borrow_mut() = report.json().into_bytes());
            return FAILED;
        }
        Err(error) => {
            set_message(&error.to_string());
            return FAILED;
        }
    };
    let (pieces, notes) = match planned {
        media::Planned::Need(ranges) => {
            let lines: Vec<String> = ranges
                .iter()
                .map(|(offset, length)| format!("{offset} {length}"))
                .collect();
            AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
            return NEED;
        }
        media::Planned::Done(pieces, notes) => (pieces, notes),
    };
    let mut lines = Vec::with_capacity(pieces.pieces.len());
    let mut output = Vec::new();
    for piece in pieces.pieces {
        match piece {
            sublime::io::isobmff::remux::Piece::Bytes(bytes) => {
                lines.push(format!("bytes {}", bytes.len()));
                output.extend_from_slice(&bytes);
            }
            sublime::io::isobmff::remux::Piece::Copy { offset, length } => {
                lines.push(format!("copy {offset} {length}"));
            }
        }
    }
    AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    PARTS.with(|cell| cell.set(1));
    warnings.extend(notes.warnings.iter().map(|warning| one_line(warning)));
    WARNINGS.with(|buffer| *buffer.borrow_mut() = warnings.join("\n").into_bytes());
    let report = Report {
        losses: notes.losses.iter().map(|loss| one_line(loss)).collect(),
        ..Report::default()
    };
    REPORT.with(|buffer| *buffer.borrow_mut() = report.json().into_bytes());
    let always = plan.worst_fidelity() == sublime::converter::FidelityKind::Lossy;
    finish_message(plan.loss_descriptions().join("; "), &report.losses, always)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Copies the file begun out of a container that has no index to plan a
/// copy from (Matroska, WebM, Ogg, MPEG-TS, a FLAC file) into any
/// container its pairs write, and out of MP4, MOV, M4A or 3GP into
/// those (by its index, then its samples), by reading it through: the
/// host calls this again and
/// again, and each answer says what to do before the next call. The
/// arguments are `convert_with`'s formats and options, read by the
/// first call only; `keep` (0 or 1) says whether the new file's pieces
/// are handed over or the pass only measures it (its size, what it
/// says, what to write over its start), and `least` is the least bytes
/// of a frame handed over as a range of the source rather than as
/// bytes (0: none is).
///
/// 5: not done. The aux buffer holds, a line each and in order, the
/// pieces of the new file made by this call (`bytes length`: the next
/// `length` bytes of the output buffer; `copy offset length`: a range
/// of the source), then `need offset length` when that range of the
/// source is to be fed (`file_feed`) before the next call. Any other
/// status is `convert_with`'s, with its message, warnings and losses,
/// and ends the copy: for a converted file the aux buffer holds the
/// last pieces, then `patch offset length` lines (the next `length`
/// bytes of the output buffer are written over the new file at
/// `offset`), then `size length`, the new file's, `read bytes peak`
/// (what was fed of the source, and the most held at once) and
/// `ranges count bytes` (how many of the pieces were ranges of the
/// source, and the bytes they stand for). The bytes are the ones
/// `convert_with` writes for the same file and options.
///
/// # Safety
///
/// As `convert_with`, for the three pointer and length pairs.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn file_stream(
    from_ptr: *const u8,
    from_len: usize,
    to_ptr: *const u8,
    to_len: usize,
    options_ptr: *const u8,
    options_len: usize,
    keep: u32,
    least: u32,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (from, to, options) = unsafe {
        (
            std::slice::from_raw_parts(from_ptr, from_len),
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(options_ptr, options_len),
        )
    };
    stream_copy(from, to, options, keep != 0, least as usize)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
thread_local! {
    /// What the first call of a copy read through settled for its last:
    /// the warnings of options that do nothing, what the path is
    /// declared to lose, and whether it always loses.
    static STREAMED: RefCell<(Vec<String>, String, bool)> =
        const { RefCell::new((Vec::new(), String::new(), false)) };
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Starts the copy `file_stream` runs: `Ok` once it is running, or the
/// status that ends it, the message set.
fn stream_start(
    from: &[u8],
    to: &[u8],
    options_text: &[u8],
    keep: bool,
    least: usize,
) -> Result<(), u32> {
    let known = registry::all_formats();
    let found = |id: &[u8]| {
        std::str::from_utf8(id)
            .map_err(|_| "format ids must be UTF-8".to_string())
            .and_then(|id| find_by_id(id, &known).map_err(|error| error.to_string()))
    };
    let (from, to) = match (found(from), found(to)) {
        (Ok(from), Ok(to)) => (from, to),
        (Err(message), _) | (_, Err(message)) => {
            set_message(&message);
            return Err(UNKNOWN_FORMAT);
        }
    };
    let (options, given) = match parse_options(options_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            set_message(&message);
            return Err(FAILED);
        }
    };
    let optioned = options.resize.is_set() || options.copy.is_set();
    let copy = &options.copy;
    let plan = match registry::plan_with(from, to, &PlanOptions::default(), optioned, copy, true) {
        Ok(plan) => plan,
        Err(error @ (PlanError::NoPath { .. } | PlanError::Refused(_))) => {
            set_message(&error.to_string());
            return Err(NO_PATH);
        }
        Err(error) => {
            set_message(&error.to_string());
            return Err(FAILED);
        }
    };
    let running = plan.hops.len() == 1 && media::stream_open(from, to, &options.copy, keep, least);
    if !running {
        set_message(&format!(
            "a copy of {} into {} is not made without holding the file: remux copies between mp4, mov, m4a and 3gp by their index, and out of mkv, webm, ogg, opus, ts, flac, mp3, aac, mp4, mov, m4a and 3gp into the other containers by reading them through; convert this file whole",
            from.id, to.id
        ));
        return Err(NO_PATH);
    }
    let honoured = plan.options();
    let unused: Vec<String> = given
        .iter()
        .filter(|setting| !honoured.iter().any(|other| other.same(setting)))
        .map(|setting| {
            format!(
                "{} has no effect on {} -> {}",
                setting.flag().trim_start_matches('-'),
                from.id,
                to.id
            )
        })
        .collect();
    let always = plan.worst_fidelity() == sublime::converter::FidelityKind::Lossy;
    let declared = plan.loss_descriptions().join("; ");
    STREAMED.with(|streamed| *streamed.borrow_mut() = (unused, declared, always));
    Ok(())
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
fn stream_copy(from: &[u8], to: &[u8], options_text: &[u8], keep: bool, least: usize) -> u32 {
    reset();
    if !media::stream_running()
        && let Err(status) = stream_start(from, to, options_text, keep, least)
    {
        return status;
    }
    let round = match media::stream_advance() {
        Ok(round) => round,
        Err(failed) => {
            let (mut warnings, _, _) = STREAMED.with(|streamed| streamed.take());
            warnings.extend(failed.warnings.iter().map(|warning| one_line(warning)));
            WARNINGS.with(|buffer| *buffer.borrow_mut() = warnings.join("\n").into_bytes());
            // As `convert_with` reports a failure: what was lost before
            // it and, for a copy refused for streams the target cannot
            // hold, the refusal, and in a page's words as the message.
            let report = Report {
                losses: failed.losses.iter().map(|loss| one_line(loss)).collect(),
                error: failed.refusal.as_deref().cloned(),
                ..Report::default()
            };
            REPORT.with(|buffer| *buffer.borrow_mut() = report.json().into_bytes());
            match failed.refusal.as_deref() {
                Some(refusal) => set_message(&refusal_message(refusal)),
                None => set_message(&failed.error.to_string()),
            }
            return FAILED;
        }
    };
    let mut lines = Vec::with_capacity(round.pieces.len() + 4);
    for piece in &round.pieces {
        match piece {
            sublime::media::stream::slices::Piece::Bytes(length) => {
                lines.push(format!("bytes {length}"));
            }
            sublime::media::stream::slices::Piece::Copy { offset, length } => {
                lines.push(format!("copy {offset} {length}"));
            }
        }
    }
    let mut output = round.bytes;
    if let Some((offset, length)) = round.need {
        lines.push(format!("need {offset} {length}"));
    }
    let Some(media::Done {
        outcome,
        read,
        held,
        ranges,
        range_bytes,
    }) = round.done
    else {
        AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
        OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
        return NEED;
    };
    for (offset, bytes) in &outcome.amendments {
        lines.push(format!("patch {offset} {}", bytes.len()));
        output.extend_from_slice(bytes);
    }
    lines.push(format!("size {}", outcome.size));
    lines.push(format!("read {read} {held}"));
    lines.push(format!("ranges {ranges} {range_bytes}"));
    AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    PARTS.with(|cell| cell.set(1));
    let (mut warnings, declared, always) = STREAMED.with(|streamed| streamed.take());
    warnings.extend(outcome.warnings.iter().map(|warning| one_line(warning)));
    WARNINGS.with(|buffer| *buffer.borrow_mut() = warnings.join("\n").into_bytes());
    let report = Report {
        losses: outcome.losses.iter().map(|loss| one_line(loss)).collect(),
        ..Report::default()
    };
    REPORT.with(|buffer| *buffer.borrow_mut() = report.json().into_bytes());
    finish_message(declared, &report.losses, always)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Describes the file begun (`file_begin`, `file_feed`): 0 and JSON in
/// the message buffer (`media.rs`'s `describe`: brand, duration, tracks
/// with codec, size, rotation, sample rate, sample and key frame counts,
/// and tags), 5 and the ranges to feed first in the aux buffer, as
/// `file_plan` asks for them, or 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn file_info() -> u32 {
    reset();
    match media::file_info() {
        Ok(Ok(json)) => {
            set_message(&json);
            0
        }
        Ok(Err(ranges)) => {
            let lines: Vec<String> = ranges
                .iter()
                .map(|(offset, length)| format!("{offset} {length}"))
                .collect();
            AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
            NEED
        }
        Err(error) => {
            set_message(&error.to_string());
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// The text the host wrote at `ptr`.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory
/// from `alloc` and keeps alive for the whole call.
unsafe fn host_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, String> {
    // SAFETY: the caller upholds the contract above.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|_| "options must be UTF-8".to_string())
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// A count or a number from a media call, or -1 with the reason in the
/// message buffer.
fn handle_or_message(result: Result<usize, String>) -> i32 {
    match result {
        Ok(handle) => handle as i32,
        Err(message) => {
            set_message(&message);
            -1
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// 0 for a media call that did what it was asked, or 1 with the reason
/// in the message buffer.
fn done_or_message(result: Result<(), String>) -> u32 {
    match result {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Opens a push muxer: lines of `format=mp4|mov|m4a`,
/// `layout=end|reserve|fragmented`, `reserve=<bytes>` (the room for the
/// index, for `reserve`), `fragment=<milliseconds>` (a piece's length,
/// for `fragmented`), and `tag.NAME=value`. Returns its number, or -1
/// and why not in the message buffer.
///
/// # Safety
///
/// The pointer and length must describe a region the host wrote into
/// memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mux_open(options_ptr: *const u8, options_len: usize) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let text = unsafe { host_text(options_ptr, options_len) };
    handle_or_message(text.and_then(media::mux_open))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Adds a track to muxer `handle` from a WebCodecs decoder config: lines
/// of `codec=` (the codec string), `width=` and `height=` (`codedWidth`,
/// `codedHeight`), `rotation=`, `sampleRate=`, `channels=`
/// (`numberOfChannels`), and optionally `timescale=`, `language=`,
/// `name=`; and the config's `description` bytes (none: a length of 0).
/// Returns the track's number, or -1 and why not.
///
/// # Safety
///
/// Both pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mux_track(
    handle: u32,
    options_ptr: *const u8,
    options_len: usize,
    description_ptr: *const u8,
    description_len: usize,
) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let (text, description) = unsafe {
        (
            host_text(options_ptr, options_len),
            std::slice::from_raw_parts(description_ptr, description_len),
        )
    };
    handle_or_message(text.and_then(|text| media::mux_track(handle as usize, text, description)))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Adds a subtitle track to muxer `handle`, before its first chunk:
/// lines of `codec=` (`text`, the default, or `webvtt`), `language=`,
/// `name=`, `default=true`, `forced=true`. Returns the track's number, or
/// -1 and why not.
///
/// # Safety
///
/// The pointer and length must describe a region the host wrote into
/// memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mux_subtitles(
    handle: u32,
    options_ptr: *const u8,
    options_len: usize,
) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let text = unsafe { host_text(options_ptr, options_len) };
    handle_or_message(text.and_then(|text| media::mux_subtitles(handle as usize, text)))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Gives subtitle track `track` of muxer `handle` cues, laid out as
/// `text.rs` says; any time before `mux_finish`, in order of their start
/// from one call to the next. Nothing is written by it. 0, or 1 and why
/// not.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory
/// from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mux_cues(handle: u32, track: u32, ptr: *const u8, len: usize) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let cues = unsafe { std::slice::from_raw_parts(ptr, len) };
    done_or_message(media::mux_cues(handle as usize, track as usize, cues))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// The cues of subtitle track `track` (its place among the tracks) of
/// opened file `handle`, from its packets as the host read them: both
/// laid out as `text.rs` says, the cues in the output buffer. 0, or 1 and
/// why not.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory
/// from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn demux_text(handle: u32, track: u32, ptr: *const u8, len: usize) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let packets = unsafe { std::slice::from_raw_parts(ptr, len) };
    let cues = demux::text(handle as usize, track as usize, packets);
    done_or_message(cues.map(|cues| OUTPUT.with(|buffer| *buffer.borrow_mut() = cues)))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// 1 when muxer `handle` writes chunks in the order they come, so the
/// host may write a chunk's bytes itself and pass only its size
/// (`mux_chunk` with no data); 0 when it gathers them (the fragmented
/// layout) and needs the bytes; -1 for no such muxer.
#[unsafe(no_mangle)]
pub extern "C" fn mux_takes_sizes(handle: u32) -> i32 {
    handle_or_message(media::mux_takes_sizes(handle as usize).map(usize::from))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Gives muxer `handle` a chunk of track `track`. `timestamp`, `decode`
/// and `duration` are microseconds, as WebCodecs counts; `decode` is NaN
/// when the chunk is decoded when it is shown (no B-frames), and
/// `duration` NaN when the chunk states none. `key` is 1 for a key
/// chunk. With `data_len` 0 the chunk's `size` alone is given, and the
/// host writes the chunk's bytes itself, after the bytes this call
/// leaves in the output buffer (the start of the file, before the first
/// chunk; nothing after). Otherwise the bytes are at `data_ptr` and the
/// output buffer holds what there is to write now. Returns 0, or 1 and
/// why not in the message buffer.
///
/// # Safety
///
/// `data_ptr` and `data_len` must describe a region the host wrote into
/// memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn mux_chunk(
    handle: u32,
    track: u32,
    data_ptr: *const u8,
    data_len: usize,
    size: f64,
    timestamp: f64,
    decode: f64,
    duration: f64,
    key: u32,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let data = (data_len > 0).then(|| unsafe { std::slice::from_raw_parts(data_ptr, data_len) });
    let time = media::ChunkTime {
        timestamp,
        decode,
        duration,
        key: key != 0,
    };
    let size = if size >= 0.0 { size as u64 } else { 0 };
    let mut output = Vec::new();
    let result = media::mux_chunk(
        handle as usize,
        track as usize,
        data,
        size,
        &time,
        &mut output,
    );
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    match result {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Ends muxer `handle`'s file. The output buffer holds what is left to
/// write at the file's end and then the bytes of each patch; the aux
/// buffer says which is which, a line each: `tail length`, then
/// `patch offset length` for bytes to write over the file from `offset`
/// (the media's length, and with `reserve` the index), then with
/// `layout=front` `insert offset length` for the index, to be put in at
/// `offset` once the patches are written, moving what follows, and
/// `index last` when the index went after the media. Warnings are read
/// as `convert_with`'s. The muxer is gone afterwards. Returns 0, or 1
/// and why not.
#[unsafe(no_mangle)]
pub extern "C" fn mux_finish(handle: u32) -> u32 {
    reset();
    let mut output = Vec::new();
    let finished = match media::mux_finish(handle as usize, &mut output) {
        Ok(finished) => finished,
        Err(message) => {
            set_message(&message);
            return FAILED;
        }
    };
    let mut lines = vec![format!("tail {}", output.len())];
    for patch in &finished.patches {
        lines.push(format!("patch {} {}", patch.offset, patch.bytes.len()));
        output.extend_from_slice(&patch.bytes);
    }
    if let Some(insert) = &finished.insert {
        lines.push(format!("insert {} {}", insert.offset, insert.bytes.len()));
        output.extend_from_slice(&insert.bytes);
    }
    if finished.index_last {
        lines.push("index last".to_string());
    }
    AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    let warnings: Vec<String> = finished
        .warnings
        .iter()
        .map(|warning| one_line(warning))
        .collect();
    WARNINGS.with(|buffer| *buffer.borrow_mut() = warnings.join("\n").into_bytes());
    0
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Gives track `track` of muxer `handle` its encoder's padding:
/// `samples` of a channel (a video track's ticks) after the last that
/// are not to be shown. Any time before `mux_finish`. 0, or 1 and why
/// not.
#[unsafe(no_mangle)]
pub extern "C" fn mux_padding(handle: u32, track: u32, samples: f64) -> u32 {
    let samples = if samples >= 0.0 { samples as u64 } else { 0 };
    done_or_message(media::mux_padding(handle as usize, track as usize, samples))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Adds a sample description to track `track` of muxer `handle` beside
/// its own, for chunks another encoder made: the lines and the
/// `description` bytes `mux_track` takes. Returns its number, from 1 (the
/// track's own), or -1 and why not.
///
/// # Safety
///
/// Both pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mux_description(
    handle: u32,
    track: u32,
    options_ptr: *const u8,
    options_len: usize,
    description_ptr: *const u8,
    description_len: usize,
) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let (text, description) = unsafe {
        (
            host_text(options_ptr, options_len),
            std::slice::from_raw_parts(description_ptr, description_len),
        )
    };
    handle_or_message(text.and_then(|text| {
        media::mux_description(handle as usize, track as usize, text, description)
    }))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Says which description (from 1) the chunks of track `track` to come
/// are coded as. 0, or 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn mux_use(handle: u32, track: u32, number: u32) -> u32 {
    done_or_message(media::mux_use(handle as usize, track as usize, number))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Gives muxer `handle` a cover picture (the bytes of a JPEG or a PNG),
/// before the first chunk. 0, or 1 and why not.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory
/// from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mux_cover(handle: u32, ptr: *const u8, len: usize) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let data = unsafe { std::slice::from_raw_parts(ptr, len) };
    done_or_message(media::mux_cover(handle as usize, data))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// What a video codec's configuration says (`bitstream.rs`'s `describe`):
/// the codec string and the `description` bytes in, JSON in the message
/// buffer out. 0, or 1 and why not.
///
/// # Safety
///
/// Both pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn video_config(
    codec_ptr: *const u8,
    codec_len: usize,
    description_ptr: *const u8,
    description_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (codec, description) = unsafe {
        (
            host_text(codec_ptr, codec_len),
            std::slice::from_raw_parts(description_ptr, description_len),
        )
    };
    done_or_message(
        codec
            .and_then(|codec| bitstream::describe(codec, description))
            .map(|json| set_message(&json)),
    )
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// The `description` of the stream whose first key frame is given
/// (`bitstream.rs`'s `record`), in the output buffer. 0, or 1 and why
/// not.
///
/// # Safety
///
/// Both pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn video_description(
    codec_ptr: *const u8,
    codec_len: usize,
    frame_ptr: *const u8,
    frame_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let (codec, frame) = unsafe {
        (
            host_text(codec_ptr, codec_len),
            std::slice::from_raw_parts(frame_ptr, frame_len),
        )
    };
    done_or_message(
        codec
            .and_then(|codec| bitstream::record(codec, frame))
            .map(|record| OUTPUT.with(|buffer| *buffer.borrow_mut() = record)),
    )
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Drops muxer `handle` without finishing its file.
#[unsafe(no_mangle)]
pub extern "C" fn mux_close(handle: u32) {
    media::mux_close(handle as usize);
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Opens a file of `length` bytes that stays with the host for its
/// packets (`demux.rs`). A handle, or -1 and the error's JSON in the
/// message buffer. The host then calls `demux_advance`, feeding what it
/// asks for with `demux_feed`, until it answers.
#[unsafe(no_mangle)]
pub extern "C" fn demux_open(length: f64) -> i32 {
    let length = if length >= 0.0 { length as u64 } else { 0 };
    match demux::open(length) {
        Ok(handle) => i32::try_from(handle).unwrap_or(-1),
        Err(json) => {
            set_message(&json);
            -1
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Gives file `handle` its bytes at `offset`. 0, or 1 and why not.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)` with `len` bytes written, and
/// the host must not use or release it afterwards: the module owns it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn demux_feed(handle: u32, offset: f64, ptr: *mut u8, len: usize) -> u32 {
    if ptr.is_null() {
        set_message("no bytes were fed");
        return FAILED;
    }
    // SAFETY: the caller upholds the contract above; `alloc` made this
    // buffer with exactly this length and capacity.
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) };
    let offset = if offset >= 0.0 {
        offset as u64
    } else {
        u64::MAX
    };
    match demux::feed(handle as usize, offset, bytes) {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// What a demuxer's step answered, for the host: 0 and JSON in the
/// message buffer, 5 and the ranges to feed first in the aux buffer
/// (`offset length` a line), or 1 and the error's JSON
/// (`{"code","message"}`; `code` one of `damaged`, `not-video`,
/// `container-unsupported` with `container`, `failed`).
fn demux_answer(answer: demux::Answer) -> u32 {
    match answer {
        demux::Answer::Ready(json) => {
            set_message(&json);
            0
        }
        demux::Answer::Need(ranges) => {
            let lines: Vec<String> = ranges
                .iter()
                .map(|(offset, length)| format!("{offset} {length}"))
                .collect();
            AUX.with(|aux| *aux.borrow_mut() = lines.join("\n").into_bytes());
            NEED
        }
        demux::Answer::Failed(json) => {
            set_message(&json);
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Reads the index of file `handle` and describes it (`demux.rs`'s
/// `describe`); answers as `demux_answer` says.
#[unsafe(no_mangle)]
pub extern "C" fn demux_advance(handle: u32) -> u32 {
    demux_answer(demux::advance(handle as usize))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Checks the flags of track `track` of file `handle` against its
/// samples: `level` 0 as the container says, 1 the key samples read, 2
/// every sample read. Answers as `demux_answer` says, with
/// `{"flagsFrom"}` once done.
#[unsafe(no_mangle)]
pub extern "C" fn demux_verify(handle: u32, track: u32, level: u32) -> u32 {
    let level = match level {
        0 => "container",
        1 => "keys",
        _ => "all",
    };
    demux_answer(demux::verify(handle as usize, track as usize, level))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// The sample index of track `track` of file `handle`: 0, the columns in
/// the output buffer (`demux.rs`'s `index` lays them out) and what is
/// counted once as JSON in the message buffer; or 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn demux_index(handle: u32, track: u32) -> u32 {
    let mut output = Vec::new();
    let answer = demux::index(handle as usize, track as usize, &mut output);
    match answer {
        Ok(json) => {
            OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
            set_message(&json);
            0
        }
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Where samples `first` to `first + count - 1` of track `track` of
/// file `handle` lie: twelve bytes each in the output buffer, an offset
/// (a 64-bit float) and a size (32 bits), little-endian. Returns how
/// many there are.
#[unsafe(no_mangle)]
pub extern "C" fn demux_ranges(handle: u32, track: u32, first: u32, count: u32) -> u32 {
    let mut output = Vec::new();
    demux::ranges(
        handle as usize,
        track as usize,
        first as usize,
        count as usize,
        &mut output,
    );
    let found = output.len() / 12;
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    u32::try_from(found).unwrap_or(u32::MAX)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Reads file `handle`, a Matroska, WebM or MPEG-TS file, on for its
/// index: to its end when `track` is negative, else until `samples`
/// samples of track `track` are indexed. Answers as `demux_answer`
/// says, with the file described as far as it is read once done (as
/// `demux_advance` describes it). A file of the MP4 family is done at
/// once.
#[unsafe(no_mangle)]
pub extern "C" fn demux_scan(handle: u32, track: i32, samples: u32) -> u32 {
    let until = usize::try_from(track)
        .ok()
        .map(|track| (track, samples as usize));
    demux_answer(demux::scan(handle as usize, until))
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Reads packets `first` to `first + count - 1` of track `track` of
/// file `handle` that are not runs of the file (`demux.rs`'s `fetch`).
/// Answers as `demux_answer` says: once done `{"count"}`, and the
/// packets in the output buffer (`demux.rs`'s `packets_out` lays them
/// out), fewer than asked where they pass 32 MiB.
#[unsafe(no_mangle)]
pub extern "C" fn demux_fetch(handle: u32, track: u32, first: u32, count: u32) -> u32 {
    let mut output = Vec::new();
    let answer = demux::fetch(
        handle as usize,
        track as usize,
        first as usize,
        count as usize,
        None,
        &mut output,
    );
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    demux_answer(answer)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// As `demux_fetch`, but from the key frame the file's Cues name last
/// at or before `ticks` (the track's timescale), for a file whose index
/// is not read yet.
#[unsafe(no_mangle)]
pub extern "C" fn demux_fetch_from(handle: u32, track: u32, ticks: f64, count: u32) -> u32 {
    let mut output = Vec::new();
    let ticks = if ticks.is_finite() { ticks as i64 } else { 0 };
    let answer = demux::fetch(
        handle as usize,
        track as usize,
        0,
        count as usize,
        Some(ticks),
        &mut output,
    );
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    demux_answer(answer)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// When the key frames of track `track` of file `handle` are shown, as
/// a Matroska file's Cues say: 64-bit floats in the output buffer,
/// little-endian, in the track's timescale. Returns how many there are.
#[unsafe(no_mangle)]
pub extern "C" fn demux_cues(handle: u32, track: u32) -> u32 {
    let mut output = Vec::new();
    demux::cues(handle as usize, track as usize, &mut output);
    let found = output.len() / 8;
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    u32::try_from(found).unwrap_or(u32::MAX)
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
/// Drops file `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn demux_close(handle: u32) {
    demux::close(handle as usize);
}

#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
/// Opens an AAC encoder of `channels` at `sample_rate` with `options`
/// as `encode_audio` takes them (`quality`, `bitrate`, `effort`). Its
/// number, with the AudioSpecificConfig in the output buffer and
/// `delay frame` (samples of a channel) in the message buffer; or -1
/// and why not.
///
/// # Safety
///
/// `options_ptr` and `options_len` must describe a region the host
/// wrote into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aac_open(
    sample_rate: u32,
    channels: u32,
    options_ptr: *const u8,
    options_len: usize,
) -> i32 {
    reset();
    // SAFETY: the caller upholds the contract above.
    let options = unsafe { std::slice::from_raw_parts(options_ptr, options_len) };
    let opened = parse_options(options).and_then(|(options, _)| {
        encode::open(
            sample_rate,
            channels,
            options.quality,
            options.bitrate,
            options.effort,
        )
    });
    match opened {
        Ok((handle, config)) => {
            OUTPUT.with(|output| *output.borrow_mut() = config.to_vec());
            set_message(&format!(
                "{} {}",
                sublime::io::aacenc::PRIMING,
                sublime::io::aacenc::FRAME
            ));
            i32::try_from(handle).unwrap_or(-1)
        }
        Err(message) => {
            set_message(&message);
            -1
        }
    }
}

#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
/// Encodes `frames` samples of each channel with encoder `handle`: 32-bit
/// floats, little-endian, a channel after another. The packets made go
/// to the output buffer, each behind its length (four bytes,
/// little-endian). 0, or 1 and why not.
///
/// # Safety
///
/// `samples_ptr` and `samples_len` must describe a region the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aac_encode(
    handle: u32,
    samples_ptr: *const u8,
    samples_len: usize,
    frames: u32,
) -> u32 {
    reset();
    // SAFETY: the caller upholds the contract above.
    let samples = unsafe { std::slice::from_raw_parts(samples_ptr, samples_len) };
    let mut output = Vec::new();
    let result = encode::encode(handle as usize, samples, frames as usize, &mut output);
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    match result {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
/// Ends encoder `handle`'s stream: the last packets in the output
/// buffer as `aac_encode` leaves them, the padding (samples of a channel
/// at the end that are not the host's) in the message buffer. The
/// encoder is gone afterwards. 0, or 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn aac_finish(handle: u32) -> u32 {
    reset();
    let mut output = Vec::new();
    let result = encode::finish(handle as usize, &mut output);
    OUTPUT.with(|buffer| *buffer.borrow_mut() = output);
    match result {
        Ok(padding) => {
            set_message(&padding.to_string());
            0
        }
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
/// Drops encoder `handle` without finishing its stream.
#[unsafe(no_mangle)]
pub extern "C" fn aac_close(handle: u32) {
    encode::close(handle as usize);
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Opens the animation in the `len` bytes at `ptr`, which the module takes
/// over (the host does not release them), refused when its canvas has more
/// than `most_pixels` (0: the module's own limit). Its number, with what it
/// is as JSON in the message buffer (`animation::open`); or -1 and why not,
/// as `{"code","message"}`.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)`, filled, and must not be used
/// again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn anim_open(ptr: *mut u8, len: usize, most_pixels: f64) -> i32 {
    reset();
    // SAFETY: the caller upholds the contract above: this is the vector
    // `alloc` forgot, now with its bytes written.
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) };
    let most_pixels = if most_pixels > 0.0 {
        most_pixels as u64
    } else {
        image_frames::MOST_PIXELS
    };
    match animation::open(bytes, most_pixels) {
        Ok((handle, info)) => {
            set_message(&info);
            i32::try_from(handle).unwrap_or(-1)
        }
        Err(message) => {
            set_message(&message);
            -1
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// The next frame of animation `handle`: 1 with its pixels in the output
/// buffer (RGBA, the whole canvas) and what is said of it as JSON in the
/// message buffer (`animation::next`), 0 after the last, 2 where the file is
/// broken and why, or 3 when there is no such animation.
#[unsafe(no_mangle)]
pub extern "C" fn anim_next(handle: u32) -> u32 {
    reset();
    let mut pixels = Vec::new();
    let (code, message) = match animation::next(handle as usize, &mut pixels) {
        Ok(animation::Next::Frame(said)) => (1, said),
        Ok(animation::Next::End) => (0, String::new()),
        Ok(animation::Next::Broken(why)) => (2, why),
        Err(message) => (3, message),
    };
    OUTPUT.with(|output| *output.borrow_mut() = pixels);
    set_message(&message);
    code
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Starts animation `handle` again. 0, or 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn anim_rewind(handle: u32) -> u32 {
    reset();
    match animation::rewind(handle as usize) {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Drops animation `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn anim_close(handle: u32) {
    animation::close(handle as usize);
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Opens an encoder of frames `width` by `height` as the format named at
/// `to_ptr` (`gif`, `apng` or `webp`), played `plays` times (0: without
/// end), of `frames` frames (0: not known). `options` are as
/// `convert_with`'s (`quality`, `dither`, `effort`); of `flags`, 1 says that
/// no frame has transparency and 2 that a frame the same as the one before
/// is left out. For a GIF, `colors` is the most of a palette (0: 256) and
/// `lossy` 0 to 200. The palette is RGBA, 4 bytes a colour, none for one of
/// the encoder's choosing. Its number, or -1 and why not.
///
/// # Safety
///
/// The three pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn frames_open(
    width: u32,
    height: u32,
    plays: u32,
    frames: u32,
    flags: u32,
    colors: u32,
    lossy: u32,
    to_ptr: *const u8,
    to_len: usize,
    options_ptr: *const u8,
    options_len: usize,
    palette_ptr: *const u8,
    palette_len: usize,
) -> i32 {
    reset();
    // SAFETY: the caller upholds the contract above.
    let (to, options, palette) = unsafe {
        (
            std::slice::from_raw_parts(to_ptr, to_len),
            std::slice::from_raw_parts(options_ptr, options_len),
            std::slice::from_raw_parts(palette_ptr, palette_len),
        )
    };
    let opened = parse_options(options).and_then(|(options, _)| {
        let options = image_frames::FrameOptions {
            plays,
            quality: options.quality,
            dither: options.dither.unwrap_or_default(),
            effort: options.effort.unwrap_or_default(),
            opaque: flags & 1 != 0,
            merges: flags & 2 != 0,
            colors: u16::try_from(colors).ok().filter(|colors| *colors > 0),
            lossy: lossy.min(200) as u8,
            palette: palette
                .chunks_exact(4)
                .map(|color| [color[0], color[1], color[2], color[3]])
                .collect(),
            frames: (frames > 0).then_some(frames),
        };
        let format = std::str::from_utf8(to).map_err(|error| error.to_string())?;
        animation::encoder(format, (width, height), &options)
    });
    match opened {
        Ok(handle) => i32::try_from(handle).unwrap_or(-1),
        Err(message) => {
            set_message(&message);
            -1
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Shows encoder `handle` the `len` bytes of RGBA pixels of a frame before
/// the first is added: a GIF then has one palette, for all it was shown. 0,
/// or 1 and why not.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory from
/// `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn frames_observe(handle: u32, ptr: *const u8, len: usize) -> u32 {
    reset();
    // SAFETY: the caller upholds the contract above.
    let pixels = unsafe { std::slice::from_raw_parts(ptr, len) };
    match animation::observe(handle as usize, pixels) {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Adds a frame to encoder `handle`: `len` bytes of RGBA pixels, shown for
/// `numerator / denominator` seconds, the same as the frame before outside
/// the rectangle given (a width of 0: not known). The bytes of the file it
/// completed are left in the output buffer. 0, or 1 and why not.
///
/// # Safety
///
/// `ptr` and `len` must describe a region the host wrote into memory from
/// `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn frames_add(
    handle: u32,
    ptr: *const u8,
    len: usize,
    numerator: u32,
    denominator: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> u32 {
    reset();
    // SAFETY: the caller upholds the contract above.
    let pixels = unsafe { std::slice::from_raw_parts(ptr, len) };
    let changed = sublime::image::animation::Rect {
        x,
        y,
        width,
        height,
    };
    let changed = (!changed.is_empty()).then_some(changed);
    let delay = sublime::image::animation::Delay::new(numerator, denominator);
    match animation::add(handle as usize, pixels, delay, changed) {
        Ok(bytes) => {
            OUTPUT.with(|output| *output.borrow_mut() = bytes);
            0
        }
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Ends encoder `handle`'s file: its last bytes in the output buffer, and
/// in the message buffer `{"patch":{"offset","bytes":[...]},"losses":[...]}`:
/// what to write over the file's start (null when nothing) and what the
/// format could not hold. 0, or 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn frames_finish(handle: u32) -> u32 {
    reset();
    match animation::finish(handle as usize) {
        Ok((bytes, patch, losses)) => {
            OUTPUT.with(|output| *output.borrow_mut() = bytes);
            let mut json = String::from("{\"patch\":");
            match patch {
                Some(patch) => json.push_str(&format!(
                    "{{\"offset\":{},\"bytes\":{:?}}}",
                    patch.offset, patch.bytes
                )),
                None => json.push_str("null"),
            }
            json.push_str(",\"losses\":[");
            for (index, loss) in losses.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(&mut json, loss);
            }
            json.push_str("]}");
            set_message(&json);
            0
        }
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
/// Drops encoder `handle` without ending its file.
#[unsafe(no_mangle)]
pub extern "C" fn frames_close(handle: u32) {
    animation::drop_encoder(handle as usize);
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
/// The fonts the host added, in order.
fn added_fonts() -> Vec<Arc<Font>> {
    FONTS.with(|fonts| {
        let fonts = fonts.borrow();
        fonts.iter().map(|added| Arc::clone(&added.font)).collect()
    })
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
/// Opens a PDF to draw pages from: a handle, or -1 and why not in the
/// message buffer. The message buffer otherwise holds
/// `{"pages":[[width,height],...]}`, each in points as it is shown.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)` with `len` bytes written, and
/// the host must not use or release it afterwards: the module owns it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdf_open(ptr: *mut u8, len: usize) -> i32 {
    if ptr.is_null() {
        set_message("no bytes were given");
        return -1;
    }
    // SAFETY: the caller upholds the contract above; `alloc` made this
    // buffer with exactly this length and capacity.
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) };
    let handle = match pages::open(bytes, added_fonts()) {
        Ok(handle) => handle,
        Err(message) => {
            set_message(&message);
            return -1;
        }
    };
    let mut json = String::from("{\"pages\":[");
    for page in 1..=pages::count(handle) {
        let (width, height) = pages::size(handle, page).unwrap_or((0.0, 0.0));
        if page > 1 {
            json.push(',');
        }
        json.push_str(&format!("[{width},{height}]"));
    }
    json.push_str("]}");
    set_message(&json);
    i32::try_from(handle).unwrap_or(-1)
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
/// Starts drawing page `page` (from 1) of an open PDF, sized by options
/// as `convert_with` takes them (`width`, `height`, `fit`, `scale`,
/// `dpi`): a drawing's handle, with `{"width","height"}` in pixels in the
/// message buffer, or -1 and why not there.
///
/// # Safety
///
/// The pointer and length must describe a region the host wrote into
/// memory from `alloc` and keeps alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pdf_draw(
    handle: u32,
    page: u32,
    options_ptr: *const u8,
    options_len: usize,
) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let options = unsafe { std::slice::from_raw_parts(options_ptr, options_len) };
    let drawn = parse_options(options).and_then(|(options, given)| {
        let is_sized = |setting: &&Setting| setting.resizes() || **setting == Setting::Dpi;
        if let Some(other) = given.iter().find(|setting| !is_sized(setting)) {
            return Err(format!("{} has no effect on a page drawn", other.name()));
        }
        if let Some(conflict) = options.resize.conflict() {
            return Err(conflict.replace("--", ""));
        }
        pages::draw(handle as usize, page as usize, &options, added_fonts())
    });
    match drawn {
        Ok((drawing, width, height)) => {
            set_message(&format!("{{\"width\":{width},\"height\":{height}}}"));
            i32::try_from(drawing).unwrap_or(-1)
        }
        Err(message) => {
            set_message(&message);
            -1
        }
    }
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
/// Draws a drawing's next rows: 0 it is done (its RGBA pixels in the
/// output buffer, `{"losses":[...]}` in the message buffer, and the handle
/// free again), 1 it failed (why is in the message buffer), 2 there is
/// more. A host that has moved on calls `pdf_stop` in place of the next.
#[unsafe(no_mangle)]
pub extern "C" fn pdf_step(drawing: u32) -> u32 {
    match pages::step(drawing as usize) {
        Ok(true) => 2,
        Ok(false) => {
            let (pixels, losses) = pages::take(drawing as usize).unwrap_or_default();
            OUTPUT.with(|output| *output.borrow_mut() = pixels);
            let mut json = String::from("{\"losses\":[");
            for (index, loss) in losses.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(&mut json, loss);
            }
            json.push_str("]}");
            set_message(&json);
            CONVERTED
        }
        Err(message) => {
            pages::stop(drawing as usize);
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
/// Drops a drawing that is not wanted any more.
#[unsafe(no_mangle)]
pub extern "C" fn pdf_stop(drawing: u32) {
    pages::stop(drawing as usize);
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
/// Closes a PDF. Drawings of its pages already started go on.
#[unsafe(no_mangle)]
pub extern "C" fn pdf_close(handle: u32) {
    pages::close(handle as usize);
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// What `decode_advance` answers: the reading wants bytes of the file
/// (`decode_need_offset`, `decode_need_length`), it has described the
/// file (the JSON in the message buffer), or a chunk is ready.
const DECODE_NEED: u32 = 5;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
const DECODE_INFO: u32 = 6;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
const DECODE_CHUNK: u32 = 7;

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// Opens the decoding of an audio file of `length` bytes that stays
/// with the host, from `start` to `end` seconds of its audio (NaN: the
/// start, the end), in chunks of `chunk_frames` frames (0: 65,536);
/// with `probe`, the file is described and nothing decoded. `track` is
/// the audio track of a file that has several, from one (0: the first).
/// A handle, or -1 and the error's JSON in the message buffer.
#[unsafe(no_mangle)]
pub extern "C" fn decode_open(
    length: f64,
    start: f64,
    end: f64,
    chunk_frames: u32,
    probe: u32,
    track: u32,
) -> i32 {
    match decode::open(length, start, end, chunk_frames, probe != 0, track) {
        Ok(handle) => i32::try_from(handle).unwrap_or(-1),
        Err(json) => {
            set_message(&json);
            -1
        }
    }
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// Gives decoding `handle` the file's bytes at `offset`: what
/// `decode_advance` asked for. 0, or 1 and why not.
///
/// # Safety
///
/// `ptr` must have come from `alloc(len)` with `len` bytes written, and
/// the host must not use or release it afterwards: the module owns it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn decode_feed(handle: u32, offset: f64, ptr: *mut u8, len: usize) -> u32 {
    if ptr.is_null() {
        set_message("no bytes were fed");
        return FAILED;
    }
    // SAFETY: the caller upholds the contract above; `alloc` made this
    // buffer with exactly this length and capacity.
    let bytes = unsafe { Vec::from_raw_parts(ptr, len, len.max(1)) };
    let offset = if offset >= 0.0 {
        offset as u64
    } else {
        u64::MAX
    };
    match decode::feed(handle as usize, offset, bytes) {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// Runs decoding `handle` to its next answer: 0 the span is decoded
/// whole (the message buffer holds `{"warnings":[...]}`, what is said
/// of the audio: HE-AAC decoded as its core, damaged packets), 1 it
/// failed (the message buffer holds
/// `{"code","message","codec"?}`, `code` one of `codec-unsupported`,
/// `damaged`, `not-audio`, `range-invalid`, `failed`), 5 feed the range
/// `decode_need_offset` and `decode_need_length` name, 6 the file is
/// described (the JSON in the message buffer), 7 a chunk is ready.
#[unsafe(no_mangle)]
pub extern "C" fn decode_advance(handle: u32) -> u32 {
    match decode::advance(handle as usize) {
        decode::Answer::Need => DECODE_NEED,
        decode::Answer::Info(json) => {
            set_message(&json);
            DECODE_INFO
        }
        decode::Answer::Chunk => DECODE_CHUNK,
        decode::Answer::Done(json) => {
            set_message(&json);
            CONVERTED
        }
        decode::Answer::Failed(json) => {
            set_message(&json);
            FAILED
        }
    }
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// The offset of the range decoding `handle` asked for.
#[unsafe(no_mangle)]
pub extern "C" fn decode_need_offset(handle: u32) -> f64 {
    decode::need(handle as usize).0 as f64
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// The length of the range decoding `handle` asked for.
#[unsafe(no_mangle)]
pub extern "C" fn decode_need_length(handle: u32) -> f64 {
    decode::need(handle as usize).1 as f64
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// The frames of the chunk ready.
#[unsafe(no_mangle)]
pub extern "C" fn decode_chunk_frames(handle: u32) -> u32 {
    u32::try_from(decode::chunk(handle as usize, 0).0).unwrap_or(0)
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// The frame of the audio the chunk ready starts at.
#[unsafe(no_mangle)]
pub extern "C" fn decode_chunk_at(handle: u32) -> f64 {
    decode::chunk(handle as usize, 0).1 as f64
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// Where channel `channel` of the chunk ready lies: `decode_chunk_frames`
/// 32-bit floats, good until the next call on the module.
#[unsafe(no_mangle)]
pub extern "C" fn decode_chunk_ptr(handle: u32, channel: u32) -> *const f32 {
    decode::chunk(handle as usize, channel as usize).2
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// Bytes of the file decoding `handle` was fed so far.
#[unsafe(no_mangle)]
pub extern "C" fn decode_read(handle: u32) -> f64 {
    decode::read(handle as usize).0 as f64
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// The most bytes of the file decoding `handle` held at once.
#[unsafe(no_mangle)]
pub extern "C" fn decode_held(handle: u32) -> f64 {
    decode::read(handle as usize).1 as f64
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
/// Drops decoding `handle`.
#[unsafe(no_mangle)]
pub extern "C" fn decode_close(handle: u32) {
    decode::close(handle as usize);
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
/// What `trace_step` answers while a run has more to do.
const TRACE_MORE: u32 = 5;

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
/// Reads a picture and holds it for tracing. Its number, with what its
/// reader warned of and lost in the warnings and the report as `convert`
/// leaves them; or -1 and why not in the message buffer.
///
/// # Safety
///
/// Both pointer and length pairs must describe regions the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn trace_open(
    from_ptr: *const u8,
    from_len: usize,
    input_ptr: *const u8,
    input_len: usize,
) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let (from, input) = unsafe {
        (
            std::slice::from_raw_parts(from_ptr, from_len),
            std::slice::from_raw_parts(input_ptr, input_len),
        )
    };
    reset();
    let options = ConvertOptions::default();
    let mut sink = Report::default();
    let mut context = Context::new(&mut sink, &options);
    let opened = std::str::from_utf8(from)
        .map_err(|_| "format ids must be UTF-8".to_string())
        .and_then(|from| {
            find_by_id(from, &registry::all_formats()).map_err(|error| error.to_string())
        })
        .and_then(|from| {
            image::reader_for(from.id)
                .ok_or_else(|| format!("{} is not an image format that is read", from.id))
        })
        .and_then(|reader| {
            image::open_tracer(reader, input, &mut context).map_err(|error| error.to_string())
        });
    WARNINGS.with(|warnings| *warnings.borrow_mut() = sink.warnings.join("\n").into_bytes());
    REPORT.with(|report| *report.borrow_mut() = sink.json().into_bytes());
    tracer_number(opened)
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
/// `trace_open` for pixels the host holds, as `encode_pixels` takes them.
///
/// # Safety
///
/// `pixels_ptr` and `pixels_len` must describe a region the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn trace_open_pixels(
    width: u32,
    height: u32,
    channels: u32,
    pixels_ptr: *const u8,
    pixels_len: usize,
) -> i32 {
    // SAFETY: the caller upholds the contract above.
    let pixels = unsafe { std::slice::from_raw_parts(pixels_ptr, pixels_len) };
    reset();
    let color = match channels {
        1 => ColorType::Gray,
        2 => ColorType::GrayAlpha,
        3 => ColorType::Rgb,
        4 => ColorType::Rgba,
        _ => {
            set_message("a pixel has 1 to 4 channels");
            return -1;
        }
    };
    let opened = image::open_tracer_of_pixels(pixels, width, height, color)
        .map_err(|error| error.to_string());
    tracer_number(opened)
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
fn tracer_number(opened: Result<sublime::trace::Tracer, String>) -> i32 {
    match opened.and_then(trace::open) {
        Ok(handle) => i32::try_from(handle).unwrap_or(-1),
        Err(message) => {
            set_message(&message);
            -1
        }
    }
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
/// Starts a run of tracer `handle` with `options` as `convert_with` takes
/// them (`shapes`, `colors`, `threshold`, `smoothing`, `corners`, `despeckle`), in
/// place of one under way. 0, or 1 and why not.
///
/// # Safety
///
/// `options_ptr` and `options_len` must describe a region the host wrote
/// into memory from `alloc` and keeps alive for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn trace_begin(
    handle: u32,
    options_ptr: *const u8,
    options_len: usize,
) -> u32 {
    // SAFETY: the caller upholds the contract above.
    let options = unsafe { std::slice::from_raw_parts(options_ptr, options_len) };
    reset();
    let begun = parse_options(options)
        .and_then(|(options, _)| trace::begin(handle as usize, &options.trace));
    match begun {
        Ok(()) => 0,
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
/// Carries tracer `handle`'s run on by some milliseconds' work:
/// `TRACE_MORE` (5) while there is more to do; 2 once it is done, with
/// the SVG in the output buffer, its size, colours and count of nodes as
/// JSON in the message buffer and its warnings in theirs; 1 and why not.
#[unsafe(no_mangle)]
pub extern "C" fn trace_step(handle: u32) -> u32 {
    reset();
    match trace::step(handle as usize) {
        Ok(None) => TRACE_MORE,
        Ok(Some(traced)) => {
            OUTPUT.with(|output| *output.borrow_mut() = traced.svg);
            let warnings = traced.warnings.join("\n").into_bytes();
            WARNINGS.with(|buffer| *buffer.borrow_mut() = warnings);
            set_message(&traced.facts);
            CONVERTED_WITH_LOSS
        }
        Err(message) => {
            set_message(&message);
            FAILED
        }
    }
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
/// Lets go of tracer `handle`'s picture.
#[unsafe(no_mangle)]
pub extern "C" fn trace_close(handle: u32) {
    trace::close(handle as usize);
}

/// An option as JSON, for a host to build its controls from: `name` (the
/// key `convert_with` takes), `flag` (the command line's), `type`
/// (`integer` with `min` and `max`, `number` with `min`, which it must be
/// above, `choice` with `values`, `files`, or `text`),
/// `default` where there is one, and `description`.
fn option_json(json: &mut String, option: &Setting) {
    json.push_str("{\"name\":");
    json_string(json, option.name());
    json.push_str(",\"flag\":");
    json_string(json, option.flag());
    match option {
        Setting::Quality { default } => {
            json.push_str(",\"type\":\"integer\",\"min\":1,\"max\":100");
            // None where the writer is lossless without one.
            if *default > 0 {
                json.push_str(&format!(",\"default\":{default}"));
            }
        }
        Setting::Effort => {
            json.push_str(",\"type\":\"choice\",\"values\":[");
            for (index, effort) in [Effort::Fast, Effort::Balanced, Effort::Max]
                .iter()
                .enumerate()
            {
                if index > 0 {
                    json.push(',');
                }
                json_string(json, effort.name());
            }
            json.push_str("],\"default\":");
            json_string(json, Effort::default().name());
        }
        Setting::Dither => {
            json.push_str(",\"type\":\"choice\",\"values\":[");
            for (index, dither) in Dither::ALL.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(json, dither.name());
            }
            json.push_str("],\"default\":");
            json_string(json, Dither::default().name());
        }
        Setting::Page => json.push_str(",\"type\":\"integer\",\"min\":1"),
        Setting::Dpi => json.push_str(",\"type\":\"number\",\"min\":1,\"max\":10000,\"default\":150"),
        Setting::Width | Setting::Height => {
            json.push_str(&format!(
                ",\"type\":\"integer\",\"min\":1,\"max\":{}",
                sublime::limits::SIDE
            ));
        }
        Setting::Fit => {
            json.push_str(",\"type\":\"choice\",\"values\":[");
            for (index, fit) in size::Fit::ALL.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(json, fit.name());
            }
            json.push_str("],\"default\":");
            json_string(json, size::Fit::default().name());
        }
        Setting::Scale => json.push_str(",\"type\":\"number\",\"min\":0"),
        Setting::Bitrate => json.push_str(",\"type\":\"integer\",\"min\":8,\"max\":320"),
        Setting::Sheet
        | Setting::Delimiter
        | Setting::Font
        | Setting::Sizes
        | Setting::Pages => {
            json.push_str(",\"type\":\"text\"")
        }
        // An array of `{ file, bytes, language, name, default, forced }`.
        Setting::Subtitles => json.push_str(",\"type\":\"files\""),
        Setting::NoAudio
        | Setting::NoVideo
        | Setting::NoSubtitles
        | Setting::StripMetadata
        | Setting::DropUnsupported
        | Setting::AdtsTags => json.push_str(",\"type\":\"boolean\",\"default\":false"),
        Setting::AudioTrack | Setting::SubtitleTrack => {
            json.push_str(",\"type\":\"integer\",\"min\":1")
        }
        Setting::Rotate => {
            json.push_str(",\"type\":\"choice\",\"values\":[\"90\",\"180\",\"270\"]")
        }
        Setting::Start | Setting::End => json.push_str(",\"type\":\"time\""),
        Setting::Layout => {
            json.push_str(",\"type\":\"choice\",\"values\":[");
            for (index, layout) in copy_options::Layout::ALL.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(json, layout.name());
            }
            json.push_str("],\"default\":");
            json_string(json, copy_options::Layout::default().name());
        }
        Setting::Shapes => {
            json.push_str(",\"type\":\"choice\",\"values\":[");
            for (index, shapes) in tracing::Outline::ALL.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(json, shapes.name());
            }
            json.push_str("],\"default\":");
            json_string(json, tracing::Outline::default().name());
        }
        // `auto`, `bw`, or a count from `min` to `max`.
        Setting::Colors => json.push_str(&format!(
            ",\"type\":\"integer\",\"min\":{},\"max\":{},\"values\":[\"auto\",\"bw\"],\"default\":\"auto\"",
            tracing::MIN_COLORS,
            tracing::MAX_COLORS
        )),
        // `auto`, `local`, or a lightness.
        Setting::Threshold => json.push_str(
            ",\"type\":\"integer\",\"min\":0,\"max\":255,\"values\":[\"auto\",\"local\"],\"default\":\"auto\"",
        ),
        Setting::Smoothing => json.push_str(&format!(
            ",\"type\":\"integer\",\"min\":0,\"max\":100,\"default\":{}",
            tracing::DEFAULT_SMOOTHING
        )),
        Setting::Corners => json.push_str(&format!(
            ",\"type\":\"integer\",\"min\":0,\"max\":100,\"default\":{}",
            tracing::DEFAULT_CORNERS
        )),
        Setting::Despeckle => json.push_str(&format!(
            ",\"type\":\"integer\",\"min\":0,\"max\":{},\"default\":{}",
            tracing::MAX_DESPECKLE,
            tracing::DEFAULT_DESPECKLE
        )),
        // Its default differs by source: the description says which.
        Setting::Images => json.push_str(",\"type\":\"choice\",\"values\":[\"embed\",\"names\"]"),
        Setting::Codec => {
            json.push_str(",\"type\":\"choice\",\"values\":[");
            for (index, codec) in copy_options::AudioCodec::ALL.iter().enumerate() {
                if index > 0 {
                    json.push(',');
                }
                json_string(json, codec.name());
            }
            json.push_str("],\"default\":");
            json_string(json, copy_options::AudioCodec::default().name());
        }
    }
    json.push_str(",\"description\":");
    json_string(json, option.description());
    json.push('}');
}

/// Every format as JSON:
/// `[{"id","name","extensions":[...],"category","read_options":[...],"write_options":[...]}]`,
/// written into the message buffer. The options are those that mean
/// something when the format is read or written (`option_json`), less
/// the command line's `--font`, which names a file: here fonts are added
/// with `add_font`.
#[unsafe(no_mangle)]
pub extern "C" fn formats() -> usize {
    let mut json = String::from("[");
    for (index, format) in registry::all_formats().iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"id\":");
        json_string(&mut json, format.id);
        json.push_str(",\"name\":");
        json_string(&mut json, format.display_name);
        json.push_str(",\"extensions\":[");
        for (position, extension) in format.extensions.iter().enumerate() {
            if position > 0 {
                json.push(',');
            }
            json_string(&mut json, extension);
        }
        json.push_str("],\"category\":");
        json_string(
            &mut json,
            &format!("{:?}", format.category).to_ascii_lowercase(),
        );
        for (key, options) in [
            ("read_options", format.read_options),
            ("write_options", format.write_options),
        ] {
            json.push_str(&format!(",\"{key}\":["));
            // It names a file on disk, which a page has none of.
            let offered = options
                .iter()
                .filter(|option| !matches!(option, Setting::Font));
            for (position, option) in offered.enumerate() {
                if position > 0 {
                    json.push(',');
                }
                option_json(&mut json, option);
            }
            json.push(']');
        }
        json.push('}');
    }
    json.push(']');
    set_message(&json);
    json.len()
}

/// Every conversion path as JSON: `[{"from","to","fidelity"}]`.
#[unsafe(no_mangle)]
pub extern "C" fn paths() -> usize {
    let formats = registry::all_formats();
    let converters = registry::all_converters();
    let options = PlanOptions {
        strict: false,
        via: None,
    };
    let mut json = String::from("[");
    let mut first = true;
    for from in &formats {
        for to in &formats {
            if from == to {
                continue;
            }
            let Ok(plan) = planner::plan(converters, from, to, &options) else {
                continue;
            };
            if !first {
                json.push(',');
            }
            first = false;
            json.push_str("{\"from\":");
            json_string(&mut json, from.id);
            json.push_str(",\"to\":");
            json_string(&mut json, to.id);
            json.push_str(",\"fidelity\":");
            json_string(&mut json, plan.worst_fidelity().label());
            json.push('}');
        }
    }
    json.push(']');
    set_message(&json);
    json.len()
}

fn set_message(text: &str) {
    MESSAGE.with(|message| {
        let mut message = message.borrow_mut();
        message.clear();
        message.extend_from_slice(text.as_bytes());
    });
}

fn json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(out, format_args!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// The threaded module only (`sublime-threads.wasm`): how many threads the
/// host can run at once, which is as many as the writers then start. One
/// until it is called; `sublime-threads.js` calls it once after loading.
#[cfg(feature = "threads")]
#[unsafe(no_mangle)]
pub extern "C" fn set_threads(threads: usize) {
    sublime::threads::set_count(threads);
}

/// The full threaded module only (a bundle would gain the code to start
/// threads for it, which `media` never does), for the tests
/// (`wasm/threads-stress.mjs`):
/// `threads` threads at once (1 to 64), each asking `rounds` times (at
/// most 4,096) for a cleared block of 33 to 49 KiB (past what the
/// allocator keeps, so the C library's), kept until the end, and growing
/// a vector by 16 KiB, so that on a new instance the memory grows all the
/// while and a block may lie in pages another thread has just added,
/// a little past that thread's own: what the allocator must hand out
/// ready to fill and copy (see `allocator`). Returns how many cleared
/// blocks the threads found set at either end, which is none.
#[cfg(all(feature = "threads", not(feature = "trimmed")))]
#[unsafe(no_mangle)]
pub extern "C" fn stress_memory(threads: u32, rounds: u32) -> u32 {
    let threads = threads.clamp(1, 64) as usize;
    let rounds = rounds.min(4096) as usize;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|worker| {
                scope.spawn(move || {
                    let mut kept: Vec<Vec<u8>> = Vec::with_capacity(rounds + rounds / 64 + 1);
                    let mut grown: Vec<u8> = Vec::new();
                    let mut set = 0u32;
                    for round in 0..rounds {
                        let size = (33 << 10) + (worker * 7_919 + round * 104_729) % (16 << 10);
                        let block = vec![0u8; size];
                        set += u32::from(block[0] != 0) + u32::from(block[size - 1] != 0);
                        kept.push(block);
                        // Grown as vectors grow (each a block twice the
                        // last, its bytes copied), and kept at 1 MiB.
                        grown.resize(grown.len() + (16 << 10), round as u8);
                        if grown.len() >= 1 << 20 {
                            kept.push(std::mem::take(&mut grown));
                        }
                    }
                    set
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or(u32::MAX))
            .fold(0u32, u32::saturating_add)
    })
}

#[cfg(feature = "threads")]
#[global_allocator]
static ALLOCATOR: allocator::Cached = allocator::Cached;

/// The threaded module's allocator: small blocks kept in free lists that
/// threads do not share, in front of the C library's allocator.
///
/// The C library the threaded target links (`wasm32-wasip1-threads`) has
/// one heap behind one lock that spins. The HEVC encoder allocates about
/// fifteen million small blocks for a 12-megapixel picture, from every
/// thread at once, and on that lock its threads spent their time waiting:
/// sixteen threads took longer than four. The command line never met this,
/// since a desktop C library keeps a cache per thread.
///
/// So this does the same, with what the module has. Blocks of up to 32 KiB
/// go by size class into one of `SHARDS` sets of free lists; a thread uses
/// the set it was dealt when it first allocated, in turn, so threads alive
/// together have a set each (there are more sets than threads the host
/// runs). A freed block goes on its class's list in the freeing thread's
/// set and the next request of that class takes it from there; only an
/// empty list or a full one reaches the C library and its lock. Each set
/// has a lock of its own, which is free unless two threads were dealt the
/// same set, so nothing depends on a thread ending tidily: no destructor
/// runs, and a set outlives the threads that used it and serves the next.
///
/// What it holds back: at most `KEPT_BYTES` of each class in each set that
/// was ever that busy, returned to no one until the module is dropped.
///
/// It also keeps each thread's idea of the memory's size current
/// (`seen`). One thread grows the shared memory, and in V8 another goes on
/// believing the old size until it next enters a function: `memory.size`
/// says so, and `memory.fill` and `memory.copy`, which check their bounds
/// against that size, trap on the new pages ("memory access out of
/// bounds") though the pages are there and an ordinary store reaches them.
/// A thread that waited in the C library's allocator while another grew
/// the memory comes out with a block in the new pages and no function
/// entered since, and the caller's first act is to fill or copy into it.
/// `memory.grow(0)` brings the thread up to date, so every block leaves
/// here through `seen`, which asks for that when the block ends past what
/// the thread believes. For the same reason the C library never clears or
/// copies a block for this allocator (`calloc`, and `realloc` when it
/// moves one): it does so inside, after its lock and before `seen`, and
/// that `memory.fill` or `memory.copy` trapped the same way. Blocks are
/// cleared and moved here, after `seen`. `DOCS/benchmarks/wasm.md` has
/// the measurements.
///
/// The rest of this file's `unsafe`: an allocator is nothing else. Each
/// block is documented where it stands.
#[cfg(feature = "threads")]
mod allocator {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::{Cell, UnsafeCell};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Sets of free lists: twice the most threads the host runs at once.
    const SHARDS: usize = 64;
    /// The smallest block, which also holds the link of a free one.
    const SMALLEST: usize = 16;
    /// The largest block kept; larger ones go to the C library as they are.
    const LARGEST: usize = 32 << 10;
    /// Size classes: 16, 24, 32, 48, 64, 96, ... 32768 (each power of two and
    /// the step halfway to the next).
    const CLASSES: usize = 23;
    /// A block's alignment at most, to be kept: the C library's own.
    const ALIGNMENT: usize = 8;
    /// The bytes of one class a set keeps at most, and the fewest blocks.
    const KEPT_BYTES: usize = 64 << 10;
    const KEPT_LEAST: usize = 4;

    /// `block`, of `size` bytes, for a caller whose thread knows the memory
    /// reaches its end: the last step of every allocation (see the module's
    /// notes). The size is one load; the growth by nothing, which brings
    /// this thread's view up to date, happens only after another thread has
    /// grown the memory, a few times in a conversion.
    #[inline]
    fn seen(block: *mut u8, size: usize) -> *mut u8 {
        let end = (block as usize).wrapping_add(size);
        if end > core::arch::wasm32::memory_size::<0>() << 16 {
            core::arch::wasm32::memory_grow::<0>(0);
        }
        block
    }

    /// The allocator installed above, in the threaded module only.
    pub struct Cached;

    /// One set of free lists: the first free block of each class, and how many.
    struct Shard {
        locked: AtomicBool,
        lists: UnsafeCell<[(*mut u8, usize); CLASSES]>,
    }

    // SAFETY: `lists` is read and written only between `lock` and `unlock`,
    // which let one thread in at a time.
    unsafe impl Sync for Shard {}

    static SHARD_SETS: [Shard; SHARDS] = [const {
        Shard {
            locked: AtomicBool::new(false),
            lists: UnsafeCell::new([(std::ptr::null_mut(), 0); CLASSES]),
        }
    }; SHARDS];

    /// The next set to deal to a thread.
    static DEALT: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        /// This thread's set, or `usize::MAX` before its first allocation. A
        /// plain number: nothing to construct lazily and nothing to drop, so
        /// reading it never allocates.
        static MINE: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    /// The set this thread uses.
    fn shard() -> &'static Shard {
        let index = MINE.with(|mine| {
            if mine.get() == usize::MAX {
                mine.set(DEALT.fetch_add(1, Ordering::Relaxed) % SHARDS);
            }
            mine.get()
        });
        &SHARD_SETS[index]
    }

    impl Shard {
        fn lock(&self) {
            while self
                .locked
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                std::hint::spin_loop();
            }
        }

        fn unlock(&self) {
            self.locked.store(false, Ordering::Release);
        }
    }

    /// The class of a block of `size` bytes and that class's size, or `None`
    /// for a block this does not keep (too large, or aligned past `ALIGNMENT`).
    fn class_of(layout: Layout) -> Option<(usize, usize)> {
        if layout.size() > LARGEST || layout.align() > ALIGNMENT {
            return None;
        }
        let size = layout.size().max(SMALLEST);
        // The power of two at or above `size`, and the step below it.
        let bits = (usize::BITS - (size - 1).leading_zeros()) as usize;
        let half = 3 << (bits - 2);
        if size <= half {
            Some((2 * (bits - 4) - 1, half))
        } else {
            Some((2 * (bits - 4), 1 << bits))
        }
    }

    /// How a block of a class is asked of the C library and given back to it.
    fn class_layout(size: usize) -> Layout {
        // SAFETY: `size` is a class size (16 to 32768) and the alignment a
        // power of two below it, so the layout is valid.
        unsafe { Layout::from_size_align_unchecked(size, ALIGNMENT) }
    }

    // SAFETY: every block handed out is either the C library's own for the
    // layout asked (`System`), or one it gave for the class's layout, which is
    // at least as large and as aligned as any layout of that class. A block
    // is on a free list only between its `dealloc` and the `alloc` that takes
    // it off, under the set's lock, so no block is handed out twice.
    unsafe impl GlobalAlloc for Cached {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let Some((class, size)) = class_of(layout) else {
                // SAFETY: the caller's layout, passed on as it is.
                return seen(unsafe { System.alloc(layout) }, layout.size());
            };
            let shard = shard();
            shard.lock();
            // SAFETY: the set is locked, so this is the only reference to its
            // lists; a block on a list is free and holds the next one's address
            // in its first bytes, written by `dealloc` below.
            let block = unsafe {
                let list = &mut (*shard.lists.get())[class];
                let block = list.0;
                if !block.is_null() {
                    list.0 = block.cast::<*mut u8>().read();
                    list.1 -= 1;
                }
                block
            };
            shard.unlock();
            if !block.is_null() {
                // Another thread may have freed it into this set, from pages
                // this one has not seen.
                return seen(block, size);
            }
            // SAFETY: a valid layout of the class's size.
            seen(unsafe { System.alloc(class_layout(size)) }, size)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            // Not the C library's `calloc`, which clears the block itself,
            // before `seen`: a block it was given after waiting for its lock
            // while another thread grew the memory, and its `memory.fill`
            // trapped (see the module's notes). `alloc` ends in `seen`, and
            // the clearing comes after it. `calloc` clears every block too
            // (the C library has no pages it knows to be new), so this
            // costs nothing it did not.
            // SAFETY: a block of at least `layout.size()` bytes, cleared.
            unsafe {
                let block = self.alloc(layout);
                if !block.is_null() {
                    block.write_bytes(0, layout.size());
                }
                block
            }
        }

        unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
            let Some((class, size)) = class_of(layout) else {
                // SAFETY: `alloc` took this layout's block from `System` as it is.
                return unsafe { System.dealloc(block, layout) };
            };
            let kept = (KEPT_BYTES / size).max(KEPT_LEAST);
            let shard = shard();
            shard.lock();
            // SAFETY: the set is locked; the block is the caller's to give up,
            // at least 16 bytes and aligned for an address, so the link fits.
            let full = unsafe {
                let list = &mut (*shard.lists.get())[class];
                let full = list.1 >= kept;
                if !full {
                    block.cast::<*mut u8>().write(list.0);
                    list.0 = block;
                    list.1 += 1;
                }
                full
            };
            shard.unlock();
            if full {
                // SAFETY: every block of a class came from `System` with the
                // class's layout (`alloc` above, or `realloc`'s call to it).
                unsafe { System.dealloc(block, class_layout(size)) };
            }
        }

        unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: the caller promises `new_size` makes a valid layout.
            let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
            match (class_of(layout), class_of(new_layout)) {
                // Too large to keep, before and after, and no larger: the C
                // library's block, shrunk where it is by the C library,
                // which moves nothing for that.
                (None, None) if new_size <= layout.size() => {
                    // SAFETY: the block is `System`'s for `layout`.
                    seen(unsafe { System.realloc(block, layout, new_size) }, new_size)
                }
                // Grown: a new block, the bytes copied here after `seen`, and
                // the old one given back. Not the C library's `realloc`,
                // whose own copy into a block in new pages trapped as
                // `calloc`'s clearing did (see `alloc_zeroed`); what it
                // could grow in place is copied once more.
                (None, None) => {
                    // SAFETY: a new block by the rules above (`alloc` ends in
                    // `seen`), the old block's bytes copied, and the old one
                    // given back to `System` by its own layout.
                    unsafe {
                        let moved = self.alloc(new_layout);
                        if !moved.is_null() {
                            // The old block too: another thread may have
                            // made it, in pages this one has not seen.
                            let block = seen(block, layout.size());
                            std::ptr::copy_nonoverlapping(block, moved, layout.size());
                            System.dealloc(block, layout);
                        }
                        moved
                    }
                }
                // The class's block already holds the new size.
                (Some((old, _)), Some((new, _))) if old == new => seen(block, new_size),
                _ => {
                    // SAFETY: a new block by the rules above, the bytes both
                    // hold copied, and the old one given up by its own layout.
                    unsafe {
                        let moved = self.alloc(new_layout);
                        if !moved.is_null() {
                            let block = seen(block, layout.size());
                            std::ptr::copy_nonoverlapping(
                                block,
                                moved,
                                layout.size().min(new_size),
                            );
                            self.dealloc(block, layout);
                        }
                        moved
                    }
                }
            }
        }
    }
}
