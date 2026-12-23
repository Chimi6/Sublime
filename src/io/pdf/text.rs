//! A page's glyphs as text: lines of glyphs sharing a baseline, words
//! where a gap is wider than a space would be, and blocks of lines split
//! where the line spacing jumps or the size changes. Reading order is the
//! order the page draws its text in, which is reading order for the
//! producers that matter (word processors, LaTeX, browsers); a page that
//! draws its text out of order reads out of order.
//!
//! Japanese written top to bottom reads as columns: a vertical font's
//! glyphs, or Japanese characters set one under another in one column
//! (as the Mac's text system places them), make one line per column, and
//! columns side by side one block, in the order they are drawn (right to
//! left, as they are read).

use std::io::Write;

use crate::document::left_out::{Item, LeftOut};
use crate::io::pdf::PdfError;
use crate::io::pdf::content::{Glyph, Interpreter, PageText};
use crate::io::pdf::document::Document;
use crate::io::pdf::font::FontCache;
use crate::io::pdf::object::{Dictionary, Object};
use crate::io::pdf::reader::page_content;

/// A line of text and how it was set.
#[derive(Debug, Clone)]
pub struct Line {
    pub text: String,
    /// The largest glyph size on the line, in points.
    pub size: f64,
    /// A column of vertical text: `x` is the column, `y` its top.
    pub vertical: bool,
    /// Every glyph on the line is bold.
    pub bold: bool,
    pub x: f64,
    pub y: f64,
}

/// Lines that belong together: a paragraph, a heading, a list item.
#[derive(Debug, Clone, Default)]
pub struct Block {
    pub lines: Vec<Line>,
}

/// What reading the text left out.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TextNotes {
    pub pages: usize,
    /// Pages whose content drew no text (scans, drawings).
    pub pages_without_text: usize,
    /// Pages with no content at all: nothing was there to read.
    pub blank_pages: usize,
    /// Glyphs set along a slant or vertically, read in drawing order.
    pub rotated_glyphs: usize,
    /// Pictures, comments and filled-in form fields.
    pub left_out: LeftOut,
}

/// A gap wider than this share of the font size is a word break.
const WORD_GAP: f64 = 0.15;
/// A baseline within this share of the size is the same line.
const SAME_LINE: f64 = 0.5;
/// A line more than this many sizes below the last starts a new block.
const BLOCK_GAP: f64 = 1.6;

