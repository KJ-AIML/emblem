//! Unpacks the update archive (a zip) into a new folder. The archive is hostile input, even a
//! signed one (the signature says who made it, not that it is safe to write to disk), so this is
//! our own reader of the plain subset of the format that `ditto -c -k --keepParent` and `zip` write,
//! and it refuses everything else: nothing is skipped, the first thing wrong refuses the whole
//! archive, and nothing outside the new folder is ever touched.
//!
//! What it enforces (every row has a test; the rules about names, modes and sizes are
//! `emblem_domain::update::archive`'s, asked of every entry):
//! - the shape of the file: one disk, no zip64, no encryption, no flag or method it does not know
//!   (stored and deflate only), the central directory right before the end record, every local
//!   header agreeing with its central entry, no two entries sharing a byte, no two with one name
//!   (case-folded: the volume may be case-insensitive);
//! - the names: relative, inside `Emblem.app/`, no `..`, `.`, empty component, NUL, backslash or
//!   control character (so no zip-slip);
//! - the kinds: a regular file or a folder only; a link, device, socket or fifo refuses the archive;
//! - the modes: `0644` or `0755` for a file (the executable bit kept, nothing else: no setuid,
//!   setgid, sticky or world-writable), `0755` for a folder;
//! - the sizes: at most 5,000 entries, 256 MiB in all, 128 MiB for one, no entry that expands more
//!   than 200 times (once past 1 MiB), counted on the bytes that actually come out of the decoder,
//!   not on what the headers claim; every entry's CRC-32 and size checked;
//! - the writing: files are made with `create_new` (never over anything, never through a link),
//!   0600 until their mode is set, inside a folder this call made (0700) that did not exist.
//!
//! One buffer of 64 KiB is all it holds: the archive is read from the file in pieces.

use std::collections::HashSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use emblem_domain::update::{
    APP_DIR, ArchiveRefusal, BundleMismatch, Limits, MAX_ARCHIVE_BYTES, MAX_NAME_BYTES,
    MAX_PLIST_BYTES, NameRules, Offer, Totals, check_bundle, entry_mode, entry_path, read_info,
};
use flate2::Crc;
use flate2::read::DeflateDecoder;

/// The most bytes of central directory that are read.
const MAX_CENTRAL_BYTES: u64 = 8 * 1024 * 1024;
/// The size of the end-of-central-directory record, without its comment.
const EOCD_LEN: u64 = 22;
/// The longest comment an end record can have.
const MAX_COMMENT: u64 = 65_535;
/// The size of a local file header, without its name and extra field.
const LOCAL_LEN: u64 = 30;
/// How much is read and written at a time.
const CHUNK: usize = 64 * 1024;
/// The flags this reader knows: the deflate speed hints (bits 1 and 2), a data descriptor after
/// the data (bit 3) and UTF-8 names (bit 11). Encryption and everything else is refused.
const KNOWN_FLAGS: u16 = 0x0002 | 0x0004 | 0x0008 | 0x0800;

/// One entry of the central directory.
#[derive(Debug, Clone)]
struct Entry {
    name: String,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
    /// Where the next thing in the file starts: the next entry's local header, or the central
    /// directory for the last. This entry's header, name, extra field and data must end by then.
    next: u64,
    mode: Option<u32>,
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(raw))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(raw))
}

fn io(_: std::io::Error) -> ArchiveRefusal {
    ArchiveRefusal::Io
}

/// Unpacks `archive` into the new folder `into` (made here, mode 0700; it must not exist, and its
/// parent must). Returns `into/Emblem.app`. On an error whatever was written is left for the caller
/// to remove (it made `into`).
pub fn unpack(archive: &Path, into: &Path) -> Result<PathBuf, ArchiveRefusal> {
    unpack_with(archive, into, Limits::PRODUCTION)
}

/// `unpack` under other limits (a test's).
pub fn unpack_with(archive: &Path, into: &Path, limits: Limits) -> Result<PathBuf, ArchiveRefusal> {
    // A regular file, never a link: opened with O_NOFOLLOW, and `fstat` says what it is.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(archive)
        .map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err(ArchiveRefusal::Unsupported);
    }
    let app = unpack_from(&mut file, meta.len(), into, limits)?;
    // The tree is ours and its bytes were verified: no quarantine mark may stay on it (see
    // `quarantine`).
    crate::quarantine::clear_tree(&app).map_err(io)?;
    Ok(app)
}

/// `unpack` from any reader of `len` bytes.
fn unpack_from<R: Read + Seek>(
    archive: &mut R,
    len: u64,
    into: &Path,
    limits: Limits,
) -> Result<PathBuf, ArchiveRefusal> {
    if len > MAX_ARCHIVE_BYTES {
        return Err(ArchiveRefusal::TooLarge);
    }
    let (entries, central) = read_entries(archive, len, &limits)?;
    DirBuilder::new().mode(0o700).create(into).map_err(io)?;
    let mut totals = Totals::new(limits);
    for entry in &entries {
        totals.add_entry()?;
        let (parts, is_dir) = entry_path(&entry.name, APP_DIR, NameRules::Mac)?;
        let mode = entry_mode(entry.mode, is_dir)?;
        let mut path = into.to_path_buf();
        let (last, parents) = parts.split_last().ok_or(ArchiveRefusal::EmptyName)?;
        for part in parents {
            path.push(part);
            ensure_dir(&path)?;
        }
        path.push(last);
        if is_dir {
            ensure_dir(&path)?;
        } else {
            extract_file(archive, entry, central, &path, mode, &mut totals)?;
        }
    }
    let app = into.join(APP_DIR);
    if std::fs::symlink_metadata(&app).is_ok_and(|m| m.is_dir()) {
        Ok(app)
    } else {
        Err(ArchiveRefusal::Corrupt)
    }
}

/// A folder at `path`: made (0755) if it is not there; one that is there must be a real folder (a
/// link is not one).
fn ensure_dir(path: &Path) -> Result<(), ArchiveRefusal> {
    match DirBuilder::new().mode(0o755).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
                Ok(())
            } else {
                Err(ArchiveRefusal::Duplicate)
            }
        }
        Err(_) => Err(ArchiveRefusal::Io),
    }
}

