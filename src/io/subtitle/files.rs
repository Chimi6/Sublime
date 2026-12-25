//! Subtitle files, read a cue at a time and written a cue at a time, so
//! that a file of any length is converted in the memory of one cue.
//!
//! The readers take what players take: SubRip without its numbers or its
//! empty lines, times with a dot for a comma, UTF-16, and the Windows-1252
//! many old files are in.

use std::borrow::Cow;
use std::io::{self, Read, Write};

use super::script::{field_names, place};
use super::{
    CUE_BYTES, Cue, LATEST, Loss, Lost, Styles, ass_runs, srt_runs, srt_text, vtt_runs, vtt_text,
};
use crate::limits;

/// What Windows-1252 has at 0x80 to 0x9F.
const WINDOWS: [char; 32] = [
    '€', '\u{fffd}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{fffd}', 'Ž',
    '\u{fffd}', '\u{fffd}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{fffd}',
    'ž', 'Ÿ',
];

/// `bytes` as text: UTF-8, or Windows-1252 when they are not (what
/// subtitles that are not UTF-8 mostly are).
pub fn decode_text(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => Cow::Owned(
            bytes
                .iter()
                .map(|byte| match byte {
                    0x80..=0x9F => WINDOWS[usize::from(byte - 0x80)],
                    byte => char::from(*byte),
                })
                .collect(),
        ),
    }
}

/// A file's lines, whatever ends them (`\n`, `\r\n`, `\r`).
struct Lines<'r> {
    input: Box<dyn Read + 'r>,
    buffer: Vec<u8>,
    at: usize,
    ended: bool,
    started: bool,
    /// A line put back.
    again: Option<String>,
    /// Lines that were not UTF-8.
    foreign: u64,
    /// Bytes read of the file.
    read: u64,
}

const READ_BYTES: usize = 64 << 10;

/// Bytes of UTF-16 as UTF-8.
fn from_utf16(bytes: &[u8], little: bool) -> Vec<u8> {
    let units = bytes.chunks(2).map(|pair| match (pair, little) {
        ([low, high], true) => u16::from_le_bytes([*low, *high]),
        ([high, low], false) => u16::from_be_bytes([*high, *low]),
        _ => 0xFFFD,
    });
    let text: String = char::decode_utf16(units)
        .map(|letter| letter.unwrap_or('\u{fffd}'))
        .collect();
    text.into_bytes()
}

impl<'r> Lines<'r> {
    fn new(input: Box<dyn Read + 'r>) -> Lines<'r> {
        Lines {
            input,
            buffer: Vec::new(),
            at: 0,
            ended: false,
            started: false,
            again: None,
            foreign: 0,
            read: 0,
        }
    }

    /// Reads on; whether there was more.
    fn fill(&mut self) -> io::Result<bool> {
        if self.ended {
            return Ok(false);
        }
        self.buffer.drain(..self.at);
        self.at = 0;
        let held = self.buffer.len();
        self.buffer.resize(held + READ_BYTES, 0);
        let read = loop {
            match self.input.read(&mut self.buffer[held..]) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => break result,
            }
        };
        let read = match read {
            Ok(read) => read,
            Err(error) => {
                self.buffer.truncate(held);
                return Err(error);
            }
        };
        self.buffer.truncate(held + read);
        self.read += read as u64;
        self.ended = read == 0;
        Ok(read > 0)
    }

    /// Passes the mark at the file's start, and makes UTF-16 UTF-8: such
    /// a file is held whole.
    fn start(&mut self) -> io::Result<()> {
        self.started = true;
        while self.buffer.len() < 3 && self.fill()? {}
        let little = match self.buffer.as_slice() {
            [0xEF, 0xBB, 0xBF, ..] => {
                self.at = 3;
                return Ok(());
            }
            [0xFF, 0xFE, ..] => true,
            [0xFE, 0xFF, ..] => false,
            _ => return Ok(()),
        };
        while self.fill()? {
            if self.buffer.len() as u64 > limits::SUBTITLES_HELD {
                return Err(too_large("a UTF-16 subtitle file is too large to hold"));
            }
        }
        self.buffer = from_utf16(self.buffer.get(2..).unwrap_or(&[]), little);
        Ok(())
    }

