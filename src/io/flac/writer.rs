//! Writing a FLAC file: the metadata blocks, then the stream cut into
//! blocks and each block encoded as a frame. Frames do not depend on one
//! another, so they are encoded on every core the machine gives (one
//! thread where there are no threads: WebAssembly) and written in order;
//! what is in flight is bounded, so a stream of any length is written in
//! the memory of a few blocks a core.
//!
//! The stream description at the start of the file holds what is only
//! known at the end (the MD5 of the samples, the frame sizes, the length
//! of a stream that did not say). It is written with those unset, which
//! the format allows, and `FlacWriter::amendment` gives the finished
//! description for whoever can rewind the output to write over it.

use std::io::{self, Write};

use super::encode::{FrameEncoder, Params};
use super::md5::Md5;
use super::meta::{self, MAX_BLOCK_BYTES, StreamInfo};
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioSink, Block, Metadata, Notes, SampleFormat, Spec, cannot_hold};
use crate::format::Effort;

/// Where the stream description lies in the file: after the `fLaC`
/// marker and the block's own header.
const DESCRIPTION_OFFSET: u64 = 8;

/// The most a stream description's length field holds: 36 bits.
const MAX_TOTAL_SAMPLES: u64 = (1 << 36) - 1;

pub struct FlacWriter<'a> {
    output: &'a mut dyn Write,
    effort: Effort,
    stream: Option<Stream>,
    notes: Notes,
    finished: bool,
}

/// A stream being written.
struct Stream {
    spec: Spec,
    info: StreamInfo,
    /// Samples (frames times channels) a full block holds.
    block_samples: usize,
    /// Samples waiting for a full block.
    pending: Vec<i32>,
    md5: Md5,
    packed: Vec<u8>,
    packing: Packing,
    frames: u64,
    next_number: u64,
    engine: Engine,
    sizes: Sizes,
}

/// The smallest and largest frame written.
#[derive(Default)]
struct Sizes {
    smallest: u32,
    largest: u32,
}

impl Sizes {
    fn count(&mut self, bytes: usize) {
        let bytes = bytes.min(0xFF_FFFF) as u32;
        if self.smallest == 0 || bytes < self.smallest {
            self.smallest = bytes;
        }
        self.largest = self.largest.max(bytes);
    }
}

enum Engine {
    Inline(Box<FrameEncoder>, Vec<u8>),
    #[cfg(not(target_family = "wasm"))]
    Pool(Box<pool::Pool>),
}

fn block_header(kind: u8, length: usize, last: bool) -> [u8; 4] {
    let length = (length as u32).to_be_bytes();
    let flag = if last { 0x80 } else { 0 };
    [kind | flag, length[1], length[2], length[3]]
}

impl<'a> FlacWriter<'a> {
    pub fn new(output: &'a mut dyn Write, effort: Effort) -> FlacWriter<'a> {
        FlacWriter {
            output,
            effort,
            stream: None,
            notes: Notes::default(),
            finished: false,
        }
    }

    /// The finished stream description and where it goes in the file,
    /// once the stream has ended: the bytes to write over the unset
    /// description the file starts with.
    pub fn amendment(&self) -> Option<(u64, Vec<u8>)> {
        let stream = self.stream.as_ref().filter(|_| self.finished)?;
        Some((DESCRIPTION_OFFSET, stream.info.to_bytes().to_vec()))
    }
}

impl Stream {
    /// Encodes `samples`, one block or the stream's last short one, and
    /// writes every frame that is ready.
    fn submit(&mut self, samples: &[i32], output: &mut dyn Write) -> io::Result<()> {
        let number = self.next_number;
        self.next_number += 1;
        match &mut self.engine {
            Engine::Inline(encoder, bytes) => {
                bytes.clear();
                encoder.encode(samples, number, bytes);
                self.sizes.count(bytes.len());
                output.write_all(bytes)
            }
            #[cfg(not(target_family = "wasm"))]
            Engine::Pool(pool) => pool.submit(samples, number, output, &mut self.sizes),
        }
    }

