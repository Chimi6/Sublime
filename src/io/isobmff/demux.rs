//! Reading an MP4, M4A, MOV or 3GP file: the movie's description and the
//! index of every sample of every track, from a `moov` box at either end
//! of the file or from movie fragments (`moof`). Only the index is read;
//! the samples stay in the file, and the index says where.

use crate::limits;
use crate::media::{
    Audio, Codec, ConstantFrame, Data, Demuxer, Edit, Media, MediaError, Native, Packet, Source,
    Track, TrackKind, Video,
};

use super::boxes::{BoxError, BoxRef, Reader, boxes, find};
use super::entry;

/// The most samples one file's index may hold, all tracks together: far
/// past any real file (155 hours of video at 30 frames a second), and
/// what a header that declares billions is held to.
pub const MAX_SAMPLES: usize = 1 << 24;

/// The latest decode time a fragment may state: 146 thousand years at a
/// timescale of a million.
const MAX_TIME: i64 = 1 << 62;

/// The most top-level boxes a file is walked through.
const MAX_TOP_BOXES: usize = 1 << 20;

/// The largest `moov` or `moof` read into memory.
const MAX_INDEX_BYTES: u64 = limits::BUDGET / 4;

/// The largest piece an uncompressed track's chunk is handed out in.
const CONSTANT_PIECE_BYTES: u64 = 1 << 20;

impl From<BoxError> for MediaError {
    fn from(error: BoxError) -> MediaError {
        MediaError::Malformed(error.0.to_string())
    }
}

/// One sample: where it lies and when it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub offset: u64,
    pub size: u32,
    /// Ticks to the next sample's decode time.
    pub duration: u32,
    /// Presentation time less decode time.
    pub composition: i32,
    pub sync: bool,
    /// What the file says of the sample's dependencies, as a byte of
    /// `sdtp` (a fragment's sample flags hold the same bits): two bits
    /// each for whether it is a leading picture, whether it depends on
    /// others, whether others depend on it, and redundancy. Zero when
    /// the file does not say.
    pub dependency: u8,
}

/// The identity matrix of a track header, as 16.16 and 2.30 fixed point.
pub const IDENTITY: [i32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

/// The matrix that turns a `width` by `height` picture `rotation`
/// degrees clockwise and moves it back into view.
pub fn rotation_matrix(rotation: u16, width: u32, height: u32) -> [i32; 9] {
    let one = 0x0001_0000;
    let wide = (width.min(0x7FFF) << 16) as i32;
    let high = (height.min(0x7FFF) << 16) as i32;
    match rotation % 360 {
        90 => [0, one, 0, -one, 0, 0, high, 0, 0x4000_0000],
        180 => [-one, 0, 0, 0, -one, 0, wide, high, 0x4000_0000],
        270 => [0, -one, 0, one, 0, 0, 0, wide, 0x4000_0000],
        _ => IDENTITY,
    }
}

/// The quarter turns clockwise a matrix makes, or `None` when it is not
/// a plain rotation (a flip, a scale, a shear).
pub fn matrix_rotation(matrix: &[i32; 9]) -> Option<u16> {
    let one = 0x0001_0000;
    match (matrix[0], matrix[1], matrix[3], matrix[4]) {
        (a, 0, 0, d) if a == one && d == one => Some(0),
        (0, b, c, 0) if b == one && c == -one => Some(90),
        (a, 0, 0, d) if a == -one && d == -one => Some(180),
        (0, b, c, 0) if b == -one && c == one => Some(270),
        _ => None,
    }
}

/// A track as ISO BMFF holds it: the shared description and what only
/// this family states, kept so a file written from it loses nothing.
#[derive(Debug, Clone)]
pub struct TrackTable {
    pub track: Track,
    pub samples: Vec<Sample>,
    /// The decode time of the first sample (not zero when a fragmented
    /// file starts late).
    pub start: i64,
    pub matrix: [i32; 9],
    pub flags: u32,
    pub layer: u16,
    pub alternate_group: u16,
    pub volume: u16,
    /// The track header's size, 16.16 fixed point.
    pub width: u32,
    pub height: u32,
    pub handler: [u8; 4],
    pub handler_name: Vec<u8>,
    pub creation: u64,
    pub modification: u64,
    /// The media information header (`vmhd`, `smhd`, `gmhd`, ...), whole.
    pub media_header: Vec<u8>,
    /// The track's `udta` payload and `tref` payload, as found.
    pub udta: Option<Vec<u8>>,
    pub tref: Option<Vec<u8>>,
    /// The `stsz` size field of a constant track, as the file wrote it
    /// (QuickTime writes 1 for uncompressed audio whatever a frame is).
    pub constant_size: u32,
    /// Sample-table boxes this reader does not model (`sgpd`, `sbgp`,
    /// `sdtp`, `cslg`), whole and end to end: they describe the samples
    /// by number, so they are written back only with every sample kept.
    pub extra: Vec<u8>,
    /// The rate of each entry of the edit list (16.16 fixed point), in
    /// the order of `track.edits`.
    pub edit_rates: Vec<i32>,
    /// The samples are not the file's: their offsets are places in
    /// `Movie::made` (subtitles rewritten or put in, `io::isobmff::text`).
    pub made: bool,
}

/// Which family of files a movie is from: they differ in tags, in audio
/// descriptions and in which codecs a player expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// ISO: MP4, M4A, M4V, 3GP.
    Iso,
    /// QuickTime: MOV.
    QuickTime,
}

/// A file's description and index.
#[derive(Debug, Clone)]
pub struct Movie {
    pub flavor: Flavor,
    pub major_brand: [u8; 4],
    pub timescale: u32,
    pub duration: u64,
    pub creation: u64,
    pub modification: u64,
    pub tracks: Vec<TrackTable>,
    /// The movie's `udta` payload, as found.
    pub udta: Option<Vec<u8>>,
    /// The movie's `meta` box payload (QuickTime's keyed metadata), as
    /// found.
    pub meta: Option<Vec<u8>>,
    pub fragmented: bool,
    /// Top-level boxes that are neither index nor media (`uuid`, `meta`),
    /// by type: what a rewrite leaves behind.
    pub loose: Vec<[u8; 4]>,
    pub warnings: Vec<String>,
    /// The index (`moov`) lies before the media: the file can play
    /// while it arrives.
    pub index_first: bool,
    /// The bytes of samples made here (`TrackTable::made`).
    pub made: Vec<u8>,
}

impl Movie {
    /// The movie in the shared model.
    pub fn media(&self) -> Media {
        Media {
            timescale: self.timescale,
            duration: Some(self.duration),
            tracks: self
                .tracks
                .iter()
                .map(|table| table.track.clone())
                .collect(),
            metadata: super::tags::read(self),
        }
    }
}

