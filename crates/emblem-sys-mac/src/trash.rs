//! Moving the imported CSV file to the Trash (P4 decision 20): `NSWorkspace recycleURLs:`, never a
//! delete. `done` runs on the main thread with whether it went, through `trampoline::guard` (R5).
//!
//! P4 Task 0: nothing moves; `done` gets `false` at once (Stream A).

use std::path::Path;

/// Moves `path` to the Trash. Task 0: `false`, at once.
pub fn recycle(_path: &Path, done: impl FnOnce(bool) + 'static) {
    done(false);
}
