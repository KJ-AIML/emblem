//! Pictures of a page: the PNG a script asks for (`Effect::Screenshot`) and the snapshot a
//! sleeping tab keeps (`Effect::DestroyView {snapshot: true}`).
//!
//! **Screenshot files.** The picture goes to `<profile dir>/screenshots/<name>` and nowhere else,
//! whatever the script sent (`Effect::Screenshot`'s contract):
//! - `name` must be a plain file name (`page.screenshot` checks it; this checks again): 1 to 64
//!   of `[A-Za-z0-9._-]`, ending in `.png`, not starting with a dot;
//! - the `screenshots` folder is created when it is missing, and must then be a real folder, not
//!   a link to one;
//! - the file is opened with `O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW` (a link is refused, not
//!   followed) and `O_NONBLOCK` (so a FIFO left there cannot hang the main thread), and what was
//!   opened must be a regular file before a byte is written.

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
    /// A private tab's own data store: kept, so its cookies survive the nap.
    pub private_store: Option<Retained<WKWebsiteDataStore>>,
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
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    file.write_all(bytes)?;
    file.flush()?;
    Ok(path)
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
