//! Writing MP4, M4A and MOV: the index (`moov`) built from sample tables
//! kept in their compact form, and a push muxer that takes packets as
//! they arrive (from an encoder, or another container's demuxer) and
//! holds only that index, never the media.
//!
//! Four layouts. `End` writes the media first and the index after it:
//! one pass, and the file is whole only at the end (the media's length is
//! written back over its header: a patch). `Reserve` leaves room for the
//! index before the media and puts it there at the end (a patch again),
//! so the file starts playing before it has all arrived ("fast start");
//! an index that outgrows the room goes at the end instead. `Front` is
//! for a caller that holds the whole file until it is finished: the
//! media is written as for `End`, and the index is handed back to be
//! put in before it, so the file starts fast with no room left over.
//! `Fragmented`
//! writes a short index first and then the media in self-contained
//! pieces, each with its own index: nothing is ever written back, so it
//! suits a pipe, and a file cut short plays to the cut.

use std::io::Write;

use crate::audio::Metadata;
use crate::io::subtitle::{self, Cue, Dialect, Form};
use crate::media::index::gcd;
use crate::media::language::{is_plain, three_letters};
use crate::media::stream::Chapter;
use crate::media::{Codec, Edit, MediaError, Packet, PacketSink, Track, TrackKind, rescale};

use super::boxes::BoxWriter;
use super::demux::{Flavor, IDENTITY, language_code};
use super::text::{self, CueLane};
use super::{chapters, entry, tags};

/// Which file is written: they differ in brand, tags and descriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brand {
    Mp4,
    M4a,
    Mov,
}

impl Brand {
    /// The id of the format a file of this brand is (`mp4`).
    pub fn id(self) -> &'static str {
        match self {
            Brand::Mp4 => "mp4",
            Brand::M4a => "m4a",
            Brand::Mov => "mov",
        }
    }

    pub fn flavor(self) -> Flavor {
        match self {
            Brand::Mp4 | Brand::M4a => Flavor::Iso,
            Brand::Mov => Flavor::QuickTime,
        }
    }
}

/// The `ftyp` box of a file of `brand` holding `tracks`.
pub fn ftyp(brand: Brand, tracks: &[&Track], fragmented: bool) -> Vec<u8> {
    let mut writer = BoxWriter::new();
    writer.open(b"ftyp");
    match brand {
        Brand::Mov => writer.raw(b"qt  \x00\x00\x02\x00qt  "),
        Brand::M4a => writer.raw(b"M4A \x00\x00\x02\x00M4A isomiso2"),
        Brand::Mp4 => {
            writer.raw(b"isom\x00\x00\x02\x00isomiso2");
            if fragmented {
                writer.raw(b"iso5iso6");
            }
            if tracks.iter().any(|track| track.codec == Codec::H264) {
                writer.raw(b"avc1");
            }
            if tracks.iter().any(|track| track.codec == Codec::Av1) {
                writer.raw(b"av01");
            }
            writer.raw(b"mp41");
        }
    }
    writer.finish()
}

/// A track's sample tables in the run-length forms the file stores, so
/// an index of any length is built in the space the file gives it.
#[derive(Debug, Clone, Default)]
pub struct SampleTables {
    /// Samples (for a constant track, frames).
    pub count: u64,
    sizes: Vec<u32>,
    /// A constant track's `stsz` size field.
    uniform: Option<u32>,
    times: Vec<(u32, u32)>,
    offsets: Vec<(u32, i32)>,
    any_offset: bool,
    sync: Vec<u32>,
    some_not_sync: bool,
    /// Each chunk: where it starts, and the samples in it. Two lists,
    /// so that a chunk costs twelve bytes and not sixteen: tracks that
    /// take turns start a chunk with nearly every sample.
    chunk_offsets: Vec<u64>,
    chunk_samples: Vec<u32>,
    /// The chunks (from 0) from which another of the track's sample
    /// descriptions holds, and which (from 1); the first until then.
    descriptions: Vec<(u32, u32)>,
    /// Ticks, all samples together.
    pub duration: u64,
    /// The composition offset of the first sample.
    pub first_offset: i32,
    /// Whole boxes to end the sample table with, as a source file had
    /// them (`sgpd`, `sbgp`, `sdtp`).
    pub extra: Vec<u8>,
}

impl SampleTables {
    /// Tables for a track whose every frame is `size` bytes as `stsz`
    /// states it.
    pub fn constant(size: u32) -> SampleTables {
        SampleTables {
            uniform: Some(size),
            ..SampleTables::default()
        }
    }

    /// Starts a chunk at `offset`; the samples pushed next lie in it.
    pub fn begin_chunk(&mut self, offset: u64) {
        self.chunk_offsets.push(offset);
        self.chunk_samples.push(0);
    }

    /// Says that the chunk begun last, and those after it, are coded as
    /// sample description `number` (from 1) says.
    fn describe_chunk(&mut self, number: u32) {
        let last = self.descriptions.last().map_or(1, |(_, last)| *last);
        if last != number {
            let chunk = (self.chunk_offsets.len() as u32).saturating_sub(1);
            self.descriptions.push((chunk, number));
        }
    }

    fn add_time(&mut self, count: u32, delta: u32) {
        match self.times.last_mut() {
            Some((run, last)) if *last == delta && u32::MAX - *run >= count => *run += count,
            _ => self.times.push((count, delta)),
        }
        self.duration += u64::from(count) * u64::from(delta);
    }

    /// Adds a sample to the chunk begun last.
    pub fn push(&mut self, size: u32, duration: u32, composition: i32, sync: bool) {
        if self.count == 0 {
            self.first_offset = composition;
        }
        self.count += 1;
        let number = u32::try_from(self.count).unwrap_or(u32::MAX);
        self.sizes.push(size);
        self.add_time(1, duration);
        self.any_offset |= composition != 0;
        match self.offsets.last_mut() {
            Some((run, last)) if *last == composition => *run += 1,
            _ => self.offsets.push((1, composition)),
        }
        if !sync && !self.some_not_sync {
            // Every sample so far was a sync sample, and none was listed.
            self.some_not_sync = true;
            self.sync = (1..number).collect();
        } else if sync && self.some_not_sync {
            self.sync.push(number);
        }
        if let Some(samples) = self.chunk_samples.last_mut() {
            *samples += 1;
        }
    }

    /// Adds `frames` frames of `ticks` each to the chunk begun last, for
    /// a constant track.
    pub fn push_constant(&mut self, frames: u32, ticks: u32) {
        self.count += u64::from(frames);
        self.add_time(frames, ticks);
        if let Some(samples) = self.chunk_samples.last_mut() {
            *samples += frames;
        }
    }

    /// Sets the duration of the sample pushed last, once the next
    /// sample's time has shown what it was.
    pub fn amend_last_duration(&mut self, duration: u32) {
        let Some((run, last)) = self.times.last_mut() else {
            return;
        };
        if *last == duration {
            return;
        }
        let old = *last;
        *run -= 1;
        if *run == 0 {
            self.times.pop();
        }
        self.duration -= u64::from(old);
        self.add_time(1, duration);
    }

    /// Replaces every sample's duration and composition offset, in
    /// decoding order: times worked out only once all samples are in
    /// (`derive_times`).
    fn set_times(&mut self, samples: &[(u32, i32)]) {
        self.times.clear();
        self.offsets.clear();
        self.duration = 0;
        self.any_offset = false;
        for (duration, composition) in samples {
            self.add_time(1, *duration);
            self.any_offset |= *composition != 0;
            match self.offsets.last_mut() {
                Some((run, last)) if *last == *composition => *run += 1,
                _ => self.offsets.push((1, *composition)),
            }
        }
        self.first_offset = samples.first().map_or(0, |(_, composition)| *composition);
    }

    /// Takes the first `ticks` of a text track off its tables: the
    /// samples within them, and that much of the one after. Gives the
    /// sizes of the samples taken off; their bytes stay in the file,
    /// named by nothing.
    fn skip_front(&mut self, ticks: i64) -> Vec<u32> {
        let mut left = u64::try_from(ticks).unwrap_or(0);
        let mut count = 0usize;
        self.duration = 0;
        for (run, delta) in std::mem::take(&mut self.times) {
            let fits = left.checked_div(u64::from(delta));
            let whole = fits.map_or(run, |fits| fits.min(u64::from(run)) as u32);
            left -= u64::from(whole) * u64::from(delta);
            count += whole as usize;
            let mut rest = run - whole;
            if rest > 0 && left > 0 {
                self.add_time(1, delta - left as u32);
                left = 0;
                rest -= 1;
            }
            if rest > 0 {
                self.add_time(rest, delta);
            }
        }
        let count = count.min(self.sizes.len());
        let skipped: Vec<u32> = self.sizes.drain(..count).collect();
        self.count = self.sizes.len() as u64;
        // Text is shown when it is decoded, and every sample is a key.
        self.offsets = vec![(self.sizes.len() as u32, 0)];
        let mut sizes = skipped.iter();
        let mut emptied = 0;
        for (samples, offset) in self.chunk_samples.iter_mut().zip(&mut self.chunk_offsets) {
            while *samples > 0
                && let Some(size) = sizes.next()
            {
                *samples -= 1;
                *offset += u64::from(*size);
            }
            if *samples > 0 {
                break;
            }
            emptied += 1;
        }
        self.chunk_samples.drain(..emptied);
        self.chunk_offsets.drain(..emptied);
        skipped
    }

    /// The duration of the sample pushed last.
    fn last_duration(&self) -> u32 {
        self.times.last().map_or(0, |(_, delta)| *delta)
    }

    /// Bytes the tables hold (for the tests: what a muxer costs a
    /// sample).
    #[cfg(test)]
    fn held(&self) -> usize {
        4 * (self.sizes.len() + self.sync.len() + self.chunk_samples.len())
            + 8 * (self.times.len() + self.offsets.len() + self.chunk_offsets.len())
    }

    /// The `btrt` payload of the samples taken: the largest sample, and
    /// the highest bitrate over any second and the mean, in bits a
    /// second, the track's `timescale` given.
    fn bitrates(&self, timescale: u32) -> [u32; 3] {
        let largest = self.sizes.iter().copied().max().unwrap_or(0);
        let total: u64 = self.sizes.iter().map(|size| u64::from(*size)).sum();
        let scale = u64::from(timescale.max(1));
        let mean = (total * 8 * scale)
            .checked_div(self.duration)
            .unwrap_or(0)
            .min(u64::from(u32::MAX)) as u32;
        // A second's window, slid over the samples by their decode
        // times; the times from their run-length form.
        let mut starts = Vec::with_capacity(self.sizes.len());
        let mut time = 0u64;
        for (count, delta) in &self.times {
            for _ in 0..*count {
                starts.push(time);
                time += u64::from(*delta);
            }
        }
        let mut highest = 0u64;
        let mut window = 0u64;
        let mut first = 0usize;
        for (index, size) in self.sizes.iter().enumerate() {
            let Some(start) = starts.get(index) else {
                break;
            };
            window += u64::from(*size);
            while starts
                .get(first)
                .is_some_and(|earliest| *earliest + scale <= *start)
            {
                window -= u64::from(self.sizes[first]);
                first += 1;
            }
            highest = highest.max(window);
        }
        // A track shorter than a second: its mean.
        let highest = (highest * 8).max(u64::from(mean)).min(u64::from(u32::MAX)) as u32;
        [largest, highest, mean]
    }

    fn write(&self, writer: &mut BoxWriter, base: u64, wide: bool) {
        writer.open_full(b"stts", 0, 0);
        writer.u32(self.times.len() as u32);
        for (count, delta) in &self.times {
            writer.u32(*count);
            writer.u32(*delta);
        }
        writer.close();
        if self.any_offset {
            let negative = self.offsets.iter().any(|(_, offset)| *offset < 0);
            writer.open_full(b"ctts", u8::from(negative), 0);
            writer.u32(self.offsets.len() as u32);
            for (count, offset) in &self.offsets {
                writer.u32(*count);
                writer.u32(*offset as u32);
            }
            writer.close();
        }
        if self.some_not_sync {
            writer.open_full(b"stss", 0, 0);
            writer.u32(self.sync.len() as u32);
            for number in &self.sync {
                writer.u32(*number);
            }
            writer.close();
        }
        writer.open_full(b"stsc", 0, 0);
        let count_at = writer.bytes.len();
        writer.u32(0);
        let mut runs = 0u32;
        let mut last = None;
        let mut description = 1u32;
        let mut changes = self.descriptions.iter().peekable();
        for (index, samples) in self.chunk_samples.iter().enumerate() {
            while let Some((_, number)) = changes.next_if(|(chunk, _)| *chunk as usize <= index) {
                description = *number;
            }
            if last != Some((*samples, description)) {
                writer.u32(index as u32 + 1);
                writer.u32(*samples);
                writer.u32(description);
                runs += 1;
                last = Some((*samples, description));
            }
        }
        writer.bytes[count_at..count_at + 4].copy_from_slice(&runs.to_be_bytes());
        writer.close();
        writer.open_full(b"stsz", 0, 0);
        match self.uniform {
            Some(size) => {
                writer.u32(size);
                writer.u32(u32::try_from(self.count).unwrap_or(u32::MAX));
            }
            None => {
                writer.u32(0);
                writer.u32(self.sizes.len() as u32);
                for size in &self.sizes {
                    writer.u32(*size);
                }
            }
        }
        writer.close();
        writer.open_full(if wide { b"co64" } else { b"stco" }, 0, 0);
        writer.u32(self.chunk_offsets.len() as u32);
        for offset in &self.chunk_offsets {
            let offset = offset + base;
            if wide {
                writer.u64(offset);
            } else {
                writer.u32(offset as u32);
            }
        }
        writer.close();
        writer.raw(&self.extra);
    }
}

