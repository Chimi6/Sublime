//! Every pair between the raster formats: one reader into the image hub,
//! one writer out of it. A pair is a `ImagePair` value naming its two
//! formats, its fidelity, and the reader's notes to report.

use std::io::{Read, Write};

use std::sync::OnceLock;

use crate::converter::{
    ConvertError, Converter, Entry, Fidelity, FidelityKind, Input, Location, Tier,
};
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::image::animation::AnimationNotes;
use crate::image::checked::Checked;
use crate::image::resample::Resized;
use crate::image::size::ResizeOptions;
use crate::image::{ColorType, Image};
use crate::io::bmp::{BmpError, BmpRows, BmpRowsError, read_bmp_rows, read_bmp_rows_seekable};
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
use crate::io::font::Font;
use crate::io::gif::read_gif_rows;
#[cfg(any(feature = "heic", not(feature = "trimmed")))]
use crate::io::heif::{HeifNotes, HeifRowsError, read_heif_rows, read_heif_rows_from};
use crate::io::ico::{IcoNotes, IcoRows, read_ico_rows};
use crate::io::jpeg::{DEFAULT_QUALITY, JpegError, JpegNotes, JpegRows, read_jpeg_rows};
use crate::io::netpbm::{Kind, NetpbmNotes, NetpbmRows, read_netpbm_rows};
#[cfg(all(feature = "pdf", not(feature = "pdf-render")))]
use crate::io::pdf::page_jpeg;
#[cfg(any(feature = "pdf", not(feature = "trimmed")))]
use crate::io::pdf::{PdfDocument, PdfNotes, read_pdf_rows};
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
use crate::io::png::Collect;
use crate::io::png::{PngError, PngNotes, PngRows, RowSink, RowsError, read_png_rows};
use crate::io::qoi::{QoiRows, read_qoi_rows};
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
use crate::io::svg::write::write_svg;
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
use crate::io::svg::{SvgOptions, read_svg_rows};
use crate::io::tga::{TgaRows, read_tga_rows};
use crate::io::tiff::{TiffNotes, TiffRows, read_tiff_rows};
use crate::io::webp::{WebpNotes, WebpRows, read_webp_bytes_rows, read_webp_rows};

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
use crate::trace::{Tracer, raster::Gather};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    /// Written: a PNG that may be animated. Reading, `Png` is either.
    Apng,
    Gif,
    Bmp,
    Jpeg,
    Webp,
    Qoi,
    Netpbm(Kind),
    Tga,
    Ico,
    Tiff,
    Pdf,
    Heic,
    Svg,
}

pub struct ImagePair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub read: ImageFormat,
    pub write: ImageFormat,
    pub fidelity: Fidelity,
}

impl Converter for ImagePair {
    /// A tracing is never a step on the way to something else.
    fn stands_alone(&self) -> bool {
        self.write == ImageFormat::Svg
    }

    /// Images set on a PDF page have no text, so no `--font`.
    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<crate::format::Setting> {
        let mut options = self.from.read_options.to_vec();
        // A build that draws no pages reads one page's picture out.
        if !cfg!(any(feature = "pdf-render", not(feature = "trimmed"))) {
            options.retain(|option| {
                !matches!(
                    option,
                    crate::format::Setting::Pages | crate::format::Setting::Dpi
                )
            });
        }
        options.extend(
            self.to.write_options.iter().filter(|option| {
                !(self.to.id == "pdf" && **option == crate::format::Setting::Font)
            }),
        );
        options
    }

    /// A PDF's pages are pictures of their own.
    fn splits(&self) -> bool {
        cfg!(any(feature = "pdf-render", not(feature = "trimmed"))) && self.read == ImageFormat::Pdf
    }

    #[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
    fn convert_parts(
        &self,
        mut input: Input<'_>,
        parts: &mut dyn crate::converter::Parts,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        if self.read != ImageFormat::Pdf {
            let output = parts.part("")?;
            return self.convert(input, output, context);
        }
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        pages::convert(&bytes, self.write, parts, self.name, context)
    }

    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        #[cfg(any(feature = "animation", not(feature = "trimmed")))]
        if super::frames::holds_frames(self.read, self.write, self.from == self.to) {
            return self.convert_told(input, output, context);
        }
        #[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
        if self.read == ImageFormat::Pdf {
            let mut bytes = Vec::new();
            input.read_to_end(&mut bytes)?;
            return pages::convert_one(&bytes, self.write, output, self.name, context);
        }
        // A resized JPEG is decoded and coded again: it cannot be copied.
        let resizes = context.options.resize.resizes();
        // Every pair streams: the reader hands rows to the writer and no
        // image is held beyond what a format itself needs (a bottom-up
        // BMP's pixel data, a WebP's bitstream, an interlaced PNG).
        match (self.read, self.write, resizes) {
            // A PDF page whose image is a plain JPEG gives its bytes.
            #[cfg(all(feature = "pdf", not(feature = "pdf-render")))]
            (ImageFormat::Pdf, ImageFormat::Jpeg, _) => {
                let mut pdf = Vec::new();
                input.read_to_end(&mut pdf)?;
                let page = context.options.page;
                let embedded =
                    page_jpeg(&pdf, page).map_err(|failure| ConvertError::Malformed {
                        location: Location::default(),
                        message: failure.0,
                    })?;
                if let Some((jpeg, notes)) = embedded.filter(|_| !resizes) {
                    output.write_all(&jpeg)?;
                    report_pdf_notes(notes, self.name, context);
                    return Ok(());
                }
                let mut bytes = &pdf[..];
                let mut again = Input::Stream(&mut bytes);
                let (read, name) = (self.read, self.name);
                write_rows(self.write, output, context, &mut |sink, context| {
                    read_resized(read, &mut again, sink, name, context)
                })
            }
            // A JPEG goes onto a PDF page as it is, unless it is resized
            // or its Exif turns it (a PDF viewer would show it as stored).
            #[cfg(any(feature = "pdf", not(feature = "trimmed")))]
            (ImageFormat::Jpeg, ImageFormat::Pdf, false) => {
                let mut jpeg = Vec::new();
                input.read_to_end(&mut jpeg)?;
                let turned = crate::io::jpeg::reader::exif_orientation_of(&jpeg)
                    .is_some_and(|orientation| (2..=8).contains(&orientation));
                if turned {
                    let mut bytes = &jpeg[..];
                    let mut again = Input::Stream(&mut bytes);
                    let (read, name) = (self.read, self.name);
                    return write_rows(self.write, output, context, &mut |sink, context| {
                        read_resized(read, &mut again, sink, name, context)
                    });
                }
                let effort = context.options.effort.unwrap_or_default();
                let mut document = PdfDocument::new(output)?.with_effort(effort);
                document
                    .jpeg_page(&jpeg)
                    .map_err(|failure| ConvertError::Malformed {
                        location: Location::default(),
                        message: failure.0,
                    })?;
                document.finish()?;
                Ok(())
            }
            // An icon holds several sizes and is scaled down to them: a
            // drawing is drawn as large as the largest, not at its own size.
            #[cfg(any(feature = "svg", not(feature = "trimmed")))]
            (ImageFormat::Svg, ImageFormat::Ico, false) => {
                let sizes = context.options.resize.sizes.as_ref();
                let largest = sizes.and_then(|sizes| sizes.last()).copied();
                let side = Some(largest.unwrap_or(256));
                let resize = ResizeOptions {
                    width: side,
                    height: side,
                    ..ResizeOptions::default()
                };
                let name = self.name;
                write_rows(self.write, output, context, &mut |sink, context| {
                    let mut checked = Checked::new(sink);
                    draw_svg(&mut input, &mut checked, &resize, name, context)
                })
            }
            // A drawing has no pixels to resize, and says so when asked.
            #[cfg(any(feature = "svg", not(feature = "trimmed")))]
            (_, ImageFormat::Svg, _) => {
                let (read, name) = (self.read, self.name);
                write_rows(self.write, output, context, &mut |sink, context| {
                    read_rows(read, &mut input, sink, name, context)
                })
            }
            _ => {
                let (read, name) = (self.read, self.name);
                write_rows(self.write, output, context, &mut |sink, context| {
                    read_resized(read, &mut input, sink, name, context)
                })
            }
        }
    }
}

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
impl ImagePair {
    /// Converts between two formats that hold animations: frame by frame
    /// when the file is one, and as the still image it is when not.
    fn convert_told(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use super::frames::{self, Told};
        let (read, write, name) = (self.read, self.write, self.name);
        let mut still = |input: &mut Input<'_>, context: &mut Context<'_>| {
            write_rows(write, output, context, &mut |sink, context| {
                read_resized(read, input, sink, name, context)
            })
        };
        match frames::tell(read, input)? {
            Told::Animation(file) => frames::convert(read, write, file, output, name, context),
            Told::Still(mut file) => still(&mut Input::Rewindable(&mut file), context),
            Told::Started(head, rest) => still(&mut Input::Stream(&mut head.chain(rest)), context),
        }
    }
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
mod pages;

/// What `--quality` costs a WebP, which is lossless without it.
pub(super) fn lossy_webp(quality: u8) -> String {
    format!("the picture is coded lossy at quality {quality}, its colour at half the resolution")
}

/// What fills a writer's sink with an image: a reader, or pixels in hand.
type Feed<'a> = dyn FnMut(&mut dyn RowSink, &mut Context<'_>) -> Result<(), ConvertError> + 'a;

