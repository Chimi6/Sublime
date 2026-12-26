//! Format declarations and detection.

pub mod formats;

use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::Path;

use crate::image::tracing::{DEFAULT_CORNERS, DEFAULT_DESPECKLE, DEFAULT_SMOOTHING};

/// A loose grouping of formats for listings and docs. Not a hierarchy:
/// code is organized by format, never by category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Data,
    Document,
    Image,
    Audio,
    Video,
    Archive,
    Game,
}

impl Category {
    pub fn label(&self) -> &'static str {
        match self {
            Category::Data => "data",
            Category::Document => "document",
            Category::Image => "image",
            Category::Audio => "audio",
            Category::Video => "video",
            Category::Archive => "archive",
            Category::Game => "game",
        }
    }
}

/// How much work a writer spends on making its output small, at the
/// same fidelity: one scale for every format that has the trade
/// (`--effort`). A format without it ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Effort {
    Fast,
    #[default]
    Balanced,
    Max,
}

impl Effort {
    pub fn name(&self) -> &'static str {
        match self {
            Effort::Fast => "fast",
            Effort::Balanced => "balanced",
            Effort::Max => "max",
        }
    }

    pub fn parse(text: &str) -> Option<Effort> {
        match text {
            "fast" => Some(Effort::Fast),
            "balanced" => Some(Effort::Balanced),
            "max" => Some(Effort::Max),
            _ => None,
        }
    }
}

/// How the colours a palette lacks are made from the ones it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dither {
    /// Each pixel takes its nearest colour: flat areas, visible bands,
    /// the smallest file.
    None,
    /// A fixed eight by eight pattern: it does not move between frames.
    Ordered,
    /// Floyd and Steinberg's error diffusion: the closest to the picture.
    #[default]
    Diffusion,
}

impl Dither {
    pub const ALL: [Dither; 3] = [Dither::None, Dither::Ordered, Dither::Diffusion];

    pub fn name(self) -> &'static str {
        match self {
            Dither::None => "none",
            Dither::Ordered => "ordered",
            Dither::Diffusion => "diffusion",
        }
    }

    pub fn parse(text: &str) -> Option<Dither> {
        Dither::ALL.into_iter().find(|dither| dither.name() == text)
    }
}

/// How a document's pictures are written into HTML (`--images`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Images {
    /// In the text itself, as `data:` URIs.
    Embed,
    /// By their paths in the source, whose files the reader has.
    Names,
}

impl Images {
    pub const ALL: [Images; 2] = [Images::Embed, Images::Names];

    pub fn name(&self) -> &'static str {
        match self {
            Images::Embed => "embed",
            Images::Names => "names",
        }
    }

    pub fn parse(text: &str) -> Option<Images> {
        Images::ALL.into_iter().find(|images| images.name() == text)
    }
}

