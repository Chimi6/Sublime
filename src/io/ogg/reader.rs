//! Reads Ogg: pages into packets, packets into the media hub. Several
//! logical streams may share the file page by page (multiplexed), and a
//! file may be several files end to end (chained); a chain whose links
//! have the same settings reads as one stream.

use super::codecs::{self, Announced, VorbisModes};
use super::page::{self, PageHeader};
use crate::audio::Source;
use crate::io::flac::meta::{
    BLOCK_PICTURE, BLOCK_VORBIS_COMMENT, StreamInfo, read_comments, read_picture,
};
use crate::limits::{OGG_PACKET, OGG_STREAMS};
use crate::media::stream::buffer::{Buffered, Held};
use crate::media::stream::{
    Audio, Codec, Header, Kind, MediaError, MediaSink, Metadata, Notes, Packet, Pages, Steps, Tag,
    TagKey, Track, Video, rescale, xiph,
};

/// The most bytes passed over looking for a page after damage.
const RESYNC_BYTES: u64 = 16 << 20;

/// The field a cover picture travels in (a FLAC picture block in
/// base64), in Vorbis comments.
pub(crate) const PICTURE_FIELD: &str = "METADATA_BLOCK_PICTURE";

/// A stream's position after a jump, until a page states one: so far
/// from any real one that a packet timed by it is known not to be
/// placed.
const UNPLACED: i64 = i64::MIN / 4;

/// How a stream's packets are timed.
enum Timing {
    Opus,
    Vorbis(VorbisModes),
    Flac,
    /// Ticks a frame.
    Theora(u64),
}

struct Stream {
    serial: u32,
    announced: Announced,
    /// The track's index in the header, once the stream is described.
    output: Option<usize>,
    /// The packet being gathered from segments.
    packet: Vec<u8>,
    /// A packet was lost with a damaged page: what continues it is
    /// dropped.
    broken: bool,
    headers: Vec<Vec<u8>>,
    /// The header packets the codec has; FLAC's are counted, or end at
    /// the first frame.
    headers_wanted: usize,
    described: bool,
    timing: Option<Timing>,
    /// Samples (or frames) before the next packet, as granule positions
    /// count them.
    position: i64,
    /// Samples to subtract from positions to get presentation times.
    pre_skip: i64,
    /// Added to this link's times: where the link before it ended.
    offset: i64,
    synced: bool,
    ended: bool,
    next_sequence: Option<u32>,
}

/// A packet completed on the page being read: where its bytes are and
/// what it decodes to.
struct Completed {
    /// In the stream's `packet` buffer (it began on an earlier page) or
    /// in the page.
    carried: bool,
    start: usize,
    length: usize,
    samples: u32,
}

/// Reads an Ogg file from `source` into `sink`.
pub fn read_ogg(source: &mut Source<'_>, sink: &mut dyn MediaSink) -> Result<Notes, MediaError> {
    let mut reader = OggReader::new(source);
    crate::media::stream::run(&mut reader, sink)
}

/// An Ogg file being read, a page a step.
pub struct OggReader<'s, 'a> {
    input: Buffered<'s, 'a>,
    notes: Notes,
    streams: Vec<Stream>,
    header: Header,
    started: bool,
    /// A later link has begun.
    chained: bool,
    /// A later link could not be joined to the first: reading is over.
    stopped: bool,
    page: Vec<u8>,
    completed: Vec<Completed>,
}

impl<'s, 'a> OggReader<'s, 'a> {
    pub fn new(source: &'s mut Source<'a>) -> OggReader<'s, 'a> {
        OggReader::over(Held::Lent(source))
    }

    /// A reader that keeps its source: one stepped as slices of the
    /// file arrive (`media::stream::slices`). A page is looked at
    /// whole before any of it is passed, so a step stopped for want of
    /// bytes is taken again as it is.
    pub fn owning(source: Source<'a>) -> OggReader<'s, 'a> {
        OggReader::over(Held::Owned(Box::new(source)))
    }

    fn over(source: Held<'s, 'a>) -> OggReader<'s, 'a> {
        OggReader {
            input: Buffered::over(source),
            notes: Notes::default(),
            streams: Vec::new(),
            header: Header::default(),
            started: false,
            chained: false,
            stopped: false,
            page: Vec::new(),
            completed: Vec::new(),
        }
    }
}

