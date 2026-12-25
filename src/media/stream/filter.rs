//! The adapter between a demuxer and a muxer that carries out what a
//! conversion was asked for beside the change of container: which tracks
//! are kept (`--no-audio`, `--no-video`, `--no-subtitles`, `--audio-track`, and whatever the
//! target cannot
//! hold), whether tags travel (`--strip-metadata`), and the span of time
//! (`--start`, `--end`). Nothing is decoded, so a cut falls where the
//! streams allow one: at a video key frame, at a packet of sound.

use std::io;

use super::bridge::shared_codec;
use super::xiph;
use super::{Codec, Header, Kind, MAX_PACKET_BYTES, MediaSink, Notes, Packet, Track, rescale};
use crate::io::subtitle::{self, Dialect, Form, Lost};
use crate::media::options::CopyOptions;
use crate::media::{carried, said};

/// What the filter is asked for: the stream-copy options
/// (`media::options::CopyOptions`) that mean something to a copy of
/// packets, with times in nanoseconds. `--rotate` and `--layout` are not
/// here: Matroska and Ogg have neither a turn to write nor a choice of
/// where the index goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaOptions {
    pub no_audio: bool,
    pub no_video: bool,
    pub no_subtitles: bool,
    /// The one audio track kept, counted from 1 among the audio tracks.
    pub audio_track: Option<u32>,
    pub strip_metadata: bool,
    /// Nanoseconds from the start of the file where the output begins.
    pub start: Option<u64>,
    /// Nanoseconds from the start of the file where the output ends.
    pub end: Option<u64>,
    /// Drop a track the target cannot hold, with a loss, where the copy
    /// would otherwise be refused.
    pub drop_unsupported: bool,
}

impl MediaOptions {
    /// The filter's options out of a conversion's.
    pub fn from_copy(copy: &CopyOptions) -> MediaOptions {
        let nanoseconds = |micros: u64| micros.saturating_mul(1000);
        MediaOptions {
            no_audio: copy.no_audio,
            no_video: copy.no_video,
            no_subtitles: copy.no_subtitles,
            audio_track: copy.audio_track,
            strip_metadata: copy.strip_metadata,
            start: copy.start.map(nanoseconds),
            end: copy.end.map(nanoseconds),
            drop_unsupported: copy.drop_unsupported,
        }
    }

    pub fn is_set(&self) -> bool {
        *self != MediaOptions::default()
    }

    /// Why the options cannot all be honoured, when they cannot.
    pub fn conflict(&self) -> Option<&'static str> {
        if let (Some(start), Some(end)) = (self.start, self.end)
            && end <= start
        {
            return Some("--end must be later than --start");
        }
        None
    }

    fn trims(&self) -> bool {
        self.start.is_some() || self.end.is_some()
    }
}

/// Opus needs 80 ms of packets before a cut for its output to settle.
const OPUS_PREROLL: u64 = 80_000_000;

struct Held {
    track: usize,
    pts: i64,
    dts: Option<i64>,
    duration: Option<u64>,
    keyframe: bool,
    discard_end: u64,
    data: Vec<u8>,
    origin: Option<u64>,
}

enum Phase {
    /// Before the cut: packets since the last key frame are held.
    Seeking,
    /// After the cut: packets pass.
    Passing,
}