/// A conversion option a format honours when it is read or written: the
/// one place that says which flags mean something for which formats.
/// Help, `sublime paths`, the docs, and the warning for a flag that does
/// nothing are all drawn from these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Setting {
    /// `--quality`: the fidelity a lossy writer keeps, 1 to 100, and its
    /// default; a default of 0 is a writer that keeps everything unless
    /// one is given (WebP).
    Quality { default: u8 },
    /// `--effort`: the work a writer spends on size (`Effort`).
    Effort,
    /// `--dither`: how a palette's missing colours are made (`Dither`).
    Dither,
    /// `--bitrate`: the constant bitrate a lossy audio writer keeps to.
    Bitrate,
    /// `--sheet`: the worksheet read, or the name of the one written.
    Sheet,
    /// `--page`: the page read.
    Page,
    /// `--pages`: the pages drawn, a picture each.
    Pages,
    /// `--dpi`: the dots an inch a page is drawn at.
    Dpi,
    /// `--font`: the font a document is set in.
    Font,
    /// `--delimiter`: the field delimiter read and written.
    Delimiter,
    /// `--width`: the width an image is resized to.
    Width,
    /// `--height`: the height an image is resized to.
    Height,
    /// `--fit`: how an image meets a box of both `--width` and `--height`.
    Fit,
    /// `--scale`: the factor an image is resized by.
    Scale,
    /// `--sizes`: the sizes an icon holds.
    Sizes,
    /// `--no-audio`: leave the audio tracks out of a copied file.
    NoAudio,
    /// `--no-video`: leave the video tracks out.
    NoVideo,
    /// `--no-subtitles`: leave the subtitle tracks out.
    NoSubtitles,
    /// `--audio-track`: the one audio track kept.
    AudioTrack,
    /// `--subtitle-track`: which text subtitle track to take out.
    SubtitleTrack,
    /// `--subtitles`: a subtitle file to put in as a track.
    Subtitles,
    /// `--strip-metadata`: leave out tags, dates and timed metadata.
    StripMetadata,
    /// `--rotate`: turn the picture by a quarter turn or two.
    Rotate,
    /// `--start`: where the stretch kept begins.
    Start,
    /// `--end`: where the stretch kept ends.
    End,
    /// `--layout`: where a written file's index goes.
    Layout,
    /// `--drop-unsupported`: drop a stream the target cannot hold.
    DropUnsupported,
    /// `--adts-tags`: write the tags in an ID3 tag ahead of an ADTS
    /// stream's frames.
    AdtsTags,
    /// `--codec`: what the sound of an M4A file is written as.
    Codec,
    /// `--shapes`: what a traced drawing's shapes are made of (`Outline`).
    Shapes,
    /// `--colors`: how many colours a traced drawing is made in.
    Colors,
    /// `--threshold`: the lightness that parts black from white.
    Threshold,
    /// `--smoothing`: how freely a traced edge leaves the pixels'.
    Smoothing,
    /// `--corners`: how readily a turn is a corner.
    Corners,
    /// `--despeckle`: the area below which a speck is left out.
    Despeckle,
    /// `--images`: how a document's pictures go into HTML (`Images`).
    Images,
}

