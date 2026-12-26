//! The HEIF container (ISO/IEC 23008-12 over the ISO base media file
//! format, ISO/IEC 14496-12): the `meta` box's items, their locations,
//! references, and properties.

use std::borrow::Cow;
use std::sync::Mutex;

use super::HeifError;
use crate::converter::RewindableRead;
pub use crate::io::isobmff::boxes::{BoxRef, Reader, boxes};

/// Where items' bytes are read from: the file in memory, or the file
/// itself, an item's extents at a time (its `meta` box read ahead), so
/// a large file is never held whole.
pub enum Source<'f> {
    Bytes(&'f [u8]),
    Reader(Mutex<&'f mut dyn RewindableRead>),
}

impl<'f> Source<'f> {
    /// `length` bytes from `start` (to the end when `length` is zero).
    fn range(&self, start: u64, length: u64) -> Result<Cow<'f, [u8]>, HeifError> {
        let past = || HeifError::new("an item past the file's end");
        match self {
            Source::Bytes(file) => {
                let start = usize::try_from(start).map_err(|_| past())?;
                let end = if length == 0 {
                    file.len()
                } else {
                    usize::try_from(length)
                        .ok()
                        .and_then(|length| start.checked_add(length))
                        .ok_or_else(past)?
                };
                file.get(start..end).map(Cow::Borrowed).ok_or_else(past)
            }
            Source::Reader(reader) => {
                let mut reader = reader.lock().unwrap_or_else(|poison| poison.into_inner());
                reader.seek_to(start).map_err(|_| past())?;
                let mut bytes = Vec::new();
                if length == 0 {
                    reader.read_to_end(&mut bytes).map_err(|_| past())?;
                } else {
                    use std::io::Read;
                    let length = usize::try_from(length).map_err(|_| past())?;
                    // Sized ahead up to a bound, and grown past it only as
                    // the file has the bytes: a corrupt length cannot ask
                    // for more memory than the file holds.
                    bytes.reserve_exact(length.min(1 << 26));
                    (&mut **reader)
                        .take(length as u64)
                        .read_to_end(&mut bytes)
                        .map_err(|_| past())?;
                    if bytes.len() < length {
                        return Err(past());
                    }
                }
                Ok(Cow::Owned(bytes))
            }
        }
    }
}

/// The boxes of a file a `meta` box needs (`ftyp` and `meta`), read
/// from the file's top-level boxes and laid end to end; the rest (the
/// media data) is skipped, but for an empty `moov` in place of the file's,
/// which says that there is one.
pub fn read_head(reader: &mut dyn RewindableRead) -> Result<Vec<u8>, super::HeifRowsError> {
    use std::io::Read;
    let mut head = Vec::new();
    let mut at = 0u64;
    loop {
        reader.seek_to(at)?;
        let mut header = [0u8; 16];
        let mut got = 0;
        while got < 8 {
            match reader.read(&mut header[got..8])? {
                0 => break,
                count => got += count,
            }
        }
        if got < 8 {
            return Ok(head);
        }
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let kind = [header[4], header[5], header[6], header[7]];
        let wanted = matches!(&kind, b"ftyp" | b"meta");
        let size = match size32 {
            // To the end of the file.
            0 => {
                if wanted {
                    head.extend_from_slice(&header[..8]);
                    reader.read_to_end(&mut head)?;
                }
                return Ok(head);
            }
            1 => {
                reader.read_exact(&mut header[8..16])?;
                u64::from_be_bytes(header[8..16].try_into().unwrap_or([0; 8]))
            }
            size => u64::from(size),
        };
        let header_length = if size32 == 1 { 16 } else { 8 };
        if size < header_length {
            return Err(HeifError::new("a box running past its container").into());
        }
        if wanted {
            let start = head.len();
            head.extend_from_slice(&header[..header_length as usize]);
            reader.take(size - header_length).read_to_end(&mut head)?;
            if (head.len() - start) as u64 != size {
                return Err(HeifError::new("a box running past its container").into());
            }
        } else if &kind == b"moov" {
            head.extend_from_slice(b"\0\0\0\x08moov");
        }
        at = at
            .checked_add(size)
            .ok_or_else(|| HeifError::new("a box running past its container"))?;
    }
}