    fn next(&mut self) -> io::Result<Option<String>> {
        if let Some(line) = self.again.take() {
            return Ok(Some(line));
        }
        if !self.started {
            self.start()?;
        }
        let mut searched = 0;
        let end = loop {
            let held = &self.buffer[self.at..];
            let found = held[searched..]
                .iter()
                .position(|byte| matches!(byte, b'\n' | b'\r'))
                .map(|found| found + searched);
            match found {
                // A return at the end of what is held may be half of a
                // `\r\n`.
                Some(end) if held[end] == b'\r' && end + 1 == held.len() && !self.ended => {
                    searched = end;
                }
                Some(end) => break Some(end),
                None => searched = held.len(),
            }
            if searched > CUE_BYTES {
                return Err(too_large(
                    "a line of the subtitle file is too long to be one",
                ));
            }
            if !self.fill()? {
                let held = &self.buffer[self.at..];
                if held.is_empty() {
                    return Ok(None);
                }
                if searched == held.len() {
                    break None;
                }
            }
        };
        let held = &self.buffer[self.at..];
        let (line, taken) = match end {
            Some(end) => {
                let pair = held[end] == b'\r' && held.get(end + 1) == Some(&b'\n');
                (&held[..end], end + 1 + usize::from(pair))
            }
            None => (held, held.len()),
        };
        let line = decode_text(line);
        if matches!(line, Cow::Owned(_)) {
            self.foreign += 1;
        }
        let line = line.into_owned();
        self.at += taken;
        Ok(Some(line))
    }

    fn warnings(&self) -> Vec<String> {
        match self.foreign {
            0 => Vec::new(),
            count => vec![format!(
                "the subtitle file is not UTF-8 throughout: {count} line(s) were read as Windows-1252"
            )],
        }
    }
}

