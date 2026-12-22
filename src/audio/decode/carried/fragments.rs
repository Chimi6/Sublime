//! A fragmented MP4 a fragment at a time. Its index is spread over a
//! `moof` before each run of samples, and reading them all before the
//! first packet is a round of reads for every fragment of the file
//! (1,800 for an hour in fragments of two seconds). Here only `moov`,
//! the first fragment and the last are read to describe the file; the
//! fragments are then read as decoding comes to them, and a seek finds
//! its fragment by the random access index (`mfra`) when the file ends
//! with one, and otherwise by bisecting the file on the decode times
//! the fragments state (`tfdt`).
//!
//! A packet's place on the decode line is its fragment's decode time
//! less the first fragment's, in the decoder's frames, and then the
//! samples' durations (AAC's packets 1,024 frames each, as the whole
//! index puts them). A fragment that states no decode time follows the
//! one before it; one found by a seek must state it, or the file is
//! read from its first fragment.

use super::{
    IsoPackets, Reads, choose_iso, decode_error, describe_iso, read_sample, rescale, settle_iso,
};
use crate::audio::decode::codecs::aac_block_frames;
use crate::audio::decode::{
    Beside, Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets,
};
use crate::io::isobmff::demux::{self, Fragments, Sample, TopBox};

/// The bytes read at each point of a bisection.
const PROBE_BYTES: u64 = 64 << 10;

/// The most top-level boxes passed over between two fragments.
const MAX_BOXES_BETWEEN: u32 = 64;

/// The frames a fragmented AAC file's last samples may fall short of
/// what they decode to and be taken for an encoder's padding: more is a
/// table whose durations say something else.
const MOST_PADDING: u64 = 4 * 2048;

/// The largest `moof` held.
const MAX_MOOF_BYTES: u64 = 16 << 20;

/// The bytes of the file's end looked through for its last fragment,
/// each try four times the last.
const TAIL_TRIES: [u64; 3] = [1 << 18, 1 << 20, 16 << 20];

/// An MP4, MOV, M4A or 3GP file: read a fragment at a time when its
/// index is in movie fragments that state their decode times, whole
/// otherwise (`IsoPackets`).
pub(super) struct Mp4Packets {
    state: State,
    /// The audio track asked for, from one.
    wanted: Option<u32>,
}

enum State {
    /// Not yet looked at.
    Head(Bytes),
    Fragments(Box<FragmentPackets>),
    Whole(IsoPackets),
    /// Between two of the others: never seen after a call returns.
    Moving,
}

impl Mp4Packets {
    pub(super) fn new(bytes: Bytes, wanted: Option<u32>) -> Mp4Packets {
        Mp4Packets {
            state: State::Head(bytes),
            wanted,
        }
    }

    fn packets(&mut self) -> Result<&mut dyn Packets, DecodeError> {
        match &mut self.state {
            State::Fragments(fragments) => Ok(fragments.as_mut()),
            State::Whole(whole) => Ok(whole),
            _ => Err(DecodeError::damaged("the file was not described")),
        }
    }
}

