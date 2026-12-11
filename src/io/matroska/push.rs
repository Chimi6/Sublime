//! A Matroska or WebM muxer a host pushes encoded chunks into, as a
//! browser's WebCodecs encoders hand them out, and drains as it goes:
//! what is held is one cluster and a short queue that puts the tracks'
//! chunks in order of time, whatever the length of the recording.
//!
//! Tracks are described the way WebCodecs describes them (a codec
//! string, a size or a rate and channel count, and the `description`
//! bytes of a decoder configuration); chunk times are microseconds.

use std::collections::VecDeque;
use std::io;

use super::MatroskaMuxer;
use crate::media::stream::{
    Audio, Codec, Header, Kind, Packet, Track, Video, cannot_hold, rescale,
};

/// Chunk times are microseconds, as WebCodecs counts them.
const TIMESCALE: u32 = 1_000_000;

/// A track's chunks wait for the other tracks' no longer than this many
/// microseconds of its own, or this many bytes: encoders run at
/// different paces, and one may have stopped.
const QUEUE_SPAN: i64 = 2_000_000;
const QUEUE_BYTES: usize = 8 << 20;

/// A track as a WebCodecs decoder configuration describes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackConfig {
    /// `VideoDecoderConfig.codec` or `AudioDecoderConfig.codec`: `vp8`,
    /// `vp09.00.10.08`, `av01.0.04M.08`, `avc1.64001f`, `hvc1...`,
    /// `opus`, `vorbis`, `flac`, `mp4a.40.2`, `mp3`.
    pub codec: String,
    /// `codedWidth` and `codedHeight`, for video.
    pub width: u32,
    pub height: u32,
    /// `sampleRate` and `numberOfChannels`, for audio.
    pub sample_rate: u32,
    pub channels: u16,
    /// `description`: the codec's configuration, where it has one.
    pub description: Vec<u8>,
    /// The start of the track's first key chunk, when the host has it:
    /// an AV1 track given no description takes its configuration from
    /// the sequence header there.
    pub first_chunk: Vec<u8>,
}