impl Steps for OggReader<'_, '_> {
    /// One page, and the packets it completes.
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError> {
        if self.stopped {
            return Ok(false);
        }
        let Some(header) = self.next_page()? else {
            return Ok(false);
        };
        self.take_page(&header, sink)?;
        Ok(true)
    }

    fn end(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        if !self.started {
            self.begin(sink)?;
        }
        sink.finish()?;
        Ok(())
    }

    fn take_notes(&mut self) -> Notes {
        std::mem::take(&mut self.notes)
    }

    fn pages(&self, track: usize) -> Option<Pages> {
        if !self.started || self.chained || self.stopped {
            return None;
        }
        let stream = self
            .streams
            .iter()
            .find(|stream| stream.output == Some(track) && !stream.ended)?;
        Some(Pages {
            serial: stream.serial,
            serials: self.streams.iter().map(|stream| stream.serial).collect(),
            next: self.input.position(),
            sequence: stream.next_sequence?,
        })
    }

    /// Goes on from the page at `offset` as after a lost page: what a
    /// packet begun before it leaves there is dropped, and its position
    /// says where its packets lie. Only within the first link.
    fn jump(&mut self, offset: u64) -> Result<bool, MediaError> {
        if !self.started || self.chained || self.stopped || !self.input.can_seek() {
            return Ok(false);
        }
        self.input.seek_to(offset)?;
        for stream in &mut self.streams {
            stream.packet.clear();
            stream.broken = false;
            stream.synced = false;
            stream.ended = false;
            stream.next_sequence = None;
            stream.position = UNPLACED;
            if let Some(Timing::Vorbis(modes)) = &mut stream.timing {
                modes.restart();
            }
        }
        Ok(true)
    }
}

impl OggReader<'_, '_> {
    /// Reads the next page whose checksum holds into `self.page`.
    fn next_page(&mut self) -> Result<Option<PageHeader>, MediaError> {
        let mut passed = 0u64;
        let mut warned = false;
        loop {
            let head = self.input.peek(page::MAX_PAGE_BYTES)?;
            if head.is_empty() {
                return Ok(None);
            }
            let whole = page::parse_header(head).and_then(|header| {
                let table = head.get(page::HEADER_BYTES..page::HEADER_BYTES + header.segments)?;
                let body: usize = table.iter().map(|size| usize::from(*size)).sum();
                let length = page::HEADER_BYTES + header.segments + body;
                let bytes = head.get(..length)?;
                (page::page_crc(bytes) == header.checksum).then_some((header, length))
            });
            if let Some((header, length)) = whole {
                self.page.clear();
                self.page.extend_from_slice(&head[..length]);
                self.input.consume(length);
                return Ok(Some(header));
            }
            if head.len() < page::HEADER_BYTES {
                // Too few bytes for a page: the end, or its debris.
                let rest = head.len();
                self.input.consume(rest);
                return Ok(None);
            }
            if !warned {
                warned = true;
                if self.streams.is_empty() {
                    return Err(MediaError::malformed(
                        "not an Ogg file: it does not start with a page",
                    ));
                }
                self.notes
                    .warn("the file is damaged: bytes are passed over up to the next page");
            }
            // Find the next capture pattern past this byte.
            let next = head[1..]
                .windows(4)
                .position(|bytes| bytes == page::CAPTURE)
                .map(|offset| offset + 1)
                .unwrap_or(head.len().saturating_sub(3).max(1));
            self.input.consume(next);
            passed += next as u64;
            if passed > RESYNC_BYTES {
                return Err(MediaError::malformed(
                    "the file is damaged: no page follows the damage",
                ));
            }
        }
    }

