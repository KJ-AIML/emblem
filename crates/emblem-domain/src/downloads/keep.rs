//! A download whose web view goes before it ends (#115, #84). The decisions are pure so the
//! tests run on every OS; `emblem-web-wv2` does the WebView2 side.
//!
//! - **A view that goes keeps its downloads.** A page-opened window that only downloads is
//!   never shown, and its view goes: it waited too long to be adopted, the engine rejected it,
//!   its page closed it, or its tab closed. WebView2 stops a download when the view that owns it
//!   is closed (the "user shut down the WebView" interrupt reason), which leaves an empty file.
//!   So a placed download (running, paused, or failed and resumable) stays with the view
//!   (`orphan_split`). A download still waiting for the person's answer is cancelled: its
//!   question belonged to the window that went, and no file was made for it yet.
//! - **Its events go under the opener.** A pending window's downloads move to the tab that
//!   opened it, and the events held for them go out in order (`take_held`).
//! - **The view is kept hidden.** It is never placed and sends no events of its own until every
//!   download it owns has ended (`keep_view`, `keeper_done`). At most `MAX_KEEPERS` views are
//!   kept: past that the view goes and its downloads are reported failed, never left looking
//!   like they still run.
//! - **An empty "completed" download failed** (`finish_outcome`): the server announced a size
//!   and nothing arrived.
//! - **A program SmartScreen does not know is held** (`is_held`, #84): every byte is here and the
//!   download does not end, because WebView2 waits for an answer in Edge's own panel. Edge lists
//!   there only what Emblem did not mark as handled, so that is decided first, by the file's name
//!   (`is_program`).
//! - **An ended download's placeholder goes** (`placeholders`): the path Emblem chose, and
//!   WebView2's own first suggestion when it differs, is empty and sits directly in the
//!   downloads folder. The caller also checks each is a regular file and not a link.

use std::path::{Path, PathBuf};

use super::is_direct_child;

/// The most hidden views kept alive only for their downloads.
pub const MAX_KEEPERS: usize = 8;

/// Where a download is when its view goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Waiting for the person's answer to "Download this file?".
    Asking,
    /// It has a path: running, paused, or failed and resumable.
    Placed,
}

/// The downloads of a view that goes: those kept (moved to the opener, the view kept for them)
/// and those cancelled, each in the order given.
pub fn orphan_split<K>(items: impl IntoIterator<Item = (K, Hold)>) -> (Vec<K>, Vec<K>) {
    let (mut keep, mut cancel) = (Vec::new(), Vec::new());
    for (k, hold) in items {
        match hold {
            Hold::Placed => keep.push(k),
            Hold::Asking => cancel.push(k),
        }
    }
    (keep, cancel)
}

/// The endings of files that run something when opened, for which SmartScreen may ask.
const PROGRAMS: [&str; 24] = [
    "appx",
    "appxbundle",
    "bat",
    "cmd",
    "com",
    "cpl",
    "dll",
    "exe",
    "hta",
    "jar",
    "js",
    "jse",
    "lnk",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "ps1",
    "reg",
    "scr",
    "vbe",
    "vbs",
    "wsf",
    "xll",
];

/// May SmartScreen hold a file of this name?
pub fn is_program(name: &str) -> bool {
    name.trim_end_matches(['.', ' '])
        .rsplit_once('.')
        .is_some_and(|(_, ext)| PROGRAMS.iter().any(|p| ext.eq_ignore_ascii_case(p)))
}

/// Does the web engine hold this download: it says it still runs (`in_progress`) with every byte
/// of its announced size here? Only an answer that stays the same for a while counts: an ordinary
/// download looks like this for a moment too.
pub fn is_held(in_progress: bool, done: u64, total: Option<u64>) -> bool {
    in_progress && done > 0 && total == Some(done)
}

/// Takes the events held for `surface` out of `held`, in the order they came; the others stay.
pub fn take_held<S: PartialEq, E>(held: &mut Vec<(S, E)>, surface: &S) -> Vec<E> {
    let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(held)
        .into_iter()
        .partition(|(s, _)| s == surface);
    *held = rest;
    mine.into_iter().map(|(_, e)| e).collect()
}

/// What becomes of a view that goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepView {
    /// No download of its own is left: destroy it now.
    Destroy,
    /// Keep it hidden until its downloads end.
    Keep,
    /// It has downloads, but `MAX_KEEPERS` views are kept already: destroy it, and report its
    /// downloads failed.
    Full,
}

/// A view goes with `live` downloads of its own while `keepers` views are kept.
pub fn keep_view(live: usize, keepers: usize) -> KeepView {
    if live == 0 {
        KeepView::Destroy
    } else if keepers >= MAX_KEEPERS {
        KeepView::Full
    } else {
        KeepView::Keep
    }
}

/// May a kept view be destroyed? Once it owns no download that has not ended.
pub fn keeper_done(live: usize) -> bool {
    live == 0
}

/// How a download WebView2 reports `COMPLETED` ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    Done,
    /// The server announced a size and no byte arrived: failed, its empty file removed.
    Empty,
}

/// `COMPLETED` with `received` bytes, where the server announced `announced` (`None` unknown).
pub fn finish_outcome(received: u64, announced: Option<u64>) -> Finish {
    match announced {
        Some(total) if total > 0 && received == 0 => Finish::Empty,
        _ => Finish::Done,
    }
}

