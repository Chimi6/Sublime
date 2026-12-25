//! Seeks of the streaming decoder (`audio::decode`) that jump instead
//! of reading from the start: a constant-rate MP3 by arithmetic,
//! Matroska and WebM by their cues or cluster headers, MPEG-TS by its
//! times, a fragmented MP4 by its fragment index or its fragments'
//! times, an Ogg file by its pages' positions. Each reads a small part of a long file for a span 75% in,
//! and the span is the frames the whole decode gives there, bit for
//! bit.
#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use sublime::audio::decode::{self, Options, Planar, Reading, Step};
use sublime::converter::ConvertOptions;

/// `seconds` of stereo sound at 44.1 kHz encoded as `format`: a sweep
/// under noise, so that no two frames are alike.
fn encoded(
    format: &'static sublime::format::Format,
    seconds: usize,
    options: &ConvertOptions,
) -> Vec<u8> {
    use sublime::converters::audio::{Samples, encode_samples};
    use sublime::event::{CollectingSink, Context, amend_bytes};
    let frames = 44_100 * seconds;
    let mut seed = 1u32;
    let mut phase = 0f32;
    let mut samples = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        phase += 0.01 + (frame % 44_100) as f32 * 1e-6;
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let noise = (seed >> 16) as f32 / 65_536.0 - 0.5;
        samples.push((phase.sin() * 0.4 + noise * 0.1) * 32_767.0);
        samples.push(((phase * 1.5).sin() * 0.4 + noise * 0.1) * 32_767.0);
    }
    let samples: Vec<i16> = samples.iter().map(|sample| *sample as i16).collect();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, options);
    let mut output = Vec::new();
    encode_samples(
        format,
        44_100,
        2,
        &Samples::Int16(&samples),
        &mut output,
        &mut context,
    )
    .expect("encodes");
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    output
}

/// Every frame of the file.
fn whole(bytes: &[u8]) -> Vec<Vec<f32>> {
    let mut channels: Vec<Vec<f32>> = Vec::new();
    decode::decode_slice(bytes, Options::default(), &mut |chunk: &Planar, _| {
        if channels.is_empty() {
            channels = vec![Vec::new(); chunk.channels.len()];
        }
        for (all, part) in channels.iter_mut().zip(&chunk.channels) {
            all.extend_from_slice(part);
        }
    })
    .expect("decodes");
    channels
}

/// Frames `from..to` of the audio as a reading fed only what it asks
/// for gives them, and the bytes of the file it was fed.
fn span(bytes: &[u8], from: usize, to: usize, rate: f64) -> (Vec<Vec<f32>>, u64) {
    span_with(bytes, from, to, rate, 64 << 10, false)
}

/// `span`, asking for `chunk` bytes at a time, and with `reluctant`
/// every read made to wait once.
fn span_with(
    bytes: &[u8],
    from: usize,
    to: usize,
    rate: f64,
    chunk: u64,
    reluctant: bool,
) -> (Vec<Vec<f32>>, u64) {
    let options = Options {
        start: Some(from as f64 / rate),
        end: Some(to as f64 / rate),
        source_chunk: chunk,
        reluctant,
        ..Options::default()
    };
    let mut reading = Reading::new(bytes.len() as u64, options);
    let mut channels: Vec<Vec<f32>> = Vec::new();
    loop {
        match reading.advance().expect("decodes") {
            Step::Need { offset, length } => {
                let end = (offset + length).min(bytes.len() as u64) as usize;
                reading
                    .feed(offset, bytes[offset as usize..end].to_vec())
                    .expect("feed");
            }
            Step::Info | Step::Packet => {}
            Step::Chunk => {
                let (chunk, _) = reading.chunk();
                if channels.is_empty() {
                    channels = vec![Vec::new(); chunk.channels.len()];
                }
                for (all, part) in channels.iter_mut().zip(&chunk.channels) {
                    all.extend_from_slice(part);
                }
            }
            Step::Done => break,
        }
    }
    (channels, reading.read().0)
}

/// What a probe says of the file, and the bytes of it it was fed.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
fn probe(bytes: &[u8]) -> (decode::Info, u64) {
    let options = Options {
        probe: true,
        source_chunk: 64 << 10,
        ..Options::default()
    };
    let mut reading = Reading::new(bytes.len() as u64, options);
    loop {
        match reading.advance().expect("probes") {
            Step::Need { offset, length } => {
                let end = (offset + length).min(bytes.len() as u64) as usize;
                reading
                    .feed(offset, bytes[offset as usize..end].to_vec())
                    .expect("feed");
            }
            Step::Done => break,
            _ => {}
        }
    }
    let info = reading.info().expect("described").clone();
    (info, reading.read().0)
}

fn same_bits(left: &[Vec<f32>], right: &[Vec<f32>], name: &str) {
    assert_eq!(left.len(), right.len(), "{name}: channels");
    for (channel, (left, right)) in left.iter().zip(right).enumerate() {
        assert_eq!(
            left.len(),
            right.len(),
            "{name}: frames of channel {channel}"
        );
        let differ = left
            .iter()
            .zip(right)
            .position(|(left, right)| left.to_bits() != right.to_bits());
        assert_eq!(differ, None, "{name}: channel {channel} differs");
    }
}

fn cut(channels: &[Vec<f32>], from: usize, to: usize) -> Vec<Vec<f32>> {
    channels
        .iter()
        .map(|channel| channel[from.min(channel.len())..to.min(channel.len())].to_vec())
        .collect()
}

/// A span 75% into `bytes` reads at most `most` bytes of the file, and
/// is the whole decode's frames there. What is read does not grow with
/// the file: the slices a reading asks for at its start (64 KB here,
/// and the 256 KB a Matroska or MPEG-TS demuxer fills its buffer with),
/// at its jump, and for the span.
fn deep_span_is_cheap_and_exact(name: &str, bytes: &[u8], rate: f64, most: u64) {
    let all = whole(bytes);
    let frames = all[0].len();
    let from = frames * 3 / 4 + 321;
    let to = from + rate as usize / 2;
    let (decoded, read) = span(bytes, from, to, rate);
    let share = read as f64 / bytes.len() as f64;
    println!(
        "{name}: {read} of {} bytes read ({:.2}%)",
        bytes.len(),
        share * 100.0
    );
    same_bits(&decoded, &cut(&all, from, to), name);
    assert!(read <= most, "{name}: {read} of {} bytes", bytes.len());
    // Every read made to wait once, in slices of 4 KB: each stage of a
    // jump is taken again from where it was.
    let (awkward, _) = span_with(bytes, from, to, rate, 4 << 10, true);
    same_bits(&awkward, &decoded, &format!("{name}, every read waiting"));
}

