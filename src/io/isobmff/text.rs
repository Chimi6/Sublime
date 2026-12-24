//! Timed text in MP4 and QuickTime files: 3GPP timed text (`tx3g`, which
//! players know as `mov_text`) and WebVTT (`wvtt`, ISO/IEC 14496-30).
//!
//! A text track is samples end to end: each holds everything shown
//! between two moments, so that a gap between cues is a sample that
//! shows nothing, and cues shown at once share the samples of the time
//! they share. `CueLane` makes such samples of cues, and `SampleReader`
//! cues of samples.

use std::collections::VecDeque;

use crate::io::subtitle::{
    CUE_BYTES, Cue, LATEST, Loss, Lost, Run, Runs, Style, decode_text, vtt_runs, vtt_text,
};
use crate::limits;
use crate::media::{Codec, Edit, MediaError, Native, Source, Track, TrackKind, Video, rescale};

use super::boxes::{BoxWriter, Reader, find};
use super::demux::{Flavor, Movie, Sample, TrackTable};
use super::entry;
use super::mux::{Look, handler_name};

/// A text track's ticks a second: SubRip's, WebVTT's and Matroska's own
/// milliseconds.
pub const TIMESCALE: u32 = 1000;

/// The display flags of a `tx3g` entry that say every sample is forced:
/// shown with the subtitles off.
const FORCED: u32 = 0xC000_0000;

/// The most cues shown at once in one sample.
const MOST_AT_ONCE: usize = 32;

const WHITE: [u8; 3] = [255, 255, 255];

/// The points of a text track's font over a picture: a twentieth of its
/// height, which is how large subtitles are.
pub fn font_size(picture: Option<Video>) -> u8 {
    match picture {
        Some(picture) => (shown_size(picture).1 / 20).clamp(8, 255) as u8,
        None => 18,
    }
}

/// A picture's size as it is shown, turned.
fn shown_size(picture: Video) -> (u32, u32) {
    match picture.rotation {
        90 | 270 => (picture.height, picture.width),
        _ => (picture.width, picture.height),
    }
}

/// The sample entry and the header of a text track of a file of `flavor`
/// over `picture`: QuickTime's players set `tx3g` in the track's own box,
/// which is the lowest part of the picture, three lines high.
pub fn describe(
    track: &Track,
    picture: Option<Video>,
    flavor: Flavor,
) -> Result<(Vec<u8>, Look), MediaError> {
    let mut look = Look::of(track, flavor);
    // Tracks of one group are the choices of a player's menu.
    look.alternate_group = 2;
    if !track.name.is_empty() {
        look.handler_name = handler_name(&track.name, flavor);
    }
    let mut udta = BoxWriter::new();
    if !track.name.is_empty() {
        udta.leaf(b"name", track.name.as_bytes());
    }
    if track.forced && flavor == Flavor::Iso {
        udta.open_full(b"kind", 0, 0);
        udta.raw(FORCED_ROLE);
        udta.close();
    }
    let udta = udta.finish();
    look.udta = (!udta.is_empty()).then_some(udta);
    if track.codec != Codec::Text {
        look.handler = *b"text";
        return Ok((entry::write(track, flavor, false)?, look));
    }
    let mut room = (0, 0);
    if let Some(picture) = picture {
        let (width, height) = shown_size(picture);
        let (width, height) = (width.min(0x7FFF), height.min(0x7FFF));
        let lines = height * 3 / 20;
        room = (width as u16, lines as u16);
        look.width = width << 16;
        look.height = lines << 16;
        look.matrix[7] = ((height - lines) << 16) as i32;
        look.layer = 0xFFFF;
    }
    let entry = timed_entry(track.forced, room, font_size(picture));
    Ok((entry, look))
}

/// What a `kind` box says of a track that is forced: DASH's role.
const FORCED_ROLE: &[u8] = b"urn:mpeg:dash:role:2011\0forced-subtitle\0";

/// Whether a track's `udta` says it is forced.
pub fn has_forced_role(udta: &[u8]) -> bool {
    let kind = find(udta, b"kind").ok().flatten();
    kind.and_then(|kind| kind.get(4..)) == Some(FORCED_ROLE)
}