/// Where an item's data is: its construction method, base offset, and
/// extents of offset and length.
pub type Location = (u8, u64, Vec<(u64, u64)>);

/// One item: its type and where its bytes lie.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: u32,
    pub kind: [u8; 4],
    /// `mime` items' content type.
    pub content_type: String,
    pub location: Option<Location>,
    /// Indices into the property container, in association order.
    pub properties: Vec<usize>,
}

/// An item property this reader uses.
#[derive(Debug, Clone)]
pub enum Property {
    /// The decoder configuration: its parameter set NAL units, and the
    /// size of the length before each NAL unit in the item's data.
    HevcConfig {
        nals: Vec<Vec<u8>>,
        length_size: usize,
    },
    Size {
        width: u32,
        height: u32,
    },
    /// Rotation anticlockwise, in quarter turns.
    Rotation(u8),
    /// Mirroring top to bottom when 0, left to right when 1 (as libheif
    /// reads the axis).
    Mirror(u8),
    /// The clean aperture: width, height, and the centre's offsets, each
    /// as a fraction.
    CleanAperture([(i64, i64); 4]),
    Colour(Colour),
    BitDepths(Vec<u8>),
    Auxiliary(String),
    Other,
}

/// A colour property: the coefficients of nclx, or an ICC profile.
#[derive(Debug, Clone, PartialEq)]
pub enum Colour {
    Nclx {
        primaries: u16,
        transfer: u16,
        matrix: u16,
        full_range: bool,
    },
    Icc(Vec<u8>),
}

/// The `meta` box read: items, references, properties, and `idat`.
pub struct Meta<'a> {
    pub primary: u32,
    pub items: Vec<Item>,
    /// (type, from item, to items) of `iref`.
    pub references: Vec<([u8; 4], u32, Vec<u32>)>,
    pub properties: Vec<Property>,
    pub item_data: &'a [u8],
    /// The file holds an image sequence too (a `moov` box).
    pub has_sequence: bool,
}

impl<'a> Meta<'a> {
    pub fn item(&self, id: u32) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }

    /// The items `from` refers to by references of `kind`, in order.
    pub fn referenced(&self, kind: &[u8; 4], from: u32) -> Vec<u32> {
        self.references
            .iter()
            .filter(|(reference, source, _)| reference == kind && *source == from)
            .flat_map(|(_, _, targets)| targets.iter().copied())
            .collect()
    }

    /// The items referring to `to` by references of `kind`.
    pub fn referring(&self, kind: &[u8; 4], to: u32) -> Vec<u32> {
        self.references
            .iter()
            .filter(|(reference, _, targets)| reference == kind && targets.contains(&to))
            .map(|(_, source, _)| *source)
            .collect()
    }

    pub fn properties_of(&self, item: &Item) -> impl Iterator<Item = &Property> {
        item.properties
            .iter()
            .filter_map(|&index| self.properties.get(index))
    }

    /// An item's bytes, from the file or `idat`: borrowed when they lie
    /// in one extent of a file in memory, else read or joined.
    pub fn data<'s>(&self, file: &Source<'s>, item: &Item) -> Result<Cow<'s, [u8]>, HeifError> {
        let (method, base, extents) = item
            .location
            .as_ref()
            .ok_or_else(|| HeifError::new("an item without a location"))?;
        let mut bytes = Vec::new();
        for (index, &(offset, length)) in extents.iter().enumerate() {
            let start = base
                .checked_add(offset)
                .ok_or_else(|| HeifError::new("an item offset past the file"))?;
            let part = match method {
                0 => file.range(start, length)?,
                // `idat` is small: copied, so the bytes do not borrow the
                // box they came from.
                1 => Cow::Owned(
                    Source::Bytes(self.item_data)
                        .range(start, length)?
                        .into_owned(),
                ),
                _ => return Err(HeifError::new("an item built from other items")),
            };
            if extents.len() == 1 && index == 0 {
                return Ok(part);
            }
            bytes.extend_from_slice(&part);
        }
        Ok(Cow::Owned(bytes))
    }
}

