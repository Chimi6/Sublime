//! A file rewritten from another without decoding anything: a change of
//! container (MOV to MP4), tracks left out (the audio alone, or none of
//! it), tags removed, the picture turned, or a stretch cut out at key
//! frames. The samples are never read here. `prepare` edits the index,
//! and `plan` lays out the new file as a list of pieces: bytes made here
//! (the new index) and ranges of the source to copy. Whoever holds the
//! two files does the copying, so a gigabyte moves in the memory of one
//! buffer (the command line) or of none at all (a browser, where a range
//! of a `File` is a `Blob` slice).

use std::io::Write;

use crate::media::{Codec, Edit, MediaError, Source, TrackKind, earlier, rescale, said};

use super::demux::{Flavor, Movie, Sample, TrackTable, matrix_rotation, rotation_matrix};
use super::mux::{
    Brand, Layout, Look, MovieOut, Mp4Writer, PacketTime, SampleTables, TrackOut, WriterOptions,
    build_moov, ftyp, handler_name, mdat_header,
};
use super::{entry, tags, text};

/// What to change on the way.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub brand: Brand,
    pub keep_video: bool,
    pub keep_audio: bool,
    /// Keep the subtitle tracks. The text track that names a kept
    /// track's chapters is none of them.
    pub keep_subtitles: bool,
    /// Keep only this audio track, counted from 1 among the audio
    /// tracks.
    pub audio_track: Option<u32>,
    /// Leave out tags, dates, names and timed metadata.
    pub strip: bool,
    /// Turn the picture this many degrees clockwise (90, 180, 270), on
    /// top of any turn it already has.
    pub rotate: Option<u16>,
    /// Keep from here and to here, in seconds; the start moves back to
    /// the key frame before it.
    pub start: Option<f64>,
    pub end: Option<f64>,
    /// Drop a video, audio or subtitle track the target cannot describe,
    /// with a loss, where the copy is otherwise refused
    /// (`MediaError::Unheld`).
    pub drop_unsupported: bool,
}

impl Options {
    pub fn new(brand: Brand) -> Options {
        Options {
            brand,
            keep_video: true,
            keep_audio: true,
            keep_subtitles: true,
            audio_track: None,
            strip: false,
            rotate: None,
            start: None,
            end: None,
            drop_unsupported: false,
        }
    }
}

/// One piece of the file to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Bytes(Vec<u8>),
    /// A range of the source file.
    Copy {
        offset: u64,
        length: u64,
    },
}

/// The file to write, piece by piece.
#[derive(Debug, Default)]
pub struct Plan {
    pub pieces: Vec<Piece>,
    /// The bytes of all the pieces.
    pub length: u64,
}

/// What the rewrite left out or changed (`losses`) and what was odd
/// (`warnings`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Notes {
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
}

/// A movie with the changes made, ready to lay out.
pub struct Prepared {
    pub brand: Brand,
    movie: Movie,
    /// For each track: its sample entry and its header.
    outs: Vec<(Vec<u8>, Look)>,
    udta: Vec<u8>,
    meta: Option<Vec<u8>>,
    pub notes: Notes,
}

/// A track's place in the presentation: the seconds before its media
/// starts, and the media time that plays first.
fn origin(table: &TrackTable, movie_scale: u32) -> (f64, i64) {
    let mut lead = 0u64;
    for edit in &table.track.edits {
        match edit.media_time {
            None => lead += edit.duration,
            Some(time) => return (lead as f64 / f64::from(movie_scale), time),
        }
    }
    (0.0, 0)
}

/// Each sample's presentation time and duration in seconds.
fn times(table: &TrackTable, movie_scale: u32) -> Vec<(f64, f64)> {
    let (lead, media_offset) = origin(table, movie_scale);
    let scale = f64::from(table.track.timescale);
    let mut dts = 0i64;
    let mut found = Vec::with_capacity(table.samples.len());
    for sample in &table.samples {
        let pts = dts + i64::from(sample.composition) - media_offset;
        found.push((
            pts as f64 / scale + lead,
            f64::from(sample.duration) / scale,
        ));
        dts += i64::from(sample.duration);
    }
    found
}

