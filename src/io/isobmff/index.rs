//! An MP4, MOV, M4A or 3GP file for a player and an editor: its tracks
//! described (`media::index::TrackInfo`) from the sample entries, the
//! track headers and the streams' own parameter sets, and each track's
//! samples as columns (`SampleIndex`) with what kind of picture each
//! is. Everything comes from the file's index (`moov`, `moof`); the
//! samples are read only where asked: the first bytes of the key
//! samples or of every sample (`verify`), and one sample's start for
//! the mastering display of a high dynamic range stream that states it
//! nowhere else (`refine`).

use crate::media::index::{
    AudioInfo, DAMAGED, DISPOSABLE, EditInfo, HighRange, LEADING, Level, OPEN, SYNC, SampleIndex,
    TrackInfo, VideoInfo, leading_by_time, reorder_depth,
};
use crate::media::params::{self, Colour, Light, Mastering, SampleBytes, Stream, bits};
use crate::media::{Codec, MediaError, Native, Source, TrackKind, rescale};

use super::boxes::{BoxRef, Reader, boxes, find};
use super::demux::{self, Flavor, Movie, TrackTable};

/// Seconds from 1904, where the format's clock starts, to 1970.
const EPOCH: u64 = 2_082_844_800;

/// The bytes of a sample asked for at once when its kind is read.
const HEAD: u64 = 512;

/// The bytes of a first sample read for its high dynamic range
/// messages.
const LIGHT_HEAD: u64 = 4096;

/// How far apart two samples' starts may lie and still be asked for in
/// one read, and the most asked for at once.
const NEAR: u64 = 64 << 10;
const MOST_AHEAD: u64 = 4 << 20;

/// What a file is, beside its tracks.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// `mp4` (MP4, M4A, 3GP) or `mov`.
    pub container: &'static str,
    pub brand: String,
    pub fragmented: bool,
    /// When the file says it was made, in seconds from 1970.
    pub created: Option<i64>,
    /// The index lies before the media.
    pub index_first: bool,
    pub timescale: u32,
    pub duration: u64,
}

/// A file opened for its packets.
pub struct Indexed {
    pub movie: Movie,
    pub facts: Facts,
    pub tracks: Vec<TrackInfo>,
    /// What was found amiss, each with a short name to match on:
    /// `truncated`, `track-skipped`, `transform`, `note`.
    pub warnings: Vec<(&'static str, String)>,
    flags: Vec<Vec<u8>>,
    levels: Vec<Level>,
    cursors: Vec<usize>,
    /// Tracks whose first sample is still to be read for its high
    /// dynamic range messages.
    unlit: Vec<bool>,
}

fn warning_code(message: &str) -> &'static str {
    if message.contains("cut short") {
        "truncated"
    } else if message.contains("skipped") {
        "track-skipped"
    } else if message.contains("transformation") {
        "transform"
    } else {
        "note"
    }
}

/// The boxes after the fixed fields of a video sample entry (`entry`
/// whole, its header included).
fn entry_children(entry: &[u8]) -> Vec<BoxRef<'_>> {
    let rest = entry.get(86..).unwrap_or_default();
    boxes(rest).unwrap_or_default()
}

fn fraction(reader: &mut Reader<'_>) -> Option<f64> {
    let numerator = reader.u32().ok()?;
    let denominator = reader.u32().ok()?;
    (denominator != 0).then(|| f64::from(numerator) / f64::from(denominator))
}

/// A display matrix as quarter turns clockwise and a mirroring done
/// before them; `None` for anything else.
fn turns(matrix: &[i32; 9]) -> Option<(u16, bool)> {
    let one = 0x0001_0000;
    let unit = |value: i32| match value {
        value if value == one => Some(1),
        value if value == -one => Some(-1),
        0 => Some(0),
        _ => None,
    };
    let shape = (
        unit(matrix[0])?,
        unit(matrix[1])?,
        unit(matrix[3])?,
        unit(matrix[4])?,
    );
    Some(match shape {
        (1, 0, 0, 1) => (0, false),
        (0, 1, -1, 0) => (90, false),
        (-1, 0, 0, -1) => (180, false),
        (0, -1, 1, 0) => (270, false),
        (-1, 0, 0, 1) => (0, true),
        (0, -1, -1, 0) => (90, true),
        (1, 0, 0, -1) => (180, true),
        (0, 1, 1, 0) => (270, true),
        _ => return None,
    })
}

