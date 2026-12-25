//! One audio stream of an ASF file as packets for the streaming decoder
//! (`audio::decode`): the payloads of the file's data packets put together
//! into the stream's media objects, each one or more of the codec's
//! packets.
//!
//! The first sample given is the one the first object's time names: what
//! the codec decodes before it (`wma::Setup::lead`) is cut. The last is
//! where the header says the file ends, when that falls inside the last
//! frame; a header that says otherwise is not gone by, and the sound runs
//! to its last packet.
//!
//! A seek goes by the objects' times. The data packets are all of one
//! size, so a time is looked for by bisection, starting where the file's
//! Simple Index says (which files with video have) or else where the time
//! would lie if the bytes were spread evenly. Where the object reached
//! lies on the decode line follows from its time: a whole number of
//! frames from the first, and the times are in milliseconds, far finer
//! than a frame. How far the times are from the count is measured on the
//! file's first objects, as an object's time is that of a frame or two
//! into it. Where they do not agree with the count to a small part of a
//! frame, at the start or where the seek lands (a live recording, whose
//! clock ran beside its sound), and for a place too near the file's start,
//! the packets are passed over from the first.

use std::collections::VecDeque;

use super::header::{DATA, DATA_HEAD, Header, Kind, OBJECT_HEAD, SIMPLE_INDEX, Spread, Stream};
use super::payload::{self, Payload};
use super::wave::{WaveFormat, codec_name};
use crate::audio::decode::{
    Beside, Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets,
};
use crate::io::wma::Setup;

/// The bytes of the Header Object before the objects in it.
const HEADER_HEAD: u64 = 30;

/// The largest header read: past any real one with its pictures.
const LARGEST_HEADER: u64 = 64 << 20;

/// The largest data packet and media object of a sound: a media object is
/// a few kilobytes, a data packet 64 KB at most.
const LARGEST_PACKET: usize = 1 << 20;
const LARGEST_OBJECT: usize = 1 << 20;

/// The data packets passed over to find an object of the stream.
const MOST_PASSED: u64 = 1 << 12;

/// The data packets looked at to see which audio streams a file has.
const NEAR_START: u64 = 64;
/// And those looked at for a time near its end.
const NEAR_END: u64 = 64;

/// The objects whose times are held against their frames, at the file's
/// start and where a seek lands.
const CHECKED: usize = 16;

/// The most objects held to find those that give samples.
const MOST_AHEAD: usize = 1 << 10;

/// How far times may be from their places, in frames: a millisecond's
/// rounding or two of the shortest frame, 32 ms. A file whose clock ran
/// beside its sound, as one recorded live may, soon goes past it.
const TOLERANCE: f64 = 0.08;

/// The bytes asked for at a time while a seek jumps about.
const PROBE_BYTES: u64 = 1 << 16;

/// The most places a seek looks at.
const MOST_PROBES: u32 = 48;

/// How the file was read, said once when a seek went by the times.
const BY_TIME: &str = "the start was found by the times of the ASF file's packets without reading all before it: if packets are missing there, what is given lies later than in a whole decode";

/// A media object with its time.
struct Object {
    data: Vec<u8>,
    time: Option<u32>,
}

/// Puts one stream's payloads together.
#[derive(Default)]
struct Assembler {
    /// The object begun: its number, its size and what is here of it.
    begun: Option<(u32, usize, Object)>,
    /// The objects that were not whole.
    broken: u64,
}

impl Assembler {
    /// Takes the next payload of the stream; the object it completes, if
    /// it does.
    fn take(&mut self, payload: &Payload<'_>, spread: Option<Spread>) -> Option<Object> {
        if payload.offset == 0 {
            if self.begun.take().is_some() {
                self.broken += 1;
            }
            // A payload that states no size is an object by itself.
            let size = payload
                .size
                .map_or(payload.data.len(), |size| size as usize);
            if size == 0 || size > LARGEST_OBJECT {
                return None;
            }
            let object = Object {
                data: Vec::with_capacity(size.min(payload.data.len() * 64)),
                time: payload.time,
            };
            self.begun = Some((payload.object, size, object));
        }
        // The rest of an object whose start was not seen is passed over.
        let (number, size, object) = self.begun.as_mut()?;
        let follows = *number == payload.object
            && object.data.len() == payload.offset as usize
            && object.data.len() + payload.data.len() <= *size;
        if !follows {
            self.begun = None;
            self.broken += 1;
            return None;
        }
        object.data.extend_from_slice(payload.data);
        if object.data.len() < *size {
            return None;
        }
        let (_, _, mut object) = self.begun.take()?;
        if let Some(spread) = spread {
            object.data = spread.gather(object.data);
        }
        Some(object)
    }
}

