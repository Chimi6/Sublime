//! Subtitles as files, and between files and videos: SubRip and WebVTT
//! into each other, SubStation Alpha into either, a video's text track
//! taken out as one of the two (`--subtitle-track`), and subtitle files
//! put into a video as tracks of it (`--subtitles`), whose cues join the
//! packets of a stream copy on their way (`Texts`, `Cueing`).

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use crate::audio::Source;
use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::media::{Container, read_media};
use crate::converters::source::File;
use crate::event::Context;
use crate::format::{Format, Setting, formats};
use crate::io::isobmff::demux::Mp4Demuxer;
use crate::io::subtitle::{
    self, AssReader, Cue, Dialect, Form, Lost, SrtReader, SrtWriter, VttReader, VttWriter,
    decode_text,
};
use crate::limits;
use crate::media::options::SubtitleFile;
use crate::media::stream::{Codec, Header, Kind, MediaSink, Notes, Packet, Track, bridge};
use crate::media::{self, Demuxer, FileSource, Media, MediaError, TrackKind};

/// A subtitle file being read, whichever of the three it is.
enum Reader<'r> {
    SubRip(SrtReader<'r>),
    WebVtt(VttReader<'r>),
    Ass(AssReader<'r>),
}

impl<'r> Reader<'r> {
    fn new(dialect: Dialect, input: Box<dyn Read + 'r>) -> Reader<'r> {
        match dialect {
            Dialect::SubRip => Reader::SubRip(SrtReader::new(input)),
            Dialect::WebVtt => Reader::WebVtt(VttReader::new(input)),
            Dialect::Ass => Reader::Ass(AssReader::new(input)),
        }
    }

    fn next_cue(&mut self) -> io::Result<Option<Cue>> {
        match self {
            Reader::SubRip(reader) => reader.next_cue(),
            Reader::WebVtt(reader) => reader.next_cue(),
            Reader::Ass(reader) => reader.next_cue(),
        }
    }

    /// The style sheets and regions of a WebVTT file read so far.
    fn header(&self) -> &str {
        match self {
            Reader::WebVtt(reader) => &reader.header,
            _ => "",
        }
    }

    fn bytes_read(&self) -> u64 {
        match self {
            Reader::SubRip(reader) => reader.bytes_read(),
            Reader::WebVtt(reader) => reader.bytes_read(),
            Reader::Ass(reader) => reader.bytes_read(),
        }
    }

    /// What reading lost and tolerated.
    fn notes(&self) -> (Vec<String>, Vec<String>) {
        let (lost, warnings) = match self {
            Reader::SubRip(reader) => (&reader.lost, reader.warnings()),
            Reader::WebVtt(reader) => (&reader.lost, reader.warnings()),
            Reader::Ass(reader) => (&reader.lost, reader.warnings()),
        };
        let mut losses = lost.sentences();
        if let Reader::WebVtt(reader) = self {
            losses.extend(reader.comments());
        }
        if let Reader::Ass(reader) = self {
            losses.extend(reader.late_styles());
        }
        (losses, warnings)
    }
}

/// A subtitle file being written.
enum Writer {
    SubRip(SrtWriter),
    WebVtt(VttWriter),
}

impl Writer {
    fn new(to: &Format) -> Writer {
        if to.id == formats::SRT.id {
            Writer::SubRip(SrtWriter::default())
        } else {
            Writer::WebVtt(VttWriter::default())
        }
    }

    fn cue(&mut self, cue: &Cue, output: &mut dyn Write) -> io::Result<()> {
        match self {
            Writer::SubRip(writer) => writer.cue(cue, output),
            Writer::WebVtt(writer) => writer.cue(cue, output),
        }
    }

    /// Writes what a file without a cue still has.
    fn finish(&mut self, header: &str, output: &mut dyn Write) -> io::Result<()> {
        match self {
            Writer::SubRip(_) => Ok(()),
            Writer::WebVtt(writer) => writer.finish(header, output),
        }
    }

    fn lost(&self) -> &Lost {
        match self {
            Writer::SubRip(writer) => &writer.lost,
            Writer::WebVtt(writer) => &writer.lost,
        }
    }
}

/// An error of a subtitle reader: a file that is not what it says is
/// malformed, not an input that failed.
fn read_error(error: io::Error) -> ConvertError {
    if error.kind() == io::ErrorKind::InvalidData {
        return ConvertError::Malformed {
            location: Location::default(),
            message: error.to_string(),
        };
    }
    ConvertError::Io(error)
}

/// One subtitle file into another.
pub struct FilePair {
    name: &'static str,
    from: &'static Format,
    to: &'static Format,
    dialect: Dialect,
    fidelity: Fidelity,
}

static FILES: [FilePair; 4] = [
    FilePair {
        name: "srt-to-vtt",
        from: &formats::SRT,
        to: &formats::VTT,
        dialect: Dialect::SubRip,
        fidelity: Fidelity::Conditional(
            "the cues, their times and bold, italic, underline and colour are kept (a colour WebVTT has no class for as c.colorRRGGBB, which players show only with a style sheet); fonts, sizes and positions ({\\an8}) are dropped",
        ),
    },
    FilePair {
        name: "vtt-to-srt",
        from: &formats::VTT,
        to: &formats::SRT,
        dialect: Dialect::WebVtt,
        fidelity: Fidelity::Conditional(
            "the cues, their times and bold, italic, underline and colour are kept; positions, voices, other classes, style sheets, regions, identifiers, comments and times inside a cue are dropped",
        ),
    },
    FilePair {
        name: "ass-to-srt",
        from: &formats::ASS,
        to: &formats::SRT,
        dialect: Dialect::Ass,
        fidelity: Fidelity::Lossy(SCRIPT),
    },
    FilePair {
        name: "ass-to-vtt",
        from: &formats::ASS,
        to: &formats::VTT,
        dialect: Dialect::Ass,
        fidelity: Fidelity::Lossy(SCRIPT),
    },
];

const SCRIPT: &str = "the text, its times and bold, italic, underline and colour are kept, from the override tags and from each line's style; fonts, sizes, outlines, positions, karaoke, effects and drawings are dropped";

impl Converter for FilePair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let input: Box<dyn Read + '_> = match input {
            Input::Rewindable(reader) => Box::new(reader),
            Input::Stream(reader) => Box::new(reader),
        };
        let mut reader = Reader::new(self.dialect, input);
        let mut writer = Writer::new(self.to);
        let mut count = 0u64;
        let mut last = i64::MIN;
        let mut unordered = false;
        while let Some(cue) = reader.next_cue().map_err(read_error)? {
            if count == 0 && !reader.header().is_empty() {
                // Only WebVTT has a header, and it goes into SubRip.
                context.loss(
                    self.name,
                    Location::default(),
                    "the file's style sheets and regions were dropped".to_string(),
                );
            }
            unordered |= cue.start < last;
            last = cue.start;
            writer.cue(&cue, output)?;
            count += 1;
            if count % 4096 == 0 {
                context.progress(self.name, reader.bytes_read());
            }
        }
        writer.finish("", output)?;
        let (losses, warnings) = reader.notes();
        if unordered && self.to.id == formats::VTT.id {
            context.warning(
                "the cues are not in order of their start, which WebVTT asks for: they are written as they came",
            );
        }
        for warning in warnings {
            context.warning(warning);
        }
        for loss in losses.into_iter().chain(writer.lost().sentences()) {
            context.loss(self.name, Location::default(), loss);
        }
        Ok(())
    }

    /// A subtitle file is one track: there is none to choose.
    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<Setting> {
        Vec::new()
    }
}