    fn take_page(
        &mut self,
        header: &PageHeader,
        sink: &mut dyn MediaSink,
    ) -> Result<(), MediaError> {
        let beginning = header.flags & page::BEGINNING != 0;
        let mut index = self
            .streams
            .iter()
            .rposition(|stream| stream.serial == header.serial && !stream.ended);
        if beginning && index.is_none() {
            if self.streams.len() >= OGG_STREAMS {
                return Err(MediaError::malformed(
                    "the file holds too many logical streams",
                ));
            }
            // A stream beginning once packets have gone out starts
            // another link of a chain.
            // The streams of the link before are over, whether or not
            // their last pages said so.
            if self.started {
                self.chained = true;
                for stream in &mut self.streams {
                    if stream.described {
                        stream.ended = true;
                    }
                }
            }
            self.streams.push(Stream {
                serial: header.serial,
                announced: Announced::Unknown,
                output: None,
                packet: Vec::new(),
                broken: false,
                headers: Vec::new(),
                headers_wanted: 1,
                described: false,
                timing: None,
                position: 0,
                pre_skip: 0,
                offset: 0,
                synced: false,
                ended: false,
                next_sequence: None,
            });
            index = Some(self.streams.len() - 1);
        }
        let Some(index) = index else {
            // A page of a stream that never began: damage, or the tail
            // of a stream cut from a longer file.
            self.notes
                .warn("pages of a stream that never begins are passed over");
            return Ok(());
        };
        let page = std::mem::take(&mut self.page);
        let mut completed = std::mem::take(&mut self.completed);
        completed.clear();
        let result = self.page_packets(index, header, &page, &mut completed, sink);
        self.page = page;
        self.completed = completed;
        result
    }

    /// Splits a page into packets and hands on those that end on it.
    fn page_packets(
        &mut self,
        index: usize,
        header: &PageHeader,
        page: &[u8],
        completed: &mut Vec<Completed>,
        sink: &mut dyn MediaSink,
    ) -> Result<(), MediaError> {
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        let table_end = page::HEADER_BYTES + header.segments;
        let Some(table) = page.get(page::HEADER_BYTES..table_end) else {
            return Ok(());
        };
        // A page lost: the packet it continued is lost too.
        let lost = stream
            .next_sequence
            .is_some_and(|expected| expected != header.sequence);
        stream.next_sequence = Some(header.sequence.wrapping_add(1));
        let continued = header.flags & page::CONTINUED != 0;
        if lost {
            self.notes
                .warn("pages are missing: the packets they held are dropped");
            stream.packet.clear();
            stream.broken = continued;
            stream.synced = false;
        } else if !continued && !stream.packet.is_empty() {
            stream.packet.clear();
        } else if continued && stream.packet.is_empty() && !stream.broken {
            stream.broken = true;
        }
        let mut at = table_end;
        let mut segment_start = at;
        let mut carrying = !stream.packet.is_empty();
        for size in table {
            at += usize::from(*size);
            if *size == 255 {
                continue;
            }
            let Some(piece) = page.get(segment_start..at) else {
                break;
            };
            if stream.broken {
                // The end of a packet whose start was lost.
                stream.broken = false;
            } else if carrying {
                stream.packet.extend_from_slice(piece);
                completed.push(Completed {
                    carried: true,
                    start: 0,
                    length: stream.packet.len(),
                    samples: 0,
                });
            } else {
                completed.push(Completed {
                    carried: false,
                    start: segment_start,
                    length: piece.len(),
                    samples: 0,
                });
            }
            carrying = false;
            segment_start = at;
        }
        // What is left continues on the next page.
        let rest = page.get(segment_start..at).unwrap_or(&[]);
        let unfinished = table.last() == Some(&255);
        let finished_carry = !carrying;
        let ends = header.flags & page::END != 0;

        let mut carried_packet = Vec::new();
        if completed.first().is_some_and(|first| first.carried) {
            carried_packet = std::mem::take(&mut stream.packet);
        }
        let data_from = self.describe(index, completed, page, &carried_packet, sink)?;
        if self.stopped {
            return Ok(());
        }
        let result = self.emit(
            index,
            header,
            completed,
            data_from,
            page,
            &carried_packet,
            sink,
        );
        let Some(stream) = self.streams.get_mut(index) else {
            return result;
        };
        carried_packet.clear();
        if finished_carry {
            stream.packet = carried_packet;
        }
        if unfinished && !stream.broken {
            if stream.packet.len() as u64 + rest.len() as u64 > OGG_PACKET {
                return Err(MediaError::malformed("a packet is too large to hold"));
            }
            stream.packet.extend_from_slice(rest);
        }
        if ends {
            stream.ended = true;
        }
        result
    }