impl Packets for Mp4Packets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        loop {
            match &mut self.state {
                State::Head(bytes) => {
                    bytes.sparing(Some(1 << 16));
                    let head = demux::read_head(&mut Reads(bytes));
                    bytes.sparing(None);
                    let head = head.map_err(decode_error)?;
                    let State::Head(bytes) = std::mem::replace(&mut self.state, State::Moving)
                    else {
                        return Err(DecodeError::damaged("the file was not described"));
                    };
                    self.state = match head {
                        Some(fragments) => State::Fragments(Box::new(FragmentPackets::new(
                            bytes,
                            fragments,
                            self.wanted,
                        ))),
                        None => State::Whole(IsoPackets::new(bytes, self.wanted)),
                    };
                }
                State::Fragments(fragments) => {
                    if let Some(described) = fragments.describe()? {
                        return Ok(described);
                    }
                    // Fragments that do not state their times: the
                    // whole index is read.
                    let State::Fragments(fragments) =
                        std::mem::replace(&mut self.state, State::Moving)
                    else {
                        return Err(DecodeError::damaged("the file was not described"));
                    };
                    self.state = State::Whole(IsoPackets::new(fragments.bytes, self.wanted));
                }
                State::Whole(whole) => return whole.open(),
                State::Moving => return Err(DecodeError::damaged("the file was not described")),
            }
        }
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        self.packets()?.seek(frame, decoder)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        self.packets()?.next()
    }

    fn advance(&mut self, taken: usize) -> Result<(), DecodeError> {
        self.packets()?.advance(taken)
    }

    fn beside(&self) -> Beside {
        match &self.state {
            State::Fragments(fragments) => fragments.beside(),
            State::Whole(whole) => whole.beside(),
            _ => Beside::default(),
        }
    }

    fn notes(&self) -> Vec<String> {
        match &self.state {
            State::Fragments(fragments) => fragments.notes(),
            State::Whole(whole) => whole.notes(),
            _ => Vec::new(),
        }
    }
}

/// One fragment's samples of the audio track and where each starts on
/// the decode line.
#[derive(Default)]
struct Fragment {
    samples: Vec<Sample>,
    starts: Vec<u64>,
    /// The decode-line frame after the last sample.
    end: u64,
}

/// How far a seek has come.
#[derive(Default, Clone, Copy)]
enum Seeking {
    #[default]
    Start,
    /// Bisecting the file between a fragment that starts at or before
    /// the frame aimed at and an offset past it.
    Bisecting {
        low: u64,
        high: u64,
    },
    /// The fragment to go to: where its `moof` starts.
    Found(u64),
    Done,
}

/// The audio track of a fragmented file.
struct FragmentPackets {
    bytes: Bytes,
    fragments: Fragments,
    /// The audio track asked for, from one, and what is beside it.
    wanted: Option<u32>,
    beside: Beside,
    /// The audio track's index and number.
    index: usize,
    track_id: u32,
    coding: Coding,
    /// The decoder's rate and the track's timescale.
    rate: u64,
    scale: u64,
    /// The first fragment's decode time: the decode line's start.
    origin: i64,
    /// For AAC, the frames the first fragment's durations come to past
    /// its packets' 1,024 each (a muxer that gives the first packet the
    /// encoder's priming as a duration of its own), taken off every
    /// later fragment's time so that it lands where counting packets
    /// puts it.
    excess: u64,
    /// For AAC, the frames a packet decodes to: 1,024, or 2,048 with
    /// band replication.
    block: u64,
    /// Where the first `moof` starts.
    first_moof: Option<u64>,
    /// The random access index: each fragment's decode time and `moof`.
    random: Option<Vec<(u64, u64)>>,
    /// The fragment being read, the sample now next in it, and where
    /// the boxes after it start.
    fragment: Fragment,
    next: usize,
    walk: u64,
    packet: Vec<u8>,
    ready: bool,
    seeking: Seeking,
}

impl FragmentPackets {
    fn new(bytes: Bytes, fragments: Fragments, wanted: Option<u32>) -> FragmentPackets {
        let walk = fragments.after;
        FragmentPackets {
            bytes,
            fragments,
            wanted,
            beside: Beside::default(),
            index: 0,
            track_id: 0,
            coding: Coding::Other(String::new()),
            rate: 1,
            scale: 1,
            origin: 0,
            excess: 0,
            block: crate::io::aac::FRAME as u64,
            first_moof: None,
            random: None,
            fragment: Fragment::default(),
            next: 0,
            walk,
            packet: Vec::new(),
            ready: false,
            seeking: Seeking::Start,
        }
    }

    /// The decode-line frame of decode time `time`.
    fn place(&self, time: i64) -> u64 {
        let ticks = u64::try_from(time.saturating_sub(self.origin)).unwrap_or(0);
        let frames = rescale(ticks, self.scale, self.rate);
        match self.coding {
            Coding::Aac { .. } => aac_place(frames, self.excess, self.block),
            _ => frames,
        }
    }

