//! The one list of converters. Adding a converter is one line here plus one
//! `pub mod` line in `src/converters/mod.rs`.

use std::sync::OnceLock;

use crate::converter::Entry;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
use crate::converters::audio;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
use crate::converters::container;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
use crate::converters::csv_to_json;
#[cfg(any(
    all(feature = "data", feature = "spreadsheets"),
    not(feature = "trimmed")
))]
use crate::converters::csv_to_xlsx;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
use crate::converters::decode;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::docx_to_html::DocxToHtml;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::docx_to_markdown::DocxToMarkdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::docx_to_pages::DocxToPages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::docx_to_text::DocxToText;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::epub;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::html_to_docx::HtmlToDocx;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::html_to_markdown::HtmlToMarkdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::html_to_pages::HtmlToPages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::html_to_text::HtmlToText;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
use crate::converters::hub;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::converters::ics;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
use crate::converters::image;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
use crate::converters::json_to_csv;
#[cfg(any(feature = "iwork", not(feature = "trimmed")))]
use crate::converters::json_to_pages::JsonToPages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::markdown_json_to_markdown::MarkdownJsonToMarkdown;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::markdown_to_docx::MarkdownToDocx;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::markdown_to_html::MarkdownToHtml;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::markdown_to_json::MarkdownToJson;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::markdown_to_pages::MarkdownToPages;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::markdown_to_text::MarkdownToText;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
use crate::converters::media;
#[cfg(any(feature = "game", not(feature = "trimmed")))]
use crate::converters::n64;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::converters::npy;
#[cfg(any(
    all(feature = "data", feature = "iwork"),
    all(feature = "spreadsheets", feature = "iwork"),
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::numbers;
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
use crate::converters::ods;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::odt;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::pages_to_docx::PagesToDocx;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::pages_to_html::PagesToHtml;
#[cfg(any(feature = "iwork", not(feature = "trimmed")))]
use crate::converters::pages_to_json::PagesToJson;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::pages_to_markdown::PagesToMarkdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::pages_to_text::PagesToText;
#[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
use crate::converters::pdf_to_document;
#[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
use crate::converters::pdf_to_text::PdfToText;
#[cfg(any(feature = "data", not(feature = "trimmed")))]
use crate::converters::rows;
#[cfg(any(
    all(feature = "data", feature = "documents"),
    all(feature = "spreadsheets", feature = "documents"),
    not(feature = "trimmed")
))]
use crate::converters::rows_document;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::rtf;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
use crate::converters::sound_copy;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::converters::sqlite;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::text_to_docx::TextToDocx;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::text_to_html::TextToHtml;
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
use crate::converters::text_to_markdown::TextToMarkdown;
#[cfg(any(
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::text_to_pages::TextToPages;
#[cfg(any(
    all(feature = "data", feature = "iwork"),
    all(feature = "spreadsheets", feature = "iwork"),
    all(feature = "documents", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::to_numbers;
#[cfg(any(
    all(feature = "documents", feature = "pdf"),
    all(feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]
use crate::converters::to_pdf;
#[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
use crate::converters::vcard;
#[cfg(any(
    all(feature = "data", feature = "spreadsheets"),
    all(feature = "spreadsheets", feature = "documents"),
    not(feature = "trimmed")
))]
use crate::converters::xlsx_to_csv;
use crate::format::Format;

