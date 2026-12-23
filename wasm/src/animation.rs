//! Animations a frame at a time for a host that edits them
//! (`openAnimation`, `createAnimationEncoder`): a file's bytes stay here
//! with the canvas its frames are composed on, and each frame is handed out
//! as RGBA; an encoder takes such frames and hands back the file's bytes as
//! they are made.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::Arc;

use sublime::converters::frames::{FrameOptions, frame_sink, open_frames};
use sublime::image::animation::{Delay, Frame, FrameSink, FrameSource, Patch, Rect};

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

/// Opens a file; its number, and what it is as JSON: `{"format","width",
/// "height","plays","delays":[[numerator,denominator],...]}`. The frames
/// are counted without being decoded; a file cut short lists those before
/// the cut and says so as `error`.
pub fn open(bytes: Vec<u8>) -> Result<(usize, String), String> {
    let file = File(Arc::new(bytes));
    let (format, mut counted) = open_frames(file.clone()).map_err(|error| error.to_string())?;
    let mut delays = String::new();
    let mut error = None;
    loop {
        match counted.skip_frame() {
            Ok(Some(delay)) => {
                if !delays.is_empty() {
                    delays.push(',');
                }
                delays.push_str(&format!("[{},{}]", delay.numerator, delay.denominator));
            }
            Ok(None) => break,
            Err(failure) => {
                error = Some(message(failure));
                break;
            }
        }
    }
    let info = counted.info();
    let mut json = format!(
        "{{\"format\":\"{format}\",\"width\":{},\"height\":{},\"plays\":{},\"delays\":[{delays}],\"error\":",
        info.width, info.height, info.plays
    );
    match error {
        Some(error) => super::json_string(&mut json, &error),
        None => json.push_str("null"),
    }
    json.push('}');
    drop(counted);
    let (_, frames) = open_frames(file.clone()).map_err(|error| error.to_string())?;
    let handle = OPEN.with(|places| keep(&mut places.borrow_mut(), Open { file, frames }))?;
    Ok((handle, json))
}

fn message(error: sublime::io::png::RowsError) -> String {
    match error {
        sublime::io::png::RowsError::Png(error) => error.to_string(),
        sublime::io::png::RowsError::Io(error) => error.to_string(),
    }
}

/// Composes the next frame. True with its delay and what changed as
/// numbers between spaces (`numerator denominator x y width height`) in
/// `text` and its pixels in `pixels`; false after the last.
pub fn next(handle: usize, text: &mut String, pixels: &mut Vec<u8>) -> Result<bool, String> {
    OPEN.with(|places| {
        let mut places = places.borrow_mut();
        let Some(open) = places.get_mut(handle).and_then(Option::as_mut) else {
            return Err("this animation is closed".to_string());
        };
        let Some(frame) = open.frames.next_frame().map_err(message)? else {
            return Ok(false);
        };
        let Rect {
            x,
            y,
            width,
            height,
        } = frame.changed;
        *text = format!(
            "{} {} {x} {y} {width} {height}",
            frame.delay.numerator, frame.delay.denominator
        );
        pixels.extend_from_slice(frame.pixels);
        Ok(true)
    })
}

/// Starts an animation again from its first frame.
pub fn rewind(handle: usize) -> Result<(), String> {
    OPEN.with(|places| {
        let mut places = places.borrow_mut();
        let Some(open) = places.get_mut(handle).and_then(Option::as_mut) else {
            return Err("this animation is closed".to_string());
        };
        let (_, frames) = open_frames(open.file.clone()).map_err(|error| error.to_string())?;
        open.frames = frames;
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
pub fn encoder(
    format: &str,
    size: (u32, u32),
    options: &FrameOptions,
) -> Result<usize, String> {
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
        encoder.sink.frame(&frame).map_err(|error| error.to_string())?;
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
