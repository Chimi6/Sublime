//! The adapter that changes a stream's sample format, used only where
//! the target cannot hold the source's (float audio into FLAC, which is
//! integers only). It asks the sink what it holds, converts each block
//! on the way through, and says what that cost. Where the sink holds the
//! source's format it passes everything on untouched.
//!
//! Floats become integers by scaling full scale (1.0) to the integer's
//! range and rounding to nearest; what lies beyond full scale is clipped
//! and counted. Integers widen by shifting left, which loses nothing.
//! Resampling and channel mixing would be adapters of this same shape;
//! neither exists yet.

use std::io;

use super::{AudioSink, Block, Metadata, Notes, SampleFormat, Spec};

pub struct Fitted<'a> {
    sink: &'a mut dyn AudioSink,
    source: Option<SampleFormat>,
    target: Option<SampleFormat>,
    ints: Vec<i32>,
    floats: Vec<f32>,
    doubles: Vec<f64>,
    clipped: u64,
}

impl<'a> Fitted<'a> {
    pub fn new(sink: &'a mut dyn AudioSink) -> Fitted<'a> {
        Fitted {
            sink,
            source: None,
            target: None,
            ints: Vec::new(),
            floats: Vec::new(),
            doubles: Vec::new(),
            clipped: 0,
        }
    }
}

/// Full scale of a signed integer of `bits` bits, as a float.
fn full_scale(bits: u8) -> f64 {
    (1u64 << (bits - 1)) as f64
}

/// One float sample as an integer of `bits` bits, and whether it had to
/// be clipped. Not-a-number becomes silence.
#[inline]
fn quantize(value: f64, scale: f64) -> (i32, bool) {
    let scaled = (value * scale).round_ties_even();
    let highest = scale - 1.0;
    let lowest = -scale;
    if scaled > highest {
        (highest as i32, true)
    } else if scaled < lowest {
        (lowest as i32, true)
    } else if scaled.is_nan() {
        (0, true)
    } else {
        (scaled as i32, false)
    }
}

impl Fitted<'_> {
    fn fill_ints(&mut self, block: Block<'_>, source: SampleFormat, bits: u8) {
        self.ints.clear();
        let scale = full_scale(bits);
        let mut clipped = 0u64;
        match block {
            Block::Int(samples) => {
                let source_bits = source.bits() as u8;
                if bits >= source_bits {
                    let shift = bits - source_bits;
                    self.ints
                        .extend(samples.iter().map(|sample| sample << shift));
                } else {
                    let shift = source_bits - bits;
                    self.ints
                        .extend(samples.iter().map(|sample| sample >> shift));
                }
            }
            Block::Float32(samples) => {
                for sample in samples {
                    let (value, clip) = quantize(f64::from(*sample), scale);
                    clipped += u64::from(clip);
                    self.ints.push(value);
                }
            }
            Block::Float64(samples) => {
                for sample in samples {
                    let (value, clip) = quantize(*sample, scale);
                    clipped += u64::from(clip);
                    self.ints.push(value);
                }
            }
        }
        self.clipped += clipped;
    }

    fn fill_doubles(&mut self, block: Block<'_>, source: SampleFormat) {
        self.doubles.clear();
        match block {
            Block::Int(samples) => {
                let scale = 1.0 / full_scale(source.bits() as u8);
                self.doubles
                    .extend(samples.iter().map(|sample| f64::from(*sample) * scale));
            }
            Block::Float32(samples) => {
                self.doubles
                    .extend(samples.iter().map(|sample| f64::from(*sample)));
            }
            Block::Float64(samples) => self.doubles.extend_from_slice(samples),
        }
    }
}