/// Makes the writer of `write` over `output`, with the options'
/// quality and effort, and has `feed` fill it.
#[inline(never)]
fn write_rows(
    write: ImageFormat,
    output: &mut dyn Write,
    context: &mut Context<'_>,
    feed: &mut Feed<'_>,
) -> Result<(), ConvertError> {
    let quality = context.options.quality.unwrap_or(DEFAULT_QUALITY);
    let effort = context.options.effort.unwrap_or_default();
    match write {
        #[cfg(not(any(feature = "animation", not(feature = "trimmed"))))]
        ImageFormat::Gif => Err(ConvertError::Unsupported(
            "GIF is read, not written, in this build: writing comes with the animation family"
                .to_string(),
        )),
        #[cfg(any(feature = "animation", not(feature = "trimmed")))]
        ImageFormat::Gif => {
            let mut rows = super::frames::GifRows::default();
            feed(&mut rows, context)?;
            rows.write(output, context)
        }
        ImageFormat::Png | ImageFormat::Apng => {
            let mut rows = PngRows::new(output).with_effort(effort);
            feed(&mut rows, context)
        }
        ImageFormat::Bmp => {
            let mut rows = BmpRows::new(output);
            feed(&mut rows, context)
        }
        ImageFormat::Jpeg => {
            let mut rows = JpegRows::new(output, quality);
            feed(&mut rows, context)
        }
        ImageFormat::Webp => {
            let mut rows = WebpRows::new(output)
                .with_effort(effort)
                .with_quality(context.options.quality);
            feed(&mut rows, context)?;
            if let Some(quality) = context.options.quality {
                context.loss("webp", Location::default(), lossy_webp(quality));
            }
            Ok(())
        }
        ImageFormat::Qoi => {
            let mut rows = QoiRows::new(output);
            feed(&mut rows, context)
        }
        ImageFormat::Netpbm(kind) => {
            let mut rows = NetpbmRows::new(output, kind);
            feed(&mut rows, context)?;
            if let Some(loss) = rows.loss() {
                let name = if kind == Kind::Pbm { "pbm" } else { "pgm" };
                context.loss(name, Location::default(), loss);
            }
            Ok(())
        }
        ImageFormat::Tga => {
            let mut rows = TgaRows::new(output);
            feed(&mut rows, context)
        }
        ImageFormat::Ico => {
            let mut rows = IcoRows::new(output)
                .with_effort(effort)
                .with_sizes(context.options.resize.sizes.clone());
            feed(&mut rows, context)?;
            if let Some(loss) = rows.loss() {
                context.loss("ico", Location::default(), loss);
            }
            Ok(())
        }
        ImageFormat::Tiff => {
            let mut rows = TiffRows::new(output).with_effort(effort);
            feed(&mut rows, context)
        }
        #[cfg(not(any(feature = "pdf", not(feature = "trimmed"))))]
        ImageFormat::Pdf => Err(ConvertError::Unsupported(
            "PDF is not in this build".to_string(),
        )),
        #[cfg(any(feature = "pdf", not(feature = "trimmed")))]
        ImageFormat::Pdf => {
            let mut document = PdfDocument::new(output)?.with_effort(effort);
            let mut page = document.image_page();
            feed(&mut page, context)?;
            document.finish()?;
            Ok(())
        }
        #[cfg(not(any(feature = "heic", not(feature = "trimmed"))))]
        ImageFormat::Heic => Err(ConvertError::Unsupported(
            "HEIC is not in this build".to_string(),
        )),
        #[cfg(any(feature = "heic", not(feature = "trimmed")))]
        ImageFormat::Heic => {
            let quality = context
                .options
                .quality
                .unwrap_or(crate::io::heif::write::DEFAULT_QUALITY);
            let mut rows =
                crate::io::heif::write::HeicRows::new(output, quality).with_effort(effort);
            feed(&mut rows, context)?;
            if let Some(loss) = rows.loss() {
                context.loss("heic", Location::default(), loss);
            }
            Ok(())
        }
        #[cfg(not(any(feature = "svg", not(feature = "trimmed"))))]
        ImageFormat::Svg => Err(ConvertError::Unsupported(
            "SVG is not in this build".to_string(),
        )),
        #[cfg(any(feature = "svg", not(feature = "trimmed")))]
        ImageFormat::Svg => {
            let mut gather = Gather::default();
            feed(&mut gather, context)?;
            let drawing = Tracer::new(gather)
                .trace(&context.options.trace)
                .map_err(|refused| ConvertError::Unsupported(refused.to_string()))?;
            for warning in drawing.notes.warnings() {
                context.warning(warning);
            }
            write_svg(&drawing, output)?;
            Ok(())
        }
    }
}

/// The writer for an image format, by id, with what it loses, when
/// there is one.
pub fn writer_for(format_id: &str) -> Option<(ImageFormat, &'static Fidelity)> {
    CODECS
        .iter()
        .filter(|codec| codec.format.id == format_id)
        .find_map(|codec| Some((codec.kind, codec.write.as_ref()?)))
}

/// Writes pixels in hand as an image in the format `write`: `height`
/// rows of `width` pixels of `color`, eight bits a channel, top row
/// first, nothing between rows, alpha not premultiplied (what a
/// browser's `ImageData` holds, for `Rgba`). No container is parsed and
/// no copy of the image is made: each row goes to the writer from where
/// it lies. Pixels whose alpha is 255 throughout are written without an
/// alpha channel (the same picture, in three quarters of the samples).
pub fn encode_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    color: ColorType,
    write: ImageFormat,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    check_pixels(pixels, width, height, color)?;
    let opaque = match color {
        ColorType::Rgba => is_opaque::<4>(pixels),
        ColorType::GrayAlpha => is_opaque::<2>(pixels),
        ColorType::Gray | ColorType::Rgb => false,
    };
    let has_alpha = matches!(color, ColorType::Rgba | ColorType::GrayAlpha) && !opaque;
    write_rows(write, output, context, &mut |sink, context| {
        if has_alpha && sink.lays_on_white() {
            context.loss("pixels", Location::default(), LAID_ON_WHITE);
        }
        // Resized on the way, as a file's pixels are, when the options ask.
        let options = context.options;
        if !options.resize.resizes() || write == ImageFormat::Svg {
            return feed_pixels(sink, pixels, width, height, color, opaque);
        }
        let mut resized = Resized::new(sink, &options.resize);
        feed_pixels(&mut resized, pixels, width, height, color, opaque)?;
        if let Some(note) = resized.note() {
            context.loss("pixels", Location::default(), note.to_string());
        }
        Ok(())
    })
}