/// A video's text track into a subtitle file.
pub struct TrackPair {
    name: &'static str,
    from: &'static Format,
    to: &'static Format,
    /// `None`: a file of the MP4 family.
    read: Option<Container>,
}

macro_rules! track_pair {
    ($name:literal, $from:expr, $to:expr, $read:expr) => {
        TrackPair {
            name: $name,
            from: $from,
            to: $to,
            read: $read,
        }
    };
}

static TRACKS: [TrackPair; 10] = [
    track_pair!(
        "mkv-to-srt",
        &formats::MKV,
        &formats::SRT,
        Some(Container::Matroska)
    ),
    track_pair!(
        "mkv-to-vtt",
        &formats::MKV,
        &formats::VTT,
        Some(Container::Matroska)
    ),
    track_pair!(
        "webm-to-srt",
        &formats::WEBM,
        &formats::SRT,
        Some(Container::WebM)
    ),
    track_pair!(
        "webm-to-vtt",
        &formats::WEBM,
        &formats::VTT,
        Some(Container::WebM)
    ),
    track_pair!("mp4-to-srt", &formats::MP4, &formats::SRT, None),
    track_pair!("mp4-to-vtt", &formats::MP4, &formats::VTT, None),
    track_pair!("mov-to-srt", &formats::MOV, &formats::SRT, None),
    track_pair!("mov-to-vtt", &formats::MOV, &formats::VTT, None),
    track_pair!("3gp-to-srt", &formats::THREE_GP, &formats::SRT, None),
    track_pair!("3gp-to-vtt", &formats::THREE_GP, &formats::VTT, None),
];

