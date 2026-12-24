//! Our own format readers and writers. Zero dependencies.

#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
pub mod aac;
#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
pub mod aacenc;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod aiff;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod alac;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod asf;
pub mod base64;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod bmp;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
pub mod cbor;
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
pub mod ccitt;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    feature = "documents",
    feature = "pdf",
    not(feature = "trimmed")
))]
pub mod cjk;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod contentline;
pub mod csv;
pub mod deflate;
pub mod digits;
pub mod docx;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod ebml;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod epub;
#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
pub mod flac;
#[cfg(any(feature = "pdf", feature = "svg", not(feature = "trimmed")))]
pub mod font;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod gif;
#[cfg(any(feature = "heic", not(feature = "trimmed")))]
pub mod heif;
#[cfg(any(feature = "heic", not(feature = "trimmed")))]
pub mod hevc;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod html;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod ical;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod ico;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod id3;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
pub mod ini;
#[cfg(any(feature = "media", feature = "heic", not(feature = "trimmed")))]
pub mod isobmff;
#[cfg(any(
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod iwa;
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
pub mod jbig2;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod jpeg;
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
pub mod jpx;
pub mod json;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod lzw;
pub mod markdown;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod matroska;
#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
pub mod mp3;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod mpegts;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
pub mod msgpack;
#[cfg(any(feature = "game", not(feature = "trimmed")))]
pub mod n64;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod netpbm;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod npy;
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
pub mod ods;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod odt;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod ogg;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod opus;
// The PNG reader, in every build, turns rows by it.
#[cfg_attr(feature = "trimmed", allow(dead_code))]
pub mod orient;
#[cfg_attr(feature = "trimmed", allow(dead_code, unused_imports))]
#[cfg(any(
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod pages;
#[cfg(any(feature = "pdf", not(feature = "trimmed")))]
pub mod pdf;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
pub mod plist;
#[cfg_attr(feature = "trimmed", allow(dead_code, unused_imports))]
pub mod png;
#[cfg(any(
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod protobuf;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod qoi;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod rtf;
pub mod scan;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod sheets;
#[cfg(any(
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod snappy;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod sqlite;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod subtitle;
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
pub mod svg;
mod tables;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod text;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod tga;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod tiff;
pub mod toml;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod vorbis;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod wav;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod webp;
#[cfg(any(feature = "wma", not(feature = "trimmed")))]
pub mod wma;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod xlsx;
pub mod xml;
pub mod yaml;
pub mod zip;

// Without the pdf family, what stands in for its font and PDF modules: the
// few items the conversion options and the WebAssembly module name, which
// refuse fonts and find no text without one.
#[cfg(not(any(feature = "pdf", feature = "svg", not(feature = "trimmed"))))]
#[path = "absent/font.rs"]
pub mod font;
#[cfg(not(any(feature = "pdf", not(feature = "trimmed"))))]
#[path = "absent/pdf.rs"]
pub mod pdf;
// Without the wma family, what stands in for the codec where the streaming
// decoder names it: nothing is decoded, and the refusal says what would.
#[cfg(all(feature = "audio", not(feature = "wma")))]
#[path = "absent/wma.rs"]
pub mod wma;

#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod vcard;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub(crate) mod words;
