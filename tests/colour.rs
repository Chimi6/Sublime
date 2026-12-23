//! What a file says of its colour, between containers: the code points,
//! the mastering display and the light levels go from Matroska and WebM
//! to MP4 and MOV and back, and what a container has no place for is
//! reported. The Matroska files are made here, element by element.
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::io::Cursor;

use sublime::converter::{ConvertOptions, Input};
use sublime::event::{Context, Event, Sink, amend_bytes};
use sublime::io::ebml;
use sublime::io::isobmff::index::Indexed;
use sublime::io::matroska::ids;
use sublime::media::index::TrackInfo;
use sublime::media::params::{Colour, Light, Mastering};
use sublime::media::scan::{Container, Scanned, Step};
use sublime::registry;

const DISPLAY: [f64; 10] = [
    0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.329, 1000.0, 0.005,
];

/// A VP8 key frame's first bytes: nothing here decodes it.
const FRAME: [u8; 12] = [0x10, 2, 0, 0x9D, 1, 0x2A, 64, 0, 64, 0, 0, 0];

fn wrapped(id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    ebml::element(&mut out, id, body);
    out
}

fn uint(id: u32, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    ebml::uint_element(&mut out, id, value);
    out
}

fn float(id: u32, value: f64) -> Vec<u8> {
    let mut out = Vec::new();
    ebml::float_element(&mut out, id, value);
    out
}

fn text(id: u32, value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    ebml::text_element(&mut out, id, value);
    out
}

/// A Matroska file of two VP8 frames whose track says `picture` beside
/// its size, `track` beside its codec, and whose Info says `info`.
fn matroska(picture: &[u8], track: &[u8], info: &[u8]) -> Vec<u8> {
    let size = [uint(ids::PIXEL_WIDTH, 64), uint(ids::PIXEL_HEIGHT, 64)].concat();
    let entry = [
        uint(ids::TRACK_NUMBER, 1),
        uint(ids::TRACK_UID, 1),
        uint(ids::TRACK_TYPE, 1),
        text(ids::CODEC_ID, "V_VP8"),
        wrapped(ids::VIDEO, &[&size, picture].concat()),
        track.to_vec(),
    ]
    .concat();
    let block = |time: u8| {
        wrapped(
            ids::SIMPLE_BLOCK,
            &[&[0x81, 0, time, 0x80], &FRAME[..]].concat(),
        )
    };
    let cluster = [uint(ids::TIMESTAMP, 0), block(0), block(40)].concat();
    let segment = [
        wrapped(
            ids::INFO,
            &[&uint(ids::TIMESTAMP_SCALE, 1_000_000), info].concat(),
        ),
        wrapped(ids::TRACKS, &wrapped(ids::TRACK_ENTRY, &entry)),
        wrapped(ids::CLUSTER, &cluster),
    ]
    .concat();
    [
        wrapped(ids::EBML, &text(ids::DOC_TYPE, "matroska")),
        wrapped(ids::SEGMENT, &segment),
    ]
    .concat()
}

fn colour_element(codes: [u64; 4]) -> Vec<u8> {
    let [primaries, transfer, matrix, range] = codes;
    [
        uint(ids::PRIMARIES, primaries),
        uint(ids::TRANSFER_CHARACTERISTICS, transfer),
        uint(ids::MATRIX_COEFFICIENTS, matrix),
        uint(ids::RANGE, range),
    ]
    .concat()
}

fn mastering_element(values: [f64; 10]) -> Vec<u8> {
    let fields: Vec<u8> = (ids::PRIMARY_R_X..)
        .zip(values)
        .flat_map(|(id, value)| float(id, value))
        .collect();
    wrapped(ids::MASTERING_METADATA, &fields)
}

fn high_range() -> Vec<u8> {
    let body = [
        colour_element([9, 16, 9, 2]),
        uint(ids::MAX_CLL, 1000),
        uint(ids::MAX_FALL, 400),
        mastering_element(DISPLAY),
    ]
    .concat();
    wrapped(ids::COLOUR, &body)
}

/// The video track of a Matroska or WebM file as a player sees it, and
/// when the file says it was made.
fn scanned(bytes: &[u8]) -> (TrackInfo, Option<i64>) {
    let mut scanned = Scanned::new(Container::Matroska, bytes.len() as u64);
    let feed = |scanned: &mut Scanned, offset: u64, length: u64| {
        let range = offset as usize..(offset + length) as usize;
        scanned.feed(offset, bytes[range].to_vec()).expect("feeds");
    };
    while let Step::Need(offset, length) = scanned.open().expect("a file that opens") {
        feed(&mut scanned, offset, length);
    }
    while let Step::Need(offset, length) = scanned.scan(None).expect("a file that reads") {
        feed(&mut scanned, offset, length);
    }
    (scanned.tracks[0].clone(), scanned.facts.created)
}

fn indexed(mut bytes: &[u8]) -> TrackInfo {
    let indexed = Indexed::open(&mut bytes).expect("an MP4 file");
    indexed.tracks[0].clone()
}

