//! Memory-pressure notifications on Windows (P7 W2, audit `c5`).
//!
//! Windows reports physical memory pressure as a binary low-memory kernel notification
//! (`CreateMemoryResourceNotification(LowMemoryResourceNotification)`), rather than macOS's
//! three-level `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`:
//! - Idle at normal memory: a single background thread blocks on
//!   `WaitForMultipleObjects(&[stop_event, low_mem_handle], false, INFINITE)` with zero wakeups
//!   and 0% CPU.
//! - When low memory signals: emits `Pressure::Warning`, then polls
//!   `QueryMemoryResourceNotification` every 2 s (waking immediately on `stop_event`) to detect
//!   recovery (`Pressure::Normal`) or sustained pressure for [`ESCALATE_AFTER`] (60 s), which
//!   escalates once to `Pressure::Critical`.
//! - Delivery: `on` is `!Send` (captures GPUI's `AsyncApp`), so notifications are marshaled back
//!   to the subscribing UI thread via a hidden `HWND_MESSAGE` window and `PostMessageW`, with its
//!   window procedure guarded by [`crate::trampoline::guard`] (R5).
//! - Dropping [`PressureSubscription`] sets `stop_event`, joins the watcher thread, closes the
//!   kernel handles, and destroys the message window cleanly.

#![allow(unsafe_code)]

use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use emblem_domain::Pressure;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WAIT_EVENT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    CreateMemoryResourceNotification, LowMemoryResourceNotification,
    QueryMemoryResourceNotification,
};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, HWND_MESSAGE,
    PostMessageW, RegisterClassW, SetWindowLongPtrW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_NCDESTROY, WNDCLASSW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::trampoline;

/// Sustained low-memory duration before `Warning` escalates to `Critical` (Plan `c5`).
pub const ESCALATE_AFTER: Duration = Duration::from_secs(60);

/// Poll interval while low memory is active (waiting on `stop_event`, so `Drop` wakes instantly).
const LOW_POLL_MS: u32 = 2_000;

/// Private message posted from the watcher thread to the hidden `HWND_MESSAGE` sink.
const WM_PRESSURE: u32 = WM_APP + 0x50;

/// Window class registered once for hidden memory-pressure sink windows.
const SINK_CLASS: PCWSTR = w!("EmblemPressureSink");

/// Pure state machine turning binary Windows low-memory samples into Emblem's three-level
/// [`Pressure`] transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Escalator {
    state: LevelState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LevelState {
    Normal,
    Warning { since: Instant },
    Critical,
}

impl Default for Escalator {
    fn default() -> Self {
        Self::new()
    }
}

impl Escalator {
    /// Starts at `Normal`.
    pub fn new() -> Self {
        Self {
            state: LevelState::Normal,
        }
    }

    /// True when the system is currently considered at normal memory pressure.
    pub fn is_normal(&self) -> bool {
        self.state == LevelState::Normal
    }

    /// Advances the state machine for a new `low` observation at `now`.
    /// Returns `Some(level)` only when the reported pressure level changes.
    pub fn step(&mut self, low: bool, now: Instant) -> Option<Pressure> {
        match (self.state, low) {
            (LevelState::Normal, true) => {
                self.state = LevelState::Warning { since: now };
                Some(Pressure::Warning)
            }
            (LevelState::Warning { since }, true) => {
                if now.saturating_duration_since(since) >= ESCALATE_AFTER {
                    self.state = LevelState::Critical;
                    Some(Pressure::Critical)
                } else {
                    None
                }
            }
            (LevelState::Warning { .. } | LevelState::Critical, false) => {
                self.state = LevelState::Normal;
                Some(Pressure::Normal)
            }
            (LevelState::Normal, false) | (LevelState::Critical, true) => None,
        }
    }
}

fn encode_pressure(level: Pressure) -> usize {
    match level {
        Pressure::Normal => 1,
        Pressure::Warning => 2,
        Pressure::Critical => 3,
    }
}

fn decode_pressure(raw: usize) -> Option<Pressure> {
    match raw {
        1 => Some(Pressure::Normal),
        2 => Some(Pressure::Warning),
        3 => Some(Pressure::Critical),
        _ => None,
    }
}