/// How far a seek has come. Every stage reads before it changes anything,
/// so that one that waits is taken again.
#[derive(Clone, Copy, Default)]
enum Landing {
    #[default]
    Start,
    /// Looking between two data packets, `low` one with an object before
    /// the time wanted, for `guess` first.
    Looking {
        low: u64,
        high: u64,
        guess: u64,
        probes: u32,
        aim: Aim,
    },
    /// The packets from here on are passed over one by one.
    Walking,
}

/// What a landing looks for: a time in milliseconds, how close before it
/// is close enough, and how far the first objects' times are from their
/// places, in samples.
#[derive(Clone, Copy)]
struct Aim {
    time: f64,
    near: f64,
    ahead: f64,
}

/// The chosen audio stream of an ASF file.
pub struct AsfPackets {
    bytes: Bytes,
    /// The audio stream asked for, from one.
    wanted: Option<u32>,
    header: Option<Header>,
    beside: Beside,
    stream: u8,
    spread: Option<Spread>,
    /// The codec's own reading of the stream; none for one not decoded.
    setup: Option<Setup>,
    /// Where the data packets start, their size and how many there are.
    data_at: u64,
    packet_bytes: usize,
    packets: u64,
    /// The header counts more than there are.
    cut: bool,
    /// The data packet read next.
    next: u64,
    assembler: Assembler,
    queue: VecDeque<Object>,
    /// Whether there was ever one.
    found: bool,
    /// The place on the decode line of the queue's first object.
    position: u64,
    /// The first object's time.
    first_time: Option<u32>,
    /// The last one's, looked for once in a file whose header does not say
    /// how long it is.
    last_time: Option<Option<u32>>,
    /// The samples from the first object's time to the end the header
    /// states.
    stated: Option<u64>,
    /// The empty packet after the last has been handed out.
    ended: bool,
    landing: Landing,
    by_time: bool,
    damaged: u64,
    room: Vec<u8>,
}

impl AsfPackets {
    pub fn new(bytes: Bytes, wanted: Option<u32>) -> AsfPackets {
        AsfPackets {
            bytes,
            wanted,
            header: None,
            beside: Beside::default(),
            stream: 0,
            spread: None,
            setup: None,
            data_at: 0,
            packet_bytes: 0,
            packets: 0,
            cut: false,
            next: 0,
            assembler: Assembler::default(),
            queue: VecDeque::new(),
            found: false,
            position: 0,
            first_time: None,
            last_time: None,
            stated: None,
            ended: false,
            landing: Landing::Start,
            by_time: false,
            damaged: 0,
            room: Vec::new(),
        }
    }

    /// Reads the header and finds the data packets.
    fn read_header(&mut self) -> Result<Header, DecodeError> {
        let mut head = [0u8; HEADER_HEAD as usize];
        self.bytes.exact_at(0, &mut head)?;
        let size = little_endian(&head[16..24]);
        if !(HEADER_HEAD..=LARGEST_HEADER).contains(&size) || size > self.bytes.length() {
            return Err(DecodeError::damaged(
                "the ASF header is larger than any real one, or than the file",
            ));
        }
        let mut objects = vec![0u8; (size - HEADER_HEAD) as usize];
        self.bytes.exact_at(HEADER_HEAD, &mut objects)?;
        let header = Header::parse(&objects);
        let mut data = [0u8; OBJECT_HEAD];
        self.bytes.exact_at(size, &mut data)?;
        if data[..16] != DATA {
            return Err(DecodeError::damaged(
                "the ASF header is not followed by the file's data",
            ));
        }
        if header.packet_bytes == 0 || header.packet_bytes > LARGEST_PACKET {
            return Err(DecodeError::damaged(
                "the ASF header states no size for the data packets, or one larger than any real one",
            ));
        }
        self.data_at = size + DATA_HEAD;
        self.packet_bytes = header.packet_bytes;
        let left = self.bytes.length().saturating_sub(self.data_at);
        // A file written as it was sent does not know the data's size.
        let data_bytes = little_endian(&data[16..]).saturating_sub(DATA_HEAD);
        let held = if data_bytes == 0 || header.broadcast {
            left
        } else {
            left.min(data_bytes)
        };
        // The last may be cut short with the file.
        self.packets = held.div_ceil(self.packet_bytes as u64);
        self.cut =
            !header.broadcast && (header.packets > self.packets || (data_bytes > left && left > 0));
        Ok(header)
    }

