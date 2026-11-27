//! Staged update folder contract on Windows (W6 implements the portable ZIP updater).

use std::path::{Path, PathBuf};

use emblem_domain::update::{Offer, Running, Trust, UpdateError, UpdateFailure};

/// `<profile>\Updates`: where staged builds live.
pub fn updates_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join("Updates")
}

/// Extra checks during staging (real implementation lands in W6).
pub trait Checks {
    fn codesign(&self, app: &Path) -> bool;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct System;

impl Checks for System {
    fn codesign(&self, _app: &Path) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageError {
    Disk,
    Tombstoned,
    Verify(UpdateError),
    NotApplicable,
    CodeSignature,
}

impl StageError {
    pub fn failure(self) -> UpdateFailure {
        match self {
            StageError::Tombstoned => UpdateFailure::Tried,
            StageError::Disk => UpdateFailure::Disk,
            StageError::Verify(e) => e.into(),
            StageError::NotApplicable => UpdateFailure::Older,
            StageError::CodeSignature => UpdateFailure::Mismatch,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replace {
    Never,
    Always,
}

/// Staged build handle (stubbed in W1; W6 implements staging + ZIP verification).
pub struct Staging {
    archive: PathBuf,
}

impl Staging {
    pub fn create(_updates: &Path, _build: u32, _replace: Replace) -> Result<Staging, StageError> {
        Err(StageError::Disk)
    }

    pub fn archive_path(&self) -> PathBuf {
        self.archive.clone()
    }

    pub fn discard(self) {}

    pub fn finish(
        self,
        _offer: &Offer,
        _archive_sig: &[u8],
        _trust: &Trust<'_>,
        _running: &Running,
        _checks: &dyn Checks,
    ) -> Result<(), StageError> {
        Err(StageError::Disk)
    }
}