/// A top-level box, as its header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopBox {
    pub kind: [u8; 4],
    /// Where the payload starts and how long it is.
    pub start: u64,
    pub length: u64,
    /// Where the box itself starts.
    pub at: u64,
}

impl TopBox {
    /// Where the box after it starts.
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.length)
    }
}

/// The top-level box whose header starts at `at`, reading only its
/// header; `None` past the last.
pub fn box_at(source: &mut dyn Source, at: u64) -> Result<Option<TopBox>, MediaError> {
    let length = source.length();
    if length.saturating_sub(at) < 8 {
        return Ok(None);
    }
    let mut header = [0u8; 16];
    source.read_at(at, &mut header[..8])?;
    let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let kind = [header[4], header[5], header[6], header[7]];
    let (header_length, size) = match size32 {
        0 => (8, length - at),
        1 => {
            if length - at < 16 {
                return Ok(None);
            }
            source.read_at(at + 8, &mut header[8..16])?;
            let large = u64::from_be_bytes(header[8..16].try_into().unwrap_or([0; 8]));
            (16, large)
        }
        size => (8, u64::from(size)),
    };
    if size < header_length {
        return Err(MediaError::malformed("a box smaller than its own header"));
    }
    // A last box cut short (a download that stopped) is still walked:
    // its samples are checked against the file's end one by one.
    let size = size.min(length - at);
    Ok(Some(TopBox {
        kind,
        start: at + header_length,
        length: size - header_length,
        at,
    }))
}

/// Walks the file's top-level boxes, reading only their headers.
fn top_boxes(source: &mut dyn Source) -> Result<Vec<TopBox>, MediaError> {
    let mut found = Vec::new();
    let mut at = 0u64;
    while let Some(top) = box_at(source, at)? {
        if found.len() >= MAX_TOP_BOXES {
            return Err(MediaError::malformed("the file has too many boxes to walk"));
        }
        at = top.end();
        found.push(top);
    }
    Ok(found)
}

fn read_box(source: &mut dyn Source, top: &TopBox) -> Result<Vec<u8>, MediaError> {
    if top.length > MAX_INDEX_BYTES {
        return Err(MediaError::malformed(
            "the file's index is too large to hold",
        ));
    }
    let mut bytes = vec![0u8; top.length as usize];
    source.read_at(top.start, &mut bytes)?;
    Ok(bytes)
}

/// The ranges of the file its index lies in: what `read` will ask the
/// source for, so a source that fetches (a browser reading a `File`) can
/// have them all in hand first. Reads only the headers of the top-level
/// boxes.
pub fn index_ranges(source: &mut dyn Source) -> Result<Vec<(u64, u64)>, MediaError> {
    let mut ranges = Vec::new();
    for found in top_boxes(source)? {
        match &found.kind {
            b"ftyp" if found.length >= 4 => ranges.push((found.start, 4)),
            b"moov" | b"moof" => ranges.push((found.start, found.length)),
            _ => {}
        }
    }
    Ok(ranges)
}

/// Reads the description and index of the file in `source`.
pub fn read(source: &mut dyn Source) -> Result<Movie, MediaError> {
    let top = top_boxes(source)?;
    let (mut movie, defaults, mut budget) = read_description(source, &top)?;
    let fragments: Vec<&TopBox> = top.iter().filter(|found| &found.kind == b"moof").collect();
    if !fragments.is_empty() {
        movie.fragmented = true;
        let mut ends: Vec<Option<i64>> = vec![None; movie.tracks.len()];
        let last = top.last().map(|found| found.at);
        for fragment in fragments {
            let bytes = read_box(source, fragment)?;
            let counts: Vec<usize> = movie
                .tracks
                .iter()
                .map(|table| table.samples.len())
                .collect();
            let read = read_moof(
                &bytes,
                fragment.at,
                &mut movie,
                &defaults,
                &mut ends,
                &mut budget,
            );
            match read {
                Ok(()) => {}
                // A file that stops inside its last fragment's index
                // ends before that fragment.
                Err(MediaError::Malformed(_)) if Some(fragment.at) == last => {
                    for (table, count) in movie.tracks.iter_mut().zip(counts) {
                        table.samples.truncate(count);
                    }
                    movie.warnings.push(
                        "the index of the last fragment is cut short (the file was cut short); the tracks end before it"
                            .to_string(),
                    );
                }
                Err(error) => return Err(error),
            }
        }
        let length = source.length();
        for index in 0..movie.tracks.len() {
            drop_past_end(&mut movie, index, length);
            let table = &mut movie.tracks[index];
            let total: u64 = table
                .samples
                .iter()
                .map(|sample| u64::from(sample.duration))
                .sum();
            table.track.duration = Some(total);
        }
        // A fragmented file's header states no length: the longest track's.
        let timescale = movie.timescale;
        let longest = movie.tracks.iter().map(|table| {
            let ticks = table.track.duration.unwrap_or(0) as i64;
            crate::media::rescale(ticks, table.track.timescale, timescale) as u64
        });
        movie.duration = longest.max().unwrap_or(0).max(movie.duration);
    }
    if movie.tracks.is_empty() {
        return Err(MediaError::malformed("the file has no tracks"));
    }
    Ok(movie)
}

/// The most top-level boxes walked before the `moov` of a fragmented
/// file: past `ftyp`, `styp`, `sidx`, `free` and the like.
const MAX_HEAD_BOXES: usize = 64;

/// A fragmented file's description, its fragments not read: what a
/// reader that takes the fragments one at a time, as it comes to them,
/// starts from (`read_head`).
#[derive(Debug, Clone)]
pub struct Fragments {
    /// The description, each track holding the samples `moov` itself
    /// indexes (none, as a rule).
    pub movie: Movie,
    /// The description with no samples: what each fragment is read
    /// against.
    bare: Movie,
    defaults: Vec<FragmentDefaults>,
    /// Where the boxes after `moov` start.
    pub after: u64,
}

/// Reads the description of a file indexed by movie fragments, walking
/// the top-level boxes only as far as its `moov`; `None` for a file
/// whose `moov` does not lie among its first boxes or that has no
/// fragments (`mvex`), which `read` reads whole.
pub fn read_head(source: &mut dyn Source) -> Result<Option<Fragments>, MediaError> {
    let mut top = Vec::new();
    let mut at = 0u64;
    loop {
        if top.len() >= MAX_HEAD_BOXES {
            return Ok(None);
        }
        let Some(found) = box_at(source, at)? else {
            return Ok(None);
        };
        at = found.end();
        let moov = &found.kind == b"moov";
        top.push(found);
        if moov {
            break;
        }
    }
    let (mut movie, defaults, _) = read_description(source, &top)?;
    if defaults.is_empty() || movie.tracks.is_empty() {
        return Ok(None);
    }
    movie.fragmented = true;
    let mut bare = movie.clone();
    for table in &mut bare.tracks {
        table.samples = Vec::new();
    }
    Ok(Some(Fragments {
        movie,
        bare,
        defaults,
        after: at,
    }))
}

