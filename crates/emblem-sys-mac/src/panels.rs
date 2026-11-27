//! File panels (`NSOpenPanel`, `NSSavePanel`) for the bookmarks page and the page tools: **Import…** reads one text
//! file the person picks, **Export…** writes one text file where the person says.
//!
//! The page tools' save panel (`choose_save_path`, P3e) only chooses a path: the web engine writes.
//!
//! The panels are shown without blocking (`beginWithCompletionHandler`): the call returns at once
//! and `done` runs later, on the main thread, from AppKit's run loop, outside any GPUI update. So a
//! click handler can start a panel and the answer comes back through a task, never inside the
//! handler. The completion block goes through `trampoline::guard` (R5): a panic in `done` is
//! reported and does not unwind into AppKit.
//!
//! The person picks the file, so nothing here chooses a path, and nothing is read or written
//! until the panel is closed with a file:
//! - `open_text_file` reads at most `max_bytes` (`PanelError::TooLarge` for a bigger file: it is
//!   read only as far as `max_bytes + 1`), as UTF-8 with bad bytes replaced;
//! - `save_text_file` writes the text to the chosen path (the panel itself asks before replacing
//!   an existing file).
//!
//! Off the main thread no panel is shown and `done` gets `PanelError::OffMainThread` at once.
//! A cancelled panel is `Ok(None)` / `Ok(false)`, not an error.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::io::Read as _;
use std::path::Path;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWindow};
use objc2_foundation::{
    NSArray, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
};

use crate::trampoline;

/// Why a panel did not give or take a file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PanelError {
    /// Panels belong to the main thread.
    #[error("a file panel can only be shown from the main thread")]
    OffMainThread,
    /// The file is bigger than the most that is read.
    #[error("the file is bigger than {0} bytes")]
    TooLarge(usize),
    /// The file could not be read or written; the text is the system's reason.
    #[error("{0}")]
    Io(String),
}

/// The text of the file at `path`, at most `max_bytes` of it (more is `TooLarge`, and the file is
/// not read past `max_bytes + 1`). Bytes that are not UTF-8 become U+FFFD.
pub fn read_text_limited(path: &Path, max_bytes: usize) -> Result<String, PanelError> {
    let file = std::fs::File::open(path).map_err(|e| PanelError::Io(e.to_string()))?;
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| PanelError::Io(e.to_string()))?;
    if bytes.len() > max_bytes {
        return Err(PanelError::TooLarge(max_bytes));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Writes `text` to the file at `path`, replacing it.
pub fn write_text(path: &Path, text: &str) -> Result<(), PanelError> {
    std::fs::write(path, text).map_err(|e| PanelError::Io(e.to_string()))
}

/// The path the panel's URL names.
fn path_of(url: &objc2_foundation::NSURL) -> Option<std::path::PathBuf> {
    url.path().map(|p| std::path::PathBuf::from(p.to_string()))
}

/// A file the person picked: its name (the last part of its path) and its text, or why it could
/// not be read. The Welcome page shows the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedText {
    pub name: String,
    pub text: Result<String, PanelError>,
}

/// The picked file at `path`: its name, and its text as `read_text_limited` reads it.
fn picked(path: &Path, max_bytes: usize) -> PickedText {
    PickedText {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        text: read_text_limited(path, max_bytes),
    }
}

/// Shows an open panel with `message`; when the person picks a file, `done` gets its text (at most
/// `max_bytes`). `Ok(None)` when the panel is cancelled. See the module docs.
pub fn open_text_file(
    message: &str,
    max_bytes: usize,
    done: impl FnOnce(Result<Option<String>, PanelError>) + 'static,
) {
    open_named_text_file(message, max_bytes, move |result| {
        done(result.and_then(|chosen| chosen.map(|p| p.text).transpose()));
    });
}

/// `open_text_file`, with the file's name kept even when it could not be read (`PickedText`).
/// `Ok(None)` when the panel is cancelled; `Err` only off the main thread.
pub fn open_named_text_file(
    message: &str,
    max_bytes: usize,
    done: impl FnOnce(Result<Option<PickedText>, PanelError>) + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        trampoline::guard(|| done(Err(PanelError::OffMainThread)));
        return;
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setMessage(Some(&NSString::from_str(message)));
    panel.setPrompt(Some(&NSString::from_str("Import")));
    let shown: Retained<NSOpenPanel> = panel.clone();
    let done = RefCell::new(Some(done));
    let handler = RcBlock::new(move |response: NSModalResponse| {
        trampoline::guard(|| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            if response != NSModalResponseOK {
                done(Ok(None));
                return;
            }
            let chosen = shown.URL().as_deref().and_then(path_of);
            match chosen {
                Some(path) => done(Ok(Some(picked(&path, max_bytes)))),
                None => done(Ok(None)),
            }
        });
    });
    panel.beginWithCompletionHandler(&handler);
}

