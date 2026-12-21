//! The guard between an image reader and the sink it fills. Every writer
//! trusts what `start` and `row` give it: a size, then that many rows of
//! that length. A reader misled by a hostile file must not pass the lie
//! on, so every reader's sink is one of these: it refuses an image of no
//! pixels, a second `start`, a row of the wrong length, and a row past
//! the last, and says at the end whether every row came.

use std::io;

use super::ColorType;
use crate::io::png::RowSink;

/// What `start` settled.
struct Size {
    width: usize,
    height: u32,
    row_bytes: usize,
}

pub struct Checked<'a> {
    sink: &'a mut dyn RowSink,
    /// The sink took the reader's offer of 16-bit samples.
    deep: bool,
    size: Option<Size>,
    rows: u32,
    failure: Option<&'static str>,
}

impl<'a> Checked<'a> {
    pub fn new(sink: &'a mut dyn RowSink) -> Checked<'a> {
        Checked {
            sink,
            deep: false,
            size: None,
            rows: 0,
            failure: None,
        }
    }

    /// What the guard refused, when it refused something: the file's
    /// fault, whatever the reader made of the error it was handed.
    pub fn failure(&self) -> Option<&'static str> {
        self.failure
    }

    /// Whether the image is whole, for a reader that ended without error.
    pub fn finish(&self) -> Result<(), &'static str> {
        match &self.size {
            None => Err("the file holds no image"),
            Some(size) if self.rows < size.height => Err("the image's rows end early"),
            Some(_) => Ok(()),
        }
    }

    #[cold]
    #[inline(never)]
    fn refuse(&mut self, message: &'static str) -> io::Error {
        self.failure = Some(message);
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    /// Counts a row in, when the image has one left to take.
    fn next_row(&mut self) -> io::Result<()> {
        let Some(size) = &self.size else {
            return Err(self.refuse("an image row before the image's size"));
        };
        if self.rows >= size.height {
            return Err(self.refuse("more image rows than the image's height"));
        }
        self.rows += 1;
        Ok(())
    }
}

impl RowSink for Checked<'_> {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
        if self.size.is_some() {
            return Err(self.refuse("an image that starts twice"));
        }
        if width == 0 || height == 0 {
            return Err(self.refuse("an image of no pixels"));
        }
        let sample_bytes = if self.deep { 2 } else { 1 };
        let pixel_bytes = color.channels() * sample_bytes;
        let Some(row_bytes) = (width as usize).checked_mul(pixel_bytes) else {
            return Err(self.refuse("an image row too long to hold"));
        };
        self.size = Some(Size {
            width: width as usize,
            height,
            row_bytes,
        });
        self.sink.start(width, height, color)
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        let expected = self.size.as_ref().map(|size| size.row_bytes);
        if expected.is_some_and(|expected| expected != pixels.len()) {
            return Err(self.refuse("an image row of the wrong length"));
        }
        self.next_row()?;
        self.sink.row(pixels)
    }

    fn density(&mut self, across: f64, down: f64) {
        self.sink.density(across, down);
    }

    fn turned(&mut self, orientation: u16) {
        self.sink.turned(orientation);
    }

    fn icc_profile(&mut self, profile: &[u8]) -> bool {
        self.sink.icc_profile(profile)
    }

    fn exif(&mut self, exif: &[u8]) -> bool {
        self.sink.exif(exif)
    }

    fn accept_deep(&mut self, color: ColorType) -> bool {
        self.deep = self.sink.accept_deep(color);
        self.deep
    }

    fn accept_ycbcr(&mut self) -> bool {
        self.sink.accept_ycbcr()
    }

    fn ycbcr_row(&mut self, luma: &[u8], chroma: Option<(&[u8], &[u8])>) -> io::Result<()> {
        let width = self.size.as_ref().map(|size| size.width);
        let fits = width.is_none_or(|width| {
            let half = width.div_ceil(2);
            let chroma_fits =
                chroma.is_none_or(|(blue, red)| blue.len() == half && red.len() == half);
            luma.len() == width && chroma_fits
        });
        if !fits {
            return Err(self.refuse("an image row of the wrong length"));
        }
        self.next_row()?;
        self.sink.ycbcr_row(luma, chroma)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::png::Collect;

    /// A sink that takes 16-bit samples.
    #[derive(Default)]
    struct Deep(Collect);

    impl RowSink for Deep {
        fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
            self.0.start(width, height, color)
        }

        fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
            self.0.row(pixels)
        }

        fn accept_deep(&mut self, _color: ColorType) -> bool {
            true
        }
    }

    #[test]
    fn a_whole_image_passes_through() {
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        checked.start(2, 2, ColorType::Rgb).unwrap();
        checked.row(&[1; 6]).unwrap();
        assert_eq!(checked.finish(), Err("the image's rows end early"));
        checked.row(&[2; 6]).unwrap();
        assert_eq!(checked.finish(), Ok(()));
        assert_eq!(checked.failure(), None);
        assert_eq!(collect.image.pixels.len(), 12);
    }

    #[test]
    fn an_image_of_no_pixels_is_refused() {
        for (width, height) in [(0, 4), (4, 0), (0, 0)] {
            let mut collect = Collect::default();
            let mut checked = Checked::new(&mut collect);
            assert!(checked.start(width, height, ColorType::Gray).is_err());
            assert_eq!(checked.failure(), Some("an image of no pixels"));
        }
    }

    #[test]
    fn a_reader_that_never_starts_holds_no_image() {
        let mut collect = Collect::default();
        let checked = Checked::new(&mut collect);
        assert_eq!(checked.finish(), Err("the file holds no image"));
    }

    #[test]
    fn a_second_start_is_refused() {
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        checked.start(1, 1, ColorType::Gray).unwrap();
        checked.row(&[7]).unwrap();
        assert!(checked.start(1, 1, ColorType::Gray).is_err());
        assert_eq!(checked.failure(), Some("an image that starts twice"));
        assert_eq!(collect.image.pixels, [7]);
    }

    #[test]
    fn short_long_and_surplus_rows_are_refused() {
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        assert!(checked.row(&[0; 3]).is_err());
        checked.start(3, 1, ColorType::Gray).unwrap();
        assert!(checked.row(&[0; 2]).is_err());
        assert!(checked.row(&[0; 4]).is_err());
        assert_eq!(checked.failure(), Some("an image row of the wrong length"));
        checked.row(&[0; 3]).unwrap();
        assert!(checked.row(&[0; 3]).is_err());
        assert_eq!(
            checked.failure(),
            Some("more image rows than the image's height")
        );
        assert_eq!(collect.image.pixels.len(), 3);
    }

    #[test]
    fn deep_rows_are_two_bytes_a_sample() {
        let mut deep = Deep::default();
        let mut checked = Checked::new(&mut deep);
        assert!(checked.accept_deep(ColorType::Gray));
        checked.start(2, 1, ColorType::Gray).unwrap();
        assert!(checked.row(&[0; 2]).is_err());
        checked.row(&[0; 4]).unwrap();
        assert_eq!(checked.finish(), Ok(()));
    }

    #[test]
    fn ycbcr_rows_are_measured_against_the_width() {
        let mut collect = Collect::default();
        let mut checked = Checked::new(&mut collect);
        checked.start(3, 2, ColorType::Rgb).unwrap();
        assert!(
            checked
                .ycbcr_row(&[0; 3], Some((&[0; 1], &[0; 2])))
                .is_err()
        );
        assert!(checked.ycbcr_row(&[0; 2], None).is_err());
        assert_eq!(checked.failure(), Some("an image row of the wrong length"));
    }
}