impl AudioSink for Fitted<'_> {
    fn holds(&self, spec: &Spec) -> SampleFormat {
        self.sink.holds(spec)
    }

    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        let target = self.sink.holds(spec);
        self.source = Some(spec.format);
        self.target = Some(target);
        let fitted = Spec {
            format: target,
            ..*spec
        };
        self.sink.start(&fitted, metadata)
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let (Some(source), Some(target)) = (self.source, self.target) else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
        if source == target {
            return self.sink.block(block);
        }
        match target {
            SampleFormat::Int(bits) => {
                self.fill_ints(block, source, bits);
                self.sink.block(Block::Int(&self.ints))
            }
            SampleFormat::Float64 => {
                self.fill_doubles(block, source);
                self.sink.block(Block::Float64(&self.doubles))
            }
            SampleFormat::Float32 => {
                self.fill_doubles(block, source);
                self.floats.clear();
                self.floats
                    .extend(self.doubles.iter().map(|sample| *sample as f32));
                self.sink.block(Block::Float32(&self.floats))
            }
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        self.sink.finish()
    }

    fn notes(&mut self, notes: &mut Notes) {
        self.sink.notes(notes);
        let (Some(source), Some(target)) = (self.source, self.target) else {
            return;
        };
        if source == target {
            return;
        }
        let widened = matches!(
            (source, target),
            (SampleFormat::Int(from), SampleFormat::Int(to)) if to >= from
        );
        if widened {
            notes.warn(format!(
                "{source} samples are stored as {target}, the nearest the output format holds; no sample changes"
            ));
            return;
        }
        let mut message =
            format!("{source} samples converted to {target}, the nearest the output format holds");
        if self.clipped > 0 {
            message.push_str(&format!(
                "; {} samples beyond full scale were clipped",
                self.clipped
            ));
        }
        notes.lose(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{Collect, Layout};

    /// A sink that holds integers of 4 to 32 bits and no floats: FLAC's
    /// shape.
    #[derive(Default)]
    struct IntegersOnly(Collect);

    impl AudioSink for IntegersOnly {
        fn holds(&self, spec: &Spec) -> SampleFormat {
            match spec.format {
                SampleFormat::Int(bits) => SampleFormat::Int(bits.max(4)),
                SampleFormat::Float32 => SampleFormat::Int(24),
                SampleFormat::Float64 => SampleFormat::Int(32),
            }
        }

        fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
            self.0.start(spec, metadata)
        }

        fn block(&mut self, block: Block<'_>) -> io::Result<()> {
            self.0.block(block)
        }

        fn finish(&mut self) -> io::Result<()> {
            self.0.finish()
        }
    }

    fn spec(format: SampleFormat) -> Spec {
        Spec {
            channels: 1,
            sample_rate: 8000,
            format,
            layout: Layout::UNSPECIFIED,
            frames: None,
        }
    }

    fn run(format: SampleFormat, block: Block<'_>) -> (Collect, Notes) {
        let mut sink = IntegersOnly::default();
        let mut notes = Notes::default();
        {
            let mut fitted = Fitted::new(&mut sink);
            fitted.start(&spec(format), &Metadata::default()).unwrap();
            fitted.block(block).unwrap();
            fitted.finish().unwrap();
            fitted.notes(&mut notes);
        }
        (sink.0, notes)
    }

    #[test]
    fn a_format_the_sink_holds_passes_untouched() {
        let (collect, notes) = run(SampleFormat::Int(16), Block::Int(&[7, -7]));
        assert_eq!(collect.ints, [7, -7]);
        assert_eq!(collect.spec.unwrap().format, SampleFormat::Int(16));
        assert_eq!(notes, Notes::default());
    }

    #[test]
    fn floats_scale_round_and_clip() {
        let samples = [0.0f32, 0.5, -1.0, 1.0, 2.0, f32::NAN, 1.0 / 8_388_608.0];
        let (collect, notes) = run(SampleFormat::Float32, Block::Float32(&samples));
        assert_eq!(collect.spec.unwrap().format, SampleFormat::Int(24));
        assert_eq!(
            collect.ints,
            [0, 4_194_304, -8_388_608, 8_388_607, 8_388_607, 0, 1]
        );
        assert_eq!(notes.losses.len(), 1);
        assert!(notes.losses[0].contains("3 samples beyond full scale were clipped"));
    }

    #[test]
    fn doubles_take_thirty_two_bits() {
        let samples = [-1.0f64, 0.25, 0.999_999_999_9];
        let (collect, notes) = run(SampleFormat::Float64, Block::Float64(&samples));
        assert_eq!(collect.spec.unwrap().format, SampleFormat::Int(32));
        assert_eq!(collect.ints, [i32::MIN, 1 << 29, i32::MAX]);
        assert!(notes.losses[0].contains("64-bit float samples converted to 32-bit integer"));
    }

    #[test]
    fn narrow_integers_widen_without_loss() {
        let (collect, notes) = run(SampleFormat::Int(2), Block::Int(&[1, -2]));
        assert_eq!(collect.spec.unwrap().format, SampleFormat::Int(4));
        assert_eq!(collect.ints, [4, -8]);
        assert!(notes.losses.is_empty());
        assert_eq!(notes.warnings.len(), 1);
    }
}