/// The sample entry of a `tx3g` track: white text without a background,
/// centred at the bottom of a box of `room` (width, height).
pub fn timed_entry(forced: bool, room: (u16, u16), size: u8) -> Vec<u8> {
    let mut writer = BoxWriter::new();
    writer.open(b"tx3g");
    writer.zeros(6);
    writer.u16(1);
    writer.u32(if forced { FORCED } else { 0 });
    // Centred (1), at the bottom (-1), on nothing.
    writer.u8(1);
    writer.u8(0xFF);
    writer.u32(0);
    // The text's box: top, left, bottom, right.
    writer.zeros(4);
    writer.u16(room.1);
    writer.u16(room.0);
    // The style: font 1, plain, white.
    writer.zeros(4);
    writer.u16(1);
    writer.u8(0);
    writer.u8(size);
    writer.u32(0xFFFF_FFFF);
    writer.open(b"ftab");
    writer.u16(1);
    writer.u16(1);
    let font = b"Sans-Serif";
    writer.u8(font.len() as u8);
    writer.raw(font);
    writer.close();
    writer.finish()
}

/// The sample entry of a `wvtt` track with a WebVTT file's `header` (its
/// style sheets and regions; the signature alone when it has none).
pub fn webvtt_entry(header: &[u8]) -> Vec<u8> {
    let header = header.trim_ascii();
    let mut writer = BoxWriter::new();
    writer.open(b"wvtt");
    writer.zeros(6);
    writer.u16(1);
    writer.open(b"vttC");
    if !header.starts_with(b"WEBVTT") {
        writer.raw(b"WEBVTT");
        if !header.is_empty() {
            writer.raw(b"\n\n");
        }
    }
    writer.raw(header);
    writer.close();
    writer.finish()
}

/// The type of a sample entry, whole.
pub fn entry_kind(track: &Track) -> Option<[u8; 4]> {
    match &track.native {
        Some(Native::SampleEntry(entry)) => entry.get(4..8)?.try_into().ok(),
        _ => None,
    }
}

/// Whether `track`'s samples are text that says nothing of when it is
/// shown (`tx3g`, `text`, `wvtt`): one may be made shorter as it stands.
pub fn is_rewritable(track: &Track) -> bool {
    let kind = entry_kind(track);
    kind.is_some_and(|kind| matches!(&kind, b"tx3g" | b"text" | b"wvtt"))
}

/// Whether a `tx3g` track's entry says its samples are forced.
pub fn is_forced(track: &Track) -> bool {
    if entry_kind(track) != Some(*b"tx3g") {
        return false;
    }
    let Some(Native::SampleEntry(entry)) = &track.native else {
        return false;
    };
    entry.get(16).is_some_and(|flags| flags & 0x80 != 0)
}

/// The WebVTT header a `wvtt` entry holds.
pub fn webvtt_header(entry: &[u8]) -> Option<&[u8]> {
    find(entry.get(16..)?, b"vttC").ok().flatten()
}

/// The style a `tx3g` entry gives text its samples say nothing of.
fn entry_style(entry: &[u8]) -> (Style, [u8; 3]) {
    let Some(record) = entry.get(34..46) else {
        return (Style::default(), WHITE);
    };
    let colour = [record[8], record[9], record[10]];
    (faced(record[6], None), colour)
}

fn faced(face: u8, colour: Option<[u8; 3]>) -> Style {
    Style {
        bold: face & 1 != 0,
        italic: face & 2 != 0,
        underline: face & 4 != 0,
        colour,
    }
}

/// What a sample's bytes are.
enum Form {
    /// `tx3g`, with the entry's own style and colour.
    Timed(Style, [u8; 3]),
    /// QuickTime's `text`: the text alone is read.
    Plain,
    WebVtt,
}

/// A WebVTT cue that may go on in the next sample.
struct Going {
    cue: Cue,
    /// The number its samples share.
    source: Option<u32>,
    text: String,
    ended: bool,
}

/// Reads a text track's samples, in order, as cues.
pub struct SampleReader {
    form: Form,
    going: VecDeque<Going>,
    /// Where the last sample ended.
    until: i64,
    pub lost: Lost,
}

impl SampleReader {
    /// A reader of `track`'s samples; `None` for a track of no text this
    /// module reads (closed captions, a codec without a name).
    pub fn new(track: &Track) -> Option<SampleReader> {
        let form = match (&track.codec, entry_kind(track), &track.native) {
            (Codec::WebVtt, _, _) => Form::WebVtt,
            (Codec::Text, Some(kind), _) if &kind == b"text" => Form::Plain,
            (Codec::Text, _, Some(Native::SampleEntry(entry))) => {
                let (style, colour) = entry_style(entry);
                Form::Timed(style, colour)
            }
            (Codec::Text, _, _) => Form::Timed(Style::default(), WHITE),
            _ => return None,
        };
        Some(SampleReader {
            form,
            going: VecDeque::new(),
            until: i64::MIN,
            lost: Lost::default(),
        })
    }

