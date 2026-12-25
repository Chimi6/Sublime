//! SubStation Alpha (`.ass`, `.ssa`): the styles a script states at its
//! start, and the text of its events with the override blocks in it.
//!
//! What a line looks like is its own style's, then what its override
//! tags turn on and off, read as libass reads them (mpv, VLC and ffmpeg
//! show scripts with it). Of both, what a `Style` holds is kept. White is
//! what players draw subtitles in, and so no colour here.
//! Every scan goes forward once.

use super::{Loss, Lost, Run, Runs, Style};
use crate::map::HashMap;

/// The most styles of a script that are held, and the most bytes of the
/// name of one.
const MOST_STYLES: usize = 4096;
const MOST_NAME: usize = 256;

/// The most fields of a line that are looked at: a style has 23.
const MOST_FIELDS: usize = 64;

/// The font weight from which a line is bold (`\b600`): CSS's semi-bold.
const BOLD_WEIGHT: u32 = 600;

/// Where the fields of a style that matter here stand in its line.
struct Places {
    name: usize,
    colour: Option<usize>,
    bold: Option<usize>,
    italic: Option<usize>,
    /// The older format (`.ssa`) has none.
    underline: Option<usize>,
}

/// The styles of a script.
pub struct Styles {
    places: Places,
    named: HashMap<String, Style>,
    /// Whether there were styles that are not held.
    left_out: bool,
}

impl Default for Styles {
    fn default() -> Styles {
        Styles {
            places: Places {
                name: 0,
                colour: Some(3),
                bold: Some(7),
                italic: Some(8),
                underline: None,
            },
            named: HashMap::default(),
            left_out: false,
        }
    }
}

/// The place of the field `wanted` in a `Format` line's names.
pub(super) fn place(names: &[&str], wanted: &str) -> Option<usize> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(wanted))
}

/// The names of a `Format` line's fields.
pub(super) fn field_names(format: &str) -> Vec<&str> {
    format.split(',').take(MOST_FIELDS).map(str::trim).collect()
}

/// A style's name as it is looked up: players pass over stars before it,
/// and take `default` in any case.
fn tidy_name(name: &str) -> &str {
    let name = name.trim().trim_start_matches('*');
    if name.is_empty() || name.eq_ignore_ascii_case("Default") {
        return "Default";
    }
    name
}

/// A colour from its number, whose bytes are alpha, blue, green, red.
fn colour(number: u32) -> Option<[u8; 3]> {
    let [red, green, blue, _] = number.to_le_bytes();
    let colour = [red, green, blue];
    (colour != [255; 3]).then_some(colour)
}

/// The number the hexadecimal digits at the start of `text` make, its
/// `&H` passed over.
fn hexadecimal(text: &str) -> u32 {
    text.trim_start_matches(['&', 'H', 'h'])
        .chars()
        .map_while(|digit| digit.to_digit(16))
        .fold(0, |number, digit| number << 4 | digit)
}

/// A style's colour: `&H00FFFFFF`, or a decimal number in older scripts,
/// which may be negative.
fn stated_colour(field: &str) -> Option<[u8; 3]> {
    if field.starts_with(['&', 'H', 'h']) {
        return colour(hexadecimal(field));
    }
    let number: i64 = field.parse().ok()?;
    colour(number as u32)
}

impl Styles {
    /// The styles stated in the start of a script, as a Matroska track
    /// keeps it.
    pub fn read(head: &str) -> Styles {
        let mut styles = Styles::default();
        for line in head.split(['\n', '\r']) {
            styles.line(line.trim_start());
        }
        styles
    }

