//! The image hub: one pixel buffer every raster format reads into and
//! writes from. Eight bits per channel, rows top to bottom, no padding.

#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod animation;
pub mod checked;
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub(crate) mod planner;
pub mod resample;
pub mod resize;
pub mod size;
pub mod tracing;

/// The channels a pixel has.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorType {
    #[default]
    Gray,
    GrayAlpha,
    Rgb,
    Rgba,
}

impl ColorType {
    pub fn channels(self) -> usize {
        match self {
            ColorType::Gray => 1,
            ColorType::GrayAlpha => 2,
            ColorType::Rgb => 3,
            ColorType::Rgba => 4,
        }
    }

    pub fn has_alpha(self) -> bool {
        matches!(self, ColorType::GrayAlpha | ColorType::Rgba)
    }

    pub fn label(self) -> &'static str {
        match self {
            ColorType::Gray => "gray",
            ColorType::GrayAlpha => "gray+alpha",
            ColorType::Rgb => "rgb",
            ColorType::Rgba => "rgba",
        }
    }
}

/// A decoded image.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub color: ColorType,
    /// `height` rows of `width * channels` bytes.
    pub pixels: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, color: ColorType) -> Image {
        let size = width as usize * height as usize * color.channels();
        Image {
            width,
            height,
            color,
            pixels: vec![0; size],
        }
    }

    pub fn stride(&self) -> usize {
        self.width as usize * self.color.channels()
    }

    pub fn row(&self, y: u32) -> &[u8] {
        let stride = self.stride();
        let start = y as usize * stride;
        &self.pixels[start..start + stride]
    }

    /// True when the dimensions fit the hub's guard: no side zero or past
    /// `limits::SIDE`, and `channels` bytes a pixel within the budget.
    pub fn dimensions_fit(width: u32, height: u32, channels: usize) -> bool {
        crate::limits::Dimensions::new(width, height, channels as u64 * 8).is_ok()
    }
}

/// A color value over white at `alpha`, rounded (the JPEG, PPM, and PGM
/// writers flatten alpha this way).
#[inline]
pub(crate) fn flatten(value: u8, alpha: u8) -> u8 {
    let (value, alpha) = (u32::from(value), u32::from(alpha));
    ((value * alpha + 255 * (255 - alpha) + 127) / 255) as u8
}

/// Luma with libjpeg's constants (Pillow's `convert("L")` too).
#[inline]
pub(crate) fn luma_of(r: u8, g: u8, b: u8) -> u8 {
    ((19_595 * i32::from(r) + 38_470 * i32::from(g) + 7_471 * i32::from(b) + (1 << 15)) >> 16) as u8
}
