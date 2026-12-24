//! Sublime: universal efficient file conversion.
//!
//! The library never prints. It emits typed events through a sink that the
//! caller provides. See `DOCS/CONTRIBUTING.md` for the drop-in recipe.

// The audio hub, and with `media` alone the part of it the containers
// share (`src/audio/mod.rs` says which).
#[cfg(any(feature = "audio", feature = "media", not(feature = "trimmed")))]
pub mod audio;
pub mod channel;
pub mod cli;
pub mod converter;
pub mod converters;
pub mod document;
#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
pub mod draw;
pub mod event;
pub mod families;
pub mod format;
#[cfg_attr(feature = "trimmed", allow(dead_code, unused_imports))]
pub mod image;
#[cfg(all(
    feature = "dev-tools",
    any(feature = "iwork", not(feature = "trimmed"))
))]
pub mod inspect;
pub mod io;
pub mod limits;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod media;
// Without the media family, what stands in for the media hub: the
// stream-copy options, which the conversion options and the command line
// name in every build.
#[cfg(not(any(feature = "media", not(feature = "trimmed"))))]
pub mod media {
    pub mod language;
    pub mod options;
}
pub mod map;
pub mod order;
pub mod planner;
pub mod registry;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod simd;
pub mod threads;
#[cfg(any(feature = "svg", not(feature = "trimmed")))]
pub mod trace;
pub mod value;
