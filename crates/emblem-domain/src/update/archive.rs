//! The rules every entry of an update archive must meet before anything is written (an archive is
//! hostile input, even a signed one: the signature says who made it, not that it is safe to
//! unpack). Pure: names, modes and sizes in, a verdict out. The zip reading and the extraction are
//! the platform crate's (`emblem-sys-mac` / `emblem-sys-win` `unpack`), and it asks these questions
//! of every entry.
//!
//! The rules (each has a test):
//! - a name is relative, has no empty, `.` or `..` component, no NUL, backslash or control
//!   character, at most 1,024 bytes (255 per component), and lies inside the platform's root folder
//!   (`Emblem.app/` on macOS, `Emblem/` on Windows);
//! - under `NameRules::Windows`, also no reserved NTFS device names (`CON`, `PRN`, `AUX`, `NUL`,
//!   `COM1`..`COM9`, `LPT1`..`LPT9`, with or without an extension), no `:` (alternate data stream),
//!   and no trailing `.` or space;
//! - only a regular file or a directory: a link, a device, a socket, a fifo is refused, never
//!   skipped, so the whole archive is refused;
//! - the mode that is kept is the executable bit and nothing else: files are `0644` or `0755`,
//!   directories `0755`, so no setuid, setgid, sticky or world-writable entry exists;
//! - at most `MAX_ENTRIES` entries, `MAX_TOTAL_BYTES` unpacked in all, `MAX_ENTRY_BYTES` for one,
//!   and no entry that expands more than `MAX_RATIO` times (once it is past `RATIO_FLOOR`).

/// Platform-specific filename rules for archive entry validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRules {
    /// macOS / APFS rules (`Emblem.app/`).
    Mac,
    /// Windows / NTFS rules (`Emblem/`): also refuses reserved device names, `:` (ADS), and
    /// trailing dots or spaces.
    Windows,
}

/// The most entries an archive may have.
pub const MAX_ENTRIES: usize = 5_000;
/// The most bytes all entries may unpack to.
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// The most bytes one entry may unpack to.
pub const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
/// The most an entry may expand (unpacked / packed), once it has passed `RATIO_FLOOR`.
pub const MAX_RATIO: u64 = 200;
/// An entry up to this many bytes is not held to `MAX_RATIO` (a small file of zeros packs a lot).
pub const RATIO_FLOOR: u64 = 1024 * 1024;
/// The longest name, in bytes.
pub const MAX_NAME_BYTES: usize = 1_024;
/// The longest name of one folder or file, in bytes.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// Why an archive is refused. Every one refuses the whole archive; nothing is skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveRefusal {
    #[error("an entry has no name")]
    EmptyName,
    #[error("an entry's name is too long")]
    NameTooLong,
    #[error("an entry's name has a NUL")]
    Nul,
    #[error("an entry's name has a backslash")]
    Backslash,
    #[error("an entry's name has a control character")]
    ControlCharacter,
    #[error("an entry's path is absolute")]
    Absolute,
    #[error("an entry's path goes up with `..`")]
    DotDot,
    #[error("an entry's path has a `.` component")]
    DotComponent,
    #[error("an entry's path has an empty component")]
    EmptyComponent,
    #[error("an entry is outside the app folder")]
    OutsideApp,
    #[error("an entry's name is not allowed on Windows")]
    WindowsName,
    #[error("an entry is not a regular file or a folder")]
    NotAFileOrDirectory,
    #[error("an entry's kind disagrees with its name")]
    KindMismatch,
    #[error("the archive has too many entries")]
    TooManyEntries,
    #[error("the archive unpacks to too much")]
    TooLarge,
    #[error("an entry unpacks to too much")]
    EntryTooLarge,
    #[error("an entry expands too much")]
    Ratio,
    #[error("two entries have the same path")]
    Duplicate,
    #[error("the archive uses something this reader does not accept")]
    Unsupported,
    #[error("the archive is damaged")]
    Corrupt,
    #[error("the archive could not be written to disk")]
    Io,
}