    /// Takes a line of a script; whether it stated a style.
    pub fn line(&mut self, line: &str) -> bool {
        if let Some(format) = line.strip_prefix("Format:") {
            let names = field_names(format);
            // The events have a `Format` line too, with times.
            if let Some(name) = place(&names, "Name")
                && place(&names, "Start").is_none()
            {
                self.places = Places {
                    name,
                    colour: place(&names, "PrimaryColour"),
                    bold: place(&names, "Bold"),
                    italic: place(&names, "Italic"),
                    underline: place(&names, "Underline"),
                };
            }
            return false;
        }
        let Some(values) = line.strip_prefix("Style:") else {
            return false;
        };
        let values: Vec<&str> = values.split(',').take(MOST_FIELDS).map(str::trim).collect();
        let field = |at: Option<usize>| at.and_then(|at| values.get(at)).copied().unwrap_or("");
        let is_on = |at: Option<usize>| field(at).parse::<i64>().is_ok_and(|value| value != 0);
        let style = Style {
            bold: is_on(self.places.bold),
            italic: is_on(self.places.italic),
            underline: is_on(self.places.underline),
            colour: stated_colour(field(self.places.colour)),
        };
        let name = tidy_name(field(Some(self.places.name)));
        let known = self.named.contains_key(name);
        if name.len() > MOST_NAME || (!known && self.named.len() >= MOST_STYLES) {
            self.left_out = true;
        } else {
            // Of two styles of one name the last holds.
            self.named.insert(name.to_string(), style);
        }
        true
    }

    fn find(&self, name: &str) -> Option<Style> {
        self.named.get(tidy_name(name)).copied()
    }

    /// Whether a style of this name was read.
    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// The style of an event that names `name`: players show one that is
    /// not there as `Default`.
    fn of_event(&self, name: &str, lost: &mut Lost) -> Style {
        if let Some(style) = self.find(name) {
            return style;
        }
        if self.left_out {
            lost.mark(Loss::Styling);
        }
        self.find("Default").unwrap_or_default()
    }
}

/// How the text looks at a point of an event.
struct Look<'s> {
    styles: &'s Styles,
    /// The line's own style, which `\r` goes back to.
    own: Style,
    /// The style in force: the line's, or the one `\r` named.
    base: Style,
    now: Style,
    /// The text is a drawing's strokes (`\p1`).
    drawing: bool,
}

/// What follows the name of a tag, out of its parentheses if it is in
/// any; `None` for another tag whose name only starts the same (`\bord`).
fn value<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    let rest = tag.strip_prefix(name)?;
    let rest = rest
        .trim_matches(|letter: char| matches!(letter, '(' | ')') || letter.is_ascii_whitespace());
    let longer = rest.starts_with(|first: char| first.is_ascii_alphabetic());
    (!longer).then_some(rest)
}

/// The whole number at the start of a tag's value.
fn number(text: &str) -> Option<u32> {
    let digits = text.bytes().take_while(u8::is_ascii_digit);
    let add = |number: u32, digit: u8| {
        number
            .saturating_mul(10)
            .saturating_add(u32::from(digit - b'0'))
    };
    text.starts_with(|first: char| first.is_ascii_digit())
        .then(|| digits.fold(0, add))
}

/// The length of the tag `text` starts with: to the next backslash that
/// is in no parentheses, since `\t(\c&HFF&)` is one tag.
fn tag_length(text: &str) -> usize {
    let mut depth = 0u32;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'\\' if depth == 0 => return at,
            _ => {}
        }
    }
    text.len()
}