    fn take(&mut self, samples: &[i32], output: &mut dyn Write) -> io::Result<()> {
        self.packed.clear();
        pcm::pack(samples, self.packing, &mut self.packed);
        self.md5.update(&self.packed);
        self.frames += (samples.len() / usize::from(self.spec.channels)) as u64;
        let mut rest = samples;
        if !self.pending.is_empty() {
            let room = self.block_samples - self.pending.len();
            let taken = room.min(rest.len());
            self.pending.extend_from_slice(&rest[..taken]);
            rest = &rest[taken..];
            if self.pending.len() < self.block_samples {
                return Ok(());
            }
            let block = std::mem::take(&mut self.pending);
            self.submit(&block, output)?;
            self.pending = block;
            self.pending.clear();
        }
        let mut blocks = rest.chunks_exact(self.block_samples);
        for block in &mut blocks {
            self.submit(block, output)?;
        }
        self.pending.extend_from_slice(blocks.remainder());
        Ok(())
    }
}

impl AudioSink for FlacWriter<'_> {
    fn holds(&self, spec: &Spec) -> SampleFormat {
        match spec.format {
            SampleFormat::Int(bits) => SampleFormat::Int(bits.max(4)),
            SampleFormat::Float32 => SampleFormat::Int(24),
            SampleFormat::Float64 => SampleFormat::Int(32),
        }
    }

    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        let SampleFormat::Int(bits) = spec.format else {
            return Err(cannot_hold("FLAC holds integer samples only"));
        };
        if spec.channels == 0 || spec.channels > 8 {
            return Err(cannot_hold(format!(
                "FLAC holds at most 8 channels and this audio has {} (mixing channels down is not available yet)",
                spec.channels
            )));
        }
        if spec.sample_rate == 0 || spec.sample_rate >= 1 << 20 {
            return Err(cannot_hold(format!(
                "FLAC holds sample rates up to 1,048,575 Hz and this audio is at {} Hz (resampling is not available yet)",
                spec.sample_rate
            )));
        }
        if !(4..=32).contains(&bits) {
            return Err(cannot_hold("FLAC holds samples of 4 to 32 bits"));
        }
        let params = Params::new(self.effort, spec.sample_rate);
        let channels = usize::from(spec.channels);
        let info = StreamInfo {
            min_block_size: params.block_size as u16,
            max_block_size: params.block_size as u16,
            min_frame_size: 0,
            max_frame_size: 0,
            sample_rate: spec.sample_rate,
            channels: spec.channels as u8,
            bits,
            total_samples: spec
                .frames
                .filter(|frames| *frames <= MAX_TOTAL_SAMPLES)
                .unwrap_or(0),
            md5: [0; 16],
        };
        // The blocks after the description: tags, then pictures.
        let mut blocks: Vec<(u8, Vec<u8>)> = Vec::new();
        let mut comments = meta::write_comments(metadata, spec.layout, spec.channels);
        if comments.len() > MAX_BLOCK_BYTES {
            self.notes
                .lose("the tags are too large for a FLAC tag block and are dropped");
            comments = meta::write_comments(&Metadata::default(), spec.layout, spec.channels);
        }
        blocks.push((meta::BLOCK_VORBIS_COMMENT, comments));
        for picture in &metadata.pictures {
            let body = meta::write_picture(picture);
            if body.len() > MAX_BLOCK_BYTES {
                self.notes.lose(
                    "a picture larger than 16 MiB does not fit a FLAC picture block and is dropped",
                );
                continue;
            }
            blocks.push((meta::BLOCK_PICTURE, body));
        }
        let mut head = Vec::new();
        head.extend_from_slice(b"fLaC");
        head.extend_from_slice(&block_header(
            meta::BLOCK_STREAMINFO,
            StreamInfo::BYTES,
            false,
        ));
        head.extend_from_slice(&info.to_bytes());
        let count = blocks.len();
        for (index, (kind, body)) in blocks.iter().enumerate() {
            head.extend_from_slice(&block_header(*kind, body.len(), index + 1 == count));
            head.extend_from_slice(body);
        }
        self.output.write_all(&head)?;
        let block_samples = params.block_size * channels;
        let engine = Engine::start(params, channels, u32::from(bits), spec.sample_rate);
        self.stream = Some(Stream {
            spec: *spec,
            info,
            block_samples,
            pending: Vec::with_capacity(block_samples),
            md5: Md5::default(),
            packed: Vec::new(),
            packing: Packing {
                bytes: usize::from(bits).div_ceil(8),
                endian: Endian::Little,
                offset_binary: false,
                padding: 0,
            },
            frames: 0,
            next_number: 0,
            engine,
            sizes: Sizes::default(),
        });
        Ok(())
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(stream) = &mut self.stream else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
        let Block::Int(samples) = block else {
            return Err(io::Error::other("FLAC takes integer samples"));
        };
        stream.take(samples, self.output)
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(stream) = &mut self.stream else {
            return Err(io::Error::other("the audio ended before it started"));
        };
        if !stream.pending.is_empty() {
            let last = std::mem::take(&mut stream.pending);
            stream.submit(&last, self.output)?;
        }
        match &mut stream.engine {
            Engine::Inline(..) => {}
            #[cfg(not(target_family = "wasm"))]
            Engine::Pool(pool) => pool.finish(self.output, &mut stream.sizes)?,
        }
        stream.info.md5 = std::mem::take(&mut stream.md5).finish();
        stream.info.min_frame_size = stream.sizes.smallest;
        stream.info.max_frame_size = stream.sizes.largest;
        if stream.frames <= MAX_TOTAL_SAMPLES {
            stream.info.total_samples = stream.frames;
        }
        self.finished = true;
        Ok(())
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}