/// Each sample's decode and presentation time, in decode order.
fn times(table: &TrackTable) -> (Vec<i64>, Vec<i64>) {
    let mut decode = Vec::with_capacity(table.samples.len());
    let mut present = Vec::with_capacity(table.samples.len());
    let mut at = table.start;
    for sample in &table.samples {
        decode.push(at);
        present.push(at.saturating_add(i64::from(sample.composition)));
        at = at.saturating_add(i64::from(sample.duration));
    }
    (decode, present)
}

/// The sample numbers (from 0) a table of sample numbers lists: `stss`
/// and `stps` are laid out alike.
fn listed(payload: &[u8]) -> Vec<usize> {
    let mut reader = Reader::new(payload);
    let mut found = Vec::new();
    if reader.full_box().is_err() {
        return found;
    }
    let count = reader.u32().unwrap_or(0) as usize;
    for _ in 0..count.min(reader.left() / 4) {
        if let Some(number) = reader.u32().ok().and_then(|number| number.checked_sub(1)) {
            found.push(number as usize);
        }
    }
    found
}

/// What the sample groups of a track say of its random access points:
/// for each run of samples in a `rap ` or `sync` group, where it
/// starts, how many samples it is, and the flags the group gives.
fn grouped(extra: &[u8]) -> Vec<(usize, usize, u8)> {
    let mut found = Vec::new();
    let Ok(children) = boxes(extra) else {
        return found;
    };
    for kind in [b"rap ", b"sync"] {
        // The descriptions of the group: one flag set an entry.
        let mut described: Vec<u8> = Vec::new();
        for child in children.iter().filter(|child| &child.kind == b"sgpd") {
            let mut reader = Reader::new(child.payload);
            let Ok((version, _)) = reader.full_box() else {
                continue;
            };
            if reader.four().ok() != Some(*kind) {
                continue;
            }
            let fixed = if version >= 1 {
                reader.u32().unwrap_or(0)
            } else {
                1
            };
            if version >= 2 {
                let _ = reader.u32();
            }
            let count = reader.u32().unwrap_or(0) as usize;
            for _ in 0..count.min(reader.left()) {
                let length = if version >= 1 && fixed == 0 {
                    reader.u32().unwrap_or(0)
                } else {
                    fixed
                };
                let Ok(entry) = reader.bytes(length as usize) else {
                    break;
                };
                let flags = match (kind, entry.first()) {
                    (b"rap ", _) => OPEN,
                    (_, Some(unit)) => match unit & 0x3F {
                        16..=20 => SYNC,
                        21 => OPEN,
                        _ => 0,
                    },
                    _ => 0,
                };
                described.push(flags);
            }
        }
        if described.is_empty() {
            continue;
        }
        for child in children.iter().filter(|child| &child.kind == b"sbgp") {
            let mut reader = Reader::new(child.payload);
            let Ok((version, _)) = reader.full_box() else {
                continue;
            };
            if reader.four().ok() != Some(*kind) {
                continue;
            }
            if version == 1 {
                let _ = reader.u32();
            }
            let count = reader.u32().unwrap_or(0) as usize;
            let mut at = 0usize;
            for _ in 0..count.min(reader.left() / 8) {
                let samples = reader.u32().unwrap_or(0) as usize;
                let group = reader.u32().unwrap_or(0) as usize;
                let flags = group
                    .checked_sub(1)
                    .and_then(|group| described.get(group))
                    .copied()
                    .unwrap_or(0);
                if flags != 0 {
                    found.push((at, samples, flags));
                }
                at = at.saturating_add(samples);
            }
        }
    }
    found
}