    /// Reads a sample shown from `start` to `end` (microseconds) and
    /// adds the cues now whole to `cues`, in order of their start.
    pub fn sample(&mut self, start: i64, end: i64, data: &[u8], cues: &mut Vec<Cue>) {
        match self.form {
            Form::Timed(style, colour) => {
                self.lost.next_cue();
                let runs = timed_runs(data, style, colour, &mut self.lost);
                if !runs.is_empty() {
                    cues.push(Cue {
                        start,
                        end,
                        runs,
                        ..Cue::default()
                    });
                }
            }
            Form::Plain => {
                self.lost.next_cue();
                let (text, modifiers) = timed_text(data, &mut self.lost);
                if walk(modifiers).any(|(kind, _)| &kind != b"encd") {
                    self.lost.mark(Loss::Styling);
                }
                let cue = Cue::plain(start, end, &text);
                if !cue.runs.is_empty() {
                    cues.push(cue);
                }
            }
            Form::WebVtt => self.webvtt(start, end, data, cues),
        }
    }

    /// The cues still going when the track ends.
    pub fn finish(&mut self, cues: &mut Vec<Cue>) {
        cues.extend(self.going.drain(..).map(|going| going.cue));
    }

    fn webvtt(&mut self, start: i64, end: i64, data: &[u8], cues: &mut Vec<Cue>) {
        let joins = start == self.until;
        self.until = end;
        let mut goes_on = vec![false; self.going.len()];
        let before = self.going.len();
        for found in walk(data)
            .filter(|(kind, _)| kind == b"vttc")
            .take(MOST_AT_ONCE)
        {
            let (mut source, mut id, mut settings, mut text) =
                (None, "".into(), "".into(), "".into());
            for (kind, payload) in walk(found.1) {
                let payload = &payload[..payload.len().min(CUE_BYTES)];
                match &kind {
                    b"vsid" => {
                        let number = payload.get(..4).and_then(|field| field.try_into().ok());
                        source = number.map(u32::from_be_bytes);
                    }
                    b"iden" => id = decode_text(payload).into_owned(),
                    b"sttg" => settings = decode_text(payload).into_owned(),
                    b"payl" => text = decode_text(payload).into_owned(),
                    _ => {}
                }
            }
            let same = |going: &Going| {
                !going.ended
                    && going.source == source
                    && going.cue.id == id
                    && going.cue.settings == settings
                    && going.text == text
            };
            let place = self
                .going
                .iter()
                .take(before)
                .zip(&goes_on)
                .position(|(going, taken)| joins && !taken && same(going));
            if let Some(place) = place {
                goes_on[place] = true;
                self.going[place].cue.end = end;
                continue;
            }
            self.lost.next_cue();
            let runs = vtt_runs(&text, &mut self.lost);
            self.going.push_back(Going {
                cue: Cue {
                    start,
                    end,
                    id,
                    settings,
                    runs,
                },
                source,
                text,
                ended: false,
            });
        }
        for (going, goes_on) in self.going.iter_mut().zip(goes_on) {
            going.ended |= !goes_on;
        }
        while self.going.front().is_some_and(|going| going.ended) {
            cues.extend(self.going.pop_front().map(|going| going.cue));
        }
    }
}

/// The boxes of `data` end to end, as far as they are whole.
fn walk(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let mut reader = Reader::new(rest);
        let size = reader.u32().ok()? as usize;
        let kind = reader.four().ok()?;
        let payload = rest.get(8..size)?;
        rest = &rest[size..];
        Some((kind, payload))
    })
}

/// A sample's text (a length and the text), and what follows it.
fn timed_text<'a>(data: &'a [u8], lost: &mut Lost) -> (String, &'a [u8]) {
    let Some((length, rest)) = data.split_first_chunk::<2>() else {
        return (String::new(), &[]);
    };
    let length = usize::from(u16::from_be_bytes(*length));
    if length > rest.len() {
        lost.mark(Loss::Cut);
    }
    let (text, after) = rest.split_at(length.min(rest.len()));
    let text = match text {
        [0xFE, 0xFF, units @ ..] => {
            let units = units
                .chunks_exact(2)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
            char::decode_utf16(units)
                .map(|letter| letter.unwrap_or('\u{fffd}'))
                .collect()
        }
        text => decode_text(text).into_owned(),
    };
    (text, after)
}