/// The references of a `tref` payload: each box's kind and the ids of
/// the tracks it names.
fn references(tref: &[u8]) -> Vec<([u8; 4], Vec<u32>)> {
    let word = |bytes: &[u8]| -> Option<u32> { Some(u32::from_be_bytes(bytes.try_into().ok()?)) };
    let mut found = Vec::new();
    let mut rest = tref;
    while let (Some(size), Some(kind)) = (rest.get(..4).and_then(word), rest.get(4..8)) {
        let Some(body) = rest.get(8..size as usize) else {
            break;
        };
        let ids = body.chunks_exact(4).filter_map(word).collect();
        found.push(([kind[0], kind[1], kind[2], kind[3]], ids));
        rest = &rest[size as usize..];
    }
    found
}

/// The ids of the tracks that name the chapters of others, sorted.
pub fn chapter_tracks(tracks: &[TrackTable]) -> Vec<u32> {
    let mut found: Vec<u32> = tracks
        .iter()
        .filter_map(|table| table.tref.as_deref())
        .flat_map(references)
        .filter(|(kind, _)| kind == b"chap")
        .flat_map(|(_, ids)| ids)
        .collect();
    crate::order::sort(&mut found);
    found
}

/// A `tref` payload with only its references to the tracks `ids`
/// (sorted), when it has any.
fn referring(tref: &[u8], ids: &[u32]) -> Option<Vec<u8>> {
    let mut kept = Vec::new();
    for (kind, mut named) in references(tref) {
        named.retain(|id| ids.binary_search(id).is_ok());
        if named.is_empty() {
            continue;
        }
        kept.extend_from_slice(&(8 + 4 * named.len() as u32).to_be_bytes());
        kept.extend_from_slice(&kind);
        for id in named {
            kept.extend_from_slice(&id.to_be_bytes());
        }
    }
    (!kept.is_empty()).then_some(kept)
}

/// Says with edit lists what a fragmented file says with decode times:
/// when each track starts. Its first piece may state a time past zero,
/// which delays the track beside the edit list it may have (the wait of
/// reordered pictures, an encoder's priming), and that list may leave how
/// long it plays open. Afterwards every track's media starts at zero, as
/// in a file with one index, and is shown when it was; a file whose every
/// track starts late (cut from a longer one) starts at its first. A movie
/// already so is left as it is.
pub fn settle_starts(movie: &mut Movie) {
    let zero = movie
        .tracks
        .iter()
        .map(|table| (counted_from(table), table.track.timescale))
        .min_by(|left, right| earlier(left.0, left.1, right.0, right.1));
    let Some((zero, zero_scale)) = zero else {
        return;
    };
    let movie_scale = movie.timescale;
    for table in &mut movie.tracks {
        let late = table.start - rescale(zero, zero_scale, table.track.timescale);
        let open = |edit: &Edit| edit.duration == 0 && edit.media_time.is_some();
        if late > 0 || table.track.edits.iter().any(open) {
            move_edits(table, movie_scale, late.max(0));
        }
        table.start = 0;
    }
}

/// The time of the track's own clock that may be the movie's zero: its
/// first sample's decode time, or zero itself when the edit list plays
/// from that sample or a later one, and so counts from there.
fn counted_from(table: &TrackTable) -> i64 {
    let entered = table.track.edits.iter().find_map(|edit| edit.media_time);
    match entered {
        Some(time) if time >= table.start => 0,
        _ => table.start,
    }
}

/// Rewrites the track's edit list for media that starts at zero rather
/// than `late` ticks after it: what the list plays of the time before the
/// first sample becomes a gap. An edit without a length gets the media's.
fn move_edits(table: &mut TrackTable, movie_scale: u32, late: i64) {
    let scale = table.track.timescale;
    let in_movie = |ticks: i64| rescale(ticks, scale, movie_scale).max(0) as u64;
    // The stretch of the media its samples are shown in.
    let mut dts = 0i64;
    let mut shown: Option<(i64, i64)> = None;
    for sample in &table.samples {
        let pts = dts + i64::from(sample.composition);
        let end = pts + i64::from(sample.duration);
        shown = Some(shown.map_or((pts, end), |(least, most)| (least.min(pts), most.max(end))));
        dts += i64::from(sample.duration);
    }
    let (least, end) = shown.unwrap_or((0, 0));
    let mut old = std::mem::take(&mut table.track.edits);
    if old.is_empty() {
        old.push(Edit {
            duration: 0,
            media_time: Some(0),
        });
    }
    let mut edits = Vec::with_capacity(old.len() + 1);
    let gap = |duration: u64| Edit {
        duration,
        media_time: None,
    };
    for edit in old {
        let Some(time) = edit.media_time else {
            edits.push(edit);
            continue;
        };
        let from = time - late;
        // Sound skips its encoder's priming, however late it starts;
        // anything else plays from its first sample on.
        let priming = table.track.kind == TrackKind::Audio && from <= 0;
        let enter = if priming {
            time
        } else {
            from.max(least).max(0)
        };
        let wait = in_movie(enter - from);
        let left = if edit.duration == 0 {
            in_movie(end.saturating_sub(enter))
        } else {
            edit.duration.saturating_sub(wait)
        };
        if wait > 0 {
            edits.push(gap(wait));
        }
        if left > 0 {
            edits.push(Edit {
                duration: left,
                media_time: Some(enter),
            });
        }
    }
    table.track.edits = edits;
}

