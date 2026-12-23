//! A Matroska, WebM or MPEG-TS file for a player and an editor: what
//! `io::isobmff::index` gives of an MP4 file (the tracks described as
//! `media::index::TrackInfo`, each track's samples as the columns of a
//! `SampleIndex`), for the containers that keep no index of their
//! samples. `DOCS/formats/media.md` ("The index for a player") says
//! what each container can and cannot state.
//!
//! The index is made by reading the file through once, with the
//! reader a conversion uses (`io::matroska`, `io::mpegts`), which hands
//! every packet to a sink that keeps where it lies, how long it is,
//! its times and what kind of picture it holds, and lets the bytes go.
//! The pass is taken as far as it is asked (`scan`): to a sample, for a
//! caller that plays a file from its start while the rest is read, or
//! to the end. A Matroska file's Cues, when it has them, are read
//! first and alone: its key frames' times, before any cluster is read.
//!
//! A packet stored as one run of the file (a Matroska frame, laced or
//! not) is given as that range and never read here again. The others
//! (a transport stream's access units and audio frames, put together
//! from the payloads of many transport packets; a Matroska frame that
//! lost its first bytes to header stripping or was deflated) are read
//! again when asked for (`fetch`): the reader goes on from the unit
//! the packet begins in (`Steps::jump`), and hands the packets over as
//! it did the first time.
//!
//! The file stays with its host, which feeds the ranges asked for
//! (`Step::Need`): what is held is the index and a slice of the file.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use crate::audio::Source as ByteSource;
use crate::audio::window::{Front, Window};
use crate::io::ebml::UNKNOWN;
use crate::io::matroska::cues::{self, CuePoint};
use crate::io::matroska::{MatroskaReader, ids};
use crate::io::mpegts::MpegTsReader;

use super::index::{
    AudioInfo, DAMAGED, Facts, HighRange, LEADING, Level, OPEN, SYNC, SampleIndex, TrackInfo,
    VideoInfo, closed_by_time, gcd, leading_by_time, reorder_depth,
};
use super::params::{self, Colour, SampleBytes, Stream};
use super::stream::slices::Reach;
use super::stream::{self, Header, Kind, Landmarks, MediaSink, Steps, awaits, bridge};
use super::{Codec, MediaError, Source, TrackKind};

/// The containers read here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    /// Matroska and WebM.
    Matroska,
    MpegTs,
}

/// What a call answers when it does not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Feed this range of the file (an offset and a length) and call
    /// again.
    Need(u64, u64),
    Ready,
}

/// One packet read again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// When it is shown, in the track's timescale.
    pub pts: i64,
    /// How long it lasts, when its block or its frame says.
    pub duration: Option<u32>,
    /// The index's flags, as far as the packet alone says.
    pub flags: u8,
    pub data: Vec<u8>,
}

/// What the pass asks for at a time, and what reading packets again
/// does.
const PASS_CHUNK: u64 = 1 << 20;
const FETCH_CHUNK: u64 = 256 << 10;

/// The most packets a file is indexed for: past three days of sixty
/// pictures a second, and what a file of empty laced frames is held
/// to (29 bytes a packet are kept).
const MOST_SAMPLES: usize = 1 << 24;

/// The largest Cues element read, and the most points kept.
const MAX_CUES_BYTES: u64 = 16 << 20;
const MAX_CUE_POINTS: usize = 1 << 20;

/// The bytes of packets one `fetch` hands over at most; the caller asks
/// again for the rest.
const FETCH_BYTES: usize = 32 << 20;

/// The bytes of a first key sample read for its high dynamic range
/// messages.
const LIGHT_HEAD: usize = 4096;

/// Kept beside a sample's flags: the container called it a key, and
/// the packet came with a duration.
const KEYED: u8 = 0x40;
const STATED: u8 = 0x80;
const SHOWN: u8 = 0x1F;

/// The ticks of a 33-bit time stamp: a transport stream's times agree
/// when they differ by a whole number of these.
const WRAP: i64 = 1 << 33;

/// One track's samples as they came, a column a field.
struct Lane {
    kind: Kind,
    codec: Codec,
    stream: Stream,
    classifies: bool,
    /// Ticks a second of the index; zero until the file's own scale is
    /// known.
    timescale: u32,
    /// Ticks a second of the reader's times, and what it took off them
    /// (Matroska's codec delay), in those.
    from: u32,
    delay: i64,
    /// Whether the packets are runs of the file.
    direct: Option<bool>,
    /// Where a direct packet lies; else where the unit starts that it
    /// begins in.
    place: Vec<u64>,
    size: Vec<u32>,
    pts: Vec<i64>,
    /// Presentation time less decode time, once a packet states both.
    back: Vec<i32>,
    duration: Vec<u32>,
    flags: Vec<u8>,
    /// What the last packet said to drop from its end, in the reader's
    /// ticks.
    discard: u64,
    bytes: u64,
    /// The stream's high dynamic range messages are still to be read.
    unlit: bool,
    /// A VP9 stream without a configuration record: its first key
    /// frame says what the record would.
    unnamed: bool,
}

impl Lane {
    fn new(track: &stream::Track, matroska: bool) -> Lane {
        let shared = bridge::shared_track(track, 0, None);
        let entry = match shared.codec {
            Codec::Hevc => b"hvc1",
            _ => b"avc1",
        };
        let stream = params::describe(&shared.codec, &shared.config, entry);
        let lit = matches!(shared.codec, Codec::H264 | Codec::Hevc | Codec::Av1);
        Lane {
            kind: track.kind,
            classifies: track.kind == Kind::Video && params::classifies(&shared.codec),
            unlit: track.kind == Kind::Video && lit,
            unnamed: shared.codec == Codec::Vp9 && shared.config.is_empty(),
            codec: shared.codec,
            stream,
            timescale: if matroska { 0 } else { track.timescale },
            from: track.timescale.max(1),
            delay: track.codec_delay.min(i64::MAX as u64) as i64,
            direct: None,
            place: Vec::new(),
            size: Vec::new(),
            pts: Vec::new(),
            back: Vec::new(),
            duration: Vec::new(),
            flags: Vec::new(),
            discard: 0,
            bytes: 0,
        }
    }

    /// The reader's `ticks` in the index's.
    fn ticks(&self, ticks: i64) -> i64 {
        let to = if self.timescale == 0 {
            self.from
        } else {
            self.timescale
        };
        stream::rescale(ticks, u64::from(to), u64::from(self.from))
    }

