//! Converter trait and the types every converter shares.

use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

use crate::event::Context;
use crate::format::Format;

/// The declared fidelity contract of a converter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fidelity {
    Lossless,
    /// Lossless for some inputs, lossy for others. The text says when.
    Conditional(&'static str),
    /// Always loses something. The text says what.
    Lossy(&'static str),
}

/// Fidelity without the description, ordered from best to worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FidelityKind {
    Lossless,
    Conditional,
    Lossy,
}

impl FidelityKind {
    pub fn label(&self) -> &'static str {
        match self {
            FidelityKind::Lossless => "lossless",
            FidelityKind::Conditional => "conditional",
            FidelityKind::Lossy => "lossy",
        }
    }
}

impl Fidelity {
    /// Planner edge cost.
    pub fn cost(&self) -> u32 {
        match self {
            Fidelity::Lossless => 1,
            Fidelity::Conditional(_) => 10,
            Fidelity::Lossy(_) => 100,
        }
    }

    pub fn kind(&self) -> FidelityKind {
        match self {
            Fidelity::Lossless => FidelityKind::Lossless,
            Fidelity::Conditional(_) => FidelityKind::Conditional,
            Fidelity::Lossy(_) => FidelityKind::Lossy,
        }
    }

    pub fn is_lossless(&self) -> bool {
        self.kind() == FidelityKind::Lossless
    }

    pub fn description(&self) -> Option<&'static str> {
        match self {
            Fidelity::Lossless => None,
            Fidelity::Conditional(text) => Some(text),
            Fidelity::Lossy(text) => Some(text),
        }
    }
}

impl fmt::Display for Fidelity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = self.kind().label();
        match self.description() {
            Some(text) => write!(formatter, "{label}: {text}"),
            None => write!(formatter, "{label}"),
        }
    }
}

/// Where a converter's code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Our own parser and writer.
    Native,
    /// A Rust crate compiled into the binary.
    Library,
    /// An installed program we shell out to.
    External,
}

impl Tier {
    pub fn rank(&self) -> u32 {
        match self {
            Tier::Native => 0,
            Tier::Library => 1,
            Tier::External => 2,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Tier::Native => "native",
            Tier::Library => "library",
            Tier::External => "external",
        }
    }
}

/// A position in the input. Converters document what line and column mean
/// for their format (for CSV: record line and field index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Location {
    pub line: u64,
    pub column: u64,
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {}, column {}", self.line, self.column)
    }
}

/// A readable source that can restart from the beginning, or read from
/// any offset (a bottom-up BMP reads its rows from the end).
pub trait RewindableRead: Read + Send {
    fn rewind(&mut self) -> io::Result<()>;
    /// Moves to `position` bytes from the start.
    fn seek_to(&mut self, position: u64) -> io::Result<()>;
    /// How many bytes the source holds, when it can say without reading
    /// them: what lets a reader of a package take its entries one at a
    /// time rather than the whole file.
    fn length(&self) -> Option<u64> {
        None
    }
    /// The whole source, when it is held in memory (the WebAssembly
    /// module's input): a reader that wants the file whole borrows it
    /// where reading it to the end would copy it.
    fn in_memory(&self) -> Option<&[u8]> {
        None
    }
}

impl RewindableRead for File {
    fn rewind(&mut self) -> io::Result<()> {
        self.seek(SeekFrom::Start(0))?;
        Ok(())
    }

    fn seek_to(&mut self, position: u64) -> io::Result<()> {
        self.seek(SeekFrom::Start(position))?;
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        let metadata = self.metadata().ok()?;
        metadata.is_file().then_some(metadata.len())
    }
}

impl<T: AsRef<[u8]> + Send> RewindableRead for Cursor<T> {
    fn rewind(&mut self) -> io::Result<()> {
        self.set_position(0);
        Ok(())
    }

    fn seek_to(&mut self, position: u64) -> io::Result<()> {
        self.set_position(position);
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.get_ref().as_ref().len() as u64)
    }

    fn in_memory(&self) -> Option<&[u8]> {
        Some(self.get_ref().as_ref())
    }
}