/// Applies `options` to `movie`: which tracks stay, where they are cut,
/// how they are shown, and what is carried beside them.
pub fn prepare(mut movie: Movie, options: &Options) -> Result<Prepared, MediaError> {
    let mut notes = Notes {
        warnings: std::mem::take(&mut movie.warnings),
        losses: Vec::new(),
    };
    let flavor = options.brand.flavor();
    let same_flavor = movie.flavor == flavor;

    settle_starts(&mut movie);

    // Which tracks stay.
    let every_track = movie.tracks.len();
    let mut audio_number = 0u32;
    let mut audio_found = false;
    let mut kept = Vec::new();
    // Tracks asked for that the target cannot describe: the copy is
    // refused for all of them at once, unless dropping was asked for.
    let mut unheld = Vec::new();
    // Dropped as asked: when nothing else is kept, the copy fails
    // naming them (`MediaError::NothingLeft`).
    let mut dropped = Vec::new();
    for (index, table) in std::mem::take(&mut movie.tracks).into_iter().enumerate() {
        let id = table.track.id;
        let name = table.track.codec.name().to_string();
        // A codec this code does not name is described by the source's
        // own sample entry, which the other flavor cannot take.
        let streams = matches!(table.track.kind, TrackKind::Video | TrackKind::Audio);
        let described = if streams {
            let known = same_flavor || !matches!(table.track.codec, Codec::Unknown(_));
            known && entry::write(&table.track, flavor, same_flavor).is_ok()
        } else {
            // Between QuickTime and MP4 cross `tx3g`, which both know,
            // WebVTT into MP4, and the text that names chapters. What
            // else is text was rewritten before (`text::cross`).
            let known = match (text::entry_kind(&table.track), flavor) {
                (Some(kind), _) if &kind == b"tx3g" => true,
                (Some(kind), Flavor::Iso) if &kind == b"wvtt" => true,
                _ => table.track.chapters,
            };
            same_flavor || table.track.kind != TrackKind::Subtitle || known
        };
        let asked = match table.track.kind {
            TrackKind::Video => {
                if options.brand == Brand::M4a || !options.keep_video {
                    notes.losses.push(said::left_out("video", &name));
                    false
                } else {
                    true
                }
            }
            TrackKind::Audio => {
                audio_number += 1;
                let chosen = options
                    .audio_track
                    .is_none_or(|wanted| wanted == audio_number);
                if !options.keep_audio {
                    notes.losses.push(said::left_out("audio", &name));
                    false
                } else if !chosen {
                    notes.losses.push(said::audio_left_out(audio_number, &name));
                    false
                } else {
                    audio_found = true;
                    true
                }
            }
            TrackKind::Subtitle | TrackKind::Other => {
                let timed_metadata =
                    table.track.kind == TrackKind::Other && &table.handler == b"meta";
                if options.strip && timed_metadata {
                    notes
                        .losses
                        .push(format!("track {id} (timed metadata) was removed"));
                    false
                } else if table.track.kind == TrackKind::Subtitle
                    && !options.keep_subtitles
                    && !table.track.chapters
                    && !table.track.added
                {
                    notes.losses.push(said::left_out("subtitle", &name));
                    false
                } else if options.brand == Brand::M4a
                    || (!same_flavor && table.track.kind == TrackKind::Other)
                {
                    notes.losses.push(format!(
                        "track {id} ({name}) was left out: it does not carry over to this container"
                    ));
                    false
                } else {
                    true
                }
            }
        };
        if !asked {
            continue;
        }
        if !described {
            if options.drop_unsupported {
                notes.losses.push(said::dropped(
                    index + 1,
                    table.track.kind.name(),
                    &name,
                    options.brand.id(),
                ));
                dropped.push((index, table.track.clone()));
            } else {
                unheld.push((index, table.track.clone()));
            }
            continue;
        }
        kept.push(table);
    }
    if !unheld.is_empty() {
        return Err(MediaError::Unheld(unheld));
    }
    if let Some(wanted) = options.audio_track
        && options.keep_audio
        && !audio_found
    {
        return Err(MediaError::unsupported(format!(
            "there is no audio track {wanted}: the file has {audio_number}"
        )));
    }
    let has_media = kept
        .iter()
        .any(|table| matches!(table.track.kind, TrackKind::Video | TrackKind::Audio));
    if !has_media && !dropped.is_empty() {
        return Err(MediaError::NothingLeft(dropped));
    }
    if !has_media {
        let wanted = if options.brand == Brand::M4a || !options.keep_video {
            "the file has no audio track to keep"
        } else {
            "no track is left to write"
        };
        return Err(MediaError::unsupported(wanted));
    }
    // A reference to a track left out goes with it; the others stay (a
    // file without its subtitles keeps its chapters).
    if kept.len() != every_track {
        let mut ids: Vec<u32> = kept.iter().map(|table| table.track.id).collect();
        crate::order::sort(&mut ids);
        for table in &mut kept {
            table.tref = table.tref.take().and_then(|tref| referring(&tref, &ids));
        }
    }
    movie.tracks = kept;

    if options.start.is_some() || options.end.is_some() {
        trim(&mut movie, options, &mut notes)?;
    }

    if let Some(turn) = options.rotate {
        if !matches!(turn, 0 | 90 | 180 | 270) {
            return Err(MediaError::unsupported(
                "a picture turns by 90, 180 or 270 degrees",
            ));
        }
        let mut turned = false;
        for table in &mut movie.tracks {
            let Some(video) = &mut table.track.video else {
                continue;
            };
            let Some(current) = matrix_rotation(&table.matrix) else {
                return Err(MediaError::unsupported(
                    "the picture is already shown through a transformation that is not a quarter turn",
                ));
            };
            video.rotation = (current + turn) % 360;
            table.matrix = rotation_matrix(video.rotation, table.width >> 16, table.height >> 16);
            turned = true;
        }
        if !turned {
            notes
                .warnings
                .push("there is no picture to turn".to_string());
        }
    }

    // Tags and what else rides beside the tracks.
    let mut udta = Vec::new();
    let mut meta = None;
    if options.strip {
        let had = movie.udta.is_some() || movie.meta.is_some() || !movie.loose.is_empty();
        if had {
            notes.losses.push(said::TAGS_REMOVED.to_string());
        }
        movie.creation = 0;
        movie.modification = 0;
    } else {
        if same_flavor {
            udta = movie.udta.take().unwrap_or_default();
            meta = movie.meta.take();
        } else {
            let metadata = tags::read(&movie);
            let (written, unwritten) = tags::write(&metadata, flavor);
            udta = written;
            notes.losses.extend(unwritten.losses(flavor));
        }
        for kind in &movie.loose {
            notes.losses.push(format!(
                "a top-level {} box (application data, such as XMP) was left out",
                String::from_utf8_lossy(kind)
            ));
        }
    }

    let mut outs = Vec::new();
    for table in &mut movie.tracks {
        let track = &table.track;
        if !same_flavor && matches!(track.codec, Codec::Unknown(_)) {
            return Err(MediaError::unsupported(format!(
                "the {} track's codec ({}) is not one this container change knows how to describe; leave the track out or keep the container",
                track.kind.name(),
                track.codec.name()
            )));
        }
        let entry = entry::write(track, flavor, same_flavor)?;
        let subtitles = track.kind == TrackKind::Subtitle && !track.chapters;
        let default = if subtitles && !same_flavor {
            text::describe(track, None, flavor)?.1
        } else {
            Look::of(track, flavor)
        };
        let look = Look {
            matrix: table.matrix,
            flags: table.flags,
            layer: table.layer,
            alternate_group: table.alternate_group,
            volume: table.volume,
            width: table.width,
            height: table.height,
            handler: table.handler,
            handler_name: if same_flavor && !options.strip {
                std::mem::take(&mut table.handler_name)
            } else if subtitles && !options.strip {
                default.handler_name
            } else {
                let name = String::from_utf8_lossy(&default.handler_name).into_owned();
                let name = name.trim_matches(|letter: char| letter.is_control());
                handler_name(name, flavor)
            },
            media_header: if same_flavor || track.chapters {
                std::mem::take(&mut table.media_header)
            } else {
                Vec::new()
            },
            creation: if options.strip { 0 } else { table.creation },
            modification: if options.strip { 0 } else { table.modification },
            udta: match same_flavor {
                _ if options.strip => None,
                true => table.udta.take(),
                false => default.udta,
            },
            tref: table.tref.take(),
        };
        outs.push((entry, look));
    }
    Ok(Prepared {
        brand: options.brand,
        movie,
        outs,
        udta,
        meta,
        notes,
    })
}

