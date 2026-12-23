//! Documents to PDF: a Markdown document set as PDF reads back through
//! our own PDF reader as the same Markdown (headings, paragraphs, both
//! kinds of list); a long document fills pages inside the margins and
//! loses no word; the file's structure opens in our reader; links become
//! URI annotations; characters outside WinAnsi are counted as losses;
//! every document format reaches PDF.
#![cfg(any(
    all(feature = "documents", feature = "pdf", feature = "iwork"),
    not(feature = "trimmed")
))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertOptions, Converter, Input};
use sublime::converters::pdf_to_document::PDF_TO_MARKDOWN;
use sublime::converters::to_pdf::{
    DOCX_TO_PDF, HTML_TO_PDF, MARKDOWN_TO_PDF, PAGES_TO_PDF, TEXT_TO_PDF,
};
use sublime::event::{Context, NullSink};
use sublime::io::pdf::text::write_pdf_text;

fn fixture(path: &str) -> Vec<u8> {
    fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)).expect(path)
}

fn convert(converter: &dyn Converter, input: &[u8]) -> Vec<u8> {
    convert_with(converter, input, ConvertOptions::default())
}

fn convert_with(converter: &dyn Converter, input: &[u8], options: ConvertOptions) -> Vec<u8> {
    let mut input = std::io::Cursor::new(input.to_vec());
    let mut output = Vec::new();
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    converter
        .convert(Input::Stream(&mut input), &mut output, &mut context)
        .expect("converts");
    output
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

#[test]
fn markdown_round_trips_through_pdf() {
    let source = fixture("tests/fixtures/to-pdf/structure.md");
    let pdf = convert(&MARKDOWN_TO_PDF, &source);
    let back = String::from_utf8(convert(&PDF_TO_MARKDOWN, &pdf)).expect("utf-8");
    assert_eq!(back, String::from_utf8(source).expect("utf-8"));
}

#[test]
fn a_long_document_fills_pages_and_keeps_every_word() {
    let mut markdown = String::new();
    for section in 1..=40 {
        markdown.push_str(&format!("## Section {section}\n\n"));
        for paragraph in 0..4 {
            for word in 0..60 {
                markdown.push_str(&format!("w{section}x{paragraph}x{word} "));
            }
            markdown.push_str("\n\n");
        }
    }
    let pdf = convert(&MARKDOWN_TO_PDF, markdown.as_bytes());
    let mut text = Vec::new();
    let notes = write_pdf_text(&pdf, None, &mut text).expect("reads");
    assert!(notes.pages > 10, "{} pages", notes.pages);
    let expected: Vec<String> = words(&markdown)
        .into_iter()
        .filter(|word| word != "##")
        .collect();
    assert_eq!(words(&String::from_utf8(text).expect("utf-8")), expected);
    // Every glyph lies inside the one-inch margins of a Letter page.
    sublime::io::pdf::text::for_each_page(&pdf, None, &mut |_, blocks| {
        for line in blocks.iter().flat_map(|block| &block.lines) {
            assert!(
                line.x >= 71.9 && line.y >= 72.0 && line.y <= 720.0,
                "{line:?}"
            );
        }
        Ok(())
    })
    .expect("pages");
}

#[test]
fn links_become_uri_annotations_and_losses_are_counted() {
    // U+0378 is unassigned: no font on any machine has it.
    let pdf = convert(
        &MARKDOWN_TO_PDF,
        "A [site](https://example.com/a) and a mark \u{378}.\n".as_bytes(),
    );
    let text = String::from_utf8_lossy(&pdf);
    assert!(text.contains("/Subtype /Link"));
    assert!(text.contains("/URI (https://example.com/a)"));
    let mut out = Vec::new();
    write_pdf_text(&pdf, None, &mut out).expect("reads");
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("mark ?"), "{out:?}");
}

#[test]
fn every_document_format_reaches_pdf() {
    let html = b"<h1>Title</h1><p>Some <b>bold</b> text.</p><ul><li>one</li><li>two</li></ul>";
    let text = b"First paragraph.\n\nSecond paragraph.\n";
    let docx = fixture("tests/fixtures/pages/reference/everything.docx");
    let pages = fixture("tests/fixtures/pages/everything.pages");
    for (converter, input, expect) in [
        (&HTML_TO_PDF, html.to_vec(), "Title"),
        (&TEXT_TO_PDF, text.to_vec(), "Second paragraph."),
        (&DOCX_TO_PDF, docx, ""),
        (&PAGES_TO_PDF, pages, ""),
    ] {
        let pdf = convert(converter, &input);
        let mut out = Vec::new();
        write_pdf_text(&pdf, None, &mut out).expect("our PDF reads");
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(expect), "{}: {out}", converter.entry().name);
        assert!(
            !out.trim().is_empty(),
            "{} wrote no text",
            converter.entry().name
        );
    }
}

