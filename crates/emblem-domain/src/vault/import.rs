//! The CSV import (P4 decision 20): one pure parser for the Chromium family, Firefox, Safari and
//! the Passwords app, Bitwarden, 1Password and generic files, then a plan against what is saved.
//!
//! P4 Task 0: `parse_csv` refuses every file (`NoHeader`) and `plan` changes nothing (Stream B).

use std::collections::BTreeMap;

use emblem_primitives::{Secret, Username};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Kept, Site};

/// The largest file read: 16 MiB.
pub const MAX_IMPORT_BYTES: usize = 16 << 20;
/// The most rows read.
pub const MAX_IMPORT_ROWS: usize = 50_000;

/// One row to save. Holds a password, so it is not `Clone` (and its `Debug` is redacted by
/// `Secret`'s and `Username`'s).
#[derive(Debug)]
pub struct ImportRow {
    pub site: Site,
    pub user: Username,
    pub password: Secret,
    pub last_used_s: Option<u64>,
}

/// Which family wrote the file (read from its header).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CsvFormat {
    Chromium,
    Firefox,
    Safari,
    Bitwarden,
    Generic,
}

/// Why a row was not imported.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum Skip {
    NotAWebsite,
    NoAddress,
    NoPassword,
    TooLong,
    Malformed,
    DuplicateInFile,
    AlreadySaved,
}

/// A file read: the rows to save and the counts of those skipped.
#[derive(Debug)]
pub struct Parsed {
    pub format: CsvFormat,
    pub rows: Vec<ImportRow>,
    pub skipped: BTreeMap<Skip, usize>,
}

/// Why a whole file was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ImportError {
    TooBig,
    NotText,
    NoHeader,
    MissingColumns,
}

/// Reads a CSV file. Task 0: `Err(NoHeader)` for every file.
pub fn parse_csv(_bytes: &[u8]) -> Result<Parsed, ImportError> {
    Err(ImportError::NoHeader)
}

/// Moves the rows already saved, and the second of two equal rows, to `skipped`. Task 0: as given.
pub fn plan(parsed: Parsed, _kept: &[Kept]) -> Parsed {
    parsed
}

/// What an import did, for the Passwords page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportReport {
    pub format: Option<CsvFormat>,
    pub added: usize,
    pub skipped: BTreeMap<Skip, usize>,
    pub failed: usize,
    pub plaintext_file: bool,
}