/// Groups a page's glyphs into blocks of lines.
pub fn blocks(page: &PageText) -> Vec<Block> {
    let mut lines: Vec<(Line, bool)> = Vec::new();
    let mut last: Option<&Glyph> = None;
    // How far right the open line reaches: a combining mark set back
    // over its letter ends short of it, and the gap to the next letter
    // is measured from the letter, not the mark.
    let mut reach = f64::NEG_INFINITY;
    for glyph in &page.glyphs {
        let text = &page.text[glyph.text.clone()];
        let down = last.is_some_and(|previous| {
            let open_vertical = lines.last().is_some_and(|(line, _)| line.vertical);
            let open_single = lines
                .last()
                .is_some_and(|(line, _)| line.text.chars().nth(1).is_none());
            column_follows(previous, glyph, &page.text[previous.text.clone()], text)
                && (open_vertical || open_single)
        });
        if down {
            let (line, all_bold) = lines.last_mut().expect("a line is open");
            line.vertical = true;
            line.text.push_str(text);
            line.size = line.size.max(glyph.size);
            *all_bold &= glyph.bold;
            reach = glyph.end;
            last = Some(glyph);
            continue;
        }
        let continues = last.is_some_and(|previous| {
            let size = previous.size.max(glyph.size);
            !previous.vertical
                && !glyph.vertical
                && (previous.y - glyph.y).abs() < SAME_LINE * size
                && glyph.x > previous.x - SAME_LINE * size
        });
        if continues {
            let previous = last.expect("checked");
            let (line, all_bold) = lines.last_mut().expect("a line is open");
            let gap = glyph.x - previous.end.max(reach);
            let size = previous.size.max(glyph.size);
            let spaced = line.text.ends_with(' ') || text.starts_with(' ');
            if gap > WORD_GAP * size && !spaced {
                line.text.push(' ');
            }
            line.text.push_str(text);
            line.size = line.size.max(glyph.size);
            *all_bold &= glyph.bold;
            reach = reach.max(glyph.end);
        } else {
            reach = glyph.end;
            lines.push((
                Line {
                    text: text.to_string(),
                    size: glyph.size,
                    vertical: glyph.vertical,
                    bold: glyph.bold,
                    x: glyph.x,
                    y: glyph.y,
                },
                glyph.bold,
            ));
        }
        last = Some(glyph);
    }
    let mut kept: Vec<Line> = Vec::with_capacity(lines.len());
    for (mut line, all_bold) in lines {
        line.bold = all_bold;
        // A space glyph beside a gap wide enough to be one would read
        // as two spaces; runs of spaces collapse to one.
        let mut collapsed = String::with_capacity(line.text.len());
        for word in line.text.split(' ').filter(|word| !word.is_empty()) {
            if !collapsed.is_empty() {
                collapsed.push(' ');
            }
            collapsed.push_str(word);
        }
        line.text = collapsed;
        if !line.text.is_empty() {
            kept.push(line);
        }
    }
    let spacing = common_spacing(&kept);
    let mut blocks: Vec<Block> = Vec::new();
    for (index, line) in kept.iter().enumerate() {
        if index > 0 && (kept[index - 1].vertical || line.vertical) {
            // Columns side by side, the next to the left, at about the
            // same top.
            let before = &kept[index - 1];
            let size = before.size.max(line.size);
            let step = before.x - line.x;
            let similar =
                (before.size - line.size).abs() <= 0.15 * size && before.bold == line.bold;
            let beside = before.vertical
                && line.vertical
                && similar
                && step > 0.0
                && step < 2.5 * size
                && (before.y - line.y).abs() < 3.0 * size;
            if beside {
                blocks
                    .last_mut()
                    .expect("a block is open")
                    .lines
                    .push(line.clone());
            } else {
                blocks.push(Block {
                    lines: vec![line.clone()],
                });
            }
            continue;
        }
        let joins = index > 0 && {
            let above = &kept[index - 1];
            let drop = above.y - line.y;
            let size = above.size.max(line.size);
            let similar = (above.size - line.size).abs() <= 0.15 * size && above.bold == line.bold;
            // Close by the size, or at the page's usual line spacing: a
            // font whose glyph units are not the usual em (some rewritten
            // CID fonts) states a size that is not the size drawn.
            let close =
                drop < BLOCK_GAP * size || spacing.is_some_and(|usual| drop <= usual * 1.15);
            similar && drop > 0.0 && close
        };
        if joins {
            blocks
                .last_mut()
                .expect("a block is open")
                .lines
                .push(line.clone());
        } else {
            blocks.push(Block {
                lines: vec![line.clone()],
            });
        }
    }
    blocks
}

/// Whether `glyph` is the next one down the column `previous` stands in:
/// both from a vertical font, or both Japanese (or full width) and set one
/// under the other, about a size apart, in the same column.
fn column_follows(previous: &Glyph, glyph: &Glyph, previous_text: &str, text: &str) -> bool {
    let size = previous.size.max(glyph.size);
    let same_column = (previous.x - glyph.x).abs() < 0.3 * size;
    if previous.vertical && glyph.vertical {
        // The next glyph starts about where the last one ended.
        return same_column && glyph.y <= previous.y && (glyph.y - previous.end).abs() < 1.5 * size;
    }
    if previous.vertical != glyph.vertical {
        return false;
    }
    let drop = previous.y - glyph.y;
    same_column
        && drop > 0.6 * size
        && drop < 1.8 * size
        && is_cjk_text(previous_text)
        && is_cjk_text(text)
}

/// Text that is Japanese or full width: kana, ideographs, their
/// punctuation, and the full- and half-width forms.
fn is_cjk_text(text: &str) -> bool {
    let mut chars = text.chars().filter(|ch| !ch.is_whitespace()).peekable();
    chars.peek().is_some() && chars.all(is_cjk_char)
}

/// A Japanese or full-width character (one written without spaces
/// between words).
pub fn is_cjk_char(ch: char) -> bool {
    matches!(u32::from(ch),
        0x3000..=0x30FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE1F
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x20000..=0x3134F)
}

