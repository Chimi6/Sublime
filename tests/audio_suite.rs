//! The audio readers and writers against files other tools wrote
//! (`scripts/gen-audio-fixtures.sh`: sox, ffmpeg, and the reference FLAC
//! encoder). Every fixture reads as the tool that made it reads it, sample
//! for sample (`expected.txt` beside each set); every fixture survives a
//! trip through every format and every FLAC effort; tags and pictures
//! cross with it; and no damaged file panics.
#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::pcm::{self, Endian, Packing};
use sublime::audio::{AudioSink, Collect, Layout, Metadata, Notes, SampleFormat, Source, TagKey};
use sublime::converter::ConvertError;
use sublime::converters::audio::{AudioFormat, read_audio};
use sublime::format::Effort;
use sublime::io::aiff::AiffWriter;
use sublime::io::flac::FlacWriter;
use sublime::io::flac::md5::Md5;
use sublime::io::wav::WavWriter;

const SETS: [(&str, AudioFormat); 3] = [
    ("wav", AudioFormat::Wav),
    ("aiff", AudioFormat::Aiff),
    ("flac", AudioFormat::Flac),
];

fn fixture_dir(set: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(set)
}

/// What `expected.txt` says of one fixture.
struct Expected {
    set: &'static str,
    kind: AudioFormat,
    name: String,
    channels: u16,
    format: SampleFormat,
    sample_rate: u32,
    frames: u64,
    md5: String,
}

impl Expected {
    fn bytes(&self) -> Vec<u8> {
        fs::read(fixture_dir(self.set).join(&self.name)).expect("fixture")
    }
}

fn expectations() -> Vec<Expected> {
    let mut all = Vec::new();
    for (set, kind) in SETS {
        let listing = fs::read_to_string(fixture_dir(set).join("expected.txt")).expect("expected");
        for line in listing.lines().filter(|line| !line.starts_with('#')) {
            let fields: Vec<&str> = line.split(' ').collect();
            let format = match fields[2] {
                "f32" => SampleFormat::Float32,
                "f64" => SampleFormat::Float64,
                bits => SampleFormat::Int(bits.parse().expect("bits")),
            };
            all.push(Expected {
                set,
                kind,
                name: fields[0].to_string(),
                channels: fields[1].parse().expect("channels"),
                format,
                sample_rate: fields[3].parse().expect("rate"),
                frames: fields[4].parse().expect("frames"),
                md5: fields[5].to_string(),
            });
        }
        let listed = all.iter().filter(|expected| expected.set == set).count();
        let files = fs::read_dir(fixture_dir(set)).expect("set").count();
        assert_eq!(listed + 1, files, "every {set} fixture is in expected.txt");
    }
    all
}

/// Reads a file held in memory, as a file (seekable) or as a stream.
fn read(kind: AudioFormat, bytes: &[u8], seekable: bool) -> Result<(Collect, Notes), ConvertError> {
    let mut collect = Collect::default();
    let notes = if seekable {
        let mut cursor = Cursor::new(bytes);
        let mut source = Source::seekable(&mut cursor);
        read_audio(kind, &mut source, &mut collect)?
    } else {
        let mut stream: &[u8] = bytes;
        let mut source = Source::stream(&mut stream);
        read_audio(kind, &mut source, &mut collect)?
    };
    Ok((collect, notes))
}

/// The samples as the fixtures' MD5s are taken: signed little-endian
/// integers in whole bytes, floats as they are.
fn sample_bytes(collect: &Collect) -> Vec<u8> {
    let mut bytes = Vec::new();
    match collect.spec.expect("a stream").format {
        SampleFormat::Int(bits) => {
            let packing = Packing {
                bytes: usize::from(bits).div_ceil(8),
                endian: Endian::Little,
                offset_binary: false,
                padding: 0,
            };
            pcm::pack(&collect.ints, packing, &mut bytes);
        }
        SampleFormat::Float32 => pcm::pack_f32(&collect.floats, Endian::Little, &mut bytes),
        SampleFormat::Float64 => pcm::pack_f64(&collect.doubles, Endian::Little, &mut bytes),
    }
    bytes
}