/// The text of a `tx3g` sample in the styles its `styl` box gives.
fn timed_runs(data: &[u8], own: Style, own_colour: [u8; 3], lost: &mut Lost) -> Vec<Run> {
    let (text, modifiers) = timed_text(data, lost);
    let coloured = |colour: [u8; 3]| (colour != WHITE).then_some(colour);
    let own = Style {
        colour: coloured(own_colour),
        ..own
    };
    // Characters from, to, and the style of them.
    let mut records: Vec<(u16, u16, Style)> = Vec::new();
    for (kind, payload) in walk(modifiers) {
        match &kind {
            b"styl" => {
                for record in payload.get(2..).unwrap_or(&[]).chunks_exact(12) {
                    let from = u16::from_be_bytes([record[0], record[1]]);
                    let to = u16::from_be_bytes([record[2], record[3]]);
                    let colour = [record[8], record[9], record[10]];
                    records.push((from, to, faced(record[6], coloured(colour))));
                }
            }
            // The text's encoding, and a sample forced on its own.
            b"encd" | b"frcd" => {}
            b"tbox" => lost.mark(Loss::Placement),
            b"krok" => lost.mark(Loss::Timing),
            _ => lost.mark(Loss::Styling),
        }
    }
    let mut runs = Runs::default();
    if records.is_empty() {
        runs.push(&text, own);
        return runs.finish();
    }
    crate::order::sort_by_key(&mut records, |(from, _, _)| *from);
    let mut records = records.into_iter().peekable();
    let mut start = 0;
    let mut current = own;
    for (number, (at, _)) in text.char_indices().enumerate() {
        while records
            .next_if(|(_, to, _)| usize::from(*to) <= number)
            .is_some()
        {}
        let style = match records.peek() {
            Some((from, _, style)) if usize::from(*from) <= number => *style,
            _ => own,
        };
        if style != current {
            runs.push(&text[start..at], current);
            start = at;
            current = style;
        }
    }
    runs.push(&text[start..], current);
    runs.finish()
}

/// The `tx3g` sample that shows `cues`, one above the other.
fn timed_sample<'c>(cues: impl Iterator<Item = &'c Cue>, size: u8, lost: &mut Lost) -> Vec<u8> {
    let most = usize::from(u16::MAX);
    let mut text = String::new();
    let mut records: Vec<(u16, u16, Style)> = Vec::new();
    let mut characters = 0u16;
    let plain = Style::default();
    let mut add = |piece: &str, style: Style, lost: &mut Lost| {
        let mut end = piece.len().min(most - text.len());
        while !piece.is_char_boundary(end) {
            end -= 1;
        }
        if end < piece.len() {
            lost.mark(Loss::Cut);
        }
        let from = characters;
        text.push_str(&piece[..end]);
        characters += piece[..end].chars().count() as u16;
        if style != plain && characters > from {
            records.push((from, characters, style));
        }
    };
    for (index, cue) in cues.enumerate() {
        if index > 0 {
            add("\n", plain, lost);
        }
        for run in &cue.runs {
            add(&run.text, run.style, lost);
        }
    }
    let mut writer = BoxWriter::new();
    writer.u16(text.len() as u16);
    writer.raw(text.as_bytes());
    if !records.is_empty() {
        if records.len() > most {
            records.truncate(most);
            lost.mark(Loss::Styling);
        }
        writer.open(b"styl");
        writer.u16(records.len() as u16);
        for (from, to, style) in records {
            writer.u16(from);
            writer.u16(to);
            writer.u16(1);
            let face =
                u8::from(style.bold) | u8::from(style.italic) << 1 | u8::from(style.underline) << 2;
            writer.u8(face);
            writer.u8(size);
            writer.raw(&style.colour.unwrap_or(WHITE));
            writer.u8(255);
        }
        writer.close();
    }
    writer.finish()
}

/// The cues of a text track of `movie`, on the movie's clock as its edit
/// list places them, in order of their start; `None` for a track of no
/// text read here. Every sample is asked for before a read that failed is
/// reported, so that a source fed by its reads learns of all it lacks.
fn cues_of(
    table: &TrackTable,
    movie_timescale: u32,
    base: (i64, u32),
    source: &mut dyn Source,
    lost: &mut Lost,
) -> Result<Option<Vec<Cue>>, MediaError> {
    let track = &table.track;
    let Some(mut reader) = SampleReader::new(track) else {
        return Ok(None);
    };
    let ticks = |duration: u64| {
        let duration = i64::try_from(duration).unwrap_or(i64::MAX);
        rescale(duration, movie_timescale, track.timescale)
    };
    let (mut gap, mut from, mut until) = (0i64, 0i64, i64::MAX);
    for edit in &track.edits {
        match edit.media_time {
            None => gap = gap.saturating_add(ticks(edit.duration)),
            Some(time) => {
                from = time.max(0);
                until = from.saturating_add(ticks(edit.duration));
                break;
            }
        }
    }
    let mut cues = Vec::new();
    let mut held = 0u64;
    let mut failed = None;
    let mut buffer = Vec::new();
    // A track with an edit list counts from its first sample, one without
    // from the movie's first (a fragmented file may start late).
    let mut start = if track.edits.is_empty() {
        table
            .start
            .saturating_sub(rescale(base.0, base.1, track.timescale))
    } else {
        0
    };
    for sample in &table.samples {
        let end = start.saturating_add(i64::from(sample.duration));
        held += u64::from(sample.size);
        if held > limits::SUBTITLES_HELD {
            return Err(MediaError::unsupported(
                "a subtitle track is too large to rewrite",
            ));
        }
        buffer.resize(sample.size as usize, 0);
        match source.read_at(sample.offset, &mut buffer) {
            Ok(()) => reader.sample(start, end, &buffer, &mut cues),
            Err(error) => failed = Some(error),
        }
        start = end;
    }
    if let Some(error) = failed {
        return Err(error.into());
    }
    reader.finish(&mut cues);
    lost.append(&reader.lost);
    for cue in &mut cues {
        let place = |time: i64| {
            let time = time.clamp(from, until) - from;
            rescale(time.saturating_add(gap), track.timescale, 1_000_000)
        };
        (cue.start, cue.end) = (place(cue.start), place(cue.end));
    }
    cues.retain(|cue| cue.end > cue.start);
    Ok(Some(cues))
}

