//! The first audio track of a container file as packets, through the
//! containers' own demuxers: MP4, MOV, M4A and 3GP by their sample
//! tables (`io::isobmff::demux`), Matroska, WebM, Ogg and MPEG-TS a
//! unit at a time (`media::stream::Steps`, the readers the stream
//! copies by slice run).
//!
//! An MP4's index says where every packet lies and when it plays, so a
//! seek there goes straight to the packet. In the stream containers a
//! seek passes over the packets before the frame asked for, counting
//! the frames each holds from its header (`PacketDecoder::frames_in`)
//! without decoding it, so that what is decoded starts exactly where
//! decoding from the start would be; in Matroska, WebM and MPEG-TS it
//! first jumps to a unit shortly before the frame, found by the file's
//! index or its times, when the packets there say where on the decode
//! line they lie (`jump`), and in Ogg to a page shortly before it,
//! found by the pages' positions (`pages`).

use std::collections::VecDeque;
use std::io;

use super::codecs::{aac_block_frames, aac_settled, aac_unsettled, decoded_rate, opus_pre_skip};
use super::{
    Beside, Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets, PcmLayout,
};
use crate::audio::SampleFormat;
use crate::audio::pcm::Endian;
use crate::audio::source::Source as ByteSource;
use crate::audio::window::Front;
use crate::io::isobmff::demux::{self, Sample};
use crate::io::matroska::MatroskaReader;
use crate::io::mpegts::MpegTsReader;
use crate::io::ogg::OggReader;
use crate::media::stream::{self, Header, MediaSink, Steps};
use crate::media::{self, Codec as SharedCodec};

mod fragments;
mod jump;
mod pages;

/// The most packets of the audio track held ahead of the decoder: a
/// unit of a container (a Matroska block group, an Ogg page) holds a
/// few dozen at most.
const MAX_QUEUED: usize = 1 << 12;

/// The steps a stream container is read through before its tracks are
/// known: past any real file's headers.
const MAX_HEADER_STEPS: u32 = 1 << 20;

/// The most bytes of one audio packet of an MP4: an uncompressed
/// track's pieces are a megabyte (`io::isobmff::demux`).
const MAX_PACKET_BYTES: u64 = 16 << 20;

/// The bytes of an Ogg file's end read for the last page's position.
const OGG_TAIL_BYTES: u64 = 1 << 16;

/// The bytes of an Ogg file's start read for the streams that begin it.
const OGG_HEAD_BYTES: u64 = 1 << 16;

/// The packets of an audio track of a file of `container`: the
/// `track`th (from one), or the first.
pub fn open(
    container: &'static str,
    bytes: Bytes,
    track: Option<u32>,
) -> Result<Box<dyn Packets>, DecodeError> {
    Ok(match container {
        "mp4" => Box::new(fragments::Mp4Packets::new(bytes, track)),
        "matroska" | "ogg" | "mpegts" => Box::new(StreamPackets::new(container, bytes, track)),
        other => {
            return Err(DecodeError::NotAudio(format!(
                "{other} files are not read here"
            )));
        }
    })
}

fn decode_error(error: media::MediaError) -> DecodeError {
    match error {
        media::MediaError::Io(error) => DecodeError::Io(error),
        media::MediaError::Malformed(message) => DecodeError::Damaged(message),
        media::MediaError::Unsupported(message) => DecodeError::Damaged(message),
        other => DecodeError::Damaged(other.to_string()),
    }
}

/// The place among the audio tracks a track is asked for by: the
/// `wanted`th (from one), or the first. The error names how many there
/// are when there is no such track.
fn chosen(audio: &[usize], wanted: Option<u32>) -> Result<usize, DecodeError> {
    let number = wanted.unwrap_or(1);
    let found = usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|place| audio.get(place).copied());
    match found {
        Some(index) => Ok(index),
        None if audio.is_empty() => Err(DecodeError::NotAudio(
            "the file holds no audio track".to_string(),
        )),
        None => Err(DecodeError::RangeInvalid(format!(
            "--audio-track {number} names no track: the file has {} audio tracks",
            audio.len()
        ))),
    }
}

/// What is said of a track left out.
fn left_out(kind: &str, codec: &str) -> String {
    format!("a {kind} track ({codec}) is left out: one audio track is decoded")
}