    /// Takes the header packets among `completed`; the index of the
    /// first packet that is data.
    fn describe(
        &mut self,
        index: usize,
        completed: &[Completed],
        page: &[u8],
        carried: &[u8],
        sink: &mut dyn MediaSink,
    ) -> Result<usize, MediaError> {
        for (position, packet) in completed.iter().enumerate() {
            let Some(stream) = self.streams.get_mut(index) else {
                return Ok(completed.len());
            };
            if stream.described {
                return Ok(position);
            }
            let data = bytes_of(packet, page, carried);
            if stream.headers.is_empty() {
                stream.announced = codecs::announced(data);
                stream.headers_wanted = match stream.announced {
                    Announced::Opus => 2,
                    Announced::Vorbis | Announced::Theora => 3,
                    // The first packet counts those that follow; a
                    // count of zero leaves it to the first frame.
                    Announced::Flac => match data.get(7..9) {
                        Some(count) => 1 + usize::from(u16::from_be_bytes([count[0], count[1]])),
                        None => 1,
                    },
                    Announced::Skeleton | Announced::Unknown => 1,
                };
                if stream.announced == Announced::Unknown {
                    let name = codecs::unknown_name(data);
                    self.notes
                        .lose(format!("a stream of {name} is dropped: it is not read"));
                }
            } else if stream.announced == Announced::Flac
                && data.first() == Some(&0xFF)
                && stream.headers_wanted == 1
            {
                // No count was given and this is a frame.
                self.finish_headers(index, sink)?;
                return Ok(position);
            }
            if stream.headers.len() < 64 && data.len() <= crate::audio::metadata::MAX_BYTES as usize
            {
                stream.headers.push(data.to_vec());
            }
            let uncounted = stream.announced == Announced::Flac && stream.headers_wanted == 1;
            if stream.headers.len() >= stream.headers_wanted && !uncounted {
                self.finish_headers(index, sink)?;
            }
        }
        Ok(completed.len())
    }

