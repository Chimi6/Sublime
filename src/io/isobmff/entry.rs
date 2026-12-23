//! Sample entries: the description of a track's codec in `stsd`, read
//! into the shared model's codec and configuration and written back from
//! it. The model's configuration forms (`media::Codec`) are the payloads
//! of the boxes here, so most of this is finding or wrapping one box.

use crate::media::{Audio, Codec, MediaError, Native, Track, TrackKind, Video};

use super::boxes::{BoxWriter, Reader, boxes};
use super::colour;
use super::demux::{Described, Flavor};

/// Reads the first entry of a `stsd` payload.
pub fn read(stsd: &[u8], kind: TrackKind) -> Result<Described, MediaError> {
    let mut reader = Reader::new(stsd);
    let (stsd_version, _) = reader.full_box()?;
    let count = reader.u32()?;
    if count == 0 {
        return Err(MediaError::malformed("a track with no sample description"));
    }
    let entries = boxes(reader.rest())?;
    let Some(first) = entries.first() else {
        return Err(MediaError::malformed("a track with no sample description"));
    };
    let mut whole = BoxWriter::new();
    whole.leaf(&first.kind, first.payload);
    let entry = whole.finish();
    let fourcc = first.kind;
    if matches!(&fourcc, b"encv" | b"enca" | b"enct" | b"encs") {
        return Err(MediaError::unsupported(
            "the file is encrypted (DRM); its tracks cannot be copied",
        ));
    }
    let mut described = Described {
        codec: Codec::Unknown(format!("mp4:{}", String::from_utf8_lossy(&fourcc))),
        config: Vec::new(),
        video: None,
        audio: None,
        entry,
        frame_bytes: None,
    };
    let mut reader = Reader::new(first.payload);
    reader.skip(8)?;
    match kind {
        TrackKind::Video => read_video(&fourcc, &mut reader, &mut described)?,
        TrackKind::Audio => read_audio(&fourcc, stsd_version, &mut reader, &mut described)?,
        TrackKind::Subtitle => {
            if &fourcc == b"wvtt" {
                let header = super::text::webvtt_header(&described.entry);
                described.config = header.unwrap_or_default().to_vec();
            }
            described.codec = match &fourcc {
                b"tx3g" | b"text" => Codec::Text,
                b"wvtt" => Codec::WebVtt,
                _ => described.codec,
            };
        }
        TrackKind::Other => {}
    }
    Ok(described)
}

fn read_video(
    fourcc: &[u8; 4],
    reader: &mut Reader<'_>,
    described: &mut Described,
) -> Result<(), MediaError> {
    reader.skip(16)?;
    let width = u32::from(reader.u16()?);
    let height = u32::from(reader.u16()?);
    reader.skip(50)?;
    // Extensions after the fixed fields; an entry cut short has none.
    let children = boxes(reader.rest()).unwrap_or_default();
    let mut video = Video {
        width,
        height,
        ..Video::default()
    };
    colour::read(&children, &mut video);
    described.video = Some(video);
    let (codec, config_box): (Codec, &[u8; 4]) = match fourcc {
        b"avc1" | b"avc3" => (Codec::H264, b"avcC"),
        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => (Codec::Hevc, b"hvcC"),
        b"av01" => (Codec::Av1, b"av1C"),
        b"vp09" => (Codec::Vp9, b"vpcC"),
        b"vp08" => (Codec::Vp8, b"vpcC"),
        _ => return Ok(()),
    };
    described.codec = codec;
    if let Some(found) = children.iter().find(|found| &found.kind == config_box) {
        described.config = match fourcc {
            // A full box: the record follows its version and flags.
            b"vp09" => found.payload.get(4..).unwrap_or_default().to_vec(),
            b"vp08" => Vec::new(),
            _ => found.payload.to_vec(),
        };
    }
    Ok(())
}