/// The flags the container gives each sample, with what the times show
/// of open groups.
fn container_flags(table: &TrackTable, present: &[i64]) -> Vec<u8> {
    // An AV1 or VP9 sample may hold frames that are not shown and that
    // later ones refer to beside the one that is shown and that the
    // file's note speaks of (ffmpeg writes SVT-AV1's so): the note is
    // not believed for them.
    let droppable = !matches!(table.track.codec, Codec::Av1 | Codec::Vp9);
    let mut flags: Vec<u8> = table
        .samples
        .iter()
        .map(|sample| {
            let mut flags = if sample.sync { SYNC } else { 0 };
            if sample.dependency >> 6 == 1 {
                flags |= LEADING;
            }
            if (sample.dependency >> 2) & 3 == 2 && droppable {
                flags |= DISPOSABLE;
            }
            if sample.size == 0 {
                flags |= DAMAGED;
            }
            flags
        })
        .collect();
    if table.track.kind != TrackKind::Video {
        return flags;
    }
    for (start, count, group) in grouped(&table.extra) {
        let end = start.saturating_add(count).min(flags.len());
        for value in flags.get_mut(start..end).unwrap_or_default() {
            if group == SYNC || *value & SYNC == 0 {
                *value = *value & !(SYNC | OPEN) | group;
            }
        }
    }
    // QuickTime's partial sync samples.
    if let Ok(Some(partial)) = find(&table.extra, b"stps") {
        for number in listed(partial) {
            if let Some(value) = flags.get_mut(number)
                && *value & SYNC == 0
            {
                *value |= OPEN;
            }
        }
    }
    // Nothing after an IDR picture or a key frame is shown before it:
    // a sync sample that pictures are shown before is an open start,
    // whatever the file calls it. HEVC alone allows it (decodable
    // leading pictures), so its samples are believed until read.
    let demote = table.track.codec != Codec::Hevc;
    leading_by_time(present, &mut flags, demote, false, true);
    flags
}

/// The first `name` box of a track's `udta`.
fn track_name(table: &TrackTable) -> String {
    let named = table
        .udta
        .as_deref()
        .and_then(|udta| find(udta, b"name").ok().flatten());
    if let Some(name) = named {
        return String::from_utf8_lossy(name).trim_matches('\0').to_string();
    }
    // A handler's name: a counted string in QuickTime, ended by a zero
    // in ISO files.
    let handler = &table.handler_name;
    let counted = handler
        .split_first()
        .filter(|(length, rest)| usize::from(**length) == rest.len());
    let text = match counted {
        Some((_, rest)) => rest,
        None => handler,
    };
    String::from_utf8_lossy(text).trim_matches('\0').to_string()
}

/// iTunes' gapless note (`iTunSMPB`) in the movie's tags: the encoder's
/// delay and the padding, in samples.
fn gapless(movie: &Movie) -> Option<(u32, u32)> {
    let udta = movie.udta.as_deref()?;
    let meta = find(udta, b"meta").ok()??;
    let list = find(meta.get(4..)?, b"ilst").ok()??;
    for item in boxes(list).ok()? {
        if &item.kind != b"----" {
            continue;
        }
        let parts = boxes(item.payload).ok()?;
        let part = |kind: &[u8; 4], skip: usize| {
            parts
                .iter()
                .find(|part| &part.kind == kind)
                .and_then(|part| part.payload.get(skip..))
        };
        if part(b"name", 4) != Some(b"iTunSMPB") {
            continue;
        }
        let text = String::from_utf8_lossy(part(b"data", 8)?).to_string();
        let mut fields = text.split_whitespace().skip(1);
        let delay = u32::from_str_radix(fields.next()?, 16).ok()?;
        let padding = u32::from_str_radix(fields.next()?, 16).ok()?;
        return Some((delay, padding));
    }
    None
}

/// Where a track's first presented sample sits on the movie's clock,
/// in microseconds: the gaps its edit list starts with, and how far
/// its first sample lies past the media time the list plays from.
fn start_us(table: &TrackTable, movie: &Movie, first: Option<i64>) -> i64 {
    let scale = table.track.timescale;
    let mut gap = 0u64;
    let mut from = None;
    for edit in &table.track.edits {
        match edit.media_time {
            None => gap = gap.saturating_add(edit.duration),
            Some(time) => {
                from = Some(time);
                break;
            }
        }
    }
    let gap = rescale(
        i64::try_from(gap).unwrap_or(i64::MAX),
        movie.timescale,
        1_000_000,
    );
    let late = first.unwrap_or(0).saturating_sub(from.unwrap_or(0)).max(0);
    gap.saturating_add(rescale(late, scale, 1_000_000))
}