    /// A stream's headers are all here: makes its track, or joins it to
    /// the track of the link before.
    fn finish_headers(&mut self, index: usize, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let position_in_file = self.header.tracks.len();
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        stream.described = true;
        let headers = std::mem::take(&mut stream.headers);
        let mut metadata = Metadata::default();
        let mut notes = Notes::default();
        let id = position_in_file as u32 + 1;
        let first = headers.first().map(Vec::as_slice).unwrap_or(&[]);
        let track = match stream.announced {
            Announced::Opus => {
                if first.len() < 19 {
                    return Err(MediaError::malformed(
                        "the Opus stream's header is cut short",
                    ));
                }
                let mut track = Track::new(id, Kind::Audio, Codec::Opus, 48_000);
                let pre_skip = u16::from_le_bytes([first[10], first[11]]);
                stream.pre_skip = i64::from(pre_skip);
                track.codec_delay = rescale(i64::from(pre_skip), 1_000_000_000, 48_000) as u64;
                track.seek_preroll = 80_000_000;
                track.audio = Some(Audio {
                    sample_rate: 48_000.0,
                    channels: u16::from(first[9]),
                    bit_depth: 0,
                });
                track.private = first.to_vec();
                if let Some(comments) = headers
                    .get(1)
                    .and_then(|tags| tags.strip_prefix(b"OpusTags"))
                {
                    read_comments(comments, &mut metadata, &mut notes);
                }
                stream.timing = Some(Timing::Opus);
                Some(track)
            }
            Announced::Vorbis => {
                let setup = headers.get(2).map(Vec::as_slice).unwrap_or(&[]);
                let Some(modes) = VorbisModes::parse(first, setup) else {
                    return Err(MediaError::malformed(
                        "the Vorbis stream's headers are damaged",
                    ));
                };
                let rate = u32::from_le_bytes([first[12], first[13], first[14], first[15]]);
                if rate == 0 {
                    return Err(MediaError::malformed(
                        "the Vorbis stream states a sample rate of zero",
                    ));
                }
                let mut track = Track::new(id, Kind::Audio, Codec::Vorbis, rate);
                track.audio = Some(Audio {
                    sample_rate: f64::from(rate),
                    channels: u16::from(first[11]),
                    bit_depth: 0,
                });
                let parts: Vec<&[u8]> = headers.iter().map(Vec::as_slice).collect();
                track.private = xiph::join_headers(&parts);
                if let Some(comments) = headers
                    .get(1)
                    .and_then(|tags| tags.strip_prefix(b"\x03vorbis"))
                {
                    read_comments(comments, &mut metadata, &mut notes);
                }
                stream.timing = Some(Timing::Vorbis(modes));
                Some(track)
            }
            Announced::Flac => {
                // 0x7F "FLAC", a version, a count, "fLaC", a block
                // header, the stream description.
                let Some(info_bytes) = first.get(17..17 + StreamInfo::BYTES) else {
                    return Err(MediaError::malformed(
                        "the FLAC stream's header is cut short",
                    ));
                };
                let info = StreamInfo::parse(info_bytes)?;
                if info.sample_rate == 0 {
                    return Err(MediaError::malformed(
                        "the FLAC stream states a sample rate of zero",
                    ));
                }
                let mut track = Track::new(id, Kind::Audio, Codec::Flac, info.sample_rate);
                track.audio = Some(Audio {
                    sample_rate: f64::from(info.sample_rate),
                    channels: u16::from(info.channels),
                    bit_depth: u16::from(info.bits),
                });
                track.private = flac_private(info_bytes);
                for block in headers.iter().skip(1) {
                    let Some((kind, body)) = block
                        .split_first()
                        .and_then(|(kind, rest)| Some((kind & 0x7F, rest.get(3..)?)))
                    else {
                        continue;
                    };
                    if kind == BLOCK_VORBIS_COMMENT {
                        read_comments(body, &mut metadata, &mut notes);
                    } else if kind == BLOCK_PICTURE
                        && let Some(picture) = read_picture(body)
                    {
                        metadata.pictures.push(picture);
                    }
                }
                stream.timing = Some(Timing::Flac);
                Some(track)
            }
            Announced::Theora => {
                if first.len() < 42 {
                    return Err(MediaError::malformed(
                        "the Theora stream's header is cut short",
                    ));
                }
                let be24 = |at: usize| {
                    (u32::from(first[at]) << 16)
                        | (u32::from(first[at + 1]) << 8)
                        | u32::from(first[at + 2])
                };
                let rate = u32::from_be_bytes([first[22], first[23], first[24], first[25]]);
                let scale = u32::from_be_bytes([first[26], first[27], first[28], first[29]]);
                if rate == 0 || scale == 0 {
                    return Err(MediaError::malformed(
                        "the Theora stream states a frame rate of zero",
                    ));
                }
                let mut track = Track::new(id, Kind::Video, Codec::Theora, rate);
                track.video = Some(Video {
                    width: be24(14),
                    height: be24(17),
                    ..Video::default()
                });
                track.default_duration =
                    Some(rescale(i64::from(scale), 1_000_000_000, u64::from(rate)) as u64);
                let parts: Vec<&[u8]> = headers.iter().map(Vec::as_slice).collect();
                track.private = xiph::join_headers(&parts);
                stream.timing = Some(Timing::Theora(u64::from(scale)));
                Some(track)
            }
            Announced::Skeleton | Announced::Unknown => None,
        };
        take_pictures(&mut metadata);
        self.notes.append(notes);
        let Some(mut track) = track else {
            return Ok(());
        };
        if self.started {
            // A later link of a chain: its packets continue the track
            // of the first link of the same codec, rate and channels. A
            // sink that decodes takes a link of other settings (its
            // decoder made again from the link's headers); a copy only
            // one whose settings are the first's.
            let alike = |existing: &Track| {
                existing.codec == track.codec
                    && existing.timescale == track.timescale
                    && existing.audio == track.audio
            };
            let taken: Vec<usize> = self
                .streams
                .iter()
                .filter(|other| !other.ended)
                .filter_map(|other| other.output)
                .collect();
            let candidate = self
                .header
                .tracks
                .iter()
                .enumerate()
                .position(|(output, existing)| !taken.contains(&output) && alike(existing));
            let mut joined = None;
            if let Some(output) = candidate {
                let restarts = sink.link(output, &track.private)?;
                let existing = &self.header.tracks[output];
                let same = same_settings(&existing.codec, &existing.private, &track.private);
                if restarts || same {
                    joined = Some((output, restarts));
                }
            }
            let Some((output, restarts)) = joined else {
                self.notes.lose(
                    "a link of the chained file is coded otherwise than the first (another codec, rate or channels, or for a copy other settings): it and the links after it are dropped",
                );
                self.stopped = true;
                return Ok(());
            };
            let end = self
                .streams
                .iter()
                .filter(|other| other.output == Some(output))
                .map(|other| {
                    other
                        .offset
                        .saturating_add(other.position)
                        .saturating_sub(other.pre_skip)
                })
                .max()
                .unwrap_or(0);
            if !metadata.is_empty() {
                self.notes.lose(
                    "the tags of a chained file's later links are dropped: one stream holds one set",
                );
            }
            let Some(stream) = self.streams.get_mut(index) else {
                return Ok(());
            };
            stream.output = Some(output);
            // One stream has one start: what this link's decoder was to
            // skip at its own start, and what the link before was to
            // drop at its end, are played. A sink that decodes the link
            // anew skips its start itself, and counts its times from
            // the link's own start.
            stream.pre_skip = 0;
            if restarts {
                stream.offset = 0;
            } else {
                stream.offset = end.max(0);
                self.notes.warn(
                    "a chained file's links are joined into one stream: the few milliseconds each link marks to skip where it starts and ends are played",
                );
            }
            return Ok(());
        }
        if self.header.tracks.is_empty() {
            self.header.metadata = metadata;
        } else {
            for picture in metadata.pictures.drain(..) {
                self.header.metadata.pictures.push(picture);
            }
            track.tags = metadata.tags;
        }
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        stream.output = Some(self.header.tracks.len());
        self.header.tracks.push(track);
        Ok(())
    }