fn read_audio(
    fourcc: &[u8; 4],
    stsd_version: u8,
    reader: &mut Reader<'_>,
    described: &mut Described,
) -> Result<(), MediaError> {
    let version = reader.u16()?;
    reader.skip(6)?;
    let mut channels = reader.u16()?;
    let mut bits = reader.u16()?;
    reader.skip(4)?;
    let mut sample_rate = reader.u32()? >> 16;
    let mut frame_bytes = None;
    let mut lpcm_flags = None;
    // QuickTime's longer descriptions. ISO's version 1 (in a version 1
    // `stsd`) has the short layout.
    if version == 1 && stsd_version == 0 {
        let samples_per_packet = reader.u32()?;
        reader.skip(4)?;
        let bytes_per_frame = reader.u32()?;
        reader.skip(4)?;
        if samples_per_packet > 0 && bytes_per_frame > 0 {
            frame_bytes = Some((bytes_per_frame, samples_per_packet));
        }
    } else if version == 2 && stsd_version == 0 {
        reader.skip(4)?;
        let rate = f64::from_bits(reader.u64()?);
        if rate.is_finite() && rate >= 1.0 && rate <= f64::from(u32::MAX) {
            sample_rate = rate as u32;
        }
        channels = u16::try_from(reader.u32()?).unwrap_or(u16::MAX);
        reader.skip(4)?;
        bits = u16::try_from(reader.u32()?).unwrap_or(0);
        lpcm_flags = Some(reader.u32()?);
        let bytes_per_packet = reader.u32()?;
        let frames_per_packet = reader.u32()?;
        if bytes_per_packet > 0 && frames_per_packet > 0 {
            frame_bytes = Some((bytes_per_packet, frames_per_packet));
        }
    }
    let children = boxes(reader.rest()).unwrap_or_default();
    // QuickTime nests the codec's boxes in `wave`.
    let wave = children.iter().find(|found| &found.kind == b"wave");
    let nested = match wave {
        Some(wave) => boxes(wave.payload).unwrap_or_default(),
        None => Vec::new(),
    };
    let child = |kind: &[u8; 4]| {
        children
            .iter()
            .chain(nested.iter())
            .find(|found| &found.kind == kind)
            .map(|found| found.payload)
    };
    let little_endian = child(b"enda").is_some_and(|enda| enda.ends_with(&[1]));
    let pcm = |bits: u16, float: bool, big_endian: bool| Codec::Pcm {
        bits: bits.min(64) as u8,
        float,
        big_endian,
    };
    let codec = match fourcc {
        b"mp4a" => match child(b"esds") {
            Some(esds) => {
                let (object_type, config) = read_esds(esds);
                described.config = config;
                match object_type {
                    0x69 | 0x6B => Codec::Mp3,
                    0x40 | 0x66 | 0x67 | 0x68 | 0 => Codec::Aac,
                    other => Codec::Unknown(format!("mp4:mp4a.{other:02x}")),
                }
            }
            None => Codec::Aac,
        },
        b".mp3" | b"mp3 " => Codec::Mp3,
        b"Opus" => {
            if let Some(dops) = child(b"dOps") {
                described.config = opus_head(dops);
            }
            Codec::Opus
        }
        b"fLaC" => {
            if let Some(dfla) = child(b"dfLa") {
                let mut config = b"fLaC".to_vec();
                config.extend_from_slice(dfla.get(4..).unwrap_or_default());
                described.config = config;
            }
            Codec::Flac
        }
        b"alac" => {
            if let Some(cookie) = child(b"alac") {
                described.config = cookie.get(4..).unwrap_or_default().to_vec();
            }
            Codec::Alac
        }
        b"ac-3" => {
            described.config = child(b"dac3").unwrap_or_default().to_vec();
            Codec::Ac3
        }
        b"ec-3" => {
            described.config = child(b"dec3").unwrap_or_default().to_vec();
            Codec::Eac3
        }
        b"sowt" => pcm(bits, false, false),
        b"twos" => pcm(bits, false, true),
        b"raw " | b"NONE" => pcm(bits.min(8), false, false),
        b"in24" => pcm(24, false, !little_endian),
        b"in32" => pcm(32, false, !little_endian),
        b"fl32" => pcm(32, true, !little_endian),
        b"fl64" => pcm(64, true, !little_endian),
        b"lpcm" => {
            let flags = lpcm_flags.unwrap_or(0);
            pcm(bits, flags & 1 != 0, flags & 2 != 0)
        }
        b"ipcm" | b"fpcm" => {
            // `pcmC`: version and flags, then the format flags (bit 0:
            // little-endian) and the sample size.
            let format = child(b"pcmC").unwrap_or_default();
            let little = format.get(4).is_some_and(|flags| flags & 1 != 0);
            let size = format.get(5).copied().map_or(bits, u16::from);
            pcm(size, fourcc == b"fpcm", !little)
        }
        _ => return finish_audio(described, channels, bits, sample_rate, frame_bytes),
    };
    if let Codec::Pcm { bits, .. } = codec {
        let frame = u32::from(channels) * u32::from(bits).div_ceil(8);
        if frame_bytes.is_none() && frame > 0 {
            frame_bytes = Some((frame, 1));
        }
    } else {
        // A compressed codec's packets are not all one size, whatever a
        // QuickTime description's fields say of their decoded form.
        frame_bytes = None;
    }
    described.codec = codec;
    finish_audio(described, channels, bits, sample_rate, frame_bytes)
}

