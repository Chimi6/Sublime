//! Timed text: SubRip (`.srt`), WebVTT (`.vtt`) and, read only,
//! SubStation Alpha (`.ass`, `.ssa`), as files and as the
//! packets a Matroska or WebM file holds them in. Every reader makes
//! `Cue`s and every writer takes them; how MP4 stores them is
//! `io::isobmff::text`'s.
//!
//! What a cue keeps of its styling is what all of them say alike: bold,
//! italic, underlined, and a colour. The rest is counted in `Lost`, a
//! sentence a kind however many cues, so that a file of a million cues
//! makes no million losses.

mod files;
mod markup;
mod packets;
mod script;

pub use files::{AssReader, SrtReader, SrtWriter, VttReader, VttWriter, decode_text};
pub use markup::{srt_runs, srt_text, vtt_runs, vtt_text};
pub use packets::{Form, encode, encode_webvtt, split_webvtt};
pub use script::{Styles, ass_runs};

/// The most bytes of one cue's text a reader holds: a cue is a line or
/// two, and an hour's speech in one is under 100 KB.
pub const CUE_BYTES: usize = 1 << 20;

/// The latest time a cue may state, in microseconds (some 31 years):
/// what lies past it is not a time.
pub const LATEST: i64 = 1_000_000_000_000_000;

/// How a stretch of text looks, as far as every format here says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Red, green, blue; `None` for the player's own.
    pub colour: Option<[u8; 3]>,
}

/// Text in one style. A line ends with `\n`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

/// One cue: text shown from `start` to `end`, in microseconds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cue {
    pub start: i64,
    pub end: i64,
    /// WebVTT's identifier and settings (`line:0 align:start`); empty
    /// from the other formats, which have neither.
    pub id: String,
    pub settings: String,
    pub runs: Vec<Run>,
}

impl Cue {
    /// A cue of plain text.
    pub fn plain(start: i64, end: i64, text: &str) -> Cue {
        let mut runs = Runs::default();
        runs.push(text, Style::default());
        Cue {
            start,
            end,
            runs: runs.finish(),
            ..Cue::default()
        }
    }

    /// The text without its styling.
    pub fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }
}

/// Runs being put together: text added in a style joins the run before
/// it when that has the same.
#[derive(Default)]
pub struct Runs {
    runs: Vec<Run>,
}

impl Runs {
    /// Adds text, its line ends made `\n` and control characters left
    /// out.
    pub fn push(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        let same = self.runs.last().is_some_and(|run| run.style == style);
        if !same {
            self.runs.push(Run {
                text: String::new(),
                style,
            });
        }
        let Some(run) = self.runs.last_mut() else {
            return;
        };
        let controlled = |byte: u8| byte < 0x20 && byte != b'\n' && byte != b'\t';
        if !text.bytes().any(controlled) {
            run.text.push_str(text);
            return;
        }
        let mut after_return = false;
        for letter in text.chars() {
            match letter {
                '\r' => run.text.push('\n'),
                '\n' if after_return => {}
                '\n' | '\t' => run.text.push(letter),
                control if (control as u32) < 0x20 => {}
                other => run.text.push(other),
            }
            after_return = letter == '\r';
        }
    }

    /// The runs, without the line ends the text closes with.
    pub fn finish(mut self) -> Vec<Run> {
        while let Some(last) = self.runs.last_mut() {
            let kept = last.text.trim_end_matches('\n').len();
            last.text.truncate(kept);
            if kept > 0 {
                break;
            }
            self.runs.pop();
        }
        self.runs
    }
}

/// What a conversion of cues leaves behind, by kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// Fonts, sizes, effects, ruby, classes.
    Styling,
    /// Shapes drawn with strokes (SubStation Alpha's `\p1`).
    Drawings,
    /// Where on the picture a cue goes.
    Placement,
    /// Who speaks (`<v Name>`).
    Voices,
    /// Times inside a cue (karaoke).
    Timing,
    /// A colour WebVTT has no class of its own for.
    Colour,
    /// WebVTT's identifiers, but for plain numbers.
    Identifiers,
    /// A cue that ends before it starts, or has no text.
    Empty,
    /// Text past what the target holds.
    Cut,
    /// Cues shown at once, joined into one.
    Joined,
    /// Text SubRip would read as a tag, guarded.
    Ambiguous,
    /// A cue of a file that has them out of order, shown late.
    Moved,
}

const KINDS: usize = 12;

/// How many cues lost each kind of thing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lost {
    counts: [u64; KINDS],
    /// The kinds the cue being read has been counted for already.
    seen: u16,
}

impl Lost {
    /// Goes on to the next cue.
    pub fn next_cue(&mut self) {
        self.seen = 0;
    }

    /// Counts the cue for `loss`, once.
    pub fn mark(&mut self, loss: Loss) {
        let bit = 1u16 << loss as u16;
        if self.seen & bit == 0 {
            self.seen |= bit;
            self.counts[loss as usize] += 1;
        }
    }

    pub fn count(&self, loss: Loss) -> u64 {
        self.counts[loss as usize]
    }

    pub fn append(&mut self, other: &Lost) {
        for (count, more) in self.counts.iter_mut().zip(other.counts) {
            *count += more;
        }
    }

    /// A sentence for each kind lost.
    pub fn sentences(&self) -> Vec<String> {
        let kinds: [(Loss, &str); KINDS] = [
            (
                Loss::Styling,
                "styling beyond bold, italic, underline and colour was dropped (fonts, sizes, classes, effects)",
            ),
            (Loss::Drawings, "a drawing was dropped"),
            (Loss::Placement, "the place on the picture was dropped"),
            (Loss::Voices, "the name of who speaks was dropped"),
            (
                Loss::Timing,
                "the times inside the text (karaoke) were dropped",
            ),
            (
                Loss::Colour,
                "a colour was kept as a class (c.colorRRGGBB), which WebVTT players do not show without a style sheet",
            ),
            (Loss::Identifiers, "the identifier was dropped"),
            (
                Loss::Empty,
                "nothing was kept: no text, or an end before the start",
            ),
            (
                Loss::Cut,
                "the text was cut short: it is longer than the target holds",
            ),
            (
                Loss::Joined,
                "the text was joined with that of others shown at the same time",
            ),
            (
                Loss::Ambiguous,
                "text that looks like a tag has a character that shows nothing in it (U+2060), without which SubRip players drop it",
            ),
            (
                Loss::Moved,
                "the start was moved to that of the cue before: the file has them out of order",
            ),
        ];
        let mut said = Vec::new();
        for (loss, words) in kinds {
            match self.count(loss) {
                0 => {}
                1 => said.push(format!("of 1 subtitle cue, {words}")),
                count => said.push(format!("of {count} subtitle cues, {words}")),
            }
        }
        said
    }
}

/// What a script's styles lose where its lines go into another format.
pub const STYLES_LOST: &str = "of the subtitles' own styles, bold, italic, underline and colour were kept; fonts, sizes, outlines and places were dropped";

/// A text format a packet or a file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    SubRip,
    WebVtt,
    Ass,
}