/// 90 seconds of MP3 at a constant 128 kb/s, encoded once.
fn constant_mp3() -> &'static [u8] {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES.get_or_init(|| {
        let options = ConvertOptions {
            bitrate: Some(128),
            ..ConvertOptions::default()
        };
        encoded(&sublime::format::formats::MP3, 90, &options)
    })
}

#[test]
fn a_constant_rate_mp3_is_sought_by_arithmetic() {
    let bytes = constant_mp3();
    assert!(bytes.len() > 1 << 20);
    deep_span_is_cheap_and_exact("mp3 cbr", bytes, 44_100.0, 160 << 10);
    // A tag after the audio is passed over when the frames are counted.
    let mut tagged = bytes.to_vec();
    let mut tag = vec![0u8; 128];
    tag[..3].copy_from_slice(b"TAG");
    tagged.extend_from_slice(&tag);
    deep_span_is_cheap_and_exact("mp3 cbr with id3v1", &tagged, 44_100.0, 160 << 10);
    // Bytes the rule does not account for: the frames are counted.
    let mut junk = bytes.to_vec();
    junk.extend_from_slice(&[0u8; 700]);
    let length = junk.len() as u64;
    deep_span_is_cheap_and_exact("mp3 cbr with junk after", &junk, 44_100.0, length);
}

#[test]
fn a_variable_rate_mp3_is_counted_and_exact() {
    let bytes = encoded(
        &sublime::format::formats::MP3,
        30,
        &ConvertOptions::default(),
    );
    // The frames are counted from the first: most of the file is read.
    let length = bytes.len() as u64;
    deep_span_is_cheap_and_exact("mp3 vbr", &bytes, 44_100.0, length);
}

/// The containers, built here around the MP3 frames above (Matroska
/// and MPEG-TS, as no writer of ours puts MP3 in them) or written by
/// the stream copy from a FLAC file (Matroska with its cues, fragmented
/// MP4).
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
mod containers {
    use super::*;