impl Fragments {
    /// The samples of track `index` that the `moof` box whose payload
    /// is `moof` (the box starting at `at`) holds, and the decode time
    /// it states for the first.
    pub fn samples(
        &self,
        index: usize,
        moof: &[u8],
        at: u64,
    ) -> Result<(Option<i64>, Vec<Sample>), MediaError> {
        let mut movie = self.bare.clone();
        for table in &mut movie.tracks {
            table.start = i64::MIN;
        }
        let mut ends = vec![None; movie.tracks.len()];
        let mut budget = MAX_SAMPLES;
        read_moof(moof, at, &mut movie, &self.defaults, &mut ends, &mut budget)?;
        let Some(table) = movie.tracks.get_mut(index) else {
            return Ok((None, Vec::new()));
        };
        let time = (table.start != i64::MIN).then_some(table.start);
        Ok((time, std::mem::take(&mut table.samples)))
    }
}

/// The largest `mfra` read.
const MAX_RANDOM_ACCESS_BYTES: u64 = 16 << 20;

/// The fragments of track `track_id` a file's random access index
/// (`mfra` at its end, found by its `mfro`) lists: each one's decode
/// time and where its `moof` starts, in order of time. `None` when the
/// file has no such index or it names no fragment of the track.
pub fn random_access(
    source: &mut dyn Source,
    track_id: u32,
) -> Result<Option<Vec<(u64, u64)>>, MediaError> {
    let length = source.length();
    if length < 16 {
        return Ok(None);
    }
    let mut mfro = [0u8; 16];
    source.read_at(length - 16, &mut mfro)?;
    if &mfro[4..8] != b"mfro" {
        return Ok(None);
    }
    let size = u64::from(u32::from_be_bytes([mfro[12], mfro[13], mfro[14], mfro[15]]));
    if !(16..=MAX_RANDOM_ACCESS_BYTES).contains(&size) || size > length {
        return Ok(None);
    }
    let mut mfra = vec![0u8; size as usize];
    source.read_at(length - size, &mut mfra)?;
    let Ok(outer) = boxes(&mfra) else {
        return Ok(None);
    };
    let Some(outer) = outer.first().filter(|found| &found.kind == b"mfra") else {
        return Ok(None);
    };
    let Ok(inner) = boxes(outer.payload) else {
        return Ok(None);
    };
    for tfra in inner.iter().filter(|found| &found.kind == b"tfra") {
        let mut reader = Reader::new(tfra.payload);
        let (version, _) = reader.full_box()?;
        if reader.u32()? != track_id {
            continue;
        }
        let sizes = reader.u32()?;
        let count = reader.u32()? as usize;
        let numbers: usize = [(sizes >> 4) & 3, (sizes >> 2) & 3, sizes & 3]
            .iter()
            .map(|size| *size as usize + 1)
            .sum();
        let each = if version == 1 { 16 } else { 8 } + numbers;
        let count = count.min(reader.left() / each);
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (time, offset) = if version == 1 {
                (reader.u64()?, reader.u64()?)
            } else {
                (u64::from(reader.u32()?), u64::from(reader.u32()?))
            };
            reader.skip(numbers)?;
            entries.push((time, offset));
        }
        // In order of time; a fragment listed twice (for two of its
        // sync samples) once.
        crate::order::sort(&mut entries);
        entries.dedup_by_key(|(_, offset)| *offset);
        return Ok((!entries.is_empty()).then_some(entries));
    }
    Ok(None)
}

/// The first `moof` box that starts in `bytes` and lies whole in them
/// with a fragment of track `track_id` that states its decode time:
/// where the box starts, and the time. Bytes inside media data that
/// look like one are told from one by its `mfhd` and its fragment
/// header.
pub fn find_fragment(bytes: &[u8], track_id: u32) -> Option<(usize, u64)> {
    let mut from = 4;
    while let Some(found) = bytes
        .get(from..)
        .and_then(|rest| rest.windows(4).position(|window| window == b"moof"))
    {
        let kind_at = from + found;
        from = kind_at + 1;
        let at = kind_at - 4;
        let Some(size) = bytes
            .get(at..kind_at)
            .and_then(|field| field.try_into().ok())
            .map(|field: [u8; 4]| u32::from_be_bytes(field) as usize)
        else {
            continue;
        };
        let Some(payload) = bytes.get(kind_at + 4..at.saturating_add(size)) else {
            continue;
        };
        if size < 16 || payload.get(4..8) != Some(&b"mfhd"[..]) {
            continue;
        }
        let Ok(children) = boxes(payload) else {
            continue;
        };
        let time = children
            .iter()
            .filter(|child| &child.kind == b"traf")
            .find_map(|traf| fragment_time(traf.payload, track_id));
        if let Some(time) = time {
            return Some((at, time));
        }
    }
    None
}

/// The decode time a track fragment of track `track_id` states.
fn fragment_time(traf: &[u8], track_id: u32) -> Option<u64> {
    let children = boxes(traf).ok()?;
    let tfhd = children.iter().find(|child| &child.kind == b"tfhd")?;
    let mut reader = Reader::new(tfhd.payload);
    reader.full_box().ok()?;
    if reader.u32().ok()? != track_id {
        return None;
    }
    let tfdt = children.iter().find(|child| &child.kind == b"tfdt")?;
    let mut reader = Reader::new(tfdt.payload);
    let (version, _) = reader.full_box().ok()?;
    if version == 1 {
        reader.u64().ok()
    } else {
        reader.u32().ok().map(u64::from)
    }
}

