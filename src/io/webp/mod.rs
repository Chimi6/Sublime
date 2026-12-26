//! WebP: a reader into the image hub (lossless and lossy, with alpha)
//! and a writer of both from it, and animations of either both ways. The
//! RIFF container is parsed here. The bitstreams are read in `lossless`
//! (VP8L) and `lossy` (VP8), and written in `writer` (VP8L, with `dense` and
//! `transforms` for the smallest files) and `encode` (VP8).

pub mod animation;
mod dense;
mod encode;
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub mod frames;
pub(crate) mod lossless;
pub(crate) mod lossy;
pub mod reader;
mod tables;
mod transforms;
pub mod writer;

pub use animation::{WebpReader, is_animated};
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub use frames::{WebpAnimationWriter, WebpOptions};
pub use reader::{WebpNotes, read_webp, read_webp_bytes_rows, read_webp_from, read_webp_rows};
pub use writer::{Effort, WebpRows, write_webp, write_webp_with};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebpError(pub String);

impl std::fmt::Display for WebpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for WebpError {}

pub(crate) fn to_rows(error: WebpError) -> crate::io::png::RowsError {
    crate::io::png::RowsError::Png(crate::io::png::PngError(error.0))
}
