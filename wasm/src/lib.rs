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
//!   returns a status: 0 converted losslessly, 2 converted with loss (the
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
//!   `report_len()` the JSON `{"losses":[...],"uncovered":...}`: each loss
//!   (the message carries them too), and the characters a written PDF had
//!   no font for, shaped as `uncovered` returns them, or `null`.
//!   The input is read where the host wrote it: no reader is handed a
//!   copy, and one that wants the file whole borrows it.
//! - `encode_pixels(width, height, channels, pixels, pixels_len, to,
//!   to_len, options, options_len)` writes pixels the host already holds
//!   (a canvas's `ImageData`) as an image, with no container to parse:
//!   `height` rows of `width` pixels, `channels` bytes each (1 gray, 2
//!   gray and alpha, 3 RGB, 4 RGBA), eight bits a channel, top row first,
//!   no padding, alpha not premultiplied. Statuses, options, and the
//!   result are `convert_with`'s (the resize options too). Each row goes
//!   to the writer from the host's buffer; pixels opaque throughout are
//!   written without alpha.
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
//!
//! This is the one place in Sublime with `unsafe`: the lines that turn the
//! host's pointers and lengths into slices, and the one that reclaims a
//! buffer the host was given. Everything past them is safe library code.

use std::cell::RefCell;
use std::sync::Arc;

use sublime::converter::{ConvertOptions, Fidelity};
use sublime::converters::image;
use sublime::event::{Context, Event, Sink};
use sublime::format::{Effort, Setting, find_by_id};
use sublime::image::ColorType;
use sublime::image::size;
use sublime::io::font::Font;
use sublime::io::pdf::compose::Uncovered;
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
            _ => {}
        }
    }
}

impl Report {
    /// `{"losses":[...],"uncovered":{...}}`, `uncovered` null when every
    /// character had a font.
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
        json.push('}');
        json
    }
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

/// The options text (`key=value` lines) as conversion options and the
/// settings given, or what is wrong with it.
fn parse_options(text: &[u8]) -> Result<(ConvertOptions, Vec<Setting>), String> {
    let text = std::str::from_utf8(text).map_err(|_| "options must be UTF-8".to_string())?;
    let mut options = ConvertOptions::default();
    let mut given = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("'{line}' is not key=value"))?;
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
            "font" => {
                return Err(
                    "font is not an option here: the module reads no files; add fonts with addFont (add_font)"
                        .to_string(),
                );
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    if let Some(conflict) = options.resize.conflict() {
        // The command line's words, without the dashes.
        return Err(conflict.replace("--", ""));
    }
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
    finish_message(declared.to_string(), &sink.losses)
}

/// Sets the message of a conversion that came out, what it may lose (as
/// declared) and then what was reported lost, and returns its status.
fn finish_message(mut message: String, losses: &[String]) -> u32 {
    if !losses.is_empty() {
        if !message.is_empty() {
            message.push_str(". ");
        }
        message.push_str("In this file: ");
        message.push_str(&losses.join("; "));
    }
    if message.is_empty() {
        CONVERTED
    } else {
        set_message(&message);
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
    let plan = match registry::plan(from, to, &plan_options, options.resize.is_set()) {
        Ok(plan) => plan,
        Err(error @ PlanError::NoPath { .. }) => {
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
    // The host's bytes as a file in memory: a reader that goes back over
    // its input, or wants it whole, borrows them; as a stream each such
    // reader took a copy of the file first.
    let mut source = std::io::Cursor::new(input);
    let mut parts = sublime::converter::MemoryParts::default();
    let outcome = planner::execute_parts(
        &plan,
        sublime::converter::Input::Rewindable(&mut source),
        &mut parts,
        &mut context,
    );
    unused.append(&mut sink.warnings);
    WARNINGS.with(|warnings| *warnings.borrow_mut() = unused.join("\n").into_bytes());
    if let Err(error) = outcome {
        set_message(&error.to_string());
        return FAILED;
    }
    REPORT.with(|report| *report.borrow_mut() = sink.json().into_bytes());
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
    finish_message(plan.loss_descriptions().join("; "), &sink.losses)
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

/// An option as JSON, for a host to build its controls from: `name` (the
/// key `convert_with` takes), `flag` (the command line's), `type`
/// (`integer` with `min` and `max`, `number` with `min`, which it must be
/// above, `choice` with `values`, or `text`),
/// `default` where there is one, and `description`.
fn option_json(json: &mut String, option: &Setting) {
    json.push_str("{\"name\":");
    json_string(json, option.name());
    json.push_str(",\"flag\":");
    json_string(json, option.flag());
    match option {
        Setting::Quality { default } => {
            json.push_str(&format!(
                ",\"type\":\"integer\",\"min\":1,\"max\":100,\"default\":{default}"
            ));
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
        Setting::Page => json.push_str(",\"type\":\"integer\",\"min\":1"),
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
        Setting::Sheet | Setting::Delimiter | Setting::Font | Setting::Sizes => {
            json.push_str(",\"type\":\"text\"")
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
            let offered = options.iter().filter(|option| **option != Setting::Font);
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