fn said_of_nothing(id: u32) -> String {
    format!("track {id} has nothing in the stretch kept and was left out")
}

fn said_of_parts(id: u32) -> String {
    format!("track {id}'s edit list had several parts; the cut keeps the first")
}

/// Whether an edit list plays more than one stretch of the media.
fn several_parts(table: &TrackTable) -> bool {
    let parts = table
        .track
        .edits
        .iter()
        .filter(|edit| edit.media_time.is_some())
        .count();
    parts > 1
}

/// Cuts a text track to `start` until `end` (seconds). A sample holds the
/// whole of what it shows whatever its length, so the first and the last
/// kept are made as long as what is left of them, and the edit list plays
/// the track from its first tick. An edit that starts within a sample says
/// the same, but ffmpeg and mpv drop that sample, and show those after it
/// early. `false`: nothing of the track lies in the stretch.
fn cut_text(table: &mut TrackTable, movie_scale: u32, start: f64, end: f64) -> bool {
    let (lead, media_offset) = origin(table, movie_scale);
    let scale = f64::from(table.track.timescale);
    let from = start.max(lead);
    let place = |time: f64| media_offset.saturating_add(((time - lead) * scale).round() as i64);
    let (first_tick, end_tick) = (place(from), place(end));
    let mut samples = Vec::new();
    let mut shown = 0i64;
    let mut sample_start = 0i64;
    for sample in &table.samples {
        let sample_end = sample_start.saturating_add(i64::from(sample.duration));
        let kept = sample_end.min(end_tick) - sample_start.max(first_tick);
        sample_start = sample_end;
        if kept > 0 {
            shown += kept;
            samples.push(Sample {
                duration: kept as u32,
                ..*sample
            });
        }
    }
    if samples.is_empty() {
        return false;
    }
    let mut edits = Vec::new();
    let gap = ((from - start) * f64::from(movie_scale)).round() as u64;
    if gap > 0 {
        edits.push(Edit {
            duration: gap,
            media_time: None,
        });
    }
    edits.push(Edit {
        duration: rescale(shown, table.track.timescale, movie_scale) as u64,
        media_time: Some(0),
    });
    table.track.edits = edits;
    table.samples = samples;
    // Tables that number the samples no longer fit them.
    table.extra.clear();
    true
}