const TAKEN_OUT: Fidelity = Fidelity::Lossy(
    "one text subtitle track is taken out (the first, or --subtitle-track's), its cues, times and bold, italic, underline and colour kept; the pictures, the sound and the other tracks stay behind, subtitles that are pictures (PGS, VobSub) are not read, and a file without a text track is refused",
);

/// Takes the packets of one text track of a file as they pass and writes
/// a subtitle file of them.
struct TextOut<'o> {
    output: &'o mut dyn Write,
    writer: Writer,
    /// The one asked for, from 1.
    wanted: Option<u32>,
    /// Its place in the file, how it counts time, and its form.
    taken: Option<(usize, Track, Form)>,
    lost: Lost,
    notes: Notes,
}

impl TextOut<'_> {
    fn header(&self) -> String {
        match &self.taken {
            Some((_, track, form)) if form.dialect == Dialect::WebVtt => {
                decode_text(&track.private).into_owned()
            }
            _ => String::new(),
        }
    }
}

impl MediaSink for TextOut<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        let texts: Vec<(usize, &Track, Dialect)> = header
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.kind == Kind::Subtitle)
            .filter_map(|(place, track)| Some((place, track, track.codec.dialect()?)))
            .collect();
        let wanted = self.wanted.unwrap_or(1);
        let Some((place, track, dialect)) = texts.get(wanted as usize - 1) else {
            let pictures: Vec<String> = header
                .tracks
                .iter()
                .filter(|track| track.kind == Kind::Subtitle && track.codec.dialect().is_none())
                .map(Track::describe)
                .collect();
            let message = match (texts.len(), pictures.is_empty()) {
                (0, true) => "the file has no subtitle track".to_string(),
                (0, false) => format!(
                    "the file has no subtitle track of text: {} cannot be read as text",
                    pictures.join(", ")
                ),
                (count, _) => {
                    format!("there is no text subtitle track {wanted}: the file has {count}")
                }
            };
            return Err(media::stream::cannot_hold(message));
        };
        if texts.len() > 1 && self.wanted.is_none() {
            let others: Vec<String> = texts
                .iter()
                .enumerate()
                .map(|(index, (_, track, _))| {
                    let name = if track.name.is_empty() { "" } else { ", " };
                    format!("{} ({}{name}{})", index + 1, track.language, track.name)
                })
                .collect();
            self.notes.warn(format!(
                "the file has {} text subtitle tracks and the first was taken: {}; --subtitle-track chooses",
                texts.len(),
                others.join(", ")
            ));
        }
        if *dialect == Dialect::Ass {
            self.notes.lose(subtitle::STYLES_LOST);
        }
        if *dialect == Dialect::WebVtt && matches!(self.writer, Writer::SubRip(_)) {
            let private = decode_text(&track.private);
            if private.contains("STYLE") || private.contains("REGION") {
                self.notes.lose("the track's style sheets were dropped");
            }
        }
        let form = Form::new(*dialect, &track.private);
        self.taken = Some((*place, (*track).clone(), form));
        if let Writer::WebVtt(writer) = &mut self.writer {
            let private = match dialect {
                Dialect::WebVtt => decode_text(&track.private).into_owned(),
                _ => String::new(),
            };
            writer.begin(&private, self.output)?;
        }
        Ok(())
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        let Some((place, track, form)) = &self.taken else {
            return Ok(());
        };
        if packet.track != *place {
            return Ok(());
        }
        let micros = |ticks: i64| track.to_nanoseconds(ticks) / 1000;
        let end = packet
            .pts
            .saturating_add(packet.duration.unwrap_or(0).min(i64::MAX as u64) as i64);
        let (start, end) = (micros(packet.pts).max(0), micros(end));
        // SubRip into SubRip is its text as it stands.
        if let (Writer::SubRip(writer), Dialect::SubRip) = (&mut self.writer, form.dialect) {
            let text = decode_text(packet.data);
            return writer.raw(start, end, &text, self.output);
        }
        let cue = form.decode(packet.data, start, end, &mut self.lost);
        self.writer.cue(&cue, self.output)
    }

    fn finish(&mut self) -> io::Result<()> {
        let header = self.header();
        self.writer.finish(&header, self.output)
    }

    fn wants(&self, track: usize) -> bool {
        self.taken
            .as_ref()
            .is_some_and(|(place, _, _)| *place == track)
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
        let mut lost = std::mem::take(&mut self.lost);
        lost.append(self.writer.lost());
        for loss in lost.sentences() {
            notes.lose(loss);
        }
    }
}