/// The description in a file's `moov`, the defaults its fragments are
/// read with, and what is left of the budget of samples.
fn read_description(
    source: &mut dyn Source,
    top: &[TopBox],
) -> Result<(Movie, Vec<FragmentDefaults>, usize), MediaError> {
    let Some(first) = top.first() else {
        return Err(MediaError::malformed("the file is empty"));
    };
    let known_start = matches!(
        &first.kind,
        b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"pnot" | b"styp" | b"sidx"
    );
    if !known_start {
        return Err(MediaError::malformed(
            "not an MP4 or QuickTime file (it does not start with a box of either)",
        ));
    }
    let mut flavor = Flavor::QuickTime;
    let mut major_brand = *b"qt  ";
    if let Some(ftyp) = top.iter().find(|found| &found.kind == b"ftyp") {
        let mut brand = [0u8; 4];
        if ftyp.length >= 4 {
            source.read_at(ftyp.start, &mut brand)?;
            major_brand = brand;
        }
        if &brand != b"qt  " {
            flavor = Flavor::Iso;
        }
    }
    let Some(moov_box) = top.iter().find(|found| &found.kind == b"moov") else {
        return Err(MediaError::malformed(
            "the file has no index (no moov box): it is incomplete, or was never finished",
        ));
    };
    let moov = read_box(source, moov_box)?;
    let mut movie = Movie {
        flavor,
        major_brand,
        timescale: 1000,
        duration: 0,
        creation: 0,
        modification: 0,
        tracks: Vec::new(),
        udta: None,
        meta: None,
        fragmented: false,
        loose: Vec::new(),
        warnings: Vec::new(),
        index_first: top
            .iter()
            .find(|found| matches!(&found.kind, b"moov" | b"mdat"))
            .is_some_and(|found| &found.kind == b"moov"),
        made: Vec::new(),
    };
    for found in top {
        if matches!(&found.kind, b"uuid" | b"meta") && !movie.loose.contains(&found.kind) {
            movie.loose.push(found.kind);
        }
    }
    let mut budget = MAX_SAMPLES;
    let mut defaults: Vec<FragmentDefaults> = Vec::new();
    for child in boxes(&moov)? {
        match &child.kind {
            b"mvhd" => read_mvhd(child.payload, &mut movie)?,
            b"trak" => {
                if movie.tracks.len() >= 256 {
                    return Err(MediaError::malformed("the file has more than 256 tracks"));
                }
                let length = source.length();
                if let Some(table) = read_trak(child.payload, &mut movie, &mut budget, length)? {
                    movie.tracks.push(table);
                }
            }
            b"mvex" => {
                for extend in boxes(child.payload)? {
                    if &extend.kind == b"trex" {
                        let mut reader = Reader::new(extend.payload);
                        reader.full_box()?;
                        defaults.push(FragmentDefaults {
                            track: reader.u32()?,
                            _description: reader.u32()?,
                            duration: reader.u32()?,
                            size: reader.u32()?,
                            flags: reader.u32()?,
                        });
                    }
                }
            }
            b"udta" => movie.udta = Some(child.payload.to_vec()),
            b"meta" => movie.meta = Some(child.payload.to_vec()),
            _ => {}
        }
    }
    drop(moov);
    let chapters = super::remux::chapter_tracks(&movie.tracks);
    for table in &mut movie.tracks {
        table.track.chapters = table.track.kind == TrackKind::Subtitle
            && chapters.binary_search(&table.track.id).is_ok();
    }
    Ok((movie, defaults, budget))
}

fn read_times(reader: &mut Reader<'_>, version: u8) -> Result<(u64, u64), BoxError> {
    Ok(if version == 1 {
        (reader.u64()?, reader.u64()?)
    } else {
        (u64::from(reader.u32()?), u64::from(reader.u32()?))
    })
}

fn read_mvhd(payload: &[u8], movie: &mut Movie) -> Result<(), MediaError> {
    let mut reader = Reader::new(payload);
    let (version, _) = reader.full_box()?;
    (movie.creation, movie.modification) = read_times(&mut reader, version)?;
    movie.timescale = reader.u32()?;
    movie.duration = if version == 1 {
        reader.u64()?
    } else {
        u64::from(reader.u32()?)
    };
    if movie.timescale == 0 {
        return Err(MediaError::malformed("the movie's timescale is zero"));
    }
    Ok(())
}

fn read_matrix(reader: &mut Reader<'_>) -> Result<[i32; 9], BoxError> {
    let mut matrix = [0i32; 9];
    for value in &mut matrix {
        *value = reader.i32()?;
    }
    Ok(matrix)
}

/// The sample-table boxes of one track, as slices of the `moov` buffer.
#[derive(Default)]
struct Tables<'a> {
    stsd: Option<&'a [u8]>,
    stts: Option<&'a [u8]>,
    ctts: Option<&'a [u8]>,
    stss: Option<&'a [u8]>,
    stsc: Option<&'a [u8]>,
    stsz: Option<&'a [u8]>,
    stz2: Option<&'a [u8]>,
    stco: Option<&'a [u8]>,
    co64: Option<&'a [u8]>,
}

