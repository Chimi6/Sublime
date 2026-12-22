//! The demultiplexer against transport streams built here, a packet at
//! a time: the tables, the PES packets and the damage are all stated in
//! the test that reads them.

use std::collections::HashMap;
use std::io::{self, Cursor};

use super::avc::tests::{PPS, SPS_320X240};
use super::frames::tests::adts;
use super::packets::PACKET_BYTES;
use super::packets::tests::packet;
use super::pes::tests::pes;
use super::psi::tests::section;
use super::read_mpegts;
use crate::audio::Source;
use crate::media::stream::{Codec, Collect, Header, Kind, MediaError, MediaSink, Notes, Packet};

const MAP_PID: u16 = 0x1000;
const VIDEO_PID: u16 = 0x100;
const AUDIO_PID: u16 = 0x101;

const TYPE_H264: u8 = 0x1B;
const TYPE_AAC: u8 = 0x0F;

const DELIMITER: [u8; 2] = [0x09, 0xF0];
const KEY_SLICE: [u8; 5] = [0x65, 0x88, 0x84, 0x21, 0xA0];
const SLICE: [u8; 4] = [0x41, 0x9A, 0x24, 0x6C];

/// Writes a transport stream.
#[derive(Default)]
struct Mux {
    bytes: Vec<u8>,
    counters: HashMap<u16, u8>,
}

impl Mux {
    /// One PES packet, or a pointer field and a section, cut into as
    /// many transport packets as it takes.
    fn unit(&mut self, pid: u16, data: &[u8]) {
        for (index, piece) in data.chunks(184).enumerate() {
            let counter = self.counters.entry(pid).or_insert(0);
            self.bytes
                .extend_from_slice(&packet(pid, index == 0, *counter, piece));
            *counter = (*counter + 1) & 0x0F;
        }
    }

    fn table(&mut self, pid: u16, table: &[u8]) {
        self.unit(pid, &[&[0][..], table].concat());
    }

    /// An association table of `programs` (number, map PID).
    fn association(&mut self, programs: &[(u16, u16)]) {
        let mut body = Vec::new();
        for (program, pid) in programs {
            body.extend_from_slice(&program.to_be_bytes());
            body.extend_from_slice(&(0xE000 | pid).to_be_bytes());
        }
        self.table(0, &section(0, 1, &body));
    }

    /// The tables of one program, number 1, whose map is on `MAP_PID`.
    fn tables(&mut self, streams: &[(u8, u16, &[u8])]) {
        self.association(&[(1, MAP_PID)]);
        self.table(MAP_PID, &map(1, streams));
    }

    fn video(&mut self, pts: u64, dts: Option<u64>, units: &[&[u8]]) {
        let mut payload = Vec::new();
        for unit in units {
            payload.extend_from_slice(&[0, 0, 0, 1]);
            payload.extend_from_slice(unit);
        }
        self.unit(VIDEO_PID, &pes(0xE0, Some(pts), dts, &payload, true));
    }

    fn audio(&mut self, pts: u64, frames: &[u8]) {
        self.unit(AUDIO_PID, &pes(0xC0, Some(pts), None, frames, false));
    }

    /// Takes out the transport packet at `index`.
    fn lose(&mut self, index: usize) {
        let start = index * PACKET_BYTES;
        self.bytes.drain(start..start + PACKET_BYTES);
    }
}

/// A program map section for `program` with `streams` (type, PID,
/// descriptors), its clock on the first stream's PID.
fn map(program: u16, streams: &[(u8, u16, &[u8])]) -> Vec<u8> {
    let clock_pid = streams.first().map_or(0x1FFF, |stream| stream.1);
    let mut body = (0xE000 | clock_pid).to_be_bytes().to_vec();
    body.extend_from_slice(&[0xF0, 0]);
    for (stream_type, pid, descriptors) in streams {
        body.push(*stream_type);
        body.extend_from_slice(&(0xE000 | pid).to_be_bytes());
        body.extend_from_slice(&(0xF000 | descriptors.len() as u16).to_be_bytes());
        body.extend_from_slice(descriptors);
    }
    section(2, program, &body)
}

