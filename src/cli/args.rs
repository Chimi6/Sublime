//! Hand-written argument parser. Five commands, a handful of flags.

use std::fmt;
use std::path::Path;

use crate::image::tracing::TraceOptions;

pub const HELP: &str = "\
sublime: universal efficient file conversion

USAGE
  sublime convert <input> [output] [--to <format>] [--from <format>] [--strict] [--via <format>] [--sheet <name|number>] [--page <n>] [--pages <list>] [--dpi <n>] [--font <file.ttf>] [--quality <1-100>] [--bitrate <kbps>] [--effort <level>] [--dither <mode>] [--delimiter <char>]
                  [--width <px>] [--height <px>] [--fit <mode>] [--scale <factor>] [--sizes <list>]
                  [--no-audio] [--strip-metadata] [--start <time>] [--end <time>]
                  [--track <audio|video|n>] [--no-audio] [--no-video] [--no-subtitles] [--subtitles <file>[,...]] [--subtitle-track <n>] [--audio-track <n>] [--drop-unsupported] [--strip-metadata] [--rotate <degrees>]
                  [--start <time>] [--end <time>] [--layout <where>] [--codec <codec>] [--adts-tags]
                  [--shapes <kind>] [--colors <n>] [--threshold <n>] [--smoothing <n>] [--corners <n>] [--despeckle <px>]
                  [--images <how>]
  sublime convert <inputs...> [out-dir/] --to <format> [--out-dir <dir>] [-r] [--jobs <n>] [--dry-run]
  sublime convert <images...> <output.pdf>
  sublime check <from> <to> [--strict]
  sublime formats
  sublime paths [--markdown]
  sublime version

COMMANDS
  convert   Convert a file. Formats come from extensions unless --from/--to are given.
            Use '-' as input to read stdin, and '-' or no output to write stdout.
            Several images followed by a .pdf merge into one PDF, a page each.
  check     Show the path and fidelity between two formats without converting.
  formats   List every known format.
  paths     List every conversion path. --markdown emits DOCS/FORMATS.md,
            --conversions DOCS/CONVERSIONS.md.
  inspect   Dump an iWork package's object graph (dev-tools builds only).
  version   Print the version.

