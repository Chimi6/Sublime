//! What stands in for `io::pdf` in a build without the pdf family: the
//! account of characters no font covers, which a host may ask of any
//! text, and which is empty here, since nothing is set in a PDF.

pub mod compose {
    use std::sync::Arc;

    use crate::io::font::Font;

    /// Characters no font covers: none, in a build that writes no PDF.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub struct Uncovered {
        pub count: usize,
        pub scripts: Vec<(&'static str, usize)>,
        pub sample: String,
    }

    impl Uncovered {
        pub fn of(_text: &str, _fonts: &[Arc<Font>]) -> Uncovered {
            Uncovered::default()
        }

        pub fn ranked(&self) -> Vec<(&'static str, usize)> {
            self.scripts.clone()
        }
    }
}
