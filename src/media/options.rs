//! What a stream copy may be asked to do on the way, whatever the
//! containers: leave tracks out, remove tags, turn the picture, cut a
//! stretch, and choose where the index goes. One struct for every
//! container's converters, so a flag means the same for each.

use super::language;

/// Where a written file's index goes, for containers that have the
/// choice (`--layout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Layout {
    /// Before the media: the file plays while it is still arriving.
    #[default]
    FastStart,
    /// After the media.
    End,
    /// In pieces through the file, each with its own index.
    Fragmented,
}

impl Layout {
    pub const ALL: [Layout; 3] = [Layout::FastStart, Layout::End, Layout::Fragmented];

    pub fn name(&self) -> &'static str {
        match self {
            Layout::FastStart => "faststart",
            Layout::End => "end",
            Layout::Fragmented => "fragmented",
        }
    }

    pub fn parse(text: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|layout| layout.name() == text)
    }
}

/// What the sound of an M4A file is written as (`--codec`): the same
/// call does the same whichever build runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AudioCodec {
    /// The build's own choice: AAC encoded where the audio family is,
    /// a FLAC file's frames copied where only the media family is; a
    /// copy that is never encoded (`remux`) copies.
    #[default]
    Auto,
    /// The source's stream as it is, never encoded.
    Copy,
    /// AAC: encoded, or copied where the source is AAC already.
    Aac,
    /// FLAC, lossless: copied where the source is FLAC, else encoded.
    Flac,
}

impl AudioCodec {
    pub const ALL: [AudioCodec; 4] = [
        AudioCodec::Auto,
        AudioCodec::Copy,
        AudioCodec::Aac,
        AudioCodec::Flac,
    ];

    pub fn name(&self) -> &'static str {
        match self {
            AudioCodec::Auto => "auto",
            AudioCodec::Copy => "copy",
            AudioCodec::Aac => "aac",
            AudioCodec::Flac => "flac",
        }
    }

    pub fn parse(text: &str) -> Option<AudioCodec> {
        AudioCodec::ALL
            .into_iter()
            .find(|codec| codec.name() == text)
    }
}

/// The options of a stream copy. Times are microseconds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyOptions {
    pub no_audio: bool,
    pub no_video: bool,
    pub no_subtitles: bool,
    /// The one audio track to keep, counted from 1.
    pub audio_track: Option<u32>,
    pub strip_metadata: bool,
    /// Degrees clockwise: 90, 180 or 270.
    pub rotate: Option<u16>,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub layout: Option<Layout>,
    /// Drop a stream the target container cannot hold, with a loss for
    /// each, where the copy would otherwise be refused
    /// (`StreamsUnsupported`).
    pub drop_unsupported: bool,
    /// What the sound of an M4A file is written as (`--codec`).
    pub codec: Option<AudioCodec>,
    /// Which of a file's text subtitle tracks is taken out as a subtitle
    /// file, counted from 1 (`--subtitle-track`).
    pub subtitle_track: Option<u32>,
    /// Subtitle files to put into the file written, a track each
    /// (`--subtitles`).
    pub subtitles: Vec<SubtitleFile>,
}

/// A subtitle file that becomes a track, and what is said of the track.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubtitleFile {
    /// The file's name, for messages and for its extension, which says
    /// what it is.
    pub file: String,
    pub bytes: Vec<u8>,
    /// ISO 639-2 or a BCP 47 tag.
    pub language: Option<String>,
    /// The track's title.
    pub name: String,
    pub default: bool,
    pub forced: bool,
}

/// What `--subtitles` is given: a file's path, and behind it, each after
/// a comma, what is said of its track: `language=`, `name=`, `default`,
/// `forced`. Without a language the file's name gives it
/// (`film.en.srt`, `film.pt-BR.vtt`). The bytes are the caller's to read.
pub fn parse_subtitles(text: &str) -> Option<SubtitleFile> {
    let mut found = SubtitleFile::default();
    let mut rest = text;
    while let Some((before, part)) = rest.rsplit_once(',') {
        match part.split_once('=') {
            Some(("language", tag)) => found.language = Some(language::tidy(tag)?),
            Some(("name", name)) => found.name = name.to_string(),
            None if part == "default" => found.default = true,
            None if part == "forced" => found.forced = true,
            // A comma of the path's own.
            _ => break,
        }
        rest = before;
    }
    found.file = rest.to_string();
    found.read_name();
    (!found.file.is_empty()).then_some(found)
}

