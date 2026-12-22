//! Audio elementary streams: AAC in ADTS, MPEG audio (layers I to III),
//! AC-3 and E-AC-3. Each is a run of frames behind headers that state
//! the frame's length; a PES packet holds any number of them and a frame
//! may lie across two. The frames are cut apart and timed by counting
//! samples from the last PES packet's time.

use super::bits::BitReader;
use super::{Config, Frame, Output, TIMESCALE};
use crate::media::stream::{Audio, Codec, Notes, rescale};

/// Which family of headers a stream's frames have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Family {
    Adts,
    MpegAudio,
    /// AC-3 and E-AC-3, which share a sync word and are told apart by
    /// the header's `bsid`.
    Ac3,
}

/// What a frame is coded with, as far as its header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    /// AAC, with the two bytes of its AudioSpecificConfig.
    Aac([u8; 2]),
    MpegLayer(u8),
    Ac3,
    Eac3,
}

/// One frame's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    /// The whole frame, header included.
    bytes: usize,
    /// The bytes at the frame's start that are not part of the packet:
    /// the ADTS header, which MP4 and Matroska do not store.
    strip: usize,
    samples: u32,
    sample_rate: u32,
    channels: u16,
    coding: Coding,
    /// A frame that belongs with the one before it: a dependent or a
    /// further substream of E-AC-3.
    attached: bool,
    /// An ADTS frame of several raw data blocks, which is not one AAC
    /// frame.
    compound: bool,
}

/// The bytes and samples of the ADTS or MPEG audio frame `bytes` start
/// with, when they start with a whole one.
pub(super) fn audio_frame(bytes: &[u8]) -> Option<(usize, u32)> {
    [parse_adts(bytes), parse_mpeg_audio(bytes)]
        .into_iter()
        .find_map(|parsed| match parsed {
            Parsed::Frame(header) if header.bytes > 0 && header.bytes <= bytes.len() => {
                Some((header.bytes, header.samples))
            }
            _ => None,
        })
}

