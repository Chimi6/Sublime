//! The demultiplexer: transport packets sorted by PID into the program
//! tables and the elementary streams, PES packets put back together and
//! handed to each stream's parser, and the packets that come out sent to
//! the sink, after a wait for every stream's configuration.

use std::mem;

use super::frames::{Family, Framer};
use super::packets::{self, NULL_PID, PACKET_BYTES, PacketReader};
use super::psi::{self, Declared, Sections};
use super::video::{self, Standard};
use super::{Config, Frame, Output, TIMESCALE, mpeg2, pes};
use crate::audio::Source;
use crate::media::stream::buffer::Held;
use crate::media::stream::{Header, Kind, Landmarks, MAX_PACKET_BYTES, MAX_TRACKS};
use crate::media::stream::{MediaError, MediaSink, Notes, Packet, Steps, Track};

/// The most programs of an association table whose maps are watched for.
const MAX_PROGRAMS: usize = 64;

/// The packets, and their bytes, held while some stream has yet to show
/// its configuration. Past either, the streams still silent are dropped
/// and the rest go on.
const MAX_PENDING_PACKETS: usize = 4096;
const MAX_PENDING_BYTES: usize = 32 << 20;

/// The most bytes of PES packets in progress, over all streams: the
/// hub's cap on one packet.
const MAX_HELD_BYTES: usize = MAX_PACKET_BYTES as usize;

/// A program clock that moves back, or on by more than this, has
/// jumped: the standard has it stated every 100 ms.
const CLOCK_JUMP: i64 = 10 * TIMESCALE as i64;

/// What the packets of a PID are.
#[derive(Clone, Copy)]
enum Role {
    Unknown,
    /// Sections of a table: an index into `Demuxer::tables`.
    Table(usize),
    /// An elementary stream: an index into `Demuxer::streams`.
    Stream(usize),
}

/// What a packet's continuity counter says of the packets before it.
#[derive(PartialEq)]
enum Continuity {
    Fine,
    /// The same packet sent twice: the second is to be ignored.
    Repeat,
    /// Packets are missing.
    Gap,
}

fn continuity(last: &mut Option<u8>, packet: &packets::Packet<'_>) -> Continuity {
    let before = last.replace(packet.counter);
    match before {
        // The first packet seen, or a break the sender announces.
        None => Continuity::Fine,
        Some(_) if packet.discontinuity => Continuity::Fine,
        Some(before) if before == packet.counter => Continuity::Repeat,
        Some(before) if (before + 1) & 0x0F != packet.counter => Continuity::Gap,
        Some(_) => Continuity::Fine,
    }
}

/// A PID that carries a table's sections.
struct Table {
    pid: u16,
    /// The program whose map this is; unused for the association table.
    program: u16,
    counter: Option<u8>,
    sections: Sections,
}

enum Elementary {
    Video(video::Parser),
    Mpeg2(mpeg2::Parser),
    Audio(Framer),
}

