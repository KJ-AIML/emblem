//! One-off calls on the UI thread after a delay, with no window of their own.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::wv;

type Job = Box<dyn FnOnce()>;

thread_local! {
    /// The calls still to come, by the timer that brings them.
    static JOBS: RefCell<BTreeMap<usize, Job>> = const { RefCell::new(BTreeMap::new()) };
}

/// Runs `job` on this thread in about `ms` milliseconds. Never, when Windows gives no timer.
pub(crate) fn run_in(ms: u32, job: impl FnOnce() + 'static) {
    // SAFETY: a thread timer with no window; `fire` lives as long as the program.
    let id = unsafe { SetTimer(None, 0, ms, Some(fire)) };
    if id == 0 {
        wv::report("no timer for a delayed call");
        return;
    }
    JOBS.with(|j| {
        if let Ok(mut jobs) = j.try_borrow_mut() {
            jobs.insert(id, Box::new(job));
        }
    });
}

// SAFETY: matches Win32 `TIMERPROC` (`extern "system"`) ABI; the body runs under `wv::guard`.
unsafe extern "system" fn fire(_hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    wv::guard(|| {
        // SAFETY: stops the thread timer that called us: each job runs once.
        let _ok = unsafe { KillTimer(None, id) };
        let job = JOBS.with(|j| {
            j.try_borrow_mut()
                .ok()
                .and_then(|mut jobs| jobs.remove(&id))
        });
        if let Some(job) = job {
            job();
        }
    });
}
