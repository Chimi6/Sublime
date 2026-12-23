//! What size a resized image is: the options that ask for one (`--width`,
//! `--height`, `--fit`, `--scale`, and ICO's `--sizes`) and the arithmetic
//! that turns them and a source's size into the target's size and the
//! part of the source it is drawn from.

use crate::io::digits::Digits;
use crate::limits::SIDE;

/// How an image meets a box of both `--width` and `--height`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// Inside the box, aspect kept: one side touches it.
    #[default]
    Contain,
    /// Over the whole box, aspect kept, the centre kept and the rest cropped.
    Cover,
    /// Stretched to exactly the box.
    Fill,
    /// As `Contain`, but never enlarged.
    Inside,
}

impl Fit {
    pub const ALL: [Fit; 4] = [Fit::Contain, Fit::Cover, Fit::Fill, Fit::Inside];

    pub fn name(self) -> &'static str {
        match self {
            Fit::Contain => "contain",
            Fit::Cover => "cover",
            Fit::Fill => "fill",
            Fit::Inside => "inside",
        }
    }

    pub fn parse(text: &str) -> Option<Fit> {
        Fit::ALL.into_iter().find(|fit| fit.name() == text)
    }
}

/// The resize a conversion asks for; nothing when every field is empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResizeOptions {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fit: Option<Fit>,
    /// Finite and above zero (`parse_scale`), so never NaN.
    pub scale: Option<f64>,
    /// The sizes an icon holds (ICO): each a square box from 1 to 256.
    pub sizes: Option<Vec<u32>>,
}

/// The scale is never NaN, so equality is total.
impl Eq for ResizeOptions {}

/// A side given as an option: a whole number from 1 to `limits::SIDE`.
pub fn parse_side(text: &str) -> Option<u32> {
    text.unsigned::<u32>()
        .filter(|side| (1..=SIDE).contains(side))
}

/// A scale factor: a finite number above zero, at most `limits::SIDE`.
pub fn parse_scale(text: &str) -> Option<f64> {
    text.parse::<f64>()
        .ok()
        .filter(|scale| scale.is_finite() && *scale > 0.0 && *scale <= f64::from(SIDE))
}

/// Dots an inch: a number from 1 to 10,000.
pub fn parse_dpi(text: &str) -> Option<f64> {
    text.parse::<f64>()
        .ok()
        .filter(|dpi| (1.0..=10_000.0).contains(dpi))
}

/// The pages asked for: ranges of numbers from 1, in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRanges(Vec<(u32, u32)>);

impl PageRanges {
    /// Numbers and ranges between commas (`1-3,7,9-`), or `all`.
    pub fn parse(text: &str) -> Option<PageRanges> {
        if text == "all" {
            return Some(PageRanges(vec![(1, u32::MAX)]));
        }
        let number = |text: &str| text.trim().unsigned::<u32>().filter(|page| *page > 0);
        let ranges: Option<Vec<(u32, u32)>> = text
            .split(',')
            .take(10_000)
            .map(|part| match part.split_once('-') {
                None => number(part).map(|page| (page, page)),
                Some((first, "")) => number(first).map(|first| (first, u32::MAX)),
                Some((first, last)) => {
                    let (first, last) = (number(first)?, number(last)?);
                    (first <= last).then_some((first, last))
                }
            })
            .collect();
        ranges.map(PageRanges)
    }

    /// The pages of a document of `count` they name, each once; the first
    /// number that is not there otherwise.
    pub fn of(&self, count: usize) -> Result<Vec<usize>, u32> {
        let mut pages = Vec::new();
        let mut is_taken = vec![false; count + 1];
        for (first, last) in &self.0 {
            let is_open = *last == u32::MAX;
            if *first as usize > count || (!is_open && *last as usize > count) {
                return Err(if *first as usize > count {
                    *first
                } else {
                    *last
                });
            }
            let last = (*last as usize).min(count);
            let named = is_taken.iter_mut().enumerate().take(last + 1);
            for (page, is_taken) in named.skip(*first as usize) {
                if !std::mem::replace(is_taken, true) {
                    pages.push(page);
                }
            }
        }
        Ok(pages)
    }
}