/// Shows a save panel with `message` and `suggested_name` filled in; when the person picks a place,
/// `text` is written there and `done` gets `Ok(true)`. `Ok(false)` when the panel is cancelled.
/// See the module docs.
pub fn save_text_file(
    message: &str,
    suggested_name: &str,
    text: String,
    done: impl FnOnce(Result<bool, PanelError>) + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        trampoline::guard(|| done(Err(PanelError::OffMainThread)));
        return;
    };
    let panel = NSSavePanel::savePanel(mtm);
    panel.setMessage(Some(&NSString::from_str(message)));
    panel.setPrompt(Some(&NSString::from_str("Export")));
    panel.setNameFieldStringValue(&NSString::from_str(suggested_name));
    panel.setCanCreateDirectories(true);
    let shown: Retained<NSSavePanel> = panel.clone();
    let done = RefCell::new(Some(done));
    let handler = RcBlock::new(move |response: NSModalResponse| {
        trampoline::guard(|| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            if response != NSModalResponseOK {
                done(Ok(false));
                return;
            }
            let chosen = shown.URL().as_deref().and_then(path_of);
            match chosen {
                Some(path) => done(write_text(&path, &text).map(|()| true)),
                None => done(Ok(false)),
            }
        });
    });
    panel.beginWithCompletionHandler(&handler);
}

/// The AppKit window of the GPUI window `window`: what a sheet or a picker for that window hangs
/// from. `None` off the main thread or without an AppKit window.
pub fn ns_window(window: &gpui::Window) -> Option<Retained<NSWindow>> {
    MainThreadMarker::new()?;
    crate::host_view::native_of(window)
        .ok()
        .map(|(_, ns_window)| ns_window)
}

/// Shows a save panel for a page (Export as PDF…, Save Page As…, P3e): `name` suggested, only the
/// extension `kind_ext` (without the dot) allowed, in `folder` (the Downloads folder when `None`),
/// as a sheet on `on` (`beginSheetModalForWindow:completionHandler:`), the browser window the
/// command came from; never on whatever window is key (a detached inspector's would take it, and
/// cancel it when it closes: P3e F1, PT-8). With no window, a panel of its own. Folders can be made in it. `done` gets the chosen path, or `Ok(None)` when
/// the panel is cancelled; it runs later, from AppKit's run loop, under `trampoline::guard`.
/// Nothing is written here: the web engine writes the page. (The panel itself asks before
/// replacing a file.)
///
/// The allowed type is `+[UTType typeWithFilenameExtension:]` of `kind_ext`, asked of the runtime
/// (`UniformTypeIdentifiers` is loaded with AppKit; the class is looked up by name, so this crate
/// needs no binding of its own for it). Without it the panel allows any name, and the command
/// checks the extension anyway (`page.exportPdf`).
pub fn choose_save_path(
    name: &str,
    kind_ext: &str,
    folder: Option<&Path>,
    on: Option<&gpui::Window>,
    done: impl FnOnce(Result<Option<std::path::PathBuf>, PanelError>) + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        trampoline::guard(|| done(Err(PanelError::OffMainThread)));
        return;
    };
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(&NSString::from_str(name));
    panel.setCanCreateDirectories(true);
    if let Some(kind) = content_type(kind_ext) {
        let types = NSArray::from_retained_slice(&[kind]);
        // SAFETY: `setAllowedContentTypes:` takes an `NSArray` of `UTType`, which `types` is (made
        // by `UTType` itself); main thread.
        unsafe {
            let () = msg_send![&panel, setAllowedContentTypes: &*types];
        }
    }
    let folder = folder.map(Path::to_path_buf).or_else(downloads_folder);
    if let Some(url) = folder
        .as_deref()
        .and_then(|f| f.to_str())
        .map(|f| NSURL::fileURLWithPath_isDirectory(&NSString::from_str(f), true))
    {
        panel.setDirectoryURL(Some(&url));
    }
    let shown: Retained<NSSavePanel> = panel.clone();
    let done = RefCell::new(Some(done));
    let handler = RcBlock::new(move |response: NSModalResponse| {
        trampoline::guard(|| {
            let Some(done) = done.borrow_mut().take() else {
                return;
            };
            if response != NSModalResponseOK {
                done(Ok(None));
                return;
            }
            done(Ok(shown.URL().as_deref().and_then(path_of)));
        });
    });
    match on.and_then(ns_window) {
        Some(window) => panel.beginSheetModalForWindow_completionHandler(&window, &handler),
        None => panel.beginWithCompletionHandler(&handler),
    }
}

/// `+[UTType typeWithFilenameExtension:]` of `ext`, when the class is there and knows it.
fn content_type(ext: &str) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"UTType")?;
    if !class.responds_to(sel!(typeWithFilenameExtension:)) {
        return None;
    }
    let ext = NSString::from_str(ext);
    // SAFETY: the class answers the selector (checked above); it takes an `NSString` and returns a
    // `UTType` or nil (autoreleased: `Retained` retains it); main thread.
    unsafe { msg_send![class, typeWithFilenameExtension: &*ext] }
}