static CONVERTERS: &[Entry] = &[
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    csv_to_json::CSV_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    json_to_csv::JSON_TO_CSV.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    MarkdownToHtml.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    MarkdownToText.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    MarkdownToJson.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    MarkdownJsonToMarkdown.entry(),
    #[cfg(any(feature = "iwork", not(feature = "trimmed")))]
    PagesToJson.entry(),
    #[cfg(any(feature = "iwork", not(feature = "trimmed")))]
    JsonToPages.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    PagesToDocx.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    PagesToMarkdown.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    PagesToHtml.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    PagesToText.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    DocxToMarkdown.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    DocxToHtml.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    DocxToText.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    MarkdownToDocx.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    MarkdownToPages.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    TextToPages.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    HtmlToPages.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    DocxToPages.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    HtmlToMarkdown.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    HtmlToText.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    HtmlToDocx.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    TextToMarkdown.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    TextToHtml.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    TextToDocx.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    PdfToText.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    pdf_to_document::PDF_TO_MARKDOWN.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    pdf_to_document::PDF_TO_HTML.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    pdf_to_document::PDF_TO_DOCX.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::MARKDOWN_TO_PDF.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::HTML_TO_PDF.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::TEXT_TO_PDF.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::DOCX_TO_PDF.entry(),
    #[cfg(any(all(feature = "pdf", feature = "iwork"), not(feature = "trimmed")))]
    to_pdf::PAGES_TO_PDF.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::RTF_TO_PDF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::EPUB_TO_DOCX.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    epub::EPUB_TO_PAGES.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::EPUB_TO_RTF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::EPUB_TO_ODT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::EPUB_TO_MARKDOWN.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::EPUB_TO_HTML.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::EPUB_TO_TEXT.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::EPUB_TO_PDF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::DOCX_TO_EPUB.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    epub::PAGES_TO_EPUB.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::RTF_TO_EPUB.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::ODT_TO_EPUB.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::MARKDOWN_TO_EPUB.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::HTML_TO_EPUB.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    epub::TEXT_TO_EPUB.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    pdf_to_document::PDF_TO_EPUB.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::ODT_TO_DOCX.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    odt::ODT_TO_PAGES.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::ODT_TO_RTF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::ODT_TO_MARKDOWN.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::ODT_TO_HTML.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::ODT_TO_TEXT.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    to_pdf::ODT_TO_PDF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::DOCX_TO_ODT.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    odt::PAGES_TO_ODT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::RTF_TO_ODT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::MARKDOWN_TO_ODT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::HTML_TO_ODT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    odt::TEXT_TO_ODT.entry(),
    #[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
    pdf_to_document::PDF_TO_ODT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::RTF_TO_DOCX.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    rtf::RTF_TO_PAGES.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::RTF_TO_MARKDOWN.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::RTF_TO_HTML.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::RTF_TO_TEXT.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::DOCX_TO_RTF.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    rtf::PAGES_TO_RTF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::MARKDOWN_TO_RTF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::HTML_TO_RTF.entry(),
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    rtf::TEXT_TO_RTF.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::NPY_TO_CSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::NPY_TO_TSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::NPY_TO_JSON.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::NPZ_TO_CSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::NPZ_TO_TSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::NPZ_TO_JSON.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::CSV_TO_NPY.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    npy::TSV_TO_NPY.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    npy::NPY_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    npy::NPZ_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    npy::NPY_TO_ODS.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    npy::NPZ_TO_ODS.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    hub::VCF_TO_JSON.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    vcard::VCF_TO_CSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    vcard::VCF_TO_TSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    hub::JSON_TO_VCF.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    vcard::CSV_TO_VCF.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    vcard::TSV_TO_VCF.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    hub::ICS_TO_JSON.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    ics::ICS_TO_CSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    ics::ICS_TO_TSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    hub::JSON_TO_ICS.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    ics::CSV_TO_ICS.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    ics::TSV_TO_ICS.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::TOML_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_TOML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::YAML_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_YAML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::XML_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_XML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::TOML_TO_YAML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::YAML_TO_TOML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::TOML_TO_XML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::XML_TO_TOML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::YAML_TO_XML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::XML_TO_YAML.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::INI_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_INI.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::MSGPACK_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_MSGPACK.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::CBOR_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_CBOR.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::CBOR_TO_MSGPACK.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::MSGPACK_TO_CBOR.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::PLIST_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::BPLIST_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_PLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::JSON_TO_BPLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::PLIST_TO_BPLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::BPLIST_TO_PLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::MSGPACK_TO_PLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::MSGPACK_TO_BPLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::PLIST_TO_MSGPACK.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::BPLIST_TO_MSGPACK.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::CBOR_TO_PLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::CBOR_TO_BPLIST.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::PLIST_TO_CBOR.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    hub::BPLIST_TO_CBOR.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    csv_to_json::TSV_TO_JSON.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    csv_to_json::CSV_TO_JSONL.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    csv_to_json::TSV_TO_JSONL.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    json_to_csv::JSON_TO_TSV.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    json_to_csv::JSONL_TO_CSV.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    json_to_csv::JSONL_TO_TSV.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    rows::CSV_TO_TSV.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    rows::TSV_TO_CSV.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    rows::JsonlToJson.entry(),
    #[cfg(any(feature = "data", not(feature = "trimmed")))]
    rows::JsonToJsonl.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    sqlite::SQLITE_TO_CSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    sqlite::SQLITE_TO_TSV.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    sqlite::SQLITE_TO_JSON.entry(),
    #[cfg(any(feature = "data-extra", not(feature = "trimmed")))]
    sqlite::SQLITE_TO_JSONL.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "documents"),
        not(feature = "trimmed")
    ))]
    sqlite::SQLITE_TO_MARKDOWN.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    sqlite::SQLITE_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    sqlite::SQLITE_TO_ODS.entry(),
    #[cfg(any(
        all(feature = "data-extra", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    sqlite::SQLITE_TO_NUMBERS.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    xlsx_to_csv::XLSX_TO_CSV.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    xlsx_to_csv::XLSX_TO_TSV.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    xlsx_to_csv::XLSX_TO_JSON.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "documents"),
        not(feature = "trimmed")
    ))]
    xlsx_to_csv::XLSX_TO_MARKDOWN.entry(),
    #[cfg(any(all(feature = "data", feature = "iwork"), not(feature = "trimmed")))]
    numbers::NUMBERS_TO_CSV.entry(),
    #[cfg(any(all(feature = "data", feature = "iwork"), not(feature = "trimmed")))]
    numbers::NUMBERS_TO_TSV.entry(),
    #[cfg(any(all(feature = "data", feature = "iwork"), not(feature = "trimmed")))]
    numbers::NUMBERS_TO_JSON.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    numbers::NUMBERS_TO_MARKDOWN.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    numbers::NUMBERS_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    ods::ODS_TO_CSV.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    ods::ODS_TO_TSV.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    ods::ODS_TO_JSON.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "documents"),
        not(feature = "trimmed")
    ))]
    ods::ODS_TO_MARKDOWN.entry(),
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    ods::ODS_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    ods::ODS_TO_NUMBERS.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    ods::CSV_TO_ODS.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    ods::TSV_TO_ODS.entry(),
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    ods::XLSX_TO_ODS.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    ods::JSON_TO_ODS.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "documents"),
        not(feature = "trimmed")
    ))]
    ods::MARKDOWN_TO_ODS.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    ods::NUMBERS_TO_ODS.entry(),
    #[cfg(any(all(feature = "data", feature = "iwork"), not(feature = "trimmed")))]
    to_numbers::CSV_TO_NUMBERS.entry(),
    #[cfg(any(all(feature = "data", feature = "iwork"), not(feature = "trimmed")))]
    to_numbers::TSV_TO_NUMBERS.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    to_numbers::XLSX_TO_NUMBERS.entry(),
    #[cfg(any(all(feature = "data", feature = "iwork"), not(feature = "trimmed")))]
    to_numbers::JSON_TO_NUMBERS.entry(),
    #[cfg(any(
        all(feature = "documents", feature = "iwork"),
        not(feature = "trimmed")
    ))]
    to_numbers::MARKDOWN_TO_NUMBERS.entry(),
    #[cfg(any(
        all(feature = "spreadsheets", feature = "documents"),
        not(feature = "trimmed")
    ))]
    rows_document::MARKDOWN_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    json_to_csv::JSON_TO_XLSX.entry(),
    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::MARKDOWN_TABLES_TO_JSON.entry(),
    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::JSON_TO_MARKDOWN.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    csv_to_xlsx::CSV_TO_XLSX.entry(),
    #[cfg(any(
        all(feature = "data", feature = "spreadsheets"),
        not(feature = "trimmed")
    ))]
    csv_to_xlsx::TSV_TO_XLSX.entry(),
    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::CSV_TO_MARKDOWN.entry(),
    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::TSV_TO_MARKDOWN.entry(),
    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::MARKDOWN_TO_CSV.entry(),
    #[cfg(any(all(feature = "data", feature = "documents"), not(feature = "trimmed")))]
    rows_document::MARKDOWN_TO_TSV.entry(),
    #[cfg(any(feature = "game", not(feature = "trimmed")))]
    n64::Z64_TO_V64.entry(),
    #[cfg(any(feature = "game", not(feature = "trimmed")))]
    n64::Z64_TO_N64.entry(),
    #[cfg(any(feature = "game", not(feature = "trimmed")))]
    n64::V64_TO_Z64.entry(),
    #[cfg(any(feature = "game", not(feature = "trimmed")))]
    n64::V64_TO_N64.entry(),
    #[cfg(any(feature = "game", not(feature = "trimmed")))]
    n64::N64_TO_Z64.entry(),
    #[cfg(any(feature = "game", not(feature = "trimmed")))]
    n64::N64_TO_V64.entry(),
];

