//! Update swap & relaunch contract on Windows (W6 implements the Windows updater).

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use emblem_domain::update::{ArchiveRefusal, Running, Trust, UpdateFailure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    Nothing,
    Refused { build: u32, why: UpdateFailure },
    Installed { build: u32 },
}

pub trait Ops {
    fn make_temp_dir(&self, parent: &Path, build: u32) -> io::Result<PathBuf>;
    fn unpack(&self, archive: &Path, into: &Path) -> Result<PathBuf, ArchiveRefusal>;
    fn codesign(&self, app: &Path) -> bool;
    fn swap(&self, new: &Path, current: &Path) -> io::Result<()>;
    fn keep_previous(&self, old: &Path, previous: &Path) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RealOps;

impl Ops for RealOps {
    fn make_temp_dir(&self, _parent: &Path, _build: u32) -> io::Result<PathBuf> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows updater lands in W6",
        ))
    }

    fn unpack(&self, _archive: &Path, _into: &Path) -> Result<PathBuf, ArchiveRefusal> {
        Err(ArchiveRefusal::Io)
    }

    fn codesign(&self, _app: &Path) -> bool {
        false
    }

    fn swap(&self, _new: &Path, _current: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows updater lands in W6",
        ))
    }

    fn keep_previous(&self, _old: &Path, _previous: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows updater lands in W6",
        ))
    }
}

pub struct Install<'a> {
    pub target: &'a Path,
    pub updates: &'a Path,
    pub trust: Trust<'a>,
    pub running: &'a Running,
}

pub fn bundle_path(_exe: &Path) -> Option<PathBuf> {
    None
}

pub fn can_replace(_bundle: &Path) -> bool {
    false
}

pub fn has_leftovers_beside(_target: &Path) -> bool {
    false
}

pub fn sweep_leftovers_beside(_target: &Path) {}

pub fn has_staged(_updates: &Path) -> bool {
    false
}

pub fn apply_staged(_install: &Install<'_>, _ops: &dyn Ops) -> Applied {
    Applied::Nothing
}

pub fn reopen_after_exit(_target: &Path, _args: &[OsString]) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows updater lands in W6",
    ))
}

pub fn relaunch(_target: &Path, _args: &[OsString]) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows updater lands in W6",
    ))
}
