//! Animations a frame at a time for a host that edits them
//! (`openAnimation`, `createAnimationEncoder`): a file's bytes stay here
//! with the canvas its frames are composed on, and each frame is handed out
//! as RGBA; an encoder takes such frames and hands back the file's bytes as
//! they are made.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::Arc;

use sublime::converters::frames::{FrameError, FrameOptions, frame_sink, open_frames, scan_frames};
use sublime::image::animation::{Delay, Frame, FrameSink, FrameSource, Oddity, Patch, Rect};

/// The most animations and the most encoders open at once: a guard against
/// a page that never closes them.
const MOST: usize = 64;

/// A file's bytes, shared by its reader and what starts it again.
#[derive(Clone)]
struct File(Arc<Vec<u8>>);

impl AsRef<[u8]> for File {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

struct Open {
    file: File,
    most_pixels: u64,
    frames: Box<dyn FrameSource>,
}

/// What an encoder wrote and the host has not taken.
#[derive(Clone, Default)]
struct Written(Rc<RefCell<Vec<u8>>>);

impl Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Encoder {
    sink: Box<dyn FrameSink>,
    written: Written,
    size: (u32, u32),
}

thread_local! {
    static OPEN: RefCell<Vec<Option<Open>>> = const { RefCell::new(Vec::new()) };
    static ENCODERS: RefCell<Vec<Option<Encoder>>> = const { RefCell::new(Vec::new()) };
}

/// Puts `item` in a free place of `places`; its number.
fn keep<T>(places: &mut Vec<Option<T>>, item: T) -> Result<usize, String> {
    if let Some(place) = places.iter().position(Option::is_none) {
        places[place] = Some(item);
        return Ok(place);
    }
    if places.len() >= MOST {
        return Err("too many animations are open: close some".to_string());
    }
    places.push(Some(item));
    Ok(places.len() - 1)
}

/// An error as JSON: `{"code","message"}`.
pub fn error_json(code: &str, message: &str) -> String {
    let mut json = String::from("{\"code\":");
    super::json_string(&mut json, code);
    json.push_str(",\"message\":");
    super::json_string(&mut json, message);
    json.push('}');
    json
}

fn failed(error: &FrameError) -> String {
    error_json(error.code, &error.message)
}

fn oddities_json(oddities: &[Oddity]) -> String {
    let list: Vec<String> = oddities
        .iter()
        .map(|oddity| error_json(oddity.code, oddity.message))
        .collect();
    format!("[{}]", list.join(","))
}

/// Opens a file of a canvas of at most `most_pixels`; its number, and what it
/// is as JSON: `{"format","width","height","plays","delays":[[numerator,
/// denominator],...],"broken","warnings":[{"code","message"},...]}`. The
/// frames are counted without being decoded; `broken` is null, or for a file
/// cut short why there are none after them. An error is JSON too.
pub fn open(bytes: Vec<u8>, most_pixels: u64) -> Result<(usize, String), String> {
    let file = File(Arc::new(bytes));
    let scan = scan_frames(file.as_ref(), most_pixels).map_err(|error| failed(&error))?;
    if let (true, Some(broken)) = (scan.delays.is_empty(), &scan.broken) {
        return Err(failed(broken));
    }
    let (_, frames) = open_frames(file.clone(), most_pixels).map_err(|error| failed(&error))?;
    let delays: Vec<String> = scan
        .delays
        .iter()
        .map(|delay| format!("[{},{}]", delay.numerator, delay.denominator))
        .collect();
    let json = format!(
        "{{\"format\":\"{}\",\"width\":{},\"height\":{},\"plays\":{},\"delays\":[{}],\"broken\":{},\"warnings\":{}}}",
        scan.format,
        scan.info.width,
        scan.info.height,
        scan.info.plays,
        delays.join(","),
        scan.broken.as_ref().map_or("null".to_string(), failed),
        oddities_json(&scan.oddities),
    );
    let open = Open {
        file,
        most_pixels,
        frames,
    };
    let handle = OPEN
        .with(|places| keep(&mut places.borrow_mut(), open))
        .map_err(|message| error_json("failed", &message))?;
    Ok((handle, json))
}

/// What `next` came to.
pub enum Next {
    /// A frame: what is said of it, as JSON.
    Frame(String),
    End,
    /// The file is broken here: why, as JSON.
    Broken(String),
}

/// Composes the next frame into `pixels`, with `{"delay":[numerator,
/// denominator],"changed":[x,y,width,height],"warnings":[...]}` said of it.
pub fn next(handle: usize, pixels: &mut Vec<u8>) -> Result<Next, String> {
    OPEN.with(|places| {
        let mut places = places.borrow_mut();
        let Some(open) = places.get_mut(handle).and_then(Option::as_mut) else {
            return Err(error_json("failed", "this animation is closed"));
        };
        let said = match open.frames.next_frame() {
            Ok(None) => return Ok(Next::End),
            Err(error) => return Ok(Next::Broken(failed(&FrameError::from(error)))),
            Ok(Some(frame)) => {
                pixels.extend_from_slice(frame.pixels);
                let Rect {
                    x,
                    y,
                    width,
                    height,
                } = frame.changed;
                format!(
                    "\"delay\":[{},{}],\"changed\":[{x},{y},{width},{height}]",
                    frame.delay.numerator, frame.delay.denominator
                )
            }
        };
        let warnings = oddities_json(&open.frames.notes().oddities);
        Ok(Next::Frame(format!("{{{said},\"warnings\":{warnings}}}")))
    })
}

/// Starts an animation again from its first frame.
pub fn rewind(handle: usize) -> Result<(), String> {
    OPEN.with(|places| {
        let mut places = places.borrow_mut();
        let Some(open) = places.get_mut(handle).and_then(Option::as_mut) else {
            return Err(error_json("failed", "this animation is closed"));
        };
        let opened = open_frames(open.file.clone(), open.most_pixels);
        open.frames = opened.map_err(|error| failed(&error))?.1;
        Ok(())
    })
}

/// Drops an animation.
pub fn close(handle: usize) {
    OPEN.with(|places| {
        if let Some(place) = places.borrow_mut().get_mut(handle) {
            *place = None;
        }
    });
}

/// Opens an encoder; its number.
pub fn encoder(format: &str, size: (u32, u32), options: &FrameOptions) -> Result<usize, String> {
    let written = Written::default();
    let sink =
        frame_sink(format, written.clone(), size, options).map_err(|error| error.to_string())?;
    let encoder = Encoder {
        sink,
        written,
        size,
    };
    ENCODERS.with(|places| keep(&mut places.borrow_mut(), encoder))
}

/// Shows an encoder a frame's pixels, for a palette of all of them.
pub fn observe(handle: usize, pixels: &[u8]) -> Result<(), String> {
    ENCODERS.with(|places| {
        let mut places = places.borrow_mut();
        let Some(encoder) = places.get_mut(handle).and_then(Option::as_mut) else {
            return Err("this encoder is finished".to_string());
        };
        encoder
            .sink
            .observe(pixels)
            .map_err(|error| error.to_string())
    })
}

/// Adds a frame; the bytes of the file it completed.
pub fn add(
    handle: usize,
    pixels: &[u8],
    delay: Delay,
    changed: Option<Rect>,
) -> Result<Vec<u8>, String> {
    ENCODERS.with(|places| {
        let mut places = places.borrow_mut();
        let Some(encoder) = places.get_mut(handle).and_then(Option::as_mut) else {
            return Err("this encoder is finished".to_string());
        };
        let (width, height) = encoder.size;
        let frame = Frame {
            pixels,
            delay,
            changed: changed.unwrap_or(Rect::whole(width, height)),
        };
        encoder
            .sink
            .frame(&frame)
            .map_err(|error| error.to_string())?;
        Ok(std::mem::take(&mut *encoder.written.0.borrow_mut()))
    })
}

/// What `finish` gives: the file's last bytes, what to write over its
/// start, and what the format could not hold.
pub type Finished = (Vec<u8>, Option<Patch>, Vec<String>);

/// Ends the file; the encoder is gone afterwards.
pub fn finish(handle: usize) -> Result<Finished, String> {
    let taken = ENCODERS.with(|places| places.borrow_mut().get_mut(handle).and_then(Option::take));
    let Some(mut encoder) = taken else {
        return Err("this encoder is finished".to_string());
    };
    let patch = encoder.sink.finish().map_err(|error| error.to_string())?;
    let losses = encoder.sink.losses();
    let bytes = std::mem::take(&mut *encoder.written.0.borrow_mut());
    Ok((bytes, patch, losses))
}

/// Drops an encoder without ending its file.
pub fn drop_encoder(handle: usize) {
    ENCODERS.with(|places| {
        if let Some(place) = places.borrow_mut().get_mut(handle) {
            *place = None;
        }
    });
}