fn finish_audio(
    described: &mut Described,
    channels: u16,
    bits: u16,
    sample_rate: u32,
    frame_bytes: Option<(u32, u32)>,
) -> Result<(), MediaError> {
    described.audio = Some(Audio {
        sample_rate,
        channels,
        bits,
    });
    described.frame_bytes = frame_bytes;
    Ok(())
}

/// One MPEG-4 descriptor: its tag and payload, and what follows it.
fn descriptor(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, mut rest) = data.split_first()?;
    let mut length = 0usize;
    for _ in 0..4 {
        let (&byte, after) = rest.split_first()?;
        rest = after;
        length = length << 7 | usize::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            break;
        }
    }
    let length = length.min(rest.len());
    Some((tag, &rest[..length], &rest[length..]))
}

/// An `esds` payload's object type and decoder configuration; zero and
/// nothing where it has none.
fn read_esds(esds: &[u8]) -> (u8, Vec<u8>) {
    let none = (0, Vec::new());
    let Some((0x03, stream, _)) = descriptor(esds.get(4..).unwrap_or_default()) else {
        return none;
    };
    let Some(&flags) = stream.get(2) else {
        return none;
    };
    let mut skip = 3;
    if flags & 0x80 != 0 {
        skip += 2;
    }
    if flags & 0x40 != 0 {
        skip += 1 + usize::from(stream.get(skip).copied().unwrap_or(0));
    }
    if flags & 0x20 != 0 {
        skip += 2;
    }
    let mut rest = stream.get(skip..).unwrap_or_default();
    while let Some((tag, payload, after)) = descriptor(rest) {
        if tag == 0x04 {
            let object_type = payload.first().copied().unwrap_or(0);
            let mut inner = payload.get(13..).unwrap_or_default();
            while let Some((tag, config, after)) = descriptor(inner) {
                if tag == 0x05 {
                    return (object_type, config.to_vec());
                }
                inner = after;
            }
            return (object_type, Vec::new());
        }
        rest = after;
    }
    none
}

fn descriptor_into(out: &mut Vec<u8>, tag: u8, payload: &[u8]) {
    out.push(tag);
    let length = payload.len().min(0x0FFF_FFFF);
    for shift in [21, 14, 7] {
        if length >> shift != 0 {
            out.push((length >> shift) as u8 & 0x7F | 0x80);
        }
    }
    out.push(length as u8 & 0x7F);
    out.extend_from_slice(&payload[..length]);
}

/// An `esds` payload for `config` of the object type given.
fn write_esds(object_type: u8, config: &[u8]) -> Vec<u8> {
    let mut decoder = vec![object_type, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    if !config.is_empty() {
        descriptor_into(&mut decoder, 0x05, config);
    }
    let mut stream = vec![0, 0, 0];
    descriptor_into(&mut stream, 0x04, &decoder);
    descriptor_into(&mut stream, 0x06, &[2]);
    let mut esds = vec![0, 0, 0, 0];
    descriptor_into(&mut esds, 0x03, &stream);
    esds
}

/// A `dOps` payload as the `OpusHead` it describes.
fn opus_head(dops: &[u8]) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    let field = |range: std::ops::Range<usize>| dops.get(range).unwrap_or_default();
    head.push(1);
    head.push(dops.get(1).copied().unwrap_or(2));
    head.extend(field(2..4).iter().rev());
    head.extend(field(4..8).iter().rev());
    head.extend(field(8..10).iter().rev());
    head.extend_from_slice(dops.get(10..).unwrap_or_default());
    head.resize(head.len().max(19), 0);
    head
}

/// An `OpusHead` as the `dOps` payload that describes it; a stereo
/// 48 kHz default when the head is absent or short.
fn dops(head: &[u8], channels: u16) -> Vec<u8> {
    let valid = head.len() >= 19 && head.starts_with(b"OpusHead");
    if !valid {
        let channels = channels.clamp(1, 2) as u8;
        return vec![0, channels, 0x01, 0x38, 0, 0, 0xBB, 0x80, 0, 0, 0];
    }
    let mut out = vec![0, head[9]];
    out.extend(head[10..12].iter().rev());
    out.extend(head[12..16].iter().rev());
    out.extend(head[16..18].iter().rev());
    out.extend_from_slice(&head[18..]);
    out
}

