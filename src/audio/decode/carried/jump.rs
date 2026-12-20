//! A seek's jump in Matroska, WebM and MPEG-TS: to a unit of the file
//! shortly before the frame asked for, instead of reading every unit
//! before it.
//!
//! The unit is found by the file's index or its times: in Matroska by
//! the Cues (where the seek head says they lie, read alone), or without
//! them by the cluster headers, read one after another and each skipped
//! by its size; in MPEG-TS by bisecting the file on the times its
//! audio's PES headers state.
//!
//! Where the packets after the jump lie on the decode line is not
//! counted but read from their times, so the jump is taken only where
//! the times can say it exactly. A packet's place is a whole number of
//! the codec's frames from the stream's first (1,152 or 576 for MP3,
//! 1,024 for AAC, Opus's 120 at 48 kHz), and its time, less the first
//! packet's, says which to within the file's rounding (a tick of
//! Matroska's block times, a millisecond as a rule; two of MPEG-TS's 90
//! kHz): the jump is taken only when that rounding is under half the
//! step, and only when the packets where it lands, a dozen and more,
//! all fall on the steps their lengths put them on. A FLAC frame states
//! its first sample itself. Any other codec (PCM, Vorbis, whose packet
//! lengths depend on the packet before), a check that fails, or a jump
//! that lands too close to the frame for the decoder's warm-up, and the
//! file is read from its first unit, as before.

use super::StreamPackets;
use crate::audio::decode::{Coding, DecodeError, PacketDecoder};
use crate::io::ebml::{self, Elements, UNKNOWN};
use crate::io::flac::decode::parse_header;
use crate::io::matroska::ids;
use crate::io::mpegts::seek as ts;
use crate::media::stream::Landmarks;

/// The bytes read at each point of a bisection.
const PROBE_BYTES: u64 = 64 << 10;

/// The bytes read at a cluster's start for its header and its time.
const CLUSTER_HEAD_BYTES: u64 = 32;

/// The largest Cues element read.
const MAX_CUES_BYTES: u64 = 16 << 20;

/// The most element headers a walk of the clusters reads: past an
/// hour's clusters of a second, and what a file of tiny elements is
/// held to.
const MAX_WALKED: u32 = 1 << 16;

/// The most cue points kept.
const MAX_CUE_POINTS: usize = 1 << 20;

/// The bytes of an MPEG-TS file's end read for its last time.
const TAIL_BYTES: u64 = 1 << 20;

/// The packets after a jump whose places are checked against their
/// times, besides the decoder's warm-up ones.
const CHECKED_PACKETS: usize = 16;

/// How far a seek's jump has come. Every stage reads before it changes
/// anything, so a read that waits has it taken again from where it was.
#[derive(Default)]
pub(super) struct Landing {
    stage: Stage,
    /// The first packet's time, and the sample a FLAC frame says it
    /// starts at.
    first: Option<(i64, Option<u64>)>,
}

#[derive(Default, Clone, Copy)]
enum Stage {
    #[default]
    Start,
    /// Walking the cluster headers: the next one, the last that starts
    /// before the time wanted, and the headers read so far.
    Scanning {
        next: u64,
        best: Option<u64>,
        walked: u32,
    },
    /// Bisecting a transport stream between a packet where an audio
    /// PES before the time wanted starts and an offset past it; the
    /// first PES's stored time.
    Bisecting {
        low: u64,
        high: u64,
        origin: u64,
    },
    /// Moved to a unit: its packets are to be placed.
    Jumped,
    Done,
}

/// How the place of a packet on the decode line follows from it.
#[derive(Clone, Copy)]
enum Grid {
    /// A whole number of `step` frames from the first packet, which its
    /// time gives to within `tolerance` frames.
    Steps { step: u64, tolerance: u64 },
    /// The FLAC frame header states it.
    Flac,
}

/// The first sample a FLAC frame says it holds.
fn flac_sample(packet: &[u8]) -> Option<u64> {
    let header = parse_header(packet).ok()?;
    if header.variable {
        return Some(header.number);
    }
    header.number.checked_mul(header.block_size as u64)
}