/// A font given for the body sets every character it has, subset and
/// embedded with widths and a ToUnicode map: Greek and Cyrillic read back
/// as written, and the file carries far less than the whole font.
#[test]
fn a_given_font_is_subset_and_embedded() {
    let font = fixture("tests/fixtures/fonts/DroidSans.ttf");
    let options = ConvertOptions {
        font: Some(std::sync::Arc::new(font.clone())),
        ..ConvertOptions::default()
    };
    let text = "# Καλημέρα\n\nПривет, мир. Plain Latin too.\n";
    let pdf = convert_with(&MARKDOWN_TO_PDF, text.as_bytes(), options);
    let raw = String::from_utf8_lossy(&pdf);
    assert!(raw.contains("/Subtype /CIDFontType2"));
    assert!(raw.contains("/FontFile2"));
    assert!(raw.contains("+DroidSans"));
    assert!(
        pdf.len() < font.len() / 4,
        "{} bytes for a {}-byte font",
        pdf.len(),
        font.len()
    );
    let mut out = Vec::new();
    write_pdf_text(&pdf, None, &mut out).expect("reads");
    assert_eq!(
        words(&String::from_utf8(out).unwrap()),
        words("Καλημέρα Привет, мир. Plain Latin too.")
    );
}

/// A CID-keyed CFF font (as every CJK font is: Noto Sans CJK here) given
/// for the body is subset and embedded as a CIDFontType0 with its CFF
/// program, and Japanese set in it reads back as written.
#[test]
fn a_cid_keyed_cff_font_is_subset_and_embedded() {
    let font = fixture("tests/fixtures/fonts/NotoSansCJKjp-Subset.otf");
    let options = ConvertOptions {
        font: Some(std::sync::Arc::new(font)),
        ..ConvertOptions::default()
    };
    let text = "日本語の文章です。ひらがな、カタカナ、漢字を含みます。\n";
    let pdf = convert_with(&MARKDOWN_TO_PDF, text.as_bytes(), options);
    let raw = String::from_utf8_lossy(&pdf);
    assert!(raw.contains("/Subtype /CIDFontType0 "));
    assert!(raw.contains("/Subtype /CIDFontType0C"));
    assert!(raw.contains("/FontFile3"));
    assert!(raw.contains("+NotoSansCJKJP"));
    let mut out = Vec::new();
    write_pdf_text(&pdf, None, &mut out).expect("reads");
    let read: String = String::from_utf8(out)
        .unwrap()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    assert_eq!(
        read,
        "日本語の文章です。ひらがな、カタカナ、漢字を含みます。"
    );
}

/// Fonts a caller supplies (the WebAssembly module's `addFont`, where
/// nothing is installed) set the characters the standard fonts lack, the
/// first that has each: Cyrillic from one, Japanese from another, Latin
/// still in Helvetica, and nothing is reported lost.
#[test]
fn supplied_fonts_set_the_scripts_they_cover() {
    let parse = |path: &str| {
        let data = std::sync::Arc::new(fixture(path));
        let font = sublime::io::font::Font::parse(data, 0).expect("parses");
        font.check_embeddable().expect("can be embedded");
        std::sync::Arc::new(font)
    };
    let fonts = vec![
        parse("tests/fixtures/fonts/DroidSans.ttf"),
        parse("tests/fixtures/fonts/NotoSansCJKjp-Subset.otf"),
    ];
    let text = "# Héllo Привет 日本語\n";
    let uncovered = sublime::io::pdf::compose::Uncovered::of(text, &fonts);
    assert_eq!(uncovered.count, 0, "{uncovered:?}");
    let options = ConvertOptions {
        fonts,
        ..ConvertOptions::default()
    };
    let mut input = std::io::Cursor::new(text.as_bytes().to_vec());
    let mut pdf = Vec::new();
    let mut sink = sublime::event::CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    MARKDOWN_TO_PDF
        .convert(Input::Stream(&mut input), &mut pdf, &mut context)
        .expect("converts");
    assert_eq!(sink.report().losses, []);
    let raw = String::from_utf8_lossy(&pdf);
    assert!(raw.contains("+DroidSans"));
    assert!(raw.contains("+NotoSansCJKJP"));
    assert!(raw.contains("/BaseFont /Helvetica-Bold"));
    let mut out = Vec::new();
    write_pdf_text(&pdf, None, &mut out).expect("reads");
    assert_eq!(
        String::from_utf8(out).unwrap().trim(),
        "Héllo Привет 日本語"
    );
}