/// The listed converters and the generated image pairs, gathered once:
/// what the planner reads. Nothing here runs a converter's code.
pub fn all_converters() -> &'static [Entry] {
    static ALL: OnceLock<Vec<Entry>> = OnceLock::new();
    ALL.get_or_init(|| {
        #[cfg_attr(
            not(any(
                feature = "pdf",
                feature = "images",
                feature = "audio",
                feature = "media",
                not(feature = "trimmed")
            )),
            allow(unused_mut)
        )]
        let mut all: Vec<Entry> = CONVERTERS.to_vec();
        #[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
        for pair in image::pairs() {
            all.push(pair.entry());
        }
        #[cfg(any(feature = "audio", not(feature = "trimmed")))]
        for pair in audio::pairs() {
            all.push(pair.entry());
        }
        #[cfg(any(feature = "media", not(feature = "trimmed")))]
        for pair in media::pairs() {
            // With both families, the sound of a container is decoded
            // into the audio formats by `decode`'s pairs, the one into
            // FLAC copying a FLAC track itself: the stream copy it
            // stands in for is not listed beside it.
            #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
            if decode::stands_in_for(pair.from, pair.to) {
                continue;
            }
            all.push(pair.entry());
        }
        // With both families, M4A's sound is decoded into the audio
        // formats, and the pair into FLAC copies a FLAC track itself:
        // the stream copy it stands in for is not listed beside it.
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        let crossings = media::crossing_entries().filter(|entry| {
            let decoded = audio::pairs()
                .iter()
                .any(|pair| pair.from.id == entry.from.id && pair.to.id == entry.to.id);
            !decoded && !decode::stands_in_for(entry.from, entry.to)
        });
        #[cfg(all(feature = "media", feature = "trimmed", not(feature = "audio")))]
        let crossings = media::crossing_entries();
        #[cfg(any(feature = "media", not(feature = "trimmed")))]
        all.extend(crossings);
        #[cfg(any(feature = "media", not(feature = "trimmed")))]
        for pair in container::pairs() {
            all.push(pair.entry());
        }
        #[cfg(any(feature = "media", not(feature = "trimmed")))]
        all.extend(crate::converters::subtitles::entries());
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        for pair in decode::pairs() {
            all.push(pair.entry());
        }
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        for pair in sound_copy::pairs() {
            all.push(pair.entry());
        }
        all
    })
}