fn is_windows_forbidden_component(part: &str) -> bool {
    if part.contains(':') || part.ends_with('.') || part.ends_with(' ') {
        return true;
    }
    let stem = part.split('.').next().unwrap_or(part).trim_end();
    if stem.eq_ignore_ascii_case("con")
        || stem.eq_ignore_ascii_case("prn")
        || stem.eq_ignore_ascii_case("aux")
        || stem.eq_ignore_ascii_case("nul")
        || stem.eq_ignore_ascii_case("conin$")
        || stem.eq_ignore_ascii_case("conout$")
    {
        return true;
    }
    let lower_prefix = stem.get(..3);
    if lower_prefix.is_some_and(|p| p.eq_ignore_ascii_case("com") || p.eq_ignore_ascii_case("lpt"))
        && let Some(suffix) = stem.get(3..)
        && matches!(
            suffix,
            "1" | "2"
                | "3"
                | "4"
                | "5"
                | "6"
                | "7"
                | "8"
                | "9"
                | "\u{00b9}"
                | "\u{00b2}"
                | "\u{00b3}"
        )
    {
        return true;
    }
    false
}

/// The parts of an entry's name, and whether it names a folder (a trailing `/`). `parts` starts
/// with `root` (`"Emblem.app"` on macOS, `"Emblem"` on Windows).
pub fn entry_path<'a>(
    name: &'a str,
    root: &str,
    rules: NameRules,
) -> Result<(Vec<&'a str>, bool), ArchiveRefusal> {
    if name.is_empty() {
        return Err(ArchiveRefusal::EmptyName);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(ArchiveRefusal::NameTooLong);
    }
    if name.contains('\0') {
        return Err(ArchiveRefusal::Nul);
    }
    if name.contains('\\') {
        return Err(ArchiveRefusal::Backslash);
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(ArchiveRefusal::ControlCharacter);
    }
    if name.starts_with('/') {
        return Err(ArchiveRefusal::Absolute);
    }
    let (body, is_dir) = match name.strip_suffix('/') {
        Some(body) => (body, true),
        None => (name, false),
    };
    let mut parts = Vec::new();
    for part in body.split('/') {
        match part {
            "" => return Err(ArchiveRefusal::EmptyComponent),
            ".." => return Err(ArchiveRefusal::DotDot),
            "." => return Err(ArchiveRefusal::DotComponent),
            other if other.len() > MAX_COMPONENT_BYTES => {
                return Err(ArchiveRefusal::NameTooLong);
            }
            other if rules == NameRules::Windows && is_windows_forbidden_component(other) => {
                return Err(ArchiveRefusal::WindowsName);
            }
            other => parts.push(other),
        }
    }
    if parts.first().copied() != Some(root) {
        return Err(ArchiveRefusal::OutsideApp);
    }
    // macOS metadata that `ditto` writes beside a file with extended attributes (the runbook's
    // flags keep it out): a file the bundle's code signature does not cover.
    if parts.iter().any(|part| part.starts_with("._")) {
        return Err(ArchiveRefusal::Unsupported);
    }
    Ok((parts, is_dir))
}

/// The mode an entry is created with: `0755` for a folder; for a file `0755` when the zip's unix
/// mode has any executable bit and `0644` otherwise. `unix_mode` is the zip's (`None` when it
/// carries none); `named_dir` is whether the name ends in `/`. A link, a device, a socket or a
/// fifo is `NotAFileOrDirectory`; a mode that says folder for a file name (or the other way) is
/// `KindMismatch`.
pub fn entry_mode(unix_mode: Option<u32>, named_dir: bool) -> Result<u32, ArchiveRefusal> {
    const TYPE_MASK: u32 = 0o170_000;
    const REGULAR: u32 = 0o100_000;
    const DIRECTORY: u32 = 0o040_000;
    let kind = unix_mode.map(|m| m & TYPE_MASK);
    match kind {
        Some(DIRECTORY) if !named_dir => return Err(ArchiveRefusal::KindMismatch),
        Some(REGULAR) if named_dir => return Err(ArchiveRefusal::KindMismatch),
        Some(0) | None => {}
        Some(DIRECTORY | REGULAR) => {}
        Some(_) => return Err(ArchiveRefusal::NotAFileOrDirectory),
    }
    if named_dir {
        return Ok(0o755);
    }
    let executable = unix_mode.is_some_and(|m| m & 0o111 != 0);
    Ok(if executable { 0o755 } else { 0o644 })
}

/// The caps an extraction runs under. `Limits::PRODUCTION` is what ships; a test may pass smaller
/// ones to reach a cap without writing 256 MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most entries.
    pub entries: usize,
    /// The most bytes all entries may unpack to.
    pub total: u64,
    /// The most bytes one entry may unpack to.
    pub entry: u64,
}