    /// The audio streams in the order the header lists them; with none
    /// asked for, those that have a packet near the file's start first: a
    /// file made for several bitrates may list ones it was not sent with.
    fn audio_streams(&mut self, header: &Header) -> Result<Vec<u8>, DecodeError> {
        let mut numbers: Vec<u8> = header
            .streams
            .iter()
            .filter(|stream| stream.kind == Kind::Audio)
            .map(|stream| stream.number)
            .collect();
        if self.wanted.is_some() || numbers.len() < 2 {
            return Ok(numbers);
        }
        let mut here = [false; 128];
        for number in 0..NEAR_START {
            if !self.read_packet(number)? {
                break;
            }
            payload::read(&self.room, &mut |payload| {
                here[usize::from(payload.stream & 0x7F)] = true;
            });
            if here[usize::from(numbers[0])] {
                break;
            }
        }
        crate::order::sort_by_key(&mut numbers, |number| !here[usize::from(*number)]);
        Ok(numbers)
    }

    /// The audio stream asked for, and a line for each other stream.
    fn choose(&mut self, header: &Header) -> Result<(Stream, Vec<String>), DecodeError> {
        let audio = self.audio_streams(header)?;
        let number = self.wanted.unwrap_or(1);
        let chosen = usize::try_from(number)
            .ok()
            .and_then(|number| number.checked_sub(1))
            .and_then(|place| audio.get(place))
            .and_then(|number| {
                header
                    .streams
                    .iter()
                    .find(|stream| stream.number == *number)
            });
        let Some(chosen) = chosen else {
            if audio.is_empty() {
                return Err(DecodeError::NotAudio(
                    "the file holds no audio track".to_string(),
                ));
            }
            return Err(DecodeError::RangeInvalid(format!(
                "--audio-track {number} names no track: the file has {} audio tracks",
                audio.len()
            )));
        };
        let mut left = Vec::new();
        for stream in &header.streams {
            if stream.number == chosen.number {
                continue;
            }
            let (kind, codec) = match stream.kind {
                Kind::Audio => ("audio", audio_codec(&stream.format)),
                Kind::Video => ("video", video_codec(&stream.format)),
                Kind::Other => ("data", "ASF".to_string()),
            };
            left.push(format!(
                "a {kind} track ({codec}) is left out: one audio track is decoded"
            ));
        }
        if header.chapters {
            left.push("the chapters are dropped".to_string());
        }
        if header.commands {
            left.push("the file's script commands are dropped".to_string());
        }
        Ok((chosen.clone(), left))
    }

    /// Reads data packet `number` into `room`; false past the last. A wait
    /// changes nothing else.
    fn read_packet(&mut self, number: u64) -> Result<bool, DecodeError> {
        if number >= self.packets {
            return Ok(false);
        }
        self.room.resize(self.packet_bytes, 0);
        let at = self.data_at + number * self.packet_bytes as u64;
        let read = self.bytes.read_at(at, &mut self.room)?;
        self.room.truncate(read);
        Ok(true)
    }

    /// The next data packet's payloads into the queue; false past the
    /// last.
    fn step(&mut self) -> Result<bool, DecodeError> {
        if !self.read_packet(self.next)? {
            return Ok(false);
        }
        self.next += 1;
        self.bytes.progress();
        let assembler = &mut self.assembler;
        let queue = &mut self.queue;
        let stream = self.stream;
        let spread = self.spread;
        let whole = payload::read(&self.room, &mut |payload| {
            if payload.stream == stream
                && let Some(object) = assembler.take(&payload, spread)
            {
                queue.push_back(object);
            }
        });
        self.found |= !self.queue.is_empty();
        // The last packet of a file cut short ends anywhere.
        if whole.is_none() && self.room.len() == self.packet_bytes {
            self.damaged += 1;
        }
        Ok(true)
    }

    /// Reads on until `count` objects are queued or the packets are over.
    fn fill(&mut self, count: usize) -> Result<(), DecodeError> {
        while self.queue.len() < count && self.step()? {}
        Ok(())
    }