/// The audio track of an MP4 asked for (the `wanted`th, from one, or
/// the first): its index among `tracks`, and a line for each other
/// track the decoding leaves out.
fn choose_iso(
    tracks: &[demux::TrackTable],
    wanted: Option<u32>,
) -> Result<(usize, Vec<String>), DecodeError> {
    let audio: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, table)| table.track.kind == media::TrackKind::Audio)
        .map(|(index, _)| index)
        .collect();
    let index = chosen(&audio, wanted)?;
    let mut left = Vec::new();
    for (other, table) in tracks.iter().enumerate() {
        if other != index && table.track.kind != media::TrackKind::Other {
            let kind = table.track.kind.name();
            left.push(left_out(kind, table.track.codec.name()));
        }
    }
    Ok((index, left))
}

/// `value` ticks of `from` a second in ticks of `to`, rounded down.
fn rescale(value: u64, from: u64, to: u64) -> u64 {
    let product = u128::from(value) * u128::from(to);
    let quotient = product / u128::from(from.max(1));
    u64::try_from(quotient).unwrap_or(u64::MAX)
}

/// Uncompressed samples as a container names them.
fn pcm(bits: u16, float: bool, big_endian: bool) -> Coding {
    let bytes = usize::from(bits.div_ceil(8));
    let format = match (float, bits) {
        (true, 64) => SampleFormat::Float64,
        (true, _) => SampleFormat::Float32,
        (false, bits) => SampleFormat::Int(bits.min(32) as u8),
    };
    Coding::Pcm(PcmLayout {
        format,
        bytes,
        endian: if big_endian {
            Endian::Big
        } else {
            Endian::Little
        },
        // One-byte samples stored without an order are unsigned
        // (QuickTime's `raw `, Matroska's `A_PCM/INT/LIT`).
        offset_binary: bits == 8 && !big_endian && !float,
    })
}

/// What an MP4 track's codec is coded with; `private` its setup.
fn shared_coding(codec: &SharedCodec, private: &[u8]) -> Coding {
    match codec {
        SharedCodec::Flac => Coding::Flac,
        SharedCodec::Mp3 => Coding::Mp3,
        SharedCodec::Aac => Coding::Aac { adts: false },
        SharedCodec::Alac => Coding::Alac,
        // MP4 stores Opus's setup as `dOps`, not the `OpusHead` the
        // decoder reads.
        SharedCodec::Opus if private.starts_with(b"OpusHead") => Coding::Opus,
        SharedCodec::Pcm {
            bits,
            float,
            big_endian,
        } => pcm(u16::from(*bits), *float, *big_endian),
        other => Coding::Other(host_name(other.name()).to_string()),
    }
}

/// A codec's name for a host where the containers name it by a
/// container's own id: MPEG audio of Layer I and II (in MPEG-TS, as in
/// Matroska) as a `.mp1` or `.mp2` file is named.
fn host_name(name: &str) -> &str {
    match name {
        "mkv:A_MPEG/L1" => "mp1",
        "mkv:A_MPEG/L2" => "mp2",
        other => other,
    }
}

/// FLAC's stream description, when its setup states how many frames
/// the stream holds.
fn flac_frames(coding: &Coding, private: &[u8]) -> Option<u64> {
    if *coding != Coding::Flac {
        return None;
    }
    let body = match private.strip_prefix(b"fLaC") {
        Some(blocks) => blocks.get(4..)?,
        None => private,
    };
    let info = crate::io::flac::meta::StreamInfo::parse(body).ok()?;
    (info.total_samples > 0).then_some(info.total_samples)
}

/// A `Bytes` as the source the MP4 demuxer reads.
struct Reads<'b>(&'b mut Bytes);

impl media::Source for Reads<'_> {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        let read = match self.0.read_at(offset, buffer) {
            Ok(read) => read,
            Err(DecodeError::Io(error)) => return Err(error),
            Err(other) => return Err(io::Error::other(other.to_string())),
        };
        if read < buffer.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }

    fn length(&self) -> u64 {
        self.0.length()
    }
}

/// The audio track of an MP4, MOV, M4A or 3GP file.
struct IsoPackets {
    bytes: Bytes,
    /// The audio track asked for, from one.
    wanted: Option<u32>,
    beside: Beside,
    /// The track's samples and their decode times on the decode line,
    /// once the index is read.
    samples: Vec<Sample>,
    starts: Vec<u64>,
    next: usize,
    packet: Vec<u8>,
    ready: bool,
}

