//! Input helpers shared by converters that parse a whole text document.

use std::io::Read;

use crate::converter::{ConvertError, Input, Location};
use crate::io::markdown::EventSink;

/// Reads the whole input as text, replacing NUL with U+FFFD as the
/// CommonMark specification requires for security. UTF-8 is read as it
/// is (a byte-order mark dropped), and UTF-16 by its byte-order mark;
/// anything else is Japanese if it reads as Japanese: in the encoding the
/// document declares (an HTML `charset`, an XML `encoding`), else the
/// more plausible of Shift_JIS, EUC-JP, and ISO-2022-JP. Input that is
/// none of these is refused with the line its first bad byte is on.
pub fn read_text_document(input: &mut Input<'_>) -> Result<String, ConvertError> {
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    let (text, nul_ruled_out) = match decode_text(bytes) {
        Ok(decoded) => decoded,
        Err((bytes, offset)) => {
            let newlines = bytes[..offset]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count();
            return Err(ConvertError::Malformed {
                location: Location {
                    line: newlines as u64 + 1,
                    column: 0,
                },
                message: "invalid UTF-8 (and not Japanese in Shift_JIS, EUC-JP, or ISO-2022-JP)"
                    .to_string(),
            });
        }
    };
    if !nul_ruled_out && text.contains('\0') {
        return Ok(text.replace('\0', "\u{FFFD}"));
    }
    Ok(text)
}

/// Plain text from `input` into `sink` as paragraphs, NUL replaced and
/// encodings read as `read_text_document` reads them. A file that is
/// UTF-8 all through is read a piece at a time, so a sink that writes as
/// it goes never holds the text whole; anything else (a pipe, UTF-16,
/// Japanese encodings, bytes to refuse) is read whole first.
pub fn read_plain_text(
    input: &mut Input<'_>,
    sink: &mut dyn EventSink<'_>,
) -> Result<(), ConvertError> {
    if let Some(has_nul) = streams_as_utf8(input)? {
        crate::io::text::reader::parse_reader(input, has_nul, sink)?;
        return Ok(());
    }
    let text = read_text_document(input)?;
    crate::io::text::reader::parse_transient(&text, sink);
    Ok(())
}

/// The bytes `streams_as_utf8` looks at in one piece.
const STREAM_PIECE_BYTES: usize = 256 * 1024;

/// Whether `input` is text `read_text_document` would hand back as it is
/// (but for a byte-order mark and NULs), and so can be read a piece at a
/// time instead: a rewindable input that is UTF-8 to its end and has no
/// ISO-2022-JP escape (one after a byte-order mark is text, as it is
/// there). `Some` says so, with whether a NUL is in it; `None` means read
/// it whole. Either way the input is back at its start.
fn streams_as_utf8(input: &mut Input<'_>) -> std::io::Result<Option<bool>> {
    let Input::Rewindable(reader) = input else {
        return Ok(None);
    };
    let mut piece = vec![0u8; STREAM_PIECE_BYTES];
    let mut kept = 0usize;
    let mut at_start = true;
    let mut marked = false;
    let mut has_nul = false;
    let streams = loop {
        let filled = kept + fill(&mut **reader, &mut piece[kept..])?;
        let at_end = filled < piece.len();
        let bytes = &piece[..filled];
        if at_start {
            marked = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
            at_start = false;
        }
        let valid = match std::str::from_utf8(bytes) {
            Ok(_) => filled,
            // A character cut by the end of the piece: the next has the rest.
            Err(error) if error.error_len().is_none() && !at_end => error.valid_up_to(),
            Err(_) => break false,
        };
        let controls = controls(&bytes[..valid]);
        has_nul |= controls.nul;
        if controls.iso_2022_jp && !marked {
            break false;
        }
        if at_end {
            break true;
        }
        // An escape in the last two bytes has not shown what follows it:
        // it is looked at again with the next piece.
        let cut_escape = bytes[..valid]
            .iter()
            .rev()
            .take(2)
            .position(|byte| *byte == 0x1B)
            .map(|from_end| valid - 1 - from_end);
        let keep_from = cut_escape.unwrap_or(valid);
        piece.copy_within(keep_from..filled, 0);
        kept = filled - keep_from;
    };
    reader.rewind()?;
    Ok(streams.then_some(has_nul))
}