/// Reads a picture held in memory to trace it, and trace it again
/// (`trace::Tracer`), reporting what its reader dropped.
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
pub fn open_tracer(
    format: ImageFormat,
    bytes: &[u8],
    context: &mut Context<'_>,
) -> Result<Tracer, ConvertError> {
    if matches!(format, ImageFormat::Svg | ImageFormat::Pdf) {
        return Err(ConvertError::Unsupported(
            "only a raster picture is traced: PNG, JPEG, WebP and the like".to_string(),
        ));
    }
    let mut gather = Gather::default();
    let mut source = bytes;
    read_rows(
        format,
        &mut Input::Stream(&mut source),
        &mut gather,
        "trace",
        context,
    )?;
    Ok(Tracer::new(gather))
}

/// `open_tracer` for pixels in hand, as `encode_pixels` takes them.
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
pub fn open_tracer_of_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    color: ColorType,
) -> Result<Tracer, ConvertError> {
    check_pixels(pixels, width, height, color)?;
    let mut gather = Gather::default();
    feed_pixels(&mut gather, pixels, width, height, color, false)?;
    Ok(Tracer::new(gather))
}

/// Whether there are as many pixels as the size and the channels say.
fn check_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    color: ColorType,
) -> Result<(), ConvertError> {
    let channels = color.channels();
    let wrong = |message: &str| ConvertError::Malformed {
        location: Location::default(),
        message: message.to_string(),
    };
    if width == 0 || height == 0 {
        return Err(wrong("the image has no pixels"));
    }
    if !Image::dimensions_fit(width, height, channels) {
        return Err(wrong("the image is too large"));
    }
    let stride = width as usize * channels;
    if stride.checked_mul(height as usize) != Some(pixels.len()) {
        return Err(wrong(
            "the pixels are not width times height times the channels long",
        ));
    }
    Ok(())
}

const LAID_ON_WHITE: &str = "transparent pixels are laid on white: the format has no transparency";

/// Hands the rows of pixels in hand to `sink`, without their alpha when
/// it is 255 throughout.
fn feed_pixels(
    sink: &mut dyn RowSink,
    pixels: &[u8],
    width: u32,
    height: u32,
    color: ColorType,
    opaque: bool,
) -> Result<(), ConvertError> {
    let stride = width as usize * color.channels();
    {
        if !opaque {
            sink.start(width, height, color)?;
            for row in pixels.chunks_exact(stride) {
                sink.row(row)?;
            }
            return Ok(());
        }
        let plain = if color == ColorType::Rgba {
            ColorType::Rgb
        } else {
            ColorType::Gray
        };
        sink.start(width, height, plain)?;
        let mut without = vec![0u8; width as usize * plain.channels()];
        for row in pixels.chunks_exact(stride) {
            if color == ColorType::Rgba {
                drop_alpha::<4, 3>(row, &mut without);
            } else {
                drop_alpha::<2, 1>(row, &mut without);
            }
            sink.row(&without)?;
        }
        Ok(())
    }
}

/// Whether every pixel's alpha (the last of its `N` channels) is 255.
/// The alphas of a piece are folded together and tested once, so the
/// fold is vector code and a picture with transparency is told at its
/// first such piece.
fn is_opaque<const N: usize>(pixels: &[u8]) -> bool {
    pixels.chunks(N * 4096).all(|piece| {
        let folded = piece
            .chunks_exact(N)
            .fold(255u8, |all, pixel| all & pixel[N - 1]);
        folded == 255
    })
}

/// A row of `FROM`-channel pixels without their last channel.
fn drop_alpha<const FROM: usize, const TO: usize>(row: &[u8], without: &mut [u8]) {
    for (target, pixel) in without.chunks_exact_mut(TO).zip(row.chunks_exact(FROM)) {
        target.copy_from_slice(&pixel[..TO]);
    }
}

impl ImagePair {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: self.fidelity,
            tier: Tier::Native,
            converter: self,
        }
    }
}

pub(super) fn rows_error(error: RowsError) -> ConvertError {
    match error {
        RowsError::Png(error) => error.into(),
        RowsError::Io(error) => error.into(),
    }
}

/// The reader for an image format, by id, when there is one.
pub fn reader_for(format_id: &str) -> Option<ImageFormat> {
    CODECS
        .iter()
        .find(|codec| codec.format.id == format_id && codec.read.is_some())
        .map(|codec| read_kind(codec.kind))
}

/// Reads `format` from the input into `sink`, reporting what the reader
/// dropped under `name`.
pub fn read_image(
    format: ImageFormat,
    input: &mut Input<'_>,
    sink: &mut dyn RowSink,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    read_rows(format, input, sink, name, context)
}

/// What an image file is, as read by `probe_image`: its size as shown
/// (what a conversion writes, and what a browser shows) and as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageProbe {
    /// The size as displayed: the stored size turned by the orientation.
    pub width: u32,
    pub height: u32,
    /// The size of the pixels as the file stores them.
    pub stored_width: u32,
    pub stored_height: u32,
    /// How the stored pixels are turned to be shown, as Exif names it
    /// (1 to 8), when the file says (HEIF's `irot` and `imir` given in
    /// these terms); `None` when it does not.
    pub orientation: Option<u16>,
    pub color: ColorType,
}

/// A sink that keeps what a reader says before the first row, then
/// stops it.
#[derive(Default)]
struct Probe {
    orientation: Option<u16>,
    size: Option<(u32, u32, ColorType)>,
}

impl RowSink for Probe {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> std::io::Result<()> {
        self.size = Some((width, height, color));
        Err(std::io::Error::other("probed"))
    }

    fn row(&mut self, _pixels: &[u8]) -> std::io::Result<()> {
        Err(std::io::Error::other("probed"))
    }

    fn turned(&mut self, orientation: u16) {
        self.orientation = Some(orientation);
    }
}

/// Reads an image's size and orientation: the reader runs until it would
/// hand over the first row (for JPEG and PNG, that is after the headers;
/// a format decoded whole, as WebP and HEIC are, is decoded first).
pub fn probe_image(
    format: ImageFormat,
    bytes: &[u8],
    context: &mut Context<'_>,
) -> Result<ImageProbe, ConvertError> {
    let mut probe = Probe::default();
    let mut source = bytes;
    let mut input = Input::Stream(&mut source);
    let read = read_unguarded(format, &mut input, &mut probe, "probe", context);
    let Some((width, height, color)) = probe.size else {
        read?;
        return Err(ConvertError::Malformed {
            location: Location::default(),
            message: "the image has no pixels".to_string(),
        });
    };
    let transposed = probe
        .orientation
        .is_some_and(|orientation| orientation >= 5);
    let (stored_width, stored_height) = if transposed {
        (height, width)
    } else {
        (width, height)
    };
    Ok(ImageProbe {
        width,
        height,
        stored_width,
        stored_height,
        orientation: probe.orientation,
        color,
    })
}

/// Reads `format` into `sink` as `read_rows` does, resized on the way
/// when the options ask for it, and reports the resize as a loss.
fn read_resized(
    format: ImageFormat,
    input: &mut Input<'_>,
    sink: &mut dyn RowSink,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let options = context.options;
    // A drawing is drawn at the size asked for: no pixels to resize.
    if !options.resize.resizes() || format == ImageFormat::Svg {
        return read_rows(format, input, sink, name, context);
    }
    let mut resized = Resized::new(sink, &options.resize);
    read_rows(format, input, &mut resized, name, context)?;
    if let Some(note) = resized.note() {
        context.loss(name, Location::default(), note.to_string());
    }
    Ok(())
}

