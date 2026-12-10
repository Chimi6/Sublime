//! Sublime: universal efficient file conversion.
//!
//! The library never prints. It emits typed events through a sink that the
//! caller provides. See `DOCS/CONTRIBUTING.md` for the drop-in recipe.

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
pub mod order;
pub mod planner;
pub mod registry;
pub mod value;
