//! The import's I/O (P4 decision 20): the file (CSV only, at most `MAX_IMPORT_BYTES`, read off the
//! main thread), the domain's `parse_csv` and `plan`, the writes, and the report; and the Search
//! keychain import (Search's items, each password read one by one).
//!
//! An item already saved for a (site, username) is **kept, never overwritten**, and that is a
//! write-time guarantee (V-M4, V-L4): every row is written add-only (`SaveMode::AddOnly`), so a
//! sign-in saved meanwhile (a prompt's Save while a long import runs) answers `Duplicate` and is
//! counted "already saved", never replaced. The domain's `plan` and the writer's list only spare
//! the keychain the calls; importing the same file twice adds nothing. Each row's
//! password is dropped as soon as it is written or refused. The file's path stays here, app-side,
//! for the Trash offer; the engine never sees it.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use emblem_domain::vault::import::{
    ImportError, ImportReport, MAX_IMPORT_BYTES, Parsed, Skip, parse_csv, plan,
};
use emblem_domain::vault::{Kept, Site};
use emblem_engine::{KeptItem, SaveMode, VaultError, VaultStore};
use emblem_primitives::{LoginId, Username};

use super::backend::ForeignVault;

/// The import in flight, and the file the last one read (for the Trash offer).
#[derive(Debug, Default)]
pub struct Import {
    /// The CSV file of the last import (`VaultTrashFile` moves it to the Trash).
    pub path: Option<PathBuf>,
    /// An import is running: a second one waits for it (the page's button is off).
    pub running: bool,
}

/// Why an import read nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFail {
    TooBig,
    Unreadable,
    NotText,
    NotAnExport,
    /// The keychain would not list (Search's items, or ours to check against).
    Keychain,
}

/// The sentence the notice bar says for `fail`.
pub fn sentence(fail: ImportFail) -> &'static str {
    match fail {
        ImportFail::TooBig => "That file is too big to be a password export",
        ImportFail::Unreadable => "Couldn't read that file",
        ImportFail::NotText => {
            "That file isn't text Emblem can read. Export it again as UTF-8 and try again"
        }
        ImportFail::NotAnExport => "That file doesn't look like a password export",
        ImportFail::Keychain => "The keychain refused it",
    }
}

/// The file at `path`, at most `max` bytes (more is `TooBig`: it is read only as far as
/// `max + 1`).
pub fn read_limited(path: &Path, max: usize) -> Result<Vec<u8>, ImportFail> {
    let file = std::fs::File::open(path).map_err(|_| ImportFail::Unreadable)?;
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| ImportFail::Unreadable)?;
    if bytes.len() > max {
        bytes.fill(0);
        return Err(ImportFail::TooBig);
    }
    Ok(bytes)
}

fn import_fail(e: ImportError) -> ImportFail {
    match e {
        ImportError::TooBig => ImportFail::TooBig,
        ImportError::NotText => ImportFail::NotText,
        ImportError::NoHeader | ImportError::MissingColumns => ImportFail::NotAnExport,
    }
}

/// What is saved now, as (site, username): the writer's own check.
fn saved(store: &dyn VaultStore) -> Result<Vec<KeptItem>, ImportFail> {
    store.list().map_err(|_| ImportFail::Keychain)
}

fn keys(items: &[KeptItem]) -> BTreeSet<(Site, Username)> {
    items
        .iter()
        .map(|i| (i.site.clone(), i.user.clone()))
        .collect()
}

/// The CSV file at `path`, imported into `store`: read (`MAX_IMPORT_BYTES`), parsed, planned
/// against what is saved, written.
pub fn import_csv_file(path: &Path, store: &dyn VaultStore) -> Result<ImportReport, ImportFail> {
    let mut bytes = read_limited(path, MAX_IMPORT_BYTES)?;
    let parsed = parse_csv(&bytes).map_err(import_fail);
    bytes.fill(0);
    let parsed = parsed?;
    let items = saved(store)?;
    let kept: Vec<Kept> = items
        .iter()
        .zip(1_u64..)
        .map(|(i, n)| Kept {
            id: LoginId(n),
            site: i.site.clone(),
            user: i.user.clone(),
            last_used_s: i.last_used_s,
        })
        .collect();
    let planned = plan(parsed, &kept);
    Ok(write_rows(planned, store, keys(&items)))
}

