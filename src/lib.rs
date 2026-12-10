//! Sublime: universal efficient file conversion.
//!
//! The library never prints. It emits typed events through a sink that the
//! caller provides. See `DOCS/CONTRIBUTING.md` for the drop-in recipe.

pub mod audio;
pub mod cli;
pub mod converter;
pub mod converters;
pub mod document;
pub mod event;
pub mod format;
pub mod image;
#[cfg(feature = "dev-tools")]
pub mod inspect;
pub mod io;
pub mod limits;
pub mod media;
pub mod order;
pub mod planner;
pub mod registry;
pub mod threads;
pub mod value;