/// Where the movie's first track starts: not at zero in a fragmented file
/// cut from a longer one.
fn base_of(movie: &Movie) -> (i64, u32) {
    movie
        .tracks
        .iter()
        .map(|table| (table.start, table.track.timescale))
        .min_by(|left, right| crate::media::earlier(left.0, left.1, right.0, right.1))
        .unwrap_or((0, 1))
}

/// Puts a text track of `cues`, in order of their start on the movie's
/// clock, into `movie` for a file of `flavor`, as `track` describes it:
/// a table whose samples are in `Movie::made`.
pub fn add_track(
    movie: &mut Movie,
    mut track: Track,
    cues: Vec<Cue>,
    flavor: Flavor,
    lost: &mut Lost,
) -> Result<TrackTable, MediaError> {
    let picture = movie.tracks.iter().find_map(|table| table.track.video);
    let mut lane = CueLane::new(track.codec == Codec::WebVtt, font_size(picture));
    for cue in cues {
        lane.add(cue)?;
    }
    track.timescale = TIMESCALE;
    track.native = None;
    track.edits = Vec::new();
    let (entry, look) = describe(&track, picture, flavor)?;
    let mut samples = Vec::new();
    let mut first = None;
    let mut length = 0u64;
    while let Some(sample) = lane.settle(None) {
        first.get_or_insert(sample.start);
        length += u64::from(sample.duration);
        samples.push(Sample {
            offset: movie.made.len() as u64,
            size: sample.data.len() as u32,
            duration: sample.duration,
            composition: 0,
            sync: true,
            dependency: 0,
        });
        movie.made.extend_from_slice(&sample.data);
    }
    lost.append(&lane.lost);
    let base = base_of(movie);
    track.native = Some(Native::SampleEntry(entry));
    track.duration = Some(length);
    let in_movie = |ticks: i64| rescale(ticks, TIMESCALE, movie.timescale).max(0) as u64;
    if let Some(first) = first.filter(|first| *first > 0) {
        track.edits = vec![
            Edit {
                duration: in_movie(first),
                media_time: None,
            },
            Edit {
                duration: in_movie(i64::try_from(length).unwrap_or(i64::MAX)),
                media_time: Some(0),
            },
        ];
    }
    Ok(TrackTable {
        track,
        samples,
        start: rescale(base.0, base.1, TIMESCALE),
        matrix: look.matrix,
        flags: look.flags,
        layer: look.layer,
        alternate_group: look.alternate_group,
        volume: look.volume,
        width: look.width,
        height: look.height,
        handler: look.handler,
        handler_name: look.handler_name,
        creation: 0,
        modification: 0,
        media_header: Vec::new(),
        udta: look.udta,
        tref: None,
        constant_size: 0,
        extra: Vec::new(),
        edit_rates: Vec::new(),
        made: true,
    })
}

