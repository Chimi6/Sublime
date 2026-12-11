//! The guard between an audio reader and the sink it fills. Every writer
//! trusts what `start` and `block` give it: a shape, then whole frames of
//! samples that fit the shape's bit depth, as many as were promised. A
//! reader misled by a hostile file must not pass the lie on, so every
//! reader's sink is one of these: it refuses a stream with no channels or
//! no rate, a second `start`, a block that is not whole frames or not in
//! the stream's format, a sample outside its bit depth, frames past the
//! count declared, and says at the end whether every frame came.

use std::io;

use super::{AudioSink, Block, MAX_BLOCK_SAMPLES, MAX_CHANNELS, Metadata};
use super::{Notes, SampleFormat, Spec};

pub struct Checked<'a> {
    sink: &'a mut dyn AudioSink,
    spec: Option<Spec>,
    frames: u64,
    finished: bool,
    failure: Option<&'static str>,
}

impl<'a> Checked<'a> {
    pub fn new(sink: &'a mut dyn AudioSink) -> Checked<'a> {
        Checked {
            sink,
            spec: None,
            frames: 0,
            finished: false,
            failure: None,
        }
    }

    /// What the guard refused, when it refused something: the file's
    /// fault, whatever the reader made of the error it was handed.
    pub fn failure(&self) -> Option<&'static str> {
        self.failure
    }

    /// Whether the stream is whole, for a reader that ended without
    /// error.
    pub fn complete(&self) -> Result<(), &'static str> {
        match (&self.spec, self.finished) {
            (None, _) => Err("the file holds no audio"),
            (Some(_), false) => Err("the audio was never finished"),
            (Some(_), true) => Ok(()),
        }
    }

    /// The frames that passed through.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    #[cold]
    #[inline(never)]
    fn refuse(&mut self, message: &'static str) -> io::Error {
        self.failure = Some(message);
        io::Error::new(io::ErrorKind::InvalidData, message)
    }
}

/// Whether any sample lies outside a signed integer of `bits` bits.
fn out_of_range(samples: &[i32], bits: u8) -> bool {
    if bits >= 32 {
        return false;
    }
    let half = 1i32 << (bits - 1);
    let mut excess = 0u32;
    for sample in samples {
        let shifted = sample.wrapping_add(half) as u32;
        excess |= shifted >> bits;
    }
    excess != 0
}