impl Header {
    /// Whether `other` can follow this frame in one stream.
    fn agrees(&self, other: &Header) -> bool {
        let same_coding = match (self.coding, other.coding) {
            (Coding::Aac(_), Coding::Aac(_)) => true,
            (mine, theirs) => mine == theirs,
        };
        same_coding && self.sample_rate == other.sample_rate
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parsed {
    Frame(Header),
    /// Too few bytes to tell.
    Short,
    Invalid,
}

const ADTS_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// An ADTS header (ISO/IEC 13818-7, 6.2): seven bytes, nine with a CRC.
fn parse_adts(bytes: &[u8]) -> Parsed {
    let Some(header) = bytes.get(..7) else {
        return Parsed::Short;
    };
    // Twelve bits of sync, then the layer, which is zero.
    if header[0] != 0xFF || header[1] & 0xF6 != 0xF0 {
        return Parsed::Invalid;
    }
    let has_crc = header[1] & 1 == 0;
    let profile = header[2] >> 6;
    let rate_index = (header[2] >> 2) & 0x0F;
    let channel_code = ((header[2] & 1) << 2) | (header[3] >> 6);
    let length = (usize::from(header[3] & 3) << 11)
        | (usize::from(header[4]) << 3)
        | usize::from(header[5] >> 5);
    let blocks = u32::from(header[6] & 3) + 1;
    let strip = if has_crc { 9 } else { 7 };
    let Some(&sample_rate) = ADTS_RATES.get(usize::from(rate_index)) else {
        return Parsed::Invalid;
    };
    // A frame of no more than its header holds nothing.
    if length <= strip {
        return Parsed::Invalid;
    }
    // The AudioSpecificConfig: five bits of object type, four of the
    // rate's index, four of the channel configuration.
    let object_type = profile + 1;
    let config = [
        (object_type << 3) | (rate_index >> 1),
        (rate_index << 7) | (channel_code << 3),
    ];
    Parsed::Frame(Header {
        bytes: length,
        strip,
        samples: 1024 * blocks,
        sample_rate,
        channels: if channel_code == 7 {
            8
        } else {
            u16::from(channel_code)
        },
        coding: Coding::Aac(config),
        attached: false,
        compound: blocks > 1,
    })
}

/// Kilobits a second for each bit rate index, by version and layer.
const MPEG1_RATES: [[u32; 15]; 3] = [
    [
        0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
    ],
    [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
    ],
    [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ],
];
const MPEG2_RATES: [[u32; 15]; 3] = [
    [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
    ],
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
];

/// An MPEG audio header (ISO/IEC 11172-3, 2.4.1): four bytes.
fn parse_mpeg_audio(bytes: &[u8]) -> Parsed {
    let Some(header) = bytes.get(..4) else {
        return Parsed::Short;
    };
    if header[0] != 0xFF || header[1] & 0xE0 != 0xE0 {
        return Parsed::Invalid;
    }
    // Version: 3 is MPEG-1, 2 is MPEG-2, 0 is "2.5"; 1 is reserved.
    let version = (header[1] >> 3) & 3;
    let layer = 4 - ((header[1] >> 1) & 3);
    let rate_index = usize::from(header[2] >> 4);
    let frequency_index = (header[2] >> 2) & 3;
    let padding = usize::from((header[2] >> 1) & 1);
    if version == 1 || layer == 4 || frequency_index == 3 {
        return Parsed::Invalid;
    }
    let table = if version == 3 {
        &MPEG1_RATES
    } else {
        &MPEG2_RATES
    };
    let bit_rate = table
        .get(usize::from(layer) - 1)
        .and_then(|row| row.get(rate_index))
        .copied()
        .unwrap_or(0);
    // Index zero is the free format, whose frame length no header says.
    if bit_rate == 0 {
        return Parsed::Invalid;
    }
    let base_rate = [44_100u32, 48_000, 32_000][usize::from(frequency_index)];
    let sample_rate = match version {
        3 => base_rate,
        2 => base_rate / 2,
        _ => base_rate / 4,
    };
    let low_rate = version != 3;
    let samples = match (layer, low_rate) {
        (1, _) => 384,
        (3, true) => 576,
        _ => 1152,
    };
    // A frame is its samples at the bit rate, in bytes (layer I counts
    // in four-byte slots).
    let bits_a_second = bit_rate as usize * 1000;
    let length = if layer == 1 {
        (12 * bits_a_second / sample_rate as usize + padding) * 4
    } else {
        samples as usize / 8 * bits_a_second / sample_rate as usize + padding
    };
    Parsed::Frame(Header {
        bytes: length,
        strip: 0,
        samples,
        sample_rate,
        channels: if header[3] >> 6 == 3 { 1 } else { 2 },
        coding: Coding::MpegLayer(layer),
        attached: false,
        compound: false,
    })
}

/// Kilobits a second for each pair of AC-3 frame size codes.
const AC3_RATES: [usize; 19] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
];

/// The full-range channels of each AC-3 audio coding mode.
const AC3_CHANNELS: [u16; 8] = [2, 1, 2, 3, 3, 4, 4, 5];

/// The bytes of an AC-3 or E-AC-3 frame the fields read here lie in.
const AC3_HEADER_BYTES: usize = 8;

/// An AC-3 (ATSC A/52, 5.3) or E-AC-3 (annex E) frame's start.
fn parse_ac3(bytes: &[u8]) -> Parsed {
    let Some(header) = bytes.get(..AC3_HEADER_BYTES) else {
        return Parsed::Short;
    };
    if header[..2] != [0x0B, 0x77] {
        return Parsed::Invalid;
    }
    let stream_identification = header[5] >> 3;
    let parsed = match stream_identification {
        0..=10 => parse_ac3_frame(header, stream_identification),
        11..=16 => parse_eac3_frame(header),
        _ => None,
    };
    parsed.map_or(Parsed::Invalid, Parsed::Frame)
}

fn parse_ac3_frame(header: &[u8], stream_identification: u8) -> Option<Header> {
    let rate_code = header[4] >> 6;
    let size_code = usize::from(header[4] & 0x3F);
    let bit_rate = *AC3_RATES.get(size_code >> 1)?;
    let (base_rate, words) = match rate_code {
        0 => (48_000u32, bit_rate * 2),
        1 => (44_100, 320 * bit_rate / 147 + (size_code & 1)),
        2 => (32_000, bit_rate * 3),
        _ => return None,
    };
    let mut reader = BitReader::new(header.get(6..)?);
    let mode = reader.bits(3)? as usize;
    // Mix levels, present by the mode, lie before the LFE flag.
    if mode & 1 != 0 && mode != 1 {
        reader.skip(2)?;
    }
    if mode & 4 != 0 {
        reader.skip(2)?;
    }
    if mode == 2 {
        reader.skip(2)?;
    }
    let low_frequency = reader.bits(1)? as u16;
    // Identifications 9 and 10 halve and quarter the sample rate.
    let shift = stream_identification.saturating_sub(8);
    Some(Header {
        bytes: words * 2,
        strip: 0,
        samples: 1536,
        sample_rate: base_rate >> shift,
        channels: AC3_CHANNELS.get(mode)? + low_frequency,
        coding: Coding::Ac3,
        attached: false,
        compound: false,
    })
}

fn parse_eac3_frame(header: &[u8]) -> Option<Header> {
    let mut reader = BitReader::new(header.get(2..)?);
    let stream_type = reader.bits(2)?;
    let substream = reader.bits(3)?;
    let words = reader.bits(11)? as usize + 1;
    let rate_code = reader.bits(2)? as usize;
    let (sample_rate, blocks) = if rate_code == 3 {
        let half_rate = *[24_000u32, 22_050, 16_000].get(reader.bits(2)? as usize)?;
        (half_rate, 6)
    } else {
        let blocks = [1u32, 2, 3, 6][reader.bits(2)? as usize];
        ([48_000u32, 44_100, 32_000][rate_code], blocks)
    };
    let mode = reader.bits(3)? as usize;
    let low_frequency = reader.bits(1)? as u16;
    if stream_type == 3 {
        return None;
    }
    Some(Header {
        bytes: words * 2,
        strip: 0,
        samples: blocks * 256,
        sample_rate,
        channels: AC3_CHANNELS.get(mode)? + low_frequency,
        coding: Coding::Eac3,
        attached: stream_type == 1 || substream != 0,
        compound: false,
    })
}

/// Cuts one stream's bytes into frames.
pub(super) struct Framer {
    family: Family,
    /// The bytes not yet made into frames: the tail of the PES packets
    /// so far.
    carry: Vec<u8>,
    /// Where in `carry` the newest PES packet's payload starts, and its
    /// time: the time of the first frame that starts at or after there.
    fresh: Option<(usize, i64)>,
    /// Where in `carry` the newest PES packet's payload starts, with or
    /// without a time: a frame that starts before it began in an
    /// earlier packet.
    joined: usize,
    /// The time samples are counted from, and the samples since.
    anchor: Option<i64>,
    samples: u64,
    /// Whether the last frame ended where this one starts: a header
    /// alone is then trusted.
    synced: bool,
    /// The first frame's header: the stream's shape.
    first: Option<Header>,
    lost_sync_warned: bool,
}

impl Framer {
    pub(super) fn new(family: Family) -> Framer {
        Framer {
            family,
            carry: Vec::new(),
            fresh: None,
            joined: 0,
            anchor: None,
            samples: 0,
            synced: false,
            first: None,
            lost_sync_warned: false,
        }
    }

