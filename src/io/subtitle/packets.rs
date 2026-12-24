//! Cues as the packets Matroska and WebM hold them in. A SubRip packet is
//! its text. A WebVTT packet is, in the stream model as in WebM, the
//! cue's identifier, a line end, its settings, a line end, and its text;
//! Matroska's own form keeps the first two beside the block, and its
//! reader and writer convert. A SubStation Alpha packet is an event's
//! fields, the times left out.

use super::files::one_line;
use super::{
    CUE_BYTES, Cue, Dialect, Loss, Lost, Styles, ass_runs, decode_text, srt_runs, srt_text,
    vtt_runs, vtt_text,
};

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

/// What the packets of a track are read with: the format they are in,
/// and the styles SubStation Alpha states ahead of them.
pub struct Form {
    pub dialect: Dialect,
    styles: Styles,
}

impl Form {
    /// The form of a track whose private data (the start of the script or
    /// the file) is `private`.
    pub fn new(dialect: Dialect, private: &[u8]) -> Form {
        let styles = match dialect {
            Dialect::Ass => Styles::read(&decode_text(private)),
            _ => Styles::default(),
        };
        Form { dialect, styles }
    }

    /// The cue a packet holds, shown from `start` to `end`
    /// (microseconds).
    pub fn decode(&self, packet: &[u8], start: i64, end: i64, lost: &mut Lost) -> Cue {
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
        cue.runs = match self.dialect {
            Dialect::SubRip => srt_runs(&text, lost),
            Dialect::WebVtt => {
                let (id, settings, text) = split_webvtt(&text);
                cue.id = id.to_string();
                cue.settings = settings.to_string();
                vtt_runs(text, lost)
            }
            Dialect::Ass => {
                // ReadOrder, Layer, Style, Name, three margins, Effect,
                // Text.
                let mut fields = text.splitn(9, ',');
                let style = fields.nth(2).unwrap_or("");
                let text = fields.nth(5).unwrap_or("");
                ass_runs(text, style, &self.styles, lost)
            }
        };
        cue
    }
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
        let read = |dialect, packet: &[u8], lost: &mut Lost| {
            let head = b"Style: Loud,A,1,&HFFFFFF,0,0,0,1,0";
            Form::new(dialect, head).decode(packet, 1, 2, lost)
        };
        let cue = read(Dialect::WebVtt, b"a\nline:0\n<i>x</i> &lt;", &mut lost);
        assert_eq!((cue.id.as_str(), cue.settings.as_str()), ("a", "line:0"));
        assert_eq!(
            encode(Dialect::WebVtt, &cue, &mut lost),
            b"a\nline:0\n<i>x</i> &lt;"
        );
        assert_eq!(lost, Lost::default());
        assert_eq!(encode(Dialect::SubRip, &cue, &mut lost), b"<i>x</i> <");
        assert_eq!(lost.count(Loss::Placement), 1);
        let ass = read(
            Dialect::Ass,
            b"0,0,Loud,,0,0,0,,Hi, {\\b\\i1}you",
            &mut lost,
        );
        assert_eq!(
            encode(Dialect::SubRip, &ass, &mut lost),
            b"<b>Hi, </b><b><i>you</i></b>"
        );
        for short in [&b""[..], b"\n", b"x", b"\xFF\xFE"] {
            for dialect in [Dialect::SubRip, Dialect::WebVtt, Dialect::Ass] {
                read(dialect, short, &mut lost);
            }
        }
    }
}
