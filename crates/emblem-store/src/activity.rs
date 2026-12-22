//! The agent activity log's files (ADR-010 decision 8, MCP 3f): `agent-activity.jsonl` in a
//! profile's folder, one `emblem_domain::agent_activity::ActivityRecord` per line.
//!
//! - **Append-only, with a strict cap.** `append_lines` adds whole lines at the end. A line that
//!   would take the file past the cap (`MAX_LOG_BYTES`, 8 MiB) first rotates it: the file becomes
//!   `agent-activity.1.jsonl` (replacing the one before, which is dropped) and a new file starts.
//!   So the two files hold at most about twice the cap. A rotation is a rename, so a crash at any
//!   point leaves whole files: the newest lines, never a truncated log.
//! - **A line is checked before it is written:** one with a newline in it, or longer than
//!   `MAX_LINE_BYTES`, is refused, so every line on disk is one record.
//! - **The writer** (`ActivityWriter`) is one background thread fed through a channel, like the
//!   profile's debounced writer (`writer`): the first line after a quiet time opens a window of
//!   `window`, and every line that arrives in it is written together when it closes. So the UI
//!   thread never waits for the disk, and a crash loses at most the lines of the window still
//!   open (250 ms in the app); what was written is in the file system (a write per window; no
//!   `fsync`, so only a power loss could take what the system had not yet put on disk). A write
//!   that fails or panics drops that window's lines and never stops the thread. `flush` and
//!   `clear` go through the same channel, so they come after every line sent before them.
//! - **Reading back** (`read_newest`) reads only the end of the files: the last `max` lines, from
//!   the rotated file too when the current one has fewer. It never reads more than `max` times
//!   `MAX_LINE_BYTES`, so Settings never loads 16 MiB.
//! - **`clear`** deletes both files (a file that is not there is fine).
//!
//! The folder is the caller's (`profile_folder`): a test world's is its own (R9). Nothing here
//! creates a folder, so a log is only ever written where a profile lives. The same code runs on
//! Windows: the paths are the world's folders, and `fs::rename` replaces the older file there too.

use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use emblem_domain::agent_activity::{LOG_FILE, MAX_LINE_BYTES, MAX_LOG_BYTES, ROTATED_FILE};

use crate::{StoreError, io_err};

/// The most lines that wait for the writer; past it a line is dropped (the disk is not keeping up
/// or keeps failing, and the log must not grow the app's memory).
const MAX_PENDING_LINES: usize = 4_096;

/// How much of a file `read_newest` reads at a time, from the end.
const READ_CHUNK: u64 = 64 * 1024;

/// The current log file of the profile whose folder is `folder`.
pub fn log_path(folder: &Path) -> PathBuf {
    folder.join(LOG_FILE)
}

/// The rotated (older) log file of `folder`.
pub fn rotated_path(folder: &Path) -> PathBuf {
    folder.join(ROTATED_FILE)
}

/// Is `line` one a log may hold: no newline, at most `MAX_LINE_BYTES`, not empty?
fn writable(line: &str) -> bool {
    !line.is_empty() && line.len() <= MAX_LINE_BYTES && !line.contains(['\n', '\r'])
}

/// Moves the current file to the rotated name, dropping the older one.
fn rotate(folder: &Path) -> Result<(), StoreError> {
    let (now, old) = (log_path(folder), rotated_path(folder));
    if fs::rename(&now, &old).is_ok() {
        return Ok(());
    }
    // A rename that could not replace the older file (one still open elsewhere, on Windows):
    // drop it first, then try once more.
    match fs::remove_file(&old) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&e)),
    }
    fs::rename(&now, &old).map_err(|e| io_err(&e))
}

fn append_bytes(folder: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    if bytes.is_empty() {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(folder))
        .map_err(|e| io_err(&e))?;
    file.write_all(bytes).map_err(|e| io_err(&e))?;
    file.flush().map_err(|e| io_err(&e))
}