    /// The samples of a fragment that starts at decode-line frame
    /// `place` (a fragment whose time is unknown follows the last).
    fn fragment_of(&self, samples: Vec<Sample>, time: Option<i64>, after: u64) -> Fragment {
        let place = time.map_or(after, |time| self.place(time));
        let length = self.bytes.length();
        let mut starts = Vec::with_capacity(samples.len());
        let mut ticks = 0u64;
        let mut decoded = place;
        let base = time.map(|time| u64::try_from(time.saturating_sub(self.origin)).unwrap_or(0));
        let mut kept = Vec::with_capacity(samples.len());
        for sample in samples {
            // A sample past the file's end (a file cut short) ends it.
            let inside = sample
                .offset
                .checked_add(u64::from(sample.size))
                .is_some_and(|end| end <= length);
            if !inside {
                break;
            }
            let start = match (&self.coding, base) {
                (Coding::Aac { .. }, _) | (_, None) => decoded,
                (_, Some(base)) => rescale(base.saturating_add(ticks), self.scale, self.rate),
            };
            starts.push(start);
            ticks = ticks.saturating_add(u64::from(sample.duration));
            decoded = match self.coding {
                Coding::Aac { .. } => start.saturating_add(self.block),
                _ => match base {
                    Some(base) => rescale(base.saturating_add(ticks), self.scale, self.rate),
                    None => place.saturating_add(rescale(ticks, self.scale, self.rate)),
                },
            };
            kept.push(sample);
        }
        Fragment {
            samples: kept,
            starts,
            end: decoded,
        }
    }

    /// The `moof` whose box starts at `at`: its samples of the audio
    /// track and the decode time it states.
    fn read_moof(&mut self, top: &TopBox) -> Result<(Option<i64>, Vec<Sample>), DecodeError> {
        if top.length > MAX_MOOF_BYTES {
            return Err(DecodeError::damaged(
                "a movie fragment's index is larger than any real one",
            ));
        }
        let mut payload = vec![0u8; top.length as usize];
        self.bytes.sparing(Some(top.length.max(1)));
        let read = self.bytes.read_at(top.start, &mut payload);
        self.bytes.sparing(None);
        if read? < payload.len() {
            return Err(DecodeError::damaged(
                "the file ends inside a movie fragment",
            ));
        }
        self.fragments
            .samples(self.index, &payload, top.at)
            .map_err(decode_error)
    }

    /// The top-level box at `at`, reading only its header.
    fn box_at(&mut self, at: u64) -> Result<Option<TopBox>, DecodeError> {
        self.bytes.sparing(Some(1 << 12));
        let found = demux::box_at(&mut Reads(&mut self.bytes), at);
        self.bytes.sparing(None);
        found.map_err(decode_error)
    }

    /// The next `moof` at or after `at`, passing other boxes by their
    /// sizes.
    fn next_moof(&mut self, mut at: u64) -> Result<Option<TopBox>, DecodeError> {
        for _ in 0..MAX_BOXES_BETWEEN {
            let Some(found) = self.box_at(at)? else {
                return Ok(None);
            };
            if &found.kind == b"moof" {
                return Ok(Some(found));
            }
            at = found.end();
        }
        Ok(None)
    }

    /// The file's last fragment: its decode time, and the ticks and the
    /// number of its samples; found by the random access index, or as
    /// the last `moof` in the file's end.
    fn last_fragment(&mut self) -> Result<Option<(i64, u64, u64)>, DecodeError> {
        let last = match &self.random {
            Some(entries) => entries.last().map(|(_, offset)| *offset),
            None => self.last_moof()?,
        };
        let Some(last) = last else {
            return Ok(None);
        };
        let Some(top) = self.box_at(last)?.filter(|top| &top.kind == b"moof") else {
            return Ok(None);
        };
        let (time, samples) = self.read_moof(&top)?;
        let Some(time) = time else {
            return Ok(None);
        };
        let (ticks, count) = ticks_inside(&samples, self.bytes.length());
        Ok(Some((time, ticks, count)))
    }