fn demux(bytes: &[u8]) -> (Result<Notes, MediaError>, Collect) {
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    let mut sink = Collect::default();
    let result = read_mpegts(&mut source, &mut sink);
    (result, sink)
}

/// The times of `track`'s packets.
fn times(sink: &Collect, track: usize) -> Vec<i64> {
    let of_track = sink.packets.iter().filter(|packet| packet.track == track);
    of_track.map(|packet| packet.pts).collect()
}

#[test]
fn a_program_of_video_and_sound_is_read() {
    let english = [0x0A, 4, b'e', b'n', b'g', 0];
    let frame = adts(3, &[7; 40]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_H264, VIDEO_PID, &[]), (TYPE_AAC, AUDIO_PID, &english)]);
    let first = [&DELIMITER[..], &SPS_320X240, &PPS, &KEY_SLICE];
    mux.video(900_000 + 3600, Some(900_000), &first);
    mux.audio(900_000, &frame.repeat(2));
    mux.video(900_000 + 7200, None, &[&DELIMITER, &SLICE]);
    mux.audio(900_000 + 3840, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes, Notes::default());
    assert!(sink.finished);
    assert_eq!(sink.header.duration, None);
    let tracks = &sink.header.tracks;
    assert_eq!(tracks.len(), 2);
    assert_eq!(
        (tracks[0].kind, &tracks[0].codec),
        (Kind::Video, &Codec::H264)
    );
    assert_eq!((tracks[0].id, tracks[0].timescale), (0x100, 90_000));
    let picture = tracks[0].video.unwrap();
    assert_eq!((picture.width, picture.height), (320, 240));
    assert_eq!(tracks[0].private[..4], [1, 0x64, 0x00, 0x0D]);
    assert_eq!(
        (tracks[1].kind, &tracks[1].codec),
        (Kind::Audio, &Codec::Aac)
    );
    assert_eq!(tracks[1].language, "eng");
    assert_eq!(tracks[1].private, [0x11, 0x90]);
    let sound = tracks[1].audio.unwrap();
    assert_eq!((sound.sample_rate, sound.channels), (48_000.0, 2));
    // Times start at the earliest stream's first: the sound's.
    assert_eq!(times(&sink, 0), [3600, 7200]);
    assert_eq!(times(&sink, 1), [0, 1920, 3840, 5760]);
    let key = &sink.packets[2];
    assert_eq!((key.track, key.dts, key.keyframe), (0, Some(0), true));
    let mut expected = Vec::new();
    for unit in [&SPS_320X240[..], &PPS, &KEY_SLICE] {
        expected.extend_from_slice(&(unit.len() as u32).to_be_bytes());
        expected.extend_from_slice(unit);
    }
    assert_eq!(key.data, expected);
    // The last access unit ends with the file.
    let last = sink
        .packets
        .iter()
        .rfind(|packet| packet.track == 0)
        .unwrap();
    assert_eq!((last.pts, last.dts, last.keyframe), (7200, None, false));
    assert_eq!(last.data, [&[0, 0, 0, 4][..], &SLICE].concat());
    assert_eq!(sink.packets[0].data, frame[7..]);
    assert_eq!(sink.packets[0].duration, Some(1920));
}