impl Look<'_> {
    fn block(&mut self, block: &str, lost: &mut Lost) {
        let mut rest = block;
        while let Some(at) = rest.find('\\') {
            rest = &rest[at + 1..];
            let (tag, after) = rest.split_at(tag_length(rest));
            self.tag(tag.trim(), lost);
            rest = after;
        }
    }

    fn tag(&mut self, tag: &str, lost: &mut Lost) {
        // Off, on, or as the style has it.
        let switch = |value: &str, own: bool| match number(value) {
            Some(0) => false,
            Some(1) => true,
            _ => own,
        };
        if tag.is_empty() {
        } else if let Some(name) = tag.strip_prefix('r') {
            let named = (!name.is_empty()).then(|| self.styles.find(name)).flatten();
            self.base = named.unwrap_or(self.own);
            self.now = self.base;
        } else if let Some(value) = value(tag, "b") {
            self.now.bold = match number(value) {
                Some(weight) if weight >= 100 => weight >= BOLD_WEIGHT,
                _ => switch(value, self.base.bold),
            };
        } else if let Some(value) = value(tag, "i") {
            self.now.italic = switch(value, self.base.italic);
        } else if let Some(value) = value(tag, "u") {
            self.now.underline = switch(value, self.base.underline);
        } else if let Some(value) = text_colour(tag) {
            self.now.colour = if value.is_empty() {
                self.base.colour
            } else {
                colour(hexadecimal(value))
            };
        } else if let Some(scale) = value(tag, "p") {
            self.drawing = number(scale).is_some_and(|scale| scale > 0);
        } else if tag.starts_with(['k', 'K']) {
            lost.mark(Loss::Timing);
        } else if ["an", "a", "pos", "move"]
            .iter()
            .any(|name| value(tag, name).is_some())
        {
            lost.mark(Loss::Placement);
        } else {
            lost.mark(Loss::Styling);
        }
    }
}

/// The value of a tag that colours the text (`\c`, `\1c`; the others
/// colour its outline and shadow).
fn text_colour(tag: &str) -> Option<&str> {
    let value = tag.strip_prefix("1c").or_else(|| tag.strip_prefix('c'))?;
    let value = value.trim_matches(['(', ')', ' ']);
    (!tag.starts_with("clip")).then_some(value)
}

/// The text of an event whose style is `style`: bold, italic, underline
/// and colour as the style and the override tags have them, and what is
/// drawn (`\p1`) left out.
pub fn ass_runs(text: &str, style: &str, styles: &Styles, lost: &mut Lost) -> Vec<Run> {
    let own = styles.of_event(style, lost);
    let mut look = Look {
        styles,
        own,
        base: own,
        now: own,
        drawing: false,
    };
    let mut runs = Runs::default();
    let mut rest = text;
    loop {
        let block = rest
            .find('{')
            .and_then(|at| Some((at, at + rest[at..].find('}')?)));
        let shown = block.map_or(rest, |(at, _)| &rest[..at]);
        if !look.drawing {
            runs.push(&unescaped(shown), look.now);
        } else if !shown.trim().is_empty() {
            lost.mark(Loss::Drawings);
        }
        let Some((at, end)) = block else {
            break;
        };
        look.block(&rest[at + 1..end], lost);
        rest = &rest[end + 1..];
    }
    runs.finish()
}

/// Text between override blocks, its escapes read.
fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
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
    out
}

#[cfg(test)]
mod tests {
    use super::super::{srt_text, vtt_text};
    use super::*;

    const HEAD: &str = "[V4+ Styles]\r\nFormat: Name, Fontname, Fontsize, PrimaryColour, Bold, Italic, Underline\r\nStyle: Default,Arial,20,&H00FFFFFF,0,0,0\r\nStyle: Thought,Arial,20,&H00ffffff,0,-1,0\r\nStyle: *Ann,Arial,20,&H0000FFFF,-1,0,1\r\n[Events]\r\nFormat: Layer, Start, End, Style, Name, Text\r\n";

    fn srt(text: &str, style: &str) -> (String, Lost) {
        let mut lost = Lost::default();
        let runs = ass_runs(text, style, &Styles::read(HEAD), &mut lost);
        (srt_text(&runs, &mut lost), lost)
    }