/// Makes an `avc1` entry `avc3`, or an `hvc1` one `hev1`: the samples may
/// carry parameter sets of their own, beside the ones in the entry or in
/// their place. An `hvcC` record's arrays then no longer claim to hold
/// every set there is. False for an entry of another kind.
pub fn set_in_band(entry: &mut [u8]) -> bool {
    let Some(kind) = entry.get_mut(4..8) else {
        return false;
    };
    match &*kind {
        b"avc1" | b"avc3" => {
            kind.copy_from_slice(b"avc3");
            true
        }
        b"hvc1" | b"hev1" => {
            kind.copy_from_slice(b"hev1");
            // The record is the entry's first box: past the entry's
            // header and fixed fields, and its own header.
            let Some(record) = entry.get_mut(ENTRY_FIELDS + 8..) else {
                return true;
            };
            let mut at = 23usize;
            for _ in 0..record.get(22).copied().unwrap_or(0) {
                let Some(head) = record.get_mut(at..at + 3) else {
                    break;
                };
                head[0] &= 0x7F;
                let units = u16::from_be_bytes([head[1], head[2]]);
                at += 3;
                for _ in 0..units {
                    let Some(length) = record.get(at..at + 2) else {
                        return true;
                    };
                    at += 2 + usize::from(u16::from_be_bytes([length[0], length[1]]));
                }
            }
            true
        }
        _ => false,
    }
}

/// The bytes of a visual sample entry before its boxes: its header and
/// its fixed fields.
const ENTRY_FIELDS: usize = 86;