impl Limits {
    /// `MAX_ENTRIES`, `MAX_TOTAL_BYTES`, `MAX_ENTRY_BYTES`.
    pub const PRODUCTION: Limits = Limits {
        entries: MAX_ENTRIES,
        total: MAX_TOTAL_BYTES,
        entry: MAX_ENTRY_BYTES,
    };
}

/// A running count of what an archive has unpacked to so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    limits: Limits,
    entries: usize,
    bytes: u64,
}

impl Totals {
    pub fn new(limits: Limits) -> Totals {
        Totals {
            limits,
            entries: 0,
            bytes: 0,
        }
    }

    /// One more entry: `TooManyEntries` past the cap.
    pub fn add_entry(&mut self) -> Result<(), ArchiveRefusal> {
        self.entries = self.entries.saturating_add(1);
        if self.entries > self.limits.entries {
            return Err(ArchiveRefusal::TooManyEntries);
        }
        Ok(())
    }

    /// `n` more unpacked bytes: `TooLarge` past the cap.
    pub fn add_bytes(&mut self, n: u64) -> Result<(), ArchiveRefusal> {
        self.bytes = self.bytes.saturating_add(n);
        if self.bytes > self.limits.total {
            return Err(ArchiveRefusal::TooLarge);
        }
        Ok(())
    }

