//! One Opus stream (RFC 6716, section 4): its packets' frames through
//! SILK, CELT or both, with the redundant CELT frames that smooth a
//! switch between them (`opus_decode_frame` of the reference decoder).

use super::celt::{Celt, MAX_FRAME, Shape};
use super::packet::{Bandwidth, Mode, Packet};
use super::range::RangeDecoder;
use super::silk::{Layout, MAX_OUTPUT, Silk};
use super::tables::CELT_WINDOW;

/// 2.5 ms at 48 kHz: the cross-fade of a switch.
const FADE: usize = 120;
/// 5 ms at 48 kHz: a redundant frame.
const REDUNDANT: usize = 240;

/// What a stream's decoder says of a packet it could not decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    /// The packet's framing is broken.
    Invalid,
}

pub struct Stream {
    channels: usize,
    celt: Celt,
    silk: Silk,
    previous_mode: Option<Mode>,
    previous_redundancy: bool,
    final_range: u32,
    /// Frames that needed what this decoder leaves out: concealment of
    /// a lost or empty frame, or of a switch between modes made
    /// without a redundant frame.
    pub concealed: u64,
    silk_output: [[f32; MAX_OUTPUT]; 2],
}

impl Stream {
    pub fn new(channels: usize) -> Stream {
        let channels = channels.clamp(1, 2);
        Stream {
            channels,
            celt: Celt::new(channels),
            silk: Silk::new(channels),
            previous_mode: None,
            previous_redundancy: false,
            final_range: 0,
            concealed: 0,
            silk_output: [[0.0; MAX_OUTPUT]; 2],
        }
    }

    pub fn reset(&mut self) {
        self.celt.reset();
        self.silk.reset();
        self.previous_mode = None;
        self.previous_redundancy = false;
        self.final_range = 0;
    }

    /// The range coder's state after the last frame, mixed with the
    /// redundant frame's: what an encoder reports, for checking.
    pub fn final_range(&self) -> u32 {
        self.final_range
    }

    /// Decodes a packet (or, `self_delimited`, the first stream of a
    /// multistream packet) into `out`, interleaved by this stream's
    /// channels. Returns the samples a channel and the bytes taken.
    pub fn decode(
        &mut self,
        data: &[u8],
        self_delimited: bool,
        out: &mut Vec<f32>,
    ) -> Result<(usize, usize), StreamError> {
        let packet = Packet::parse(data, self_delimited).map_err(|_| StreamError::Invalid)?;
        let frame_samples = packet.toc.frame_samples;
        let total = frame_samples * packet.count;
        out.clear();
        out.resize(total * self.channels, 0.0);
        for index in 0..packet.count {
            let (start, length) = packet.frames[index];
            let frame = &data[start..start + length];
            let at = index * frame_samples * self.channels;
            let pcm = &mut out[at..at + frame_samples * self.channels];
            self.decode_frame(frame, &packet, pcm);
        }
        Ok((total, packet.length))
    }