/// The central directory, parsed and checked (see the module docs), and where it starts.
fn read_entries<R: Read + Seek>(
    archive: &mut R,
    len: u64,
    limits: &Limits,
) -> Result<(Vec<Entry>, u64), ArchiveRefusal> {
    // The end record: the last 22 bytes, or before a comment that runs to the end of the file.
    let tail_len = len.min(EOCD_LEN + MAX_COMMENT);
    if tail_len < EOCD_LEN {
        return Err(ArchiveRefusal::Corrupt);
    }
    archive
        .seek(SeekFrom::Start(len.saturating_sub(tail_len)))
        .map_err(io)?;
    let mut tail = vec![0_u8; usize::try_from(tail_len).map_err(|_| ArchiveRefusal::Corrupt)?];
    archive.read_exact(&mut tail).map_err(io)?;
    let mut found = None;
    let mut at = tail
        .len()
        .saturating_sub(usize::try_from(EOCD_LEN).unwrap_or(22));
    loop {
        if le32(&tail, at) == Some(0x0605_4b50)
            && let Some(comment) = le16(&tail, at.saturating_add(20))
            && at.saturating_add(22).saturating_add(usize::from(comment)) == tail.len()
        {
            found = Some(at);
            break;
        }
        if at == 0 {
            break;
        }
        at = at.saturating_sub(1);
    }
    let eocd = found.ok_or(ArchiveRefusal::Corrupt)?;
    let eocd_at = len
        .saturating_sub(tail_len)
        .saturating_add(u64::try_from(eocd).map_err(|_| ArchiveRefusal::Corrupt)?);
    let field16 = |off: usize| le16(&tail, eocd.saturating_add(off)).ok_or(ArchiveRefusal::Corrupt);
    let field32 = |off: usize| le32(&tail, eocd.saturating_add(off)).ok_or(ArchiveRefusal::Corrupt);
    let (disk, cd_disk, on_disk, total) = (field16(4)?, field16(6)?, field16(8)?, field16(10)?);
    let (cd_size, cd_offset) = (field32(12)?, field32(16)?);
    // One disk, no zip64 (its markers are all ones).
    if disk != 0 || cd_disk != 0 || on_disk != total {
        return Err(ArchiveRefusal::Unsupported);
    }
    if total == 0xFFFF || cd_size == u32::MAX || cd_offset == u32::MAX {
        return Err(ArchiveRefusal::Unsupported);
    }
    if usize::from(total) > limits.entries {
        return Err(ArchiveRefusal::TooManyEntries);
    }
    let (cd_size, cd_offset) = (u64::from(cd_size), u64::from(cd_offset));
    // The central directory ends exactly where the end record starts.
    if cd_size > MAX_CENTRAL_BYTES || cd_offset.checked_add(cd_size) != Some(eocd_at) {
        return Err(ArchiveRefusal::Corrupt);
    }
    archive.seek(SeekFrom::Start(cd_offset)).map_err(io)?;
    let mut central = vec![0_u8; usize::try_from(cd_size).map_err(|_| ArchiveRefusal::Corrupt)?];
    archive.read_exact(&mut central).map_err(io)?;

    let mut entries = Vec::new();
    let mut names = HashSet::new();
    let mut pos = 0_usize;
    for _ in 0..total {
        let (entry, next) = parse_entry(&central, pos)?;
        pos = next;
        if entry.offset.saturating_add(LOCAL_LEN) > cd_offset {
            return Err(ArchiveRefusal::Corrupt);
        }
        // The case-folded name, without the folder slash: `A/B` and `a/b/` are one name on a
        // volume that ignores case.
        if !names.insert(entry.name.trim_end_matches('/').to_lowercase()) {
            return Err(ArchiveRefusal::Duplicate);
        }
        entries.push(entry);
    }
    if pos != central.len() {
        return Err(ArchiveRefusal::Corrupt);
    }
    // No two entries share a byte: in the order they sit in the file, each one's header and data
    // end before the next one starts. What can be known here is a lower bound (the name and the
    // packed size); the local header's own extra field is added when it is read (`locate_data`
    // checks the data against `next`).
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|i| entries.get(*i).map_or(u64::MAX, |e| e.offset));
    let starts: Vec<u64> = order
        .iter()
        .map(|i| entries.get(*i).map_or(u64::MAX, |e| e.offset))
        .collect();
    for (k, i) in order.iter().enumerate() {
        let next = starts
            .get(k.saturating_add(1))
            .copied()
            .unwrap_or(cd_offset);
        let Some(entry) = entries.get_mut(*i) else {
            return Err(ArchiveRefusal::Corrupt);
        };
        let ends = entry
            .offset
            .saturating_add(LOCAL_LEN)
            .saturating_add(u64::try_from(entry.name.len()).unwrap_or(u64::MAX))
            .saturating_add(entry.packed);
        if ends > next {
            return Err(ArchiveRefusal::Corrupt);
        }
        entry.next = next;
    }
    let totals = Totals::new(*limits);
    for entry in &entries {
        // The declared sizes are held to the limits before anything is read (the bytes that come
        // out are held to them again).
        totals.check_entry(entry.size, entry.packed)?;
    }
    Ok((entries, cd_offset))
}

/// One central directory entry at `pos`, and where the next starts.
fn parse_entry(central: &[u8], pos: usize) -> Result<(Entry, usize), ArchiveRefusal> {
    let corrupt = ArchiveRefusal::Corrupt;
    if le32(central, pos) != Some(0x0201_4b50) {
        return Err(corrupt);
    }
    let at = |off: usize| pos.saturating_add(off);
    let made_by = le16(central, at(4)).ok_or(corrupt)?;
    let flags = le16(central, at(8)).ok_or(corrupt)?;
    let method = le16(central, at(10)).ok_or(corrupt)?;
    let crc = le32(central, at(16)).ok_or(corrupt)?;
    let packed = le32(central, at(20)).ok_or(corrupt)?;
    let size = le32(central, at(24)).ok_or(corrupt)?;
    let name_len = usize::from(le16(central, at(28)).ok_or(corrupt)?);
    let extra_len = usize::from(le16(central, at(30)).ok_or(corrupt)?);
    let comment_len = usize::from(le16(central, at(32)).ok_or(corrupt)?);
    let disk_start = le16(central, at(34)).ok_or(corrupt)?;
    let external = le32(central, at(38)).ok_or(corrupt)?;
    let offset = le32(central, at(42)).ok_or(corrupt)?;
    if flags & !KNOWN_FLAGS != 0 || !matches!(method, 0 | 8) || disk_start != 0 {
        return Err(ArchiveRefusal::Unsupported);
    }
    if packed == u32::MAX || size == u32::MAX || offset == u32::MAX {
        return Err(ArchiveRefusal::Unsupported);
    }
    if name_len == 0 {
        return Err(ArchiveRefusal::EmptyName);
    }
    if name_len > MAX_NAME_BYTES {
        return Err(ArchiveRefusal::NameTooLong);
    }
    let name_at = at(46);
    let name_bytes = central
        .get(name_at..name_at.saturating_add(name_len))
        .ok_or(corrupt)?;
    let name = std::str::from_utf8(name_bytes).map_err(|_| corrupt)?;
    let next = name_at
        .saturating_add(name_len)
        .saturating_add(extra_len)
        .saturating_add(comment_len);
    if next > central.len() {
        return Err(corrupt);
    }
    // A folder has no data. A stored file's packed size is its size.
    if name.ends_with('/') && (size != 0 || packed != 0) {
        return Err(corrupt);
    }
    if method == 0 && size != packed {
        return Err(corrupt);
    }
    // The zip's unix mode (the high half of the external attributes) when it was made on unix. For
    // any other host the high half is not defined, but a file type in it that is not a regular file
    // or a folder (a link written by a tool that says "OS X", say) refuses the archive all the same.
    let unix = made_by >> 8 == 3;
    let high = external >> 16;
    if !unix && !matches!(high & 0o170_000, 0 | 0o100_000 | 0o040_000) {
        return Err(ArchiveRefusal::NotAFileOrDirectory);
    }
    Ok((
        Entry {
            name: name.to_owned(),
            method,
            crc,
            packed: u64::from(packed),
            size: u64::from(size),
            offset: u64::from(offset),
            next: 0,
            mode: unix.then_some(high),
        },
        next,
    ))
}