/// How a stream type is read, or the name it is reported lost by.
fn elementary(declared: &Declared) -> Result<(Elementary, &'static str), &'static str> {
    const DESCRIPTOR_TELETEXT: u8 = 0x56;
    const DESCRIPTOR_SUBTITLES: u8 = 0x59;
    const DESCRIPTOR_AC3: u8 = 0x6A;
    const DESCRIPTOR_EAC3: u8 = 0x7A;
    const DESCRIPTOR_DTS: u8 = 0x7B;
    const DESCRIPTOR_AAC: u8 = 0x7C;
    let has = |tag: u8| declared.descriptors.contains(&tag);
    let registered = |identifier: &[u8; 4]| declared.registration.as_ref() == Some(identifier);
    let ac3_family = || Elementary::Audio(Framer::new(Family::Ac3));
    match declared.stream_type {
        0x02 => Ok((Elementary::Mpeg2(mpeg2::Parser::default()), "MPEG-2 video")),
        0x03 | 0x04 => Ok((
            Elementary::Audio(Framer::new(Family::MpegAudio)),
            "MPEG audio",
        )),
        0x0F => Ok((Elementary::Audio(Framer::new(Family::Adts)), "AAC")),
        0x1B => Ok((
            Elementary::Video(video::Parser::new(Standard::Avc)),
            "H.264",
        )),
        0x24 => Ok((
            Elementary::Video(video::Parser::new(Standard::Hevc)),
            "HEVC",
        )),
        0x81 => Ok((ac3_family(), "AC-3")),
        0x87 => Ok((ac3_family(), "E-AC-3")),
        0x06 if has(DESCRIPTOR_AC3) || registered(b"AC-3") => Ok((ac3_family(), "AC-3")),
        0x06 if has(DESCRIPTOR_EAC3) || registered(b"EAC3") => Ok((ac3_family(), "E-AC-3")),
        0x06 if has(DESCRIPTOR_SUBTITLES) => Err("DVB subtitle"),
        0x06 if has(DESCRIPTOR_TELETEXT) => Err("teletext"),
        0x06 if has(DESCRIPTOR_DTS) => Err("DTS"),
        0x06 if has(DESCRIPTOR_AAC) => Err("AAC in a private"),
        0x06 if registered(b"Opus") => Err("Opus"),
        0x06 => Err("private data"),
        0x01 => Err("MPEG-1 video"),
        0x05 => Err("private section"),
        0x10 => Err("MPEG-4 Visual"),
        0x11 => Err("AAC in LATM"),
        0x15 => Err("timed metadata"),
        0x21 => Err("JPEG 2000"),
        0x33 => Err("VVC"),
        0x80 => Err("LPCM"),
        0x82 | 0x85 | 0x8A => Err("DTS"),
        0x83 => Err("TrueHD"),
        0x84 => Err("E-AC-3 (Blu-ray)"),
        0x86 => Err("splice information or DTS-HD"),
        0x90 => Err("PGS subtitle"),
        0xEA => Err("VC-1"),
        _ => Err("unknown"),
    }
}

/// One elementary stream of the program.
struct Stream {
    pid: u16,
    name: &'static str,
    language: String,
    counter: Option<u8>,
    /// The PES packet in progress, header included.
    unit: Vec<u8>,
    assembling: bool,
    parser: Elementary,
    config: Option<Config>,
    /// A stream given up on: scrambled, unreadable, or silent too long.
    dropped: bool,
    /// The last time of the stream, unwrapped: what the next is near.
    clock: Option<i64>,
    /// The time of the stream's first packet.
    first: Option<i64>,
    /// The stream's index in the header's tracks, once that is sent.
    track: usize,
    /// Where the transport packet lies in the file that the PES packet
    /// in progress starts in, and the one that what the stream's
    /// parser holds over starts in.
    unit_at: u64,
    held_at: u64,
}

impl Stream {
    fn describe(&self) -> String {
        format!("the {} stream (PID {})", self.name, self.pid)
    }

    fn alive(&self) -> bool {
        !self.dropped
    }
}

/// A packet waiting for the header to be sent.
struct Pending {
    stream: usize,
    frame: Frame,
    data: Vec<u8>,
    /// Where the PES packet the frame begins in starts in the file.
    unit: u64,
}

struct Demuxer {
    roles: Vec<Role>,
    /// The association table's PID first, then each program map's.
    tables: Vec<Table>,
    streams: Vec<Stream>,
    /// The programs the association table lists.
    programs: usize,
    /// The program read, once its map has come.
    program: Option<u16>,
    /// The CRC of the map read, to notice a later one that differs.
    map_checksum: Vec<u8>,
    clock_pid: Option<u16>,
    /// The last program clock reference.
    clock: Option<i64>,
    /// The last time stamp of any stream, unwrapped.
    time: Option<i64>,
    /// The bytes of PES packets in progress, over all streams.
    held: usize,
    output: Output,
    completed: Vec<Vec<u8>>,
    pending: Vec<Pending>,
    pending_bytes: usize,
    started: bool,
    /// The time taken off every packet's, so the file starts at zero.
    origin: i64,
    /// The unit the sink was last told its packets begin in.
    told: Option<u64>,
}

impl Demuxer {
    fn new() -> Demuxer {
        let mut roles = vec![Role::Unknown; 1 << 13];
        roles[0] = Role::Table(0);
        Demuxer {
            roles,
            tables: vec![Table {
                pid: 0,
                program: 0,
                counter: None,
                sections: Sections::default(),
            }],
            streams: Vec::new(),
            programs: 0,
            program: None,
            map_checksum: Vec::new(),
            clock_pid: None,
            clock: None,
            time: None,
            held: 0,
            output: Output::default(),
            completed: Vec::new(),
            pending: Vec::new(),
            pending_bytes: 0,
            started: false,
            origin: 0,
            told: None,
        }
    }

    /// One transport packet, which lies at `at` in the file.
    fn packet(
        &mut self,
        bytes: &[u8; PACKET_BYTES],
        at: u64,
        sink: &mut dyn MediaSink,
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        let Some(packet) = packets::parse(bytes) else {
            return Ok(());
        };
        if let Some(reference) = packet.clock {
            if self.clock_pid == Some(packet.pid) && !packet.damaged {
                self.clock_reference(reference, packet.discontinuity, notes);
            }
        }
        let role = self.roles.get(usize::from(packet.pid)).copied();
        match role {
            Some(Role::Table(index)) => self.table_packet(index, &packet, notes),
            Some(Role::Stream(index)) => self.stream_packet(index, &packet, at, sink, notes),
            _ => Ok(()),
        }
    }

    /// Takes a program clock reference: nothing is timed by it, but a
    /// jump in it says the times after are on another line.
    fn clock_reference(&mut self, reference: u64, announced: bool, notes: &mut Notes) {
        let now = pes::unwrap(reference, self.clock);
        if let Some(before) = self.clock.replace(now) {
            let step = now - before;
            if !(0..=CLOCK_JUMP).contains(&step) {
                let how = if announced {
                    "announced"
                } else {
                    "unannounced"
                };
                notes.warn(format!(
                    "the program clock jumps ({how} discontinuity); times after it are kept as the stream states them"
                ));
            }
        }
    }

    fn table_packet(
        &mut self,
        index: usize,
        packet: &packets::Packet<'_>,
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        let Some(table) = self.tables.get_mut(index) else {
            return Ok(());
        };
        if packet.damaged {
            table.sections.reset();
            table.counter = None;
            return Ok(());
        }
        let Some(payload) = packet.payload else {
            return Ok(());
        };
        match continuity(&mut table.counter, packet) {
            Continuity::Repeat => return Ok(()),
            Continuity::Gap => table.sections.reset(),
            Continuity::Fine => {}
        }
        let mut completed = mem::take(&mut self.completed);
        table
            .sections
            .feed(payload, packet.unit_start, &mut completed);
        let mut result = Ok(());
        for section in completed.drain(..) {
            if result.is_ok() {
                result = self.section(index, &section, notes);
            }
        }
        self.completed = completed;
        result
    }

    fn section(
        &mut self,
        index: usize,
        section: &[u8],
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        let wanted = if index == 0 {
            psi::TABLE_ASSOCIATION
        } else {
            psi::TABLE_PROGRAM_MAP
        };
        // Other tables may share the PID: they are not these.
        if section.first() != Some(&wanted) {
            return Ok(());
        }
        if !psi::verified(section) {
            notes.warn("a program table section fails its checksum and is ignored");
            return Ok(());
        }
        if index == 0 {
            self.association(section);
            return Ok(());
        }
        self.program_map(index, section, notes)
    }

    /// The first association table: the PIDs of the program maps are
    /// watched from here on.
    fn association(&mut self, section: &[u8]) {
        if self.programs > 0 {
            return;
        }
        for (program, pid) in psi::parse_association(section) {
            self.programs += 1;
            let Some(role) = self.roles.get_mut(usize::from(pid)) else {
                continue;
            };
            let free = matches!(role, Role::Unknown) && pid != NULL_PID;
            if !free || self.tables.len() > MAX_PROGRAMS {
                continue;
            }
            *role = Role::Table(self.tables.len());
            self.tables.push(Table {
                pid,
                program,
                counter: None,
                sections: Sections::default(),
            });
        }
    }

    fn program_map(
        &mut self,
        index: usize,
        section: &[u8],
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        let Some(table) = self.tables.get(index) else {
            return Ok(());
        };
        let Some(map) = psi::parse_map(section).filter(|map| map.program == table.program) else {
            return Ok(());
        };
        let checksum = section
            .get(section.len().saturating_sub(4)..)
            .unwrap_or(&[]);
        if let Some(program) = self.program {
            if program == map.program && self.map_checksum != checksum {
                notes.warn("the program map changes mid-stream; the streams it named first are the ones read");
            }
            return Ok(());
        }
        // A map that names no stream, or whose lengths leave none to
        // find, is no program to read: a later one may be.
        if map.streams.is_empty() {
            return Ok(());
        }
        // The first program whose map arrives is the one read.
        self.program = Some(map.program);
        self.map_checksum = checksum.to_vec();
        self.clock_pid = Some(map.clock_pid);
        if self.programs > 1 {
            notes.warn(format!(
                "the transport stream holds {} programs; program {} is read and the others are dropped",
                self.programs, map.program
            ));
        }
        let map_pid = table.pid;
        for other in self
            .tables
            .iter()
            .skip(1)
            .filter(|other| other.pid != map_pid)
        {
            if let Some(role) = self.roles.get_mut(usize::from(other.pid)) {
                *role = Role::Unknown;
            }
        }
        for declared in &map.streams {
            self.declare(declared, notes);
        }
        if self.streams.is_empty() {
            return Err(nothing_readable(notes));
        }
        Ok(())
    }

    /// Takes one stream of the program map: a parser for it, or a loss.
    fn declare(&mut self, declared: &Declared, notes: &mut Notes) {
        let (parser, name) = match elementary(declared) {
            Ok(known) => known,
            Err(name) => {
                notes.lose(format!(
                    "the {name} stream (type 0x{:02X}, PID {}) is not carried",
                    declared.stream_type, declared.pid
                ));
                return;
            }
        };
        let index = self.streams.len();
        if index >= MAX_TRACKS {
            notes.lose(format!("streams past the first {MAX_TRACKS} are dropped"));
            return;
        }
        let role = self.roles.get_mut(usize::from(declared.pid));
        let Some(role) =
            role.filter(|role| matches!(role, Role::Unknown) && declared.pid != NULL_PID)
        else {
            notes.warn(format!(
                "the program map gives PID {} to a stream though it is a table's or another stream's; that entry is ignored",
                declared.pid
            ));
            return;
        };
        *role = Role::Stream(index);
        self.streams.push(Stream {
            pid: declared.pid,
            name,
            language: declared.language.clone(),
            counter: None,
            unit: Vec::new(),
            assembling: false,
            parser,
            config: None,
            dropped: false,
            clock: None,
            first: None,
            track: 0,
            unit_at: 0,
            held_at: 0,
        });
    }

    fn stream_packet(
        &mut self,
        index: usize,
        packet: &packets::Packet<'_>,
        at: u64,
        sink: &mut dyn MediaSink,
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        if stream.dropped {
            return Ok(());
        }
        if packet.damaged {
            stream.counter = None;
            self.lose_unit(index);
            return Ok(());
        }
        let Some(payload) = packet.payload else {
            return Ok(());
        };
        if packet.scrambled {
            notes.lose(format!("{} is scrambled and is dropped", stream.describe()));
            self.drop_stream(index);
            return self.settle(sink, notes);
        }
        match continuity(&mut stream.counter, packet) {
            Continuity::Repeat => return Ok(()),
            Continuity::Gap => {
                notes.warn(format!(
                    "packets of {} are missing; the frames they were part of are dropped",
                    stream.describe()
                ));
                self.lose_unit(index);
            }
            Continuity::Fine => {}
        }
        if packet.unit_start {
            self.finish_unit(index, sink, notes)?;
        }
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        // The PES packet just ended may have been the stream's last
        // word: a configuration no stream can have.
        if packet.unit_start && !stream.dropped {
            stream.assembling = true;
            stream.unit_at = at;
        }
        if !stream.assembling {
            return Ok(());
        }
        if self.held + payload.len() > MAX_HELD_BYTES {
            notes.warn(format!(
                "a PES packet of {} passes {} MiB and is dropped",
                stream.describe(),
                MAX_HELD_BYTES >> 20
            ));
            self.lose_unit(index);
            return Ok(());
        }
        stream.unit.extend_from_slice(payload);
        self.held += payload.len();
        // A PES packet that states its length ends there, not at the
        // next one's start.
        let whole = pes::declared_bytes(&stream.unit).filter(|whole| stream.unit.len() >= *whole);
        if let Some(whole) = whole {
            self.held -= stream.unit.len() - whole;
            stream.unit.truncate(whole);
            self.finish_unit(index, sink, notes)?;
        }
        Ok(())
    }

    /// Forgets the PES packet in progress, and what the stream's parser
    /// holds of the ones before: packets were lost.
    fn lose_unit(&mut self, index: usize) {
        let Some(stream) = self.streams.get_mut(index) else {
            return;
        };
        self.held = self.held.saturating_sub(stream.unit.len());
        stream.unit.clear();
        stream.assembling = false;
        if let Elementary::Audio(framer) = &mut stream.parser {
            framer.reset();
        }
    }

    /// Forgets every packet in progress and every count: the input was
    /// moved, and what comes next does not continue what came before.
    fn restart(&mut self) {
        for index in 0..self.streams.len() {
            self.lose_unit(index);
            if let Some(stream) = self.streams.get_mut(index) {
                stream.counter = None;
            }
        }
        self.told = None;
        for table in &mut self.tables {
            table.sections.reset();
            table.counter = None;
        }
    }

    fn drop_stream(&mut self, index: usize) {
        self.lose_unit(index);
        if let Some(stream) = self.streams.get_mut(index) {
            stream.dropped = true;
            stream.unit = Vec::new();
        }
    }

    /// Ends the PES packet in progress and hands it to the stream's
    /// parser.
    fn finish_unit(
        &mut self,
        index: usize,
        sink: &mut dyn MediaSink,
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        if !stream.assembling {
            return Ok(());
        }
        stream.assembling = false;
        let mut unit = mem::take(&mut stream.unit);
        self.held = self.held.saturating_sub(unit.len());
        let mut output = mem::take(&mut self.output);
        output.clear();
        self.parse_unit(index, &unit, &mut output, notes);
        let result = self.deliver(index, &mut output, sink, notes);
        self.output = output;
        unit.clear();
        if let Some(stream) = self.streams.get_mut(index).filter(|stream| stream.alive()) {
            stream.unit = unit;
        }
        result
    }

    fn parse_unit(&mut self, index: usize, unit: &[u8], output: &mut Output, notes: &mut Notes) {
        let Some(stream) = self.streams.get_mut(index) else {
            return;
        };
        let header = match pes::parse(unit) {
            pes::Parsed::Data(header) => header,
            pes::Parsed::Ignored => return,
            pes::Parsed::Damaged => {
                notes.warn(format!(
                    "a PES packet of {} with a damaged header is dropped",
                    stream.describe()
                ));
                return;
            }
        };
        let payload = unit.get(header.payload_start..).unwrap_or(&[]);
        // Each time is taken as the one nearest the time before it, so
        // the 33 bits wrapping does not send it back to zero.
        let reference = stream.clock.or(self.time);
        let dts = header.dts.map(|raw| pes::unwrap(raw, reference));
        let pts = header.pts.map(|raw| pes::unwrap(raw, dts.or(reference)));
        if let Some(time) = dts.or(pts) {
            stream.clock = Some(time);
            self.time = Some(time);
        }
        let shown = pts.or(stream.clock);
        match (&mut stream.parser, shown) {
            (Elementary::Audio(framer), _) => framer.unit(payload, pts, output, notes),
            (Elementary::Video(parser), Some(shown)) => {
                parser.unit(payload, shown, dts, output, notes)
            }
            (Elementary::Mpeg2(parser), Some(shown)) => {
                parser.unit(payload, shown, dts, output, notes)
            }
            (_, None) => {
                notes.warn("video frames before the stream's first time stamp are dropped")
            }
        }
        let is_video = !matches!(stream.parser, Elementary::Audio(_));
        if is_video && pts.is_none() && !output.frames.is_empty() {
            notes.warn("a video frame without a time stamp takes the time of the one before it");
        }
    }

    /// Sends on what a parser made: to the sink, or to the wait for the
    /// header.
    fn deliver(
        &mut self,
        index: usize,
        output: &mut Output,
        sink: &mut dyn MediaSink,
        notes: &mut Notes,
    ) -> Result<(), MediaError> {
        if let Some(reason) = output.failed.take() {
            notes.lose(format!(
                "{reason}; the stream (PID {}) is dropped",
                self.pid(index)
            ));
            self.drop_stream(index);
            return self.settle(sink, notes);
        }
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        if let Some(config) = output.config.take() {
            stream.config = Some(config);
        }
        for frame in &output.frames {
            let Some(data) = output.data.get(frame.start..frame.end) else {
                continue;
            };
            stream.first.get_or_insert(frame.pts);
            let unit = if frame.carried {
                stream.held_at
            } else {
                stream.unit_at
            };
            if self.started {
                if sink.done() {
                    break;
                }
                if self.told != Some(unit) {
                    self.told = Some(unit);
                    sink.unit(unit);
                }
                sink.packet(&as_packet(stream.track, frame, self.origin, data))?;
            } else {
                self.pending_bytes += data.len();
                self.pending.push(Pending {
                    stream: index,
                    frame: *frame,
                    data: data.to_vec(),
                    unit,
                });
            }
        }
        // What an audio stream's parser holds over begins in the PES
        // packet just taken, unless it held more than that before.
        let newest = match &stream.parser {
            Elementary::Audio(framer) => framer.holds_newest_only(),
            _ => true,
        };
        if newest {
            stream.held_at = stream.unit_at;
        }
        self.settle(sink, notes)
    }

    fn pid(&self, index: usize) -> u16 {
        self.streams.get(index).map_or(0, |stream| stream.pid)
    }

    /// Sends the header once every stream has its configuration, or
    /// once the wait for the ones without has grown too long.
    fn settle(&mut self, sink: &mut dyn MediaSink, notes: &mut Notes) -> Result<(), MediaError> {
        if self.started || self.program.is_none() {
            return Ok(());
        }
        if !self.streams.iter().any(Stream::alive) {
            return Err(nothing_readable(notes));
        }
        let waiting = self
            .streams
            .iter()
            .any(|stream| stream.alive() && stream.config.is_none());
        if waiting {
            let full = self.pending.len() >= MAX_PENDING_PACKETS
                || self.pending_bytes >= MAX_PENDING_BYTES;
            if !full {
                return Ok(());
            }
            self.drop_silent(notes);
        }
        self.start(sink)
    }

    /// Gives up on the streams that have shown no configuration.
    fn drop_silent(&mut self, notes: &mut Notes) {
        for index in 0..self.streams.len() {
            let silent = self
                .streams
                .get(index)
                .is_some_and(|stream| stream.alive() && stream.config.is_none());
            if !silent {
                continue;
            }
            if let Some(stream) = self.streams.get(index) {
                notes.lose(format!(
                    "{} shows no configuration (no parameter sets, or no frame header) and is dropped",
                    stream.describe()
                ));
            }
            self.drop_stream(index);
        }
    }

    /// Sends the header, then the packets that waited for it.
    fn start(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let mut header = Header::default();
        let mut origin: Option<i64> = None;
        for stream in &mut self.streams {
            let Some(config) = stream.config.as_ref().filter(|_| !stream.dropped) else {
                continue;
            };
            let kind = if config.video.is_some() {
                Kind::Video
            } else {
                Kind::Audio
            };
            let mut track =
                Track::new(u32::from(stream.pid), kind, config.codec.clone(), TIMESCALE);
            track.private = config.private.clone();
            track.language = stream.language.clone();
            track.video = config.video;
            track.audio = config.audio;
            stream.track = header.tracks.len();
            header.tracks.push(track);
            // The file starts at the earliest of the streams' first
            // times: a transport stream's own start is arbitrary.
            if let Some(first) = stream.first {
                origin = Some(origin.map_or(first, |origin| origin.min(first)));
            }
        }
        self.origin = origin.unwrap_or(0);
        self.started = true;
        sink.start(&header)?;
        self.pending_bytes = 0;
        for pending in mem::take(&mut self.pending) {
            let Some(stream) = self
                .streams
                .get(pending.stream)
                .filter(|stream| stream.alive())
            else {
                continue;
            };
            if sink.done() {
                break;
            }
            if self.told != Some(pending.unit) {
                self.told = Some(pending.unit);
                sink.unit(pending.unit);
            }
            sink.packet(&as_packet(
                stream.track,
                &pending.frame,
                self.origin,
                &pending.data,
            ))?;
        }
        Ok(())
    }

    /// The end of the input: every stream's last PES packet is whole
    /// now, and the header goes out if it has not.
    fn end(&mut self, sink: &mut dyn MediaSink, notes: &mut Notes) -> Result<(), MediaError> {
        for index in 0..self.streams.len() {
            self.finish_unit(index, sink, notes)?;
            let mut output = mem::take(&mut self.output);
            output.clear();
            if let Some(Elementary::Audio(framer)) =
                self.streams.get_mut(index).map(|stream| &mut stream.parser)
            {
                framer.flush(&mut output, notes);
            }
            let result = self.deliver(index, &mut output, sink, notes);
            self.output = output;
            result?;
        }
        if self.started {
            return Ok(());
        }
        if self.program.is_none() {
            let missing = if self.programs == 0 {
                "the transport stream has no program association table"
            } else {
                "the transport stream has no program map that names a stream"
            };
            return Err(MediaError::malformed(missing));
        }
        self.drop_silent(notes);
        if !self.streams.iter().any(Stream::alive) {
            return Err(MediaError::malformed(
                "no stream of the transport stream shows a configuration: nothing in it can be read",
            ));
        }
        self.start(sink)
    }
}

/// The refusal of a program none of whose streams can be read, with
/// the last stream's reason: the notes do not outlive an error.
fn nothing_readable(notes: &Notes) -> MediaError {
    let general = "the transport stream's program holds no stream that can be read";
    match notes.losses.last() {
        Some(reason) => MediaError::unsupported(format!("{general}: {reason}")),
        None => MediaError::unsupported(general),
    }
}

/// The hub's packet for `frame`, its times moved to start at `origin`.
fn as_packet<'a>(track: usize, frame: &Frame, origin: i64, data: &'a [u8]) -> Packet<'a> {
    Packet {
        track,
        pts: frame.pts.saturating_sub(origin),
        dts: frame.dts.map(|dts| dts.saturating_sub(origin)),
        duration: frame.duration,
        keyframe: frame.keyframe,
        discard_end: 0,
        data,
        // An access unit is put together from the payloads of many
        // transport packets, and video's is rewritten on the way.
        origin: None,
    }
}

