//! Recycle Bin contract on Windows (W5 implements `IFileOperation` with `FOF_ALLOWUNDO`).

use std::path::Path;

pub fn recycle(_path: &Path, done: impl FnOnce(bool) + 'static) {
    done(false);
}