/// The page's line spacing: the smallest drop from one line to the next
/// (to half a point, among lines of one size) that happens at least
/// twice; `None` when none does. Not the most common drop: on a page of
/// one- and two-line paragraphs (lists, short paragraphs) that is the
/// space between paragraphs, and every paragraph would join.
fn common_spacing(lines: &[Line]) -> Option<f64> {
    let mut counts: Vec<(i64, usize)> = Vec::new();
    for pair in lines.windows(2) {
        let (above, line) = (&pair[0], &pair[1]);
        let drop = above.y - line.y;
        let size = above.size.max(line.size);
        if drop <= 0.0 || (above.size - line.size).abs() > 0.15 * size || drop > 4.0 * size {
            continue;
        }
        let key = (drop * 2.0).round() as i64;
        match counts.iter_mut().find(|entry| entry.0 == key) {
            Some(entry) => entry.1 += 1,
            None => counts.push((key, 1)),
        }
    }
    counts
        .iter()
        .filter(|entry| entry.1 >= 2)
        .map(|entry| entry.0)
        .min()
        .map(|key| key as f64 / 2.0)
}

/// What receives each page: its index and its blocks.
pub type PageHandler<'h> = dyn FnMut(usize, &[Block]) -> Result<(), PdfError> + 'h;

/// Runs every page (or the one asked for) and hands each page's blocks
/// to `each`, in order.
pub fn for_each_page(
    bytes: &[u8],
    page: Option<u32>,
    each: &mut PageHandler<'_>,
) -> Result<TextNotes, PdfError> {
    let document = Document::open(bytes)?;
    let pages = document.pages()?;
    let mut notes = TextNotes {
        pages: pages.len(),
        ..TextNotes::default()
    };
    let chosen: Vec<usize> = match page {
        None => (0..pages.len()).collect(),
        Some(number) if number >= 1 && (number as usize) <= pages.len() => {
            vec![number as usize - 1]
        }
        Some(number) => {
            return Err(PdfError(format!(
                "the PDF has {} pages; there is no page {number}",
                pages.len()
            )));
        }
    };
    let mut fonts = FontCache::default();
    for index in chosen {
        let page = &pages[index];
        let content = page_content(&document, &page.dictionary);
        if content.iter().all(u8::is_ascii_whitespace) {
            notes.blank_pages += 1;
        }
        let text = Interpreter::new(&document, &mut fonts).run(&content, page.resources.as_ref());
        notes.rotated_glyphs += text.glyphs.iter().filter(|glyph| !glyph.upright).count();
        notes.left_out.add_many(Item::Picture, text.pictures);
        count_annotations(&document, &page.dictionary, &mut notes.left_out);
        let page_blocks = blocks(&text);
        if page_blocks.is_empty() {
            notes.pages_without_text += 1;
        }
        each(index, &page_blocks)?;
    }
    Ok(notes)
}

/// Counts what a page holds over its content: comments with something
/// written in them, and form fields with something filled in.
fn count_annotations(document: &Document<'_>, page: &Dictionary, left_out: &mut LeftOut) {
    let Some(Object::Array(annotations)) = page
        .get(b"Annots")
        .and_then(|annotations| document.resolve(annotations).ok())
    else {
        return;
    };
    let is_filled = |value: Option<&Object>| {
        let value = value.and_then(|value| document.resolve(value).ok());
        match value {
            Some(Object::String(text)) => !text.is_empty(),
            Some(Object::Name(name)) => name != b"Off",
            _ => false,
        }
    };
    for annotation in &annotations {
        let Ok(annotation) = document.resolve(annotation) else {
            continue;
        };
        let Some(annotation) = annotation.as_dictionary() else {
            continue;
        };
        match annotation.get(b"Subtype").and_then(Object::as_name) {
            Some(b"Widget") => {
                // A field of several widgets keeps its value in their parent.
                let parent = annotation
                    .get(b"Parent")
                    .and_then(|parent| document.resolve(parent).ok());
                let above = parent.as_ref().and_then(Object::as_dictionary);
                if is_filled(annotation.get(b"V"))
                    || is_filled(above.and_then(|parent| parent.get(b"V")))
                {
                    left_out.add(Item::Field);
                }
            }
            Some(b"Link" | b"Popup") | None => {}
            Some(_) if is_filled(annotation.get(b"Contents")) => left_out.add(Item::Comment),
            Some(_) => {}
        }
    }
}