fn read_trak(
    payload: &[u8],
    movie: &mut Movie,
    budget: &mut usize,
    file_length: u64,
) -> Result<Option<TrackTable>, MediaError> {
    let children = boxes(payload)?;
    let child = |kind: &[u8; 4]| -> Option<&BoxRef<'_>> {
        children.iter().find(|found| &found.kind == kind)
    };
    let (Some(tkhd), Some(mdia)) = (child(b"tkhd"), child(b"mdia")) else {
        movie
            .warnings
            .push("a track without a header was skipped".to_string());
        return Ok(None);
    };
    let mut reader = Reader::new(tkhd.payload);
    let (version, flags) = reader.full_box()?;
    let (creation, modification) = read_times(&mut reader, version)?;
    let id = reader.u32()?;
    reader.skip(4)?;
    reader.skip(if version == 1 { 8 } else { 4 })?;
    reader.skip(8)?;
    let layer = reader.u16()?;
    let alternate_group = reader.u16()?;
    let volume = reader.u16()?;
    reader.skip(2)?;
    let matrix = read_matrix(&mut reader)?;
    let width = reader.u32()?;
    let height = reader.u32()?;
    if id == 0 {
        return Err(MediaError::malformed("a track numbered zero"));
    }
    if movie.tracks.iter().any(|table| table.track.id == id) {
        return Err(MediaError::malformed("two tracks with one number"));
    }

    let media = boxes(mdia.payload)?;
    let media_child = |kind: &[u8; 4]| media.iter().find(|found| &found.kind == kind);
    let (Some(mdhd), Some(hdlr), Some(minf)) = (
        media_child(b"mdhd"),
        media_child(b"hdlr"),
        media_child(b"minf"),
    ) else {
        return Err(MediaError::malformed("a track without a media header"));
    };
    let mut reader = Reader::new(mdhd.payload);
    let (version, _) = reader.full_box()?;
    read_times(&mut reader, version)?;
    let timescale = reader.u32()?;
    let duration = if version == 1 {
        reader.u64()?
    } else {
        u64::from(reader.u32()?)
    };
    let language_code = reader.u16()?;
    if timescale == 0 {
        return Err(MediaError::malformed("a track's timescale is zero"));
    }
    let mut reader = Reader::new(hdlr.payload);
    reader.full_box()?;
    reader.skip(4)?;
    let handler = reader.four()?;
    reader.skip(12)?;
    let handler_name = reader.rest().to_vec();

    let information = boxes(minf.payload)?;
    let mut media_header = Vec::new();
    let mut stbl = None;
    for found in &information {
        match &found.kind {
            b"stbl" => stbl = Some(found.payload),
            b"vmhd" | b"smhd" | b"gmhd" | b"nmhd" | b"sthd" | b"hmhd" => {
                let mut whole = super::boxes::BoxWriter::new();
                whole.leaf(&found.kind, found.payload);
                media_header = whole.finish();
            }
            b"dinf" => check_self_contained(found.payload)?,
            _ => {}
        }
    }
    let Some(stbl) = stbl else {
        return Err(MediaError::malformed("a track without a sample table"));
    };
    let mut tables = Tables::default();
    let mut extra = super::boxes::BoxWriter::new();
    for found in boxes(stbl)? {
        let slot = match &found.kind {
            b"stsd" => &mut tables.stsd,
            b"stts" => &mut tables.stts,
            b"ctts" => &mut tables.ctts,
            b"stss" => &mut tables.stss,
            b"stsc" => &mut tables.stsc,
            b"stsz" => &mut tables.stsz,
            b"stz2" => &mut tables.stz2,
            b"stco" => &mut tables.stco,
            b"co64" => &mut tables.co64,
            _ => {
                extra.leaf(&found.kind, found.payload);
                continue;
            }
        };
        *slot = Some(found.payload);
    }
    let kind = match &handler {
        b"vide" => TrackKind::Video,
        b"soun" => TrackKind::Audio,
        b"sbtl" | b"subt" | b"text" | b"clcp" => TrackKind::Subtitle,
        _ => TrackKind::Other,
    };
    let Some(stsd) = tables.stsd else {
        return Err(MediaError::malformed(
            "a track without a sample description",
        ));
    };
    let described = entry::read(stsd, kind)?;
    let mut track = Track::new(id, kind, described.codec, timescale);
    track.config = described.config;
    track.video = described.video;
    track.audio = described.audio;
    track.native = Some(Native::SampleEntry(described.entry));
    track.duration = Some(duration);
    track.language = language_text(language_code);
    if let Some(tag) = media_child(b"elng").and_then(|found| found.payload.get(4..)) {
        let tag = String::from_utf8_lossy(tag);
        if let Some(tag) = crate::media::language::tidy(tag.trim_end_matches('\0')) {
            track.language = tag;
        }
    }
    track.enabled = flags & 1 != 0;
    track.default = track.enabled;
    if let Some(video) = &mut track.video {
        match matrix_rotation(&matrix) {
            Some(rotation) => video.rotation = rotation,
            None => movie.warnings.push(format!(
                "track {id} is shown through a transformation that is not a quarter turn; it is kept as it is"
            )),
        }
    }
    let mut edit_rates = Vec::new();
    if let Some(edts) = child(b"edts")
        && let Some(elst) = find(edts.payload, b"elst")?
    {
        (track.edits, edit_rates) = read_elst(elst)?;
    }
    let mut table = TrackTable {
        track,
        samples: Vec::new(),
        start: 0,
        matrix,
        flags,
        layer,
        alternate_group,
        volume,
        width,
        height,
        handler,
        handler_name,
        creation,
        modification,
        media_header,
        udta: child(b"udta").map(|found| found.payload.to_vec()),
        tref: child(b"tref").map(|found| found.payload.to_vec()),
        constant_size: 0,
        extra: extra.finish(),
        edit_rates,
        made: false,
    };
    if kind == TrackKind::Subtitle {
        table.track.forced = super::text::is_forced(&table.track)
            || table
                .udta
                .as_deref()
                .is_some_and(super::text::has_forced_role);
        let name = super::index::track_name(&table);
        // What a muxer calls a handler is no name.
        if !name.ends_with("Handler") {
            table.track.name = name;
        }
    }
    read_samples(&tables, &mut table, described.frame_bytes, budget)?;
    if table.track.frame.is_none()
        && let Some(sdtp) = find(&table.extra, b"sdtp")?
    {
        let bytes = sdtp.get(4..).unwrap_or_default();
        for (sample, byte) in table.samples.iter_mut().zip(bytes) {
            sample.dependency = *byte;
        }
    }
    movie.tracks.push(table);
    let index = movie.tracks.len() - 1;
    drop_past_end(movie, index, file_length);
    Ok(movie.tracks.pop())
}

/// Cuts a track at its first sample that lies past the file's end (a
/// file that was cut short still plays to there), and says so.
fn drop_past_end(movie: &mut Movie, index: usize, file_length: u64) {
    let table = &mut movie.tracks[index];
    let inside = |sample: &Sample| {
        sample
            .offset
            .checked_add(u64::from(sample.size))
            .is_some_and(|end| end <= file_length)
    };
    let Some(first_outside) = table.samples.iter().position(|sample| !inside(sample)) else {
        return;
    };
    let dropped = table.samples.len() - first_outside;
    table.samples.truncate(first_outside);
    movie.warnings.push(format!(
        "track {}: {dropped} samples lie past the end of the file (it was cut short); the track ends before them",
        table.track.id
    ));
}

/// Refuses a track whose samples are in another file (a QuickTime
/// reference movie).
fn check_self_contained(dinf: &[u8]) -> Result<(), MediaError> {
    let Some(dref) = find(dinf, b"dref")? else {
        return Ok(());
    };
    let mut reader = Reader::new(dref);
    reader.full_box()?;
    reader.skip(4)?;
    for reference in boxes(reader.rest())? {
        let mut reader = Reader::new(reference.payload);
        let (_, flags) = reader.full_box()?;
        let named = matches!(&reference.kind, b"url " | b"urn " | b"alis");
        if named && flags & 1 == 0 && reader.left() > 0 && &reference.kind != b"alis" {
            return Err(MediaError::unsupported(
                "the file's media is in another file (a reference movie)",
            ));
        }
    }
    Ok(())
}

/// A language code packed three letters of five bits (ISO), or a
/// QuickTime language number, as text.
fn language_text(code: u16) -> String {
    let letters = [(code >> 10) & 31, (code >> 5) & 31, code & 31];
    if code >= 0x400 && letters.iter().all(|letter| (1..=26).contains(letter)) {
        return letters
            .iter()
            .map(|letter| (0x60 + *letter as u8) as char)
            .collect();
    }
    match code {
        0 => "eng",
        1 => "fra",
        2 => "deu",
        3 => "ita",
        4 => "nld",
        6 => "spa",
        11 => "jpn",
        _ => "und",
    }
    .to_string()
}

/// A language as `mdhd` packs it; `und` for what does not fit.
pub fn language_code(text: &str) -> u16 {
    let bytes = text.as_bytes();
    let fits = bytes.len() == 3 && bytes.iter().all(u8::is_ascii_lowercase);
    let letters = if fits { bytes } else { b"und" };
    letters
        .iter()
        .fold(0u16, |code, letter| code << 5 | u16::from(letter - 0x60))
}