fn describe_video(
    table: &TrackTable,
    present: &[i64],
    flags: &[u8],
    entry: &[u8],
    fourcc: &[u8; 4],
) -> VideoInfo {
    let track = &table.track;
    let size = track.video.unwrap_or_default();
    let mut stream = params::describe(&track.codec, &track.config, fourcc);
    let children = entry_children(entry);
    let child = |kind: &[u8; 4]| {
        children
            .iter()
            .find(|found| &found.kind == kind)
            .map(|found| found.payload)
    };
    // The pixel's shape: the container's, else the stream's.
    let mut pixel_aspect = stream.pixel_aspect.unwrap_or((1, 1));
    if let Some(pasp) = child(b"pasp") {
        let mut reader = Reader::new(pasp);
        if let (Ok(across), Ok(down)) = (reader.u32(), reader.u32())
            && across > 0
            && down > 0
        {
            pixel_aspect = (across, down);
        }
    }
    let mut clean = (f64::from(size.width), f64::from(size.height));
    if let Some(clap) = child(b"clap") {
        let mut reader = Reader::new(clap);
        if let (Some(width), Some(height)) = (fraction(&mut reader), fraction(&mut reader))
            && width >= 1.0
            && height >= 1.0
        {
            clean = (width, height);
        }
    }
    let stretched = clean.0 * f64::from(pixel_aspect.0) / f64::from(pixel_aspect.1);
    let mut colour = stream.colour;
    if let Some(colr) = child(b"colr") {
        let mut reader = Reader::new(colr);
        let kind = reader.four().unwrap_or_default();
        if matches!(&kind, b"nclx" | b"nclc")
            && let (Ok(primaries), Ok(transfer), Ok(matrix)) =
                (reader.u16(), reader.u16(), reader.u16())
        {
            let full_range = &kind == b"nclx" && reader.u8().is_ok_and(|byte| byte & 0x80 != 0);
            colour = Some(Colour {
                primaries: primaries.min(255) as u8,
                transfer: transfer.min(255) as u8,
                matrix: matrix.min(255) as u8,
                full_range,
            });
        }
    }
    if let Some(mdcv) = child(b"mdcv") {
        stream.mastering = Mastering::from_sei(mdcv).or(stream.mastering);
    }
    if let Some(smdm) = child(b"SmDm") {
        let fields = smdm.get(4..).unwrap_or_default();
        stream.mastering = Mastering::from_fixed(fields).or(stream.mastering);
    }
    if let Some(clli) = child(b"clli") {
        stream.light = Light::from_bytes(clli).or(stream.light);
    }
    if let Some(coll) = child(b"CoLL") {
        stream.light = Light::from_bytes(coll.get(4..).unwrap_or_default()).or(stream.light);
    }
    let dolby = [b"dvcC", b"dvvC", b"dvwC"]
        .into_iter()
        .find_map(child)
        .and_then(|record| record.get(2..5))
        .map(|bytes| {
            let profile = bytes[0] >> 1;
            let level = (bytes[0] & 1) << 5 | bytes[1] >> 3;
            (profile, level, bytes[2] >> 4)
        });
    let kind = match (dolby, colour.map(|colour| colour.transfer)) {
        (Some(_), _) => Some("dolby-vision"),
        (None, Some(16)) => Some("pq"),
        (None, Some(18)) => Some("hlg"),
        _ => None,
    };
    let high_range = kind.map(|kind| HighRange {
        kind,
        mastering: stream.mastering,
        light: stream.light,
        dolby,
    });
    let (rotation, flip, matrix) = match turns(&table.matrix) {
        Some((rotation, flip)) => (rotation, flip, None),
        None => {
            let mut real = [0f64; 9];
            for (at, value) in table.matrix.iter().enumerate() {
                let scale = if at % 3 == 2 { 1u32 << 30 } else { 1 << 16 };
                real[at] = f64::from(*value) / f64::from(scale);
            }
            (0, false, Some(real))
        }
    };
    // Frame lengths: the last sample's is often the odd one (it runs
    // to the end of the track), so it does not make a rate variable.
    let count = table.samples.len();
    let lengths = &table.samples[..if count > 1 { count - 1 } else { count }];
    let shortest = lengths
        .iter()
        .map(|sample| sample.duration)
        .min()
        .unwrap_or(0);
    let longest = lengths
        .iter()
        .map(|sample| sample.duration)
        .max()
        .unwrap_or(0);
    let constant = shortest == longest && shortest > 0;
    let frame_rate = constant.then(|| {
        let divisor = gcd(track.timescale, shortest).max(1);
        (track.timescale / divisor, shortest / divisor)
    });
    let has_b_frames = present.windows(2).any(|pair| pair[1] < pair[0]);
    let closed_groups =
        !flags.iter().any(|flags| flags & (OPEN | LEADING) != 0) && closed_by_time(present, flags);
    VideoInfo {
        coded_width: size.width,
        coded_height: size.height,
        display_width: stretched.round().clamp(0.0, f64::from(u32::MAX)) as u32,
        display_height: clean.1.round().clamp(0.0, f64::from(u32::MAX)) as u32,
        pixel_aspect,
        rotation,
        flip,
        matrix,
        frame_rate,
        variable: !constant,
        min_frame_ticks: shortest,
        max_frame_ticks: longest,
        stream,
        colour,
        high_range,
        has_b_frames,
        closed_groups,
    }
}

