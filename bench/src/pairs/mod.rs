//! One module per conversion pair. Add a module, a name in `NAMES`, and a
//! match arm in `run`; the pair's run script lives in `bench/pairs/`.

pub mod csv_json;
pub mod csv_markdown;
pub mod docx_html;
pub mod docx_markdown;
pub mod docx_text;
pub mod gif_apng;
pub mod html_docx;
pub mod html_markdown;
pub mod html_text;
pub mod ico_png;
pub mod jsonl_json;
pub mod markdown_docx;
pub mod markdown_html;
pub mod markdown_json;
pub mod markdown_text;
pub mod media;
pub mod mp4_remux;
pub mod ods_csv;
pub mod pages_docx;
pub mod pages_html;
pub mod pages_json;
pub mod pages_markdown;
pub mod pages_text;
pub mod pdf;
pub mod pdf_text;
pub mod heic_png;
pub mod jpeg_png;
pub mod png_bmp;
pub mod ppm_png;
pub mod qoi_png;
pub mod resize;
pub mod svg_png;
pub mod wav_aiff;
pub mod wav_flac;
pub mod wav_mp3;
pub mod webp_png;
pub mod text_markdown;
pub mod tga_png;
pub mod tiff_png;
pub mod toml_json;
pub mod xlsx_csv;
pub mod xml_json;
pub mod yaml_json;
pub mod z64_v64;

pub const NAMES: &[&str] = &[
    "csv-json",
    "csv-markdown",
    "tsv-json",
    "jsonl-json",
    "docx-markdown",
    "docx-html",
    "docx-text",
    "html-markdown",
    "html-text",
    "html-docx",
    "markdown-docx",
    "markdown-html",
    "markdown-text",
    "markdown-json",
    "pages-json",
    "pages-docx",
    "pages-markdown",
    "pages-html",
    "pages-text",
    "text-markdown",
    "toml-json",
    "xml-json",
    "xlsx-csv",
    "ods-csv",
    "jpeg-png",
    "png-bmp",
    "webp-png",
    "gif-apng",
    "qoi-png",
    "svg-png",
    "wav-aiff",
    "wav-flac",
    "mp4-remux",
    "wav-mp3",
    "ppm-png",
    "tga-png",
    "ico-png",
    "tiff-png",
    "png-pdf",
    "jpeg-pdf",
    "pdf-text",
    "rtf-docx",
    "odt-docx",
    "epub-docx",
    "yaml-json",
    "z64-v64",
    "resize",
    "mkv-remux",
    "ogg-remux",
];

pub fn run(pair: &str, mode: &str, args: &[String]) -> Result<(), String> {
    match pair {
        "csv-json" => csv_json::run(mode, args),
        "csv-markdown" => csv_markdown::run(mode, args),
        "tsv-json" => csv_json::run(mode, args),
        "jsonl-json" => jsonl_json::run(mode, args),
        "docx-markdown" => docx_markdown::run(mode, args),
        "docx-html" => docx_html::run(mode, args),
        "docx-text" => docx_text::run(mode, args),
        "html-markdown" => html_markdown::run(mode, args),
        "html-text" => html_text::run(mode, args),
        "html-docx" => html_docx::run(mode, args),
        "markdown-docx" => markdown_docx::run(mode, args),
        "markdown-html" => markdown_html::run(mode, args),
        "markdown-text" => markdown_text::run(mode, args),
        "markdown-json" => markdown_json::run(mode, args),
        "pages-json" => pages_json::run(mode, args),
        "pages-docx" => pages_docx::run(mode, args),
        "pages-markdown" => pages_markdown::run(mode, args),
        "pages-html" => pages_html::run(mode, args),
        "pages-text" => pages_text::run(mode, args),
        "text-markdown" => text_markdown::run(mode, args),
        "toml-json" => toml_json::run(mode, args),
        "xml-json" => xml_json::run(mode, args),
        "xlsx-csv" => xlsx_csv::run(mode, args),
        "ods-csv" => ods_csv::run(mode, args),
        "jpeg-png" => jpeg_png::run(mode, args),
        "heic-png" => heic_png::run(mode, args),
        "png-bmp" => png_bmp::run(mode, args),
        "webp-png" => webp_png::run(mode, args),
        "gif-apng" => gif_apng::run(mode, args),
        "qoi-png" => qoi_png::run(mode, args),
        "svg-png" => svg_png::run(mode, args),
        "wav-aiff" => wav_aiff::run(mode, args),
        "mp4-remux" => mp4_remux::run(mode, args),
        "wav-flac" => wav_flac::run(mode, args),
        "wav-mp3" => wav_mp3::run(mode, args),
        "ppm-png" => ppm_png::run(mode, args),
        "tga-png" => tga_png::run(mode, args),
        "ico-png" => ico_png::run(mode, args),
        "tiff-png" => tiff_png::run(mode, args),
        "png-pdf" => pdf::run(mode, args),
        "jpeg-pdf" => pdf::run(mode, args),
        "pdf-text" => pdf_text::run(mode, args),
        "yaml-json" => yaml_json::run(mode, args),
        "z64-v64" => z64_v64::run(mode, args),
        "resize" => resize::run(mode, args),
        "mkv-remux" | "ogg-remux" => media::run(mode, args),
        other => Err(format!(
            "unknown pair '{other}'; known: {}",
            NAMES.join(", ")
        )),
    }
}