/// The converters a conversion between these formats (and through `via`)
/// can use. An image pair joins two image formats, and the only listed
/// converters into or out of one are PDF's, so a path between formats that
/// are not images never takes a pair (it would leave PDF and come back):
/// building the pairs, about 400 KB of a conversion's memory, is left to
/// conversions with an image at one end. PDF is a document at the other
/// end of such a path, so it does not count as one here. The audio pairs
/// are generated the same way and join only audio formats, so they come
/// with an audio format at an end, and the container pairs with a
/// container at one.
pub fn converters_for(
    from: &'static Format,
    to: &'static Format,
    via: Option<&'static Format>,
) -> &'static [Entry] {
    let touches_images = [Some(from), Some(to), via]
        .into_iter()
        .flatten()
        .any(|format| {
            #[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
            let pictures =
                format.id != crate::format::formats::PDF.id && image::is_image_format(format);
            #[cfg(not(any(feature = "pdf", feature = "images", not(feature = "trimmed"))))]
            let pictures = {
                let _ = format;
                false
            };
            #[cfg(any(feature = "audio", not(feature = "trimmed")))]
            let sound = audio::is_audio_format(format);
            #[cfg(not(any(feature = "audio", not(feature = "trimmed"))))]
            let sound = false;
            #[cfg(any(feature = "media", not(feature = "trimmed")))]
            let held = media::is_media_format(format)
                || container::is_container(format)
                || crate::converters::subtitles::is_subtitle_format(format);
            #[cfg(not(any(feature = "media", not(feature = "trimmed"))))]
            let held = false;
            pictures || sound || held
        });
    if touches_images {
        all_converters()
    } else {
        CONVERTERS
    }
}