/// What a track header states beside the shared model.
#[derive(Debug, Clone)]
pub struct Look {
    pub matrix: [i32; 9],
    pub flags: u32,
    pub layer: u16,
    pub alternate_group: u16,
    pub volume: u16,
    pub width: u32,
    pub height: u32,
    pub handler: [u8; 4],
    pub handler_name: Vec<u8>,
    pub media_header: Vec<u8>,
    pub creation: u64,
    pub modification: u64,
    pub udta: Option<Vec<u8>>,
    pub tref: Option<Vec<u8>>,
}

impl Look {
    /// The header of a track described only by the shared model.
    pub fn of(track: &Track, flavor: Flavor) -> Look {
        let (handler, name, volume): (&[u8; 4], &str, u16) = match track.kind {
            TrackKind::Video => (b"vide", "VideoHandler", 0),
            TrackKind::Audio => (b"soun", "SoundHandler", 0x0100),
            TrackKind::Subtitle => (b"sbtl", "SubtitleHandler", 0),
            TrackKind::Other => (b"meta", "DataHandler", 0),
        };
        let video = track.video.unwrap_or_default();
        Look {
            matrix: super::demux::rotation_matrix(video.rotation, video.width, video.height),
            // Of several subtitle tracks a player shows one: those that
            // are not it are turned off.
            flags: if track.enabled && (track.default || track.kind != TrackKind::Subtitle) {
                3
            } else {
                2
            },
            layer: 0,
            alternate_group: 0,
            volume,
            width: video.width.min(0xFFFF) << 16,
            height: video.height.min(0xFFFF) << 16,
            handler: *handler,
            handler_name: handler_name(name, flavor),
            media_header: Vec::new(),
            creation: 0,
            modification: 0,
            udta: None,
            tref: None,
        }
    }
}

/// A handler's name as each family stores it: QuickTime counts its
/// length, ISO ends it with a zero.
pub fn handler_name(name: &str, flavor: Flavor) -> Vec<u8> {
    let mut bytes = Vec::new();
    match flavor {
        Flavor::QuickTime => {
            bytes.push(name.len().min(255) as u8);
            bytes.extend_from_slice(&name.as_bytes()[..name.len().min(255)]);
        }
        Flavor::Iso => {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(0);
        }
    }
    bytes
}

/// One track to write.
#[derive(Debug, Clone)]
pub struct TrackOut {
    pub track: Track,
    /// The sample entry, whole.
    pub entry: Vec<u8>,
    /// The entries after it, for a track whose samples change
    /// description part way.
    pub more_entries: Vec<Vec<u8>>,
    pub tables: SampleTables,
    pub look: Look,
}

/// A movie to write.
#[derive(Debug, Clone)]
pub struct MovieOut<'a> {
    pub flavor: Flavor,
    pub timescale: u32,
    pub creation: u64,
    pub modification: u64,
    pub tracks: Vec<&'a TrackOut>,
    /// The movie's `udta` payload; nothing when empty.
    pub udta: &'a [u8],
    /// The movie's `meta` payload (QuickTime's keyed metadata).
    pub meta: Option<&'a [u8]>,
    /// Whether the samples follow in movie fragments.
    pub fragmented: bool,
}

fn time_box(
    writer: &mut BoxWriter,
    kind: &[u8; 4],
    flags: u32,
    times: (u64, u64),
    fill: impl Fn(&mut BoxWriter, bool),
) {
    let wide = times.0 > u64::from(u32::MAX) || times.1 > u64::from(u32::MAX);
    fill_times(writer, kind, flags, times, wide, &fill);
}

fn fill_times(
    writer: &mut BoxWriter,
    kind: &[u8; 4],
    flags: u32,
    times: (u64, u64),
    wide: bool,
    fill: &impl Fn(&mut BoxWriter, bool),
) {
    writer.open_full(kind, u8::from(wide), flags);
    if wide {
        writer.u64(times.0);
        writer.u64(times.1);
    } else {
        writer.u32(times.0 as u32);
        writer.u32(times.1 as u32);
    }
    fill(writer, wide);
}

fn sized(writer: &mut BoxWriter, value: u64, wide: bool) {
    if wide {
        writer.u64(value);
    } else {
        writer.u32(value as u32);
    }
}

impl TrackOut {
    /// How long the track plays, in the movie's timescale.
    fn presentation(&self, timescale: u32) -> u64 {
        if !self.track.edits.is_empty() {
            return self.track.edits.iter().map(|edit| edit.duration).sum();
        }
        rescale(self.tables.duration as i64, self.track.timescale, timescale) as u64
    }
}

/// The `moov` box. Chunk offsets are written `base` bytes past the ones
/// the tables hold, as `co64` when `wide`; the box's size depends on
/// neither `base` nor the offsets' values, so a caller sizes the index
/// with any base and writes it again with the true one.
pub fn build_moov(movie: &MovieOut<'_>, base: u64, wide: bool) -> Vec<u8> {
    let timescale = movie.timescale.max(1);
    let duration = movie
        .tracks
        .iter()
        .map(|track| track.presentation(timescale))
        .max()
        .unwrap_or(0);
    let next_track = movie
        .tracks
        .iter()
        .map(|track| track.track.id)
        .max()
        .unwrap_or(0);
    let mut writer = BoxWriter::new();
    writer.open(b"moov");
    let times = (movie.creation, movie.modification);
    let wide_times = duration > u64::from(u32::MAX);
    let mvhd = |writer: &mut BoxWriter, wide: bool| {
        writer.u32(timescale);
        sized(writer, duration, wide);
    };
    if wide_times {
        fill_times(&mut writer, b"mvhd", 0, times, true, &mvhd);
    } else {
        time_box(&mut writer, b"mvhd", 0, times, mvhd);
    }
    writer.u32(0x0001_0000);
    writer.u16(0x0100);
    writer.zeros(10);
    for value in IDENTITY {
        writer.u32(value as u32);
    }
    writer.zeros(24);
    writer.u32(next_track.saturating_add(1));
    writer.close();

    for out in &movie.tracks {
        let track = &out.track;
        let look = &out.look;
        let presentation = out.presentation(timescale);
        writer.open(b"trak");
        let tkhd = |writer: &mut BoxWriter, wide: bool| {
            writer.u32(track.id);
            writer.u32(0);
            sized(writer, presentation, wide);
        };
        let times = (look.creation, look.modification);
        if presentation > u64::from(u32::MAX) {
            fill_times(&mut writer, b"tkhd", look.flags, times, true, &tkhd);
        } else {
            time_box(&mut writer, b"tkhd", look.flags, times, tkhd);
        }
        writer.zeros(8);
        writer.u16(look.layer);
        writer.u16(look.alternate_group);
        writer.u16(look.volume);
        writer.u16(0);
        for value in look.matrix {
            writer.u32(value as u32);
        }
        writer.u32(look.width);
        writer.u32(look.height);
        writer.close();
        if !track.edits.is_empty() {
            write_edits(&mut writer, &track.edits);
        }
        if let Some(tref) = &look.tref {
            writer.leaf(b"tref", tref);
        }
        writer.open(b"mdia");
        let media_duration = out.tables.duration;
        let mdhd = |writer: &mut BoxWriter, wide: bool| {
            writer.u32(track.timescale);
            sized(writer, media_duration, wide);
        };
        if media_duration > u64::from(u32::MAX) {
            fill_times(&mut writer, b"mdhd", 0, times, true, &mdhd);
        } else {
            time_box(&mut writer, b"mdhd", 0, times, mdhd);
        }
        let language = three_letters(&track.language).unwrap_or("und");
        writer.u16(language_code(language));
        writer.u16(0);
        writer.close();
        // What three letters do not say has a box of its own.
        if !is_plain(&track.language) && !track.language.is_empty() {
            writer.open_full(b"elng", 0, 0);
            writer.raw(track.language.as_bytes());
            writer.u8(0);
            writer.close();
        }
        writer.open_full(b"hdlr", 0, 0);
        match movie.flavor {
            Flavor::QuickTime => writer.raw(b"mhlr"),
            Flavor::Iso => writer.u32(0),
        }
        writer.raw(&look.handler);
        writer.zeros(12);
        writer.raw(&look.handler_name);
        writer.close();
        writer.open(b"minf");
        if look.media_header.is_empty() {
            match track.kind {
                TrackKind::Video => {
                    writer.open_full(b"vmhd", 0, 1);
                    writer.zeros(8);
                    writer.close();
                }
                TrackKind::Audio => {
                    writer.open_full(b"smhd", 0, 0);
                    writer.zeros(4);
                    writer.close();
                }
                _ => {
                    writer.open_full(b"nmhd", 0, 0);
                    writer.close();
                }
            }
        } else {
            writer.raw(&look.media_header);
        }
        if movie.flavor == Flavor::QuickTime {
            writer.open_full(b"hdlr", 0, 0);
            writer.raw(b"dhlralis");
            writer.zeros(12);
            writer.raw(&handler_name("DataHandler", Flavor::QuickTime));
            writer.close();
        }
        writer.open(b"dinf");
        writer.open_full(b"dref", 0, 0);
        writer.u32(1);
        writer.open_full(b"url ", 0, 1);
        writer.close();
        writer.close();
        writer.close();
        writer.open(b"stbl");
        writer.open_full(b"stsd", 0, 0);
        writer.u32(out.more_entries.len() as u32 + 1);
        writer.raw(&out.entry);
        for entry in &out.more_entries {
            writer.raw(entry);
        }
        writer.close();
        out.tables.write(&mut writer, base, wide);
        writer.close();
        writer.close();
        writer.close();
        if let Some(udta) = &look.udta {
            writer.leaf(b"udta", udta);
        }
        writer.close();
    }
    if movie.fragmented {
        writer.open(b"mvex");
        for out in &movie.tracks {
            writer.open_full(b"trex", 0, 0);
            writer.u32(out.track.id);
            writer.u32(1);
            writer.zeros(12);
            writer.close();
        }
        writer.close();
    }
    if !movie.udta.is_empty() {
        writer.leaf(b"udta", movie.udta);
    }
    if let Some(meta) = movie.meta {
        writer.leaf(b"meta", meta);
    }
    writer.finish()
}

fn write_edits(writer: &mut BoxWriter, edits: &[Edit]) {
    let wide = edits.iter().any(|edit| {
        edit.duration > u64::from(u32::MAX)
            || edit
                .media_time
                .is_some_and(|time| time > i64::from(i32::MAX))
    });
    writer.open(b"edts");
    writer.open_full(b"elst", u8::from(wide), 0);
    writer.u32(edits.len() as u32);
    for edit in edits {
        let media_time = edit.media_time.unwrap_or(-1);
        if wide {
            writer.u64(edit.duration);
            writer.u64(media_time as u64);
        } else {
            writer.u32(edit.duration as u32);
            writer.u32(media_time as i32 as u32);
        }
        writer.u32(0x0001_0000);
    }
    writer.close();
    writer.close();
}

/// The header of an `mdat` box that holds `length` bytes: 8 bytes, or 16
/// when the box passes 4 GiB.
pub fn mdat_header(length: u64) -> Vec<u8> {
    let mut header = Vec::with_capacity(16);
    match u32::try_from(length + 8) {
        Ok(size) => {
            header.extend_from_slice(&size.to_be_bytes());
            header.extend_from_slice(b"mdat");
        }
        Err(_) => {
            header.extend_from_slice(&1u32.to_be_bytes());
            header.extend_from_slice(b"mdat");
            header.extend_from_slice(&(length + 16).to_be_bytes());
        }
    }
    header
}

/// Where a push muxer puts the index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// After the media.
    End,
    /// Before the media, in this many bytes left free for it.
    Reserve(u64),
    /// Before the media, in exactly the bytes it takes: `finish` hands
    /// it back to be inserted (`Finished::insert`), which a caller can
    /// do that still holds everything written.
    Front,
    /// A short one first, then one with each piece of about this many
    /// milliseconds.
    Fragmented(u32),
}

/// How a push muxer writes.
#[derive(Debug, Clone)]
pub struct WriterOptions {
    pub brand: Brand,
    pub layout: Layout,
    pub metadata: Metadata,
}

/// When a packet plays, for `Mp4Writer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketTime {
    pub dts: i64,
    pub pts: i64,
    /// The packet's own statement of how long it lasts, when it makes
    /// one. The next packet's time overrules it, so it matters for a
    /// track's last packet only; that one lasts as long as the gap
    /// before it when it does not say.
    pub duration: Option<u32>,
    pub keyframe: bool,
}

/// Bytes to write over a place already written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub offset: u64,
    pub bytes: Vec<u8>,
    pub what: &'static str,
}

/// What `Mp4Writer::finish` leaves to do and to say.
#[derive(Debug, Default)]
pub struct Finished {
    pub patches: Vec<Patch>,
    /// With `Layout::Front`: the index, to be put in at `offset` of the
    /// file as it was written (after the patches), moving what follows.
    /// Its chunk offsets already count its own length.
    pub insert: Option<Patch>,
    pub warnings: Vec<String>,
    /// What the subtitles lost on their way in.
    pub losses: Vec<String>,
    /// Whether the index went after the media: the `End` layout, or a
    /// `Reserve` whose room was too small for it.
    pub index_last: bool,
}

struct FragmentSample {
    size: u32,
    duration: u32,
    composition: i32,
    sync: bool,
}