/// Icon sizes: whole numbers from 1 to 256 between commas, smallest first
/// and each once.
pub fn parse_sizes(text: &str) -> Option<Vec<u32>> {
    let mut named = [false; 257];
    for part in text.split(',') {
        let size = part.trim().unsigned::<usize>()?;
        *named.get_mut(size).filter(|_| size > 0)? = true;
    }
    let sizes = (1..named.len())
        .filter(|size| named[*size])
        .map(|size| size as u32)
        .collect();
    Some(sizes)
}

/// The size an image is resized to and the part of the source drawn into
/// it: the whole source unless `Fit::Cover` crops it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    /// Left, top, width, and height of the source area drawn, in source
    /// pixels; a side scaled by a fraction may start between two pixels.
    pub window: [f64; 4],
}

/// `numerator / denominator` rounded to the nearest whole number, halves
/// up, at least 1.
fn rounded(numerator: u64, denominator: u64) -> u64 {
    ((2 * numerator + denominator) / (2 * denominator)).max(1)
}

impl ResizeOptions {
    /// Whether the image is to be resized (not only an icon's sizes chosen).
    pub fn resizes(&self) -> bool {
        self.width.is_some() || self.height.is_some() || self.scale.is_some()
    }

    /// Whether any of the options was given.
    pub fn is_set(&self) -> bool {
        self.resizes() || self.sizes.is_some()
    }

    /// What is wrong with the options taken together, if anything.
    pub fn conflict(&self) -> Option<&'static str> {
        let sides = self.width.is_some() || self.height.is_some();
        if self.scale.is_some() && sides {
            return Some("--scale is a factor and cannot be given with --width or --height");
        }
        if self.fit.is_some() && !sides {
            return Some("--fit needs --width or --height");
        }
        None
    }

    /// The target for a source of `width` by `height`: `None` when the
    /// image stays as it is, an error when the target is too large.
    pub fn geometry(&self, width: u32, height: u32) -> Result<Option<Geometry>, String> {
        let whole = [0.0, 0.0, f64::from(width), f64::from(height)];
        let (source_width, source_height) = (u64::from(width), u64::from(height));
        let fit = self.fit.unwrap_or_default();
        let (target_width, target_height, window) = match (self.width, self.height, self.scale) {
            (_, _, Some(scale)) => {
                let across = (f64::from(width) * scale).round().max(1.0);
                let down = (f64::from(height) * scale).round().max(1.0);
                // Past u64 is past the limit too: saturate and let the
                // check below refuse it.
                (across as u64, down as u64, whole)
            }
            (Some(box_width), None, None) => {
                let box_width = u64::from(box_width);
                if fit == Fit::Inside && box_width >= source_width {
                    return Ok(None);
                }
                let down = rounded(source_height * box_width, source_width);
                (box_width, down, whole)
            }
            (None, Some(box_height), None) => {
                let box_height = u64::from(box_height);
                if fit == Fit::Inside && box_height >= source_height {
                    return Ok(None);
                }
                let across = rounded(source_width * box_height, source_height);
                (across, box_height, whole)
            }
            (Some(box_width), Some(box_height), None) => {
                let (box_width, box_height) = (u64::from(box_width), u64::from(box_height));
                // The width decides when the box is relatively narrower.
                let width_decides = box_width * source_height <= box_height * source_width;
                match fit {
                    Fit::Fill => (box_width, box_height, whole),
                    Fit::Inside if box_width >= source_width && box_height >= source_height => {
                        return Ok(None);
                    }
                    Fit::Contain | Fit::Inside if width_decides => {
                        let down = rounded(source_height * box_width, source_width);
                        (box_width, down.min(box_height), whole)
                    }
                    Fit::Contain | Fit::Inside => {
                        let across = rounded(source_width * box_height, source_height);
                        (across.min(box_width), box_height, whole)
                    }
                    Fit::Cover => {
                        let window = cover_window(width, height, box_width, box_height);
                        (box_width, box_height, window)
                    }
                }
            }
            (None, None, None) => return Ok(None),
        };
        if target_width > u64::from(SIDE) || target_height > u64::from(SIDE) {
            return Err(format!(
                "resizing {width}x{height} would make it {target_width}x{target_height}, past the {SIDE}-pixel limit on a side"
            ));
        }
        let geometry = Geometry {
            width: target_width as u32,
            height: target_height as u32,
            window,
        };
        let unchanged = geometry.width == width && geometry.height == height && window == whole;
        Ok((!unchanged).then_some(geometry))
    }
}

