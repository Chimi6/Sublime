//! The boxes at the end of a video sample entry that say how its samples
//! map to light: `colr`, and for high dynamic range the display the
//! picture was graded on and its light levels (`mdcv` and `clli`; `SmDm`
//! and `CoLL`, their forms in the VP9 binding).

use crate::media::params::{Light, Mastering};
use crate::media::stream::Colour;
use crate::media::{Codec, Video};

use super::boxes::{BoxRef, BoxWriter, Reader};
use super::demux::Flavor;

/// The boxes that hold a Dolby Vision configuration.
pub const DOLBY: [&[u8; 4]; 3] = [b"dvcC", b"dvvC", b"dvwC"];

fn child<'a>(children: &[BoxRef<'a>], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children
        .iter()
        .find(|found| &found.kind == kind)
        .map(|found| found.payload)
}

/// Reads what the boxes of a sample entry (`children`) say into `video`.
pub fn read(children: &[BoxRef<'_>], video: &mut Video) {
    let coded = child(children, b"colr").and_then(read_colr);
    // The record of VP8 and VP9 (`vpcC`) has the codes too: for a file
    // without a `colr`, and the range for one whose `colr` has none.
    let record = child(children, b"vpcC").and_then(read_record);
    video.colour = match (coded, record) {
        (Some(coded), Some(record)) if coded.range == 0 => Some(Colour {
            range: record.range,
            ..coded
        }),
        (coded, record) => coded.or(record),
    }
    .filter(Colour::states);
    video.mastering = child(children, b"mdcv")
        .and_then(Mastering::from_sei)
        .or_else(|| {
            let fields = child(children, b"SmDm")?.get(4..)?;
            Mastering::from_fixed(fields)
        });
    video.light = child(children, b"clli")
        .and_then(Light::from_bytes)
        .or_else(|| Light::from_bytes(child(children, b"CoLL")?.get(4..)?));
}

/// The codes of a `colr` box; `None` for one that holds an ICC profile.
fn read_colr(payload: &[u8]) -> Option<Colour> {
    let mut reader = Reader::new(payload);
    let kind = reader.four().ok()?;
    if !matches!(&kind, b"nclx" | b"nclc") {
        return None;
    }
    let primaries = reader.u16().ok()?.min(255) as u8;
    let transfer = reader.u16().ok()?.min(255) as u8;
    let matrix = reader.u16().ok()?.min(255) as u8;
    // QuickTime's form has no range.
    let range = match (&kind, reader.u8()) {
        (b"nclx", Ok(flags)) => 1 + (flags >> 7),
        _ => 0,
    };
    Some(Colour {
        matrix,
        transfer,
        primaries,
        range,
    })
}

/// The codes of a `vpcC` box; `None` where it names none.
fn read_record(payload: &[u8]) -> Option<Colour> {
    let record = payload.get(4..10)?;
    let colour = Colour {
        matrix: record[5],
        transfer: record[4],
        primaries: record[3],
        range: 1 + (record[2] & 1),
    };
    let named = colour.codes().iter().any(Option::is_some);
    (named || colour.range == 2).then_some(colour)
}

/// Writes what `video` states into the sample entry `writer` has open.
pub fn write(writer: &mut BoxWriter, video: &Video, codec: &Codec, flavor: Flavor) {
    if let Some(colour) = video.colour.filter(Colour::states) {
        writer.open(b"colr");
        writer.raw(match flavor {
            Flavor::Iso => b"nclx",
            Flavor::QuickTime => b"nclc",
        });
        writer.u16(colour.primaries.into());
        writer.u16(colour.transfer.into());
        writer.u16(colour.matrix.into());
        if flavor == Flavor::Iso {
            let full = colour.full_range() == Some(true);
            writer.u8(if full { 0x80 } else { 0 });
        }
        writer.close();
    }
    let on2 = matches!(codec, Codec::Vp8 | Codec::Vp9);
    if let Some(mastering) = &video.mastering {
        if on2 {
            writer.open_full(b"SmDm", 0, 0);
            writer.raw(&mastering.to_fixed());
            writer.close();
        } else {
            writer.leaf(b"mdcv", &mastering.to_sei());
        }
    }
    if let Some(light) = &video.light {
        if on2 {
            writer.open_full(b"CoLL", 0, 0);
            writer.raw(&light.to_bytes());
            writer.close();
        } else {
            writer.leaf(b"clli", &light.to_bytes());
        }
    }
}

/// Puts the colour a container states into a VP8 or VP9 `record`
/// (`vpcC` after its version and flags), which some players read and
/// not the `colr` beside it.
pub fn into_record(record: &mut [u8], colour: Option<Colour>) {
    let (Some(colour), Some(fields)) = (colour, record.get_mut(2..6)) else {
        return;
    };
    let [matrix, transfer, primaries] = colour.codes();
    for (field, code) in fields.iter_mut().skip(1).zip([primaries, transfer, matrix]) {
        *field = code.unwrap_or(*field);
    }
    if let Some(full) = colour.full_range() {
        fields[0] = fields[0] & !1 | u8::from(full);
    }
}

#[cfg(test)]
mod tests {
    use super::super::boxes::boxes;
    use super::*;

    #[test]
    fn what_is_written_reads_back() {
        let video = Video {
            colour: Some(Colour {
                matrix: 9,
                transfer: 16,
                primaries: 9,
                range: 2,
            }),
            mastering: Mastering::from_values([
                0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.329, 1000.0, 0.005,
            ]),
            light: Some(Light {
                max_cll: 1000,
                max_fall: 400,
            }),
            ..Video::default()
        };
        for codec in [Codec::Hevc, Codec::Vp9] {
            let mut writer = BoxWriter::new();
            write(&mut writer, &video, &codec, Flavor::Iso);
            let bytes = writer.finish();
            let mut read_back = Video::default();
            read(&boxes(&bytes).unwrap(), &mut read_back);
            assert_eq!(read_back.colour, video.colour);
            assert_eq!(read_back.light, video.light);
            let (made, found) = (video.mastering.unwrap(), read_back.mastering.unwrap());
            for (made, found) in made.values().iter().zip(found.values()) {
                assert!((made - found).abs() < 0.0001, "{made} {found}");
            }
        }
        // QuickTime's box has no range, and says so.
        let mut writer = BoxWriter::new();
        write(&mut writer, &video, &Codec::Hevc, Flavor::QuickTime);
        let bytes = writer.finish();
        let mut read_back = Video::default();
        read(&boxes(&bytes).unwrap(), &mut read_back);
        assert_eq!(read_back.colour.map(|colour| colour.range), Some(0));
    }

    #[test]
    fn a_record_stands_in_for_colr_and_takes_what_is_stated() {
        let mut record = [0, 31, 0x82, 2, 2, 2, 0, 0];
        assert_eq!(read_record(&[&[1, 0, 0, 0], &record[..]].concat()), None);
        let stated = Colour {
            matrix: 1,
            range: 2,
            ..Colour::default()
        };
        into_record(&mut record, Some(stated));
        assert_eq!(record, [0, 31, 0x83, 2, 2, 1, 0, 0]);
        let boxed = [&[1, 0, 0, 0], &record[..]].concat();
        assert_eq!(read_record(&boxed), Some(stated));
        into_record(&mut record[..3], Some(stated));
        assert_eq!(read_record(&boxed[..9]), None);
    }
}
