//! What a video track's configuration says of its stream, for a page
//! that joins streams: the fields of its parameter sets as JSON, and the
//! configuration record made from an encoder's first key frame when the
//! encoder gave none.

use sublime::io::mpegts;
use sublime::media::params::{self, Chroma};
use sublime::media::{Codec, configs};

use crate::media::json_text;

fn codec_of(text: &str) -> Result<Codec, String> {
    match Codec::from_webcodecs(text) {
        Some(codec @ (Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp9 | Codec::Vp8)) => {
            Ok(codec)
        }
        _ => Err(format!(
            "'{text}' is not a video codec string (avc1, avc3, hvc1, hev1, av01, vp09, vp8)"
        )),
    }
}

fn number<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or("null".to_string(), |value| value.to_string())
}

/// What the record `description` of a stream named `text` says, as JSON:
/// `{"codec","codecString","profile","level","bitDepth","chroma",
/// "width","height","pixelAspect","colour","interlaced","refFrames",
/// "reorderFrames","entropy","pocType","spsId","ppsId","lengthSize"}`,
/// `null` for what the codec or the record does not state.
pub fn describe(text: &str, description: &[u8]) -> Result<String, String> {
    let codec = codec_of(text)?;
    let lowered = text.trim().to_ascii_lowercase();
    let made;
    let mut record = description;
    if record.is_empty() && codec == Codec::Vp9 {
        made = configs::vp9_record(&lowered).unwrap_or_default();
        record = &made;
    }
    if record.is_empty() && codec != Codec::Vp8 {
        return Err(format!(
            "the {} config has no description: videoDescription makes one from the first key frame",
            codec.name()
        ));
    }
    let mut entry = [b' '; 4];
    for (to, from) in entry.iter_mut().zip(lowered.bytes()) {
        *to = from;
    }
    let stream = params::describe(&codec, record, &entry);
    let sets = matches!(codec, Codec::H264 | Codec::Hevc);
    if sets && (stream.width == 0 || stream.height == 0) {
        return Err(format!(
            "the {} description holds no sequence parameter set that can be read",
            codec.name()
        ));
    }
    let mut json = String::from("{\"codec\":");
    json_text(&mut json, codec.name());
    json.push_str(",\"codecString\":");
    json_text(&mut json, &stream.codec_string);
    json.push_str(",\"profile\":");
    json_text(&mut json, &stream.profile);
    let (across, down) = stream.pixel_aspect.unwrap_or((1, 1));
    json.push_str(&format!(
        ",\"level\":{},\"bitDepth\":{},\"chroma\":\"{}\",\"width\":{},\"height\":{},\"pixelAspect\":[{across},{down}]",
        f64::from(stream.level_tenths) / 10.0,
        stream.bit_depth,
        stream.chroma.name(),
        number((stream.width > 0).then_some(stream.width)),
        number((stream.height > 0).then_some(stream.height)),
    ));
    match stream.colour {
        Some(colour) => json.push_str(&format!(
            ",\"colour\":{{\"primaries\":{},\"transfer\":{},\"matrix\":{},\"fullRange\":{}}}",
            colour.primaries, colour.transfer, colour.matrix, colour.full_range
        )),
        None => json.push_str(",\"colour\":null"),
    }
    let entropy = match (&codec, stream.cabac) {
        (Codec::Hevc, _) | (_, Some(true)) => "\"cabac\"",
        (_, Some(false)) => "\"cavlc\"",
        _ => "null",
    };
    let chroma_depth = if stream.chroma == Chroma::Mono || stream.chroma_depth == 0 {
        stream.bit_depth
    } else {
        stream.chroma_depth
    };
    json.push_str(&format!(
        ",\"chromaBitDepth\":{chroma_depth},\"interlaced\":{},\"refFrames\":{},\"reorderFrames\":{},\"entropy\":{entropy},\"pocType\":{},\"spsId\":{},\"ppsId\":{},\"lengthSize\":{}}}",
        stream.interlaced,
        number(stream.reference_frames),
        number(stream.reorder),
        number(stream.order_type),
        number(stream.sps_id),
        number(stream.pps_id),
        number(sets.then_some(stream.length_size)),
    ));
    Ok(json)
}

/// The configuration record of the stream whose first key frame is
/// `frame`: H.264 and HEVC behind start codes, AV1 as it is. VP9 and VP8
/// have none to make.
pub fn record(text: &str, frame: &[u8]) -> Result<Vec<u8>, String> {
    match codec_of(text)? {
        Codec::H264 => mpegts::record_of(false, frame),
        Codec::Hevc => mpegts::record_of(true, frame),
        Codec::Av1 => configs::av1_record(frame).ok_or_else(|| {
            "the AV1 frame holds no sequence header: give the stream's first key frame".to_string()
        }),
        codec => Err(format!(
            "{} has no configuration to read from a frame",
            codec.name()
        )),
    }
}