fn colour_of(info: &TrackInfo) -> Option<(u8, u8, u8, bool)> {
    let colour: Option<Colour> = info.video.as_ref().and_then(|video| video.colour);
    colour.map(|colour| {
        (
            colour.primaries,
            colour.transfer,
            colour.matrix,
            colour.full_range,
        )
    })
}

fn check_high_range(info: &TrackInfo, full: bool, what: &str) {
    assert_eq!(colour_of(info), Some((9, 16, 9, full)), "{what}");
    let range = info
        .video
        .as_ref()
        .and_then(|video| video.high_range.clone());
    let range = range.expect("high dynamic range");
    assert_eq!(range.kind, "pq", "{what}");
    let light = Light {
        max_cll: 1000,
        max_fall: 400,
    };
    assert_eq!(range.light, Some(light), "{what}");
    let found: Mastering = range.mastering.expect("a mastering display");
    for (wanted, found) in DISPLAY.iter().zip(found.values()) {
        assert!((wanted - found).abs() < 0.0001, "{what}: {wanted} {found}");
    }
}

#[derive(Default)]
struct Losses(Vec<String>);

impl Sink for Losses {
    fn emit(&mut self, event: &Event) {
        if let Event::LossDetected { description, .. } = event {
            self.0.push(description.clone());
        }
    }
}

/// Converts between two containers: the file, and what was lost.
fn convert(bytes: &[u8], from: &str, to: &str) -> (Vec<u8>, Vec<String>) {
    let known = registry::all_formats();
    let from = sublime::format::find_by_id(from, &known).expect("from");
    let to = sublime::format::find_by_id(to, &known).expect("to");
    let plan = registry::plan(from, to, &Default::default(), false).expect("a path");
    assert_eq!(plan.hops.len(), 1);
    let options = ConvertOptions::default();
    let mut sink = Losses::default();
    let mut context = Context::new(&mut sink, &options);
    let mut input = Cursor::new(bytes);
    let mut output = Vec::new();
    plan.hops[0]
        .converter
        .convert(Input::Rewindable(&mut input), &mut output, &mut context)
        .expect("a copy");
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    (output, sink.0)
}

#[test]
fn high_dynamic_range_goes_round_the_containers() {
    let source = matroska(&high_range(), &[], &[]);
    check_high_range(&scanned(&source).0, true, "the source");
    let (mp4, losses) = convert(&source, "mkv", "mp4");
    assert!(losses.is_empty(), "{losses:?}");
    check_high_range(&indexed(&mp4), true, "mkv to mp4");
    // The VP8 record says it too, for players that read no `colr`.
    let record = mp4.windows(4).position(|kind| kind == b"vpcC");
    let record = &mp4[record.expect("a record") + 8..];
    assert_eq!((record[2] & 1, &record[3..6]), (1, &[9, 16, 9][..]));
    for to in ["webm", "mkv"] {
        let (back, losses) = convert(&mp4, "mp4", to);
        assert!(losses.is_empty(), "{losses:?}");
        check_high_range(&scanned(&back).0, true, to);
        let (again, _) = convert(&back, to, "webm");
        check_high_range(&scanned(&again).0, true, "copied again");
    }
    // QuickTime's `colr` has no range: VP8's record has it.
    let (mov, losses) = convert(&source, "mkv", "mov");
    assert!(losses.is_empty(), "{losses:?}");
    check_high_range(&indexed(&mov), true, "mkv to mov");
    let (back, losses) = convert(&mov, "mov", "mkv");
    assert!(losses.is_empty(), "{losses:?}");
    check_high_range(&scanned(&back).0, true, "mov to mkv");
    // H.264 has none: the loss is said, and the rest is there.
    let h264 = [
        text(ids::CODEC_ID, "V_MPEG4/ISO/AVC"),
        wrapped(ids::CODEC_PRIVATE, &[1, 100, 0, 31, 0xFF, 0xE0, 0]),
    ]
    .concat();
    let source = matroska(&high_range(), &h264, &[]);
    let (mov, losses) = convert(&source, "mkv", "mov");
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(losses[0].contains("full range"), "{losses:?}");
    check_high_range(&indexed(&mov), false, "H.264 in MOV");
    let (mp4, losses) = convert(&source, "mkv", "mp4");
    assert!(losses.is_empty(), "{losses:?}");
    check_high_range(&indexed(&mp4), true, "H.264 in MP4");
}

