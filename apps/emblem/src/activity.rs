//! The app's side of the agent activity log (ADR-010 decision 8, MCP 3f): where each record the
//! engine hands over (`Host::activity`) is written, and what Settings › Agent activity reads.
//!
//! - **Where.** A record goes to `agent-activity.jsonl` in the folder of the profile its session
//!   was approved in (`profile_folder`: Personal's is the world's own folder, any other profile's
//!   is `Profiles/<id>`). The folder is fixed at the session's `began` record, so a session that
//!   ends because the profile changed writes its `ended` record where it began, not into the
//!   profile entered. A test world's folder is its own (R9). A host with no world folder (unit
//!   tests of something else) keeps no log.
//! - **How.** Through `emblem_store::activity::ActivityWriter`, started at the first record (so a
//!   default install, which never has a session, starts no thread and makes no file: R6). The
//!   UI thread only queues a line; the writer's thread writes each 250 ms window's lines together.
//! - **The viewer** reads the newest `VIEW_MAX_LINES` lines of the current profile's log once, when
//!   Settings first asks (after a flush, so lines still queued are on disk), and then follows the
//!   records it is handed, without reading the file again. A profile switch reads the new
//!   profile's log the next time it is asked.
//! - **Clear** goes through the writer (after the lines queued before it) and deletes both files.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use emblem_domain::agent_activity::{
    self, ActivityKind, ActivityRecord, MAX_LOG_BYTES, VIEW_MAX_LINES, ViewGroup,
};
use emblem_store::StoreError;
use emblem_store::activity::{self as files, ActivityWriter};

use crate::wiring::log;

/// The writer's window: a crash loses at most this much of the log.
const WINDOW: Duration = Duration::from_millis(250);

/// How long the viewer's read and a clear wait for the writer.
const WAIT: Duration = Duration::from_secs(2);

/// The most sessions whose folder is remembered (sessions are few; the oldest goes first).
const MAX_SESSIONS: usize = 256;

/// What the viewer holds: the newest records of one folder, oldest first, and their groups.
struct Shown {
    folder: PathBuf,
    records: VecDeque<ActivityRecord>,
    groups: Option<Vec<ViewGroup>>,
}

/// The log's writer, the folder of each session, and the viewer's records (see the module docs).
#[derive(Default)]
pub struct ActivityLog {
    writer: Option<ActivityWriter>,
    /// The writer could not be started: said once, and records are dropped.
    failed: bool,
    folders: BTreeMap<u64, PathBuf>,
    shown: RefCell<Option<Shown>>,
}

impl ActivityLog {
    /// Writes `record`, whose session's folder is `current` (the current profile's) if it began
    /// now or its folder is not known.
    pub fn record(&mut self, current: Option<PathBuf>, record: ActivityRecord) {
        let folder = match record.event {
            ActivityKind::Began => current,
            _ => self.folders.get(&record.session).cloned().or(current),
        };
        let Some(folder) = folder else {
            return;
        };
        match record.event {
            ActivityKind::Began => {
                if self.folders.len() >= MAX_SESSIONS
                    && let Some(oldest) = self.folders.keys().next().copied()
                {
                    self.folders.remove(&oldest);
                }
                self.folders.insert(record.session, folder.clone());
            }
            ActivityKind::Ended => {
                self.folders.remove(&record.session);
            }
            ActivityKind::Call | ActivityKind::Origin | ActivityKind::Confirm => {}
        }
        if self.writer.is_none() && !self.failed {
            match ActivityWriter::spawn(MAX_LOG_BYTES, WINDOW) {
                Ok(writer) => self.writer = Some(writer),
                Err(e) => {
                    self.failed = true;
                    log(&format!("the agent activity log can't be written: {e}"));
                }
            }
        }
        let Some(writer) = &self.writer else {
            return;
        };
        writer.append(folder.clone(), record.to_line());
        if let Ok(mut shown) = self.shown.try_borrow_mut()
            && let Some(shown) = shown.as_mut()
            && shown.folder == folder
        {
            shown.records.push_back(record);
            while shown.records.len() > VIEW_MAX_LINES {
                shown.records.pop_front();
            }
            shown.groups = None;
        }
    }

