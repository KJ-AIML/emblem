//! The updater's rules (F15), pure: what a signed feed says, whether it may be trusted, and what
//! the person is shown of it. No network, no file, no clock: the bytes come in, a verdict comes
//! out. The I/O (download, extraction, the swap) lives in `emblem-net`, `emblem-sys-mac` and the
//! app; the commands in `emblem-engine`.
//!
//! - `check`: the feed (`appcast.json`) and its minisign signature, checked in a fixed order, so a
//!   hostile one is refused before anything in it is believed: size bounds, then the signature
//!   over the exact bytes, then the JSON, then the address (https, the feed's own host, no
//!   credentials), then the build (never an older one), then the macOS it needs.
//! - `verify_archive`: the archive's SHA-256 against the signed feed, and its own `.minisig`
//!   (streamed: the archive is never held whole in memory).
//! - `bundle`: what an extracted bundle's `Info.plist` must say (our bundle id, the feed's build
//!   and version), read by a small strict scanner, never a full plist parser.
//! - `archive`: the rules every entry of a zip must meet before it is written (the extraction
//!   itself is `emblem-sys-mac`'s).
//! - `state`: `UpdateState`, the runtime state (never persisted), and `UpdateFailure`, the fixed
//!   reasons the person is told.
//!
//! **Why a build and not a version.** The feed's `build` is a positive integer; whether an update
//! is newer is a comparison of two integers, never of version strings. `build_of` is how the
//! running app's `CFBundleVersion` becomes one: `xtask bundle` writes the workspace version
//! (`0.1.0`) there, so a dotted `a.b.c` is read as `a * 1,000,000 + b * 1,000 + c`.
//!
//! **What this cannot stop.** A replay of an older *valid* feed that still names a build higher
//! than the running one is possible, and so is a freeze (serving a stale valid feed for ever): both
//! need a signed expiry in the feed, which is an owner follow-up and is not built.

mod archive;
mod bundle;
mod feed;
mod state;
#[cfg(test)]
mod testsign;

pub use archive::{
    ArchiveRefusal, Limits, MAX_COMPONENT_BYTES, MAX_ENTRIES, MAX_ENTRY_BYTES, MAX_NAME_BYTES,
    MAX_RATIO, MAX_TOTAL_BYTES, NameRules, RATIO_FLOOR, Totals, entry_mode, entry_path,
};
pub use bundle::{BundleInfo, BundleMismatch, MAX_PLIST_BYTES, check_bundle, read_info};
pub use feed::{
    Checked, MAX_ARCHIVE_BYTES, MAX_FEED_BYTES, MAX_NOTES_CHARS, MAX_SIG_BYTES, MAX_URL_CHARS,
    MAX_VERSION_CHARS, Offer, OsVersion, Running, SignedFeed, Trust, UpdateError, build_of, check,
    to_hex, verify_archive,
};
pub use state::{
    ConfigError, NOT_WRITABLE_SENTENCE, UpdateConfig, UpdateFailure, UpdateRuntime, UpdateState,
    UpdateStep,
};

/// The name of the app folder at the top of the macOS archive (what `ditto -c -k --keepParent` of
/// `Emblem.app` writes) and of the bundle that is swapped in.
pub const APP_DIR: &str = "Emblem.app";

/// The name of the app folder at the top of the Windows portable archive (`Emblem-X-win-x64.zip`).
pub const APP_DIR_WINDOWS: &str = "Emblem";

/// The bundle id the update's `Info.plist` must carry: ours.
pub const BUNDLE_ID: &str = "app.emblem.Emblem";