impl SubtitleFile {
    /// Takes from the file's name what was not said of its track: the
    /// language (`film.en.srt`), and with it `forced`
    /// (`film.en.forced.srt`).
    pub fn read_name(&mut self) {
        if self.language.is_some() {
            return;
        }
        let path = self.file.as_str();
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let mut parts = name.rsplit('.').skip(1);
        // `film.en.forced.srt`: the part before the last says it too.
        let last = parts.next().unwrap_or("");
        let tag = if matches!(last, "forced" | "sdh" | "cc" | "default") {
            self.forced |= last == "forced";
            parts.next().unwrap_or("")
        } else {
            last
        };
        // A file named by its language alone has no other part.
        let named = parts.next().is_some() && language::three_letters(tag).is_some();
        self.language = language::tidy(tag).filter(|_| named);
    }
}

/// A stream of the source that the target container cannot hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedStream {
    /// The stream's place among the source's tracks, from 0: its index
    /// in what `probe` lists.
    pub index: usize,
    /// `video`, `audio` or `subtitle`.
    pub kind: &'static str,
    /// The codec as `probe` names it (`h264`, `vorbis`).
    pub codec: String,
    /// The ids of the containers written here that hold the stream as it
    /// is (`mkv`, `mp4`, `mov`); empty when none does.
    pub holdable_in: Vec<&'static str>,
}

/// Why a stream copy was refused: the target container cannot hold
/// these streams of the source, and dropping one was not asked for; or
/// (`nothing_left`) it was asked for, these were dropped, and no stream
/// was left to write.
/// A copy never re-encodes, so the choices are another container,
/// leaving the stream out (`--no-video`, `--no-audio`,
/// `--no-subtitles`), or
/// `--drop-unsupported`. The error a converter returns carries this as
/// its message (`Display`); the event beside it
/// (`Event::StreamsUnsupported`) carries it whole, for a caller that
/// acts on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamsUnsupported {
    /// The id of the format that was to be written (`webm`).
    pub target: &'static str,
    /// Every stream the target cannot hold, in the source's order: the
    /// streams the copy was refused for, or with `nothing_left` those it
    /// dropped.
    pub streams: Vec<UnsupportedStream>,
    /// The streams were dropped as asked (`--drop-unsupported`), and
    /// that left nothing to write.
    pub nothing_left: bool,
}

impl StreamsUnsupported {
    /// The code a caller matches on, in the module's result and the
    /// command line's JSON log, for a copy refused.
    pub const CODE: &'static str = "stream-unsupported";

    /// The code for a copy that dropped what the target cannot hold and
    /// had nothing left to write.
    pub const NO_STREAMS: &'static str = "no-streams";

    /// `CODE` or `NO_STREAMS`, as the case is.
    pub fn code(&self) -> &'static str {
        if self.nothing_left {
            Self::NO_STREAMS
        } else {
            Self::CODE
        }
    }

    /// The same streams, dropped as asked, with nothing else to write.
    pub fn left_nothing(mut self) -> StreamsUnsupported {
        self.nothing_left = true;
        self
    }
}

/// An option a refusal points to as a way out. Each front end names it
/// in its own words: the command line by its flag (`Remedy::flag`), the
/// browser module by the option a page passes (`noAudio`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remedy {
    NoVideo,
    NoAudio,
    NoSubtitles,
    DropUnsupported,
}

impl Remedy {
    /// The command line's flag.
    pub fn flag(self) -> &'static str {
        match self {
            Remedy::NoVideo => "--no-video",
            Remedy::NoAudio => "--no-audio",
            Remedy::NoSubtitles => "--no-subtitles",
            Remedy::DropUnsupported => "--drop-unsupported",
        }
    }
}