/// Reads until `buffer` is full or the input ends; the bytes read.
fn fill(reader: &mut dyn Read, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// The two bytes that change how UTF-8 text is read: a NUL, replaced, and
/// the escape ISO-2022-JP switches to Japanese with, decoded.
struct Controls {
    /// A NUL comes before any such escape. Not looked for after one: the
    /// text is decoded then, and the decoded text is what counts.
    nul: bool,
    iso_2022_jp: bool,
}

/// One pass over `bytes` for both, a word at a time: most text has
/// neither byte.
fn controls(bytes: &[u8]) -> Controls {
    let mut from = 0usize;
    while let Some(relative) = crate::io::scan::find_either(&bytes[from..], 0x00, 0x1B) {
        let found = from + relative;
        if bytes[found] == 0x00 {
            return Controls {
                nul: true,
                iso_2022_jp: crate::io::cjk::has_iso_2022_jp_escape(&bytes[found..]),
            };
        }
        if crate::io::cjk::is_iso_2022_jp_escape(&bytes[found..]) {
            return Controls {
                nul: false,
                iso_2022_jp: true,
            };
        }
        from = found + 1;
    }
    Controls {
        nul: false,
        iso_2022_jp: false,
    }
}

/// Text from bytes in UTF-8, UTF-16 (by its mark), or a Japanese
/// encoding, and whether it is known to have no NUL; the bytes back, with
/// where UTF-8 failed, when none fits.
fn decode_text(bytes: Vec<u8>) -> Result<(String, bool), (Vec<u8>, usize)> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF])
        && let Ok(text) = std::str::from_utf8(rest)
    {
        return Ok((text.to_string(), false));
    }
    for (mark, big_endian) in [([0xFE, 0xFF], true), ([0xFF, 0xFE], false)] {
        if let Some(rest) = bytes.strip_prefix(&mark) {
            let units = rest.chunks(2).map(|pair| {
                let pair = [pair[0], *pair.get(1).unwrap_or(&0)];
                if big_endian {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                }
            });
            let text = char::decode_utf16(units)
                .map(|unit| unit.unwrap_or('\u{FFFD}'))
                .collect();
            return Ok((text, false));
        }
    }
    let (bytes, offset) = match String::from_utf8(bytes) {
        Ok(text) => {
            let controls = controls(text.as_bytes());
            // ISO-2022-JP is 7-bit, so it passes as UTF-8: read it by its escapes.
            if controls.iso_2022_jp {
                let decoded = crate::io::cjk::Encoding::Iso2022Jp.decode(text.as_bytes());
                return Ok((decoded, false));
            }
            return Ok((text, !controls.nul));
        }
        Err(error) => {
            let offset = error.utf8_error().valid_up_to();
            (error.into_bytes(), offset)
        }
    };
    let encoding = crate::io::cjk::declared(&bytes).or_else(|| crate::io::cjk::sniff(&bytes));
    match encoding {
        Some(encoding) => Ok((encoding.decode(&bytes), false)),
        None => Err((bytes, offset)),
    }
}

/// The bytes read to find a CSV input's delimiter: enough for its first
/// records.
const SNIFF_BYTES: usize = 64 * 1024;

/// The delimiter delimited text is written with: `--delimiter`'s for
/// comma-separated output (CSV), else the format's own (TSV's tab).
pub fn written_delimiter(format_delimiter: u8, context: &crate::event::Context<'_>) -> u8 {
    match context.options.delimiter {
        Some(delimiter) if format_delimiter == b',' => delimiter,
        _ => format_delimiter,
    }
}

/// What delimited input is read through once its first bytes have been
/// looked at: those bytes and then the rest, decoded from Shift_JIS or
/// EUC-JP when they are Japanese.
pub type HeadAndRest<'a> = Box<dyn Read + Send + 'a>;

