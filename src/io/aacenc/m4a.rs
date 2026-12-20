//! Writing an M4A file: the encoder's access units in one AAC track,
//! through the MP4 muxer (`io::isobmff::mux`), with the
//! AudioSpecificConfig in the track's `esds` box and an edit list that
//! cuts the encoder's 1024 samples of priming at the start and its
//! padding at the end, so that a decoder that reads edit lists gives
//! back exactly the samples that went in. The movie's timescale is the
//! sampling rate, so the edit is exact to the sample.
//!
//! The index goes before the media (a file that starts playing before
//! it has all arrived) when the input says how long it is: room is left
//! for it and it is written there at the end. Otherwise, or when asked,
//! it goes after the media, or in pieces (`Layout`).

use std::io::{self, Write};

use super::adts::Stream;
use super::encoder::{FRAME, Options, PRIMING};
use crate::audio::{AudioSink, Block, Metadata, Notes, Spec};
use crate::io::isobmff::mux::{Brand, Layout, Mp4Writer, PacketTime, WriterOptions};
use crate::media::{Audio, Codec, MediaError, Track, TrackKind};

/// Where the index goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Before the media when the length is known, after it when not.
    FastStart,
    End,
    /// In pieces of about this many milliseconds.
    Fragmented(u32),
}

pub struct M4aWriter<'a> {
    output: &'a mut dyn Write,
    options: Options,
    placement: Placement,
    stream: Option<Stream>,
    muxer: Option<Mp4Writer>,
    /// Access units coded and not yet handed to the muxer.
    units: Vec<Vec<u8>>,
    notes: Notes,
    patches: Vec<(u64, Vec<u8>, &'static str)>,
}

fn io_error(error: MediaError) -> io::Error {
    io::Error::other(error.to_string())
}

impl<'a> M4aWriter<'a> {
    pub fn new(output: &'a mut dyn Write, options: Options, placement: Placement) -> M4aWriter<'a> {
        M4aWriter {
            output,
            options,
            placement,
            stream: None,
            muxer: None,
            units: Vec::new(),
            notes: Notes::default(),
            patches: Vec::new(),
        }
    }

    /// What must be written over places already written once the
    /// stream has ended (the media's length, and the index in the room
    /// left for it): offset, bytes, and what they are.
    pub fn amendments(&self) -> &[(u64, Vec<u8>, &'static str)] {
        &self.patches
    }

    /// Hands the coded units to the muxer.
    fn mux(&mut self) -> io::Result<()> {
        let (Some(stream), Some(muxer)) = (self.stream.as_ref(), self.muxer.as_mut()) else {
            return Ok(());
        };
        let written = stream.encoder.blocks() - self.units.len() as u64;
        for (index, unit) in self.units.drain(..).enumerate() {
            let dts = ((written + index as u64) * FRAME as u64) as i64;
            let time = PacketTime {
                dts,
                pts: dts,
                duration: Some(FRAME as u32),
                keyframe: true,
            };
            muxer.write(0, time, &unit, self.output).map_err(io_error)?;
        }
        Ok(())
    }

    fn code(&mut self, last: bool) -> io::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Ok(());
        };
        let units = &mut self.units;
        let mut emit = |unit: &[u8]| units.push(unit.to_vec());
        if last {
            let samples = stream.samples;
            stream.encoder.finish(samples, &mut emit);
        } else {
            stream.encoder.blocks_ready(&mut emit);
        }
        self.mux()
    }
}

/// The room the index of a file of `blocks` access units takes, with
/// some to spare: its fixed boxes and tags, four bytes a unit's size and
/// eight a chunk's offset.
fn room_for(blocks: u64, tags: usize) -> u64 {
    let sizes = 4 * blocks;
    let chunks = 8 * (blocks / 64 + 2);
    let fixed = 1024 + tags as u64;
    (fixed + sizes + chunks) * 9 / 8
}

impl AudioSink for M4aWriter<'_> {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        let stream = Stream::new(spec, &self.options)?;
        let mut track = Track::new(1, TrackKind::Audio, Codec::Aac, spec.sample_rate);
        track.config = stream.encoder.config().to_vec();
        track.audio = Some(Audio {
            sample_rate: spec.sample_rate,
            channels: spec.channels,
            bits: 16,
        });
        let layout = match (self.placement, spec.frames) {
            (Placement::Fragmented(millis), _) => Layout::Fragmented(millis),
            (Placement::End, _) | (Placement::FastStart, None) => Layout::End,
            (Placement::FastStart, Some(frames)) => {
                let blocks = (frames + PRIMING).div_ceil(FRAME as u64) + 1;
                let tags = crate::io::isobmff::tags::write(
                    metadata,
                    crate::io::isobmff::demux::Flavor::Iso,
                )
                .0
                .len();
                Layout::Reserve(room_for(blocks, tags))
            }
        };
        let options = WriterOptions {
            brand: Brand::M4a,
            layout,
            metadata: metadata.clone(),
        };
        let mut muxer = Mp4Writer::new(vec![track], options).map_err(io_error)?;
        muxer.set_movie_timescale(spec.sample_rate);
        muxer.set_priming(0, PRIMING as i64);
        self.muxer = Some(muxer);
        self.stream = Some(stream);
        Ok(())
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
        stream.take(block);
        self.code(false)
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.stream.is_none() {
            return Err(io::Error::other("the audio ended before it started"));
        }
        self.code(true)?;
        let samples = self.stream.as_ref().map_or(0, |stream| stream.samples);
        let Some(muxer) = self.muxer.as_mut() else {
            return Ok(());
        };
        muxer.set_length(0, samples as i64);
        let finished = muxer.finish(self.output).map_err(io_error)?;
        for warning in finished.warnings {
            self.notes.warn(warning);
        }
        for patch in finished.patches {
            self.patches.push((patch.offset, patch.bytes, patch.what));
        }
        Ok(())
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