impl IsoPackets {
    fn new(bytes: Bytes, wanted: Option<u32>) -> IsoPackets {
        IsoPackets {
            bytes,
            wanted,
            beside: Beside::default(),
            samples: Vec::new(),
            starts: Vec::new(),
            next: 0,
            packet: Vec::new(),
            ready: false,
        }
    }
}

impl Packets for IsoPackets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        // The index is read whole each time it is tried; what was fed
        // for it stays until it is read (`Window`: the slices of the
        // step under way are kept).
        self.bytes.sparing(Some(1 << 16));
        let movie = demux::read(&mut Reads(&mut self.bytes));
        self.bytes.sparing(None);
        let movie = movie.map_err(decode_error)?;
        let metadata = movie.media().metadata;
        let mut tracks = movie.tracks;
        let (index, left) = choose_iso(&tracks, self.wanted)?;
        self.beside = Beside {
            metadata,
            left_out: left,
        };
        let table = tracks.swap_remove(index);
        let first = table.start;
        let samples = table.samples;
        let mut track = table.track;
        settle_iso(&mut self.bytes, &mut track, samples.first())?;
        let block_frames = aac_block_frames(&track.config);
        let mut starts = Vec::with_capacity(samples.len());
        let described = describe_iso(
            movie.flavor,
            movie.timescale,
            track,
            first,
            |coding, rate, scale| {
                // Where each packet starts on the decode line: by the
                // sample table, but for AAC, whose every packet decodes
                // to 1024 frames (2048 with band replication) whatever
                // the table says (a fragmented file may give the first
                // a duration of its own).
                let mut ticks = 0u64;
                let mut decoded = 0u64;
                for sample in &samples {
                    match coding {
                        Coding::Aac { .. } => {
                            starts.push(decoded);
                            decoded = decoded.saturating_add(block_frames);
                        }
                        _ => starts.push(rescale(ticks, scale, rate)),
                    }
                    ticks = ticks.saturating_add(u64::from(sample.duration));
                }
                match coding {
                    Coding::Aac { .. } => decoded,
                    _ => rescale(ticks, scale, rate),
                }
            },
        );
        self.samples = samples;
        self.starts = starts;
        Ok(described)
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let after = self.starts.partition_point(|start| *start <= frame);
        let index = after
            .saturating_sub(1)
            .saturating_sub(decoder.warmup() as usize);
        self.next = index;
        self.ready = false;
        Ok(self.starts.get(index).copied().unwrap_or(0))
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        let Some(sample) = self.samples.get(self.next) else {
            return Ok(None);
        };
        if !self.ready {
            read_sample(&mut self.bytes, sample, &mut self.packet)?;
            self.ready = true;
        }
        Ok(Some(Packet {
            data: &self.packet,
            open: false,
            trim_end: 0,
            restart: None,
            trim_start: 0,
        }))
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        self.next += 1;
        self.ready = false;
        Ok(())
    }

    fn beside(&self) -> Beside {
        self.beside.clone()
    }
}

/// One packet of the audio track, as the reader handed it over.
struct Queued {
    data: Vec<u8>,
    /// Ticks of the track's timescale to drop from the end of what it
    /// decodes to.
    discard: u64,
    /// When it is presented, in the track's timescale: negative for
    /// what an Ogg stream's first page says to cut from its start.
    pts: i64,
    /// The packet starts a later link of a chained Ogg file, coded with
    /// these headers.
    restart: Option<Vec<u8>>,
}

/// An MP4 audio track's AAC setup settled by its first packet, `first`,
/// where it leaves band replication or parametric stereo to the stream.
fn settle_iso(
    bytes: &mut Bytes,
    track: &mut media::Track,
    first: Option<&Sample>,
) -> Result<(), DecodeError> {
    let coding = shared_coding(&track.codec, &track.config);
    if !matches!(coding, Coding::Aac { .. }) || !aac_unsettled(&track.config) {
        return Ok(());
    }
    let Some(first) = first else {
        return Ok(());
    };
    let size = u64::from(first.size).min(MAX_PACKET_BYTES) as usize;
    let mut packet = vec![0u8; size];
    let read = bytes.read_at(first.offset, &mut packet)?;
    packet.truncate(read);
    track.config = aac_settled(&track.config, &packet, false);
    Ok(())
}