/// Delimited input and the delimiter to read it with: TSV's tab, or for
/// CSV `--delimiter`'s, else the one its first records use (a semicolon
/// export reads as one). Input that is not UTF-8 but reads as Japanese
/// (Shift_JIS, as Excel saves a Japanese CSV, or EUC-JP) is decoded as it
/// is read. A rewindable UTF-8 input is rewound after the look and handed
/// back as it was; anything else comes back as the bytes read first and
/// then the rest, held in `rest`. Either way the readers see an `Input`,
/// the type they are compiled and tuned for.
pub fn delimited_input<'a: 'b, 'b>(
    mut input: Input<'a>,
    format_delimiter: u8,
    context: &crate::event::Context<'_>,
    rest: &'b mut Option<HeadAndRest<'a>>,
) -> std::io::Result<(u8, Input<'b>)> {
    let mut head = Vec::new();
    let whole = (&mut input)
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut head)?
        < SNIFF_BYTES;
    let encoding = match std::str::from_utf8(&head) {
        Ok(_) if crate::io::cjk::has_iso_2022_jp_escape(&head) => {
            Some(crate::io::cjk::Encoding::Iso2022Jp)
        }
        Ok(_) => None,
        // Cut at the end of the sample: still UTF-8.
        Err(error) if error.error_len().is_none() && !whole => None,
        Err(_) => crate::io::cjk::sniff(&head),
    };
    let delimiter = match (format_delimiter, context.options.delimiter) {
        (b',', Some(delimiter)) => delimiter,
        (b',', None) => {
            let sample = match encoding {
                Some(encoding) => encoding.decode(&head).into_bytes(),
                None => head.clone(),
            };
            crate::io::csv::sniff_delimiter(&sample, whole)
        }
        (other, _) => other,
    };
    let Some(encoding) = encoding else {
        return Ok(match input {
            Input::Rewindable(reader) => {
                reader.rewind()?;
                (delimiter, shorten(Input::Rewindable(reader)))
            }
            stream => {
                let chained = rest.insert(Box::new(std::io::Cursor::new(head).chain(stream)));
                (delimiter, Input::Stream(&mut **chained))
            }
        });
    };
    let source = std::io::Cursor::new(head).chain(input);
    let decoded: HeadAndRest<'a> = match encoding {
        // ISO-2022-JP keeps a mode across the text: decoded whole.
        crate::io::cjk::Encoding::Iso2022Jp => {
            let mut bytes = Vec::new();
            let mut source = source;
            source.read_to_end(&mut bytes)?;
            Box::new(std::io::Cursor::new(encoding.decode(&bytes).into_bytes()))
        }
        _ => Box::new(crate::io::cjk::Utf8Reader::new(source, encoding)),
    };
    let reader = rest.insert(decoded);
    Ok((delimiter, Input::Stream(&mut **reader)))
}

/// `input` decoded as it is read when it is Japanese rather than UTF-8:
/// in the encoding its first bytes declare (an XML `encoding`), else the
/// one they read as. UTF-8 input comes back as it was (rewound, or its
/// first bytes and then the rest).
pub fn decoded_input<'a: 'b, 'b>(
    mut input: Input<'a>,
    rest: &'b mut Option<HeadAndRest<'a>>,
) -> std::io::Result<Input<'b>> {
    let mut head = Vec::new();
    let whole = (&mut input)
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut head)?
        < SNIFF_BYTES;
    let encoding = match std::str::from_utf8(&head) {
        Ok(_) => crate::io::cjk::declared(&head)
            .filter(|_| head.iter().any(|byte| *byte >= 0x80 || *byte == 0x1B))
            .or_else(|| {
                crate::io::cjk::has_iso_2022_jp_escape(&head)
                    .then_some(crate::io::cjk::Encoding::Iso2022Jp)
            }),
        Err(error) if error.error_len().is_none() && !whole => None,
        Err(_) => crate::io::cjk::declared(&head).or_else(|| crate::io::cjk::sniff(&head)),
    };
    let Some(encoding) = encoding else {
        return Ok(match input {
            Input::Rewindable(reader) => {
                reader.rewind()?;
                shorten(Input::Rewindable(reader))
            }
            stream => {
                let chained = rest.insert(Box::new(std::io::Cursor::new(head).chain(stream)));
                Input::Stream(&mut **chained)
            }
        });
    };
    let source = std::io::Cursor::new(head).chain(input);
    let decoded: HeadAndRest<'a> = match encoding {
        crate::io::cjk::Encoding::Iso2022Jp => {
            let mut bytes = Vec::new();
            let mut source = source;
            source.read_to_end(&mut bytes)?;
            Box::new(std::io::Cursor::new(encoding.decode(&bytes).into_bytes()))
        }
        _ => Box::new(crate::io::cjk::Utf8Reader::new(source, encoding)),
    };
    let reader = rest.insert(decoded);
    Ok(Input::Stream(&mut **reader))
}