/// Reads `format` from the input into `sink`, reporting what the reader
/// dropped. The sink is guarded: an image of no pixels, one that starts
/// twice, or rows that are not the image's is the file's fault, whichever
/// reader let it through.
fn read_rows(
    format: ImageFormat,
    input: &mut Input<'_>,
    sink: &mut dyn RowSink,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut checked = Checked::new(sink);
    let read = read_unguarded(format, input, &mut checked, name, context);
    let refused = match (checked.failure(), &read) {
        (Some(message), _) => Some(message),
        (None, Ok(())) => checked.finish().err(),
        (None, Err(_)) => None,
    };
    if checked.laid_on_white() {
        context.loss(name, Location::default(), LAID_ON_WHITE);
    }
    if let Some((across, _)) = checked.dropped_density() {
        // As an integer: no image build formats floats otherwise.
        let across = across.round() as u32;
        context.warning(format!(
            "the resolution ({across} pixels per inch) is dropped (metadata is not carried)"
        ));
    }
    match refused {
        Some(message) => Err(ConvertError::Malformed {
            location: Location::default(),
            message: message.to_string(),
        }),
        None => read,
    }
}

fn read_unguarded(
    format: ImageFormat,
    input: &mut Input<'_>,
    sink: &mut dyn RowSink,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    match format {
        ImageFormat::Gif => {
            let (notes, others) = read_gif_rows(input, sink).map_err(rows_error)?;
            if others > 0 {
                report_dropped_frames(others as usize, name, context);
            }
            report_frame_notes(&notes, name, context);
        }
        ImageFormat::Png | ImageFormat::Apng => {
            let notes = read_png_rows(input, sink).map_err(rows_error)?;
            report_png_notes(notes, name, context);
        }
        ImageFormat::Bmp => match match input {
            Input::Rewindable(file) => read_bmp_rows_seekable(*file, sink),
            Input::Stream(stream) => read_bmp_rows(*stream, sink),
        } {
            Ok(()) => {}
            Err(BmpRowsError::Bmp(error)) => return Err(error.into()),
            Err(BmpRowsError::Io(error)) => return Err(error.into()),
        },
        ImageFormat::Jpeg => {
            let notes = read_jpeg_rows(input, sink).map_err(rows_error)?;
            report_jpeg_notes(notes, context);
        }
        ImageFormat::Webp => {
            // A file in memory is decoded where it lies.
            let held = match input {
                Input::Rewindable(file) => file.in_memory(),
                Input::Stream(_) => None,
            };
            let read = match held {
                Some(bytes) => read_webp_bytes_rows(bytes, sink),
                None => read_webp_rows(input, sink),
            };
            let notes = read.map_err(rows_error)?;
            report_webp_notes(notes, name, context);
        }
        ImageFormat::Qoi => read_qoi_rows(input, sink).map_err(rows_error)?,
        ImageFormat::Tga => read_tga_rows(input, sink).map_err(rows_error)?,
        ImageFormat::Ico => {
            let notes = read_ico_rows(input, sink).map_err(rows_error)?;
            report_ico_notes(notes, context);
        }
        #[cfg(not(any(feature = "pdf", not(feature = "trimmed"))))]
        ImageFormat::Pdf => {
            return Err(ConvertError::Unsupported(
                "PDF is not in this build".to_string(),
            ));
        }
        #[cfg(any(feature = "pdf", not(feature = "trimmed")))]
        ImageFormat::Pdf => {
            let notes = read_pdf_rows(input, sink, context.options.page).map_err(rows_error)?;
            report_pdf_notes(notes, name, context);
        }
        ImageFormat::Tiff => {
            let notes = read_tiff_rows(input, sink).map_err(rows_error)?;
            report_tiff_notes(notes, name, context);
        }
        ImageFormat::Netpbm(_) => {
            let notes = read_netpbm_rows(input, sink).map_err(rows_error)?;
            report_netpbm_notes(notes, name, context);
        }
        #[cfg(not(any(feature = "heic", not(feature = "trimmed"))))]
        ImageFormat::Heic => {
            return Err(ConvertError::Unsupported(
                "HEIC is not in this build".to_string(),
            ));
        }
        #[cfg(any(feature = "heic", not(feature = "trimmed")))]
        ImageFormat::Heic => {
            // The container's items sit anywhere in the file: a file is
            // read an item at a time, a stream whole.
            let read = match input {
                Input::Rewindable(reader) => read_heif_rows_from(&mut **reader, sink),
                Input::Stream(stream) => {
                    let mut file = Vec::new();
                    stream.read_to_end(&mut file)?;
                    read_heif_rows(&file, sink)
                }
            };
            let notes = read.map_err(|error| match error {
                HeifRowsError::Heif(error) => {
                    let unsupported = error.0.contains("not supported") || error.0.contains("only");
                    if unsupported {
                        ConvertError::Unsupported(error.to_string())
                    } else {
                        ConvertError::Malformed {
                            location: Location::default(),
                            message: error.to_string(),
                        }
                    }
                }
                HeifRowsError::Io(error) => error.into(),
            })?;
            report_heif_notes(notes, name, context);
        }
        #[cfg(not(any(feature = "svg", not(feature = "trimmed"))))]
        ImageFormat::Svg => {
            return Err(ConvertError::Unsupported(
                "SVG is not in this build".to_string(),
            ));
        }
        #[cfg(any(feature = "svg", not(feature = "trimmed")))]
        ImageFormat::Svg => read_svg(input, sink, name, context)?,
    }
    Ok(())
}

/// A picture inside a drawing, held whole: refused at its header when it
/// has more pixels than the drawing may still hold. Kept as RGBA, the form
/// it is drawn from, so that no second copy is made of it.
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
#[derive(Default)]
struct Held {
    most: u64,
    /// Whether that is why it was not read.
    is_too_large: bool,
    channels: usize,
    collect: Collect,
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
impl RowSink for Held {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> std::io::Result<()> {
        if u64::from(width) * u64::from(height) > self.most {
            self.is_too_large = true;
            return Err(crate::limits::LimitError::TooLarge.into());
        }
        self.channels = color.channels();
        self.collect.start(width, height, ColorType::Rgba)
    }

    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
        if self.channels == 4 {
            return self.collect.row(pixels);
        }
        let held = &mut self.collect.image.pixels;
        for pixel in pixels.chunks_exact(self.channels) {
            held.extend_from_slice(&match pixel {
                [gray] => [*gray, *gray, *gray, 255],
                [gray, alpha] => [*gray, *gray, *gray, *alpha],
                [red, green, blue, ..] => [*red, *green, *blue, 255],
                [] => [0; 4],
            });
        }
        Ok(())
    }
}

/// Draws an SVG at its own size or the one the options ask for.
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
fn read_svg(
    input: &mut dyn Read,
    sink: &mut dyn RowSink,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let options = context.options;
    draw_svg(input, sink, &options.resize, name, context)
}