    /// Starts reading at data packet `number`, whose first object lies at
    /// `position`.
    fn go_to(&mut self, number: u64, position: u64) {
        self.next = number;
        self.position = position;
        self.queue.clear();
        self.ended = false;
        let broken = self.assembler.broken;
        self.assembler = Assembler {
            broken,
            ..Assembler::default()
        };
    }

    fn samples_in(&self, packet: &[u8]) -> u64 {
        self.setup
            .as_ref()
            .map_or(0, |setup| setup.samples_in(packet))
    }

    /// The samples of the next `count` objects that give any (one in the
    /// middle of a frame longer than itself does not), and of those
    /// between. `None` when the file has no more so many.
    fn samples_ahead(&mut self, count: usize) -> Result<Option<u64>, DecodeError> {
        let mut samples = 0;
        let mut giving = 0;
        let mut at = 0;
        while giving < count {
            self.fill(at + 1)?;
            let Some(object) = self.queue.get(at) else {
                return Ok(None);
            };
            let these = self.samples_in(&object.data);
            samples += these;
            giving += usize::from(these > 0);
            at += 1;
            if at > MOST_AHEAD {
                return Ok(None);
            }
        }
        Ok(Some(samples))
    }

    /// The first `count` objects that start in data packet `from` or
    /// after: their times and the samples each decodes to. Fewer when the
    /// file ends, or has none for long. Leaves the reading as it was.
    fn objects_from(&mut self, from: u64, count: usize) -> Result<Vec<(u32, u64)>, DecodeError> {
        let mut assembler = Assembler::default();
        let mut found = Vec::new();
        let last = from.saturating_add(MOST_PASSED);
        for number in from..last {
            if !self.read_packet(number)? {
                break;
            }
            let mut whole = Vec::new();
            let (stream, spread) = (self.stream, self.spread);
            payload::read(&self.room, &mut |payload| {
                if payload.stream == stream
                    && let Some(object) = assembler.take(&payload, spread)
                {
                    whole.push(object);
                }
            });
            for object in whole {
                let Some(time) = object.time else {
                    return Ok(found);
                };
                found.push((time, self.samples_in(&object.data)));
                if found.len() == count {
                    return Ok(found);
                }
            }
        }
        Ok(found)
    }

    /// The time of the first object that starts in data packet `from` or
    /// after it, before `high`.
    fn time_from(&mut self, from: u64, high: u64) -> Result<Option<u32>, DecodeError> {
        let last = high.min(from.saturating_add(MOST_PASSED));
        for number in from..last {
            if !self.read_packet(number)? {
                break;
            }
            let mut time = None;
            let stream = self.stream;
            payload::read(&self.room, &mut |payload| {
                if payload.stream == stream && payload.offset == 0 && time.is_none() {
                    time = payload.time;
                }
            });
            if time.is_some() {
                return Ok(time);
            }
        }
        Ok(None)
    }

    /// The time of the last object that starts near the file's end.
    fn time_at_end(&mut self) -> Result<Option<u32>, DecodeError> {
        for number in (self.packets.saturating_sub(NEAR_END)..self.packets).rev() {
            if let Some(time) = self.time_from(number, number + 1)? {
                return Ok(Some(time));
            }
        }
        Ok(None)
    }

    /// The data packet the Simple Index gives for `time` (milliseconds),
    /// when the file has one.
    fn indexed(&mut self, time: f64) -> Result<Option<u64>, DecodeError> {
        let at = self.data_at + self.packets * self.packet_bytes as u64;
        let mut head = [0u8; OBJECT_HEAD + 32];
        if self.bytes.read_at(at, &mut head)? < head.len() || head[..16] != SIMPLE_INDEX {
            return Ok(None);
        }
        let fields = &head[OBJECT_HEAD + 16..];
        let interval = little_endian(&fields[..8]);
        let count = little_endian(&fields[12..16]);
        if interval == 0 || count == 0 {
            return Ok(None);
        }
        let entry = (time * 1e4 / interval as f64).max(0.0) as u64;
        let entry_at = at + head.len() as u64 + entry.min(count - 1) * 6;
        let mut number = [0u8; 4];
        if self.bytes.read_at(entry_at, &mut number)? < number.len() {
            return Ok(None);
        }
        Ok(Some(little_endian(&number)))
    }

