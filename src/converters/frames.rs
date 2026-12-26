//! Animations between the image formats that hold them (GIF, APNG, WebP),
//! a frame at a time. What has one frame, or goes to a format of still
//! images, is `converters::image`'s.
//!
//! `open_frames` and `frame_sink` are the same readers and writers for a
//! program that edits animations: it reads frames from the one, does what it
//! does to them, and hands them to the other.

use std::io::{self, Cursor, Read, Write};

use super::image::{ImageFormat, report_frame_notes, rows_error};
use crate::converter::{ConvertError, Input, Location, RewindableRead, Rewound};
use crate::event::Context;
use crate::format::{Dither, Effort};
use crate::image::ColorType;
use crate::image::animation::{
    Delay, Frame, FrameSink, FrameSource, Info, Oddity, Rect, TOO_LARGE, draw_row,
};
use crate::image::planner::{FrameResizer, Survey, canvas_fits, invalid};
use crate::io::gif::{DEFAULT_QUALITY, GifOptions, GifReader, GifWriter};
use crate::io::png::{ApngOptions, ApngReader, ApngWriter, peek_animation};
use crate::io::png::{RowSink, RowsError};
use crate::io::webp::{self, WebpAnimationWriter, WebpOptions, WebpReader};

/// Why an animation is not to be read, or not further.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameError {
    /// A short name to tell it by: `not-animation` (no GIF, PNG or WebP),
    /// `too-large` (more pixels than may be held), `truncated` (the file ends
    /// before it should) or `damaged`.
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for FrameError {}

impl From<RowsError> for FrameError {
    fn from(error: RowsError) -> FrameError {
        let message = match error {
            RowsError::Png(error) => error.0,
            RowsError::Io(error) => error.to_string(),
        };
        let says = |words: &[&str]| words.iter().any(|words| message.contains(words));
        let code = if says(&["cut short", "runs past the file"]) {
            "truncated"
        } else if says(&[TOO_LARGE, "too large", "past the 2 GiB limit"]) {
            "too-large"
        } else {
            "damaged"
        };
        FrameError { code, message }
    }
}

/// The pixels of a canvas `open_frames` and `scan_frames` hold when no limit
/// is given: the most they ever do.
pub const MOST_PIXELS: u64 = crate::limits::CANVAS;

/// An animation of any format, held in memory, as frames, with the id of its
/// format (`png` for a PNG that is not animated). A still image of these
/// formats is an animation of one frame. One whose canvas has more than
/// `most_pixels` is refused (`too-large`) before room is made for any.
///
/// Each frame borrows the reader's canvas until the next is asked for: copy
/// its pixels to keep them. `FrameError::from` names what a frame's error is;
/// the frames before it were whole.
pub fn open_frames<'a>(
    file: impl AsRef<[u8]> + 'a,
    most_pixels: u64,
) -> Result<(&'static str, Box<dyn FrameSource + 'a>), FrameError> {
    let head = file.as_ref();
    if head.starts_with(b"GIF8") {
        let reader = GifReader::with_limit(Cursor::new(file), most_pixels)?;
        return Ok(("gif", Box::new(reader)));
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        let reader = WebpReader::with_limit(file, most_pixels)?;
        return Ok(("webp", Box::new(reader)));
    }
    if head.starts_with(b"\x89PNG") {
        let reader = ApngReader::with_limit(Cursor::new(file), most_pixels)?;
        let id = if reader.is_animated() { "apng" } else { "png" };
        return Ok((id, Box::new(reader)));
    }
    Err(FrameError {
        code: "not-animation",
        message: "not a GIF, PNG or WebP file".to_string(),
    })
}

/// What a file says of its frames, found without decoding any.
#[derive(Debug, Clone)]
pub struct Scan {
    /// As `open_frames` gives it.
    pub format: &'static str,
    /// `frames` is the count of whole ones, whatever the file says.
    pub info: Info,
    /// How long each is shown.
    pub delays: Vec<Delay>,
    /// Why there are none after them, when the file does not end there.
    pub broken: Option<FrameError>,
    pub oddities: Vec<Oddity>,
}

