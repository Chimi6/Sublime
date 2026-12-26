//! Static format declarations. Add one `pub static` per format.

use super::{Category, Format, Setting};

pub static CSV: Format = Format {
    id: "csv",
    display_name: "Comma-Separated Values",
    extensions: &["csv"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[Setting::Delimiter],
    write_options: &[Setting::Delimiter],
};

pub static TSV: Format = Format {
    id: "tsv",
    display_name: "Tab-Separated Values",
    extensions: &["tsv", "tab"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static JSONL: Format = Format {
    id: "jsonl",
    display_name: "JSON Lines",
    extensions: &["jsonl", "ndjson"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// A SQLite 3 database, a table to a sheet. Read only.
pub static SQLITE: Format = Format {
    id: "sqlite",
    display_name: "SQLite database",
    extensions: &["sqlite", "sqlite3", "db", "db3"],
    magic: Some(b"SQLite format 3\0"),
    category: Category::Data,
    also_pictures: false,
    read_options: &[Setting::Sheet],
    write_options: &[],
};

pub static XLSX: Format = Format {
    id: "xlsx",
    display_name: "Excel Workbook",
    extensions: &["xlsx"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[Setting::Sheet],
    write_options: &[Setting::Sheet, Setting::Effort],
};

pub static PNG: Format = Format {
    id: "png",
    display_name: "PNG image",
    extensions: &["png"],
    magic: Some(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static JPEG: Format = Format {
    id: "jpeg",
    display_name: "JPEG image",
    extensions: &["jpg", "jpeg", "jpe"],
    magic: Some(&[0xFF, 0xD8, 0xFF]),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Quality { default: 85 },
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

/// A PNG with frames. Its signature is a plain PNG's, so a file is one by
/// its name; a `.png` with frames is read as the animation it is too.
pub static APNG: Format = Format {
    id: "apng",
    display_name: "Animated PNG image",
    extensions: &["apng"],
    magic: None,
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static GIF: Format = Format {
    id: "gif",
    display_name: "GIF image",
    extensions: &["gif"],
    magic: Some(b"GIF8"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Quality { default: 90 },
        Setting::Dither,
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static WEBP: Format = Format {
    id: "webp",
    display_name: "WebP image",
    extensions: &["webp"],
    magic: Some(b"RIFF????WEBP"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Quality { default: 0 },
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static HEIC: Format = Format {
    id: "heic",
    display_name: "HEIC image",
    extensions: &["heic", "heif", "hif"],
    // An iPhone's brand; files branded otherwise are known by extension.
    magic: Some(b"????ftypheic"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Quality { default: 50 },
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static PBM: Format = Format {
    id: "pbm",
    display_name: "Netpbm bitmap (PBM)",
    extensions: &["pbm"],
    magic: Some(b"P4"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static PGM: Format = Format {
    id: "pgm",
    display_name: "Netpbm graymap (PGM)",
    extensions: &["pgm"],
    magic: Some(b"P5"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static PPM: Format = Format {
    id: "ppm",
    display_name: "Netpbm pixmap (PPM)",
    extensions: &["ppm", "pnm"],
    magic: Some(b"P6"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static PAM: Format = Format {
    id: "pam",
    display_name: "Netpbm arbitrary map (PAM)",
    extensions: &["pam"],
    magic: Some(b"P7"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static TGA: Format = Format {
    id: "tga",
    display_name: "Truevision TGA image",
    extensions: &["tga", "icb", "vda", "vst"],
    // No signature at the start; a TGA 2.0 file ends in one.
    magic: None,
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static ICO: Format = Format {
    id: "ico",
    display_name: "Windows icon",
    extensions: &["ico"],
    magic: Some(b"\0\0\x01\0"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
        Setting::Sizes,
    ],
};

pub static CUR: Format = Format {
    id: "cur",
    display_name: "Windows cursor",
    extensions: &["cur"],
    magic: Some(b"\0\0\x02\0"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static SVG: Format = Format {
    id: "svg",
    display_name: "SVG image",
    extensions: &["svg", "svgz"],
    // Text that starts with `<?xml` or `<svg`: known by its extension.
    magic: None,
    category: Category::Image,
    also_pictures: false,
    read_options: &[
        Setting::Font,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
    write_options: &[
        Setting::Shapes,
        Setting::Colors,
        Setting::Threshold,
        Setting::Smoothing,
        Setting::Corners,
        Setting::Despeckle,
    ],
};

pub static TIFF: Format = Format {
    id: "tiff",
    display_name: "TIFF image",
    extensions: &["tif", "tiff"],
    // Little-endian; a big-endian file ("MM\0*") is known by extension.
    magic: Some(b"II*\0"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static PDF: Format = Format {
    id: "pdf",
    display_name: "PDF document",
    extensions: &["pdf"],
    magic: Some(b"%PDF-"),
    category: Category::Document,
    also_pictures: true,
    read_options: &[Setting::Page, Setting::Pages, Setting::Dpi],
    write_options: &[
        Setting::Font,
        Setting::Effort,
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static QOI: Format = Format {
    id: "qoi",
    display_name: "QOI image",
    extensions: &["qoi"],
    magic: Some(b"qoif"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static BMP: Format = Format {
    id: "bmp",
    display_name: "Windows bitmap",
    extensions: &["bmp", "dib"],
    magic: Some(b"BM"),
    category: Category::Image,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Width,
        Setting::Height,
        Setting::Fit,
        Setting::Scale,
    ],
};

pub static JSON: Format = Format {
    id: "json",
    display_name: "JSON",
    extensions: &["json"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static TOML: Format = Format {
    id: "toml",
    display_name: "TOML",
    extensions: &["toml"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static YAML: Format = Format {
    id: "yaml",
    display_name: "YAML",
    extensions: &["yaml", "yml"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static INI: Format = Format {
    id: "ini",
    display_name: "INI",
    extensions: &["ini", "cfg", "conf"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static MSGPACK: Format = Format {
    id: "msgpack",
    display_name: "MessagePack",
    extensions: &["msgpack", "mpk"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static CBOR: Format = Format {
    id: "cbor",
    display_name: "CBOR",
    extensions: &["cbor"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// A property list in either form; written as XML.
pub static PLIST: Format = Format {
    id: "plist",
    display_name: "Apple property list",
    extensions: &["plist"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// A property list written in its binary form; either form is read.
pub static BPLIST: Format = Format {
    id: "bplist",
    display_name: "Apple binary property list",
    extensions: &["bplist"],
    magic: Some(b"bplist00"),
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// One NumPy array.
pub static NPY: Format = Format {
    id: "npy",
    display_name: "NumPy array",
    extensions: &["npy"],
    magic: Some(b"\x93NUMPY"),
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// A ZIP of named NumPy arrays; `--sheet` picks one.
pub static NPZ: Format = Format {
    id: "npz",
    display_name: "NumPy archive",
    extensions: &["npz"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[Setting::Sheet],
    write_options: &[],
};

/// Contacts (vCard 2.1, 3.0, 4.0).
pub static VCF: Format = Format {
    id: "vcf",
    display_name: "vCard",
    extensions: &["vcf", "vcard"],
    magic: Some(b"BEGIN:VCARD"),
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// A calendar (iCalendar, RFC 5545).
pub static ICS: Format = Format {
    id: "ics",
    display_name: "iCalendar",
    extensions: &["ics", "ical", "ifb"],
    magic: Some(b"BEGIN:VCALENDAR"),
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static XML: Format = Format {
    id: "xml",
    display_name: "XML",
    extensions: &["xml"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static MARKDOWN: Format = Format {
    id: "markdown",
    display_name: "Markdown",
    extensions: &["md", "markdown"],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static HTML: Format = Format {
    id: "html",
    display_name: "HTML",
    extensions: &["html", "htm"],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::Images],
};

pub static TEXT: Format = Format {
    id: "text",
    display_name: "Plain text",
    extensions: &["txt"],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static DOCX: Format = Format {
    id: "docx",
    display_name: "Word document",
    extensions: &["docx"],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::Effort],
};

/// An OpenDocument package's first entry is its media type, stored: the
/// ZIP local header (30 bytes, its fields varying) then `mimetype` and
/// the type.
pub static ODT: Format = Format {
    id: "odt",
    display_name: "OpenDocument text",
    extensions: &["odt"],
    magic: Some(
        b"PK\x03\x04??????????????????????????mimetypeapplication/vnd.oasis.opendocument.text",
    ),
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::Effort],
};

pub static ODS: Format = Format {
    id: "ods",
    display_name: "OpenDocument spreadsheet",
    extensions: &["ods"],
    magic: Some(
        b"PK\x03\x04??????????????????????????mimetypeapplication/vnd.oasis.opendocument.spreadsheet",
    ),
    category: Category::Data,
    also_pictures: false,
    read_options: &[Setting::Sheet],
    write_options: &[Setting::Sheet, Setting::Effort],
};

pub static EPUB: Format = Format {
    id: "epub",
    display_name: "EPUB e-book",
    extensions: &["epub"],
    magic: Some(b"PK\x03\x04??????????????????????????mimetypeapplication/epub+zip"),
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::Effort],
};

pub static RTF: Format = Format {
    id: "rtf",
    display_name: "Rich Text Format",
    extensions: &["rtf"],
    magic: Some(b"{\\rtf"),
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static PAGES: Format = Format {
    id: "pages",
    display_name: "Apple Pages",
    extensions: &["pages"],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

pub static NUMBERS: Format = Format {
    id: "numbers",
    display_name: "Apple Numbers",
    extensions: &["numbers"],
    magic: None,
    category: Category::Data,
    also_pictures: false,
    read_options: &[Setting::Sheet],
    write_options: &[],
};

/// A Pages package as JSON (see `io::pages::json`). No extension of its
/// own; select it with `--to` or `--from`.
pub static PAGES_JSON: Format = Format {
    id: "pages-json",
    display_name: "Apple Pages package as JSON",
    extensions: &[],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// The Markdown event stream as JSON (see `io::markdown::events_json`).
/// It has no extension of its own; select it with `--to` or `--from`.
pub static MARKDOWN_JSON: Format = Format {
    id: "markdown-json",
    display_name: "Markdown events as JSON",
    extensions: &[],
    magic: None,
    category: Category::Document,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// An N64 ROM as the console reads it, big-endian: the order a header
/// checksum is computed in (Mr. Backup Z64 dumps).
pub static Z64: Format = Format {
    id: "z64",
    display_name: "N64 ROM, big-endian",
    extensions: &["z64"],
    magic: Some(b"\x80\x37\x12\x40"),
    category: Category::Game,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// An N64 ROM with each 16-bit pair swapped (Doctor V64 dumps).
pub static V64: Format = Format {
    id: "v64",
    display_name: "N64 ROM, byte-swapped",
    extensions: &["v64"],
    magic: Some(b"\x37\x80\x40\x12"),
    category: Category::Game,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// An N64 ROM with each 32-bit word reversed. `.n64` names other orders
/// in the wild too; the converters go by the header.
pub static N64: Format = Format {
    id: "n64",
    display_name: "N64 ROM, little-endian",
    extensions: &["n64"],
    magic: Some(b"\x40\x12\x37\x80"),
    category: Category::Game,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// RIFF/WAVE. A file past 4 GiB starts `RF64` or `BW64` instead and is
/// told by its extension.
pub static WAV: Format = Format {
    id: "wav",
    display_name: "WAV audio",
    extensions: &["wav", "wave", "rf64", "bw64"],
    magic: Some(b"RIFF????WAVE"),
    category: Category::Audio,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// AIFF and AIFF-C (`FORM....AIFF`, `FORM....AIFC`).
pub static AIFF: Format = Format {
    id: "aiff",
    display_name: "AIFF audio",
    extensions: &["aiff", "aif", "aifc"],
    magic: Some(b"FORM????AIF"),
    category: Category::Audio,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// The options a stream copy between media containers honours when it
/// reads: which tracks and which stretch.
const COPY_READ: &[Setting] = &[
    Setting::NoAudio,
    Setting::NoVideo,
    Setting::NoSubtitles,
    Setting::AudioTrack,
    Setting::Start,
    Setting::End,
    Setting::DropUnsupported,
];

/// What a stream copy into Matroska, WebM or Ogg honours when it writes:
/// those containers have no turn to state and one place for the index.
const STREAM_WRITE: &[Setting] = &[Setting::StripMetadata];

/// The same for Matroska and WebM, which hold subtitles.
const STREAM_WRITE_TEXT: &[Setting] = &[Setting::StripMetadata, Setting::Subtitles];

/// And when it writes: what is carried beside the tracks, and how.
const COPY_WRITE: &[Setting] = &[
    Setting::StripMetadata,
    Setting::Subtitles,
    Setting::Rotate,
    Setting::Layout,
];

/// MP4 (ISO/IEC 14496-14). Files are branded many ways (`isom`, `mp42`,
/// `avc1`, `dash`); the commonest is the magic and the rest go by
/// their extension.
pub static MP4: Format = Format {
    id: "mp4",
    display_name: "MP4 video",
    extensions: &["mp4", "m4v"],
    magic: Some(b"????ftypisom"),
    category: Category::Video,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: COPY_WRITE,
};

/// QuickTime. A file with no `ftyp` box (it starts with its index or
/// its media) goes by its extension.
pub static MOV: Format = Format {
    id: "mov",
    display_name: "QuickTime movie",
    extensions: &["mov", "qt"],
    magic: Some(b"????ftypqt  "),
    category: Category::Video,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: COPY_WRITE,
};

/// MPEG-4 audio: an MP4 file that holds only audio. Known by its
/// extension: many are branded as plain MP4.
pub static M4A: Format = Format {
    id: "m4a",
    display_name: "M4A audio",
    extensions: &["m4a", "m4b"],
    magic: None,
    category: Category::Audio,
    also_pictures: false,
    read_options: &[
        Setting::AudioTrack,
        Setting::Start,
        Setting::End,
        Setting::DropUnsupported,
    ],
    write_options: &[
        Setting::Quality { default: 80 },
        Setting::Bitrate,
        Setting::Effort,
        Setting::StripMetadata,
        Setting::Layout,
        Setting::Codec,
    ],
};

/// 3GPP and 3GPP2: MP4 as phones wrote it. Read only.
pub static THREE_GP: Format = Format {
    id: "3gp",
    display_name: "3GPP video",
    extensions: &["3gp", "3g2"],
    magic: Some(b"????ftyp3g"),
    category: Category::Video,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: &[],
};

/// AAC in ADTS frames: the raw `.aac` stream radio and some recorders
/// write. Like an MP3 it starts with a frame or an ID3 tag, so its
/// extension says what it is. Read only.
pub static AAC: Format = Format {
    id: "aac",
    display_name: "AAC audio (ADTS)",
    extensions: &["aac", "adts"],
    magic: None,
    category: Category::Audio,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Quality { default: 80 },
        Setting::Bitrate,
        Setting::Effort,
        Setting::AdtsTags,
    ],
};

/// Windows Media Audio in ASF, Microsoft's container, and the sound of
/// the same container's other files: `.asf`, and video (`.wmv`), of which
/// the sound alone is read. All start with the same GUID. Read only.
pub static WMA: Format = Format {
    id: "wma",
    display_name: "Windows Media Audio",
    extensions: &["wma", "asf", "wmv"],
    magic: Some(&[
        0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE,
        0x6C,
    ]),
    category: Category::Audio,
    also_pictures: false,
    read_options: &[
        Setting::AudioTrack,
        Setting::Start,
        Setting::End,
        Setting::StripMetadata,
    ],
    write_options: &[],
};

/// MPEG audio Layer III. A file starts with a frame or with an ID3 tag,
/// neither a signature to tell it by: its extension says what it is.
pub static MP3: Format = Format {
    id: "mp3",
    display_name: "MP3 audio",
    extensions: &["mp3"],
    magic: None,
    category: Category::Audio,
    also_pictures: false,
    read_options: &[],
    write_options: &[
        Setting::Quality { default: 80 },
        Setting::Bitrate,
        Setting::Effort,
    ],
};

pub static FLAC: Format = Format {
    id: "flac",
    display_name: "FLAC audio",
    extensions: &["flac"],
    magic: Some(b"fLaC"),
    category: Category::Audio,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::Effort],
};

/// Matroska: video (`.mkv`), audio alone (`.mka`), subtitles alone
/// (`.mks`). WebM starts with the same bytes and is told by its
/// extension; read by its content, it is read the same way.
pub static MKV: Format = Format {
    id: "mkv",
    display_name: "Matroska video",
    extensions: &["mkv", "mka", "mks", "mk3d"],
    magic: Some(&[0x1A, 0x45, 0xDF, 0xA3]),
    category: Category::Video,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: STREAM_WRITE_TEXT,
};

pub static WEBM: Format = Format {
    id: "webm",
    display_name: "WebM video",
    extensions: &["webm", "weba"],
    magic: None,
    category: Category::Video,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: STREAM_WRITE_TEXT,
};

/// SubRip subtitles: numbered cues, their times and their text.
pub static SRT: Format = Format {
    id: "srt",
    display_name: "SubRip subtitles",
    extensions: &["srt"],
    magic: None,
    category: Category::Video,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::SubtitleTrack],
};

/// WebVTT subtitles, which browsers show beside a video (`<track>`).
pub static VTT: Format = Format {
    id: "vtt",
    display_name: "WebVTT subtitles",
    extensions: &["vtt"],
    magic: Some(b"WEBVTT"),
    category: Category::Video,
    also_pictures: false,
    read_options: &[],
    write_options: &[Setting::SubtitleTrack],
};

/// SubStation Alpha scripts, read for their text and its times.
pub static ASS: Format = Format {
    id: "ass",
    display_name: "SubStation Alpha subtitles",
    extensions: &["ass", "ssa"],
    magic: Some(b"[Script Info]"),
    category: Category::Video,
    also_pictures: false,
    read_options: &[],
    write_options: &[],
};

/// Ogg holding Vorbis, Opus, FLAC or Theora. An Opus file is Ogg too
/// and is told by its extension.
pub static OGG: Format = Format {
    id: "ogg",
    display_name: "Ogg audio",
    extensions: &["ogg", "oga", "ogv", "ogx"],
    magic: Some(b"OggS"),
    category: Category::Audio,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: STREAM_WRITE,
};

pub static OPUS: Format = Format {
    id: "opus",
    display_name: "Opus audio",
    extensions: &["opus"],
    magic: None,
    category: Category::Audio,
    also_pictures: false,
    read_options: &[
        Setting::AudioTrack,
        Setting::Start,
        Setting::End,
        Setting::DropUnsupported,
    ],
    write_options: STREAM_WRITE,
};

/// An MPEG transport stream: broadcasts, camcorders (`.m2ts`, `.mts`),
/// HLS segments.
pub static MPEGTS: Format = Format {
    id: "ts",
    display_name: "MPEG transport stream",
    extensions: &["ts", "m2ts", "mts"],
    magic: None,
    category: Category::Video,
    also_pictures: false,
    read_options: COPY_READ,
    write_options: &[],
};