/// Whether no picture after a sync sample is shown before it.
fn closed_by_time(present: &[i64], flags: &[u8]) -> bool {
    let mut key: Option<i64> = None;
    for (time, flags) in present.iter().zip(flags) {
        if flags & SYNC != 0 {
            key = Some(*time);
        } else if key.is_some_and(|key| *time < key) {
            return false;
        }
    }
    true
}

fn gcd(first: u32, second: u32) -> u32 {
    let (mut larger, mut smaller) = (first, second);
    while smaller != 0 {
        (larger, smaller) = (smaller, larger % smaller);
    }
    larger
}

fn describe_audio(table: &TrackTable, movie: &Movie, total: u64) -> AudioInfo {
    let track = &table.track;
    let stated = track.audio.unwrap_or_default();
    let mut info = AudioInfo {
        sample_rate: stated.sample_rate,
        channels: stated.channels,
        encoder_delay: 0,
        padding: 0,
    };
    if track.codec == Codec::Aac
        && let Some(setup) = params::aac::setup(&track.config)
    {
        info.sample_rate = setup.sample_rate;
        if setup.channels > 0 {
            info.channels = u16::from(setup.channels);
        }
    }
    let rate = info.sample_rate;
    let samples = |ticks: i64| u32::try_from(rescale(ticks, track.timescale, rate)).unwrap_or(0);
    let edit = track.edits.iter().find(|edit| edit.media_time.is_some());
    if let Some((edit, from)) = edit.and_then(|edit| Some((edit, edit.media_time?)))
        && (from > 0 || edit.duration > 0)
    {
        info.encoder_delay = samples(from);
        let played = rescale(
            i64::try_from(edit.duration).unwrap_or(i64::MAX),
            movie.timescale,
            track.timescale,
        );
        let left = i64::try_from(total).unwrap_or(i64::MAX) - from - played;
        // A movie's clock is coarser than the track's: less than one of
        // its ticks left over is rounding, not padding.
        let tick = rescale(1, movie.timescale, track.timescale);
        if edit.duration > 0 && left > tick {
            info.padding = samples(left);
        }
    } else if let Some((delay, padding)) = gapless(movie) {
        info.encoder_delay = delay;
        info.padding = padding;
    } else if track.codec == Codec::Opus
        && let Some(skip) = track.config.get(10..12)
    {
        info.encoder_delay = u32::from(u16::from_le_bytes([skip[0], skip[1]]));
    }
    info
}

fn describe_track(table: &TrackTable, movie: &Movie, present: &[i64], flags: &[u8]) -> TrackInfo {
    let track = &table.track;
    let entry = match &track.native {
        Some(Native::SampleEntry(entry)) => entry.as_slice(),
        _ => &[],
    };
    let fourcc: [u8; 4] = entry
        .get(4..8)
        .and_then(|kind| kind.try_into().ok())
        .unwrap_or(*b"    ");
    let total: u64 = table
        .samples
        .iter()
        .map(|sample| u64::from(sample.duration))
        .sum();
    let bytes: u64 = table
        .samples
        .iter()
        .map(|sample| u64::from(sample.size))
        .sum();
    let bitrate = (total > 0).then(|| {
        let bits = u128::from(bytes) * 8 * u128::from(track.timescale);
        u64::try_from((bits + u128::from(total) / 2) / u128::from(total)).unwrap_or(u64::MAX)
    });
    let video = (track.kind == TrackKind::Video)
        .then(|| describe_video(table, present, flags, entry, &fourcc));
    let audio = (track.kind == TrackKind::Audio).then(|| describe_audio(table, movie, total));
    let codec_string = match &video {
        Some(video) if !video.stream.codec_string.is_empty() => video.stream.codec_string.clone(),
        Some(_) => String::from_utf8_lossy(&fourcc).trim().to_string(),
        None => params::audio_string(&track.codec, &track.config),
    };
    let edits = track
        .edits
        .iter()
        .enumerate()
        .map(|(at, edit)| EditInfo {
            media_ticks: edit.media_time.unwrap_or(-1),
            duration_ticks: rescale(
                i64::try_from(edit.duration).unwrap_or(i64::MAX),
                movie.timescale,
                track.timescale,
            )
            .max(0) as u64,
            rate: table
                .edit_rates
                .get(at)
                .map_or(1.0, |rate| f64::from(*rate) / 65536.0),
        })
        .collect();
    let first = match track.kind {
        TrackKind::Video => present.iter().min().copied(),
        _ => present.first().copied(),
    };
    TrackInfo {
        id: track.id,
        kind: track.kind,
        codec: track.codec.clone(),
        codec_string,
        description: track.config.clone(),
        timescale: track.timescale,
        sample_count: table.samples.len(),
        keyframe_count: table.samples.iter().filter(|sample| sample.sync).count(),
        bitrate,
        duration_ticks: total,
        language: track.language.clone(),
        name: track_name(table),
        enabled: track.enabled,
        edits,
        start_us: start_us(table, movie, first),
        video,
        audio,
    }
}