/// Draws an SVG at the size `resize` asks for and reports what it left out.
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
fn draw_svg(
    input: &mut dyn Read,
    sink: &mut dyn RowSink,
    resize: &ResizeOptions,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    // Raster pictures inside the drawing are read by the codecs here.
    let decode = |bytes: &[u8], most: u64| {
        let mut held = Held {
            most,
            ..Held::default()
        };
        let read = decode_image(bytes, &mut held);
        if held.is_too_large {
            return Err(crate::limits::LimitError::TooLarge);
        }
        Ok(read.ok().map(|()| held.collect.image))
    };
    let mut fonts = Vec::new();
    if let Some(font) = &context.options.font {
        let font = Font::parse(std::sync::Arc::clone(font), 0)
            .map_err(|error| ConvertError::Unsupported(format!("the font given: {error}")))?;
        fonts.push(std::sync::Arc::new(font));
    }
    fonts.extend(context.options.fonts.iter().cloned());
    let options = SvgOptions {
        resize,
        decode: &decode,
        fonts,
        installed_fonts: cfg!(not(target_arch = "wasm32")),
    };
    let notes = read_svg_rows(input, sink, options).map_err(rows_error)?;
    if notes.unset.count > 0 {
        let source = if cfg!(target_arch = "wasm32") {
            "supplied"
        } else {
            "installed"
        };
        context.loss(
            name,
            Location::default(),
            format!(
                "{} characters no {source} font covers are not drawn: {}",
                notes.unset.count,
                notes.unset.describe()
            ),
        );
        context.emit(crate::event::Event::UncoveredCharacters {
            converter: name,
            characters: notes.unset.count,
            scripts: notes.unset.ranked(),
            sample: notes.unset.sample.clone(),
        });
    }
    for loss in notes.losses() {
        context.loss(name, Location::default(), loss);
    }
    Ok(())
}

fn report_png_notes(notes: PngNotes, name: &'static str, context: &mut Context<'_>) {
    if notes.sixteen_bit {
        context.loss(
            name,
            Location::default(),
            "16-bit samples reduced to 8 bits",
        );
    }
    if notes.other_frames > 0 {
        report_dropped_frames(notes.other_frames as usize, name, context);
    }
    for chunk in notes.dropped_chunks {
        let kind = String::from_utf8_lossy(&chunk).to_string();
        context.warning(format!("{kind} chunk dropped (metadata is not carried)"));
    }
}

fn report_jpeg_notes(notes: JpegNotes, context: &mut Context<'_>) {
    for name in notes.dropped {
        context.warning(format!("{name} segment dropped (metadata is not carried)"));
    }
}

fn report_netpbm_notes(notes: NetpbmNotes, name: &'static str, context: &mut Context<'_>) {
    if notes.maxval > 255 && !notes.deep {
        context.loss(
            name,
            Location::default(),
            "16-bit samples reduced to 8 bits",
        );
    }
    if notes.others > 0 {
        let what = format!(
            "the first picture is kept and {} more are dropped",
            notes.others
        );
        context.loss(name, Location::default(), what);
    }
}

/// The other sizes are the same picture, so a warning.
fn report_ico_notes(notes: IcoNotes, context: &mut Context<'_>) {
    if notes.others > 0 {
        context.warning(format!(
            "the largest image is kept and {} other sizes are dropped",
            notes.others
        ));
    }
    if notes.cursor {
        context.warning("the cursor's hotspot is dropped".to_string());
    }
}

fn report_tiff_notes(notes: TiffNotes, name: &'static str, context: &mut Context<'_>) {
    let others = &notes.others;
    if others.pages > 0 {
        let what = format!(
            "the first page is kept and {} more are dropped",
            others.pages
        );
        context.loss(name, Location::default(), what);
    }
    if others.masks > 0 {
        let what = format!("{} transparency masks are not applied", others.masks);
        context.loss(name, Location::default(), what);
    }
    if others.copies > 0 {
        context.warning(format!("{} smaller copies are dropped", others.copies));
    }
    if notes.extra_channels > 0 {
        let what = format!(
            "{} channels beyond the colors are dropped",
            notes.extra_channels
        );
        context.loss(name, Location::default(), what);
    }
    if notes.fine_palette {
        context.loss(
            name,
            Location::default(),
            "the palette's 16-bit colors reduced to 8 bits",
        );
    }
    if notes.sixteen_bit {
        context.loss(
            name,
            Location::default(),
            "16-bit samples reduced to 8 bits",
        );
    }
    if notes.cmyk {
        context.loss(
            name,
            Location::default(),
            "CMYK converted to RGB without a color profile",
        );
    }
}

#[cfg(any(feature = "pdf", not(feature = "trimmed")))]
fn report_pdf_notes(notes: PdfNotes, name: &'static str, context: &mut Context<'_>) {
    if notes.pages > 1 && context.options.page.is_none() {
        let what = format!(
            "page 1 of {} is read and the rest are left out (choose another with --page)",
            notes.pages
        );
        context.loss(name, Location::default(), what);
    }
    if notes.other_images > 0 {
        let what = format!(
            "the page's largest image is kept and {} other images are dropped",
            notes.other_images
        );
        context.loss(name, Location::default(), what);
    }
    if notes.sixteen_bit {
        context.loss(
            name,
            Location::default(),
            "16-bit samples reduced to 8 bits",
        );
    }
    if notes.cmyk {
        context.loss(
            name,
            Location::default(),
            "CMYK converted to RGB without a color profile",
        );
    }
}

#[cfg(any(feature = "heic", not(feature = "trimmed")))]
fn report_heif_notes(notes: HeifNotes, name: &'static str, context: &mut Context<'_>) {
    if let Some(depth) = notes.deep {
        context.loss(
            name,
            Location::default(),
            format!("{depth}-bit samples reduced to 8 bits"),
        );
    }
    if notes.profile_dropped {
        context.warning(
            "the color profile is dropped (the output format does not carry one here)".to_string(),
        );
    }
    if notes.exif_dropped {
        context.warning(
            "the Exif metadata is dropped (the output format does not carry it here)".to_string(),
        );
    }
    if notes.other_images > 0 {
        let what = format!(
            "the primary image is read and {} other images are dropped",
            notes.other_images
        );
        context.loss(name, Location::default(), what);
    }
    if notes.sequence {
        context.loss(
            name,
            Location::default(),
            "the still picture is read and the file's image sequence is dropped",
        );
    }
    // Nearly every phone's photograph has one, and the picture is whole
    // without it.
    if notes.auxiliary_images > 0 {
        context.warning(format!(
            "{} images that belong to the picture are dropped (depth maps, HDR gain maps, mattes)",
            notes.auxiliary_images
        ));
    }
}

fn report_webp_notes(notes: WebpNotes, name: &'static str, context: &mut Context<'_>) {
    for dropped in notes.dropped {
        context.warning(format!("{dropped} chunk dropped (metadata is not carried)"));
    }
    if notes.frames_dropped > 0 {
        report_dropped_frames(notes.frames_dropped, name, context);
    }
}

/// Reports what a reader of frames left out.
pub(super) fn report_frame_notes(
    notes: &AnimationNotes,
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
        context.warning(oddity.message.to_string());
    }
}

fn report_dropped_frames(count: usize, name: &'static str, context: &mut Context<'_>) {
    context.loss(
        name,
        Location::default(),
        format!("an animation: the first frame is kept and {count} more are dropped"),
    );
}

impl From<JpegError> for ConvertError {
    fn from(error: JpegError) -> Self {
        let unsupported = error.0.contains("not supported");
        if unsupported {
            ConvertError::Unsupported(error.0)
        } else {
            ConvertError::Malformed {
                location: Location::default(),
                message: error.0,
            }
        }
    }
}

impl From<PngError> for ConvertError {
    fn from(error: PngError) -> Self {
        ConvertError::Malformed {
            location: Location::default(),
            message: error.0,
        }
    }
}

impl From<BmpError> for ConvertError {
    fn from(error: BmpError) -> Self {
        let unsupported = error.0.contains("not supported");
        if unsupported {
            ConvertError::Unsupported(error.0)
        } else {
            ConvertError::Malformed {
                location: Location::default(),
                message: error.0,
            }
        }
    }
}