/// A character no font has is reported with its count, its script, and
/// the character itself, never only set as `?`.
#[test]
fn characters_without_a_font_are_reported_by_script() {
    // U+0378 is unassigned (in the Greek block): no font on any machine has it.
    let mut input = std::io::Cursor::new("A mark \u{378}\u{378}.\n".as_bytes().to_vec());
    let mut pdf = Vec::new();
    let options = ConvertOptions::default();
    let mut sink = sublime::event::CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    MARKDOWN_TO_PDF
        .convert(Input::Stream(&mut input), &mut pdf, &mut context)
        .expect("converts");
    let losses = sink.report().losses;
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert_eq!(
        losses[0].description,
        "2 characters no installed font covers set as ?: Greek 2 (\u{378})"
    );
}

/// A font that cannot be embedded says so when it is checked, before any
/// document is set in it.
#[test]
fn a_font_that_cannot_be_embedded_is_refused_when_checked() {
    let whole = fixture("tests/fixtures/fonts/DroidSans.ttf");
    let parse =
        |bytes: &[u8]| sublime::io::font::Font::parse(std::sync::Arc::new(bytes.to_vec()), 0);
    assert!(parse(b"not a font").is_err());
    assert!(parse(&whole[..4000]).is_err());
    // The tables are all listed but the outlines are cut off.
    let cut = parse(&whole[..whole.len() / 2]);
    assert!(cut.and_then(|font| font.check_embeddable()).is_err());
}

/// A Pages document's pictures are set on the page at the size the
/// document shows each (one shown at twice the size takes twice the
/// room); a Markdown image by path, from the input's folder, and by a
/// `data:` URI too, a JPEG embedded unchanged; one that is not found keeps
/// its alt text.
#[test]
fn images_are_set_on_the_page() {
    let pdf = convert(&PAGES_TO_PDF, &fixture("tests/fixtures/pages/images.pages"));
    let raw = String::from_utf8_lossy(&pdf);
    assert_eq!(raw.matches("/Subtype /Image").count(), 3);
    // The page names all three (its content is compressed).
    assert!(raw.contains("/XObject << /I1 3 0 R /I2 5 0 R /I3 7 0 R >>"));

    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut png = Vec::new();
    sublime::io::base64::encode_into(&fixture("tests/fixtures/png/basn6a08.png"), &mut png);
    let markdown = format!(
        "# Pictures\n\n![a photo](jpeg/edges-100x75-prog-q75-420.jpg)\n\n![inline](data:image/png;base64,{})\n\n![gone](no-such.png)\n",
        String::from_utf8(png).unwrap()
    );
    let options = ConvertOptions {
        base: Some(folder),
        ..ConvertOptions::default()
    };
    let pdf = convert_with(&MARKDOWN_TO_PDF, markdown.as_bytes(), options);
    let raw = String::from_utf8_lossy(&pdf);
    assert!(raw.contains("/Filter /DCTDecode"));
    assert!(raw.contains("/SMask"));
    assert!(raw.contains("/I2 ") && !raw.contains("/I3 "));
    let mut text = Vec::new();
    write_pdf_text(&pdf, None, &mut text).expect("reads back");
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("[gone]"), "{text}");
    assert!(!text.contains("[a photo]"), "{text}");
}

/// A GIF in a document is set as its first frame, whatever the document:
/// where the page is drawn at the picture's own resolution, it shows that
/// frame's pixels.
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
#[test]
fn a_gif_is_set_on_the_page_as_its_first_frame() {
    use sublime::converters::image::pair;
    use sublime::converters::markdown_to_docx::MarkdownToDocx;
    let gif = fixture("tests/fixtures/animation/keep.gif");
    let first = convert(pair("gif", "ppm"), &gif);
    let mut encoded = Vec::new();
    sublime::io::base64::encode_into(&gif, &mut encoded);
    let encoded = String::from_utf8(encoded).unwrap();
    let markdown = format!("![moving](data:image/gif;base64,{encoded})\n");
    let html = format!("<p><img src=\"data:image/gif;base64,{encoded}\" alt=\"moving\"></p>");
    let docx = convert(&MarkdownToDocx, markdown.as_bytes());
    for (name, pdf) in [
        ("markdown", convert(&MARKDOWN_TO_PDF, markdown.as_bytes())),
        ("html", convert(&HTML_TO_PDF, html.as_bytes())),
        ("docx", convert(&DOCX_TO_PDF, &docx)),
    ] {
        let raw = String::from_utf8_lossy(&pdf);
        assert_eq!(raw.matches("/Subtype /Image").count(), 1, "{name}");
        let options = ConvertOptions {
            dpi: Some(96.0),
            ..ConvertOptions::default()
        };
        let page = convert_with(pair("pdf", "ppm"), &pdf, options);
        assert!(shows(&page, &first), "{name}");
    }
}