/// Goes over a file's blocks for its size, how often it plays, and each
/// frame's time. No image data is decompressed: a GIF's blocks are stepped
/// over, a PNG's chunks summed against their checksums, a WebP's stepped
/// over, so it takes about as long as reading the file (a millisecond for
/// some megabytes). Only the frames of a PNG that is cut short are decoded,
/// to tell which are whole.
pub fn scan_frames(file: &[u8], most_pixels: u64) -> Result<Scan, FrameError> {
    let (format, mut source) = open_frames(file, most_pixels)?;
    let mut delays = Vec::new();
    let broken = loop {
        match source.skip_frame() {
            Ok(Some(delay)) => delays.push(delay),
            Ok(None) => break None,
            Err(error) => break Some(FrameError::from(error)),
        }
    };
    let mut info = source.info();
    let oddities = source.notes().oddities.clone();
    let mut broken = broken;
    if matches!(format, "png" | "apng") && broken.is_some() {
        // Whether the frame a PNG was cut after is whole only its image data
        // can tell: the frames of a broken one are decoded.
        delays.clear();
        source = open_frames(file, most_pixels)?.1;
        broken = loop {
            match source.next_frame() {
                Ok(Some(frame)) => delays.push(frame.delay),
                Ok(None) => break None,
                Err(error) => break Some(FrameError::from(error)),
            }
        };
    }
    info.frames = u32::try_from(delays.len()).ok();
    Ok(Scan {
        format,
        info,
        delays,
        broken,
        oddities,
    })
}

/// How `frame_sink` writes; each format takes what it has a use for.
#[derive(Debug, Clone, Default)]
pub struct FrameOptions {
    /// How many times the animation plays; 0 is without end.
    pub plays: u32,
    /// GIF: 1 to 100 (`GifOptions::quality`). WebP: 1 to 100 for lossy
    /// frames, which are lossless without it.
    pub quality: Option<u8>,
    pub dither: Dither,
    pub effort: Effort,
    /// GIF: the most colours of a palette, 2 to 256.
    pub colors: Option<u16>,
    /// GIF: 0 to 200, how far colours may be changed for a smaller file
    /// (`GifOptions::lossy`).
    pub lossy: u8,
    /// GIF and APNG: the palette of every frame, RGBA, kept in its order. An
    /// APNG's frames must have no other colour; a GIF's are set in it.
    pub palette: Vec<[u8; 4]>,
    /// Leaves out a frame the same as the one before it, which is then shown
    /// for the time of both.
    pub merges: bool,
    /// APNG: every frame is opaque, so no alpha channel is written.
    pub opaque: bool,
    /// APNG: how many frames there will be, when that is known.
    pub frames: Option<u32>,
}

/// A writer of frames `width` by `height` as the format `id` (`gif`, `apng`
/// or `webp`).
pub fn frame_sink<'a>(
    id: &str,
    output: impl Write + 'a,
    (width, height): (u32, u32),
    options: &FrameOptions,
) -> Result<Box<dyn FrameSink + 'a>, ConvertError> {
    Ok(match id {
        "gif" => {
            let options = GifOptions {
                plays: options.plays,
                quality: options.quality.unwrap_or(DEFAULT_QUALITY),
                dither: options.dither,
                effort: options.effort,
                colors: options.colors.unwrap_or(256),
                lossy: options.lossy,
                palette: options.palette.clone(),
                merges: options.merges,
            };
            Box::new(GifWriter::new(output, width, height, options)?)
        }
        "apng" | "png" => {
            let options = ApngOptions {
                plays: options.plays,
                frames: options.frames,
                opaque: options.opaque,
                palette: options.palette.clone(),
                effort: options.effort,
                merges: options.merges,
            };
            Box::new(ApngWriter::new(output, width, height, options)?)
        }
        "webp" => Box::new(WebpAnimationWriter::new(
            output,
            width,
            height,
            WebpOptions {
                plays: options.plays,
                effort: options.effort,
                merges: options.merges,
                quality: options.quality,
            },
        )?),
        other => {
            return Err(ConvertError::Unsupported(format!(
                "animations are written as gif, apng and webp, not {other}"
            )));
        }
    })
}

/// Whether `write` holds the frames of a file of `read`. An animated PNG
/// stays one when it is resized into its own format; any other animation
/// becomes one only when APNG is asked for by name.
pub(super) fn holds_frames(read: ImageFormat, write: ImageFormat, is_same_format: bool) -> bool {
    let has_frames = matches!(
        read,
        ImageFormat::Gif | ImageFormat::Png | ImageFormat::Webp
    );
    let takes_frames = matches!(
        write,
        ImageFormat::Gif | ImageFormat::Apng | ImageFormat::Webp
    );
    has_frames && (takes_frames || (is_same_format && write == ImageFormat::Png))
}