/// The high dynamic range messages before the first slice of a sample
/// of length-prefixed NAL units (`head`: its first bytes).
fn read_unit_light(head: &[u8], hevc: bool, stream: &mut Stream) {
    let prefix = usize::from(stream.length_size.clamp(1, 4));
    let mut at = 0usize;
    while let Some(length) = head.get(at..at + prefix) {
        let length = length
            .iter()
            .fold(0usize, |sum, byte| sum << 8 | usize::from(*byte));
        let body = at + prefix;
        let Some(unit) = head.get(body..body.saturating_add(length)) else {
            break;
        };
        let Some(&first) = unit.first() else {
            break;
        };
        let (message, slice, header) = if hevc {
            let kind = (first >> 1) & 0x3F;
            (kind == 39, kind < 32, 2)
        } else {
            let kind = first & 31;
            (kind == 6, (1..=5).contains(&kind), 1)
        };
        if slice {
            break;
        }
        if message && let Some(payload) = unit.get(header..) {
            params::h264::read_light(&bits::rbsp(payload), stream);
        }
        at = body + length;
    }
}

impl Indexed {
    /// Reads the index of the file in `source` and describes it.
    pub fn open(source: &mut dyn Source) -> Result<Indexed, MediaError> {
        Ok(Indexed::new(demux::read(source)?))
    }

    /// Describes a movie already read.
    pub fn new(movie: Movie) -> Indexed {
        let mut tracks = Vec::with_capacity(movie.tracks.len());
        let mut flags = Vec::with_capacity(movie.tracks.len());
        let mut unlit = Vec::with_capacity(movie.tracks.len());
        for table in &movie.tracks {
            let (_, present) = times(table);
            let track_flags = container_flags(table, &present);
            let info = describe_track(table, &movie, &present, &track_flags);
            let dark = info.video.as_ref().is_some_and(|video| {
                let lit = video
                    .high_range
                    .as_ref()
                    .is_some_and(|range| range.mastering.is_none() || range.light.is_none());
                let read = matches!(info.codec, Codec::H264 | Codec::Hevc | Codec::Av1);
                lit && read && !table.samples.is_empty()
            });
            unlit.push(dark);
            tracks.push(info);
            flags.push(track_flags);
        }
        let created = movie
            .creation
            .checked_sub(EPOCH)
            .filter(|_| movie.creation != 0)
            .and_then(|seconds| i64::try_from(seconds).ok());
        let facts = Facts {
            container: match movie.flavor {
                Flavor::Iso => "mp4",
                Flavor::QuickTime => "mov",
            },
            brand: String::from_utf8_lossy(&movie.major_brand)
                .trim()
                .to_string(),
            fragmented: movie.fragmented,
            created,
            index_first: movie.index_first,
            timescale: movie.timescale,
            duration: movie.duration,
        };
        let warnings = movie
            .warnings
            .iter()
            .map(|message| (warning_code(message), message.clone()))
            .collect();
        let count = movie.tracks.len();
        Indexed {
            movie,
            facts,
            tracks,
            warnings,
            flags,
            levels: vec![Level::Container; count],
            cursors: vec![0; count],
            unlit,
        }
    }