/// Reads an MPEG transport stream into `sink`: one program's video and
/// audio streams, as packets timed in 90 kHz ticks from the earliest
/// stream's start.
pub fn read_mpegts(source: &mut Source<'_>, sink: &mut dyn MediaSink) -> Result<Notes, MediaError> {
    let mut reader = MpegTsReader::new(source);
    crate::media::stream::run(&mut reader, sink)
}

/// A transport stream being read, a transport packet a step.
pub struct MpegTsReader<'s, 'a> {
    source: Held<'s, 'a>,
    /// Made by the first step, which finds the packets' size.
    packets: Option<PacketReader>,
    demuxer: Demuxer,
    notes: Notes,
    /// The sink wanted no more: nothing held is flushed at the end.
    stopped: bool,
    /// Where the first packet starts.
    first_packet: u64,
}

impl<'s, 'a> MpegTsReader<'s, 'a> {
    pub fn new(source: &'s mut Source<'a>) -> MpegTsReader<'s, 'a> {
        MpegTsReader::over(Held::Lent(source))
    }

    /// A reader that keeps its source: one stepped as slices of the
    /// file arrive (`media::stream::slices`). The packets are read
    /// through one window that is filled whole or not at all, so a
    /// step stopped for want of bytes is taken again as it is.
    pub fn owning(source: Source<'a>) -> MpegTsReader<'s, 'a> {
        MpegTsReader::over(Held::Owned(Box::new(source)))
    }

