//! The markup inside a cue: SubRip's tags (HTML's, by custom), WebVTT's
//! cue text, and SubStation Alpha's override blocks, read into runs and
//! the first two written from them. Tags need not nest: each opens or
//! closes one property, so the depth a file nests them to costs nothing.
//! Every scan goes forward once.

use super::{Loss, Lost, Run, Runs, Style};

/// The eight colours WebVTT names with classes of its own.
const VTT_COLOURS: [(&str, [u8; 3]); 8] = [
    ("white", [255, 255, 255]),
    ("lime", [0, 255, 0]),
    ("cyan", [0, 255, 255]),
    ("red", [255, 0, 0]),
    ("yellow", [255, 255, 0]),
    ("magenta", [255, 0, 255]),
    ("blue", [0, 0, 255]),
    ("black", [0, 0, 0]),
];

/// HTML's other basic colours, which SubRip files name too.
const HTML_COLOURS: [(&str, [u8; 3]); 10] = [
    ("green", [0, 128, 0]),
    ("aqua", [0, 255, 255]),
    ("fuchsia", [255, 0, 255]),
    ("gray", [128, 128, 128]),
    ("grey", [128, 128, 128]),
    ("silver", [192, 192, 192]),
    ("maroon", [128, 0, 0]),
    ("navy", [0, 0, 128]),
    ("orange", [255, 165, 0]),
    ("purple", [128, 0, 128]),
];

/// The most bytes of a SubRip tag or override block: past them a `<` or
/// a `{` is text.
const MOST_TAG: usize = 512;

/// Colours open inside one another that are told apart; past them the
/// innermost holds.
const MOST_COLOURS: usize = 64;

/// The tags open at a point of the text.
#[derive(Default)]
struct Open {
    bold: u32,
    italic: u32,
    underline: u32,
    colours: Vec<Option<[u8; 3]>>,
    /// Colours opened past `MOST_COLOURS`.
    past: u32,
}

impl Open {
    fn style(&self) -> Style {
        Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            underline: self.underline > 0,
            colour: self.colours.iter().rev().find_map(|colour| *colour),
        }
    }

    /// Opens or closes `tag` where it is `b`, `i` or `u`.
    fn turn(&mut self, tag: &str, closes: bool) -> bool {
        let count = match tag {
            "b" => &mut self.bold,
            "i" => &mut self.italic,
            "u" => &mut self.underline,
            _ => return false,
        };
        *count = if closes {
            count.saturating_sub(1)
        } else {
            count.saturating_add(1)
        };
        true
    }

    fn open_colour(&mut self, colour: Option<[u8; 3]>) {
        if self.colours.len() < MOST_COLOURS {
            self.colours.push(colour);
        } else {
            self.past = self.past.saturating_add(1);
        }
    }

    fn close_colour(&mut self) {
        if self.past > 0 {
            self.past -= 1;
        } else {
            self.colours.pop();
        }
    }
}

fn hex_colour(text: &str) -> Option<[u8; 3]> {
    if text.len() != 6 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(text, 16).ok()?;
    let [_, red, green, blue] = value.to_be_bytes();
    Some([red, green, blue])
}

fn named_colour(name: &str) -> Option<[u8; 3]> {
    VTT_COLOURS
        .iter()
        .chain(&HTML_COLOURS)
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, colour)| *colour)
}

/// The colour a `<font ...>` tag's attributes state, and whether they
/// state anything else.
fn font_attributes(text: &str) -> (Option<[u8; 3]>, bool) {
    let mut colour = None;
    let mut more = false;
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let Some((name, value)) = rest.split_once('=') else {
            break;
        };
        let value = value.trim_start();
        let quote = value
            .chars()
            .next()
            .filter(|first| matches!(first, '"' | '\''));
        let (value, after) = match quote {
            Some(quote) => value[1..].split_once(quote).unwrap_or((&value[1..], "")),
            None => value.split_once(' ').unwrap_or((value, "")),
        };
        if name.trim().eq_ignore_ascii_case("color") {
            let value = value.trim();
            let found = hex_colour(value.trim_start_matches('#')).or_else(|| named_colour(value));
            more |= found.is_none();
            colour = colour.or(found);
        } else {
            more = true;
        }
        rest = after.trim_start();
    }
    (colour, more)
}

/// Where `close` is in the first `most` bytes of `text`.
fn near(text: &str, close: u8, most: usize) -> Option<usize> {
    text.as_bytes()
        .iter()
        .take(most)
        .position(|byte| *byte == close)
}

