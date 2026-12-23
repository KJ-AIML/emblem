//! Who is on the other end of the script pipe (ADR-010 decision 3): the approval bar shows the person
//! the program asking to drive their profile. The Windows side of `emblem_sys_mac::peer`.
//!
//! - The pid is the pipe's own word (`GetNamedPipeClientProcessId`), the path the process's
//!   (`QueryFullProcessImageNameW`): labels for the person, never what trust is decided on.
//! - **The signature is the file's** (Authenticode, `WinVerifyTrust`). Windows has no signature of the
//!   running code as macOS does, so a program that swapped its own file after it started would show
//!   the new file's. The file is held open, unchanged, while it is checked. A file with no signature
//!   of its own is looked up in the system's catalogs, where Windows signs most of its own programs.
//! - Nothing goes to the network (R2): no revocation list is fetched, only cached ones are read.
//! - Anything that cannot be read is said plainly (`Signing::Unknown`, a `None` path): the bar then
//!   warns, it never guesses.

#![allow(unsafe_code)]

use std::fs::File;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::core::{PCWSTR, w};

use crate::pipe::PipeStream;

/// `TRUST_E_NOSIGNATURE`.
const NO_SIGNATURE: u32 = 0x800B_0100;
/// `TRUST_E_SUBJECT_FORM_UNKNOWN`: a kind of file that has no place for one.
const NO_PLACE_FOR_ONE: u32 = 0x800B_0003;
/// `CRYPT_E_FILE_ERROR`.
const FILE_ERROR: u32 = 0x8009_2003;

/// The process at the other end of a pipe, as far as it can be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    /// Its process id, if the pipe gave one.
    pub pid: Option<u32>,
    /// Its executable's path, if the system gave one.
    pub path: Option<String>,
    /// Its executable's signature.
    pub signing: Signing,
}

/// What the signature of an executable says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signing {
    /// A valid signature that Windows trusts, with the name on its certificate (`Example, Inc.`).
    Signed { subject: Option<String> },
    /// No signature at all.
    Unsigned,
    /// A signature that does not hold: the file changed since, or its certificate is not trusted.
    Invalid,
    /// The signature could not be checked.
    Unknown,
}

/// Who is on the other end of `stream`, a server's end.
pub fn identify(stream: &PipeStream) -> PeerIdentity {
    let pid = stream.client_pid();
    let path = pid.and_then(crate::proc::image_path);
    PeerIdentity {
        pid,
        signing: path
            .as_deref()
            .map_or(Signing::Unknown, |p| signing_of(Path::new(p))),
        path,
    }
}

/// The signature of the file at `path`.
pub fn signing_of(path: &Path) -> Signing {
    // Shared for reading only: nobody writes to it, or puts another in its place, until it is closed.
    let Ok(file) = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)
    else {
        return Signing::Unknown;
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let own = own_signature(&file, &name);
    if own == Signing::Unsigned {
        return catalog_signature(&file, &name).unwrap_or(Signing::Unsigned);
    }
    own
}

fn size<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or(0)
}

/// The signature inside the file.
fn own_signature(file: &File, name: &[u16]) -> Signing {
    let mut subject = WINTRUST_FILE_INFO {
        cbStruct: size::<WINTRUST_FILE_INFO>(),
        pcwszFilePath: PCWSTR(name.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..WINTRUST_FILE_INFO::default()
    };
    verify(WINTRUST_DATA {
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &raw mut subject,
        },
        ..WINTRUST_DATA::default()
    })
}

/// A catalog of the system's that lists the file, or `None`.
fn catalog_signature(file: &File, name: &[u16]) -> Option<Signing> {
    let handle = HANDLE(file.as_raw_handle());
    let mut admin = 0_isize;
    // SAFETY: a place for the context, which is released below on every path.
    unsafe { CryptCATAdminAcquireContext2(&raw mut admin, None, w!("SHA256"), None, None) }.ok()?;
    let mut hash = [0_u8; 64];
    let mut used = u32::try_from(hash.len()).unwrap_or(0);
    // SAFETY: a live context and file, and a buffer of `used` bytes.
    let hashed = unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin,
            handle,
            &raw mut used,
            Some(hash.as_mut_ptr()),
            None,
        )
    };
    let hash = usize::try_from(used)
        .ok()
        .filter(|_| hashed.is_ok())
        .and_then(|n| hash.get_mut(..n));
    let found = hash.and_then(|hash| {
        // SAFETY: a live context and a hash of the length given. The catalog is released below.
        let catalog = unsafe { CryptCATAdminEnumCatalogFromHash(admin, hash, None, None) };
        if catalog == 0 {
            return None;
        }
        let mut info = CATALOG_INFO {
            cbStruct: size::<CATALOG_INFO>(),
            ..CATALOG_INFO::default()
        };
        // SAFETY: a live catalog, and a struct that says its size.
        let read = unsafe { CryptCATCatalogInfoFromContext(catalog, &raw mut info, 0) };
        let signing = read.is_ok().then(|| {
            // How a catalog names its members: the hash in hexadecimal.
            let tag: Vec<u16> = hash
                .iter()
                .flat_map(|b| format!("{b:02X}").encode_utf16().collect::<Vec<_>>())
                .chain([0])
                .collect();
            let mut member = WINTRUST_CATALOG_INFO {
                cbStruct: size::<WINTRUST_CATALOG_INFO>(),
                pcwszCatalogFilePath: PCWSTR(info.wszCatalogFile.as_ptr()),
                pcwszMemberTag: PCWSTR(tag.as_ptr()),
                pcwszMemberFilePath: PCWSTR(name.as_ptr()),
                hMemberFile: handle,
                pbCalculatedFileHash: hash.as_mut_ptr(),
                cbCalculatedFileHash: used,
                hCatAdmin: admin,
                ..WINTRUST_CATALOG_INFO::default()
            };
            verify(WINTRUST_DATA {
                dwUnionChoice: WTD_CHOICE_CATALOG,
                Anonymous: WINTRUST_DATA_0 {
                    pCatalog: &raw mut member,
                },
                ..WINTRUST_DATA::default()
            })
        });
        // SAFETY: the catalog and context from above, released once.
        let _released = unsafe { CryptCATAdminReleaseCatalogContext(admin, catalog, 0) };
        signing
    });
    // SAFETY: the context from above, released once.
    let _released = unsafe { CryptCATAdminReleaseContext(admin, 0) };
    found
}