impl Engine {
    fn start(params: Params, channels: usize, bits: u32, sample_rate: u32) -> Engine {
        #[cfg(not(target_family = "wasm"))]
        {
            let threads = std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(1)
                .min(pool::MAX_THREADS);
            if threads > 1 {
                return Engine::Pool(Box::new(pool::Pool::new(
                    threads,
                    params,
                    channels,
                    bits,
                    sample_rate,
                )));
            }
        }
        let encoder = FrameEncoder::new(params, channels, bits, sample_rate);
        Engine::Inline(Box::new(encoder), Vec::new())
    }
}

#[cfg(not(target_family = "wasm"))]
mod pool {
    //! Frames encoded on worker threads. The writer hands each block to
    //! whichever worker is free and writes the frames as they come back,
    //! in order; when too many are in flight it waits for one first.

    use std::collections::BTreeMap;
    use std::io::{self, Write};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use super::Sizes;
    use crate::io::flac::encode::{FrameEncoder, Params};

    pub const MAX_THREADS: usize = 32;

    /// Blocks in flight for each worker: enough that none waits for the
    /// writer, few enough that memory stays a few blocks a core.
    const IN_FLIGHT: usize = 3;

    struct Job {
        number: u64,
        samples: Vec<i32>,
    }

    struct Done {
        number: u64,
        bytes: Vec<u8>,
        samples: Vec<i32>,
    }

    /// What a worker is made from, kept until the first block so a
    /// stream shorter than a block starts no thread.
    struct Recipe {
        params: Params,
        channels: usize,
        bits: u32,
        sample_rate: u32,
    }

    pub struct Pool {
        threads: usize,
        recipe: Recipe,
        jobs: Option<Sender<Job>>,
        shared: Arc<Mutex<Receiver<Job>>>,
        done_sender: Sender<Done>,
        done: Receiver<Done>,
        workers: Vec<JoinHandle<()>>,
        in_flight: usize,
        next_written: u64,
        /// Frames that came back before their turn.
        early: BTreeMap<u64, Vec<u8>>,
        spare_samples: Vec<Vec<i32>>,
        spare_bytes: Vec<Vec<u8>>,
        /// The encoder used when no thread could be started.
        fallback: Option<Box<FrameEncoder>>,
    }

    fn lost_worker() -> io::Error {
        io::Error::other("a FLAC encoder thread stopped")
    }