/// Selects, strips and trims between a demuxer and `inner`: a sink
/// lent for one conversion (`new`), or one the filter keeps (`owning`),
/// for a copy fed a step at a time as slices of its source arrive
/// (`stream::slices`).
pub struct Filter<'a> {
    inner: Box<dyn MediaSink + 'a>,
    options: MediaOptions,
    /// Whether the target's container holds a track.
    accepts: &'a dyn Fn(&Track) -> bool,
    /// What the target is, for the message about a track it cannot hold.
    target: &'static str,
    /// The most tracks the target holds.
    most: usize,
    /// The id of the format written (`webm`), for a loss that names it.
    target_id: &'static str,
    /// Whether the target is sound alone (an Ogg, Opus or FLAC file as
    /// written here): pictures and text are left out of it by its
    /// nature, as writing `.m4a` leaves them out.
    sound_only: bool,
    /// The tracks asked for that the target cannot hold, by their place
    /// in the source: why `start` refused the copy.
    refused: Vec<(usize, Track)>,
    /// `refused` holds the tracks dropped as asked
    /// (`drop_unsupported`), which left nothing to write.
    nothing_left: bool,
    /// Whether the source is a Matroska or MP4 file and the target of
    /// another family: tags that describe the source file stay behind
    /// (`media::carried`).
    foreign: bool,
    /// For each source track, its index in the output, when kept.
    map: Vec<Option<usize>>,
    /// The output's header, held back until the cut is known.
    header: Header,
    /// The source index of the video track whose key frames place the cut.
    reference: Option<usize>,
    phase: Phase,
    held: Vec<Held>,
    held_bytes: u64,
    /// Whether a key frame of the reference track is held.
    holds_keyframe: bool,
    /// Nanoseconds from the source's start where the output's zero is.
    cut: i64,
    /// Per source track: nothing more is kept.
    ended: Vec<bool>,
    /// Per source track: the form its cues are in, where the target
    /// holds subtitles in another (WebM: as WebVTT alone).
    rewritten: Vec<Option<Form>>,
    lost: Lost,
    /// Nanoseconds: the latest end of any packet seen before the cut.
    latest: i64,
    notes: Notes,
}

