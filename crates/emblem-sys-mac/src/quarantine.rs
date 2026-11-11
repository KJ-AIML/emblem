//! Takes the download quarantine mark (`com.apple.quarantine`) off a tree that Emblem unpacked.
//!
//! **Why.** The app's `Info.plist` says `LSFileQuarantineEnabled`, so macOS may mark files the app
//! writes as quarantined, and a quarantined, non-notarised app is blocked by Gatekeeper at its first
//! launch (System Settings > Privacy & Security > Open Anyway). The update swap puts a tree Emblem
//! wrote in place of the app, so a mark on it would block the browser from ever starting again.
//! Whether macOS really marks these files was not settled by any test here (the owner's first-release
//! check in `docs/emblem/updates.md` settles it), so the mark is removed whatever the answer: the
//! bytes were just verified against Emblem's own key (the signed feed, SHA-256, the archive's
//! signature), and the unpacker made every file itself. This is what Sparkle does.
//!
//! Only that one attribute is removed, from every file and folder of the tree, without following a
//! link (`XATTR_NOFOLLOW`; the unpacker never makes one). "No such attribute" is the normal case and
//! is ignored, and so is a volume with no extended attributes at all (`ENOTSUP`: no mark can be
//! there); any other failure is an error, so a tree whose mark cannot be removed is not swapped in.

#![allow(unsafe_code)]

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

/// The attribute Gatekeeper reads.
pub const QUARANTINE: &str = "com.apple.quarantine";

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path with a NUL"))
}

/// Removes the quarantine mark from `path` itself (a link is not followed); a path that has none is
/// fine.
fn clear_one(path: &Path) -> io::Result<()> {
    let path = c_path(path)?;
    let name = CString::new(QUARANTINE)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a name with a NUL"))?;
    // SAFETY: `path` and `name` are NUL-terminated C strings that live until after the call, and
    // `removexattr` only reads them; `XATTR_NOFOLLOW` is its documented option.
    let rc = unsafe { libc::removexattr(path.as_ptr(), name.as_ptr(), libc::XATTR_NOFOLLOW) };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error().is_some_and(means_no_mark) {
        Ok(())
    } else {
        Err(error)
    }
}

/// Does this `removexattr` error number mean there is no mark to remove: the file has no such
/// attribute (`ENOATTR`, the normal case), or the volume has no extended attributes at all
/// (`ENOTSUP`: macOS emulates them on most volumes, but not on every one)?
fn means_no_mark(errno: i32) -> bool {
    errno == libc::ENOATTR || errno == libc::ENOTSUP
}

/// Removes the quarantine mark from `root` and everything under it (see the module docs).
pub fn clear_tree(root: &Path) -> io::Result<()> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        clear_one(&path)?;
        // A link is never followed: only a real folder is walked.
        if std::fs::symlink_metadata(&path)?.is_dir() {
            for child in std::fs::read_dir(&path)? {
                pending.push(child?.path());
            }
        }
    }
    Ok(())
}

/// Does `path` itself carry the quarantine mark? (For tests.)
#[cfg(test)]
pub(crate) fn has_quarantine(path: &Path) -> bool {
    let (Ok(path), Ok(name)) = (c_path(path), CString::new(QUARANTINE)) else {
        return false;
    };
    // SAFETY: both are NUL-terminated C strings that live for the call; a null buffer with size 0
    // asks only for the attribute's size, which `getxattr` documents; nothing is written.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    size >= 0
}

/// Puts the quarantine mark on `path`, as the system would. (For tests.)
#[cfg(test)]
pub(crate) fn set_quarantine(path: &Path) -> io::Result<()> {
    let path = c_path(path)?;
    let name = CString::new(QUARANTINE)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a name with a NUL"))?;
    let value = b"0083;00000000;Emblem;";
    // SAFETY: `path` and `name` are NUL-terminated C strings that live for the call; `value` is a
    // live buffer of the length passed; `setxattr` only reads them.
    let rc = unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast::<libc::c_void>(),
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Every file and folder under `root` (and `root`), for tests that look at all of them.
#[cfg(test)]
pub(crate) fn all_paths(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![root.to_path_buf()];
    let mut at = 0;
    while let Some(path) = out.get(at).cloned() {
        at += 1;
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            for child in std::fs::read_dir(&path).unwrap() {
                out.push(child.unwrap().path());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Emblem.app");
        std::fs::create_dir_all(root.join("Contents/MacOS")).unwrap();
        std::fs::write(root.join("Contents/Info.plist"), b"p").unwrap();
        std::fs::write(root.join("Contents/MacOS/emblem"), b"x").unwrap();
        (dir, root)
    }

    #[test]
    fn the_mark_is_removed_from_every_file_and_folder_and_only_that_mark() {
        let (_keep, root) = tree();
        for path in all_paths(&root) {
            set_quarantine(&path).unwrap();
            assert!(has_quarantine(&path), "{path:?} was not marked");
        }
        // Another attribute is left alone.
        let other = root.join("Contents/Info.plist");
        let name = CString::new("com.apple.test").unwrap();
        let path = c_path(&other).unwrap();
        // SAFETY: C strings and a live one-byte buffer, for the call; only read.
        let rc =
            unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), b"v".as_ptr().cast(), 1, 0, 0) };
        assert_eq!(rc, 0);
        clear_tree(&root).unwrap();
        for path in all_paths(&root) {
            assert!(!has_quarantine(&path), "{path:?} is still marked");
        }
        // SAFETY: as above; a null buffer asks for the size only.
        let size =
            unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0) };
        assert_eq!(size, 1, "the other attribute was removed too");
        // A tree with no mark at all is fine (the normal case).
        clear_tree(&root).unwrap();
    }

    #[test]
    fn a_link_is_not_followed_and_what_it_points_at_keeps_its_mark() {
        let (keep, root) = tree();
        let outside = keep.path().join("outside.txt");
        std::fs::write(&outside, b"o").unwrap();
        set_quarantine(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("Contents/link")).unwrap();
        clear_tree(&root).unwrap();
        assert!(
            has_quarantine(&outside),
            "a link was followed out of the tree"
        );
    }

    /// The reviewer's N4: which `removexattr` failures mean "there is no mark here". A volume that
    /// has no extended attributes at all answers `ENOTSUP`: no attribute can be on it, so nothing is
    /// to be removed and the update must not be refused for it. Every other failure is a real one.
    #[test]
    fn a_missing_mark_or_a_volume_without_attributes_is_not_a_failure() {
        let table = [
            (libc::ENOATTR, true),
            (libc::ENOTSUP, true),
            (libc::EACCES, false),
            (libc::EPERM, false),
            (libc::EROFS, false),
            (libc::EIO, false),
            (libc::ENOENT, false),
            (libc::EINVAL, false),
        ];
        for (errno, none_here) in table {
            assert_eq!(
                means_no_mark(errno),
                none_here,
                "{}",
                io::Error::from_raw_os_error(errno)
            );
        }
    }

    #[test]
    fn a_path_that_is_not_there_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(clear_tree(&dir.path().join("missing")).is_err());
    }
}