    /// The bytes counted so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Is an entry that has unpacked to `produced` bytes from `packed` packed ones within the
    /// limits? (`EntryTooLarge` past the entry cap; `Ratio` past `MAX_RATIO` times, for an entry
    /// over `RATIO_FLOOR`.) Called with the declared size before the entry is read and again as it
    /// unpacks, so a lie about the size is caught by the bytes that actually come out.
    pub fn check_entry(&self, produced: u64, packed: u64) -> Result<(), ArchiveRefusal> {
        if produced > self.limits.entry {
            return Err(ArchiveRefusal::EntryTooLarge);
        }
        if produced > RATIO_FLOOR && produced > MAX_RATIO.saturating_mul(packed.max(1)) {
            return Err(ArchiveRefusal::Ratio);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{APP_DIR, APP_DIR_WINDOWS};
    use super::*;

    #[test]
    fn good_names_are_relative_paths_inside_the_app() {
        for (name, parts, dir) in [
            ("Emblem.app/", vec!["Emblem.app"], true),
            ("Emblem.app/Contents/", vec!["Emblem.app", "Contents"], true),
            (
                "Emblem.app/Contents/Info.plist",
                vec!["Emblem.app", "Contents", "Info.plist"],
                false,
            ),
            (
                "Emblem.app/Contents/MacOS/emblem",
                vec!["Emblem.app", "Contents", "MacOS", "emblem"],
                false,
            ),
            (
                "Emblem.app/Contents/Resources/\u{e9}.png",
                vec!["Emblem.app", "Contents", "Resources", "\u{e9}.png"],
                false,
            ),
            (
                "Emblem.app/a b/c..d/.hidden",
                vec!["Emblem.app", "a b", "c..d", ".hidden"],
                false,
            ),
        ] {
            assert_eq!(
                entry_path(name, APP_DIR, NameRules::Mac),
                Ok((parts, dir)),
                "{name}"
            );
        }
    }

    #[test]
    fn windows_root_and_ntfs_name_rules() {
        assert_eq!(
            entry_path("Emblem/emblem.exe", APP_DIR_WINDOWS, NameRules::Windows),
            Ok((vec!["Emblem", "emblem.exe"], false))
        );
        assert_eq!(
            entry_path(
                "Emblem/WebView2Loader.dll",
                APP_DIR_WINDOWS,
                NameRules::Windows
            ),
            Ok((vec!["Emblem", "WebView2Loader.dll"], false))
        );
        assert_eq!(
            entry_path("Emblem.app/emblem.exe", APP_DIR_WINDOWS, NameRules::Windows),
            Err(ArchiveRefusal::OutsideApp)
        );
        assert_eq!(
            entry_path("Emblem/com10.txt", APP_DIR_WINDOWS, NameRules::Windows),
            Ok((vec!["Emblem", "com10.txt"], false))
        );
        for bad in [
            "CON",
            "nul.txt",
            "COM1",
            "COM\u{00b9}",
            "lpt9.dll",
            "LPT\u{00b3}.txt",
            "a:b",
            "x.",
            "x ",
        ] {
            let win_name = format!("Emblem/{bad}");
            assert_eq!(
                entry_path(&win_name, APP_DIR_WINDOWS, NameRules::Windows),
                Err(ArchiveRefusal::WindowsName),
                "refused under Windows rules: {win_name:?}"
            );
            let mac_name = format!("Emblem.app/{bad}");
            assert!(
                entry_path(&mac_name, APP_DIR, NameRules::Mac).is_ok(),
                "accepted under Mac rules: {mac_name:?}"
            );
        }
    }

    /// Zip-slip and its cousins: every one is its own row, with its own refusal.
    #[test]
    fn bad_names_are_refused() {
        let too_long = format!("Emblem.app/{}", "a".repeat(MAX_NAME_BYTES));
        let long_part = format!("Emblem.app/{}", "a".repeat(MAX_COMPONENT_BYTES + 1));
        let rows: Vec<(&str, ArchiveRefusal)> = vec![
            ("", ArchiveRefusal::EmptyName),
            ("/etc/passwd", ArchiveRefusal::Absolute),
            ("/Emblem.app/x", ArchiveRefusal::Absolute),
            ("Emblem.app/../../etc/passwd", ArchiveRefusal::DotDot),
            ("Emblem.app/Contents/../../x", ArchiveRefusal::DotDot),
            ("../Emblem.app/x", ArchiveRefusal::DotDot),
            ("..", ArchiveRefusal::DotDot),
            ("Emblem.app/./x", ArchiveRefusal::DotComponent),
            ("./Emblem.app/x", ArchiveRefusal::DotComponent),
            ("Emblem.app//x", ArchiveRefusal::EmptyComponent),
            ("Emblem.app/x//", ArchiveRefusal::EmptyComponent),
            ("//", ArchiveRefusal::Absolute),
            ("Emblem.app/x\0y", ArchiveRefusal::Nul),
            ("Emblem.app\\..\\x", ArchiveRefusal::Backslash),
            ("Emblem.app/a\\b", ArchiveRefusal::Backslash),
            ("Emblem.app/a\nb", ArchiveRefusal::ControlCharacter),
            ("Emblem.app/a\u{7f}b", ArchiveRefusal::ControlCharacter),
            ("Emblem.app/a\u{1b}[2Jb", ArchiveRefusal::ControlCharacter),
            ("Other.app/Contents/Info.plist", ArchiveRefusal::OutsideApp),
            ("__MACOSX/Emblem.app/._x", ArchiveRefusal::OutsideApp),
            (
                "Emblem.app/Contents/._Info.plist",
                ArchiveRefusal::Unsupported,
            ),
            ("Emblem.app/._Contents", ArchiveRefusal::Unsupported),
            ("Info.plist", ArchiveRefusal::OutsideApp),
            ("emblem.app/Contents", ArchiveRefusal::OutsideApp),
            ("Emblem.app.evil/x", ArchiveRefusal::OutsideApp),
            (too_long.as_str(), ArchiveRefusal::NameTooLong),
            (long_part.as_str(), ArchiveRefusal::NameTooLong),
        ];
        for (name, want) in rows {
            assert_eq!(
                entry_path(name, APP_DIR, NameRules::Mac).map(|(p, d)| (p.len(), d)),
                Err(want),
                "{name:?}"
            );
        }
    }

    #[test]
    fn only_regular_files_and_folders_with_an_exec_bit_and_nothing_else() {
        // (unix mode from the zip, the name ends in `/`) -> the mode that is used.
        for (mode, dir, want) in [
            (Some(0o100_755), false, Ok(0o755)),
            (Some(0o100_644), false, Ok(0o644)),
            (Some(0o100_600), false, Ok(0o644)),
            (Some(0o100_700), false, Ok(0o755)),
            (Some(0o100_744), false, Ok(0o755)),
            (Some(0o100_001), false, Ok(0o755)),
            // setuid, setgid, sticky, world-writable: all dropped, the exec bit kept.
            (Some(0o104_755), false, Ok(0o755)),
            (Some(0o102_755), false, Ok(0o755)),
            (Some(0o101_777), false, Ok(0o755)),
            (Some(0o100_666), false, Ok(0o644)),
            (Some(0o040_755), true, Ok(0o755)),
            (Some(0o040_777), true, Ok(0o755)),
            (Some(0o041_777), true, Ok(0o755)),
            // No unix mode in the zip.
            (None, false, Ok(0o644)),
            (None, true, Ok(0o755)),
            (Some(0o000_755), false, Ok(0o755)),
            // A link, a device, a socket, a fifo.
            (
                Some(0o120_777),
                false,
                Err(ArchiveRefusal::NotAFileOrDirectory),
            ),
            (
                Some(0o020_666),
                false,
                Err(ArchiveRefusal::NotAFileOrDirectory),
            ),
            (
                Some(0o060_660),
                false,
                Err(ArchiveRefusal::NotAFileOrDirectory),
            ),
            (
                Some(0o140_755),
                false,
                Err(ArchiveRefusal::NotAFileOrDirectory),
            ),
            (
                Some(0o010_644),
                false,
                Err(ArchiveRefusal::NotAFileOrDirectory),
            ),
            (
                Some(0o120_777),
                true,
                Err(ArchiveRefusal::NotAFileOrDirectory),
            ),
            // The kind and the name disagree.
            (Some(0o040_755), false, Err(ArchiveRefusal::KindMismatch)),
            (Some(0o100_644), true, Err(ArchiveRefusal::KindMismatch)),
        ] {
            assert_eq!(entry_mode(mode, dir), want, "{mode:?} dir {dir}");
        }
    }

    #[test]
    fn the_entry_count_the_total_and_the_ratio_are_capped() {
        // The numbers that ship.
        assert_eq!(MAX_ENTRIES, 5_000);
        assert_eq!(MAX_TOTAL_BYTES, 256 * 1024 * 1024);
        assert_eq!(MAX_ENTRY_BYTES, 128 * 1024 * 1024);
        let production = Limits::PRODUCTION;
        let mut totals = Totals::new(production);
        for _ in 0..MAX_ENTRIES {
            assert_eq!(totals.add_entry(), Ok(()));
        }
        assert_eq!(totals.add_entry(), Err(ArchiveRefusal::TooManyEntries));
        let mut totals = Totals::new(production);
        assert_eq!(totals.add_bytes(MAX_TOTAL_BYTES), Ok(()));
        assert_eq!(totals.bytes(), MAX_TOTAL_BYTES);
        assert_eq!(totals.add_bytes(1), Err(ArchiveRefusal::TooLarge));
        // An overflowing count does not wrap round to a small one.
        let mut totals = Totals::new(production);
        assert_eq!(totals.add_bytes(u64::MAX), Err(ArchiveRefusal::TooLarge));
        assert_eq!(totals.add_bytes(u64::MAX), Err(ArchiveRefusal::TooLarge));
        // One entry: the size cap, then the ratio (only past the floor).
        let one = Totals::new(production);
        assert_eq!(one.check_entry(MAX_ENTRY_BYTES, MAX_ENTRY_BYTES), Ok(()));
        assert_eq!(
            one.check_entry(MAX_ENTRY_BYTES + 1, MAX_ENTRY_BYTES),
            Err(ArchiveRefusal::EntryTooLarge)
        );
        assert_eq!(one.check_entry(RATIO_FLOOR, 1), Ok(()));
        assert_eq!(
            one.check_entry(RATIO_FLOOR + 1, 10),
            Err(ArchiveRefusal::Ratio)
        );
        assert_eq!(one.check_entry(2 * RATIO_FLOOR, 10_486), Ok(()));
        assert_eq!(
            one.check_entry(2 * RATIO_FLOOR, 10_000),
            Err(ArchiveRefusal::Ratio)
        );
        // A real Mach-O packs about 3 to 1; a bomb 1,000 to 1.
        assert_eq!(one.check_entry(15_000_000, 5_000_000), Ok(()));
        assert_eq!(
            one.check_entry(100_000_000, 100_000),
            Err(ArchiveRefusal::Ratio)
        );
        // A claim of zero packed bytes is not a division by zero.
        assert_eq!(
            one.check_entry(RATIO_FLOOR + 1, 0),
            Err(ArchiveRefusal::Ratio)
        );
        // Smaller limits (a test's) are honoured the same way.
        let small = Limits {
            entries: 2,
            total: 100,
            entry: 60,
        };
        let mut totals = Totals::new(small);
        assert_eq!(
            totals.check_entry(61, 61),
            Err(ArchiveRefusal::EntryTooLarge)
        );
        assert_eq!(totals.add_bytes(100), Ok(()));
        assert_eq!(totals.add_bytes(1), Err(ArchiveRefusal::TooLarge));
        assert_eq!(totals.add_entry(), Ok(()));
        assert_eq!(totals.add_entry(), Ok(()));
        assert_eq!(totals.add_entry(), Err(ArchiveRefusal::TooManyEntries));
    }
}