    /// Where the last `moof` with a fragment of the audio track starts,
    /// looked for in the file's end.
    fn last_moof(&mut self) -> Result<Option<u64>, DecodeError> {
        let length = self.bytes.length();
        let floor = self.first_moof.unwrap_or(0);
        for reach in TAIL_TRIES {
            let from = length.saturating_sub(reach).max(floor);
            let mut tail = vec![0u8; (length - from) as usize];
            self.bytes.sparing(Some(reach));
            let read = self.bytes.read_at(from, &mut tail);
            self.bytes.sparing(None);
            tail.truncate(read?);
            let mut last = None;
            let mut at = 0;
            while let Some((found, _)) = tail
                .get(at..)
                .and_then(|rest| demux::find_fragment(rest, self.track_id))
            {
                last = Some(from + (at + found) as u64);
                at += found + 8;
            }
            if last.is_some() || from == floor {
                return Ok(last);
            }
        }
        Ok(None)
    }

    /// Makes the fragment whose `moof` is `top` the one being read.
    fn enter(&mut self, top: &TopBox, after: u64) -> Result<(), DecodeError> {
        let (time, samples) = self.read_moof(top)?;
        self.fragment = self.fragment_of(samples, time, after);
        self.next = 0;
        self.ready = false;
        self.walk = top.end();
        Ok(())
    }

    /// The frames before the frame asked for that a seek lands ahead of,
    /// for the decoder's warm-up.
    fn margin(&self, decoder: &dyn PacketDecoder) -> u64 {
        (u64::from(decoder.warmup()) + 2)
            .saturating_mul(8192)
            .saturating_add(self.rate)
    }

    /// A fragment at or before decode-line frame `aim`, found by the
    /// random access index or a bisection: where its `moof` starts.
    /// `None` while the bisection goes on.
    fn find(&mut self, aim: u64) -> Result<Option<u64>, DecodeError> {
        let Some(first) = self.first_moof else {
            return Ok(Some(self.fragments.after));
        };
        if let Some(entries) = &self.random {
            let found = entries
                .iter()
                .filter(|(time, _)| i64::try_from(*time).is_ok_and(|time| self.place(time) <= aim))
                .max_by_key(|(time, _)| *time)
                .map_or(first, |(_, offset)| *offset);
            return Ok(Some(found));
        }
        let (low, high) = match self.seeking {
            Seeking::Bisecting { low, high } => (low, high),
            _ => (first, self.bytes.length()),
        };
        if high.saturating_sub(low) <= PROBE_BYTES * 2 {
            return Ok(Some(low));
        }
        let middle = low + (high - low) / 2;
        let length = self.bytes.length();
        let mut held = vec![0u8; (length - middle).min(PROBE_BYTES) as usize];
        self.bytes.sparing(Some(PROBE_BYTES));
        let read = self.bytes.read_at(middle, &mut held);
        self.bytes.sparing(None);
        held.truncate(read?);
        self.bytes.progress();
        let found = demux::find_fragment(&held, self.track_id);
        self.seeking = match found {
            Some((at, time)) if i64::try_from(time).is_ok_and(|time| self.place(time) <= aim) => {
                Seeking::Bisecting {
                    low: middle + at as u64,
                    high,
                }
            }
            _ => Seeking::Bisecting { low, high: middle },
        };
        Ok(None)
    }

    /// Goes back to the first fragment.
    fn rewind(&mut self) -> Result<(), DecodeError> {
        self.walk = self.fragments.after;
        let table = self.fragments.movie.tracks.get(self.index);
        let samples = table.map(|table| table.samples.clone()).unwrap_or_default();
        if samples.is_empty() {
            self.fragment = Fragment::default();
        } else {
            self.fragment = self.fragment_of(samples, Some(self.origin), 0);
        }
        self.next = 0;
        self.ready = false;
        Ok(())
    }
}