/// `mkv, mp4 and mov`.
fn listed(ids: &[&'static str]) -> String {
    match ids {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

impl std::fmt::Display for StreamsUnsupported {
    /// The refusal in the command line's words: its flags.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message(Remedy::flag))
    }
}

impl StreamsUnsupported {
    /// The refusal for a person, each option it points to named by
    /// `name`: a front end's words for it.
    pub fn message(&self, name: impl Fn(Remedy) -> &'static str) -> String {
        let mut text = String::new();
        // Writing to a String does not fail.
        let _ = self.write_message(&mut text, &name);
        text
    }

    fn write_message(
        &self,
        formatter: &mut dyn std::fmt::Write,
        name: &dyn Fn(Remedy) -> &'static str,
    ) -> std::fmt::Result {
        if self.nothing_left {
            write!(
                formatter,
                "nothing is left to write: {} cannot hold ",
                self.target
            )?;
        } else {
            write!(formatter, "{} cannot hold ", self.target)?;
        }
        let count = self.streams.len();
        for (place, stream) in self.streams.iter().enumerate() {
            if place > 0 {
                // Refused for any one of them; dropped, all of them.
                let joining = match (self.nothing_left, place + 1 == count) {
                    (false, _) => " or ",
                    (true, true) => " and ",
                    (true, false) => ", ",
                };
                formatter.write_str(joining)?;
            }
            let holders = if stream.holdable_in.is_empty() {
                "no container written here can".to_string()
            } else {
                format!("{} can", listed(&stream.holdable_in))
            };
            write!(
                formatter,
                "track {} ({}, {}; {holders})",
                stream.index + 1,
                stream.kind,
                stream.codec
            )?;
        }
        let (it, the_track) = match self.streams.len() {
            1 => ("it", "the track"),
            _ => ("them", "the tracks"),
        };
        if self.nothing_left {
            return write!(
                formatter,
                ", dropped as {} asks, and no other track is kept. Streams are copied, never re-encoded: convert to a container that holds {it}",
                name(Remedy::DropUnsupported)
            );
        }
        let mut flags: Vec<&str> = Vec::new();
        for (kind, remedy) in [
            ("video", Remedy::NoVideo),
            ("audio", Remedy::NoAudio),
            ("subtitle", Remedy::NoSubtitles),
        ] {
            if self.streams.iter().any(|stream| stream.kind == kind) {
                flags.push(name(remedy));
            }
        }
        write!(
            formatter,
            ". Streams are copied, never re-encoded: convert to a container that holds {it}, "
        )?;
        if !flags.is_empty() {
            write!(formatter, "leave {the_track} out ({}), ", flags.join(", "))?;
        }
        write!(
            formatter,
            "or pass {} to drop what {} cannot hold (each reported as a loss)",
            name(Remedy::DropUnsupported),
            self.target
        )
    }
}

impl CopyOptions {
    /// Whether any option is given.
    pub fn is_set(&self) -> bool {
        *self != CopyOptions::default()
    }

    /// Why the options cannot all be honoured, when they cannot.
    pub fn conflict(&self) -> Option<&'static str> {
        if let (Some(start), Some(end)) = (self.start, self.end)
            && end <= start
        {
            return Some("--end must be later than --start");
        }
        None
    }
}

/// A time as `--start` and `--end` take it: seconds (`90`, `12.5`) or
/// `[hours:]minutes:seconds` (`1:30`, `0:01:30.5`), as microseconds.
pub fn parse_time(text: &str) -> Option<u64> {
    let mut seconds = 0f64;
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        let plain = !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (last && byte == b'.'));
        if !plain {
            return None;
        }
        let value: f64 = part.parse().ok()?;
        // Minutes and seconds after a larger unit stay under sixty.
        if index > 0 && value >= 60.0 {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    let micros = seconds * 1e6;
    (micros.is_finite() && micros < 1e17).then_some(micros.round() as u64)
}

/// A turn as `--rotate` takes it: 90, 180 or 270 (and 0, no turn).
pub fn parse_rotate(text: &str) -> Option<u16> {
    match text {
        "0" => Some(0),
        "90" => Some(90),
        "180" => Some(180),
        "270" => Some(270),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_as_seconds_or_clock() {
        assert_eq!(parse_time("90"), Some(90_000_000));
        assert_eq!(parse_time("12.5"), Some(12_500_000));
        assert_eq!(parse_time("1:30"), Some(90_000_000));
        assert_eq!(parse_time("0:01:30.5"), Some(90_500_000));
        assert_eq!(parse_time("2:00:00"), Some(7_200_000_000));
        for bad in ["", "-1", "1:", "a", "1:2:3:4", "1e9", "1:75:00", "1.5:00"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn layouts_and_turns_parse() {
        assert_eq!(Layout::parse("end"), Some(Layout::End));
        assert_eq!(Layout::parse("moov"), None);
        assert_eq!(AudioCodec::parse("flac"), Some(AudioCodec::Flac));
        assert_eq!(AudioCodec::parse("alac"), None);
        assert_eq!(parse_rotate("270"), Some(270));
        assert_eq!(parse_rotate("45"), None);
        assert!(!CopyOptions::default().is_set());
    }

    #[test]
    fn a_refusal_names_each_stream_and_what_holds_it() {
        let one = StreamsUnsupported {
            target: "webm",
            streams: vec![UnsupportedStream {
                index: 0,
                kind: "video",
                codec: "h264".to_string(),
                holdable_in: vec!["mkv", "mp4", "mov"],
            }],
            nothing_left: false,
        };
        assert_eq!(
            one.to_string(),
            "webm cannot hold track 1 (video, h264; mkv, mp4 and mov can). Streams are copied, never re-encoded: convert to a container that holds it, leave the track out (--no-video), or pass --drop-unsupported to drop what webm cannot hold (each reported as a loss)"
        );
        let two = StreamsUnsupported {
            target: "mp4",
            streams: vec![
                UnsupportedStream {
                    index: 1,
                    kind: "audio",
                    codec: "vorbis".to_string(),
                    holdable_in: vec!["mkv", "webm", "ogg"],
                },
                UnsupportedStream {
                    index: 2,
                    kind: "subtitle",
                    codec: "text".to_string(),
                    holdable_in: vec!["mkv"],
                },
                UnsupportedStream {
                    index: 3,
                    kind: "audio",
                    codec: "mkv:A_MPEG/L2".to_string(),
                    holdable_in: Vec::new(),
                },
            ],
            nothing_left: false,
        };
        assert_eq!(
            two.to_string(),
            "mp4 cannot hold track 2 (audio, vorbis; mkv, webm and ogg can) or track 3 (subtitle, text; mkv can) or track 4 (audio, mkv:A_MPEG/L2; no container written here can). Streams are copied, never re-encoded: convert to a container that holds them, leave the tracks out (--no-audio, --no-subtitles), or pass --drop-unsupported to drop what mp4 cannot hold (each reported as a loss)"
        );
        // Another front end's names for the options.
        let named = two.message(|remedy| match remedy {
            Remedy::NoVideo => "noVideo",
            Remedy::NoAudio => "noAudio",
            Remedy::NoSubtitles => "noSubtitles",
            Remedy::DropUnsupported => "dropUnsupported",
        });
        assert!(named.ends_with(
            "leave the tracks out (noAudio, noSubtitles), or pass dropUnsupported to drop what mp4 cannot hold (each reported as a loss)"
        ));
        assert_eq!(two.code(), "stream-unsupported");
        let empty = one.left_nothing();
        assert_eq!(empty.code(), "no-streams");
        assert_eq!(
            empty.to_string(),
            "nothing is left to write: webm cannot hold track 1 (video, h264; mkv, mp4 and mov can), dropped as --drop-unsupported asks, and no other track is kept. Streams are copied, never re-encoded: convert to a container that holds it"
        );
    }
}