impl Setting {
    pub fn flag(&self) -> &'static str {
        match self {
            Setting::Quality { .. } => "--quality",
            Setting::Effort => "--effort",
            Setting::Dither => "--dither",
            Setting::Bitrate => "--bitrate",
            Setting::Sheet => "--sheet",
            Setting::Page => "--page",
            Setting::Pages => "--pages",
            Setting::Dpi => "--dpi",
            Setting::Font => "--font",
            Setting::Delimiter => "--delimiter",
            Setting::Width => "--width",
            Setting::Height => "--height",
            Setting::Fit => "--fit",
            Setting::Scale => "--scale",
            Setting::Sizes => "--sizes",
            Setting::NoAudio => "--no-audio",
            Setting::NoVideo => "--no-video",
            Setting::NoSubtitles => "--no-subtitles",
            Setting::AudioTrack => "--audio-track",
            Setting::SubtitleTrack => "--subtitle-track",
            Setting::Subtitles => "--subtitles",
            Setting::StripMetadata => "--strip-metadata",
            Setting::Rotate => "--rotate",
            Setting::Start => "--start",
            Setting::End => "--end",
            Setting::Layout => "--layout",
            Setting::DropUnsupported => "--drop-unsupported",
            Setting::AdtsTags => "--adts-tags",
            Setting::Codec => "--codec",
            Setting::Shapes => "--shapes",
            Setting::Colors => "--colors",
            Setting::Threshold => "--threshold",
            Setting::Smoothing => "--smoothing",
            Setting::Corners => "--corners",
            Setting::Despeckle => "--despeckle",
            Setting::Images => "--images",
        }
    }

    /// The option's name without the dashes: its key where options are
    /// given as data (the WebAssembly module's `convert`).
    pub fn name(&self) -> &'static str {
        self.flag().trim_start_matches('-')
    }

    /// What the option does, in a line.
    pub fn description(&self) -> &'static str {
        match self {
            Setting::Quality { default: 0 } => {
                "Writes a lossy picture that keeps this much of it: 1 (smallest) to 100 (best). Without it the picture is kept exactly."
            }
            Setting::Quality { .. } => {
                "How much of the picture or the sound a lossy writer keeps: 1 (smallest) to 100 (best)."
            }
            Setting::Effort => {
                "How much work goes into a smaller file: fast, balanced, or max. The content is the same."
            }
            Setting::Dither => {
                "How a frame of more than 256 colours is set in its palette: diffusion (closest to the picture), ordered (a fixed pattern), or none (flat colours, the smallest file)."
            }
            Setting::Bitrate => {
                "A constant bitrate in kilobits a second (MP3: 128, 192, 320 and the format's others; AAC: any from 8 a channel), in place of a quality."
            }
            Setting::Sheet => {
                "The worksheet (of a database, the table) to read, by name or number from 1, or the name of the one written."
            }
            Setting::Page => "The page to read from a paged document, from 1.",
            Setting::Pages => {
                "The pages to draw, a picture each: numbers from 1 and ranges between commas (1-3,7,9-), or all."
            }
            Setting::Dpi => {
                "How finely a page is drawn, in dots an inch; 150 when neither this nor a size is given."
            }
            Setting::Font => {
                "A font file to set the body text in (the standard fonts when absent)."
            }
            Setting::Delimiter => {
                "The character between fields: one character, or tab. Read input's own is detected and a comma is written when absent."
            }
            Setting::Width => {
                "The width to resize to, in pixels; with no height, the height keeps the aspect ratio."
            }
            Setting::Height => {
                "The height to resize to, in pixels; with no width, the width keeps the aspect ratio."
            }
            Setting::Fit => {
                "How the image meets both a width and a height: contain (inside, aspect kept), cover (fills, centre cropped), fill (stretched), or inside (as contain, never enlarged)."
            }
            Setting::Scale => {
                "A factor to resize by (0.5 is half the size); not with width or height."
            }
            Setting::Sizes => {
                "The icon sizes to write, from 1 to 256 between commas (16,32,48); the standard sizes that fit the image when absent."
            }
            Setting::NoAudio => {
                "Leave the audio out (mute): the other tracks are copied as they are."
            }
            Setting::NoVideo => {
                "Leave the video out: the audio is copied as it is (what writing M4A does by itself)."
            }
            Setting::NoSubtitles => {
                "Leave the subtitles out: the other tracks are copied as they are, and chapters are kept where the target holds them."
            }
            Setting::AudioTrack => {
                "The one audio track to keep, from 1; every audio track is kept when absent."
            }
            Setting::SubtitleTrack => {
                "The text subtitle track to take out, from 1; the first when absent."
            }
            Setting::Subtitles => {
                "A subtitle file (srt, vtt, ass) to put into the file as a track, with what is said of the track behind commas: language=, name=, default, forced. May be given again."
            }
            Setting::StripMetadata => {
                "Leave out tags, cover art, creation dates, track names and timed metadata tracks: where and on what a recording was made."
            }
            Setting::Rotate => {
                "Turn the picture 90, 180 or 270 degrees clockwise, on top of any turn it has. The frames are not re-encoded: players turn them."
            }
            Setting::Start => {
                "Where the stretch kept begins: seconds (12.5) or [hours:]minutes:seconds (1:30). Nothing is re-encoded, so the picture starts at the key frame before."
            }
            Setting::End => {
                "Where the stretch kept ends: seconds (90) or [hours:]minutes:seconds (1:30)."
            }
            Setting::Layout => {
                "Where the index goes: faststart (before the media, so the file plays while it downloads), end (after it), or fragmented (in pieces through the file, as streaming wants)."
            }
            Setting::DropUnsupported => {
                "Drop each video, audio or subtitle track the target container cannot hold, reporting it as a loss; without this such a copy is refused."
            }
            Setting::AdtsTags => {
                "Write the tags in an ID3 tag ahead of the ADTS frames. Off by default: some players (Firefox) refuse an ADTS stream that starts with one, so the tags are dropped (a loss)."
            }
            Setting::Images => {
                "How a document's pictures go into HTML: embed (in the page, as data URIs), or names (each src is the picture's path in the source, percent-encoded, and the picture is not carried). When absent they are embedded, but from EPUB given by file name alone."
            }
            Setting::Codec => {
                "What the sound of an M4A file is: aac (encoded; an ADTS stream's AAC copied), flac (lossless: a FLAC file's frames copied, other sound encoded as FLAC), copy (the source's stream as it is, never encoded), or auto (AAC encoded where the build has the encoder, else a FLAC file's frames copied)."
            }
            Setting::Shapes => {
                "What the drawing's shapes are made of: curves (lines and curves along the picture's edges) or pixels (for pixel art: every pixel a square in its own colour, equal ones joined; found again when it was enlarged a whole number of times). With pixels no other option of the tracing is taken."
            }
            Setting::Colors => {
                "How many colours the drawing has: auto (as many as the picture is found to have), 2 to 64, or bw (black on white)."
            }
            Setting::Threshold => {
                "With bw, what is darker is black: a lightness from 0 to 255 for the whole picture, local (each place by the paper around it, for a page with shadows), or auto (found from the picture; local when it is a page under uneven light)."
            }
            Setting::Smoothing => {
                "How freely the curves leave the picture's edges: 0 (every wobble kept) to 100 (the fewest, roundest curves)."
            }
            Setting::Corners => {
                "How readily a turn is a sharp corner: 0 (all rounded) to 100 (the most corners)."
            }
            Setting::Despeckle => {
                "Specks of fewer pixels than this take the colour around them; 0 keeps them all."
            }
        }
    }

    /// The flag with its default, as the docs list it.
    pub fn label(&self) -> String {
        match self {
            Setting::Quality { default: 0 } => "--quality (lossless when absent)".to_string(),
            Setting::Quality { default } => format!("--quality (default {default})"),
            Setting::Effort => "--effort (default balanced)".to_string(),
            Setting::Fit => "--fit (default contain)".to_string(),
            Setting::Dither => "--dither (default diffusion)".to_string(),
            Setting::Dpi => "--dpi (default 150)".to_string(),
            Setting::Layout => "--layout (default faststart)".to_string(),
            Setting::Codec => "--codec (default auto)".to_string(),
            Setting::Shapes => "--shapes (default curves)".to_string(),
            Setting::Colors => "--colors (default auto)".to_string(),
            Setting::Threshold => "--threshold (default auto)".to_string(),
            Setting::Smoothing => format!("--smoothing (default {DEFAULT_SMOOTHING})"),
            Setting::Corners => format!("--corners (default {DEFAULT_CORNERS})"),
            Setting::Despeckle => format!("--despeckle (default {DEFAULT_DESPECKLE})"),
            other => other.flag().to_string(),
        }
    }

    /// Whether the option resizes an image (`RESIZE` and `--sizes`).
    pub fn resizes(&self) -> bool {
        RESIZE.contains(self) || *self == Setting::Sizes
    }

    /// Whether `self` is the same option as `other`, whatever its default.
    pub fn same(&self, other: &Setting) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// The options that resize an image written: every raster writer's (and
