//! `image` elements: pictures carried in the file as `data:` URLs, raster
//! or SVG. One named by a file or an address is not loaded, and is noted.

use std::borrow::Cow;
use std::rc::Rc;

use super::document::Node;
use super::scene::{Builder, TOO_MANY_PIXELS, TOO_MUCH};
use super::style::{Axis, Context, view_box_transform};
use super::values;
use crate::draw::geom::{Rect, Transform};
use crate::draw::list::{Item, Picture, Sampling};
use crate::draw::shape::Shape;
use crate::image::{ColorType, Image};

const UNREADABLE: &str = "an embedded picture that cannot be read is not drawn";

impl Builder<'_, '_> {
    pub fn image(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        self.picture(index, None, context, out);
    }

    /// The picture an element's `href` holds, drawn into `area`, or where
    /// its `x`, `y`, `width`, and `height` say when `None`.
    pub fn picture(
        &mut self,
        index: usize,
        area: Option<Rect>,
        context: &Context,
        out: &mut Vec<Item>,
    ) {
        let node = self.node(index);
        let Some(href) = node.href().map(str::trim) else {
            return;
        };
        if !context.style.visible {
            return;
        }
        let Some(data) = href.strip_prefix("data:") else {
            if !href.is_empty() {
                self.notes
                    .add("a picture linked by file name or address is not fetched");
            }
            return;
        };
        let drawn = self.pictures.get(&index).cloned();
        let image = match drawn {
            Some(image) => image,
            None => {
                self.spend(data.len() as u64);
                let Some(bytes) = data_url(data).filter(|_| !self.failed()) else {
                    self.notes.add(UNREADABLE);
                    return;
                };
                if looks_like_svg(&bytes) {
                    if self.svg_picture(index, area, &bytes, context, out).is_err() {
                        self.notes.add(UNREADABLE);
                    }
                    return;
                }
                let left = self.sources.ledger.borrow().pictures.left();
                let Ok(image) = (self.sources.decode)(&bytes, left) else {
                    self.fail(TOO_MANY_PIXELS);
                    return;
                };
                if let Some(image) = &image {
                    let pixels = u64::from(image.width) * u64::from(image.height);
                    let held = self.sources.ledger.borrow_mut().pictures.take(pixels);
                    if held.is_err() {
                        self.fail(TOO_MANY_PIXELS);
                    }
                }
                let image = image.map(Rc::new);
                self.pictures.insert(index, image.clone());
                image
            }
        };
        match image {
            Some(image) => self.raster_picture(index, area, image, context, out),
            None => self.notes.add(UNREADABLE),
        }
    }

    /// An element's picture halved so many times across and down, made
    /// once however often it is drawn.
    fn shrunk(&mut self, index: usize, image: Rc<Image>, across: u32, down: u32) -> Rc<Image> {
        if across == 0 && down == 0 {
            return image;
        }
        let key = (index, across, down);
        if let Some(made) = self.halved.get(&key) {
            return Rc::clone(made);
        }
        let pixels = u64::from(image.width) * u64::from(image.height);
        let worked = self.sources.ledger.borrow_mut().draw.take(2 * pixels);
        if worked.is_err() {
            self.fail(TOO_MUCH);
        }
        if self.failed() {
            return image;
        }
        let mut image = image;
        for step in 0..across.max(down) {
            image = Rc::new(halved(&image, step < across, step < down));
        }
        let held = u64::from(image.width) * u64::from(image.height);
        if self.sources.ledger.borrow_mut().copies.take(held).is_err() {
            self.fail(TOO_MANY_PIXELS);
        }
        self.halved.insert(key, Rc::clone(&image));
        image
    }

    fn raster_picture(
        &mut self,
        index: usize,
        area: Option<Rect>,
        image: Rc<Image>,
        context: &Context,
        out: &mut Vec<Item>,
    ) {
        let node = self.node(index);
        let natural = (f64::from(image.width), f64::from(image.height));
        let Some(area) = area.or_else(|| picture_box(node, context, natural)) else {
            return;
        };
        let whole = Rect::new(0.0, 0.0, natural.0, natural.1);
        let fit = view_box_transform(
            whole,
            node.attribute("preserveAspectRatio"),
            area.width(),
            area.height(),
        );
        let corner = Transform::translate(area.left, area.top);
        // Drawn where the picture and its viewport overlap.
        let shown = whole.transformed(&corner.then(&fit)).intersect(&area);
        let to_device = context.transform.then(&corner).then(&fit);
        // A picture drawn much smaller is halved first, so that every
        // pixel of it counts.
        let mut image = image;
        let mut shrunk = Transform::IDENTITY;
        if context.style.smooth_images {
            let width_scale = to_device.a.hypot(to_device.b);
            let height_scale = to_device.c.hypot(to_device.d);
            let (mut across, mut down) = (0, 0);
            let mut size = (image.width, image.height);
            while size.0 > 1 && width_scale * shrunk.a <= 0.5 {
                size.0 = size.0.div_ceil(2);
                shrunk.a *= 2.0;
                across += 1;
            }
            while size.1 > 1 && height_scale * shrunk.d <= 0.5 {
                size.1 = size.1.div_ceil(2);
                shrunk.d *= 2.0;
                down += 1;
            }
            image = self.shrunk(index, image, across, down);
        }
        let Some(inverse) = to_device.then(&shrunk).invert() else {
            return;
        };
        let area = Shape::rect(shown, &context.transform);
        if shown.is_empty() || !self.shows(&area.bounds) {
            return;
        }
        out.push(Item::Picture(Picture {
            image,
            inverse,
            area,
            sampling: if context.style.smooth_images {
                Sampling::Cubic
            } else {
                Sampling::Nearest
            },
            opacity: 1.0,
            clip: None,
            blend: Default::default(),
        }));
    }
}

