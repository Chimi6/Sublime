//! Images: decoded a row at a time, turned into sRGB, brought to the size
//! they are drawn at on the way, and joined with their masks.
//!
//! An image that stands upright on the page is set on whole pixels, as
//! other viewers set it, so that the strips a scan is cut into meet.

use std::borrow::Cow;
use std::rc::Rc;

use super::color::{Space, Table};
use super::function::numbers;
use super::interpret::{Painter, State};
use super::scale::{Shrink, enlarge};
use crate::draw::geom::{Point, Rect, Transform};
use crate::draw::list::{Group, Item, Mask, Picture, Sampling};
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;
use crate::image::{ColorType, Image};
use crate::io::pdf::filter::{self, Samples};
use crate::io::pdf::object::{Dictionary, Object};
use crate::io::png::RowSink;
use crate::io::{ccitt, jbig2, jpx};
use crate::limits::Dimensions;

const BROKEN: &str = "an image whose data breaks off is drawn as far as it goes";

/// An image as the file has it: its dictionary with the references in it
/// followed, and its data.
pub struct Source<'a> {
    pub dictionary: Dictionary,
    pub raw: Cow<'a, [u8]>,
    /// Where in the file its data starts; none for one within a page's
    /// content.
    pub start: Option<usize>,
}

/// A picture made ready to be drawn, kept for the next time: pages draw
/// the same mark over and over, and documents the same logo on each page.
pub struct Ready {
    start: usize,
    /// A stencil's colour.
    ink: Option<[u8; 3]>,
    /// The pixels it was made from, across and down.
    most: (usize, usize),
    image: Rc<Image>,
}

/// The pixels of pictures kept ready (32 MB of them).
const READY: usize = 8 << 20;

/// Where a picture goes and how large it is made for that.
struct Placement {
    /// The size its pixels are brought to.
    size: (usize, usize),
    inverse: Transform,
    area: Shape,
    sampling: Sampling,
}

/// The samples of an image: what they are and where they come from.
struct Coded<'a> {
    width: usize,
    height: usize,
    components: usize,
    bits: usize,
    rows: Rows<'a>,
    /// A space the data itself names (JPEG 2000).
    space: Option<Rc<Space>>,
    /// Alpha the data itself holds, a byte a pixel.
    alpha: Option<Vec<u8>>,
}

enum Rows<'a> {
    Streamed(Samples<'a>),
    Held(Vec<u8>),
    Jpeg(Vec<u8>, Option<u8>),
}

/// Hands a JPEG's rows on.
struct Forward<'f> {
    row: &'f mut dyn FnMut(&[u8]),
}

impl RowSink for Forward<'_> {
    fn start(&mut self, _: u32, _: u32, _: ColorType) -> std::io::Result<()> {
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
        (self.row)(pixels);
        Ok(())
    }
}

/// A JPEG's width, height and components, from its frame header.
fn jpeg_shape(data: &[u8]) -> Option<(usize, usize, usize)> {
    let mut at = 2;
    loop {
        while *data.get(at)? != 0xFF {
            at += 1;
        }
        while *data.get(at)? == 0xFF {
            at += 1;
        }
        let marker = data[at];
        at += 1;
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        let length = usize::from(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]));
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let side = |at: usize| {
                Some(usize::from(u16::from_be_bytes([
                    *data.get(at)?,
                    *data.get(at + 1)?,
                ])))
            };
            let (height, width) = (side(at + 3)?, side(at + 5)?);
            return Some((width, height, usize::from(*data.get(at + 7)?)));
        }
        at += length.max(2);
    }
}

/// Samples of `bits` as a byte each, 0 to 255 over their range.
fn widen(row: &[u8], bits: usize, out: &mut [u8]) {
    match bits {
        8 => {
            let count = out.len().min(row.len());
            out[..count].copy_from_slice(&row[..count]);
        }
        16 => {
            for (byte, pair) in out.iter_mut().zip(row.chunks_exact(2)) {
                *byte = pair[0];
            }
        }
        1 => {
            for (bytes, packed) in out.chunks_mut(8).zip(row) {
                for (at, byte) in bytes.iter_mut().enumerate() {
                    *byte = if packed >> (7 - at) & 1 == 1 { 255 } else { 0 };
                }
            }
        }
        _ => {
            let most = (1u16 << bits) - 1;
            for (index, byte) in out.iter_mut().enumerate() {
                let bit = index * bits;
                let packed = row.get(bit / 8).copied().unwrap_or(0);
                let value = u16::from(packed) >> (8 - bits - bit % 8) & most;
                *byte = (value * 255 / most) as u8;
            }
        }
    }
}

