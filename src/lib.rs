//! Sublime: universal efficient file conversion.
//!
//! The library never prints. It emits typed events through a sink that the
//! caller provides. See `DOCS/CONTRIBUTING.md` for the drop-in recipe.

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod audio;
pub mod cli;
pub mod converter;
pub mod converters;
pub mod document;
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
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod media;
// Without the audio family, what stands in for the media hub: the
// stream-copy options, which the conversion options and the command line
// name in every build.
#[cfg(not(any(feature = "audio", not(feature = "trimmed"))))]
pub mod media {
    pub mod options;
}
pub mod order;
pub mod planner;
pub mod registry;
#[cfg(any(feature = "pdf", feature = "images", not(feature = "trimmed")))]
pub mod simd;
pub mod threads;
pub mod value;