fn too_large(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Adds a line to a cue's text, which `CUE_BYTES` bound.
fn add_line(text: &mut String, line: &str) -> io::Result<()> {
    if text.len() + line.len() >= CUE_BYTES {
        return Err(too_large("a subtitle cue's text is too long to hold"));
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(line);
    Ok(())
}

/// A time, `[hours:]minutes:seconds` with a fraction behind a dot or a
/// comma, in microseconds.
fn time(text: &str) -> Option<i64> {
    let (whole, fraction) = text.split_once(['.', ',']).unwrap_or((text, ""));
    let mut seconds = 0i64;
    let mut parts = 0;
    for part in whole.split(':') {
        let digits = part.trim();
        if digits.is_empty()
            || digits.len() > 9
            || !digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        seconds = seconds.checked_mul(60)?.checked_add(digits.parse().ok()?)?;
        parts += 1;
    }
    if !(2..=3).contains(&parts) {
        return None;
    }
    let mut micros = 0i64;
    let mut place = 100_000;
    for digit in fraction.trim_end().bytes() {
        if !digit.is_ascii_digit() {
            return None;
        }
        micros += i64::from(digit - b'0') * place;
        place /= 10;
    }
    let time = seconds.checked_mul(1_000_000)?.checked_add(micros)?;
    (time <= LATEST).then_some(time)
}

/// A line of times (`start --> end` and what follows).
fn times(line: &str) -> Option<(i64, i64, &str)> {
    let (start, rest) = line.split_once("-->")?;
    let rest = rest.trim_start();
    let (end, rest) = rest
        .split_once(|letter: char| letter.is_ascii_whitespace())
        .unwrap_or((rest, ""));
    Some((time(start.trim())?, time(end)?, rest.trim()))
}

/// The time as SubRip (`comma`) or WebVTT writes it.
fn stamp(micros: i64, comma: bool) -> String {
    let millis = (micros.max(0) + 500) / 1000;
    let (seconds, millis) = (millis / 1000, millis % 1000);
    format!(
        "{:02}:{:02}:{:02}{}{millis:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        if comma { ',' } else { '.' }
    )
}

/// What a cue is written with, in whole milliseconds; `None` for one
/// with nothing to show.
fn shown(cue: &Cue, lost: &mut Lost) -> bool {
    let blank = cue.runs.iter().all(|run| run.text.trim().is_empty());
    let millis = |micros: i64| (micros + 500) / 1000;
    if blank || millis(cue.end) <= millis(cue.start) || cue.end <= 0 {
        lost.mark(Loss::Empty);
        return false;
    }
    true
}

/// Reads a SubRip file. A cue runs from its line of times to the next:
/// numbers and empty lines between are the file's own.
pub struct SrtReader<'r> {
    lines: Lines<'r>,
    /// The times of the cue whose text comes next.
    begun: Option<(i64, i64, bool)>,
    pub lost: Lost,
    any: bool,
    /// The file numbers its cues: a number before a line of times is the
    /// file's, not the text's.
    numbered: bool,
}

impl<'r> SrtReader<'r> {
    pub fn new(input: Box<dyn Read + 'r>) -> SrtReader<'r> {
        SrtReader {
            lines: Lines::new(input),
            begun: None,
            lost: Lost::default(),
            any: false,
            numbered: false,
        }
    }

    /// The next cue, its markup still in its text: times, text.
    pub fn next_raw(&mut self) -> io::Result<Option<(i64, i64, String)>> {
        let mut text = String::new();
        // The text's last line, where it may be the next cue's number.
        let mut number_at = None;
        let mut said_anything = false;
        while let Some(line) = self.lines.next()? {
            if line.contains("-->")
                && let Some((start, end, more)) = times(&line)
            {
                let next = (start, end, !more.is_empty());
                let Some((start, end, placed)) = self.begun.replace(next) else {
                    self.any = true;
                    text.clear();
                    number_at = None;
                    continue;
                };
                if let Some(at) = number_at.filter(|_| self.numbered) {
                    text.truncate(at);
                }
                return Ok(Some(self.cue(start, end, placed, text)));
            }
            let trimmed = line.trim();
            let numbers = !trimmed.is_empty() && trimmed.bytes().all(|byte| byte.is_ascii_digit());
            if self.begun.is_none() {
                if !trimmed.is_empty() {
                    said_anything = true;
                    self.numbered = numbers;
                }
                continue;
            }
            if !trimmed.is_empty() {
                number_at = numbers.then_some(text.len());
            }
            if text.is_empty() && trimmed.is_empty() {
                continue;
            }
            add_line(&mut text, &line)?;
        }
        if let Some((start, end, placed)) = self.begun.take() {
            return Ok(Some(self.cue(start, end, placed, text)));
        }
        if !self.any && said_anything {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a SubRip file: it has no line of times (00:00:01,000 --> 00:00:02,000)",
            ));
        }
        Ok(None)
    }

    fn cue(&mut self, start: i64, end: i64, placed: bool, mut text: String) -> (i64, i64, String) {
        self.lost.next_cue();
        if placed {
            self.lost.mark(Loss::Placement);
        }
        let kept = text.trim_end().len();
        text.truncate(kept);
        (start, end, text)
    }

    pub fn next_cue(&mut self) -> io::Result<Option<Cue>> {
        let Some((start, end, text)) = self.next_raw()? else {
            return Ok(None);
        };
        Ok(Some(Cue {
            start,
            end,
            runs: srt_runs(&text, &mut self.lost),
            ..Cue::default()
        }))
    }

    /// Bytes read of the file so far.
    pub fn bytes_read(&self) -> u64 {
        self.lines.read
    }

    pub fn warnings(&self) -> Vec<String> {
        self.lines.warnings()
    }
}

/// Reads a WebVTT file.
pub struct VttReader<'r> {
    lines: Lines<'r>,
    /// The file's style sheets and regions, as they stand in it, once the
    /// first cue is read.
    pub header: String,
    begun: bool,
    pub lost: Lost,
    comments: u64,
    damaged: u64,
}