/// Rewrites the text tracks of `movie` that a file of `flavor` has no
/// description for as `tx3g`: QuickTime's own `text` into MP4, WebVTT into
/// a QuickTime file. What that loses is said in the sentences returned.
pub fn cross(
    movie: &mut Movie,
    flavor: Flavor,
    source: &mut dyn Source,
) -> Result<Vec<String>, MediaError> {
    let mut lost = Lost::default();
    if movie.flavor == flavor {
        return Ok(Vec::new());
    }
    let base = base_of(movie);
    let mut failed = None;
    for index in 0..movie.tracks.len() {
        let table = &movie.tracks[index];
        let track = &table.track;
        let foreign = match entry_kind(track) {
            Some(kind) => &kind == b"text" || (&kind == b"wvtt" && flavor == Flavor::QuickTime),
            None => false,
        };
        if track.kind != TrackKind::Subtitle || track.chapters || !foreign {
            continue;
        }
        let cues = match cues_of(table, movie.timescale, base, source, &mut lost) {
            Ok(Some(cues)) => cues,
            Ok(None) => continue,
            Err(error) => {
                failed = Some(error);
                continue;
            }
        };
        let mut described = track.clone();
        described.codec = Codec::Text;
        described.config = Vec::new();
        let id = track.id;
        let made = add_track(movie, described, cues, flavor, &mut lost)?;
        movie.tracks[index] = made;
        movie.tracks[index].track.id = id;
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(lost.sentences()),
    }
}

/// A cue shown now, in ticks.
struct Shown {
    start: i64,
    end: i64,
    /// What `vsid` calls it.
    number: u32,
    bytes: u64,
    cue: Cue,
}

/// One sample of a text track, in its ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSample {
    pub start: i64,
    pub duration: u32,
    pub data: Vec<u8>,
}

/// Cues on their way to being samples. They come in order of their
/// start; a sample goes out once no cue still to come can change it.
pub struct CueLane {
    webvtt: bool,
    /// The font's points, which every style says again.
    size: u8,
    waiting: VecDeque<Shown>,
    shown: Vec<Shown>,
    /// Where the next sample starts.
    at: Option<i64>,
    last_start: i64,
    count: u32,
    /// Bytes written again for cues that share samples.
    repeated: u64,
    pub lost: Lost,
}

impl CueLane {
    /// A lane of `tx3g` samples (`size`: `font_size`), or of `wvtt` ones.
    pub fn new(webvtt: bool, size: u8) -> CueLane {
        CueLane {
            webvtt,
            size,
            waiting: VecDeque::new(),
            shown: Vec::new(),
            at: None,
            last_start: i64::MIN,
            count: 0,
            repeated: 0,
            lost: Lost::default(),
        }
    }

    /// The bytes of a sample that shows nothing: a length of zero, or a
    /// `vtte` box.
    pub fn blank_size(&self) -> u32 {
        if self.webvtt { 8 } else { 2 }
    }

    /// Takes the next cue (its times in microseconds). One with nothing
    /// to show is counted and left out.
    pub fn add(&mut self, cue: Cue) -> Result<(), MediaError> {
        self.lost.next_cue();
        if cue.start.abs() > LATEST || cue.end.abs() > LATEST {
            return Err(MediaError::malformed(
                "a subtitle cue's time is out of range",
            ));
        }
        let ticks = |micros: i64| rescale(micros, 1_000_000, TIMESCALE);
        let start = ticks(cue.start).max(0);
        let end = ticks(cue.end);
        let blank = cue.runs.iter().all(|run| run.text.trim().is_empty());
        if blank || end <= start {
            self.lost.mark(Loss::Empty);
            return Ok(());
        }
        if start < self.last_start {
            return Err(MediaError::malformed(format!(
                "a subtitle cue that starts at {start} ms comes after one that starts at {} ms: cues come in order of their start",
                self.last_start
            )));
        }
        if !self.webvtt {
            if !cue.settings.is_empty() {
                self.lost.mark(Loss::Placement);
            }
            if !cue.id.is_empty() && !cue.id.bytes().all(|byte| byte.is_ascii_digit()) {
                self.lost.mark(Loss::Identifiers);
            }
        }
        self.last_start = start;
        self.count = self.count.wrapping_add(1);
        let bytes = cue.runs.iter().map(|run| run.text.len() as u64 + 16).sum();
        self.waiting.push_back(Shown {
            start,
            end,
            number: self.count,
            bytes,
            cue,
        });
        Ok(())
    }

    /// `add`, for a cue of a file that may have them out of order: one
    /// that starts before the last is shown from where that starts.
    pub fn add_in_file_order(&mut self, mut cue: Cue) -> Result<(), MediaError> {
        // Before the first cue nothing is earlier.
        let last = rescale(self.last_start.max(0), TIMESCALE, 1_000_000);
        if self.count > 0 && cue.start < last {
            cue.start = last;
            if cue.end > last {
                self.lost.next_cue();
                self.lost.mark(Loss::Moved);
            }
        }
        self.add(cue)
    }