/// Where a picture goes: a size that is the picture's own when missing
/// (SVG 2), or kept in proportion when one side is given.
pub fn picture_box(node: &Node<'_>, context: &Context, natural: (f64, f64)) -> Option<Rect> {
    let given = |name: &str, axis: Axis| {
        node.property(name)
            .filter(|value| *value != "auto")
            .and_then(values::length)
            .filter(|length| length.value > 0.0)
            .map(|length| context.resolve(length, axis))
    };
    let (width, height) = match (given("width", Axis::X), given("height", Axis::Y)) {
        (Some(width), Some(height)) => (width, height),
        (Some(width), None) => (width, width * natural.1 / natural.0),
        (None, Some(height)) => (height * natural.0 / natural.1, height),
        (None, None) => natural,
    };
    let area = Rect::new(
        context.length_of(node, "x", Axis::X, 0.0),
        context.length_of(node, "y", Axis::Y, 0.0),
        width,
        height,
    );
    (!area.is_empty() && area.is_finite()).then_some(area)
}

/// What follows `data:`, decoded.
pub fn data_url(data: &str) -> Option<Cow<'_, [u8]>> {
    let (header, payload) = data.split_once(',')?;
    if !header.trim_end().ends_with(";base64") {
        return Some(percent_decode(payload));
    }
    let payload = percent_decode(payload);
    let compact: Vec<u8> = payload
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    let mut bytes = Vec::new();
    crate::io::base64::decode(std::str::from_utf8(&compact).ok()?, &mut bytes)?;
    Some(Cow::Owned(bytes))
}

fn percent_decode(text: &str) -> Cow<'_, [u8]> {
    let bytes = text.as_bytes();
    if !bytes.contains(&b'%') {
        return Cow::Borrowed(bytes);
    }
    let digit = |at: usize| {
        let byte = bytes.get(at)?;
        char::from(*byte).to_digit(16)
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (digit(index + 1), digit(index + 2))
        {
            out.push((high * 16 + low) as u8);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    Cow::Owned(out)
}

/// Whether a picture's bytes are an SVG (or SVGZ) rather than a raster.
fn looks_like_svg(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return true;
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let bytes = bytes.trim_ascii_start();
    bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") || bytes.starts_with(b"<!")
}

/// A picture at half its width, half its height, or both: each pixel the
/// mean of the two or four it covers, weighted by their alpha.
fn halved(image: &Image, across: bool, down: bool) -> Image {
    let width = image.width as usize;
    let height = image.height as usize;
    let step_x = 1 + usize::from(across);
    let step_y = 1 + usize::from(down);
    let (new_width, new_height) = (width.div_ceil(step_x), height.div_ceil(step_y));
    let mut pixels = Vec::with_capacity(new_width * new_height * 4);
    for row in 0..new_height {
        for column in 0..new_width {
            let mut sums = [0u32; 4];
            for y in row * step_y..(row * step_y + step_y).min(height) {
                for x in column * step_x..(column * step_x + step_x).min(width) {
                    let at = (y * width + x) * 4;
                    let alpha = u32::from(image.pixels[at + 3]);
                    for (channel, sum) in sums.iter_mut().take(3).enumerate() {
                        *sum += u32::from(image.pixels[at + channel]) * alpha;
                    }
                    sums[3] += alpha;
                }
            }
            let rows = (row * step_y + step_y).min(height) - row * step_y;
            let columns = (column * step_x + step_x).min(width) - column * step_x;
            let count = (rows * columns) as u32;
            let alpha = sums[3].max(1);
            for sum in &sums[..3] {
                pixels.push(((sum + alpha / 2) / alpha) as u8);
            }
            pixels.push(((sums[3] + count / 2) / count) as u8);
        }
    }
    Image {
        width: new_width as u32,
        height: new_height as u32,
        color: ColorType::Rgba,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls_are_decoded_in_both_forms() {
        assert_eq!(data_url("text/plain,a%20b").as_deref(), Some(&b"a b"[..]));
        assert_eq!(
            data_url("image/png;base64,aGk%3D").as_deref(),
            Some(&b"hi"[..])
        );
        assert_eq!(data_url("no comma"), None);
    }

    #[test]
    fn halving_weighs_colour_by_alpha() {
        let image = Image {
            width: 2,
            height: 1,
            color: ColorType::Rgba,
            pixels: vec![200, 0, 0, 255, 0, 90, 0, 0],
        };
        assert_eq!(halved(&image, true, true).pixels, [200, 0, 0, 128]);
    }
}