/// The input handed to a converter. Files are `Rewindable`; stdin and the
/// pipes inside a multi-hop chain are `Stream`.
pub enum Input<'a> {
    Stream(&'a mut (dyn Read + Send)),
    Rewindable(&'a mut dyn RewindableRead),
}

impl Read for Input<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Input::Stream(reader) => reader.read(buffer),
            Input::Rewindable(reader) => reader.read(buffer),
        }
    }

    /// Forwarded so a file input can size the buffer from its length
    /// instead of growing it by doubling.
    fn read_to_end(&mut self, buffer: &mut Vec<u8>) -> io::Result<usize> {
        match self {
            Input::Stream(reader) => reader.read_to_end(buffer),
            Input::Rewindable(reader) => reader.read_to_end(buffer),
        }
    }

    fn read_to_string(&mut self, buffer: &mut String) -> io::Result<usize> {
        match self {
            Input::Stream(reader) => reader.read_to_string(buffer),
            Input::Rewindable(reader) => reader.read_to_string(buffer),
        }
    }
}

/// What a two-pass converter gets after asking for a rewindable input.
pub enum Rewound<'a> {
    Borrowed(&'a mut dyn RewindableRead),
    Buffered(Cursor<Vec<u8>>),
}

impl Read for Rewound<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Rewound::Borrowed(reader) => reader.read(buffer),
            Rewound::Buffered(cursor) => cursor.read(buffer),
        }
    }
}

impl RewindableRead for Rewound<'_> {
    fn rewind(&mut self) -> io::Result<()> {
        match self {
            Rewound::Borrowed(reader) => reader.rewind(),
            Rewound::Buffered(cursor) => RewindableRead::rewind(cursor),
        }
    }

    fn seek_to(&mut self, position: u64) -> io::Result<()> {
        match self {
            Rewound::Borrowed(reader) => reader.seek_to(position),
            Rewound::Buffered(cursor) => cursor.seek_to(position),
        }
    }

    fn length(&self) -> Option<u64> {
        match self {
            Rewound::Borrowed(reader) => reader.length(),
            Rewound::Buffered(cursor) => cursor.length(),
        }
    }

    fn in_memory(&self) -> Option<&[u8]> {
        match self {
            Rewound::Borrowed(reader) => reader.in_memory(),
            Rewound::Buffered(cursor) => cursor.in_memory(),
        }
    }
}

impl<'a> Input<'a> {
    /// Returns the input as something rewindable. A `Stream` is read fully
    /// into memory once; a `Rewindable` is borrowed as is.
    pub fn into_rewindable(self) -> io::Result<Rewound<'a>> {
        match self {
            Input::Rewindable(reader) => Ok(Rewound::Borrowed(reader)),
            Input::Stream(reader) => {
                let mut buffer = Vec::new();
                reader.read_to_end(&mut buffer)?;
                let cursor = Cursor::new(buffer);
                Ok(Rewound::Buffered(cursor))
            }
        }
    }
}

#[derive(Debug)]
pub enum ConvertError {
    Io(io::Error),
    Malformed { location: Location, message: String },
    Unsupported(String),
}

impl From<io::Error> for ConvertError {
    fn from(error: io::Error) -> Self {
        ConvertError::Io(error)
    }
}

impl fmt::Display for ConvertError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConvertError::Io(error) => write!(formatter, "{error}"),
            // A whole-file fault has no position to give.
            ConvertError::Malformed { location, message } if *location == Location::default() => {
                write!(formatter, "{message}")
            }
            ConvertError::Malformed { location, message } => {
                write!(formatter, "{location}: {message}")
            }
            ConvertError::Unsupported(message) => write!(formatter, "{message}"),
        }
    }
}

impl std::error::Error for ConvertError {}