/// Where `entry`'s data starts, after checking its local header against the central entry.
fn locate_data<R: Read + Seek>(
    archive: &mut R,
    entry: &Entry,
    central: u64,
) -> Result<u64, ArchiveRefusal> {
    archive.seek(SeekFrom::Start(entry.offset)).map_err(io)?;
    let mut head = [0_u8; 30];
    archive
        .read_exact(&mut head)
        .map_err(|_| ArchiveRefusal::Corrupt)?;
    let corrupt = ArchiveRefusal::Corrupt;
    if le32(&head, 0) != Some(0x0403_4b50) {
        return Err(corrupt);
    }
    let local_flags = le16(&head, 6).ok_or(corrupt)?;
    let method = le16(&head, 8).ok_or(corrupt)?;
    let name_len = usize::from(le16(&head, 26).ok_or(corrupt)?);
    let extra_len = u64::from(le16(&head, 28).ok_or(corrupt)?);
    if method != entry.method || name_len != entry.name.len() {
        return Err(corrupt);
    }
    // Without a data descriptor the local header carries the sizes and the CRC, and they must be
    // the central entry's.
    if local_flags & 0x0008 == 0
        && (le32(&head, 14) != Some(entry.crc)
            || le32(&head, 18).map(u64::from) != Some(entry.packed)
            || le32(&head, 22).map(u64::from) != Some(entry.size))
    {
        return Err(corrupt);
    }
    let mut name = vec![0_u8; name_len];
    archive.read_exact(&mut name).map_err(|_| corrupt)?;
    if name != entry.name.as_bytes() {
        return Err(corrupt);
    }
    let start = entry
        .offset
        .saturating_add(LOCAL_LEN)
        .saturating_add(u64::try_from(name_len).map_err(|_| corrupt)?)
        .saturating_add(extra_len);
    // The data, with this header's own extra field counted, ends before the next entry begins (and
    // so before the central directory).
    if start.saturating_add(entry.packed) > entry.next.min(central) {
        return Err(corrupt);
    }
    Ok(start)
}

/// Writes the file `entry` to the new file `dest` (see the module docs).
fn extract_file<R: Read + Seek>(
    archive: &mut R,
    entry: &Entry,
    central: u64,
    dest: &Path,
    mode: u32,
    totals: &mut Totals,
) -> Result<(), ArchiveRefusal> {
    let start = locate_data(archive, entry, central)?;
    archive.seek(SeekFrom::Start(start)).map_err(io)?;
    let packed = archive.by_ref().take(entry.packed);
    let mut source: Box<dyn Read + '_> = if entry.method == 8 {
        Box::new(DeflateDecoder::new(packed))
    } else {
        Box::new(packed)
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                ArchiveRefusal::Duplicate
            } else {
                ArchiveRefusal::Io
            }
        })?;
    let mut crc = Crc::new();
    let mut produced = 0_u64;
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        let n = match source.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(ArchiveRefusal::Corrupt),
        };
        let n64 = u64::try_from(n).map_err(|_| ArchiveRefusal::Corrupt)?;
        produced = produced.saturating_add(n64);
        // Held to what the header said, and to the limits, on the bytes that actually came out.
        if produced > entry.size {
            return Err(ArchiveRefusal::Corrupt);
        }
        totals.check_entry(produced, entry.packed)?;
        totals.add_bytes(n64)?;
        let piece = chunk.get(..n).unwrap_or_default();
        crc.update(piece);
        file.write_all(piece).map_err(io)?;
    }
    if produced != entry.size || crc.sum() != entry.crc {
        return Err(ArchiveRefusal::Corrupt);
    }
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(io)?;
    file.sync_all().map_err(io)
}

/// Why an extracted bundle is not the update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleCheck {
    /// `Contents/Info.plist` is missing, is not a plain file, cannot be read, or says something
    /// other than the feed entry.
    Plist(BundleMismatch),
    /// `Contents/MacOS/<CFBundleExecutable>` is missing, is not a regular file, or cannot run.
    NoExecutable,
}

/// Checks the bundle `app` (what `unpack` returned): its `Info.plist` is ours and is the build and
/// version of `offer`, newer than `running_build`, and the executable it names is a regular file
/// with an executable bit (an update that lost it would not start).
pub fn check_extracted(app: &Path, offer: &Offer, running_build: u32) -> Result<(), BundleCheck> {
    let plist_path = app.join("Contents").join("Info.plist");
    let unreadable = BundleCheck::Plist(BundleMismatch::Unreadable);
    let meta = std::fs::symlink_metadata(&plist_path).map_err(|_| unreadable)?;
    if !meta.is_file() || meta.len() > u64::try_from(MAX_PLIST_BYTES).unwrap_or(0) {
        return Err(unreadable);
    }
    let mut bytes = Vec::new();
    File::open(&plist_path)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|_| unreadable)?;
    let info = read_info(&bytes).ok_or(unreadable)?;
    check_bundle(&info, offer, running_build).map_err(BundleCheck::Plist)?;
    let exe = app.join("Contents").join("MacOS").join(&info.executable);
    let meta = std::fs::symlink_metadata(&exe).map_err(|_| BundleCheck::NoExecutable)?;
    if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
        Ok(())
    } else {
        Err(BundleCheck::NoExecutable)
    }
}

#[cfg(test)]
pub(crate) mod testzip {
    //! A zip writer for the tests: whatever bytes they want in the headers, so a hostile archive
    //! is as easy to make as a good one.

    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    /// What one entry is written as.
    #[derive(Clone)]
    pub struct Spec {
        pub name: String,
        pub data: Vec<u8>,
        /// 0 stored, 8 deflate.
        pub method: u16,
        /// The unix mode in the external attributes (type bits included); `None`: made on MS-DOS.
        pub mode: Option<u32>,
        pub flags: u16,
        /// Overrides for lies in the headers.
        pub claim_size: Option<u32>,
        pub claim_packed: Option<u32>,
        pub claim_crc: Option<u32>,
    }