/// Thin-pointer callback box stored in the sink window's `GWLP_USERDATA`.
struct SinkCallback {
    on: Box<dyn Fn(Pressure)>,
}

/// Active subscription state; absent when OS handle or window creation failed.
struct ActiveSubscription {
    hwnd: HWND,
    stop_event: HANDLE,
    thread: Option<JoinHandle<()>>,
}

/// A live memory-pressure subscription. Dropping it stops the watcher thread and destroys its
/// hidden message sink; no event is delivered after `Drop` returns.
#[must_use = "dropping the subscription cancels it"]
pub struct PressureSubscription {
    active: Option<ActiveSubscription>,
}

impl PressureSubscription {
    /// Whether the Win32 low-memory notification and UI-thread sink were installed.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

impl Drop for PressureSubscription {
    fn drop(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        // 1. Wake the watcher thread so it stops posting and exits.
        // SAFETY: `stop_event` is an owned manual-reset Win32 event handle kept live until after join.
        let _set = unsafe { SetEvent(active.stop_event) };
        if let Some(thread) = active.thread.take() {
            let _joined = thread.join();
        }
        // 2. Now the watcher thread has exited; safe to close `stop_event` and destroy `hwnd`.
        // SAFETY: `stop_event` is owned exclusively here now that the watcher thread has joined.
        let _closed = unsafe { CloseHandle(active.stop_event) };
        // SAFETY: `hwnd` was created on this thread; `WM_NCDESTROY` frees `SinkCallback`.
        let _destroyed = unsafe { DestroyWindow(active.hwnd) };
    }
}

/// Subscribes to Windows low-memory notifications and delivers [`Pressure`] transitions on the
/// calling thread's Win32 message loop.
pub fn subscribe(on: impl Fn(Pressure) + 'static) -> PressureSubscription {
    let Some(hwnd) = create_sink_window(Box::new(on)) else {
        trampoline::report("pressure::subscribe: failed to create HWND_MESSAGE sink");
        return PressureSubscription { active: None };
    };

    // SAFETY: creates a kernel low-memory notification handle; closed by the watcher thread.
    let low_mem = match unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification) } {
        Ok(h) => h,
        Err(e) => {
            trampoline::report(&format!(
                "pressure::subscribe: CreateMemoryResourceNotification failed: {e}"
            ));
            // SAFETY: cleans up `hwnd` (and its `SinkCallback` via `WM_NCDESTROY`).
            let _destroyed = unsafe { DestroyWindow(hwnd) };
            return PressureSubscription { active: None };
        }
    };

    // SAFETY: creates a manual-reset unnamed event (`bManualReset = true, bInitialState = false`).
    let stop_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(h) => h,
        Err(e) => {
            trampoline::report(&format!("pressure::subscribe: CreateEventW failed: {e}"));
            // SAFETY: closes owned `low_mem` handle.
            let _closed = unsafe { CloseHandle(low_mem) };
            // SAFETY: destroys sink window and frees `SinkCallback`.
            let _destroyed = unsafe { DestroyWindow(hwnd) };
            return PressureSubscription { active: None };
        }
    };

    // Export raw handle addresses for the watcher thread (`PressureSubscription::drop` joins the
    // thread before closing `stop_event` or destroying `hwnd`; the thread owns and closes `low_mem`).
    let hwnd_raw = hwnd.0.expose_provenance();
    let stop_raw = stop_event.0.expose_provenance();
    let low_raw = low_mem.0.expose_provenance();

    let spawned = std::thread::Builder::new()
        .name("emblem-pressure".to_owned())
        .spawn(move || watcher_loop(hwnd_raw, stop_raw, low_raw));

    match spawned {
        Ok(thread) => PressureSubscription {
            active: Some(ActiveSubscription {
                hwnd,
                stop_event,
                thread: Some(thread),
            }),
        },
        Err(e) => {
            trampoline::report(&format!(
                "pressure::subscribe: failed to spawn watcher thread: {e}"
            ));
            // SAFETY: cleans up handles since the watcher thread did not start.
            let _c1 = unsafe { CloseHandle(low_mem) };
            // SAFETY: closes owned `stop_event`.
            let _c2 = unsafe { CloseHandle(stop_event) };
            // SAFETY: destroys sink window and frees `SinkCallback`.
            let _destroyed = unsafe { DestroyWindow(hwnd) };
            PressureSubscription { active: None }
        }
    }
}