    /// The frames of an MPEG-1 Layer III stream at 44.1 kHz, the
    /// description frame left out, four times over: six minutes.
    fn mp3_frames(bytes: &[u8]) -> Vec<&[u8]> {
        const KILOBITS: [usize; 15] = [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        let mut frames = Vec::new();
        let mut at = 0;
        while at + 4 <= bytes.len() {
            assert_eq!(bytes[at], 0xFF, "a frame at {at}");
            let kilobits = KILOBITS[usize::from(bytes[at + 2] >> 4)];
            let padding = usize::from((bytes[at + 2] >> 1) & 1);
            let length = 144_000 * kilobits / 44_100 + padding;
            let frame = &bytes[at..at + length];
            // The description frame holds `Info` after its side data.
            if frame.get(36..40) != Some(&b"Info"[..]) {
                frames.push(frame);
            }
            at += length;
        }
        frames.repeat(4)
    }

    fn element(id: u32, body: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = id
            .to_be_bytes()
            .into_iter()
            .skip_while(|byte| *byte == 0)
            .collect();
        out.push(0x01);
        out.extend_from_slice(&(body.len() as u64).to_be_bytes()[1..]);
        out.extend_from_slice(body);
        out
    }

    fn unsigned(id: u32, value: u64) -> Vec<u8> {
        element(id, &value.to_be_bytes())
    }

    /// A Matroska file of one MP3 track, a cluster every two seconds,
    /// its block times in milliseconds; with Cues named by a seek head
    /// when `cued`. With `texts` a subtitle track is there too, and the
    /// Cues are as a video's: none of the sound's, those of a third track,
    /// and one of the subtitles' at each time, whose cluster lies far on.
    fn matroska(frames: &[&[u8]], cued: bool, texts: bool) -> Vec<u8> {
        let header = element(
            0x1A45_DFA3,
            &[element(0x4282, b"matroska"), unsigned(0x4287, 4)].concat(),
        );
        let info = element(0x1549_A966, &unsigned(0x2A_D7B1, 1_000_000));
        let audio = [element(0xB5, &44_100f64.to_be_bytes()), unsigned(0x9F, 2)].concat();
        let entry = [
            unsigned(0xD7, 1),
            unsigned(0x73C5, 1),
            unsigned(0x83, 2),
            element(0x86, b"A_MPEG/L3"),
            element(0xE1, &audio),
        ]
        .concat();
        let mut entries = element(0xAE, &entry);
        if texts {
            let entry = [
                unsigned(0xD7, 2),
                unsigned(0x73C5, 2),
                unsigned(0x83, 0x11),
                element(0x86, b"S_TEXT/UTF8"),
            ];
            entries.extend(element(0xAE, &entry.concat()));
        }
        let tracks = element(0x1654_AE6B, &entries);
        // The seek head is as long either way: its position takes
        // eight bytes.
        let seek_head = |cues: u64| {
            let seek = [
                element(0x53AB, &0x1C53_BB6Bu32.to_be_bytes()),
                unsigned(0x53AC, cues),
            ];
            element(0x114D_9B74, &element(0x4DBB, &seek.concat()))
        };
        let head_length = if cued { seek_head(0).len() } else { 0 };
        let mut clusters = Vec::new();
        let mut cues = Vec::new();
        let millis = |frame: usize| (frame as u64 * 1152 * 1000 + 22_050) / 44_100;
        for (index, run) in frames.chunks(77).enumerate() {
            let first = index * 77;
            let time = millis(first);
            let position = head_length + info.len() + tracks.len() + clusters.len();
            let mut body = unsigned(0xE7, time);
            for (offset, frame) in run.iter().enumerate() {
                let relative = (millis(first + offset) - time) as i16;
                let mut block = vec![0x81];
                block.extend_from_slice(&relative.to_be_bytes());
                block.push(0x80);
                block.extend_from_slice(frame);
                body.extend(element(0xA3, &block));
            }
            clusters.extend(element(0x1F43_B675, &body));
            let mut point = |track: u64, position: u64| {
                let positions = [unsigned(0xF7, track), unsigned(0xF1, position)].concat();
                let point = [unsigned(0xB3, time), element(0xB7, &positions)].concat();
                cues.extend(element(0xBB, &point));
            };
            if texts {
                point(3, position as u64);
                point(2, position as u64 + (4 << 20));
            } else {
                point(1, position as u64);
            }
        }
        let mut segment = Vec::new();
        if cued {
            let at = head_length + info.len() + tracks.len() + clusters.len();
            segment.extend(seek_head(at as u64));
        }
        segment.extend(info);
        segment.extend(tracks);
        segment.extend(clusters);
        if cued {
            segment.extend(element(0x1C53_BB6B, &cues));
        }
        [header, element(0x1853_8067, &segment)].concat()
    }

    #[test]
    fn matroska_is_sought_by_its_cues_or_its_cluster_headers() {
        let frames = mp3_frames(constant_mp3());
        let cued = matroska(&frames, true, false);
        assert!(cued.len() > 5 << 20, "{}", cued.len());
        deep_span_is_cheap_and_exact("mp3 in matroska, cued", &cued, 44_100.0, 700 << 10);
        let texts = matroska(&frames, true, true);
        deep_span_is_cheap_and_exact("mp3 beside subtitles", &texts, 44_100.0, 700 << 10);
        let walked = matroska(&frames, false, false);
        deep_span_is_cheap_and_exact("mp3 in matroska, no cues", &walked, 44_100.0, 700 << 10);
    }

    /// Two minutes of FLAC copied into `target` by the stream copy,
    /// with `options`.
    pub fn copied(target: &str, options: &ConvertOptions) -> Vec<u8> {
        use std::io::Cursor;
        use sublime::converter::Input;
        use sublime::event::{CollectingSink, Context, amend_bytes};
        static FLAC: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let flac = FLAC.get_or_init(|| {
            encoded(
                &sublime::format::formats::FLAC,
                120,
                &ConvertOptions::default(),
            )
        });
        let known = sublime::registry::all_formats();
        let from = sublime::format::find_by_id("flac", &known).expect("flac");
        let to = sublime::format::find_by_id(target, &known).expect("target");
        let plan = sublime::registry::plan(from, to, &Default::default(), false).expect("plan");
        let mut sink = CollectingSink::new();
        let mut context = Context::new(&mut sink, options);
        let mut output = Vec::new();
        plan.hops[0]
            .converter
            .convert(
                Input::Rewindable(&mut Cursor::new(flac.clone())),
                &mut output,
                &mut context,
            )
            .expect("copies");
        let amendments = std::mem::take(&mut context.amendments);
        amend_bytes(&mut output, &amendments);
        output
    }

    #[test]
    fn flac_in_matroska_is_sought_by_its_cues() {
        let bytes = copied("mkv", &ConvertOptions::default());
        assert!(bytes.len() > 8 << 20, "{}", bytes.len());
        deep_span_is_cheap_and_exact("flac in matroska", &bytes, 44_100.0, 1200 << 10);
    }

    /// The CRC-32 of MPEG-2's tables.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for byte in bytes {
            crc ^= u32::from(*byte) << 24;
            for _ in 0..8 {
                crc = if crc & 0x8000_0000 != 0 {
                    (crc << 1) ^ 0x04C1_1DB7
                } else {
                    crc << 1
                };
            }
        }
        crc
    }

    /// One transport packet of `pid`, what its payload does not fill
    /// stuffed in an adaptation field before it.
    fn transport(pid: u16, start: bool, counter: u8, payload: &[u8]) -> Vec<u8> {
        let flags = if start { 0x40 } else { 0 };
        let mut packet = vec![0x47, (pid >> 8) as u8 | flags, pid as u8];
        let room = 184 - payload.len();
        if room == 0 {
            packet.push(0x10 | (counter & 15));
        } else {
            packet.push(0x30 | (counter & 15));
            packet.push((room - 1) as u8);
            if room > 1 {
                packet.push(0);
                packet.extend(std::iter::repeat_n(0xFF, room - 2));
            }
        }
        packet.extend_from_slice(payload);
        packet
    }

    /// A section of a program table with its checksum, as a payload.
    fn section(table: u8, body: &[u8]) -> Vec<u8> {
        let length = body.len() + 5 + 4;
        let mut section = vec![
            table,
            0xB0 | (length >> 8) as u8,
            length as u8,
            0,
            1,
            0xC1,
            0,
            0,
        ];
        section.extend_from_slice(body);
        let crc = crc32(&section);
        section.extend_from_slice(&crc.to_be_bytes());
        let mut payload = vec![0];
        payload.extend(section);
        payload
    }

    /// An MPEG transport stream of one MP3 stream on PID 0x100, four
    /// frames a PES packet, its first time 1.4 s.
    fn transport_stream(frames: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(transport(0, true, 0, &section(0, &[0, 1, 0xF0, 0])));
        let map = [0xE1, 0x00, 0xF0, 0x00, 0x03, 0xE1, 0x00, 0xF0, 0x00];
        out.extend(transport(0x1000, true, 0, &section(2, &map)));
        let mut counter = 0u8;
        for (index, run) in frames.chunks(4).enumerate() {
            let samples = (index * 4 * 1152) as u64;
            let pts = 126_000 + (samples * 90_000 + 22_050) / 44_100;
            let mut pes = vec![0, 0, 1, 0xC0, 0, 0, 0x80, 0x80, 5];
            pes.push(0x21 | ((pts >> 29) & 0x0E) as u8);
            pes.push((pts >> 22) as u8);
            pes.push(0x01 | ((pts >> 14) & 0xFE) as u8);
            pes.push((pts >> 7) as u8);
            pes.push(0x01 | ((pts << 1) & 0xFE) as u8);
            for frame in run {
                pes.extend_from_slice(frame);
            }
            let length = pes.len() - 6;
            pes[4..6].copy_from_slice(&(length as u16).to_be_bytes());
            for (piece, payload) in pes.chunks(184).enumerate() {
                out.extend(transport(0x100, piece == 0, counter, payload));
                counter = counter.wrapping_add(1);
            }
        }
        out
    }

    #[test]
    fn mpeg_ts_is_bisected_by_its_times_and_probed_from_its_ends() {
        let frames = mp3_frames(constant_mp3());
        let bytes = transport_stream(&frames);
        let (info, read) = probe(&bytes);
        let seconds = (frames.len() * 1152) as f64 / 44_100.0;
        println!("mpeg-ts probe: {:?} in {read} bytes", info.duration);
        let duration = info.duration.expect("a duration");
        assert!((duration - seconds).abs() < 0.001, "{duration} {seconds}");
        assert!(!info.estimated);
        assert!(read <= 400 << 10, "{read}");
        assert!(bytes.len() > 5 << 20, "{}", bytes.len());
        deep_span_is_cheap_and_exact("mp3 in mpeg-ts", &bytes, 44_100.0, 800 << 10);
    }

    /// Where each `moof` of a fragmented file starts and the decode
    /// time its first track fragment states, and that track's number.
    fn fragments(bytes: &[u8]) -> (u32, Vec<(u64, u64)>) {
        let be32 = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four"));
        let mut found = Vec::new();
        let mut track = 0;
        let mut at = 0;
        while at + 8 <= bytes.len() {
            let size = be32(at) as usize;
            if &bytes[at + 4..at + 8] == b"moof" {
                let moof = &bytes[at..at + size];
                let tfhd = moof
                    .windows(4)
                    .position(|kind| kind == b"tfhd")
                    .expect("tfhd");
                track = u32::from_be_bytes(moof[tfhd + 8..tfhd + 12].try_into().expect("id"));
                let tfdt = moof
                    .windows(4)
                    .position(|kind| kind == b"tfdt")
                    .expect("tfdt");
                let time = if moof[tfdt + 4] == 1 {
                    u64::from_be_bytes(moof[tfdt + 8..tfdt + 16].try_into().expect("time"))
                } else {
                    u64::from(u32::from_be_bytes(
                        moof[tfdt + 8..tfdt + 12].try_into().expect("time"),
                    ))
                };
                found.push((time, at as u64));
            }
            at += size.max(8);
        }
        (track, found)
    }

    /// `bytes` with a random access index of its fragments at its end.
    fn indexed(bytes: &[u8]) -> Vec<u8> {
        let (track, entries) = fragments(bytes);
        let mut tfra = vec![1, 0, 0, 0];
        tfra.extend_from_slice(&track.to_be_bytes());
        tfra.extend_from_slice(&0u32.to_be_bytes());
        tfra.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for (time, offset) in &entries {
            tfra.extend_from_slice(&time.to_be_bytes());
            tfra.extend_from_slice(&offset.to_be_bytes());
            tfra.extend_from_slice(&[1, 1, 1]);
        }
        let boxed = |kind: &[u8], body: &[u8]| {
            let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(kind);
            out.extend_from_slice(body);
            out
        };
        let tfra = boxed(b"tfra", &tfra);
        let size = (8 + tfra.len() + 16) as u32;
        let mut mfro = vec![0, 0, 0, 0];
        mfro.extend_from_slice(&size.to_be_bytes());
        let mfra = boxed(b"mfra", &[tfra, boxed(b"mfro", &mfro)].concat());
        [bytes, &mfra].concat()
    }

    #[test]
    fn a_fragmented_mp4_is_read_a_fragment_at_a_time() {
        let mut options = ConvertOptions::default();
        options.copy.layout = Some(sublime::media::options::Layout::Fragmented);
        let bytes = copied("mp4", &options);
        let (_, entries) = fragments(&bytes);
        assert!(entries.len() >= 50, "{} fragments", entries.len());
        // The description reads moov, the first fragment and the last.
        let (info, read) = probe(&bytes);
        assert_eq!(info.frames, Some(44_100 * 120));
        assert!(read <= 400 << 10, "{read}");
        deep_span_is_cheap_and_exact("flac in fragmented mp4", &bytes, 44_100.0, 1200 << 10);
        let bytes = indexed(&bytes);
        deep_span_is_cheap_and_exact("flac in fragmented mp4, mfra", &bytes, 44_100.0, 1200 << 10);
    }

    /// HE-AAC in a fragmented MP4: the first packet settles the setup
    /// (band replication at twice the core's rate), each packet is 2,048
    /// frames on the decode line, and the length and a seek's landing
    /// count them so.
    #[test]
    fn fragmented_he_aac_counts_packets_of_2048_frames() {
        use std::io::Cursor;
        use sublime::converter::Input;
        use sublime::event::{CollectingSink, Context, amend_bytes};
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/aac/he-64-48-stereo.m4a"
        );
        let source = std::fs::read(path).expect("fixture");
        let mut options = ConvertOptions::default();
        options.copy.layout = Some(sublime::media::options::Layout::Fragmented);
        let known = sublime::registry::all_formats();
        let m4a = sublime::format::find_by_id("m4a", &known).expect("m4a");
        let plan = sublime::registry::plan(m4a, m4a, &Default::default(), true).expect("plan");
        let mut sink = CollectingSink::new();
        let mut context = Context::new(&mut sink, &options);
        let mut bytes = Vec::new();
        plan.hops[0]
            .converter
            .convert(
                Input::Rewindable(&mut Cursor::new(source.clone())),
                &mut bytes,
                &mut context,
            )
            .expect("copies");
        let amendments = std::mem::take(&mut context.amendments);
        amend_bytes(&mut bytes, &amendments);
        drop(context);
        let (_, entries) = fragments(&bytes);
        // The fixture is a second long: one fragment, read as fragments are.
        assert!(!entries.is_empty(), "{} fragments", entries.len());
        let all = whole(&bytes);
        let unfragmented = whole(&source);
        assert_eq!(all[0].len(), unfragmented[0].len());
        let (info, _) = probe(&bytes);
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.frames, Some(all[0].len() as u64));
        let (from, to) = (all[0].len() * 3 / 5, all[0].len() * 4 / 5);
        let (part, _) = span(&bytes, from, to, 48_000.0);
        let there = cut(&all, from, to);
        assert_eq!(part[0].len(), there[0].len());
        // Band replication's noise and the transform's settle within the
        // warm-up: not bit for bit, but not a packet away.
        let energy: f32 = there[0].iter().map(|sample| sample * sample).sum();
        let error: f32 = part[0]
            .iter()
            .zip(&there[0])
            .map(|(left, right)| (left - right) * (left - right))
            .sum();
        assert!(error <= energy * 0.02, "{error} of {energy}");
    }

    /// ffmpeg's fragmented AAC gives the first packet the encoder's
    /// priming as a duration of its own (3,675 ticks, not 1,024): the
    /// fragments after it are placed, and the file's length counted, by
    /// packets of 1,024 frames, as the whole index counts them.
    #[test]
    fn fragmented_aac_is_placed_by_its_packets_not_its_first_duration() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/mp4/h264-aac-fragmented.mp4"
        );
        let bytes = std::fs::read(path).expect("fixture");
        let all = whole(&bytes);
        let (info, _) = probe(&bytes);
        assert_eq!(info.frames, Some(all[0].len() as u64));
        // A span in the second fragment (from packet 9 on) is the whole
        // decode's frames there: not bit for bit, as the noise of the
        // bands perceptual noise substitution fills is another draw
        // after a seek, but not a packet away either.
        let (from, to) = (15_000, 20_000);
        let (part, _) = span(&bytes, from, to, f64::from(info.sample_rate));
        let there = cut(&all, from, to);
        assert_eq!(part[0].len(), there[0].len());
        let worst = part[0]
            .iter()
            .zip(&there[0])
            .map(|(left, right)| (left - right).abs())
            .fold(0f32, f32::max);
        assert!(worst < 1e-3, "{worst}");
    }
}

