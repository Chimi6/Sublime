//! Cues as the packets Matroska and WebM hold them in. A SubRip packet is
//! its text. A WebVTT packet is, in the stream model as in WebM, the
//! cue's identifier, a line end, its settings, a line end, and its text;
//! Matroska's own form keeps the first two beside the block, and its
//! reader and writer convert. A SubStation Alpha packet is an event's
//! fields, the times left out.

use super::files::one_line;
use super::{CUE_BYTES, Cue, Dialect, Loss, Lost, decode_text, srt_text, vtt_text};

/// The three parts of a WebVTT packet: identifier, settings, text.
pub fn split_webvtt(packet: &str) -> (&str, &str, &str) {
    let (id, rest) = packet.split_once('\n').unwrap_or((packet, ""));
    let (settings, text) = rest.split_once('\n').unwrap_or((rest, ""));
    (
        id.trim_end_matches('\r'),
        settings.trim_end_matches('\r'),
        text,
    )
}

/// The cue a packet of `dialect` holds, shown from `start` to `end`
/// (microseconds).
pub fn decode(dialect: Dialect, packet: &[u8], start: i64, end: i64, lost: &mut Lost) -> Cue {
    lost.next_cue();
    let packet = match packet.get(..CUE_BYTES) {
        Some(head) => {
            lost.mark(Loss::Cut);
            head
        }
        None => packet,
    };
    let text = decode_text(packet);
    let mut cue = Cue {
        start,
        end,
        ..Cue::default()
    };
    let text = match dialect {
        Dialect::SubRip => &text,
        Dialect::WebVtt => {
            let (id, settings, text) = split_webvtt(&text);
            cue.id = id.to_string();
            cue.settings = settings.to_string();
            text
        }
        // ReadOrder, Layer, Style, Name, three margins, Effect, Text.
        Dialect::Ass => text.splitn(9, ',').nth(8).unwrap_or(""),
    };
    cue.runs = dialect.runs(text, lost);
    cue
}

/// The packet of `cue` in SubRip or WebVTT (which SubStation Alpha is
/// written as: it is not written here).
pub fn encode(dialect: Dialect, cue: &Cue, lost: &mut Lost) -> Vec<u8> {
    match dialect {
        Dialect::SubRip => {
            if !cue.settings.is_empty() {
                lost.mark(Loss::Placement);
            }
            if !cue.id.is_empty() && !cue.id.bytes().all(|byte| byte.is_ascii_digit()) {
                lost.mark(Loss::Identifiers);
            }
            srt_text(&cue.runs, lost).into_bytes()
        }
        Dialect::WebVtt | Dialect::Ass => encode_webvtt(cue, lost),
    }
}

/// The WebVTT packet of `cue`.
pub fn encode_webvtt(cue: &Cue, lost: &mut Lost) -> Vec<u8> {
    let id = one_line(&cue.id);
    let settings = one_line(&cue.settings);
    let text = vtt_text(&cue.runs, lost);
    format!("{id}\n{settings}\n{text}").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_cross_between_the_dialects() {
        let mut lost = Lost::default();
        let cue = decode(
            Dialect::WebVtt,
            b"a\nline:0\n<i>x</i> &lt;",
            1,
            2,
            &mut lost,
        );
        assert_eq!((cue.id.as_str(), cue.settings.as_str()), ("a", "line:0"));
        assert_eq!(
            encode(Dialect::WebVtt, &cue, &mut lost),
            b"a\nline:0\n<i>x</i> &lt;"
        );
        assert_eq!(lost, Lost::default());
        assert_eq!(encode(Dialect::SubRip, &cue, &mut lost), b"<i>x</i> <");
        assert_eq!(lost.count(Loss::Placement), 1);
        let ass = decode(
            Dialect::Ass,
            b"0,0,Default,,0,0,0,,Hi, {\\i1}you",
            1,
            2,
            &mut lost,
        );
        assert_eq!(ass.text(), "Hi, you");
        for short in [&b""[..], b"\n", b"x", b"\xFF\xFE"] {
            for dialect in [Dialect::SubRip, Dialect::WebVtt, Dialect::Ass] {
                decode(dialect, short, 0, 0, &mut lost);
            }
        }
    }
}