    /// Every stream that began is described, or data is here: starts
    /// the sink.
    fn begin(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        if self.header.tracks.is_empty() {
            let cut_short = self
                .streams
                .iter()
                .any(|stream| !stream.described && !stream.headers.is_empty());
            if self.streams.is_empty() {
                return Err(MediaError::malformed("not an Ogg file: it holds no pages"));
            }
            if cut_short {
                return Err(MediaError::malformed(
                    "the Ogg file ends before its streams' headers do",
                ));
            }
            return Err(MediaError::unsupported(
                "the Ogg file holds no stream this reader carries (Opus, Vorbis, FLAC, Theora)",
            ));
        }
        for stream in &mut self.streams {
            if !stream.described && stream.output.is_none() {
                stream.described = true;
                stream.announced = Announced::Unknown;
            }
        }
        self.started = true;
        sink.start(&self.header)?;
        Ok(())
    }

    /// Times the data packets that end on a page and hands them on.
    #[allow(clippy::too_many_arguments)]
    fn emit(
        &mut self,
        index: usize,
        header: &PageHeader,
        completed: &mut [Completed],
        data_from: usize,
        page: &[u8],
        carried: &[u8],
        sink: &mut dyn MediaSink,
    ) -> Result<(), MediaError> {
        let Some(packets) = completed.get_mut(data_from..) else {
            return Ok(());
        };
        if packets.is_empty() {
            return Ok(());
        }
        if !self.started {
            // Data before every stream is described: those still
            // without headers are not carried.
            let waiting = self
                .streams
                .iter()
                .any(|stream| !stream.described && !stream.headers.is_empty());
            if waiting {
                self.notes.warn(
                    "a stream's headers are not complete before the first data: it is dropped",
                );
            }
            self.begin(sink)?;
        }
        let Some(stream) = self.streams.get_mut(index) else {
            return Ok(());
        };
        let (Some(output), Some(timing)) = (stream.output, stream.timing.as_mut()) else {
            return Ok(());
        };
        let mut total = 0i64;
        for packet in packets.iter_mut() {
            let data = bytes_of(packet, page, carried);
            packet.samples = match timing {
                Timing::Opus => codecs::opus_samples(data),
                Timing::Vorbis(modes) => modes.samples(data),
                Timing::Flac => codecs::flac_samples(data),
                Timing::Theora(ticks) => (*ticks).min(u64::from(u32::MAX)) as u32,
            };
            total += i64::from(packet.samples);
        }
        let is_theora = matches!(timing, Timing::Theora(_));
        let ends = header.flags & page::END != 0;
        let granule = (header.granule != page::NO_GRANULE && !is_theora)
            .then(|| header.granule.min(i64::MAX as u64) as i64);
        if !stream.synced {
            stream.synced = true;
            // Where the page's first packet starts: the page's end less
            // what it holds. The one page of a short stream ends early
            // instead of starting late.
            if let Some(granule) = granule
                && !ends
            {
                stream.position = granule.saturating_sub(total);
            }
        }
        // A last page that ends before its packets do trims them.
        let mut trim = 0i64;
        if let Some(granule) = granule {
            let after = stream.position.saturating_add(total);
            if ends && after > granule {
                trim = after.saturating_sub(granule);
            } else if !ends && after != granule {
                self.notes.warn(
                    "page positions do not follow from the packets: times are taken from the pages",
                );
                stream.position = granule.saturating_sub(total);
            }
        }
        let count = packets.len();
        for (number, packet) in packets.iter().enumerate() {
            let data = bytes_of(packet, page, carried);
            let samples = i64::from(packet.samples);
            let pts = stream
                .offset
                .saturating_add(stream.position)
                .saturating_sub(stream.pre_skip);
            stream.position = stream.position.saturating_add(samples);
            let discard = if number + 1 == count {
                trim.min(samples).max(0) as u64
            } else {
                0
            };
            let keyframe = match timing {
                // A Theora key frame's second bit is clear.
                Timing::Theora(_) => data.first().is_some_and(|first| first & 0x40 == 0),
                _ => true,
            };
            if is_theora && data.first().is_some_and(|first| first & 0x80 != 0) {
                // A header packet repeated among the frames.
                continue;
            }
            sink.packet(&Packet {
                track: output,
                pts,
                dts: None,
                duration: Some(samples as u64),
                keyframe,
                discard_end: discard,
                data,
                // A packet may lie across pages, their headers between
                // its parts.
                origin: None,
            })?;
        }
        Ok(())
    }
}