impl Converter for TrackPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut sink = TextOut {
            output,
            writer: Writer::new(self.to),
            wanted: context.options.copy.subtitle_track,
            taken: None,
            lost: Lost::default(),
            notes: Notes::default(),
        };
        let notes = match self.read {
            Some(container) => {
                let mut notes = match input {
                    Input::Rewindable(reader) => {
                        let mut file = File(reader);
                        read_media(container, &mut Source::seekable(&mut file), &mut sink)?
                    }
                    Input::Stream(reader) => {
                        read_media(container, &mut Source::stream(reader), &mut sink)?
                    }
                };
                sink.notes(&mut notes);
                notes
            }
            None => take_out(input, &mut sink)?,
        };
        for warning in notes.warnings {
            context.warning(warning);
        }
        for loss in notes.losses {
            context.loss(self.name, Location::default(), loss);
        }
        Ok(())
    }

    /// It copies nothing, but a stream copy ahead of it would carry only
    /// what this reads itself.
    fn copies_streams(&self) -> bool {
        true
    }

    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<Setting> {
        vec![Setting::SubtitleTrack]
    }
}

/// Reads the text track of a file of the MP4 family into `sink`: its
/// samples alone are read of the media.
fn take_out(input: Input<'_>, sink: &mut TextOut<'_>) -> Result<Notes, ConvertError> {
    let mut rewound = input.into_rewindable()?;
    let held;
    let mut memory: &[u8];
    let mut file;
    let source: &mut dyn media::Source = match FileSource::new(&mut rewound) {
        Some(source) => {
            file = source;
            &mut file
        }
        None => {
            let mut bytes = Vec::new();
            rewound.read_to_end(&mut bytes)?;
            held = bytes;
            memory = &held;
            &mut memory
        }
    };
    let mut demuxer = Mp4Demuxer::open(source)?;
    // What stays behind is what taking a track out means: no loss of its
    // own.
    let mut described = demuxer.media().clone();
    for track in &mut described.tracks {
        if track.kind != TrackKind::Subtitle || track.chapters {
            track.kind = TrackKind::Other;
        }
    }
    if described
        .tracks
        .iter()
        .all(|track| track.kind == TrackKind::Other)
    {
        return Err(ConvertError::Unsupported(
            "the file has no subtitle track".to_string(),
        ));
    }
    let mut drain = bridge::Drain::quiet(&described, sink)?;
    while drain.step(&mut demuxer, source, sink)? {}
    Ok(drain.finish(sink)?)
}

