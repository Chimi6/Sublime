//! JPEG: a reader into the image hub and a writer from it.

pub mod reader;
pub mod writer;

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
pub use reader::read_jpeg_samples;
pub use reader::{JpegError, JpegNotes, read_jpeg, read_jpeg_from, read_jpeg_rows};
pub use writer::{DEFAULT_QUALITY, JpegRows, write_jpeg};
