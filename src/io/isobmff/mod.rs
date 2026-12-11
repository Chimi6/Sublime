//! ISO base media file format: MP4, M4A, MOV and 3GP. `boxes` is the
//! structure (shared with HEIF), `demux` reads a file's index, `entry`
//! and `tags` translate codec descriptions and tags to and from the
//! shared models, `mux` writes an index and is the push muxer, and
//! `remux` plans a file rewritten from another without touching its
//! samples.

pub mod boxes;
pub mod demux;
pub mod entry;
pub mod mux;
pub mod remux;
pub mod tags;
