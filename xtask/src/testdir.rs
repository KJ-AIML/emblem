//! A throw-away directory for tests: under the OS temp dir, named for the test and this process,
//! removed when dropped.

use std::path::{Path, PathBuf};

pub struct TempDir(PathBuf);

impl TempDir {
    /// An empty directory. `name` must be unique among the tests of one run.
    pub fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("emblem-xtask-{name}-{}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}