impl<'a> Filter<'a> {
    pub fn new(
        inner: &'a mut dyn MediaSink,
        options: MediaOptions,
        accepts: &'a dyn Fn(&Track) -> bool,
        target: &'static str,
        most: usize,
    ) -> Filter<'a> {
        Filter::owning(Box::new(inner), options, accepts, target, most)
    }

    pub fn owning(
        inner: Box<dyn MediaSink + 'a>,
        options: MediaOptions,
        accepts: &'a dyn Fn(&Track) -> bool,
        target: &'static str,
        most: usize,
    ) -> Filter<'a> {
        Filter {
            inner,
            options,
            accepts,
            target,
            most,
            target_id: target,
            sound_only: false,
            refused: Vec::new(),
            nothing_left: false,
            foreign: false,
            map: Vec::new(),
            header: Header::default(),
            reference: None,
            phase: Phase::Passing,
            held: Vec::new(),
            held_bytes: 0,
            holds_keyframe: false,
            cut: 0,
            ended: Vec::new(),
            rewritten: Vec::new(),
            lost: Lost::default(),
            latest: i64::MIN,
            notes: Notes::default(),
        }
    }

    /// Says whether the copy takes a Matroska or MP4 file's streams into
    /// another family of container, where the tags that describe the
    /// file itself are not carried.
    pub fn foreign(mut self, foreign: bool) -> Filter<'a> {
        self.foreign = foreign;
        self
    }

    /// Names the format written by its id and says whether it is sound
    /// alone.
    pub fn target(mut self, id: &'static str, sound_only: bool) -> Filter<'a> {
        self.target_id = id;
        self.sound_only = sound_only;
        self
    }

    /// The tracks the copy was refused for: asked for, and not something
    /// the target holds. Each with its place among the source's tracks.
    /// Empty when `start` did not refuse, or refused for another reason.
    /// Whether packets of the source's track `track` go on to the
    /// target, once the filter has started: those of any other track
    /// are dropped unread.
    pub fn takes(&self, track: usize) -> bool {
        self.map.get(track).copied().flatten().is_some()
    }

    pub fn take_refused(&mut self) -> Vec<(usize, Track)> {
        std::mem::take(&mut self.refused)
    }

    /// Whether the tracks `take_refused` gives were dropped as asked
    /// (`drop_unsupported`) and nothing was left to write, rather than
    /// refused.
    pub fn left_nothing(&self) -> bool {
        self.nothing_left
    }

    /// Whether the options keep `track`, the `audio_number`th audio
    /// track from 1 when it is one.
    fn chosen(&self, track: &Track, audio_number: u32) -> bool {
        match track.kind {
            Kind::Audio => {
                !self.options.no_audio
                    && self
                        .options
                        .audio_track
                        .is_none_or(|wanted| wanted == audio_number)
            }
            Kind::Video => !self.options.no_video,
            Kind::Subtitle => track.added || !self.options.no_subtitles,
            Kind::Other => true,
        }
    }

    /// Says what the cut keeps, and where it starts when that is not
    /// where it was asked to: at a key frame of the picture.
    fn say_cut(&mut self) {
        let seconds = |nanoseconds: u64| nanoseconds as f64 / 1e9;
        let start = seconds(self.cut.max(0) as u64);
        self.notes
            .lose(said::cut(start, self.options.end.map(seconds)));
        let asked = seconds(self.options.start.unwrap_or(0));
        if self.reference.is_some()
            && let Some(moved) = said::cut_moved(start, asked)
        {
            self.notes.warn(moved);
        }
    }

    /// The output's zero is settled: adjusts the header for it and hands
    /// it on.
    fn begin(&mut self, source_tracks: &[(usize, i64)]) -> io::Result<()> {
        let cut = self.cut;
        self.say_cut();
        // An Opus track kept from before the cut discards what it
        // decodes before it: its pre-skip grows by that much.
        for (source, first_pts) in source_tracks {
            let Some(output) = self.map.get(*source).copied().flatten() else {
                continue;
            };
            let Some(track) = self.header.tracks.get_mut(output) else {
                continue;
            };
            if track.codec != Codec::Opus {
                continue;
            }
            let first = track.to_nanoseconds(*first_pts);
            let lead = cut.saturating_sub(first).max(0) as u64;
            let samples = rescale(lead as i64, 48_000, 1_000_000_000);
            let samples = samples.clamp(0, i64::from(u16::MAX)) as u16;
            track.codec_delay = rescale(i64::from(samples), 1_000_000_000, 48_000) as u64;
            if let Some(field) = track.private.get_mut(10..12) {
                field.copy_from_slice(&samples.to_le_bytes());
            }
        }
        let cut_unsigned = cut.max(0) as u64;
        let end = self.options.end;
        let mut chapters = std::mem::take(&mut self.header.chapters);
        chapters.retain(|chapter| {
            chapter.start >= cut_unsigned && end.is_none_or(|end| chapter.start < end)
        });
        for chapter in &mut chapters {
            chapter.start -= cut_unsigned;
            chapter.end = chapter
                .end
                .map(|chapter_end| chapter_end.min(end.unwrap_or(u64::MAX)))
                .map(|chapter_end| chapter_end.saturating_sub(cut_unsigned));
        }
        self.header.chapters = chapters;
        self.header.duration = None;
        self.inner.start(&self.header)?;
        self.phase = Phase::Passing;
        Ok(())
    }

    /// Hands on one packet of the span, its times moved to the output's
    /// zero and its end clipped at `--end`.
    fn pass(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        let Some(output) = self.map.get(packet.track).copied().flatten() else {
            return Ok(());
        };
        if self.ended.get(packet.track).copied().unwrap_or(true) {
            return Ok(());
        }
        let Some(track) = self.header.tracks.get(output) else {
            return Ok(());
        };
        let mut discard_end = packet.discard_end;
        let mut packet = Packet { ..*packet };
        if track.kind == Kind::Subtitle && self.options.trims() {
            // A cue on the screen at the cut starts with it, and one on
            // it at the end ends with it.
            let from = track.from_nanoseconds(self.cut);
            let ends = packet.duration.map(|duration| {
                let ends = packet.pts.saturating_add(duration as i64);
                match self.options.end {
                    Some(end) => ends.min(track.from_nanoseconds(end.min(i64::MAX as u64) as i64)),
                    None => ends,
                }
            });
            packet.pts = packet.pts.max(from);
            packet.dts = None;
            packet.duration = ends.map(|ends| ends.saturating_sub(packet.pts).max(0) as u64);
        }
        let rewritten;
        if let Some(Some(form)) = self.rewritten.get(packet.track) {
            let cue = form.decode(packet.data, 0, 0, &mut self.lost);
            if cue.runs.is_empty() {
                return Ok(());
            }
            rewritten = subtitle::encode_webvtt(&cue, &mut self.lost);
            packet.data = &rewritten;
            packet.origin = None;
        }
        if let Some(end) = self.options.end {
            let end_ticks = track.from_nanoseconds(end.min(i64::MAX as u64) as i64);
            if packet.pts >= end_ticks {
                if let Some(ended) = self.ended.get_mut(packet.track) {
                    *ended = true;
                }
                return Ok(());
            }
            // Sound cut inside a packet: Opus and Vorbis say how much
            // of the last packet plays, the others play it whole.
            let clips = matches!(track.codec, Codec::Opus | Codec::Vorbis);
            if let Some(duration) = packet.duration
                && clips
            {
                let over = packet
                    .pts
                    .saturating_add(duration as i64)
                    .saturating_sub(end_ticks);
                if over > 0 {
                    discard_end = discard_end.max(over as u64).min(duration);
                }
            }
        }
        let shift = track.from_nanoseconds(self.cut);
        let moved = Packet {
            track: output,
            pts: packet.pts.saturating_sub(shift),
            dts: packet.dts.map(|dts| dts.saturating_sub(shift)),
            duration: packet.duration,
            keyframe: packet.keyframe,
            discard_end,
            data: packet.data,
            origin: packet.origin,
        };
        self.inner.packet(&moved)
    }

    /// Whether a packet of a track other than the reference belongs to
    /// the output when the cut is at `cut` nanoseconds.
    fn starts_within(
        &self,
        packet_track: usize,
        pts: i64,
        duration: Option<u64>,
        cut: i64,
    ) -> bool {
        let Some(output) = self.map.get(packet_track).copied().flatten() else {
            return false;
        };
        let Some(track) = self.header.tracks.get(output) else {
            return false;
        };
        if track.codec == Codec::Opus {
            let end = pts.saturating_add(duration.unwrap_or(0) as i64);
            let threshold = cut.saturating_sub(OPUS_PREROLL as i64);
            return track.to_nanoseconds(end) > threshold;
        }
        if track.kind == Kind::Subtitle {
            let end = pts.saturating_add(duration.unwrap_or(0) as i64);
            return track.to_nanoseconds(end) > cut;
        }
        track.to_nanoseconds(pts) >= cut
    }

    fn hold(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        self.held_bytes += packet.data.len() as u64;
        if self.held_bytes > 2 * MAX_PACKET_BYTES {
            return Err(super::cannot_hold(
                "the video has no key frame near the start time to cut at",
            ));
        }
        self.held.push(Held {
            track: packet.track,
            pts: packet.pts,
            dts: packet.dts,
            duration: packet.duration,
            keyframe: packet.keyframe,
            discard_end: packet.discard_end,
            data: packet.data.to_vec(),
            origin: packet.origin,
        });
        Ok(())
    }

    /// The cut is at `cut`: starts the output and releases what was
    /// held that belongs to it.
    fn release(&mut self, cut: i64) -> io::Result<()> {
        self.cut = cut;
        let held = std::mem::take(&mut self.held);
        self.held_bytes = 0;
        let reference = self.reference;
        let kept: Vec<&Held> = held
            .iter()
            .filter(|packet| {
                Some(packet.track) == reference
                    || self.starts_within(packet.track, packet.pts, packet.duration, cut)
            })
            .collect();
        let mut firsts: Vec<(usize, i64)> = Vec::new();
        for packet in &kept {
            if !firsts.iter().any(|(track, _)| *track == packet.track) {
                firsts.push((packet.track, packet.pts));
            }
        }
        self.begin(&firsts)?;
        for packet in kept {
            self.pass(&Packet {
                track: packet.track,
                pts: packet.pts,
                dts: packet.dts,
                duration: packet.duration,
                keyframe: packet.keyframe,
                discard_end: packet.discard_end,
                data: &packet.data,
                origin: packet.origin,
            })?;
        }
        Ok(())
    }

    /// Whether a track that is kept is more than subtitles.
    fn has_sound(&self) -> bool {
        let tracks = &self.header.tracks;
        tracks.iter().any(|track| track.kind != Kind::Subtitle)
    }

    fn seek(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        let start = self.options.start.unwrap_or(0).min(i64::MAX as u64) as i64;
        let Some(output) = self.map.get(packet.track).copied().flatten() else {
            return Ok(());
        };
        let Some(track) = self.header.tracks.get(output) else {
            return Ok(());
        };
        let time = track.to_nanoseconds(packet.pts);
        let ends = packet
            .pts
            .saturating_add(packet.duration.unwrap_or(0) as i64);
        self.latest = self.latest.max(track.to_nanoseconds(ends));
        let Some(reference) = self.reference else {
            // Sound alone: the cut is the time asked for.
            if !self.starts_within(packet.track, packet.pts, packet.duration, start) {
                return Ok(());
            }
            // A cue on the screen at the cut comes ahead of sound that is
            // over by then: it waits for the first that is not.
            let waits = track.kind == Kind::Subtitle && self.has_sound();
            self.hold(packet)?;
            return if waits { Ok(()) } else { self.release(start) };
        };
        if packet.track != reference {
            return self.hold(packet);
        }
        if packet.keyframe && (time <= start || !self.holds_keyframe) {
            // A later key frame at or before the start: what was held
            // for the earlier one is not needed, but for the sound that
            // plays from here on.
            let held = std::mem::take(&mut self.held);
            self.held_bytes = 0;
            for earlier in held {
                let stays = earlier.track != reference
                    && self.starts_within(
                        earlier.track,
                        earlier.pts,
                        earlier.duration,
                        time.saturating_sub(OPUS_PREROLL as i64),
                    );
                if stays {
                    self.held_bytes += earlier.data.len() as u64;
                    self.held.push(earlier);
                }
            }
            self.holds_keyframe = true;
            self.hold(packet)?;
            if time > start {
                return self.release(time);
            }
            return Ok(());
        }
        if !self.holds_keyframe {
            // Frames before the first key frame cannot be decoded.
            return Ok(());
        }
        if time > start {
            let cut = self
                .held
                .iter()
                .find(|held| held.track == reference && held.keyframe)
                .map(|held| track.to_nanoseconds(held.pts))
                .unwrap_or(start);
            self.release(cut)?;
            return self.pass(packet);
        }
        self.hold(packet)
    }
}