    /// The viewer's groups for `folder`'s log (see the module docs): read once, then kept.
    pub fn view(&self, folder: &Path) -> Vec<ViewGroup> {
        let Ok(mut shown) = self.shown.try_borrow_mut() else {
            return Vec::new();
        };
        if shown.as_ref().is_none_or(|s| s.folder != folder) {
            if let Some(writer) = &self.writer {
                let _written = writer.flush(WAIT);
            }
            let records = files::read_newest(folder, VIEW_MAX_LINES)
                .iter()
                .filter_map(|l| ActivityRecord::from_line(l))
                .collect();
            *shown = Some(Shown {
                folder: folder.to_path_buf(),
                records,
                groups: None,
            });
        }
        let Some(shown) = shown.as_mut() else {
            return Vec::new();
        };
        shown
            .groups
            .get_or_insert_with(|| {
                agent_activity::view(&shown.records.iter().cloned().collect::<Vec<_>>())
            })
            .clone()
    }

    /// Deletes `folder`'s log (both files), after the lines queued before; the viewer shows none.
    pub fn clear(&mut self, folder: &Path) -> Result<(), StoreError> {
        let result = match &self.writer {
            Some(writer) => writer.clear(folder.to_path_buf(), WAIT),
            None => files::clear(folder),
        };
        if let Ok(mut shown) = self.shown.try_borrow_mut() {
            *shown = None;
        }
        result
    }

    /// Writes what waits and stops the writer.
    pub fn shutdown(&mut self) {
        self.writer = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::agent_activity::Decision;
    use emblem_primitives::Millis;

    fn rec(session: u64, event: ActivityKind, i: u64) -> ActivityRecord {
        let mut r = ActivityRecord::new(Millis(i), session, "try-agent", "act", event);
        r.tool = (event == ActivityKind::Call).then(|| "agent.snapshot".to_owned());
        r.decision = Some(Decision::Auto);
        r
    }

    /// A session's records go to the folder it began in, also after a profile switch; the viewer
    /// reads the file once and then follows; clear deletes the files.
    #[test]
    fn records_go_to_the_folder_the_session_began_in() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let mut log = ActivityLog::default();
        assert!(log.view(a.path()).is_empty(), "no file yet");
        assert!(!files::log_path(a.path()).exists(), "reading makes no file");
        log.record(Some(a.path().to_path_buf()), rec(1, ActivityKind::Began, 1));
        log.record(Some(a.path().to_path_buf()), rec(1, ActivityKind::Call, 2));
        // The profile changed: the session's end still goes to A.
        log.record(Some(b.path().to_path_buf()), rec(1, ActivityKind::Ended, 3));
        // A session that began in B writes to B.
        log.record(Some(b.path().to_path_buf()), rec(2, ActivityKind::Began, 4));
        let groups = log.view(a.path());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].entries.len(), 3);
        assert_eq!(groups[0].entries[0].what, "session ended", "newest first");
        assert!(log.writer.as_ref().unwrap().flush(WAIT));
        assert_eq!(files::read_newest(b.path(), 10).len(), 1);
        assert_eq!(
            files::read_newest(a.path(), 10).len(),
            3,
            "the viewer followed without reading"
        );
        // The viewer follows new records of its folder without reading again.
        log.record(Some(a.path().to_path_buf()), rec(3, ActivityKind::Began, 5));
        let groups = log.view(a.path());
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].session, 3);
        // Clear.
        log.clear(a.path()).unwrap();
        assert!(log.view(a.path()).is_empty());
        assert!(!files::log_path(a.path()).exists());
        log.shutdown();
        assert_eq!(files::read_newest(b.path(), 10).len(), 1, "B is untouched");
        // No folder (a host without a world folder): nothing, and no thread.
        let mut none = ActivityLog::default();
        none.record(None, rec(9, ActivityKind::Began, 1));
        assert!(none.writer.is_none());
    }

    /// The viewer reads at most the newest 500 lines of a long log, newest first.
    #[test]
    fn the_viewer_reads_the_newest_500_lines() {
        let a = tempfile::tempdir().unwrap();
        let lines: Vec<String> = (0..600)
            .map(|i| rec(1, ActivityKind::Call, i).to_line())
            .collect();
        files::append_lines(a.path(), &lines, MAX_LOG_BYTES).unwrap();
        let log = ActivityLog::default();
        let groups = log.view(a.path());
        let entries: Vec<_> = groups.iter().flat_map(|g| g.entries.iter()).collect();
        assert_eq!(entries.len(), VIEW_MAX_LINES);
        assert_eq!(entries[0].at, Some(Millis(599)));
        assert_eq!(entries[VIEW_MAX_LINES - 1].at, Some(Millis(100)));
    }
}