    /// Samples a millisecond.
    fn rate(&self) -> f64 {
        let rate = self.setup.as_ref().map_or(1, |setup| setup.sample_rate);
        f64::from(rate) / 1000.0
    }

    /// How far the objects' times are ahead of their places, in samples,
    /// where the places count from the first of `objects`: the least any
    /// is. An object whose first frame starts with a short block has the
    /// time of that block, a part of a frame later than the others'.
    /// `None` where they are further apart than that makes them.
    fn ahead(&self, objects: &[(u32, u64)]) -> Option<f64> {
        let first_time = f64::from(self.first_time?);
        let rate = self.rate();
        let mut place = 0u64;
        let mut ahead: Vec<f64> = Vec::with_capacity(objects.len());
        for (time, samples) in objects {
            let presented = (f64::from(*time) - first_time) * rate;
            ahead.push(presented - place as f64);
            place += samples;
        }
        let setup = self.setup.as_ref()?;
        let least = ahead.iter().copied().fold(f64::INFINITY, f64::min);
        let most = ahead.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let apart = if setup.block_sizes > 1 {
            0.5
        } else {
            TOLERANCE
        };
        let together = most - least <= apart * setup.frame_length() as f64;
        together.then_some(least)
    }

    /// What to look for so that `warmup` objects and more lie between it
    /// and `frame`; `None` when it is not worth a jump, or the times of
    /// the first objects cannot be gone by.
    fn aim(&mut self, frame: u64, warmup: usize) -> Result<Option<Aim>, DecodeError> {
        let objects = self.objects_from(0, CHECKED + 1)?;
        if objects.len() <= CHECKED {
            return Ok(None);
        }
        let mut place = objects[0].1;
        let mut longest = 0f64;
        for pair in objects.windows(2) {
            longest = longest.max(f64::from(pair[1].0) - f64::from(pair[0].0));
        }
        // The first object's time is the file's start, whatever its first
        // frame is: the others say.
        let Some(ahead) = self.ahead(&objects[1..]) else {
            return Ok(None);
        };
        let ahead = ahead - place as f64;
        for (_, samples) in &objects[1..] {
            place += samples;
        }
        let Some(first) = self.first_time.map(f64::from) else {
            return Ok(None);
        };
        let near = longest.max(1.0) * 2.0;
        let time = first + (frame as f64 + ahead) / self.rate() - near * (warmup as f64 + 1.0);
        let reached = f64::from(objects[CHECKED].0);
        Ok((frame > place && time > reached).then_some(Aim { time, near, ahead }))
    }

    /// The place on the decode line of the first object that starts in
    /// data packet `number` or after, by its time and the next ones'.
    fn place(&mut self, number: u64, ahead: f64) -> Result<Option<u64>, DecodeError> {
        let objects = self.objects_from(number, CHECKED)?;
        let Some(setup) = &self.setup else {
            return Ok(None);
        };
        let length = setup.frame_length() as f64;
        if objects.len() < CHECKED {
            return Ok(None);
        }
        let Some(presented) = self.ahead(&objects) else {
            return Ok(None);
        };
        let frames = (presented - ahead) / length;
        let whole = frames.round();
        let sound = whole >= 0.0 && (frames - whole).abs() < TOLERANCE;
        Ok(sound.then_some((whole * length) as u64))
    }

    /// Moves to an object shortly before `frame`, when the times allow it.
    fn land(&mut self, frame: u64, warmup: usize) -> Result<(), DecodeError> {
        loop {
            match self.landing {
                Landing::Walking => return Ok(()),
                Landing::Start => {
                    let Some(aim) = self.aim(frame, warmup)? else {
                        self.landing = Landing::Walking;
                        continue;
                    };
                    let guess = match self.indexed(aim.time)? {
                        Some(number) => number,
                        None => self.even(aim.time),
                    };
                    self.landing = Landing::Looking {
                        low: 0,
                        high: self.packets,
                        guess,
                        probes: 0,
                        aim,
                    };
                }
                Landing::Looking {
                    low,
                    high,
                    guess,
                    probes,
                    aim,
                } => {
                    if high - low <= 1 || probes >= MOST_PROBES {
                        self.arrive(low, frame, aim)?;
                        continue;
                    }
                    let guess = guess.clamp(low + 1, high - 1);
                    let time = self.time_from(guess, high)?.map(f64::from);
                    let (low, high) = match time {
                        Some(time) if time <= aim.time => (guess, high),
                        _ => (low, guess),
                    };
                    if let Some(time) = time
                        && time <= aim.time
                        && aim.time - time <= aim.near
                    {
                        self.arrive(low, frame, aim)?;
                        continue;
                    }
                    // On from where this one was, by how far off its time
                    // is; every other look halves what is left.
                    let onward = time.filter(|_| probes % 2 == 0).map(|time| {
                        let packets =
                            self.even(aim.time - aim.near / 2.0) as f64 - self.even(time) as f64;
                        (guess as f64 + packets).max(0.0) as u64
                    });
                    self.landing = Landing::Looking {
                        low,
                        high,
                        guess: onward.unwrap_or(low + (high - low) / 2),
                        probes: probes + 1,
                        aim,
                    };
                }
            }
            self.bytes.progress();
        }
    }

