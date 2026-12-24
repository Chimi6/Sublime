//! A Matroska or WebM muxer a host pushes encoded chunks into, as a
//! browser's WebCodecs encoders hand them out, and drains as it goes:
//! what is held is one cluster and a short queue that puts the tracks'
//! chunks in order of time, whatever the length of the recording.
//!
//! Tracks are the shared model's (`media::Track`, as
//! `media::webcodecs::track` makes them from a WebCodecs decoder
//! configuration: a codec string, a size or a rate and channel count,
//! and the `description` bytes); chunk times are microseconds.

use std::collections::VecDeque;
use std::io;

use super::MatroskaMuxer;
use crate::audio::Metadata;
use crate::io::subtitle::{self, Cue, Dialect, Loss, Lost};
use crate::media::stream::bridge;
use crate::media::stream::{Chapter, Codec, Header, Kind, Packet, Track, cannot_hold, rescale};

/// Chunk times are microseconds, as WebCodecs counts them.
const TIMESCALE: u32 = 1_000_000;

/// A track's chunks wait for the other tracks' no longer than this many
/// microseconds of its own, or this many bytes: encoders run at
/// different paces, and one may have stopped.
const QUEUE_SPAN: i64 = 2_000_000;
const QUEUE_BYTES: usize = 8 << 20;

/// The chunks of a sound track held back until more come: an encoder's
/// padding is known only at its end, and is said by the last chunk it
/// leaves something of (it may fill the one after, and more than one is
/// room for a copied run's margin).
const HELD_SOUND: usize = 2;

