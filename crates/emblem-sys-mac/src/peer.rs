//! Who is on the other end of the script socket (ADR-010 decision 3): the approval sheet shows
//! the person the process asking to drive their profile.
//!
//! - **The signature comes from the socket's audit token** (`LOCAL_PEERTOKEN`), not its pid: a
//!   pid can be reused between the connection and the check, an audit token cannot. The Security
//!   framework checks the running code's signature (`SecCodeCopyGuestWithAttributes` with
//!   `kSecGuestAttributeAudit`, then `SecCodeCheckValidity`) and reads its identifier and team.
//! - The pid (`LOCAL_PEERPID`) and the executable path (`proc_pidpath`) are what the sheet
//!   names; they are labels for the person, never what trust is decided on.
//! - Anything that cannot be read is said plainly (`Signing::Unknown`, a `None` path): the sheet
//!   then warns, it never guesses.

#![allow(unsafe_code)]

use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::ptr::NonNull;

use objc2_core_foundation::{CFData, CFDictionary, CFRetained, CFString, CFType};
use objc2_security::{SecCSFlags, SecCode, SecStaticCode, kSecCSSigningInformation};

/// The size of a BSD `audit_token_t`: eight `u32`s.
const AUDIT_TOKEN_BYTES: usize = 32;

/// `errSecCSUnsigned`: the code has no signature at all.
const ERR_SEC_CS_UNSIGNED: i32 = -67062;

/// The process at the other end of a socket, as far as it can be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    /// Its process id, if the socket gave one.
    pub pid: Option<i32>,
    /// Its executable's path, if the system gave one.
    pub path: Option<String>,
    /// Its code signature.
    pub signing: Signing,
}

/// What the running code's signature says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signing {
    /// A valid signature, with its identifier (`com.example.agent`) and team (`ABCDE12345`;
    /// `None` for an ad-hoc or platform signature that has no team).
    Signed {
        identifier: Option<String>,
        team: Option<String>,
    },
    /// No signature at all.
    Unsigned,
    /// A signature that does not hold (changed since it was signed, or revoked).
    Invalid,
    /// The signature could not be checked.
    Unknown,
}

/// Who is on the other end of `stream`.
pub fn identify(stream: &UnixStream) -> PeerIdentity {
    let fd = stream.as_raw_fd();
    let pid = peer_pid(fd);
    PeerIdentity {
        pid,
        path: pid.and_then(executable_path),
        signing: peer_audit_token(fd).map_or(Signing::Unknown, |token| signing_of(&token)),
    }
}

/// `getsockopt(SOL_LOCAL, option)` into `out`, which must be exactly the option's size.
fn local_option(fd: RawFd, option: libc::c_int, out: &mut [u8]) -> bool {
    let Ok(want) = libc::socklen_t::try_from(out.len()) else {
        return false;
    };
    let mut len = want;
    // SAFETY: `fd` is an open socket (the caller's `UnixStream`); `out` is a writable buffer of
    // `len` bytes and `len` is a valid in/out length for it.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            option,
            out.as_mut_ptr().cast(),
            &mut len,
        )
    };
    rc == 0 && len == want
}

/// The peer's process id (`LOCAL_PEERPID`).
fn peer_pid(fd: RawFd) -> Option<i32> {
    let mut bytes = [0_u8; size_of::<libc::pid_t>()];
    local_option(fd, libc::LOCAL_PEERPID, &mut bytes).then(|| libc::pid_t::from_ne_bytes(bytes))
}

/// The peer's audit token (`LOCAL_PEERTOKEN`), as the bytes the Security framework takes.
fn peer_audit_token(fd: RawFd) -> Option<[u8; AUDIT_TOKEN_BYTES]> {
    let mut token = [0_u8; AUDIT_TOKEN_BYTES];
    local_option(fd, libc::LOCAL_PEERTOKEN, &mut token).then_some(token)
}

/// The executable path of process `pid` (`proc_pidpath`).
fn executable_path(pid: i32) -> Option<String> {
    let size = usize::try_from(libc::PROC_PIDPATHINFO_MAXSIZE).ok()?;
    let mut buffer = vec![0_u8; size];
    let len = u32::try_from(buffer.len()).ok()?;
    // SAFETY: `buffer` is writable for `len` bytes; `proc_pidpath` writes at most that many and
    // returns how many it wrote, or 0 / a negative on failure.
    let wrote = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), len) };
    let wrote = usize::try_from(wrote).ok().filter(|n| *n > 0)?;
    buffer.truncate(wrote);
    String::from_utf8(buffer).ok()
}

/// `kSecGuestAttributeAudit`.
fn guest_attribute_audit() -> &'static CFString {
    // SAFETY: a constant the Security framework exports, valid for the life of the process.
    unsafe { objc2_security::kSecGuestAttributeAudit }
}