FLAGS
  --strict            Refuse any path that is lossy or conditional.
  --sheet <name|n>    The worksheet to read from a workbook, or the table from a database (a name or a 1-based number; the first when absent), or the name to give the sheet written.
  --page <n>          The page to read from a PDF (1-based; the first when absent).
  --pages <list>      PDF to pictures: the pages to draw (1-3,7,9- or all), a picture each. More than one
                      go into a folder named after the output: pages.png gives pages/page-1.png and on.
  --dpi <n>           PDF to pictures: how finely a page is drawn (150 dots an inch when neither this
                      nor a size is given). A page that is one scan and nothing else keeps its own pixels.
  --font <file.ttf>   The font to set a written PDF's text in (the standard fonts,
                      with this machine's fonts for other scripts, when absent).
  --quality <1-100>   The fidelity a lossy format keeps when written; each format's own default when absent (WebP: lossless).
  --bitrate <kbps>    Audio: a constant bitrate in kilobits a second (MP3: 128, 192, 320 and others; AAC: any, 8 a channel and up) in place of a quality.
  --effort <level>    fast, balanced (the default), or max: how much work a writer spends on smaller output at the same fidelity.
                      A flag the conversion does not use is warned about, and refused under --strict;
                      'sublime formats' lists the options each format honours, 'sublime check' a path's.
  --dither <mode>     GIF: how a frame of more than 256 colours is set in its palette: diffusion (the
                      default), ordered (a fixed pattern), or none (flat colours, the smallest file).
  --width <px>        Images: resize to this width; alone, the height keeps the aspect ratio.
  --height <px>       Images: resize to this height; alone, the width keeps the aspect ratio.
  --fit <mode>        Images, with --width and --height: contain (the default; inside the box,
                      aspect kept), cover (fills the box, centre cropped), fill (stretched to it),
                      or inside (as contain, never enlarged).
  --scale <factor>    Images: resize by a factor (0.5 halves each side); not with --width or --height.
  --sizes <list>      ICO: the icon sizes to write (16,32,48); the standard sizes that fit when absent.
                      A resized image is reported as a loss. With any of these an image converts
                      to its own format too (photo.jpg to thumb.jpg).
  --no-audio          Video (MP4, MOV, MKV, WebM, Ogg, MPEG-TS): leave the audio out (mute). Tracks are
                      copied, never re-encoded; a copy with a track the target cannot hold is refused.
  --drop-unsupported  Video and audio: drop each track the target cannot hold (H.264 into WebM, Vorbis or
                      subtitles that are pictures into MP4) and report it as a loss, instead of refusing the copy.
  --no-video          Video: leave the picture out and keep the audio (writing .m4a does this by itself).
  --no-subtitles      Video: leave the subtitle tracks out; chapters stay where the target holds them.
  --subtitles <file>  Video (MP4, MOV, MKV, WebM): put a subtitle file (srt, vtt, ass) in as a track. Behind
                      the file, each after a comma: language=en, name=English, default (shown unasked), forced.
                      The language is read from a name like film.en.srt. Give it again for another track;
                      with --no-subtitles the file's own are left out and these stay.
  --subtitle-track <n>  Video to .srt or .vtt: which text subtitle track to take out (from 1; the first).
  --audio-track <n>   Video and audio: keep only the nth audio track (from 1).
  --strip-metadata    Video and audio: leave out tags, cover art, dates, track names and timed metadata
                      (where and on what it was recorded).
  --rotate <degrees>  MP4, MOV: turn the picture 90, 180 or 270 degrees clockwise; players turn it, nothing is re-encoded.
  --start <time>      Video and audio: keep from here: seconds (12.5) or [h:]m:s (1:30). Nothing is
                      re-encoded, so the picture starts at the key frame before; Opus is cut to the sample,
                      and FLAC into FLAC too (the frames at the edges encoded again, losslessly).
  --end <time>        Video and audio: keep up to here.
  --layout <where>    MP4, MOV, M4A: faststart (the default: the index first, so the file plays as it
                      downloads), end (the index last), or fragmented (in pieces, for streaming).
                      With any of these a file converts to its own format too (clip.mp4 to cut.mp4).
  --codec <codec>     M4A: aac (encode AAC), flac (lossless: a FLAC file's frames copied, other sound
                      encoded as FLAC), copy (the stream as it is, never encoded: a FLAC, MP3 or AAC file's
                      frames), or auto (the default: AAC encoded, an AAC file's frames copied, or with only
                      the media family a FLAC file's). Few players take MP3 in an M4A file.
  --shapes <kind>     SVG from a picture (a logo, an icon, line art: its shapes are traced): curves (the
                      default), or pixels, for pixel art: every pixel a square in its own colour, equal
                      ones joined, by its real pixels when it was enlarged. Takes none of the options below.
  --colors <n>        SVG from a picture: how many colours, 2 to 64, auto (the default: as many as it
                      has), or bw (black on white).
  --threshold <n>     With --colors bw: the lightness, 0 to 255, below which the picture is black, local
                      (by the paper around each place, for a page with shadows), or auto (the default:
                      found from the picture, and local when it is a page under uneven light).
  --smoothing <n>     SVG from a picture: 0 (every wobble of an edge kept) to 100 (the fewest curves); 50.
  --corners <n>       SVG from a picture: 0 (every corner rounded) to 100 (the most kept sharp); 50.
  --despeckle <px>    SVG from a picture: areas of fewer pixels take the colour around them; 4.
  --adts-tags         AAC (.aac): write the tags in an ID3 tag ahead of the frames. Off by default, the
                      tags dropped (a loss): some players (Firefox) refuse a stream that starts with one.
  --images <how>      HTML from Word, OpenDocument, RTF, Pages and EPUB: embed (pictures in the page, as data
                      URIs) or names (each src is the picture's path in the source; the picture is not
                      carried, a loss). Embedded when absent, but from EPUB given by file name alone.
  --delimiter <char>  CSV: the delimiter read and written (; | or tab). Read CSV finds its own (a semicolon export reads as one) when absent; written CSV uses commas.
  --out-dir <dir>     Batch: write outputs into this directory (created if needed), keeping each input's name with the new extension. A trailing positional ending in / does the same. Without it, outputs go beside their inputs.
  -r, --recursive     Batch: descend into directories given as inputs, mirroring their structure under --out-dir.
  --jobs <n>          Batch: files converted at once (default: the CPU count).
  --dry-run           Batch: list what would be written and how, without converting.
  --via <format>      Force the path through a format.
  -q                  Errors only.
  -v                  Steps and timings.
  -vv                 Debug and progress.
  --log-format <fmt>  human (default) or json (one event per line on stderr).
  --no-color          Never use ANSI color.
  -h, --help          This text.

ENVIRONMENT
  SUBLIME_LOG=quiet|normal|verbose|debug   Same as the verbosity flags.
  NO_COLOR                                 Disables color when set.

EXIT CODES
  0 success (lossless)   1 error   2 completed with loss   3 no path   4 bad usage
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    Quiet,
    Normal,
    Verbose,
    Debug,
}