    /// The data packet at `time`, were the bytes spread evenly over it.
    fn even(&self, time: f64) -> u64 {
        let first = f64::from(self.first_time.unwrap_or(0));
        let Some(length) = self.duration().map(|(seconds, _)| seconds * 1e3) else {
            return self.packets / 2;
        };
        let share = ((time - first) / length.max(1.0)).clamp(0.0, 1.0);
        (share * self.packets as f64) as u64
    }

    /// Goes on from data packet `number` when the times there say where
    /// its first object lies; otherwise from the start.
    fn arrive(&mut self, number: u64, frame: u64, aim: Aim) -> Result<(), DecodeError> {
        let place = self.place(number, aim.ahead)?;
        if let Some(place) = place.filter(|place| *place <= frame && *place > self.position) {
            self.go_to(number, place);
            self.by_time = true;
        }
        self.landing = Landing::Walking;
        Ok(())
    }

    /// The sound's length in seconds from its first object's time, and
    /// whether that is an estimate.
    fn duration(&self) -> Option<(f64, bool)> {
        let header = self.header.as_ref()?;
        let first = f64::from(self.first_time.unwrap_or(0));
        let stated = (header.play as f64 / 1e4 - first) / 1e3;
        let bytes = self.packets as f64 * self.packet_bytes as f64;
        if stated > 0.0 && !header.broadcast && !self.cut {
            return Some((stated, false));
        }
        if let Some(last) = self.last_time.flatten().map(f64::from)
            && last > first
        {
            return Some(((last - first) / 1e3, true));
        }
        (header.bit_rate > 0).then(|| (bytes * 8.0 / f64::from(header.bit_rate), true))
    }
}

/// A little-endian number of eight bytes at most.
fn little_endian(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |value, byte| value << 8 | u64::from(*byte))
}

/// An audio stream's codec for a reader, from its WAVEFORMATEX.
fn audio_codec(format: &[u8]) -> String {
    let tag = WaveFormat::parse(format).map(|format| format.tag);
    match tag {
        Some(tag) => match codec_name(tag) {
            Some(name) => name.to_string(),
            None => format!("format tag {tag:#06x}"),
        },
        None => "unknown".to_string(),
    }
}

/// A video stream's codec, from the four characters in its description
/// (a size, then a BITMAPINFOHEADER).
fn video_codec(format: &[u8]) -> String {
    match format.get(27..31) {
        Some(code) if code.iter().all(u8::is_ascii_graphic) => {
            code.iter().map(|byte| char::from(*byte)).collect()
        }
        _ => "unknown".to_string(),
    }
}