    fn parse(&self, at: usize) -> Parsed {
        let bytes = self.carry.get(at..).unwrap_or(&[]);
        match self.family {
            Family::Adts => parse_adts(bytes),
            Family::MpegAudio => parse_mpeg_audio(bytes),
            Family::Ac3 => parse_ac3(bytes),
        }
    }

    /// Forgets the bytes held: packets were lost, and what comes next
    /// does not continue them.
    pub(super) fn reset(&mut self) {
        self.carry.clear();
        self.fresh = None;
        self.joined = 0;
        self.anchor = None;
        self.synced = false;
    }

    /// Whether what is held of the stream starts in the PES packet
    /// last taken (or nothing is held), not in one before it.
    pub(super) fn holds_newest_only(&self) -> bool {
        self.joined == 0
    }

    /// One PES packet's payload, whose first frame is heard at `pts`.
    pub(super) fn unit(
        &mut self,
        payload: &[u8],
        pts: Option<i64>,
        output: &mut Output,
        notes: &mut Notes,
    ) {
        self.fresh = pts.map(|pts| (self.carry.len(), pts));
        self.joined = self.carry.len();
        self.carry.extend_from_slice(payload);
        self.run(false, output, notes);
    }

    /// The end of the stream: what is held is all there will be.
    pub(super) fn flush(&mut self, output: &mut Output, notes: &mut Notes) {
        self.joined = self.carry.len();
        self.run(true, output, notes);
        self.carry.clear();
        self.joined = 0;
    }