/// Reads `sample`'s bytes into `packet`.
fn read_sample(
    bytes: &mut Bytes,
    sample: &Sample,
    packet: &mut Vec<u8>,
) -> Result<(), DecodeError> {
    if u64::from(sample.size) > MAX_PACKET_BYTES {
        return Err(DecodeError::damaged(
            "an audio packet is larger than any real one",
        ));
    }
    packet.resize(sample.size as usize, 0);
    let read = bytes.read_at(sample.offset, packet)?;
    if read < packet.len() {
        return Err(DecodeError::damaged("the file ends before its audio does"));
    }
    Ok(())
}

/// What an MP4 audio track is. `total` gives the frames on the decode
/// line its samples come to, from its coding, the decoder's rate and
/// the track's timescale.
fn describe_iso(
    flavor: demux::Flavor,
    movie_timescale: u32,
    track: media::Track,
    first: i64,
    total: impl FnOnce(&Coding, u64, u64) -> u64,
) -> Described {
    let flavor = match flavor {
        demux::Flavor::Iso => "mp4",
        demux::Flavor::QuickTime => "mov",
    };
    let movie_scale = u64::from(movie_timescale.max(1));
    let audio = track.audio.unwrap_or_default();
    let coding = shared_coding(&track.codec, &track.config);
    // The decoder's rate, which times are counted in: an HE-AAC
    // track's is twice its core's.
    let sample_rate = decoded_rate(&coding, &track.config).unwrap_or(audio.sample_rate);
    let rate = u64::from(sample_rate.max(1));
    let scale = u64::from(track.timescale.max(1));
    let total = total(&coding, rate, scale);
    // The edit list's first stretch that plays says where the audio
    // starts in the media and how long it lasts.
    let edit = track.edits.iter().find(|edit| edit.media_time.is_some());
    // Opus without an edit list drops its pre-skip all the same:
    // the decoder is made not to (`codecs::OpusDecoder`).
    let unedited = match coding {
        Coding::Opus => opus_pre_skip(&track.config).unwrap_or(0),
        _ => 0,
    };
    let lead = edit
        .and_then(|edit| edit.media_time)
        .map_or(unedited, |time| rescale(time.max(0) as u64, scale, rate));
    let edited = edit
        .filter(|edit| edit.duration > 0)
        .map(|edit| rescale(edit.duration, movie_scale, rate));
    // Where the first frame given sits on the movie's clock: the gaps
    // the edit list starts with, and how far the first sample lies past
    // the media time the list plays from.
    let gaps: u64 = track
        .edits
        .iter()
        .take_while(|edit| edit.media_time.is_none())
        .map(|edit| edit.duration)
        .sum();
    let gap = media::rescale(
        i64::try_from(gaps).unwrap_or(i64::MAX),
        movie_timescale,
        1_000_000,
    );
    let from = edit.and_then(|edit| edit.media_time).unwrap_or(0);
    let late = media::rescale(
        first.saturating_sub(from).max(0),
        track.timescale,
        1_000_000,
    );
    let left = total.saturating_sub(lead);
    let frames = flac_frames(&coding, &track.config)
        .filter(|_| edit.is_none())
        .unwrap_or_else(|| edited.map_or(left, |edited| edited.min(left)));
    Described {
        container: flavor,
        coding,
        private: track.config,
        sample_rate,
        channels: audio.channels,
        bits: Some(audio.bits).filter(|bits| *bits > 0),
        lead,
        frames: Some(frames),
        duration: None,
        estimated: false,
        start_us: Some(gap.saturating_add(late)),
    }
}

/// What a stream container's reader hands over, kept for the audio
/// track: the header, and that track's packets as they come.
#[derive(Default)]
struct Catch {
    header: Option<Header>,
    /// The audio track asked for, from one, and the track it is.
    wanted: Option<u32>,
    track: Option<usize>,
    /// The audio tracks of the file, by index.
    audio: Vec<usize>,
    queue: VecDeque<Queued>,
    /// The headers of a link begun and not yet given a packet.
    restart: Option<Vec<u8>>,
}

