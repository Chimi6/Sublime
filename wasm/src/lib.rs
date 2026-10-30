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
//!   `effort`, `sheet`, `page`, `delimiter`). An option the conversion does
//!   not use comes back as a warning, read through `warnings_ptr()` and
//!   `warnings_len()` (one a line), as the command line warns of it.
//! - `formats()` and `paths()` write JSON into the message buffer and
//!   return its length.
//!
//! This is the one place in Sublime with `unsafe`: the lines that turn the
//! host's pointers and lengths into slices, and the one that reclaims a
//! buffer the host was given. Everything past them is safe library code.

use std::cell::RefCell;

use sublime::converter::ConvertOptions;
use sublime::event::{Context, NullSink};
use sublime::format::{Effort, Setting, find_by_id};
use sublime::planner::{self, PlanError, PlanOptions};
use sublime::registry;

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// How many files the last result holds (more than one: a ZIP of them).
    static PARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MESSAGE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static WARNINGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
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
        let invalid = |expected: &str| format!("'{value}' is not a valid {key}; expected {expected}");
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
                options.effort = Some(Effort::parse(value).ok_or_else(|| invalid("fast, balanced, or max"))?);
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
            "width" => {
                let width = value
                    .parse::<u32>()
                    .ok()
                    .filter(|width| (1..=100_000).contains(width))
                    .ok_or_else(|| invalid("a number of pixels from 1 to 100000"))?;
                options.width = Some(width);
                given.push(Setting::Width);
            }
            "delimiter" => {
                let delimiter = match value {
                    "tab" => b'\t',
                    one if one.len() == 1 && one.is_ascii() && !matches!(one, "\"" | "\n" | "\r") => {
                        one.as_bytes()[0]
                    }
                    _ => return Err(invalid("one character or tab")),
                };
                options.delimiter = Some(delimiter);
                given.push(Setting::Delimiter);
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok((options, given))
}

fn run(from: &[u8], to: &[u8], input: &[u8], options_text: &[u8]) -> u32 {
    set_message("");
    WARNINGS.with(|warnings| warnings.borrow_mut().clear());
    OUTPUT.with(|output| output.borrow_mut().clear());
    PARTS.with(|parts| parts.set(0));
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
    let converters = registry::converters_for(from, to, None);
    let plan = match planner::plan(converters, from, to, &plan_options) {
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
    let (options, given) = match parse_options(options_text) {
        Ok(parsed) => parsed,
        Err(message) => {
            set_message(&message);
            return FAILED;
        }
    };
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
    WARNINGS.with(|warnings| *warnings.borrow_mut() = unused.join("\n").into_bytes());
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    let mut source: &[u8] = input;
    let mut parts = sublime::converter::MemoryParts::default();
    let outcome = planner::execute_parts(
        &plan,
        sublime::converter::Input::Stream(&mut source),
        &mut parts,
        &mut context,
    );
    if let Err(error) = outcome {
        set_message(&error.to_string());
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
    let notes = plan.loss_descriptions();
    if notes.is_empty() {
        CONVERTED
    } else {
        set_message(&notes.join("; "));
        CONVERTED_WITH_LOSS
    }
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
pub extern "C" fn message_ptr() -> *const u8 {
    MESSAGE.with(|message| message.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn message_len() -> usize {
    MESSAGE.with(|message| message.borrow().len())
}

/// Every format as JSON: `[{"id","name","extensions":[...],"category"}]`,
/// written into the message buffer.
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
        json_string(&mut json, &format!("{:?}", format.category).to_ascii_lowercase());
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