/// A file told to be an animation or a still image, and given back to be
/// read from its start.
pub(super) enum Told<'a> {
    Animation(Rewound<'a>),
    Still(Rewound<'a>),
    /// A still image whose start was read already.
    Started(Cursor<Vec<u8>>, Input<'a>),
}

/// Tells whether the file is an animation.
pub(super) fn tell(read: ImageFormat, mut input: Input<'_>) -> io::Result<Told<'_>> {
    match read {
        ImageFormat::Png => {
            let (is_animated, head) = peek_animation(&mut input)?;
            match input {
                Input::Rewindable(file) => {
                    file.rewind()?;
                    let file = Rewound::Borrowed(file);
                    Ok(if is_animated {
                        Told::Animation(file)
                    } else {
                        Told::Still(file)
                    })
                }
                Input::Stream(_) if !is_animated => Ok(Told::Started(Cursor::new(head), input)),
                Input::Stream(stream) => {
                    let mut file = head;
                    stream.read_to_end(&mut file)?;
                    Ok(Told::Animation(Rewound::Buffered(Cursor::new(file))))
                }
            }
        }
        ImageFormat::Webp => {
            let mut file = input.into_rewindable()?;
            let mut head = Vec::new();
            (&mut file).take(32).read_to_end(&mut head)?;
            RewindableRead::rewind(&mut file)?;
            Ok(if webp::is_animated(&head) {
                Told::Animation(file)
            } else {
                Told::Still(file)
            })
        }
        // A GIF of one frame is written as a still image by every writer.
        _ => Ok(Told::Animation(input.into_rewindable()?)),
    }
}

fn open<'a>(
    read: ImageFormat,
    file: &'a mut Rewound<'_>,
) -> Result<Box<dyn FrameSource + 'a>, ConvertError> {
    Ok(match read {
        ImageFormat::Gif => Box::new(GifReader::new(file).map_err(rows_error)?),
        ImageFormat::Webp => {
            let reader = if file.in_memory().is_some() {
                WebpReader::new(file.in_memory().unwrap_or_default())
            } else {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                WebpReader::new(bytes)
            };
            Box::new(reader.map_err(rows_error)?)
        }
        _ => Box::new(ApngReader::new(file).map_err(rows_error)?),
    })
}

/// Converts the animation in `file` frame by frame.
pub(super) fn convert(
    read: ImageFormat,
    write: ImageFormat,
    mut file: Rewound<'_>,
    output: &mut dyn Write,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let options = context.options;
    let resizes = options.resize.resizes();
    let effort = options.effort.unwrap_or_default();
    // A palette for all frames, and a PNG's count of them, stand before the
    // first: they are found by going through the file once beforehand.
    let survey = if write == ImageFormat::Webp {
        None
    } else {
        let mut source = open(read, &mut file)?;
        let survey = Survey::of(&mut *source, !resizes).map_err(rows_error)?;
        drop(source);
        RewindableRead::rewind(&mut file)?;
        Some(survey)
    };
    let colors = survey.as_ref().and_then(|survey| survey.colors.as_deref());
    let colors = colors.unwrap_or_default();

    let bytes = file.length().unwrap_or(0);
    let mut source = open(read, &mut file)?;
    let info = source.info();
    let geometry = options
        .resize
        .geometry(info.width, info.height)
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    let (width, height) = match &geometry {
        Some(geometry) => (geometry.width, geometry.height),
        None => (info.width, info.height),
    };
    let mut resizer = match geometry {
        Some(geometry) => Some(FrameResizer::new(info.width, info.height, geometry, bytes)?),
        None => None,
    };

    // A WebP says its size at its start, which is written over at the end:
    // where the output cannot be gone back over, the file is held till then.
    let mut held = Vec::new();
    let holds = write == ImageFormat::Webp && !context.output_rewindable;
    let target: &mut dyn Write = if holds { &mut held } else { &mut *output };
    let mut sink: Box<dyn FrameSink + '_> = match write {
        ImageFormat::Gif => {
            let is_opaque = |color: &&u32| **color >> 24 == 255;
            let fits =
                colors.len() < 256 && colors.iter().filter(is_opaque).count() == colors.len();
            let palette = if fits { colors } else { &[] };
            let options = GifOptions {
                plays: info.plays,
                quality: options.quality.unwrap_or(DEFAULT_QUALITY),
                dither: options.dither.unwrap_or_default(),
                effort,
                palette: palette.iter().map(|color| color.to_le_bytes()).collect(),
                ..GifOptions::default()
            };
            Box::new(GifWriter::new(target, width, height, options)?)
        }
        ImageFormat::Webp => Box::new(WebpAnimationWriter::new(
            target,
            width,
            height,
            WebpOptions {
                plays: info.plays,
                effort,
                merges: false,
                quality: options.quality,
            },
        )?),
        _ => {
            let has_transparent = survey.as_ref().is_some_and(|survey| survey.has_transparent);
            // The transparent one first, then the partly transparent ones,
            // so that the PNG lists the fewest alphas; and a transparent one
            // for what a frame leaves as it is, when there is room.
            let mut palette: Vec<[u8; 4]> =
                colors.iter().map(|color| color.to_le_bytes()).collect();
            crate::order::sort_by_key(&mut palette, |color| color[3] == 255);
            if !palette.is_empty() && (has_transparent || palette.len() < 256) {
                palette.insert(0, [0; 4]);
            }
            if palette.len() > 256 {
                palette.clear();
            }
            let options = ApngOptions {
                plays: info.plays,
                frames: survey.as_ref().map(|survey| survey.frames),
                // An alpha channel that is opaque throughout costs little and
                // lets a frame leave out what did not change.
                opaque: survey
                    .as_ref()
                    .is_some_and(|survey| survey.opaque && !survey.leaves_much),
                palette,
                effort,
                merges: false,
            };
            Box::new(ApngWriter::new(target, width, height, options)?)
        }
    };
    while let Some(frame) = source.next_frame().map_err(rows_error)? {
        match &mut resizer {
            Some(resizer) => sink.frame(&resizer.frame(&frame)?)?,
            None => sink.frame(&frame)?,
        }
    }
    let patch = sink.finish()?;
    let losses = sink.losses();
    drop(sink);
    if let Some(patch) = patch {
        if holds {
            let start = patch.offset as usize;
            if let Some(place) = held.get_mut(start..start + patch.bytes.len()) {
                place.copy_from_slice(&patch.bytes);
            }
        } else {
            context.amend(patch.offset, patch.bytes, "the animation's length");
        }
    }
    output.write_all(&held)?;

    if let Some(resizer) = &resizer {
        let note = resizer.geometry.describe(info.width, info.height);
        context.loss(name, Location::default(), note);
    }
    for loss in losses {
        context.loss(name, Location::default(), loss);
    }
    report_frame_notes(source.notes(), name, context);
    Ok(())
}

