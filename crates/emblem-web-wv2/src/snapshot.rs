//! Safe screenshot writing into `<profile_dir>\screenshots\<name>` (refusing path traversal and
//! symlinks/reparse points).

use std::io;
use std::path::{Path, PathBuf};

const SCREENSHOTS: &str = "screenshots";

/// Validates that `name` is a single safe `.png` file name (no path separators, no leading dot).
pub(crate) fn is_safe_screenshot_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.ends_with(".png")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Writes `bytes` into `<profile_dir>\screenshots\<name>`. Refuses symlinks/reparse points and
/// unsafe names.
pub fn write_screenshot(profile_dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    if !is_safe_screenshot_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid screenshot file name",
        ));
    }
    let folder = profile_dir.join(SCREENSHOTS);
    if let Ok(meta) = std::fs::symlink_metadata(&folder)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "screenshots folder is a symlink",
        ));
    }
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(name);
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "screenshot target is not a regular file",
        ));
    }
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_name_validation_refuses_traversal_and_non_png() {
        assert!(is_safe_screenshot_name("shot_1.png"));
        assert!(!is_safe_screenshot_name(""));
        assert!(!is_safe_screenshot_name(".hidden.png"));
        assert!(!is_safe_screenshot_name("../escape.png"));
        assert!(!is_safe_screenshot_name(r"a\b.png"));
        assert!(!is_safe_screenshot_name("shot.jpg"));
    }

    #[test]
    fn write_screenshot_writes_inside_screenshots_dir() {
        let dir = tempfile::tempdir().unwrap();
        let out = write_screenshot(dir.path(), "page.png", b"PNGDATA").unwrap();
        assert_eq!(out, dir.path().join("screenshots").join("page.png"));
        assert_eq!(std::fs::read(&out).unwrap(), b"PNGDATA");
    }
}