impl Verbosity {
    pub fn from_env_value(value: &str) -> Option<Verbosity> {
        let lowered = value.to_ascii_lowercase();
        match lowered.as_str() {
            "quiet" => Some(Verbosity::Quiet),
            "normal" => Some(Verbosity::Normal),
            "verbose" => Some(Verbosity::Verbose),
            "debug" => Some(Verbosity::Debug),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Human,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalArgs {
    pub verbosity: Option<Verbosity>,
    pub log_format: LogFormat,
    pub no_color: bool,
}

/// Dots an inch, checked to be a number, so that it equals itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dpi(pub f64);

impl Eq for Dpi {}

/// Which pages are drawn as pictures, one each, and how finely.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrawnArgs {
    pub pages: Option<crate::image::size::PageRanges>,
    pub dpi: Option<Dpi>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertArgs {
    /// Files, directories, or glob patterns; one file may be `-` for stdin.
    pub inputs: Vec<String>,
    /// The output file, when exactly one input converts to one file.
    pub output: Option<String>,
    /// The directory batch outputs go into; beside their inputs when absent.
    pub out_dir: Option<String>,
    pub recursive: bool,
    pub jobs: Option<usize>,
    pub dry_run: bool,
    pub to: Option<String>,
    pub from: Option<String>,
    pub strict: bool,
    pub sheet: Option<String>,
    pub quality: Option<u8>,
    /// A constant bitrate for lossy audio, in kilobits a second.
    pub bitrate: Option<u32>,
    pub effort: Option<crate::format::Effort>,
    pub dither: Option<crate::format::Dither>,
    /// The delimiter of CSV read and written.
    pub delimiter: Option<u8>,
    pub page: Option<u32>,
    /// How pages are drawn as pictures.
    pub drawn: Box<DrawnArgs>,
    /// A font file to set written PDFs' body text in.
    pub font: Option<String>,
    /// The size images are resized to, and an icon's sizes.
    /// Boxed: most conversions give none, and the arguments stay small.
    pub resize: Box<crate::image::size::ResizeOptions>,
    /// What a stream copy between media containers does on the way.
    pub copy: Box<crate::media::options::CopyOptions>,
    /// Tags written in an ID3 tag ahead of ADTS frames.
    pub adts_tags: bool,
    pub trace: TraceOptions,
    pub images: Option<crate::format::Images>,
    pub via: Option<String>,
    /// The inputs are images merged into `output`, a page each (the last
    /// of three or more positionals names a PDF).
    pub merge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectArgs {
    pub path: String,
    pub stream: Option<String>,
    pub object: Option<u64>,
    pub message_type: Option<u32>,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckArgs {
    pub from: String,
    pub to: String,
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Convert(ConvertArgs),
    Check(CheckArgs),
    Formats,
    Paths {
        markdown: bool,
        conversions: bool,
    },
    /// `inspect <package> [--stream name] [--object id] [--type id] [--depth n]`;
    /// only does anything in a `dev-tools` build.
    Inspect(InspectArgs),
    Version,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArgs {
    pub global: GlobalArgs,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgsError {
    MissingCommand,
    UnknownCommand(String),
    UnknownFlag(String),
    MissingValue(String),
    InvalidValue {
        flag: String,
        value: String,
    },
    MissingPositional(&'static str),
    TooManyPositionals(String),
    /// Flags that cannot be given together.
    Conflict(&'static str),
}

impl fmt::Display for ArgsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArgsError::MissingCommand => {
                write!(formatter, "no command given; try 'sublime --help'")
            }
            ArgsError::UnknownCommand(name) => write!(formatter, "unknown command '{name}'"),
            ArgsError::UnknownFlag(flag) => write!(formatter, "unknown flag '{flag}'"),
            ArgsError::MissingValue(flag) => write!(formatter, "'{flag}' needs a value"),
            ArgsError::InvalidValue { flag, value } => {
                let expected = match flag.as_str() {
                    "--log-format" => "human or json",
                    "--page" => "a page number from 1",
                    "--pages" => "page numbers and ranges between commas, such as 1-3,7, or all",
                    "--dpi" => "a number from 1 to 10000, such as 150",
                    "--quality" => "a number from 1 to 100",
                    "--bitrate" => "kilobits a second, such as 128 or 320",
                    "--effort" => "fast, balanced, or max",
                    "--dither" => "none, ordered, or diffusion",
                    "--images" => "embed or names",
                    "--jobs" => "a number from 1",
                    "--delimiter" => "one character (such as ; or |) or tab",
                    "--audio-track" => "a track number from 1",
                    "--rotate" => "90, 180 or 270",
                    "--start" | "--end" => "seconds (12.5) or [hours:]minutes:seconds (1:30)",
                    "--layout" => "faststart, end, or fragmented",
                    "--codec" => "auto, copy, aac, or flac",
                    "--shapes" | "--colors" | "--threshold" | "--smoothing" | "--corners"
                    | "--despeckle" => TraceOptions::expected(flag.trim_start_matches('-')),
                    "--width" | "--height" => "a whole number of pixels from 1 to 1048576",
                    "--fit" => "contain, cover, fill, or inside",
                    "--scale" => "a number above 0, such as 0.5",
                    "--sizes" => "sizes from 1 to 256 between commas, such as 16,32,48",
                    _ => "another value",
                };
                write!(
                    formatter,
                    "'{value}' is not a valid value for '{flag}'; expected {expected}"
                )
            }
            ArgsError::MissingPositional(name) => {
                write!(formatter, "missing required argument <{name}>")
            }
            ArgsError::TooManyPositionals(extra) => {
                write!(formatter, "unexpected argument '{extra}'")
            }
            ArgsError::Conflict(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ArgsError {}

/// Flags that apply to every command. Extracted first so they may appear anywhere.
struct Extracted {
    global: GlobalArgs,
    remaining: Vec<String>,
    wants_help: bool,
    wants_version: bool,
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<ParsedArgs, ArgsError> {
    let extracted = extract_global(args)?;
    if extracted.wants_help {
        return Ok(ParsedArgs {
            global: extracted.global,
            command: Command::Help,
        });
    }
    if extracted.wants_version {
        return Ok(ParsedArgs {
            global: extracted.global,
            command: Command::Version,
        });
    }
    let mut remaining = extracted.remaining.into_iter();
    let command_name = match remaining.next() {
        Some(name) => name,
        None => return Err(ArgsError::MissingCommand),
    };
    let rest: Vec<String> = remaining.collect();
    let command = match command_name.as_str() {
        "convert" => Command::Convert(parse_convert(rest)?),
        "check" => Command::Check(parse_check(rest)?),
        "formats" => {
            reject_extra(rest)?;
            Command::Formats
        }
        "paths" => parse_paths(rest)?,
        "inspect" => Command::Inspect(parse_inspect(rest)?),
        "version" => {
            reject_extra(rest)?;
            Command::Version
        }
        "help" => Command::Help,
        other => return Err(ArgsError::UnknownCommand(other.to_string())),
    };
    Ok(ParsedArgs {
        global: extracted.global,
        command,
    })
}

fn extract_global<I: IntoIterator<Item = String>>(args: I) -> Result<Extracted, ArgsError> {
    let mut global = GlobalArgs {
        verbosity: None,
        log_format: LogFormat::Human,
        no_color: false,
    };
    let mut remaining = Vec::new();
    let mut wants_help = false;
    let mut wants_version = false;
    let mut iterator = args.into_iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "-q" | "--quiet" => global.verbosity = Some(Verbosity::Quiet),
            "-v" | "--verbose" => global.verbosity = Some(Verbosity::Verbose),
            "-vv" | "--debug" => global.verbosity = Some(Verbosity::Debug),
            "--no-color" => global.no_color = true,
            "--log-format" => {
                let value = match iterator.next() {
                    Some(value) => value,
                    None => return Err(ArgsError::MissingValue("--log-format".to_string())),
                };
                global.log_format = match value.as_str() {
                    "human" => LogFormat::Human,
                    "json" => LogFormat::Json,
                    _ => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--log-format".to_string(),
                            value,
                        });
                    }
                };
            }
            "-h" | "--help" => wants_help = true,
            "--version" => wants_version = true,
            _ => remaining.push(arg),
        }
    }
    Ok(Extracted {
        global,
        remaining,
        wants_help,
        wants_version,
    })
}

fn parse_convert(rest: Vec<String>) -> Result<ConvertArgs, ArgsError> {
    let mut positionals: Vec<String> = Vec::new();
    let mut to: Option<String> = None;
    let mut from: Option<String> = None;
    let mut via: Option<String> = None;
    let mut sheet: Option<String> = None;
    let mut quality: Option<u8> = None;
    let mut bitrate: Option<u32> = None;
    let mut effort: Option<crate::format::Effort> = None;
    let mut dither: Option<crate::format::Dither> = None;
    let mut delimiter: Option<u8> = None;
    let mut page: Option<u32> = None;
    let mut drawn = DrawnArgs::default();
    let mut font: Option<String> = None;
    let mut resize = crate::image::size::ResizeOptions::default();
    let mut copy = crate::media::options::CopyOptions::default();
    let mut out_dir: Option<String> = None;
    let mut jobs: Option<usize> = None;
    let mut recursive = false;
    let mut dry_run = false;
    let mut strict = false;
    let mut adts_tags = false;
    let mut trace = TraceOptions::default();
    let mut images = None;
    let mut iterator = rest.into_iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--to" => to = Some(take_value(&mut iterator, "--to")?),
            "--from" => from = Some(take_value(&mut iterator, "--from")?),
            "--via" => via = Some(take_value(&mut iterator, "--via")?),
            "--sheet" => sheet = Some(take_value(&mut iterator, "--sheet")?),
            "--font" => font = Some(take_value(&mut iterator, "--font")?),
            "--page" => {
                let value = take_value(&mut iterator, "--page")?;
                page = Some(match value.parse::<u32>() {
                    Ok(number) if number > 0 => number,
                    _ => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--page".to_string(),
                            value,
                        });
                    }
                });
            }
            "--pages" => {
                let value = take_value(&mut iterator, "--pages")?;
                drawn.pages = Some(crate::image::size::PageRanges::parse(&value).ok_or(
                    ArgsError::InvalidValue {
                        flag: "--pages".to_string(),
                        value,
                    },
                )?);
            }
            "--dpi" => {
                let value = take_value(&mut iterator, "--dpi")?;
                let parsed = crate::image::size::parse_dpi(&value).map(Dpi);
                drawn.dpi = Some(parsed.ok_or(ArgsError::InvalidValue {
                    flag: "--dpi".to_string(),
                    value,
                })?);
            }
            "--quality" => {
                let value = take_value(&mut iterator, "--quality")?;
                quality = Some(match value.parse::<u8>() {
                    Ok(number) if (1..=100).contains(&number) => number,
                    _ => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--quality".to_string(),
                            value,
                        });
                    }
                });
            }
            "--bitrate" => {
                let value = take_value(&mut iterator, "--bitrate")?;
                bitrate = Some(match value.parse::<u32>() {
                    Ok(number) if (1..=1000).contains(&number) => number,
                    _ => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--bitrate".to_string(),
                            value,
                        });
                    }
                });
            }
            "--effort" => {
                let value = take_value(&mut iterator, "--effort")?;
                effort = Some(crate::format::Effort::parse(&value).ok_or(
                    ArgsError::InvalidValue {
                        flag: "--effort".to_string(),
                        value,
                    },
                )?);
            }
            "--dither" => {
                let value = take_value(&mut iterator, "--dither")?;
                dither = Some(crate::format::Dither::parse(&value).ok_or(
                    ArgsError::InvalidValue {
                        flag: "--dither".to_string(),
                        value,
                    },
                )?);
            }
            "--delimiter" => {
                let value = take_value(&mut iterator, "--delimiter")?;
                delimiter = Some(match value.as_str() {
                    "tab" | "\\t" | "\t" => b'\t',
                    one if one.len() == 1
                        && one.is_ascii()
                        && !matches!(one, "\"" | "\n" | "\r") =>
                    {
                        one.as_bytes()[0]
                    }
                    _ => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--delimiter".to_string(),
                            value,
                        });
                    }
                });
            }
            "--width" | "--height" | "--fit" | "--scale" | "--sizes" => {
                let flag = arg;
                let value = take_value(&mut iterator, &flag)?;
                let parsed = parse_resize(&flag, &value, &mut resize);
                if parsed.is_none() {
                    return Err(ArgsError::InvalidValue { flag, value });
                }
            }
            "--no-audio" => copy.no_audio = true,
            "--no-video" => copy.no_video = true,
            "--no-subtitles" => copy.no_subtitles = true,
            "--strip-metadata" => copy.strip_metadata = true,
            "--drop-unsupported" => copy.drop_unsupported = true,
            "--adts-tags" => adts_tags = true,
            "--images" => {
                let flag = arg;
                let value = take_value(&mut iterator, &flag)?;
                images = crate::format::Images::parse(&value);
                if images.is_none() {
                    return Err(ArgsError::InvalidValue { flag, value });
                }
            }
            "--subtitles" => {
                let value = take_value(&mut iterator, "--subtitles")?;
                match crate::media::options::parse_subtitles(&value) {
                    // The file itself is read when the conversion runs.
                    Some(file) => copy.subtitles.push(file),
                    None => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--subtitles".to_string(),
                            value,
                        });
                    }
                }
            }
            "--audio-track" | "--subtitle-track" | "--rotate" | "--start" | "--end"
            | "--layout" | "--codec" => {
                let flag = arg;
                let value = take_value(&mut iterator, &flag)?;
                let parsed = parse_copy(&flag, &value, &mut copy);
                if parsed.is_none() {
                    return Err(ArgsError::InvalidValue { flag, value });
                }
            }
            "--shapes" | "--colors" | "--threshold" | "--smoothing" | "--corners"
            | "--despeckle" => {
                let flag = arg;
                let value = take_value(&mut iterator, &flag)?;
                if trace.set(flag.trim_start_matches('-'), &value).is_none() {
                    return Err(ArgsError::InvalidValue { flag, value });
                }
            }
            "--out-dir" => out_dir = Some(take_value(&mut iterator, "--out-dir")?),
            "--jobs" => {
                let value = take_value(&mut iterator, "--jobs")?;
                let count = value.parse::<usize>().ok().filter(|count| *count > 0);
                match count {
                    Some(count) => jobs = Some(count),
                    None => {
                        return Err(ArgsError::InvalidValue {
                            flag: "--jobs".to_string(),
                            value,
                        });
                    }
                }
            }
            "-r" | "--recursive" => recursive = true,
            "--dry-run" => dry_run = true,
            "--strict" => strict = true,
            other if is_flag(other) => return Err(ArgsError::UnknownFlag(other.to_string())),
            _ => positionals.push(arg),
        }
    }
    if page.is_some() && drawn.pages.is_some() {
        return Err(ArgsError::Conflict(
            "--page and --pages both choose the pages: give one",
        ));
    }
    if let Some(conflict) = resize.conflict() {
        return Err(ArgsError::Conflict(conflict));
    }
    if let Some(conflict) = copy.conflict() {
        return Err(ArgsError::Conflict(conflict));
    }
    if let Some(conflict) = trace.conflict() {
        return Err(ArgsError::Conflict(conflict));
    }
    if positionals.is_empty() {
        return Err(ArgsError::MissingPositional("input"));
    }
    // `a.csv b.csv out/`: a trailing directory is the output directory.
    let trailing_is_directory = positionals.len() >= 2
        && positionals.last().is_some_and(|last| {
            last.ends_with('/') || last.ends_with('\\') || Path::new(last).is_dir()
        });
    let mut output = None;
    // `a.png b.jpg scan.pdf`: the images merge into one PDF, a page each.
    let merges = to.is_none()
        && out_dir.is_none()
        && positionals.len() >= 3
        && positionals.last().is_some_and(|last| {
            Path::new(last)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        });
    if merges {
        output = positionals.pop();
    } else if trailing_is_directory {
        let last = positionals.pop().unwrap_or_default();
        if out_dir.is_none() {
            out_dir = Some(last);
        }
    } else if positionals.len() == 2 && out_dir.is_none() {
        // `-` as the output is stdout, as it is stdin as the input.
        output = positionals.pop().filter(|path| path != "-");
    }
    Ok(ConvertArgs {
        inputs: positionals,
        output,
        merge: merges,
        out_dir,
        recursive,
        jobs,
        dry_run,
        to,
        from,
        strict,
        via,
        sheet,
        quality,
        bitrate,
        effort,
        dither,
        delimiter,
        page,
        drawn: Box::new(drawn),
        font,
        resize: Box::new(resize),
        copy: Box::new(copy),
        adts_tags,
        trace,
        images,
    })
}

