//! Container remuxing (`mkv-remux`, `ogg-remux`) beside the Rust crates
//! that read or write the same containers. No crate remuxes Matroska
//! whole, so each mode says what it measures:
//!
//! - `mkv-demux` (`matroska-demuxer`): reads every frame of a Matroska or
//!   WebM file and adds up the bytes. Demux only: a floor for reading.
//! - `webm-tags` (`webm-iterable`): iterates every EBML element. Demux
//!   only.
//! - `webm-rewrite` (`webm-iterable`): iterates every element and writes
//!   each back with its `WebmWriter`, Segment and Clusters with size "not
//!   known" so nothing larger than a cluster is held. A copy of the
//!   elements, not a remux: the SeekHead and Cues are written as read,
//!   with the positions of the input.
//! - `ogg-remux` (`ogg`): `PacketReader` to `PacketWriter`, every packet
//!   with its stream, its page's granule position, and the page and
//!   stream ends where the input had them. A real Ogg remux.
//! - `ts-pes` (`mpeg2ts`): reads every transport packet and assembles
//!   the PES packets, adding up the bytes. Demux only.
//!
//! The reference tools (ffmpeg, mkvmerge, mkvextract) are run by the
//! pairs' scripts. A trailing `count` prints what was read, for checking
//! the mode by hand; the timed runs print nothing.

use std::fs::File;
use std::io::{BufReader, BufWriter, Write};

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    let (args, count) = match args.split_last() {
        Some((last, rest)) if last == "count" => (rest, true),
        _ => (args, false),
    };
    let summary = match (mode, args) {
        ("mkv-demux", [input]) => mkv_demux(input)?,
        ("webm-tags", [input]) => webm_tags(input)?,
        ("webm-rewrite", [input, output]) => webm_rewrite(input, output)?,
        ("ogg-remux", [input, output]) => ogg_remux(input, output)?,
        ("ts-pes", [input]) => ts_pes(input)?,
        _ => {
            return Err(
                "media modes: mkv-demux <in>, webm-tags <in>, webm-rewrite <in> <out>, ogg-remux <in> <out>, ts-pes <in> (a trailing 'count' prints what was read)"
                    .to_string(),
            );
        }
    };
    if count {
        println!("{summary}");
    }
    Ok(())
}

fn text<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

const BUFFER: usize = 1 << 16;

fn reader(input: &str) -> Result<BufReader<File>, String> {
    Ok(BufReader::with_capacity(
        BUFFER,
        File::open(input).map_err(text)?,
    ))
}

fn writer(output: &str) -> Result<BufWriter<File>, String> {
    Ok(BufWriter::with_capacity(
        BUFFER,
        File::create(output).map_err(text)?,
    ))
}

fn mkv_demux(input: &str) -> Result<String, String> {
    let mut file = matroska_demuxer::MatroskaFile::open(reader(input)?).map_err(text)?;
    let mut frame = matroska_demuxer::Frame::default();
    let (mut frames, mut bytes) = (0u64, 0u64);
    while file.next_frame(&mut frame).map_err(text)? {
        frames += 1;
        bytes += frame.data.len() as u64;
    }
    Ok(format!("{frames} frames, {bytes} bytes"))
}

fn webm_tags(input: &str) -> Result<String, String> {
    use webm_iterable::WebmIterator;
    use webm_iterable::matroska_spec::MatroskaSpec;
    let mut source = reader(input)?;
    let (mut tags, mut blocks, mut bytes) = (0u64, 0u64, 0u64);
    for tag in WebmIterator::new(&mut source, &[]) {
        tags += 1;
        match tag.map_err(text)? {
            MatroskaSpec::SimpleBlock(data) | MatroskaSpec::Block(data) => {
                blocks += 1;
                bytes += data.len() as u64;
            }
            _ => {}
        }
    }
    Ok(format!(
        "{tags} elements, {blocks} blocks, {bytes} bytes in blocks"
    ))
}

fn webm_rewrite(input: &str, output: &str) -> Result<String, String> {
    use webm_iterable::matroska_spec::{Master, MatroskaSpec};
    use webm_iterable::{WebmIterator, WebmWriter, WriteOptions};
    let mut source = reader(input)?;
    let mut sink = writer(output)?;
    let mut tags = 0u64;
    {
        let mut tag_writer = WebmWriter::new(&mut sink);
        for tag in WebmIterator::new(&mut source, &[]) {
            let tag = tag.map_err(text)?;
            tags += 1;
            match tag {
                // A master element of known size is held until its end:
                // the Segment would be the whole file.
                MatroskaSpec::Segment(Master::Start) | MatroskaSpec::Cluster(Master::Start) => {
                    tag_writer
                        .write_advanced(&tag, WriteOptions::is_unknown_sized_element())
                        .map_err(text)?
                }
                _ => tag_writer.write(&tag).map_err(text)?,
            }
        }
        tag_writer.flush().map_err(text)?;
    }
    sink.flush().map_err(text)?;
    Ok(format!("{tags} elements"))
}

fn ogg_remux(input: &str, output: &str) -> Result<String, String> {
    use ogg::writing::PacketWriteEndInfo;
    let mut packets_in = ogg::PacketReader::new(reader(input)?);
    let mut sink = writer(output)?;
    let (mut packets, mut bytes) = (0u64, 0u64);
    {
        let mut packets_out = ogg::PacketWriter::new(&mut sink);
        while let Some(packet) = packets_in.read_packet().map_err(text)? {
            let end = if packet.last_in_stream() {
                PacketWriteEndInfo::EndStream
            } else if packet.last_in_page() {
                PacketWriteEndInfo::EndPage
            } else {
                PacketWriteEndInfo::NormalPacket
            };
            let serial = packet.stream_serial();
            let position = packet.absgp_page();
            packets += 1;
            bytes += packet.data.len() as u64;
            packets_out
                .write_packet(packet.data, serial, end, position)
                .map_err(text)?;
        }
    }
    sink.flush().map_err(text)?;
    Ok(format!("{packets} packets, {bytes} bytes"))
}

fn ts_pes(input: &str) -> Result<String, String> {
    use mpeg2ts::pes::{PesPacketReader, ReadPesPacket};
    use mpeg2ts::ts::TsPacketReader;
    let mut pes = PesPacketReader::new(TsPacketReader::new(reader(input)?));
    let (mut packets, mut bytes) = (0u64, 0u64);
    while let Some(packet) = pes.read_pes_packet().map_err(text)? {
        packets += 1;
        bytes += packet.data.len() as u64;
    }
    Ok(format!("{packets} PES packets, {bytes} bytes"))
}