    /// Reads the start of the first sample of each high dynamic range
    /// track that states its mastering display or light level nowhere
    /// in the index, for the messages that do. A read the source cannot
    /// serve yet (`WouldBlock`) leaves the rest for the next call.
    pub fn refine(&mut self, source: &mut dyn Source) -> Result<(), MediaError> {
        for at in 0..self.tracks.len() {
            if !self.unlit[at] {
                continue;
            }
            let table = &self.movie.tracks[at];
            let key = table.samples.iter().find(|sample| sample.sync);
            let Some(sample) = key.or(table.samples.first()) else {
                self.unlit[at] = false;
                continue;
            };
            let length = u64::from(sample.size).min(LIGHT_HEAD) as usize;
            let mut head = vec![0u8; length];
            source.read_at(sample.offset, &mut head)?;
            self.unlit[at] = false;
            let info = &mut self.tracks[at];
            let Some(video) = &mut info.video else {
                continue;
            };
            match info.codec {
                Codec::Av1 => params::av1::read_sample_light(&head, &mut video.stream),
                Codec::Hevc => read_unit_light(&head, true, &mut video.stream),
                _ => read_unit_light(&head, false, &mut video.stream),
            }
            if let Some(range) = &mut video.high_range {
                range.mastering = range.mastering.or(video.stream.mastering);
                range.light = range.light.or(video.stream.light);
            }
        }
        Ok(())
    }

    /// The samples of track `track` (its place in `tracks`) as columns,
    /// with the flags as far as they have been checked.
    pub fn index(&self, track: usize) -> Option<SampleIndex> {
        let table = self.movie.tracks.get(track)?;
        let flags = self.flags.get(track)?;
        let (dts, present) = times(table);
        let edit = table
            .track
            .edits
            .iter()
            .find(|edit| edit.media_time.is_some());
        let start_ticks = edit.and_then(|edit| edit.media_time).unwrap_or(0);
        let end = present
            .iter()
            .zip(&table.samples)
            .map(|(time, sample)| time.saturating_add(i64::from(sample.duration)))
            .max()
            .unwrap_or(0);
        let media_left = end.saturating_sub(start_ticks).max(0) as u64;
        let stated = edit.map_or(0, |edit| {
            rescale(
                i64::try_from(edit.duration).unwrap_or(i64::MAX),
                self.movie.timescale,
                table.track.timescale,
            )
            .max(0) as u64
        });
        let presented_ticks = if stated > 0 {
            stated.min(media_left)
        } else {
            media_left
        };
        // Counted from the times; a stream that states a larger bound
        // is held to it by its decoder. None where nothing is reordered.
        let counted = reorder_depth(&present);
        let stated = self.tracks[track]
            .video
            .as_ref()
            .and_then(|video| video.stream.reorder)
            .unwrap_or(0);
        let reorder_depth = if counted > 0 { counted.max(stated) } else { 0 };
        Some(SampleIndex {
            timescale: table.track.timescale,
            offset: table
                .samples
                .iter()
                .map(|sample| i64::try_from(sample.offset).unwrap_or(-1))
                .collect(),
            size: table.samples.iter().map(|sample| sample.size).collect(),
            pts_offset: table
                .samples
                .iter()
                .map(|sample| sample.composition)
                .collect(),
            duration: table.samples.iter().map(|sample| sample.duration).collect(),
            flags: flags.clone(),
            start_ticks,
            presented_ticks,
            reorder_depth,
            level: self.levels[track],
            dts,
        })
    }

    /// Where samples `first` to `first + count - 1` of track `track`
    /// lie: each one's offset and size.
    pub fn ranges(&self, track: usize, first: usize, count: usize) -> Vec<(u64, u32)> {
        let Some(table) = self.movie.tracks.get(track) else {
            return Vec::new();
        };
        let end = first.saturating_add(count).min(table.samples.len());
        let samples = table.samples.get(first..end).unwrap_or_default();
        samples
            .iter()
            .map(|sample| (sample.offset, sample.size))
            .collect()
    }

    /// How far the flags of track `track` have been checked.
    pub fn level(&self, track: usize) -> Level {
        self.levels.get(track).copied().unwrap_or_default()
    }

    /// The sample of track `track` that `verify` reads next.
    pub fn cursor(&self, track: usize) -> usize {
        self.cursors.get(track).copied().unwrap_or(0)
    }

    /// Whether sample `at` of a track is one `level` reads.
    fn wanted(flags: &[u8], at: usize, level: Level) -> bool {
        level == Level::All
            || flags
                .get(at)
                .is_some_and(|flags| flags & (SYNC | OPEN) != 0)
    }

