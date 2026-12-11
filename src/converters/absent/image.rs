//! What stands in for `converters::image` in a build with neither the
//! images nor the pdf family: the writer lookup the WebAssembly module's
//! `encode_pixels` makes, which finds no writer, so pixels are refused as
//! not in this build before anything is encoded.

use std::io::Write;

use crate::converter::{ConvertError, Fidelity};
use crate::event::Context;
use crate::image::ColorType;

/// An image format with a writer: none in this build.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {}

/// The writer for an image format: none in this build.
pub fn writer_for(_format_id: &str) -> Option<(ImageFormat, &'static Fidelity)> {
    None
}

/// Writes pixels as `write`, which this build cannot name.
pub fn encode_pixels(
    _pixels: &[u8],
    _width: u32,
    _height: u32,
    _color: ColorType,
    write: ImageFormat,
    _output: &mut dyn Write,
    _context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    match write {}
}