    /// Where the frame at `at` ends, with the frames attached to it;
    /// `Short` when more bytes are needed to tell, `Invalid` when what
    /// is at `at` is not a frame of this stream.
    fn measure(&self, at: usize, header: &Header, last: bool) -> Result<usize, Parsed> {
        let mut end = at + header.bytes;
        if end > self.carry.len() {
            return Err(Parsed::Short);
        }
        // Out of sync, a header is believed only when another follows
        // its frame; an E-AC-3 frame is whole only once what follows is
        // seen not to be attached to it.
        if self.synced && header.coding != Coding::Eac3 {
            return Ok(end);
        }
        loop {
            match self.parse(end) {
                Parsed::Short if last => break,
                Parsed::Short => return Err(Parsed::Short),
                Parsed::Invalid if self.synced => break,
                Parsed::Invalid => return Err(Parsed::Invalid),
                Parsed::Frame(next) if !self.synced && !header.agrees(&next) => {
                    return Err(Parsed::Invalid);
                }
                Parsed::Frame(next) if next.attached => {
                    if end + next.bytes > self.carry.len() {
                        if last {
                            break;
                        }
                        return Err(Parsed::Short);
                    }
                    end += next.bytes;
                }
                Parsed::Frame(_) => break,
            }
        }
        Ok(end)
    }

    fn run(&mut self, last: bool, output: &mut Output, notes: &mut Notes) {
        let mut at = 0;
        loop {
            if let Some((boundary, pts)) = self.fresh {
                if at >= boundary {
                    self.anchor = Some(pts);
                    self.samples = 0;
                    self.fresh = None;
                }
            }
            let header = match self.parse(at) {
                Parsed::Frame(header) => header,
                Parsed::Short => break,
                Parsed::Invalid => {
                    self.lose_sync(notes);
                    at += 1;
                    continue;
                }
            };
            let end = match self.measure(at, &header, last) {
                Ok(end) => end,
                Err(Parsed::Invalid) => {
                    self.lose_sync(notes);
                    at += 1;
                    continue;
                }
                // At the end, a header that asks for more bytes than
                // there are is a frame cut short, or no header: either
                // way a whole frame may still lie after it.
                Err(_) if last => {
                    self.synced = false;
                    at += 1;
                    continue;
                }
                Err(_) => break,
            };
            self.synced = true;
            self.emit(at, end, &header, output, notes);
            at = end;
            if output.failed.is_some() {
                break;
            }
        }
        // What is left starts a frame that is not whole yet.
        let kept = at.min(self.carry.len());
        self.carry.drain(..kept);
        self.joined = self.joined.saturating_sub(kept);
        if let Some((boundary, _)) = &mut self.fresh {
            *boundary = boundary.saturating_sub(kept);
        }
    }