/// Options that apply to a whole conversion.
#[derive(Debug, Clone, Default)]
pub struct ConvertOptions {
    pub strict: bool,
    /// The worksheet to read or the name to give the one written: a sheet
    /// name or a 1-based number; the first sheet when absent.
    pub sheet: Option<String>,
    /// 1 to 100: the fidelity a lossy writer keeps; each format's own
    /// default when absent (`Setting::Quality`).
    pub quality: Option<u8>,
    /// The work a writer spends on size; balanced when absent.
    pub effort: Option<crate::format::Effort>,
    /// How a GIF frame of more than 256 colours is set in its palette;
    /// error diffusion when absent.
    pub dither: Option<crate::format::Dither>,
    /// A constant bitrate in kilobits a second for a lossy audio writer
    /// (`Setting::Bitrate`); the quality decides when absent.
    pub bitrate: Option<u32>,
    /// The page to read from a paged document (PDF): 1-based, the first
    /// when absent.
    pub page: Option<u32>,
    /// The pages of a paged document drawn as pictures, one each; the one
    /// `page` names when absent.
    pub pages: Option<crate::image::size::PageRanges>,
    /// The dots an inch pages are drawn at (`Setting::Dpi`).
    pub dpi: Option<f64>,
    /// A font file (TrueType, `.ttf`) to set a written document's body
    /// text in (PDF); the standard fonts, with the machine's fonts for
    /// other scripts, when absent.
    pub font: Option<std::sync::Arc<Vec<u8>>>,
    /// Fonts the caller supplies for the characters the standard fonts
    /// lack (PDF), and to set a drawing's text in (SVG), searched in this order before the machine's own: how a
    /// host with no installed fonts (the WebAssembly module) sets other
    /// scripts. Each is parsed once and shared, not copied.
    pub fonts: Vec<std::sync::Arc<crate::io::font::Font>>,
    /// The delimiter of comma-separated text (CSV) read and written: a
    /// semicolon or pipe; read input's own (from its first records) and a
    /// comma when absent.
    pub delimiter: Option<u8>,
    /// The folder the input is in, when it is a file: where a document's
    /// images given by path (Markdown, HTML) are found.
    pub base: Option<std::path::PathBuf>,
    /// The input itself, when it is a file: a SQLite database's newest
    /// rows may be in a file beside it, named after it.
    pub file: Option<std::path::PathBuf>,
    /// The size an image written is resized to, and an icon's sizes;
    /// nothing when empty.
    pub resize: crate::image::size::ResizeOptions,
    /// How a picture written as SVG is traced: its colours, how smooth,
    /// how sharp, and the specks left out.
    pub trace: crate::image::tracing::TraceOptions,
    /// What a stream copy between media containers does on the way:
    /// tracks left out, tags removed, the picture turned, a stretch cut.
    pub copy: crate::media::options::CopyOptions,
    /// Write the tags in an ID3 tag ahead of an ADTS stream's frames
    /// (`--adts-tags`); dropped, a loss, when false: some players refuse
    /// an ADTS stream that does not start with a frame.
    pub adts_tags: bool,
    /// How a document's pictures go into HTML (`--images`): embedded when
    /// absent, but from EPUB by file name alone.
    pub images: Option<crate::format::Images>,
}

impl ConvertOptions {
    /// These options for a hop before a plan's last: an image is resized
    /// once, by the hop that writes the format asked for.
    pub fn before_last_hop(&self) -> ConvertOptions {
        ConvertOptions {
            resize: crate::image::size::ResizeOptions::default(),
            ..self.clone()
        }
    }

    /// These options for a hop after a container pair has run: tracks
    /// are chosen, tags stripped and the span cut once, by the first
    /// hop that moves packets.
    pub fn after_media_hop(&self) -> ConvertOptions {
        let layout = self.copy.layout;
        ConvertOptions {
            copy: crate::media::options::CopyOptions {
                layout,
                ..Default::default()
            },
            ..self.clone()
        }
    }
}

/// Where a converter that splits its input (a workbook's sheets, a
/// document's tables, a PDF's pages) writes each part.
pub trait Parts {
    /// Starts the part named `name` (a sheet's name, `Page 3`); what is
    /// written to the returned writer until the next call is that part.
    fn part(&mut self, name: &str) -> io::Result<&mut dyn Write>;

    /// The writer of the part started last, for a converter that writes a
    /// part piece by piece as it reads; an error when none was started.
    fn current(&mut self) -> io::Result<&mut dyn Write>;
}

/// The error `Parts::current` gives before the first part.
pub fn no_part_started() -> io::Error {
    io::Error::other("no part was started before writing")
}

/// One edge in the format graph as the planner reads it: plain data, so
/// planning a conversion runs none of the conversion (of the converter it
/// asks only its constants, `Converter::drops_tables`). Each converter
/// builds its own at compile time (`entry`), and `src/registry.rs` lists
/// them.
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub fidelity: Fidelity,
    pub tier: Tier,
    pub converter: &'static dyn Converter,
}