/// The plan from `from` to `to`: the planner's over `converters_for`, or,
/// when an image is resized or a media file filtered into its own format
/// (`resizing`: an option that changes the content was given), the one
/// pair that reads and writes it.
pub fn plan(
    from: &'static Format,
    to: &'static Format,
    options: &crate::planner::PlanOptions,
    resizing: bool,
) -> Result<crate::planner::Plan, crate::planner::PlanError> {
    #[cfg(not(any(
        feature = "pdf",
        feature = "images",
        feature = "media",
        not(feature = "trimmed")
    )))]
    let _ = resizing;
    #[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
    if from == to
        && resizing
        && let Some(entry) = image::same_format(from)
    {
        return Ok(crate::planner::Plan { hops: vec![entry] });
    }
    // A media file copies into its own container: nothing asked for
    // still moves an MP4's index to the front and gives a recording its
    // seek index and its length, and the stream-copy options (a cut, a
    // turn, a track left out) need no second format.
    #[cfg(any(feature = "media", not(feature = "trimmed")))]
    if from == to
        && let Some(entry) =
            container::same_format(from).or_else(|| media::same_format(from, resizing))
    {
        return Ok(crate::planner::Plan { hops: vec![entry] });
    }
    crate::planner::plan(converters_for(from, to, options.via), from, to, options)
}

/// `plan`, with what a stream copy is asked (`copy`): into M4A, the
/// codec asked for (`--codec`) chooses among the pairs that write it, so
/// that the same options do the same in every build or refuse in words.
/// `copying`: the plan is for a copy that never encodes (the module's
/// `remux`), for which the build's own choice (`auto`) is to copy.
pub fn plan_with(
    from: &'static Format,
    to: &'static Format,
    options: &crate::planner::PlanOptions,
    resizing: bool,
    copy: &crate::media::options::CopyOptions,
    copying: bool,
) -> Result<crate::planner::Plan, crate::planner::PlanError> {
    #[cfg(any(feature = "media", not(feature = "trimmed")))]
    if to.id == crate::format::formats::M4A.id
        && from.id != to.id
        && let Some(plan) = codec_plan(from, options, copy.codec.unwrap_or_default(), copying)?
    {
        return Ok(plan);
    }
    #[cfg(not(any(feature = "media", not(feature = "trimmed"))))]
    let _ = (copy, copying);
    plan(from, to, options, resizing)
}