/// The centre of a `width` by `height` source with the box's aspect: what
/// `Fit::Cover` keeps. The cropped side starts on a whole pixel, so a side
/// that is cropped and not scaled keeps its pixels sharp.
fn cover_window(width: u32, height: u32, box_width: u64, box_height: u64) -> [f64; 4] {
    let (source_width, source_height) = (f64::from(width), f64::from(height));
    let box_aspect = box_width as f64 / box_height as f64;
    if box_width * u64::from(height) >= box_height * u64::from(width) {
        // The box is relatively wider: the whole width, the middle rows.
        let kept = (source_width / box_aspect).min(source_height);
        let top = ((source_height - kept) / 2.0).floor();
        [0.0, top, source_width, kept]
    } else {
        let kept = (source_height * box_aspect).min(source_width);
        let left = ((source_width - kept) / 2.0).floor();
        [left, 0.0, kept, source_height]
    }
}

impl Geometry {
    /// What resizing a `width` by `height` source to this did, as a
    /// conversion report says it.
    pub fn describe(&self, width: u32, height: u32) -> String {
        let mut text = format!(
            "resized from {width}x{height} to {}x{}",
            self.width, self.height
        );
        let [left, top, kept_width, kept_height] = self.window;
        let cropped_across = (f64::from(width) - kept_width).round() as u64;
        let cropped_down = (f64::from(height) - kept_height).round() as u64;
        if cropped_across > 0 {
            let right = f64::from(width) - left - kept_width;
            text.push_str(&format!(
                ", cropping {} pixels from the left and {} from the right to cover the box",
                left.round() as u64,
                right.round() as u64
            ));
        } else if cropped_down > 0 {
            let bottom = f64::from(height) - top - kept_height;
            text.push_str(&format!(
                ", cropping {} pixels from the top and {} from the bottom to cover the box",
                top.round() as u64,
                bottom.round() as u64
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ranges_name_pages_once_and_in_order() {
        let pages = |text: &str, count| PageRanges::parse(text).unwrap().of(count);
        assert_eq!(pages("3,1-2,2", 5), Ok(vec![3, 1, 2]));
        assert_eq!(pages("4-", 5), Ok(vec![4, 5]));
        assert_eq!(pages("all", 2), Ok(vec![1, 2]));
        assert_eq!(pages("2-7", 5), Err(7));
        for wrong in ["", "0", "3-1", "a", "1,,2", "-3"] {
            assert!(PageRanges::parse(wrong).is_none(), "{wrong}");
        }
    }

    fn size(options: ResizeOptions, width: u32, height: u32) -> Option<(u32, u32)> {
        options
            .geometry(width, height)
            .unwrap()
            .map(|geometry| (geometry.width, geometry.height))
    }

    fn boxed(width: u32, height: u32, fit: Fit) -> ResizeOptions {
        ResizeOptions {
            width: Some(width),
            height: Some(height),
            fit: Some(fit),
            ..ResizeOptions::default()
        }
    }

    #[test]
    fn one_side_keeps_the_aspect_rounded() {
        let width = ResizeOptions {
            width: Some(64),
            ..ResizeOptions::default()
        };
        assert_eq!(size(width.clone(), 4000, 3000), Some((64, 48)));
        // 333 * 100 / 1000 = 33.3, and 335 -> 33.5 rounds up.
        assert_eq!(size(width.clone(), 200, 333), Some((64, 107)));
        assert_eq!(size(width, 1000, 1), Some((64, 1)));
        let height = ResizeOptions {
            height: Some(100),
            ..ResizeOptions::default()
        };
        assert_eq!(size(height.clone(), 1000, 335), Some((299, 100)));
        assert_eq!(size(height, 670, 200), Some((335, 100)));
    }

    #[test]
    fn a_scale_multiplies_both_sides() {
        let half = ResizeOptions {
            scale: Some(0.5),
            ..ResizeOptions::default()
        };
        assert_eq!(size(half.clone(), 4000, 3000), Some((2000, 1500)));
        assert_eq!(size(half, 3, 1), Some((2, 1)));
        let tiny = ResizeOptions {
            scale: Some(0.0001),
            ..ResizeOptions::default()
        };
        assert_eq!(size(tiny, 100, 100), Some((1, 1)));
    }

    #[test]
    fn each_fit_meets_the_box() {
        assert_eq!(
            size(boxed(100, 100, Fit::Contain), 400, 200),
            Some((100, 50))
        );
        assert_eq!(
            size(boxed(100, 100, Fit::Contain), 200, 400),
            Some((50, 100))
        );
        assert_eq!(
            size(boxed(800, 800, Fit::Contain), 400, 200),
            Some((800, 400))
        );
        assert_eq!(size(boxed(100, 30, Fit::Fill), 400, 200), Some((100, 30)));
        assert_eq!(
            size(boxed(100, 100, Fit::Cover), 400, 200),
            Some((100, 100))
        );
        assert_eq!(
            size(boxed(100, 100, Fit::Inside), 400, 200),
            Some((100, 50))
        );
        // Contain is the default with both sides.
        let both = ResizeOptions {
            width: Some(100),
            height: Some(100),
            ..ResizeOptions::default()
        };
        assert_eq!(size(both, 400, 200), Some((100, 50)));
    }

    #[test]
    fn inside_never_enlarges() {
        assert_eq!(size(boxed(800, 800, Fit::Inside), 400, 200), None);
        assert_eq!(size(boxed(400, 200, Fit::Inside), 400, 200), None);
        // One side of the box smaller: shrunk to fit it.
        assert_eq!(
            size(boxed(800, 100, Fit::Inside), 400, 200),
            Some((200, 100))
        );
        let wide = ResizeOptions {
            width: Some(1000),
            fit: Some(Fit::Inside),
            ..ResizeOptions::default()
        };
        assert_eq!(size(wide.clone(), 400, 200), None);
        assert_eq!(size(wide, 2000, 200), Some((1000, 100)));
    }

    #[test]
    fn cover_keeps_the_centre() {
        let geometry = boxed(100, 100, Fit::Cover)
            .geometry(400, 200)
            .unwrap()
            .unwrap();
        assert_eq!(geometry.window, [100.0, 0.0, 200.0, 200.0]);
        assert_eq!(
            geometry.describe(400, 200),
            "resized from 400x200 to 100x100, cropping 100 pixels from the left and 100 from the right to cover the box"
        );
        let tall = boxed(100, 50, Fit::Cover)
            .geometry(300, 300)
            .unwrap()
            .unwrap();
        assert_eq!(tall.window, [0.0, 75.0, 300.0, 150.0]);
        assert!(tall.describe(300, 300).contains("75 pixels from the top"));
    }

    #[test]
    fn the_same_size_is_no_resize() {
        let same = ResizeOptions {
            width: Some(400),
            ..ResizeOptions::default()
        };
        assert_eq!(size(same, 400, 200), None);
        assert_eq!(size(boxed(400, 200, Fit::Cover), 400, 200), None);
        assert_eq!(size(ResizeOptions::default(), 400, 200), None);
    }

    #[test]
    fn a_target_past_the_limit_is_refused() {
        let huge = ResizeOptions {
            scale: Some(100_000.0),
            ..ResizeOptions::default()
        };
        assert!(huge.geometry(4000, 3000).is_err());
        let thin = ResizeOptions {
            width: Some(SIDE),
            ..ResizeOptions::default()
        };
        // A 1 by 1000 strip a million wide would be a billion tall.
        assert!(thin.geometry(1, 1000).is_err());
    }

    #[test]
    fn options_are_parsed_and_checked() {
        assert_eq!(parse_side("0"), None);
        assert_eq!(parse_side("64"), Some(64));
        assert_eq!(parse_side(&(SIDE + 1).to_string()), None);
        assert_eq!(parse_scale("0"), None);
        assert_eq!(parse_scale("-1"), None);
        assert_eq!(parse_scale("NaN"), None);
        assert_eq!(parse_scale("inf"), None);
        assert_eq!(parse_scale("0.25"), Some(0.25));
        assert_eq!(parse_sizes("48, 16,32,16"), Some(vec![16, 32, 48]));
        assert_eq!(parse_sizes("0,16"), None);
        assert_eq!(parse_sizes("257"), None);
        assert_eq!(parse_sizes(""), None);
        assert_eq!(Fit::parse("cover"), Some(Fit::Cover));
        assert_eq!(Fit::parse("stretch"), None);
        let both = ResizeOptions {
            width: Some(10),
            scale: Some(0.5),
            ..ResizeOptions::default()
        };
        assert!(both.conflict().is_some());
        let fit_alone = ResizeOptions {
            fit: Some(Fit::Cover),
            ..ResizeOptions::default()
        };
        assert!(fit_alone.conflict().is_some());
        assert!(boxed(1, 1, Fit::Fill).conflict().is_none());
    }
}