impl<'r> VttReader<'r> {
    pub fn new(input: Box<dyn Read + 'r>) -> VttReader<'r> {
        VttReader {
            lines: Lines::new(input),
            header: String::new(),
            begun: false,
            lost: Lost::default(),
            comments: 0,
            damaged: 0,
        }
    }

    fn begin(&mut self) -> io::Result<()> {
        self.begun = true;
        let first = self.lines.next()?.unwrap_or_default();
        let signed = first
            .strip_prefix("WEBVTT")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']));
        if !signed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a WebVTT file: it does not start with WEBVTT",
            ));
        }
        // The rest of the header is no cue's.
        while let Some(line) = self.lines.next()? {
            if line.contains("-->") {
                self.lines.again = Some(line);
                break;
            }
            if line.is_empty() {
                break;
            }
        }
        Ok(())
    }

    /// The lines to the next empty one.
    fn block(&mut self, keep: bool) -> io::Result<String> {
        let mut text = String::new();
        while let Some(line) = self.lines.next()? {
            if line.is_empty() {
                break;
            }
            if line.contains("-->") {
                self.lines.again = Some(line);
                break;
            }
            if keep {
                add_line(&mut text, &line)?;
            }
        }
        Ok(text)
    }

    pub fn next_cue(&mut self) -> io::Result<Option<Cue>> {
        if !self.begun {
            self.begin()?;
        }
        let mut id = String::new();
        loop {
            let Some(line) = self.lines.next()? else {
                return Ok(None);
            };
            if line.contains("-->") {
                let Some((start, end, settings)) = times(&line) else {
                    self.damaged += 1;
                    self.block(false)?;
                    id.clear();
                    continue;
                };
                let settings = settings.to_string();
                let text = self.block(true)?;
                self.lost.next_cue();
                return Ok(Some(Cue {
                    start,
                    end,
                    id,
                    settings,
                    runs: vtt_runs(&text, &mut self.lost),
                }));
            }
            // An identifier holds for the line after it alone.
            id.clear();
            let word = line.split([' ', '\t']).next().unwrap_or("");
            match word {
                "" => {}
                "NOTE" => {
                    self.comments += 1;
                    self.block(false)?;
                }
                "STYLE" | "REGION" if line.trim_end() == word => {
                    let block = self.block(true)?;
                    if self.header.len() + block.len() < CUE_BYTES {
                        self.header.push_str(&format!("{word}\n{block}\n\n"));
                    }
                }
                _ => id = line,
            }
        }
    }

    /// Bytes read of the file so far.
    pub fn bytes_read(&self) -> u64 {
        self.lines.read
    }

    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = self.lines.warnings();
        if self.damaged > 0 {
            warnings.push(format!(
                "{} cue(s) of the WebVTT file state no times that can be read and were passed over",
                self.damaged
            ));
        }
        warnings
    }

    /// The comments (`NOTE`) passed over, said as a loss.
    pub fn comments(&self) -> Option<String> {
        (self.comments > 0).then(|| format!("{} comment(s) (NOTE) were dropped", self.comments))
    }
}

/// Which of an event's fields are which.
struct EventFields {
    count: usize,
    start: usize,
    end: usize,
    style: Option<usize>,
}

/// Reads the events of a SubStation Alpha script.
pub struct AssReader<'r> {
    lines: Lines<'r>,
    fields: EventFields,
    styles: Styles,
    /// Whether an event named a style that was not read by then, and the
    /// styles that came after one did.
    unknown: bool,
    late: u64,
    pub lost: Lost,
    any: bool,
}

