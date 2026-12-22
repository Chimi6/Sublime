//! MP4 stream copies against the Rust crates at hand. `mp4` reads and
//! writes MP4: its reader into its writer, a sample at a time, is the
//! crate's own copy example, and what `mp4-copy` runs (H.264 and AAC
//! tracks; the index is written last, the tracks one after another).
//! `mp4parse` is Firefox's parser and reads the index only
//! (`mp4parse-index`); `mp4-index` is the `mp4` crate's header read and
//! `ours-index` our demuxer's, for the same job. The reference tools
//! (ffmpeg, MP4Box) are run by the pair's script.

use std::fs::File;
use std::io::{BufReader, BufWriter};

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("mp4-copy", [input, output]) => mp4_copy(input, output),
        ("mp4-index", [input]) => mp4_index(input),
        ("mp4parse-index", [input]) => mp4parse_index(input),
        ("ours-index", [input]) => ours_index(input),
        _ => Err(
            "mp4-remux modes: mp4-copy <in> <out>, mp4-index <in>, mp4parse-index <in>, ours-index <in>".to_string(),
        ),
    }
}

fn said<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

fn open(input: &str) -> Result<mp4::Mp4Reader<BufReader<File>>, String> {
    let file = File::open(input).map_err(said)?;
    let size = file.metadata().map_err(said)?.len();
    mp4::Mp4Reader::read_header(BufReader::new(file), size).map_err(said)
}

fn mp4_copy(input: &str, output: &str) -> Result<(), String> {
    let mut reader = open(input)?;
    let config = mp4::Mp4Config {
        major_brand: *reader.major_brand(),
        minor_version: reader.minor_version(),
        compatible_brands: reader.compatible_brands().to_vec(),
        timescale: reader.timescale(),
    };
    let sink = BufWriter::new(File::create(output).map_err(said)?);
    let mut writer = mp4::Mp4Writer::write_start(sink, &config).map_err(said)?;
    let mut ids: Vec<u32> = reader.tracks().keys().copied().collect();
    ids.sort_unstable();
    for id in &ids {
        let track = &reader.tracks()[id];
        let media = match track.media_type().map_err(said)? {
            mp4::MediaType::H264 => mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
                width: track.width(),
                height: track.height(),
                seq_param_set: track.sequence_parameter_set().map_err(said)?.to_vec(),
                pic_param_set: track.picture_parameter_set().map_err(said)?.to_vec(),
            }),
            mp4::MediaType::AAC => mp4::MediaConfig::AacConfig(mp4::AacConfig {
                bitrate: track.bitrate(),
                profile: track.audio_profile().map_err(said)?,
                freq_index: track.sample_freq_index().map_err(said)?,
                chan_conf: track.channel_config().map_err(said)?,
            }),
            other => return Err(format!("the mp4 crate's copy does not take {other}")),
        };
        let config = mp4::TrackConfig {
            track_type: track.track_type().map_err(said)?,
            timescale: track.timescale(),
            language: track.language().to_string(),
            media_conf: media,
        };
        writer.add_track(&config).map_err(said)?;
    }
    for id in ids {
        let count = reader.sample_count(id).map_err(said)?;
        for number in 1..=count {
            let sample = reader.read_sample(id, number).map_err(said)?;
            let Some(sample) = sample else {
                return Err(format!("track {id} has no sample {number}"));
            };
            writer.write_sample(id, &sample).map_err(said)?;
        }
    }
    writer.write_end().map_err(said)
}

fn mp4_index(input: &str) -> Result<(), String> {
    let reader = open(input)?;
    let mut samples = 0u64;
    for id in reader.tracks().keys() {
        samples += u64::from(reader.sample_count(*id).map_err(said)?);
    }
    std::hint::black_box(samples);
    Ok(())
}

fn mp4parse_index(input: &str) -> Result<(), String> {
    let mut file = File::open(input).map_err(said)?;
    let context = mp4parse::read_mp4(&mut file).map_err(|error| format!("{error:?}"))?;
    std::hint::black_box(context.tracks.len());
    Ok(())
}

fn ours_index(input: &str) -> Result<(), String> {
    let mut file = File::open(input).map_err(said)?;
    let mut source = sublime::media::FileSource::new(&mut file).ok_or("not a file")?;
    let movie = sublime::io::isobmff::demux::read(&mut source).map_err(said)?;
    let samples: usize = movie.tracks.iter().map(|table| table.samples.len()).sum();
    std::hint::black_box(samples);
    Ok(())
}
