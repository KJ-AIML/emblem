//! File panels on Windows (W4 wires GPUI `prompt_for_paths` / `prompt_for_new_path`).

use std::path::{Path, PathBuf};

/// Why a panel did not give or take a file (mirrors `emblem-sys-mac::panels::PanelError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PanelError {
    #[error("a file panel can only be shown from the main thread")]
    OffMainThread,
    #[error("the file is bigger than {0} bytes")]
    TooLarge(usize),
    #[error("{0}")]
    Io(String),
}

/// Opens a text file panel (cancelled no-op in W1; W4 wires GPUI dialogs).
pub fn open_text_file(
    _message: &str,
    _max_bytes: usize,
    done: impl FnOnce(Result<Option<String>, PanelError>) + 'static,
) {
    done(Ok(None));
}

/// A file the person picked: its name and its text, or why it could not be read (mirrors
/// `emblem-sys-mac::panels::PickedText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedText {
    pub name: String,
    pub text: Result<String, PanelError>,
}

/// Opens a text file panel and keeps the file's name (cancelled no-op in W1; W4 wires GPUI
/// dialogs). The Welcome page's bookmark step.
pub fn open_named_text_file(
    _message: &str,
    _max_bytes: usize,
    done: impl FnOnce(Result<Option<PickedText>, PanelError>) + 'static,
) {
    done(Ok(None));
}

/// Saves a text file via a panel (cancelled no-op in W1; W4 wires GPUI dialogs).
pub fn save_text_file(
    _message: &str,
    _suggested_name: &str,
    _text: String,
    done: impl FnOnce(Result<bool, PanelError>) + 'static,
) {
    done(Ok(false));
}

/// Chooses a save path for PDF / page export (cancelled no-op in W1; W4 wires GPUI dialogs).
pub fn choose_save_path(
    _name: &str,
    _kind_ext: &str,
    _folder: Option<&Path>,
    _on: Option<&gpui::Window>,
    done: impl FnOnce(Result<Option<PathBuf>, PanelError>) + 'static,
) {
    done(Ok(None));
}