    /// The samples that are certain and start before `until` (ticks);
    /// `None`: no cue is to come, and every sample there is.
    pub fn settle(&mut self, until: Option<i64>) -> Option<TextSample> {
        let mut at = match self.at {
            Some(at) => at,
            None => self.waiting.front()?.start,
        };
        if until.is_some_and(|until| at >= until) {
            return None;
        }
        self.at = Some(at);
        while let Some(next) = self.waiting.front()
            && next.start <= at
        {
            self.crowd();
            self.shown.extend(self.waiting.pop_front());
        }
        self.shown.retain(|shown| shown.end > at);
        let ends = self.shown.iter().map(|shown| shown.end).min();
        let next = match (ends, self.waiting.front()) {
            (Some(end), Some(waiting)) => end.min(waiting.start),
            (None, Some(waiting)) => waiting.start,
            (Some(end), None) if until.is_none() => end,
            // What comes next may start within this sample.
            _ => return None,
        };
        // A sample lasts 32 bits of ticks at most: 49 days.
        let duration = u32::try_from(next - at).unwrap_or(u32::MAX);
        let data = self.compose(at, next);
        let sample = TextSample {
            start: at,
            duration,
            data,
        };
        at += i64::from(duration);
        self.at = Some(at);
        Some(sample)
    }

    /// Makes room for one more cue among those shown: what they cost to
    /// write again is counted, and past its bound (or `MOST_AT_ONCE`
    /// cues) they end here.
    fn crowd(&mut self) {
        let at = self.at.unwrap_or(i64::MIN);
        let again: u64 = self
            .shown
            .iter()
            .filter(|shown| shown.end > at)
            .map(|shown| shown.bytes)
            .sum();
        // Written again where the cue starts, and where it ends.
        self.repeated = self.repeated.saturating_add(2 * again);
        if self.shown.len() >= MOST_AT_ONCE || self.repeated > limits::SUBTITLES_REPEATED {
            for _ in self.shown.drain(..) {
                self.lost.next_cue();
                self.lost.mark(Loss::Cut);
            }
        }
    }