/// A still image on its way into a GIF: held whole, since its palette
/// comes before its pixels.
#[derive(Default)]
pub(super) struct GifRows {
    width: u32,
    height: u32,
    color: ColorType,
    pixels: Vec<u8>,
}

impl RowSink for GifRows {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> std::io::Result<()> {
        if width > 65_535 || height > 65_535 {
            return Err(invalid("a GIF holds 1 to 65535 pixels on a side"));
        }
        if !canvas_fits(width, height) {
            return Err(crate::limits::LimitError::TooLarge.into());
        }
        self.width = width;
        self.height = height;
        self.color = color;
        self.pixels = Vec::new();
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
        let start = self.pixels.len();
        self.pixels.resize(start + self.width as usize * 4, 0);
        draw_row(&mut self.pixels[start..], pixels, self.color, None);
        Ok(())
    }
}

impl GifRows {
    /// Writes the image, and reports what the format could not hold of it.
    pub(super) fn write(
        &self,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let options = GifOptions {
            plays: 1,
            quality: context.options.quality.unwrap_or(DEFAULT_QUALITY),
            dither: context.options.dither.unwrap_or_default(),
            effort: context.options.effort.unwrap_or_default(),
            ..GifOptions::default()
        };
        let mut writer = GifWriter::new(output, self.width, self.height, options)?;
        writer.frame(&Frame {
            pixels: &self.pixels,
            delay: Delay::ZERO,
            changed: Rect::whole(self.width, self.height),
        })?;
        writer.finish()?;
        for loss in writer.losses() {
            context.loss("gif", Location::default(), loss);
        }
        Ok(())
    }
}
