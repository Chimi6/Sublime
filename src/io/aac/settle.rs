//! What a stream decodes to when its setup does not say: HE-AAC whose
//! band replication or parametric stereo only the stream shows
//! (implicit signalling, ISO/IEC 14496-3 1.6.5.2), settled from its
//! first frame as the reference decoders settle it.

use super::config::{Config, Signal};
use super::decode::Decoder;

impl Config {
    /// Settles what a stream decodes to from its first raw data block:
    /// band replication the setup did not state is the stream's when
    /// the first frame has its data (and not when it first comes later,
    /// as FFmpeg has it), and a single channel's parametric stereo when
    /// the first frame's band replication carries it. A block that does
    /// not decode leaves the setup as it is.
    pub fn settle(&mut self, block: &[u8]) {
        if !self.unsettled() {
            return;
        }
        let mut trial = self.clone();
        if trial.sbr == Signal::Unstated {
            trial.sbr = Signal::Present;
            trial.extension_rate = Some(trial.sample_rate.saturating_mul(2));
        }
        let Ok(mut decoder) = Decoder::with_config(trial) else {
            return;
        };
        let mut planes = vec![Vec::new(); usize::from(decoder.channels())];
        if decoder.decode(block, &mut planes).is_err() {
            return;
        }
        let (found_sbr, found_ps) = decoder.found();
        if self.sbr == Signal::Unstated {
            if !found_sbr {
                self.sbr = Signal::Absent;
                self.ps = Signal::Absent;
                return;
            }
            self.sbr = Signal::Present;
            self.extension_rate = Some(self.sample_rate.saturating_mul(2));
        }
        if self.ps == Signal::Unstated {
            let mono = self.channels().ok() == Some(1);
            self.ps = if found_ps && mono {
                Signal::Present
            } else {
                Signal::Absent
            };
        }
    }

    /// The setup `setup` describes, settled by the stream's first raw
    /// data block, and restated so that it says so (`explicit`): what a
    /// packet source hands a decoder. The setup as it was when it needs
    /// nothing settled, cannot be read or cannot be restated.
    pub fn settled(setup: &[u8], block: &[u8]) -> Vec<u8> {
        let Ok(mut config) = Config::parse(setup) else {
            return setup.to_vec();
        };
        if !config.unsettled() {
            return setup.to_vec();
        }
        config.settle(block);
        config.explicit().unwrap_or_else(|| setup.to_vec())
    }
}