/// Cuts every track to the stretch asked for.
fn trim(movie: &mut Movie, options: &Options, notes: &mut Notes) -> Result<(), MediaError> {
    let asked_start = options.start.unwrap_or(0.0).max(0.0);
    let end = options.end.unwrap_or(f64::INFINITY);
    if end <= asked_start {
        return Err(MediaError::unsupported(
            "the end of the cut is not after its start",
        ));
    }
    let movie_scale = movie.timescale;
    // The cut starts where the picture can: at the key frame before.
    let mut start = asked_start;
    let lead = movie
        .tracks
        .iter()
        .find(|table| table.track.kind == TrackKind::Video);
    if let Some(table) = lead {
        let found = times(table, movie_scale);
        let key = table
            .samples
            .iter()
            .zip(&found)
            .filter(|(sample, (time, _))| sample.sync && *time <= asked_start + 1e-9)
            .map(|(_, (time, _))| *time)
            .fold(None, |best: Option<f64>, time| {
                Some(best.map_or(time, |best| best.max(time)))
            });
        if let Some(key) = key {
            start = key.max(0.0);
        }
        if let Some(moved) = said::cut_moved(start, asked_start) {
            notes.warnings.push(moved);
        }
    }
    let mut cut = Vec::new();
    for mut table in std::mem::take(&mut movie.tracks) {
        if text::is_rewritable(&table.track) {
            let id = table.track.id;
            if several_parts(&table) {
                notes.losses.push(said_of_parts(id));
            }
            if cut_text(&mut table, movie_scale, start, end) {
                cut.push(table);
            } else {
                notes.losses.push(said_of_nothing(id));
            }
            continue;
        }
        let found = times(&table, movie_scale);
        let scale = table.track.timescale;
        let reordered = table.samples.iter().any(|sample| !sample.sync);
        let first = if reordered {
            // From the last key frame at or before the start.
            let key = table
                .samples
                .iter()
                .zip(&found)
                .rposition(|(sample, (time, _))| sample.sync && *time <= start + 1e-9);
            key.unwrap_or(0)
        } else {
            found
                .iter()
                .position(|(time, length)| time + length > start + 1e-9)
                .unwrap_or(found.len())
        };
        let last = found
            .iter()
            .rposition(|(time, _)| *time < end - 1e-9)
            .map_or(0, |at| at + 1);
        if first >= last {
            notes.losses.push(said_of_nothing(table.track.id));
            continue;
        }
        // A lossy audio frame leans on the one before it (the two
        // overlap), so that one is kept too and the edit list skips it:
        // the sound is whole from the cut's first instant.
        let lossless = matches!(
            table.track.codec,
            Codec::Flac | Codec::Alac | Codec::Pcm { .. }
        );
        let leans = table.track.kind == TrackKind::Audio && !reordered && !lossless;
        let first = if leans {
            first.saturating_sub(1)
        } else {
            first
        };
        // The decode time of the first sample kept: the new zero.
        let before: i64 = table.samples[..first]
            .iter()
            .map(|sample| i64::from(sample.duration))
            .sum();
        let mut samples: Vec<Sample> = table.samples[first..last].to_vec();
        let mut kept_times: Vec<(f64, f64)> = found[first..last].to_vec();
        let mut skipped_ticks = 0i64;
        // An uncompressed track is cut to the frame, not to the packet.
        if let Some(frame) = table.track.frame
            && frame.bytes > 0
            && frame.ticks > 0
        {
            let ticks = f64::from(frame.ticks) / f64::from(scale);
            if let (Some(sample), Some((time, length))) =
                (samples.first_mut(), kept_times.first_mut())
            {
                let frames = (((start - *time) / ticks).floor().max(0.0)) as u32;
                let frames = frames.min((sample.size / frame.bytes).saturating_sub(1));
                sample.offset += u64::from(frames) * u64::from(frame.bytes);
                sample.size -= frames * frame.bytes;
                sample.duration = sample
                    .duration
                    .saturating_sub(frames.saturating_mul(frame.ticks));
                skipped_ticks = i64::from(frames) * i64::from(frame.ticks);
                *time += f64::from(frames) * ticks;
                *length -= f64::from(frames) * ticks;
            }
            if let (Some(sample), Some((time, length))) =
                (samples.last_mut(), kept_times.last_mut())
            {
                let whole = sample.size / frame.bytes;
                let wanted = (((end - *time) / ticks).ceil().max(1.0)).min(f64::from(whole)) as u32;
                sample.size = wanted * frame.bytes;
                sample.duration = wanted.saturating_mul(frame.ticks);
                *length = f64::from(wanted) * ticks;
            }
        }
        // The earliest presentation among those kept, and its place.
        let mut dts = before + skipped_ticks;
        let mut earliest: Option<(i64, f64)> = None;
        for (sample, (time, _)) in samples.iter().zip(&kept_times) {
            let pts = dts + i64::from(sample.composition);
            if earliest.is_none_or(|(_, best)| *time < best) {
                earliest = Some((pts, *time));
            }
            dts += i64::from(sample.duration);
        }
        let (first_pts, first_time) = earliest.unwrap_or((before, start));
        let kept_end = kept_times
            .iter()
            .map(|(time, length)| time + length)
            .fold(0.0f64, f64::max)
            .min(end);
        let new_zero = before + skipped_ticks;
        let skip = (start - first_time).max(0.0);
        let gap = (first_time - start).max(0.0);
        let media_time = first_pts - new_zero + (skip * f64::from(scale)).round() as i64;
        let shown = (kept_end - first_time.max(start)).max(0.0);
        let mut edits = Vec::new();
        if gap > 1e-9 {
            edits.push(Edit {
                duration: (gap * f64::from(movie_scale)).round() as u64,
                media_time: None,
            });
        }
        edits.push(Edit {
            duration: (shown * f64::from(movie_scale)).round() as u64,
            media_time: Some(media_time.max(0)),
        });
        if several_parts(&table) {
            notes.losses.push(said_of_parts(table.track.id));
        }
        table.track.edits = edits;
        table.samples = samples;
        // Tables that number the samples no longer fit them.
        table.extra.clear();
        cut.push(table);
    }
    if cut.is_empty() {
        return Err(MediaError::unsupported(
            "nothing of the file lies in the stretch asked for",
        ));
    }
    movie.tracks = cut;
    notes
        .losses
        .push(said::cut(start, Some(end).filter(|end| end.is_finite())));
    Ok(())
}

