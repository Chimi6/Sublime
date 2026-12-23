//! The envelope of a block's spectrum: what each coefficient's level is
//! multiplied by. Coded as a scale factor for each band, by its change
//! from the band before, or as ten line spectral pairs, whose filter's
//! response is the envelope.

use std::f64::consts::PI;

use super::books::Books;
use super::setup::{Bands, Setup};
use super::tables::LINE_SPECTRUM;
use crate::io::mp3::bits::BitReader;

/// The scale factors there are: sixteenths of a power of ten.
const LOWEST: i32 = -60;
const HIGHEST: i32 = 95;

/// What the scale factor before a version 2 block's first band is.
const START: i32 = 36;

/// What a scale factor's code is ahead of the change it stands for.
const CHANGE_ZERO: i32 = 60;

/// One channel's envelope, kept until the next is sent: a short block may
/// go by the one before.
#[derive(Clone)]
pub struct Envelope {
    /// A value a coefficient of the block it came with.
    pub values: Vec<f32>,
    /// The largest of them.
    pub peak: f32,
    /// How much shorter than a frame that block was, in bits; none before
    /// the first.
    pub shift: Option<usize>,
}

impl Envelope {
    pub fn new(frame_length: usize) -> Envelope {
        Envelope {
            values: vec![0.0; frame_length],
            peak: 1.0,
            shift: None,
        }
    }
}

/// Reads envelopes.
pub struct Reader {
    /// `10^(n/16)`, from `LOWEST` up.
    powers: Vec<f32>,
    /// Twice the cosine at each coefficient of a frame, for the line
    /// spectral pairs.
    cosines: Vec<f32>,
}

impl Reader {
    pub fn new(setup: &Setup) -> Reader {
        let length = setup.frame_length();
        let powers = (LOWEST..=HIGHEST)
            .map(|step| 10f64.powf(f64::from(step) / 16.0) as f32)
            .collect();
        let cosines = if setup.scale_factors {
            Vec::new()
        } else {
            (0..length)
                .map(|index| (2.0 * (PI * index as f64 / length as f64).cos()) as f32)
                .collect()
        };
        Reader { powers, cosines }
    }

    /// Reads the envelope of a block of `length` coefficients in `bands`.
    /// False when it is damaged.
    pub fn read(
        &self,
        reader: &mut BitReader<'_>,
        setup: &Setup,
        books: &Books,
        bands: &Bands,
        length: usize,
        envelope: &mut Envelope,
    ) -> bool {
        let Some(values) = envelope.values.get_mut(..length) else {
            return false;
        };
        let peak = if setup.scale_factors {
            self.scale_factors(reader, setup, books, bands, values)
        } else {
            Some(self.line_spectrum(reader, values))
        };
        if let Some(peak) = peak {
            envelope.peak = peak;
        }
        peak.is_some()
    }

    fn scale_factors(
        &self,
        reader: &mut BitReader<'_>,
        setup: &Setup,
        books: &Books,
        bands: &Bands,
        values: &mut [f32],
    ) -> Option<f32> {
        let mut factor = START;
        // Version 1 sends its first band's factor plainly.
        let mut plain = setup.version == 1;
        let mut peak = 0f32;
        let mut rest = values;
        for width in &bands.widths {
            if plain {
                factor = reader.read(5) as i32 + 10;
                plain = false;
            } else {
                factor += books.scale_factors.read(reader)? as i32 - CHANGE_ZERO;
            }
            let index = usize::try_from(factor - LOWEST).ok()?;
            let value = *self.powers.get(index)?;
            peak = peak.max(value);
            let (band, after) = rest.split_at_mut_checked(*width)?;
            band.fill(value);
            rest = after;
        }
        Some(peak)
    }

    fn line_spectrum(&self, reader: &mut BitReader<'_>, values: &mut [f32]) -> f32 {
        let mut pairs = [0f32; 10];
        for (pair, choices) in pairs.iter_mut().zip(LINE_SPECTRUM) {
            let choice = reader.read(choices.len().ilog2()) as usize;
            *pair = choices.get(choice).copied().unwrap_or(0.0);
        }
        let mut peak = 0f32;
        // A short block's envelope spans the whole band all the same.
        let step = (self.cosines.len() / values.len().max(1)).max(1);
        for (value, cosine) in values.iter_mut().zip(self.cosines.iter().step_by(step)) {
            let mut even = 0.5f32;
            let mut odd = 0.5f32;
            for pair in pairs.chunks_exact(2) {
                odd *= cosine - pair[0];
                even *= cosine - pair[1];
            }
            let power = even * even * (2.0 - cosine) + odd * odd * (2.0 + cosine);
            // The fourth root of its inverse; never of nothing.
            *value = 1.0 / power.max(1e-20).sqrt().sqrt();
            peak = peak.max(*value);
        }
        peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_line_spectrum_reader_gives_finite_values_for_any_bits() {
        let reader = Reader {
            powers: Vec::new(),
            cosines: (0..512)
                .map(|index| (2.0 * (PI * f64::from(index) / 512.0).cos()) as f32)
                .collect(),
        };
        for seed in 0..=255u8 {
            let bytes = [seed, seed.wrapping_mul(31), !seed, seed ^ 0x5A, seed];
            let mut values = [0f32; 512];
            let peak = reader.line_spectrum(&mut BitReader::new(&bytes), &mut values);
            assert!(peak.is_finite() && peak > 0.0);
            assert!(values.iter().all(|value| *value > 0.0 && *value <= peak));
        }
    }
}
