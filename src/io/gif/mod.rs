//! GIF: an animation reader that composes each frame, and a writer that
//! chooses palettes, rectangles and disposal. `lzw` is GIF's variant of the
//! compression, `palette` the choice of colours and dithering.

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
mod compress;
mod lzw;
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
mod palette;
pub mod reader;
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub mod writer;

pub use crate::format::Dither;
pub use reader::{GifReader, read_gif_rows};
#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub use writer::{GifOptions, GifWriter};

/// The quality a frame of more than 256 colours is written at by default.
pub const DEFAULT_QUALITY: u8 = 90;