impl<'r> AssReader<'r> {
    pub fn new(input: Box<dyn Read + 'r>) -> AssReader<'r> {
        AssReader {
            lines: Lines::new(input),
            fields: EventFields {
                count: 10,
                start: 1,
                end: 2,
                style: Some(3),
            },
            styles: Styles::default(),
            unknown: false,
            late: 0,
            lost: Lost::default(),
            any: false,
        }
    }

    pub fn next_cue(&mut self) -> io::Result<Option<Cue>> {
        while let Some(line) = self.lines.next()? {
            let line = line.trim_start();
            if line.starts_with('[') {
                self.any = true;
                continue;
            }
            if self.styles.line(line) {
                self.late += u64::from(self.unknown);
                continue;
            }
            // The styles have a `Format` line too, without times.
            if let Some(format) = line.strip_prefix("Format:") {
                let names = field_names(format);
                if let (Some(start), Some(end)) = (place(&names, "Start"), place(&names, "End")) {
                    self.fields = EventFields {
                        count: names.len(),
                        start,
                        end,
                        style: place(&names, "Style"),
                    };
                }
                continue;
            }
            let Some(event) = line.strip_prefix("Dialogue:") else {
                continue;
            };
            let count = self.fields.count;
            let fields: Vec<&str> = event.splitn(count, ',').collect();
            let field = |at: usize| fields.get(at).and_then(|field| time(field.trim()));
            let (start, end) = (field(self.fields.start), field(self.fields.end));
            let style = self.fields.style.and_then(|at| fields.get(at));
            let style = style.copied().unwrap_or("");
            let (Some(start), Some(end), Some(text)) = (start, end, fields.get(count - 1)) else {
                continue;
            };
            self.unknown |= !self.styles.has(style);
            self.lost.next_cue();
            return Ok(Some(Cue {
                start,
                end,
                runs: ass_runs(text, style, &self.styles, &mut self.lost),
                ..Cue::default()
            }));
        }
        if !self.any {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a SubStation Alpha script: it has no sections ([Script Info], [Events])",
            ));
        }
        Ok(None)
    }

    /// Bytes read of the file so far.
    pub fn bytes_read(&self) -> u64 {
        self.lines.read
    }

    pub fn warnings(&self) -> Vec<String> {
        self.lines.warnings()
    }

    /// The styles stated too late to be used, said as a loss.
    pub fn late_styles(&self) -> Option<String> {
        (self.late > 0).then(|| {
            format!(
                "{} style(s) stated after lines of text were not applied to the lines before them",
                self.late
            )
        })
    }
}

/// Writes a SubRip file, a cue a call.
#[derive(Default)]
pub struct SrtWriter {
    number: u64,
    pub lost: Lost,
}

impl SrtWriter {
    pub fn cue(&mut self, cue: &Cue, output: &mut dyn Write) -> io::Result<()> {
        self.lost.next_cue();
        if !shown(cue, &mut self.lost) {
            return Ok(());
        }
        if !cue.settings.is_empty() {
            self.lost.mark(Loss::Placement);
        }
        if !cue.id.is_empty() && !cue.id.bytes().all(|byte| byte.is_ascii_digit()) {
            self.lost.mark(Loss::Identifiers);
        }
        let text = srt_text(&cue.runs, &mut self.lost);
        self.write(cue.start, cue.end, &text, output)
    }

    /// A cue whose text is SubRip already.
    pub fn raw(
        &mut self,
        start: i64,
        end: i64,
        text: &str,
        output: &mut dyn Write,
    ) -> io::Result<()> {
        let cue = Cue::plain(start, end, text);
        self.lost.next_cue();
        if !shown(&cue, &mut self.lost) {
            return Ok(());
        }
        let mut lines = String::with_capacity(text.len());
        for line in cue.text().split('\n') {
            if !lines.is_empty() {
                lines.push('\n');
            }
            lines.push_str(if line.trim().is_empty() {
                "\u{a0}"
            } else {
                line
            });
        }
        self.write(start, end, &lines, output)
    }

    fn write(
        &mut self,
        start: i64,
        end: i64,
        text: &str,
        output: &mut dyn Write,
    ) -> io::Result<()> {
        self.number += 1;
        write!(
            output,
            "{}\n{} --> {}\n{text}\n\n",
            self.number,
            stamp(start, true),
            stamp(end, true)
        )
    }
}

/// Writes a WebVTT file, a cue a call.
#[derive(Default)]
pub struct VttWriter {
    begun: bool,
    pub lost: Lost,
}