/// Asks Windows about `subject` (a `WINTRUST_DATA` with only its subject filled in, whose pointers
/// are good until this returns).
fn verify(mut subject: WINTRUST_DATA) -> Signing {
    subject.cbStruct = size::<WINTRUST_DATA>();
    subject.dwUIChoice = WTD_UI_NONE;
    subject.fdwRevocationChecks = WTD_REVOKE_NONE;
    subject.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
    subject.dwStateAction = WTD_STATEACTION_VERIFY;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // No window, so nothing is ever asked of the person here.
    let nobody = HWND(std::ptr::without_provenance_mut(usize::MAX));
    // SAFETY: a filled-in struct whose pointers are live (the callers'); the state it opens is closed
    // below.
    let said = unsafe { WinVerifyTrust(nobody, &raw mut action, (&raw mut subject).cast()) };
    let signing = match said.cast_unsigned() {
        0 => Signing::Signed {
            subject: signer(subject.hWVTStateData),
        },
        NO_SIGNATURE | NO_PLACE_FOR_ONE => Signing::Unsigned,
        FILE_ERROR => Signing::Unknown,
        // `FACILITY_WIN32`: the file could not be read.
        code if code >> 16 == 0x8007 => Signing::Unknown,
        _ => Signing::Invalid,
    };
    subject.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: the same struct, to free the state the first call opened.
    let _closed = unsafe { WinVerifyTrust(nobody, &raw mut action, (&raw mut subject).cast()) };
    signing
}

/// The name on the certificate of the first signer of an open verification.
fn signer(state: HANDLE) -> Option<String> {
    // SAFETY: `state` is open (the caller closes it afterwards); each pointer is checked before it is
    // followed, and all of them are good while it is open.
    unsafe {
        let data = WTHelperProvDataFromStateData(state);
        if data.is_null() {
            return None;
        }
        let first = WTHelperGetProvSignerFromChain(data, 0, false, 0).as_ref()?;
        if first.csCertChain == 0 {
            return None;
        }
        let certificate = first.pasCertChain.as_ref()?.pCert;
        if certificate.is_null() {
            return None;
        }
        let mut name = [0_u16; 256];
        let len = CertGetNameStringW(
            certificate,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            None,
            Some(&mut name),
        );
        // The length counts the NUL; 1 is an empty name.
        let len = usize::try_from(len).ok()?.checked_sub(1)?;
        let name: String = String::from_utf16_lossy(name.get(..len)?)
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        (!name.trim().is_empty()).then_some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::{PipeListener, unique_path};

    fn system(file: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(file)
    }

    /// The peer of a pipe of this process is this process: a test binary, which nobody signed.
    #[test]
    fn the_client_of_our_own_pipe_is_us() {
        let path = unique_path("peer");
        let listener = PipeListener::bind(&path).unwrap();
        let _client = PipeStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        let who = identify(&server);
        assert_eq!(who.pid, Some(std::process::id()));
        let exe = std::env::current_exe().unwrap();
        assert_eq!(
            who.path.map(|p| p.to_lowercase()),
            Some(exe.to_str().unwrap().to_lowercase())
        );
        assert_eq!(who.signing, Signing::Unsigned);
    }

    /// `explorer.exe` carries its signature, `cmd.exe` is only in a catalog: both are Microsoft's.
    #[test]
    fn windows_own_programs_are_signed_by_microsoft() {
        for file in ["explorer.exe", r"System32\cmd.exe"] {
            match signing_of(&system(file)) {
                Signing::Signed { subject: Some(who) } => {
                    assert!(who.contains("Microsoft"), "{file}: {who}");
                }
                other => panic!("{file}: {other:?}"),
            }
        }
    }

    /// One changed byte in a signed file: its signature does not hold.
    #[test]
    fn a_changed_file_is_invalid_and_a_missing_one_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = std::fs::read(system("explorer.exe")).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 0xFF;
        let changed = dir.path().join("changed.exe");
        std::fs::write(&changed, bytes).unwrap();
        assert_eq!(signing_of(&changed), Signing::Invalid);
        assert_eq!(signing_of(&dir.path().join("gone.exe")), Signing::Unknown);
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, b"hello").unwrap();
        assert_eq!(signing_of(&text), Signing::Unsigned);
    }
}
