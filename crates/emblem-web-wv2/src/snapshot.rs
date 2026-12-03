//! Safe screenshot writing into `<profile_dir>\screenshots\<name>` (refusing path traversal and
//! symlinks/reparse points, writing atomically via a temporary file and rename).

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const SCREENSHOTS: &str = "screenshots";
static NEXT_TMP: AtomicU64 = AtomicU64::new(1);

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

/// Writes `bytes` into `<profile_dir>\screenshots\<name>` via a newly created temporary file and
/// atomic rename (`MoveFileExW` on Windows). Refuses symlinks/reparse points and unsafe names.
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

    let pid = std::process::id();
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp_path = folder.join(format!(".emblem-shot-{pid}-{seq}.tmp"));
    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp_path, &path)
    })();
    if let Err(err) = write_res {
        let _cleaned = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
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
    fn write_screenshot_writes_atomically_and_replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = write_screenshot(dir.path(), "page.png", b"PNGDATA-1").unwrap();
        assert_eq!(out, dir.path().join("screenshots").join("page.png"));
        assert_eq!(std::fs::read(&out).unwrap(), b"PNGDATA-1");

        // Replacing an existing screenshot leaves no leftover `.tmp` files.
        let out2 = write_screenshot(dir.path(), "page.png", b"PNGDATA-2").unwrap();
        assert_eq!(out2, out);
        assert_eq!(std::fs::read(&out2).unwrap(), b"PNGDATA-2");
        let entries: Vec<String> = std::fs::read_dir(dir.path().join("screenshots"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["page.png"]);
    }
}
