//! Helpers shared by the tests of the `icon` module.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Temp file that is removed on drop, even if an assertion fails first.
pub(super) struct TempFile(PathBuf);

impl TempFile {
    /// Reserve a unique path; the file is not created.
    pub(super) fn new(extension: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "osd-icon-test-{}-{n}.{extension}",
            std::process::id()
        )))
    }

    pub(super) fn with_contents(extension: &str, contents: &[u8]) -> Self {
        let file = Self::new(extension);
        fs::write(file.path(), contents).unwrap();
        file
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