struct WriterTrack {
    out: TrackOut,
    first: Option<(i64, i64)>,
    /// Ticks of the track's media before what is presented first, beside
    /// any reordering: a decoder's priming (Opus pre-skip), stated by a
    /// demuxer whose container says so (`set_priming`).
    priming: i64,
    /// How much of the track's media is presented, when less than all of
    /// it after the priming: an encoder's padding at the end is not
    /// (`set_length`).
    length: Option<i64>,
    /// Ticks at the end of the track's media not presented: an
    /// encoder's padding (`set_padding`).
    padding: i64,
    /// The roll distance of every sample, for a codec whose decoder
    /// needs the frames before one to give it whole (AAC: -1), written
    /// as a `roll` sample group (`set_roll`).
    roll: Option<i16>,
    /// Boxes to end the sample entry with (`colr`, `pasp`), and whether
    /// a `btrt` is made for it at the end (`set_entry_boxes`).
    entry_boxes: Vec<u8>,
    bitrate_box: bool,
    /// The same for each entry of `TrackOut::more_entries`.
    more_boxes: Vec<Vec<u8>>,
    /// The sample description (from 1) of the packets to come
    /// (`use_description`), and of the packets taken last (the open
    /// chunk's, or those of the piece being gathered).
    description: u32,
    last_description: u32,
    /// The decode time of the packet taken last.
    last: Option<i64>,
    last_delta: u32,
    /// The fragment being gathered: its samples, their bytes, and the
    /// decode time of the first.
    fragment: Vec<FragmentSample>,
    fragment_data: Vec<u8>,
    fragment_start: i64,
    /// The earliest and the latest time a packet is shown at.
    least_shown: Option<i64>,
    latest_shown: Option<i64>,
    /// Whether the packets come without decode times, in decoding
    /// order with only the time each is shown (an encoder's B-frames):
    /// their decode times are worked out from those (`derive_times`).
    derive: bool,
    /// With `derive`: each packet's shown time, in decoding order (all
    /// of them, or a fragmented file's piece's), the delay of decoding
    /// before showing once fixed, and the last packet's own duration.
    shown: Vec<i64>,
    delay: Option<i64>,
    last_given: Option<u32>,
    /// The most frames any of the track's streams says it reorders: a
    /// fragmented file's delay is fixed with its first piece, and a
    /// later stretch may need more than that piece shows
    /// (`expect_reordering`).
    reorder: u32,
    /// A fragmented file's: how long after the start of the movie the
    /// track's first packet is decoded, in its ticks, fixed with its
    /// first piece.
    late: Option<i64>,
    /// A text track's cues, which are made into samples here.
    cues: Option<Cues>,
}

/// A text track's cues on their way to being samples.
struct Cues {
    lane: CueLane,
    /// What a packet given to `Mp4Writer::write` for the track is: a cue
    /// in this form, its times in these ticks a second.
    form: Form,
    scale: u32,
    /// What reading such packets lost.
    lost: subtitle::Lost,
    /// Whether text went that is over before the movie starts.
    before_start: bool,
}

impl Cues {
    /// Notes that samples of `sizes` bytes were left out, over before the
    /// movie starts.
    fn leave_out(&mut self, sizes: &[u32]) {
        let blank = self.lane.blank_size();
        self.before_start |= sizes.iter().any(|size| *size > blank);
    }
}

/// The most a chunk holds before the next begins.
const CHUNK_BYTES: u64 = 1 << 20;

/// The most bytes a fragmented file's piece gathers: past them it is
/// written at the next packet, key frame or not, so a stream without key
/// frames is not held whole.
const FRAGMENT_BYTES: usize = 32 << 20;

/// The most ticks a second a movie counts in for its edit lists to be
/// exact in tracks of several rates (44.1 and 48 kHz share 7,056,000).
const MOST_MOVIE_TIMESCALE: u32 = 10_000_000;

/// The most descriptions a track takes beside its first.
const MOST_DESCRIPTIONS: usize = 255;

/// A muxer fed one packet at a time.
pub struct Mp4Writer {
    options: WriterOptions,
    tracks: Vec<WriterTrack>,
    /// Bytes written so far: where the next lands.
    position: u64,
    started: bool,
    /// Where the `mdat` box starts, and the reserved room before it.
    mdat_at: u64,
    reserve_at: u64,
    chunk: Option<(usize, u64)>,
    sequence: u32,
    /// The time the presentation starts at, in seconds as a fraction
    /// (ticks, timescale), fixed when a fragmented file's first piece
    /// is written.
    origin: Option<(i64, u32)>,
    udta: Vec<u8>,
    meta: Option<Vec<u8>>,
    /// The chapters, and the track that names them once `finish` has
    /// written it.
    chapters: Vec<Chapter>,
    chapter_track: Option<TrackOut>,
    /// The movie's timescale.
    timescale: u32,
    /// Whether the packets' times are a clock of their own (an
    /// encoder's), so that where each track starts is said with an edit
    /// list made here.
    own_timeline: bool,
    /// Whether a packet's `pts` is when it is shown on the movie's
    /// clock (an encoder's timestamps), so that a late track is late by
    /// its first shown time (`set_shown_times`). Otherwise by its first
    /// decode time, its reordering cut by its edit's media time (a
    /// demuxer's packets, whose first decode time is where they start).
    shown_times: bool,
    /// Whether any track's samples are made of cues.
    has_cues: bool,
}

impl Mp4Writer {
    /// A muxer of `tracks`. A track's codec the container cannot hold is
    /// refused here, before anything is written. A subtitle track takes
    /// cues (`cue`), or packets that hold one each (`write`), as `codec`
    /// says: SubRip for `Text`, which is written as `tx3g`, and WebVTT.
    pub fn new(tracks: Vec<Track>, options: WriterOptions) -> Result<Mp4Writer, MediaError> {
        if tracks.is_empty() {
            return Err(MediaError::malformed("a file needs at least one track"));
        }
        let flavor = options.brand.flavor();
        let mut prepared = Vec::new();
        let picture = tracks.iter().find_map(|track| track.video);
        let mut texts = Vec::new();
        for (index, mut track) in tracks.into_iter().enumerate() {
            track.id = index as u32 + 1;
            track.edits.clear();
            if track.kind == TrackKind::Subtitle {
                if options.brand == Brand::M4a {
                    return Err(MediaError::unsupported("an M4A file holds no subtitles"));
                }
                let dialect = track.codec.dialect().unwrap_or(Dialect::SubRip);
                let form = Form::new(dialect, &track.config);
                texts.push((index, form, track.timescale));
                track.timescale = text::TIMESCALE;
                track.native = None;
                let (entry, look) = text::describe(&track, picture, flavor)?;
                prepared.push((track, entry, look));
                continue;
            }
            // AV1 from an encoder comes without its record: it is read
            // from the first key frame (`set_config`), and the entry
            // made then.
            let awaited =
                track.codec == Codec::Av1 && track.config.is_empty() && track.native.is_none();
            let entry = if awaited {
                Vec::new()
            } else {
                entry::write(&track, flavor, false)?
            };
            let look = Look::of(&track, flavor);
            prepared.push((track, entry, look));
        }
        let (udta, _) = tags::write(&options.metadata, flavor);
        let mut writer = Mp4Writer::prepared(prepared, options, udta, None, 1000)?;
        writer.own_timeline = true;
        writer.has_cues = !texts.is_empty();
        for (index, form, scale) in texts {
            let found = &mut writer.tracks[index];
            let webvtt = found.out.track.codec == Codec::WebVtt;
            found.cues = Some(Cues {
                lane: CueLane::new(webvtt, text::font_size(picture)),
                form,
                scale,
                lost: subtitle::Lost::default(),
                before_start: false,
            });
        }
        Ok(writer)
    }

    /// Says that the packets `write` is given for subtitle track `track`
    /// hold a cue each in `form`.
    pub fn read_cues_as(&mut self, track: usize, form: Form) {
        if let Some(cues) = self
            .tracks
            .get_mut(track)
            .and_then(|found| found.cues.as_mut())
        {
            cues.form = form;
        }
    }

    /// Takes a cue of subtitle track `track`, its times in microseconds
    /// on the other tracks' clock. Cues come in order of their start,
    /// ahead of the other tracks' packets of that time where the file is
    /// to hold them side by side; what lies between them and what they
    /// share is worked out here (`text::CueLane`). Nothing is written by
    /// this: the samples go out with the packets of the other tracks.
    pub fn cue(&mut self, track: usize, cue: Cue) -> Result<(), MediaError> {
        let cues = self
            .tracks
            .get_mut(track)
            .and_then(|found| found.cues.as_mut());
        match cues {
            Some(cues) => cues.lane.add(cue),
            None => Err(MediaError::malformed(format!(
                "there is no subtitle track {track}"
            ))),
        }
    }

    /// Takes a packet of a subtitle track; `false` for any other's.
    fn take_cue(
        &mut self,
        track: usize,
        time: &PacketTime,
        data: &[u8],
    ) -> Result<bool, MediaError> {
        let cues = self
            .tracks
            .get_mut(track)
            .and_then(|found| found.cues.as_mut());
        let Some(cues) = cues else {
            return Ok(false);
        };
        let micros = |ticks: i64| rescale(ticks, cues.scale, 1_000_000);
        let end = time
            .pts
            .saturating_add(i64::from(time.duration.unwrap_or(0)));
        let (start, end) = (micros(time.pts), micros(end));
        let cue = cues.form.decode(data, start, end, &mut cues.lost);
        cues.lane.add_in_file_order(cue)?;
        Ok(true)
    }

    /// Writes the text samples that are certain and start before `until`
    /// (ticks, ticks a second); all there are at the end (`None`).
    fn write_text(
        &mut self,
        until: Option<(i64, u32)>,
        out: &mut dyn Write,
    ) -> Result<(), MediaError> {
        if !self.has_cues {
            return Ok(());
        }
        for index in 0..self.tracks.len() {
            loop {
                let found = &mut self.tracks[index];
                let Some(cues) = &mut found.cues else {
                    break;
                };
                let until = until.map(|(ticks, scale)| rescale(ticks, scale, text::TIMESCALE));
                let Some(sample) = cues.lane.settle(until) else {
                    break;
                };
                let time = PacketTime {
                    dts: sample.start,
                    pts: sample.start,
                    duration: Some(sample.duration),
                    keyframe: true,
                };
                self.put(index, time, &sample.data, out)?;
            }
        }
        Ok(())
    }

    /// `write_text` for the time of a packet of `track`.
    fn text_before(
        &mut self,
        track: usize,
        time: &PacketTime,
        out: &mut dyn Write,
    ) -> Result<(), MediaError> {
        if !self.has_cues {
            return Ok(());
        }
        let scale = self
            .tracks
            .get(track)
            .map_or(1, |found| found.out.track.timescale);
        self.write_text(Some((time.dts, scale)), out)
    }

    /// A muxer of tracks whose sample entries and headers are made
    /// already (a file being rewritten brings its own), with the movie's
    /// `udta` and `meta` payloads and its timescale. The tracks' edit
    /// lists are written as they are given: packets' times are the
    /// media's own, and nothing is made of where they start.
    pub fn prepared(
        tracks: Vec<(Track, Vec<u8>, Look)>,
        options: WriterOptions,
        udta: Vec<u8>,
        meta: Option<Vec<u8>>,
        timescale: u32,
    ) -> Result<Mp4Writer, MediaError> {
        let mut writer_tracks = Vec::new();
        for (track, entry, look) in tracks {
            if track.timescale == 0 {
                return Err(MediaError::malformed("a track's timescale is zero"));
            }
            if options.brand == Brand::M4a && track.kind == TrackKind::Video {
                return Err(MediaError::unsupported("an M4A file holds no video track"));
            }
            // A fragmented file's index holds no samples, so none of
            // one size either.
            let fragmented = matches!(options.layout, Layout::Fragmented(_));
            let tables = match track.frame {
                Some(frame) if !fragmented => SampleTables::constant(frame.bytes),
                _ => SampleTables::default(),
            };
            writer_tracks.push(WriterTrack {
                out: TrackOut {
                    track,
                    entry,
                    more_entries: Vec::new(),
                    tables,
                    look,
                },
                first: None,
                priming: 0,
                length: None,
                padding: 0,
                roll: None,
                entry_boxes: Vec::new(),
                bitrate_box: false,
                more_boxes: Vec::new(),
                description: 1,
                last_description: 1,
                last: None,
                last_delta: 0,
                fragment: Vec::new(),
                fragment_data: Vec::new(),
                fragment_start: 0,
                least_shown: None,
                latest_shown: None,
                derive: false,
                shown: Vec::new(),
                delay: None,
                last_given: None,
                reorder: 0,
                late: None,
                cues: None,
            });
        }
        Ok(Mp4Writer {
            options,
            tracks: writer_tracks,
            position: 0,
            started: false,
            mdat_at: 0,
            reserve_at: 0,
            chunk: None,
            sequence: 0,
            origin: None,
            udta,
            meta,
            chapters: Vec::new(),
            chapter_track: None,
            timescale: timescale.max(1),
            own_timeline: false,
            shown_times: false,
            has_cues: false,
        })
    }

    /// Says that the first `ticks` of a track's media are not to be
    /// presented (an encoder's priming samples): the edit list a muxer
    /// on its own timeline makes for the track starts after them.
    pub fn set_priming(&mut self, track: usize, ticks: i64) {
        if let Some(found) = self.tracks.get_mut(track) {
            found.priming = ticks.max(0);
        }
    }

    /// Says that only `ticks` of a track's media are presented after
    /// its priming (an encoder's padding at the end is not): the edit
    /// list a muxer on its own timeline makes ends there.
    pub fn set_length(&mut self, track: usize, ticks: i64) {
        if let Some(found) = self.tracks.get_mut(track) {
            found.length = Some(ticks.max(0));
        }
    }