#[test]
fn what_is_not_stated_is_not_made_up() {
    let colour = |codes| wrapped(ids::COLOUR, &colour_element(codes));
    for (picture, wanted) in [
        (Vec::new(), None),
        (wrapped(ids::COLOUR, &[]), None),
        (colour([2, 2, 2, 0]), None),
        (colour([1, 1, 1, 1]), Some((1, 1, 1, false))),
        // One field alone, and RGB, whose matrix is zero.
        (
            wrapped(ids::COLOUR, &uint(ids::MATRIX_COEFFICIENTS, 6)),
            Some((2, 2, 6, false)),
        ),
        (
            wrapped(ids::COLOUR, &uint(ids::RANGE, 2)),
            Some((2, 2, 2, true)),
        ),
        (colour([1, 13, 0, 2]), Some((1, 13, 0, true))),
    ] {
        let source = matroska(&picture, &[], &[]);
        let info = scanned(&source).0;
        assert_eq!(colour_of(&info), wanted);
        assert!(info.video.expect("a picture").high_range.is_none());
        let (mp4, _) = convert(&source, "mkv", "mp4");
        assert_eq!(colour_of(&indexed(&mp4)), wanted, "in MP4");
        let boxed = mp4.windows(4).any(|kind| kind == b"colr");
        assert_eq!(boxed, wanted.is_some());
        let (webm, _) = convert(&mp4, "mp4", "webm");
        assert_eq!(colour_of(&scanned(&webm).0), wanted, "back in WebM");
    }
}

#[test]
fn a_mastering_display_that_cannot_be_is_left_out() {
    let mut partial = [0.0; 10];
    partial[8] = 1000.0;
    for (values, kept) in [
        (DISPLAY, true),
        (partial, true),
        ([f64::NAN; 10], false),
        ([f64::INFINITY; 10], false),
        ([-1.0; 10], false),
        ([1e300; 10], false),
    ] {
        let body = [colour_element([9, 16, 9, 1]), mastering_element(values)].concat();
        let source = matroska(&wrapped(ids::COLOUR, &body), &[], &[]);
        let (mp4, _) = convert(&source, "mkv", "mp4");
        for info in [scanned(&source).0, indexed(&mp4)] {
            let range = info.video.and_then(|video| video.high_range);
            let mastering = range.expect("high dynamic range").mastering;
            assert_eq!(mastering.is_some(), kept, "{values:?}");
        }
    }
}

#[test]
fn the_container_wins_over_the_stream_and_the_stream_fills_in() {
    use sublime::media::stream;
    let own = Some(Colour {
        primaries: 9,
        transfer: 16,
        matrix: 9,
        full_range: true,
    });
    let stated = stream::Colour {
        matrix: 1,
        range: 1,
        ..stream::Colour::default()
    };
    let settled = Colour::settle(Some(stated), own).expect("a colour");
    assert_eq!(
        (settled.primaries, settled.transfer, settled.matrix),
        (9, 16, 1)
    );
    assert!(!settled.full_range);
    assert_eq!(Colour::settle(Some(stream::Colour::default()), own), own);
    assert_eq!(Colour::settle(None, None), None);
}

#[test]
fn a_projection_turns_the_picture_and_a_date_is_read() {
    let projection = |roll: f64, yaw: f64| {
        let body = [
            uint(ids::PROJECTION_TYPE, 0),
            float(ids::PROJECTION_POSE_YAW, yaw),
            float(ids::PROJECTION_POSE_ROLL, roll),
        ]
        .concat();
        wrapped(ids::PROJECTION, &body)
    };
    for (roll, yaw, wanted) in [
        (0.0, 0.0, 0),
        (-90.0, 0.0, 90),
        (90.0, 0.0, 270),
        (180.0, 0.0, 180),
        (45.0, 0.0, 0),
        (90.0, 30.0, 0),
        (f64::NAN, 0.0, 0),
    ] {
        let source = matroska(&projection(roll, yaw), &[], &[]);
        let turned = |info: TrackInfo| info.video.expect("a picture").rotation;
        assert_eq!(turned(scanned(&source).0), wanted, "{roll}");
        let (mp4, _) = convert(&source, "mkv", "mp4");
        assert_eq!(turned(indexed(&mp4)), wanted, "{roll} in MP4");
        let (_, losses) = convert(&source, "mkv", "webm");
        let said = losses.iter().any(|loss| loss.contains("rotation"));
        assert_eq!(said, wanted != 0, "{losses:?}");
    }
    // A day after 2001 began.
    let mut date = Vec::new();
    ebml::element(
        &mut date,
        ids::DATE_UTC,
        &(86_400_000_000_000i64).to_be_bytes(),
    );
    assert_eq!(
        scanned(&matroska(&[], &[], &date)).1,
        Some(978_307_200 + 86_400)
    );
    assert_eq!(scanned(&matroska(&[], &[], &[])).1, None);
}

#[test]
fn a_dolby_vision_configuration_is_reported_lost() {
    let mapping = wrapped(
        ids::BLOCK_ADDITION_MAPPING,
        &uint(
            ids::BLOCK_ADD_ID_TYPE,
            u64::from(u32::from_be_bytes(*b"dvvC")),
        ),
    );
    let (_, losses) = convert(&matroska(&[], &mapping, &[]), "mkv", "mp4");
    assert!(
        losses.iter().any(|loss| loss.contains("Dolby Vision")),
        "{losses:?}"
    );
}