/// One raster format: what its reader and its writer lose. Every pair
/// between two codecs is generated from this table, its fidelity the
/// worse of the reader's and the writer's with both texts.
struct Codec {
    format: &'static Format,
    kind: ImageFormat,
    /// What the reader loses; `None` for a format only written.
    read: Option<Fidelity>,
    /// What it loses into a format that holds animations, for one that is
    /// itself such a format.
    read_frames: Option<Fidelity>,
    /// What the writer loses; `None` for a format only read.
    write: Option<Fidelity>,
}

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
const SVG_LOSS: &str = "the drawing becomes pixels, drawn at its own size or the one --width, --height or --scale asks for, transparent where nothing is drawn; text is set in the fonts named when they are embedded, given or installed and in others when not; animation, scripts, and foreign (HTML) content are left out, and nothing is fetched: linked pictures are not drawn; each is reported when found";

#[cfg(any(feature = "svg", not(feature = "trimmed")))]
const TRACE_LOSS: &str = "the picture is traced: its flat areas become shapes in a few colours (--colors) with lines and curves for edges, and what lies between colours, gradients and texture among them, is not kept; made for logos, icons and line art, not photos";

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
const PDF_READ: Fidelity = Fidelity::Lossy(
    "a page becomes pixels on white paper, drawn at 150 dots an inch or as --dpi, --width, --height or --scale ask (a page that is one picture and nothing else keeps its own pixels); the first page, or those --page and --pages name, a file each; text is set in the fonts the file holds and in stand-ins for those it does not; what cannot be drawn is reported by name",
);
#[cfg(all(feature = "pdf", feature = "trimmed", not(feature = "pdf-render")))]
const PDF_READ: Fidelity = Fidelity::Conditional(
    "the chosen page's largest image is read (--page, the first by default); a page's vector content is not rendered, and other pages and images are dropped",
);

const JPEG_LOSS: &str = "JPEG is lossy: the image is re-encoded at the quality given (85 by default, 4:2:0 chroma below 90) and alpha is flattened onto white";

const PNG_STILL_READ: &str = "pixels turned upright by the orientation of an eXIf chunk before the image data; 16-bit samples stay 16-bit into PNG, TIFF, and Netpbm and become 8-bit elsewhere (and from interlaced files); metadata (gamma, color profile, text, Exif) is dropped; an animation keeps its first frame";

const PNG_READ: &str = "pixels turned upright by the orientation of an eXIf chunk before the image data; 16-bit samples stay 16-bit into PNG, TIFF, and Netpbm and become 8-bit elsewhere (and from interlaced files); metadata (gamma, color profile, text, Exif) is dropped, and an animation's delays are rounded where the target cannot hold them";

const WEBP_FRAMES_READ: &str = "pixels as decoded (a lossy WebP decodes exactly as libwebp does), every frame of an animation; metadata (ICC, Exif, XMP) is dropped, and the Exif orientation is not applied, as browsers do not apply it";

const GIF_READ: &str =
    "an animation keeps its first frame; comments and application data are dropped";

const GIF_FRAMES_READ: &str = "comments and application data are dropped";

const GIF_WRITE: &str = "256 colors a frame: a frame with more is reduced to a palette chosen for it and dithered (--dither), partly transparent pixels become opaque or fully transparent, and frame delays are rounded to hundredths of a second";

/// How many codecs the build has: the image family's fourteen, APNG, PDF, and
/// HEIC, each when its family is in.
const CODEC_COUNT: usize = if cfg!(any(feature = "images", not(feature = "trimmed"))) {
    14
} else {
    0
} + if cfg!(any(feature = "animation", not(feature = "trimmed"))) {
    1
} else {
    0
} + if cfg!(any(feature = "pdf", not(feature = "trimmed"))) {
    1
} else {
    0
} + if cfg!(any(feature = "heic", not(feature = "trimmed"))) {
    1
} else {
    0
} + if cfg!(any(feature = "svg", not(feature = "trimmed"))) {
    1
} else {
    0
};

static CODECS: [Codec; CODEC_COUNT] = [
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::PNG,
        kind: ImageFormat::Png,
        read: Some(Fidelity::Conditional(PNG_STILL_READ)),
        read_frames: Some(Fidelity::Conditional(PNG_READ)),
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "animation", not(feature = "trimmed")))]
    Codec {
        format: &formats::APNG,
        kind: ImageFormat::Apng,
        read: Some(Fidelity::Conditional(PNG_STILL_READ)),
        read_frames: Some(Fidelity::Conditional(PNG_READ)),
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::GIF,
        kind: ImageFormat::Gif,
        read: Some(Fidelity::Conditional(GIF_READ)),
        read_frames: Some(Fidelity::Conditional(GIF_FRAMES_READ)),
        write: if cfg!(any(feature = "animation", not(feature = "trimmed"))) {
            Some(Fidelity::Conditional(GIF_WRITE))
        } else {
            None
        },
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::BMP,
        kind: ImageFormat::Bmp,
        read: Some(Fidelity::Lossless),
        read_frames: None,
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::JPEG,
        kind: ImageFormat::Jpeg,
        read: Some(Fidelity::Conditional(
            "pixels as decoded, turned upright by their Exif orientation; the color profile and Exif are carried into PNG and JPEG and dropped elsewhere, as are XMP and comments",
        )),
        read_frames: None,
        write: Some(Fidelity::Lossy(JPEG_LOSS)),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::WEBP,
        kind: ImageFormat::Webp,
        read: Some(Fidelity::Conditional(
            "pixels as decoded (a lossy WebP decodes exactly as libwebp does); an animation keeps its first frame; metadata (ICC, Exif, XMP) is dropped, and the Exif orientation is not applied, as browsers do not apply it",
        )),
        read_frames: Some(Fidelity::Conditional(WEBP_FRAMES_READ)),
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::QOI,
        kind: ImageFormat::Qoi,
        read: Some(Fidelity::Lossless),
        read_frames: None,
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::PBM,
        kind: ImageFormat::Netpbm(Kind::Pbm),
        read: Some(Fidelity::Conditional(
            "the first picture of a file that holds several is read",
        )),
        read_frames: None,
        write: Some(Fidelity::Lossy(
            "black and white: color becomes luma, alpha is flattened onto white, and gray below half is black",
        )),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::PGM,
        kind: ImageFormat::Netpbm(Kind::Pgm),
        read: Some(Fidelity::Conditional(NETPBM_READ)),
        read_frames: None,
        write: Some(Fidelity::Conditional(
            "color becomes luma and alpha is flattened onto white",
        )),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::PPM,
        kind: ImageFormat::Netpbm(Kind::Ppm),
        read: Some(Fidelity::Conditional(NETPBM_READ)),
        read_frames: None,
        write: Some(Fidelity::Conditional("alpha is flattened onto white")),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::PAM,
        kind: ImageFormat::Netpbm(Kind::Pam),
        read: Some(Fidelity::Conditional(NETPBM_READ)),
        read_frames: None,
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::TGA,
        kind: ImageFormat::Tga,
        read: Some(Fidelity::Conditional(
            "the ID field and any TGA 2.0 extension area (thumbnail, author, dates) are dropped",
        )),
        read_frames: None,
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::TIFF,
        kind: ImageFormat::Tiff,
        read: Some(Fidelity::Conditional(
            "the first page is read, turned upright by its Orientation tag; 16-bit gray and RGB stay 16-bit into PNG, TIFF, and Netpbm and become 8-bit elsewhere, as a palette's colors do everywhere; CMYK becomes RGB; further pages, transparency masks, and channels beyond color and alpha are dropped, and metadata (resolution, EXIF, ICC, XMP) is dropped",
        )),
        read_frames: None,
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::ICO,
        kind: ImageFormat::Ico,
        read: Some(Fidelity::Conditional(
            "the largest image is read and the icon's other sizes are dropped",
        )),
        read_frames: None,
        write: Some(Fidelity::Conditional(
            "the image is the icon's largest size (scaled down to 256 pixels if larger), with the standard smaller sizes added (or the sizes --sizes names), scaled by area averaging",
        )),
    },
    #[cfg(any(feature = "pdf", not(feature = "trimmed")))]
    Codec {
        format: &formats::PDF,
        kind: ImageFormat::Pdf,
        read: Some(PDF_READ),
        read_frames: None,
        write: Some(Fidelity::Lossless),
    },
    #[cfg(any(feature = "heic", not(feature = "trimmed")))]
    Codec {
        format: &formats::HEIC,
        kind: ImageFormat::Heic,
        read: Some(Fidelity::Conditional(
            "the primary image is read with its crop, rotation, mirroring, and alpha applied, and the file's other pictures, image sequence, depth maps, and HDR gain maps are dropped; 10-bit samples become 16-bit in PNG, TIFF, and Netpbm and 8-bit elsewhere; the color profile and Exif are carried into PNG, JPEG, and HEIC and dropped elsewhere",
        )),
        read_frames: None,
        write: Some(Fidelity::Lossy(
            "HEIC is lossy: the image is coded with HEVC at the quality given (50 by default, as heif-enc), 4:2:0 chroma, 16-bit samples at 10 bits; the color profile and Exif are carried",
        )),
    },
    #[cfg(any(feature = "svg", not(feature = "trimmed")))]
    Codec {
        format: &formats::SVG,
        kind: ImageFormat::Svg,
        read: Some(Fidelity::Lossy(SVG_LOSS)),
        read_frames: None,
        write: Some(Fidelity::Lossy(TRACE_LOSS)),
    },
    #[cfg(any(feature = "images", not(feature = "trimmed")))]
    Codec {
        format: &formats::CUR,
        kind: ImageFormat::Ico,
        read: Some(Fidelity::Conditional(
            "the largest image is read; the cursor's other sizes and its hotspot are dropped",
        )),
        read_frames: None,
        write: None,
    },
];