#[test]
fn a_stream_read_once_gives_the_same_as_a_file() {
    let frame = adts(4, &[3; 30]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    for index in 0..20 {
        mux.audio(index * 6269, &frame.repeat(3));
    }
    let (_, from_file) = demux(&mux.bytes);
    let mut bytes = mux.bytes.as_slice();
    let mut source = Source::stream(&mut bytes);
    let mut from_stream = Collect::default();
    read_mpegts(&mut source, &mut from_stream).unwrap();
    assert_eq!(from_file.packets.len(), 60);
    assert_eq!(from_file.packets, from_stream.packets);
    assert_eq!(from_file.header, from_stream.header);
}

#[test]
fn lost_packets_drop_the_frames_they_were_part_of() {
    let frame = adts(3, &[5; 100]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    // Each PES packet of five frames takes three transport packets,
    // after the two of the tables.
    for index in 0..4 {
        mux.audio(index * 9600, &frame.repeat(5));
    }
    mux.lose(2 + 3 + 1);
    mux.lose(2 + 3 + 1 + 3);
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.warnings.len(), 1);
    assert!(notes.warnings[0].contains("PID 257"));
    let kept: Vec<i64> = (0..5).map(|frame| frame * 1920).collect();
    let after: Vec<i64> = (0..5).map(|frame| 28_800 + frame * 1920).collect();
    assert_eq!(times(&sink, 0), [kept, after].concat());
}

#[test]
fn a_packet_sent_twice_is_taken_once() {
    let frame = adts(3, &[5; 100]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    mux.audio(0, &frame.repeat(5));
    // The middle packet of the PES packet's three, again after itself.
    let repeated = mux.bytes[3 * PACKET_BYTES..4 * PACKET_BYTES].to_vec();
    let position = 4 * PACKET_BYTES;
    mux.bytes.splice(position..position, repeated);
    let (result, sink) = demux(&mux.bytes);
    assert_eq!(result.unwrap(), Notes::default());
    assert_eq!(sink.packets.len(), 5);
}

#[test]
fn times_keep_counting_past_the_33_bit_wrap() {
    let frame = adts(3, &[1; 20]);
    let wrap = 1u64 << 33;
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    for index in 0..6u64 {
        mux.audio((wrap - 3 * 1920 + index * 1920) % wrap, &frame);
    }
    let (result, sink) = demux(&mux.bytes);
    assert_eq!(result.unwrap(), Notes::default());
    assert_eq!(times(&sink, 0), [0, 1920, 3840, 5760, 7680, 9600]);
}

#[test]
fn the_first_program_whose_map_arrives_is_read_and_named() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.association(&[(5, MAP_PID), (6, 0x1100)]);
    mux.table(0x1100, &map(6, &[(TYPE_AAC, AUDIO_PID, &[])]));
    mux.table(MAP_PID, &map(5, &[(TYPE_AAC, 0x200, &[])]));
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.warnings.len(), 1);
    assert!(notes.warnings[0].contains("2 programs; program 6 is read"));
    assert_eq!(sink.header.tracks.len(), 1);
    assert_eq!(sink.packets.len(), 2);
}

#[test]
fn a_section_failing_its_checksum_is_ignored() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.association(&[(1, MAP_PID)]);
    let mut damaged = map(1, &[(TYPE_AAC, 0x300, &[])]);
    damaged[9] ^= 0x10;
    mux.table(MAP_PID, &damaged);
    mux.table(MAP_PID, &map(1, &[(TYPE_AAC, AUDIO_PID, &[])]));
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.warnings.len(), 1);
    assert!(notes.warnings[0].contains("checksum"));
    assert_eq!(sink.header.tracks[0].id, u32::from(AUDIO_PID));
}

#[test]
fn a_map_that_names_no_stream_is_waited_past() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.association(&[(1, MAP_PID)]);
    mux.table(MAP_PID, &map(1, &[]));
    mux.table(MAP_PID, &map(1, &[(TYPE_AAC, AUDIO_PID, &[])]));
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    assert_eq!(result.unwrap(), Notes::default());
    assert_eq!(sink.packets.len(), 2);
}

#[test]
fn a_stream_dropped_for_its_configuration_gathers_no_more() {
    // Two sequence parameter sets that are cut short: one loss, not two.
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_H264, VIDEO_PID, &[]), (TYPE_AAC, AUDIO_PID, &[])]);
    for index in 0..3 {
        mux.video(index * 3600, None, &[&[0x67, 66], &PPS, &KEY_SLICE]);
    }
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.losses.len(), 1);
    assert!(notes.losses[0].contains("cut short"));
    assert_eq!(sink.header.tracks.len(), 1);
}

#[test]
fn a_later_map_that_differs_is_reported_and_not_followed() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    mux.audio(0, &frame.repeat(2));
    mux.table(MAP_PID, &map(1, &[(TYPE_AAC, AUDIO_PID, &[])]));
    mux.table(MAP_PID, &map(1, &[(TYPE_AAC, 0x300, &[])]));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.warnings.len(), 1);
    assert!(notes.warnings[0].contains("changes mid-stream"));
    assert_eq!(sink.header.tracks.len(), 1);
}