    /// The kind of the picture in `data`, as index flags; `None` for a
    /// track whose packets say nothing the container does not.
    fn kind_of(&self, data: &[u8]) -> Option<u8> {
        if !self.classifies {
            return None;
        }
        if data.is_empty() {
            return Some(DAMAGED);
        }
        let mut read = |within: u64, buffer: &mut [u8]| {
            let found = usize::try_from(within)
                .ok()
                .and_then(|start| data.get(start..start.checked_add(buffer.len())?));
            match found {
                Some(bytes) => {
                    buffer.copy_from_slice(bytes);
                    Ok(())
                }
                None => Err(MediaError::malformed("a read past a packet's end")),
            }
        };
        let mut bytes = SampleBytes {
            size: data.len() as u64,
            read: &mut read,
        };
        match params::classify(&self.codec, &self.stream, &mut bytes) {
            Ok(kind) => Some(kind.unwrap_or(0)),
            Err(_) => Some(DAMAGED),
        }
    }

    /// The flags of a packet, from what it holds and what the
    /// container calls it.
    fn flags_of(&self, keyframe: bool, data: &[u8]) -> u8 {
        match self.kind_of(data) {
            Some(kind) => kind,
            None if keyframe => SYNC,
            None => 0,
        }
    }

    /// Reads the stream's high dynamic range messages from a key
    /// sample.
    fn light(&mut self, data: &[u8]) {
        let head = data.get(..data.len().min(LIGHT_HEAD)).unwrap_or_default();
        match self.codec {
            Codec::Av1 => params::av1::read_sample_light(head, &mut self.stream),
            Codec::Hevc => params::read_unit_light(head, true, &mut self.stream),
            _ => params::read_unit_light(head, false, &mut self.stream),
        }
        self.unlit = false;
    }
}

/// The sink of the pass: every packet's place, length, times and kind.
#[derive(Default)]
struct Keep {
    matroska: bool,
    header: Option<Header>,
    lanes: Vec<Lane>,
    /// Where the unit starts that the packets now coming begin in.
    unit: u64,
    count: usize,
}

impl MediaSink for Keep {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        if self.header.is_none() {
            self.lanes = header
                .tracks
                .iter()
                .map(|track| Lane::new(track, self.matroska))
                .collect();
            self.header = Some(header.clone());
        }
        Ok(())
    }

    fn packet(&mut self, packet: &stream::Packet<'_>) -> io::Result<()> {
        let Some(lane) = self.lanes.get_mut(packet.track) else {
            return Ok(());
        };
        self.count += 1;
        if self.count > MOST_SAMPLES {
            return Err(io::Error::other(
                "the file holds more packets than any real one: it is not indexed",
            ));
        }
        let direct = *lane.direct.get_or_insert(packet.origin.is_some());
        let pts = lane.ticks(packet.pts.saturating_add(lane.delay));
        let mut flags = lane.flags_of(packet.keyframe, packet.data);
        if packet.keyframe {
            flags |= KEYED;
        }
        let mut size = u32::try_from(packet.data.len()).unwrap_or(u32::MAX);
        let place = match (direct, packet.origin) {
            (true, Some(origin)) => origin,
            (true, None) => {
                // A track of runs of the file with a packet that is
                // none: it cannot be given as the others are.
                flags |= DAMAGED;
                size = 0;
                0
            }
            (false, _) => self.unit,
        };
        let mut duration = 0;
        if let Some(stated) = packet.duration {
            flags |= STATED;
            let ticks = lane.ticks(stated.min(i64::MAX as u64) as i64);
            duration = ticks.clamp(0, i64::from(u32::MAX)) as u32;
        }
        match packet.dts {
            Some(dts) => {
                let back = pts.saturating_sub(lane.ticks(dts.saturating_add(lane.delay)));
                lane.back.resize(lane.pts.len(), 0);
                let limit = i64::from(i32::MAX);
                lane.back.push(back.clamp(-limit, limit) as i32);
            }
            None if !lane.back.is_empty() => lane.back.push(0),
            None => {}
        }
        if lane.unlit && flags & (SYNC | OPEN) != 0 {
            lane.light(packet.data);
        }
        if lane.unnamed
            && flags & SYNC != 0
            && let Some(stream) = params::vp9::describe_key(packet.data)
        {
            lane.stream = stream;
            lane.unnamed = false;
        }
        lane.place.push(place);
        lane.size.push(size);
        lane.pts.push(pts);
        lane.duration.push(duration);
        lane.flags.push(flags);
        lane.discard = packet.discard_end;
        lane.bytes += u64::from(size);
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn unit(&mut self, offset: u64) {
        self.unit = offset;
    }
}

/// A sink that keeps nothing: a reader stepped to its header.
struct Pass;

impl MediaSink for Pass {
    fn start(&mut self, _header: &Header) -> io::Result<()> {
        Ok(())
    }