impl MediaSink for Filter<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        let mut tracks = Vec::new();
        self.map = Vec::with_capacity(header.tracks.len());
        self.rewritten = header.tracks.iter().map(|_| None).collect();
        if let Some(conflict) = self.options.conflict() {
            return Err(super::cannot_hold(conflict));
        }
        let mut audio_number = 0u32;
        let mut dropped = Vec::new();
        for (place, track) in header.tracks.iter().enumerate() {
            if track.kind == Kind::Audio {
                audio_number += 1;
            }
            if !self.chosen(track, audio_number) {
                let codec = shared_codec(&track.codec);
                let left_out = match track.kind {
                    Kind::Audio if !self.options.no_audio => {
                        said::audio_left_out(audio_number, codec.name())
                    }
                    kind => said::left_out(kind.name(), codec.name()),
                };
                self.notes.lose(left_out);
                self.map.push(None);
                continue;
            }
            if !(self.accepts)(track) {
                // A whole stream does not vanish unasked: the copy is
                // refused unless dropping it was asked for. Two things
                // are left out as a matter of course, each with its
                // loss: what is not sound, from a target that is sound
                // alone, and data tracks.
                let codec = shared_codec(&track.codec);
                let by_nature = self.sound_only && track.kind != Kind::Audio;
                if by_nature || track.kind == Kind::Other {
                    self.notes
                        .lose(said::left_out(track.kind.name(), codec.name()));
                } else if self.options.drop_unsupported {
                    self.notes.lose(said::dropped(
                        place + 1,
                        track.kind.name(),
                        codec.name(),
                        self.target_id,
                    ));
                    dropped.push((place, track.clone()));
                } else {
                    self.refused.push((place, track.clone()));
                }
                self.map.push(None);
                continue;
            }
            if tracks.len() >= self.most {
                self.notes.lose(format!(
                    "{} is dropped: {} holds no more tracks",
                    track.describe(),
                    self.target
                ));
                self.map.push(None);
                continue;
            }
            self.map.push(Some(tracks.len()));
            let mut track = track.clone();
            if self.target_id == "webm"
                && let Some(dialect) = track.codec.dialect()
                && dialect != Dialect::WebVtt
            {
                if dialect == Dialect::Ass {
                    self.notes.lose(subtitle::STYLES_LOST);
                }
                self.rewritten[place] = Some(Form::new(dialect, &track.private));
                track.codec = Codec::WebVtt;
                track.private = Vec::new();
            }
            tracks.push(track);
        }
        if let Some(wanted) = self.options.audio_track
            && !self.options.no_audio
            && wanted > audio_number
        {
            return Err(super::cannot_hold(format!(
                "there is no audio track {wanted}: the file has {audio_number}"
            )));
        }
        if !self.refused.is_empty() {
            // Whoever made the filter says which and what holds them
            // (`take_refused`).
            return Err(super::cannot_hold(format!(
                "{} cannot hold {} of the file's tracks",
                self.target,
                self.refused.len()
            )));
        }
        if tracks.is_empty() && !dropped.is_empty() {
            // What was dropped as asked is all there was to write: the
            // caller says which (`take_refused`, `left_nothing`).
            self.refused = dropped;
            self.nothing_left = true;
            return Err(super::cannot_hold(format!(
                "nothing is left to write: {} holds none of the tracks asked for",
                self.target
            )));
        }
        if tracks.is_empty() {
            let reason = if header.tracks.is_empty() {
                "the file has no tracks".to_string()
            } else {
                let mut codecs: Vec<&str> = Vec::new();
                for track in &header.tracks {
                    if !codecs.contains(&track.codec.name()) {
                        codecs.push(track.codec.name());
                    }
                }
                format!(
                    "nothing is left to write: of the file's tracks ({}), none is both asked for and something {} holds; streams are copied, not decoded",
                    codecs.join(", "),
                    self.target
                )
            };
            return Err(super::cannot_hold(reason));
        }
        self.reference = header
            .tracks
            .iter()
            .enumerate()
            .position(|(position, track)| {
                track.kind == Kind::Video && self.map.get(position).copied().flatten().is_some()
            });
        self.ended = vec![false; header.tracks.len()];
        let mut output = Header {
            tracks,
            metadata: header.metadata.clone(),
            chapters: header.chapters.clone(),
            attachments: header.attachments.clone(),
            created: header.created,
            duration: header.duration,
        };
        // Only Matroska attaches files; anywhere else a cover is a tag.
        if !matches!(self.target_id, "mkv" | "webm") {
            let (metadata, attached) = header.pictures_as_tags();
            output.attachments = attached.into_iter().cloned().collect();
            output.metadata = metadata;
        }
        if self.foreign {
            carried::keep_what_crosses(&mut output.metadata);
            for track in &mut output.tracks {
                track
                    .tags
                    .retain(|tag| carried::track_tag_crosses(&tag.key));
            }
        }
        if self.options.strip_metadata {
            let had = !output.metadata.is_empty()
                || output
                    .attachments
                    .iter()
                    .any(|attachment| attachment.mime.starts_with("image/"))
                || output
                    .chapters
                    .iter()
                    .any(|chapter| !chapter.title.is_empty())
                || output
                    .tracks
                    .iter()
                    .any(|track| !track.name.is_empty() || !track.tags.is_empty());
            if had {
                self.notes.lose(said::TAGS_REMOVED);
            }
            output.metadata = Default::default();
            output
                .attachments
                .retain(|attachment| !attachment.mime.starts_with("image/"));
            for chapter in &mut output.chapters {
                chapter.title.clear();
            }
            for track in &mut output.tracks {
                track.name.clear();
                track.tags.clear();
                if track.codec == Codec::Vorbis
                    && let Some(scrubbed) = xiph::vorbis_without_comments(&track.private)
                {
                    track.private = scrubbed;
                }
            }
        }
        self.header = output;
        if self.options.trims() {
            if self.options.start.unwrap_or(0) > 0 {
                self.phase = Phase::Seeking;
                return Ok(());
            }
            self.cut = 0;
            self.header.duration = None;
            self.say_cut();
        }
        self.inner.start(&self.header)
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        match self.phase {
            Phase::Seeking => self.seek(packet),
            Phase::Passing => self.pass(packet),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        if matches!(self.phase, Phase::Seeking) {
            let start = self.options.start.unwrap_or(0).min(i64::MAX as u64) as i64;
            if self.holds_keyframe && self.latest > start {
                // The start lies in the file's last group of pictures.
                let reference = self.reference;
                let cut = self
                    .held
                    .iter()
                    .find(|held| Some(held.track) == reference && held.keyframe)
                    .and_then(|held| {
                        let output = self.map.get(held.track).copied().flatten()?;
                        let track = self.header.tracks.get(output)?;
                        Some(track.to_nanoseconds(held.pts))
                    })
                    .unwrap_or(0);
                self.release(cut)?;
            } else if self.reference.is_none() && !self.held.is_empty() {
                // Cues that outlast the sound.
                self.release(start)?;
            } else {
                return Err(super::cannot_hold(
                    "the start time is at or past the end of the file: nothing is left",
                ));
            }
        }
        self.inner.finish()
    }

    fn wants(&self, track: usize) -> bool {
        self.takes(track)
    }

    fn done(&self) -> bool {
        if self.inner.done() {
            return true;
        }
        matches!(self.phase, Phase::Passing)
            && !self.map.is_empty()
            && self
                .map
                .iter()
                .zip(&self.ended)
                .all(|(kept, ended)| kept.is_none() || *ended)
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
        for loss in std::mem::take(&mut self.lost).sentences() {
            notes.lose(loss);
        }
        self.inner.notes(notes);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Collect;
    use super::*;

    fn header() -> Header {
        let mut video = Track::new(1, Kind::Video, Codec::Vp9, 1000);
        video.video = Some(Default::default());
        let mut audio = Track::new(2, Kind::Audio, Codec::Aac, 1000);
        audio.audio = Some(Default::default());
        Header {
            tracks: vec![video, audio],
            ..Header::default()
        }
    }

    fn run(options: MediaOptions) -> Collect {
        let mut collect = Collect::default();
        let accepts = |_: &Track| true;
        let mut filter = Filter::new(&mut collect, options, &accepts, "the test", 8);
        filter.start(&header()).unwrap();
        // Video at 0, 100, ... with a key frame every 500 ms; audio
        // every 50 ms.
        for step in 0..40i64 {
            let time = step * 50;
            if step % 2 == 0 {
                filter
                    .packet(&Packet {
                        track: 0,
                        pts: time,
                        dts: None,
                        duration: Some(100),
                        keyframe: time % 500 == 0,
                        discard_end: 0,
                        data: &[1],
                        origin: None,
                    })
                    .unwrap();
            }
            filter
                .packet(&Packet {
                    track: 1,
                    pts: time,
                    dts: None,
                    duration: Some(50),
                    keyframe: true,
                    discard_end: 0,
                    data: &[2],
                    origin: None,
                })
                .unwrap();
        }
        filter.finish().unwrap();
        drop(filter);
        collect
    }

    /// Sound that is over at the cut stays out though a cue that is shown
    /// there came before it.
    #[test]
    fn a_cue_over_the_start_lets_no_earlier_sound_in() {
        let mut collect = Collect::default();
        let accepts = |_: &Track| true;
        let options = MediaOptions {
            start: Some(1_000_000_000),
            ..MediaOptions::default()
        };
        let mut filter = Filter::new(&mut collect, options, &accepts, "Matroska", 10);
        let mut sound = Track::new(1, Kind::Audio, Codec::Aac, 1000);
        sound.audio = Some(Default::default());
        let text = Track::new(2, Kind::Subtitle, Codec::SubRip, 1000);
        let header = Header {
            tracks: vec![sound, text],
            ..Header::default()
        };
        filter.start(&header).unwrap();
        let packet = |track, pts, duration| Packet {
            track,
            pts,
            dts: None,
            duration: Some(duration),
            keyframe: true,
            discard_end: 0,
            data: b"x",
            origin: None,
        };
        filter.packet(&packet(1, 0, 1500)).unwrap();
        for start in (0..2000).step_by(100) {
            filter.packet(&packet(0, start, 100)).unwrap();
        }
        filter.finish().unwrap();
        drop(filter);
        let times: Vec<(usize, i64, Option<u64>)> = collect
            .packets
            .iter()
            .map(|packet| (packet.track, packet.pts, packet.duration))
            .collect();
        assert_eq!(times[0], (1, 0, Some(500)));
        let sound: Vec<i64> = times[1..].iter().map(|(_, pts, _)| *pts).collect();
        assert_eq!(sound, (0..1000).step_by(100).collect::<Vec<i64>>());
    }

    #[test]
    fn a_cut_starts_at_the_key_frame_before_the_start() {
        let options = MediaOptions {
            start: Some(700_000_000),
            end: Some(1_500_000_000),
            ..MediaOptions::default()
        };
        let collect = run(options);
        let video: Vec<i64> = collect
            .packets
            .iter()
            .filter(|packet| packet.track == 0)
            .map(|packet| packet.pts)
            .collect();
        assert_eq!(video, [0, 100, 200, 300, 400, 500, 600, 700, 800, 900]);
        let first_video = collect.packets.iter().find(|packet| packet.track == 0);
        assert!(first_video.unwrap().keyframe);
        let audio: Vec<i64> = collect
            .packets
            .iter()
            .filter(|packet| packet.track == 1)
            .map(|packet| packet.pts)
            .collect();
        assert_eq!(audio.first(), Some(&0));
        assert_eq!(audio.last(), Some(&950));
    }

    #[test]
    fn tracks_are_chosen_and_renumbered() {
        let options = MediaOptions {
            no_video: true,
            ..MediaOptions::default()
        };
        let collect = run(options);
        assert_eq!(collect.header.tracks.len(), 1);
        assert_eq!(collect.header.tracks[0].kind, Kind::Audio);
        assert!(collect.packets.iter().all(|packet| packet.track == 0));
        assert_eq!(collect.packets.len(), 40);
        let muted = run(MediaOptions {
            no_audio: true,
            ..MediaOptions::default()
        });
        assert_eq!(muted.header.tracks[0].kind, Kind::Video);
        assert_eq!(muted.packets.len(), 20);
    }

    #[test]
    fn the_options_are_the_shared_ones() {
        let copy = CopyOptions {
            no_video: true,
            audio_track: Some(1),
            start: Some(1_500_000),
            rotate: Some(90),
            ..CopyOptions::default()
        };
        let options = MediaOptions::from_copy(&copy);
        assert!(options.no_video && !options.no_audio);
        assert_eq!(options.start, Some(1_500_000_000));
        let first = run(MediaOptions {
            audio_track: Some(1),
            ..MediaOptions::default()
        });
        assert_eq!(first.header.tracks.len(), 2);
        // The header has one audio track: there is no second.
        let mut collect = Collect::default();
        let accepts = |_: &Track| true;
        let second = MediaOptions {
            audio_track: Some(2),
            ..MediaOptions::default()
        };
        let mut filter = Filter::new(&mut collect, second, &accepts, "the test", 8);
        let error = filter.start(&header()).unwrap_err();
        assert!(error.to_string().contains("no audio track 2"), "{error}");
        drop(filter);
        let backwards = MediaOptions {
            start: Some(5),
            end: Some(5),
            ..MediaOptions::default()
        };
        let mut filter = Filter::new(&mut collect, backwards, &accepts, "the test", 8);
        assert!(filter.start(&header()).is_err());
    }
}
