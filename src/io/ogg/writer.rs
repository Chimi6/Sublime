//! Writes Ogg: each track a logical stream, its header packets on pages
//! of their own, its packets laced into pages of about a second. Page
//! positions are counted from what each packet decodes to, not from the
//! times it arrived with, so they are exact whatever container the
//! packets came from.

use std::io::{self, Write};

use super::codecs::{self, VorbisModes};
use super::page::{self, PageWriter};
use super::reader::PICTURE_FIELD;
use crate::io::flac::meta::{
    BLOCK_PICTURE, BLOCK_VORBIS_COMMENT, StreamInfo, write_comments, write_picture,
};
use crate::media::stream::{
    Codec, Header, Kind, MediaSink, Metadata, Notes, Packet, Tag, TagKey, Track, cannot_hold,
    rescale, xiph,
};

/// The bytes of packets after which a page is written whatever its
/// span: pages of FLAC and of high-rate Vorbis stay near libogg's.
const PAGE_BYTES: usize = 32 << 10;

/// Whether an Ogg file written here holds `track`; with `opus_only`,
/// whether an Opus file does.
pub fn holds(track: &Track, opus_only: bool) -> bool {
    if track.kind != Kind::Audio {
        return false;
    }
    if opus_only {
        return track.codec == Codec::Opus;
    }
    matches!(track.codec, Codec::Opus | Codec::Vorbis | Codec::Flac)
}

/// The packets that go into the streams' serial numbers, and are held
/// for it, at most; and at most `PAGE_BYTES` of them.
const NUMBERED_PACKETS: usize = 512;

/// Ogg wants streams' serial numbers to differ, so that files can be
/// put end to end, and the same input must give the same file: the
/// numbers are a checksum of the headers and of the first packets.
/// Nothing is written until those are here.
#[derive(Default)]
struct Waiting {
    /// Each stream's first header packet, and the others.
    headers: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    packets: Vec<Early>,
    bytes: usize,
}

/// A packet held until the serial numbers are known.
struct Early {
    track: usize,
    pts: i64,
    discard_end: u64,
    data: Vec<u8>,
}

impl Waiting {
    /// The first stream's serial number; the others' count on from it.
    fn serial(&self) -> u32 {
        let mut sum = u32::MAX;
        let mut add = |bytes: &[u8]| {
            sum = page::crc_update(sum, &(bytes.len() as u64).to_le_bytes());
            sum = page::crc_update(sum, bytes);
        };
        for (first, rest) in &self.headers {
            add(first);
            for packet in rest {
                add(packet);
            }
        }
        for packet in &self.packets {
            add(&packet.data);
        }
        sum
    }
}

enum Counting {
    Opus,
    Vorbis(VorbisModes),
    Flac,
}

struct Stream {
    pages: PageWriter,
    counting: Counting,
    /// Samples a second of page positions.
    rate: u32,
    timescale: u32,
    /// Samples added to presentation times to make page positions.
    pre_skip: i64,
    /// The position after the last packet taken.
    position: i64,
    /// The position where the page being built starts.
    page_start: i64,
    started: bool,
}

/// A `MediaSink` writing an Ogg file to `output`.
pub struct OggWriter<'a> {
    output: Box<dyn Write + 'a>,
    streams: Vec<Stream>,
    /// What is held until the streams have their serial numbers.
    waiting: Option<Waiting>,
    notes: Notes,
}