/// The track a configuration describes, with its times in microseconds.
pub fn track_of(config: &TrackConfig, number: u32) -> Result<Track, String> {
    let name = config.codec.to_ascii_lowercase();
    let family = name.split('.').next().unwrap_or("");
    let (kind, codec) = match family {
        "vp8" => (Kind::Video, Codec::Vp8),
        "vp9" | "vp09" => (Kind::Video, Codec::Vp9),
        "av1" | "av01" => (Kind::Video, Codec::Av1),
        "avc1" | "avc3" | "h264" => (Kind::Video, Codec::H264),
        "hvc1" | "hev1" | "hevc" => (Kind::Video, Codec::Hevc),
        "opus" => (Kind::Audio, Codec::Opus),
        "vorbis" => (Kind::Audio, Codec::Vorbis),
        "flac" => (Kind::Audio, Codec::Flac),
        "mp4a" | "aac" => (Kind::Audio, Codec::Aac),
        "mp3" => (Kind::Audio, Codec::Mp3),
        _ => {
            return Err(format!(
                "the codec `{}` is not one this muxer knows",
                config.codec
            ));
        }
    };
    let mut track = Track::new(number, kind, codec, TIMESCALE);
    track.private = config.description.clone();
    let needs = |what: &str| {
        format!(
            "a {} track needs its decoder configuration's `description` ({what})",
            config.codec
        )
    };
    match kind {
        Kind::Video => {
            if config.width == 0 || config.height == 0 {
                return Err(format!(
                    "a {} track needs its codedWidth and codedHeight",
                    config.codec
                ));
            }
            track.video = Some(Video {
                width: config.width,
                height: config.height,
                ..Video::default()
            });
            match track.codec {
                Codec::Av1 if track.private.is_empty() => {
                    // Without a sequence header to read, the track is
                    // written with no configuration, as some encoders'
                    // own recorders do.
                    if let Some(record) = super::av1::configuration(&config.first_chunk) {
                        track.private = record;
                    }
                }
                Codec::H264 if track.private.is_empty() => {
                    return Err(needs(
                        "an avcC record: encode with avc: { format: \"avc\" }",
                    ));
                }
                Codec::Hevc if track.private.is_empty() => {
                    return Err(needs(
                        "an hvcC record: encode with hevc: { format: \"hevc\" }",
                    ));
                }
                _ => {}
            }
        }
        _ => {
            if config.sample_rate == 0 || config.channels == 0 {
                return Err(format!(
                    "a {} track needs its sampleRate and numberOfChannels",
                    config.codec
                ));
            }
            track.audio = Some(Audio {
                sample_rate: f64::from(config.sample_rate),
                channels: config.channels,
                bit_depth: 0,
            });
            match track.codec {
                Codec::Opus => {
                    if !track.private.starts_with(b"OpusHead") || track.private.len() < 19 {
                        track.private = opus_head(config.channels, config.sample_rate);
                    }
                    let pre_skip = u16::from_le_bytes([track.private[10], track.private[11]]);
                    track.codec_delay = rescale(i64::from(pre_skip), 1_000_000_000, 48_000) as u64;
                    track.seek_preroll = 80_000_000;
                    // Matroska states the rate Opus decodes at.
                    if let Some(audio) = &mut track.audio {
                        audio.sample_rate = 48_000.0;
                    }
                }
                Codec::Vorbis if track.private.is_empty() => {
                    return Err(needs("the three Vorbis headers, Xiph-laced"));
                }
                Codec::Flac if !track.private.starts_with(b"fLaC") => {
                    return Err(needs("`fLaC` and the stream description block"));
                }
                Codec::Aac if track.private.is_empty() => {
                    return Err(needs(
                        "an AudioSpecificConfig: encode with aac: { format: \"aac\" }",
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(track)
}

/// The identification header of an Opus stream of up to two channels
/// that states no pre-skip: what an encoder that gives no description
/// implies.
fn opus_head(channels: u16, sample_rate: u32) -> Vec<u8> {
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1);
    head.push(channels.min(255) as u8);
    head.extend_from_slice(&0u16.to_le_bytes());
    head.extend_from_slice(&sample_rate.to_le_bytes());
    head.extend_from_slice(&0u16.to_le_bytes());
    head.push(0);
    head
}

struct Queued {
    time: i64,
    duration: Option<u64>,
    keyframe: bool,
    data: Vec<u8>,
}

/// The muxer: `add` chunks, `take` what has been written so far as
/// often as wanted, `finish` once.
pub struct PushMuxer {
    muxer: MatroskaMuxer,
    queues: Vec<VecDeque<Queued>>,
    queued_bytes: Vec<usize>,
    /// Microseconds added to chunk times to make presentation times:
    /// minus each Opus track's pre-skip, so a chunk stamped zero is
    /// written at zero.
    shifts: Vec<i64>,
    output: Vec<u8>,
    /// Bytes handed out by `take` so far.
    taken: u64,
    finished: bool,
}

impl PushMuxer {
    /// Starts a file of `tracks`: the header is written at once.
    pub fn new(webm: bool, tracks: Vec<Track>) -> io::Result<PushMuxer> {
        let shifts = tracks
            .iter()
            .map(|track| -rescale(track.codec_delay as i64, 1_000_000, 1_000_000_000))
            .collect();
        let header = Header {
            tracks,
            ..Header::default()
        };
        let mut muxer = MatroskaMuxer::new(webm);
        let mut output = Vec::new();
        muxer.start(&mut output, &header)?;
        Ok(PushMuxer {
            muxer,
            queues: header.tracks.iter().map(|_| VecDeque::new()).collect(),
            queued_bytes: vec![0; header.tracks.len()],
            shifts,
            output,
            taken: 0,
            finished: false,
        })
    }

    /// Adds one encoded chunk of `track` (counted from zero): its time
    /// and duration in microseconds, whether it is a key frame, its
    /// bytes.
    pub fn add(
        &mut self,
        track: usize,
        timestamp: i64,
        duration: Option<u64>,
        keyframe: bool,
        data: &[u8],
    ) -> io::Result<()> {
        if self.finished {
            return Err(cannot_hold("the muxer is finished"));
        }
        let Some(queue) = self.queues.get_mut(track) else {
            return Err(cannot_hold(format!("the muxer has no track {track}")));
        };
        queue.push_back(Queued {
            time: timestamp,
            duration,
            keyframe,
            data: data.to_vec(),
        });
        self.queued_bytes[track] += data.len();
        self.release(false)
    }

    /// Writes queued chunks in order of time: while every track has one
    /// waiting, or a track has waited long enough, or all of them at
    /// the end.
    fn release(&mut self, all: bool) -> io::Result<()> {
        loop {
            let mut earliest: Option<(usize, i64)> = None;
            let mut every_track_waits = true;
            let mut overdue = false;
            for (index, queue) in self.queues.iter().enumerate() {
                let (Some(first), Some(last)) = (queue.front(), queue.back()) else {
                    every_track_waits = false;
                    continue;
                };
                if earliest.is_none_or(|(_, time)| first.time < time) {
                    earliest = Some((index, first.time));
                }
                overdue |=
                    last.time - first.time > QUEUE_SPAN || self.queued_bytes[index] > QUEUE_BYTES;
            }
            let Some((index, _)) = earliest else {
                return Ok(());
            };
            if !(all || every_track_waits || overdue) {
                return Ok(());
            }
            let Some(chunk) = self.queues[index].pop_front() else {
                return Ok(());
            };
            self.queued_bytes[index] -= chunk.data.len();
            let packet = Packet {
                track: index,
                pts: chunk.time + self.shifts[index],
                dts: None,
                duration: chunk.duration,
                keyframe: chunk.keyframe,
                discard_end: 0,
                data: &chunk.data,
            };
            self.muxer.packet(&mut self.output, &packet)?;
        }
    }

    /// What has been written since the last `take`, and where in the
    /// file it starts.
    pub fn take(&mut self) -> (u64, Vec<u8>) {
        let position = self.taken;
        let bytes = std::mem::take(&mut self.output);
        self.taken += bytes.len() as u64;
        (position, bytes)
    }

    /// Ends the file: the last cluster and the Cues are written (`take`
    /// them), and what is returned goes over the start of the file where
    /// the output can be rewound (each with its position): the Segment's
    /// size, the seek index's entry for the Cues, the duration. A file
    /// left without them still plays; it does not seek as well.
    pub fn finish(&mut self) -> io::Result<Vec<(u64, Vec<u8>)>> {
        if self.finished {
            return Err(cannot_hold("the muxer is finished"));
        }
        self.release(true)?;
        self.finished = true;
        self.muxer.finish(&mut self.output)?;
        let amendments = self.muxer.amendments();
        Ok(amendments
            .into_iter()
            .map(|(position, bytes, _)| (position, bytes))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Source;
    use crate::io::matroska::read_matroska;
    use crate::media::stream::Collect;

    fn configs() -> Vec<TrackConfig> {
        vec![
            TrackConfig {
                codec: "vp09.00.10.08".to_string(),
                width: 320,
                height: 240,
                ..TrackConfig::default()
            },
            TrackConfig {
                codec: "opus".to_string(),
                sample_rate: 48_000,
                channels: 2,
                description: b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0".to_vec(),
                ..TrackConfig::default()
            },
        ]
    }

    #[test]
    fn chunks_pushed_out_of_step_are_written_in_order() {
        let tracks: Vec<Track> = configs()
            .iter()
            .enumerate()
            .map(|(index, config)| track_of(config, index as u32 + 1).unwrap())
            .collect();
        let mut muxer = PushMuxer::new(true, tracks).unwrap();
        let mut file = Vec::new();
        // A second of video arrives before any audio, as encoders do.
        for frame in 0..90i64 {
            let key = frame % 30 == 0;
            muxer
                .add(0, frame * 33_333, Some(33_333), key, &[frame as u8; 50])
                .unwrap();
            if frame >= 30 {
                for packet in 0..2 {
                    let time = ((frame - 30) * 2 + packet) * 20_000;
                    muxer
                        .add(1, time, Some(20_000), true, &[0xF8, 1, 2])
                        .unwrap();
                }
            }
            let (position, bytes) = muxer.take();
            assert_eq!(position, file.len() as u64);
            file.extend_from_slice(&bytes);
        }
        let patches = muxer.finish().unwrap();
        file.extend_from_slice(&muxer.take().1);
        assert!(muxer.add(0, 0, None, true, &[0]).is_err());
        // Without the patches the file reads, with no duration.
        let read = |bytes: &[u8]| {
            let mut cursor = std::io::Cursor::new(bytes);
            let mut source = Source::seekable(&mut cursor);
            let mut collect = Collect::default();
            read_matroska(&mut source, &mut collect).unwrap();
            collect
        };
        let unpatched = read(&file);
        assert_eq!(unpatched.header.duration, None);
        assert_eq!(unpatched.packets.len(), 90 + 120);
        for (position, bytes) in patches {
            let position = position as usize;
            file[position..position + bytes.len()].copy_from_slice(&bytes);
        }
        let collect = read(&file);
        assert_eq!(collect.header.tracks.len(), 2);
        let duration = collect.header.duration.unwrap();
        assert!(
            (2_999_000_000..=3_000_000_000).contains(&duration),
            "{duration}"
        );
        // In order of time across the tracks.
        let times: Vec<i64> = collect
            .packets
            .iter()
            .map(|packet| collect.header.tracks[packet.track].to_nanoseconds(packet.pts))
            .collect();
        let video: Vec<i64> = collect
            .packets
            .iter()
            .zip(&times)
            .filter(|(packet, _)| packet.track == 0)
            .map(|(_, time)| *time)
            .collect();
        assert_eq!(video[1], 33_000_000);
        // Audio stamped zero is written at zero and presented a
        // pre-skip earlier.
        let first_audio = collect
            .packets
            .iter()
            .position(|packet| packet.track == 1)
            .unwrap();
        assert_eq!(times[first_audio], -6_500_000);
        let mut block_times = Vec::new();
        for (packet, time) in collect.packets.iter().zip(&times) {
            let delay = collect.header.tracks[packet.track].codec_delay as i64;
            block_times.push(time + delay);
        }
        // The queue lets a track run at most two seconds ahead.
        let mut latest = 0i64;
        for time in block_times {
            assert!(time >= latest - 2_100_000_000, "{time} after {latest}");
            latest = latest.max(time);
        }
    }

    #[test]
    fn configurations_say_what_they_lack() {
        let mut config = TrackConfig {
            codec: "avc1.64001f".to_string(),
            width: 640,
            height: 480,
            ..TrackConfig::default()
        };
        assert!(track_of(&config, 1).unwrap_err().contains("avcC"));
        config.description = vec![1, 100, 0, 31];
        let track = track_of(&config, 1).unwrap();
        assert_eq!(track.codec, Codec::H264);
        assert!(PushMuxer::new(true, vec![track.clone()]).is_err());
        assert!(PushMuxer::new(false, vec![track]).is_ok());
        let opus = TrackConfig {
            codec: "opus".to_string(),
            sample_rate: 48_000,
            channels: 1,
            ..TrackConfig::default()
        };
        let track = track_of(&opus, 1).unwrap();
        assert_eq!(&track.private[..8], b"OpusHead");
        assert_eq!(track.codec_delay, 0);
        assert!(track_of(&TrackConfig::default(), 1).is_err());
    }
}
