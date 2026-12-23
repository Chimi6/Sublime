//! NumPy's `.npy`: a header that is a Python dict literal, then the raw
//! array (`reader`, `writer`). Nothing is ever unpickled: an array of
//! Python objects is refused.

mod literal;
pub mod reader;
pub mod writer;

pub use reader::{Array, Column, Dtype, Field, Kind, NpyError, Scalar, Value, parse};

/// The first bytes of every `.npy` file.
pub const MAGIC: &[u8] = b"\x93NUMPY";
