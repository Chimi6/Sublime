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
use crate::media::{Codec, Edit, MediaError, Packet, PacketSink, Track, TrackKind, rescale};

use super::boxes::BoxWriter;
use super::demux::{Flavor, IDENTITY, language_code};
use super::{entry, tags};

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
        for (index, samples) in self.chunk_samples.iter().enumerate() {
            if last != Some(*samples) {
                writer.u32(index as u32 + 1);
                writer.u32(*samples);
                writer.u32(1);
                runs += 1;
                last = Some(*samples);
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
            flags: if track.enabled { 3 } else { 2 },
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
        writer.u16(language_code(&track.language));
        writer.u16(0);
        writer.close();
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
        writer.u32(1);
        writer.raw(&out.entry);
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
    /// The decode time of the packet taken last.
    last: Option<i64>,
    last_delta: u32,
    /// The fragment being gathered: its samples, their bytes, and the
    /// decode time of the first.
    fragment: Vec<FragmentSample>,
    fragment_data: Vec<u8>,
    fragment_start: i64,
}

/// The most a chunk holds before the next begins.
const CHUNK_BYTES: u64 = 1 << 20;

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
    /// The movie's timescale.
    timescale: u32,
    /// Whether the packets' times are a clock of their own (an
    /// encoder's), so that where each track starts is said with an edit
    /// list made here.
    own_timeline: bool,
}

