//! The tables of the profile file: one per kind of record (ADR-003 leaves the layout to the
//! builder). Every key is text and every value is bytes: JSON, written with `serde_json::to_vec`.
//!
//! | table        | key                          | value                                  |
//! | ------------ | ---------------------------- | -------------------------------------- |
//! | `session`    | `current`                    | the session document                   |
//! | `visits`     | the page (`History::key`)    | the history `Entry`                    |
//! | `settings`   | `current`                    | the `Settings`                         |
//! | `icons`      | the site (`IconKey`)         | `{png, at}`: the PNG in base64, millis |
//! | `downloads`  | the id, 20 digits            | the `DownloadEntry`                    |
//! | `bookmarks`  | `current`                    | the bookmarks document (`BookmarkTree`) |
//! | `curtain`    | the host (`curtain::valid_host`) | `{"rules": [...]}`: what is hidden there |
//! | `zoom`       | the host (`zoom::valid_host`) | `{permille, at}`: how big the site is shown (#9) |
//! | `spaces`     | `current`                    | the profile's spaces, the current one and the next id (`SpacesDoc`) |
//! | `profiles`   | `current`                    | the person's profiles, the current one and the next number (`ProfilesDoc`) |
//! | `vault_never`| `current`                    | the vault's Never sites (`VaultNeverDoc`), world file only (P4) |
//! | `quarantine` | `<kind>.unreadable-<millis>` | the bytes of a record we could not use |
//! | `meta`       | `profile_format`             | the profile format, ASCII digits (`1`) |
//!
//! Every file has every table, but `profiles` and `vault_never` are read from the world's file only and `spaces` from
//! the file of the profile that is current (P5; `Personal` is the world's own file).
//!
//! Text keys and JSON values keep a profile readable with a dump helper and let a newer Emblem
//! add fields without a table change (ADR-003: no SQL tooling, so a dump is the way in).

use redb::TableDefinition;

/// The name of the profile's database file, inside the profile folder.
pub(crate) const FILE_NAME: &str = "emblem.redb";

/// Every table holds text keys and byte values.
pub(crate) type Table = TableDefinition<'static, &'static str, &'static [u8]>;

/// The session document: one row, `CURRENT`.
pub(crate) const SESSION: Table = TableDefinition::new("session");
/// The history: one row per page.
pub(crate) const VISITS: Table = TableDefinition::new("visits");
/// The site icons: one row per site.
pub(crate) const ICONS: Table = TableDefinition::new("icons");
/// The downloads: one row per download (`download_key`).
pub(crate) const DOWNLOADS: Table = TableDefinition::new("downloads");
/// The settings: one row, `CURRENT`.
pub(crate) const SETTINGS: Table = TableDefinition::new("settings");
/// The bookmarks: one row, `CURRENT`, the whole tree.
pub(crate) const BOOKMARKS: Table = TableDefinition::new("bookmarks");
/// What the person hid on sites (the Curtain): one row per host.
pub(crate) const CURTAIN: Table = TableDefinition::new("curtain");
/// The zoom of the sites the person zoomed (#9): one row per host, none for a site at 100 %. Added
/// after 0.1.7, which never touches it (see `META`).
pub(crate) const ZOOM: Table = TableDefinition::new("zoom");
/// The profile's spaces: one row, `CURRENT`, the whole list and which space is current.
pub(crate) const SPACES: Table = TableDefinition::new("spaces");
/// The person's profiles: one row, `CURRENT`, the whole list and which profile is current. Read from
/// the world's file only; the other profiles' files have the table too, empty.
pub(crate) const PROFILES: Table = TableDefinition::new("profiles");
/// The vault's Never sites (P4): one row, `CURRENT`. Read from the world's file only, as `PROFILES`.
pub(crate) const VAULT_NEVER: Table = TableDefinition::new("vault_never");
/// Records that could not be read, set aside whole (see `quarantine`).
pub(crate) const QUARANTINE: Table = TableDefinition::new("quarantine");
/// What describes the file itself: today one row, `FORMAT_KEY`, the profile format. A table of its
/// own, and not a reserved key in another, because the loaders of the row tables (`visits`,
/// `icons`, `downloads`) delete rows they cannot read, so a stray key there would be deleted by any
/// build that does not know it; a table that a build does not name is never touched by it, so P2
/// and earlier P3 builds ignore it and a P2 file gets it created empty like any new table.
pub(crate) const META: Table = TableDefinition::new("meta");

/// The key of the profile format row in `META`: the number as ASCII digits.
pub(crate) const FORMAT_KEY: &str = "profile_format";

/// The key of the one row in `SESSION`, `SETTINGS`, `BOOKMARKS`, `SPACES`, `PROFILES` and
/// `VAULT_NEVER`.
pub(crate) const CURRENT: &str = "current";

/// Every table, so `Store::open` can create them all and a read never meets a missing one.
pub(crate) const ALL: [Table; 13] = [
    SESSION,
    VISITS,
    SETTINGS,
    ICONS,
    DOWNLOADS,
    BOOKMARKS,
    CURTAIN,
    ZOOM,
    SPACES,
    PROFILES,
    VAULT_NEVER,
    QUARANTINE,
    META,
];

/// The key of download `id`'s row: its number with 20 digits, so the rows sort by id.
pub(crate) fn download_key(id: emblem_primitives::DownloadId) -> String {
    format!("{:020}", id.0)
}