/// A subtitle file as a track: how the stream model describes it, and
/// its cues as packets of it, in order of their start.
pub struct Added {
    pub track: Track,
    packets: VecDeque<AddedCue>,
}

/// A cue of a file put in: microseconds, and its packet.
pub struct AddedCue {
    pub start: i64,
    pub end: i64,
    pub data: Vec<u8>,
}

/// Which format a subtitle file is, by its first bytes and its name.
fn dialect_of(file: &SubtitleFile) -> Option<Dialect> {
    let start = file
        .bytes
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(&file.bytes);
    if start.starts_with(b"WEBVTT") {
        return Some(Dialect::WebVtt);
    }
    if start.trim_ascii_start().starts_with(b"[Script Info]") {
        return Some(Dialect::Ass);
    }
    let extension = file.file.rsplit('.').next().unwrap_or("");
    match extension.to_ascii_lowercase().as_str() {
        "srt" => Some(Dialect::SubRip),
        "vtt" => Some(Dialect::WebVtt),
        "ass" | "ssa" => Some(Dialect::Ass),
        _ => None,
    }
}

/// Reads the files `--subtitles` names; what reading them tolerated and
/// lost is said through `context` in the name of `converter`.
pub fn read_added(
    files: &[SubtitleFile],
    converter: &'static str,
    context: &mut Context<'_>,
) -> Result<Vec<Added>, ConvertError> {
    let mut notes = Notes::default();
    let added = read_files(files, &mut notes);
    for warning in notes.warnings {
        context.warning(warning);
    }
    for loss in notes.losses {
        context.loss(converter, Location::default(), loss);
    }
    Ok(added?)
}

/// `read_added` for a copy with no context to speak through: what reading
/// the files tolerated and lost goes into `notes`.
pub fn read_files(files: &[SubtitleFile], notes: &mut Notes) -> Result<Vec<Added>, MediaError> {
    let mut added = Vec::with_capacity(files.len());
    for file in files {
        let named = |message: String| format!("{}: {message}", file.file);
        let Some(dialect) = dialect_of(file) else {
            return Err(MediaError::Unsupported(named(
                "not a subtitle file this reads (srt, vtt, ass)".to_string(),
            )));
        };
        let codec = match dialect {
            Dialect::WebVtt => Codec::WebVtt,
            _ => Codec::SubRip,
        };
        let mut track = Track::new(0, Kind::Subtitle, codec, 1_000_000);
        track.language = file.language.clone().unwrap_or_default();
        track.name = file.name.clone();
        track.default = file.default;
        track.forced = file.forced;
        track.added = true;
        let mut reader = Reader::new(dialect, Box::new(file.bytes.as_slice()));
        let mut lost = Lost::default();
        let mut cues = Vec::new();
        let mut held = 0u64;
        loop {
            // SubRip goes in as it stands; what another target makes of
            // it is read then.
            let read = match &mut reader {
                Reader::SubRip(reader) => reader.next_raw().map(|cue| {
                    cue.map(|(start, end, text)| AddedCue {
                        start,
                        end,
                        data: text.into_bytes(),
                    })
                }),
                reader => reader.next_cue().map(|cue| {
                    cue.map(|cue| {
                        let form = match dialect {
                            Dialect::WebVtt => Dialect::WebVtt,
                            _ => Dialect::SubRip,
                        };
                        lost.next_cue();
                        AddedCue {
                            start: cue.start,
                            end: cue.end,
                            data: subtitle::encode(form, &cue, &mut lost),
                        }
                    })
                }),
            };
            let cue = match read {
                Ok(Some(cue)) => cue,
                Ok(None) => break,
                Err(error) => {
                    return Err(match error.kind() {
                        io::ErrorKind::InvalidData => {
                            MediaError::Malformed(named(error.to_string()))
                        }
                        _ => MediaError::Io(error),
                    });
                }
            };
            held += cue.data.len() as u64 + 48;
            if held > limits::SUBTITLES_HELD {
                return Err(MediaError::Unsupported(named(
                    "too large to put into a video".to_string(),
                )));
            }
            lost.next_cue();
            if cue.end <= cue.start || cue.data.trim_ascii().is_empty() {
                lost.mark(subtitle::Loss::Empty);
                continue;
            }
            cues.push(cue);
        }
        if !reader.header().is_empty() {
            track.private = format!("WEBVTT\n\n{}", reader.header().trim_end()).into_bytes();
        }
        let (losses, warnings) = reader.notes();
        for warning in warnings {
            notes.warnings.push(named(warning));
        }
        for loss in losses.into_iter().chain(lost.sentences()) {
            notes.losses.push(named(loss));
        }
        if cues.is_empty() {
            notes.warnings.push(named(
                "the file has no cues: its track is empty".to_string(),
            ));
        }
        crate::order::sort_by_key(&mut cues, |cue| cue.start);
        added.push(Added {
            track,
            packets: cues.into(),
        });
    }
    Ok(added)
}