/// Whether the picture `small` stands anywhere in `large`, pixel for
/// pixel; both binary PPMs as we write them.
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
fn shows(large: &[u8], small: &[u8]) -> bool {
    /// The bytes of a row, and the pixels.
    fn rows(ppm: &[u8]) -> (usize, &[u8]) {
        let mut fields = ppm.splitn(4, |byte| byte.is_ascii_whitespace());
        assert_eq!(fields.next(), Some(&b"P6"[..]));
        let width = std::str::from_utf8(fields.next().unwrap()).unwrap();
        let rest = fields.nth(1).unwrap();
        let pixels = rest.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        (width.parse::<usize>().unwrap() * 3, &rest[pixels..])
    }
    let (large_row, large) = rows(large);
    let (small_row, small) = rows(small);
    let height = small.len() / small_row;
    let holds = |at: usize| {
        at % large_row + small_row <= large_row
            && small.chunks(small_row).enumerate().all(|(row, pixels)| {
                large.get(at + row * large_row..at + row * large_row + small_row) == Some(pixels)
            })
    };
    height > 0 && (0..large.len()).step_by(3).any(holds)
}

/// Every line a PDF's pages hold starts inside the one-inch margins of a
/// Letter page; its text, read back, without whitespace.
fn inside_margins(pdf: &[u8]) -> String {
    let mut text = String::new();
    sublime::io::pdf::text::for_each_page(pdf, None, &mut |_, blocks| {
        for line in blocks.iter().flat_map(|block| &block.lines) {
            assert!(
                (71.9..540.0).contains(&line.x) && line.y >= 72.0 && line.y <= 720.0,
                "{line:?}"
            );
            text.extend(line.text.chars().filter(|char| !char.is_whitespace()));
        }
        Ok(())
    })
    .expect("pages");
    text
}

/// A table row taller than a page breaks between lines across pages; a
/// table wider than the text area narrows its columns and breaks words
/// by characters; one with too many columns for that is set as lines of
/// text. No text is lost off the page.
#[test]
fn tables_stay_on_the_page() {
    let words: Vec<String> = (0..1500).map(|index| format!("word{index}")).collect();
    let tall = format!("| a | b |\n|---|---|\n| x | {} |\n", words.join(" "));
    let pdf = convert(&MARKDOWN_TO_PDF, tall.as_bytes());
    let text = inside_margins(&pdf);
    assert!(text.ends_with(&words[1300..].concat()), "{text}");
    let mut notes = Vec::new();
    assert!(write_pdf_text(&pdf, None, &mut notes).expect("reads").pages >= 4);

    let header: Vec<String> = (0..14).map(|index| format!("Column{index}")).collect();
    let row: Vec<String> = (0..14).map(|index| format!("v{index}.longish")).collect();
    let wide = format!(
        "| {} |\n|{}\n| {} |\n\n| a | b |\n|---|---|\n| {} | LASTCELL |\n",
        header.join(" | "),
        "---|".repeat(14),
        row.join(" | "),
        "W".repeat(120)
    );
    let text = inside_margins(&convert(&MARKDOWN_TO_PDF, wide.as_bytes()));
    let sorted = |text: &str| {
        let mut chars: Vec<char> = text.chars().collect();
        chars.sort_unstable();
        chars
    };
    let cells = format!(
        "{}{}ab{}LASTCELL",
        header.concat(),
        row.concat(),
        "W".repeat(120)
    );
    assert_eq!(sorted(&text), sorted(&cells), "{text}");
    assert!(text.ends_with("LASTCELL"), "{text}");
    let many: Vec<String> = (0..40).map(|index| format!("c{index}")).collect();
    let many = format!(
        "| {} |\n|{}\n| {} |\n",
        many.join(" | "),
        "---|".repeat(40),
        many.join(" | ")
    );
    let text = inside_margins(&convert(&MARKDOWN_TO_PDF, many.as_bytes()));
    assert_eq!(text.matches("c39").count(), 2, "{text}");
}
