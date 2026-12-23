//! ISO base media file format: MP4, M4A, MOV and 3GP. `boxes` is the
//! structure (shared with HEIF), `demux` reads a file's index, `entry`
//! and `tags` translate codec descriptions and tags to and from the
//! shared models, `mux` writes an index and is the push muxer, and
//! `remux` plans a file rewritten from another without touching its
//! samples. `index` describes the tracks for a player and lays a track's
//! samples out as columns, with what kind of picture each is. `chapters`
//! makes the list and the text track that name points of a movie, and
//! `text` subtitle cues of samples and samples of cues.

pub mod boxes;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod chapters;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod colour;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod demux;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod entry;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod index;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod mux;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod remux;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod tags;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod text;