/// Reads the `meta` box of a HEIF file.
pub fn read_meta(file: &[u8]) -> Result<Meta<'_>, HeifError> {
    let top = boxes(file)?;
    let brand_ok = top.iter().any(|found| {
        &found.kind == b"ftyp" && {
            let brands: Vec<&[u8]> = found.payload.chunks(4).collect();
            brands.iter().enumerate().any(|(index, brand)| {
                index != 1
                    && matches!(
                        *brand,
                        b"heic"
                            | b"heix"
                            | b"heim"
                            | b"heis"
                            | b"mif1"
                            | b"msf1"
                            | b"hevc"
                            | b"hevx"
                            | b"mif2"
                            | b"MiHE"
                    )
            })
        }
    });
    if !brand_ok {
        return Err(HeifError::new("not a HEIF file (no heic or mif1 brand)"));
    }
    let meta = top
        .iter()
        .find(|found| &found.kind == b"meta")
        .ok_or_else(|| HeifError::new("a HEIF file without its meta box"))?;
    let inner = boxes(&meta.payload[4.min(meta.payload.len())..])?;
    let mut result = Meta {
        primary: 0,
        items: Vec::new(),
        references: Vec::new(),
        properties: Vec::new(),
        item_data: &[],
        has_sequence: top.iter().any(|found| &found.kind == b"moov"),
    };
    for found in &inner {
        let mut reader = Reader::new(found.payload);
        match &found.kind {
            b"pitm" => {
                let (version, _) = reader.full_box()?;
                result.primary = if version == 0 {
                    u32::from(reader.u16()?)
                } else {
                    reader.u32()?
                };
            }
            b"iinf" => {
                let (version, _) = reader.full_box()?;
                if version == 0 {
                    reader.u16()?;
                } else {
                    reader.u32()?;
                }
                for entry in boxes(reader.rest())? {
                    if &entry.kind != b"infe" {
                        continue;
                    }
                    let mut entry_reader = Reader::new(entry.payload);
                    let (version, _) = entry_reader.full_box()?;
                    if version < 2 {
                        continue;
                    }
                    let id = if version == 2 {
                        u32::from(entry_reader.u16()?)
                    } else {
                        entry_reader.u32()?
                    };
                    entry_reader.u16()?;
                    let kind: [u8; 4] = entry_reader.bytes(4)?.try_into().unwrap_or(*b"    ");
                    entry_reader.string()?;
                    let content_type = if &kind == b"mime" {
                        entry_reader.string()?.to_string()
                    } else {
                        String::new()
                    };
                    let item = item_entry(&mut result.items, id);
                    item.kind = kind;
                    item.content_type = content_type;
                }
            }
            b"iloc" => {
                let (version, _) = reader.full_box()?;
                let sizes = reader.u16()?;
                let offset_size = (sizes >> 12) as u8;
                let length_size = ((sizes >> 8) & 15) as u8;
                let base_size = ((sizes >> 4) & 15) as u8;
                let index_size = if version >= 1 { (sizes & 15) as u8 } else { 0 };
                let count = if version < 2 {
                    u32::from(reader.u16()?)
                } else {
                    reader.u32()?
                };
                for _ in 0..count {
                    let id = if version < 2 {
                        u32::from(reader.u16()?)
                    } else {
                        reader.u32()?
                    };
                    let method = if version >= 1 {
                        (reader.u16()? & 15) as u8
                    } else {
                        0
                    };
                    reader.u16()?;
                    let base = reader.sized(base_size)?;
                    let extent_count = reader.u16()?;
                    let mut extents = Vec::with_capacity(usize::from(extent_count));
                    for _ in 0..extent_count {
                        if index_size > 0 {
                            reader.sized(index_size)?;
                        }
                        let offset = reader.sized(offset_size)?;
                        let length = reader.sized(length_size)?;
                        extents.push((offset, length));
                    }
                    item_entry(&mut result.items, id).location = Some((method, base, extents));
                }
            }
            b"iref" => {
                let (version, _) = reader.full_box()?;
                for reference in boxes(reader.rest())? {
                    let mut entry = Reader::new(reference.payload);
                    let read_id = |entry: &mut Reader<'_>| -> Result<u32, HeifError> {
                        if version == 0 {
                            Ok(u32::from(entry.u16()?))
                        } else {
                            Ok(entry.u32()?)
                        }
                    };
                    let from = read_id(&mut entry)?;
                    let count = entry.u16()?;
                    let mut targets = Vec::with_capacity(usize::from(count));
                    for _ in 0..count {
                        targets.push(read_id(&mut entry)?);
                    }
                    result.references.push((reference.kind, from, targets));
                }
            }
            b"iprp" => {
                for part in boxes(found.payload)? {
                    match &part.kind {
                        b"ipco" => {
                            for property in boxes(part.payload)? {
                                result.properties.push(read_property(&property)?);
                            }
                        }
                        b"ipma" => {
                            let mut map = Reader::new(part.payload);
                            let (version, flags) = map.full_box()?;
                            let count = map.u32()?;
                            for _ in 0..count {
                                let id = if version < 1 {
                                    u32::from(map.u16()?)
                                } else {
                                    map.u32()?
                                };
                                let associations = map.u8()?;
                                let mut indices = Vec::with_capacity(usize::from(associations));
                                for _ in 0..associations {
                                    let index = if flags & 1 == 1 {
                                        usize::from(map.u16()? & 0x7FFF)
                                    } else {
                                        usize::from(map.u8()? & 0x7F)
                                    };
                                    if index > 0 {
                                        indices.push(index - 1);
                                    }
                                }
                                item_entry(&mut result.items, id).properties.extend(indices);
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"idat" => result.item_data = found.payload,
            _ => {}
        }
    }
    Ok(result)
}

fn item_entry(items: &mut Vec<Item>, id: u32) -> &mut Item {
    if let Some(index) = items.iter().position(|item| item.id == id) {
        return &mut items[index];
    }
    items.push(Item {
        id,
        ..Item::default()
    });
    items.last_mut().expect("just pushed")
}

fn read_property(property: &BoxRef<'_>) -> Result<Property, HeifError> {
    let mut reader = Reader::new(property.payload);
    Ok(match &property.kind {
        b"hvcC" => {
            let header = reader.bytes(22)?;
            let length_size = usize::from(header[21] & 3) + 1;
            let arrays = reader.u8()?;
            let mut nals = Vec::new();
            for _ in 0..arrays {
                reader.u8()?;
                let count = reader.u16()?;
                for _ in 0..count {
                    let length = usize::from(reader.u16()?);
                    nals.push(reader.bytes(length)?.to_vec());
                }
            }
            Property::HevcConfig { nals, length_size }
        }
        b"ispe" => {
            reader.full_box()?;
            Property::Size {
                width: reader.u32()?,
                height: reader.u32()?,
            }
        }
        b"irot" => Property::Rotation(reader.u8()? & 3),
        b"imir" => Property::Mirror(reader.u8()? & 1),
        b"clap" => {
            let mut fractions = [(0i64, 1i64); 4];
            for (index, fraction) in fractions.iter_mut().enumerate() {
                let numerator = reader.u32()?;
                let denominator = i64::from(reader.u32()?).max(1);
                // Width and height are unsigned; the offsets signed.
                let numerator = if index < 2 {
                    i64::from(numerator)
                } else {
                    i64::from(numerator as i32)
                };
                *fraction = (numerator, denominator);
            }
            Property::CleanAperture(fractions)
        }
        b"colr" => {
            let kind = reader.bytes(4)?;
            match kind {
                b"nclx" => Property::Colour(Colour::Nclx {
                    primaries: reader.u16()?,
                    transfer: reader.u16()?,
                    matrix: reader.u16()?,
                    full_range: reader.u8()? & 0x80 != 0,
                }),
                b"prof" | b"rICC" => Property::Colour(Colour::Icc(reader.rest().to_vec())),
                _ => Property::Other,
            }
        }
        b"pixi" => {
            reader.full_box()?;
            let channels = reader.u8()?;
            Property::BitDepths(reader.bytes(usize::from(channels))?.to_vec())
        }
        b"auxC" => {
            reader.full_box()?;
            Property::Auxiliary(reader.string()?.to_string())
        }
        _ => Property::Other,
    })
}
