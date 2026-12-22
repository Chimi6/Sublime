//! Audio decoded a chunk at a time from a file that stays with the host
//! (`sublime::audio::decode`): the host opens a reading, feeds the
//! ranges it asks for, and takes each chunk of planar `f32` samples as
//! it comes. Several readings may run at once, each by its handle.

use std::cell::RefCell;

use sublime::audio::decode::{DecodeError, Info, Options, Reading, Step, warning_code};

/// The most readings open at once: a guard against a page that opens
/// one per file and never closes them.
const MAX_READINGS: usize = 64;

thread_local! {
    static READINGS: RefCell<Vec<Option<Open>>> = const { RefCell::new(Vec::new()) };
}

/// A reading and what its last step asked for.
struct Open {
    reading: Reading,
    need: (u64, u64),
}

/// What a step came to, for the host.
pub enum Answer {
    /// Feed these bytes of the file and advance again.
    Need,
    /// The file is described: the JSON.
    Info(String),
    /// A chunk is ready.
    Chunk,
    /// The span is decoded: the JSON of what is said of it
    /// (`{"warnings":[...]}`).
    Done(String),
    /// The JSON of the error.
    Failed(String),
}

/// Seconds as the host passes them: not-a-number is none. Any other
/// value is the reading's to take or refuse by name (`range-invalid`).
fn seconds(value: f64) -> Option<f64> {
    (!value.is_nan()).then_some(value)
}

/// Opens a reading of a file of `length` bytes; its handle, or why not.
pub fn open(
    length: f64,
    start: f64,
    end: f64,
    chunk_frames: u32,
    probe: bool,
    track: u32,
) -> Result<usize, String> {
    let mut options = Options {
        start: seconds(start),
        end: seconds(end),
        probe,
        track: (track > 0).then_some(track),
        ..Options::default()
    };
    if chunk_frames > 0 {
        options.chunk_frames = chunk_frames as usize;
    }
    let length = if length >= 0.0 { length as u64 } else { 0 };
    let reading = Reading::new(length, options);
    READINGS.with(|readings| {
        let mut readings = readings.borrow_mut();
        let open = Open {
            reading,
            need: (0, 0),
        };
        if let Some(index) = readings.iter().position(Option::is_none) {
            readings[index] = Some(open);
            return Ok(index);
        }
        if readings.len() >= MAX_READINGS {
            return Err(error_json(
                "failed",
                "too many audio files are being decoded at once: close some",
                None,
            ));
        }
        readings.push(Some(open));
        Ok(readings.len() - 1)
    })
}

/// Runs `work` on the reading of `handle`.
fn with<T>(handle: usize, work: impl FnOnce(&mut Open) -> T) -> Option<T> {
    READINGS.with(|readings| {
        let mut readings = readings.borrow_mut();
        readings.get_mut(handle)?.as_mut().map(work)
    })
}

/// Takes the file's bytes at `offset`.
pub fn feed(handle: usize, offset: u64, bytes: Vec<u8>) -> Result<(), String> {
    match with(handle, |open| open.reading.feed(offset, bytes)) {
        Some(Ok(())) => Ok(()),
        Some(Err(message)) => Err(message.to_string()),
        None => Err("no such reading".to_string()),
    }
}