    /// Says that the last `ticks` of a track's media are an encoder's
    /// padding, not presented: the edit list a muxer on its own
    /// timeline makes ends before them.
    pub fn set_padding(&mut self, track: usize, ticks: i64) {
        if let Some(found) = self.tracks.get_mut(track) {
            found.padding = ticks.max(0);
        }
    }

    /// Says that every sample of a track needs the `distance` before it
    /// (negative) decoded first to be given whole: written as a `roll`
    /// sample group, which tells a player starting or cutting there to
    /// decode from that far back (AAC's is -1).
    pub fn set_roll(&mut self, track: usize, distance: i16) {
        if let Some(found) = self.tracks.get_mut(track) {
            found.roll = Some(distance);
        }
    }

    /// Boxes to add at the end of a track's sample entry (a video
    /// track's `colr` and `pasp`), and whether to add a `btrt` with the
    /// rates its samples turn out to have (not in a fragmented file,
    /// whose index is written before them).
    pub fn set_entry_boxes(&mut self, track: usize, boxes: Vec<u8>, bitrate_box: bool) {
        if let Some(found) = self.tracks.get_mut(track) {
            found.entry_boxes = boxes;
            found.bitrate_box = bitrate_box;
        }
    }

    /// Stores a track's parameter sets in band: its sample entry becomes
    /// `avc3` (H.264) or `hev1` (HEVC), which lets a sample carry sets
    /// that take the place of the entry's. False for another codec, or
    /// once the index is written.
    pub fn set_in_band(&mut self, track: usize) -> bool {
        let written = self.origin.is_some();
        match self.tracks.get_mut(track) {
            Some(found) if !written => entry::set_in_band(&mut found.out.entry),
            _ => false,
        }
    }

    /// Says that packets of `track` may be reordered by up to `frames`,
    /// as a stream to come states: a fragmented file, which fixes the
    /// delay from decoding to showing with its first piece, leaves room.
    pub fn expect_reordering(&mut self, track: usize, frames: u32) {
        if let Some(found) = self.tracks.get_mut(track) {
            found.reorder = found.reorder.max(frames.min(16));
        }
    }

    /// Adds a sample description to `track`, for packets coded with
    /// other parameters than its first (a stretch copied from another
    /// encoder's stream): `other`'s codec, size and configuration, and
    /// `boxes` to end the entry with. Its number, from 1 (the track's
    /// own), for `use_description`. A fragmented file takes it only
    /// before its first piece, which the index goes out with.
    pub fn add_description(
        &mut self,
        track: usize,
        other: &Track,
        boxes: Vec<u8>,
    ) -> Result<u32, MediaError> {
        let flavor = self.options.brand.flavor();
        if self.origin.is_some() {
            return Err(MediaError::malformed(
                "a fragmented file's index is already written: its descriptions are added before the first piece",
            ));
        }
        let Some(found) = self.tracks.get_mut(track) else {
            return Err(MediaError::malformed(format!("there is no track {track}")));
        };
        if found.out.track.codec != other.codec || other.kind != TrackKind::Video {
            return Err(MediaError::malformed(format!(
                "track {track} is {}: a description of {} {} does not go with it",
                found.out.track.codec.name(),
                other.codec.name(),
                other.kind.name()
            )));
        }
        if found.out.more_entries.len() >= MOST_DESCRIPTIONS {
            return Err(MediaError::malformed(format!(
                "a track takes at most {} descriptions",
                MOST_DESCRIPTIONS + 1
            )));
        }
        found
            .out
            .more_entries
            .push(entry::write(other, flavor, false)?);
        found.more_boxes.push(boxes);
        Ok(found.out.more_entries.len() as u32 + 1)
    }

    /// Says which of a track's descriptions (from 1) the packets to come
    /// are coded as.
    pub fn use_description(&mut self, track: usize, number: u32) -> Result<(), MediaError> {
        match self.tracks.get_mut(track) {
            Some(found) if number >= 1 && number as usize <= found.out.more_entries.len() + 1 => {
                found.description = number;
                Ok(())
            }
            Some(_) => Err(MediaError::malformed(format!(
                "track {track} has no description {number}"
            ))),
            None => Err(MediaError::malformed(format!("there is no track {track}"))),
        }
    }

    /// Names points of the movie (`Chapter::start`, from the start of
    /// the presentation): a `chpl` list, which players of the MP4 family
    /// read, and a QuickTime text track the other tracks refer to, which
    /// Apple's read. A fragmented file, whose tracks are fixed before its
    /// length is known, has the list alone. Before the first packet.
    pub fn set_chapters(&mut self, mut chapters: Vec<Chapter>) {
        crate::order::sort_by_key(&mut chapters, |chapter| chapter.start);
        self.udta.extend_from_slice(&chapters::list(&chapters));
        self.chapters = chapters;
    }

    /// Says that a track's packets come without decode times: in
    /// decoding order, each stamped only with when it is shown, as a
    /// browser's encoder hands out B-frames (their `dts` is ignored).
    /// The decode times are worked out from the shown ones
    /// (`derive_times`), so that the first frame is still shown at its
    /// time and every frame kept. Before the track's first packet; not
    /// for a track of constant frames.
    pub fn derive_decode_times(&mut self, track: usize) {
        if let Some(found) = self.tracks.get_mut(track)
            && found.first.is_none()
            && found.out.track.frame.is_none()
        {
            found.derive = true;
        }
    }

    /// Says that packets' `pts` are when each is shown on one clock for
    /// all tracks (an encoder's timestamps, with decode times before
    /// them for reordered frames): a track that starts late waits from
    /// the first track's first shown packet to its own.
    pub fn set_shown_times(&mut self) {
        self.shown_times = true;
    }

    /// Sets the movie's timescale, which edit lists are counted in: a
    /// track's sampling rate makes its edits exact to the sample.
    /// Before the first packet only.
    pub fn set_movie_timescale(&mut self, timescale: u32) {
        if !self.started {
            self.timescale = timescale.max(1);
        }
    }

    /// Has edit lists counted finely enough to cut each audio track to
    /// the sample: the movie's timescale is the least multiple of the
    /// tracks' (their sampling rates). Rates with none below
    /// `MOST_MOVIE_TIMESCALE` get the first track's; a file without
    /// sound keeps its own. Before the first packet only.
    pub fn count_edits_in_samples(&mut self) {
        let mut scale = None;
        for found in &self.tracks {
            if found.out.track.kind != TrackKind::Audio {
                continue;
            }
            let own = found.out.track.timescale.max(1);
            let current = scale.unwrap_or(own);
            let shared = u64::from(current / gcd(current, own)) * u64::from(own);
            scale = Some(match u32::try_from(shared) {
                Ok(shared) if shared <= MOST_MOVIE_TIMESCALE => shared,
                _ => current,
            });
        }
        if let Some(scale) = scale {
            self.set_movie_timescale(scale);
        }
    }

    /// A track's timescale and codec.
    pub fn timescale(&self, track: usize) -> Option<u32> {
        self.tracks
            .get(track)
            .map(|found| found.out.track.timescale)
    }

    pub fn kind(&self, track: usize) -> Option<TrackKind> {
        self.tracks.get(track).map(|found| found.out.track.kind)
    }

    pub fn codec(&self, track: usize) -> Option<&Codec> {
        self.tracks.get(track).map(|found| &found.out.track.codec)
    }

    /// Whether a track still waits for its codec configuration.
    pub fn awaits_config(&self, track: usize) -> bool {
        self.tracks
            .get(track)
            .is_some_and(|found| found.out.entry.is_empty())
    }

    /// Gives a track the codec configuration it was made without. Too
    /// late once the index is written (a fragmented file's first piece).
    pub fn set_config(&mut self, track: usize, config: Vec<u8>) -> Result<(), MediaError> {
        let flavor = self.options.brand.flavor();
        let written = self.origin.is_some();
        let Some(found) = self.tracks.get_mut(track) else {
            return Err(MediaError::malformed(format!("there is no track {track}")));
        };
        if written {
            return Err(MediaError::malformed(
                "the file's index is already written; a configuration comes before the first piece",
            ));
        }
        found.out.track.config = config;
        found.out.entry = entry::write(&found.out.track, flavor, false)?;
        Ok(())
    }

    /// Refuses to write an index while a track has no description.
    fn check_described(&self) -> Result<(), MediaError> {
        match self
            .tracks
            .iter()
            .position(|found| found.out.entry.is_empty())
        {
            Some(track) => Err(MediaError::malformed(format!(
                "track {track} ({}) has no codec configuration, and no key frame came to read one from",
                self.tracks[track].out.track.codec.name()
            ))),
            None => Ok(()),
        }
    }

    /// Bytes written so far.
    pub fn position(&self) -> u64 {
        self.position
    }

    fn emit(&mut self, out: &mut dyn Write, bytes: &[u8]) -> Result<(), MediaError> {
        out.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }

    fn start(&mut self, out: &mut dyn Write) -> Result<(), MediaError> {
        if self.started {
            return Ok(());
        }
        self.started = true;
        let fragmented = matches!(self.options.layout, Layout::Fragmented(_));
        let tracks: Vec<&Track> = self.tracks.iter().map(|track| &track.out.track).collect();
        let head = ftyp(self.options.brand, &tracks, fragmented);
        self.emit(out, &head)?;
        match self.options.layout {
            Layout::Fragmented(_) => return Ok(()),
            Layout::Reserve(room) => {
                self.reserve_at = self.position;
                let room = room.clamp(8, u64::from(u32::MAX));
                let mut free = Vec::with_capacity(8);
                free.extend_from_slice(&(room as u32).to_be_bytes());
                free.extend_from_slice(b"free");
                self.emit(out, &free)?;
                // Zeros, a piece at a time: the room may be megabytes.
                let zeros = [0u8; 4096];
                let mut left = room - 8;
                while left > 0 {
                    let piece = left.min(zeros.len() as u64) as usize;
                    self.emit(out, &zeros[..piece])?;
                    left -= piece as u64;
                }
            }
            Layout::End | Layout::Front => {}
        }
        // The media's box, its 64-bit length to be written back.
        self.mdat_at = self.position;
        let mut header = Vec::with_capacity(16);
        header.extend_from_slice(&1u32.to_be_bytes());
        header.extend_from_slice(b"mdat");
        header.extend_from_slice(&16u64.to_be_bytes());
        self.emit(out, &header)
    }

    fn check(&self, track: usize, time: &PacketTime) -> Result<(), MediaError> {
        let Some(found) = self.tracks.get(track) else {
            return Err(MediaError::malformed(format!("there is no track {track}")));
        };
        // Times this far out are not times, and sums of them would not
        // fit.
        let limit = 1i64 << 62;
        if time.dts.abs() > limit || time.pts.abs() > limit {
            return Err(MediaError::malformed("a packet's time is out of range"));
        }
        if !found.derive
            && let Some(last) = found.last
            && time.dts < last
        {
            return Err(MediaError::malformed(format!(
                "track {track}: a packet's decode time ({}) is before the last one's ({last}); packets must come in decoding order (give decode times when frames are reordered)",
                time.dts
            )));
        }
        Ok(())
    }

    /// Takes a packet whose `length` bytes the caller writes itself,
    /// straight after whatever this call writes to `out` (the file's
    /// start, before the first packet): the muxer only needs to know
    /// they are there. Not for the fragmented layout, which gathers a
    /// piece before writing it.
    pub fn account(
        &mut self,
        track: usize,
        time: PacketTime,
        length: u64,
        out: &mut dyn Write,
    ) -> Result<(), MediaError> {
        if matches!(self.options.layout, Layout::Fragmented(_)) {
            return Err(MediaError::malformed(
                "a fragmented file's packets go through the muxer",
            ));
        }
        if self
            .tracks
            .get(track)
            .is_some_and(|found| found.cues.is_some())
        {
            return Err(MediaError::malformed(
                "a subtitle track takes cues, not samples",
            ));
        }
        self.text_before(track, &time, out)?;
        self.count(track, time, length, out)
    }

    /// `account`, for a sample made here too.
    fn count(
        &mut self,
        track: usize,
        time: PacketTime,
        length: u64,
        out: &mut dyn Write,
    ) -> Result<(), MediaError> {
        self.check(track, &time)?;
        let size = u32::try_from(length)
            .map_err(|_| MediaError::malformed("a packet larger than 4 GiB"))?;
        self.start(out)?;
        let position = self.position;
        let found = &mut self.tracks[track];
        let delta = found.note_time(&time)?;
        if let (Some(delta), None) = (delta, found.out.track.frame) {
            found.out.tables.amend_last_duration(delta);
        }
        // A chunk's samples share one description.
        let described = found.last_description == found.description;
        found.last_description = found.description;
        let continues = described
            && matches!(self.chunk, Some((current, bytes)) if current == track && bytes < CHUNK_BYTES);
        if !continues {
            found.out.tables.begin_chunk(position);
            found.out.tables.describe_chunk(found.description);
            self.chunk = Some((track, 0));
        }
        if let Some((_, bytes)) = &mut self.chunk {
            *bytes += length;
        }
        found.note_shown(&time);
        let provisional = found.provisional(&time);
        match found.out.track.frame {
            Some(frame) => {
                let frames = size / frame.bytes.max(1);
                found.out.tables.push_constant(frames, frame.ticks);
            }
            None => {
                let composition = composition(&time)?;
                found
                    .out
                    .tables
                    .push(size, provisional, composition, time.keyframe);
            }
        }
        self.position += length;
        Ok(())
    }