/// PDF's, for a page made from an image).
pub const RESIZE: [Setting; 4] = [
    Setting::Width,
    Setting::Height,
    Setting::Fit,
    Setting::Scale,
];

/// A file format. Declared once as a `static`, referenced by pointer.
#[derive(Debug)]
pub struct Format {
    pub id: &'static str,
    pub display_name: &'static str,
    pub extensions: &'static [&'static str],
    pub magic: Option<&'static [u8]>,
    pub category: Category,
    /// Whether a file of this format can also be nothing but pictures on
    /// pages, whatever its category says (PDF: a scan, or an image set on
    /// a page). The planner keeps the two apart: a path never takes such a
    /// format in as pictures and out as writing, or the other way round
    /// (`planner::Holding`).
    pub also_pictures: bool,
    /// The options that mean something when this format is read.
    pub read_options: &'static [Setting],
    /// The options that mean something when this format is written.
    pub write_options: &'static [Setting],
}

impl Format {
    /// Whether a file of this format holds one table or picture only (CSV,
    /// TSV, JSON Lines, an image), so a many-part input (a workbook's sheets,
    /// a document's tables, a PDF's pages) becomes one file per part.
    pub fn holds_one_part(&self) -> bool {
        matches!(self.id, "csv" | "tsv" | "jsonl") || self.category == Category::Image
    }
}