impl MediaSink for Catch {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        self.audio = header
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.kind == stream::Kind::Audio)
            .map(|(index, _)| index)
            .collect();
        self.track = chosen(&self.audio, self.wanted).ok();
        self.header = Some(header.clone());
        Ok(())
    }

    fn packet(&mut self, packet: &stream::Packet<'_>) -> io::Result<()> {
        if Some(packet.track) != self.track {
            return Ok(());
        }
        if self.queue.len() >= MAX_QUEUED {
            return Err(io::Error::other(
                "a unit of the file holds more packets than any real one",
            ));
        }
        self.queue.push_back(Queued {
            data: packet.data.to_vec(),
            discard: packet.discard_end,
            pts: packet.pts,
            restart: self.restart.take(),
        });
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// A later link of the track decoded starts a new stream: its
    /// first packet carries the link's headers, for the decoder to be
    /// made again from.
    fn link(&mut self, track: usize, private: &[u8]) -> io::Result<bool> {
        if Some(track) != self.track {
            return Ok(false);
        }
        self.restart = Some(private.to_vec());
        Ok(true)
    }
}

/// The audio track of a Matroska, WebM, Ogg or MPEG-TS file.
struct StreamPackets {
    container: &'static str,
    /// What the track is coded with, once open.
    coding: Option<Coding>,
    beside: Beside,
    /// What the reader said, taken as it is read.
    notes: Vec<String>,
    bytes: Bytes,
    reader: Box<dyn Steps>,
    catch: Catch,
    /// The reader has no more.
    ended: bool,
    steps: u32,
    /// The frames of the packets a seek has passed over.
    passed: u64,
    /// The Ogg file's last position of the audio, once looked for.
    tail: Option<Option<u64>>,
    /// The last page's position and serial number, once read, and the
    /// serial numbers of the streams that begin the file: each read
    /// once, as a read of one may wait while the other is let go.
    last_page: Option<Option<(u64, u32)>>,
    serials: Option<Vec<u32>>,
    /// The audio track's timescale and the decoder's rate: a packet's
    /// ticks to drop are frames times one over the other.
    timescale: u64,
    rate: u64,
    /// The audio track: its number in the file, and the nanoseconds
    /// its block times are ahead of its packets' (Matroska's codec
    /// delay).
    track_id: u32,
    delay: u64,
    /// How far a seek's jump has come.
    landing: jump::Landing,
    /// The same in an Ogg file.
    paging: pages::Paging,
}

/// The demuxer of a file of `container`, at the file's start.
fn demuxer(container: &str, bytes: &Bytes) -> Box<dyn Steps> {
    let source = ByteSource::owned(Box::new(Front::new(bytes.window())));
    match container {
        "ogg" => Box::new(OggReader::owning(source)),
        "mpegts" => Box::new(MpegTsReader::owning(source)),
        _ => Box::new(MatroskaReader::owning(source)),
    }
}

impl StreamPackets {
    fn new(container: &'static str, bytes: Bytes, wanted: Option<u32>) -> StreamPackets {
        let reader = demuxer(container, &bytes);
        StreamPackets {
            container,
            coding: None,
            beside: Beside::default(),
            notes: Vec::new(),
            bytes,
            reader,
            catch: Catch {
                wanted,
                ..Catch::default()
            },
            ended: false,
            steps: 0,
            passed: 0,
            tail: None,
            last_page: None,
            serials: None,
            timescale: 1,
            rate: 1,
            track_id: 0,
            delay: 0,
            landing: jump::Landing::default(),
            paging: pages::Paging::default(),
        }
    }

    /// One unit of the file: what it completes lands in `catch`. A step
    /// that waits for bytes is taken again whole.
    fn step(&mut self) -> Result<(), DecodeError> {
        if self.ended {
            return Ok(());
        }
        let more = self.reader.step(&mut self.catch);
        let more = self.settle(more)?;
        if !more {
            let ended = self.reader.end(&mut self.catch);
            self.settle(ended)?;
            self.ended = true;
            let notes = self.reader.take_notes();
            for said in notes.losses.into_iter().chain(notes.warnings) {
                if !self.notes.contains(&said) {
                    self.notes.push(said);
                }
            }
        }
        Ok(())
    }

    /// A step that came back whole while a read waited passed over the
    /// wait; otherwise what was fed for the step is let go.
    fn settle<T>(&mut self, result: Result<T, stream::MediaError>) -> Result<T, DecodeError> {
        let value = result?;
        let window = self.bytes.window();
        let mut window = window.borrow_mut();
        if window.waits() {
            return Err(DecodeError::Io(io::Error::other(
                "a read that waited for more of the file was passed over",
            )));
        }
        window.progress();
        Ok(value)
    }