impl StreamPackets {
    /// Jumps, when it can, to a unit shortly before decode-line frame
    /// `frame`, with what was passed (`passed`) set to where the first
    /// packet there lies. Leaves the reading where it was when it
    /// cannot.
    pub(super) fn land(
        &mut self,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<(), DecodeError> {
        loop {
            match self.landing.stage {
                Stage::Done => return Ok(()),
                Stage::Start => self.landing.stage = self.begin_landing(frame, decoder)?,
                Stage::Scanning { next, best, walked } => {
                    self.landing.stage = self.scan(next, best, walked, frame, decoder)?;
                }
                Stage::Bisecting { low, high, origin } => {
                    self.landing.stage = self.bisect(low, high, origin, frame, decoder)?;
                }
                Stage::Jumped => {
                    self.place(frame, decoder)?;
                    self.landing.stage = Stage::Done;
                }
            }
        }
    }

    fn landmarks(&self) -> Option<Landmarks> {
        self.reader.landmarks()
    }

    /// How the first packet's place follows from its time, when it can.
    fn grid(&self, first: &[u8], decoder: &dyn PacketDecoder) -> Option<Grid> {
        let landmarks = self.landmarks()?;
        // The ticks of the track's timescale a time may be off by, and
        // the frames that comes to.
        let ticks = if landmarks.stride > 0 {
            2
        } else {
            landmarks.scale
        };
        let rounding =
            (u128::from(ticks) * u128::from(self.rate)).div_ceil(u128::from(self.timescale));
        let rounding = u64::try_from(rounding).ok()?.saturating_add(1);
        let step = match self.coding.as_ref()? {
            Coding::Flac => return Some(Grid::Flac),
            Coding::Mp3 => match decoder.frames_in(first)? {
                frames @ (576 | 1152) => u64::from(frames),
                _ => return None,
            },
            Coding::Aac { .. } => crate::io::aac::FRAME as u64,
            Coding::Opus if self.rate == 48_000 => 120,
            _ => return None,
        };
        // A time is taken for the nearest step. A file remuxed keeps the
        // rounding of the file it came from (mkvmerge's finer ticks over
        // ffmpeg's milliseconds), so what is allowed is all but half a
        // step, once the file's own rounding is well within it.
        (rounding.saturating_mul(2) < step).then_some(Grid::Steps {
            step,
            tolerance: step / 2 - 1,
        })
    }

    /// The frames before `frame` a jump aims for, for the decoder's
    /// warm-up and a margin.
    fn margin(&self, first: &[u8], decoder: &dyn PacketDecoder) -> u64 {
        let packet = u64::from(decoder.frames_in(first).unwrap_or(0)).max(1152);
        let warmup = u64::from(decoder.warmup());
        (warmup + 2)
            .saturating_mul(packet)
            .saturating_mul(2)
            .saturating_add(self.rate / 4)
    }

    /// The time, in the track's ticks, of the packet to land at or
    /// before; `None` when the frame is too near the start for a jump.
    fn aim(&self, frame: u64, decoder: &dyn PacketDecoder) -> Option<i64> {
        let first = self.catch.queue.front()?;
        let (first_packet, first_time) = (&first.data, first.pts);
        let target = frame.checked_sub(self.margin(first_packet, decoder))?;
        let ticks = super::rescale(target, self.rate, self.timescale);
        Some(first_time.saturating_add(i64::try_from(ticks).ok()?))
    }

    fn begin_landing(
        &mut self,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<Stage, DecodeError> {
        while self.catch.queue.is_empty() && !self.ended {
            self.step()?;
        }
        let Some(queued) = self.catch.queue.front() else {
            return Ok(Stage::Done);
        };
        let first = &queued.data;
        let flac = flac_sample(first);
        let first_time = queued.pts;
        if self.grid(first, decoder).is_none() {
            return Ok(Stage::Done);
        }
        let (Some(landmarks), Some(aim)) = (self.landmarks(), self.aim(frame, decoder)) else {
            return Ok(Stage::Done);
        };
        self.landing.first = Some((first_time, flac));
        if landmarks.stride > 0 {
            let origin = self.first_pes_time(&landmarks)?;
            let Some((low, origin)) = origin else {
                return Ok(Stage::Done);
            };
            let high = self.bytes.length();
            return Ok(Stage::Bisecting { low, high, origin });
        }
        let Some(cues) = landmarks.cues else {
            return Ok(Stage::Scanning {
                next: landmarks.first_unit,
                best: None,
                walked: 0,
            });
        };
        let found = self.cued(cues, &landmarks, aim)?;
        match found {
            Some(cluster) => self.go(cluster, &landmarks),
            // Cues that cannot be read: the clusters are walked.
            None => Ok(Stage::Scanning {
                next: landmarks.first_unit,
                best: None,
                walked: 0,
            }),
        }
    }

    /// Jumps to the unit at `offset` unless it is the first.
    fn go(&mut self, offset: u64, landmarks: &Landmarks) -> Result<Stage, DecodeError> {
        if offset <= landmarks.first_unit || !self.reader.jump(offset)? {
            return Ok(Stage::Done);
        }
        self.catch.queue.clear();
        self.ended = false;
        Ok(Stage::Jumped)
    }

    /// The cluster the Cues at `cues` name last before `aim`: `None`
    /// when they cannot be read; the first cluster when none is before.
    fn cued(
        &mut self,
        cues: u64,
        landmarks: &Landmarks,
        aim: i64,
    ) -> Result<Option<u64>, DecodeError> {
        let length = self.bytes.length();
        let mut head = [0u8; ebml::MAX_HEADER_BYTES];
        let wanted = (length.saturating_sub(cues)).min(head.len() as u64) as usize;
        self.bytes.sparing(Some(CLUSTER_HEAD_BYTES));
        let read = self.bytes.read_at(cues, &mut head[..wanted]);
        self.bytes.sparing(None);
        let read = read?;
        let parsed = ebml::read_id(&head[..read]).and_then(|(id, id_length)| {
            let (size, size_length) = ebml::read_size(head.get(id_length..read)?)?;
            Some((id, size, id_length + size_length))
        });
        let Some((ids::CUES, size, header)) = parsed else {
            return Ok(None);
        };
        let start = cues + header as u64;
        if size == UNKNOWN || size > MAX_CUES_BYTES || size > length.saturating_sub(start) {
            return Ok(None);
        }
        let mut body = vec![0u8; size as usize];
        self.bytes.sparing(Some(size.max(1)));
        let read = self.bytes.read_at(start, &mut body);
        self.bytes.sparing(None);
        if read? < body.len() {
            return Ok(None);
        }
        // Each point's time and cluster, and whether it is the audio
        // track's.
        let mut points: Vec<(u64, u64, bool)> = Vec::new();
        for (id, point) in Elements::new(&body) {
            if id != ids::CUE_POINT || points.len() >= MAX_CUE_POINTS {
                continue;
            }
            let mut time = None;
            for (field, value) in Elements::new(point) {
                match field {
                    ids::CUE_TIME => time = Some(ebml::uint(value)),
                    ids::CUE_TRACK_POSITIONS => {
                        let mut track = 0;
                        let mut cluster = None;
                        for (inner, value) in Elements::new(value) {
                            match inner {
                                ids::CUE_TRACK => track = ebml::uint(value),
                                ids::CUE_CLUSTER_POSITION => cluster = Some(ebml::uint(value)),
                                _ => {}
                            }
                        }
                        if let (Some(time), Some(cluster)) = (time, cluster) {
                            let at = landmarks.segment.saturating_add(cluster);
                            points.push((time, at, track == u64::from(self.track_id)));
                        }
                    }
                    _ => {}
                }
            }
        }
        let own = points.iter().any(|(_, _, own)| *own);
        let before = points
            .iter()
            .filter(|(_, _, mine)| *mine || !own)
            .filter(|(time, _, _)| self.cluster_before(*time, landmarks.scale, aim))
            .max_by_key(|(time, at, _)| (*time, *at));
        Ok(Some(before.map_or(landmarks.first_unit, |(_, at, _)| *at)))
    }

    /// Whether a cluster of time `ticks` starts at or before the packet
    /// time `aim`.
    fn cluster_before(&self, ticks: u64, scale: u64, aim: i64) -> bool {
        let nanoseconds = u128::from(ticks) * u128::from(scale);
        let delay = u128::from(self.delay);
        let Ok(aim) = u128::try_from(aim) else {
            return false;
        };
        nanoseconds <= aim + delay
    }

    /// One cluster header of the walk: on to the next, or the jump.
    fn scan(
        &mut self,
        next: u64,
        best: Option<u64>,
        walked: u32,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<Stage, DecodeError> {
        let Some(landmarks) = self.landmarks() else {
            return Ok(Stage::Done);
        };
        let Some(aim) = self.aim(frame, decoder) else {
            return Ok(Stage::Done);
        };
        let finish = |packets: &mut StreamPackets| match best {
            Some(best) => packets.go(best, &landmarks),
            None => Ok(Stage::Done),
        };
        let length = self.bytes.length();
        if next >= length || walked >= MAX_WALKED {
            return finish(self);
        }
        let walked = walked + 1;
        let mut head = [0u8; CLUSTER_HEAD_BYTES as usize];
        let wanted = (length - next).min(CLUSTER_HEAD_BYTES) as usize;
        self.bytes.sparing(Some(CLUSTER_HEAD_BYTES));
        let read = self.bytes.read_at(next, &mut head[..wanted]);
        self.bytes.sparing(None);
        let read = read?;
        self.bytes.progress();
        let held = &head[..read];
        let parsed = ebml::read_id(held).and_then(|(id, id_length)| {
            let (size, size_length) = ebml::read_size(held.get(id_length..)?)?;
            Some((id, size, id_length + size_length))
        });
        let Some((id, size, header)) = parsed else {
            return finish(self);
        };
        if size == UNKNOWN {
            return finish(self);
        }
        let after = next.saturating_add(header as u64).saturating_add(size);
        if id != ids::CLUSTER {
            // Cues, tags or padding between the clusters.
            return Ok(Stage::Scanning {
                next: after,
                best,
                walked,
            });
        }
        let time = held.get(header..).and_then(|body| {
            let (child, child_length) = ebml::read_id(body)?;
            let (value_size, size_length) = ebml::read_size(body.get(child_length..)?)?;
            let from = child_length + size_length;
            let value = body.get(from..from.checked_add(usize::try_from(value_size).ok()?)?)?;
            (child == ids::TIMESTAMP && value_size <= 8).then(|| ebml::uint(value))
        });
        let Some(time) = time else {
            return finish(self);
        };
        if !self.cluster_before(time, landmarks.scale, aim) {
            return finish(self);
        }
        Ok(Stage::Scanning {
            next: after,
            best: Some(next),
            walked,
        })
    }

    /// The first PES packet of the audio in a transport stream: where
    /// its first transport packet starts, and its stored time.
    fn first_pes_time(&mut self, landmarks: &Landmarks) -> Result<Option<(u64, u64)>, DecodeError> {
        let start = landmarks.first_unit;
        let held = self.probe_at(start)?;
        let pid = self.track_pid();
        let found = ts::times(&held, 0, landmarks.stride as usize, pid);
        Ok(found.first().map(|(at, time)| (start + *at as u64, *time)))
    }

    /// The audio's PID: a transport stream's track is numbered by it.
    fn track_pid(&self) -> u16 {
        u16::try_from(self.track_id).unwrap_or(u16::MAX)
    }

    /// Up to `PROBE_BYTES` of the file from `offset`.
    fn probe_at(&mut self, offset: u64) -> Result<Vec<u8>, DecodeError> {
        let length = self.bytes.length();
        let wanted = length.saturating_sub(offset).min(PROBE_BYTES);
        let mut held = vec![0u8; wanted as usize];
        self.bytes.sparing(Some(PROBE_BYTES));
        let read = self.bytes.read_at(offset, &mut held);
        self.bytes.sparing(None);
        held.truncate(read?);
        Ok(held)
    }

    /// One step of the bisection: the range halved, or the jump.
    fn bisect(
        &mut self,
        low: u64,
        high: u64,
        origin: u64,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<Stage, DecodeError> {
        let (Some(landmarks), Some(aim), Some((first_time, _))) = (
            self.landmarks(),
            self.aim(frame, decoder),
            self.landing.first,
        ) else {
            return Ok(Stage::Done);
        };
        let stride = landmarks.stride;
        if high.saturating_sub(low) <= PROBE_BYTES * 2 {
            return self.go(low, &landmarks);
        }
        let middle = low + (high - low) / 2;
        let middle = middle + ts::first_packet_in(middle, landmarks.first_unit, stride);
        let held = self.probe_at(middle)?;
        self.bytes.progress();
        let found = ts::times(&held, 0, stride as usize, self.track_pid());
        let Some((at, time)) = found.first() else {
            // No audio starts here: the range is narrowed from above.
            return Ok(Stage::Bisecting {
                low,
                high: middle,
                origin,
            });
        };
        // The first packet's time is the first PES's, less the origin
        // the demuxer takes off every time.
        let since = ts::ticks_between(origin, *time);
        let time = first_time.saturating_add(since);
        Ok(if time <= aim {
            Stage::Bisecting {
                low: middle + *at as u64,
                high,
                origin,
            }
        } else {
            Stage::Bisecting {
                low,
                high: middle,
                origin,
            }
        })
    }

    /// Places the packets after a jump on the decode line, or goes back
    /// to the first unit when their times cannot say where they lie.
    fn place(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<(), DecodeError> {
        let warmup = decoder.warmup() as usize;
        let wanted = CHECKED_PACKETS.max(warmup + 2);
        while self.catch.queue.len() < wanted && !self.ended {
            self.step()?;
        }
        match self.placed(frame, decoder) {
            Some(place) => self.passed = place,
            None => {
                let Some(landmarks) = self.landmarks() else {
                    return Err(DecodeError::damaged("the file was not described"));
                };
                if !self.reader.jump(landmarks.first_unit)? {
                    return Err(DecodeError::damaged(
                        "the file cannot be read again from its start",
                    ));
                }
                self.catch.queue.clear();
                self.ended = false;
                self.passed = 0;
            }
        }
        Ok(())
    }

    /// Where the first packet now held lies, when every packet held
    /// agrees with its time and the decoder's warm-up fits before
    /// `frame`.
    fn placed(&self, frame: u64, decoder: &dyn PacketDecoder) -> Option<u64> {
        let (first_time, first_sample) = self.landing.first?;
        let first_packet = &self.catch.queue.front()?.data;
        let grid = self.grid(first_packet, decoder)?;
        // The frames from the first packet a packet's time says, unrounded.
        let estimate = |time: i64| -> Option<i128> {
            let ticks = i128::from(time) - i128::from(first_time);
            let scaled = ticks * i128::from(self.rate);
            let timescale = i128::from(self.timescale);
            Some((scaled + timescale / 2).div_euclid(timescale))
        };
        let mut place = None;
        let mut expected = 0u64;
        let warmup = decoder.warmup() as usize;
        let mut before = 0u64;
        for (index, queued) in self.catch.queue.iter().enumerate() {
            let (packet, time) = (&queued.data, &queued.pts);
            let here = match grid {
                Grid::Flac => flac_sample(packet)?.checked_sub(first_sample?)?,
                Grid::Steps { step, tolerance } => {
                    let estimate = estimate(*time)?;
                    let at = match place {
                        Some(_) => expected,
                        None => {
                            let steps =
                                (estimate + i128::from(step / 2)).div_euclid(i128::from(step));
                            u64::try_from(steps).ok()?.checked_mul(step)?
                        }
                    };
                    if (i128::from(at) - estimate).unsigned_abs() > u128::from(tolerance) {
                        return None;
                    }
                    at
                }
            };
            if place.is_some() && here != expected {
                return None;
            }
            let start = *place.get_or_insert(here);
            let length = u64::from(decoder.frames_in(packet)?);
            expected = here.checked_add(length)?;
            if index <= warmup {
                before = expected - start;
            }
        }
        let place = place?;
        // The packet after the warm-up ones must end before the frame,
        // or the seek would start too late.
        (self.catch.queue.len() > warmup && place.checked_add(before)? <= frame).then_some(place)
    }

    /// Seconds of audio in a transport stream: from the first time of
    /// its audio to the last, read at its start and its end, and the
    /// frames of the last PES packet.
    pub(super) fn times_duration(&mut self) -> Result<Option<f64>, DecodeError> {
        let Some(landmarks) = self.landmarks().filter(|landmarks| landmarks.stride > 0) else {
            return Ok(None);
        };
        let Some((_, origin)) = self.first_pes_time(&landmarks)? else {
            return Ok(None);
        };
        let length = self.bytes.length();
        let stride = landmarks.stride as usize;
        let pid = self.track_pid();
        // The end of a file of sound alone holds its last PES packet in
        // a few kilobytes; one with pictures may need more.
        let mut found = None;
        for reach in [PROBE_BYTES, TAIL_BYTES] {
            let from = length.saturating_sub(reach).max(landmarks.first_unit);
            let from = from + ts::first_packet_in(from, landmarks.first_unit, landmarks.stride);
            let mut tail = vec![0u8; length.saturating_sub(from) as usize];
            self.bytes.sparing(Some(reach));
            let read = self.bytes.read_at(from, &mut tail);
            self.bytes.sparing(None);
            tail.truncate(read?);
            if let Some(last) = ts::times(&tail, 0, stride, pid).last().copied() {
                found = Some((tail, last));
                break;
            }
        }
        let Some((tail, (at, last))) = found else {
            return Ok(None);
        };
        let ticks = ts::ticks_between(origin, last);
        if ticks < 0 {
            return Ok(None);
        }
        let samples = ts::samples_from(&tail, at, stride, pid);
        let seconds = ticks as f64 / 90_000.0 + samples as f64 / self.rate.max(1) as f64;
        Ok(Some(seconds))
    }
}