/// The track this muxer writes for a track of the shared model, as
/// `media::webcodecs::track` makes one from a WebCodecs decoder
/// configuration: the same codec, size or rate, and configuration, with
/// its times in microseconds. Refused: a codec Matroska has no name
/// for, one WebM does not hold (`webm`), and a track without the
/// configuration its codec cannot be written without.
pub fn track_from(shared: &crate::media::Track, number: u32, webm: bool) -> Result<Track, String> {
    let mut losses = Vec::new();
    let Some((mut track, _)) = bridge::stream_track(shared, TIMESCALE, &mut losses) else {
        return Err(format!(
            "a {} track is not one this muxer writes",
            shared.codec.name()
        ));
    };
    track.id = number;
    track.timescale = TIMESCALE;
    if !super::holds(&track, webm) {
        let held = if webm {
            "WebM does not hold it (it holds VP8, VP9, AV1, Opus, Vorbis and WebVTT)"
        } else {
            "Matroska has no name for it"
        };
        return Err(format!("{}: {held}", track.describe()));
    }
    let needs = |what: &str| {
        format!(
            "a {} track needs its decoder configuration's `description` ({what})",
            track.codec.name()
        )
    };
    match track.codec {
        Codec::Opus => {
            let (channels, rate) = shared
                .audio
                .map_or((2, 48_000), |audio| (audio.channels, audio.sample_rate));
            if !track.private.starts_with(b"OpusHead") || track.private.len() < 19 {
                track.private = opus_head(channels, rate);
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
        Codec::H264 | Codec::Hevc | Codec::Aac if track.private.is_empty() => {
            return Err(needs("the codec's configuration record"));
        }
        _ => {}
    }
    // What a lossy codec decodes to is its decoder's affair.
    if let Some(audio) = &mut track.audio
        && track.codec != Codec::Flac
    {
        audio.bit_depth = 0;
    }
    Ok(track)
}

/// Gives an Opus track an encoder's delay of `samples` (at 48 kHz): its
/// `OpusHead` states it as the pre-skip, and its CodecDelay is set to
/// it, so players drop it and sound starts with picture. Nothing for
/// another codec.
pub fn set_pre_skip(track: &mut Track, samples: u16) {
    if track.codec != Codec::Opus || track.private.len() < 12 {
        return;
    }
    track.private[10..12].copy_from_slice(&samples.to_le_bytes());
    track.codec_delay = rescale(i64::from(samples), 1_000_000_000, 48_000) as u64;
}

/// Gives a sound track an encoder's delay of `samples` at `rate`: Opus's
/// as `set_pre_skip` does, any other codec's as its CodecDelay alone. A
/// player that reads it drops the delay, and sound starts with picture.
pub fn set_delay(track: &mut Track, samples: u64, rate: u32) {
    let rate = u64::from(rate.max(1));
    let samples = i64::try_from(samples).unwrap_or(i64::MAX);
    if track.codec == Codec::Opus {
        let samples = rescale(samples, 48_000, rate);
        set_pre_skip(track, samples.clamp(0, i64::from(u16::MAX)) as u16);
    } else if track.kind == Kind::Audio {
        track.codec_delay = rescale(samples, 1_000_000_000, rate).max(0) as u64;
    }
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
    /// minus each sound track's codec delay, so a chunk stamped zero is
    /// written at zero.
    shifts: Vec<i64>,
    /// The chunks each track holds back (`HELD_SOUND`).
    held: Vec<usize>,
    /// What each track's last chunk is to lose of its end, in
    /// microseconds (`finish`).
    discard: Vec<u64>,
    /// How long each track's last written chunk lasted.
    lasted: Vec<u64>,
    /// The form of each subtitle track's cues. They wait for the other
    /// tracks' chunks, which do not wait for them.
    texts: Vec<Option<Dialect>>,
    /// The time each track's last cue starts at.
    last_cue: Vec<i64>,
    lost: Lost,
    output: Vec<u8>,
    /// Bytes handed out by `take` so far.
    taken: u64,
    finished: bool,
}

impl PushMuxer {
    /// Starts a file of `tracks` with `metadata` for its tags: the
    /// header is written at once.
    pub fn new(webm: bool, tracks: Vec<Track>, metadata: Metadata) -> io::Result<PushMuxer> {
        PushMuxer::with_chapters(webm, tracks, metadata, Vec::new())
    }

    /// `new`, with named points of the file, which the header holds.
    pub fn with_chapters(
        webm: bool,
        tracks: Vec<Track>,
        metadata: Metadata,
        chapters: Vec<Chapter>,
    ) -> io::Result<PushMuxer> {
        let shifts = tracks
            .iter()
            .map(|track| -rescale(track.codec_delay as i64, 1_000_000, 1_000_000_000))
            .collect();
        let held = tracks
            .iter()
            .map(|track| match track.kind {
                Kind::Audio => HELD_SOUND,
                _ => 0,
            })
            .collect();
        let header = Header {
            tracks,
            metadata,
            chapters,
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
            held,
            discard: vec![0; header.tracks.len()],
            lasted: vec![0; header.tracks.len()],
            texts: header
                .tracks
                .iter()
                .map(|track| track.codec.dialect())
                .collect(),
            last_cue: vec![i64::MIN; header.tracks.len()],
            lost: Lost::default(),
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

    /// Takes a cue of subtitle track `track`, its times in microseconds
    /// on the other tracks' clock, in order of their start. It is
    /// written among the other tracks' chunks of its time; a cue given
    /// after them goes where the file is then.
    pub fn add_cue(&mut self, track: usize, cue: &Cue) -> io::Result<()> {
        if self.finished {
            return Err(cannot_hold("the muxer is finished"));
        }
        let Some(dialect) = self.texts.get(track).copied().flatten() else {
            return Err(cannot_hold(format!("there is no subtitle track {track}")));
        };
        if cue.start.abs() > subtitle::LATEST || cue.end.abs() > subtitle::LATEST {
            return Err(cannot_hold("a subtitle cue's time is out of range"));
        }
        self.lost.next_cue();
        let start = cue.start.max(0);
        let blank = cue.runs.iter().all(|run| run.text.trim().is_empty());
        if blank || cue.end <= start {
            self.lost.mark(Loss::Empty);
            return Ok(());
        }
        if start < self.last_cue[track] {
            return Err(cannot_hold(
                "a subtitle cue starts before the one given last: cues come in order of their start",
            ));
        }
        self.last_cue[track] = start;
        let data = subtitle::encode(dialect, cue, &mut self.lost);
        self.queued_bytes[track] += data.len();
        self.queues[track].push_back(Queued {
            time: start,
            // Shown for a millisecond at the least: what a block says.
            duration: Some((cue.end - start).max(1000) as u64),
            keyframe: true,
            data,
        });
        Ok(())
    }

    /// What the subtitles lost on their way in.
    pub fn losses(&self) -> Vec<String> {
        self.lost.sentences()
    }

    /// Writes queued chunks in order of time: while every track has one
    /// waiting, or a track has waited long enough, or all of them at
    /// the end.
    fn release(&mut self, all: bool) -> io::Result<()> {
        loop {
            let mut earliest: Option<(usize, i64)> = None;
            let mut every_track_waits = true;
            let mut overdue = false;
            let mut earliest_cue: Option<(usize, i64)> = None;
            for (index, queue) in self.queues.iter().enumerate() {
                if self.texts[index].is_some() {
                    if let Some(first) = queue.front()
                        && earliest_cue.is_none_or(|(_, time)| first.time < time)
                    {
                        earliest_cue = Some((index, first.time));
                    }
                    continue;
                }
                let (Some(first), Some(last)) = (queue.front(), queue.back()) else {
                    every_track_waits = false;
                    continue;
                };
                every_track_waits &= queue.len() > self.held[index];
                if earliest.is_none_or(|(_, time)| first.time < time) {
                    earliest = Some((index, first.time));
                }
                overdue |=
                    last.time - first.time > QUEUE_SPAN || self.queued_bytes[index] > QUEUE_BYTES;
            }
            let index = match (earliest, earliest_cue) {
                (Some(_), _) if !(all || every_track_waits || overdue) => return Ok(()),
                (Some((_, time)), Some((cue, shown))) if shown <= time => cue,
                (Some((index, _)), _) => index,
                (None, Some((cue, _))) if all => cue,
                _ => return Ok(()),
            };
            let Some(chunk) = self.queues[index].pop_front() else {
                return Ok(());
            };
            self.queued_bytes[index] -= chunk.data.len();
            // How long a chunk lasts is said by the next one's time, or
            // by itself, or by the one before it.
            let lasts = self.queues[index]
                .front()
                .filter(|_| self.texts[index].is_none())
                .and_then(|next| u64::try_from(next.time - chunk.time).ok())
                .filter(|gap| *gap > 0)
                .or(chunk.duration)
                .unwrap_or(self.lasted[index]);
            self.lasted[index] = lasts;
            let discard_end = if self.queues[index].is_empty() {
                std::mem::take(&mut self.discard[index]).min(lasts)
            } else {
                0
            };
            let packet = Packet {
                track: index,
                pts: chunk.time + self.shifts[index],
                dts: None,
                duration: chunk.duration.or((discard_end > 0).then_some(lasts)),
                keyframe: chunk.keyframe,
                discard_end,
                data: &chunk.data,
                origin: None,
            };
            self.muxer.packet(&mut self.output, &packet)?;
        }
    }

    /// Leaves the last `padding` microseconds of sound track `track` out
    /// of what plays, before `finish`: chunks that are nothing else are
    /// not written, and the last one written says the rest
    /// (DiscardPadding). `false` when it could not all be said, since
    /// the chunks it lies in were written already.
    pub fn cut_end(&mut self, track: usize, padding: u64) -> bool {
        let Some(queue) = self.queues.get_mut(track) else {
            return false;
        };
        let mut left = padding;
        while left > 0 {
            let Some(last) = queue.back() else {
                return false;
            };
            let before = queue.len().checked_sub(2).and_then(|at| queue.get(at));
            let gap = before.and_then(|before| u64::try_from(last.time - before.time).ok());
            let lasts = last.duration.or(gap).unwrap_or(self.lasted[track]);
            // Times are whole microseconds: one short of the chunk's
            // length is the chunk.
            if lasts == 0 || left + 1 < lasts {
                break;
            }
            left = left.saturating_sub(lasts);
            if let Some(dropped) = queue.pop_back() {
                self.queued_bytes[track] -= dropped.data.len();
            }
        }
        if left > 0 && queue.is_empty() {
            return false;
        }
        self.discard[track] = left;
        true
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

    use crate::media::webcodecs::{self, DecoderConfig};

    /// The track a decoder configuration describes, as the module
    /// makes it.
    fn track_of(config: &DecoderConfig<'_>, number: u32, webm: bool) -> Result<Track, String> {
        let shared = webcodecs::track(config, None).map_err(|error| error.to_string())?;
        track_from(&shared, number, webm)
    }

    fn configs() -> Vec<DecoderConfig<'static>> {
        vec![
            DecoderConfig {
                codec: "vp09.00.10.08",
                width: 320,
                height: 240,
                ..DecoderConfig::default()
            },
            DecoderConfig {
                codec: "opus",
                sample_rate: 48_000,
                channels: 2,
                description: b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0",
                ..DecoderConfig::default()
            },
        ]
    }

    #[test]
    fn chunks_pushed_out_of_step_are_written_in_order() {
        let tracks: Vec<Track> = configs()
            .iter()
            .enumerate()
            .map(|(index, config)| track_of(config, index as u32 + 1, true).unwrap())
            .collect();
        // The codec string's profile, level and depth are written as
        // WebM's list of VP9 features.
        assert_eq!(tracks[0].private, [1, 1, 0, 2, 1, 10, 3, 1, 8, 4, 1, 1]);
        let mut muxer = PushMuxer::new(true, tracks, Metadata::default()).unwrap();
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

    /// The sound of `count` AAC packets of 1,024 samples at 48 kHz, the
    /// first priming, the last `padding` samples cut.
    fn padded(count: i64, padding: u64) -> (Collect, bool) {
        let config = DecoderConfig {
            codec: "mp4a.40.2",
            sample_rate: 48_000,
            channels: 1,
            description: &[0x11, 0x88],
            ..DecoderConfig::default()
        };
        let mut track = track_of(&config, 1, false).unwrap();
        set_delay(&mut track, 1024, 48_000);
        assert_eq!(track.codec_delay, 21_333_333);
        let mut muxer = PushMuxer::new(false, vec![track], Metadata::default()).unwrap();
        for index in 0..count {
            let time = rescale(index * 1024, 1_000_000, 48_000);
            muxer.add(0, time, None, true, &[index as u8; 9]).unwrap();
        }
        let micros = rescale(padding as i64, 1_000_000, 48_000) as u64;
        let said = muxer.cut_end(0, micros);
        muxer.finish().unwrap();
        let bytes = muxer.take().1;
        let mut cursor = std::io::Cursor::new(&bytes);
        let mut collect = Collect::default();
        read_matroska(&mut Source::seekable(&mut cursor), &mut collect).unwrap();
        (collect, said)
    }

    #[test]
    fn aac_states_its_delay_and_its_padding() {
        for (padding, packets, left) in [
            (0, 20, 0),
            (375, 20, 375),
            (1023, 20, 1023),
            (1024, 19, 0),
            (1500, 19, 476),
        ] {
            let (collect, said) = padded(20, padding);
            assert!(said, "{padding}");
            assert_eq!(collect.packets.len(), packets, "{padding}");
            let track = &collect.header.tracks[0];
            let last = collect.packets.last().unwrap();
            let scale = u64::from(track.timescale);
            let samples = rescale(last.discard_end as i64, 48_000, scale);
            assert_eq!(samples, left, "{padding}");
            let first = track.to_nanoseconds(collect.packets[0].pts);
            assert!((first + 21_333_333).abs() < 1_000_000, "{first}");
        }
        // More than is held back: what was written stays, and it says so.
        assert!(!padded(20, 4096).1);
    }

    #[test]
    fn configurations_say_what_they_lack() {
        let mut config = DecoderConfig {
            codec: "avc1.64001f",
            width: 640,
            height: 480,
            ..DecoderConfig::default()
        };
        assert!(
            track_of(&config, 1, false)
                .unwrap_err()
                .contains("description")
        );
        config.description = &[1, 100, 0, 31];
        let refused = track_of(&config, 1, true).unwrap_err();
        assert!(refused.contains("WebM does not hold"), "{refused}");
        let track = track_of(&config, 1, false).unwrap();
        assert_eq!(track.codec, Codec::H264);
        assert!(PushMuxer::new(true, vec![track.clone()], Metadata::default()).is_err());
        assert!(PushMuxer::new(false, vec![track], Metadata::default()).is_ok());
        let opus = DecoderConfig {
            codec: "opus",
            sample_rate: 48_000,
            channels: 1,
            ..DecoderConfig::default()
        };
        let track = track_of(&opus, 1, true).unwrap();
        assert_eq!(&track.private[..8], b"OpusHead");
        assert_eq!(track.codec_delay, 0);
        assert_eq!(track.timescale, 1_000_000);
        assert!(track_of(&DecoderConfig::default(), 1, true).is_err());
        let flac = DecoderConfig {
            codec: "flac",
            sample_rate: 44_100,
            channels: 2,
            description: b"fLaC\x80\0\0\x22",
            ..DecoderConfig::default()
        };
        assert!(
            track_of(&flac, 1, true)
                .unwrap_err()
                .contains("WebM does not hold")
        );
        assert!(track_of(&flac, 1, false).is_ok());
    }

    #[test]
    fn an_av1_record_is_made_from_the_first_key_frame() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/containers/av1-opus.webm"
        );
        let bytes = std::fs::read(path).unwrap();
        let mut cursor = std::io::Cursor::new(&bytes);
        let mut source = Source::seekable(&mut cursor);
        let mut collect = Collect::default();
        read_matroska(&mut source, &mut collect).unwrap();
        let track = &collect.header.tracks[0];
        assert_eq!(track.codec, Codec::Av1);
        let first = collect
            .packets
            .iter()
            .find(|packet| packet.track == 0)
            .unwrap();
        let made = crate::media::configs::av1_record(&first.data).expect("a sequence header");
        // ffmpeg's record states the same profile, level and format, and
        // holds a sequence header of the same length (the encoder's own
        // copy for the container, which differs from the one in the
        // stream in three tool flags); ours holds the stream's.
        assert_eq!(&made[..6], &track.private[..6]);
        assert_eq!(made.len(), track.private.len());
        assert!(
            first
                .data
                .windows(made.len() - 4)
                .any(|window| window == &made[4..])
        );
    }
}