/// The plan into M4A that `codec` asks of a file of `from`, where it is
/// not the planner's own; `None` where it is.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
fn codec_plan(
    from: &'static Format,
    options: &crate::planner::PlanOptions,
    codec: crate::media::options::AudioCodec,
    copying: bool,
) -> Result<Option<crate::planner::Plan>, crate::planner::PlanError> {
    use crate::format::formats;
    use crate::media::options::AudioCodec;
    use crate::planner::{Plan, PlanError};
    let refuse = |message: String| Err(PlanError::Refused(message));
    let copies = match codec {
        AudioCodec::Copy | AudioCodec::Flac => true,
        AudioCodec::Auto => copying,
        AudioCodec::Aac => false,
    };
    if from.id == formats::FLAC.id {
        if copies && let Some(entry) = media::flac_into_m4a() {
            return Ok(Some(Plan { hops: vec![entry] }));
        }
        if codec == AudioCodec::Aac && copying {
            return refuse(
                "codec aac encodes the FLAC as AAC, and a copy (remux) never encodes: convert does it, or codec flac or copy copies the FLAC frames into M4A".to_string(),
            );
        }
        let encodes = cfg!(any(
            all(feature = "audio", feature = "media"),
            not(feature = "trimmed")
        ));
        if codec == AudioCodec::Aac && !encodes {
            return refuse(format!(
                "codec aac: this build has no AAC encoder for files (it has {}; the encoder comes with the audio family, in a full module or the sublime-audio bundle); codec flac or copy copies the FLAC frames into M4A",
                crate::families::this_build()
            ));
        }
        return Ok(None);
    }
    #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
    if let Some(entry) = sound_copy::into_m4a(from) {
        // An ADTS stream is copied by any choice but FLAC; an MP3 when a
        // copy is asked for, or by a copy that never encodes: MP3 is not
        // what players take an M4A file to hold, so a conversion's own
        // choice is AAC.
        let adts = from.id == formats::AAC.id;
        let copied = match codec {
            AudioCodec::Copy => true,
            AudioCodec::Auto => copying,
            AudioCodec::Aac => copying && adts,
            AudioCodec::Flac => false,
        };
        if copied {
            return Ok(Some(Plan { hops: vec![entry] }));
        }
        if copying && codec == AudioCodec::Aac {
            return refuse(
                "codec aac encodes the MP3 as AAC, and a copy (remux) never encodes: convert does it, or codec copy copies the MP3 frames into M4A".to_string(),
            );
        }
    }
    #[cfg(any(feature = "audio", not(feature = "trimmed")))]
    if audio::is_audio_format(from) {
        match codec {
            AudioCodec::Copy => {
                return refuse(format!(
                    "codec copy: a {} file holds samples, not a stream an M4A file holds as it is; codec aac or flac encodes them",
                    from.id
                ));
            }
            AudioCodec::Flac => {
                // Encoded as FLAC, whose frames are then copied.
                let Some(entry) = media::flac_into_m4a() else {
                    return Ok(None);
                };
                let mut first = plan(from, &formats::FLAC, options, false)?;
                first.hops.push(entry);
                return Ok(Some(first));
            }
            AudioCodec::Aac | AudioCodec::Auto => {}
        }
    }
    #[cfg(not(any(feature = "audio", not(feature = "trimmed"))))]
    let _ = options;
    Ok(None)
}

/// Every format referenced by a registered converter, unique, sorted by id;
/// gathered once.
pub fn all_formats() -> Vec<&'static Format> {
    static FORMATS: std::sync::OnceLock<Vec<&'static Format>> = std::sync::OnceLock::new();
    FORMATS.get_or_init(gathered_formats).clone()
}

fn gathered_formats() -> Vec<&'static Format> {
    let mut formats: Vec<&'static Format> = Vec::new();
    for converter in CONVERTERS {
        push_unique(&mut formats, converter.from);
        push_unique(&mut formats, converter.to);
    }
    // The image pairs join every codec's format, read from the codec table
    // rather than the pairs, which are not built for this.
    #[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
    for (format, _, _) in image::codecs() {
        push_unique(&mut formats, format);
    }
    #[cfg(any(feature = "audio", not(feature = "trimmed")))]
    for format in audio::codecs() {
        push_unique(&mut formats, format);
    }
    #[cfg(any(feature = "media", not(feature = "trimmed")))]
    for format in media::containers() {
        push_unique(&mut formats, format);
    }
    #[cfg(any(feature = "media", not(feature = "trimmed")))]
    for format in container::formats() {
        push_unique(&mut formats, format);
    }
    #[cfg(any(feature = "media", not(feature = "trimmed")))]
    for format in crate::converters::subtitles::formats() {
        push_unique(&mut formats, format);
    }
    formats
}