fn json_string(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn number(value: f64) -> String {
    if value.is_finite() {
        format!("{value}")
    } else {
        "null".to_string()
    }
}

fn error_json(code: &str, message: &str, codec: Option<&str>) -> String {
    let mut json = String::from("{\"code\":");
    json_string(&mut json, code);
    json.push_str(",\"message\":");
    json_string(&mut json, message);
    if let Some(codec) = codec {
        json.push_str(",\"codec\":");
        json_string(&mut json, codec);
    }
    json.push('}');
    json
}

fn failed(error: &DecodeError) -> String {
    error_json(error.code(), &error.to_string(), error.codec())
}

/// The description as the host is given it.
pub fn info_json(info: &Info) -> String {
    let mut json = String::from("{\"container\":");
    json_string(&mut json, info.container);
    json.push_str(",\"codec\":");
    json_string(&mut json, &info.codec);
    json.push_str(&format!(
        ",\"sampleRate\":{},\"channels\":{}",
        info.sample_rate, info.channels
    ));
    json.push_str(",\"bitDepth\":");
    json.push_str(
        &info
            .bits
            .map_or("null".to_string(), |bits| bits.to_string()),
    );
    json.push_str(",\"frames\":");
    json.push_str(
        &info
            .frames
            .map_or("null".to_string(), |frames| frames.to_string()),
    );
    json.push_str(",\"duration\":");
    json.push_str(&info.duration.map_or("null".to_string(), number));
    json.push_str(&format!(
        ",\"estimated\":{},\"decodable\":{}",
        info.estimated, info.decodable
    ));
    json.push_str(",\"startOffsetUs\":");
    json.push_str(
        &info
            .start_us
            .map_or("null".to_string(), |start| start.to_string()),
    );
    json.push_str(",\"warnings\":");
    warnings_json(&mut json, &info.warnings);
    json.push('}');
    json
}

/// What is said of the audio, as a JSON array of `{"code","message"}`:
/// the code a short name to match on (`warning_code`), the message the
/// words.
fn warnings_json(json: &mut String, warnings: &[String]) {
    json.push('[');
    for (index, warning) in warnings.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"code\":");
        json_string(json, warning_code(warning));
        json.push_str(",\"message\":");
        json_string(json, warning);
        json.push('}');
    }
    json.push(']');
}

/// Runs the reading of `handle` to its next answer.
pub fn advance(handle: usize) -> Answer {
    let answer = with(handle, |open| match open.reading.advance() {
        Ok(Step::Need { offset, length }) => {
            open.need = (offset, length);
            Answer::Need
        }
        Ok(Step::Info) => match open.reading.info() {
            Some(info) => Answer::Info(info_json(info)),
            None => Answer::Failed(error_json("failed", "the file was not described", None)),
        },
        Ok(Step::Chunk) => Answer::Chunk,
        Ok(Step::Packet) => Answer::Failed(error_json(
            "failed",
            "a packet was handed out where samples were asked for",
            None,
        )),
        Ok(Step::Done) => {
            let mut json = String::from("{\"warnings\":");
            warnings_json(&mut json, open.reading.warnings());
            json.push_str(",\"notes\":");
            warnings_json(&mut json, open.reading.remarks());
            json.push('}');
            Answer::Done(json)
        }
        Err(error) => Answer::Failed(failed(&error)),
    });
    answer.unwrap_or_else(|| Answer::Failed(error_json("failed", "no such reading", None)))
}

/// The range the last `Need` asked for.
pub fn need(handle: usize) -> (u64, u64) {
    with(handle, |open| open.need).unwrap_or((0, 0))
}

/// The chunk ready: its frames, its first frame in the audio, and where
/// each channel's samples lie in memory.
pub fn chunk(handle: usize, channel: usize) -> (usize, u64, *const f32) {
    with(handle, |open| {
        let (planar, at) = open.reading.chunk();
        let pointer = planar
            .channels
            .get(channel)
            .map_or(std::ptr::null(), |samples| samples.as_ptr());
        (planar.frames(), at, pointer)
    })
    .unwrap_or((0, 0, std::ptr::null()))
}

/// Bytes of the file fed to the reading, and the most held at once.
pub fn read(handle: usize) -> (u64, u64) {
    with(handle, |open| open.reading.read()).unwrap_or((0, 0))
}

/// Drops the reading.
pub fn close(handle: usize) {
    READINGS.with(|readings| {
        if let Some(slot) = readings.borrow_mut().get_mut(handle) {
            *slot = None;
        }
    });
}
