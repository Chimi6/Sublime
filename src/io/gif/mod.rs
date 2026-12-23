//! GIF: an animation reader that composes each frame, and a writer that
//! chooses palettes, rectangles and disposal. `lzw` is GIF's variant of the
//! compression, `palette` the choice of colours and dithering.

mod lzw;
mod palette;
pub mod reader;
pub mod writer;

pub use crate::format::Dither;
pub use reader::{GifReader, read_gif_rows};
pub use writer::{GifOptions, GifWriter};

/// The quality a frame of more than 256 colours is written at by default.
pub const DEFAULT_QUALITY: u8 = 90;