fn watcher_loop(hwnd_raw: usize, stop_raw: usize, low_raw: usize) {
    let hwnd = HWND(std::ptr::with_exposed_provenance_mut(hwnd_raw));
    let stop = HANDLE(std::ptr::with_exposed_provenance_mut(stop_raw));
    let low_mem = HANDLE(std::ptr::with_exposed_provenance_mut(low_raw));
    let mut escalator = Escalator::new();

    // Check whether memory is already low on startup.
    let mut initial_low = BOOL(0);
    // SAFETY: `low_mem` is our live notification handle owned by this thread.
    if unsafe { QueryMemoryResourceNotification(low_mem, &mut initial_low) }.is_ok()
        && initial_low.as_bool()
        && let Some(level) = escalator.step(true, Instant::now())
    {
        post_pressure(hwnd, level);
    }

    loop {
        if escalator.is_normal() {
            let handles = [stop, low_mem];
            // SAFETY: `stop` stays open until `Drop` joins this thread; `low_mem` is owned here.
            let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            if wait == WAIT_OBJECT_0 {
                break;
            }
            if wait == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                if let Some(level) = escalator.step(true, Instant::now()) {
                    post_pressure(hwnd, level);
                }
            } else {
                // Unexpected wait result: pause on `stop` so we never busy-spin.
                // SAFETY: `stop` stays live until after this thread exits.
                if unsafe { WaitForSingleObject(stop, LOW_POLL_MS) } == WAIT_OBJECT_0 {
                    break;
                }
            }
        } else {
            // SAFETY: `stop` stays live until after this thread exits.
            let wait = unsafe { WaitForSingleObject(stop, LOW_POLL_MS) };
            if wait == WAIT_OBJECT_0 {
                break;
            }
            let mut is_low = BOOL(0);
            // SAFETY: `low_mem` is our live notification handle.
            let queried = unsafe { QueryMemoryResourceNotification(low_mem, &mut is_low) }.is_ok();
            let low_now = queried && is_low.as_bool();
            if let Some(level) = escalator.step(low_now, Instant::now()) {
                post_pressure(hwnd, level);
            }
        }
    }

    // SAFETY: this thread owns `low_mem` exclusively and closes it on exit.
    let _closed = unsafe { CloseHandle(low_mem) };
}

fn post_pressure(hwnd: HWND, level: Pressure) {
    // SAFETY: `PostMessageW` is thread-safe; `hwnd` stays live until `Drop` joins the watcher thread.
    let _posted = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_PRESSURE,
            WPARAM(encode_pressure(level)),
            LPARAM(0),
        )
    };
}

fn register_sink_class() -> Option<HINSTANCE> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    // SAFETY: `GetModuleHandleW(None)` returns the current executable's `HMODULE`.
    let hmodule = unsafe { GetModuleHandleW(None) }.ok()?;
    let hinstance = HINSTANCE(hmodule.0);
    let ok = *REGISTERED.get_or_init(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(pressure_wnd_proc),
            hInstance: hinstance,
            lpszClassName: SINK_CLASS,
            ..WNDCLASSW::default()
        };
        // SAFETY: registers a process-global window class with a `trampoline::guard`-protected proc.
        let atom = unsafe { RegisterClassW(&wc) };
        atom != 0
    });
    ok.then_some(hinstance)
}

fn create_sink_window(on: Box<dyn Fn(Pressure)>) -> Option<HWND> {
    let hinstance = register_sink_class()?;
    // SAFETY: creates a message-only window (`HWND_MESSAGE`) owned by the calling thread.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            SINK_CLASS,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance),
            None,
        )
    }
    .ok()?;
    let boxed = Box::new(SinkCallback { on });
    let ptr = Box::into_raw(boxed).expose_provenance().cast_signed();
    // SAFETY: stores the owned `SinkCallback` pointer in `GWLP_USERDATA`; freed in `WM_NCDESTROY`.
    let _prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr) };
    Some(hwnd)
}