/// Sets the stream-copy option `flag` from `value`; `None` when the
/// value is not one the flag takes.
#[inline(never)]
fn parse_copy(
    flag: &str,
    value: &str,
    copy: &mut crate::media::options::CopyOptions,
) -> Option<()> {
    use crate::media::options;
    match flag {
        "--audio-track" => {
            copy.audio_track = Some(value.parse::<u32>().ok().filter(|track| *track > 0)?);
        }
        "--subtitle-track" => {
            copy.subtitle_track = Some(value.parse::<u32>().ok().filter(|track| *track > 0)?);
        }
        "--rotate" => copy.rotate = Some(options::parse_rotate(value)?),
        "--start" => copy.start = Some(options::parse_time(value)?),
        "--end" => copy.end = Some(options::parse_time(value)?),
        "--codec" => copy.codec = Some(options::AudioCodec::parse(value)?),
        _ => copy.layout = Some(options::Layout::parse(value)?),
    }
    Some(())
}

/// Sets the resize option `flag` from `value`; `None` when the value is
/// not one the flag takes. Out of line: it runs once a flag.
#[inline(never)]
fn parse_resize(
    flag: &str,
    value: &str,
    resize: &mut crate::image::size::ResizeOptions,
) -> Option<()> {
    use crate::image::size;
    match flag {
        "--width" => resize.width = Some(size::parse_side(value)?),
        "--height" => resize.height = Some(size::parse_side(value)?),
        "--fit" => resize.fit = Some(size::Fit::parse(value)?),
        "--scale" => resize.scale = Some(size::parse_scale(value)?),
        _ => resize.sizes = Some(size::parse_sizes(value)?),
    }
    Some(())
}