impl Mp4Writer {
    /// A muxer of `tracks`. A track's codec the container cannot hold is
    /// refused here, before anything is written.
    pub fn new(tracks: Vec<Track>, options: WriterOptions) -> Result<Mp4Writer, MediaError> {
        if tracks.is_empty() {
            return Err(MediaError::malformed("a file needs at least one track"));
        }
        let flavor = options.brand.flavor();
        let mut prepared = Vec::new();
        for (index, mut track) in tracks.into_iter().enumerate() {
            track.id = index as u32 + 1;
            track.edits.clear();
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
        Ok(writer)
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
                    tables,
                    look,
                },
                first: None,
                priming: 0,
                length: None,
                last: None,
                last_delta: 0,
                fragment: Vec::new(),
                fragment_data: Vec::new(),
                fragment_start: 0,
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
            timescale: timescale.max(1),
            own_timeline: false,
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

    /// Sets the movie's timescale, which edit lists are counted in: a
    /// track's sampling rate makes its edits exact to the sample.
    /// Before the first packet only.
    pub fn set_movie_timescale(&mut self, timescale: u32) {
        if !self.started {
            self.timescale = timescale.max(1);
        }
    }

    /// A track's timescale and codec.
    pub fn timescale(&self, track: usize) -> Option<u32> {
        self.tracks
            .get(track)
            .map(|found| found.out.track.timescale)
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
        if let Some(last) = found.last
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
        let continues =
            matches!(self.chunk, Some((current, bytes)) if current == track && bytes < CHUNK_BYTES);
        if !continues {
            found.out.tables.begin_chunk(position);
            self.chunk = Some((track, 0));
        }
        if let Some((_, bytes)) = &mut self.chunk {
            *bytes += length;
        }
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
        let Layout::Fragmented(millis) = self.options.layout else {
            self.account(track, time, data.len() as u64, out)?;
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
        let full = !found.fragment.is_empty() && leads && time.keyframe && elapsed >= target;
        let found = &mut self.tracks[track];
        let delta = found.note_time(&time)?;
        if let (Some(delta), Some(last)) = (delta, found.fragment.last_mut()) {
            last.duration = delta;
        }
        if full {
            self.flush(out)?;
        }
        let found = &mut self.tracks[track];
        if found.fragment.is_empty() {
            found.fragment_start = time.dts;
        }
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

    fn movie(&self, fragmented: bool) -> MovieOut<'_> {
        MovieOut {
            flavor: self.options.brand.flavor(),
            timescale: self.timescale,
            creation: 0,
            modification: 0,
            tracks: self.tracks.iter().map(|found| &found.out).collect(),
            udta: &self.udta,
            meta: self.meta.as_deref(),
            fragmented,
        }
    }

    /// The earliest first packet of any track, as ticks of a timescale.
    fn earliest(&self) -> Option<(i64, u32)> {
        let mut earliest: Option<(i64, u32)> = None;
        for found in &self.tracks {
            let Some((dts, _)) = found.first else {
                continue;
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
        if self.origin.is_none() {
            // The first piece: the short index goes before it.
            self.check_described()?;
            self.origin = if self.own_timeline {
                self.earliest()
            } else {
                Some((0, 1))
            };
            let own_timeline = self.own_timeline;
            for found in &mut self.tracks {
                let offset = found.first.map_or(0, |(dts, pts)| pts - dts) + found.priming;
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
        for found in &self.tracks {
            if found.fragment.is_empty() {
                continue;
            }
            let scale = found.out.track.timescale;
            let start = found.fragment_start - rescale(origin, origin_scale, scale);
            writer.open(b"traf");
            writer.open_full(b"tfhd", 0, 0x02_0000);
            writer.u32(found.out.track.id);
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

    /// Ends the file: writes what is left of it and says what must be
    /// written back over its start.
    pub fn finish(&mut self, out: &mut dyn Write) -> Result<Finished, MediaError> {
        let mut finished = Finished::default();
        self.check_described()?;
        self.start(out)?;
        if matches!(self.options.layout, Layout::Fragmented(_)) {
            self.flush(out)?;
            if self.origin.is_none() {
                self.origin = Some((0, 1));
                let moov = build_moov(&self.movie(true), 0, false);
                self.emit(out, &moov)?;
            }
            return Ok(finished);
        }
        // Tracks that start late, or whose first frame is shown after
        // it is decoded, say so in an edit list.
        let earliest = self.earliest();
        let movie_scale = self.timescale;
        let own_timeline = self.own_timeline;
        for found in &mut self.tracks {
            let (Some((dts, pts)), Some((origin, origin_scale))) = (found.first, earliest) else {
                continue;
            };
            let scale = found.out.track.timescale;
            let late = dts - rescale(origin, origin_scale, scale);
            let offset = pts - dts + found.priming;
            if (late <= 0 && offset == 0 && found.length.is_none()) || !own_timeline {
                continue;
            }
            let mut edits = Vec::new();
            if late > 0 {
                edits.push(Edit {
                    duration: rescale(late, scale, movie_scale) as u64,
                    media_time: None,
                });
            }
            let mut shown = (found.out.tables.duration as i64 - offset.max(0)).max(0);
            if let Some(length) = found.length {
                shown = shown.min(length);
            }
            edits.push(Edit {
                duration: rescale(shown, scale, movie_scale) as u64,
                media_time: Some(offset.max(0)),
            });
            found.out.track.edits = edits;
        }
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
                let mut bytes = moov;
                if length < room {
                    bytes.extend_from_slice(&((room - length) as u32).to_be_bytes());
                    bytes.extend_from_slice(b"free");
                }
                finished.patches.push(Patch {
                    offset: self.reserve_at,
                    bytes,
                    what: "the index, in the room left for it at the start",
                });
                return Ok(finished);
            }
            finished.warnings.push(format!(
                "the index needs {length} bytes and {room} were reserved, so it was written at the end: the file is whole but does not start fast"
            ));
        }
        self.emit(out, &moov)?;
        Ok(finished)
    }
}

/// A packet's composition offset.
fn composition(time: &PacketTime) -> Result<i32, MediaError> {
    i32::try_from(time.pts - time.dts)
        .map_err(|_| MediaError::malformed("a packet shown too long after it is decoded"))
}

impl WriterTrack {
    /// Records a packet's time; the true duration of the packet before
    /// it, when there was one.
    fn note_time(&mut self, time: &PacketTime) -> Result<Option<u32>, MediaError> {
        if self.first.is_none() {
            self.first = Some((time.dts, time.pts));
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