/// Where on the decode line an AAC fragment lies whose time comes to
/// `frames` from the first's: less the first fragment's `excess`, on
/// steps of a packet's `step` frames, as counting packets puts them.
fn aac_place(frames: u64, excess: u64, step: u64) -> u64 {
    let step = step.max(1);
    let frames = frames.saturating_sub(excess);
    (frames + step / 2) / step * step
}

/// The ticks of `samples` that lie inside a file of `length` bytes, and
/// how many they are.
fn ticks_inside(samples: &[Sample], length: u64) -> (u64, u64) {
    let inside = samples.iter().take_while(|sample| {
        sample
            .offset
            .checked_add(u64::from(sample.size))
            .is_some_and(|end| end <= length)
    });
    inside.fold((0, 0), |(ticks, count), sample| {
        (ticks.saturating_add(u64::from(sample.duration)), count + 1)
    })
}

impl FragmentPackets {
    /// What the audio track is, read from `moov` and the first and the
    /// last fragment; `None` when the first fragment states no decode
    /// time, so that the fragments cannot be placed by their times.
    fn describe(&mut self) -> Result<Option<Described>, DecodeError> {
        let (index, left) = choose_iso(&self.fragments.movie.tracks, self.wanted)?;
        self.beside = Beside {
            metadata: self.fragments.movie.media().metadata,
            left_out: left,
        };
        let table = &self.fragments.movie.tracks[index];
        let mut track = table.track.clone();
        let in_moov = !table.samples.is_empty();
        let moov_first = table.samples.first().copied();
        let start = table.start;
        let in_moov_ticks = ticks_inside(&table.samples, self.bytes.length());
        self.index = index;
        self.track_id = track.id;
        let after = self.fragments.after;
        let first = self.next_moof(after)?;
        self.first_moof = first.map(|top| top.at);
        let random = demux::random_access(&mut Reads(&mut self.bytes), self.track_id);
        self.random = random.map_err(decode_error)?;
        let length = self.bytes.length();
        let (first_time, (first_ticks, first_count), first_sample) = match (&first, in_moov) {
            (_, true) => (Some(start), in_moov_ticks, moov_first),
            (Some(top), false) => {
                let (time, samples) = self.read_moof(top)?;
                (
                    time,
                    ticks_inside(&samples, length),
                    samples.first().copied(),
                )
            }
            (None, false) => (None, (0, 0), None),
        };
        let Some(first_time) = first_time else {
            return Ok(None);
        };
        self.origin = first_time;
        // An AAC setup that leaves band replication to the stream is
        // settled by the first packet.
        settle_iso(&mut self.bytes, &mut track, first_sample.as_ref())?;
        let block = aac_block_frames(&track.config);
        let last = self.last_fragment()?;
        let origin = self.origin;
        let since = |time: i64| u64::try_from(time.saturating_sub(origin)).unwrap_or(0);
        let mut excess = 0;
        let movie = &self.fragments.movie;
        let described = describe_iso(
            movie.flavor,
            movie.timescale,
            track,
            origin,
            |coding, rate, scale| {
                let Some((time, ticks, count)) = last else {
                    return 0;
                };
                match coding {
                    // AAC's packets decode to 1,024 frames each (2,048
                    // with band replication), whatever the durations
                    // say, as the whole index counts them.
                    Coding::Aac { .. } => {
                        let packets = first_count.saturating_mul(block);
                        excess = rescale(first_ticks, scale, rate).saturating_sub(packets);
                        let place = aac_place(rescale(since(time), scale, rate), excess, block);
                        // The last fragment's samples last as much less
                        // than their packets decode to as they are the
                        // encoder's padding: an edit list, written before
                        // the length was known, cannot say it.
                        let whole = count.saturating_mul(block);
                        let padded = whole.saturating_sub(rescale(ticks, scale, rate));
                        let padded = if padded < MOST_PADDING { padded } else { 0 };
                        place.saturating_add(whole - padded)
                    }
                    _ => rescale(since(time).saturating_add(ticks), scale, rate),
                }
            },
        );
        self.excess = excess;
        self.block = block;
        let end = last;
        self.coding = described.coding.clone();
        self.rate = u64::from(described.sample_rate.max(1));
        self.scale = u64::from(self.fragments.movie.tracks[index].track.timescale.max(1));
        let mut described = described;
        if end.is_none() {
            // The last fragment could not be found: the file is read to
            // its last packet, its length unknown.
            described.frames = None;
        }
        self.rewind()?;
        Ok(Some(described))
    }
}