    /// The serial numbers of the streams that begin an Ogg file: those
    /// of its first pages that say they begin one.
    fn ogg_serials(&mut self) -> Result<Vec<u32>, DecodeError> {
        if let Some(serials) = &self.serials {
            return Ok(serials.clone());
        }
        let length = self.bytes.length();
        let mut head = vec![0u8; length.min(OGG_HEAD_BYTES) as usize];
        self.bytes.sparing(Some(OGG_HEAD_BYTES));
        let read = self.bytes.read_at(0, &mut head);
        self.bytes.sparing(None);
        let read = read?;
        head.truncate(read);
        let mut serials = Vec::new();
        let mut at = 0usize;
        while let Some(page) = head.get(at..at + 27) {
            let beginning = page[5] & 2 != 0;
            if &page[..4] != b"OggS" || !beginning {
                break;
            }
            serials.push(u32::from_le_bytes([page[14], page[15], page[16], page[17]]));
            let segments = usize::from(page[26]);
            let Some(table) = head.get(at + 27..at + 27 + segments) else {
                break;
            };
            let body: usize = table.iter().map(|size| usize::from(*size)).sum();
            at += 27 + segments + body;
        }
        self.bytes.progress();
        self.serials = Some(serials.clone());
        Ok(serials)
    }

    /// The last granule position in an Ogg file of one stream: its
    /// length in frames, read from the last page; `None` too when the
    /// last page is of a stream that did not begin the file (a chain).
    fn ogg_tail(&mut self) -> Result<Option<u64>, DecodeError> {
        if let Some(tail) = self.tail {
            return Ok(tail);
        }
        let last = match self.last_page {
            Some(last) => last,
            None => {
                let last = self.ogg_last_page()?;
                self.last_page = Some(last);
                last
            }
        };
        let serials = self.ogg_serials()?;
        // A chain's last position counts from its last link's start.
        let last = last
            .filter(|(_, serial)| serials.contains(serial))
            .map(|(granule, _)| granule);
        self.tail = Some(last);
        Ok(last)
    }

    /// The position and serial number of an Ogg file's last page that
    /// has a position.
    fn ogg_last_page(&mut self) -> Result<Option<(u64, u32)>, DecodeError> {
        let length = self.bytes.length();
        let from = length.saturating_sub(OGG_TAIL_BYTES);
        let mut end = vec![0u8; (length - from) as usize];
        self.bytes.sparing(Some(OGG_TAIL_BYTES));
        let read = self.bytes.read_at(from, &mut end);
        self.bytes.sparing(None);
        read?;
        let mut last = None;
        let mut at = 0;
        while let Some(found) = end
            .get(at..)
            .and_then(|rest| rest.windows(4).position(|window| window == b"OggS"))
        {
            let page = at + found;
            if let Some(field) = end.get(page + 6..page + 18) {
                let granule = i64::from_le_bytes([
                    field[0], field[1], field[2], field[3], field[4], field[5], field[6], field[7],
                ]);
                let serial = u32::from_le_bytes([field[8], field[9], field[10], field[11]]);
                if granule >= 0 {
                    last = Some((granule as u64, serial));
                }
            }
            at = page + 4;
        }
        self.bytes.progress();
        Ok(last)
    }
}

impl StreamPackets {
    /// The frames an Ogg Vorbis stream's first page says to cut from
    /// its start: the first packet's time, when it is before zero.
    fn ogg_start_cut(&mut self) -> Result<u64, DecodeError> {
        // The first packet of the track may come after the header (a
        // file whose other stream's data comes first).
        let mut steps = 0;
        while self.catch.queue.is_empty() && !self.ended && steps < MAX_HEADER_STEPS {
            self.step()?;
            steps += 1;
        }
        let first = self.catch.queue.front().map_or(0, |queued| queued.pts);
        Ok(first.min(0).unsigned_abs())
    }

    /// The frames to cut from the start of a link a packet begins: its
    /// pre-skip (Opus), or what its first page says (Vorbis).
    fn link_cut(&self, queued: &Queued) -> u64 {
        let Some(headers) = &queued.restart else {
            return 0;
        };
        match self.coding {
            Some(Coding::Opus) => opus_pre_skip(headers).unwrap_or(0),
            Some(Coding::Vorbis) => queued.pts.min(0).unsigned_abs(),
            _ => 0,
        }
    }
}