/// The person's Downloads folder (`NSDownloadsDirectory` in the user domain).
fn downloads_folder() -> Option<std::path::PathBuf> {
    let urls = NSFileManager::defaultManager().URLsForDirectory_inDomains(
        NSSearchPathDirectory::DownloadsDirectory,
        NSSearchPathDomainMask::UserDomainMask,
    );
    urls.firstObject().as_deref().and_then(path_of)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn a_picked_file_carries_its_name_and_its_text_or_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bookmarks_11_27_26.html");
        std::fs::write(&file, "<DL></DL>").unwrap();
        assert_eq!(
            picked(&file, 100),
            PickedText {
                name: "bookmarks_11_27_26.html".to_owned(),
                text: Ok("<DL></DL>".to_owned()),
            }
        );
        // Too big, or not there: the name is still known, and nothing is read.
        assert_eq!(picked(&file, 3).text, Err(PanelError::TooLarge(3)));
        let gone = picked(&dir.path().join("Reading list.txt"), 10);
        assert_eq!(gone.name, "Reading list.txt");
        assert!(matches!(gone.text, Err(PanelError::Io(_))));
    }

    #[test]
    fn a_file_is_read_up_to_the_limit_and_no_further() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bookmarks.html");
        std::fs::write(&file, "<DL></DL>").unwrap();
        assert_eq!(read_text_limited(&file, 9).unwrap(), "<DL></DL>");
        assert_eq!(read_text_limited(&file, 100).unwrap(), "<DL></DL>");
        assert_eq!(read_text_limited(&file, 8), Err(PanelError::TooLarge(8)));
        assert_eq!(read_text_limited(&file, 0), Err(PanelError::TooLarge(0)));
        // An empty file is a file with no text.
        let empty = dir.path().join("empty.html");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(read_text_limited(&empty, 0).unwrap(), "");
        // Not UTF-8: read, with U+FFFD where the bytes are bad.
        let bad = dir.path().join("bad.html");
        std::fs::write(&bad, b"caf\xe9").unwrap();
        assert_eq!(read_text_limited(&bad, 100).unwrap(), "caf\u{fffd}");
        // A file that is not there, and a folder.
        assert!(matches!(
            read_text_limited(&dir.path().join("nope"), 10),
            Err(PanelError::Io(_))
        ));
        assert!(matches!(
            read_text_limited(dir.path(), 10),
            Err(PanelError::Io(_))
        ));
    }

    #[test]
    fn a_big_file_is_not_read_whole() {
        // 3 MiB with a limit of 1 KiB: refused after reading 1 KiB and a byte, not 3 MiB.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.html");
        std::fs::write(&file, vec![b'x'; 3 * 1024 * 1024]).unwrap();
        assert_eq!(
            read_text_limited(&file, 1024),
            Err(PanelError::TooLarge(1024))
        );
    }

    #[test]
    fn text_is_written_and_replaces_what_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("out.html");
        write_text(&file, "one").unwrap();
        write_text(&file, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        assert!(matches!(
            write_text(&dir.path().join("missing").join("out.html"), "x"),
            Err(PanelError::Io(_))
        ));
    }

    /// P3e F1 (PT-8): the page tools' save panel and share picker hang from the browser window
    /// they are given, never from whatever window is key (a detached inspector's).
    #[test]
    fn the_page_tools_never_pick_the_key_window() {
        for (file, source) in [
            ("panels.rs", include_str!("panels.rs")),
            ("share.rs", include_str!("share.rs")),
        ] {
            let code: String = source
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            let code = &code[..code.find("#[cfg(test)]").unwrap_or(code.len())];
            for asked in ["keyWindow(", "mainWindow("] {
                assert!(!code.contains(asked), "{file} asks {asked}");
            }
        }
    }

    #[test]
    fn off_the_main_thread_no_panel_is_shown_and_done_hears_why() {
        // libtest runs this on a worker thread: no panel, and `done` runs at once.
        let heard = Rc::new(Cell::new(0_u8));
        let h = heard.clone();
        open_text_file("m", 10, move |r| {
            assert_eq!(r, Err(PanelError::OffMainThread));
            h.set(h.get() + 1);
        });
        let h = heard.clone();
        save_text_file("m", "n.html", "text".to_owned(), move |r| {
            assert_eq!(r, Err(PanelError::OffMainThread));
            h.set(h.get() + 1);
        });
        let h = heard.clone();
        choose_save_path("Page.pdf", "pdf", None, None, move |r| {
            assert_eq!(r, Err(PanelError::OffMainThread));
            h.set(h.get() + 1);
        });
        assert_eq!(heard.get(), 3);
    }
}