/// A SubRip cue's text. Tags it has no meaning for are text; position
/// and effect blocks (`{\an8}`), which many players take from
/// SubStation Alpha, are left out.
pub fn srt_runs(text: &str, lost: &mut Lost) -> Vec<Run> {
    let mut runs = Runs::default();
    let mut open = Open::default();
    let mut rest = text;
    while let Some(at) = rest.find(['<', '{']) {
        runs.push(&rest[..at], open.style());
        rest = &rest[at..];
        let taken = if rest.starts_with('<') {
            srt_tag(rest, &mut open, lost)
        } else if rest.starts_with("{\\") {
            near(rest, b'}', MOST_TAG).map(|end| {
                let block = &rest[..end];
                let places =
                    block.contains("\\a") || block.contains("\\pos") || block.contains("\\move");
                lost.mark(if places {
                    Loss::Placement
                } else {
                    Loss::Styling
                });
                end + 1
            })
        } else {
            None
        };
        match taken {
            Some(length) => rest = &rest[length..],
            None => {
                runs.push(&rest[..1], open.style());
                rest = &rest[1..];
                rest = rest.strip_prefix(GUARD).unwrap_or(rest);
            }
        }
    }
    runs.push(rest, open.style());
    runs.finish()
}

/// Reads the tag `text` starts with, if it is one: its length.
fn srt_tag(text: &str, open: &mut Open, lost: &mut Lost) -> Option<usize> {
    let end = near(text, b'>', MOST_TAG)?;
    let inside = &text[1..end];
    if inside.starts_with(|first: char| first.is_ascii_whitespace()) {
        return None;
    }
    let (closes, inside) = match inside.strip_prefix('/') {
        Some(inside) => (true, inside.trim_start()),
        None => (false, inside),
    };
    let (name, attributes) = inside
        .split_once(|letter: char| letter.is_ascii_whitespace())
        .unwrap_or((inside, ""));
    let name = name.to_ascii_lowercase();
    if open.turn(&name, closes) {
        return Some(end + 1);
    }
    match name.as_str() {
        "font" if closes => open.close_colour(),
        "font" => {
            let (colour, more) = font_attributes(attributes);
            if more {
                lost.mark(Loss::Styling);
            }
            open.open_colour(colour);
        }
        "s" | "strike" => lost.mark(Loss::Styling),
        _ => return None,
    }
    Some(end + 1)
}

/// What keeps a `<` or a `{` of the text from starting a tag in SubRip,
/// which has no way to write either: a character that shows nothing
/// (U+2060, word joiner). Players drop what looks like a tag, known or
/// not; read back here, it is taken out again.
const GUARD: char = '\u{2060}';

/// Adds `text` to `out`, guarded where it reads as a tag; whether it did.
fn guarded(text: &str, out: &mut String) -> bool {
    let mut any = false;
    let mut rest = text;
    while let Some(at) = rest.find(['<', '{']) {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        out.push_str(&from[..1]);
        let next = from.as_bytes().get(1);
        let reads = match (from.as_bytes()[0], next) {
            (b'<', Some(next)) if next.is_ascii_alphabetic() || *next == b'/' => {
                near(from, b'>', MOST_TAG).is_some()
            }
            (b'{', Some(b'\\')) => near(from, b'}', MOST_TAG).is_some(),
            _ => false,
        };
        if reads {
            out.push(GUARD);
            any = true;
        }
        rest = &from[1..];
    }
    out.push_str(rest);
    any
}

/// Runs as SubRip text. An empty line, which would end the cue, holds a
/// no-break space.
pub fn srt_text(runs: &[Run], lost: &mut Lost) -> String {
    let mut out = String::new();
    for run in runs {
        let style = run.style;
        for (on, tag) in tags(style) {
            if on {
                out.push_str(&format!("<{tag}>"));
            }
        }
        if let Some([red, green, blue]) = style.colour {
            out.push_str(&format!("<font color=\"#{red:02x}{green:02x}{blue:02x}\">"));
        }
        if guarded(&run.text, &mut out) {
            lost.mark(Loss::Ambiguous);
        }
        if style.colour.is_some() {
            out.push_str("</font>");
        }
        for (on, tag) in tags(style).into_iter().rev() {
            if on {
                out.push_str(&format!("</{tag}>"));
            }
        }
    }
    without_empty_lines(out, "\u{a0}")
}