fn bytes_of<'a>(packet: &Completed, page: &'a [u8], carried: &'a [u8]) -> &'a [u8] {
    let source = if packet.carried { carried } else { page };
    source
        .get(packet.start..packet.start + packet.length)
        .unwrap_or(&[])
}

/// A FLAC configuration as Matroska stores it: the marker and the
/// stream description as the one, last metadata block.
pub(crate) fn flac_private(stream_info: &[u8]) -> Vec<u8> {
    let mut private = Vec::with_capacity(4 + 4 + stream_info.len());
    private.extend_from_slice(b"fLaC");
    private.extend_from_slice(&[0x80, 0, 0, stream_info.len() as u8]);
    private.extend_from_slice(stream_info);
    private
}

/// Whether two configurations of `codec` decode the same way: a chain's
/// links differ in their comments, which is no difference.
fn same_settings(codec: &Codec, first: &[u8], second: &[u8]) -> bool {
    match codec {
        Codec::Vorbis => {
            let (Some(first), Some(second)) =
                (xiph::split_headers(first), xiph::split_headers(second))
            else {
                return false;
            };
            first.first() == second.first() && first.get(2) == second.get(2)
        }
        // The description but for its length and signature.
        Codec::Flac => first.get(..8 + 13) == second.get(..8 + 13),
        _ => first == second,
    }
}

/// Moves cover pictures out of the tags they travel in.
pub(crate) fn take_pictures(metadata: &mut Metadata) {
    let is_picture = |tag: &Tag| matches!(&tag.key, TagKey::Other(name) if name == PICTURE_FIELD);
    let mut index = 0;
    while index < metadata.tags.len() {
        if !is_picture(&metadata.tags[index]) {
            index += 1;
            continue;
        }
        let tag = metadata.tags.remove(index);
        let mut block = Vec::new();
        if crate::io::base64::decode(tag.value.trim(), &mut block).is_some()
            && let Some(picture) = read_picture(&block)
        {
            metadata.pictures.push(picture);
        }
    }
}
