//! A place for a test's files that is gone when the test ends, passed or not.

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A path under the temporary folder, for a file or a folder. Dropping it
/// removes what stands there.
pub struct Scratch(PathBuf);

impl Scratch {
    /// The path `name` of this process, with nothing there yet.
    pub fn new(name: &str) -> Scratch {
        let scratch =
            Scratch(std::env::temp_dir().join(format!("sublime-{}-{name}", std::process::id())));
        scratch.clear();
        scratch
    }

    fn clear(&self) {
        if self.0.is_dir() {
            let _ = fs::remove_dir_all(&self.0);
        } else {
            let _ = fs::remove_file(&self.0);
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Deref for Scratch {
    type Target = PathBuf;

    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