fn parse_check(rest: Vec<String>) -> Result<CheckArgs, ArgsError> {
    let mut positionals: Vec<String> = Vec::new();
    let mut strict = false;
    for arg in rest {
        match arg.as_str() {
            "--strict" => strict = true,
            other if is_flag(other) => return Err(ArgsError::UnknownFlag(other.to_string())),
            _ => positionals.push(arg),
        }
    }
    if positionals.len() > 2 {
        return Err(ArgsError::TooManyPositionals(positionals[2].clone()));
    }
    let mut positionals = positionals.into_iter();
    let from = match positionals.next() {
        Some(from) => from,
        None => return Err(ArgsError::MissingPositional("from")),
    };
    let to = match positionals.next() {
        Some(to) => to,
        None => return Err(ArgsError::MissingPositional("to")),
    };
    Ok(CheckArgs { from, to, strict })
}

fn parse_inspect(rest: Vec<String>) -> Result<InspectArgs, ArgsError> {
    let mut path = None;
    let mut stream = None;
    let mut object = None;
    let mut message_type = None;
    let mut depth = 6usize;
    let mut args = rest.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stream" => stream = Some(flag_value(&mut args, "--stream")?),
            "--object" => {
                let value = flag_value(&mut args, "--object")?;
                object = Some(
                    value
                        .parse()
                        .map_err(|_| ArgsError::UnknownFlag(format!("--object {value}")))?,
                );
            }
            "--type" => {
                let value = flag_value(&mut args, "--type")?;
                message_type = Some(
                    value
                        .parse()
                        .map_err(|_| ArgsError::UnknownFlag(format!("--type {value}")))?,
                );
            }
            "--depth" => {
                let value = flag_value(&mut args, "--depth")?;
                depth = value
                    .parse()
                    .map_err(|_| ArgsError::UnknownFlag(format!("--depth {value}")))?;
            }
            other if is_flag(other) => return Err(ArgsError::UnknownFlag(other.to_string())),
            other if path.is_none() => path = Some(other.to_string()),
            other => return Err(ArgsError::TooManyPositionals(other.to_string())),
        }
    }
    let path = path.ok_or(ArgsError::MissingPositional("package"))?;
    Ok(InspectArgs {
        path,
        stream,
        object,
        message_type,
        depth,
    })
}

