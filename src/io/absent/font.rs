//! What stands in for `io::font` in a build without the pdf family, the
//! one format that sets text in fonts: the font type the conversion
//! options carry, which nothing can make here, and a reader that says why.

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontError(pub String);

impl std::fmt::Display for FontError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for FontError {}

/// A font, which this build never holds.
pub struct Font {
    pub glyph_count: u16,
    pub family: String,
    absent: std::convert::Infallible,
}

impl std::fmt::Debug for Font {
    fn fmt(&self, _formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.absent {}
    }
}

impl Font {
    /// Refuses every font: there is no PDF to set text in.
    pub fn parse(_data: Arc<Vec<u8>>, _face: u32) -> Result<Font, FontError> {
        Err(FontError(
            "fonts are for writing PDF and drawing SVG, which are not in this build".to_string(),
        ))
    }

    pub fn data(&self) -> &[u8] {
        match self.absent {}
    }

    pub fn check_embeddable(&self) -> Result<(), FontError> {
        match self.absent {}
    }

    pub fn has_glyf(&self) -> bool {
        match self.absent {}
    }
}