fn read_elst(payload: &[u8]) -> Result<(Vec<Edit>, Vec<i32>), MediaError> {
    let mut reader = Reader::new(payload);
    let (version, _) = reader.full_box()?;
    let count = reader.u32()?;
    let mut edits = Vec::new();
    let mut rates = Vec::new();
    for _ in 0..count {
        if reader.left() == 0 {
            break;
        }
        let (duration, media_time) = if version == 1 {
            (reader.u64()?, reader.u64()? as i64)
        } else {
            (u64::from(reader.u32()?), i64::from(reader.i32()?))
        };
        let rate = reader.i32()?;
        if edits.len() >= 4096 {
            return Err(MediaError::malformed(
                "an edit list of more than 4096 entries",
            ));
        }
        edits.push(Edit {
            duration,
            media_time: (media_time >= 0).then_some(media_time),
        });
        rates.push(rate);
    }
    Ok((edits, rates))
}

/// A table of a full box: its version, its entry count, and the entries.
fn table<'a>(payload: Option<&'a [u8]>) -> Result<(u8, u32, Reader<'a>), MediaError> {
    let Some(payload) = payload else {
        return Ok((0, 0, Reader::new(&[])));
    };
    let mut reader = Reader::new(payload);
    let (version, _) = reader.full_box()?;
    let count = reader.u32()?;
    Ok((version, count, reader))
}

fn spend(budget: &mut usize, count: usize) -> Result<(), MediaError> {
    *budget = budget
        .checked_sub(count)
        .ok_or_else(|| MediaError::malformed("the file declares more samples than can be held"))?;
    Ok(())
}

fn read_samples(
    tables: &Tables<'_>,
    table_out: &mut TrackTable,
    frame_bytes: Option<(u32, u32)>,
    budget: &mut usize,
) -> Result<(), MediaError> {
    // Chunk offsets.
    let wide = tables.co64.is_some();
    let (_, chunk_count, mut chunk_reader) = table(tables.co64.or(tables.stco))?;
    let offset_bytes = if wide { 8 } else { 4 };
    let chunk_count = (chunk_count as usize).min(chunk_reader.left() / offset_bytes);
    // Samples in each chunk.
    let (_, run_count, mut run_reader) = table(tables.stsc)?;
    let run_count = (run_count as usize).min(run_reader.left() / 12);
    let mut runs = Vec::with_capacity(run_count);
    for _ in 0..run_count {
        let first_chunk = run_reader.u32()?;
        let samples = run_reader.u32()?;
        let description = run_reader.u32()?;
        if description > 1 {
            return Err(MediaError::unsupported(
                "a track whose samples change description part way is not supported",
            ));
        }
        runs.push((first_chunk, samples));
    }
    // Sizes.
    let (uniform, sample_count, mut size_reader, field_bits) = match (tables.stsz, tables.stz2) {
        (Some(stsz), _) => {
            let mut reader = Reader::new(stsz);
            reader.full_box()?;
            let uniform = reader.u32()?;
            let count = reader.u32()?;
            (uniform, count, reader, 32)
        }
        (None, Some(stz2)) => {
            let mut reader = Reader::new(stz2);
            reader.full_box()?;
            reader.skip(3)?;
            let bits = reader.u8()?;
            if !matches!(bits, 4 | 8 | 16) {
                return Err(MediaError::malformed(
                    "a compact sample size of an odd width",
                ));
            }
            let count = reader.u32()?;
            (0, count, reader, u32::from(bits))
        }
        (None, None) => (0, 0, Reader::new(&[]), 32),
    };
    let (_, time_runs, mut time_reader) = table(tables.stts)?;
    let time_runs = (time_runs as usize).min(time_reader.left() / 8);

    // An uncompressed track: every frame one size and one length, and
    // millions of them. Its chunks are its packets.
    let constant = uniform != 0
        && time_runs <= 1
        && tables.ctts.is_none()
        && tables.stss.is_none()
        && table_out.track.kind == TrackKind::Audio
        && (matches!(table_out.track.codec, Codec::Pcm { .. }) || frame_bytes.is_some());
    if constant {
        let delta = if time_runs == 1 {
            time_reader.skip(4)?;
            time_reader.u32()?
        } else {
            1
        };
        let (numerator, denominator) = frame_bytes.unwrap_or((uniform, 1));
        let denominator = denominator.max(1);
        table_out.constant_size = uniform;
        table_out.track.frame = Some(ConstantFrame {
            bytes: numerator / denominator,
            ticks: delta,
        });
        let mut run = 0usize;
        let mut left = u64::from(sample_count);
        for chunk in 0..chunk_count {
            while run + 1 < runs.len() && runs[run + 1].0 as usize <= chunk + 1 {
                run += 1;
            }
            let frames = runs
                .get(run)
                .map_or(0, |found| u64::from(found.1))
                .min(left);
            left -= frames;
            let mut offset = if wide {
                chunk_reader.u64()?
            } else {
                u64::from(chunk_reader.u32()?)
            };
            // Whole packets of the codec at a time, cut to a megabyte.
            let unit_frames = u64::from(denominator);
            let unit_bytes = u64::from(numerator).max(1);
            let piece_units = (CONSTANT_PIECE_BYTES / unit_bytes).max(1);
            let mut units = frames / unit_frames;
            while units > 0 {
                let take = units.min(piece_units);
                let size = take.checked_mul(unit_bytes);
                let ticks = take
                    .checked_mul(unit_frames)
                    .and_then(|frames| frames.checked_mul(u64::from(delta)));
                let size = size.and_then(|size| u32::try_from(size).ok());
                let ticks = ticks.and_then(|ticks| u32::try_from(ticks).ok());
                let (Some(size), Some(duration)) = (size, ticks) else {
                    return Err(MediaError::malformed("an audio chunk too long to describe"));
                };
                spend(budget, 1)?;
                table_out.samples.push(Sample {
                    offset,
                    size,
                    duration,
                    composition: 0,
                    sync: true,
                    dependency: 0,
                });
                offset = offset.saturating_add(u64::from(size));
                units -= take;
            }
        }
        return Ok(());
    }

    let entry_bytes = (field_bits as usize).div_ceil(8).max(1);
    let backed = if uniform != 0 {
        sample_count as usize
    } else if field_bits == 4 {
        (sample_count as usize).min(size_reader.left() * 2)
    } else {
        (sample_count as usize).min(size_reader.left() / entry_bytes)
    };
    spend(budget, backed)?;
    let mut samples: Vec<Sample> = Vec::new();
    samples
        .try_reserve_exact(backed)
        .map_err(|_| MediaError::malformed("the file declares more samples than can be held"))?;
    let mut half: Option<u8> = None;
    let mut run = 0usize;
    'chunks: for chunk in 0..chunk_count {
        while run + 1 < runs.len() && runs[run + 1].0 as usize <= chunk + 1 {
            run += 1;
        }
        let in_chunk = runs.get(run).map_or(0, |found| found.1);
        let mut offset = if wide {
            chunk_reader.u64()?
        } else {
            u64::from(chunk_reader.u32()?)
        };
        for _ in 0..in_chunk {
            if samples.len() >= backed {
                break 'chunks;
            }
            let size = if uniform != 0 {
                uniform
            } else {
                match field_bits {
                    4 => match half.take() {
                        Some(low) => u32::from(low),
                        None => {
                            let byte = size_reader.u8()?;
                            half = Some(byte & 15);
                            u32::from(byte >> 4)
                        }
                    },
                    8 => u32::from(size_reader.u8()?),
                    16 => u32::from(size_reader.u16()?),
                    _ => size_reader.u32()?,
                }
            };
            samples.push(Sample {
                offset,
                size,
                duration: 0,
                composition: 0,
                sync: tables.stss.is_none(),
                dependency: 0,
            });
            offset = offset.saturating_add(u64::from(size));
        }
    }
    if samples.len() < backed {
        // Sizes without a chunk to lie in: the track ends with its chunks.
        samples.shrink_to_fit();
    }
    // Durations.
    let mut at = 0usize;
    for _ in 0..time_runs {
        let count = time_reader.u32()? as usize;
        let delta = time_reader.u32()?;
        let end = at.saturating_add(count).min(samples.len());
        for sample in &mut samples[at..end] {
            sample.duration = delta;
        }
        at = end;
    }
    // Composition offsets.
    let (_, offset_runs, mut offset_reader) = table(tables.ctts)?;
    let offset_runs = (offset_runs as usize).min(offset_reader.left() / 8);
    let mut at = 0usize;
    for _ in 0..offset_runs {
        let count = offset_reader.u32()? as usize;
        let composition = offset_reader.i32()?;
        let end = at.saturating_add(count).min(samples.len());
        for sample in &mut samples[at..end] {
            sample.composition = composition;
        }
        at = end;
    }
    // Sync samples.
    if tables.stss.is_some() {
        let (_, sync_count, mut sync_reader) = table(tables.stss)?;
        let sync_count = (sync_count as usize).min(sync_reader.left() / 4);
        for _ in 0..sync_count {
            let number = sync_reader.u32()? as usize;
            if let Some(sample) = number.checked_sub(1).and_then(|at| samples.get_mut(at)) {
                sample.sync = true;
            }
        }
    }
    table_out.samples = samples;
    Ok(())
}