const NETPBM_READ: &str = "the first picture of a file that holds several is read; samples wider than 8 bits (maxval over 255) are scaled to 16 bits into PNG, TIFF, and Netpbm and to 8 bits elsewhere";

/// The worse of two fidelities, carrying both texts when both lose.
fn combine(read: &Fidelity, write: &Fidelity) -> Fidelity {
    let text = |fidelity: &Fidelity| match fidelity {
        Fidelity::Lossless => None,
        Fidelity::Conditional(text) | Fidelity::Lossy(text) => Some(*text),
    };
    let joined: &'static str = match (text(read), text(write)) {
        (None, None) => return Fidelity::Lossless,
        (Some(one), None) | (None, Some(one)) => one,
        (Some(first), Some(second)) => {
            // Built once per pair when the table is first read.
            Box::leak(format!("{first}; {second}").into_boxed_str())
        }
    };
    if read.kind() == FidelityKind::Lossy || write.kind() == FidelityKind::Lossy {
        Fidelity::Lossy(joined)
    } else {
        Fidelity::Conditional(joined)
    }
}

/// What reads a codec's files: an APNG is read as the PNG it is.
fn read_kind(kind: ImageFormat) -> ImageFormat {
    match kind {
        ImageFormat::Apng => ImageFormat::Png,
        other => other,
    }
}

/// Every pair between two codecs, built once.
pub fn pairs() -> &'static [ImagePair] {
    static PAIRS: OnceLock<Vec<ImagePair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in &CODECS {
            let Some(read) = &from.read else {
                continue;
            };
            for to in &CODECS {
                let Some(write) = &to.write else {
                    continue;
                };
                if from.format.id == to.format.id {
                    continue;
                }
                // A page's vectors are not read, and a tracing of its
                // largest picture is not what a drawing of it means.
                if from.kind == ImageFormat::Pdf && to.kind == ImageFormat::Svg {
                    continue;
                }
                let name = format!("{}-to-{}", from.format.id, to.format.id);
                let (reads, writes) = (read_kind(from.kind), to.kind);
                let read = match &from.read_frames {
                    #[cfg(any(feature = "animation", not(feature = "trimmed")))]
                    Some(frames) if super::frames::holds_frames(reads, writes, false) => frames,
                    _ => read,
                };
                pairs.push(ImagePair {
                    name: Box::leak(name.into_boxed_str()),
                    from: from.format,
                    to: to.format,
                    read: reads,
                    write: writes,
                    // A JPEG goes into a PDF as it is: nothing is decoded.
                    fidelity: if from.kind == ImageFormat::Jpeg && to.kind == ImageFormat::Pdf {
                        Fidelity::Lossless
                    } else {
                        combine(read, write)
                    },
                });
            }
        }
        pairs
    })
}

/// The pair that reads and writes `format` itself, for an image resized
/// into its own format (`photo.jpg` to `thumb.jpg`); `None` for a format
/// with no reader or no writer, for PDF, whose pages are not images, and
/// for SVG, which would be drawn and traced again.
/// These are not in the registry: with nothing resized there is nothing
/// to convert.
pub fn same_format(format: &'static Format) -> Option<&'static Entry> {
    static SAME: OnceLock<Vec<Entry>> = OnceLock::new();
    let entries = SAME.get_or_init(|| {
        let mut entries = Vec::new();
        for codec in &CODECS {
            let (Some(read), Some(write)) = (&codec.read, &codec.write) else {
                continue;
            };
            if matches!(codec.kind, ImageFormat::Pdf | ImageFormat::Svg) {
                continue;
            }
            let id = codec.format.id;
            #[cfg(any(feature = "animation", not(feature = "trimmed")))]
            let read = codec.read_frames.as_ref().unwrap_or(read);
            let pair: &'static ImagePair = Box::leak(Box::new(ImagePair {
                name: Box::leak(format!("{id}-to-{id}").into_boxed_str()),
                from: codec.format,
                to: codec.format,
                read: read_kind(codec.kind),
                write: codec.kind,
                fidelity: combine(read, write),
            }));
            entries.push(pair.entry());
        }
        entries
    });
    entries.iter().find(|entry| entry.from.id == format.id)
}

/// Every codec's format with what its reader and its writer lose
/// (`None` where it has no reader or no writer): the hub the pairs are
/// generated from, which the format map draws.
pub fn codecs() -> impl Iterator<
    Item = (
        &'static Format,
        Option<&'static Fidelity>,
        Option<&'static Fidelity>,
    ),
> {
    CODECS
        .iter()
        .map(|codec| (codec.format, codec.read.as_ref(), codec.write.as_ref()))
}

/// Whether an image codec reads or writes `format` (PDF among them).
pub fn is_image_format(format: &'static Format) -> bool {
    CODECS.iter().any(|codec| codec.format.id == format.id)
}

/// The pair from one format id to another (`pair("png", "bmp")`).
pub fn pair(from: &str, to: &str) -> &'static ImagePair {
    pairs()
        .iter()
        .find(|pair| pair.from.id == from && pair.to.id == to)
        .unwrap_or_else(|| panic!("no image pair {from} -> {to}"))
}

