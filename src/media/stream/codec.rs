//! Codec identifiers, and the one table that maps them to a Matroska
//! CodecID and an MP4 sample-entry fourcc, both ways.

use crate::io::subtitle::Dialect;

/// What a track's packets are coded with.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Codec {
    Vp8,
    Vp9,
    Av1,
    H264,
    Hevc,
    Mpeg2Video,
    Mpeg4Visual,
    Theora,
    Opus,
    Vorbis,
    Flac,
    Aac,
    Mp3,
    Mp2,
    Ac3,
    Eac3,
    Alac,
    /// Text subtitles, one cue a packet.
    SubRip,
    WebVtt,
    Ass,
    /// Anything else, by its Matroska CodecID (`A_DTS`) or, for a codec
    /// Matroska does not name, `MP4/` and the sample entry's fourcc.
    Other(String),
}

/// One row: the codec, its name for messages, its Matroska CodecID, its
/// MP4 sample-entry fourcc.
type Row = (Codec, &'static str, Option<&'static str>, Option<[u8; 4]>);

const TABLE: [Row; 20] = [
    (Codec::Vp8, "VP8", Some("V_VP8"), Some(*b"vp08")),
    (Codec::Vp9, "VP9", Some("V_VP9"), Some(*b"vp09")),
    (Codec::Av1, "AV1", Some("V_AV1"), Some(*b"av01")),
    (
        Codec::H264,
        "H.264",
        Some("V_MPEG4/ISO/AVC"),
        Some(*b"avc1"),
    ),
    (
        Codec::Hevc,
        "HEVC",
        Some("V_MPEGH/ISO/HEVC"),
        Some(*b"hvc1"),
    ),
    (Codec::Mpeg2Video, "MPEG-2 video", Some("V_MPEG2"), None),
    (
        Codec::Mpeg4Visual,
        "MPEG-4 Visual",
        Some("V_MPEG4/ISO/ASP"),
        Some(*b"mp4v"),
    ),
    (Codec::Theora, "Theora", Some("V_THEORA"), None),
    (Codec::Opus, "Opus", Some("A_OPUS"), Some(*b"Opus")),
    (Codec::Vorbis, "Vorbis", Some("A_VORBIS"), None),
    (Codec::Flac, "FLAC", Some("A_FLAC"), Some(*b"fLaC")),
    (Codec::Aac, "AAC", Some("A_AAC"), Some(*b"mp4a")),
    (Codec::Mp3, "MP3", Some("A_MPEG/L3"), Some(*b".mp3")),
    (Codec::Mp2, "MPEG audio layer II", Some("A_MPEG/L2"), None),
    (Codec::Ac3, "AC-3", Some("A_AC3"), Some(*b"ac-3")),
    (Codec::Eac3, "E-AC-3", Some("A_EAC3"), Some(*b"ec-3")),
    (Codec::Alac, "ALAC", Some("A_ALAC"), Some(*b"alac")),
    (Codec::SubRip, "SubRip text", Some("S_TEXT/UTF8"), None),
    (
        Codec::WebVtt,
        "WebVTT",
        Some("S_TEXT/WEBVTT"),
        Some(*b"wvtt"),
    ),
    (Codec::Ass, "ASS subtitles", Some("S_TEXT/ASS"), None),
];

/// The prefix of an `Other` codec known only by an MP4 fourcc.
const MP4_PREFIX: &str = "MP4/";

impl Codec {
    /// The form of text a packet of the codec holds; `None` for what is
    /// not text.
    pub fn dialect(&self) -> Option<Dialect> {
        match self {
            Codec::SubRip => Some(Dialect::SubRip),
            Codec::WebVtt => Some(Dialect::WebVtt),
            Codec::Ass => Some(Dialect::Ass),
            Codec::Other(id) if id == "S_TEXT/SSA" => Some(Dialect::Ass),
            _ => None,
        }
    }

    fn row(&self) -> Option<&'static Row> {
        TABLE.iter().find(|row| row.0 == *self)
    }

    /// The codec as a message names it.
    pub fn name(&self) -> &str {
        match (self.row(), self) {
            (Some(row), _) => row.1,
            (None, Codec::Other(id)) => id,
            (None, _) => "unknown",
        }
    }

    /// The Matroska CodecID, when Matroska names the codec.
    pub fn matroska(&self) -> Option<&str> {
        match (self.row(), self) {
            (Some(row), _) => row.2,
            (None, Codec::Other(id)) if !id.starts_with(MP4_PREFIX) => Some(id),
            _ => None,
        }
    }

    /// The codec a Matroska CodecID names. AAC's older ids carry the
    /// profile after a slash (`A_AAC/MPEG4/LC`).
    pub fn from_matroska(id: &str) -> Codec {
        if id.starts_with("A_AAC") {
            return Codec::Aac;
        }
        // WebM's ids for WebVTT say what the text is for; one for a
        // program (`D_WEBVTT/METADATA`) is no subtitle.
        if matches!(
            id,
            "D_WEBVTT/SUBTITLES" | "D_WEBVTT/CAPTIONS" | "D_WEBVTT/DESCRIPTIONS"
        ) {
            return Codec::WebVtt;
        }
        match TABLE.iter().find(|row| row.2 == Some(id)) {
            Some(row) => row.0.clone(),
            None => Codec::Other(id.to_string()),
        }
    }

    /// The MP4 sample-entry fourcc, when MP4 has one for the codec.
    pub fn fourcc(&self) -> Option<[u8; 4]> {
        match (self.row(), self) {
            (Some(row), _) => row.3,
            (None, Codec::Other(id)) => {
                let code = id.strip_prefix(MP4_PREFIX)?;
                code.as_bytes().try_into().ok()
            }
            _ => None,
        }
    }

    /// The codec an MP4 sample-entry fourcc names. Several fourccs name
    /// one codec (`avc3`, `hev1`: parameter sets in the stream).
    pub fn from_fourcc(fourcc: [u8; 4]) -> Codec {
        let canonical = match &fourcc {
            b"avc3" => *b"avc1",
            b"hev1" => *b"hvc1",
            other => *other,
        };
        match TABLE.iter().find(|row| row.3 == Some(canonical)) {
            Some(row) => row.0.clone(),
            None => {
                let code = String::from_utf8_lossy(&fourcc);
                Codec::Other(format!("{MP4_PREFIX}{code}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_maps_back_to_its_codec() {
        for (codec, _, matroska, fourcc) in &TABLE {
            if let Some(id) = matroska {
                assert_eq!(Codec::from_matroska(id), *codec);
                assert_eq!(codec.matroska(), Some(*id));
            }
            if let Some(code) = fourcc {
                assert_eq!(Codec::from_fourcc(*code), *codec);
                assert_eq!(codec.fourcc(), Some(*code));
            }
        }
    }

    #[test]
    fn unknown_ids_survive_the_round_trip() {
        let dts = Codec::from_matroska("A_DTS");
        assert_eq!(dts.matroska(), Some("A_DTS"));
        assert_eq!(dts.fourcc(), None);
        let odd = Codec::from_fourcc(*b"dtsc");
        assert_eq!(odd.fourcc(), Some(*b"dtsc"));
        assert_eq!(odd.matroska(), None);
        assert_eq!(Codec::from_fourcc(*b"hev1"), Codec::Hevc);
        assert_eq!(Codec::from_matroska("A_AAC/MPEG4/LC"), Codec::Aac);
    }
}