/// Ogg: Vorbis, Opus and FLAC sought by the positions of their pages.
/// The streams are the fixtures' packets over and over, no round
/// starting at the packet the one before did, paged here.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
mod ogg {
    use super::*;
    use sublime::io::ogg::codecs::{VorbisModes, opus_samples};
    use sublime::io::ogg::page::{self, PageWriter};
    use sublime::media::stream::xiph::split_headers;
    use sublime::media::stream::{Codec, Collect};

    /// The most of any file here a span may read: what is asked for at
    /// the start and where the jump lands (256 KB each), the last page's
    /// 64 KB, and the bisection's probes.
    const MOST: u64 = 1200 << 10;

    /// A stream's headers, and its audio packets each with the position
    /// it ends at.
    #[derive(Clone)]
    struct Coded {
        headers: Vec<Vec<u8>>,
        packets: Vec<(Vec<u8>, u64)>,
        rate: f64,
    }

    /// The fixture `name`'s stream made `bytes` long.
    fn lengthened(name: &str, bytes: usize) -> Coded {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let file = std::fs::read(path).expect("fixture");
        let mut collect = Collect::default();
        let mut cursor = std::io::Cursor::new(file);
        let mut source = sublime::audio::Source::seekable(&mut cursor);
        sublime::io::ogg::read_ogg(&mut source, &mut collect).expect("reads");
        let track = &collect.header.tracks[0];
        let vorbis = track.codec == Codec::Vorbis;
        let headers: Vec<Vec<u8>> = if vorbis {
            let headers = split_headers(&track.private).expect("laced");
            headers.iter().map(|header| header.to_vec()).collect()
        } else {
            vec![track.private.clone(), b"OpusTags\0\0\0\0\0\0\0\0".to_vec()]
        };
        let mut modes =
            vorbis.then(|| VorbisModes::parse(&headers[0], &headers[2]).expect("modes"));
        let rate = track.audio.expect("audio").sample_rate;
        let mut packets = Vec::new();
        let (mut held, mut position, mut round) = (0, 0u64, 0usize);
        while held < bytes {
            for packet in collect.packets.iter().skip(round % 11) {
                position += u64::from(match &mut modes {
                    Some(modes) => modes.samples(&packet.data),
                    None => opus_samples(&packet.data),
                });
                held += packet.data.len();
                packets.push((packet.data.clone(), position));
            }
            round += 1;
        }
        Coded {
            headers,
            packets,
            rate,
        }
    }