impl Added {
    /// The track in the shared model.
    pub fn shared(&self) -> media::Track {
        bridge::shared_track(&self.track, 0, None)
    }

    /// The cues, read from their packets.
    pub fn cues(self, lost: &mut Lost) -> Vec<Cue> {
        let dialect = self.track.codec.dialect().unwrap_or(Dialect::SubRip);
        let form = Form::new(dialect, &self.track.private);
        self.packets
            .into_iter()
            .map(|cue| form.decode(&cue.data, cue.start, cue.end, lost))
            .collect()
    }
}

/// The file whose cue comes first, among `added`.
fn earliest(added: &[Added]) -> Option<(usize, i64)> {
    added
        .iter()
        .enumerate()
        .filter_map(|(index, file)| Some((index, file.packets.front()?.start)))
        .min_by_key(|(_, start)| *start)
}

/// Subtitle files on their way into a file as tracks after the source's
/// own, for a copy that pushes packets into a sink: `over` puts them
/// before it, for as long as one step of the copy or all of it.
#[derive(Default)]
pub struct Texts {
    added: Vec<Added>,
    /// The source's tracks: how each counts time.
    tracks: Vec<Track>,
}

impl Texts {
    pub fn new(added: Vec<Added>) -> Texts {
        Texts {
            added,
            tracks: Vec::new(),
        }
    }

    /// `inner` with the files' cues among the packets it is given.
    pub fn over<'a>(&'a mut self, inner: &'a mut dyn MediaSink) -> WithText<'a> {
        WithText { inner, texts: self }
    }
}

/// A sink that puts the cues of subtitle files among the packets that
/// pass through it to `inner`.
pub struct WithText<'a> {
    inner: &'a mut dyn MediaSink,
    texts: &'a mut Texts,
}

impl WithText<'_> {
    /// Hands on the cues that start at `until` (microseconds) or before.
    fn cues(&mut self, until: i64) -> io::Result<()> {
        while let Some((index, start)) = earliest(&self.texts.added)
            && start <= until
        {
            let Some(cue) = self.texts.added[index].packets.pop_front() else {
                break;
            };
            self.inner.packet(&Packet {
                track: self.texts.tracks.len() + index,
                pts: cue.start,
                dts: None,
                duration: Some((cue.end - cue.start).max(0) as u64),
                keyframe: true,
                discard_end: 0,
                data: &cue.data,
                origin: None,
            })?;
        }
        Ok(())
    }
}

impl MediaSink for WithText<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        self.texts.tracks = header.tracks.clone();
        let mut header = header.clone();
        let next = header
            .tracks
            .iter()
            .map(|track| track.id)
            .max()
            .unwrap_or(0);
        for (index, file) in self.texts.added.iter().enumerate() {
            let mut track = file.track.clone();
            track.id = next.saturating_add(index as u32 + 1);
            header.tracks.push(track);
        }
        self.inner.start(&header)
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        if !self.texts.added.is_empty()
            && let Some(track) = self.texts.tracks.get(packet.track)
        {
            let time = track.to_nanoseconds(packet.dts.unwrap_or(packet.pts)) / 1000;
            self.cues(time)?;
        }
        self.inner.packet(packet)
    }

    fn finish(&mut self) -> io::Result<()> {
        self.cues(i64::MAX)?;
        self.inner.finish()
    }

    fn wants(&self, track: usize) -> bool {
        self.inner.wants(track)
    }

    fn done(&self) -> bool {
        self.inner.done()
    }

    fn notes(&mut self, notes: &mut Notes) {
        self.inner.notes(notes);
    }
}