fn md5_hex(bytes: &[u8]) -> String {
    let mut md5 = Md5::default();
    md5.update(bytes);
    md5.finish()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Writes what was collected as a file of `kind`: staged as a WAV, then
/// read into the writer through the hub's guard and adapter, as a
/// conversion goes.
fn write(kind: AudioFormat, effort: Effort, collect: &Collect) -> (Vec<u8>, Notes) {
    let mut staged = Vec::new();
    replay(collect, &mut WavWriter::new(&mut staged));
    let mut bytes = Vec::new();
    let notes = {
        let mut wav;
        let mut aiff;
        let mut flac;
        let sink: &mut dyn AudioSink = match kind {
            AudioFormat::Wav => {
                wav = WavWriter::new(&mut bytes);
                &mut wav
            }
            AudioFormat::Aiff => {
                aiff = AiffWriter::new(&mut bytes);
                &mut aiff
            }
            AudioFormat::Flac => {
                flac = FlacWriter::new(&mut bytes, effort);
                &mut flac
            }
            _ => unreachable!("the lossless formats only"),
        };
        let mut cursor = Cursor::new(&staged);
        let mut source = Source::seekable(&mut cursor);
        read_audio(AudioFormat::Wav, &mut source, sink).expect("writes")
    };
    (bytes, notes)
}

/// Hands a collected stream to a sink again.
fn replay(collect: &Collect, sink: &mut dyn AudioSink) {
    use sublime::audio::Block;
    let spec = collect.spec.expect("a stream");
    sink.start(&spec, &collect.metadata).expect("starts");
    let block = match spec.format {
        SampleFormat::Int(_) => Block::Int(&collect.ints),
        SampleFormat::Float32 => Block::Float32(&collect.floats),
        SampleFormat::Float64 => Block::Float64(&collect.doubles),
    };
    let frame = usize::from(spec.channels);
    // In blocks of an awkward size, so every writer sees frames that
    // straddle its own.
    let step = frame * 1000;
    match block {
        Block::Int(samples) => {
            for piece in samples.chunks(step) {
                sink.block(Block::Int(piece)).expect("takes a block");
            }
        }
        Block::Float32(samples) => {
            for piece in samples.chunks(step) {
                sink.block(Block::Float32(piece)).expect("takes a block");
            }
        }
        Block::Float64(samples) => {
            for piece in samples.chunks(step) {
                sink.block(Block::Float64(piece)).expect("takes a block");
            }
        }
    }
    sink.finish().expect("finishes");
}

fn tags(metadata: &Metadata) -> Vec<(String, String)> {
    let mut tags: Vec<(String, String)> = metadata
        .tags
        .iter()
        .map(|tag| (tag.key.name().to_string(), tag.value.clone()))
        .collect();
    tags.sort();
    tags
}

#[test]
fn every_fixture_reads_as_the_tool_that_made_it_reads_it() {
    let expectations = expectations();
    assert!(expectations.len() > 50);
    for expected in &expectations {
        let bytes = expected.bytes();
        for seekable in [true, false] {
            let name = format!("{}/{} (file: {seekable})", expected.set, expected.name);
            let (collect, notes) = read(expected.kind, &bytes, seekable).expect(&name);
            let spec = collect.spec.expect("a stream");
            assert_eq!(spec.channels, expected.channels, "{name}");
            assert_eq!(spec.format, expected.format, "{name}");
            assert_eq!(spec.sample_rate, expected.sample_rate, "{name}");
            let samples = sample_bytes(&collect);
            let frames = samples.len() / spec.frame_bytes();
            assert_eq!(frames as u64, expected.frames, "{name}");
            assert_eq!(md5_hex(&samples), expected.md5, "{name}");
            assert!(collect.finished, "{name}");
            // Only tags after the samples of a stream are lost.
            let after = ["tags-after-data.wav", "tags-id3.wav", "tags-id3.aiff"];
            let late = after.contains(&expected.name.as_str()) && !seekable;
            assert_eq!(!notes.losses.is_empty(), late, "{name}: {:?}", notes.losses);
        }
    }
}

#[test]
fn every_fixture_survives_every_format_and_effort() {
    let targets = [
        (AudioFormat::Wav, Effort::Balanced),
        (AudioFormat::Aiff, Effort::Balanced),
        (AudioFormat::Flac, Effort::Fast),
        (AudioFormat::Flac, Effort::Balanced),
        (AudioFormat::Flac, Effort::Max),
    ];
    for expected in &expectations() {
        let (original, _) = read(expected.kind, &expected.bytes(), true).expect("reads");
        let spec = original.spec.expect("a stream");
        for (kind, effort) in targets {
            let name = format!("{}/{} to {effort:?}", expected.set, expected.name);
            let (written, notes) = write(kind, effort, &original);
            let (back, back_notes) = read(kind, &written, true).expect(&name);
            let back_spec = back.spec.expect("a stream");
            assert_eq!(back_spec.channels, spec.channels, "{name}");
            assert_eq!(back_spec.sample_rate, spec.sample_rate, "{name}");
            assert_eq!(back_spec.frames, Some(expected.frames), "{name}");
            assert!(back_notes.losses.is_empty(), "{name}: {back_notes:?}");
            let into_flac = matches!(kind, AudioFormat::Flac);
            if spec.format.is_float() && into_flac {
                // FLAC holds no floats: integers, and a loss that says so.
                let bits = if spec.format == SampleFormat::Float32 {
                    24
                } else {
                    32
                };
                assert_eq!(back_spec.format, SampleFormat::Int(bits), "{name}");
                assert_eq!(notes.losses.len(), 1, "{name}: {notes:?}");
                assert_eq!(
                    back.ints.len() as u64,
                    expected.frames * u64::from(spec.channels)
                );
            } else {
                assert_eq!(back_spec.format, spec.format, "{name}");
                assert_eq!(sample_bytes(&back), sample_bytes(&original), "{name}");
            }
            // Tags and pictures cross every pair.
            assert_eq!(tags(&back.metadata), tags(&original.metadata), "{name}");
            assert_eq!(back.metadata.pictures, original.metadata.pictures, "{name}");
            // AIFF has nowhere to say which speaker a channel feeds.
            let layout_lost = matches!(kind, AudioFormat::Aiff)
                && spec.layout.differs_from_implied(spec.channels);
            if layout_lost {
                assert_eq!(notes.losses.len(), 1, "{name}: {notes:?}");
            } else if !spec.format.is_float() {
                assert!(notes.losses.is_empty(), "{name}: {notes:?}");
                // A layout that says no more than the channel count may
                // come back as that count's own, or unsaid.
                let same = back_spec.layout == spec.layout;
                let unsaid = !back_spec.layout.differs_from_implied(spec.channels)
                    && !spec.layout.differs_from_implied(spec.channels);
                assert!(same || unsaid, "{name}: {:?}", back_spec.layout);
            }
        }
    }
}

fn fixture(set: &str, name: &str, kind: AudioFormat) -> (Collect, Notes) {
    let bytes = fs::read(fixture_dir(set).join(name)).expect("fixture");
    read(kind, &bytes, true).expect("reads")
}

#[test]
fn tags_are_read_from_every_scheme() {
    let (info, _) = fixture("wav", "tags-info.wav", AudioFormat::Wav);
    let metadata = &info.metadata;
    assert_eq!(metadata.first(&TagKey::Title), Some("A Title"));
    assert_eq!(metadata.first(&TagKey::Artist), Some("An Artist"));
    assert_eq!(metadata.first(&TagKey::Album), Some("An Album"));
    assert_eq!(metadata.first(&TagKey::Track), Some("3"));
    assert_eq!(metadata.first(&TagKey::Date), Some("1997-08-02"));
    assert_eq!(metadata.first(&TagKey::Genre), Some("Jazz"));
    assert_eq!(metadata.first(&TagKey::Comment), Some("A comment"));
    assert_eq!(metadata.first(&TagKey::Copyright), Some("1997 Someone"));

    let (id3, _) = fixture("wav", "tags-id3.wav", AudioFormat::Wav);
    assert_eq!(id3.metadata.first(&TagKey::Title), Some("Tïtle 東京"));
    assert_eq!(
        id3.metadata
            .first(&TagKey::Other("ALBUMARTIST".to_string())),
        Some("Various")
    );

    let (late, _) = fixture("wav", "tags-after-data.wav", AudioFormat::Wav);
    assert_eq!(tags(&late.metadata), tags(&info.metadata));

    let (bext, notes) = fixture("wav", "bext.wav", AudioFormat::Wav);
    assert!(bext.finished);
    assert!(
        notes
            .warnings
            .iter()
            .any(|warning| warning.contains("bext"))
    );

    let (text, _) = fixture("aiff", "tags-text.aiff", AudioFormat::Aiff);
    assert_eq!(text.metadata.first(&TagKey::Title), Some("A Title"));
    assert_eq!(text.metadata.first(&TagKey::Artist), Some("An Author"));
    assert_eq!(
        text.metadata.first(&TagKey::Copyright),
        Some("1997 Someone")
    );
    assert_eq!(text.metadata.first(&TagKey::Comment), Some("A comment"));

    let (aiff_id3, _) = fixture("aiff", "tags-id3.aiff", AudioFormat::Aiff);
    assert_eq!(aiff_id3.metadata.first(&TagKey::Title), Some("Tïtle 東京"));
    assert_eq!(aiff_id3.metadata.first(&TagKey::Album), Some("An Album"));
    assert_eq!(aiff_id3.metadata.first(&TagKey::Genre), Some("Jazz"));

    let (flac, notes) = fixture("flac", "tags-and-pictures.flac", AudioFormat::Flac);
    let metadata = &flac.metadata;
    let artists: Vec<&str> = metadata
        .tags
        .iter()
        .filter(|tag| tag.key == TagKey::Artist)
        .map(|tag| tag.value.as_str())
        .collect();
    assert_eq!(artists, ["First", "Second"]);
    assert_eq!(metadata.first(&TagKey::Track), Some("3/12"));
    assert_eq!(
        metadata.first(&TagKey::Other("REPLAYGAIN_TRACK_GAIN".to_string())),
        Some("-6.50 dB")
    );
    assert_eq!(metadata.pictures.len(), 2);
    assert_eq!(metadata.pictures[0].kind, 3);
    assert_eq!(metadata.pictures[0].mime, "image/png");
    assert_eq!(metadata.pictures[0].description, "front");
    assert_eq!(
        (metadata.pictures[0].width, metadata.pictures[0].height),
        (2, 2)
    );
    assert!(metadata.pictures[0].data.starts_with(b"\x89PNG"));
    assert_eq!(metadata.pictures[1].kind, 4);
    assert!(notes.losses.is_empty());

    let (prefixed, notes) = fixture("flac", "id3-before-stream.flac", AudioFormat::Flac);
    assert!(prefixed.finished);
    assert!(notes.warnings.iter().any(|warning| warning.contains("ID3")));
}

#[test]
fn speaker_layouts_are_read_and_kept() {
    let (plain, _) = fixture("wav", "extensible-5.1.wav", AudioFormat::Wav);
    assert_eq!(plain.spec.expect("a stream").layout, Layout(0x3F));
    let (side, _) = fixture("wav", "extensible-5.1-side-24.wav", AudioFormat::Wav);
    assert_eq!(side.spec.expect("a stream").layout, Layout(0x60F));
    let (masked, _) = fixture("flac", "speaker-mask.flac", AudioFormat::Flac);
    assert_eq!(masked.spec.expect("a stream").layout, Layout(0x60F));
    let (six, _) = fixture("flac", "six-channels.flac", AudioFormat::Flac);
    assert_eq!(six.spec.expect("a stream").layout, Layout(0x3F));
    // The mask crosses FLAC as the tag the reference tools use for it.
    let (written, _) = write(AudioFormat::Flac, Effort::Fast, &side);
    let text = String::from_utf8_lossy(&written);
    assert!(text.contains("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x060F"));
}

/// A stream with no length declared (a FLAC written to a pipe) reads
/// back the same from a WAV (written with its sizes unknown), an AIFF
/// (held until its length is known) and a FLAC.
#[test]
fn a_stream_of_unknown_length_is_written_with_its_length() {
    let (piped, _) = fixture("flac", "piped-unknown-length.flac", AudioFormat::Flac);
    assert_eq!(piped.spec.expect("a stream").frames, None);
    for kind in [AudioFormat::Wav, AudioFormat::Aiff, AudioFormat::Flac] {
        let mut bytes = Vec::new();
        {
            let mut wav;
            let mut aiff;
            let mut flac;
            let sink: &mut dyn AudioSink = match kind {
                AudioFormat::Wav => {
                    wav = WavWriter::new(&mut bytes);
                    &mut wav
                }
                AudioFormat::Aiff => {
                    aiff = AiffWriter::new(&mut bytes);
                    &mut aiff
                }
                AudioFormat::Flac => {
                    flac = FlacWriter::new(&mut bytes, Effort::Balanced);
                    &mut flac
                }
                _ => unreachable!("the lossless formats only"),
            };
            replay(&piped, sink);
        }
        let (back, _) = read(kind, &bytes, true).expect("reads back");
        assert_eq!(sample_bytes(&back), sample_bytes(&piped));
    }
}

/// The finished stream description a FLAC writer offers holds the MD5
/// the reference decoder's output has, and the stream's length.
#[test]
fn the_flac_writer_signs_its_streams() {
    for expected in expectations()
        .iter()
        .filter(|expected| expected.set == "wav")
    {
        if expected.format.is_float() {
            continue;
        }
        let (original, _) = read(expected.kind, &expected.bytes(), true).expect("reads");
        let mut bytes = Vec::new();
        let mut writer = FlacWriter::new(&mut bytes, Effort::Balanced);
        replay(&original, &mut writer);
        let (offset, description) = writer.amendment().expect("a finished stream");
        assert_eq!(offset, 8);
        let md5: String = description[18..]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(md5, expected.md5, "{}", expected.name);
        let total = u64::from_be_bytes(description[10..18].try_into().expect("eight bytes"));
        assert_eq!(total & 0xF_FFFF_FFFF, expected.frames, "{}", expected.name);
    }
}

/// Cut short anywhere, or with any byte changed, a file is refused or
/// read as far as it goes: never a panic, never a hang.
#[test]
fn damaged_files_are_refused_not_panicked_on() {
    let mut state = 0x2545_F491u32;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for expected in &expectations() {
        let bytes = expected.bytes();
        let mut cuts: Vec<usize> = (0..bytes.len().min(160)).collect();
        cuts.extend((0..40).map(|_| random() as usize % bytes.len()));
        for cut in cuts {
            for seekable in [true, false] {
                let _ = read(expected.kind, &bytes[..cut], seekable);
            }
        }
        for _ in 0..150 {
            let mut damaged = bytes.clone();
            // Mostly in the headers, where the structure is.
            let reach = if random() % 3 == 0 {
                bytes.len()
            } else {
                bytes.len().min(400)
            };
            for _ in 0..1 + random() % 3 {
                let at = random() as usize % reach;
                damaged[at] = random() as u8;
            }
            for seekable in [true, false] {
                let _ = read(expected.kind, &damaged, seekable);
            }
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("sublime-audio-{name}-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("scratch directory");
    directory
}

/// Through the binary: a FLAC written to a file carries its signature
/// (the description is amended once the stream is known), one written
/// to a pipe leaves it unset and says so, and both decode to the input.
#[test]
fn the_binary_signs_a_file_and_warns_for_a_pipe() {
    use std::process::Command;
    let directory = scratch("cli");
    let input = fixture_dir("wav").join("pcm16-stereo.wav");
    let expected = expectations()
        .into_iter()
        .find(|expected| expected.name == "pcm16-stereo.wav")
        .expect("listed");
    let output = directory.join("out.flac");
    let run = Command::new(env!("CARGO_BIN_EXE_sublime"))
        .arg("convert")
        .arg(&input)
        .arg(&output)
        .output()
        .expect("runs");
    let errors = String::from_utf8_lossy(&run.stderr).to_string();
    assert_eq!(run.status.code(), Some(0), "{errors}");
    let file = fs::read(&output).expect("written");
    let signature: String = file[26..42]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(signature, expected.md5);
    // The reference tool agrees, where it is installed.
    if let Ok(check) = Command::new("flac")
        .arg("-t")
        .arg("-s")
        .arg(&output)
        .status()
    {
        assert!(check.success(), "flac -t refuses our stream");
    }
    let piped = Command::new(env!("CARGO_BIN_EXE_sublime"))
        .arg("convert")
        .arg("--to")
        .arg("flac")
        .arg(&input)
        .output()
        .expect("runs");
    assert_eq!(piped.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&piped.stderr).contains("cannot be rewound"));
    assert_eq!(piped.stdout[26..42], [0u8; 16]);
    // The frames are the same bytes either way.
    assert_eq!(piped.stdout[42..], file[42..]);
    assert_eq!(piped.stdout[..12], file[..12]);
    assert_eq!(piped.stdout[18..26], file[18..26]);
    // And back to the WAV it came from, sample for sample.
    let back = directory.join("back.wav");
    let run = Command::new(env!("CARGO_BIN_EXE_sublime"))
        .arg("convert")
        .arg(&output)
        .arg(&back)
        .output()
        .expect("runs");
    assert_eq!(run.status.code(), Some(0));
    let original = fs::read(&input).expect("fixture");
    assert_eq!(fs::read(&back).expect("written"), original);
    let _ = fs::remove_dir_all(&directory);
}

/// A stream of unknown length is written as it arrives: into a WAV whose
/// output cannot be rewound with its sizes unknown (which reads back the
/// same), and into a WAV or AIFF whose output can be, with its sizes
/// amended at the end to the bytes of a stream whose length was known.
#[test]
fn a_stream_of_unknown_length_is_written_as_it_arrives() {
    fn amend(bytes: &mut [u8], amendment: Option<(u64, Vec<u8>)>) {
        let (offset, patch) = amendment.expect("an amendment");
        let offset = offset as usize;
        bytes[offset..offset + patch.len()].copy_from_slice(&patch);
    }
    for expected in expectations() {
        if expected.set == "flac" {
            continue;
        }
        let name = expected.name.clone();
        let (mut collect, _) = read(expected.kind, &expected.bytes(), true).expect("reads");
        let known = collect.spec.expect("a stream");
        let samples = sample_bytes(&collect);
        let mut whole_wav = Vec::new();
        replay(&collect, &mut WavWriter::new(&mut whole_wav));
        let mut whole_aiff = Vec::new();
        replay(&collect, &mut AiffWriter::new(&mut whole_aiff));
        collect.spec = Some(sublime::audio::Spec {
            frames: None,
            ..known
        });

        let mut unstated = Vec::new();
        let mut writer = WavWriter::new(&mut unstated);
        replay(&collect, &mut writer);
        assert!(writer.amendment().is_none(), "{name}");
        let padding = (whole_wav.len() - unstated.len()) as u64;
        assert_eq!(
            padding,
            known.frames.unwrap_or(0) * known.frame_bytes() as u64 % 2,
            "{name}"
        );
        assert_eq!(
            unstated[4..8],
            [0xFF; 4],
            "{name}: the RIFF size is unknown"
        );
        let (again, _) = read(AudioFormat::Wav, &unstated, false).expect("reads back");
        assert!(
            sample_bytes(&again) == samples,
            "{name}: the samples read back"
        );
        let mut amended = Vec::new();
        let mut writer = WavWriter::rewindable(&mut amended);
        replay(&collect, &mut writer);
        let amendment = writer.amendment();
        amend(&mut amended, amendment);
        assert!(
            amended == whole_wav,
            "{name}: the amended WAV is the whole one"
        );

        let mut held = Vec::new();
        let mut writer = AiffWriter::new(&mut held);
        replay(&collect, &mut writer);
        assert!(writer.amendment().is_none(), "{name}");
        assert!(held == whole_aiff, "{name}: the held AIFF is the whole one");
        let mut amended = Vec::new();
        let mut writer = AiffWriter::rewindable(&mut amended);
        replay(&collect, &mut writer);
        let amendment = writer.amendment();
        amend(&mut amended, amendment);
        assert!(
            amended == whole_aiff,
            "{name}: the amended AIFF is the whole one"
        );
    }
}