    fn packet(&mut self, _packet: &stream::Packet<'_>) -> io::Result<()> {
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A packet as the reader handed it over, in the reader's ticks.
struct Taken {
    pts: i64,
    duration: Option<u64>,
    keyframe: bool,
    data: Vec<u8>,
}

/// The sink of a read of packets again: one track's, after `skip` of
/// them, or from the first key frame at or after `from`.
struct Take {
    track: usize,
    skip: usize,
    from: Option<i64>,
    want: usize,
    taken: Vec<Taken>,
    bytes: usize,
}

impl MediaSink for Take {
    fn start(&mut self, _header: &Header) -> io::Result<()> {
        Ok(())
    }

    fn packet(&mut self, packet: &stream::Packet<'_>) -> io::Result<()> {
        if packet.track != self.track || self.done() {
            return Ok(());
        }
        if self.skip > 0 {
            self.skip -= 1;
            return Ok(());
        }
        if let Some(from) = self.from {
            if !packet.keyframe || packet.pts < from {
                return Ok(());
            }
            self.from = None;
        }
        self.bytes += packet.data.len();
        self.taken.push(Taken {
            pts: packet.pts,
            duration: packet.duration,
            keyframe: packet.keyframe,
            data: packet.data.to_vec(),
        });
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn done(&self) -> bool {
        self.taken.len() >= self.want || self.bytes >= FETCH_BYTES
    }
}

/// How a step of a reader came out.
enum Stepped {
    More,
    Ended,
    /// A read waits for bytes: the window says which.
    Waits,
}

/// A reader of the file and the slices of the file it reads through.
struct Reading {
    window: Rc<RefCell<Window>>,
    reader: Box<dyn Steps>,
    ended: bool,
}

impl Reading {
    fn new(container: Container, length: u64, chunk: u64) -> Reading {
        let window = Rc::new(RefCell::new(Window::new(length, chunk)));
        let source = ByteSource::owned(Box::new(Front::new(Rc::clone(&window))));
        let reader: Box<dyn Steps> = match container {
            Container::Matroska => Box::new(MatroskaReader::owning(source)),
            Container::MpegTs => Box::new(MpegTsReader::owning(source)),
        };
        Reading {
            window,
            reader,
            ended: false,
        }
    }

    /// A step that came back whole took what was fed for it.
    fn settle(&mut self) -> Result<(), MediaError> {
        let mut window = self.window.borrow_mut();
        if window.waits() {
            return Err(MediaError::malformed(
                "a read that waited for more of the file was passed over",
            ));
        }
        window.progress();
        Ok(())
    }

    /// One unit of the file into `sink`; at the file's end, what the
    /// reader held.
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<Stepped, MediaError> {
        if self.ended {
            return Ok(Stepped::Ended);
        }
        let stepped = match self.reader.step(sink) {
            Ok(true) => {
                self.settle()?;
                return Ok(Stepped::More);
            }
            Ok(false) => self.reader.end(sink),
            Err(error) => Err(error),
        };
        match stepped {
            Ok(()) => {
                self.settle()?;
                self.ended = true;
                Ok(Stepped::Ended)
            }
            Err(error) if awaits(&error) => Ok(Stepped::Waits),
            Err(error) => Err(bridge::shared_error(error)),
        }
    }

    /// The range the read that waits wants.
    fn need(&mut self) -> Result<Option<(u64, u64)>, MediaError> {
        self.window
            .borrow_mut()
            .need()
            .map_err(bridge::shared_error)
    }
}

/// Which of the file's readers the host feeds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Feeding {
    Pass,
    Fetch,
    Cues,
}

/// How far the reading of a Matroska file's Cues has come.
enum CueState {
    /// Not looked for yet.
    Unread,
    /// The element's header is read at this offset.
    Head(u64),
    /// Its body: where it starts and how long it is.
    Body(u64, u64),
    Done,
}

/// What a read of packets again was asked for, and what it has so far.
struct Fetching {
    asked: (usize, i64, usize, bool),
    take: Take,
    /// The reader has been sent to the unit.
    jumped: bool,
    unit: u64,
}

/// A Matroska, WebM or MPEG-TS file opened for its packets.
pub struct Scanned {
    container: Container,
    length: u64,
    pass: Reading,
    /// A second reader, for packets read again while the pass is on its
    /// way.
    fetch: Option<Reading>,
    fetching: Option<Fetching>,
    keep: Keep,
    /// Where the reader says the file's units lie, and for Matroska
    /// the nanoseconds of a tick and where the Cues are.
    landmarks: Landmarks,
    cue_state: CueState,
    /// The slices of the file the Cues are read through.
    cue_window: Option<Rc<RefCell<Window>>>,
    /// The Cues' points, as the file lists them.
    cues: Vec<CuePoint>,
    feeding: Feeding,
    /// The file as far as it is known: whole once the pass has ended.
    pub facts: Facts,
    pub tracks: Vec<TrackInfo>,
    pub warnings: Vec<(&'static str, String)>,
    described: bool,
}

fn warning_code(message: &str) -> &'static str {
    if message.contains("cut short") || message.contains("ends inside") {
        "truncated"
    } else if message.contains("dropped") {
        "track-skipped"
    } else {
        "note"
    }
}

/// `value` as a fraction of whole numbers, the simplest that gives
/// back `nanoseconds` when a second is divided by it: frames a second
/// from a stated frame length.
fn rate_of(nanoseconds: u64) -> Option<(u32, u32)> {
    const SECOND: u64 = 1_000_000_000;
    if nanoseconds == 0 || nanoseconds > SECOND * 1000 {
        return None;
    }
    // The convergents of a second over the length.
    let (mut over, mut under) = (SECOND, nanoseconds);
    let (mut num, mut den) = (1u64, 0u64);
    let (mut last_num, mut last_den) = (0u64, 1u64);
    for _ in 0..32 {
        if under == 0 {
            break;
        }
        let whole = over / under;
        (over, under) = (under, over % under);
        let next_num = whole.checked_mul(num)?.checked_add(last_num)?;
        let next_den = whole.checked_mul(den)?.checked_add(last_den)?;
        (last_num, last_den) = (num, den);
        (num, den) = (next_num, next_den);
        if num == 0 || num > u64::from(u32::MAX) || den > u64::from(u32::MAX) {
            return None;
        }
        let back = (SECOND * den + num / 2) / num;
        if back == nanoseconds {
            return Some((num as u32, den as u32));
        }
    }
    None
}

/// `times` with each one's place among them, in rising order (equal
/// times in the order they came): the one sort here.
fn in_order(times: &[i64]) -> Vec<(i64, u32)> {
    let mut order: Vec<(i64, u32)> = times
        .iter()
        .enumerate()
        .map(|(at, time)| (*time, at as u32))
        .collect();
    if times.windows(2).any(|pair| pair[1] < pair[0]) {
        order.sort_unstable();
    }
    order
}

/// Decode times for presentation times that come without (`order` is
/// `in_order` of them): the same times in rising order, each sample
/// given the one `depth` places before its own (the most pictures that
/// are decoded before one shown before them), so that no sample is
/// decoded after it is shown.
fn decode_times(pts: &[i64], order: &[(i64, u32)]) -> Vec<i64> {
    let depth = reorder_depth(pts) as usize;
    if depth == 0 {
        return pts.to_vec();
    }
    let first = order.first().map_or(0, |(time, _)| *time);
    let step = order
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .find(|gap| *gap > 0)
        .unwrap_or(1);
    (0..pts.len())
        .map(|at| match at.checked_sub(depth) {
            Some(place) => order.get(place).map_or(first, |(time, _)| *time),
            None => first.saturating_sub(step.saturating_mul((depth - at) as i64)),
        })
        .collect()
}

impl Scanned {
    /// A file of `length` bytes of which nothing is here yet.
    pub fn new(container: Container, length: u64) -> Scanned {
        Scanned {
            container,
            length,
            pass: Reading::new(container, length, PASS_CHUNK),
            fetch: None,
            fetching: None,
            keep: Keep {
                matroska: container == Container::Matroska,
                ..Keep::default()
            },
            landmarks: Landmarks::default(),
            cue_state: CueState::Unread,
            cue_window: None,
            cues: Vec::new(),
            feeding: Feeding::Pass,
            facts: Facts {
                container: "",
                brand: String::new(),
                fragmented: false,
                created: None,
                index_first: false,
                timescale: 1000,
                duration: 0,
            },
            tracks: Vec::new(),
            warnings: Vec::new(),
            described: false,
        }
    }

    /// Takes the file's bytes at `offset`, for the reader that last
    /// asked.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), &'static str> {
        let window = match self.feeding {
            Feeding::Pass => Some(&self.pass.window),
            Feeding::Fetch => self.fetch.as_ref().map(|reading| &reading.window),
            Feeding::Cues => self.cue_window.as_ref(),
        };
        match window {
            Some(window) => window.borrow_mut().feed(offset, bytes),
            None => Ok(()),
        }
    }

    /// Whether the whole file has been read: the index is whole.
    pub fn complete(&self) -> bool {
        self.pass.ended
    }

    /// How far into the file the pass has come.
    pub fn reached(&self) -> u64 {
        if self.pass.ended {
            self.length
        } else {
            self.pass.window.borrow().position()
        }
    }

    /// The samples of track `track` indexed so far.
    pub fn known(&self, track: usize) -> usize {
        self.keep.lanes.get(track).map_or(0, |lane| lane.pts.len())
    }

    /// Whether the packets of track `track` are runs of the file, read
    /// by the host from where `ranges` says; otherwise `fetch` reads
    /// them.
    pub fn direct(&self, track: usize) -> bool {
        let lane = self.keep.lanes.get(track);
        match lane.and_then(|lane| lane.direct) {
            Some(direct) => direct,
            // Nothing read of it yet: Matroska stores runs unless the
            // track says otherwise, a transport stream never does.
            None => self.container == Container::Matroska,
        }
    }

    /// The file's tags and pictures.
    pub fn metadata(&self) -> Option<&stream::Metadata> {
        self.keep.header.as_ref().map(|header| &header.metadata)
    }

    fn wait(&mut self, feeding: Feeding) -> Result<Option<Step>, MediaError> {
        self.feeding = feeding;
        let need = match feeding {
            Feeding::Pass => self.pass.need()?,
            Feeding::Fetch => match self.fetch.as_mut() {
                Some(reading) => reading.need()?,
                None => None,
            },
            Feeding::Cues => match &self.cue_window {
                Some(window) => window.borrow_mut().need().map_err(bridge::shared_error)?,
                None => None,
            },
        };
        // A read made to wait for what is already here asks for
        // nothing: the step is taken again at once.
        Ok(need
            .filter(|(_, length)| *length > 0)
            .map(|(offset, length)| Step::Need(offset, length)))
    }

    /// Reads the file's header (the tracks; in a transport stream the
    /// first packets of each), and a Matroska file's Cues: `tracks` and
    /// `facts` say what is known before the pass.
    pub fn open(&mut self) -> Result<Step, MediaError> {
        while self.keep.header.is_none() {
            match self.pass.step(&mut self.keep)? {
                Stepped::More => {}
                Stepped::Ended => break,
                Stepped::Waits => {
                    if let Some(need) = self.wait(Feeding::Pass)? {
                        return Ok(need);
                    }
                }
            }
        }
        if self.keep.header.is_none() {
            return Err(MediaError::malformed(
                "the file holds no track that can be read",
            ));
        }
        self.settle_lanes();
        if let Some(need) = self.read_cues()? {
            return Ok(need);
        }
        if !self.described {
            self.describe();
        }
        Ok(Step::Ready)
    }

    /// Gives each lane the file's own scale, once the reader knows it.
    fn settle_lanes(&mut self) {
        if let Some(landmarks) = self.pass.reader.landmarks() {
            self.landmarks = landmarks;
        }
        let timescale = self.timescale();
        for lane in &mut self.keep.lanes {
            if lane.timescale == 0 {
                lane.timescale = timescale;
            }
        }
    }

    /// Ticks a second of the file's times: a transport stream's 90
    /// kHz; for Matroska what its `TimestampScale` makes a tick when
    /// that divides a second, and nanoseconds otherwise.
    fn timescale(&self) -> u32 {
        const SECOND: u64 = 1_000_000_000;
        match self.container {
            Container::MpegTs => crate::io::mpegts::TIMESCALE,
            Container::Matroska => {
                let scale = self.landmarks.scale.max(1);
                if SECOND % scale == 0 {
                    (SECOND / scale) as u32
                } else {
                    SECOND as u32
                }
            }
        }
    }

    /// Reads the Cues where the seek head says they lie; a file
    /// without them, or with Cues that cannot be read, has none.
    fn read_cues(&mut self) -> Result<Option<Step>, MediaError> {
        loop {
            match self.cue_state {
                CueState::Done => return Ok(None),
                CueState::Unread => {
                    let place = self.landmarks.cues.filter(|at| *at < self.length);
                    match (self.container, place) {
                        (Container::Matroska, Some(at)) if !self.pass.ended => {
                            let window = Window::new(self.length, 1);
                            self.cue_window = Some(Rc::new(RefCell::new(window)));
                            self.cue_state = CueState::Head(at);
                        }
                        _ => self.cue_state = CueState::Done,
                    }
                }
                CueState::Head(at) => {
                    let wanted = (self.length - at).min(crate::io::ebml::MAX_HEADER_BYTES as u64);
                    let Some(head) = self.cue_bytes(at, wanted)? else {
                        if let Some(need) = self.wait(Feeding::Cues)? {
                            return Ok(Some(need));
                        }
                        continue;
                    };
                    let start = match cues::element_head(&head) {
                        Some((ids::CUES, size, header)) => Some((at + header as u64, size)),
                        _ => None,
                    };
                    self.cue_state = match start {
                        Some((start, size))
                            if size != UNKNOWN
                                && size <= MAX_CUES_BYTES
                                && size <= self.length.saturating_sub(start) =>
                        {
                            CueState::Body(start, size)
                        }
                        _ => CueState::Done,
                    };
                }
                CueState::Body(start, size) => {
                    let Some(body) = self.cue_bytes(start, size)? else {
                        if let Some(need) = self.wait(Feeding::Cues)? {
                            return Ok(Some(need));
                        }
                        continue;
                    };
                    self.cues = cues::points(&body, self.landmarks.segment, MAX_CUE_POINTS);
                    self.cue_state = CueState::Done;
                    self.cue_window = None;
                }
            }
        }
    }

    /// The `length` bytes at `offset`, read through the window the
    /// Cues have; `None` when they are not fed yet.
    fn cue_bytes(&mut self, offset: u64, length: u64) -> Result<Option<Vec<u8>>, MediaError> {
        let Some(window) = &self.cue_window else {
            return Ok(Some(Vec::new()));
        };
        let mut bytes = vec![0u8; length as usize];
        let mut reach = Reach::new(Rc::clone(window));
        match reach.read_at(offset, &mut bytes) {
            Ok(()) => {
                window.borrow_mut().progress();
                Ok(Some(bytes))
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            // Cues that end past the file: there are none.
            Err(_) => Ok(Some(Vec::new())),
        }
    }

    /// Reads on: to the file's end, or until `samples` of track `track`
    /// are indexed. At the end `tracks`, `facts` and `warnings` are
    /// whole.
    pub fn scan(&mut self, until: Option<(usize, usize)>) -> Result<Step, MediaError> {
        while !self.pass.ended {
            if let Some((track, samples)) = until
                && self.known(track) >= samples
            {
                return Ok(Step::Ready);
            }
            match self.pass.step(&mut self.keep)? {
                Stepped::More | Stepped::Ended => {}
                Stepped::Waits => {
                    if let Some(need) = self.wait(Feeding::Pass)? {
                        return Ok(need);
                    }
                }
            }
        }
        if self.fetch.is_some() && self.fetching.is_none() {
            // The pass's own reader reads packets again from here on.
            self.fetch = None;
        }
        self.settle_lanes();
        if !self.described || self.facts.container.is_empty() || !self.whole() {
            self.describe();
        }
        Ok(Step::Ready)
    }

    /// Whether `tracks` were described from the whole file.
    fn whole(&self) -> bool {
        let counted: usize = self.tracks.iter().map(|track| track.sample_count).sum();
        let known: usize = self.keep.lanes.iter().map(|lane| lane.pts.len()).sum();
        self.pass.ended && counted == known
    }

    /// The samples of track `track` (its place in `tracks`) indexed so
    /// far, as columns: the whole track once the file is read through.
    /// The flags are read from every packet (`Level::All`).
    pub fn index(&self, track: usize) -> Option<SampleIndex> {
        let lane = self.keep.lanes.get(track)?;
        let count = lane.pts.len();
        let pts = &lane.pts;
        let order = in_order(pts);
        let dts: Vec<i64> = if lane.back.is_empty() {
            decode_times(pts, &order)
        } else {
            pts.iter()
                .zip(lane.back.iter().chain(std::iter::repeat(&0)))
                .map(|(time, back)| time.saturating_sub(i64::from(*back)))
                .collect()
        };
        let duration = self.durations(lane, &dts, &order);
        let mut flags: Vec<u8> = lane.flags.iter().map(|flags| flags & SHOWN).collect();
        if lane.classifies {
            // HEVC's packets say which leading pictures are skipped;
            // for the others the times do.
            let hevc = lane.codec == Codec::Hevc;
            leading_by_time(pts, &mut flags, false, hevc, !hevc);
        }
        let start_ticks = lane.ticks(lane.delay);
        let end = pts
            .iter()
            .zip(&duration)
            .map(|(time, length)| time.saturating_add(i64::from(*length)))
            .max()
            .unwrap_or(0);
        let discard = lane.ticks(lane.discard.min(i64::MAX as u64) as i64);
        // What is presented starts where the delay ends, or where the
        // track's first sample is shown when that is later.
        let first = pts.iter().min().copied().unwrap_or(0);
        let presented = end
            .saturating_sub(start_ticks.max(first))
            .saturating_sub(discard);
        let counted = reorder_depth(pts);
        let stated = lane.stream.reorder.unwrap_or(0);
        let direct = lane.direct == Some(true);
        Some(SampleIndex {
            timescale: lane.timescale.max(1),
            offset: lane
                .place
                .iter()
                .zip(&lane.flags)
                .map(|(place, flags)| {
                    if direct && flags & DAMAGED == 0 {
                        i64::try_from(*place).unwrap_or(-1)
                    } else {
                        -1
                    }
                })
                .collect(),
            size: lane.size.clone(),
            pts_offset: pts
                .iter()
                .zip(&dts)
                .map(|(shown, decoded)| {
                    let limit = i64::from(i32::MAX);
                    shown.saturating_sub(*decoded).clamp(-limit, limit) as i32
                })
                .collect(),
            dts,
            duration,
            flags,
            start_ticks,
            presented_ticks: presented.max(0) as u64,
            reorder_depth: if counted > 0 { counted.max(stated) } else { 0 },
            level: Level::All,
        })
        .filter(|index| index.size.len() == count)
    }

    /// How long each sample of `lane` lasts. Matroska states a length
    /// for few of its blocks, a transport stream for none of its
    /// pictures: there a sample lasts until the next (in the order
    /// shown for Matroska, whose times are presentation times; in the
    /// order decoded for a transport stream), and the last what it
    /// states, or failing that what the one before it lasts.
    fn durations(&self, lane: &Lane, dts: &[i64], order: &[(i64, u32)]) -> Vec<u32> {
        let count = lane.pts.len();
        let mut duration = lane.duration.clone();
        let matroska = self.container == Container::Matroska;
        let stated = |at: usize| lane.flags[at] & STATED != 0;
        let timed = matches!(lane.kind, Kind::Video | Kind::Audio);
        if !timed || count == 0 {
            return duration;
        }
        if !matroska {
            if stated(0) {
                // Audio frames: counted from their samples.
                return duration;
            }
            for at in 0..count - 1 {
                let gap = dts[at + 1].saturating_sub(dts[at]);
                duration[at] = gap.clamp(0, i64::from(u32::MAX)) as u32;
            }
            if count > 1 {
                duration[count - 1] = duration[count - 2];
            }
            return duration;
        }
        let video = lane.kind == Kind::Video;
        for pair in order.windows(2) {
            let at = pair[0].1 as usize;
            let gap = pair[1].0.saturating_sub(pair[0].0);
            if at >= count {
                continue;
            }
            // A picture is shown until the next; a sound packet lasts
            // what it says when the gap to the next is not that to
            // within the rounding of the file's ticks (a hole).
            let near = (gap - i64::from(duration[at])).abs() <= 1;
            if gap > 0 && (video || !stated(at) || near) {
                duration[at] = gap.min(i64::from(u32::MAX)) as u32;
            }
        }
        duration
    }

    /// Where samples `first` to `first + count - 1` of a direct track
    /// lie: each one's offset and size. Fewer where the index ends
    /// first.
    pub fn ranges(&self, track: usize, first: usize, count: usize) -> Vec<(u64, u32)> {
        let Some(lane) = self.keep.lanes.get(track).filter(|_| self.direct(track)) else {
            return Vec::new();
        };
        let end = first.saturating_add(count).min(lane.place.len());
        let places = lane.place.get(first..end).unwrap_or_default();
        let sizes = lane.size.get(first..end).unwrap_or_default();
        places.iter().copied().zip(sizes.iter().copied()).collect()
    }

    /// When a Matroska file's Cues say key frames of track `track` are
    /// shown, in the track's timescale and rising: what is known of
    /// the key frames before the file is read through. Empty for a
    /// file without Cues.
    pub fn cue_times(&self, track: usize) -> Vec<i64> {
        let Some((number, lane)) = self.numbered(track) else {
            return Vec::new();
        };
        let times: Vec<i64> = self
            .cues
            .iter()
            .filter(|point| point.track == number)
            .map(|point| self.cue_ticks(lane, point.time))
            .collect();
        let mut times: Vec<i64> = in_order(&times).iter().map(|(time, _)| *time).collect();
        times.dedup();
        times
    }

    /// The track's number in the file, and its lane.
    fn numbered(&self, track: usize) -> Option<(u64, &Lane)> {
        let header = self.keep.header.as_ref()?;
        let number = u64::from(header.tracks.get(track)?.id);
        Some((number, self.keep.lanes.get(track)?))
    }

    /// A cue's time in the index's ticks.
    fn cue_ticks(&self, lane: &Lane, time: u64) -> i64 {
        let scale = self.landmarks.scale.max(1);
        let nanoseconds = u128::from(time) * u128::from(scale);
        let nanoseconds = i64::try_from(nanoseconds).unwrap_or(i64::MAX);
        stream::rescale(nanoseconds, u64::from(lane.timescale.max(1)), 1_000_000_000)
    }

    /// The reader packets are read again with: the pass's own once the
    /// pass has ended, a second one before.
    fn fetcher(&mut self) -> &mut Reading {
        if self.pass.ended && self.fetch.is_none() {
            self.pass.window.borrow_mut().set_chunk(FETCH_CHUNK);
            return &mut self.pass;
        }
        let (container, length) = (self.container, self.length);
        self.fetch
            .get_or_insert_with(|| Reading::new(container, length, FETCH_CHUNK))
    }

    fn fetch_feeding(&self) -> Feeding {
        if self.fetch.is_some() {
            Feeding::Fetch
        } else {
            Feeding::Pass
        }
    }

    /// Packets `first` on of track `track`, at most `count`, read
    /// again from the file; the inner `Err(Step::Need)` while bytes
    /// are wanted. Fewer packets than asked where the index ends or
    /// the packets pass 32 MiB: ask again for the rest.
    pub fn fetch(
        &mut self,
        track: usize,
        first: usize,
        count: usize,
    ) -> Result<Result<Vec<Fetched>, Step>, MediaError> {
        let Some(lane) = self.keep.lanes.get(track) else {
            return Err(MediaError::malformed("no such track"));
        };
        let end = first.saturating_add(count).min(lane.place.len());
        if first >= end {
            return Ok(Ok(Vec::new()));
        }
        let asked = (track, first as i64, end - first, false);
        if self
            .fetching
            .as_ref()
            .is_none_or(|held| held.asked != asked)
        {
            // The packets of the unit that come before the first asked
            // for are passed over.
            let unit = lane.place[first];
            let before = lane.place[..first]
                .iter()
                .rev()
                .take_while(|place| **place == unit)
                .count();
            self.fetching = Some(Fetching {
                asked,
                take: Take {
                    track,
                    skip: before,
                    from: None,
                    want: end - first,
                    taken: Vec::new(),
                    bytes: 0,
                },
                jumped: false,
                unit,
            });
        }
        let taken = match self.run_fetch()? {
            Ok(taken) => taken,
            Err(need) => return Ok(Err(need)),
        };
        let Some(lane) = self.keep.lanes.get(track) else {
            return Ok(Ok(Vec::new()));
        };
        let wrap = if self.container == Container::MpegTs {
            WRAP
        } else {
            1
        };
        let mut fetched = Vec::with_capacity(taken.len());
        for (number, packet) in taken.into_iter().enumerate() {
            let at = first + number;
            let pts = lane.ticks(packet.pts.saturating_add(lane.delay));
            // The same packets as the pass saw, or the file is not
            // read the same way twice.
            let same = lane.size.get(at) == Some(&(packet.data.len() as u32))
                && lane
                    .pts
                    .get(at)
                    .is_some_and(|known| known.wrapping_sub(pts) % wrap == 0);
            if !same {
                return Err(MediaError::malformed(
                    "a packet read again is not the packet the index holds",
                ));
            }
            fetched.push(Fetched {
                pts: lane.pts[at],
                duration: None,
                flags: lane.flags[at] & SHOWN,
                data: packet.data,
            });
        }
        Ok(Ok(fetched))
    }

    /// The packets of track `track` from the key frame the Cues name
    /// last at or before `ticks` (the first key frame of the file where
    /// they name none), at most `count`: what a file whose index is
    /// not whole yet is read by.
    pub fn fetch_from(
        &mut self,
        track: usize,
        ticks: i64,
        count: usize,
    ) -> Result<Result<Vec<Fetched>, Step>, MediaError> {
        let Some((number, lane)) = self.numbered(track) else {
            return Err(MediaError::malformed("no such track"));
        };
        let asked = (track, ticks, count, true);
        if self
            .fetching
            .as_ref()
            .is_none_or(|held| held.asked != asked)
        {
            let cue = self
                .cues
                .iter()
                .filter(|point| point.track == number)
                .filter(|point| self.cue_ticks(lane, point.time) <= ticks)
                .max_by_key(|point| point.time);
            // The reader's times are the block's less the codec delay,
            // in nanoseconds.
            let scale = self.landmarks.scale.max(1);
            let from = cue.map_or(i64::MIN, |point| {
                let nanoseconds = u128::from(point.time) * u128::from(scale);
                i64::try_from(nanoseconds)
                    .unwrap_or(i64::MAX)
                    .saturating_sub(lane.delay)
            });
            self.fetching = Some(Fetching {
                asked,
                take: Take {
                    track,
                    skip: 0,
                    from: Some(from),
                    want: count,
                    taken: Vec::new(),
                    bytes: 0,
                },
                jumped: false,
                unit: cue.map_or(self.landmarks.first_unit, |point| point.cluster),
            });
        }
        let taken = match self.run_fetch()? {
            Ok(taken) => taken,
            Err(need) => return Ok(Err(need)),
        };
        let Some(lane) = self.keep.lanes.get(track) else {
            return Ok(Ok(Vec::new()));
        };
        let fetched = taken
            .into_iter()
            .map(|packet| Fetched {
                pts: lane.ticks(packet.pts.saturating_add(lane.delay)),
                duration: packet.duration.map(|stated| {
                    let ticks = lane.ticks(stated.min(i64::MAX as u64) as i64);
                    ticks.clamp(0, i64::from(u32::MAX)) as u32
                }),
                flags: lane.flags_of(packet.keyframe, &packet.data),
                data: packet.data,
            })
            .collect();
        Ok(Ok(fetched))
    }

    /// Runs the read in `fetching` until it has its packets or wants
    /// bytes.
    fn run_fetch(&mut self) -> Result<Result<Vec<Taken>, Step>, MediaError> {
        let Some(mut fetching) = self.fetching.take() else {
            return Ok(Ok(Vec::new()));
        };
        let waits = self.drive_fetch(&mut fetching);
        match waits {
            Ok(true) => {
                let feeding = self.fetch_feeding();
                match self.wait(feeding) {
                    Ok(Some(need)) => {
                        self.fetching = Some(fetching);
                        Ok(Err(need))
                    }
                    Ok(None) => {
                        self.fetching = Some(fetching);
                        self.run_fetch()
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(false) => Ok(Ok(fetching.take.taken)),
            Err(error) => Err(error),
        }
    }

    /// Whether the read waits for bytes; false once it is done.
    fn drive_fetch(&mut self, fetching: &mut Fetching) -> Result<bool, MediaError> {
        let reading = self.fetcher();
        // A reader that has not met the file's header cannot jump.
        while reading.reader.landmarks().is_none() && !reading.ended {
            match reading.step(&mut Pass)? {
                Stepped::More | Stepped::Ended => {}
                Stepped::Waits => return Ok(true),
            }
        }
        if !fetching.jumped {
            let jumped = reading
                .reader
                .jump(fetching.unit)
                .map_err(bridge::shared_error)?;
            if !jumped {
                return Err(MediaError::malformed(
                    "the file's packets cannot be read again",
                ));
            }
            fetching.jumped = true;
        }
        while !fetching.take.done() {
            match reading.reader.step(&mut fetching.take) {
                Ok(true) => reading.settle()?,
                Ok(false) => {
                    if !fetching.take.done() {
                        // The file's end: what the reader held is the
                        // last packets.
                        match reading.reader.end(&mut fetching.take) {
                            Ok(()) => reading.settle()?,
                            Err(error) if awaits(&error) => return Ok(true),
                            Err(error) => return Err(bridge::shared_error(error)),
                        }
                    }
                    break;
                }
                Err(error) if awaits(&error) => return Ok(true),
                Err(error) => return Err(bridge::shared_error(error)),
            }
        }
        Ok(false)
    }

    /// Describes the file and its tracks from what is indexed so far.
    fn describe(&mut self) {
        let Some(header) = self.keep.header.as_ref() else {
            return;
        };
        let timescale = self.timescale();
        let mut tracks = Vec::with_capacity(header.tracks.len());
        let mut longest = 0u64;
        for (at, track) in header.tracks.iter().enumerate() {
            let Some(index) = self.index(at) else {
                continue;
            };
            let info = describe_track(track, &self.keep.lanes[at], &index);
            let end = index
                .dts
                .iter()
                .zip(&index.pts_offset)
                .zip(&index.duration)
                .map(|((decoded, offset), length)| {
                    decoded + i64::from(*offset) + i64::from(*length)
                })
                .max()
                .unwrap_or(0);
            let end = stream::rescale(end, u64::from(timescale), u64::from(index.timescale));
            longest = longest.max(end.max(0) as u64);
            tracks.push(info);
        }
        let stated = header.duration.map(|nanoseconds| {
            let nanoseconds = i64::try_from(nanoseconds).unwrap_or(i64::MAX);
            stream::rescale(nanoseconds, u64::from(timescale), 1_000_000_000).max(0) as u64
        });
        let matroska = self.container == Container::Matroska;
        let name = match (matroska, self.landmarks.webm) {
            (true, true) => "webm",
            (true, false) => "matroska",
            (false, _) => "mpegts",
        };
        self.facts = Facts {
            container: name,
            brand: if matroska {
                name.to_string()
            } else {
                String::new()
            },
            fragmented: false,
            created: None,
            index_first: self
                .landmarks
                .cues
                .is_some_and(|cues| cues < self.landmarks.first_unit),
            timescale,
            duration: stated.unwrap_or(longest),
        };
        self.tracks = tracks;
        let notes = self.pass.reader.take_notes();
        for said in notes.losses.into_iter().chain(notes.warnings) {
            if !self.warnings.iter().any(|(_, known)| *known == said) {
                self.warnings.push((warning_code(&said), said));
            }
        }
        self.described = true;
    }
}

fn describe_video(track: &stream::Track, lane: &Lane, index: &SampleIndex) -> VideoInfo {
    let stated = track.video.unwrap_or_default();
    let stream = lane.stream.clone();
    let (width, height) = match (stated.width, stated.height) {
        (0, _) | (_, 0) => (stream.width, stream.height),
        size => size,
    };
    let mut pixel_aspect = stream.pixel_aspect.unwrap_or((1, 1));
    let mut display = (
        (u64::from(width) * u64::from(pixel_aspect.0))
            .checked_div(u64::from(pixel_aspect.1))
            .unwrap_or(u64::from(width)),
        u64::from(height),
    );
    if stated.display_width > 0 && stated.display_height > 0 && width > 0 && height > 0 {
        display = (
            u64::from(stated.display_width),
            u64::from(stated.display_height),
        );
        let across = display.0 * u64::from(height);
        let down = display.1 * u64::from(width);
        let (mut larger, mut smaller) = (across, down);
        while smaller != 0 {
            (larger, smaller) = (smaller, larger % smaller);
        }
        let divisor = larger.max(1);
        let limit = u64::from(u32::MAX);
        pixel_aspect = (
            (across / divisor).min(limit) as u32,
            (down / divisor).min(limit) as u32,
        );
    }
    // Matroska's own word on the colour, where it gives one; the
    // stream's for what it leaves out.
    let said = |value: u8| !matches!(value, 0 | 2);
    let mut colour = stream.colour;
    if let Some(given) = stated.colour
        && (said(given.primaries) || said(given.transfer) || said(given.matrix))
    {
        let own = stream.colour.unwrap_or(Colour {
            primaries: 2,
            transfer: 2,
            matrix: 2,
            full_range: false,
        });
        let pick = |value: u8, other: u8| if said(value) { value } else { other };
        colour = Some(Colour {
            primaries: pick(given.primaries, own.primaries),
            transfer: pick(given.transfer, own.transfer),
            matrix: pick(given.matrix, own.matrix),
            full_range: match given.range {
                0 => own.full_range,
                range => range == 2,
            },
        });
    }
    let kind = match colour.map(|colour| colour.transfer) {
        Some(16) => Some("pq"),
        Some(18) => Some("hlg"),
        _ => None,
    };
    let high_range = kind.map(|kind| HighRange {
        kind,
        mastering: stream.mastering,
        light: stream.light,
        dolby: None,
    });
    // Frame lengths, the last left out, as for an MP4 file.
    let count = index.duration.len();
    let lengths = &index.duration[..if count > 1 { count - 1 } else { count }];
    let shortest = lengths.iter().copied().min().unwrap_or(0);
    let longest = lengths.iter().copied().max().unwrap_or(0);
    let scale = index.timescale;
    let mut frame_rate = None;
    let mut constant = shortest == longest && shortest > 0;
    if constant {
        let divisor = gcd(scale, shortest).max(1);
        frame_rate = Some((scale / divisor, shortest / divisor));
    }
    // A stated frame length that the times keep to within the rounding
    // of the file's ticks is the rate, whatever the ticks make of it.
    if let Some(each) = track.default_duration.filter(|_| longest > 0) {
        let ticks = each as f64 * f64::from(scale) / 1e9;
        let kept = (f64::from(shortest) - ticks).abs() < 1.0 && (f64::from(longest) - ticks) < 1.0;
        if kept && let Some(rate) = rate_of(each) {
            frame_rate = Some(rate);
            constant = true;
        }
    }
    let present: Vec<i64> = index
        .dts
        .iter()
        .zip(&index.pts_offset)
        .map(|(decoded, offset)| decoded + i64::from(*offset))
        .collect();
    let has_b_frames = present.windows(2).any(|pair| pair[1] < pair[0]);
    let closed_groups = !index
        .flags
        .iter()
        .any(|flags| flags & (OPEN | LEADING) != 0)
        && closed_by_time(&present, &index.flags);
    let limit = u64::from(u32::MAX);
    VideoInfo {
        coded_width: width,
        coded_height: height,
        display_width: display.0.min(limit) as u32,
        display_height: display.1.min(limit) as u32,
        pixel_aspect,
        rotation: 0,
        flip: false,
        matrix: None,
        frame_rate,
        variable: !constant,
        min_frame_ticks: shortest,
        max_frame_ticks: longest,
        stream,
        colour,
        high_range,
        has_b_frames,
        closed_groups,
    }
}

fn describe_audio(track: &stream::Track, lane: &Lane, config: &[u8]) -> AudioInfo {
    let stated = track.audio.unwrap_or_default();
    let mut info = AudioInfo {
        sample_rate: stated.sample_rate.round().clamp(0.0, f64::from(u32::MAX)) as u32,
        channels: stated.channels,
        encoder_delay: 0,
        padding: 0,
    };
    if lane.codec == Codec::Aac
        && let Some(setup) = params::aac::setup(config)
    {
        info.sample_rate = setup.sample_rate;
        if setup.channels > 0 {
            info.channels = u16::from(setup.channels);
        }
    }
    let rate = u64::from(info.sample_rate);
    let samples = |ticks: u64, from: u64| {
        let ticks = ticks.min(i64::MAX as u64) as i64;
        u32::try_from(stream::rescale(ticks, rate, from)).unwrap_or(0)
    };
    if track.codec_delay > 0 {
        info.encoder_delay = samples(track.codec_delay, 1_000_000_000);
    } else if lane.codec == Codec::Opus
        && let Some(skip) = config.get(10..12)
    {
        info.encoder_delay = u32::from(u16::from_le_bytes([skip[0], skip[1]]));
    }
    info.padding = samples(lane.discard, u64::from(lane.from));
    info
}

fn describe_track(track: &stream::Track, lane: &Lane, index: &SampleIndex) -> TrackInfo {
    let shared = bridge::shared_track(track, 0, None);
    let total: u64 = index.duration.iter().map(|length| u64::from(*length)).sum();
    let scale = index.timescale;
    let bitrate = (total > 0).then(|| {
        let bits = u128::from(lane.bytes) * 8 * u128::from(scale);
        u64::try_from((bits + u128::from(total) / 2) / u128::from(total)).unwrap_or(u64::MAX)
    });
    let kind = shared.kind;
    let video = (kind == TrackKind::Video).then(|| describe_video(track, lane, index));
    let audio = (kind == TrackKind::Audio).then(|| describe_audio(track, lane, &shared.config));
    let codec_string = match (&video, &shared.codec) {
        (Some(video), _) => video.stream.codec_string.clone(),
        // Matroska's uncompressed sound, which the shared model keeps
        // by its CodecID: little-endian, of the depth the track states.
        (None, Codec::Unknown(id)) if id.starts_with("mkv:A_PCM/") => {
            let bits = track.audio.map_or(0, |audio| audio.bit_depth);
            let name = match (id.as_str(), bits) {
                ("mkv:A_PCM/INT/LIT", 8) => "pcm-u8",
                ("mkv:A_PCM/INT/LIT", 16) => "pcm-s16",
                ("mkv:A_PCM/INT/LIT", 24) => "pcm-s24",
                ("mkv:A_PCM/INT/LIT", 32) => "pcm-s32",
                ("mkv:A_PCM/FLOAT/IEEE", 32) => "pcm-f32",
                _ => "",
            };
            name.to_string()
        }
        (None, _) => params::audio_string(&shared.codec, &shared.config),
    };
    let shown = index
        .dts
        .iter()
        .zip(&index.pts_offset)
        .map(|(decoded, offset)| decoded + i64::from(*offset));
    let first = match kind {
        TrackKind::Video => shown.min(),
        _ => shown.take(1).next(),
    };
    // Block times are `CodecDelay` later than their packets play. A sound
    // track's first packet begins with that much lead-in, which is thrown
    // away, so what is heard first plays at the block's own time.
    let lead_in = match kind {
        TrackKind::Audio => 0,
        _ => index.start_ticks,
    };
    let late = first.unwrap_or(0).saturating_sub(lead_in).max(0);
    TrackInfo {
        id: track.id,
        kind,
        codec: shared.codec,
        codec_string,
        description: shared.config,
        timescale: scale,
        sample_count: index.size.len(),
        keyframe_count: lane
            .flags
            .iter()
            .filter(|flags| **flags & KEYED != 0)
            .count(),
        bitrate,
        duration_ticks: total,
        language: if track.language.is_empty() {
            "und".to_string()
        } else {
            track.language.clone()
        },
        name: track.name.clone(),
        enabled: true,
        edits: Vec::new(),
        start_us: stream::rescale(late, 1_000_000, u64::from(scale)),
        video,
        audio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stated_frame_length_gives_the_rate_it_was_rounded_from() {
        assert_eq!(rate_of(33_366_667), Some((30_000, 1001)));
        assert_eq!(rate_of(40_000_000), Some((25, 1)));
        assert_eq!(rate_of(41_708_333), Some((24_000, 1001)));
        assert_eq!(rate_of(83_333_333), Some((12, 1)));
        assert_eq!(rate_of(0), None);
    }

    #[test]
    fn decode_times_are_the_times_shown_in_order_and_never_late() {
        // I P B B P B B: one picture held back.
        let pts = [0, 3, 1, 2, 6, 4, 5];
        let dts = decode_times(&pts, &in_order(&pts));
        assert_eq!(dts, vec![-1, 0, 1, 2, 3, 4, 5]);
        assert!(
            dts.iter()
                .zip(&pts)
                .all(|(decoded, shown)| decoded <= shown)
        );
        let even = [0, 40, 80];
        assert_eq!(decode_times(&even, &in_order(&even)), vec![0, 40, 80]);
        assert_eq!(decode_times(&[], &[]), Vec::<i64>::new());
        // Equal times keep the order they came in.
        let twice = vec![(1, 3), (2, 1), (5, 0), (5, 2)];
        assert_eq!(in_order(&[5, 2, 5, 1]), twice);
    }
}