    #[test]
    fn override_tags_turn_styling_on_and_off() {
        for (text, wanted) in [
            (r"{\i1}Hey{\i0} you", "<i>Hey</i> you"),
            (r"{\b1\i1}a{\b0}b", "<b><i>a</i></b><i>b</i>"),
            (r"{\u1}a{\u}b", "<u>a</u>b"),
            (r"{\b700}a{\b400}b{\b1}c{\b99}d", "<b>a</b>b<b>c</b>d"),
            (
                r"{\c&H0000FF&}a{\1c&HFF0000&}b{\c}c{\r}",
                "<font color=\"#ff0000\">a</font><font color=\"#0000ff\">b</font>c",
            ),
            (r"{\c&HFFFFFF&}white", "white"),
            (
                r"{\i1}a{\r}b{\rThought}c{\i0}d{\i}e",
                "<i>a</i>b<i>c</i>d<i>e</i>",
            ),
            (r"{\i1}a{\rNobody}b", "<i>a</i>b"),
            (r"{\i(1)}a{\ i0 }b", "<i>a</i>b"),
            // Tags that only start like the ones above.
            (
                r"{\bord2\be1\blur3\iclip(1,2,3,4)\clip(1,2,3,4)\2c&HFF&}a",
                "a",
            ),
            // What an animation ends in is not what the line looks like.
            (r"{\t(0,500,\i1\c&H0000FF&)}a{\i1}b", "a<i>b</i>"),
            (r"{\i1}one\Ntwo{\i0}", "<i>one\ntwo</i>"),
            (r"{a note}text {unclosed", "text {unclosed"),
        ] {
            assert_eq!(srt(text, "Default").0, wanted, "{text}");
        }
    }

    #[test]
    fn a_line_looks_as_its_style_says() {
        assert_eq!(srt("a", "Thought").0, "<i>a</i>");
        assert_eq!(srt(r"{\i0}a{\r}b", "*Thought").0, "a<i>b</i>");
        assert_eq!(
            srt(r"a{\c&HFFFFFF&\b0\u0}b", "Ann").0,
            "<b><u><font color=\"#ffff00\">a</font></u></b>b"
        );
        assert_eq!(srt("a", "Nobody").0, "a");
        assert_eq!(srt("a", "default").0, "a");
        // An older script: a decimal colour, no underline.
        let old = "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle\nStyle: Default,Arial,20,65535,0,0,-2147483640,-1,0,1\n";
        let mut lost = Lost::default();
        let runs = ass_runs("a", "Default", &Styles::read(old), &mut lost);
        assert_eq!(vtt_text(&runs, &mut lost), "<b><c.yellow>a</c></b>");
        assert_eq!(lost, Lost::default());
    }

    #[test]
    fn only_what_is_dropped_is_said() {
        let (_, lost) = srt(r"{\b1\i1\u1\c&H0000FF&}a{\r}b", "Thought");
        assert_eq!(lost, Lost::default());
        let (text, lost) = srt(
            r"{\an8\fs20}One\NTwo{\p1}m 0 0 l 9 9{\p0}\h!{\k20}",
            "Default",
        );
        assert_eq!(text, "One\nTwo\u{a0}!");
        for loss in [Loss::Placement, Loss::Styling, Loss::Drawings, Loss::Timing] {
            assert_eq!(lost.count(loss), 1, "{loss:?}");
        }
    }

    #[test]
    fn hostile_scripts_are_read_in_one_pass() {
        // Quadratic scans over these would run for minutes.
        let mut lost = Lost::default();
        let styles = Styles::read(HEAD);
        for piece in [
            "{",
            "{\\",
            "{\\i1}a",
            "{\\i1",
            "\\t(",
            "{\\rAnn}a",
            "{}",
            "\\",
            "{\\c&H",
        ] {
            let text = piece.repeat((1 << 20) / piece.len());
            ass_runs(&text, "Ann", &styles, &mut lost);
            ass_runs(&format!("{{{text}}}"), "Ann", &styles, &mut lost);
        }
        let mut many = String::new();
        for number in 0..MOST_STYLES * 4 {
            many.push_str(&format!("Style: {number},A,1,1,1,1\n"));
        }
        many.push_str(&format!(
            "Style: {}\nStyle:\nFormat:\n",
            "n".repeat(1 << 20)
        ));
        let styles = Styles::read(&many);
        assert!(styles.named.len() <= MOST_STYLES);
        let mut lost = Lost::default();
        ass_runs("a", "16000", &styles, &mut lost);
        assert_eq!(lost.count(Loss::Styling), 1);
    }
}