/// Writes the planned rows, each add-only: a row already saved (in `existing`, written earlier in
/// this run, or found by the add itself: `Duplicate`) is counted `AlreadySaved` and never
/// overwritten; a write that fails is counted `failed`. Each row's password drops as the loop
/// moves on.
pub fn write_rows(
    parsed: Parsed,
    store: &dyn VaultStore,
    mut existing: BTreeSet<(Site, Username)>,
) -> ImportReport {
    let Parsed {
        format,
        rows,
        mut skipped,
    } = parsed;
    let mut added = 0_usize;
    let mut failed = 0_usize;
    for row in rows {
        let key = (row.site.clone(), row.user.clone());
        if existing.contains(&key) {
            *skipped.entry(Skip::AlreadySaved).or_default() += 1;
            continue;
        }
        match store.save(
            &row.site,
            &row.user,
            &row.password,
            row.last_used_s,
            SaveMode::AddOnly,
        ) {
            Ok(()) => {
                added += 1;
                existing.insert(key);
            }
            Err(VaultError::Duplicate) => {
                *skipped.entry(Skip::AlreadySaved).or_default() += 1;
                existing.insert(key);
            }
            Err(_) => failed += 1,
        }
    }
    ImportReport {
        format: Some(format),
        added,
        skipped,
        failed,
        plaintext_file: true,
    }
}

/// Search's items imported into `store`: each password read one by one (the real world: the
/// system's per-item prompt), an item already saved kept as it is, a read or a write refused
/// counted `failed`.
pub fn import_search(
    search: &dyn ForeignVault,
    store: &dyn VaultStore,
) -> Result<ImportReport, ImportFail> {
    let theirs = search.list().map_err(|_| ImportFail::Keychain)?;
    let mut existing = keys(&saved(store)?);
    let mut report = ImportReport {
        format: None,
        plaintext_file: false,
        ..ImportReport::default()
    };
    for item in theirs {
        let key = (item.site.clone(), item.user.clone());
        if existing.contains(&key) {
            *report.skipped.entry(Skip::AlreadySaved).or_default() += 1;
            continue;
        }
        let written = search.read(&item.site, &item.user).and_then(|secret| {
            store.save(
                &item.site,
                &item.user,
                &secret,
                item.last_used_s,
                SaveMode::AddOnly,
            )
        });
        match written {
            Ok(()) => {
                report.added += 1;
                existing.insert(key);
            }
            Err(VaultError::Duplicate) => {
                *report.skipped.entry(Skip::AlreadySaved).or_default() += 1;
                existing.insert(key);
            }
            Err(_) => report.failed += 1,
        }
    }
    Ok(report)
}

/// "N passwords imported", then what was skipped and what failed (the page's report lines).
pub fn report_lines(report: &ImportReport) -> Vec<String> {
    let mut lines = vec![match report.added {
        1 => "1 password imported".to_owned(),
        n => format!("{n} passwords imported"),
    }];
    let skipped: usize = report.skipped.values().sum();
    if skipped > 0 {
        let parts: Vec<String> = report
            .skipped
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(why, n)| format!("{n} {}", skip_words(*why)))
            .collect();
        lines.push(format!("{skipped} skipped: {}", parts.join(", ")));
    }
    if report.failed > 0 {
        lines.push(format!(
            "{} couldn't be written to the keychain",
            report.failed
        ));
    }
    lines
}

fn skip_words(why: Skip) -> &'static str {
    match why {
        Skip::NotAWebsite => "not a website",
        Skip::NoAddress => "no address",
        Skip::NoPassword => "no password",
        Skip::TooLong => "too long",
        Skip::Malformed => "unreadable",
        Skip::DuplicateInFile => "twice in the file",
        Skip::AlreadySaved => "already saved",
    }
}

/// The warning under a CSV import's report, with its button.
pub const PLAINTEXT_WARNING: &str =
    "The file still holds your passwords in plain text. Move it to the Trash now.";

/// What the Search import's confirm says before it starts.
pub const SEARCH_PROMPT_NOTE: &str =
    "Each password Search kept will ask once for your Mac's permission.";