impl fmt::Debug for Entry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

/// What a conversion does. Implement this, give the type a `const fn
/// entry` naming its formats and fidelity, and add the entry to
/// `src/registry.rs`.
pub trait Converter: Sync {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError>;

    /// The options this conversion honours: by default what its input
    /// format honours read and its output format written. A pair that
    /// ignores one of them says so here.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<crate::format::Setting> {
        let mut options = from.read_options.to_vec();
        options.extend_from_slice(to.write_options);
        options
    }

    /// A converter that does this one's work and `next`'s in one step,
    /// writing what the two would write one after the other: the planner
    /// runs it in their place when a plan is exactly the two. The path
    /// stays the two converters'; only how it is walked differs.
    fn joined_with(&self, _next: &'static Entry) -> Option<&'static dyn Converter> {
        None
    }

    /// Whether the document this converter writes never holds a table,
    /// whatever the input holds: its reader does not find them (PDF's).
    /// The planner reads this as it reads an entry, and never follows such
    /// a converter, however many document formats later, with one that
    /// carries only a document's tables into a data format: there would be
    /// nothing for it to carry. A constant; it runs none of the conversion.
    fn drops_tables(&self) -> bool {
        false
    }

    /// Whether this converter moves coded streams from one container to
    /// another without decoding them (the container pairs). The planner
    /// never puts two such converters in a row: what the second could
    /// carry on is only what all three containers hold, and the pair from
    /// the first's input straight to the second's output exists exactly
    /// when there is such a codec. A constant; it runs none of the
    /// conversion.
    fn copies_streams(&self) -> bool {
        false
    }

    /// Whether a plan ends with this converter: nothing is put after it.
    /// For a pair whose output only feeds pairs its own input already
    /// has, which would carry what it copied (an AAC track into ADTS
    /// frames) less well than decoding the source directly (an edit list
    /// that ADTS cannot say, played). A constant; it runs none of the
    /// conversion.
    fn ends_plans(&self) -> bool {
        false
    }

    /// Whether this converter is only ever a whole plan: nothing is put
    /// before it or after it. For one whose output is a guess at what its
    /// input was made from (a picture traced into a drawing), which
    /// nobody asks for on the way to something else. A constant; it runs
    /// none of the conversion.
    fn stands_alone(&self) -> bool {
        false
    }

    /// Whether `convert_parts` writes each part of a many-part input (every
    /// sheet, table, or page) as its own output, where `convert` writes
    /// only the first.
    fn splits(&self) -> bool {
        false
    }

    /// Writes the input's parts, each through `parts`. Converters that do
    /// not split write one unnamed part.
    fn convert_parts(
        &self,
        input: Input<'_>,
        parts: &mut dyn Parts,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let output = parts.part("")?;
        self.convert(input, output, context)
    }
}

/// A part's file name: its name made safe for a file system, `Part N` when
/// it has none, and numbered when an earlier part took it.
pub fn part_file_stem(name: &str, index: usize, taken: &[String]) -> String {
    let base = part_base(name, index);
    let mut candidate = base.clone();
    let mut number = 2;
    while taken
        .iter()
        .any(|taken| taken.eq_ignore_ascii_case(&candidate))
    {
        candidate = format!("{base} ({number})");
        number += 1;
    }
    candidate
}

/// The file names parts have taken (`part_file_stem` for many parts: each
/// name is looked up, not compared with every earlier one).
#[derive(Default)]
pub struct PartNames {
    /// Each name taken, in lower case.
    taken: std::collections::HashSet<String>,
}

impl PartNames {
    /// The next part's file name, as `part_file_stem` gives it.
    pub fn stem(&mut self, name: &str, index: usize) -> String {
        let base = part_base(name, index);
        let mut candidate = base.clone();
        let mut number = 2;
        while !self.taken.insert(candidate.to_ascii_lowercase()) {
            candidate = format!("{base} ({number})");
            number += 1;
        }
        candidate
    }
}

/// A part's name made safe for a file system, `Part N` when it has none.
fn part_base(name: &str, index: usize) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        format!("Part {}", index + 1)
    } else {
        cleaned
    }
}

/// Parts gathered in memory, in order, each with its name.
#[derive(Debug, Default)]
pub struct MemoryParts {
    pub parts: Vec<(String, Vec<u8>)>,
}