    fn decode_frame(&mut self, data: &[u8], packet: &Packet, pcm: &mut [f32]) {
        let toc = packet.toc;
        let mode = toc.mode;
        let frame_samples = toc.frame_samples;
        let channels = self.channels;
        let stream_channels = if toc.stereo { 2 } else { 1 };
        if data.len() <= 1 {
            // An empty frame asks for concealment, which is left out:
            // it is silence here.
            pcm.fill(0.0);
            self.concealed += 1;
            self.final_range = 0;
            return;
        }
        let mut range = RangeDecoder::new(data);
        let mut length = data.len();
        let switching = match self.previous_mode {
            Some(previous) => {
                (mode == Mode::Celt && previous != Mode::Celt && !self.previous_redundancy)
                    || (mode != Mode::Celt && previous == Mode::Celt)
            }
            None => false,
        };
        // SILK.
        if mode != Mode::Celt {
            if self.previous_mode == Some(Mode::Celt) {
                self.silk.reset();
            }
            let rate_khz = match (mode, toc.bandwidth) {
                (Mode::Silk, Bandwidth::Narrow) => 8,
                (Mode::Silk, Bandwidth::Medium) => 12,
                _ => 16,
            };
            let layout = Layout {
                channels: stream_channels,
                rate_khz,
                duration_ms: (frame_samples / 48).max(10),
            };
            let mut decoded = 0;
            let mut first = true;
            while decoded < frame_samples {
                let produced = self
                    .silk
                    .decode(&mut range, layout, first, &mut self.silk_output);
                if produced == 0 {
                    break;
                }
                first = false;
                let end = (decoded + produced).min(frame_samples);
                for sample in decoded..end {
                    for channel in 0..channels {
                        pcm[sample * channels + channel] =
                            self.silk_output[channel][sample - decoded];
                    }
                }
                decoded = end;
            }
        } else {
            pcm.fill(0.0);
        }
        // A redundant CELT frame, which says it ends or starts CELT.
        let mut redundancy = false;
        let mut celt_to_silk = false;
        let mut redundant_bytes = 0usize;
        let extra = if mode == Mode::Hybrid { 20 } else { 0 };
        if mode != Mode::Celt && range.tell() + 17 + extra <= 8 * length as i32 {
            redundancy = if mode == Mode::Hybrid {
                range.bit_logp(12)
            } else {
                true
            };
            if redundancy {
                celt_to_silk = range.bit_logp(1);
                redundant_bytes = if mode == Mode::Hybrid {
                    range.uint(256) as usize + 2
                } else {
                    length.saturating_sub(((range.tell() + 7) >> 3) as usize)
                };
                if redundant_bytes > length
                    || (length - redundant_bytes) * 8 < range.tell() as usize
                {
                    length = 0;
                    redundant_bytes = 0;
                    redundancy = false;
                } else {
                    length -= redundant_bytes;
                }
                range.shrink(redundant_bytes);
            }
        }
        let start_band = if mode != Mode::Celt { 17 } else { 0 };
        let end_band = match toc.bandwidth {
            Bandwidth::Narrow => 13,
            Bandwidth::Medium | Bandwidth::Wide => 17,
            Bandwidth::SuperWide => 19,
            Bandwidth::Full => 21,
        };
        let switching = switching && !redundancy;
        if switching {
            // The reference fades in from a concealed frame of the old
            // mode here; without concealment the new mode starts cold.
            self.concealed += 1;
        }
        let redundant_frame = &data[length..length + redundant_bytes];
        let mut redundant_audio = [0f32; 2 * REDUNDANT];
        let mut redundant_range = 0u32;
        if redundancy && celt_to_silk {
            redundant_range = self.decode_redundant(
                redundant_frame,
                stream_channels,
                end_band,
                &mut redundant_audio,
            );
        }
        if mode != Mode::Silk {
            let size_shift = match frame_samples.min(MAX_FRAME) {
                120 => 0,
                240 => 1,
                480 => 2,
                _ => 3,
            };
            let changed = self.previous_mode.is_some_and(|previous| previous != mode);
            if changed && !self.previous_redundancy {
                self.celt.reset();
            }
            let shape = Shape {
                size_shift,
                stream_channels,
                start: start_band,
                end: end_band,
            };
            let mut celt_pcm = [0f32; 2 * MAX_FRAME];
            let celt_samples = 120 << size_shift;
            let celt_out = &mut celt_pcm[..celt_samples * channels];
            self.celt.decode(&mut range, shape, celt_out);
            for (target, value) in pcm.iter_mut().zip(celt_out.iter()) {
                *target += value;
            }
        } else if self.previous_mode == Some(Mode::Hybrid)
            && !(redundancy && celt_to_silk && self.previous_redundancy)
        {
            // From hybrid to SILK: the transform fades out on a frame
            // of silence.
            let silence = [0xFFu8, 0xFF];
            let mut silent_range = RangeDecoder::new(&silence);
            let shape = Shape {
                size_shift: 0,
                stream_channels,
                start: 0,
                end: end_band,
            };
            let mut faded = [0f32; 2 * FADE];
            self.celt
                .decode(&mut silent_range, shape, &mut faded[..FADE * channels]);
            for (target, value) in pcm.iter_mut().zip(faded[..FADE * channels].iter()) {
                *target += value;
            }
        }
        if redundancy && !celt_to_silk {
            self.celt.reset();
            redundant_range = self.decode_redundant(
                redundant_frame,
                stream_channels,
                end_band,
                &mut redundant_audio,
            );
            let at = channels * (frame_samples.saturating_sub(FADE));
            if frame_samples >= FADE {
                let mut faded = [0f32; 2 * FADE];
                let tail = &pcm[at..at + FADE * channels];
                let incoming = &redundant_audio[channels * FADE..channels * 2 * FADE];
                fade(tail, incoming, &mut faded[..FADE * channels], channels);
                pcm[at..at + FADE * channels].copy_from_slice(&faded[..FADE * channels]);
            }
        }
        if redundancy
            && celt_to_silk
            && (self.previous_mode != Some(Mode::Silk) || self.previous_redundancy)
        {
            let lead = (FADE * channels).min(pcm.len());
            pcm[..lead].copy_from_slice(&redundant_audio[..lead]);
            if pcm.len() >= 2 * FADE * channels {
                let mut faded = [0f32; 2 * FADE];
                let outgoing = &redundant_audio[channels * FADE..channels * 2 * FADE];
                let current = &pcm[lead..lead + FADE * channels];
                fade(outgoing, current, &mut faded[..FADE * channels], channels);
                pcm[lead..lead + FADE * channels].copy_from_slice(&faded[..FADE * channels]);
            }
        }
        self.final_range = range.range() ^ redundant_range;
        self.previous_mode = Some(mode);
        self.previous_redundancy = redundancy && !celt_to_silk;
    }

    /// A 5 ms CELT frame of the whole band from its own bytes; returns
    /// its final range.
    fn decode_redundant(
        &mut self,
        frame: &[u8],
        stream_channels: usize,
        end_band: usize,
        out: &mut [f32; 2 * REDUNDANT],
    ) -> u32 {
        let mut range = RangeDecoder::new(frame);
        let shape = Shape {
            size_shift: 1,
            stream_channels,
            start: 0,
            end: end_band,
        };
        let channels = self.channels;
        self.celt
            .decode(&mut range, shape, &mut out[..REDUNDANT * channels]);
        self.celt.final_range()
    }
}

/// Fades from `outgoing` to `incoming` over 2.5 ms on the square of the
/// CELT window.
fn fade(outgoing: &[f32], incoming: &[f32], out: &mut [f32], channels: usize) {
    for (at, window) in CELT_WINDOW.iter().enumerate().take(FADE) {
        let weight = window * window;
        for channel in 0..channels {
            let index = at * channels + channel;
            out[index] = weight * incoming[index] + (1.0 - weight) * outgoing[index];
        }
    }
}