impl VttWriter {
    /// Writes the file's start, with the style sheets and regions of
    /// `header` (what `VttReader::header` or a Matroska track has).
    pub fn begin(&mut self, header: &str, output: &mut dyn Write) -> io::Result<()> {
        self.begun = true;
        output.write_all(b"WEBVTT\n\n")?;
        let body = header.strip_prefix("WEBVTT").unwrap_or(header).trim();
        if !body.is_empty() && !body.contains("-->") {
            write!(output, "{body}\n\n")?;
        }
        Ok(())
    }

    /// Ends the file: one without a cue is still one.
    pub fn finish(&mut self, header: &str, output: &mut dyn Write) -> io::Result<()> {
        if self.begun {
            return Ok(());
        }
        self.begin(header, output)
    }

    pub fn cue(&mut self, cue: &Cue, output: &mut dyn Write) -> io::Result<()> {
        if !self.begun {
            self.begin("", output)?;
        }
        self.lost.next_cue();
        if !shown(cue, &mut self.lost) {
            return Ok(());
        }
        let id = one_line(&cue.id);
        if !id.is_empty() {
            writeln!(output, "{id}")?;
        }
        let settings = one_line(&cue.settings);
        let space = if settings.is_empty() { "" } else { " " };
        let text = vtt_text(&cue.runs, &mut self.lost);
        write!(
            output,
            "{} --> {}{space}{settings}\n{text}\n\n",
            stamp(cue.start, false),
            stamp(cue.end, false)
        )
    }
}

