//! Subtitle cues between a page and the module: a muxer's text tracks
//! (`media.rs`) and the samples of an opened file's (`demux.rs`).
//!
//! Cues cross as UTF-8 text: each ends with a record separator (U+001E)
//! and its fields have a unit separator (U+001F) between them, two
//! characters no subtitle holds (the loader leaves them out of what it
//! is given). In: start, end (microseconds), identifier, settings, `m`
//! where the text is WebVTT markup or `t` where it is plain, text. Out:
//! start, end, identifier, settings, plain text, markup.

use sublime::io::isobmff::text::SampleReader;
use sublime::io::subtitle::{self, Cue, Form, Lost};
use sublime::limits;
use sublime::media::{Codec, Track, TrackKind, language};

const RECORD: char = '\u{1e}';
const UNIT: char = '\u{1f}';

/// The cues a page gives, in the order given.
pub fn read(bytes: &[u8]) -> Result<Vec<Cue>, String> {
    if bytes.len() as u64 > limits::SUBTITLES_HELD {
        return Err("too many cues at once: add them in parts".to_string());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "the cues are not UTF-8".to_string())?;
    let mut cues = Vec::new();
    for record in text.split_terminator(RECORD) {
        let fields: Vec<&str> = record.split(UNIT).collect();
        let [start, end, id, settings, kind, text] = fields.as_slice() else {
            return Err("a cue is not six fields".to_string());
        };
        let time = |field: &str| {
            let time: f64 = field.parse().ok()?;
            let within = time.is_finite() && time.abs() <= subtitle::LATEST as f64;
            within.then_some(time.round() as i64)
        };
        let (Some(start), Some(end)) = (time(start), time(end)) else {
            return Err("a cue's times are microseconds from the start of the file".to_string());
        };
        let mut cue = if *kind == "m" {
            Cue {
                start,
                end,
                runs: subtitle::vtt_runs(text, &mut Lost::default()),
                ..Cue::default()
            }
        } else {
            Cue::plain(start, end, text)
        };
        cue.id = id.to_string();
        cue.settings = settings.to_string();
        cues.push(cue);
    }
    Ok(cues)
}

fn write(cues: &[Cue]) -> Vec<u8> {
    let mut out = String::new();
    let mut lost = Lost::default();
    for cue in cues {
        let markup = subtitle::vtt_text(&cue.runs, &mut lost);
        out.push_str(&format!("{}{UNIT}{}", cue.start, cue.end));
        for field in [&cue.id, &cue.settings, &cue.text(), &markup] {
            out.push(UNIT);
            out.extend(
                field
                    .chars()
                    .filter(|letter| !matches!(*letter, RECORD | UNIT)),
            );
        }
        out.push(RECORD);
    }
    out.into_bytes()
}

/// The subtitle track that lines of `codec=` (`text`, the default, or
/// `webvtt`), `language=`, `name=`, `default=` and `forced=` describe.
pub fn track(text: &str) -> Result<Track, String> {
    let mut track = Track::new(1, TrackKind::Subtitle, Codec::Text, 1000);
    track.default = false;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("'{line}' is not key=value"))?;
        match key {
            "codec" => {
                track.codec = match value {
                    "text" => Codec::Text,
                    "webvtt" => Codec::WebVtt,
                    _ => {
                        return Err(format!(
                            "a subtitle track's codec is text or webvtt, not '{value}'"
                        ));
                    }
                }
            }
            "language" => {
                track.language = language::tidy(value)
                    .ok_or_else(|| format!("'{value}' is not a language (en, eng, pt-BR)"))?;
            }
            "name" => track.name = value.to_string(),
            "default" => track.default = value == "true",
            "forced" => track.forced = value == "true",
            _ => return Err(format!("unknown subtitle track option '{key}'")),
        }
    }
    Ok(track)
}

/// The cues of a text track's packets. `packets`: how many (32 bits),
/// for each its start and its end in microseconds (64-bit floats) and
/// its size (32 bits), then their bytes end to end, little-endian.
/// `sampled`: they are an MP4's samples; otherwise a Matroska file's
/// packets.
pub fn cues(track: &Track, sampled: bool, packets: &[u8]) -> Result<Vec<u8>, String> {
    let damaged = || "the packets are not laid out as they say".to_string();
    let (count, rest) = packets.split_first_chunk::<4>().ok_or_else(damaged)?;
    let count = u32::from_le_bytes(*count) as usize;
    let (rows, mut data) = count
        .checked_mul(20)
        .and_then(|length| rest.split_at_checked(length))
        .ok_or_else(damaged)?;
    let no_text = || {
        format!(
            "track {} is no subtitle track of text ({})",
            track.id,
            track.codec.name()
        )
    };
    let mut lost = Lost::default();
    let mut found = Vec::new();
    let mut reader = match sampled {
        true => Some(SampleReader::new(track).ok_or_else(no_text)?),
        false => None,
    };
    let dialect = track.codec.dialect().ok_or_else(no_text)?;
    let form = Form::new(dialect, &track.config);
    for row in rows.chunks_exact(20) {
        let real = |at: usize| {
            let mut field = [0u8; 8];
            field.copy_from_slice(&row[at..at + 8]);
            f64::from_le_bytes(field) as i64
        };
        let (start, end) = (real(0), real(8));
        let mut size = [0u8; 4];
        size.copy_from_slice(&row[16..20]);
        let (packet, after) = data
            .split_at_checked(u32::from_le_bytes(size) as usize)
            .ok_or_else(damaged)?;
        data = after;
        match &mut reader {
            Some(reader) => reader.sample(start, end, packet, &mut found),
            None => found.push(form.decode(packet, start, end, &mut lost)),
        }
    }
    if let Some(reader) = &mut reader {
        reader.finish(&mut found);
    }
    found.retain(|cue| !cue.runs.is_empty() && cue.end > cue.start);
    sublime::order::sort_by_key(&mut found, |cue| cue.start);
    Ok(write(&found))
}