    impl Pool {
        pub fn new(
            threads: usize,
            params: Params,
            channels: usize,
            bits: u32,
            sample_rate: u32,
        ) -> Pool {
            let (jobs, receiver) = channel::<Job>();
            let (done_sender, done) = channel::<Done>();
            Pool {
                threads,
                recipe: Recipe {
                    params,
                    channels,
                    bits,
                    sample_rate,
                },
                jobs: Some(jobs),
                shared: Arc::new(Mutex::new(receiver)),
                done_sender,
                done,
                workers: Vec::new(),
                in_flight: 0,
                next_written: 0,
                early: BTreeMap::new(),
                spare_samples: Vec::new(),
                spare_bytes: Vec::new(),
                fallback: None,
            }
        }

        fn encoder(&self) -> FrameEncoder {
            let recipe = &self.recipe;
            FrameEncoder::new(
                recipe.params.clone(),
                recipe.channels,
                recipe.bits,
                recipe.sample_rate,
            )
        }

        /// Starts one more worker while there are fewer than there are
        /// blocks in flight to give them.
        fn grow(&mut self) {
            if self.workers.len() >= self.threads || self.workers.len() > self.in_flight {
                return;
            }
            let shared = Arc::clone(&self.shared);
            let results = self.done_sender.clone();
            let mut encoder = self.encoder();
            let spawned = std::thread::Builder::new().spawn(move || {
                loop {
                    let job = match shared.lock() {
                        Ok(receiver) => receiver.recv(),
                        Err(_) => return,
                    };
                    let Ok(job) = job else {
                        return;
                    };
                    let mut bytes = Vec::new();
                    encoder.encode(&job.samples, job.number, &mut bytes);
                    let done = Done {
                        number: job.number,
                        bytes,
                        samples: job.samples,
                    };
                    if results.send(done).is_err() {
                        return;
                    }
                }
            });
            if let Ok(worker) = spawned {
                self.workers.push(worker);
            }
        }

        /// Takes one finished frame and writes every frame whose turn
        /// has come.
        fn collect(&mut self, output: &mut dyn Write, sizes: &mut Sizes) -> io::Result<()> {
            let done = self.done.recv().map_err(|_| lost_worker())?;
            self.in_flight -= 1;
            self.spare_samples.push(done.samples);
            self.early.insert(done.number, done.bytes);
            while let Some(bytes) = self.early.remove(&self.next_written) {
                sizes.count(bytes.len());
                output.write_all(&bytes)?;
                self.next_written += 1;
                self.spare_bytes.push(bytes);
            }
            Ok(())
        }

        pub fn submit(
            &mut self,
            samples: &[i32],
            number: u64,
            output: &mut dyn Write,
            sizes: &mut Sizes,
        ) -> io::Result<()> {
            self.grow();
            if self.workers.is_empty() {
                // No thread could be started: encode here.
                if self.fallback.is_none() {
                    self.fallback = Some(Box::new(self.encoder()));
                }
                let mut bytes = self.spare_bytes.pop().unwrap_or_default();
                bytes.clear();
                if let Some(encoder) = &mut self.fallback {
                    encoder.encode(samples, number, &mut bytes);
                }
                sizes.count(bytes.len());
                output.write_all(&bytes)?;
                self.next_written += 1;
                self.spare_bytes.push(bytes);
                return Ok(());
            }
            while self.in_flight >= self.workers.len() * IN_FLIGHT {
                self.collect(output, sizes)?;
            }
            let mut owned = self.spare_samples.pop().unwrap_or_default();
            owned.clear();
            owned.extend_from_slice(samples);
            let job = Job {
                number,
                samples: owned,
            };
            let Some(jobs) = &self.jobs else {
                return Err(lost_worker());
            };
            jobs.send(job).map_err(|_| lost_worker())?;
            self.in_flight += 1;
            Ok(())
        }

        /// Waits for every frame in flight, writes them, and stops the
        /// workers.
        pub fn finish(&mut self, output: &mut dyn Write, sizes: &mut Sizes) -> io::Result<()> {
            while self.in_flight > 0 {
                self.collect(output, sizes)?;
            }
            self.jobs = None;
            for worker in self.workers.drain(..) {
                worker.join().map_err(|_| lost_worker())?;
            }
            Ok(())
        }
    }

    impl Drop for Pool {
        fn drop(&mut self) {
            // A conversion that failed partway: let the workers end.
            self.jobs = None;
            for worker in self.workers.drain(..) {
                let _ = worker.join();
            }
        }
    }
}