impl PartialEq for Format {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Format {}

impl Hash for Format {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FormatError {
    UnknownId(String),
    UnknownExtension(String),
    NoExtension(String),
    Undetectable,
}

impl fmt::Display for FormatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::UnknownId(id) => {
                #[cfg(feature = "trimmed")]
                if let Some(format) = crate::families::not_in_build(id, false) {
                    return formatter.write_str(&crate::families::not_in_build_message(format));
                }
                write!(
                    formatter,
                    "unknown format '{id}'; run `sublime formats` to list known formats"
                )
            }
            FormatError::UnknownExtension(extension) => {
                #[cfg(feature = "trimmed")]
                if let Some(format) = crate::families::not_in_build(extension, true) {
                    return formatter.write_str(&crate::families::not_in_build_message(format));
                }
                write!(
                    formatter,
                    "no known format uses the extension '.{extension}'; use --from or --to"
                )
            }
            FormatError::NoExtension(path) => {
                write!(formatter, "'{path}' has no extension; use --from or --to")
            }
            FormatError::Undetectable => {
                write!(
                    formatter,
                    "could not detect the format from content; use --from"
                )
            }
        }
    }
}

impl std::error::Error for FormatError {}

/// Finds a format by its id, ignoring ASCII case.
pub fn find_by_id(id: &str, known: &[&'static Format]) -> Result<&'static Format, FormatError> {
    let lowered = id.to_ascii_lowercase();
    for format in known {
        if format.id == lowered {
            return Ok(format);
        }
    }
    Err(FormatError::UnknownId(id.to_string()))
}

/// Finds a format by the extension of `path`, ignoring ASCII case.
pub fn find_by_extension(
    path: &Path,
    known: &[&'static Format],
) -> Result<&'static Format, FormatError> {
    let extension_os = match path.extension() {
        Some(extension_os) => extension_os,
        None => return Err(FormatError::NoExtension(path.display().to_string())),
    };
    let extension = match extension_os.to_str() {
        Some(extension) => extension.to_ascii_lowercase(),
        None => return Err(FormatError::NoExtension(path.display().to_string())),
    };
    for format in known {
        for candidate in format.extensions {
            if *candidate == extension {
                return Ok(format);
            }
        }
    }
    Err(FormatError::UnknownExtension(extension))
}

/// A magic byte that matches any byte, for signatures with a field in
/// the middle (RIFF files carry their size before the form type).
pub const MAGIC_ANY: u8 = b'?';

/// Finds a format whose magic bytes prefix `head`; `MAGIC_ANY` in a
/// magic matches any byte.
pub fn find_by_magic(
    head: &[u8],
    known: &[&'static Format],
) -> Result<&'static Format, FormatError> {
    for format in known {
        let magic = match format.magic {
            Some(magic) => magic,
            None => continue,
        };
        if head.len() < magic.len() {
            continue;
        }
        let matches = magic
            .iter()
            .zip(head)
            .all(|(expected, actual)| *expected == MAGIC_ANY || expected == actual);
        if matches {
            return Ok(format);
        }
    }
    Err(FormatError::Undetectable)
}

/// The format of a file named `path` whose first bytes are `head`: the
/// one its extension names, unless the file fails that format's magic
/// and carries another's (a byte-swapped N64 ROM saved as `.z64`), and
/// by its magic when no format has its extension. Returns the format the
/// extension named as well when the content overruled it.
pub fn detect(
    path: &Path,
    head: &[u8],
    known: &[&'static Format],
) -> Result<(&'static Format, Option<&'static Format>), FormatError> {
    let named = match find_by_extension(path, known) {
        Ok(named) => named,
        Err(extension_error) => {
            return find_by_magic(head, known)
                .map(|found| (found, None))
                .map_err(|_| extension_error);
        }
    };
    let Some(magic) = named.magic else {
        return Ok((named, None));
    };
    if find_by_magic(head, &[named]).is_ok() || head.len() < magic.len() {
        return Ok((named, None));
    }
    match find_by_magic(head, known) {
        Ok(found) => Ok((found, Some(named))),
        Err(_) => Ok((named, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    static PNGISH: Format = Format {
        id: "pngish",
        display_name: "Fake PNG",
        extensions: &["pngish", "pgi"],
        magic: Some(&[0x89, b'P', b'N', b'G']),
        category: Category::Image,
        also_pictures: false,
        read_options: &[],
        write_options: &[],
    };

    fn known() -> Vec<&'static Format> {
        vec![&formats::CSV, &formats::JSON, &PNGISH]
    }

    #[test]
    fn finds_by_id_case_insensitively() {
        let found = find_by_id("CSV", &known()).unwrap();
        assert_eq!(found.id, "csv");
    }

    #[test]
    fn unknown_id_is_an_error() {
        let result = find_by_id("pdoc", &known());
        assert_eq!(
            result.unwrap_err(),
            FormatError::UnknownId("pdoc".to_string())
        );
    }

    #[test]
    fn finds_by_extension_including_secondary_extensions() {
        let first = find_by_extension(Path::new("a/b/data.JSON"), &known()).unwrap();
        let second = find_by_extension(Path::new("x.pgi"), &known()).unwrap();
        assert_eq!(first.id, "json");
        assert_eq!(second.id, "pngish");
    }

    #[test]
    fn missing_extension_is_an_error() {
        let result = find_by_extension(Path::new("noext"), &known());
        assert_eq!(
            result.unwrap_err(),
            FormatError::NoExtension("noext".to_string())
        );
    }

    #[test]
    fn unknown_extension_is_an_error() {
        let result = find_by_extension(Path::new("file.pdoc"), &known());
        assert_eq!(
            result.unwrap_err(),
            FormatError::UnknownExtension("pdoc".to_string())
        );
    }

    #[test]
    fn finds_by_magic_bytes() {
        let head = [0x89, b'P', b'N', b'G', 0x0D, 0x0A];
        let found = find_by_magic(&head, &known()).unwrap();
        assert_eq!(found.id, "pngish");
    }

    #[test]
    fn a_wildcard_byte_matches_any_byte() {
        let head = b"RIFF\x10\x20\x30\x40WEBPVP8L";
        let found = find_by_magic(head, &[&formats::WEBP]).unwrap();
        assert_eq!(found.id, "webp");
        assert!(find_by_magic(b"RIFF\x10\x20\x30\x40WAVEfmt ", &[&formats::WEBP]).is_err());
    }

    #[test]
    fn undetectable_when_no_magic_matches() {
        let result = find_by_magic(b"a,b,c", &known());
        assert_eq!(result.unwrap_err(), FormatError::Undetectable);
    }

    #[test]
    fn content_overrules_an_extension_whose_magic_it_fails() {
        let known = [&formats::Z64, &formats::V64, &formats::N64, &formats::CSV];
        let swapped = b"\x37\x80\x40\x12rest";
        let (found, named) = detect(Path::new("game.z64"), swapped, &known).unwrap();
        assert_eq!(
            (found.id, named.map(|named| named.id)),
            ("v64", Some("z64"))
        );
        let (found, named) = detect(Path::new("game.v64"), swapped, &known).unwrap();
        assert_eq!((found.id, named), ("v64", None));
        // A file matching no magic keeps its extension's format.
        let (found, named) = detect(Path::new("game.z64"), b"\0\0\0\0", &known).unwrap();
        assert_eq!((found.id, named), ("z64", None));
        // A format without magic is never overruled.
        let (found, named) = detect(Path::new("rom.csv"), swapped, &known).unwrap();
        assert_eq!((found.id, named), ("csv", None));
        let (found, _) = detect(Path::new("game"), swapped, &known).unwrap();
        assert_eq!(found.id, "v64");
    }

    #[test]
    fn formats_compare_by_id() {
        let clone = Format {
            id: "csv",
            display_name: "other name",
            extensions: &[],
            magic: None,
            category: Category::Document,
            also_pictures: false,
            read_options: &[],
            write_options: &[],
        };
        assert_eq!(&formats::CSV, &clone);
    }
}
