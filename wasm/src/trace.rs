//! A picture held for tracing, so that a page's sliders trace it again
//! without reading it again (`openTracer`): a run goes a step at a time,
//! some milliseconds each, and the host that no longer wants it stops
//! asking.

use std::cell::RefCell;

use sublime::image::tracing::TraceOptions;
use sublime::io::svg::write::write_svg;
use sublime::map::HashSet;
use sublime::trace::Tracer;

thread_local! {
    static TRACERS: RefCell<Vec<Option<Tracer>>> = const { RefCell::new(Vec::new()) };
}

/// The most pictures held at once.
const MOST_TRACERS: usize = 16;

const GONE: &str = "this tracer is closed or was never opened";

/// Keeps a tracer; its number.
pub fn open(tracer: Tracer) -> Result<usize, String> {
    TRACERS.with(|tracers| {
        let mut tracers = tracers.borrow_mut();
        match tracers.iter().position(Option::is_none) {
            Some(slot) => {
                tracers[slot] = Some(tracer);
                Ok(slot)
            }
            None if tracers.len() < MOST_TRACERS => {
                tracers.push(Some(tracer));
                Ok(tracers.len() - 1)
            }
            None => Err("too many tracers are open; close one".to_string()),
        }
    })
}

fn with<T>(handle: usize, work: impl FnOnce(&mut Tracer) -> T) -> Result<T, String> {
    TRACERS.with(|tracers| {
        let mut tracers = tracers.borrow_mut();
        let tracer = tracers.get_mut(handle).and_then(Option::as_mut);
        tracer.map(work).ok_or_else(|| GONE.to_string())
    })
}

/// Starts a run, in place of one under way.
pub fn begin(handle: usize, options: &TraceOptions) -> Result<(), String> {
    with(handle, |tracer| tracer.begin(options))
}

/// A finished run.
pub struct Traced {
    pub svg: Vec<u8>,
    pub warnings: Vec<String>,
    /// `{"width","height","colors":[...],"nodes"}`, and `"pixel_size"` for
    /// a drawing of the picture's pixels.
    pub facts: String,
}

/// Carries a run on; what it made, once it is done.
pub fn step(handle: usize) -> Result<Option<Traced>, String> {
    let Some(drawing) = with(handle, Tracer::step)? else {
        return Ok(None);
    };
    let drawing = drawing.map_err(|refused| refused.to_string())?;
    let mut svg = Vec::new();
    write_svg(&drawing, &mut svg).map_err(|error| error.to_string())?;
    let mut colors: Vec<String> = Vec::new();
    let mut known = HashSet::new();
    for layer in &drawing.layers {
        if !known.insert(layer.color) {
            continue;
        }
        let [red, green, blue, alpha] = layer.color;
        let mut color = format!("\"#{red:02x}{green:02x}{blue:02x}");
        if alpha < 255 {
            color.push_str(&format!("{alpha:02x}"));
        }
        color.push('"');
        colors.push(color);
    }
    let pixel_size = drawing.pixel_size;
    let pixel_size = pixel_size.map_or(String::new(), |size| format!(",\"pixel_size\":{size}"));
    let facts = format!(
        "{{\"width\":{},\"height\":{},\"colors\":[{}],\"nodes\":{}{pixel_size}}}",
        drawing.width,
        drawing.height,
        colors.join(","),
        drawing.nodes(),
    );
    Ok(Some(Traced {
        svg,
        warnings: drawing.notes.warnings(),
        facts,
    }))
}

pub fn close(handle: usize) {
    TRACERS.with(|tracers| {
        if let Some(slot) = tracers.borrow_mut().get_mut(handle) {
            *slot = None;
        }
    });
}
