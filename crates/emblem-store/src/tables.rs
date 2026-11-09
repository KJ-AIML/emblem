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
//! | `quarantine` | `<kind>.unreadable-<millis>` | the bytes of a record we could not use |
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
/// Records that could not be read, set aside whole (see `quarantine`).
pub(crate) const QUARANTINE: Table = TableDefinition::new("quarantine");

/// The key of the one row in `SESSION`, `SETTINGS` and `BOOKMARKS`.
pub(crate) const CURRENT: &str = "current";

/// Every table, so `Store::open` can create them all and a read never meets a missing one.
pub(crate) const ALL: [Table; 8] = [
    SESSION, VISITS, SETTINGS, ICONS, DOWNLOADS, BOOKMARKS, CURTAIN, QUARANTINE,
];

/// The key of download `id`'s row: its number with 20 digits, so the rows sort by id.
pub(crate) fn download_key(id: emblem_primitives::DownloadId) -> String {
    format!("{:020}", id.0)
}