/// Appends `lines` to `folder`'s log, each with its newline, rotating first whenever the next line
/// would take the file past `cap` bytes (see the module docs). A line that is not `writable` is
/// skipped. The folder must exist. On an error the lines not yet written are dropped.
pub fn append_lines(folder: &Path, lines: &[String], cap: u64) -> Result<(), StoreError> {
    let mut size = match fs::metadata(log_path(folder)) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(io_err(&e)),
    };
    let mut buffer: Vec<u8> = Vec::new();
    for line in lines.iter().filter(|l| writable(l)) {
        let len = u64::try_from(line.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        if size > 0 && size.saturating_add(len) > cap {
            append_bytes(folder, &buffer)?;
            buffer.clear();
            rotate(folder)?;
            size = 0;
        }
        buffer.extend_from_slice(line.as_bytes());
        buffer.push(b'\n');
        size = size.saturating_add(len);
    }
    append_bytes(folder, &buffer)
}

/// The last `max` lines of `path`, oldest first, reading only its end (at most `max` times
/// `MAX_LINE_BYTES`). A missing file has none; a line that is not UTF-8 is kept as lossy text (the
/// reader of the record refuses it).
fn tail_lines(path: &Path, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    let limit = u64::try_from(max)
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX))
        .min(len);
    let mut start = len;
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let step = READ_CHUNK.min(start).min(limit.saturating_sub(len - start));
        if step == 0 {
            break;
        }
        start -= step;
        let mut chunk = vec![0; usize::try_from(step).unwrap_or(0)];
        if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut chunk).is_err() {
            return Vec::new();
        }
        chunk.extend_from_slice(&bytes);
        bytes = chunk;
        // One more newline than lines wanted: the first piece may be a part of a line.
        if bytes.iter().filter(|b| **b == b'\n').count() > max {
            break;
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.split('\n').collect();
    // What came before the first newline is a part of a line, unless the read reached the start.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let lines: Vec<String> = lines
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    let skip = lines.len().saturating_sub(max);
    lines.into_iter().skip(skip).collect()
}

/// The newest `max` lines of `folder`'s log, oldest first: from the current file, and from the
/// rotated one for the rest when the current one holds fewer.
pub fn read_newest(folder: &Path, max: usize) -> Vec<String> {
    let newer = tail_lines(&log_path(folder), max);
    let rest = max.saturating_sub(newer.len());
    let mut lines = tail_lines(&rotated_path(folder), rest);
    lines.extend(newer);
    lines
}

/// Deletes both of `folder`'s log files. A file that is not there is fine.
pub fn clear(folder: &Path) -> Result<(), StoreError> {
    for path in [log_path(folder), rotated_path(folder)] {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&e)),
        }
    }
    Ok(())
}

enum Msg {
    Line(PathBuf, String),
    /// Write what waits, then answer.
    Flush(Sender<()>),
    /// Write what waits, delete the folder's files, then answer.
    Clear(PathBuf, Sender<Result<(), StoreError>>),
    Shutdown,
}

/// The log's background writer (see the module docs). Dropping it writes what waits and joins the
/// thread.
pub struct ActivityWriter {
    to: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

impl ActivityWriter {
    /// A writer whose files rotate at `cap` bytes and which writes once per `window`. `Err` when
    /// the thread cannot be started.
    pub fn spawn(cap: u64, window: Duration) -> Result<ActivityWriter, StoreError> {
        let (to, from) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("emblem-activity".to_owned())
            .spawn(move || run(&from, cap, window))
            .map_err(|e| io_err(&e))?;
        Ok(ActivityWriter {
            to,
            thread: Some(thread),
        })
    }

    /// Queues `line` for `folder`'s log. Never blocks; a writer that is gone drops it.
    pub fn append(&self, folder: PathBuf, line: String) {
        let _gone = self.to.send(Msg::Line(folder, line));
    }

    /// Writes what waits now; `true` when that was done within `timeout`.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (done, wait) = mpsc::channel();
        if self.to.send(Msg::Flush(done)).is_err() {
            return false;
        }
        wait.recv_timeout(timeout).is_ok()
    }

    /// Writes what waits, then deletes `folder`'s files; the answer, or an error when none came
    /// within `timeout`.
    pub fn clear(&self, folder: PathBuf, timeout: Duration) -> Result<(), StoreError> {
        let (done, wait) = mpsc::channel();
        self.to
            .send(Msg::Clear(folder, done))
            .map_err(|_| StoreError::Io("the activity writer is gone".to_owned()))?;
        wait.recv_timeout(timeout)
            .map_err(|_| StoreError::Io("the activity writer did not answer".to_owned()))?
    }
}