/// Subtitle files on their way into a file, for a copy that pulls packets
/// from a demuxer of the shared model.
pub struct Cueing {
    /// The source with the files' tracks after its own.
    media: Media,
    added: Vec<Added>,
    /// The source's packet whose turn has not come.
    next: Option<media::Packet>,
}

impl Cueing {
    pub fn new(mut media: Media, added: Vec<Added>) -> Cueing {
        let next = media.tracks.iter().map(|track| track.id).max().unwrap_or(0);
        for (index, file) in added.iter().enumerate() {
            let mut track = file.shared();
            track.id = next.saturating_add(index as u32 + 1);
            media.tracks.push(track);
        }
        Cueing {
            media,
            added,
            next: None,
        }
    }

    pub fn media(&self) -> &Media {
        &self.media
    }

    /// The next packet of the source `inner` or of the files, by time.
    pub fn next_packet(
        &mut self,
        inner: &mut dyn Demuxer,
    ) -> Result<Option<media::Packet>, MediaError> {
        if self.next.is_none() {
            self.next = inner.next_packet()?;
        }
        let Some((index, start)) = earliest(&self.added) else {
            return Ok(self.next.take());
        };
        let media_first = self.next.as_ref().is_some_and(|packet| {
            let scale = self
                .media
                .tracks
                .get(packet.track)
                .map_or(1, |track| track.timescale);
            media::earlier(packet.dts, scale, start, 1_000_000).is_lt()
        });
        if media_first {
            return Ok(self.next.take());
        }
        let track = self.media.tracks.len() - self.added.len() + index;
        let scale = self
            .media
            .tracks
            .get(track)
            .map_or(1000, |track| track.timescale);
        let Some(cue) = self.added[index].packets.pop_front() else {
            return Ok(self.next.take());
        };
        let ticks = |micros: i64| media::rescale(micros, 1_000_000, scale);
        let pts = ticks(cue.start);
        Ok(Some(media::Packet {
            track,
            dts: pts,
            pts,
            duration: u32::try_from(ticks(cue.end) - pts).unwrap_or(u32::MAX),
            keyframe: true,
            data: media::Data::Bytes(cue.data),
        }))
    }
}

/// A demuxer with subtitle files among its packets (`Cueing`).
pub struct WithCues<'d> {
    inner: &'d mut dyn Demuxer,
    cueing: Cueing,
}

impl<'d> WithCues<'d> {
    pub fn new(inner: &'d mut dyn Demuxer, added: Vec<Added>) -> WithCues<'d> {
        let cueing = Cueing::new(inner.media().clone(), added);
        WithCues { inner, cueing }
    }
}

impl Demuxer for WithCues<'_> {
    fn media(&self) -> &Media {
        self.cueing.media()
    }

    fn next_packet(&mut self) -> Result<Option<media::Packet>, MediaError> {
        self.cueing.next_packet(self.inner)
    }
}

/// The entries of this module's pairs.
pub fn entries() -> impl Iterator<Item = Entry> {
    let files = FILES.iter().map(|pair| Entry {
        name: pair.name,
        from: pair.from,
        to: pair.to,
        fidelity: pair.fidelity,
        tier: Tier::Native,
        converter: pair,
    });
    let tracks = TRACKS.iter().map(|pair| Entry {
        name: pair.name,
        from: pair.from,
        to: pair.to,
        fidelity: TAKEN_OUT,
        tier: Tier::Native,
        converter: pair,
    });
    files.chain(tracks)
}

/// The subtitle files' formats: what the registry lists.
pub fn formats() -> impl Iterator<Item = &'static Format> {
    [&formats::SRT, &formats::VTT, &formats::ASS].into_iter()
}

/// Whether `format` is a subtitle file's.
pub fn is_subtitle_format(format: &'static Format) -> bool {
    self::formats().any(|known| known.id == format.id)
}