/// The most a chunk holds before the next begins.
const CHUNK_BYTES: u64 = 1 << 20;

impl Prepared {
    /// The tracks as the shared model describes them.
    pub fn tracks(&self) -> impl Iterator<Item = &crate::media::Track> {
        self.movie.tracks.iter().map(|table| &table.track)
    }

    /// Lays the file out: the index first (so it plays before it has all
    /// arrived) or, with `index_last`, after the media.
    pub fn plan(&self, index_last: bool) -> Plan {
        let tracks = &self.movie.tracks;
        let mut tables: Vec<SampleTables> = tracks
            .iter()
            .map(|table| {
                let mut tables = match table.track.frame {
                    Some(_) => SampleTables::constant(table.constant_size),
                    None => SampleTables::default(),
                };
                tables.extra = table.extra.clone();
                tables
            })
            .collect();
        // The samples in the order the source holds them, each track's
        // in its own order: the copy reads the source front to back.
        let mut cursors = vec![0usize; tracks.len()];
        let mut copies: Vec<Piece> = Vec::new();
        let mut at = 0u64;
        let mut chunk: Option<(usize, u64)> = None;
        loop {
            let mut next: Option<(usize, &Sample)> = None;
            for (index, table) in tracks.iter().enumerate() {
                let Some(sample) = table.samples.get(cursors[index]) else {
                    continue;
                };
                // Samples made here go first: text is small, and a player
                // that streams the file has it from the start.
                let place = (!table.made, sample.offset);
                let sooner = next.is_none_or(|(other_index, other): (usize, &Sample)| {
                    place < (!tracks[other_index].made, other.offset)
                });
                if sooner {
                    next = Some((index, sample));
                }
            }
            let Some((index, sample)) = next else {
                break;
            };
            cursors[index] += 1;
            let frame = tracks[index].track.frame;
            let continues = frame.is_none()
                && matches!(chunk, Some((current, bytes)) if current == index && bytes < CHUNK_BYTES);
            if !continues {
                tables[index].begin_chunk(at);
                chunk = Some((index, 0));
            }
            if let Some((_, bytes)) = &mut chunk {
                *bytes += u64::from(sample.size);
            }
            match frame {
                Some(frame) => {
                    tables[index].push_constant(sample.duration / frame.ticks.max(1), frame.ticks);
                }
                None => {
                    tables[index].push(
                        sample.size,
                        sample.duration,
                        sample.composition,
                        sample.sync,
                    );
                }
            }
            let length = u64::from(sample.size);
            if tracks[index].made {
                let start = sample.offset as usize;
                let made = self.movie.made.get(start..start + sample.size as usize);
                let made = made.unwrap_or_default();
                match copies.last_mut() {
                    Some(Piece::Bytes(bytes)) => bytes.extend_from_slice(made),
                    _ => copies.push(Piece::Bytes(made.to_vec())),
                }
                at += length;
                continue;
            }
            match copies.last_mut() {
                Some(Piece::Copy {
                    offset,
                    length: run,
                }) if *offset + *run == sample.offset => {
                    *run += length;
                }
                _ => {
                    if length > 0 {
                        copies.push(Piece::Copy {
                            offset: sample.offset,
                            length,
                        });
                    }
                }
            }
            at += length;
        }
        let media_length = at;
        let outs: Vec<TrackOut> = tracks
            .iter()
            .zip(tables)
            .zip(&self.outs)
            .map(|((table, tables), (entry, look))| TrackOut {
                track: table.track.clone(),
                entry: entry.clone(),
                more_entries: Vec::new(),
                tables,
                look: look.clone(),
            })
            .collect();
        let movie = MovieOut {
            flavor: self.brand.flavor(),
            timescale: self.movie.timescale,
            creation: self.movie.creation,
            modification: self.movie.modification,
            tracks: outs.iter().collect(),
            udta: &self.udta,
            meta: self.meta.as_deref(),
            fragmented: false,
        };
        let model: Vec<&crate::media::Track> = tracks.iter().map(|table| &table.track).collect();
        let head = ftyp(self.brand, &model, false);
        let header = mdat_header(media_length);
        // The index's size does not depend on where the media starts,
        // only on whether the offsets need 64 bits.
        let narrow = build_moov(&movie, 0, false).len() as u64;
        let fixed = head.len() as u64 + header.len() as u64 + media_length;
        let wide = fixed + narrow > u64::from(u32::MAX);
        let mut pieces = Vec::with_capacity(copies.len() + 3);
        let mut length = fixed;
        if index_last {
            let base = head.len() as u64 + header.len() as u64;
            let moov = build_moov(&movie, base, wide);
            length += moov.len() as u64;
            let mut front = head;
            front.extend_from_slice(&header);
            pieces.push(Piece::Bytes(front));
            pieces.append(&mut copies);
            pieces.push(Piece::Bytes(moov));
        } else {
            let index_length = if wide {
                build_moov(&movie, 0, true).len() as u64
            } else {
                narrow
            };
            let base = head.len() as u64 + index_length + header.len() as u64;
            let moov = build_moov(&movie, base, wide);
            length += moov.len() as u64;
            let mut front = head;
            front.extend_from_slice(&moov);
            front.extend_from_slice(&header);
            pieces.push(Piece::Bytes(front));
            pieces.append(&mut copies);
        }
        Plan { pieces, length }
    }