impl Drop for ActivityWriter {
    fn drop(&mut self) {
        let _gone = self.to.send(Msg::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ended = thread.join();
        }
    }
}

/// Writes `pending` (grouped by folder, in order), under a guard: a failure or a panic drops them.
fn write_pending(pending: &mut Vec<(PathBuf, String)>, cap: u64) {
    let all = std::mem::take(pending);
    let mut i = 0;
    while let Some((folder, _)) = all.get(i) {
        let same: Vec<String> = all
            .iter()
            .skip(i)
            .take_while(|(f, _)| f == folder)
            .map(|(_, l)| l.clone())
            .collect();
        i = i.saturating_add(same.len());
        let _result = catch_unwind(AssertUnwindSafe(|| append_lines(folder, &same, cap)));
    }
}

fn run(from: &Receiver<Msg>, cap: u64, window: Duration) {
    let mut pending: Vec<(PathBuf, String)> = Vec::new();
    let mut due: Option<Instant> = None;
    loop {
        let msg = match due {
            None => match from.recv() {
                Ok(msg) => msg,
                Err(_) => return,
            },
            Some(at) => match from.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => {
                    write_pending(&mut pending, cap);
                    due = None;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    write_pending(&mut pending, cap);
                    return;
                }
            },
        };
        match msg {
            Msg::Line(folder, line) => {
                if pending.len() < MAX_PENDING_LINES {
                    pending.push((folder, line));
                }
                if due.is_none() {
                    due = Some(Instant::now() + window);
                }
            }
            Msg::Flush(done) => {
                write_pending(&mut pending, cap);
                due = None;
                let _gone = done.send(());
            }
            Msg::Clear(folder, done) => {
                write_pending(&mut pending, cap);
                due = None;
                let result =
                    catch_unwind(AssertUnwindSafe(|| clear(&folder))).unwrap_or_else(|_| {
                        Err(StoreError::Io(
                            "the activity log's clear panicked".to_owned(),
                        ))
                    });
                let _gone = done.send(result);
            }
            Msg::Shutdown => {
                write_pending(&mut pending, cap);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(i: usize) -> String {
        format!("{{\"n\":{i:04},\"pad\":\"{}\"}}", "x".repeat(40))
    }

    fn lines_of(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Appends add whole lines; a line with a newline or over the cap of a line is refused.
    #[test]
    fn appends_add_whole_lines_and_refuse_broken_ones() {
        let dir = tempfile::tempdir().unwrap();
        append_lines(dir.path(), &[line(1), line(2)], MAX_LOG_BYTES).unwrap();
        append_lines(
            dir.path(),
            &[
                "a\nb".to_owned(),
                String::new(),
                "y".repeat(MAX_LINE_BYTES + 1),
                line(3),
            ],
            MAX_LOG_BYTES,
        )
        .unwrap();
        assert_eq!(lines_of(&log_path(dir.path())), [line(1), line(2), line(3)]);
        assert!(!rotated_path(dir.path()).exists());
    }

    /// At the cap the file rotates: the older file is replaced, never more than two files, and
    /// neither is ever over the cap.
    #[test]
    fn the_file_rotates_at_the_cap_and_keeps_one_older_file() {
        let dir = tempfile::tempdir().unwrap();
        let per = u64::try_from(line(0).len() + 1).unwrap();
        let cap = per * 10;
        for i in 0..10 {
            append_lines(dir.path(), &[line(i)], cap).unwrap();
        }
        assert_eq!(fs::metadata(log_path(dir.path())).unwrap().len(), cap);
        assert!(!rotated_path(dir.path()).exists(), "exactly at the cap");
        append_lines(dir.path(), &[line(10)], cap).unwrap();
        assert_eq!(lines_of(&log_path(dir.path())), [line(10)]);
        assert_eq!(lines_of(&rotated_path(dir.path())).len(), 10);
        // A batch that crosses the cap twice: only the newest two files' worth are kept.
        let batch: Vec<String> = (11..35).map(line).collect();
        append_lines(dir.path(), &batch, cap).unwrap();
        let older = lines_of(&rotated_path(dir.path()));
        let newer = lines_of(&log_path(dir.path()));
        assert_eq!(older.first(), Some(&line(20)));
        assert_eq!(newer.last(), Some(&line(34)));
        assert_eq!(older.len() + newer.len(), 15);
        for path in [log_path(dir.path()), rotated_path(dir.path())] {
            assert!(fs::metadata(&path).unwrap().len() <= cap);
        }
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    /// Reading back gives the newest lines, oldest first, across the two files, and reads only the
    /// end of a big file.
    #[test]
    fn the_newest_lines_are_read_from_the_end() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_newest(dir.path(), 500).is_empty(), "no file");
        let per = u64::try_from(line(0).len() + 1).unwrap();
        let all: Vec<String> = (0..1_500).map(line).collect();
        append_lines(dir.path(), &all, per * 1_000).unwrap();
        let got = read_newest(dir.path(), 500);
        assert_eq!(got.len(), 500);
        assert_eq!(got.first(), Some(&line(1_000)));
        assert_eq!(got.last(), Some(&line(1_499)));
        // 600 asked: 500 in the current file, 100 more from the rotated one.
        let got = read_newest(dir.path(), 600);
        assert_eq!(got.first(), Some(&line(900)));
        assert_eq!(got.get(100), Some(&line(1_000)));
        assert_eq!(read_newest(dir.path(), 0), Vec::<String>::new());
        // A torn last line (a crash mid-write) is read as it is, and its record is refused later.
        let mut f = OpenOptions::new()
            .append(true)
            .open(log_path(dir.path()))
            .unwrap();
        f.write_all(b"{\"torn").unwrap();
        assert_eq!(read_newest(dir.path(), 1), ["{\"torn".to_owned()]);
    }

    #[test]
    fn clear_deletes_both_files() {
        let dir = tempfile::tempdir().unwrap();
        clear(dir.path()).unwrap();
        let per = u64::try_from(line(0).len() + 1).unwrap();
        append_lines(dir.path(), &(0..3).map(line).collect::<Vec<_>>(), per * 2).unwrap();
        assert!(log_path(dir.path()).exists() && rotated_path(dir.path()).exists());
        clear(dir.path()).unwrap();
        assert!(!log_path(dir.path()).exists() && !rotated_path(dir.path()).exists());
        assert!(read_newest(dir.path(), 10).is_empty());
    }

    /// The writer batches lines, writes them in order, flushes and clears in order, survives a
    /// folder that is not there, and writes what waits when dropped.
    #[test]
    fn the_writer_batches_flushes_clears_and_survives_failures() {
        let dir = tempfile::tempdir().unwrap();
        let writer = ActivityWriter::spawn(MAX_LOG_BYTES, Duration::from_secs(60)).unwrap();
        writer.append(dir.path().to_path_buf(), line(1));
        writer.append(dir.path().join("missing"), line(9));
        writer.append(dir.path().to_path_buf(), line(2));
        assert!(!log_path(dir.path()).exists(), "the window is still open");
        assert!(writer.flush(Duration::from_secs(5)));
        assert_eq!(lines_of(&log_path(dir.path())), [line(1), line(2)]);
        assert!(!dir.path().join("missing").exists(), "no folder is made");
        writer.append(dir.path().to_path_buf(), line(3));
        writer
            .clear(dir.path().to_path_buf(), Duration::from_secs(5))
            .unwrap();
        assert!(
            !log_path(dir.path()).exists(),
            "the line before the clear went too"
        );
        writer.append(dir.path().to_path_buf(), line(4));
        drop(writer);
        assert_eq!(lines_of(&log_path(dir.path())), [line(4)]);
        // A short window writes on its own.
        let writer = ActivityWriter::spawn(MAX_LOG_BYTES, Duration::from_millis(10)).unwrap();
        writer.append(dir.path().to_path_buf(), line(5));
        let until = Instant::now() + Duration::from_secs(5);
        while lines_of(&log_path(dir.path())).len() < 2 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(lines_of(&log_path(dir.path())), [line(4), line(5)]);
    }
}