fn tags(style: Style) -> [(bool, &'static str); 3] {
    [
        (style.bold, "b"),
        (style.italic, "i"),
        (style.underline, "u"),
    ]
}

/// `text` with `filler` on its empty lines.
fn without_empty_lines(text: String, filler: &str) -> String {
    if !text.contains("\n\n") && !text.starts_with('\n') && !text.ends_with('\n') {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(if line.is_empty() { filler } else { line });
    }
    out
}

/// The character an entity (between its `&` and `;`) names.
fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "lrm" => '\u{200e}',
        "rlm" => '\u{200f}',
        _ => {
            let digits = name.strip_prefix('#')?;
            let code = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => digits.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// A WebVTT cue's text (or, from SubRip or MP4 by way of `vtt_text`,
/// ours): the tags `b`, `i`, `u`, and `c` with a class that names a
/// colour; the others only for the text in them.
pub fn vtt_runs(text: &str, lost: &mut Lost) -> Vec<Run> {
    let mut runs = Runs::default();
    let mut open = Open::default();
    let mut rest = text;
    while let Some(at) = rest.find(['<', '&']) {
        runs.push(&rest[..at], open.style());
        rest = &rest[at..];
        if rest.starts_with('&') {
            let found = near(rest, b';', 12).and_then(|end| Some((entity(&rest[1..end])?, end)));
            match found {
                Some((letter, end)) => {
                    let mut buffer = [0u8; 4];
                    runs.push(letter.encode_utf8(&mut buffer), open.style());
                    rest = &rest[end + 1..];
                }
                None => {
                    runs.push("&", open.style());
                    rest = &rest[1..];
                }
            }
            continue;
        }
        // A tag never closed runs to the end of the cue, as the
        // specification reads it.
        let (tag, after) = rest[1..].split_once('>').unwrap_or((&rest[1..], ""));
        vtt_tag(tag, &mut open, lost);
        rest = after;
    }
    runs.push(rest, open.style());
    runs.finish()
}

fn vtt_tag(tag: &str, open: &mut Open, lost: &mut Lost) {
    let (closes, tag) = match tag.strip_prefix('/') {
        Some(tag) => (true, tag),
        None => (false, tag),
    };
    if tag.starts_with(|first: char| first.is_ascii_digit()) {
        lost.mark(Loss::Timing);
        return;
    }
    let (names, annotation) = tag
        .split_once(|letter: char| letter.is_ascii_whitespace())
        .unwrap_or((tag, ""));
    let mut classes = names.split('.');
    let name = classes.next().unwrap_or("");
    if closes {
        if name == "c" {
            open.close_colour();
        } else {
            open.turn(name, true);
        }
        return;
    }
    let mut colour = None;
    for class in classes.filter(|class| !class.is_empty()) {
        let found = class
            .strip_prefix("color")
            .and_then(hex_colour)
            .or_else(|| {
                let known = VTT_COLOURS.iter().find(|(known, _)| *known == class);
                known.map(|(_, colour)| *colour)
            });
        // A class on another tag than `c` colours no text here.
        if found.is_none() || name != "c" {
            lost.mark(Loss::Styling);
        }
        colour = colour.or(found);
    }
    match name {
        "c" => open.open_colour(colour),
        "v" if !annotation.trim().is_empty() => lost.mark(Loss::Voices),
        "ruby" | "rt" => lost.mark(Loss::Styling),
        _ => {
            open.turn(name, false);
        }
    }
}

/// Runs as WebVTT cue text. An empty line, which would end the cue in a
/// file, holds a no-break space.
pub fn vtt_text(runs: &[Run], lost: &mut Lost) -> String {
    let mut out = String::new();
    for run in runs {
        let style = run.style;
        for (on, tag) in tags(style) {
            if on {
                out.push_str(&format!("<{tag}>"));
            }
        }
        if let Some(colour) = style.colour {
            let named = VTT_COLOURS.iter().find(|(_, known)| *known == colour);
            match named {
                Some((name, _)) => out.push_str(&format!("<c.{name}>")),
                None => {
                    let [red, green, blue] = colour;
                    lost.mark(Loss::Colour);
                    out.push_str(&format!("<c.color{red:02X}{green:02X}{blue:02X}>"));
                }
            }
        }
        for letter in run.text.chars() {
            match letter {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                other => out.push(other),
            }
        }
        if style.colour.is_some() {
            out.push_str("</c>");
        }
        for (on, tag) in tags(style).into_iter().rev() {
            if on {
                out.push_str(&format!("</{tag}>"));
            }
        }
    }
    without_empty_lines(out, "&nbsp;")
}

/// The text of a SubStation Alpha event: its override blocks left out,
/// what is drawn (`\p1`) with them.
pub fn ass_runs(text: &str, lost: &mut Lost) -> Vec<Run> {
    let mut plain = String::with_capacity(text.len());
    let mut drawing = false;
    let mut rest = text;
    loop {
        let (before, block) = match rest.find('{') {
            Some(at) => match rest[at..].split_once('}') {
                Some((block, after)) => {
                    let before = &rest[..at];
                    rest = after;
                    (before, Some(&block[1..]))
                }
                None => (std::mem::take(&mut rest), None),
            },
            None => (std::mem::take(&mut rest), None),
        };
        if !drawing {
            ass_plain(before, &mut plain);
        }
        let Some(block) = block else {
            break;
        };
        for tag in block.split('\\').skip(1) {
            let places = ["an", "pos", "move", "a"].iter().any(|name| {
                let value = tag.strip_prefix(name);
                value.is_some_and(|value| {
                    value.starts_with(|first: char| !first.is_ascii_alphabetic())
                })
            });
            lost.mark(if tag.starts_with(['k', 'K']) {
                Loss::Timing
            } else if places {
                Loss::Placement
            } else {
                Loss::Styling
            });
            if let Some(scale) = tag.strip_prefix('p')
                && scale.starts_with(|first: char| first.is_ascii_digit())
            {
                drawing = !scale.starts_with('0');
            }
        }
    }
    let mut runs = Runs::default();
    runs.push(&plain, Style::default());
    runs.finish()
}

/// Text between override blocks, its escapes read.
fn ass_plain(text: &str, out: &mut String) {
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        let escaped = match (letter, letters.peek()) {
            ('\\', Some('N' | 'n')) => Some('\n'),
            ('\\', Some('h')) => Some('\u{a0}'),
            _ => None,
        };
        match escaped {
            Some(meant) => {
                letters.next();
                out.push(meant);
            }
            None => out.push(letter),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn through_vtt(text: &str) -> (String, Lost) {
        let mut lost = Lost::default();
        let runs = srt_runs(text, &mut lost);
        (vtt_text(&runs, &mut lost), lost)
    }

    #[test]
    fn subrip_becomes_webvtt() {
        for (srt, vtt) in [
            ("plain", "plain"),
            ("<i>a</i> b", "<i>a</i> b"),
            ("<B><I>a</I></B>", "<b><i>a</i></b>"),
            ("a < b & c > d", "a &lt; b &amp; c &gt; d"),
            ("<font color=\"#ffff00\">y</font>", "<c.yellow>y</c>"),
            ("<font color=red>r</font>", "<c.red>r</c>"),
            ("<font color='#123456'>x</font>", "<c.color123456>x</c>"),
            ("a\r\nb\rc", "a\nb\nc"),
            ("a\n\nb\n", "a\n&nbsp;\nb"),
            ("<unknown>", "&lt;unknown&gt;"),
            ("<i>never closed", "<i>never closed</i>"),
            ("", ""),
        ] {
            assert_eq!(through_vtt(srt).0, vtt, "{srt}");
        }
        assert_eq!(through_vtt("{\\an8}top").1.count(Loss::Placement), 1);
        assert_eq!(
            through_vtt("<font size=9>x</font>").1.count(Loss::Styling),
            1
        );
        assert_eq!(
            through_vtt("<font color=\"#123456\">x</font>")
                .1
                .count(Loss::Colour),
            1
        );
    }

    #[test]
    fn webvtt_becomes_subrip() {
        for (vtt, srt) in [
            ("<b>a</b>&amp;&lt;x&gt; &lt; 3", "<b>a</b>&<\u{2060}x> < 3"),
            ("<v Ann>Hi</v>", "Hi"),
            (
                "<c.yellow.bg_blue>y</c>",
                "<font color=\"#ffff00\">y</font>",
            ),
            ("a<00:00:01.000>b", "ab"),
            ("&nbsp;&#65;&#x42;&bogus;", "\u{a0}AB&bogus;"),
            ("a <unclosed", "a "),
        ] {
            let mut lost = Lost::default();
            let runs = vtt_runs(vtt, &mut lost);
            assert_eq!(srt_text(&runs, &mut lost), srt, "{vtt}");
        }
        let mut lost = Lost::default();
        let runs = vtt_runs("&lt;b&gt;{\\an8}", &mut lost);
        assert_eq!(srt_runs(&srt_text(&runs, &mut lost), &mut lost), runs);
        assert_eq!(lost.count(Loss::Ambiguous), 1);
    }

    #[test]
    fn substation_alpha_gives_its_text() {
        let mut lost = Lost::default();
        let runs = ass_runs(
            "{\\an8\\fs20}One\\NTwo{\\p1}m 0 0 l 9 9{\\p0}\\h!",
            &mut lost,
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "One\nTwo\u{a0}!");
        assert_eq!(lost.count(Loss::Placement), 1);
        assert_eq!(lost.count(Loss::Styling), 1);
    }

    #[test]
    fn hostile_markup_is_read_in_one_pass() {
        // Quadratic scans over these would run for minutes.
        let mut lost = Lost::default();
        for piece in [
            "<",
            "{\\",
            "&",
            "<i>",
            "<c>",
            "<font color=red>",
            "</c>",
            "{",
        ] {
            let text = piece.repeat((1 << 18) / piece.len());
            srt_runs(&text, &mut lost);
            vtt_runs(&text, &mut lost);
            ass_runs(&text, &mut lost);
        }
    }
}
