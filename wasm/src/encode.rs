//! AAC encoded a piece at a time for a host that muxes the packets
//! itself (`createAudioEncoder`): planar samples in, raw access units out
//! as each is made, the same as `encode_audio`'s ADTS stream holds for
//! the same samples. An encoder holds a few frames of samples, never the
//! stream.

use std::cell::RefCell;

use sublime::converters::audio::aac_settings;
use sublime::io::aacenc::PacketEncoder;

thread_local! {
    static ENCODERS: RefCell<Vec<Option<PacketEncoder>>> = const { RefCell::new(Vec::new()) };
}

/// The most encoders open at once.
const MOST_ENCODERS: usize = 64;

/// Opens an encoder of `channels` at `sample_rate` with a conversion's
/// `quality`, `bitrate` and `effort`; its number, and its
/// AudioSpecificConfig.
pub fn open(
    sample_rate: u32,
    channels: u32,
    quality: Option<u8>,
    bitrate: Option<u32>,
    effort: Option<sublime::format::Effort>,
) -> Result<(usize, [u8; 2]), String> {
    let options = aac_settings(quality, bitrate, effort);
    let channels = usize::try_from(channels).map_err(|_| "too many channels".to_string())?;
    let encoder = PacketEncoder::new(sample_rate, channels, &options)?;
    let config = encoder.config();
    ENCODERS.with(|encoders| {
        let mut encoders = encoders.borrow_mut();
        match encoders.iter().position(Option::is_none) {
            Some(slot) => {
                encoders[slot] = Some(encoder);
                Ok((slot, config))
            }
            None if encoders.len() < MOST_ENCODERS => {
                encoders.push(Some(encoder));
                Ok((encoders.len() - 1, config))
            }
            None => Err("too many encoders are open; finish or close one".to_string()),
        }
    })
}

/// Each packet behind its length, four bytes little-endian.
fn framed(out: &mut Vec<u8>) -> impl FnMut(&[u8]) + '_ {
    |packet: &[u8]| {
        out.extend_from_slice(&(packet.len() as u32).to_le_bytes());
        out.extend_from_slice(packet);
    }
}

/// Encodes `frames` samples of each channel, a channel after another in
/// `bytes` (32-bit floats, little-endian); the packets made, framed.
pub fn encode(handle: usize, bytes: &[u8], frames: usize, out: &mut Vec<u8>) -> Result<(), String> {
    let planes: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|quad| f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]))
        .collect();
    ENCODERS.with(|encoders| {
        let mut encoders = encoders.borrow_mut();
        let Some(encoder) = encoders.get_mut(handle).and_then(Option::as_mut) else {
            return Err("this encoder is finished or was never opened".to_string());
        };
        encoder.encode(&planes, frames, &mut framed(out))
    })
}

/// Ends the stream: the last packets, framed, and the padding. The
/// encoder is gone afterwards.
pub fn finish(handle: usize, out: &mut Vec<u8>) -> Result<u64, String> {
    let taken =
        ENCODERS.with(|encoders| encoders.borrow_mut().get_mut(handle).and_then(Option::take));
    let Some(mut encoder) = taken else {
        return Err("this encoder is finished or was never opened".to_string());
    };
    Ok(encoder.finish(&mut framed(out)))
}

/// Drops an encoder without finishing its stream.
pub fn close(handle: usize) {
    ENCODERS.with(|encoders| {
        if let Some(slot) = encoders.borrow_mut().get_mut(handle) {
            *slot = None;
        }
    });
}
