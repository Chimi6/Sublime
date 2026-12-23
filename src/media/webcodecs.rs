//! Tracks from what a browser's WebCodecs encoders hand over: the
//! `decoderConfig` that comes with an encoder's first output
//! (`VideoDecoderConfig`, `AudioDecoderConfig`) names a codec with a
//! string and carries the codec's record in `description`. Those are the
//! model's own forms, so a config becomes a `Track` almost field for
//! field, and the encoder's chunks are the track's packets as they are.

use super::configs;
use super::{Audio, Codec, MediaError, Track, TrackKind, Video};

/// The fields of a `VideoDecoderConfig` or an `AudioDecoderConfig` a
/// muxer needs. Those of the other kind stay zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecoderConfig<'a> {
    /// The codec string (`avc1.64001f`, `mp4a.40.2`, `opus`).
    pub codec: &'a str,
    /// `description`, or empty when the config has none.
    pub description: &'a [u8],
    /// `codedWidth` and `codedHeight`.
    pub width: u32,
    pub height: u32,
    /// Degrees clockwise the picture is to be turned for showing
    /// (`rotation` of a `VideoFrame`'s metadata): 0, 90, 180 or 270.
    pub rotation: u16,
    /// `sampleRate` and `numberOfChannels`.
    pub sample_rate: u32,
    pub channels: u16,
}

/// The timescale a video track is given when none is asked for: one
/// that holds the frame rates in use, and a microsecond timestamp to
/// within six microseconds.
pub const VIDEO_TIMESCALE: u32 = 90_000;

/// The track a decoder config describes. Timestamps are counted in
/// `timescale` when it is given; otherwise in the sample rate for audio
/// (a frame is then a whole number of ticks) and `VIDEO_TIMESCALE` for
/// video.
pub fn track(config: &DecoderConfig<'_>, timescale: Option<u32>) -> Result<Track, MediaError> {
    let Some(codec) = Codec::from_webcodecs(config.codec) else {
        return Err(MediaError::unsupported(format!(
            "'{}' is not a codec string this muxer knows (avc1, hvc1, hev1, av01, vp09, vp8, mp4a, opus, flac, alac, mp3)",
            config.codec
        )));
    };
    let is_video = matches!(
        codec,
        Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp9 | Codec::Vp8
    );
    let mut description = config.description.to_vec();
    if is_video {
        if config.width == 0 || config.height == 0 {
            return Err(MediaError::malformed(
                "a video track needs its size (codedWidth and codedHeight)",
            ));
        }
        if !matches!(config.rotation, 0 | 90 | 180 | 270) {
            return Err(MediaError::malformed("a rotation is 0, 90, 180 or 270"));
        }
        match codec {
            // Without a record the chunks are Annex B, which MP4 does
            // not hold.
            Codec::H264 | Codec::Hevc if description.is_empty() => {
                return Err(MediaError::unsupported(format!(
                    "the {} config has no description: configure the encoder for the '{}' bitstream format (not Annex B), and pass the decoderConfig its output comes with",
                    codec.name(),
                    if codec == Codec::H264 { "avc" } else { "hevc" }
                )));
            }
            Codec::Vp9 if description.is_empty() => {
                description =
                    configs::vp9_record(&config.codec.to_ascii_lowercase()).unwrap_or_default();
            }
            _ => {}
        }
        let mut track = Track::new(
            1,
            TrackKind::Video,
            codec,
            timescale.unwrap_or(VIDEO_TIMESCALE),
        );
        track.config = description;
        track.video = Some(Video {
            width: config.width,
            height: config.height,
            rotation: config.rotation,
            ..Video::default()
        });
        return Ok(track);
    }
    if config.sample_rate == 0 || config.channels == 0 {
        return Err(MediaError::malformed(
            "an audio track needs its sampleRate and numberOfChannels",
        ));
    }
    match codec {
        Codec::Aac if description.is_empty() => {
            description = configs::aac_config(config.sample_rate, config.channels).ok_or_else(|| {
                MediaError::unsupported(
                    "the AAC config has no description, and none can be made for its sample rate and channels",
                )
            })?;
        }
        Codec::Flac | Codec::Alac if description.is_empty() => {
            return Err(MediaError::malformed(format!(
                "the {} config has no description",
                codec.name()
            )));
        }
        _ => {}
    }
    // Opus is always decoded at 48 kHz, and timed in it.
    let ticks = if codec == Codec::Opus {
        48_000
    } else {
        config.sample_rate
    };
    let mut track = Track::new(1, TrackKind::Audio, codec, timescale.unwrap_or(ticks));
    track.config = description;
    track.audio = Some(Audio {
        sample_rate: config.sample_rate,
        channels: config.channels,
        bits: 16,
    });
    Ok(track)
}

/// A timestamp in microseconds (a chunk's `timestamp`) in a timescale.
pub fn ticks(micros: f64, timescale: u32) -> Option<i64> {
    let ticks = (micros * f64::from(timescale) / 1e6).round();
    (ticks.is_finite() && ticks.abs() < 9e18).then_some(ticks as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configs_become_tracks() {
        let video = DecoderConfig {
            codec: "avc1.64001f",
            description: &[1, 100, 0, 31],
            width: 1280,
            height: 720,
            ..DecoderConfig::default()
        };
        let made = track(&video, None).unwrap();
        assert_eq!(
            (made.kind, made.codec.clone(), made.timescale),
            (TrackKind::Video, Codec::H264, 90_000)
        );
        assert_eq!(made.config, [1, 100, 0, 31]);
        let annex_b = DecoderConfig {
            description: &[],
            ..video.clone()
        };
        assert!(track(&annex_b, None).is_err());
        let vp9 = DecoderConfig {
            codec: "vp09.00.10.08",
            description: &[],
            ..video.clone()
        };
        assert_eq!(track(&vp9, Some(1_000_000)).unwrap().config.len(), 8);
        let aac = DecoderConfig {
            codec: "mp4a.40.2",
            sample_rate: 48_000,
            channels: 2,
            ..DecoderConfig::default()
        };
        let made = track(&aac, None).unwrap();
        assert_eq!(
            (made.timescale, made.config.as_slice()),
            (48_000, &[0x11, 0x90][..])
        );
        let opus = DecoderConfig {
            codec: "opus",
            sample_rate: 44_100,
            channels: 1,
            ..DecoderConfig::default()
        };
        assert_eq!(track(&opus, None).unwrap().timescale, 48_000);
        assert!(
            track(
                &DecoderConfig {
                    codec: "theora",
                    ..video
                },
                None
            )
            .is_err()
        );
        assert!(
            track(
                &DecoderConfig {
                    codec: "opus",
                    ..DecoderConfig::default()
                },
                None
            )
            .is_err()
        );
        assert_eq!(ticks(33_333.0, 90_000), Some(3000));
        assert_eq!(ticks(f64::NAN, 90_000), None);
    }
}