impl<'a> OggWriter<'a> {
    pub fn new(output: &'a mut dyn Write) -> OggWriter<'a> {
        OggWriter::owning(Box::new(output))
    }

    /// A writer that keeps its output: one fed a step at a time
    /// (`media::stream::slices`).
    pub fn owning(output: Box<dyn Write + 'a>) -> OggWriter<'a> {
        OggWriter {
            output,
            streams: Vec::new(),
            waiting: None,
            notes: Notes::default(),
        }
    }

    /// Gives the streams their serial numbers and writes what was held.
    fn release(&mut self) -> io::Result<()> {
        let Some(waiting) = self.waiting.take() else {
            return Ok(());
        };
        let serial = waiting.serial();
        // Every stream's first page comes before any other page.
        for (index, (stream, (first, _))) in
            self.streams.iter_mut().zip(&waiting.headers).enumerate()
        {
            stream.pages = PageWriter::new(serial.wrapping_add(index as u32));
            stream.pages.packet(&mut self.output, first, 0)?;
            stream.pages.flush(&mut self.output, false)?;
        }
        for (stream, (_, rest)) in self.streams.iter_mut().zip(&waiting.headers) {
            for packet in rest {
                stream.pages.packet(&mut self.output, packet, 0)?;
            }
            // Data starts on a fresh page.
            stream.pages.flush(&mut self.output, false)?;
        }
        for early in &waiting.packets {
            self.write(early.track, early.pts, early.discard_end, &early.data)?;
        }
        Ok(())
    }

    fn write(&mut self, track: usize, pts: i64, discard_end: u64, data: &[u8]) -> io::Result<()> {
        let Some(stream) = self.streams.get_mut(track) else {
            return Ok(());
        };
        let samples = match &mut stream.counting {
            Counting::Opus => codecs::opus_samples(data),
            Counting::Vorbis(modes) => modes.samples(data),
            Counting::Flac => codecs::flac_samples(data),
        };
        if !stream.started {
            stream.started = true;
            // A stream that does not start at zero says so in its
            // first page's position.
            let start = rescale(pts, u64::from(stream.rate), u64::from(stream.timescale));
            let position = start.saturating_add(stream.pre_skip);
            // The first Vorbis packet decodes to nothing, so a Vorbis
            // stream that starts on time has its second packet at zero.
            if position > 0 {
                stream.position = position;
                stream.page_start = position;
            }
        }
        let page_full = stream.position.saturating_sub(stream.page_start) >= i64::from(stream.rate)
            || stream.pages.held_bytes() >= PAGE_BYTES
            || stream.pages.free_segments() < data.len() / 255 + 1;
        if page_full && !stream.pages.is_empty() {
            stream.pages.flush(&mut self.output, false)?;
            stream.page_start = stream.position;
        }
        stream.position = stream.position.saturating_add(i64::from(samples));
        let discard = rescale(
            discard_end.min(i64::MAX as u64) as i64,
            u64::from(stream.rate),
            u64::from(stream.timescale),
        );
        let kept = stream
            .position
            .saturating_sub(discard.clamp(0, i64::from(samples)));
        let granule = kept.max(0) as u64;
        stream.pages.packet(&mut self.output, data, granule)
    }
}

/// The tags a stream's comment header holds: the file's, the track's
/// own, and the pictures as the field that carries them.
fn comment_block(metadata: &Metadata, track_tags: &[Tag], vendor: Option<&[u8]>) -> Vec<u8> {
    let mut all = Metadata {
        tags: metadata.tags.clone(),
        pictures: Vec::new(),
    };
    all.tags.extend(track_tags.iter().cloned());
    for picture in &metadata.pictures {
        let block = write_picture(picture);
        let mut encoded = String::new();
        crate::io::base64::encode(&block, &mut encoded);
        all.tags.push(Tag {
            key: TagKey::Other(PICTURE_FIELD.to_string()),
            value: encoded,
        });
    }
    let block = write_comments(&all, crate::audio::Layout::UNSPECIFIED, 0);
    let Some(vendor) = vendor else {
        return block;
    };
    // The block starts with our name as the vendor; a stream copied
    // keeps the name of the encoder that made it.
    let ours = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) as usize;
    let mut kept = Vec::with_capacity(block.len() + vendor.len());
    kept.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    kept.extend_from_slice(vendor);
    kept.extend_from_slice(&block[4 + ours..]);
    kept
}

impl MediaSink for OggWriter<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        if header.tracks.is_empty() {
            return Err(cannot_hold("an Ogg file needs a stream"));
        }
        if !header.chapters.is_empty() {
            self.notes
                .lose("chapters are dropped: Ogg does not hold them");
        }
        if !header.attachments.is_empty() {
            let names = header.attachments.iter().map(|file| file.name.as_str());
            self.notes
                .lose(crate::media::said::attachments_left_out(names));
        }
        let mut waiting = Waiting::default();
        for (index, track) in header.tracks.iter().enumerate() {
            if !holds(track, false) {
                return Err(cannot_hold(format!(
                    "{}: Ogg is written with Opus, Vorbis and FLAC streams only",
                    track.describe()
                )));
            }
            // The file's tags go in the first stream's comments.
            let empty = Metadata::default();
            let metadata = if index == 0 { &header.metadata } else { &empty };
            let damaged = || {
                cannot_hold(format!(
                    "{}: its configuration is damaged",
                    track.describe()
                ))
            };
            let (first, rest, counting, rate, pre_skip) = match track.codec {
                Codec::Opus => {
                    if track.private.len() < 19 || !track.private.starts_with(b"OpusHead") {
                        return Err(damaged());
                    }
                    let pre_skip = u16::from_le_bytes([track.private[10], track.private[11]]);
                    let mut tags = b"OpusTags".to_vec();
                    tags.extend_from_slice(&comment_block(metadata, &track.tags, None));
                    (
                        track.private.clone(),
                        vec![tags],
                        Counting::Opus,
                        48_000,
                        i64::from(pre_skip),
                    )
                }
                Codec::Vorbis => {
                    let headers = xiph::split_headers(&track.private).ok_or_else(damaged)?;
                    let [identification, comments, setup] = headers.as_slice() else {
                        return Err(damaged());
                    };
                    let modes = VorbisModes::parse(identification, setup).ok_or_else(damaged)?;
                    let rate = u32::from_le_bytes([
                        identification[12],
                        identification[13],
                        identification[14],
                        identification[15],
                    ]);
                    let vendor = xiph::vorbis_vendor(comments);
                    let block = comment_block(metadata, &track.tags, vendor);
                    let comment_header = xiph::vorbis_comment_header(&block);
                    (
                        identification.to_vec(),
                        vec![comment_header, setup.to_vec()],
                        Counting::Vorbis(modes),
                        rate,
                        0,
                    )
                }
                Codec::Flac => {
                    let info_bytes = track
                        .private
                        .strip_prefix(b"fLaC")
                        .and_then(|blocks| blocks.get(4..4 + StreamInfo::BYTES))
                        .ok_or_else(damaged)?;
                    let info = StreamInfo::parse(info_bytes).map_err(|_| damaged())?;
                    let mut blocks = Vec::new();
                    let comments = comment_block(
                        &Metadata {
                            tags: metadata.tags.clone(),
                            pictures: Vec::new(),
                        },
                        &track.tags,
                        None,
                    );
                    blocks.push((BLOCK_VORBIS_COMMENT, comments));
                    for picture in &metadata.pictures {
                        blocks.push((BLOCK_PICTURE, write_picture(picture)));
                    }
                    let count = blocks.len();
                    let mut packets = Vec::new();
                    for (number, (kind, body)) in blocks.into_iter().enumerate() {
                        if body.len() >= 1 << 24 {
                            self.notes
                                .lose("a picture too large for a FLAC metadata block is dropped");
                            continue;
                        }
                        let last = if number + 1 == count { 0x80 } else { 0 };
                        let mut packet = Vec::with_capacity(body.len() + 4);
                        packet.push(last | kind);
                        packet.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
                        packet.extend_from_slice(&body);
                        packets.push(packet);
                    }
                    let mut first = Vec::with_capacity(51);
                    first.extend_from_slice(b"\x7FFLAC\x01\x00");
                    first.extend_from_slice(&(packets.len() as u16).to_be_bytes());
                    first.extend_from_slice(b"fLaC");
                    first.extend_from_slice(&[0, 0, 0, StreamInfo::BYTES as u8]);
                    first.extend_from_slice(info_bytes);
                    if info.sample_rate == 0 {
                        return Err(damaged());
                    }
                    (first, packets, Counting::Flac, info.sample_rate, 0)
                }
                _ => return Err(damaged()),
            };
            if rate == 0 {
                return Err(damaged());
            }
            waiting.headers.push((first, rest));
            self.streams.push(Stream {
                pages: PageWriter::new(0),
                counting,
                rate,
                timescale: track.timescale,
                pre_skip,
                position: 0,
                page_start: 0,
                started: false,
            });
        }
        self.waiting = Some(waiting);
        Ok(())
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        let Some(waiting) = &mut self.waiting else {
            return self.write(packet.track, packet.pts, packet.discard_end, packet.data);
        };
        waiting.bytes += packet.data.len();
        waiting.packets.push(Early {
            track: packet.track,
            pts: packet.pts,
            discard_end: packet.discard_end,
            data: packet.data.to_vec(),
        });
        if waiting.bytes >= PAGE_BYTES || waiting.packets.len() >= NUMBERED_PACKETS {
            self.release()?;
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.release()?;
        for stream in &mut self.streams {
            stream.pages.flush(&mut self.output, true)?;
        }
        self.output.flush()
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