#[derive(Debug, Clone)]
struct FragmentDefaults {
    track: u32,
    _description: u32,
    duration: u32,
    size: u32,
    flags: u32,
}

/// Bit 16 of a sample's flags: it is not a sync sample.
const NOT_SYNC: u32 = 0x0001_0000;

fn read_moof(
    moof: &[u8],
    moof_start: u64,
    movie: &mut Movie,
    defaults: &[FragmentDefaults],
    ends: &mut [Option<i64>],
    budget: &mut usize,
) -> Result<(), MediaError> {
    // Where the last track fragment's data ended: the base of the next.
    let mut previous_end = moof_start;
    let mut first = true;
    for traf in boxes(moof)? {
        if &traf.kind != b"traf" {
            continue;
        }
        let children = boxes(traf.payload)?;
        let Some(tfhd) = children.iter().find(|found| &found.kind == b"tfhd") else {
            return Err(MediaError::malformed("a track fragment without a header"));
        };
        let mut reader = Reader::new(tfhd.payload);
        let (_, flags) = reader.full_box()?;
        let track_id = reader.u32()?;
        let Some(index) = movie
            .tracks
            .iter()
            .position(|table| table.track.id == track_id)
        else {
            continue;
        };
        let default = defaults.iter().find(|found| found.track == track_id);
        let explicit_base = if flags & 0x01 != 0 {
            Some(reader.u64()?)
        } else {
            None
        };
        if flags & 0x02 != 0 {
            reader.skip(4)?;
        }
        let mut default_duration = default.map_or(0, |found| found.duration);
        let mut default_size = default.map_or(0, |found| found.size);
        let mut default_flags = default.map_or(0, |found| found.flags);
        if flags & 0x08 != 0 {
            default_duration = reader.u32()?;
        }
        if flags & 0x10 != 0 {
            default_size = reader.u32()?;
        }
        if flags & 0x20 != 0 {
            default_flags = reader.u32()?;
        }
        let base = match explicit_base {
            Some(base) => base,
            None if flags & 0x02_0000 != 0 || first => moof_start,
            None => previous_end,
        };
        first = false;
        let table = &mut movie.tracks[index];
        if table.track.frame.is_some() {
            return Err(MediaError::unsupported(
                "uncompressed audio in a fragmented file is not supported",
            ));
        }
        // The fragment's decode time: a gap since the last sample
        // lengthens that sample, so every later one keeps its time.
        if let Some(tfdt) = children.iter().find(|found| &found.kind == b"tfdt") {
            let mut reader = Reader::new(tfdt.payload);
            let (version, _) = reader.full_box()?;
            let time = if version == 1 {
                reader.u64()?
            } else {
                u64::from(reader.u32()?)
            };
            // Far past any real time, and far enough from the end of
            // the range that every sample's time after it still fits.
            let time = time.min(MAX_TIME as u64) as i64;
            match ends[index] {
                None => {
                    table.start = time.max(0);
                    ends[index] = Some(time.max(0));
                }
                Some(end) if time > end => {
                    if let Some(last) = table.samples.last_mut() {
                        let stretched = u64::from(last.duration) + (time - end) as u64;
                        last.duration = u32::try_from(stretched).unwrap_or(u32::MAX);
                    }
                    ends[index] = Some(time);
                }
                Some(_) => {}
            }
        }
        let mut end = ends[index].unwrap_or(0);
        let mut data_at = base;
        for trun in children.iter().filter(|found| &found.kind == b"trun") {
            let mut reader = Reader::new(trun.payload);
            let (_, flags) = reader.full_box()?;
            let count = reader.u32()? as usize;
            if flags & 0x01 != 0 {
                let relative = i64::from(reader.i32()?);
                data_at = base.checked_add_signed(relative).ok_or_else(|| {
                    MediaError::malformed("a fragment's data lies before the file's start")
                })?;
            }
            let first_flags = if flags & 0x04 != 0 {
                Some(reader.u32()?)
            } else {
                None
            };
            let fields = [0x100, 0x200, 0x400, 0x800];
            let each = fields.iter().filter(|field| flags & **field != 0).count() * 4;
            // Samples with fields of their own are as many as the box
            // holds; with none, as many as it says.
            let backed = reader.left().checked_div(each);
            let count = backed.map_or(count, |backed| count.min(backed));
            spend(budget, count)?;
            table.samples.try_reserve(count).map_err(|_| {
                MediaError::malformed("the file declares more samples than can be held")
            })?;
            for number in 0..count {
                let duration = if flags & 0x100 != 0 {
                    reader.u32()?
                } else {
                    default_duration
                };
                let size = if flags & 0x200 != 0 {
                    reader.u32()?
                } else {
                    default_size
                };
                let sample_flags = if flags & 0x400 != 0 {
                    reader.u32()?
                } else {
                    default_flags
                };
                let sample_flags = match (number, first_flags) {
                    (0, Some(first_flags)) => first_flags,
                    _ => sample_flags,
                };
                let composition = if flags & 0x800 != 0 { reader.i32()? } else { 0 };
                table.samples.push(Sample {
                    offset: data_at,
                    size,
                    duration,
                    composition,
                    sync: sample_flags & NOT_SYNC == 0,
                    dependency: (sample_flags >> 20) as u8,
                });
                data_at = data_at.saturating_add(u64::from(size));
                end += i64::from(duration);
            }
        }
        ends[index] = Some(end);
        previous_end = data_at;
    }
    Ok(())
}