impl AudioSink for Checked<'_> {
    fn holds(&self, spec: &Spec) -> SampleFormat {
        self.sink.holds(spec)
    }

    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        if self.spec.is_some() {
            return Err(self.refuse("audio that starts twice"));
        }
        if spec.channels == 0 || spec.channels > MAX_CHANNELS {
            return Err(self.refuse("audio with no channels, or more than 255"));
        }
        if spec.sample_rate == 0 {
            return Err(self.refuse("audio with no sample rate"));
        }
        if let SampleFormat::Int(bits) = spec.format
            && !(1..=32).contains(&bits)
        {
            return Err(self.refuse("integer samples of no bits, or more than 32"));
        }
        self.spec = Some(*spec);
        self.sink.start(spec, metadata)
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(spec) = self.spec else {
            return Err(self.refuse("audio samples before the audio's shape"));
        };
        if self.finished {
            return Err(self.refuse("audio samples after the audio's end"));
        }
        if !block.is(spec.format) {
            return Err(self.refuse("audio samples in another format than the stream's"));
        }
        let samples = block.samples();
        if samples == 0 {
            return Ok(());
        }
        let channels = usize::from(spec.channels);
        if samples % channels != 0 || samples > MAX_BLOCK_SAMPLES {
            return Err(self.refuse("a block of audio that is not whole frames"));
        }
        if let (Block::Int(values), SampleFormat::Int(bits)) = (block, spec.format)
            && out_of_range(values, bits)
        {
            return Err(self.refuse("an audio sample outside the stream's bit depth"));
        }
        let frames = (samples / channels) as u64;
        let total = self.frames + frames;
        if spec.frames.is_some_and(|declared| total > declared) {
            return Err(self.refuse("more audio frames than the stream declared"));
        }
        self.frames = total;
        self.sink.block(block)
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(spec) = self.spec else {
            return Err(self.refuse("the file holds no audio"));
        };
        if self.finished {
            return Err(self.refuse("audio that ends twice"));
        }
        if spec.frames.is_some_and(|declared| self.frames < declared) {
            return Err(self.refuse("the audio ends before the frames it declared"));
        }
        self.finished = true;
        self.sink.finish()
    }

    fn notes(&mut self, notes: &mut Notes) {
        self.sink.notes(notes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{Collect, Layout};

    fn spec(format: SampleFormat, frames: Option<u64>) -> Spec {
        Spec {
            channels: 2,
            sample_rate: 44100,
            format,
            layout: Layout::UNSPECIFIED,
            frames,
        }
    }

    #[test]
    fn a_whole_stream_passes_through() {
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        let metadata = Metadata::default();
        checked
            .start(&spec(SampleFormat::Int(16), Some(2)), &metadata)
            .unwrap();
        checked.block(Block::Int(&[1, -1])).unwrap();
        assert!(checked.complete().is_err());
        checked.block(Block::Int(&[32767, -32768])).unwrap();
        checked.finish().unwrap();
        assert_eq!(checked.complete(), Ok(()));
        assert_eq!(checked.failure(), None);
        assert_eq!(checked.frames(), 2);
        assert_eq!(collect.ints, [1, -1, 32767, -32768]);
        assert!(collect.finished);
    }

    #[test]
    fn shapes_no_writer_could_hold_are_refused() {
        let metadata = Metadata::default();
        let cases = [
            Spec {
                channels: 0,
                ..spec(SampleFormat::Int(16), None)
            },
            Spec {
                channels: 256,
                ..spec(SampleFormat::Int(16), None)
            },
            Spec {
                sample_rate: 0,
                ..spec(SampleFormat::Int(16), None)
            },
            spec(SampleFormat::Int(0), None),
            spec(SampleFormat::Int(33), None),
        ];
        for case in cases {
            let mut collect = Collect::default();
            let mut checked = Checked::new(&mut collect);
            assert!(checked.start(&case, &metadata).is_err());
            assert!(checked.failure().is_some());
            assert!(collect.spec.is_none());
        }
    }

    #[test]
    fn blocks_that_are_not_the_streams_are_refused() {
        let metadata = Metadata::default();
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        assert!(checked.block(Block::Int(&[0, 0])).is_err());
        checked
            .start(&spec(SampleFormat::Int(16), Some(1)), &metadata)
            .unwrap();
        assert!(
            checked
                .start(&spec(SampleFormat::Int(16), None), &metadata)
                .is_err()
        );
        assert!(checked.block(Block::Int(&[0])).is_err());
        assert!(checked.block(Block::Float32(&[0.0, 0.0])).is_err());
        assert!(checked.block(Block::Int(&[32768, 0])).is_err());
        assert_eq!(
            checked.failure(),
            Some("an audio sample outside the stream's bit depth")
        );
        assert!(checked.block(Block::Int(&[0, -32769])).is_err());
        assert!(checked.finish().is_err());
        checked.block(Block::Int(&[])).unwrap();
        checked.block(Block::Int(&[5, 6])).unwrap();
        assert!(checked.block(Block::Int(&[5, 6])).is_err());
        assert_eq!(
            checked.failure(),
            Some("more audio frames than the stream declared")
        );
        checked.finish().unwrap();
        assert!(checked.finish().is_err());
        assert!(checked.block(Block::Int(&[5, 6])).is_err());
        assert_eq!(collect.ints, [5, 6]);
    }

    #[test]
    fn a_stream_of_unknown_length_takes_any_number_of_frames() {
        let metadata = Metadata::default();
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        checked
            .start(&spec(SampleFormat::Float64, None), &metadata)
            .unwrap();
        checked.block(Block::Float64(&[0.5, -2.0])).unwrap();
        checked.finish().unwrap();
        assert_eq!(collect.doubles, [0.5, -2.0]);
    }

    #[test]
    fn every_bit_depth_has_its_own_range() {
        assert!(!out_of_range(&[0, 0], 1) && !out_of_range(&[-1, 0], 1));
        assert!(out_of_range(&[1], 1) && out_of_range(&[-2], 1));
        assert!(!out_of_range(&[8_388_607, -8_388_608], 24));
        assert!(out_of_range(&[8_388_608], 24));
        assert!(!out_of_range(&[i32::MAX, i32::MIN], 32));
        assert!(out_of_range(&[i32::MAX], 31));
    }
}
