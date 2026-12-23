//! A data packet taken apart: its payloads, each a piece of a stream's
//! media object, or (in the compressed form) several whole small ones.

use super::header::Fields;

/// A piece of a media object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Payload<'a> {
    pub stream: u8,
    /// The object's number, which counts up and starts again.
    pub object: u32,
    /// Where in the object the piece lies.
    pub offset: u32,
    /// The object's size, and when it is presented in milliseconds, where
    /// the payload says.
    pub size: Option<u32>,
    pub time: Option<u32>,
    pub data: &'a [u8],
}

/// A field whose length two bits say: none, or one, two or four bytes.
fn sized(fields: &mut Fields<'_>, kind: u8) -> Option<u32> {
    match kind & 3 {
        0 => Some(0),
        1 => Some(u32::from(fields.u8()?)),
        2 => Some(u32::from(fields.u16()?)),
        _ => fields.u32(),
    }
}

/// Hands `each` the payloads of `packet`, a data packet of the file's
/// packet size. `None` when it is damaged: those before the damage have
/// been given.
pub fn read<'a>(packet: &'a [u8], each: &mut dyn FnMut(Payload<'a>)) -> Option<()> {
    let mut fields = Fields::new(packet);
    let mut flags = fields.u8()?;
    if flags & 0x80 != 0 {
        // Error correction data, whose length is in the low bits.
        fields.take(usize::from(flags & 0x0F))?;
        flags = fields.u8()?;
    }
    let properties = fields.u8()?;
    let length = sized(&mut fields, flags >> 5)?;
    sized(&mut fields, flags >> 1)?;
    let mut padding = sized(&mut fields, flags >> 3)? as usize;
    // When the packet is sent, and for how long.
    fields.u32()?;
    fields.u16()?;
    if length > 0 {
        // A packet that says it is shorter is filled up to the size.
        padding = padding.checked_add(packet.len().saturating_sub(length as usize))?;
    }
    let several = flags & 1 != 0;
    let (count, length_kind) = if several {
        let field = fields.u8()?;
        (field & 0x3F, field >> 6)
    } else {
        (1, 0)
    };
    for _ in 0..count {
        let stream = fields.u8()? & 0x7F;
        let object = sized(&mut fields, properties >> 4)?;
        let offset = sized(&mut fields, properties >> 2)?;
        let replicated = sized(&mut fields, properties)? as usize;
        // One byte of it marks the compressed form: the offset is a time,
        // and the byte how far apart the objects are.
        let compressed = replicated == 1;
        let mut about = Fields::new(fields.take(replicated)?);
        let size = if several {
            sized(&mut fields, length_kind)? as usize
        } else {
            fields.rest().len().checked_sub(padding)?
        };
        let data = fields.take(size)?;
        if !compressed {
            each(Payload {
                stream,
                object,
                offset,
                size: about.u32(),
                time: about.u32(),
                data,
            });
            continue;
        }
        let apart = u32::from(about.u8()?);
        let mut held = Fields::new(data);
        let mut time = offset;
        let mut number = object;
        while let Some(size) = held.u8() {
            each(Payload {
                stream,
                object: number,
                offset: 0,
                size: Some(u32::from(size)),
                time: Some(time),
                data: held.take(usize::from(size))?,
            });
            time = time.wrapping_add(apart);
            number = number.wrapping_add(1);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(packet: &[u8]) -> (Vec<Payload<'_>>, bool) {
        let mut payloads = Vec::new();
        let whole = read(packet, &mut |payload| payloads.push(payload)).is_some();
        (payloads, whole)
    }

    /// Error correction data, one payload, a padding length of one byte.
    #[test]
    fn a_single_payload_runs_to_the_padding() {
        let mut packet = vec![0x82, 0, 0, 0x08, 0x5D, 3];
        packet.extend_from_slice(&[1, 0, 0, 0, 2, 0]);
        // Stream 1, a key frame; object 9, offset 0, 8 bytes about it.
        packet.extend_from_slice(&[0x81, 9, 0, 0, 0, 0, 8]);
        packet.extend_from_slice(&[4, 0, 0, 0, 0x10, 0x27, 0, 0]);
        packet.extend_from_slice(b"data");
        packet.extend_from_slice(&[0; 3]);
        let (payloads, whole) = all(&packet);
        assert!(whole);
        assert_eq!(
            payloads,
            [Payload {
                stream: 1,
                object: 9,
                offset: 0,
                size: Some(4),
                time: Some(10_000),
                data: b"data",
            }]
        );
        for length in 0..packet.len() {
            all(&packet[..length]);
        }
    }

    #[test]
    fn several_payloads_and_compressed_ones() {
        // No error correction; several payloads, their lengths in a word;
        // the packet's own length stated, shorter than it is.
        let mut packet = vec![0x41, 0x5D];
        packet.extend_from_slice(&[0, 0]);
        packet.extend_from_slice(&[0; 6]);
        packet.push(0x82);
        packet.extend_from_slice(&[2, 5, 100, 0, 0, 0, 1, 20, 7, 0]);
        packet.extend_from_slice(&[2, b'a', b'b', 3, b'c', b'd', b'e']);
        packet.extend_from_slice(&[3, 6, 50, 0, 0, 0, 8, 60, 0, 0, 0, 1, 0, 0, 0, 1, 0, b'z']);
        packet[2] = packet.len() as u8;
        packet.extend_from_slice(&[0; 9]);
        let (payloads, whole) = all(&packet);
        assert!(whole);
        let told: Vec<_> = payloads
            .iter()
            .map(|payload| (payload.stream, payload.object, payload.time, payload.data))
            .collect();
        assert_eq!(
            told,
            [
                (2, 5, Some(100), &b"ab"[..]),
                (2, 6, Some(120), &b"cde"[..]),
                (3, 6, Some(1), &b"z"[..]),
            ]
        );
        assert_eq!((payloads[2].offset, payloads[2].size), (50, Some(60)));
    }
}