fn flag_value(
    args: &mut impl Iterator<Item = String>,
    flag: &'static str,
) -> Result<String, ArgsError> {
    args.next()
        .ok_or_else(|| ArgsError::MissingValue(flag.to_string()))
}

fn parse_paths(rest: Vec<String>) -> Result<Command, ArgsError> {
    let mut markdown = false;
    let mut conversions = false;
    for arg in rest {
        match arg.as_str() {
            "--markdown" => markdown = true,
            "--conversions" => conversions = true,
            other if is_flag(other) => return Err(ArgsError::UnknownFlag(other.to_string())),
            other => return Err(ArgsError::TooManyPositionals(other.to_string())),
        }
    }
    Ok(Command::Paths {
        markdown,
        conversions,
    })
}

fn reject_extra(rest: Vec<String>) -> Result<(), ArgsError> {
    if let Some(arg) = rest.into_iter().next() {
        if is_flag(&arg) {
            return Err(ArgsError::UnknownFlag(arg));
        }
        return Err(ArgsError::TooManyPositionals(arg));
    }
    Ok(())
}

fn take_value(
    iterator: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, ArgsError> {
    match iterator.next() {
        Some(value) => Ok(value),
        None => Err(ArgsError::MissingValue(flag.to_string())),
    }
}

fn is_flag(arg: &str) -> bool {
    arg.starts_with('-') && arg != "-"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<ParsedArgs, ArgsError> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn parses_convert_with_all_flags() {
        let parsed = parse_strs(&[
            "convert", "in.csv", "out.json", "--to", "json", "--from", "csv", "--strict", "--via",
            "json", "-v",
        ])
        .unwrap();
        match parsed.command {
            Command::Convert(args) => {
                assert_eq!(args.inputs, vec!["in.csv".to_string()]);
                assert_eq!(args.output.as_deref(), Some("out.json"));
                assert_eq!(args.to.as_deref(), Some("json"));
                assert_eq!(args.from.as_deref(), Some("csv"));
                assert!(args.strict);
                assert_eq!(args.via.as_deref(), Some("json"));
            }
            other => panic!("wrong command {other:?}"),
        }
        assert_eq!(parsed.global.verbosity, Some(Verbosity::Verbose));
    }

    #[test]
    fn convert_output_is_optional() {
        let parsed = parse_strs(&["convert", "-", "--to", "json"]).unwrap();
        match parsed.command {
            Command::Convert(args) => {
                assert_eq!(args.inputs, vec!["-".to_string()]);
                assert!(args.output.is_none());
            }
            other => panic!("wrong command {other:?}"),
        }
    }

    #[test]
    fn a_dash_output_means_stdout() {
        let parsed = parse_strs(&["convert", "in.png", "-", "--to", "webp"]).unwrap();
        match parsed.command {
            Command::Convert(args) => {
                assert_eq!(args.inputs, vec!["in.png".to_string()]);
                assert!(args.output.is_none());
            }
            other => panic!("wrong command {other:?}"),
        }
    }

    #[test]
    fn images_ending_in_a_pdf_merge_into_it() {
        let parsed = parse_strs(&["convert", "a.png", "b.jpg", "c.tif", "scan.pdf"]).unwrap();
        match parsed.command {
            Command::Convert(args) => {
                assert!(args.merge);
                assert_eq!(args.inputs, vec!["a.png", "b.jpg", "c.tif"]);
                assert_eq!(args.output.as_deref(), Some("scan.pdf"));
            }
            other => panic!("wrong command {other:?}"),
        }
        // With --to it is a batch of PDFs converted beside themselves.
        let parsed = parse_strs(&["convert", "a.pdf", "b.pdf", "c.pdf", "--to", "png"]).unwrap();
        match parsed.command {
            Command::Convert(args) => assert!(!args.merge),
            other => panic!("wrong command {other:?}"),
        }
    }

    #[test]
    fn convert_requires_input() {
        let error = parse_strs(&["convert"]).unwrap_err();
        assert_eq!(error, ArgsError::MissingPositional("input"));
    }

    #[test]
    fn convert_takes_several_inputs_and_a_trailing_directory() {
        let parsed = parse_strs(&["convert", "a.csv", "b.csv", "c.csv", "--to", "json"]).unwrap();
        match parsed.command {
            Command::Convert(args) => {
                assert_eq!(args.inputs.len(), 3);
                assert!(args.output.is_none());
                assert!(args.out_dir.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
        let parsed = parse_strs(&[
            "convert", "a.csv", "b.csv", "out/", "--to", "json", "-r", "--jobs", "2",
        ])
        .unwrap();
        match parsed.command {
            Command::Convert(args) => {
                assert_eq!(args.inputs.len(), 2);
                assert_eq!(args.out_dir.as_deref(), Some("out/"));
                assert!(args.recursive);
                assert_eq!(args.jobs, Some(2));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_check() {
        let parsed = parse_strs(&["check", "csv", "json", "--strict"]).unwrap();
        match parsed.command {
            Command::Check(args) => {
                assert_eq!(args.from, "csv");
                assert_eq!(args.to, "json");
                assert!(args.strict);
            }
            other => panic!("wrong command {other:?}"),
        }
    }

    #[test]
    fn parses_simple_commands() {
        assert!(matches!(
            parse_strs(&["formats"]).unwrap().command,
            Command::Formats
        ));
        assert!(matches!(
            parse_strs(&["paths"]).unwrap().command,
            Command::Paths {
                markdown: false,
                conversions: false
            }
        ));
        assert!(matches!(
            parse_strs(&["paths", "--markdown"]).unwrap().command,
            Command::Paths {
                markdown: true,
                conversions: false
            }
        ));
        assert!(matches!(
            parse_strs(&["paths", "--conversions"]).unwrap().command,
            Command::Paths {
                markdown: false,
                conversions: true
            }
        ));
        assert!(matches!(
            parse_strs(&["version"]).unwrap().command,
            Command::Version
        ));
        assert!(matches!(
            parse_strs(&["--version"]).unwrap().command,
            Command::Version
        ));
        assert!(matches!(
            parse_strs(&["help"]).unwrap().command,
            Command::Help
        ));
        assert!(matches!(
            parse_strs(&["-h"]).unwrap().command,
            Command::Help
        ));
        assert!(matches!(
            parse_strs(&["formats", "--help"]).unwrap().command,
            Command::Help
        ));
    }

    #[test]
    fn global_flags_anywhere() {
        let parsed = parse_strs(&["-q", "formats", "--log-format", "json", "--no-color"]).unwrap();
        assert_eq!(parsed.global.verbosity, Some(Verbosity::Quiet));
        assert_eq!(parsed.global.log_format, LogFormat::Json);
        assert!(parsed.global.no_color);
        let debug = parse_strs(&["-vv", "formats"]).unwrap();
        assert_eq!(debug.global.verbosity, Some(Verbosity::Debug));
    }

    #[test]
    fn missing_flag_value_is_an_error() {
        let error = parse_strs(&["convert", "a", "--to"]).unwrap_err();
        assert_eq!(error, ArgsError::MissingValue("--to".to_string()));
    }

    #[test]
    fn unknown_flag_and_command_are_errors() {
        assert_eq!(
            parse_strs(&["formats", "--bogus"]).unwrap_err(),
            ArgsError::UnknownFlag("--bogus".to_string())
        );
        assert_eq!(
            parse_strs(&["bogus"]).unwrap_err(),
            ArgsError::UnknownCommand("bogus".to_string())
        );
        assert_eq!(parse_strs(&[]).unwrap_err(), ArgsError::MissingCommand);
    }

    #[test]
    fn invalid_log_format_value_is_an_error() {
        let error = parse_strs(&["--log-format", "bogus", "formats"]).unwrap_err();
        assert_eq!(
            error,
            ArgsError::InvalidValue {
                flag: "--log-format".to_string(),
                value: "bogus".to_string()
            }
        );
    }

    #[test]
    fn zero_argument_commands_reject_positionals() {
        assert_eq!(
            parse_strs(&["formats", "extra"]).unwrap_err(),
            ArgsError::TooManyPositionals("extra".to_string())
        );
        assert_eq!(
            parse_strs(&["version", "extra"]).unwrap_err(),
            ArgsError::TooManyPositionals("extra".to_string())
        );
        assert_eq!(
            parse_strs(&["paths", "extra"]).unwrap_err(),
            ArgsError::TooManyPositionals("extra".to_string())
        );
        assert_eq!(
            parse_strs(&["paths", "--bogus"]).unwrap_err(),
            ArgsError::UnknownFlag("--bogus".to_string())
        );
    }

    #[test]
    fn env_values_map_to_verbosity() {
        assert_eq!(Verbosity::from_env_value("quiet"), Some(Verbosity::Quiet));
        assert_eq!(Verbosity::from_env_value("DEBUG"), Some(Verbosity::Debug));
        assert_eq!(Verbosity::from_env_value("loud"), None);
    }
}