    /// Takes a packet and writes it (or, in the fragmented layout, holds
    /// it until its piece is full).
    pub fn write(
        &mut self,
        track: usize,
        time: PacketTime,
        data: &[u8],
        out: &mut dyn Write,
    ) -> Result<(), MediaError> {
        if self.has_cues {
            if self.take_cue(track, &time, data)? {
                return Ok(());
            }
            self.text_before(track, &time, out)?;
        }
        self.put(track, time, data, out)
    }

    /// `write`, for a sample as the file holds it.
    fn put(
        &mut self,
        track: usize,
        time: PacketTime,
        data: &[u8],
        out: &mut dyn Write,
    ) -> Result<(), MediaError> {
        let Layout::Fragmented(millis) = self.options.layout else {
            self.count(track, time, data.len() as u64, out)?;
            out.write_all(data)?;
            return Ok(());
        };
        self.check(track, &time)?;
        let size = u32::try_from(data.len())
            .map_err(|_| MediaError::malformed("a packet larger than 4 GiB"))?;
        self.start(out)?;
        // A piece ends where the next can start: at a key frame of the
        // video, or anywhere when there is none.
        let has_video = self
            .tracks
            .iter()
            .any(|found| found.out.track.kind == TrackKind::Video);
        let found = &self.tracks[track];
        let leads = !has_video || found.out.track.kind == TrackKind::Video;
        let elapsed = time.dts - found.fragment_start;
        let target = i64::from(millis) * i64::from(found.out.track.timescale) / 1000;
        let gathered: usize = self
            .tracks
            .iter()
            .map(|track| track.fragment_data.len())
            .sum();
        let full = !found.fragment.is_empty()
            && (found.last_description != found.description
                || (leads && time.keyframe && elapsed >= target)
                || gathered >= FRAGMENT_BYTES);
        let found = &mut self.tracks[track];
        let delta = found.note_time(&time)?;
        // A text sample lasts what it says: the first may have been cut.
        if let (Some(delta), Some(last), None) = (delta, found.fragment.last_mut(), &found.cues) {
            last.duration = delta;
        }
        if full {
            self.flush(out)?;
        }
        let origin = self.origin;
        let found = &mut self.tracks[track];
        let Some(time) = found.clipped_at(time, size, origin) else {
            return Ok(());
        };
        found.last_description = found.description;
        if found.fragment.is_empty() {
            found.fragment_start = time.dts;
        }
        found.note_shown(&time);
        let provisional = found.provisional(&time);
        found.fragment.push(FragmentSample {
            size,
            duration: provisional,
            composition: composition(&time)?,
            sync: time.keyframe,
        });
        found.fragment_data.extend_from_slice(data);
        Ok(())
    }

    /// What the file does not hold of the cues it was given.
    fn lost_of_text(&self) -> Vec<String> {
        let mut losses = Vec::new();
        for cues in self.tracks.iter().filter_map(|found| found.cues.as_ref()) {
            let mut lost = cues.lost.clone();
            lost.append(&cues.lane.lost);
            losses.extend(lost.sentences());
            if cues.before_start {
                losses.push(
                    "the subtitles that end before the picture and the sound start were left out"
                        .to_string(),
                );
            }
        }
        losses
    }

    fn movie(&self, fragmented: bool) -> MovieOut<'_> {
        MovieOut {
            flavor: self.options.brand.flavor(),
            timescale: self.timescale,
            creation: 0,
            modification: 0,
            tracks: self
                .tracks
                .iter()
                .map(|found| &found.out)
                .chain(&self.chapter_track)
                .collect(),
            udta: &self.udta,
            meta: self.meta.as_deref(),
            fragmented,
        }
    }

    /// The earliest first packet of any track, as ticks of a timescale.
    /// By decode time, or with `shown` by the time the first packet is
    /// shown.
    fn earliest(&self, shown: bool) -> Option<(i64, u32)> {
        let mut earliest: Option<(i64, u32)> = None;
        // Subtitles start when they do; the movie starts with its picture
        // or its sound, where it has one.
        let any_media = self
            .tracks
            .iter()
            .any(|found| found.cues.is_none() && found.first.is_some());
        for found in &self.tracks {
            if any_media && found.cues.is_some() {
                continue;
            }
            let Some((decoded, presented)) = found.first else {
                continue;
            };
            let dts = if shown {
                found.least_shown.unwrap_or(presented)
            } else {
                decoded
            };
            let scale = found.out.track.timescale;
            let sooner = earliest.is_none_or(|(other, other_scale)| {
                crate::media::earlier(dts, scale, other, other_scale).is_lt()
            });
            if sooner {
                earliest = Some((dts, scale));
            }
        }
        earliest
    }

    /// Writes the piece gathered so far: its index and its media.
    fn flush(&mut self, out: &mut dyn Write) -> Result<(), MediaError> {
        for found in &mut self.tracks {
            if let Some((first, samples)) = found.derive()? {
                found.fragment_start = first;
                for (sample, (duration, composition)) in found.fragment.iter_mut().zip(samples) {
                    sample.duration = duration;
                    sample.composition = composition;
                }
            }
        }
        let own_timeline = self.own_timeline;
        let shown = self.shown_times;
        if self.origin.is_none() {
            // The first piece: the short index goes before it.
            self.check_described()?;
            self.origin = if own_timeline {
                self.earliest(shown)
            } else {
                Some((0, 1))
            };
            let origin = self.origin;
            for found in &mut self.tracks {
                found.end_entry(false);
                found.cut_first_fragment(origin);
                let offset = found.media_start();
                if offset != 0 && own_timeline {
                    found.out.track.edits = vec![Edit {
                        duration: 0,
                        media_time: Some(offset),
                    }];
                }
            }
            let moov = build_moov(&self.movie(true), 0, false);
            self.emit(out, &moov)?;
        }
        let (origin, origin_scale) = self.origin.unwrap_or((0, 1));
        if self.tracks.iter().all(|found| found.fragment.is_empty()) {
            return Ok(());
        }
        self.sequence += 1;
        let mut writer = BoxWriter::new();
        writer.open(b"moof");
        writer.open_full(b"mfhd", 0, 0);
        writer.u32(self.sequence);
        writer.close();
        let mut offset_fields = Vec::new();
        for found in &mut self.tracks {
            if found.fragment.is_empty() {
                continue;
            }
            let scale = found.out.track.timescale;
            let origin = rescale(origin, origin_scale, scale);
            // A track's media is decoded from its first packet's decode
            // time, which is as late after the movie's start as its first
            // shown packet is (or, without shown times, its first decoded
            // one): with the edit's media time, each packet is then shown
            // at its time, whatever its decode time (below zero, for
            // B-frames).
            let start = match found.first {
                Some((first, _)) if own_timeline => {
                    let late = match found.late {
                        Some(late) => late,
                        None => {
                            let late = (found.lead(shown) - origin).max(0);
                            found.late = Some(late);
                            late
                        }
                    };
                    found.fragment_start - first + late
                }
                _ => found.fragment_start - origin,
            };
            writer.open(b"traf");
            let changed = found.last_description != 1;
            writer.open_full(b"tfhd", 0, if changed { 0x02_0002 } else { 0x02_0000 });
            writer.u32(found.out.track.id);
            if changed {
                writer.u32(found.last_description);
            }
            writer.close();
            writer.open_full(b"tfdt", 1, 0);
            writer.u64(start.max(0) as u64);
            writer.close();
            writer.open_full(b"trun", 1, 0x0F01);
            writer.u32(found.fragment.len() as u32);
            offset_fields.push((writer.bytes.len(), found.fragment_data.len()));
            writer.u32(0);
            for sample in &found.fragment {
                writer.u32(sample.duration);
                writer.u32(sample.size);
                writer.u32(if sample.sync {
                    0x0200_0000
                } else {
                    0x0101_0000
                });
                writer.u32(sample.composition as u32);
            }
            writer.close();
            writer.close();
        }
        writer.close();
        let mut moof = writer.finish();
        let total: u64 = offset_fields.iter().map(|(_, length)| *length as u64).sum();
        let header = mdat_header(total);
        let mut data_at = moof.len() + header.len();
        for (field, length) in offset_fields {
            let offset = u32::try_from(data_at)
                .map_err(|_| MediaError::malformed("a fragment larger than 4 GiB"))?;
            moof[field..field + 4].copy_from_slice(&offset.to_be_bytes());
            data_at += length;
        }
        self.emit(out, &moof)?;
        self.emit(out, &header)?;
        for index in 0..self.tracks.len() {
            let data = std::mem::take(&mut self.tracks[index].fragment_data);
            self.emit(out, &data)?;
            let found = &mut self.tracks[index];
            // The buffer is kept for the next piece.
            found.fragment_data = data;
            found.fragment_data.clear();
            found.fragment.clear();
        }
        Ok(())
    }

    /// Takes the encoders' padding off the durations of the samples not
    /// written yet, the last ones: a fragmented file's edit list went out
    /// with its first piece, before the length was known, so where the
    /// sound ends is said by how long its last samples last. What was
    /// written already cannot be cut: a warning each.
    fn cut_last_fragment(&mut self) -> Vec<String> {
        let mut warnings = Vec::new();
        for (index, found) in self.tracks.iter_mut().enumerate() {
            let mut left = found.padding;
            if found.out.track.kind == TrackKind::Audio {
                for sample in found.fragment.iter_mut().rev() {
                    let cut = left.min(i64::from(sample.duration));
                    sample.duration -= cut as u32;
                    left -= cut;
                }
            }
            if left > 0 {
                warnings.push(format!(
                    "track {index}: {left} ticks of padding at the end are played: they lie in a piece of the fragmented file already written"
                ));
            }
        }
        warnings
    }

    /// Ends the file: writes what is left of it and says what must be
    /// written back over its start.
    pub fn finish(&mut self, out: &mut dyn Write) -> Result<Finished, MediaError> {
        let mut finished = Finished::default();
        self.check_described()?;
        self.start(out)?;
        self.write_text(None, out)?;
        if matches!(self.options.layout, Layout::Fragmented(_)) {
            finished.warnings = self.cut_last_fragment();
            self.flush(out)?;
            if self.origin.is_none() {
                self.origin = Some((0, 1));
                let moov = build_moov(&self.movie(true), 0, false);
                self.emit(out, &moov)?;
            }
            finished.losses = self.lost_of_text();
            return Ok(finished);
        }
        for found in &mut self.tracks {
            if let Some((_, samples)) = found.derive()? {
                found.out.tables.set_times(&samples);
            }
        }
        // Tracks that start late, or whose first frame is shown after
        // it is decoded, say so in an edit list.
        // A track that starts after the movie waits for its time (an
        // empty edit): after the first track's first decode time, or
        // with packets stamped with when they are shown (an encoder's),
        // after the first shown.
        let shown = self.shown_times;
        let earliest = self.earliest(shown);
        let movie_scale = self.timescale;
        let own_timeline = self.own_timeline;
        for found in &mut self.tracks {
            found.cut_front(shown, earliest);
            let (Some((dts, pts)), Some((origin, origin_scale))) = (found.first, earliest) else {
                continue;
            };
            let scale = found.out.track.timescale;
            let least = found.least_shown.unwrap_or(pts);
            let late = found.lead(shown) - rescale(origin, origin_scale, scale);
            let offset = found.media_start();
            if own_timeline {
                found.end_entry(true);
                if let Some(distance) = found.roll {
                    found.out.tables.extra = roll_group(distance, found.out.tables.count);
                }
            }
            if (late <= 0 && offset == 0 && found.length.is_none() && found.padding == 0)
                || !own_timeline
            {
                continue;
            }
            let mut edits = Vec::new();
            if late > 0 {
                edits.push(Edit {
                    duration: rescale(late, scale, movie_scale) as u64,
                    media_time: None,
                });
            }
            // Shown until the end of the frame shown last, which with
            // B-frames is after the end of the one decoded last.
            let media_end = dts + found.out.tables.duration as i64;
            let shown_end = found
                .latest_shown
                .map_or(media_end, |latest| {
                    latest + i64::from(found.out.tables.last_duration())
                })
                .max(media_end);
            let mut shown = (shown_end - least - found.priming - found.padding).max(0);
            if let Some(length) = found.length {
                shown = shown.min(length);
            }
            edits.push(Edit {
                duration: rescale(shown, scale, movie_scale) as u64,
                media_time: Some(offset.max(0)),
            });
            found.out.track.edits = edits;
        }
        finished.losses = self.lost_of_text();
        self.write_chapters(out)?;
        let media_length = self.position - self.mdat_at;
        finished.patches.push(Patch {
            offset: self.mdat_at + 8,
            bytes: media_length.to_be_bytes().to_vec(),
            what: "the length of the media (without it the file does not play)",
        });
        if self.options.layout == Layout::Front {
            // The index goes in before the media, so every chunk lies
            // its length further on: sized first (the size depends on
            // the width of the offsets alone), then written.
            let movie = self.movie(false);
            let narrow = build_moov(&movie, 0, false).len() as u64;
            let wide = self.position.saturating_add(narrow) > u64::from(u32::MAX);
            let length = if wide {
                build_moov(&movie, 0, true).len() as u64
            } else {
                narrow
            };
            finished.insert = Some(Patch {
                offset: self.mdat_at,
                bytes: build_moov(&movie, length, wide),
                what: "the index, before the media",
            });
            return Ok(finished);
        }
        let wide = self.position > u64::from(u32::MAX);
        let moov = build_moov(&self.movie(false), 0, wide);
        if let Layout::Reserve(room) = self.options.layout {
            let room = room.clamp(8, u64::from(u32::MAX));
            let length = moov.len() as u64;
            // The index and, after it, a `free` box over what is left of
            // the room: nothing, or at least a box header.
            if length == room || length + 8 <= room {
                // One write back: the index, a `free` box over what is
                // left of the room, and the media's header with its
                // length, which follows the room.
                let mut bytes = moov;
                if length < room {
                    bytes.extend_from_slice(&((room - length) as u32).to_be_bytes());
                    bytes.extend_from_slice(b"free");
                    bytes.resize(room as usize, 0);
                }
                bytes.extend_from_slice(&1u32.to_be_bytes());
                bytes.extend_from_slice(b"mdat");
                bytes.extend_from_slice(&(media_length).to_be_bytes());
                finished.patches = vec![Patch {
                    offset: self.reserve_at,
                    bytes,
                    what: "the index, in the room left for it at the start, and the length of the media",
                }];
                return Ok(finished);
            }
            finished.warnings.push(format!(
                "the index needs {length} bytes and {room} were reserved, so it was written at the end: the file is whole but does not start fast"
            ));
        }
        finished.index_last = true;
        self.emit(out, &moov)?;
        Ok(finished)
    }

    /// Writes the chapters' titles as the last of the media and makes
    /// the text track of them, which the other tracks refer to.
    fn write_chapters(&mut self, out: &mut dyn Write) -> Result<(), MediaError> {
        if self.chapters.is_empty() || self.chapter_track.is_some() {
            return Ok(());
        }
        let timescale = self.timescale;
        let length = self
            .tracks
            .iter()
            .map(|found| found.out.presentation(timescale))
            .max()
            .unwrap_or(0);
        let id = self.tracks.len() as u32 + 1;
        let (track, titles) = chapters::track(
            &self.chapters,
            id,
            (length, timescale),
            self.position,
            self.options.brand.flavor(),
        );
        self.emit(out, &titles)?;
        for found in &mut self.tracks {
            let mut reference = BoxWriter::new();
            reference.open(b"chap");
            reference.u32(id);
            reference.close();
            let references = found.out.look.tref.get_or_insert_with(Vec::new);
            references.extend_from_slice(&reference.finish());
        }
        self.chapter_track = Some(track);
        Ok(())
    }
}

