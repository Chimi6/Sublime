//! One module per converter. Add a `pub mod` line here and a registry line
//! in `src/registry.rs`.

pub mod errors;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod input;

#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod aac_copy;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod audio;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod container;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod csv_to_json;
#[cfg(any(
    all(feature = "data", feature = "spreadsheets"),
    not(feature = "trimmed")
))]
pub mod csv_to_xlsx;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod decode;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod decoded;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod docx_to_html;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod docx_to_markdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod docx_to_pages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod docx_to_text;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod epub;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod flac_cut;
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub mod frames;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod html_to_docx;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod html_to_markdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod html_to_pages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod html_to_text;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
pub mod hub;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod ics;
#[cfg_attr(feature = "trimmed", allow(dead_code, unused_imports))]
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod image;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod json_to_csv;
#[cfg(any(feature = "iwork", not(feature = "trimmed")))]
pub mod json_to_pages;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod m4a;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod markdown_json_to_markdown;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod markdown_to_docx;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod markdown_to_html;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod markdown_to_json;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod markdown_to_pages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod markdown_to_text;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod media;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod mp3_copy;
#[cfg(any(feature = "game", not(feature = "trimmed")))]
pub mod n64;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod npy;
#[cfg(any(
    feature = "spreadsheets",
    all(feature = "data", feature = "iwork"),
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod numbers;
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
pub mod ods;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod odt;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod pages_to_docx;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod pages_to_html;
#[cfg(any(
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod pages_to_json;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod pages_to_markdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod pages_to_text;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod pages_to_xlsx;
#[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
pub mod pdf_to_document;
#[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
pub mod pdf_to_text;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod properties;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
pub mod rows;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod rows_document;
#[cfg(any(
    feature = "documents",
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod rtf;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    feature = "documents",
    feature = "iwork",
    not(feature = "trimmed")
))]
pub mod sheets;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod sliced;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod sound_copy;
#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
pub mod source;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod sqlite;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod subtitles;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod text_to_docx;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod text_to_html;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub mod text_to_markdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod text_to_pages;
#[cfg(any(
    all(feature = "data", feature = "iwork"),
    all(feature = "spreadsheets", feature = "iwork"),
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod to_numbers;
#[cfg(any(
    all(feature = "documents", feature = "pdf"),
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod to_pdf;
#[cfg(any(
    feature = "data",
    feature = "spreadsheets",
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
pub mod xlsx_to_csv;

#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
pub mod vcard;

// Without the audio family, what stands in for the audio converter: what
// the WebAssembly module asks before it writes samples, which finds no
// audio format, so samples are refused as not in this build.
#[cfg(not(any(feature = "audio", not(feature = "trimmed"))))]
#[path = "absent/audio.rs"]
pub mod audio;

// Without the images and pdf families, what stands in for the image
// converter: the writer lookup the WebAssembly module makes, which finds
// none, so pixels are refused as not in this build.
#[cfg(not(any(feature = "pdf", feature = "images", not(feature = "trimmed"))))]
#[path = "absent/image.rs"]
pub mod image;