/// Reads a picture held in memory into `sink`, its format told by its
/// first bytes (PNG, JPEG, WebP, GIF, BMP, TIFF, QOI, ICO, HEIC): the pictures a
/// document carries, set into a PDF.
pub fn decode_image(bytes: &[u8], sink: &mut dyn RowSink) -> std::io::Result<()> {
    let format = if bytes.starts_with(b"\x89PNG") {
        ImageFormat::Png
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        ImageFormat::Jpeg
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        ImageFormat::Webp
    } else if bytes.starts_with(b"GIF8") {
        ImageFormat::Gif
    } else if bytes.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        ImageFormat::Tiff
    } else if bytes.starts_with(b"qoif") {
        ImageFormat::Qoi
    } else if bytes.starts_with(&[0, 0, 1, 0]) {
        ImageFormat::Ico
    } else if bytes.get(4..8) == Some(b"ftyp")
        && bytes.get(8..12).is_some_and(|brand| {
            matches!(
                brand,
                b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
            )
        })
    {
        ImageFormat::Heic
    } else {
        return Err(std::io::Error::other(
            "an image format there is no reader for",
        ));
    };
    let options = crate::converter::ConvertOptions::default();
    let mut events = crate::event::NullSink;
    let mut context = Context::new(&mut events, &options);
    let mut source: &[u8] = bytes;
    read_rows(
        format,
        &mut Input::Stream(&mut source),
        sink,
        "image",
        &mut context,
    )
    .map_err(|error| std::io::Error::other(error.to_string()))
}

#[cfg(all(test, any(feature = "images", not(feature = "trimmed"))))]
mod tests {
    use super::*;

    #[test]
    fn pairs_declare_their_contracts() {
        assert_eq!(pair("png", "bmp").entry().name, "png-to-bmp");
        assert_eq!(pair("png", "bmp").entry().from.id, "png");
        assert_eq!(pair("bmp", "png").entry().to.id, "png");
        assert_eq!(pair("bmp", "png").entry().fidelity, Fidelity::Lossless);
        assert_eq!(
            pair("bmp", "jpeg").entry().fidelity,
            Fidelity::Lossy(JPEG_LOSS)
        );
        assert_eq!(
            pair("webp", "jpeg").entry().fidelity.kind(),
            FidelityKind::Lossy
        );
    }

    #[test]
    fn every_codec_reaches_every_other() {
        let readers = CODECS.iter().filter(|codec| codec.read.is_some()).count();
        let writers = CODECS.iter().filter(|codec| codec.write.is_some()).count();
        let both = CODECS
            .iter()
            .filter(|codec| codec.read.is_some() && codec.write.is_some())
            .count();
        // But PDF into SVG: its pages are not traced.
        let traces = CODECS.iter().any(|codec| codec.kind == ImageFormat::Svg);
        let reads_pdf = CODECS.iter().any(|codec| codec.kind == ImageFormat::Pdf);
        let untraced = usize::from(traces && reads_pdf);
        assert_eq!(pairs().len(), readers * writers - both - untraced);
    }

    /// A test image: a gradient with noise, `channels` bytes a pixel,
    /// the alpha (when there is one) as `alpha` says.
    fn pixels(
        width: usize,
        height: usize,
        channels: usize,
        alpha: impl Fn(usize) -> u8,
    ) -> Vec<u8> {
        let mut state = 5u32;
        let mut out = Vec::with_capacity(width * height * channels);
        for index in 0..width * height {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (state >> 29) as u8;
            for channel in 0..channels {
                let last = channel + 1 == channels;
                if last && channels % 2 == 0 {
                    out.push(alpha(index));
                } else {
                    out.push(((index / 3 + channel * 40) as u8).wrapping_add(noise));
                }
            }
        }
        out
    }

    fn encoded(
        pixels: &[u8],
        width: u32,
        height: u32,
        color: ColorType,
        to: &str,
        effort: crate::format::Effort,
    ) -> Result<Vec<u8>, ConvertError> {
        let options = crate::converter::ConvertOptions {
            effort: Some(effort),
            ..Default::default()
        };
        let mut events = crate::event::NullSink;
        let mut context = Context::new(&mut events, &options);
        let (writer, _) = writer_for(to).unwrap();
        let mut out = Vec::new();
        encode_pixels(pixels, width, height, color, writer, &mut out, &mut context)?;
        Ok(out)
    }

    #[test]
    fn pixels_in_hand_are_written_as_they_are() {
        use crate::format::Effort;
        // RGB, and RGBA with real transparency, come back pixel for pixel
        // at every effort (fast is the quick deflate level).
        for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
            let rgb = pixels(123, 77, 3, |_| 255);
            let png = encoded(&rgb, 123, 77, ColorType::Rgb, "png", effort).unwrap();
            let (image, _) = crate::io::png::read_png(&png).unwrap();
            assert_eq!(
                (image.width, image.height, image.color),
                (123, 77, ColorType::Rgb)
            );
            assert_eq!(image.pixels, rgb);
            let rgba = pixels(123, 77, 4, |index| (index % 251) as u8);
            let png = encoded(&rgba, 123, 77, ColorType::Rgba, "png", effort).unwrap();
            let (image, _) = crate::io::png::read_png(&png).unwrap();
            assert_eq!(image.color, ColorType::Rgba);
            assert_eq!(image.pixels, rgba);
        }
    }

    #[test]
    fn opaque_pixels_are_written_without_alpha() {
        use crate::format::Effort;
        let rgba = pixels(200, 50, 4, |_| 255);
        let rgb: Vec<u8> = rgba
            .chunks_exact(4)
            .flat_map(|pixel| pixel[..3].to_vec())
            .collect();
        // The same bytes as the RGB pixels give, in every format.
        for to in ["png", "jpeg", "webp", "bmp", "pam"] {
            let from_rgba = encoded(&rgba, 200, 50, ColorType::Rgba, to, Effort::Balanced).unwrap();
            let from_rgb = encoded(&rgb, 200, 50, ColorType::Rgb, to, Effort::Balanced).unwrap();
            assert_eq!(from_rgba, from_rgb, "{to}");
        }
        // One pixel that is not opaque keeps the channel, wherever it is.
        let mut last = rgba.clone();
        *last.last_mut().unwrap() = 254;
        let png = encoded(&last, 200, 50, ColorType::Rgba, "png", Effort::Balanced).unwrap();
        let (image, _) = crate::io::png::read_png(&png).unwrap();
        assert_eq!(image.color, ColorType::Rgba);
        assert_eq!(image.pixels, last);
        // Gray with alpha likewise.
        let gray = pixels(64, 64, 2, |_| 255);
        let png = encoded(&gray, 64, 64, ColorType::GrayAlpha, "png", Effort::Balanced).unwrap();
        let (image, _) = crate::io::png::read_png(&png).unwrap();
        assert_eq!(image.color, ColorType::Gray);
    }

    #[test]
    fn pixels_of_the_wrong_length_are_refused() {
        use crate::format::Effort;
        let rgba = pixels(10, 10, 4, |_| 255);
        for (width, height) in [(10, 9), (11, 10), (0, 10), (10, 0), (u32::MAX, u32::MAX)] {
            let result = encoded(
                &rgba,
                width,
                height,
                ColorType::Rgba,
                "png",
                Effort::Balanced,
            );
            assert!(result.is_err(), "{width} by {height}");
        }
        assert!(writer_for("cur").is_none());
        assert!(writer_for("csv").is_none());
    }

    #[test]
    fn the_quick_level_of_a_picture_reads_back_and_is_no_larger_than_raw() {
        use crate::format::Effort;
        // Flat color, a ramp, and noise: what the quick deflate level
        // meets in runs, in repeats, and in rows it steps over.
        let flat = vec![200u8; 300 * 200 * 3];
        let ramp: Vec<u8> = (0..300 * 200 * 3)
            .map(|index| (index / 900) as u8)
            .collect();
        let noise = pixels(300, 200, 3, |_| 255);
        for image in [&flat, &ramp, &noise] {
            let fast = encoded(image, 300, 200, ColorType::Rgb, "png", Effort::Fast).unwrap();
            let (back, _) = crate::io::png::read_png(&fast).unwrap();
            assert_eq!(&back.pixels, image);
            assert!(fast.len() < image.len() + 1024);
        }
        let fast = encoded(&flat, 300, 200, ColorType::Rgb, "png", Effort::Fast).unwrap();
        assert!(fast.len() < 2048, "{} bytes", fast.len());
    }
}