/// Each sample's duration and composition offset, in decoding order.
type SampleTimes = Vec<(u32, i32)>;

/// Decode times for packets that came in decoding order stamped only
/// with when each is shown (a browser's encoder's B-frames): the shown
/// times, sorted, are the decode times, all moved back by `delay`, or
/// when none is fixed yet by the least that decodes no packet after it
/// is shown. Each packet lasts until the next decode time (the last as
/// it says, or as the one before it), and waits its composition offset
/// to be shown. The first decode time, the delay, and each packet's
/// duration and offset; times that do not fit are refused.
fn derive_times(
    shown: &[i64],
    delay: Option<i64>,
    last: Option<u32>,
) -> Result<(i64, i64, SampleTimes), MediaError> {
    let sorted = crate::order::sorted(shown);
    let delay = delay.unwrap_or_else(|| {
        shown
            .iter()
            .zip(&sorted)
            .map(|(presented, decoded)| decoded.saturating_sub(*presented))
            .max()
            .unwrap_or(0)
            .max(0)
    });
    let mut samples = Vec::with_capacity(shown.len());
    let mut gap = 0u32;
    for (index, (presented, decoded)) in shown.iter().zip(&sorted).enumerate() {
        let duration = match sorted.get(index + 1) {
            Some(next) => {
                gap = u32::try_from(next.saturating_sub(*decoded))
                    .map_err(|_| MediaError::malformed("two packets too far apart in time"))?;
                gap
            }
            None => last.unwrap_or(gap),
        };
        let wait = presented.saturating_sub(decoded.saturating_sub(delay));
        let composition = i32::try_from(wait)
            .map_err(|_| MediaError::malformed("a packet shown too long after it is decoded"))?;
        samples.push((duration, composition));
    }
    let first = sorted
        .first()
        .map_or(0, |first| first.saturating_sub(delay));
    Ok((first, delay, samples))
}

/// A packet's composition offset.
fn composition(time: &PacketTime) -> Result<i32, MediaError> {
    i32::try_from(time.pts - time.dts)
        .map_err(|_| MediaError::malformed("a packet shown too long after it is decoded"))
}

/// A `roll` sample group (ISO/IEC 14496-12, 10.1) putting all `count`
/// samples at roll distance `distance`: the `sgpd` and `sbgp` boxes.
fn roll_group(distance: i16, count: u64) -> Vec<u8> {
    let mut writer = BoxWriter::new();
    writer.open_full(b"sgpd", 1, 0);
    writer.raw(b"roll");
    writer.u32(2);
    writer.u32(1);
    writer.u16(distance as u16);
    writer.close();
    writer.open_full(b"sbgp", 0, 0);
    writer.raw(b"roll");
    let mut left = count;
    let runs = count.div_ceil(u64::from(u32::MAX)).max(1);
    writer.u32(runs as u32);
    for _ in 0..runs {
        let run = left.min(u64::from(u32::MAX));
        writer.u32(run as u32);
        writer.u32(1);
        left -= run;
    }
    writer.close();
    writer.finish()
}

/// `entry` with `boxes` added at its end, its size counting them.
fn extended_entry(entry: &mut Vec<u8>, boxes: &[u8]) {
    if entry.len() < 8 || boxes.is_empty() {
        return;
    }
    entry.extend_from_slice(boxes);
    let size = u32::try_from(entry.len()).unwrap_or(u32::MAX);
    entry[..4].copy_from_slice(&size.to_be_bytes());
}

impl WriterTrack {
    /// Ends the track's sample entry with the boxes asked for, once:
    /// when the file is `whole`, a `btrt` too.
    fn end_entry(&mut self, whole: bool) {
        let mut boxes = std::mem::take(&mut self.entry_boxes);
        if self.bitrate_box && whole && self.out.track.frame.is_none() {
            let mut writer = BoxWriter::new();
            writer.open(b"btrt");
            for value in self.out.tables.bitrates(self.out.track.timescale) {
                writer.u32(value);
            }
            writer.close();
            boxes.extend_from_slice(&writer.finish());
        }
        self.bitrate_box = false;
        extended_entry(&mut self.out.entry, &boxes);
        for (entry, more) in self.out.more_entries.iter_mut().zip(&mut self.more_boxes) {
            extended_entry(entry, &std::mem::take(more));
        }
    }

    /// Records when a packet is shown, as it joins the track's media.
    fn note_shown(&mut self, time: &PacketTime) {
        if self.first.is_none() {
            // With derived decode times, a stand-in until they are.
            self.first = Some((time.dts, time.pts));
        }
        self.least_shown = Some(
            self.least_shown
                .map_or(time.pts, |least| least.min(time.pts)),
        );
        self.latest_shown = Some(
            self.latest_shown
                .map_or(time.pts, |latest| latest.max(time.pts)),
        );
        if self.derive {
            self.shown.push(time.pts);
            self.last_given = time.duration;
        }
    }

    /// Works out the decode times of the packets taken since the last
    /// time (`derive_decode_times`): the first, and each packet's
    /// duration and composition offset. The delay is fixed the first
    /// time, and with it the track's first decode time.
    fn derive(&mut self) -> Result<Option<(i64, SampleTimes)>, MediaError> {
        if !self.derive || self.shown.is_empty() {
            return Ok(None);
        }
        let expected = match self.delay {
            Some(delay) => Some(delay),
            None if self.reorder > 0 && !self.fragment.is_empty() => {
                let (_, needed, _) = derive_times(&self.shown, None, self.last_given)?;
                Some(needed.max(self.frame_length().saturating_mul(i64::from(self.reorder))))
            }
            None => None,
        };
        let (first, delay, samples) = derive_times(&self.shown, expected, self.last_given)?;
        if self.delay.is_none() {
            self.delay = Some(delay);
            self.first = Some((first, self.shown[0]));
        }
        self.shown.clear();
        Ok(Some((first, samples)))
    }

    /// The mean time from one gathered packet to the next, rounded up;
    /// for one alone, what it says it lasts.
    fn frame_length(&self) -> i64 {
        let least = self.shown.iter().min().copied().unwrap_or(0);
        let most = self.shown.iter().max().copied().unwrap_or(0);
        let gaps = self.shown.len().saturating_sub(1).max(1) as i64;
        let mean = most.saturating_sub(least).saturating_add(gaps - 1) / gaps;
        if mean > 0 {
            mean
        } else {
            i64::from(self.last_given.unwrap_or(0))
        }
    }

    /// Where the track's presentation starts in its media, past its
    /// first decode time: its reordering (the earliest shown time's
    /// wait to be shown) and its priming.
    fn media_start(&self) -> i64 {
        let reordering = match (self.first, self.least_shown) {
            (Some((dts, _)), Some(least)) => least - dts,
            (Some((dts, pts)), None) => pts - dts,
            _ => 0,
        };
        reordering + self.priming
    }

    /// The time the track starts at on the movie's clock: its earliest
    /// shown time, or (not `shown`) its first decode time.
    fn lead(&self, shown: bool) -> i64 {
        match self.first {
            Some((_, pts)) if shown => self.least_shown.unwrap_or(pts),
            Some((dts, _)) => dts,
            None => 0,
        }
    }

    /// How much of a text track comes before the movie's `origin` (a
    /// first cue ahead of the first picture). It is taken off the track's
    /// samples, not skipped with an edit list: see `remux::cut_text`.
    fn early(&self, shown: bool, origin: Option<(i64, u32)>) -> i64 {
        match (origin, &self.cues) {
            (Some((origin, scale)), Some(_)) if self.first.is_some() => {
                let origin = rescale(origin, scale, self.out.track.timescale);
                (origin - self.lead(shown)).max(0)
            }
            _ => 0,
        }
    }

    /// Takes what comes before the movie's `origin` off a text track
    /// whose samples are all in its tables.
    fn cut_front(&mut self, shown: bool, origin: Option<(i64, u32)>) {
        let early = self.early(shown, origin);
        if early == 0 {
            return;
        }
        let sizes = self.out.tables.skip_front(early);
        if let Some(cues) = &mut self.cues {
            cues.leave_out(&sizes);
        }
        // Samples have one time, of decoding and of being shown.
        let moved = self.first.map(|(dts, _)| dts + early);
        self.first = moved.map(|start| (start, start));
        self.least_shown = moved;
        self.latest_shown = self.latest_shown.max(moved);
    }

    /// A sample of a text track from the movie's `origin` on, once that is
    /// known: `None` when it is over by then. Any other track's packet as
    /// it is.
    fn clipped_at(
        &mut self,
        time: PacketTime,
        size: u32,
        origin: Option<(i64, u32)>,
    ) -> Option<PacketTime> {
        let (Some(cues), Some((origin, scale))) = (&mut self.cues, origin) else {
            return Some(time);
        };
        let start = rescale(origin, scale, self.out.track.timescale).max(time.dts);
        let end = time.dts + i64::from(time.duration.unwrap_or(0));
        if start >= end {
            cues.leave_out(&[size]);
            return None;
        }
        Some(PacketTime {
            dts: start,
            pts: start,
            duration: Some((end - start) as u32),
            keyframe: time.keyframe,
        })
    }

    /// `cut_front`, for a fragmented file's first piece, which holds all
    /// there is of the track so far.
    fn cut_first_fragment(&mut self, origin: Option<(i64, u32)>) {
        if self.cues.is_none() || self.fragment.is_empty() {
            return;
        }
        let mut start = self.fragment_start;
        let mut skipped = 0;
        let mut first = None;
        for sample in std::mem::take(&mut self.fragment) {
            let time = PacketTime {
                dts: start,
                pts: start,
                duration: Some(sample.duration),
                keyframe: true,
            };
            start += i64::from(sample.duration);
            let Some(time) = self.clipped_at(time, sample.size, origin) else {
                skipped += sample.size as usize;
                continue;
            };
            first.get_or_insert(time.dts);
            self.fragment.push(FragmentSample {
                duration: time.duration.unwrap_or(0),
                ..sample
            });
        }
        self.fragment_data.drain(..skipped);
        self.first = first.map(|start| (start, start));
        self.least_shown = first;
        self.fragment_start = first.unwrap_or(self.fragment_start);
    }

    /// Records a packet's decode time; the true duration of the packet
    /// before it, when there was one.
    fn note_time(&mut self, time: &PacketTime) -> Result<Option<u32>, MediaError> {
        if self.derive {
            return Ok(None);
        }
        let delta = match self.last {
            Some(last) => {
                let delta = u32::try_from(time.dts - last)
                    .map_err(|_| MediaError::malformed("two packets too far apart in time"))?;
                self.last_delta = delta;
                Some(delta)
            }
            None => None,
        };
        self.last = Some(time.dts);
        Ok(delta)
    }

    /// The duration to give a packet until the next one shows it: its
    /// own, or the last gap when it states none.
    fn provisional(&self, time: &PacketTime) -> u32 {
        time.duration.unwrap_or(self.last_delta)
    }
}

/// A push muxer and its output as a packet sink.
pub struct WriterSink<'a> {
    pub writer: &'a mut Mp4Writer,
    pub out: &'a mut dyn Write,
}