    /// Writes the file fragmented: its packets by time through the push
    /// muxer, each read from `source` as it is written.
    pub fn write_fragmented(
        self,
        source: &mut dyn Source,
        millis: u32,
        out: &mut dyn Write,
    ) -> Result<Notes, MediaError> {
        let Prepared {
            brand,
            movie,
            outs,
            udta,
            meta,
            mut notes,
        } = self;
        let options = WriterOptions {
            brand,
            layout: Layout::Fragmented(millis),
            metadata: Default::default(),
        };
        let prepared = movie
            .tracks
            .iter()
            .zip(outs)
            .map(|(table, (entry, look))| (table.track.clone(), entry, look))
            .collect();
        let mut writer = Mp4Writer::prepared(prepared, options, udta, meta, movie.timescale)?;
        let mut demuxer = super::demux::Mp4Demuxer::new(movie);
        let mut buffer = Vec::new();
        use crate::media::{Data, Demuxer};
        while let Some(packet) = demuxer.next_packet()? {
            match packet.data {
                Data::Range { offset, length } => {
                    let length = crate::limits::bytes(length, 1)?;
                    buffer.resize(length, 0);
                    source.read_at(offset, &mut buffer)?;
                }
                Data::Bytes(bytes) => buffer = bytes,
            }
            let time = PacketTime {
                dts: packet.dts,
                pts: packet.pts,
                duration: Some(packet.duration),
                keyframe: packet.keyframe,
            };
            writer.write(packet.track, time, &buffer, out)?;
        }
        let finished = writer.finish(out)?;
        notes.warnings.extend(finished.warnings);
        Ok(notes)
    }
}

/// Writes a plan's pieces to `out`, copying the ranges from `source`.
pub fn execute(
    plan: &Plan,
    source: &mut dyn Source,
    out: &mut dyn Write,
) -> Result<(), MediaError> {
    let mut buffer = vec![0u8; 1 << 20];
    for piece in &plan.pieces {
        match piece {
            Piece::Bytes(bytes) => out.write_all(bytes)?,
            Piece::Copy { offset, length } => {
                let mut at = *offset;
                let mut left = *length;
                while left > 0 {
                    let take = left.min(buffer.len() as u64) as usize;
                    source.read_at(at, &mut buffer[..take])?;
                    out.write_all(&buffer[..take])?;
                    at += take as u64;
                    left -= take as u64;
                }
            }
        }
    }
    Ok(())
}

/// Whether a movie of `flavor` is the family `brand` writes.
pub fn same_family(flavor: Flavor, brand: Brand) -> bool {
    flavor == brand.flavor()
}