    impl Spec {
        pub fn file(name: &str, data: &[u8], mode: u32) -> Spec {
            Spec {
                name: name.to_owned(),
                data: data.to_vec(),
                method: 8,
                mode: Some(0o100_000 | mode),
                flags: 0x0800,
                claim_size: None,
                claim_packed: None,
                claim_crc: None,
            }
        }

        pub fn dir(name: &str) -> Spec {
            Spec {
                name: format!("{}/", name.trim_end_matches('/')),
                data: Vec::new(),
                method: 0,
                mode: Some(0o040_755),
                flags: 0x0800,
                claim_size: None,
                claim_packed: None,
                claim_crc: None,
            }
        }

        pub fn stored(mut self) -> Spec {
            self.method = 0;
            self
        }

        pub fn mode(mut self, mode: Option<u32>) -> Spec {
            self.mode = mode;
            self
        }

        pub fn with_flags(mut self, flags: u16) -> Spec {
            self.flags = flags;
            self
        }
    }

    fn crc(data: &[u8]) -> u32 {
        let mut c = flate2::Crc::new();
        c.update(data);
        c.sum()
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut e = DeflateEncoder::new(Vec::new(), Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    /// The archive of `specs`, in order, with a good central directory and end record.
    pub fn zip(specs: &[Spec]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for s in specs {
            let offset = u32::try_from(out.len()).unwrap();
            let packed = if s.method == 8 {
                deflate(&s.data)
            } else {
                s.data.clone()
            };
            let c = s.claim_crc.unwrap_or_else(|| crc(&s.data));
            let size = s.claim_size.unwrap_or(u32::try_from(s.data.len()).unwrap());
            let psize = s
                .claim_packed
                .unwrap_or(u32::try_from(packed.len()).unwrap());
            let name = s.name.as_bytes();
            // Local header.
            out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&s.flags.to_le_bytes());
            out.extend_from_slice(&s.method.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&c.to_le_bytes());
            out.extend_from_slice(&psize.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(&packed);
            // Central entry.
            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            let made_by: u16 = if s.mode.is_some() { 0x031e } else { 0x001e };
            central.extend_from_slice(&made_by.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&s.flags.to_le_bytes());
            central.extend_from_slice(&s.method.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&c.to_le_bytes());
            central.extend_from_slice(&psize.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
            central.extend_from_slice(&[0; 2]);
            central.extend_from_slice(&[0; 2]);
            central.extend_from_slice(&[0; 2]);
            central.extend_from_slice(&[0; 2]);
            central.extend_from_slice(&(s.mode.unwrap_or(0) << 16).to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let cd_offset = u32::try_from(out.len()).unwrap();
        out.extend_from_slice(&central);
        let count = u16::try_from(specs.len()).unwrap();
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&u32::try_from(central.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    /// The `Info.plist` text of a bundle, in the shape `xtask bundle` writes.
    pub fn plist(id: &str, short: &str, build: &str, exe: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\
\t<key>CFBundleIdentifier</key>\n\t<string>{id}</string>\n\
\t<key>CFBundleExecutable</key>\n\t<string>{exe}</string>\n\
\t<key>CFBundleShortVersionString</key>\n\t<string>{short}</string>\n\
\t<key>CFBundleVersion</key>\n\t<string>{build}</string>\n\
</dict>\n</plist>\n"
        )
    }

    /// The entries of a small good bundle: the app folder, its plist, an executable and a resource.
    pub fn bundle_specs(plist_text: &str, exe: &str) -> Vec<Spec> {
        vec![
            Spec::dir("Emblem.app"),
            Spec::dir("Emblem.app/Contents"),
            Spec::file(
                "Emblem.app/Contents/Info.plist",
                plist_text.as_bytes(),
                0o644,
            ),
            Spec::dir("Emblem.app/Contents/MacOS"),
            Spec::file(
                &format!("Emblem.app/Contents/MacOS/{exe}"),
                b"#!/bin/sh\nexit 0\n",
                0o755,
            ),
            Spec::dir("Emblem.app/Contents/Resources"),
            Spec::file(
                "Emblem.app/Contents/Resources/Emblem.icns",
                &b"icon".repeat(100),
                0o644,
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use emblem_domain::update::SignedFeed;
    use emblem_primitives::SiteUrl;

    use super::testzip::{Spec, bundle_specs, plist, zip};
    use super::*;

    fn run(bytes: &[u8]) -> Result<PathBuf, ArchiveRefusal> {
        run_with(bytes, Limits::PRODUCTION).0
    }

    /// Unpacks `bytes` into a fresh temp folder; the folder is returned too, to look at.
    fn run_with(
        bytes: &[u8],
        limits: Limits,
    ) -> (Result<PathBuf, ArchiveRefusal>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("out");
        let len = u64::try_from(bytes.len()).unwrap();
        let got = unpack_from(&mut Cursor::new(bytes), len, &into, limits);
        (got, dir)
    }

    fn good_zip() -> Vec<u8> {
        zip(&bundle_specs(
            &plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
            "emblem",
        ))
    }

    fn offer(build: u32, version: &str) -> Offer {
        Offer {
            version: version.to_owned(),
            build,
            url: SiteUrl::parse("https://updates.emblem.test/Emblem.zip").unwrap(),
            sha256: "0".repeat(64),
            min_os: "14".to_owned(),
            notes: String::new(),
            signed: SignedFeed {
                feed: String::new(),
                sig: String::new(),
            },
        }
    }

    #[test]
    fn a_good_bundle_unpacks_with_its_executable_bit_and_nothing_else() {
        let (got, dir) = run_with(&good_zip(), Limits::PRODUCTION);
        let app = got.unwrap();
        assert_eq!(app, dir.path().join("out").join("Emblem.app"));
        let mode = |p: &str| std::fs::metadata(app.join(p)).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode("Contents/MacOS/emblem"), 0o755);
        assert_eq!(mode("Contents/Info.plist"), 0o644);
        assert_eq!(mode("Contents/Resources/Emblem.icns"), 0o644);
        assert_eq!(mode("Contents"), 0o755);
        assert_eq!(mode("."), 0o755);
        // The folder the call made for the whole tree is private.
        let root = std::fs::metadata(dir.path().join("out")).unwrap();
        assert_eq!(root.permissions().mode() & 0o777, 0o700);
        assert_eq!(
            std::fs::read(app.join("Contents/Resources/Emblem.icns")).unwrap(),
            b"icon".repeat(100)
        );
        assert_eq!(check_extracted(&app, &offer(1_001, "0.1.1"), 1_000), Ok(()));
    }

    #[test]
    fn stored_and_deflated_entries_and_folders_that_arrive_late_all_work() {
        let specs = vec![
            // A file before its folder entry, a stored one, an empty one.
            Spec::file("Emblem.app/a/deep/er/x.txt", b"x", 0o644),
            Spec::file("Emblem.app/b.bin", &[7; 5_000], 0o600).stored(),
            Spec::file("Emblem.app/empty", b"", 0o644),
            Spec::dir("Emblem.app/a"),
        ];
        let (got, _dir) = run_with(&zip(&specs), Limits::PRODUCTION);
        let app = got.unwrap();
        assert_eq!(std::fs::read(app.join("a/deep/er/x.txt")).unwrap(), b"x");
        assert_eq!(std::fs::read(app.join("b.bin")).unwrap(), vec![7; 5_000]);
        assert_eq!(std::fs::read(app.join("empty")).unwrap(), b"");
        // A DOS-made entry (no unix mode) is a plain file.
        let dos = vec![
            Spec::dir("Emblem.app"),
            Spec::file("Emblem.app/f", b"data", 0).mode(None),
        ];
        let (got, _dir) = run_with(&zip(&dos), Limits::PRODUCTION);
        let app = got.unwrap();
        assert_eq!(
            std::fs::metadata(app.join("f"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
    }

    /// Zip-slip and every other bad name, as real entries: each refuses the whole archive, and
    /// nothing is written outside the folder.
    #[test]
    fn bad_names_refuse_the_archive_and_write_nothing_outside() {
        let rows: Vec<(&str, &str, ArchiveRefusal)> = vec![
            (
                "dot dot",
                "Emblem.app/../../escape.txt",
                ArchiveRefusal::DotDot,
            ),
            ("dot dot first", "../escape.txt", ArchiveRefusal::DotDot),
            ("absolute", "/tmp/escape.txt", ArchiveRefusal::Absolute),
            (
                "backslash",
                "Emblem.app\\..\\escape.txt",
                ArchiveRefusal::Backslash,
            ),
            ("nul", "Emblem.app/a\0b", ArchiveRefusal::Nul),
            (
                "empty component",
                "Emblem.app//x",
                ArchiveRefusal::EmptyComponent,
            ),
            (
                "dot component",
                "Emblem.app/./x",
                ArchiveRefusal::DotComponent,
            ),
            (
                "control",
                "Emblem.app/a\nb",
                ArchiveRefusal::ControlCharacter,
            ),
            ("outside the app", "Other/x", ArchiveRefusal::OutsideApp),
            (
                "macosx",
                "__MACOSX/Emblem.app/._x",
                ArchiveRefusal::OutsideApp,
            ),
        ];
        for (what, name, want) in rows {
            let mut specs = vec![Spec::dir("Emblem.app")];
            specs.push(Spec::file(name, b"escaped", 0o644));
            let (got, dir) = run_with(&zip(&specs), Limits::PRODUCTION);
            assert_eq!(got, Err(want), "{what}");
            assert!(!dir.path().join("escape.txt").exists(), "{what}");
            // Nothing but the folder the call made is in the temp folder.
            let outside: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(outside, [std::ffi::OsString::from("out")], "{what}");
        }
        // An empty name.
        let mut empty = Spec::file("x", b"", 0o644);
        empty.name = String::new();
        assert_eq!(run(&zip(&[empty])), Err(ArchiveRefusal::EmptyName));
    }

    #[test]
    fn every_kind_that_is_not_a_file_or_a_folder_refuses_the_archive() {
        for (what, mode) in [
            ("symlink", 0o120_777),
            ("char device", 0o020_666),
            ("block device", 0o060_660),
            ("fifo", 0o010_644),
            ("socket", 0o140_755),
        ] {
            let specs = vec![
                Spec::dir("Emblem.app"),
                Spec::file("Emblem.app/ok", b"ok", 0o644),
                Spec {
                    mode: Some(mode),
                    ..Spec::file("Emblem.app/evil", b"/etc/passwd", 0)
                },
            ];
            let (got, _dir) = run_with(&zip(&specs), Limits::PRODUCTION);
            assert_eq!(got, Err(ArchiveRefusal::NotAFileOrDirectory), "{what}");
        }
        // A folder entry that is really a link.
        let specs = vec![
            Spec::dir("Emblem.app"),
            Spec {
                mode: Some(0o120_777),
                ..Spec::dir("Emblem.app/linkdir")
            },
        ];
        assert_eq!(run(&zip(&specs)), Err(ArchiveRefusal::NotAFileOrDirectory));
        // The kind and the name disagree.
        let mismatch = vec![
            Spec::dir("Emblem.app"),
            Spec {
                mode: Some(0o040_755),
                ..Spec::file("Emblem.app/x", b"x", 0)
            },
        ];
        assert_eq!(run(&zip(&mismatch)), Err(ArchiveRefusal::KindMismatch));
    }

    #[test]
    fn modes_keep_the_executable_bit_and_drop_everything_else() {
        let specs = vec![
            Spec::dir("Emblem.app"),
            Spec::file("Emblem.app/setuid", b"x", 0o104_755 & 0o7777),
            Spec::file("Emblem.app/setgid", b"x", 0o102_755 & 0o7777),
            Spec::file("Emblem.app/sticky", b"x", 0o101_777 & 0o7777),
            Spec::file("Emblem.app/worldwrite", b"x", 0o666),
            Spec::file("Emblem.app/groupexec", b"x", 0o710),
            Spec::file("Emblem.app/readonly", b"x", 0o400),
            Spec {
                mode: Some(0o040_777 | 0o1000),
                ..Spec::dir("Emblem.app/openfolder")
            },
        ];
        let (got, _dir) = run_with(&zip(&specs), Limits::PRODUCTION);
        let app = got.unwrap();
        for (name, want) in [
            ("setuid", 0o755),
            ("setgid", 0o755),
            ("sticky", 0o755),
            ("worldwrite", 0o644),
            ("groupexec", 0o755),
            ("readonly", 0o644),
            ("openfolder", 0o755),
        ] {
            let mode = std::fs::metadata(app.join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o7777, want, "{name}: {mode:o}");
        }
    }

    #[test]
    fn a_name_that_appears_twice_is_never_written_over() {
        // The same name, and the same name in another case (a case-insensitive volume would
        // write over it).
        for second in ["Emblem.app/x", "Emblem.app/X", "EMBLEM.APP/x"] {
            let specs = vec![
                Spec::dir("Emblem.app"),
                Spec::file("Emblem.app/x", b"first", 0o644),
                Spec::file(second, b"second", 0o644),
            ];
            let (got, dir) = run_with(&zip(&specs), Limits::PRODUCTION);
            // The second is a duplicate by name, or (another case of the app folder) not in
            // `Emblem.app/` at all; either way the archive is refused and the first stays.
            assert!(
                matches!(
                    got,
                    Err(ArchiveRefusal::Duplicate | ArchiveRefusal::OutsideApp)
                ),
                "{second}: {got:?}"
            );
            let first = dir.path().join("out/Emblem.app/x");
            if first.exists() {
                assert_eq!(std::fs::read(first).unwrap(), b"first");
            }
        }
        // A file where a folder was made, and a folder where a file is.
        let specs = vec![
            Spec::dir("Emblem.app"),
            Spec::file("Emblem.app/x", b"file", 0o644),
            Spec::file("Emblem.app/x/y", b"under a file", 0o644),
        ];
        assert!(run(&zip(&specs)).is_err());
    }

    #[test]
    fn the_entry_count_the_total_and_one_entry_are_capped() {
        let many: Vec<Spec> = std::iter::once(Spec::dir("Emblem.app"))
            .chain((0..5).map(|n| Spec::file(&format!("Emblem.app/f{n}"), b"x", 0o644)))
            .collect();
        let bytes = zip(&many);
        let at = |entries| Limits {
            entries,
            ..Limits::PRODUCTION
        };
        assert!(run_with(&bytes, at(6)).0.is_ok());
        assert_eq!(
            run_with(&bytes, at(5)).0,
            Err(ArchiveRefusal::TooManyEntries)
        );
        // The total: ten files of 100 bytes against a total of 999 and of 1,000.
        let specs: Vec<Spec> = std::iter::once(Spec::dir("Emblem.app"))
            .chain((0..10).map(|n| Spec::file(&format!("Emblem.app/f{n}"), &[3; 100], 0o644)))
            .collect();
        let bytes = zip(&specs);
        let total = |total| Limits {
            total,
            ..Limits::PRODUCTION
        };
        assert!(run_with(&bytes, total(1_000)).0.is_ok());
        assert_eq!(
            run_with(&bytes, total(999)).0,
            Err(ArchiveRefusal::TooLarge)
        );
        // One entry.
        let one = |entry| Limits {
            entry,
            ..Limits::PRODUCTION
        };
        assert!(run_with(&bytes, one(100)).0.is_ok());
        assert_eq!(
            run_with(&bytes, one(99)).0,
            Err(ArchiveRefusal::EntryTooLarge)
        );
    }

    #[test]
    fn a_zip_bomb_is_stopped_by_its_ratio_before_it_fills_the_disk() {
        // 8 MiB of zeros deflates to about 8 KiB: a ratio of 1,000. It is refused as it unpacks,
        // after about a mebibyte, not after 8.
        let bomb = zip(&[
            Spec::dir("Emblem.app"),
            Spec::file("Emblem.app/bomb", &vec![0_u8; 8 * 1024 * 1024], 0o644),
        ]);
        assert!(bomb.len() < 50_000, "{} bytes", bomb.len());
        let (got, dir) = run_with(&bomb, Limits::PRODUCTION);
        assert_eq!(got, Err(ArchiveRefusal::Ratio));
        let written = std::fs::metadata(dir.path().join("out/Emblem.app/bomb"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(written <= 2 * 1024 * 1024, "{written} bytes written");
    }

    #[test]
    fn lies_in_the_headers_are_caught_by_the_bytes() {
        let data = b"hello hello hello hello".to_vec();
        let lies: Vec<(&str, Spec)> = vec![
            (
                "claims fewer bytes than it has",
                Spec {
                    claim_size: Some(3),
                    ..Spec::file("Emblem.app/x", &data, 0o644)
                },
            ),
            (
                "claims more bytes than it has",
                Spec {
                    claim_size: Some(9_999),
                    ..Spec::file("Emblem.app/x", &data, 0o644)
                },
            ),
            (
                "claims the wrong crc",
                Spec {
                    claim_crc: Some(0xdead_beef),
                    ..Spec::file("Emblem.app/x", &data, 0o644)
                },
            ),
            (
                "claims more packed bytes than the file holds",
                Spec {
                    claim_packed: Some(60_000),
                    ..Spec::file("Emblem.app/x", &data, 0o644)
                },
            ),
            (
                "a stored entry that claims another size",
                Spec {
                    claim_size: Some(5),
                    ..Spec::file("Emblem.app/x", &data, 0o644).stored()
                },
            ),
        ];
        for (what, spec) in lies {
            let bytes = zip(&[Spec::dir("Emblem.app"), spec]);
            assert!(run(&bytes).is_err(), "{what}");
        }
    }

    #[test]
    fn what_the_reader_does_not_know_is_refused() {
        let base = [
            Spec::dir("Emblem.app"),
            Spec::file("Emblem.app/x", b"x", 0o644),
        ];
        // An encrypted entry, a strong-encryption entry, an unknown flag, a method that is not
        // stored or deflate.
        for (what, flags, method) in [
            ("encrypted", 0x0801_u16, 8_u16),
            ("strong encryption", 0x0840, 8),
            ("masked headers", 0x2800, 8),
            ("bzip2", 0x0800, 12),
            ("lzma", 0x0800, 14),
            ("deflate64", 0x0800, 9),
        ] {
            let mut specs = base.to_vec();
            specs[1] = Spec {
                method,
                ..Spec::file("Emblem.app/x", b"x", 0o644).with_flags(flags)
            };
            assert_eq!(
                run(&zip(&specs)),
                Err(ArchiveRefusal::Unsupported),
                "{what}"
            );
        }
        // A data descriptor and UTF-8 names are fine.
        let mut ok = base.to_vec();
        ok[1] = Spec::file("Emblem.app/x", b"x", 0o644).with_flags(0x0808);
        assert!(run(&zip(&ok)).is_ok());
    }

    #[test]
    fn a_damaged_or_odd_archive_is_corrupt_never_a_panic() {
        let good = good_zip();
        assert!(run(&good).is_ok());
        // Nothing, too little, no end record, an end record that lies about the directory.
        assert_eq!(run(&[]), Err(ArchiveRefusal::Corrupt));
        assert_eq!(run(&good[..10]), Err(ArchiveRefusal::Corrupt));
        assert!(run(&good[..good.len() - 1]).is_err());
        // Every prefix and every single flipped byte: refused or unpacked, never a panic.
        for cut in 0..good.len() {
            let _ = run(good.get(..cut).unwrap_or_default());
        }
        let mut refused = 0;
        for at in 0..good.len() {
            let mut bad = good.clone();
            if let Some(b) = bad.get_mut(at) {
                *b ^= 0x5a;
            }
            if run(&bad).is_err() {
                refused += 1;
            }
        }
        // Most flips hit something that is checked (a header, a CRC, a size).
        assert!(refused > good.len() / 2, "{refused} of {}", good.len());
        // Random garbage.
        let mut x = 0x2545_f491_4f6c_dd1d_u64;
        for _ in 0..500 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let len = usize::try_from(x % 600).unwrap_or(0);
            let junk: Vec<u8> = (0..len)
                .map(|i| u8::try_from((x >> (i % 56)) & 0xff).unwrap_or(0))
                .collect();
            let _ = run(&junk);
        }
        // zip64 markers and a second disk.
        let mut zip64 = good.clone();
        let n = zip64.len();
        zip64[n - 10..n - 8].copy_from_slice(&0xFFFF_u16.to_le_bytes());
        assert!(run(&zip64).is_err());
        let mut disks = good.clone();
        disks[n - 18] = 1;
        assert_eq!(run(&disks), Err(ArchiveRefusal::Unsupported));
    }

    #[test]
    fn two_entries_that_share_bytes_are_refused() {
        // The second entry's local header offset points into the first one's data.
        let mut bytes = zip(&[
            Spec::dir("Emblem.app"),
            Spec::file("Emblem.app/a", &[1; 400], 0o644).stored(),
            Spec::file("Emblem.app/b", &[2; 400], 0o644).stored(),
        ]);
        // Find the central entry for `b` and move its offset 100 bytes back.
        let marker = b"Emblem.app/b";
        let at = bytes
            .windows(marker.len())
            .rposition(|w| w == marker)
            .unwrap();
        let offset_at = at - 4;
        let old = u32::from_le_bytes(bytes[offset_at..offset_at + 4].try_into().unwrap());
        bytes[offset_at..offset_at + 4].copy_from_slice(&(old - 100).to_le_bytes());
        assert!(run(&bytes).is_err());
    }

    /// The position of the first header with signature `sig` whose name is `name` (a local header's
    /// name starts 30 bytes after it, a central entry's 46).
    fn header_of(zip: &[u8], sig: u32, name_at: usize, name: &[u8]) -> usize {
        zip.windows(4)
            .enumerate()
            .filter(|(_, w)| *w == sig.to_le_bytes())
            .map(|(i, _)| i)
            .find(|i| zip.get(i + name_at..i + name_at + name.len()) == Some(name))
            .unwrap()
    }

    /// The reviewer's overlap case: entry A's local *extra field* is made as long as A's data, so A's
    /// data starts where B's local header does (A's bytes are B's header). The central directory's
    /// numbers all look fine; only reading A's local header shows it. Nothing is written for it.
    #[test]
    fn an_entry_whose_local_extra_field_runs_into_the_next_entry_is_refused() {
        let n = 16_usize;
        let mut specs = bundle_specs(
            &plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
            "emblem",
        );
        specs.push(Spec::file("Emblem.app/a", &[b'F'; 16], 0o644).stored());
        specs.push(Spec::file("Emblem.app/b", &[b'b'; 24], 0o644).stored());
        let mut z = zip(&specs);
        let name = b"Emblem.app/a";
        let at = header_of(&z, 0x0403_4b50, 30, name);
        let b_at = at + 30 + name.len() + n;
        let stolen = z[b_at..b_at + n].to_vec();
        let mut crc = flate2::Crc::new();
        crc.update(&stolen);
        let crc = crc.sum();
        // A's local extra length is n, and its crc is that of the bytes it now covers, in both
        // headers.
        z[at + 28..at + 30].copy_from_slice(&u16::try_from(n).unwrap().to_le_bytes());
        z[at + 14..at + 18].copy_from_slice(&crc.to_le_bytes());
        let central = header_of(&z, 0x0201_4b50, 46, name);
        z[central + 16..central + 20].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(run(&z), Err(ArchiveRefusal::Corrupt));
        // The same archive with the extra field honest unpacks.
        let honest = zip(&specs);
        assert!(run(&honest).is_ok());
    }

    /// The reviewer's other case: a link entry whose "made by" host is not unix (19 is OS X): its
    /// unix mode was not read, so it was written as a regular file. The file type in the high half of
    /// the external attributes refuses it whatever the host.
    #[test]
    fn a_link_is_refused_whatever_host_made_the_zip() {
        for made_by in [0x131e_u16, 0x0b1e, 0x001e, 0x031e] {
            let mut specs = bundle_specs(
                &plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
                "emblem",
            );
            specs.push(
                Spec::file("Emblem.app/Contents/Resources/link", b"/etc/passwd", 0o777)
                    .mode(Some(0o120_777))
                    .stored(),
            );
            let mut z = zip(&specs);
            let central = header_of(&z, 0x0201_4b50, 46, b"Emblem.app/Contents/Resources/link");
            z[central + 4..central + 6].copy_from_slice(&made_by.to_le_bytes());
            assert_eq!(
                run(&z),
                Err(ArchiveRefusal::NotAFileOrDirectory),
                "made by {made_by:#06x}"
            );
        }
        // A DOS-made zip with a plain regular file type in the attributes is a regular file, and one
        // with no type is too.
        let mut specs = bundle_specs(
            &plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
            "emblem",
        );
        specs.push(Spec::file("Emblem.app/plain", b"x", 0o644));
        let mut z = zip(&specs);
        let central = header_of(&z, 0x0201_4b50, 46, b"Emblem.app/plain");
        z[central + 4..central + 6].copy_from_slice(&0x0b1e_u16.to_le_bytes());
        assert!(run(&z).is_ok());
    }

    /// Two names that are one name on a volume that normalises Unicode (`é` as one code point and as
    /// `e` plus a combining accent): the second `create_new` meets the first and the archive is
    /// refused, never merged or written over (the reviewer's `r_nfc_nfd_twins`).
    #[test]
    fn names_that_differ_only_by_unicode_normalisation_are_never_merged() {
        let mut specs = bundle_specs(
            &plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
            "emblem",
        );
        specs.push(Spec::file(
            "Emblem.app/Contents/Resources/\u{e9}.png",
            b"one",
            0o644,
        ));
        specs.push(Spec::file(
            "Emblem.app/Contents/Resources/e\u{301}.png",
            b"two",
            0o644,
        ));
        let (got, dir) = run_with(&zip(&specs), Limits::PRODUCTION);
        assert!(got.is_err(), "{got:?}");
        // Whatever of the first was written is the first's.
        let first = dir
            .path()
            .join("out/Emblem.app/Contents/Resources/\u{e9}.png");
        if first.exists() {
            assert_eq!(std::fs::read(first).unwrap(), b"one");
        }
    }

    /// Three random byte flips in a good archive, a thousand times (the reviewer's `r_flip_fuzz`):
    /// nothing panics and nothing is ever written outside the folder the call made.
    #[test]
    fn random_flips_never_panic_and_never_write_outside_the_folder() {
        let good = zip(&bundle_specs(
            &plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
            "emblem",
        ));
        let len = u64::try_from(good.len()).unwrap();
        let mut seed = 0x1234_5678_u64;
        for _ in 0..1_000 {
            let mut z = good.clone();
            for _ in 0..3 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let at = usize::try_from(seed % len).unwrap();
                z[at] ^= u8::try_from((seed >> 32) & 0xff).unwrap() | 1;
            }
            let (_got, dir) = run_with(&z, Limits::PRODUCTION);
            let outside = std::fs::read_dir(dir.path()).unwrap().count();
            assert!(outside <= 1, "something was written beside the folder");
        }
    }

    #[test]
    fn the_extracted_bundle_must_match_its_feed_entry() {
        let (got, _dir) = run_with(&good_zip(), Limits::PRODUCTION);
        let app = got.unwrap();
        // The good one.
        assert_eq!(check_extracted(&app, &offer(1_001, "0.1.1"), 1_000), Ok(()));
        // Signed but not the feed's entry: another build, another version, not newer, not ours.
        assert_eq!(
            check_extracted(&app, &offer(1_002, "0.1.1"), 1_000),
            Err(BundleCheck::Plist(BundleMismatch::WrongBuild))
        );
        assert_eq!(
            check_extracted(&app, &offer(1_001, "0.9"), 1_000),
            Err(BundleCheck::Plist(BundleMismatch::WrongVersion))
        );
        assert_eq!(
            check_extracted(&app, &offer(1_001, "0.1.1"), 1_001),
            Err(BundleCheck::Plist(BundleMismatch::NotNewer))
        );
        let other = zip(&bundle_specs(
            &plist("com.evil.Emblem", "0.1.1", "0.1.1", "emblem"),
            "emblem",
        ));
        let (got, _dir) = run_with(&other, Limits::PRODUCTION);
        assert_eq!(
            check_extracted(&got.unwrap(), &offer(1_001, "0.1.1"), 1_000),
            Err(BundleCheck::Plist(BundleMismatch::WrongApp))
        );
        // No plist, an executable that is missing, one that cannot run, one that is a link.
        let no_plist = zip(&[Spec::dir("Emblem.app"), Spec::dir("Emblem.app/Contents")]);
        let (got, _dir) = run_with(&no_plist, Limits::PRODUCTION);
        assert_eq!(
            check_extracted(&got.unwrap(), &offer(1_001, "0.1.1"), 1_000),
            Err(BundleCheck::Plist(BundleMismatch::Unreadable))
        );
        let plist_text = plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem");
        let mut specs = bundle_specs(&plist_text, "emblem");
        specs.retain(|s| !s.name.ends_with("MacOS/emblem"));
        let (got, _dir) = run_with(&zip(&specs), Limits::PRODUCTION);
        assert_eq!(
            check_extracted(&got.unwrap(), &offer(1_001, "0.1.1"), 1_000),
            Err(BundleCheck::NoExecutable)
        );
        // Lost its executable bit (a zip made without unix modes): an update that would not start.
        let mut specs = bundle_specs(&plist_text, "emblem");
        for s in &mut specs {
            if s.name.ends_with("MacOS/emblem") {
                s.mode = Some(0o100_644);
            }
        }
        let (got, _dir) = run_with(&zip(&specs), Limits::PRODUCTION);
        assert_eq!(
            check_extracted(&got.unwrap(), &offer(1_001, "0.1.1"), 1_000),
            Err(BundleCheck::NoExecutable)
        );
    }

    #[test]
    fn a_folder_that_exists_or_cannot_be_made_is_an_io_refusal_and_a_link_archive_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("Emblem.zip");
        std::fs::write(&zip_path, good_zip()).unwrap();
        // `into` exists: refused, nothing written in it.
        let exists = dir.path().join("exists");
        std::fs::create_dir(&exists).unwrap();
        assert_eq!(unpack(&zip_path, &exists), Err(ArchiveRefusal::Io));
        assert_eq!(std::fs::read_dir(&exists).unwrap().count(), 0);
        // Its parent is not there.
        assert_eq!(
            unpack(&zip_path, &dir.path().join("no/such/parent")),
            Err(ArchiveRefusal::Io)
        );
        // The archive is a link: not followed.
        let link = dir.path().join("link.zip");
        std::os::unix::fs::symlink(&zip_path, &link).unwrap();
        assert_eq!(
            unpack(&link, &dir.path().join("viaLink")),
            Err(ArchiveRefusal::Io)
        );
        // And a good one unpacks.
        assert!(unpack(&zip_path, &dir.path().join("fine")).is_ok());
        // An archive over the size cap is refused before it is read.
        let huge = std::fs::File::create(dir.path().join("huge.zip")).unwrap();
        huge.set_len(MAX_ARCHIVE_BYTES + 1).unwrap();
        assert_eq!(
            unpack(&dir.path().join("huge.zip"), &dir.path().join("h")),
            Err(ArchiveRefusal::TooLarge)
        );
    }

    /// The zip that the owner runbook makes (`ditto -c -k --keepParent`), on a bundle made like
    /// `xtask bundle`'s (a plist, an executable, an icon, a code signature folder): proves that the
    /// real tool's output passes this reader, and what the tool does with extended attributes.
    #[test]
    fn a_ditto_zip_of_a_bundle_unpacks() {
        if !Path::new("/usr/bin/ditto").exists() {
            eprintln!("no ditto here: skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("src/Emblem.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        std::fs::create_dir_all(app.join("Contents/_CodeSignature")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            plist("app.emblem.Emblem", "0.1.1", "0.1.1", "emblem"),
        )
        .unwrap();
        let exe = app.join("Contents/MacOS/emblem");
        std::fs::write(&exe, vec![0xcf_u8; 300_000]).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(app.join("Contents/Resources/Emblem.icns"), b"icns").unwrap();
        std::fs::write(
            app.join("Contents/_CodeSignature/CodeResources"),
            b"<plist/>",
        )
        .unwrap();
        let zip_path = dir.path().join("Emblem.zip");
        let status = std::process::Command::new("/usr/bin/ditto")
            .args([
                "-c",
                "-k",
                "--keepParent",
                "--norsrc",
                "--noextattr",
                "--noqtn",
                "--noacl",
            ])
            .arg(&app)
            .arg(&zip_path)
            .status()
            .unwrap();
        assert!(status.success());
        let out = dir.path().join("out");
        let unpacked = unpack(&zip_path, &out).unwrap();
        assert_eq!(
            check_extracted(&unpacked, &offer(1_001, "0.1.1"), 1_000),
            Ok(())
        );
        assert_eq!(
            std::fs::read(unpacked.join("Contents/MacOS/emblem")).unwrap(),
            vec![0xcf_u8; 300_000]
        );
        assert_eq!(
            std::fs::metadata(unpacked.join("Contents/MacOS/emblem"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert!(
            unpacked
                .join("Contents/_CodeSignature/CodeResources")
                .is_file()
        );
    }
}