/// Whether `line` continues a word `before` broke with a hyphen: a
/// letter, then `-` at the end, and a lowercase letter to start `line`.
pub fn hyphen_break(before: &str, line: &str) -> bool {
    let Some(stem) = before.strip_suffix('-') else {
        return false;
    };
    stem.chars().last().is_some_and(char::is_alphabetic)
        && line.chars().next().is_some_and(char::is_lowercase)
}

/// Writes the text as pdftotext lays it out without `-layout`: a line
/// per line, a blank line after each block, a form feed after each page.
pub fn write_pdf_text(
    bytes: &[u8],
    page: Option<u32>,
    out: &mut dyn Write,
) -> Result<TextNotes, PdfError> {
    let io = |error: std::io::Error| PdfError(format!("writing the text: {error}"));
    for_each_page(bytes, page, &mut |_, blocks| {
        for block in blocks {
            let mut pending = String::new();
            for line in &block.lines {
                // A word hyphenated across a line end joins the next line,
                // as pdftotext joins it.
                if hyphen_break(&pending, &line.text) {
                    pending.pop();
                    pending.push_str(&line.text);
                    continue;
                }
                if !pending.is_empty() {
                    out.write_all(pending.as_bytes()).map_err(io)?;
                    out.write_all(b"\n").map_err(io)?;
                }
                pending.clone_from(&line.text);
            }
            out.write_all(pending.as_bytes()).map_err(io)?;
            out.write_all(b"\n\n").map_err(io)?;
        }
        out.write_all(b"\x0c").map_err(io)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of glyphs at 10 pt: (text, x, end, baseline).
    fn page(glyphs: &[(&str, f64, f64, f64)]) -> PageText {
        let mut page = PageText::default();
        for (text, x, end, y) in glyphs {
            let start = page.text.len();
            page.text.push_str(text);
            page.glyphs.push(Glyph {
                x: *x,
                end: *end,
                y: *y,
                size: 10.0,
                text: start..page.text.len(),
                bold: false,
                italic: false,
                upright: true,
                vertical: false,
            });
        }
        page
    }

    fn texts(blocks: &[Block]) -> Vec<Vec<&str>> {
        blocks
            .iter()
            .map(|block| block.lines.iter().map(|line| line.text.as_str()).collect())
            .collect()
    }

    /// A vowel sign set back over its consonant ends short of it; the next
    /// letter, at the consonant's end, is no word break (Quartz's Hindi).
    #[test]
    fn a_mark_set_back_opens_no_gap() {
        let blocks = blocks(&page(&[
            ("क", 0.0, 6.0, 700.0),
            ("ृ", 3.0, 3.0, 700.0),
            ("प", 6.0, 12.0, 700.0),
            ("या", 12.0, 20.0, 700.0),
            ("आप", 24.0, 36.0, 700.0),
        ]));
        assert_eq!(texts(&blocks), vec![vec!["कृपया आप"]]);
    }

    /// Paragraphs of one and two lines at 11 pt, 12.65 apart inside a
    /// paragraph and 19.85 between them (LibreOffice's 0.1 in spacing): the
    /// drop between paragraphs is the most common one, and still parts
    /// them.
    #[test]
    fn paragraph_spacing_parts_short_paragraphs() {
        let mut glyphs = Vec::new();
        let mut y = 700.0;
        for (index, lines) in [2, 1, 1, 1, 2, 1].into_iter().enumerate() {
            for line in 0..lines {
                let text = ["a", "b", "c", "d", "e", "f"][index];
                glyphs.push((text, 72.0 + f64::from(line), 80.0, y));
                y -= 12.65;
            }
            y -= 19.85 - 12.65;
        }
        let mut page = page(&glyphs);
        for glyph in &mut page.glyphs {
            glyph.size = 11.0;
        }
        let blocks = blocks(&page);
        assert_eq!(
            texts(&blocks),
            vec![
                vec!["a", "a"],
                vec!["b"],
                vec!["c"],
                vec!["d"],
                vec!["e", "e"],
                vec!["f"]
            ]
        );
    }
}