#[test]
fn streams_that_are_not_read_are_named_as_lost() {
    let frame = adts(3, &[1; 20]);
    let subtitles = [0x59, 8, b'e', b'n', b'g', 0x10, 0, 1, 0, 1];
    let mut mux = Mux::default();
    mux.tables(&[
        (TYPE_AAC, AUDIO_PID, &[]),
        (0x06, 0x102, &subtitles),
        (0x82, 0x103, &[]),
        (0x42, 0x104, &[]),
    ]);
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.losses.len(), 3);
    assert!(notes.losses[0].contains("DVB subtitle stream (type 0x06, PID 258)"));
    assert!(notes.losses[1].contains("DTS stream (type 0x82"));
    assert!(notes.losses[2].contains("unknown stream (type 0x42"));
    assert_eq!(sink.header.tracks.len(), 1);
    // A program of nothing else is refused.
    let mut barren = Mux::default();
    barren.tables(&[(0x82, 0x103, &[])]);
    let (result, _) = demux(&barren.bytes);
    assert!(matches!(result, Err(MediaError::Unsupported(_))));
}

#[test]
fn a_private_stream_with_an_ac3_descriptor_is_read_as_ac3() {
    // 48 kHz, 64 kb/s (128 words), stereo.
    let mut frame = vec![0x0B, 0x77, 0, 0, 0x08, 0x40, 0x40, 0];
    frame.resize(256, 0x55);
    let mut mux = Mux::default();
    mux.tables(&[(0x06, AUDIO_PID, &[0x6A, 1, 0])]);
    mux.audio(1000, &frame.repeat(3));
    let (result, sink) = demux(&mux.bytes);
    assert_eq!(result.unwrap(), Notes::default());
    assert_eq!(sink.header.tracks[0].codec, Codec::Ac3);
    assert_eq!(times(&sink, 0), [0, 2880, 5760]);
    assert_eq!(sink.packets[0].data, frame);
    assert_eq!(sink.packets[0].duration, Some(2880));
}

#[test]
fn a_stream_that_never_shows_its_configuration_is_dropped() {
    let frame = adts(3, &[1; 8]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_H264, VIDEO_PID, &[]), (TYPE_AAC, AUDIO_PID, &[])]);
    let frames: u64 = 4096 + 64;
    for index in 0..frames / 8 {
        mux.video(index * 15_360, None, &[&DELIMITER, &SLICE]);
        mux.audio(index * 15_360, &frame.repeat(8));
    }
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.losses.len(), 1);
    assert!(notes.losses[0].contains("the H.264 stream (PID 256) shows no configuration"));
    assert_eq!(sink.header.tracks.len(), 1);
    assert_eq!(sink.header.tracks[0].codec, Codec::Aac);
    assert_eq!(sink.packets.len(), frames as usize);
    let expected: Vec<i64> = (0..frames as i64).map(|frame| frame * 1920).collect();
    assert_eq!(times(&sink, 0), expected);
}

#[test]
fn a_stream_without_configuration_at_the_end_is_dropped_or_refused() {
    let frame = adts(3, &[1; 8]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_H264, VIDEO_PID, &[]), (TYPE_AAC, AUDIO_PID, &[])]);
    mux.video(0, None, &[&DELIMITER, &SLICE]);
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    assert_eq!(result.unwrap().losses.len(), 1);
    assert_eq!(sink.packets.len(), 2);
    let mut silent = Mux::default();
    silent.tables(&[(TYPE_H264, VIDEO_PID, &[])]);
    silent.video(0, None, &[&DELIMITER, &SLICE]);
    let (result, _) = demux(&silent.bytes);
    assert!(matches!(result, Err(MediaError::Malformed(_))));
}

#[test]
fn a_map_that_names_a_table_pid_as_a_stream_is_not_followed() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.tables(&[
        (TYPE_AAC, MAP_PID, &[]),
        (TYPE_AAC, 0, &[]),
        (TYPE_AAC, AUDIO_PID, &[]),
        (TYPE_AAC, AUDIO_PID, &[]),
        (TYPE_AAC, 0x1FFF, &[]),
    ]);
    mux.audio(0, &frame.repeat(2));
    mux.table(MAP_PID, &map(1, &[(TYPE_AAC, MAP_PID, &[])]));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert_eq!(notes.warnings.len(), 5);
    assert_eq!(sink.header.tracks.len(), 1);
    assert_eq!(sink.packets.len(), 2);
}