impl PacketSink for WriterSink<'_> {
    fn packet(&mut self, packet: &Packet, data: &[u8]) -> Result<(), MediaError> {
        let time = PacketTime {
            dts: packet.dts,
            pts: packet.pts,
            duration: Some(packet.duration),
            keyframe: packet.keyframe,
        };
        self.writer.write(packet.track, time, data, self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Audio, Video};

    fn video_track() -> Track {
        let mut track = Track::new(1, TrackKind::Video, Codec::H264, 90_000);
        track.config = vec![1, 100, 0, 31, 0xFF, 0xE0, 0];
        track.video = Some(Video {
            width: 64,
            height: 64,
            ..Video::default()
        });
        track
    }

    fn audio_track() -> Track {
        let mut track = Track::new(2, TrackKind::Audio, Codec::Aac, 48_000);
        track.config = vec![0x11, 0x90];
        track.audio = Some(Audio {
            sample_rate: 48_000,
            channels: 2,
            bits: 16,
        });
        track
    }

    fn options(layout: Layout) -> WriterOptions {
        WriterOptions {
            brand: Brand::Mp4,
            layout,
            metadata: Metadata::default(),
        }
    }

    fn time(dts: i64, pts: i64, key: bool) -> PacketTime {
        PacketTime {
            dts,
            pts,
            duration: None,
            keyframe: key,
        }
    }

    /// Where the first box of `kind` in `bytes` starts (its size field).
    fn find(bytes: &[u8], kind: &[u8; 4]) -> Option<usize> {
        bytes
            .windows(4)
            .position(|window| window == kind)
            .map(|at| at - 4)
    }

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    fn wide_word(bytes: &[u8], at: usize) -> u64 {
        (u64::from(word(bytes, at)) << 32) | u64::from(word(bytes, at + 4))
    }

    fn apply(out: &mut [u8], patches: &[Patch]) {
        for patch in patches {
            let start = patch.offset as usize;
            out[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
        }
    }

    /// The words of a table box after its version, flags and count.
    fn rows(bytes: &[u8], kind: &[u8; 4], columns: usize) -> Vec<Vec<u32>> {
        let at = find(bytes, kind).unwrap();
        let count = word(bytes, at + 12) as usize;
        let row = |row: usize| {
            (0..columns)
                .map(|column| word(bytes, at + 16 + 4 * (row * columns + column)))
                .collect()
        };
        (0..count).map(row).collect()
    }

    /// Subtitles from before the picture starts lose that much of their
    /// samples: no edit list enters one partway.
    #[test]
    fn text_ahead_of_the_picture_is_cut_with_it() {
        let cues = [(0, 400), (400, 800), (800, 1200), (1200, 1600)];
        for layout in [Layout::End, Layout::Fragmented(100)] {
            // The picture starts inside the second cue, on an edge, and
            // after every cue.
            for (start, wanted) in [
                (600, vec![200, 400, 400]),
                (800, vec![400, 400]),
                (1700, vec![]),
            ] {
                let mut text = Track::new(2, TrackKind::Subtitle, Codec::Text, 1000);
                text.language = "eng".to_string();
                let tracks = vec![video_track(), text];
                let mut writer = Mp4Writer::new(tracks, options(layout)).unwrap();
                for (from, to) in cues {
                    let cue = Cue::plain(from * 1000, to * 1000, "text");
                    writer.cue(1, cue).unwrap();
                }
                let mut out = Vec::new();
                for frame in 0..40 {
                    let at = start * 90 + frame * 3000;
                    let key = frame % 10 == 0;
                    writer.write(0, time(at, at, key), &[7], &mut out).unwrap();
                }
                let finished = writer.finish(&mut out).unwrap();
                apply(&mut out, &finished.patches);
                let what = format!("{layout:?} from {start}");
                let left_out = finished.losses.iter().any(|loss| loss.contains("before"));
                assert!(left_out, "{what}: {:?}", finished.losses);
                let movie = super::super::demux::read(&mut out.as_slice()).unwrap();
                let table = &movie.tracks[1];
                let lengths: Vec<u32> = table.samples.iter().map(|each| each.duration).collect();
                assert_eq!(lengths, wanted, "{what}");
                assert!(table.track.edits.is_empty(), "{what}");
                assert_eq!(table.start, 0, "{what}");
                for sample in &table.samples {
                    let bytes = &out[sample.offset as usize..][..sample.size as usize];
                    assert_eq!(bytes, b"\0\x04text", "{what}");
                }
            }
        }
    }

    #[test]
    fn samples_name_the_description_they_are_coded_as() {
        let mut writer = Mp4Writer::new(vec![video_track()], options(Layout::End)).unwrap();
        let mut other = video_track();
        other.config[3] = 40;
        assert_eq!(writer.add_description(0, &other, Vec::new()).unwrap(), 2);
        assert!(writer.use_description(0, 3).is_err());
        assert!(writer.use_description(0, 0).is_err());
        assert!(writer.use_description(1, 1).is_err());
        assert!(
            writer
                .add_description(0, &audio_track(), Vec::new())
                .is_err()
        );
        let mut out = Vec::new();
        for (index, description) in [1u32, 1, 2, 2, 1].into_iter().enumerate() {
            let at = index as i64 * 3000;
            writer.use_description(0, description).unwrap();
            writer.write(0, time(at, at, true), &[7], &mut out).unwrap();
        }
        writer.finish(&mut out).unwrap();
        // First chunk, samples a chunk, description.
        assert_eq!(
            rows(&out, b"stsc", 3),
            [vec![1, 2, 1], vec![2, 2, 2], vec![3, 1, 1]]
        );
        let stsd = find(&out, b"stsd").unwrap();
        assert_eq!(word(&out, stsd + 12), 2);
        assert_eq!(out.windows(4).filter(|kind| kind == b"avcC").count(), 2);
    }

    #[test]
    fn a_fragment_holds_samples_of_one_description() {
        let layout = Layout::Fragmented(60_000);
        let mut writer = Mp4Writer::new(vec![video_track()], options(layout)).unwrap();
        writer
            .add_description(0, &video_track(), Vec::new())
            .unwrap();
        let mut out = Vec::new();
        for (index, description) in [1u32, 2, 2].into_iter().enumerate() {
            let at = index as i64 * 3000;
            writer.use_description(0, description).unwrap();
            writer.write(0, time(at, at, true), &[7], &mut out).unwrap();
        }
        // The index went out with the first piece.
        assert!(
            writer
                .add_description(0, &video_track(), Vec::new())
                .is_err()
        );
        writer.finish(&mut out).unwrap();
        let headers: Vec<Vec<u32>> = out
            .windows(4)
            .enumerate()
            .filter(|(_, kind)| kind == b"tfhd")
            .map(|(at, _)| (0..3).map(|index| word(&out, at + 4 + 4 * index)).collect())
            .collect();
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0][..2], [0x02_0000, 1]);
        assert_eq!(headers[1], [0x02_0002, 1, 2]);
    }

    #[test]
    fn a_fragmented_file_leaves_room_for_reordering_to_come() {
        // A first piece without reordering, and a second that decodes
        // two frames ahead.
        let layout = Layout::Fragmented(100);
        let mut writer = Mp4Writer::new(vec![video_track()], options(layout)).unwrap();
        writer.derive_decode_times(0);
        writer.expect_reordering(0, 2);
        let mut out = Vec::new();
        for (frame, key) in [
            (0i64, true),
            (1, false),
            (2, false),
            (3, true),
            (7, false),
            (5, false),
            (4, false),
            (6, false),
        ] {
            let at = frame * 3000;
            writer.write(0, time(at, at, key), &[7], &mut out).unwrap();
        }
        writer.finish(&mut out).unwrap();
        let elst = find(&out, b"elst").unwrap();
        assert_eq!(word(&out, elst + 20), 6000);
        let mut offsets = Vec::new();
        for (at, _) in out
            .windows(4)
            .enumerate()
            .filter(|(_, kind)| kind == b"trun")
        {
            let count = word(&out, at + 8) as usize;
            offsets.extend((0..count).map(|index| word(&out, at + 16 + 16 * index + 12) as i32));
        }
        assert_eq!(offsets, [6000, 6000, 6000, 6000, 15_000, 6000, 0, 3000]);
    }

    #[test]
    fn chapters_are_a_list_and_a_track_the_others_refer_to() {
        let tracks = vec![video_track(), audio_track()];
        let mut writer = Mp4Writer::new(tracks, options(Layout::Front)).unwrap();
        writer.set_chapters(vec![
            Chapter {
                start: 1_000_000_000,
                title: "Two".to_string(),
                ..Chapter::default()
            },
            Chapter {
                start: 0,
                title: "One".to_string(),
                ..Chapter::default()
            },
        ]);
        let mut out = Vec::new();
        for index in 0..60i64 {
            let at = index * 3000;
            writer.write(0, time(at, at, true), &[7], &mut out).unwrap();
        }
        writer
            .write(1, time(0, 0, true), &[1, 2, 3], &mut out)
            .unwrap();
        let finished = writer.finish(&mut out).unwrap();
        apply(&mut out, &finished.patches);
        let insert = finished.insert.unwrap();
        let at = insert.offset as usize;
        out.splice(at..at, insert.bytes);
        assert_eq!(out.windows(4).filter(|kind| kind == b"chap").count(), 2);
        assert!(find(&out, b"chpl").is_some());
        let mut source = &out[..];
        let movie = super::super::demux::read(&mut source).unwrap();
        assert_eq!(movie.tracks.len(), 3);
        let titles = &movie.tracks[2].samples;
        assert_eq!(titles.len(), 2);
        assert!(!movie.tracks[2].track.enabled);
        let first = titles[0].offset as usize;
        assert_eq!(out[first..first + 5], *b"\0\x03One");
        assert_eq!((titles[0].duration, titles[1].duration), (90_000, 90_000));
    }

    #[test]
    fn a_file_past_4_gib_has_wide_offsets_and_a_wide_media_box() {
        let mut writer = Mp4Writer::new(vec![video_track()], options(Layout::End)).unwrap();
        let mut out = Vec::new();
        // Five chunks of a gigabyte whose bytes the caller writes: only
        // their sizes are given here.
        for index in 0..5i64 {
            let at = index * 3000;
            writer
                .account(0, time(at, at, index == 0), 1 << 30, &mut out)
                .unwrap();
        }
        let head = out.len();
        let finished = writer.finish(&mut out).unwrap();
        let moov = &out[head..];
        assert!(find(moov, b"co64").is_some() && find(moov, b"stco").is_none());
        assert!(finished.index_last);
        assert_eq!(finished.patches.len(), 1);
        // `mdat` has size 1 and its 64-bit length after it.
        let mdat = find(&out[..head], b"mdat").unwrap();
        assert_eq!(word(&out, mdat), 1);
        assert_eq!(finished.patches[0].offset, mdat as u64 + 8);
        assert_eq!(wide_word(&finished.patches[0].bytes, 0), (5u64 << 30) + 16);
        // Five chunks, each a gigabyte past the last.
        let co64 = find(moov, b"co64").unwrap();
        assert_eq!(word(moov, co64 + 12), 5);
        let first = wide_word(moov, co64 + 16);
        let last = wide_word(moov, co64 + 48);
        assert_eq!(last - first, 4 << 30);
    }

    #[test]
    fn a_track_past_2_32_ticks_has_wide_headers() {
        let mut writer = Mp4Writer::new(vec![video_track()], options(Layout::End)).unwrap();
        let mut out = Vec::new();
        // 5,000 samples of 1,000,000 ticks: 5e9 ticks, 15 hours.
        for index in 0..5000i64 {
            let at = index * 1_000_000;
            let data = [0, 0, 0, 1, 9];
            writer
                .write(0, time(at, at, index % 100 == 0), &data, &mut out)
                .unwrap();
        }
        let head = out.len();
        let finished = writer.finish(&mut out).unwrap();
        apply(&mut out, &finished.patches);
        let moov = &out[head..];
        let mdhd = find(moov, b"mdhd").unwrap();
        assert_eq!(moov[mdhd + 8], 1, "mdhd version 1");
        // Two 64-bit times, the timescale, then a 64-bit duration.
        assert_eq!(word(moov, mdhd + 28), 90_000);
        assert_eq!(wide_word(moov, mdhd + 32), 5_000_000_000);
        let mut source: &[u8] = &out;
        let movie = super::super::demux::read(&mut source).unwrap();
        assert_eq!(movie.tracks[0].samples.len(), 5000);
    }

    #[test]
    fn fast_start_goes_back_once_and_a_short_room_puts_the_index_last() {
        for (room, fits) in [(65_536u64, true), (64, false)] {
            let layout = Layout::Reserve(room);
            let mut writer = Mp4Writer::new(vec![video_track()], options(layout)).unwrap();
            let mut out = Vec::new();
            for index in 0..30i64 {
                let at = index * 3000;
                let data = [0, 0, 0, 2, 9, 9];
                writer
                    .write(0, time(at, at, index == 0), &data, &mut out)
                    .unwrap();
            }
            let written = out.len();
            let finished = writer.finish(&mut out).unwrap();
            assert_eq!(finished.patches.len(), 1, "room {room}");
            assert_eq!(finished.index_last, !fits);
            assert_eq!(finished.warnings.len(), usize::from(!fits));
            apply(&mut out, &finished.patches);
            let moov = find(&out, b"moov").unwrap();
            let mdat = find(&out, b"mdat").unwrap();
            assert_eq!(moov < mdat, fits, "room {room}");
            assert_eq!(out.len() > written, !fits);
            let mut source: &[u8] = &out;
            let movie = super::super::demux::read(&mut source).unwrap();
            assert_eq!(movie.tracks[0].samples.len(), 30);
        }
    }

    #[test]
    fn priming_padding_roll_colour_and_rates_are_written() {
        let tracks = vec![video_track(), audio_track()];
        let mut writer = Mp4Writer::new(tracks, options(Layout::End)).unwrap();
        writer.set_priming(1, 1024);
        writer.set_padding(1, 500);
        writer.set_roll(1, -1);
        let mut colr = vec![0, 0, 0, 19];
        colr.extend_from_slice(b"colrnclx");
        colr.extend_from_slice(&[0, 1, 0, 1, 0, 1, 0x80]);
        writer.set_entry_boxes(0, colr, true);
        let mut out = Vec::new();
        // Video starts a second late; its frames are 1,000 bytes each.
        for index in 0..60i64 {
            let at = 90_000 + index * 3000;
            writer
                .write(0, time(at, at, index % 30 == 0), &[7; 1000], &mut out)
                .unwrap();
        }
        for index in 0..100i64 {
            let at = index * 1024;
            writer
                .write(1, time(at, at, true), &[1; 10], &mut out)
                .unwrap();
        }
        let head = out.len();
        let finished = writer.finish(&mut out).unwrap();
        apply(&mut out, &finished.patches);
        let moov = &out[head..];
        assert!(find(moov, b"colr").is_some());
        let btrt = find(moov, b"btrt").unwrap();
        let rates: Vec<u32> = (0..3)
            .map(|field| word(moov, btrt + 8 + 4 * field))
            .collect();
        // 1,000 bytes 30 times a second: 240 kb/s, in any second too.
        assert_eq!(rates, [1000, 240_000, 240_000]);
        let sgpd = find(moov, b"sgpd").unwrap();
        assert_eq!(&moov[sgpd + 12..sgpd + 16], b"roll");
        assert_eq!(&moov[sgpd + 24..sgpd + 26], &(-1i16).to_be_bytes());
        let sbgp = find(moov, b"sbgp").unwrap();
        assert_eq!(word(moov, sbgp + 20), 100);
        let mut source: &[u8] = &out;
        let movie = super::super::demux::read(&mut source).unwrap();
        // Video: an empty edit of a second, then the media.
        let video = &movie.tracks[0].track.edits;
        assert_eq!(video.len(), 2);
        assert_eq!((video[0].duration, video[0].media_time), (1000, None));
        // Audio: from after the priming, to before the padding.
        let sound = &movie.tracks[1].track.edits;
        assert_eq!(sound.len(), 1);
        assert_eq!(sound[0].media_time, Some(1024));
        let shown = f64::from(100 * 1024 - 1024 - 500) / 48.0;
        assert_eq!(sound[0].duration, shown.round() as u64);
    }

    /// Forty AAC packets of 1,024 samples at `rate`, the first priming
    /// and the last `padding` samples the encoder's own.
    fn padded(layout: Layout, rate: u32, padding: i64) -> (Vec<u8>, Finished) {
        let mut audio = audio_track();
        audio.timescale = rate;
        audio.config = match rate {
            48_000 => vec![0x11, 0x88],
            44_100 => vec![0x12, 0x08],
            _ => vec![0x13, 0x88],
        };
        if let Some(info) = &mut audio.audio {
            info.sample_rate = rate;
        }
        let mut writer = Mp4Writer::new(vec![audio], options(layout)).unwrap();
        writer.set_shown_times();
        writer.count_edits_in_samples();
        writer.set_priming(0, 1024);
        let mut out = Vec::new();
        for index in 0..40i64 {
            let at = time(index * 1024, index * 1024, true);
            writer.write(0, at, &[index as u8; 16], &mut out).unwrap();
        }
        writer.set_padding(0, padding);
        let finished = writer.finish(&mut out).unwrap();
        apply(&mut out, &finished.patches);
        if let Some(insert) = &finished.insert {
            let at = insert.offset as usize;
            out.splice(at..at, insert.bytes.iter().copied());
        }
        (out, finished)
    }

    #[test]
    fn padding_is_exact_to_the_sample_in_every_layout() {
        let layouts = [
            Layout::End,
            Layout::Front,
            Layout::Reserve(4096),
            Layout::Fragmented(300),
        ];
        for layout in layouts {
            for rate in [48_000, 44_100, 22_050] {
                for padding in [0, 1, 375, 1023, 1024, 1500] {
                    let (file, finished) = padded(layout, rate, padding);
                    // Padding past the last piece's only packet was
                    // written with the piece before, which is said.
                    if !finished.warnings.is_empty() {
                        let fragmented = matches!(layout, Layout::Fragmented(_));
                        assert!(fragmented && padding > 1024, "{layout:?}, {padding}");
                        assert!(finished.warnings[0].contains("476 ticks of padding"));
                        continue;
                    }
                    let mut source = file.as_slice();
                    let opened = super::super::index::Indexed::open(&mut source).unwrap();
                    let audio = opened.tracks[0].audio.unwrap();
                    assert_eq!(
                        (audio.encoder_delay, i64::from(audio.padding)),
                        (1024, padding),
                        "{layout:?} at {rate}"
                    );
                }
            }
        }
    }

    #[test]
    fn tracks_of_two_rates_share_a_movie_timescale() {
        let mut slow = audio_track();
        slow.timescale = 44_100;
        let mut fast = audio_track();
        fast.timescale = 48_000;
        let mut writer =
            Mp4Writer::new(vec![video_track(), slow, fast], options(Layout::End)).unwrap();
        writer.count_edits_in_samples();
        assert_eq!(writer.timescale, 7_056_000);
        let mut silent = Mp4Writer::new(vec![video_track()], options(Layout::End)).unwrap();
        silent.count_edits_in_samples();
        assert_eq!(silent.timescale, 1000);
    }

    #[test]
    fn the_index_holds_a_few_bytes_a_sample() {
        // Video at 30 frames a second with B-frames, and AAC at 48 kHz,
        // taking turns chunk by chunk: a minute.
        let tracks = vec![video_track(), audio_track()];
        let mut writer = Mp4Writer::new(tracks, options(Layout::End)).unwrap();
        let mut sink = Vec::new();
        let mut samples = 0usize;
        for index in 0..1800i64 {
            let dts = index * 3000;
            let pts = dts + if index % 2 == 0 { 6000 } else { 0 };
            writer
                .account(0, time(dts, pts, index % 60 == 0), 5000, &mut sink)
                .unwrap();
            for step in 0..2 {
                let at = (index * 2 + step) * 800;
                writer
                    .account(1, time(at, at, true), 300, &mut sink)
                    .unwrap();
            }
            samples += 3;
        }
        let held: usize = writer
            .tracks
            .iter()
            .map(|track| track.out.tables.held())
            .sum();
        let per_sample = held as f64 / samples as f64;
        // 4 bytes of size each; 12 a chunk (every video frame starts one,
        // and its two audio packets another); 8 a change of composition
        // offset (every video frame, with B-frames).
        assert!((14.0..16.0).contains(&per_sample), "{per_sample}");
    }

    /// When each sample of a track read back is shown on the movie's
    /// clock, in the track's ticks, in decoding order: its decode time
    /// and composition offset through the edit list (an empty edit,
    /// then the media from its media time).
    fn shown_on_movie(movie: &super::super::demux::Movie, track: usize) -> Vec<i64> {
        let table = &movie.tracks[track];
        let scale = table.track.timescale;
        let mut wait = 0i64;
        let mut media_time = 0i64;
        for edit in &table.track.edits {
            match edit.media_time {
                None => wait += rescale(edit.duration as i64, movie.timescale, scale),
                Some(time) => media_time = time,
            }
        }
        let mut decode = table.start;
        let mut shown = Vec::new();
        for sample in &table.samples {
            shown.push(decode + i64::from(sample.composition) - media_time + wait);
            decode += i64::from(sample.duration);
        }
        shown
    }

    /// Four groups of seven frames as an encoder with two B-frames
    /// hands them out, in decoding order (I0 P3 B1 B2 P6 B4 B5): when
    /// each is shown, in frames.
    fn reordered_frames() -> Vec<i64> {
        let mut frames = Vec::new();
        for group in 0..4 {
            for frame in [0, 3, 1, 2, 6, 4, 5] {
                frames.push(group * 7 + frame);
            }
        }
        frames
    }

    #[test]
    fn b_frames_decoded_before_zero_keep_every_frame_and_the_sound_in_step() {
        let frames = reordered_frames();
        for layout in [Layout::End, Layout::Front, Layout::Fragmented(300)] {
            // Decode times given, from two frames before zero; and none
            // given, as a browser's encoder hands them out.
            for derived in [false, true] {
                let what = format!("{layout:?}, derived {derived}");
                let tracks = vec![video_track(), audio_track()];
                let mut writer = Mp4Writer::new(tracks, options(layout)).unwrap();
                writer.set_shown_times();
                writer.set_priming(1, 1024);
                if derived {
                    writer.derive_decode_times(0);
                }
                let mut out = Vec::new();
                let mut sound = 0i64;
                for (index, frame) in frames.iter().enumerate() {
                    let pts = frame * 3000;
                    let dts = if derived {
                        pts
                    } else {
                        (index as i64 - 2) * 3000
                    };
                    let key = index % 7 == 0;
                    writer
                        .write(0, time(dts, pts, key), &[index as u8; 40], &mut out)
                        .unwrap();
                    // The sound up to this frame's decode time, a frame
                    // of 1,024 samples at 48 kHz at a time.
                    while sound * 1024 * 90_000 <= (index as i64) * 3000 * 48_000 {
                        let at = sound * 1024;
                        writer
                            .write(1, time(at, at, true), &[9; 10], &mut out)
                            .unwrap();
                        sound += 1;
                    }
                }
                let finished = writer.finish(&mut out).unwrap();
                apply(&mut out, &finished.patches);
                if let Some(insert) = finished.insert {
                    let at = insert.offset as usize;
                    out.splice(at..at, insert.bytes);
                }
                let mut source: &[u8] = &out;
                let movie = super::super::demux::read(&mut source).unwrap();
                let video = shown_on_movie(&movie, 0);
                let expected: Vec<i64> = frames.iter().map(|frame| frame * 3000).collect();
                assert_eq!(video, expected, "{what}: every frame, shown at its time");
                let audio = shown_on_movie(&movie, 1);
                let expected: Vec<i64> = (0..sound).map(|at| at * 1024 - 1024).collect();
                assert_eq!(audio, expected, "{what}: the sound, less its priming");
                if derived {
                    // A B-frame is shown before the frame decoded before
                    // it: a frame's delay.
                    let media_time = movie.tracks[0].track.edits.last().unwrap().media_time;
                    assert_eq!(media_time, Some(3000), "{what}");
                }
                // No composition offset below zero: version 0 `ctts`.
                if let Some(ctts) = find(&out, b"ctts") {
                    assert_eq!(out[ctts + 8], 0, "{what}");
                }
                if !matches!(layout, Layout::Fragmented(_)) {
                    // The edit shows every frame, the last ones too.
                    let edit = movie.tracks[0].track.edits.last().unwrap();
                    assert_eq!(edit.duration, 28 * 3000 / 90, "{what}");
                }
            }
        }
    }

    #[test]
    fn a_late_track_decoded_before_its_start_waits_for_its_first_shown_frame() {
        // LimeKit's two cases: the sound starts at zero and the picture
        // a second later, its decode times two frames (67 ms) before its
        // timestamps. The empty edit is the second exactly, and the
        // media's edit ends at the last shown frame's end, not the last
        // decoded one's (1.7.0 cut the last two frames: 867 ms of 933).
        let frames = reordered_frames();
        for derived in [false, true] {
            let tracks = vec![video_track(), audio_track()];
            let mut writer = Mp4Writer::new(tracks, options(Layout::End)).unwrap();
            writer.set_shown_times();
            if derived {
                writer.derive_decode_times(0);
            }
            let mut out = Vec::new();
            for at in 0..20i64 {
                let at = at * 1024;
                writer
                    .write(1, time(at, at, true), &[9; 10], &mut out)
                    .unwrap();
            }
            for (index, frame) in frames.iter().enumerate() {
                let pts = 90_000 + frame * 3000;
                let dts = if derived {
                    pts
                } else {
                    90_000 + (index as i64 - 2) * 3000
                };
                let mut packet = time(dts, pts, index % 7 == 0);
                packet.duration = Some(3000);
                writer.write(0, packet, &[1; 40], &mut out).unwrap();
            }
            let finished = writer.finish(&mut out).unwrap();
            apply(&mut out, &finished.patches);
            let mut source: &[u8] = &out;
            let movie = super::super::demux::read(&mut source).unwrap();
            let edits = &movie.tracks[0].track.edits;
            assert_eq!(edits.len(), 2, "derived {derived}");
            assert_eq!((edits[0].duration, edits[0].media_time), (1000, None));
            // 28 frames of 33.3 ms: to the end of frame 27, shown last.
            assert_eq!(edits[1].duration, 28 * 3000 / 90, "derived {derived}");
            let shown = shown_on_movie(&movie, 0);
            let expected: Vec<i64> = frames.iter().map(|frame| 90_000 + frame * 3000).collect();
            assert_eq!(shown, expected, "derived {derived}");
        }
    }

    #[test]
    fn derived_decode_times_are_the_shown_times_sorted_and_delayed() {
        let shown = [0, 3, 1, 2, 6, 4, 5];
        let (first, delay, samples) = derive_times(&shown, None, Some(1)).unwrap();
        assert_eq!((first, delay), (-1, 1));
        let compositions: Vec<i32> = samples.iter().map(|(_, offset)| *offset).collect();
        assert_eq!(compositions, [1, 3, 0, 0, 3, 0, 0]);
        assert!(samples.iter().all(|(duration, _)| *duration == 1));
        // Times in order: no delay, no offsets.
        let (first, delay, samples) = derive_times(&[5, 6, 7], None, None).unwrap();
        assert_eq!((first, delay), (5, 0));
        assert!(samples.iter().all(|sample| *sample == (1, 0)));
        // Times too far apart are refused, not wrapped.
        assert!(derive_times(&[0, 1 << 40], None, None).is_err());
    }
}
