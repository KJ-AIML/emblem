//! Moving the imported CSV file to the Trash (P4 decision 20): `NSWorkspace recycleURLs:`, never a
//! delete, so the person can still take it back. `done` runs on the main thread with whether it
//! went; the completion block goes through `trampoline::guard` (R5) and hops to the main thread.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString, NSURL};

use crate::trampoline;

/// Who waits for each move, by number.
type Waiting = BTreeMap<u64, Box<dyn FnOnce(bool)>>;

thread_local! {
    /// Who waits for each move: main thread only.
    static WAITING: RefCell<Waiting> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Moves `path` to the Trash. Off the main thread, or for a path that is not a file there, `done`
/// gets `false` at once.
pub fn recycle(path: &Path, done: impl FnOnce(bool) + 'static) {
    if MainThreadMarker::new().is_none() || !path.is_file() {
        done(false);
        return;
    }
    let Some(text) = path.to_str() else {
        done(false);
        return;
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    let urls = NSArray::from_retained_slice(&[url]);
    let id = NEXT.with(|n| {
        let id = n.get();
        n.set(id.wrapping_add(1));
        id
    });
    WAITING.with(|w| w.borrow_mut().insert(id, Box::new(done)));
    let handler = RcBlock::new(
        move |_moved: NonNull<NSDictionary<NSURL, NSURL>>, error: *mut NSError| {
            trampoline::guard(|| {
                let went = error.is_null();
                dispatch2::DispatchQueue::main().exec_async(move || {
                    trampoline::guard(|| finished(id, went));
                });
            });
        },
    );
    NSWorkspace::sharedWorkspace().recycleURLs_completionHandler(&urls, Some(&handler));
}

fn finished(id: u64, went: bool) {
    let done = WAITING.with(|w| w.borrow_mut().remove(&id));
    if let Some(done) = done {
        done(went);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn nothing_that_is_not_a_file_is_moved() {
        // Off the main thread (libtest's workers) and for a missing path: `false` at once.
        let said = Rc::new(Cell::new(None));
        let into = Rc::clone(&said);
        recycle(Path::new("/nonexistent/emblem-p4.csv"), move |went| {
            into.set(Some(went));
        });
        assert_eq!(said.get(), Some(false));
    }
}