    fn vorbis() -> &'static Coded {
        static CODED: std::sync::OnceLock<Coded> = std::sync::OnceLock::new();
        CODED.get_or_init(|| lengthened("vorbis/stereo-48k-q9.ogg", 4 << 20))
    }

    fn opus() -> &'static Coded {
        static CODED: std::sync::OnceLock<Coded> = std::sync::OnceLock::new();
        CODED.get_or_init(|| lengthened("opus/celt-stereo.opus", 4 << 20))
    }

    impl Coded {
        /// The stream's pages: `each` packets to a page, or with none as
        /// many as fit, packets running on from page to page.
        fn pages(&self, serial: u32, each: Option<usize>) -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            let mut writer = PageWriter::new(serial);
            for (index, header) in self.headers.iter().enumerate() {
                writer.packet(&mut out, header, 0).expect("pages");
                if index == 0 || index + 1 == self.headers.len() {
                    writer.flush(&mut out, false).expect("pages");
                }
            }
            for (index, (packet, granule)) in self.packets.iter().enumerate() {
                writer.packet(&mut out, packet, *granule).expect("pages");
                let last = index + 1 == self.packets.len();
                if last || each.is_some_and(|each| (index + 1) % each == 0) {
                    writer.flush(&mut out, last).expect("pages");
                }
            }
            split(&out)
        }

        fn file(&self, each: Option<usize>) -> Vec<u8> {
            self.pages(7, each).concat()
        }
    }

    fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut pages = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let header = page::parse_header(&bytes[at..]).expect("a page");
            let table = &bytes[at + 27..at + 27 + header.segments];
            let body: usize = table.iter().map(|size| usize::from(*size)).sum();
            let end = at + 27 + header.segments + body;
            pages.push(bytes[at..end].to_vec());
            at = end;
        }
        pages
    }

    fn position(page: &[u8]) -> u64 {
        u64::from_le_bytes(page[6..14].try_into().expect("eight"))
    }

    fn set_position(page: &mut [u8], position: u64) {
        page[6..14].copy_from_slice(&position.to_le_bytes());
        let checksum = page::page_crc(page);
        page[22..26].copy_from_slice(&checksum.to_le_bytes());
    }

    /// The span 75% in is the whole decode's, whatever is read for it.
    fn deep_span_is_exact(name: &str, bytes: &[u8], rate: f64) {
        deep_span_is_cheap_and_exact(name, bytes, rate, 3 * bytes.len() as u64 + MOST);
    }

    /// Spans at each of `places`, in thousandths of the whole.
    fn spans_are_exact(name: &str, bytes: &[u8], rate: f64, places: &[usize]) {
        let all = whole(bytes);
        for place in places {
            let from = all[0].len() * place / 1000;
            let to = (from + 5_000).min(all[0].len());
            let (part, read) = span(bytes, from, to, rate);
            println!("{name} at {place}: {read} of {}", bytes.len());
            same_bits(&part, &cut(&all, from, to), &format!("{name} at {place}"));
        }
    }

    #[test]
    fn vorbis_is_sought_by_its_pages_and_exact() {
        let coded = vorbis();
        // Blocks of both sizes: a packet's length hangs on the one before.
        let lengths: std::collections::BTreeSet<u64> = coded
            .packets
            .windows(2)
            .map(|pair| pair[1].1 - pair[0].1)
            .collect();
        assert!(lengths.len() >= 3, "{lengths:?}");
        for each in [Some(1), Some(16), None] {
            let bytes = coded.file(each);
            let name = format!("vorbis in ogg, {each:?} a page");
            deep_span_is_cheap_and_exact(&name, &bytes, coded.rate, MOST);
        }
        let places = [0, 1, 20, 100, 333, 500, 612, 900, 985, 999];
        spans_are_exact("vorbis", &coded.file(Some(16)), coded.rate, &places);
    }

    /// Opus is run in on the 64 packets before the span, as a seek that
    /// reads from the start does: the whole decode bit for bit here.
    #[test]
    fn opus_is_sought_by_its_pages() {
        let coded = opus();
        for each in [Some(1), Some(50), None] {
            let bytes = coded.file(each);
            let all = whole(&bytes);
            for place in [30, 400, 750, 990] {
                let from = all[0].len() * place / 1000;
                let to = (from + 24_000).min(all[0].len());
                let (part, read) = span(&bytes, from, to, coded.rate);
                // Its warm-up is a second and a half more.
                let most = MOST + (400 << 10);
                assert!(read <= most, "{read} of {}", bytes.len());
                let (awkward, _) = span_with(&bytes, from, to, coded.rate, 4 << 10, true);
                same_bits(&part, &awkward, "opus, every read waiting");
                let there = cut(&all, from, to);
                same_bits(&part, &there, "opus in ogg");
            }
        }
    }

    #[test]
    fn flac_in_ogg_is_sought_by_its_pages() {
        let bytes = super::containers::copied("ogg", &ConvertOptions::default());
        assert!(bytes.len() > 8 << 20, "{}", bytes.len());
        deep_span_is_cheap_and_exact("flac in ogg", &bytes, 44_100.0, MOST);
        spans_are_exact("flac in ogg", &bytes, 44_100.0, &[10, 480, 999]);
    }

    /// A healthy file's jump is noted, and is neither a warning nor, on
    /// the command line, a loss.
    #[test]
    fn a_jump_is_noted_and_warns_of_nothing() {
        let coded = vorbis();
        let bytes = coded.file(Some(16));
        let options = Options {
            start: Some(60.0),
            end: Some(61.0),
            source_chunk: 64 << 10,
            ..Options::default()
        };
        let mut reading = Reading::new(bytes.len() as u64, options);
        loop {
            match reading.advance().expect("decodes") {
                Step::Need { offset, length } => {
                    let end = (offset + length).min(bytes.len() as u64) as usize;
                    reading
                        .feed(offset, bytes[offset as usize..end].to_vec())
                        .expect("feed");
                }
                Step::Done => break,
                _ => {}
            }
        }
        assert_eq!(reading.warnings(), &[] as &[String]);
        let codes: Vec<_> = reading
            .remarks()
            .iter()
            .map(|remark| decode::warning_code(remark))
            .collect();
        assert_eq!(codes, ["ogg-start-by-position"]);
    }

    /// A chain: a span in its first link is jumped to, and one in the
    /// next is reached from the first link's end.
    #[test]
    fn a_chain_is_sought_in_its_first_link_and_read_on_from_there() {
        let coded = vorbis();
        let mut bytes = coded.file(Some(16));
        let second = lengthened("vorbis/stereo-48k-q9.ogg", 1 << 20);
        bytes.extend(second.pages(8, Some(9)).concat());
        let all = whole(&bytes);
        let from = all[0].len() / 2;
        let (part, read) = span(&bytes, from, from + 9_000, coded.rate);
        same_bits(&part, &cut(&all, from, from + 9_000), "a first link");
        assert!(read <= MOST, "{read}");
        // The first link is 4 MB: passed over but for its last pages.
        let from = all[0].len() - 30_000;
        let (part, read) = span(&bytes, from, from + 9_000, coded.rate);
        same_bits(&part, &cut(&all, from, from + 9_000), "a second link");
        assert!(read <= (1 << 20) + MOST, "{read}");
        spans_are_exact(
            "a chain",
            &bytes,
            coded.rate,
            &[780, 790, 799, 801, 805, 810],
        );
    }

    /// `pages` as a stream numbered `serial`.
    fn renumbered(pages: &[Vec<u8>], serial: u32) -> Vec<u8> {
        let mut pages = pages.to_vec();
        for page in &mut pages {
            page[14..18].copy_from_slice(&serial.to_le_bytes());
            let checksum = page::page_crc(page);
            page[22..26].copy_from_slice(&checksum.to_le_bytes());
        }
        pages.concat()
    }

    /// Links that share a serial number, as files of one writer put end
    /// to end may: the second's positions are not taken for the first's,
    /// whichever is the longer, however little there is of the shorter.
    #[test]
    fn links_of_one_serial_number_are_told_apart() {
        let places = [100, 600, 950];
        let joined = |name: &str, long: &[u8], short: &[u8], rate: f64| {
            let name = format!("{name}, {} and {}", long.len(), short.len());
            let first = [short, long].concat();
            spans_are_exact(&format!("{name}, short first"), &first, rate, &places);
            let last = [long, short].concat();
            spans_are_exact(&format!("{name}, long first"), &last, rate, &places);
        };
        for (name, coded, fixture) in [
            ("vorbis", vorbis(), "vorbis/stereo-48k-q9.ogg"),
            ("opus", opus(), "opus/celt-stereo.opus"),
        ] {
            let long = coded.file(Some(16));
            // Pages of the same size, of a third and of all they hold.
            for (bytes, each) in [
                (20 << 10, Some(16)),
                (150 << 10, Some(5)),
                (400 << 10, None),
                (1 << 20, Some(5)),
            ] {
                let short = lengthened(fixture, bytes);
                joined(name, &long, &short.file(each), coded.rate);
            }
        }
        let flac = super::containers::copied("ogg", &ConvertOptions::default());
        let long = renumbered(&split(&flac), 7);
        for seconds in [1, 5, 30] {
            let mut options = ConvertOptions::default();
            options.copy.end = Some(seconds * 1_000_000);
            let short = super::containers::copied("ogg", &options);
            joined("flac", &long, &renumbered(&split(&short), 7), 44_100.0);
        }
    }

    /// The files our writer makes carry serial numbers of their own, and
    /// the same input gives the same file.
    #[test]
    fn written_streams_are_numbered_by_what_they_hold() {
        let serial = |bytes: &[u8]| page::parse_header(bytes).expect("a page").serial;
        let options = |start: u64| {
            let mut options = ConvertOptions::default();
            options.copy.start = Some(start * 1_000_000);
            options
        };
        let first = super::containers::copied("ogg", &options(10));
        let again = super::containers::copied("ogg", &options(10));
        let other = super::containers::copied("ogg", &options(20));
        assert!(first == again);
        assert_ne!(serial(&first), serial(&other));
    }

    /// A page lost where the way to the landing is looked at is seen,
    /// and one lost between is said to be possible.
    #[test]
    fn a_page_lost_before_the_landing_is_seen_or_said() {
        for coded in [vorbis(), opus()] {
            let pages = coded.pages(7, Some(16));
            let count = pages.len();
            let target = count * 3 / 4;
            let mut seen = 0;
            let near = [3, 5, 12];
            let far = (1..5).map(|part| target * part / 5);
            let late = [target - 9, target - 2, target + 1];
            for lost in near.into_iter().chain(far).chain(late) {
                let mut fewer = pages.clone();
                fewer.remove(lost);
                let bytes = fewer.concat();
                let all = whole(&bytes);
                let from = position(&pages[target]) as usize;
                let (part, notes) = noted(&bytes, from, from + 9_000, coded.rate);
                let exact = part == cut(&all, from, from + 9_000);
                let said = notes
                    .iter()
                    .any(|note| note.contains("without reading all"));
                assert!(exact || said, "page {lost} of {count}");
                if near.contains(&lost) {
                    assert!(exact, "page {lost} of {count}");
                }
                seen += usize::from(exact);
            }
            println!("{seen} of 10 lost pages gave the whole decode's span");
        }
    }

    /// `span`, and what the reading says.
    fn noted(bytes: &[u8], from: usize, to: usize, rate: f64) -> (Vec<Vec<f32>>, Vec<String>) {
        let mut channels: Vec<Vec<f32>> = Vec::new();
        let options = Options {
            start: Some(from as f64 / rate),
            end: Some(to as f64 / rate),
            ..Options::default()
        };
        let info = decode::decode_slice(bytes, options, &mut |chunk: &Planar, _| {
            channels.resize(chunk.channels.len(), Vec::new());
            for (all, part) in channels.iter_mut().zip(&chunk.channels) {
                all.extend_from_slice(part);
            }
        })
        .expect("decodes");
        (channels, [info.warnings, info.remarks].concat())
    }

    #[test]
    fn a_stream_cut_at_its_start_or_end_is_sought_exactly() {
        let coded = vorbis();
        let pages = coded.pages(7, Some(16));
        // The first data page is the third.
        let mut late = pages.clone();
        late.drain(2..90);
        let late = late.concat();
        deep_span_is_cheap_and_exact("a late start", &late, coded.rate, MOST);
        let mut short = pages.concat();
        short.truncate(short.len() - 100_003);
        deep_span_is_cheap_and_exact("a cut end", &short, coded.rate, MOST);
        // Every position 100 less: the start is cut by as many frames.
        let mut early = pages.clone();
        for page in &mut early[2..] {
            let at = position(page) - 100;
            set_position(page, at);
        }
        deep_span_is_cheap_and_exact("a start cut", &early.concat(), coded.rate, MOST);
        // The last page ends inside its last packet.
        let mut trimmed = pages;
        let last = trimmed.last_mut().expect("pages");
        let at = position(last) - 77;
        set_position(last, at);
        let bytes = trimmed.concat();
        spans_are_exact("an end trimmed", &bytes, coded.rate, &[750, 995, 999]);
    }

    #[test]
    fn positions_missing_or_wrong_are_not_trusted() {
        let coded = vorbis();
        let pages = coded.pages(7, Some(16));
        let changed = |change: &dyn Fn(usize, u64) -> u64| {
            let mut pages = pages.clone();
            let count = pages.len();
            for (index, page) in pages.iter_mut().enumerate().take(count - 1).skip(2) {
                let at = change(index, position(page));
                set_position(page, at);
            }
            pages.concat()
        };
        let cases: [(&str, Vec<u8>); 7] = [
            ("missing", changed(&|_, _| page::NO_GRANULE)),
            (
                "missing on every other page",
                changed(&|index, at| if index % 2 == 0 { at } else { page::NO_GRANULE }),
            ),
            ("all zero", changed(&|_, _| 0)),
            ("huge", changed(&|_, at| at | 1 << 63)),
            ("half", changed(&|_, at| at / 2)),
            (
                "off by a frame here and there",
                changed(&|index, at| at + (index % 2) as u64),
            ),
            ("backwards", changed(&|_, at| 9_000_000 - at)),
        ];
        for (name, bytes) in cases {
            deep_span_is_exact(name, &bytes, coded.rate);
        }
    }

    /// Pages lost or damaged where the jump lands and after it.
    #[test]
    fn damage_where_a_jump_lands_is_met_as_a_whole_decode_meets_it() {
        let coded = vorbis();
        let pages = coded.pages(7, Some(16));
        let count = pages.len();
        // The frame 75% in lies near the page 75% in: every page from a
        // second before it on is lost in turn.
        for lost in (count * 3 / 4 - 12..count * 3 / 4 + 4).step_by(3) {
            let mut fewer = pages.clone();
            fewer.remove(lost);
            let bytes = fewer.concat();
            let all = whole(&bytes);
            let from = position(&pages[count * 3 / 4]) as usize;
            let (part, _) = span(&bytes, from, from + 9_000, coded.rate);
            // A page lost before the pages landed on is not seen; the
            // positions go on counting it.
            let gap = (position(&pages[lost]) - position(&pages[lost - 1])) as usize;
            let there = cut(&all, from, from + 9_000);
            let later = cut(&all, from - gap, from - gap + 9_000);
            assert!(part == there || part == later, "page {lost} of {count}");
        }
    }

    /// Two sounds and a picture stream that takes most of the file, page
    /// by page: each sound is sought by its own pages.
    #[test]
    fn streams_multiplexed_are_sought_by_their_own_pages() {
        let small = lengthened("vorbis/stereo-48k-q9.ogg", 1 << 20);
        let first = small.pages(7, Some(16));
        let second = lengthened("vorbis/stereo-44k-q5.ogg", 1 << 20).pages(9, None);
        let mut theora = [0u8; 42];
        theora[..10].copy_from_slice(b"\x80theora\x03\x02\x01");
        theora[25] = 25;
        theora[29] = 1;
        let mut pictures = Vec::new();
        let mut writer = PageWriter::new(11);
        for header in [&theora[..], b"\x81theora", b"\x82theora"] {
            writer.packet(&mut pictures, header, 0).expect("pages");
            writer.flush(&mut pictures, false).expect("pages");
        }
        for frame in 0..60u64 {
            let picture = vec![frame as u8 & 0x3F; 60_000];
            writer
                .packet(&mut pictures, &picture, frame)
                .expect("pages");
            writer.flush(&mut pictures, frame == 59).expect("pages");
        }
        let pictures = split(&pictures);
        let mut bytes = Vec::new();
        for stream in [&first, &second, &pictures] {
            bytes.extend_from_slice(&stream[0]);
        }
        for stream in [&first, &second] {
            bytes.extend_from_slice(&stream[1]);
        }
        bytes.extend(pictures[1..3].concat());
        let rest = [&first[2..], &second[2..], &pictures[3..]];
        for step in 0..1000 {
            for stream in rest {
                let from = stream.len() * step / 1000;
                let to = stream.len() * (step + 1) / 1000;
                bytes.extend(stream[from..to].concat());
            }
        }
        deep_span_is_cheap_and_exact("vorbis beside theora", &bytes, 48_000.0, 2 * MOST);
        let options = |start: Option<f64>, end: Option<f64>| Options {
            start,
            end,
            track: Some(2),
            ..Options::default()
        };
        let decoded = |options: Options| {
            let mut channels: Vec<Vec<f32>> = vec![Vec::new(); 2];
            decode::decode_slice(&bytes, options, &mut |chunk: &Planar, _| {
                for (all, part) in channels.iter_mut().zip(&chunk.channels) {
                    all.extend_from_slice(part);
                }
            })
            .expect("decodes");
            channels
        };
        let all = decoded(options(None, None));
        let from = all[0].len() * 3 / 4;
        let seconds = |frame: usize| Some(frame as f64 / 44_100.0);
        let part = decoded(options(seconds(from), seconds(from + 9_000)));
        same_bits(&part, &cut(&all, from, from + 9_000), "the second sound");
    }

    /// Files damaged at random, and files that are one lie over and
    /// over: every seek ends, having read each byte a few times at most.
    #[test]
    fn hostile_files_end_and_are_not_read_without_bound() {
        let coded = lengthened("vorbis/stereo-48k-q9.ogg", 1 << 20);
        let sound = coded.file(Some(16));
        let mut seed = 9u32;
        let mut random = move |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % below
        };
        let mut files = Vec::new();
        for round in 0..12 {
            let mut bytes = sound.clone();
            for _ in 0..1 << round {
                let at = 6_000 + random(bytes.len() - 6_000);
                bytes[at] = random(256) as u8;
            }
            files.push(bytes);
        }
        let head = coded.pages(7, Some(16))[..8].concat();
        // Page headers whose pages overlap, none with a true checksum.
        let mut lie = b"OggS\0\0".to_vec();
        lie.extend_from_slice(&90_000u64.to_le_bytes());
        lie.extend_from_slice(&7u32.to_le_bytes());
        lie.extend_from_slice(&[9, 0, 0, 0, 1, 2, 3, 4, 255]);
        files.push([head.clone(), lie.repeat(60_000)].concat());
        files.push([head.clone(), b"OggS".repeat(400_000)].concat());
        files.push([head, vec![0; 3 << 20]].concat());
        for (index, bytes) in files.iter().enumerate() {
            let options = Options {
                start: Some(7.0),
                end: Some(7.1),
                source_chunk: 64 << 10,
                ..Options::default()
            };
            let mut reading = Reading::new(bytes.len() as u64, options);
            let mut steps = 0u64;
            while let Ok(step) = reading.advance() {
                steps += 1;
                assert!(steps < 100_000, "file {index} does not end");
                match step {
                    Step::Need { offset, length } => {
                        let end = (offset + length).min(bytes.len() as u64) as usize;
                        reading
                            .feed(offset, bytes[offset as usize..end].to_vec())
                            .expect("feed");
                    }
                    Step::Done => break,
                    _ => {}
                }
            }
            let read = reading.read().0;
            assert!(
                read <= 3 * bytes.len() as u64 + MOST,
                "file {index}: {read} of {}",
                bytes.len()
            );
        }
    }
}