/// The placeholders of an ended download that may be removed: `chosen` (the path Emblem gave
/// it) when it is directly in `dir`, and `original` (WebView2's first suggestion, with its size
/// when it is a regular file) when it is directly in `dir`, is not `chosen`, and is empty.
pub fn placeholders(
    dir: &Path,
    chosen: Option<&Path>,
    original: Option<(&Path, Option<u64>)>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(c) = chosen.filter(|c| is_direct_child(dir, c)) {
        out.push(c.to_path_buf());
    }
    if let Some((o, len)) = original
        && len == Some(0)
        && is_direct_child(dir, o)
        && chosen != Some(o)
    {
        out.push(o.to_path_buf());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_means_every_byte_and_no_end() {
        assert!(is_held(true, 5, Some(5)));
        assert!(!is_held(true, 4, Some(5)));
        assert!(!is_held(true, 5, None));
        assert!(!is_held(true, 0, Some(0)));
        assert!(!is_held(false, 5, Some(5)));
    }

    #[test]
    fn a_program_is_known_by_its_ending() {
        for yes in [
            "setup.exe",
            "Setup.EXE",
            "a.pdf.exe",
            "x.msi",
            "run.ps1",
            "a.exe. ",
        ] {
            assert!(is_program(yes), "{yes}");
        }
        for no in ["report.pdf", "exe", "a.exe.pdf", "movie.mp4", "", "notes"] {
            assert!(!is_program(no), "{no}");
        }
    }

    #[test]
    fn a_view_that_goes_keeps_placed_downloads_and_cancels_questions() {
        let (keep, cancel) = orphan_split([
            (1, Hold::Placed),
            (2, Hold::Asking),
            (3, Hold::Placed),
            (4, Hold::Asking),
        ]);
        assert_eq!(keep, vec![1, 3]);
        assert_eq!(cancel, vec![2, 4]);
        let (keep, cancel) = orphan_split(Vec::<(u8, Hold)>::new());
        assert!(keep.is_empty() && cancel.is_empty());
    }

    #[test]
    fn held_events_go_out_in_order_for_their_view_only() {
        let mut held = vec![
            (7, "started"),
            (8, "other"),
            (7, "progress"),
            (7, "finished"),
        ];
        assert_eq!(
            take_held(&mut held, &7),
            vec!["started", "progress", "finished"]
        );
        assert_eq!(held, vec![(8, "other")]);
        assert!(take_held(&mut held, &7).is_empty());
        assert_eq!(held.len(), 1);
    }

    #[test]
    fn a_view_is_kept_only_while_it_owns_a_download_and_there_is_room() {
        assert_eq!(keep_view(0, 0), KeepView::Destroy);
        assert_eq!(keep_view(0, MAX_KEEPERS), KeepView::Destroy);
        assert_eq!(keep_view(1, 0), KeepView::Keep);
        assert_eq!(keep_view(3, MAX_KEEPERS - 1), KeepView::Keep);
        assert_eq!(keep_view(1, MAX_KEEPERS), KeepView::Full);
        assert!(keeper_done(0));
        assert!(!keeper_done(1));
    }

    #[test]
    fn completed_with_nothing_of_an_announced_size_failed() {
        assert_eq!(finish_outcome(0, Some(1 << 20)), Finish::Empty);
        assert_eq!(finish_outcome(1 << 20, Some(1 << 20)), Finish::Done);
        // A truly empty file, or one of unknown size, is what the server sent.
        assert_eq!(finish_outcome(0, Some(0)), Finish::Done);
        assert_eq!(finish_outcome(0, None), Finish::Done);
        assert_eq!(finish_outcome(91, None), Finish::Done);
    }

    #[test]
    fn only_direct_children_and_an_empty_original_are_removed() {
        let dir = Path::new("/d/Downloads");
        let chosen = dir.join("Setup.exe");
        let orig = dir.join("Setup (1).exe");
        // Chosen path, plus an empty original that differs.
        assert_eq!(
            placeholders(dir, Some(&chosen), Some((&orig, Some(0)))),
            vec![chosen.clone(), orig.clone()]
        );
        // An original with bytes in it, or of unknown size (missing, a link, a folder), stays.
        assert_eq!(
            placeholders(dir, Some(&chosen), Some((&orig, Some(5)))),
            vec![chosen.clone()]
        );
        assert_eq!(
            placeholders(dir, Some(&chosen), Some((&orig, None))),
            vec![chosen.clone()]
        );
        // The original equal to the chosen path is listed once.
        assert_eq!(
            placeholders(dir, Some(&chosen), Some((&chosen, Some(0)))),
            vec![chosen.clone()]
        );
        // Never outside the folder, never deeper, never the folder itself.
        let outside = Path::new("/d/Other/Setup.exe");
        let deeper = dir.join("sub").join("Setup.exe");
        let up = dir.join("..").join("Setup.exe");
        for p in [outside, deeper.as_path(), up.as_path(), dir] {
            assert!(
                placeholders(dir, Some(p), Some((p, Some(0)))).is_empty(),
                "{p:?}"
            );
        }
        assert!(placeholders(dir, None, None).is_empty());
    }
}