#[test]
fn a_pes_packet_that_lies_about_its_length_is_cut_or_ended() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    // One that claims 60 000 bytes and has 54: the next one's start
    // ends it.
    let mut long = pes(0xC0, Some(0), None, &frame.repeat(2), false);
    long[4..6].copy_from_slice(&60_000u16.to_be_bytes());
    mux.unit(AUDIO_PID, &long);
    // One that claims less than it has: the rest is not its own.
    let mut short = pes(0xC0, Some(3840), None, &frame.repeat(3), false);
    short[4..6].copy_from_slice(&(8 + 2 * 27u16).to_be_bytes());
    mux.unit(AUDIO_PID, &short);
    mux.audio(7680, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    result.unwrap();
    assert_eq!(times(&sink, 0), [0, 1920, 3840, 5760, 7680, 9600]);
}

#[test]
fn a_scrambled_stream_is_dropped() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_H264, VIDEO_PID, &[]), (TYPE_AAC, AUDIO_PID, &[])]);
    mux.video(0, None, &[&SPS_320X240, &PPS, &KEY_SLICE]);
    let scrambled = mux.bytes.len() - PACKET_BYTES + 3;
    mux.bytes[scrambled] |= 0x80;
    mux.audio(0, &frame.repeat(2));
    let (result, sink) = demux(&mux.bytes);
    let notes = result.unwrap();
    assert!(notes.losses[0].contains("the H.264 stream (PID 256) is scrambled"));
    assert_eq!(sink.header.tracks.len(), 1);
    assert_eq!(sink.packets.len(), 2);
}

#[test]
fn a_jump_of_the_program_clock_is_reported() {
    let frame = adts(3, &[1; 20]);
    let clock = |base: u64| {
        let mut bytes = packet(AUDIO_PID, false, 0, &[]);
        bytes[3] = 0x20;
        bytes[5] = 0x10;
        let field = [
            (base >> 25) as u8,
            (base >> 17) as u8,
            (base >> 9) as u8,
            (base >> 1) as u8,
            (base << 7) as u8,
            0,
        ];
        bytes[6..12].copy_from_slice(&field);
        bytes
    };
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    mux.bytes.extend_from_slice(&clock(1000));
    mux.audio(1000, &frame.repeat(2));
    mux.bytes.extend_from_slice(&clock(4600));
    let steady = demux(&mux.bytes).0.unwrap();
    assert_eq!(steady, Notes::default());
    mux.bytes.extend_from_slice(&clock(90_000 * 500));
    let jumped = demux(&mux.bytes).0.unwrap();
    assert_eq!(jumped.warnings.len(), 1);
    assert!(jumped.warnings[0].contains("program clock jumps"));
}

/// A sink that wants no more after some packets.
struct Sated {
    wanted: usize,
    packets: usize,
    finished: bool,
}

impl MediaSink for Sated {
    fn start(&mut self, _header: &Header) -> io::Result<()> {
        Ok(())
    }

    fn packet(&mut self, _packet: &Packet<'_>) -> io::Result<()> {
        self.packets += 1;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.finished = true;
        Ok(())
    }

    fn done(&self) -> bool {
        self.packets >= self.wanted
    }
}

#[test]
fn a_sink_that_is_done_stops_the_reading() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_AAC, AUDIO_PID, &[])]);
    for index in 0..500 {
        mux.audio(index * 9600, &frame.repeat(5));
    }
    let mut cursor = Cursor::new(&mux.bytes);
    let mut source = Source::seekable(&mut cursor);
    let mut sink = Sated {
        wanted: 7,
        packets: 0,
        finished: false,
    };
    read_mpegts(&mut source, &mut sink).unwrap();
    assert_eq!(sink.packets, 7);
    assert!(sink.finished);
    assert!(source.position() < mux.bytes.len() as u64);
}

#[test]
fn a_stream_without_tables_is_refused() {
    let frame = adts(3, &[1; 20]);
    let mut mux = Mux::default();
    mux.audio(0, &frame.repeat(2));
    mux.audio(3840, &frame.repeat(2));
    let (result, _) = demux(&mux.bytes);
    assert!(matches!(result, Err(MediaError::Malformed(_))));
    let mut mapless = Mux::default();
    mapless.association(&[(1, MAP_PID)]);
    mapless.audio(0, &frame.repeat(2));
    let (result, _) = demux(&mapless.bytes);
    assert!(matches!(result, Err(MediaError::Malformed(_))));
}