    fn lose_sync(&mut self, notes: &mut Notes) {
        if self.synced && !self.lost_sync_warned {
            self.lost_sync_warned = true;
            notes.warn("bytes between audio frames that are no frame are skipped");
        }
        self.synced = false;
    }

    /// Hands on the frame in `carry[at..end]`.
    fn emit(
        &mut self,
        at: usize,
        end: usize,
        header: &Header,
        output: &mut Output,
        notes: &mut Notes,
    ) {
        if header.attached {
            // A dependent frame with none before it to belong to.
            return;
        }
        if header.compound {
            notes.lose("ADTS frames of several raw data blocks are dropped (they are not split)");
            return;
        }
        let first = match self.first {
            Some(first) => first,
            None => {
                match configuration(header) {
                    Ok(config) => output.config = Some(config),
                    Err(reason) => {
                        output.failed = Some(reason);
                        return;
                    }
                }
                self.first = Some(*header);
                *header
            }
        };
        let same_rate = first.sample_rate == header.sample_rate;
        if first.coding != header.coding || !same_rate || first.channels != header.channels {
            notes.warn("the audio changes its format mid-stream; the track keeps the first format's description");
        }
        let Some(anchor) = self.anchor else {
            notes.warn("audio frames before the stream's first time stamp are dropped");
            return;
        };
        // Times come from the count of samples, so a rate that does not
        // divide 90 000 never drifts.
        let rate = u64::from(first.sample_rate);
        let ticks = |samples: u64| {
            rescale(
                samples.min(i64::MAX as u64) as i64,
                u64::from(TIMESCALE),
                rate,
            )
        };
        let starts = ticks(self.samples);
        self.samples += u64::from(header.samples);
        let ends = ticks(self.samples);
        let Some(bytes) = self.carry.get(at + header.strip..end) else {
            return;
        };
        let start = output.data.len();
        output.data.extend_from_slice(bytes);
        output.frames.push(Frame {
            start,
            end: output.data.len(),
            pts: anchor.saturating_add(starts),
            dts: None,
            duration: Some((ends - starts).max(0) as u64),
            keyframe: true,
            carried: at < self.joined,
        });
    }
}

/// The configuration a stream's first frame gives.
fn configuration(header: &Header) -> Result<Config, String> {
    let (codec, private) = match header.coding {
        Coding::Aac(config) => (Codec::Aac, config.to_vec()),
        Coding::MpegLayer(3) => (Codec::Mp3, Vec::new()),
        Coding::MpegLayer(2) => (Codec::Mp2, Vec::new()),
        Coding::MpegLayer(_) => (Codec::Other("A_MPEG/L1".into()), Vec::new()),
        Coding::Ac3 => (Codec::Ac3, Vec::new()),
        Coding::Eac3 => (Codec::Eac3, Vec::new()),
    };
    if header.channels == 0 {
        // Channel configuration zero: the layout is in a program config
        // element inside the frames, which is not read.
        return Err(
            "the AAC stream states its channels inside its frames, which is not read".into(),
        );
    }
    Ok(Config {
        codec,
        private,
        video: None,
        audio: Some(Audio {
            sample_rate: f64::from(header.sample_rate),
            channels: header.channels,
            bit_depth: 0,
        }),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// An ADTS frame of AAC-LC at `rate_index`, stereo, with `body`.
    pub(in crate::io::mpegts) fn adts(rate_index: u8, body: &[u8]) -> Vec<u8> {
        let length = 7 + body.len();
        let mut frame = vec![
            0xFF,
            0xF1,
            0x40 | (rate_index << 2),
            0x80 | (length >> 11) as u8,
            (length >> 3) as u8,
            ((length << 5) as u8) | 0x1F,
            0xFC,
        ];
        frame.extend_from_slice(body);
        frame
    }

    fn collect(framer: &mut Framer, pieces: &[(&[u8], Option<i64>)]) -> (Output, Notes) {
        let mut output = Output::default();
        let mut notes = Notes::default();
        for (payload, pts) in pieces {
            framer.unit(payload, *pts, &mut output, &mut notes);
        }
        framer.flush(&mut output, &mut notes);
        (output, notes)
    }

    #[test]
    fn adts_headers_give_the_configuration_and_the_length() {
        let frame = adts(4, &[1, 2, 3]);
        let Parsed::Frame(header) = parse_adts(&frame) else {
            panic!("an ADTS header");
        };
        assert_eq!((header.bytes, header.strip, header.samples), (10, 7, 1024));
        assert_eq!((header.sample_rate, header.channels), (44_100, 2));
        // AAC-LC, 44.1 kHz, two channels.
        assert_eq!(header.coding, Coding::Aac([0x12, 0x10]));
        assert_eq!(parse_adts(&frame[..6]), Parsed::Short);
        // A frame of its header alone, and one of no length at all.
        assert_eq!(parse_adts(&adts(4, &[])), Parsed::Invalid);
        let mut empty = adts(4, &[1]);
        empty[3] &= 0xFC;
        empty[4] = 0;
        empty[5] &= 0x1F;
        assert_eq!(parse_adts(&empty), Parsed::Invalid);
        // A reserved sample rate.
        assert_eq!(parse_adts(&adts(13, &[1])), Parsed::Invalid);
    }

    #[test]
    fn frames_are_split_within_and_across_pes_packets() {
        let one = adts(3, &[1; 20]);
        let two = adts(3, &[2; 30]);
        let three = adts(3, &[3; 10]);
        let four = adts(3, &[4; 5]);
        // The second PES packet starts inside frame three; its time is
        // frame four's.
        let mut first = [one.clone(), two.clone()].concat();
        first.extend_from_slice(&three[..9]);
        let second = [&three[9..], &four[..]].concat();
        let mut framer = Framer::new(Family::Adts);
        let pieces: [(&[u8], Option<i64>); 2] = [(&first, Some(1000)), (&second, Some(9000))];
        let (output, notes) = collect(&mut framer, &pieces);
        assert!(notes.warnings.is_empty() && notes.losses.is_empty());
        let config = output.config.as_ref().unwrap();
        assert_eq!(config.codec, Codec::Aac);
        assert_eq!(config.private, [0x11, 0x90]);
        let times: Vec<i64> = output.frames.iter().map(|frame| frame.pts).collect();
        assert_eq!(times, [1000, 2920, 4840, 9000]);
        let bodies: Vec<&[u8]> = output
            .frames
            .iter()
            .map(|frame| output.bytes(frame))
            .collect();
        assert_eq!(bodies, [&one[7..], &two[7..], &three[7..], &four[7..]]);
        assert!(
            output
                .frames
                .iter()
                .all(|frame| frame.duration == Some(1920))
        );
    }

    #[test]
    fn times_follow_the_sample_count_without_drift() {
        // 1024 samples at 44.1 kHz are 2089.79... ticks.
        let frame = adts(4, &[7; 8]);
        let payload = frame.repeat(441);
        let mut framer = Framer::new(Family::Adts);
        let pieces: [(&[u8], Option<i64>); 1] = [(&payload, Some(0))];
        let (output, _) = collect(&mut framer, &pieces);
        assert_eq!(output.frames.len(), 441);
        assert_eq!(output.frames[1].pts, 2090);
        assert_eq!(output.frames[2].pts, 4180);
        // 440 frames are 450 560 samples: 919 510.2 ticks.
        assert_eq!(output.frames[440].pts, 919_510);
        let total: u64 = output
            .frames
            .iter()
            .filter_map(|frame| frame.duration)
            .sum();
        assert_eq!(total, 921_600);
    }

    #[test]
    fn damage_between_frames_is_passed_and_a_cut_frame_is_dropped() {
        let frame = adts(3, &[5; 12]);
        let mut payload = vec![0xFF, 0xF1, 0x00];
        payload.extend_from_slice(&frame);
        payload.extend_from_slice(&frame);
        payload.extend_from_slice(&[0xFF, 0xF1, 0x4C, 0x80, 0x00, 0x1F, 0xFC, 9, 9]);
        payload.extend_from_slice(&frame);
        payload.extend_from_slice(&frame[..10]);
        let mut framer = Framer::new(Family::Adts);
        let pieces: [(&[u8], Option<i64>); 1] = [(&payload, Some(0))];
        let (output, notes) = collect(&mut framer, &pieces);
        assert_eq!(output.frames.len(), 3);
        assert_eq!(notes.warnings.len(), 1);
    }

    #[test]
    fn a_frame_cut_short_does_not_hide_the_frames_after_it() {
        // A header in step that claims 8191 bytes the stream never
        // brings: at the end, the frames behind it are still found.
        let frame = adts(3, &[5; 12]);
        let mut claim = adts(3, &[0x21; 10]);
        claim[3] |= 3;
        claim[4] = 0xFF;
        claim[5] |= 0xE0;
        let payload = [frame.repeat(2), claim, frame.repeat(2)].concat();
        let mut framer = Framer::new(Family::Adts);
        let pieces: [(&[u8], Option<i64>); 1] = [(&payload, Some(0))];
        let (output, notes) = collect(&mut framer, &pieces);
        assert_eq!(output.frames.len(), 4);
        assert!(notes.warnings.is_empty());
    }

    #[test]
    fn frames_without_a_time_are_dropped() {
        let frame = adts(3, &[5; 12]);
        let payload = frame.repeat(2);
        let mut framer = Framer::new(Family::Adts);
        let pieces: [(&[u8], Option<i64>); 2] = [(&payload, None), (&payload, Some(50))];
        let (output, notes) = collect(&mut framer, &pieces);
        assert_eq!(output.frames.len(), 2);
        assert_eq!(output.frames[0].pts, 50);
        assert_eq!(notes.warnings.len(), 1);
    }

    #[test]
    fn mpeg_audio_headers_give_layer_rate_and_length() {
        // MPEG-1 layer III, 128 kb/s, 44.1 kHz, padded, joint stereo.
        let Parsed::Frame(layer3) = parse_mpeg_audio(&[0xFF, 0xFB, 0x92, 0x64]) else {
            panic!("an MPEG audio header");
        };
        assert_eq!(
            (layer3.bytes, layer3.samples, layer3.sample_rate),
            (418, 1152, 44_100)
        );
        assert_eq!((layer3.coding, layer3.channels), (Coding::MpegLayer(3), 2));
        // MPEG-1 layer II, 192 kb/s, 48 kHz, mono.
        let Parsed::Frame(layer2) = parse_mpeg_audio(&[0xFF, 0xFD, 0xA4, 0xC0]) else {
            panic!("an MPEG audio header");
        };
        assert_eq!(
            (layer2.bytes, layer2.samples, layer2.channels),
            (576, 1152, 1)
        );
        assert_eq!(layer2.coding, Coding::MpegLayer(2));
        // MPEG-2 layer III, 64 kb/s, 24 kHz: 576 samples a frame.
        let Parsed::Frame(low) = parse_mpeg_audio(&[0xFF, 0xF3, 0x84, 0x00]) else {
            panic!("an MPEG audio header");
        };
        assert_eq!(
            (low.bytes, low.samples, low.sample_rate),
            (192, 576, 24_000)
        );
        // Free format, a bad bit rate, a reserved rate, layer and version.
        for header in [
            [0xFF, 0xFB, 0x02, 0],
            [0xFF, 0xFB, 0xF2, 0],
            [0xFF, 0xFB, 0x9C, 0],
            [0xFF, 0xF9, 0x90, 0],
            [0xFF, 0xEB, 0x90, 0],
        ] {
            assert_eq!(parse_mpeg_audio(&header), Parsed::Invalid);
        }
    }

    /// An AC-3 frame's first eight bytes: 48 kHz, 192 kb/s, 3/2 with
    /// LFE.
    const AC3_HEADER: [u8; 8] = [0x0B, 0x77, 0, 0, 0x14, 0x40, 0xEB, 0x00];

    #[test]
    fn ac3_headers_give_rate_channels_and_length() {
        let Parsed::Frame(header) = parse_ac3(&AC3_HEADER) else {
            panic!("an AC-3 header");
        };
        assert_eq!(
            (header.bytes, header.samples, header.sample_rate),
            (768, 1536, 48_000)
        );
        assert_eq!((header.channels, header.coding), (6, Coding::Ac3));
        // 44.1 kHz, 128 kb/s, the longer of the two frame sizes: 2/0.
        let Parsed::Frame(odd) = parse_ac3(&[0x0B, 0x77, 0, 0, 0x51, 0x40, 0x40, 0x00]) else {
            panic!("an AC-3 header");
        };
        assert_eq!((odd.bytes, odd.sample_rate, odd.channels), (558, 44_100, 2));
        assert_eq!(
            parse_ac3(&[0x0B, 0x77, 0, 0, 0xD4, 0x40, 0, 0]),
            Parsed::Invalid
        );
        assert_eq!(
            parse_ac3(&[0x0B, 0x77, 0, 0, 0x3F, 0x40, 0, 0]),
            Parsed::Invalid
        );
        assert_eq!(parse_ac3(&AC3_HEADER[..7]), Parsed::Short);
    }

    /// An E-AC-3 frame of `words` 16-bit words: 48 kHz, six blocks,
    /// stereo.
    fn eac3(stream_type: u8, words: usize) -> Vec<u8> {
        let size = words - 1;
        let mut frame = vec![
            0x0B,
            0x77,
            (stream_type << 6) | (size >> 8) as u8,
            size as u8,
            0x34,
            0x80,
        ];
        frame.resize(words * 2, 0xAA);
        frame
    }

    #[test]
    fn a_dependent_eac3_frame_stays_with_the_frame_before_it() {
        let Parsed::Frame(header) = parse_ac3(&eac3(0, 100)) else {
            panic!("an E-AC-3 header");
        };
        assert_eq!(
            (header.bytes, header.samples, header.sample_rate),
            (200, 1536, 48_000)
        );
        assert_eq!(
            (header.channels, header.coding, header.attached),
            (2, Coding::Eac3, false)
        );
        let lone = eac3(0, 100);
        let dependent = eac3(1, 40);
        // The dependent frame arrives in the next PES packet.
        let first = [lone.clone(), lone.clone()].concat();
        let second = [dependent.clone(), lone.clone()].concat();
        let mut framer = Framer::new(Family::Ac3);
        let pieces: [(&[u8], Option<i64>); 2] = [(&first, Some(0)), (&second, Some(5760))];
        let (output, notes) = collect(&mut framer, &pieces);
        assert!(notes.warnings.is_empty());
        let sizes: Vec<usize> = output
            .frames
            .iter()
            .map(|frame| frame.end - frame.start)
            .collect();
        assert_eq!(sizes, [200, 280, 200]);
        let times: Vec<i64> = output.frames.iter().map(|frame| frame.pts).collect();
        assert_eq!(times, [0, 2880, 5760]);
        assert_eq!(output.config.as_ref().unwrap().codec, Codec::Eac3);
    }

    #[test]
    fn an_aac_stream_without_a_channel_configuration_fails() {
        let mut frame = adts(3, &[1; 4]);
        frame[3] &= 0x3F;
        let payload = frame.repeat(2);
        let mut framer = Framer::new(Family::Adts);
        let pieces: [(&[u8], Option<i64>); 1] = [(&payload, Some(0))];
        let (output, _) = collect(&mut framer, &pieces);
        assert!(output.failed.is_some());
        assert!(output.frames.is_empty());
    }
}