    fn over(source: Held<'s, 'a>) -> MpegTsReader<'s, 'a> {
        MpegTsReader {
            source,
            packets: None,
            demuxer: Demuxer::new(),
            notes: Notes::default(),
            stopped: false,
            first_packet: 0,
        }
    }
}

impl Steps for MpegTsReader<'_, '_> {
    /// One transport packet, and whatever access units it completes.
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError> {
        if self.stopped {
            return Ok(false);
        }
        let packets = match &mut self.packets {
            Some(packets) => packets,
            None => {
                let opened = PacketReader::open(self.source.get())?;
                self.first_packet = opened.first();
                self.packets.insert(opened)
            }
        };
        let Some(packet) = packets.next(self.source.get(), &mut self.notes)? else {
            return Ok(false);
        };
        let at = packets.last();
        self.demuxer.packet(&packet, at, sink, &mut self.notes)?;
        if self.demuxer.started && sink.done() {
            self.stopped = true;
            return Ok(false);
        }
        Ok(true)
    }

    fn end(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        if self.packets.is_none() {
            // Nothing was read: a file that is not a transport stream
            // says so here.
            self.packets = Some(PacketReader::open(self.source.get())?);
        }
        let stopped = self.stopped || (self.demuxer.started && sink.done());
        if !stopped {
            self.demuxer.end(sink, &mut self.notes)?;
        }
        sink.finish()?;
        Ok(())
    }

    fn take_notes(&mut self) -> Notes {
        mem::take(&mut self.notes)
    }

    fn landmarks(&self) -> Option<Landmarks> {
        let packets = self.packets.as_ref().filter(|_| self.demuxer.started)?;
        Some(Landmarks {
            first_unit: self.first_packet,
            stride: packets.stride() as u64,
            ..Landmarks::default()
        })
    }

    /// Goes on from the transport packet whose sync byte is at
    /// `offset`.
    fn jump(&mut self, offset: u64) -> Result<bool, MediaError> {
        let Some(packets) = self.packets.as_mut().filter(|_| self.demuxer.started) else {
            return Ok(false);
        };
        if !self.source.get().can_seek() {
            return Ok(false);
        }
        self.source.get().seek_to(offset)?;
        packets.restart(offset);
        self.demuxer.restart();
        self.stopped = false;
        Ok(true)
    }
}