/// An identifier or settings as one line that is not a line of times.
pub(super) fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
        .replace("-->", "")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srt(text: &[u8]) -> Vec<(i64, i64, String)> {
        let mut reader = SrtReader::new(Box::new(text));
        let mut cues = Vec::new();
        while let Some(cue) = reader.next_cue().unwrap() {
            cues.push((cue.start / 1000, cue.end / 1000, cue.text()));
        }
        cues
    }

    #[test]
    fn subrip_is_read_as_players_read_it() {
        let usual = b"1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\nthere\r\n\r\n2\r\n00:01:00,000 --> 00:01:01,000\r\nTwo\r\n";
        let wanted = vec![
            (1000, 2500, "Hello\nthere".to_string()),
            (60_000, 61_000, "Two".to_string()),
        ];
        assert_eq!(srt(usual), wanted);
        // No numbers, no empty lines, dots, no hours, returns alone, a mark.
        let loose = b"\xEF\xBB\xBF0:01.0 --> 0:02.5\rHello\rthere\r1:00 --> 1:01\rTwo";
        assert_eq!(srt(loose), wanted);
        // An empty line and a number inside the text stay.
        let inside = b"1\n00:00:00,000 --> 00:00:01,000\na\n\n42\nb\n\n2\n00:00:01,000 --> 00:00:02,000\n7\n";
        assert_eq!(srt(inside)[0].2, "a\n\n42\nb");
        assert_eq!(srt(inside)[1].2, "7");
        assert_eq!(srt(b"1\n0:00 --> 0:01\ncaf\xE9 \x93q\x94")[0].2, "café “q”");
        assert!(srt(b"").is_empty());
        assert!(
            SrtReader::new(Box::new(&b"no times"[..]))
                .next_cue()
                .is_err()
        );
    }

    #[test]
    fn utf_16_is_read_either_way_round() {
        let text = "1\n00:00:00,000 --> 00:00:01,000\nŻółć 字\n";
        for little in [true, false] {
            let mut bytes = if little {
                vec![0xFF, 0xFE]
            } else {
                vec![0xFE, 0xFF]
            };
            for unit in text.encode_utf16() {
                bytes.extend(if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            assert_eq!(srt(&bytes)[0].2, "Żółć 字");
        }
    }

    #[test]
    fn webvtt_is_read_and_written() {
        let text = "WEBVTT - title\nX: y\n\nSTYLE\n::cue { color: red }\n\nNOTE a\ncomment\n\nfirst\n00:01.000 --> 00:02.000 line:0 align:start\n<v Ann><i>Hi</i>\n\n\n01:00:00.000 --> 01:00:01.000\na &amp; b\n01:00:02.000 --> 01:00:03.000\nnext\n\nbad --> times\nx\n";
        let mut reader = VttReader::new(Box::new(text.as_bytes()));
        let mut cues = Vec::new();
        while let Some(cue) = reader.next_cue().unwrap() {
            cues.push(cue);
        }
        assert_eq!(cues.len(), 3);
        assert_eq!(
            (cues[0].id.as_str(), cues[0].settings.as_str()),
            ("first", "line:0 align:start")
        );
        assert_eq!(cues[1].text(), "a & b");
        assert_eq!(cues[2].start, 3_602_000_000);
        assert_eq!(reader.header, "STYLE\n::cue { color: red }\n\n");
        assert_eq!(reader.warnings().len(), 1);
        assert!(reader.comments().is_some());
        assert_eq!(reader.lost.count(Loss::Voices), 1);
        let mut out = Vec::new();
        let mut writer = VttWriter::default();
        writer.begin(&reader.header, &mut out).unwrap();
        for cue in &cues {
            writer.cue(cue, &mut out).unwrap();
        }
        let written = String::from_utf8(out).unwrap();
        assert_eq!(
            written,
            "WEBVTT\n\nSTYLE\n::cue { color: red }\n\nfirst\n00:00:01.000 --> 00:00:02.000 line:0 align:start\n<i>Hi</i>\n\n01:00:00.000 --> 01:00:01.000\na &amp; b\n\n01:00:02.000 --> 01:00:03.000\nnext\n\n"
        );
        assert!(
            VttReader::new(Box::new(&b"WEBVTTx\n"[..]))
                .next_cue()
                .is_err()
        );
    }

    #[test]
    fn scripts_give_text_and_times() {
        let text = "[Script Info]\n[V4+ Styles]\nFormat: Name, Fontsize\n[Events]\nFormat: Layer, Start, End, Style, Text\nComment: 0,0:00:00.00,0:00:01.00,D,no\nDialogue: 0,0:00:01.50,0:00:02.00,D,{\\b1}Hi, you\\Nthere\n";
        let mut reader = AssReader::new(Box::new(text.as_bytes()));
        let cue = reader.next_cue().unwrap().unwrap();
        assert_eq!((cue.start, cue.end), (1_500_000, 2_000_000));
        assert_eq!(cue.text(), "Hi, you\nthere");
        assert!(reader.next_cue().unwrap().is_none());
    }

    #[test]
    fn a_cue_with_nothing_to_show_is_left_out_and_counted() {
        let mut writer = SrtWriter::default();
        let mut out = Vec::new();
        for (start, end, text) in [
            (5, 5, "a"),
            (9_000_000, 1_000_000, "b"),
            (0, 1_000_000, " "),
        ] {
            writer.cue(&Cue::plain(start, end, text), &mut out).unwrap();
        }
        assert!(out.is_empty());
        assert_eq!(writer.lost.count(Loss::Empty), 3);
        writer.raw(0, 1_000_000, "a\n\nb", &mut out).unwrap();
        assert_eq!(
            out,
            "1\n00:00:00,000 --> 00:00:01,000\na\n\u{a0}\nb\n\n".as_bytes()
        );
    }

    #[test]
    fn hostile_files_fail_cleanly() {
        let long = vec![b'a'; CUE_BYTES * 2];
        assert!(SrtReader::new(Box::new(&long[..])).next_cue().is_err());
        let mut endless = b"0:00 --> 0:01\n".to_vec();
        for _ in 0..200_000 {
            endless.extend_from_slice(b"line of text\n");
        }
        assert!(SrtReader::new(Box::new(&endless[..])).next_cue().is_err());
        for bad in ["99999999999:00:00", "1:2:3:4", "::", "-1:00", "1:00,x"] {
            assert_eq!(time(bad), None, "{bad}");
        }
        assert_eq!(time("999999999:00:00"), None);
    }
}