/// `kSecCodeInfoIdentifier`.
fn info_identifier() -> &'static CFString {
    // SAFETY: as above.
    unsafe { objc2_security::kSecCodeInfoIdentifier }
}

/// `kSecCodeInfoTeamIdentifier`.
fn info_team() -> &'static CFString {
    // SAFETY: as above.
    unsafe { objc2_security::kSecCodeInfoTeamIdentifier }
}

/// The signature of the code running with audit token `token`.
fn signing_of(token: &[u8; AUDIT_TOKEN_BYTES]) -> Signing {
    let data = CFData::from_bytes(token);
    let attributes =
        CFDictionary::<CFString, CFType>::from_slices(&[guest_attribute_audit()], &[data.as_ref()]);
    let opaque: &CFDictionary = attributes.as_ref();
    let mut guest: *mut SecCode = std::ptr::null_mut();
    // SAFETY: `opaque` is a live CF dictionary of CF keys and values; `guest` is a valid
    // out-parameter for one `SecCode` reference.
    let status = unsafe {
        SecCode::copy_guest_with_attributes(
            None,
            Some(opaque),
            SecCSFlags::DefaultFlags,
            NonNull::from(&mut guest),
        )
    };
    let Some(guest) = NonNull::new(guest).filter(|_| status == 0) else {
        return Signing::Unknown;
    };
    // SAFETY: on success the framework wrote a +1 (copy rule) reference that nothing else
    // releases: `CFRetained` takes that one reference.
    let code: CFRetained<SecCode> = unsafe { CFRetained::from_raw(guest) };
    // SAFETY: `code` is a live SecCode; no requirement is checked beyond the signature itself.
    let valid = unsafe { code.check_validity(SecCSFlags::DefaultFlags, None) };
    match valid {
        0 => {}
        ERR_SEC_CS_UNSIGNED => return Signing::Unsigned,
        _ => return Signing::Invalid,
    }
    let mut static_code: *const SecStaticCode = std::ptr::null();
    // SAFETY: `code` is a live SecCode; `static_code` is a valid out-parameter.
    let status =
        unsafe { code.copy_static_code(SecCSFlags::DefaultFlags, NonNull::from(&mut static_code)) };
    let Some(static_code) = NonNull::new(static_code.cast_mut()).filter(|_| status == 0) else {
        return Signing::Signed {
            identifier: None,
            team: None,
        };
    };
    // SAFETY: a +1 reference written on success, as above.
    let static_code: CFRetained<SecStaticCode> = unsafe { CFRetained::from_raw(static_code) };
    let mut info: *const CFDictionary = std::ptr::null();
    // SAFETY: `static_code` is a live SecStaticCode; `info` is a valid out-parameter.
    let status = unsafe {
        SecCode::copy_signing_information(
            &static_code,
            SecCSFlags(kSecCSSigningInformation),
            NonNull::from(&mut info),
        )
    };
    let Some(info) = NonNull::new(info.cast_mut()).filter(|_| status == 0) else {
        return Signing::Signed {
            identifier: None,
            team: None,
        };
    };
    // SAFETY: a +1 reference written on success, as above.
    let info: CFRetained<CFDictionary> = unsafe { CFRetained::from_raw(info) };
    // SAFETY: a signing-information dictionary's keys are CFStrings and its values CF objects.
    let info: CFRetained<CFDictionary<CFString, CFType>> =
        unsafe { CFRetained::cast_unchecked(info) };
    let text = |key: &CFString| {
        info.get(key)
            .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string))
    };
    Signing::Signed {
        identifier: text(info_identifier()),
        team: text(info_team()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ends of a socket pair are this test process: its pid, its own executable, and the
    /// signature the test binary has (cargo builds it ad-hoc signed on Apple Silicon, so it is
    /// signed with no team, or reported plainly when it cannot be read; never a made-up identity).
    #[test]
    fn a_socket_pair_names_this_process() {
        let (a, _b) = UnixStream::pair().unwrap();
        let me = identify(&a);
        assert_eq!(me.pid, Some(i32::try_from(std::process::id()).unwrap()));
        let exe = std::env::current_exe().unwrap();
        let path = me.path.as_deref().expect("an executable path");
        assert_eq!(
            std::fs::canonicalize(path).unwrap(),
            std::fs::canonicalize(&exe).unwrap()
        );
        match &me.signing {
            Signing::Signed { team, .. } => assert!(team.is_none(), "{team:?}"),
            Signing::Unsigned | Signing::Unknown | Signing::Invalid => {}
        }
    }

    #[test]
    fn an_unknown_pid_has_no_path() {
        assert_eq!(executable_path(i32::MAX), None);
    }

    /// A token of zeros is no running code: unknown, never "signed".
    #[test]
    fn a_made_up_token_is_not_trusted() {
        let s = signing_of(&[0_u8; AUDIT_TOKEN_BYTES]);
        assert!(!matches!(s, Signing::Signed { .. }), "{s:?}");
    }
}
