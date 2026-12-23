//! Animations between the image formats that hold them (GIF, APNG, WebP),
//! a frame at a time. What has one frame, or goes to a format of still
//! images, is `converters::image`'s.
//!
//! `open_frames` and `frame_sink` are the same readers and writers for a
//! program that edits animations: it reads frames from the one, does what it
//! does to them, and hands them to the other.

use std::io::{self, Cursor, Read, Write};

use super::image::{ImageFormat, rows_error};
use crate::converter::{ConvertError, Input, Location, RewindableRead, Rewound};
use crate::event::Context;
use crate::format::{Dither, Effort};
use crate::image::animation::{FrameResizer, FrameSink, FrameSource, Survey};
use crate::io::gif::{DEFAULT_QUALITY, GifOptions, GifReader, GifWriter};
use crate::io::png::{ApngOptions, ApngReader, ApngWriter, peek_animation};
use crate::io::webp::{self, WebpAnimationWriter, WebpReader};

/// An animation of any format, held in memory, as frames, with the id of its
/// format (`png` for a PNG that is not animated). A still image of these
/// formats is an animation of one frame.
pub fn open_frames<'a>(
    file: impl AsRef<[u8]> + 'a,
) -> Result<(&'static str, Box<dyn FrameSource + 'a>), ConvertError> {
    let head = file.as_ref();
    if head.starts_with(b"GIF8") {
        let reader = GifReader::new(Cursor::new(file)).map_err(rows_error)?;
        return Ok(("gif", Box::new(reader)));
    }
    if head.starts_with(b"RIFF") {
        let reader = WebpReader::new(file).map_err(rows_error)?;
        return Ok(("webp", Box::new(reader)));
    }
    if head.starts_with(b"\x89PNG") {
        let reader = ApngReader::new(Cursor::new(file)).map_err(rows_error)?;
        let id = if reader.is_animated() { "apng" } else { "png" };
        return Ok((id, Box::new(reader)));
    }
    Err(ConvertError::Unsupported(
        "not a GIF, PNG or WebP file".to_string(),
    ))
}

/// How `frame_sink` writes; each format takes what it has a use for.
#[derive(Debug, Clone, Default)]
pub struct FrameOptions {
    /// How many times the animation plays; 0 is without end.
    pub plays: u32,
    /// GIF: 1 to 100 (`GifOptions::quality`).
    pub quality: Option<u8>,
    pub dither: Dither,
    pub effort: Effort,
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
                palette: Vec::new(),
            };
            Box::new(GifWriter::new(output, width, height, options)?)
        }
        "apng" | "png" => {
            let options = ApngOptions {
                plays: options.plays,
                frames: options.frames,
                opaque: options.opaque,
                palette: Vec::new(),
                effort: options.effort,
            };
            Box::new(ApngWriter::new(output, width, height, options)?)
        }
        "webp" => Box::new(WebpAnimationWriter::new(
            output,
            width,
            height,
            options.plays,
            options.effort,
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
                palette: palette
                    .iter()
                    .map(|color| {
                        let [red, green, blue, _] = color.to_le_bytes();
                        [red, green, blue]
                    })
                    .collect(),
            };
            Box::new(GifWriter::new(target, width, height, options)?)
        }
        ImageFormat::Webp => Box::new(WebpAnimationWriter::new(
            target, width, height, info.plays, effort,
        )?),
        _ => {
            let has_transparent = survey.as_ref().is_some_and(|survey| survey.has_transparent);
            let mut palette: Vec<[u8; 4]> =
                colors.iter().map(|color| color.to_le_bytes()).collect();
            if has_transparent && !palette.is_empty() {
                palette.push([0; 4]);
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
    report_notes(source.notes(), name, context);
    Ok(())
}

/// Reports what a reader of frames left out.
pub(super) fn report_notes(
    notes: &crate::image::animation::AnimationNotes,
    name: &'static str,
    context: &mut Context<'_>,
) {
    if notes.sixteen_bit {
        context.loss(
            name,
            Location::default(),
            "16-bit samples reduced to 8 bits",
        );
    }
    for dropped in &notes.dropped {
        context.warning(format!("{dropped} dropped (metadata is not carried)"));
    }
    for oddity in &notes.oddities {
        context.warning(oddity.to_string());
    }
}