impl Packets for AsfPackets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        if self.header.is_none() {
            let header = self.read_header()?;
            let (stream, left_out) = self.choose(&header)?;
            self.beside = Beside {
                metadata: header.metadata.clone(),
                left_out,
            };
            self.stream = stream.number;
            self.spread = stream.spread;
            self.header = Some(header);
            self.bytes.progress();
        }
        let Some(stream) = self
            .header
            .as_ref()
            .and_then(|header| {
                let streams = &header.streams;
                streams.iter().find(|stream| stream.number == self.stream)
            })
            .cloned()
        else {
            return Err(DecodeError::damaged("the file was not described"));
        };
        let encrypted =
            stream.encrypted || self.header.as_ref().is_some_and(|header| header.encrypted);
        let format = WaveFormat::parse(&stream.format);
        let tag = format.map(|format| format.tag);
        let coding = match tag {
            _ if encrypted => Coding::Other("wma-drm".to_string()),
            Some(0x0160 | 0x0161) => Coding::Wma,
            Some(tag) if codec_name(tag).is_some() => Coding::Other("wma".to_string()),
            _ => Coding::Other("asf".to_string()),
        };
        if coding == Coding::Wma {
            self.setup = format.and_then(|format| Setup::new(&format).ok());
            // The first object says when the sound starts.
            while self.queue.is_empty() && self.next < MOST_PASSED && self.step()? {}
        }
        if self.first_time.is_none() {
            let preroll = self.header.as_ref().map_or(0, |header| header.preroll);
            self.first_time = self
                .queue
                .front()
                .and_then(|object| object.time)
                .or(u32::try_from(preroll).ok());
        }
        // The stream's own rate and channels; a header that does not say
        // is described all the same, and never decoded.
        let sample_rate = format.map_or(0, |format| format.sample_rate);
        let channels = format.map_or(0, |format| format.channels);
        if coding == Coding::Wma && self.last_time.is_none() {
            let stated = self.duration().is_some_and(|(_, estimated)| !estimated);
            self.last_time = Some(if stated { None } else { self.time_at_end()? });
        }
        let (duration, estimated) = match self.duration() {
            Some((seconds, estimated)) => (Some(seconds), estimated),
            None => (None, false),
        };
        self.stated = duration
            .filter(|_| !estimated)
            .map(|seconds| (seconds * f64::from(sample_rate)).round() as u64);
        let ahead = self.header.as_ref().map_or(0, |header| header.preroll);
        let late = u64::from(self.first_time.unwrap_or(0)).saturating_sub(ahead);
        Ok(Described {
            container: "asf",
            lead: self.setup.as_ref().map_or(0, Setup::lead),
            coding,
            private: stream.format,
            sample_rate: if sample_rate > 0 { sample_rate } else { 44_100 },
            channels: if channels > 0 { channels } else { 2 },
            bits: None,
            frames: None,
            duration,
            estimated,
            start_us: i64::try_from(late * 1000).ok(),
        })
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let warmup = decoder.warmup() as usize;
        if self.position > frame {
            self.go_to(0, 0);
            self.landing = Landing::Start;
        }
        self.bytes.sparing(Some(PROBE_BYTES));
        let landed = self.land(frame, warmup);
        self.bytes.sparing(None);
        landed?;
        // Objects are passed over while the one after the warm-up ones
        // still ends before the frame asked for.
        while let Some(ahead) = self.samples_ahead(warmup + 1)? {
            if self.position + ahead > frame {
                break;
            }
            if let Some(passed) = self.queue.pop_front() {
                self.position += self.samples_in(&passed.data);
            }
        }
        self.landing = Landing::Start;
        Ok(self.position)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        self.fill(1)?;
        let (data, trim_end): (&[u8], u64) = match self.queue.front() {
            Some(object) => (&object.data, 0),
            None if self.ended || self.setup.is_none() => return Ok(None),
            None if !self.found => {
                return Err(DecodeError::damaged(
                    "the file holds nothing of its audio track",
                ));
            }
            None => {
                // The last overlap: a frame, cut where the header says the
                // sound ends when that lies in it.
                let length = self.samples_in(&[]);
                let lead = self.setup.as_ref().map_or(0, Setup::lead);
                let total = (self.position + length).saturating_sub(lead);
                let past = self.stated.map_or(0, |stated| total.saturating_sub(stated));
                (&[], if past < length { past } else { 0 })
            }
        };
        Ok(Some(Packet {
            data,
            open: false,
            trim_end,
            restart: None,
            trim_start: 0,
        }))
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        match self.queue.pop_front() {
            Some(object) => self.position += self.samples_in(&object.data),
            None => {
                self.position += self.samples_in(&[]);
                self.ended = true;
            }
        }
        Ok(())
    }

    fn beside(&self) -> Beside {
        self.beside.clone()
    }

    fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        let dropped = self.damaged + self.assembler.broken;
        if dropped > 0 {
            notes.push(format!(
                "{dropped} packets whose framing is damaged are dropped"
            ));
        }
        if self.cut {
            notes.push(format!(
                "the file is cut short: {} of the data packets its header counts are there",
                self.packets
            ));
        }
        if self.by_time {
            notes.push(BY_TIME.to_string());
        }
        notes
    }
}
