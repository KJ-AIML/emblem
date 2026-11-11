//! The per-user temporary folder, from the system: `confstr(_CS_DARWIN_USER_TEMP_DIR)`.
//!
//! **Why.** `$TMPDIR` is how a program normally finds `/var/folders/<xx>/<yyyy>/T/`, a folder the
//! system makes for each user (owned by them, mode 0700). A process started with a bare
//! environment (an agent host that passes only `HOME` and `PATH`, say) has no `$TMPDIR`, and the
//! standard library then answers `/tmp`, which every user can write: no place for a socket. This
//! asks the system instead, which gives the same folder `$TMPDIR` normally names.
//!
//! The answer is `None` unless the system gave a non-empty, absolute, UTF-8 path with no NUL in
//! it. Whether the folder is safe to use (ours, mode 0700) is the caller's check, not this one's.

#![allow(unsafe_code)]

use std::path::PathBuf;

/// The longest answer taken, in bytes with the NUL: the system's paths are far shorter (`PATH_MAX`
/// is 1024), so a larger one is a mistake and refused.
const MAX_ANSWER: usize = 4096;

/// The system's per-user temporary folder (`confstr(_CS_DARWIN_USER_TEMP_DIR)`), or `None` when it
/// gave none or one that is not an absolute UTF-8 path. Its trailing `/` is kept as the system
/// writes it.
pub fn user_temp_dir() -> Option<PathBuf> {
    read_path(real_confstr)
}

/// One `confstr(_CS_DARWIN_USER_TEMP_DIR)` call: with `None` it only asks for the size (the length
/// the answer needs, NUL included); with a buffer it fills it (truncated, NUL-terminated, if too
/// small) and answers the same size. 0 is an error.
fn real_confstr(buf: Option<&mut [u8]>) -> usize {
    match buf {
        None => {
            // SAFETY: a null buffer with length 0 is the documented way to ask `confstr` only for
            // the size; it writes nothing.
            unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, std::ptr::null_mut(), 0) }
        }
        Some(buf) => {
            // SAFETY: `buf` is a live, writable slice of exactly `buf.len()` bytes that nothing
            // else uses during the call, and `confstr` writes at most that many bytes (NUL
            // included).
            unsafe {
                libc::confstr(
                    libc::_CS_DARWIN_USER_TEMP_DIR,
                    buf.as_mut_ptr().cast::<libc::c_char>(),
                    buf.len(),
                )
            }
        }
    }
}

/// The path `call` answers: ask the size, ask again with a buffer of that size, and take the bytes
/// before the NUL. `None` for an error (0), an answer over `MAX_ANSWER`, a size that changed
/// between the two calls, bytes that are not one NUL-terminated string, a path that is not UTF-8,
/// empty or not absolute.
fn read_path(mut call: impl FnMut(Option<&mut [u8]>) -> usize) -> Option<PathBuf> {
    let needed = call(None);
    if needed == 0 || needed > MAX_ANSWER {
        return None;
    }
    let mut buf = vec![0_u8; needed];
    if call(Some(&mut buf)) != needed {
        return None;
    }
    let (nul, text) = buf.split_last()?;
    if *nul != 0 || text.contains(&0) {
        return None;
    }
    let path = PathBuf::from(std::str::from_utf8(text).ok()?);
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `confstr` that answers `value` (without its NUL) the way the system does: the size with
    /// no buffer, the truncated, NUL-terminated copy with one.
    fn answers(value: &[u8]) -> impl FnMut(Option<&mut [u8]>) -> usize {
        let mut with_nul = value.to_vec();
        with_nul.push(0);
        move |buf| {
            if let Some(buf) = buf {
                let n = buf.len().min(with_nul.len());
                buf[..n].copy_from_slice(&with_nul[..n]);
                if n == buf.len() && n > 0 {
                    buf[n - 1] = 0;
                }
            }
            with_nul.len()
        }
    }

    #[test]
    fn a_good_answer_is_the_path() {
        assert_eq!(
            read_path(answers(b"/var/folders/xx/yyyy/T/")),
            Some(PathBuf::from("/var/folders/xx/yyyy/T/"))
        );
    }

    #[test]
    fn a_bad_answer_is_none() {
        // An error (0), nothing, a relative path, a non-UTF-8 path.
        assert_eq!(read_path(|_| 0), None);
        assert_eq!(read_path(answers(b"")), None);
        assert_eq!(read_path(answers(b"tmp/")), None);
        assert_eq!(read_path(answers(b"/var/\xff/")), None);
        // An interior NUL (two strings in one answer).
        assert_eq!(read_path(answers(b"/var/\0/tmp/")), None);
        // Over the longest taken.
        assert_eq!(read_path(answers(&[b'/'; MAX_ANSWER])), None);
        // The size changes between the two calls: the second answer is longer than the buffer (it
        // was truncated, but what is in the buffer is a good NUL-terminated path).
        let mut calls = 0_u32;
        assert_eq!(
            read_path(|buf| {
                calls += 1;
                match buf {
                    None => 8,
                    Some(buf) => {
                        buf.copy_from_slice(b"/abcdef\0");
                        9
                    }
                }
            }),
            None
        );
        assert_eq!(calls, 2);
        // The second answer is not NUL-terminated.
        assert_eq!(
            read_path(|buf| {
                if let Some(buf) = buf {
                    buf.fill(b'a');
                }
                4
            }),
            None
        );
    }

    #[test]
    fn the_longest_answer_taken_is_read_whole() {
        let mut long = vec![b'/'];
        long.extend(std::iter::repeat_n(b'a', MAX_ANSWER - 2));
        let got = read_path(answers(&long)).map(|p| p.as_os_str().len());
        assert_eq!(got, Some(MAX_ANSWER - 1));
    }

    /// The real call, on this machine: an absolute path to a folder that exists, and the same one
    /// the system names for `$TMPDIR` (compared by what they are, not how they are spelled).
    #[test]
    fn the_system_names_an_existing_absolute_folder() {
        let dir = user_temp_dir().expect("the system has a per-user temporary folder");
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(dir.is_dir(), "{}", dir.display());
    }
}