/// The sample entry for `track` in a file of `flavor`. A track that came
/// from a file of this family brings its entry (`Track::native`), copied
/// as it is where the two files describe the codec alike (`same_flavor`,
/// or any track but audio, whose descriptions differ between QuickTime
/// and ISO); otherwise the entry is built from the codec and its
/// configuration.
pub fn write(track: &Track, flavor: Flavor, same_flavor: bool) -> Result<Vec<u8>, MediaError> {
    if let Some(Native::SampleEntry(entry)) = &track.native
        && (same_flavor || track.kind != TrackKind::Audio)
    {
        // Of text, `tx3g` is the one entry both know.
        let text = track.kind == TrackKind::Subtitle && !same_flavor;
        let both = entry.get(4..8) == Some(b"tx3g");
        let webvtt = flavor == Flavor::Iso && entry.get(4..8) == Some(b"wvtt");
        if !text || both || webvtt || track.chapters {
            return Ok(entry.clone());
        }
    }
    let holds = match flavor {
        Flavor::Iso => "MP4",
        Flavor::QuickTime => "QuickTime",
    };
    let refuse = || {
        MediaError::unsupported(format!(
            "{} {} cannot be written to {holds} without re-encoding",
            track.codec.name(),
            track.kind.name()
        ))
    };
    let mut writer = BoxWriter::new();
    match track.kind {
        TrackKind::Video => {
            let (fourcc, config_box): (&[u8; 4], &[u8; 4]) = match track.codec {
                Codec::H264 => (b"avc1", b"avcC"),
                Codec::Hevc => (b"hvc1", b"hvcC"),
                Codec::Av1 => (b"av01", b"av1C"),
                Codec::Vp9 => (b"vp09", b"vpcC"),
                Codec::Vp8 => (b"vp08", b"vpcC"),
                _ => return Err(refuse()),
            };
            let video = track.video.unwrap_or_default();
            writer.open(fourcc);
            writer.zeros(6);
            writer.u16(1);
            writer.zeros(16);
            writer.u16(video.width.min(0xFFFF) as u16);
            writer.u16(video.height.min(0xFFFF) as u16);
            writer.u32(0x0048_0000);
            writer.u32(0x0048_0000);
            writer.u32(0);
            writer.u16(1);
            writer.zeros(32);
            writer.u16(0x0018);
            writer.u16(0xFFFF);
            match track.codec {
                Codec::Vp9 | Codec::Vp8 => {
                    // Profile 0, level 3.1, 8 bits 4:2:0, colour
                    // unspecified, when the source gave no record.
                    let default = [0, 31, 0x82, 2, 2, 2, 0, 0];
                    let mut record = if track.config.len() >= 6 {
                        track.config.clone()
                    } else {
                        default.to_vec()
                    };
                    colour::into_record(&mut record, video.colour);
                    writer.open_full(config_box, 1, 0);
                    writer.raw(&record);
                    writer.close();
                }
                _ => {
                    if track.config.is_empty() {
                        return Err(MediaError::malformed(format!(
                            "the {} track has no codec configuration",
                            track.codec.name()
                        )));
                    }
                    writer.leaf(config_box, &track.config);
                }
            }
            colour::write(&mut writer, &video, &track.codec, flavor);
            writer.close();
        }
        TrackKind::Audio => {
            let audio = track.audio.unwrap_or_default();
            let quicktime_wave =
                flavor == Flavor::QuickTime && matches!(track.codec, Codec::Aac | Codec::Alac);
            let (fourcc, bits): (&[u8; 4], u16) = match &track.codec {
                Codec::Aac | Codec::Mp3 => (b"mp4a", 16),
                Codec::Opus => (b"Opus", 16),
                Codec::Flac => (b"fLaC", audio.bits.max(16)),
                Codec::Alac => (b"alac", audio.bits.max(16)),
                Codec::Ac3 => (b"ac-3", 16),
                Codec::Eac3 => (b"ec-3", 16),
                Codec::Pcm { bits, float, .. } => {
                    (if *float { b"fpcm" } else { b"ipcm" }, u16::from(*bits))
                }
                _ => return Err(refuse()),
            };
            writer.open(fourcc);
            writer.zeros(6);
            writer.u16(1);
            writer.u16(u16::from(quicktime_wave));
            writer.zeros(6);
            writer.u16(audio.channels.max(1));
            writer.u16(bits);
            writer.u16(if quicktime_wave { 0xFFFE } else { 0 });
            writer.u16(0);
            // 16.16: a rate past 65535 does not fit, and readers take
            // the track's timescale or the codec's own header instead.
            let rate = if audio.sample_rate <= 0xFFFF {
                audio.sample_rate << 16
            } else {
                0
            };
            writer.u32(rate);
            if quicktime_wave {
                writer.u32(if track.codec == Codec::Aac {
                    1024
                } else {
                    4096
                });
                writer.u32(0);
                writer.u32(0);
                writer.u32(2);
                writer.open(b"wave");
                writer.leaf(b"frma", fourcc);
            }
            match &track.codec {
                Codec::Aac => {
                    if quicktime_wave {
                        writer.leaf(b"mp4a", &[0; 4]);
                    }
                    writer.leaf(b"esds", &write_esds(0x40, &track.config));
                }
                Codec::Mp3 => {
                    // Layer III of MPEG-1, or of MPEG-2, whose rates are
                    // the lower ones.
                    let object = if audio.sample_rate < 32_000 {
                        0x69
                    } else {
                        0x6B
                    };
                    writer.leaf(b"esds", &write_esds(object, &[]));
                }
                Codec::Opus => writer.leaf(b"dOps", &dops(&track.config, audio.channels)),
                Codec::Flac => {
                    let blocks = track.config.strip_prefix(b"fLaC").unwrap_or(&track.config);
                    if blocks.len() < 38 {
                        return Err(MediaError::malformed(
                            "the FLAC track has no stream description",
                        ));
                    }
                    writer.open_full(b"dfLa", 0, 0);
                    writer.raw(blocks);
                    writer.close();
                }
                Codec::Alac => {
                    if track.config.len() < 24 {
                        return Err(MediaError::malformed(
                            "the ALAC track has no codec configuration",
                        ));
                    }
                    writer.open_full(b"alac", 0, 0);
                    writer.raw(&track.config);
                    writer.close();
                }
                Codec::Ac3 if !track.config.is_empty() => writer.leaf(b"dac3", &track.config),
                Codec::Eac3 if !track.config.is_empty() => writer.leaf(b"dec3", &track.config),
                Codec::Pcm {
                    bits, big_endian, ..
                } => {
                    writer.open_full(b"pcmC", 0, 0);
                    writer.u8(u8::from(!big_endian));
                    writer.u8(*bits);
                    writer.close();
                }
                _ => {}
            }
            if quicktime_wave {
                writer.leaf(&[0; 4], &[]);
                writer.close();
            }
            writer.close();
        }
        TrackKind::Subtitle => {
            return match (&track.codec, flavor) {
                (Codec::Text, _) => Ok(super::text::timed_entry(track.forced, (0, 0), 18)),
                (Codec::WebVtt, Flavor::Iso) => Ok(super::text::webvtt_entry(&track.config)),
                _ => Err(refuse()),
            };
        }
        TrackKind::Other => return Err(refuse()),
    }
    Ok(writer.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_esds_written_reads_back() {
        let config = [0x12, 0x10];
        assert_eq!(
            read_esds(&write_esds(0x40, &config)),
            (0x40, config.to_vec())
        );
        let long = vec![7u8; 300];
        assert_eq!(read_esds(&write_esds(0x40, &long)), (0x40, long));
        assert_eq!(read_esds(&[]), (0, Vec::new()));
        assert_eq!(
            read_esds(&[0, 0, 0, 0, 3, 0x80, 0x80, 0x80]),
            (0, Vec::new())
        );
    }

    #[test]
    fn an_opus_head_survives_the_box_and_back() {
        let mut head = b"OpusHead".to_vec();
        head.extend_from_slice(&[1, 2, 0x38, 0x01, 0x80, 0xBB, 0, 0, 0, 0, 0]);
        let boxed = dops(&head, 2);
        assert_eq!(boxed, [0, 2, 0x01, 0x38, 0, 0, 0xBB, 0x80, 0, 0, 0]);
        assert_eq!(opus_head(&boxed), head);
        assert_eq!(dops(&[], 1)[1], 1);
    }

    #[test]
    fn an_entry_built_from_the_model_reads_back() {
        let mut track = Track::new(1, TrackKind::Audio, Codec::Aac, 44_100);
        track.config = vec![0x12, 0x10];
        track.audio = Some(Audio {
            sample_rate: 44_100,
            channels: 2,
            bits: 16,
        });
        for flavor in [Flavor::Iso, Flavor::QuickTime] {
            let entry = write(&track, flavor, false).unwrap();
            let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
            stsd.extend_from_slice(&entry);
            let described = read(&stsd, TrackKind::Audio).unwrap();
            assert_eq!(described.codec, Codec::Aac);
            assert_eq!(described.config, track.config);
            assert_eq!(described.audio, track.audio);
            assert_eq!(described.frame_bytes, None);
        }
        let mut video = Track::new(2, TrackKind::Video, Codec::H264, 90_000);
        video.config = vec![1, 100, 0, 31, 0xFF, 0xE0, 0];
        video.video = Some(Video {
            width: 1920,
            height: 1080,
            ..Video::default()
        });
        let entry = write(&video, Flavor::Iso, false).unwrap();
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&entry);
        let described = read(&stsd, TrackKind::Video).unwrap();
        assert_eq!(described.codec, Codec::H264);
        assert_eq!(described.config, video.config);
        assert_eq!(described.video, video.video);
        let theora = Track::new(
            3,
            TrackKind::Video,
            Codec::Unknown("mkv:V_THEORA".into()),
            1000,
        );
        assert!(write(&theora, Flavor::Iso, false).is_err());
    }

    #[test]
    fn an_entry_takes_parameter_sets_in_band() {
        let mut track = Track::new(1, TrackKind::Video, Codec::H264, 90_000);
        track.config = vec![1, 100, 0, 31, 0xFF, 0xE0, 0];
        let mut entry = write(&track, Flavor::Iso, false).unwrap();
        assert!(set_in_band(&mut entry));
        assert_eq!(entry[4..8], *b"avc3");
        track.codec = Codec::Hevc;
        track.config = vec![0; 22];
        // Two arrays that claim to be complete, of two units and one.
        track.config.extend_from_slice(&[2, 0xA0, 0, 2, 0, 1, 9, 0]);
        track
            .config
            .extend_from_slice(&[2, 8, 8, 0xA1, 0, 1, 0, 1, 7]);
        let record = track.config.len();
        for cut in 0..record {
            let mut short = track.clone();
            short.config.truncate(cut);
            if let Ok(mut entry) = write(&short, Flavor::Iso, false) {
                assert!(set_in_band(&mut entry));
            }
        }
        let mut entry = write(&track, Flavor::Iso, false).unwrap();
        assert!(set_in_band(&mut entry));
        assert_eq!(entry[4..8], *b"hev1");
        let config = &entry[entry.len() - record..];
        assert_eq!((config[23], config[33]), (0x20, 0x21));
        track.codec = Codec::Vp8;
        let mut entry = write(&track, Flavor::Iso, false).unwrap();
        assert!(!set_in_band(&mut entry));
        assert!(!set_in_band(&mut []));
    }
}