/// A sink that keeps each packet with the unit it was said to begin
/// in.
#[derive(Default)]
struct Placed {
    unit: u64,
    /// The unit, the track, the time and the bytes of each packet.
    packets: Vec<(u64, usize, i64, Vec<u8>)>,
    /// Stop after this many packets.
    most: Option<usize>,
}

impl MediaSink for Placed {
    fn start(&mut self, _header: &Header) -> io::Result<()> {
        Ok(())
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        self.packets
            .push((self.unit, packet.track, packet.pts, packet.data.to_vec()));
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn done(&self) -> bool {
        self.most.is_some_and(|most| self.packets.len() >= most)
    }

    fn unit(&mut self, offset: u64) {
        self.unit = offset;
    }
}

#[test]
fn a_packet_is_read_again_from_the_unit_it_is_said_to_begin_in() {
    use crate::media::stream::Steps;
    // Audio frames cut across PES packets (the third PES packet holds
    // no frame's start at all), and pictures between them.
    let frames: Vec<Vec<u8>> = (0..9u8)
        .map(|number| adts(3, &vec![number + 1; 30 + usize::from(number) * 7]))
        .collect();
    let stream = frames.concat();
    let cuts = [0, 50, 135, 185, 290, stream.len()];
    let mut mux = Mux::default();
    mux.tables(&[(TYPE_H264, VIDEO_PID, &[]), (TYPE_AAC, AUDIO_PID, &[])]);
    for (number, pair) in cuts.windows(2).enumerate() {
        let time = 900_000 + number as u64 * 3600;
        let units: &[&[u8]] = if number == 0 {
            &[&DELIMITER, &SPS_320X240, &PPS, &KEY_SLICE]
        } else {
            &[&DELIMITER, &SLICE]
        };
        mux.video(time, None, units);
        mux.audio(time, &stream[pair[0]..pair[1]]);
    }
    let read = |jump: Option<u64>, most: Option<usize>| {
        let mut cursor = Cursor::new(&mux.bytes[..]);
        let mut source = Source::seekable(&mut cursor);
        let mut reader = super::MpegTsReader::new(&mut source);
        let mut sink = Placed::default();
        if let Some(offset) = jump {
            // To the header first, as a reader that has it goes on.
            while reader.landmarks().is_none() {
                assert!(reader.step(&mut sink).unwrap());
            }
            sink.packets.clear();
            assert!(reader.jump(offset).unwrap());
        }
        sink.most = most;
        while !sink.done() && reader.step(&mut sink).unwrap() {}
        if !sink.done() {
            reader.end(&mut sink).unwrap();
        }
        sink.packets
    };
    let all = read(None, None);
    let sound: Vec<_> = all.iter().filter(|packet| packet.1 == 1).collect();
    assert_eq!(sound.len(), frames.len());
    for (frame, packet) in frames.iter().zip(&sound) {
        assert_eq!(packet.3, frame[7..], "a frame without its header");
    }
    // Every packet's unit is the start of a transport packet, and
    // reading on from it gives the track's packets from that one on.
    for (at, (unit, track, pts, data)) in all.iter().enumerate() {
        assert_eq!(unit % PACKET_BYTES as u64, 0);
        let before = all[..at]
            .iter()
            .filter(|other| other.0 == *unit && other.1 == *track)
            .count();
        let again = read(Some(*unit), None);
        let own: Vec<_> = again.iter().filter(|other| other.1 == *track).collect();
        let found = own.get(before).expect("the packet, read again");
        assert_eq!((found.2, &found.3), (*pts, data), "packet {at}");
    }
    // The frames cut across two PES packets begin in the earlier one.
    let units: Vec<u64> = sound.iter().map(|packet| packet.0).collect();
    let distinct = units.windows(2).filter(|pair| pair[0] != pair[1]).count();
    assert_eq!(distinct, 3, "{units:?}");
    assert!(units.windows(2).all(|pair| pair[0] <= pair[1]));
}