impl Packets for FragmentPackets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        self.describe()?
            .ok_or_else(|| DecodeError::damaged("the file's fragments state no times"))
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let aim = frame.saturating_sub(self.margin(decoder));
        if aim == 0 {
            self.seeking = Seeking::Done;
        }
        // Every stage reads before it changes what is read next, so a
        // read that waits has the stage taken again.
        loop {
            match self.seeking {
                Seeking::Done => break,
                Seeking::Found(found) => {
                    let top = self.box_at(found)?;
                    let top =
                        top.filter(|top| &top.kind == b"moof" && Some(found) != self.first_moof);
                    let entered = match top {
                        Some(top) => {
                            let (time, samples) = self.read_moof(&top)?;
                            time.map(|time| (top, time, samples))
                        }
                        None => None,
                    };
                    match entered {
                        // Only a fragment that states its time can be
                        // placed.
                        Some((top, time, samples)) => {
                            self.fragment = self.fragment_of(samples, Some(time), 0);
                            self.next = 0;
                            self.ready = false;
                            self.walk = top.end();
                        }
                        None => self.rewind()?,
                    }
                    self.seeking = Seeking::Done;
                }
                Seeking::Start | Seeking::Bisecting { .. } => {
                    if let Some(found) = self.find(aim)? {
                        self.seeking = Seeking::Found(found);
                    }
                }
            }
        }
        // On through the fragments until the one that holds the frame,
        // keeping the samples of those passed for the warm-up.
        let warmup = decoder.warmup() as usize;
        loop {
            if self.fragment.end > frame {
                break;
            }
            let Some(top) = self.next_moof(self.walk)? else {
                break;
            };
            let (time, samples) = self.read_moof(&top)?;
            let more = self.fragment_of(samples, time, self.fragment.end);
            self.fragment.samples.extend(more.samples);
            self.fragment.starts.extend(more.starts);
            self.fragment.end = more.end;
            self.walk = top.end();
            if self.fragment.samples.len() > 1 << 20 {
                return Err(DecodeError::damaged(
                    "the fragments before the frame asked for hold more samples than any real file",
                ));
            }
        }
        let after = self
            .fragment
            .starts
            .partition_point(|start| *start <= frame);
        let index = after.saturating_sub(1).saturating_sub(warmup);
        self.next = index;
        self.ready = false;
        Ok(self.fragment.starts.get(index).copied().unwrap_or(0))
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        while self.next >= self.fragment.samples.len() {
            let Some(top) = self.next_moof(self.walk)? else {
                return Ok(None);
            };
            let after = self.fragment.end;
            self.enter(&top, after)?;
        }
        if !self.ready {
            let sample = self.fragment.samples[self.next];
            read_sample(&mut self.bytes, &sample, &mut self.packet)?;
            self.ready = true;
        }
        Ok(Some(Packet {
            data: &self.packet,
            open: false,
            trim_end: 0,
            restart: None,
            trim_start: 0,
        }))
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        self.next += 1;
        self.ready = false;
        Ok(())
    }

    fn beside(&self) -> Beside {
        self.beside.clone()
    }
}