impl Packets for StreamPackets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        while self.catch.header.is_none() {
            if self.ended {
                return Err(DecodeError::NotAudio(
                    "the file ends before it says what it holds".to_string(),
                ));
            }
            if self.steps >= MAX_HEADER_STEPS {
                return Err(DecodeError::damaged(
                    "the file's description is longer than any real file's",
                ));
            }
            self.step()?;
            self.steps += 1;
        }
        let Some(header) = &self.catch.header else {
            return Err(DecodeError::damaged("the file was not described"));
        };
        let Some(index) = self.catch.track else {
            return Err(chosen(&self.catch.audio, self.catch.wanted)
                .err()
                .unwrap_or_else(|| DecodeError::damaged("the file was not described")));
        };
        let mut left = Vec::new();
        for (other, track) in header.tracks.iter().enumerate() {
            if other == index {
                continue;
            }
            let kind = match track.kind {
                stream::Kind::Audio => "audio",
                stream::Kind::Video => "video",
                _ => "subtitle",
            };
            let codec = stream::bridge::shared_codec(&track.codec);
            left.push(left_out(kind, codec.name()));
        }
        if !header.chapters.is_empty() {
            left.push("the chapters are dropped".to_string());
        }
        let (mut metadata, attached) = header.pictures_as_tags();
        if !attached.is_empty() {
            let names = attached.iter().map(|attachment| attachment.name.as_str());
            left.push(media::said::attachments_left_out(names));
        }
        // The track's own tags beside the file's, but for those that
        // say how the track was coded and stored where it was.
        let untagged = metadata.tags.is_empty();
        for tag in &header.tracks[index].tags {
            let of_content =
                media::carried::track_tag_crosses(&tag.key) && tag.key.name() != "ENCODER";
            if untagged || of_content {
                metadata.add(tag.key.clone(), tag.value.clone());
            }
        }
        self.beside = Beside {
            metadata,
            left_out: left,
        };
        let single = header.tracks.len() == 1;
        let duration = header.duration;
        let track = header.tracks[index].clone();
        let audio = track.audio.unwrap_or_default();
        let coding = match &track.codec {
            stream::Codec::Flac => Coding::Flac,
            stream::Codec::Mp3 => Coding::Mp3,
            stream::Codec::Aac => Coding::Aac { adts: false },
            stream::Codec::Alac => Coding::Alac,
            stream::Codec::Vorbis => Coding::Vorbis,
            stream::Codec::Opus => Coding::Opus,
            stream::Codec::Other(id) if id == "A_PCM/INT/LIT" => pcm(audio.bit_depth, false, false),
            stream::Codec::Other(id) if id == "A_PCM/INT/BIG" => pcm(audio.bit_depth, false, true),
            stream::Codec::Other(id) if id == "A_PCM/FLOAT/IEEE" => {
                pcm(audio.bit_depth, true, false)
            }
            other => {
                let shared = stream::bridge::shared_codec(other);
                Coding::Other(host_name(shared.name()).to_string())
            }
        };
        let mut track = track;
        // An AAC setup that leaves band replication to the stream is
        // settled by the first packet, read ahead (it stays queued).
        if matches!(coding, Coding::Aac { .. }) && aac_unsettled(&track.private) {
            let mut steps = 0u32;
            while self.catch.queue.is_empty() && !self.ended && steps < MAX_HEADER_STEPS {
                self.step()?;
                steps += 1;
            }
            if let Some(queued) = self.catch.queue.front() {
                track.private = aac_settled(&track.private, &queued.data, false);
            }
        }
        let stated = audio.sample_rate.round().clamp(0.0, f64::from(u32::MAX)) as u32;
        // The decoder's rate, which times are counted in: Opus decodes
        // at 48 kHz, HE-AAC at twice its core's rate.
        let sample_rate = decoded_rate(&coding, &track.private).unwrap_or(stated);
        let rate = u64::from(sample_rate.max(1));
        // Opus's pre-skip is the decoder's lead in Ogg and Matroska
        // alike, as the conversion drops it; Matroska's codec delay
        // states it again.
        let lead = match coding {
            Coding::Opus => opus_pre_skip(&track.private).unwrap_or(0),
            // ffmpeg states a codec delay for Vorbis that is its own
            // decoder's (whose first packet gives a half block); ours
            // gives nothing for the first packet, as libvorbis does.
            // In Ogg, a first page whose position is less than the
            // frames its packets decode to says to cut the difference
            // from the start, as libvorbis does.
            Coding::Vorbis if self.container == "ogg" => self.ogg_start_cut()?,
            Coding::Vorbis => 0,
            // Nanoseconds to the nearest frame: a delay of 1024 frames
            // is stated as 23,219,955 ns or as 23,219,954.
            _ => rescale(
                track.codec_delay.saturating_add(500_000_000 / rate),
                1_000_000_000,
                rate,
            ),
        };
        let mut frames = flac_frames(&coding, &track.private);
        if frames.is_none() && self.container == "ogg" && single {
            // An Ogg page's position counts the stream's frames (at
            // 48 kHz for Opus) from before the pre-skip, and a Vorbis
            // stream's from after what its start cut.
            let origin = match coding {
                Coding::Opus => lead,
                _ => 0,
            };
            frames = self
                .ogg_tail()?
                .map(|granule| granule.saturating_sub(origin).min(u64::MAX / 2));
        }
        self.timescale = u64::from(track.timescale.max(1));
        self.rate = rate;
        self.track_id = track.id;
        self.coding = Some(coding.clone());
        self.delay = track.codec_delay;
        let mut duration = duration.map(|nanoseconds| nanoseconds as f64 / 1e9);
        // A Matroska file's Duration is the segment's, in its timestamp
        // scale (a millisecond as ffmpeg writes it) and counting the
        // last block's whole length: the frames it makes are not what
        // the packets decode to (an hour of AAC said 54 frames more), so
        // they are said to be an estimate.
        let estimated = frames.is_none() && duration.is_some() && self.container != "mpegts";
        if duration.is_none() && frames.is_none() && self.container == "mpegts" {
            duration = self.times_duration()?;
        }
        Ok(Described {
            container: self.container,
            coding,
            private: track.private,
            sample_rate,
            channels: audio.channels,
            bits: Some(audio.bit_depth).filter(|bits| *bits > 0),
            lead,
            frames,
            duration,
            estimated,
            start_us: None,
        })
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        if self.container == "ogg" {
            self.land_on_page(frame, decoder)?;
        } else {
            self.land(frame, decoder)?;
        }
        // Packets are passed over while the one after the warm-up ones
        // still ends before the frame asked for.
        let warmup = decoder.warmup() as usize;
        loop {
            while self.catch.queue.len() <= warmup && !self.ended {
                self.step()?;
            }
            if self.catch.queue.len() <= warmup {
                break;
            }
            // A packet that starts a link is never passed over: the
            // decoder is made again there.
            let starts_link = self
                .catch
                .queue
                .iter()
                .take(warmup + 1)
                .any(|queued| queued.restart.is_some());
            if starts_link {
                break;
            }
            let lengths: Option<Vec<u64>> = self
                .catch
                .queue
                .iter()
                .take(warmup + 1)
                .map(|queued| decoder.frames_in(&queued.data).map(u64::from))
                .collect();
            // A packet that does not say how long it is: decoding goes
            // on from here, and the reading cuts what is before.
            let Some(lengths) = lengths else {
                break;
            };
            let ahead: u64 = lengths.iter().sum();
            if self.passed + ahead > frame {
                break;
            }
            self.catch.queue.pop_front();
            self.passed += lengths.first().copied().unwrap_or(0);
        }
        Ok(self.passed)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        while self.catch.queue.is_empty() && !self.ended {
            self.step()?;
        }
        let (timescale, rate) = (self.timescale, self.rate);
        let Some(queued) = self.catch.queue.front() else {
            return Ok(None);
        };
        let trim_start = self.link_cut(queued);
        Ok(Some(Packet {
            data: &queued.data,
            open: false,
            // To the nearest frame: Matroska's nanoseconds are a whole
            // number of frames rounded, down or up as the muxer does it.
            trim_end: rescale(
                queued.discard.saturating_add(timescale / rate.max(1) / 2),
                timescale,
                rate,
            ),
            restart: queued.restart.as_deref(),
            trim_start,
        }))
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        self.catch.queue.pop_front();
        Ok(())
    }

    fn beside(&self) -> Beside {
        self.beside.clone()
    }

    fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }
}
