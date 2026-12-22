//! Vector drawing: what turns paths into pixels, whatever format the paths
//! came from. A reader builds a list of items in device pixels (`list`)
//! and `compose` draws it, a band of rows at a time, into a row sink.
//!
//! Lowest first: `geom` (points, transforms, paths, flattening), `raster`
//! (anti-aliased coverage of polygons), `stroke` (outlines of strokes),
//! `shape` (a path with what it takes to make its edges), `paint` (solid,
//! gradient and pattern colours), `blend`, `list`, `filter` (blurs, shadows
//! and the like), `compose`. Nothing here knows SVG.

pub mod blend;
pub mod compose;
pub mod filter;
pub mod geom;
pub mod list;
pub mod paint;
pub mod raster;
pub mod shape;
pub mod stroke;