    fn compose(&mut self, at: i64, next: i64) -> Vec<u8> {
        self.lost.next_cue();
        if !self.webvtt {
            if self.shown.len() > 1 {
                self.lost.mark(Loss::Joined);
            }
            let cues = self.shown.iter().map(|shown| &shown.cue);
            return timed_sample(cues, self.size, &mut self.lost);
        }
        let mut writer = BoxWriter::new();
        if self.shown.is_empty() {
            writer.leaf(b"vtte", &[]);
        }
        for shown in &self.shown {
            let cue = &shown.cue;
            writer.open(b"vttc");
            // A cue in more samples than one says that it is one.
            if shown.start < at || shown.end > next {
                writer.leaf(b"vsid", &shown.number.to_be_bytes());
            }
            for (kind, text) in [(b"iden", &cue.id), (b"sttg", &cue.settings)] {
                if !text.is_empty() {
                    writer.leaf(kind, text.as_bytes());
                }
            }
            let text = vtt_text(&cue.runs, &mut self.lost);
            writer.leaf(b"payl", text.as_bytes());
            writer.close();
        }
        writer.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(webvtt: bool, cues: &[Cue]) -> (Vec<TextSample>, Lost) {
        let mut lane = CueLane::new(webvtt, 18);
        for cue in cues {
            lane.add(cue.clone()).unwrap();
        }
        let samples = std::iter::from_fn(|| lane.settle(None)).collect();
        (samples, lane.lost)
    }

    fn read(webvtt: bool, samples: &[TextSample]) -> Vec<Cue> {
        let (codec, entry) = if webvtt {
            (Codec::WebVtt, webvtt_entry(b""))
        } else {
            (Codec::Text, timed_entry(true, (0, 0), 18))
        };
        let mut track = Track::new(1, TrackKind::Subtitle, codec, TIMESCALE);
        track.native = Some(Native::SampleEntry(entry));
        assert_eq!(is_forced(&track), !webvtt);
        let mut reader = SampleReader::new(&track).unwrap();
        let mut cues = Vec::new();
        for sample in samples {
            let end = sample.start + i64::from(sample.duration);
            reader.sample(sample.start * 1000, end * 1000, &sample.data, &mut cues);
        }
        reader.finish(&mut cues);
        cues
    }

    fn styled() -> Cue {
        let mut cue = Cue::plain(1_000_000, 2_000_000, "é ");
        cue.runs.push(Run {
            text: "x\ny".to_string(),
            style: Style {
                bold: true,
                italic: true,
                underline: false,
                colour: Some([255, 255, 0]),
            },
        });
        cue
    }

    #[test]
    fn cues_and_the_gaps_between_them_are_samples_and_back() {
        let cues = [
            styled(),
            Cue::plain(2_000_000, 3_000_000, "next"),
            Cue::plain(5_000_000, 6_500_000, "after a gap"),
        ];
        for webvtt in [false, true] {
            let (made, lost) = samples(webvtt, &cues);
            assert_eq!(lost, Lost::default());
            let times: Vec<(i64, u32)> = made.iter().map(|one| (one.start, one.duration)).collect();
            assert_eq!(
                times,
                [(1000, 1000), (2000, 1000), (3000, 2000), (5000, 1500)]
            );
            assert_eq!(
                made[2].data,
                if webvtt {
                    b"\0\0\0\x08vtte".to_vec()
                } else {
                    vec![0, 0]
                }
            );
            assert_eq!(read(webvtt, &made), cues);
        }
    }

    #[test]
    fn cues_shown_at_once_share_their_samples() {
        let cues = [
            Cue::plain(0, 4_000_000, "a"),
            Cue::plain(1_000_000, 2_000_000, "b"),
            Cue::plain(1_000_000, 5_000_000, "c"),
        ];
        let (made, lost) = samples(false, &cues);
        let texts: Vec<String> = read(false, &made).iter().map(Cue::text).collect();
        assert_eq!(texts, ["a", "a\nb\nc", "a\nc", "c"]);
        assert_eq!(lost.count(Loss::Joined), 2);
        // WebVTT's say which cue each is of.
        let (made, lost) = samples(true, &cues);
        assert_eq!(made.len(), 4);
        assert_eq!(lost, Lost::default());
        assert_eq!(read(true, &made), cues);
    }

    #[test]
    fn a_sample_waits_until_nothing_can_change_it() {
        let mut lane = CueLane::new(false, 18);
        lane.add(Cue::plain(1_000_000, 3_000_000, "a")).unwrap();
        assert_eq!(lane.settle(Some(9000)), None);
        lane.add(Cue::plain(2_000_000, 4_000_000, "b")).unwrap();
        assert_eq!(lane.settle(Some(500)), None);
        assert_eq!(lane.settle(Some(9000)).unwrap().duration, 1000);
        assert_eq!(lane.settle(Some(9000)), None);
        assert!(lane.add(Cue::plain(1_500_000, 4_000_000, "c")).is_err());
        assert_eq!(lane.settle(None).unwrap().start, 2000);
        assert_eq!(lane.settle(None).unwrap().start, 3000);
        assert_eq!(lane.settle(None), None);
    }

    #[test]
    fn a_files_cues_out_of_order_are_shown_late_not_refused() {
        let mut lane = CueLane::new(true, 18);
        for (start, end, text) in [(2, 3, "a"), (1, 4, "b"), (0, 1, "c")] {
            let cue = Cue::plain(start * 1_000_000, end * 1_000_000, text);
            lane.add_in_file_order(cue).unwrap();
        }
        let made: Vec<TextSample> = std::iter::from_fn(|| lane.settle(None)).collect();
        let shown: Vec<(i64, i64, String)> = read(true, &made)
            .iter()
            .map(|cue| (cue.start / 1_000_000, cue.end / 1_000_000, cue.text()))
            .collect();
        assert_eq!(shown, [(2, 3, "a".to_string()), (2, 4, "b".to_string())]);
        assert_eq!(lane.lost.count(Loss::Moved), 1);
        assert_eq!(lane.lost.count(Loss::Empty), 1);
    }

    #[test]
    fn a_crowd_of_cues_is_bounded() {
        let text = "x".repeat(60_000);
        let mut lane = CueLane::new(false, 18);
        let mut written = 0u64;
        for index in 0..20_000i64 {
            let text = if index < 20 { &text } else { "y" };
            lane.add(Cue::plain(index * 1000, LATEST, text)).unwrap();
            while let Some(sample) = lane.settle(Some(index)) {
                written += sample.data.len() as u64;
            }
        }
        assert!(written < 3 * limits::SUBTITLES_REPEATED, "{written}");
        assert!(lane.lost.count(Loss::Cut) > 0);
    }

    #[test]
    fn damaged_samples_read_as_what_is_whole() {
        let (made, _) = samples(false, &[styled()]);
        let (vtt, _) = samples(true, &[styled()]);
        for (webvtt, whole) in [(false, &made[0].data), (true, &vtt[0].data)] {
            for cut in 0..whole.len() {
                let sample = TextSample {
                    start: 0,
                    duration: 1,
                    data: whole[..cut].to_vec(),
                };
                read(webvtt, &[sample]);
            }
        }
        let utf16 = TextSample {
            start: 0,
            duration: 5,
            data: vec![0, 4, 0xFE, 0xFF, 0x5B, 0x57],
        };
        assert_eq!(read(false, &[utf16])[0].text(), "字");
    }
}
