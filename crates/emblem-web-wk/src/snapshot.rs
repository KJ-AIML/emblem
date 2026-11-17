//! Pictures of a page: the PNG a script asks for (`Effect::Screenshot`) and the snapshot a
//! sleeping tab keeps (`Effect::DestroyView {snapshot: true}`).
//!
//! **Screenshot files.** The picture goes to `<profile dir>/screenshots/<name>` and nowhere else,
//! whatever the script sent (`Effect::Screenshot`'s contract):
//! - `name` must be a plain file name (`page.screenshot` checks it; this checks again): 1 to 64
//!   of `[A-Za-z0-9._-]`, ending in `.png`, not starting with a dot;
//! - the `screenshots` folder is created when it is missing, and must then be a real folder, not
//!   a link to one;
//! - what is at `<name>` now must be nothing or a regular file: a link, a folder or a FIFO there is
//!   refused, and left as it is;
//! - the picture is written to a new file `screenshots/.<name>.<pid>.tmp`, opened with
//!   `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW` (so it is a file this call made, never one that
//!   was there), and then `rename`d onto `<name>`. A rename replaces the directory entry and never
//!   writes into the file that was there, so a hard link at `<name>` to a file elsewhere leaves
//!   that file as it was. A temp file left by a crash is removed first (removing a link removes
//!   the link, not its target), and on any failure the temp file is removed.

#![allow(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{NSDictionary, NSURL};
use objc2_web_kit::WKWebsiteDataStore;

/// The folder under the profile folder that screenshots go to.
pub const SCREENSHOTS: &str = "screenshots";

/// The longest screenshot file name, in bytes.
const MAX_NAME: usize = 64;

/// What a sleeping tab keeps, in memory only, until it is restored or forgotten.
pub(crate) struct Sleep {
    /// `WKWebView.interactionState`: the back-forward list and scroll positions.
    pub state: Option<Retained<AnyObject>>,
    /// The page's URL, for when there is no interaction state.
    pub url: Option<Retained<NSURL>>,
    /// The picture taken as it went to sleep (it arrives a moment after `DestroyView`).
    pub snapshot: Option<Retained<NSImage>>,
    /// The data store the view used: kept, so a restored view is on the same one (a space's, a
    /// profile's, the world's, or a private tab's own, whose cookies survive the nap).
    pub store: Retained<WKWebsiteDataStore>,
    /// Was it a private tab's (`store` is then its own, never one of the engine's)?
    pub private: bool,
    /// Which nap this is: a snapshot that arrives after the tab was woken or forgotten (and maybe
    /// put to sleep again) is dropped.
    pub nap: u64,
}

/// Is `name` a screenshot file name (see the module docs)?
pub fn is_screenshot_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && !name.starts_with('.')
        && name.ends_with(".png")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Writes `bytes` to `<profile_dir>/screenshots/<name>` (see the module docs). Returns the path
/// written.
pub fn write_screenshot(profile_dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    if !is_screenshot_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name:?} is not a screenshot file name"),
        ));
    }
    let folder = profile_dir.join(SCREENSHOTS);
    fs::create_dir_all(&folder)?;
    let meta = fs::symlink_metadata(&folder)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a folder", folder.display()),
        ));
    }
    let path = folder.join(name);
    match fs::symlink_metadata(&path) {
        Ok(there) if !there.file_type().is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", path.display()),
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let tmp = folder.join(format!(".{name}.{}.tmp", std::process::id()));
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let written = write_new(&tmp, bytes).and_then(|()| fs::rename(&tmp, &path));
    if written.is_err() {
        let _cleanup = fs::remove_file(&tmp);
    }
    written.map(|()| path)
}

/// Writes `bytes` to a file at `path` that this call creates (`O_EXCL`, `O_NOFOLLOW`).
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

/// `image` as PNG bytes (through its TIFF representation and `NSBitmapImageRep`).
pub(crate) fn png_bytes(image: &NSImage) -> Option<Vec<u8>> {
    let tiff = image.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let properties = NSDictionary::new();
    // SAFETY: `rep` is a live bitmap; an empty properties dictionary is allowed ("pass an empty
    // dictionary for the defaults"), and its key/value types are what the method takes.
    let png =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }?;
    Some(png.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn names_are_plain_png_file_names() {
        for ok in ["x.png", "page-1.png", "A_b.c.png"] {
            assert!(is_screenshot_name(ok), "{ok}");
        }
        let long = format!("{}.png", "a".repeat(61));
        for bad in [
            "",
            ".png",
            ".x.png",
            "x.jpg",
            "a/b.png",
            "../x.png",
            "x .png",
            "x\0.png",
            long.as_str(),
        ] {
            assert!(!is_screenshot_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn writes_and_replaces_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_screenshot(dir.path(), "x.png", b"one").unwrap();
        assert_eq!(path, dir.path().join("screenshots/x.png"));
        assert_eq!(fs::read(&path).unwrap(), b"one");
        write_screenshot(dir.path(), "x.png", b"2").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"2");
    }

    #[test]
    fn refuses_a_link_and_leaves_its_target_alone() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, b"keep").unwrap();
        fs::create_dir(dir.path().join(SCREENSHOTS)).unwrap();
        symlink(&target, dir.path().join("screenshots/x.png")).unwrap();
        assert!(write_screenshot(dir.path(), "x.png", b"evil").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        // A dangling link is refused too (O_CREAT would otherwise create its target).
        let missing = dir.path().join("missing.txt");
        symlink(&missing, dir.path().join("screenshots/y.png")).unwrap();
        assert!(write_screenshot(dir.path(), "y.png", b"evil").is_err());
        assert!(!missing.exists());
    }

    #[test]
    fn does_not_write_through_a_hard_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"keep").unwrap();
        fs::create_dir(dir.path().join(SCREENSHOTS)).unwrap();
        let shot = dir.path().join("screenshots/x.png");
        fs::hard_link(&outside, &shot).unwrap();
        write_screenshot(dir.path(), "x.png", b"new").unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert_eq!(fs::read(&shot).unwrap(), b"new");
        let left: Vec<_> = fs::read_dir(dir.path().join(SCREENSHOTS))
            .unwrap()
            .collect();
        assert_eq!(left.len(), 1, "no temp file left");
    }

    #[test]
    fn a_stale_temp_link_is_removed_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"keep").unwrap();
        fs::create_dir(dir.path().join(SCREENSHOTS)).unwrap();
        let tmp = format!("screenshots/.x.png.{}.tmp", std::process::id());
        symlink(&outside, dir.path().join(tmp)).unwrap();
        write_screenshot(dir.path(), "x.png", b"new").unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert_eq!(
            fs::read(dir.path().join("screenshots/x.png")).unwrap(),
            b"new"
        );
    }

    #[test]
    fn refuses_a_linked_screenshots_folder() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, dir.path().join(SCREENSHOTS)).unwrap();
        assert!(write_screenshot(dir.path(), "x.png", b"evil").is_err());
        assert!(!elsewhere.join("x.png").exists());
    }

    #[test]
    fn refuses_a_folder_a_fifo_and_a_bad_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("screenshots/d.png")).unwrap();
        assert!(write_screenshot(dir.path(), "d.png", b"x").is_err());
        let fifo = dir.path().join("screenshots/f.png");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: `c` is a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(write_screenshot(dir.path(), "f.png", b"x").is_err());
        assert!(write_screenshot(dir.path(), "../x.png", b"x").is_err());
        assert!(!dir.path().join("x.png").exists());
    }
}