// SAFETY: matches Win32 `WNDPROC` (`extern "system"`) ABI; body starts with `trampoline::guard`.
unsafe extern "system" fn pressure_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    trampoline::guard(|| match msg {
        WM_PRESSURE => {
            if let Some(level) = decode_pressure(wparam.0) {
                // SAFETY: reads `SinkCallback` pointer stored by `create_sink_window`.
                let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
                if raw != 0 {
                    let ptr =
                        std::ptr::with_exposed_provenance::<SinkCallback>(raw.cast_unsigned());
                    // SAFETY: `ptr` is valid until `WM_NCDESTROY` runs on this same UI thread.
                    let cb = unsafe { &*ptr };
                    (cb.on)(level);
                }
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // SAFETY: atomically clears `GWLP_USERDATA` on the UI thread and takes back ownership.
            let raw = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            if raw != 0 {
                let ptr =
                    std::ptr::with_exposed_provenance_mut::<SinkCallback>(raw.cast_unsigned());
                // SAFETY: `ptr` came from `Box::into_raw` in `create_sink_window` and is cleared
                // above so it can never be freed twice.
                drop(unsafe { Box::from_raw(ptr) });
            }
            // SAFETY: forwards `WM_NCDESTROY` to the default Win32 window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: forwards unhandled messages to the default Win32 window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    #[test]
    fn escalator_warns_escalates_after_sixty_seconds_and_recovers() {
        let mut esc = Escalator::new();
        let t0 = Instant::now();
        assert!(esc.is_normal());
        assert_eq!(esc.step(false, t0), None);
        assert_eq!(esc.step(true, t0), Some(Pressure::Warning));
        assert!(!esc.is_normal());
        // Still under 60 s -> stays Warning, no duplicate event.
        assert_eq!(esc.step(true, t0 + Duration::from_secs(59)), None);
        // At 60 s -> escalates to Critical once.
        assert_eq!(
            esc.step(true, t0 + ESCALATE_AFTER),
            Some(Pressure::Critical)
        );
        assert_eq!(esc.step(true, t0 + Duration::from_secs(120)), None);
        // Memory recovers -> Normal.
        assert_eq!(
            esc.step(false, t0 + Duration::from_secs(125)),
            Some(Pressure::Normal)
        );
        assert!(esc.is_normal());
        // Next low-memory spike starts fresh at Warning.
        assert_eq!(
            esc.step(true, t0 + Duration::from_secs(130)),
            Some(Pressure::Warning)
        );
    }

    #[test]
    fn pressure_encoding_round_trips_and_rejects_unknown_values() {
        for level in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            assert_eq!(decode_pressure(encode_pressure(level)), Some(level));
        }
        assert_eq!(decode_pressure(0), None);
        assert_eq!(decode_pressure(99), None);
    }

    #[test]
    fn subscribe_delivers_posted_events_on_the_subscribing_thread_and_drops_cleanly() {
        let seen: Rc<RefCell<Vec<Pressure>>> = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = Rc::clone(&seen);
        let sub = subscribe(move |level| {
            seen_cb.borrow_mut().push(level);
        });
        assert!(sub.is_active());

        // Simulate the watcher posting Warning, Critical, Normal to the subscription's HWND.
        if let Some(active) = sub.active.as_ref() {
            post_pressure(active.hwnd, Pressure::Warning);
            post_pressure(active.hwnd, Pressure::Critical);
            post_pressure(active.hwnd, Pressure::Normal);

            // Pump queued messages on this subscribing thread.
            let mut msg = MSG::default();
            // SAFETY: pumps messages for our test thread's `HWND_MESSAGE` window.
            while unsafe { PeekMessageW(&mut msg, Some(active.hwnd), 0, 0, PM_REMOVE) }.as_bool() {
                // SAFETY: standard Win32 message dispatch for `msg`.
                let _t = unsafe { TranslateMessage(&msg) };
                // SAFETY: dispatches `msg` to `pressure_wnd_proc`.
                let _d = unsafe { DispatchMessageW(&msg) };
            }
        }

        assert_eq!(
            seen.borrow().as_slice(),
            &[Pressure::Warning, Pressure::Critical, Pressure::Normal]
        );
        // Dropping wakes the watcher thread, joins it, and destroys the sink window cleanly.
        drop(sub);
    }
}