/// Adds a format in its place by id, unless it is there.
fn push_unique(formats: &mut Vec<&'static Format>, format: &'static Format) {
    let place = formats.binary_search_by(|existing| existing.id.cmp(format.id));
    if let Err(place) = place {
        formats.insert(place, format);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// `converters_for` leaves the image pairs out only where no plan uses
    /// them: every pair of formats plans the same with and without them.
    #[test]
    fn plans_without_the_image_pairs_are_unchanged() {
        use crate::planner::{PlanOptions, plan};
        let formats = all_formats();
        for strict in [false, true] {
            let options = PlanOptions { strict, via: None };
            for from in &formats {
                for to in &formats {
                    if from == to {
                        continue;
                    }
                    let full = plan(all_converters(), from, to, &options);
                    let chosen = plan(converters_for(from, to, None), from, to, &options);
                    let names = |result: &Result<crate::planner::Plan, _>| match result {
                        Ok(plan) => format!("{plan:?}"),
                        Err(error) => format!("{error:?}"),
                    };
                    assert_eq!(names(&full), names(&chosen), "{} -> {}", from.id, to.id);
                }
            }
        }
    }

    /// PDF holds writing or pictures, and no path takes it in as one and
    /// out as the other: an image never reaches a document or data format
    /// (there would be no text or table in the page it was set on) nor
    /// the other way round (no page of text holds an image to take out),
    /// while every format still reaches PDF, and PDF every image and
    /// document format. It reaches no data format: its reader finds no
    /// tables (`Converter::drops_tables`), so there is nothing to carry.
    #[cfg(not(feature = "trimmed"))]
    #[test]
    fn no_path_crosses_pictures_and_writing_through_pdf() {
        use crate::format::Category;
        use crate::format::formats::PDF;
        use crate::planner::{PlanOptions, plan};
        let formats = all_formats();
        let options = PlanOptions::default();
        let is_picture = |format: &Format| format.category == Category::Image;
        // Games, audio and video are islands: no path joins them to
        // the rest.
        let is_game = |format: &Format| {
            matches!(
                format.category,
                Category::Game | Category::Audio | Category::Video
            )
        };
        for from in &formats {
            for to in &formats {
                if from == to || is_game(from) || is_game(to) {
                    continue;
                }
                let planned = plan(all_converters(), from, to, &options);
                let either_is_pdf = *from == &PDF || *to == &PDF;
                // Nothing is written as a cursor, a database or a NumPy
                // archive, and no PDF is traced.
                let writable =
                    !matches!(to.id, "cur" | "sqlite" | "npz") && (*from != &PDF || to.id != "svg");
                let tables_from_pdf = *from == &PDF && to.category == Category::Data;
                let expected = writable
                    && !tables_from_pdf
                    && (either_is_pdf || is_picture(from) == is_picture(to));
                assert_eq!(planned.is_ok(), expected, "{} -> {}", from.id, to.id);
                let Ok(planned) = planned else {
                    continue;
                };
                let reads_pdf = planned.hops.iter().any(|hop| hop.from == &PDF);
                let ends_in_data = to.category == Category::Data;
                assert!(!(reads_pdf && ends_in_data), "{} -> {}", from.id, to.id);
                for pair in planned.hops.windows(2) {
                    let through_pdf = pair[0].to == &PDF;
                    let crosses = is_picture(pair[0].from) != is_picture(pair[1].to);
                    assert!(!(through_pdf && crosses), "{} -> {}", from.id, to.id);
                }
            }
        }
        for via in [Some(&PDF), None] {
            let options = PlanOptions { strict: false, via };
            let formats = [&crate::format::formats::PNG, &crate::format::formats::CSV];
            for (from, to) in [(formats[0], formats[1]), (formats[1], formats[0])] {
                let converters = converters_for(from, to, via);
                assert!(plan(converters, from, to, &options).is_err());
            }
        }
        // Naming the document between does not give the tables back.
        for via in [
            &crate::format::formats::MARKDOWN,
            &crate::format::formats::DOCX,
        ] {
            let options = PlanOptions {
                strict: false,
                via: Some(via),
            };
            let to = &crate::format::formats::CSV;
            let converters = converters_for(&PDF, to, Some(via));
            assert!(plan(converters, &PDF, to, &options).is_err());
            let converters = converters_for(via, to, None);
            assert!(plan(converters, via, to, &PlanOptions::default()).is_ok());
        }
    }

    #[test]
    fn every_format_is_an_end_of_some_converter() {
        let formats = all_formats();
        for format in &formats {
            let used = all_converters()
                .iter()
                .any(|converter| converter.from == *format || converter.to == *format);
            assert!(used, "{} has no converter", format.id);
        }
        for converter in all_converters() {
            assert!(formats.contains(&converter.from) && formats.contains(&converter.to));
        }
    }

    #[test]
    fn converter_names_are_unique() {
        let mut names = HashSet::new();
        for converter in all_converters() {
            let is_new = names.insert(converter.name);
            assert!(is_new, "duplicate converter name {}", converter.name);
        }
    }

    #[test]
    fn edges_are_unique() {
        let mut edges = HashSet::new();
        for converter in all_converters() {
            let edge = (converter.from.id, converter.to.id);
            let is_new = edges.insert(edge);
            assert!(is_new, "duplicate edge {:?}", edge);
        }
    }

    /// Formats selected only by id (`--to`, `--from`), because no file
    /// extension is theirs alone.
    const EXTENSIONLESS: [&str; 2] = ["markdown-json", "pages-json"];

    #[test]
    fn every_format_has_an_extension_unless_listed() {
        for format in all_formats() {
            let listed = EXTENSIONLESS.contains(&format.id);
            assert!(
                !format.extensions.is_empty() || listed,
                "{} has no extensions",
                format.id
            );
        }
    }

    #[cfg(not(feature = "trimmed"))]
    #[test]
    fn formats_are_sorted_and_unique() {
        let formats = all_formats();
        let ids: Vec<&str> = formats.iter().map(|format| format.id).collect();
        assert_eq!(
            ids,
            vec![
                "3gp",
                "aac",
                "aiff",
                "apng",
                "ass",
                "bmp",
                "bplist",
                "cbor",
                "csv",
                "cur",
                "docx",
                "epub",
                "flac",
                "gif",
                "heic",
                "html",
                "ico",
                "ics",
                "ini",
                "jpeg",
                "json",
                "jsonl",
                "m4a",
                "markdown",
                "markdown-json",
                "mkv",
                "mov",
                "mp3",
                "mp4",
                "msgpack",
                "n64",
                "npy",
                "npz",
                "numbers",
                "ods",
                "odt",
                "ogg",
                "opus",
                "pages",
                "pages-json",
                "pam",
                "pbm",
                "pdf",
                "pgm",
                "plist",
                "png",
                "ppm",
                "qoi",
                "rtf",
                "sqlite",
                "srt",
                "svg",
                "text",
                "tga",
                "tiff",
                "toml",
                "ts",
                "tsv",
                "v64",
                "vcf",
                "vtt",
                "wav",
                "webm",
                "webp",
                "wma",
                "xlsx",
                "xml",
                "yaml",
                "z64"
            ]
        );
    }

    #[test]
    fn format_ids_are_lowercase() {
        for format in all_formats() {
            let lowered = format.id.to_ascii_lowercase();
            assert_eq!(format.id, lowered, "{} must be lowercase", format.id);
        }
    }
}