/// `input` for a shorter lifetime (a reborrow of what it reads from): the
/// match rebuilds it so its trait object may coerce to the shorter one.
#[allow(clippy::needless_match)]
fn shorten<'a: 'b, 'b>(input: Input<'a>) -> Input<'b> {
    match input {
        Input::Stream(reader) => Input::Stream(reader),
        Input::Rewindable(reader) => Input::Rewindable(reader),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::io::markdown::Event;

    /// The events of `bytes` read whole, the way every text reader did.
    fn whole(bytes: &[u8]) -> Result<Vec<Event<'static>>, String> {
        let mut source: &[u8] = bytes;
        let mut input = Input::Stream(&mut source);
        let text = read_text_document(&mut input).map_err(|error| error.to_string())?;
        let mut events: Vec<Event<'static>> = Vec::new();
        crate::io::text::reader::parse_transient(&text, &mut events);
        Ok(events)
    }

    /// The events of `bytes` as a file gives them, and whether they were
    /// read a piece at a time.
    fn from_file(bytes: &[u8]) -> (Result<Vec<Event<'static>>, String>, bool) {
        let mut cursor = Cursor::new(bytes);
        let mut input = Input::Rewindable(&mut cursor);
        let streamed = streams_as_utf8(&mut input).unwrap().is_some();
        let mut events: Vec<Event<'static>> = Vec::new();
        let result = read_plain_text(&mut input, &mut events).map_err(|error| error.to_string());
        (result.map(|()| events), streamed)
    }

    fn padded(before: usize, middle: &[u8]) -> Vec<u8> {
        let mut bytes = vec![b'x'; before];
        bytes.extend_from_slice(middle);
        bytes.extend_from_slice("\nafter é\n".repeat(40_000).as_bytes());
        bytes
    }

    #[test]
    fn a_file_reads_as_the_whole_text_does() {
        let piece = STREAM_PIECE_BYTES;
        let mut cases: Vec<(Vec<u8>, bool)> = vec![
            (b"".to_vec(), true),
            (b"one\r\ntwo\n\nthree".to_vec(), true),
            (b"\xEF\xBB\xBFmarked\n".to_vec(), true),
            (b"\xEF\xBB\xBF\xEF\xBB\xBFtwice\n".to_vec(), true),
            (b"\xEF\xBB\xBFa \x1B$B!!\x1B(B b\n".to_vec(), true),
            (b"\xEF\xBB\xBFbad \xFF\n".to_vec(), false),
            (b"a\0b\n\0\n".to_vec(), true),
            (b"ansi \x1B[1m \x1B$ \x1B( \x1B".to_vec(), true),
            (b"jis \x1B$B!!\x1B(B\n".to_vec(), false),
            (b"nul \0 then jis \x1B$B!!\x1B(B\n".to_vec(), false),
            (b"\xFF\xFEo\0n\0e\0\n\0".to_vec(), false),
            (b"\xFE\xFF\0o\0n\0e\0\n".to_vec(), false),
            (b"cut \xE3\x81".to_vec(), false),
            (b"bad \xFF byte\n".to_vec(), false),
        ];
        // A character, an escape, a NUL and a line ending across the end
        // of a piece, at every offset.
        for shift in 0..6 {
            let before = piece - 4 + shift;
            cases.push((padded(before, "日本語\r\n".as_bytes()), true));
            cases.push((padded(before, b"\x1B$B!!\x1B(B"), false));
            cases.push((padded(before, b"\x1B[0m\x1B$\x1B"), true));
            cases.push((padded(before, b"\0\0\r\n\r\n"), true));
            cases.push((padded(before, b"\xFF"), false));
        }
        cases.push((vec![b'z'; piece], true));
        cases.push((vec![b'z'; piece * 2], true));
        for (bytes, streams) in cases {
            let label = String::from_utf8_lossy(&bytes[..bytes.len().min(24)]).into_owned();
            let (events, streamed) = from_file(&bytes);
            assert_eq!(streamed, streams, "{label:?} ({} bytes)", bytes.len());
            assert_eq!(events, whole(&bytes), "{label:?} ({} bytes)", bytes.len());
        }
    }

    #[test]
    fn a_pipe_is_read_whole() {
        let mut source: &[u8] = b"one\n";
        let mut input = Input::Stream(&mut source);
        assert_eq!(streams_as_utf8(&mut input).unwrap(), None);
    }

    #[test]
    fn nul_and_escape_are_found_in_one_pass() {
        let found = controls(b"plain text");
        assert!(!found.nul && !found.iso_2022_jp);
        let found = controls(b"a\0b \x1B[0m");
        assert!(found.nul && !found.iso_2022_jp);
        let found = controls(b"a\0b \x1B$B");
        assert!(found.nul && found.iso_2022_jp);
        let found = controls(b"\x1B(J then \0");
        assert!(found.iso_2022_jp);
    }
}