/// A movie's packets by time across its tracks.
pub struct Mp4Demuxer {
    movie: Movie,
    media: Media,
    /// The next sample of each track and its decode time.
    cursors: Vec<(usize, i64)>,
    /// How long each track waits before its media plays, in its ticks:
    /// the gap its edit list starts with.
    waits: Vec<i64>,
}

impl Mp4Demuxer {
    pub fn open(source: &mut dyn Source) -> Result<Mp4Demuxer, MediaError> {
        Ok(Mp4Demuxer::new(read(source)?))
    }

    pub fn new(movie: Movie) -> Mp4Demuxer {
        let media = movie.media();
        let cursors = movie.tracks.iter().map(|table| (0, table.start)).collect();
        let wait = |table: &TrackTable| {
            let edits = table.track.edits.iter();
            let gap = edits
                .take_while(|edit| edit.media_time.is_none())
                .fold(0u64, |gap, edit| gap.saturating_add(edit.duration));
            let gap = i64::try_from(gap).unwrap_or(i64::MAX);
            crate::media::rescale(gap, movie.timescale, table.track.timescale)
        };
        let waits = movie.tracks.iter().map(wait).collect();
        Mp4Demuxer {
            movie,
            media,
            cursors,
            waits,
        }
    }

    pub fn movie(&self) -> &Movie {
        &self.movie
    }

    /// The next sample of each track that has one: the track, where
    /// the sample lies and its bytes. What a reader of the file in
    /// slices keeps in hand, since the tracks' samples need not be
    /// stored together.
    pub fn next_samples(&self) -> Vec<(usize, u64, u64)> {
        self.movie
            .tracks
            .iter()
            .zip(&self.cursors)
            .enumerate()
            .filter_map(|(track, (table, (at, _)))| {
                let sample = table.samples.get(*at)?;
                Some((track, sample.offset, u64::from(sample.size)))
            })
            .collect()
    }
}

impl Mp4Demuxer {
    /// Where the run of samples from `offset` ends: the samples of the
    /// tracks `kept` says yes of, each track's from the one at
    /// `offset` or its next, that lie one after another in the file
    /// from there, across gaps of no more than `gap` bytes (what other
    /// tracks' samples fill) and to no more than `most` bytes past
    /// `offset`. What a copy that leaves tracks out reads at once, and
    /// no more.
    pub fn run_end(&self, offset: u64, kept: &dyn Fn(usize) -> bool, gap: u64, most: u64) -> u64 {
        let limit = offset.saturating_add(most);
        // Each kept track's next sample not yet in the run.
        let mut next: Vec<usize> = Vec::with_capacity(self.movie.tracks.len());
        let mut end = offset;
        for (track, (table, (at, _))) in self.movie.tracks.iter().zip(&self.cursors).enumerate() {
            let mut index = *at;
            if !kept(track) {
                next.push(usize::MAX);
                continue;
            }
            // The sample taken last may be the one that waits.
            if let Some(sample) = index
                .checked_sub(1)
                .and_then(|last| table.samples.get(last))
                && sample.offset == offset
            {
                end = end.max(offset.saturating_add(u64::from(sample.size)));
                index = index.max(1);
            }
            next.push(index);
        }
        loop {
            let mut grew = false;
            for (track, table) in self.movie.tracks.iter().enumerate() {
                let Some(index) = next.get_mut(track) else {
                    continue;
                };
                while let Some(sample) = table.samples.get(*index) {
                    let within = sample.offset >= offset
                        && sample.offset <= end.saturating_add(gap)
                        && sample.offset.saturating_add(u64::from(sample.size)) <= limit;
                    if !within {
                        break;
                    }
                    end = end.max(sample.offset.saturating_add(u64::from(sample.size)));
                    *index += 1;
                    grew = true;
                }
            }
            if !grew || end >= limit {
                break;
            }
        }
        end
    }
}

impl Demuxer for Mp4Demuxer {
    fn media(&self) -> &Media {
        &self.media
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, MediaError> {
        // In order of their times on the movie's clock: a track that waits
        // does not run ahead of the others.
        let mut best: Option<(usize, &Sample, i64)> = None;
        for (index, table) in self.movie.tracks.iter().enumerate() {
            let (at, dts) = self.cursors[index];
            let Some(sample) = table.samples.get(at) else {
                continue;
            };
            let time = dts.saturating_add(self.waits[index]);
            let sooner = match best {
                None => true,
                Some((other, other_sample, other_time)) => {
                    let other_scale = self.movie.tracks[other].track.timescale;
                    let order =
                        crate::media::earlier(time, table.track.timescale, other_time, other_scale);
                    order.is_lt() || (order.is_eq() && sample.offset < other_sample.offset)
                }
            };
            if sooner {
                best = Some((index, sample, time));
            }
        }
        let Some((index, sample, _)) = best else {
            return Ok(None);
        };
        let dts = self.cursors[index].1;
        let packet = Packet {
            track: index,
            dts,
            pts: dts + i64::from(sample.composition),
            duration: sample.duration,
            keyframe: sample.sync,
            data: if self.movie.tracks[index].made {
                let start = sample.offset as usize;
                let bytes = self.movie.made.get(start..start + sample.size as usize);
                Data::Bytes(bytes.unwrap_or_default().to_vec())
            } else {
                Data::Range {
                    offset: sample.offset,
                    length: u64::from(sample.size),
                }
            },
        };
        self.cursors[index] = (self.cursors[index].0 + 1, dts + i64::from(sample.duration));
        Ok(Some(packet))
    }
}

/// What a sample entry says, in the shared model.
pub struct Described {
    pub codec: Codec,
    pub config: Vec<u8>,
    pub video: Option<Video>,
    pub audio: Option<Audio>,
    /// The entry, whole.
    pub entry: Vec<u8>,
    /// For audio whose frames are all one size: the bytes of a packet
    /// and the frames it holds.
    pub frame_bytes: Option<(u32, u32)>,
}
