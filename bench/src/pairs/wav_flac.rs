//! WAV <-> FLAC against the Rust crates people use for it: `flacenc`
//! (encode, its default configuration), `claxon` and `symphonia`
//! (decode), with `hound` on the WAV side. The reference tools (`flac`,
//! `ffmpeg`) are run by the pair's script.

use std::fs::File;
use std::io::BufWriter;

use crate::common::run_ours;
use sublime::converters::audio as audio_pairs;

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("ours-wav-flac", [input, output]) => run_ours(pair("wav", "flac")?, input, output),
        ("ours-flac-wav", [input, output]) => run_ours(pair("flac", "wav")?, input, output),
        ("flacenc", [input, output]) => flacenc_encode(input, output),
        ("claxon", [input, output]) => claxon_decode(input, output),
        ("symphonia", [input, output]) => symphonia_to_wav(input, output),
        _ => Err("wav-flac modes: ours-wav-flac, ours-flac-wav, flacenc, claxon, symphonia <in> <out>".to_string()),
    }
}

pub fn pair(from: &str, to: &str) -> Result<&'static audio_pairs::AudioPair, String> {
    audio_pairs::pairs()
        .iter()
        .find(|pair| pair.from.id == from && pair.to.id == to)
        .ok_or_else(|| format!("no audio pair {from} -> {to}"))
}

fn text<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

fn flacenc_encode(input: &str, output: &str) -> Result<(), String> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let mut reader = hound::WavReader::open(input).map_err(text)?;
    let spec = reader.spec();
    let samples: Vec<i32> = reader
        .samples::<i32>()
        .collect::<Result<_, _>>()
        .map_err(text)?;
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, error)| format!("{error:?}"))?;
    let source = flacenc::source::MemSource::from_samples(
        &samples,
        usize::from(spec.channels),
        usize::from(spec.bits_per_sample),
        spec.sample_rate as usize,
    );
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|error| format!("{error:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|error| format!("{error:?}"))?;
    std::fs::write(output, sink.as_slice()).map_err(text)
}

fn wav_writer(output: &str, channels: u16, rate: u32, bits: u16) -> Result<hound::WavWriter<BufWriter<File>>, String> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: bits,
        sample_format: hound::SampleFormat::Int,
    };
    hound::WavWriter::create(output, spec).map_err(text)
}

fn claxon_decode(input: &str, output: &str) -> Result<(), String> {
    let mut reader = claxon::FlacReader::open(input).map_err(text)?;
    let info = reader.streaminfo();
    let channels = info.channels;
    let mut writer = wav_writer(output, channels as u16, info.sample_rate, info.bits_per_sample as u16)?;
    let mut blocks = reader.blocks();
    let mut buffer = Vec::new();
    loop {
        let block = match blocks.read_next_or_eof(buffer).map_err(text)? {
            Some(block) => block,
            None => break,
        };
        for index in 0..block.duration() {
            for channel in 0..channels {
                writer.write_sample(block.sample(channel, index)).map_err(text)?;
            }
        }
        buffer = block.into_buffer();
    }
    writer.finalize().map_err(text)
}

/// Decodes any file symphonia reads (FLAC, AIFF) into a WAV through hound.
pub fn symphonia_to_wav(input: &str, output: &str) -> Result<(), String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;
    let file = File::open(input).map_err(text)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let probed = symphonia::default::get_probe()
        .format(&Hint::new(), stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(text)?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("no track")?;
    let params = track.codec_params.clone();
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(text)?;
    // A lossy codec states no depth: its samples are given as 16 bits.
    let bits = params.bits_per_sample.unwrap_or(16);
    let channels = params.channels.ok_or("no channels")?.count() as u16;
    let rate = params.sample_rate.ok_or("no rate")?;
    let mut writer = wav_writer(output, channels, rate, bits as u16)?;
    // The sample buffer scales to the full 32 bits: back to the stream's.
    let shift = 32 - bits;
    let mut buffer: Option<SampleBuffer<i32>> = None;
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder.decode(&packet).map_err(text)?;
        let samples = buffer.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, *decoded.spec()));
        samples.copy_interleaved_ref(decoded);
        for sample in samples.samples() {
            writer.write_sample(sample >> shift).map_err(text)?;
        }
    }
    writer.finalize().map_err(text)
}