impl MemoryParts {
    /// The parts as one ZIP, each a file named after its part with
    /// `extension`, as the command line names them.
    pub fn zip(&self, extension: &str) -> io::Result<Vec<u8>> {
        let mut zip = crate::io::zip::ZipWriter::new(Vec::new());
        let mut names = PartNames::default();
        for (index, (name, bytes)) in self.parts.iter().enumerate() {
            let stem = names.stem(name, index);
            zip.add_deflated(&format!("{stem}.{extension}"), bytes)?;
        }
        zip.finish()
    }
}

impl Parts for MemoryParts {
    fn part(&mut self, name: &str) -> io::Result<&mut dyn Write> {
        self.parts.push((name.to_string(), Vec::new()));
        let last = self.parts.len() - 1;
        Ok(&mut self.parts[last].1)
    }

    fn current(&mut self) -> io::Result<&mut dyn Write> {
        match self.parts.last_mut() {
            Some((_, bytes)) => Ok(bytes),
            None => Err(no_part_started()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn part_names_looked_up_are_the_names_compared() {
        let wanted = [
            "sales",
            "Sales",
            "sales (2)",
            "SALES",
            "",
            "Part 5",
            "",
            "a/b",
            "a_b",
            "sales",
            "",
            "Part 7",
            "sales (3)",
            "sales",
        ];
        let mut names = PartNames::default();
        let mut taken: Vec<String> = Vec::new();
        for (index, name) in wanted.iter().enumerate() {
            let compared = part_file_stem(name, index, &taken);
            assert_eq!(names.stem(name, index), compared);
            taken.push(compared);
        }
        assert_eq!(taken[3], "SALES (3)");
        assert_eq!(taken[13], "sales (5)");
    }

    #[test]
    fn fidelity_costs_follow_the_spec() {
        assert_eq!(Fidelity::Lossless.cost(), 1);
        assert_eq!(Fidelity::Conditional("x").cost(), 10);
        assert_eq!(Fidelity::Lossy("y").cost(), 100);
    }

    #[test]
    fn fidelity_kinds_order_from_best_to_worst() {
        assert!(FidelityKind::Lossless < FidelityKind::Conditional);
        assert!(FidelityKind::Conditional < FidelityKind::Lossy);
        assert_eq!(Fidelity::Lossy("y").kind(), FidelityKind::Lossy);
        assert_eq!(FidelityKind::Conditional.label(), "conditional");
    }

    #[test]
    fn tier_ranks_native_first() {
        assert!(Tier::Native.rank() < Tier::Library.rank());
        assert!(Tier::Library.rank() < Tier::External.rank());
        assert_eq!(Tier::External.label(), "external");
    }

    #[test]
    fn stream_input_buffers_when_made_rewindable() {
        let mut source: &[u8] = b"hello";
        let input = Input::Stream(&mut source);
        let mut rewound = input.into_rewindable().unwrap();
        let mut first = String::new();
        rewound.read_to_string(&mut first).unwrap();
        rewound.rewind().unwrap();
        let mut second = String::new();
        rewound.read_to_string(&mut second).unwrap();
        assert_eq!(first, "hello");
        assert_eq!(second, "hello");
    }

    #[test]
    fn rewindable_input_is_borrowed_not_copied() {
        let mut cursor = Cursor::new(b"abc".to_vec());
        let input = Input::Rewindable(&mut cursor);
        let rewound = input.into_rewindable().unwrap();
        let is_borrowed = matches!(rewound, Rewound::Borrowed(_));
        assert!(is_borrowed);
    }

    #[test]
    fn input_reads_transparently() {
        let mut source: &[u8] = b"xyz";
        let mut input = Input::Stream(&mut source);
        let mut text = String::new();
        input.read_to_string(&mut text).unwrap();
        assert_eq!(text, "xyz");
    }

    #[test]
    fn convert_error_displays_location() {
        let error = ConvertError::Malformed {
            location: Location { line: 3, column: 7 },
            message: "bad".to_string(),
        };
        assert_eq!(error.to_string(), "line 3, column 7: bad");
        let whole = ConvertError::Malformed {
            location: Location::default(),
            message: "bad".to_string(),
        };
        assert_eq!(whole.to_string(), "bad");
    }
}
