//! Writing an MP3 file: an ID3v2 tag when there is anything to say, a
//! description frame (frame and byte counts, a seek table, and how many
//! samples the encoder added, so that a decoder gives back exactly what
//! went in), then the frames.
//!
//! Frames are analysed several at a time on as many threads as
//! `crate::threads` allows (one in a WebAssembly module other than the
//! threaded one) and written in order: the same bytes however many
//! threads there are, and a stream of any length in the memory of a few
//! frames a core.
//!
//! The description frame holds what is only known at the end. It is
//! written first with the counts absent, and `Mp3Writer::amendment`
//! gives the finished frame for whoever can rewind the output.

use std::io::{self, Write};

use super::encoder::{Back, FrameInput, FrameWork, Front, Options, Setup, analyse, frames_for};
use super::filter;
use crate::audio::{AudioSink, Block, Metadata, Notes, SampleFormat, Spec, cannot_hold};
use crate::io::id3::{MAX_TAG_BYTES, write_id3};

pub struct Mp3Writer<'a> {
    output: &'a mut dyn Write,
    options: Options,
    stream: Option<Stream>,
    notes: Notes,
    amendment: Option<(u64, Vec<u8>)>,
}

struct Stream {
    setup: Setup,
    front: Front,
    back: Back,
    /// Frames cut and waiting to be analysed.
    ready: Vec<FrameInput>,
    /// Frames cut so far.
    cut: u64,
    /// Samples (of one channel) taken so far.
    samples: u64,
    /// What a sample is multiplied by to make full scale one.
    scale: f32,
    /// Where the description frame is in the file.
    description_at: u64,
    /// How many frames are analysed at once.
    batch: usize,
    bytes: Vec<u8>,
}

impl<'a> Mp3Writer<'a> {
    pub fn new(output: &'a mut dyn Write, options: Options) -> Mp3Writer<'a> {
        Mp3Writer {
            output,
            options,
            stream: None,
            notes: Notes::default(),
            amendment: None,
        }
    }

    /// The finished description frame and where it goes in the file,
    /// once the stream has ended: the bytes to write over the one the
    /// audio starts with.
    pub fn amendment(&self) -> Option<(u64, Vec<u8>)> {
        self.amendment.clone()
    }
}

/// Analyses `inputs`, on several threads where there are several.
fn analyse_all(setup: &Setup, inputs: &[FrameInput]) -> Vec<FrameWork> {
    #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
    {
        let threads = crate::threads::count!().min(inputs.len());
        if threads > 1 {
            let mut results: Vec<Option<FrameWork>> = inputs.iter().map(|_| None).collect();
            let share = inputs.len().div_ceil(threads);
            std::thread::scope(|scope| {
                for (inputs, results) in inputs.chunks(share).zip(results.chunks_mut(share)) {
                    scope.spawn(move || {
                        for (input, result) in inputs.iter().zip(results) {
                            *result = Some(analyse(setup, input));
                        }
                    });
                }
            });
            return results.into_iter().flatten().collect();
        }
    }
    inputs.iter().map(|input| analyse(setup, input)).collect()
}

impl Stream {
    /// Cuts every frame the samples held make, and encodes them a batch
    /// at a time; at the end (`all`), whatever is left.
    fn pump(&mut self, all: bool, output: &mut dyn Write) -> io::Result<()> {
        let before = self.ready.len();
        self.front.frames(filter::tables(), &mut self.ready);
        self.cut += (self.ready.len() - before) as u64;
        while self.ready.len() >= self.batch || (all && !self.ready.is_empty()) {
            let count = self.batch.min(self.ready.len());
            let mut works = analyse_all(&self.setup, &self.ready[..count]);
            self.ready.drain(..count);
            self.bytes.clear();
            for work in &mut works {
                self.back.frame(&self.setup, work, &mut self.bytes);
            }
            output.write_all(&self.bytes)?;
        }
        Ok(())
    }
}

impl AudioSink for Mp3Writer<'_> {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        let channels = usize::from(spec.channels);
        let setup = Setup::new(spec.sample_rate, channels, &self.options).map_err(cannot_hold)?;
        let mut description_at = 0u64;
        if !metadata.is_empty() {
            let tag = write_id3(metadata);
            if tag.len() > MAX_TAG_BYTES {
                self.notes
                    .lose("the tags and pictures are too large for an ID3 tag and are dropped");
            } else {
                self.output.write_all(&tag)?;
                description_at = tag.len() as u64;
            }
        }
        let back = Back::default();
        self.output.write_all(&back.description(&setup, None))?;
        let scale = match spec.format {
            SampleFormat::Int(bits) => 1.0 / (1u64 << (bits.clamp(1, 32) - 1)) as f32,
            SampleFormat::Float32 | SampleFormat::Float64 => 1.0,
        };
        #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
        let batch = (crate::threads::count!() * 8).clamp(1, 192);
        #[cfg(not(any(not(target_family = "wasm"), feature = "wasm-threads")))]
        let batch = 1;
        self.stream = Some(Stream {
            front: Front::new(&setup),
            setup,
            back,
            ready: Vec::new(),
            cut: 0,
            samples: 0,
            scale,
            description_at,
            batch,
            bytes: Vec::new(),
        });
        Ok(())
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
        let channels = stream.setup.channels;
        let scale = stream.scale;
        // What is not a number is silence.
        let sound = |sample: f32| if sample.is_finite() { sample } else { 0.0 };
        for channel in 0..channels {
            match block {
                Block::Int(samples) => {
                    let own = samples.iter().skip(channel).step_by(channels);
                    stream
                        .front
                        .push(channel, own.map(|sample| *sample as f32 * scale));
                }
                Block::Float32(samples) => {
                    let own = samples.iter().skip(channel).step_by(channels);
                    stream.front.push(channel, own.map(|sample| sound(*sample)));
                }
                Block::Float64(samples) => {
                    let own = samples.iter().skip(channel).step_by(channels);
                    stream
                        .front
                        .push(channel, own.map(|sample| sound(*sample as f32)));
                }
            }
        }
        stream.samples += (block.samples() / channels) as u64;
        stream.pump(false, self.output)
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Err(io::Error::other("the audio ended before it started"));
        };
        // Silence until the decoder has given back the last sample.
        let frames = frames_for(&stream.setup, stream.samples);
        while stream.cut < frames {
            for channel in 0..stream.setup.channels {
                stream.front.push(channel, std::iter::repeat_n(0.0, 576));
            }
            stream.pump(false, self.output)?;
        }
        stream.pump(true, self.output)?;
        stream.bytes.clear();
        stream.back.finish(&mut stream.bytes);
        self.output.write_all(&stream.bytes)?;
        let description = stream.back.description(&stream.setup, Some(stream.samples));
        self.amendment = Some((stream.description_at, description));
        Ok(())
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