impl<'a> Painter<'_, 'a> {
    /// An image's dictionary with what it refers to in place of the
    /// references, its filters and their parameters too.
    pub fn image_source(
        &self,
        dictionary: &Dictionary,
        raw: Cow<'a, [u8]>,
        start: Option<usize>,
    ) -> Source<'a> {
        let mut settled = self.document.shallow(dictionary);
        for (key, value) in &mut settled.0 {
            if !matches!(
                key.as_slice(),
                b"Filter" | b"F" | b"DecodeParms" | b"DP" | b"Decode"
            ) {
                continue;
            }
            let follow = |object: &Object| {
                let object = self.document.resolve(object).unwrap_or(Object::Null);
                match object {
                    Object::Dictionary(inner) => Object::Dictionary(self.document.shallow(&inner)),
                    other => other,
                }
            };
            let followed = match &*value {
                Object::Array(items) => Object::Array(items.iter().map(follow).collect()),
                other => follow(other),
            };
            *value = followed;
        }
        Source {
            dictionary: settled,
            raw,
            start,
        }
    }

    /// Finds what an image's samples are, as far as its codec. `shown` is
    /// about how many pixels it is drawn across and down.
    fn coded(&mut self, source: Source<'a>, is_mask: bool, shown: (f64, f64)) -> Option<Coded<'a>> {
        let dictionary = source.dictionary;
        let number = |key: &[u8]| dictionary.get(key).and_then(Object::as_number);
        let side = |key: &[u8]| {
            number(key)
                .filter(|side| *side >= 1.0)
                .map(|side| side as usize)
        };
        let (width, height) = (side(b"Width"), side(b"Height"));
        let bits = match number(b"BitsPerComponent") {
            _ if is_mask => 1,
            Some(bits) => bits as usize,
            None => 8,
        };
        let components = if is_mask {
            1
        } else {
            match dictionary.get(b"ColorSpace") {
                Some(space) => self.space(space).map_or(0, |space| space.components()),
                None => 0,
            }
        };
        let space = dictionary.get(b"ColorSpace");
        let is_indexed = space
            .and_then(|space| self.space(space))
            .is_some_and(|space| matches!(*space, Space::Indexed { .. }));
        let chain = filter::filters(&dictionary);
        let last = chain.last().map(|(name, _)| name.as_slice());
        let is_plain = !matches!(
            last,
            Some(
                b"DCTDecode" | b"DCT" | b"JPXDecode" | b"JBIG2Decode" | b"CCITTFaxDecode" | b"CCF"
            )
        );
        let whole = |width: usize, height: usize| {
            let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
            Dimensions::new(width, height, 32).ok()
        };
        if is_plain {
            let (width, height) = (width?, height?);
            whole(width, height)?;
            // No colour space: gray, or as many as the data has.
            let components = components.max(1);
            if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
                self.notes.add("an image of an unknown depth is not drawn");
                return None;
            }
            let stride = (width * components * bits).div_ceil(8);
            let is_flate = matches!(
                chain.as_slice(),
                [(name, _)] if matches!(name.as_slice(), b"FlateDecode" | b"Fl")
            );
            let rows = if is_flate || chain.is_empty() {
                Rows::Streamed(Samples::new(&dictionary, source.raw, stride).ok()?)
            } else {
                Rows::Held(filter::unwrap(&dictionary, &source.raw).ok()?.data)
            };
            return Some(Coded {
                width,
                height,
                components,
                bits,
                rows,
                space: None,
                alpha: None,
            });
        }
        let unwrapped = filter::unwrap(&dictionary, &source.raw).ok()?;
        let (codec, parameters) = unwrapped.codec?;
        let data = unwrapped.data;
        let parameter = |key: &[u8]| {
            parameters
                .as_ref()
                .and_then(|dictionary| dictionary.get(key))
        };
        match codec.as_slice() {
            b"DCTDecode" | b"DCT" => {
                let start = data.windows(2).position(|pair| pair == [0xFF, 0xD8])?;
                let data = data[start..].to_vec();
                let (width, height, components) = jpeg_shape(&data)?;
                whole(width, height)?;
                let transform = parameter(b"ColorTransform")
                    .and_then(Object::as_integer)
                    .map(|transform| if transform == 0 { 0 } else { 2 });
                Some(Coded {
                    width,
                    height,
                    components,
                    bits: 8,
                    rows: Rows::Jpeg(data, transform),
                    space: None,
                    alpha: None,
                })
            }
            _ => self.uncommon(
                &codec,
                data,
                parameters.as_ref(),
                (width, height),
                shown,
                is_indexed,
            ),
        }
    }

    /// The codecs of scanned pages and of JPEG 2000.
    fn uncommon(
        &mut self,
        codec: &[u8],
        data: Vec<u8>,
        parameters: Option<&Dictionary>,
        (width, height): (Option<usize>, Option<usize>),
        shown: (f64, f64),
        is_indexed: bool,
    ) -> Option<Coded<'a>> {
        let whole = |width: usize, height: usize| {
            let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
            Dimensions::new(width, height, 32).ok()
        };
        let number = |key: &[u8]| {
            let value = parameters.and_then(|dictionary| dictionary.get(key));
            value.and_then(Object::as_integer)
        };
        let is = |key: &[u8]| {
            let value = parameters.and_then(|dictionary| dictionary.get(key));
            matches!(value, Some(Object::Bool(true)))
        };
        let one_bit = |width: usize, height: usize, rows: Vec<u8>| Coded {
            width,
            height,
            components: 1,
            bits: 1,
            rows: Rows::Held(rows),
            space: None,
            alpha: None,
        };
        match codec {
            b"JPXDecode" => {
                let (width, height, _) = jpx::shape(&data)?;
                whole(width, height)?;
                // As far down its own sizes as the page still has pixels;
                // the numbers of a palette's colours have none between.
                let most = if is_indexed { 0 } else { 5 };
                let reduce = (0..most)
                    .take_while(|step| {
                        let halved = |side: usize| (side >> (step + 1)) as f64;
                        halved(width) >= shown.0 && halved(height) >= shown.1
                    })
                    .count();
                let image = match jpx::decode(&data, reduce as u32) {
                    Ok(image) => image,
                    Err(error) => {
                        self.notes
                            .add(&format!("an image is not drawn: {}", error.0));
                        return None;
                    }
                };
                let space = match image.colors {
                    jpx::Colors::Gray => Some(Space::Gray),
                    jpx::Colors::Rgb => Some(Space::Rgb),
                    jpx::Colors::Cmyk => Some(Space::Cmyk),
                    jpx::Colors::Unknown => None,
                };
                Some(Coded {
                    width: image.width,
                    height: image.height,
                    components: image.components,
                    bits: 8,
                    rows: Rows::Held(image.pixels),
                    space: space.map(Rc::new),
                    alpha: image.alpha,
                })
            }
            b"JBIG2Decode" => {
                let (width, height) = (width?, height?);
                whole(width, height)?;
                let globals = parameters
                    .and_then(|dictionary| dictionary.get(b"JBIG2Globals"))
                    .and_then(|globals| self.document.whole_stream(globals))
                    .unwrap_or_default();
                let picture = match jbig2::decode(&data, &globals, width, height) {
                    Ok(picture) => picture,
                    Err(error) => {
                        self.notes
                            .add(&format!("an image is not drawn: {}", error.0));
                        return None;
                    }
                };
                // Black is 1 there and 0 here.
                let mut rows = Vec::with_capacity(width.div_ceil(8) * height);
                for line in picture.bits.chunks_exact(width) {
                    rows.extend(line.chunks(8).map(|bits| {
                        let packed = bits.iter().fold(0u8, |byte, bit| byte << 1 | bit);
                        !(packed << (8 - bits.len()))
                    }));
                }
                Some(one_bit(width, height, rows))
            }
            _ => {
                let columns = number(b"Columns").unwrap_or(1728);
                let columns = usize::try_from(columns).ok().filter(|side| *side > 0)?;
                let height = height.or_else(|| usize::try_from(number(b"Rows")?).ok())?;
                whole(columns, height)?;
                let coding = ccitt::Coding {
                    k: number(b"K").unwrap_or(0) as i32,
                    columns,
                    rows: height,
                    byte_aligned: is(b"EncodedByteAlign"),
                };
                let flips = !is(b"BlackIs1");
                let mut rows = Vec::with_capacity(columns.div_ceil(8) * height);
                ccitt::decode(&data, &coding, &mut |row| {
                    rows.extend(row.iter().map(|byte| if flips { !byte } else { *byte }));
                });
                // Rows that never came are white.
                rows.resize(columns.div_ceil(8) * height, if flips { 0xFF } else { 0 });
                Some(one_bit(columns, height, rows))
            }
        }
    }

    /// Where a picture of `width` by `height` goes under `ctm`, which maps
    /// the unit square to the device.
    fn place(
        &self,
        ctm: &Transform,
        (width, height): (usize, usize),
        smooth: bool,
    ) -> Option<Placement> {
        let is_straight = (ctm.b.abs() + ctm.c.abs()) < 1e-3 * (ctm.a.abs() + ctm.d.abs());
        let is_turned = (ctm.a.abs() + ctm.d.abs()) < 1e-3 * (ctm.b.abs() + ctm.c.abs());
        let square = Rect::new(0.0, 0.0, 1.0, 1.0);
        if is_straight || is_turned {
            let area = square.transformed(ctm);
            let left = (area.left + 0.01).floor();
            let top = (area.top + 0.01).floor();
            let right = (area.right - 0.01).ceil().max(left + 1.0);
            let bottom = (area.bottom - 0.01).ceil().max(top + 1.0);
            let (across, down) = (right - left, bottom - top);
            if !(across.is_finite() && down.is_finite()) || across.max(down) > 1e7 {
                return None;
            }
            // The device's sides as the picture's columns and rows have them.
            let (wide, high) = if is_straight {
                (across, down)
            } else {
                (down, across)
            };
            let size = (width.min(wide as usize), height.min(high as usize));
            // The unit square mapped onto the whole pixels, turned as it was.
            let snap = |value: f64, low: f64, high: f64, from: f64, to: f64| {
                if (value - low).abs() < (value - high).abs() {
                    from
                } else {
                    to
                }
            };
            let corner = |x: f64, y: f64| {
                let point = ctm.apply(Point::new(x, y));
                Point::new(
                    snap(point.x, area.left, area.right, left, right),
                    snap(point.y, area.top, area.bottom, top, bottom),
                )
            };
            let origin = corner(0.0, 0.0);
            let (along, up) = (corner(1.0, 0.0), corner(0.0, 1.0));
            let snapped = Transform::new(
                along.x - origin.x,
                along.y - origin.y,
                up.x - origin.x,
                up.y - origin.y,
                origin.x,
                origin.y,
            );
            let grown = (wide / size.0 as f64, high / size.1 as f64);
            return Some(Placement {
                size,
                inverse: snapped.then(&pixels_to_square(size)).invert()?,
                area: Shape::rect(Rect::new(left, top, across, down), &Transform::IDENTITY),
                sampling: sampling(grown, smooth),
            });
        }
        let (wide, high) = (ctm.a.hypot(ctm.b), ctm.c.hypot(ctm.d));
        if !(wide.is_finite() && high.is_finite()) || wide.max(high) > 1e7 {
            return None;
        }
        let size = (
            width.min(wide.ceil().max(1.0) as usize),
            height.min(high.ceil().max(1.0) as usize),
        );
        let grown = (wide / size.0 as f64, high / size.1 as f64);
        let sampling = match sampling(grown, smooth) {
            Sampling::Nearest if grown.0 < 4.0 => Sampling::Linear,
            other => other,
        };
        Some(Placement {
            size,
            inverse: ctm.then(&pixels_to_square(size)).invert()?,
            area: Shape::rect(square, ctm),
            sampling,
        })
    }

    /// Whether pictures of this many pixels more may be held.
    fn hold(&mut self, (width, height): (usize, usize)) -> bool {
        let is_held = self.pictures.take(width as u64 * height as u64).is_ok();
        if !is_held {
            self.fail("its pictures hold more pixels than are read (50 million)");
        }
        is_held
    }

    /// Draws an image, or paints through one that is a stencil.
    pub fn image(&mut self, source: Source<'a>, state: &State) {
        let dictionary = source.dictionary.clone();
        let is_stencil = matches!(dictionary.get(b"ImageMask"), Some(Object::Bool(true)));
        let smooth = matches!(dictionary.get(b"Interpolate"), Some(Object::Bool(true)));
        let shown = Rect::new(0.0, 0.0, 1.0, 1.0).transformed(&state.ctm);
        if !self.shows(&shown, state) {
            return;
        }
        let start = source.start;
        let ink = (is_stencil && state.fill.pattern.is_none()).then(|| ink_of(state));
        if let Some(start) = start
            && !(is_stencil && ink.is_none())
            && self.draw_ready(start, ink, smooth, state)
        {
            return;
        }
        let ctm = &state.ctm;
        let size = (ctm.a.hypot(ctm.b), ctm.c.hypot(ctm.d));
        let Some(coded) = self.coded(source, is_stencil, size) else {
            self.notes.add("an image that cannot be read is not drawn");
            return;
        };
        let decode = numbers(self.document, dictionary.get(b"Decode"));
        if is_stencil {
            self.stencil(coded, &decode, smooth, state, start);
            return;
        }
        // What masks the image: one of its own, or a range of its samples.
        let mask = match (dictionary.get(b"SMask"), dictionary.get(b"Mask")) {
            (Some(Object::Stream(mask, range)), _) => Some((mask.clone(), range.clone(), false)),
            (_, Some(Object::Stream(mask, range))) => {
                // One that does not say it is a stencil is read as grays.
                let is_stencil = matches!(mask.get(b"ImageMask"), Some(Object::Bool(true)));
                Some((mask.clone(), range.clone(), is_stencil))
            }
            _ => None,
        };
        let key: Vec<f64> = match dictionary.get(b"Mask") {
            Some(array @ Object::Array(_)) if mask.is_none() => numbers(self.document, Some(array)),
            _ => Vec::new(),
        };
        let mask = mask.and_then(|(mask, range, is_stencil)| {
            let raw = self.document.raw(&mask, range);
            let source = self.image_source(&mask, raw, None);
            let decode = numbers(self.document, source.dictionary.get(b"Decode"));
            let matte = numbers(self.document, source.dictionary.get(b"Matte"));
            let coded = self.coded(source, is_stencil, size);
            if coded.is_none() {
                self.notes
                    .add("an image's mask that cannot be read is left out");
            }
            Some((coded?, decode, is_stencil, matte))
        });
        let (width, height) = (coded.width, coded.height);
        let (most_wide, most_high) = match &mask {
            Some((mask, ..)) => (width.max(mask.width), height.max(mask.height)),
            None => (width, height),
        };
        let Some(placement) = self.place(&state.ctm, (most_wide, most_high), smooth) else {
            return;
        };
        if !self.hold(placement.size) {
            return;
        }
        let work = (width * height / 4 + most_wide * most_high / 8) as u64;
        if !self.spend_drawing(work) {
            return;
        }
        let space = dictionary
            .get(b"ColorSpace")
            .and_then(|space| self.space(space));
        if space.is_none() && dictionary.get(b"ColorSpace").is_some() {
            self.notes
                .add("an image whose colour space cannot be read is drawn in gray, RGB or CMYK");
        }
        let space = space
            .filter(|space| space.components() == coded.components)
            .or_else(|| coded.space.clone())
            .unwrap_or_else(|| {
                Rc::new(match coded.components {
                    3 => Space::Rgb,
                    4 => Space::Cmyk,
                    _ => Space::Gray,
                })
            });
        if matches!(*space, Space::Pattern(_)) {
            return;
        }
        let size = placement.size;
        let own_alpha = coded.alpha.clone();
        let (mut pixels, is_whole) = self.colors(coded, &space, &decode, &key, size);
        if !is_whole {
            self.notes.add(BROKEN);
        }
        if let Some(alpha) = own_alpha.filter(|_| mask.is_none()) {
            let mut shrink = Shrink::new((width, height), target((width, height), size), 1);
            for row in alpha.chunks_exact(width) {
                shrink.row(row);
            }
            let alpha = resized(shrink.finish(255), (width, height), size, 1);
            for (pixel, alpha) in pixels.chunks_exact_mut(4).zip(alpha) {
                pixel[3] = alpha;
            }
        }
        if let Some((mask, decode, is_stencil, matte)) = mask {
            let alpha = self.alpha(mask, &decode, is_stencil, size);
            for (pixel, alpha) in pixels.chunks_exact_mut(4).zip(alpha) {
                pixel[3] = alpha;
            }
            if !matte.is_empty() {
                let matte = space.rgb(&matte);
                for pixel in pixels.chunks_exact_mut(4).filter(|pixel| pixel[3] > 0) {
                    let alpha = f32::from(pixel[3]) / 255.0;
                    for (channel, matte) in pixel.iter_mut().zip(matte) {
                        let value = f32::from(*channel) / 255.0;
                        let value = matte + (value - matte) / alpha;
                        *channel = (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                }
            }
        }
        let image = Rc::new(Image {
            width: size.0 as u32,
            height: size.1 as u32,
            color: ColorType::Rgba,
            pixels,
        });
        if let Some(start) = start {
            self.keep_ready(start, None, (most_wide, most_high), &image);
        }
        let item = Item::Picture(Picture {
            image,
            inverse: placement.inverse,
            area: placement.area,
            sampling: placement.sampling,
            opacity: state.fill_alpha,
            clip: None,
            blend: state.blend,
        });
        self.push(item, state);
    }

    /// Draws a picture kept ready at the size it is wanted at now; false
    /// when there is none.
    fn draw_ready(
        &mut self,
        start: usize,
        ink: Option<[u8; 3]>,
        smooth: bool,
        state: &State,
    ) -> bool {
        let found = self.sources.pictures.iter().find_map(|ready| {
            if ready.start != start || ready.ink != ink {
                return None;
            }
            let placement = self.place(&state.ctm, ready.most, smooth)?;
            let size = (ready.image.width as usize, ready.image.height as usize);
            (placement.size == size).then(|| (placement, Rc::clone(&ready.image)))
        });
        let Some((placement, image)) = found else {
            return false;
        };
        let item = Item::Picture(Picture {
            image,
            inverse: placement.inverse,
            area: placement.area,
            sampling: placement.sampling,
            opacity: state.fill_alpha,
            clip: None,
            blend: state.blend,
        });
        self.push(item, state);
        true
    }

    fn keep_ready(
        &mut self,
        start: usize,
        ink: Option<[u8; 3]>,
        most: (usize, usize),
        image: &Rc<Image>,
    ) {
        let kept = &mut self.sources.pictures;
        kept.push(Ready {
            start,
            ink,
            most,
            image: Rc::clone(image),
        });
        let pixels = |ready: &Ready| ready.image.pixels.len() / 4;
        let mut total: usize = kept.iter().map(pixels).sum();
        while total > READY {
            total -= pixels(&kept.remove(0));
        }
    }

    /// Runs `each` over an image's rows of samples; whether all came.
    fn rows(coded: &mut Coded<'a>, each: &mut dyn FnMut(&[u8])) -> bool {
        let stride = (coded.width * coded.components * coded.bits).div_ceil(8);
        match &mut coded.rows {
            Rows::Streamed(samples) => {
                for _ in 0..coded.height {
                    match samples.next_row(stride) {
                        Ok(Some(row)) => each(row),
                        _ => return false,
                    }
                }
                true
            }
            Rows::Held(data) => {
                let mut rows = data.chunks_exact(stride).take(coded.height);
                let mut count = 0;
                for row in &mut rows {
                    each(row);
                    count += 1;
                }
                count == coded.height
            }
            Rows::Jpeg(data, transform) => {
                let mut forward = Forward { row: each };
                crate::io::jpeg::read_jpeg_samples(data, *transform, &mut forward).is_ok()
            }
        }
    }

    /// An image's pixels as RGBA at `size`, and whether all of it came.
    fn colors(
        &mut self,
        mut coded: Coded<'a>,
        space: &Rc<Space>,
        decode: &[f64],
        key: &[f64],
        size: (usize, usize),
    ) -> (Vec<u8>, bool) {
        let components = coded.components;
        let mut ranges = space.decode(coded.bits as u32);
        if decode.len() >= 2 * components {
            ranges = decode
                .chunks_exact(2)
                .map(|pair| [pair[0], pair[1]])
                .collect();
        }
        let table = Table::new(space, &ranges);
        let source = (coded.width, coded.height);
        let target = target(source, size);
        let keyed: Vec<[u32; 2]> = key
            .chunks_exact(2)
            .map(|pair| [pair[0].max(0.0) as u32, pair[1].max(0.0) as u32])
            .collect();
        let has_key = keyed.len() >= components && coded.bits <= 8;
        let is_gray = !has_key
            && match &table {
                Table::One(table) => table.iter().all(|[r, g, b]| r == g && g == b),
                _ => false,
            };
        let channels = if has_key {
            4
        } else if is_gray {
            1
        } else {
            3
        };
        let mut shrink = Shrink::new(source, target, channels);
        let mut samples = vec![0u8; coded.width * components];
        let mut colors = vec![0u8; coded.width * channels];
        let (bits, most) = (coded.bits, (1u32 << coded.bits.min(8)) - 1);
        let is_whole = Self::rows(&mut coded, &mut |row| {
            widen(row, bits, &mut samples);
            match (&table, channels) {
                (Table::Rgb, 3) => {
                    shrink.row(&samples);
                    return;
                }
                (Table::One(table), 1) => {
                    for (out, sample) in colors.iter_mut().zip(samples.iter().step_by(components)) {
                        *out = table[usize::from(*sample)][0];
                    }
                }
                _ => {
                    // Neighbours are often the same colour.
                    let mut before: Option<(&[u8], [u8; 3])> = None;
                    let pixels = samples.chunks_exact(components);
                    for (sample, out) in pixels.zip(colors.chunks_exact_mut(channels)) {
                        let color = match before {
                            Some((known, color)) if known == sample => color,
                            _ => table.color(sample, &ranges),
                        };
                        before = Some((sample, color));
                        out[..3].copy_from_slice(&color);
                        if has_key {
                            let is_out = sample.iter().zip(&keyed).all(|(sample, [low, high])| {
                                let value = u32::from(*sample) * most / 255;
                                (*low..=*high).contains(&value)
                            });
                            out[3] = if is_out { 0 } else { 255 };
                            if is_out {
                                // Nothing of its colour runs into its neighbours'.
                                out[..3].fill(0);
                            }
                        }
                    }
                }
            }
            shrink.row(&colors);
        });
        let made = resized(
            shrink.finish(if channels == 4 { 0 } else { 255 }),
            target,
            size,
            channels,
        );
        let mut out = Vec::with_capacity(size.0 * size.1 * 4);
        match channels {
            1 => {
                for gray in made {
                    out.extend_from_slice(&[gray, gray, gray, 255]);
                }
            }
            3 => {
                for pixel in made.chunks_exact(3) {
                    out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
                }
            }
            _ => {
                // The colours were gathered as if times their alpha.
                for pixel in made.chunks_exact(4) {
                    let alpha = u32::from(pixel[3]).max(1);
                    let straight = |value: u8| (u32::from(value) * 255 / alpha).min(255) as u8;
                    out.extend_from_slice(&[
                        straight(pixel[0]),
                        straight(pixel[1]),
                        straight(pixel[2]),
                        pixel[3],
                    ]);
                }
            }
        }
        (out, is_whole)
    }

    /// A mask's values at `size`, a byte each: a soft mask's grays, or
    /// where a stencil paints.
    fn alpha(
        &mut self,
        mut coded: Coded<'a>,
        decode: &[f64],
        is_stencil: bool,
        size: (usize, usize),
    ) -> Vec<u8> {
        let (low, high) = match decode {
            [low, high, ..] => (*low, *high),
            _ => (0.0, 1.0),
        };
        // An explicit mask paints where its samples are 0.
        let (low, high) = if is_stencil {
            (1.0 - low, 1.0 - high)
        } else {
            (low, high)
        };
        let table: [u8; 256] = std::array::from_fn(|byte| {
            let value = low + byte as f64 / 255.0 * (high - low);
            (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        });
        let source = (coded.width, coded.height);
        let target = target(source, size);
        let mut shrink = Shrink::new(source, target, 1);
        let components = coded.components;
        let mut samples = vec![0u8; coded.width * components];
        let bits = coded.bits;
        let is_whole = Self::rows(&mut coded, &mut |row| {
            widen(row, bits, &mut samples);
            for index in 0..samples.len() / components {
                samples[index] = table[usize::from(samples[index * components])];
            }
            shrink.row(&samples);
        });
        if !is_whole {
            self.notes.add(BROKEN);
        }
        let missing = if is_stencil { 0 } else { 255 };
        resized(shrink.finish(missing), target, size, 1)
    }

    /// Paints the fill colour through a one-bit image.
    fn stencil(
        &mut self,
        coded: Coded<'a>,
        decode: &[f64],
        smooth: bool,
        state: &State,
        start: Option<usize>,
    ) {
        let source = (coded.width, coded.height);
        let Some(placement) = self.place(&state.ctm, source, smooth) else {
            return;
        };
        if !self.hold(placement.size) || !self.spend_drawing((source.0 * source.1 / 8) as u64) {
            return;
        }
        let area = placement.area.bounds;
        if state.fill.is_nothing {
            return;
        }
        let alpha = self.alpha(coded, decode, true, placement.size);
        let is_patterned = state.fill.pattern.is_some();
        let ink = if is_patterned {
            [255; 3]
        } else {
            ink_of(state)
        };
        let [red, green, blue] = ink;
        let mut pixels = Vec::with_capacity(alpha.len() * 4);
        for value in alpha {
            pixels.extend_from_slice(&[red, green, blue, value]);
        }
        let image = Rc::new(Image {
            width: placement.size.0 as u32,
            height: placement.size.1 as u32,
            color: ColorType::Rgba,
            pixels,
        });
        if let (Some(start), false) = (start, is_patterned) {
            self.keep_ready(start, Some(ink), source, &image);
        }
        let picture = Item::Picture(Picture {
            image,
            inverse: placement.inverse,
            area: placement.area,
            sampling: placement.sampling,
            opacity: if is_patterned { 1.0 } else { state.fill_alpha },
            clip: None,
            blend: Default::default(),
        });
        if !is_patterned {
            self.push(picture, state);
            return;
        }
        // A pattern shows through the stencil: the stencil is its mask.
        let region = || Shape::rect(area, &Transform::IDENTITY);
        let items = self.painted(
            region(),
            FillRule::NonZero,
            &state.fill,
            state.fill_alpha,
            state,
        );
        let mask = Mask {
            items: vec![picture],
            region: region(),
            luminance: false,
            linear: false,
            transfer: None,
            mask: None,
        };
        let group = Item::Group(Group {
            items,
            opacity: 1.0,
            blend: Default::default(),
            clip: None,
            mask: Some(Rc::new(mask)),
            bounds: area,
            isolated: true,
        });
        self.push(group, state);
    }
}

/// The fill colour, a byte a channel.
fn ink_of(state: &State) -> [u8; 3] {
    let color = state.fill.rgb;
    color.map(|channel| (channel * 255.0 + 0.5) as u8)
}

/// From a picture's pixels, its first row on top, to the unit square.
fn pixels_to_square((width, height): (usize, usize)) -> Transform {
    Transform::new(1.0 / width as f64, 0.0, 0.0, -1.0 / height as f64, 0.0, 1.0)
}

/// The size an image is shrunk to on the way to `size`, no side larger
/// than its own.
fn target(source: (usize, usize), size: (usize, usize)) -> (usize, usize) {
    (source.0.min(size.0), source.1.min(size.1))
}

fn resized(pixels: Vec<u8>, from: (usize, usize), to: (usize, usize), channels: usize) -> Vec<u8> {
    let from = target(from, to);
    if from == to {
        return pixels;
    }
    enlarge(&pixels, from, to, channels, true)
}

/// Pictures made much larger show their pixels, as other viewers show
/// them, unless they ask to be smoothed.
fn sampling(grown: (f64, f64), smooth: bool) -> Sampling {
    let is_even = grown.0 == 1.0 && grown.1 == 1.0;
    if is_even || (!smooth && grown.0 >= 4.0 && grown.1 >= 4.0) {
        Sampling::Nearest
    } else {
        Sampling::Linear
    }
}