    /// Checks the flags of track `track` against its samples as far as
    /// `level` asks: `Keys` reads the first bytes of every sample the
    /// container calls a key (an IDR picture told from a recovery
    /// point, a clean random access picture from an IDR one), `All` of
    /// every sample (which pictures none refer to, which are skipped
    /// leading pictures, and key pictures the container does not
    /// mark). Only H.264, HEVC, AV1 and VP9 samples say anything; other
    /// tracks are done at once. A read the source cannot serve yet
    /// (`WouldBlock`) leaves the work where it is: call again with the
    /// bytes in hand.
    pub fn verify(
        &mut self,
        track: usize,
        level: Level,
        source: &mut dyn Source,
    ) -> Result<(), MediaError> {
        let (Some(table), Some(info)) = (self.movie.tracks.get(track), self.tracks.get(track))
        else {
            return Err(MediaError::malformed("no such track"));
        };
        if level <= self.levels[track] {
            return Ok(());
        }
        let stream = info.video.as_ref().map(|video| &video.stream);
        let stream = stream.filter(|_| params::classifies(&info.codec));
        let Some(stream) = stream else {
            self.levels[track] = level;
            return Ok(());
        };
        let hevc = info.codec == Codec::Hevc;
        let flags = &mut self.flags[track];
        while let Some(sample) = table.samples.get(self.cursors[track]) {
            let at = self.cursors[track];
            if Indexed::wanted(flags, at, level) && sample.size > 0 {
                let offset = sample.offset;
                let mut read = |within: u64, buffer: &mut [u8]| {
                    source
                        .read_at(offset.saturating_add(within), buffer)
                        .map_err(MediaError::Io)
                };
                let mut bytes = SampleBytes {
                    size: u64::from(sample.size),
                    read: &mut read,
                };
                let kind = params::classify(&info.codec, stream, &mut bytes)?.unwrap_or(0);
                let mut value = flags[at] & !(SYNC | OPEN | DAMAGED);
                if level == Level::All && hevc {
                    value &= !LEADING;
                }
                flags[at] = value | kind;
            }
            self.cursors[track] = at + 1;
        }
        let (_, present) = times(table);
        // HEVC's samples say which leading pictures are skipped when
        // every one is read; otherwise the times do.
        let mark = !(hevc && level == Level::All);
        leading_by_time(&present, flags, false, hevc, mark);
        self.cursors[track] = 0;
        self.levels[track] = level;
        Ok(())
    }

    /// What to read of the file so that `verify` of `track` at `level`
    /// gets on, given the read that it last could not make (`missing`:
    /// an offset and a length): that read, widened to the first bytes
    /// of the samples it will want next where they lie close by, so
    /// that a host reading a file a block at a time reads few blocks.
    pub fn ahead(&self, track: usize, level: Level, missing: (u64, u64)) -> (u64, u64) {
        let (start, length) = missing;
        let mut end = start.saturating_add(length.max(HEAD));
        let (Some(table), Some(flags)) = (self.movie.tracks.get(track), self.flags.get(track))
        else {
            return (start, end - start);
        };
        let from = self.cursors[track];
        // The sample being read ends the first ask.
        if let Some(sample) = table.samples.get(from) {
            let sample_end = sample.offset.saturating_add(u64::from(sample.size));
            if sample_end > start {
                end = end.min(sample_end).max(start.saturating_add(length));
            }
        }
        let later = table.samples.iter().enumerate().skip(from + 1).take(4096);
        for (at, sample) in later {
            if !Indexed::wanted(flags, at, level) {
                continue;
            }
            if sample.offset < start || sample.offset > end.saturating_add(NEAR) {
                break;
            }
            let head = sample
                .offset
                .saturating_add(u64::from(sample.size).min(HEAD));
            if head - start > MOST_AHEAD {
                break;
            }
            end = end.max(head);
        }
        (start, end - start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_are_turns_and_flips() {
        let one = 0x0001_0000;
        assert_eq!(turns(&demux::IDENTITY), Some((0, false)));
        assert_eq!(
            turns(&demux::rotation_matrix(90, 16, 16)),
            Some((90, false))
        );
        assert_eq!(
            turns(&demux::rotation_matrix(270, 16, 16)),
            Some((270, false))
        );
        let mirrored = [-one, 0, 0, 0, one, 0, 0, 0, 0x4000_0000];
        assert_eq!(turns(&mirrored), Some((0, true)));
        let scaled = [2 * one, 0, 0, 0, one, 0, 0, 0, 0x4000_0000];
        assert_eq!(turns(&scaled), None);
    }
}
