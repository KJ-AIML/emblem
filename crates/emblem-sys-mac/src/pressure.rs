//! Memory-pressure events from the OS, mapped to the domain's `Pressure`.
//!
//! A libdispatch memory-pressure source (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`) on the main queue,
//! through `dispatch2`. The OS reports a level change; `DISPATCH_MEMORYPRESSURE_WARN` is
//! `Pressure::Warning`, `..._CRITICAL` is `Pressure::Critical`, `..._NORMAL` is `Pressure::Normal`.
//! Dropping the [`PressureSubscription`] cancels the source.
//!
//! Testing: the mapping is unit-tested; a real event needs `memory_pressure -S -l warn`, which
//! needs root (`kern.memorypressure_manual_trigger`), so no automated test fires one.

#![allow(unsafe_code)]

use block2::RcBlock;
use dispatch2::{
    _dispatch_source_type_memorypressure, DispatchObject, DispatchQueue, DispatchRetained,
    DispatchSource, dispatch_source_memorypressure_flags_t as Flags,
};
use emblem_domain::Pressure;
use objc2::MainThreadMarker;

use crate::trampoline;

const NORMAL: usize = 0x1;
const WARN: usize = 0x2;
const CRITICAL: usize = 0x4;

// The constants above are what `from_flags` reads; keep them equal to dispatch2's.
const _: () = assert!(Flags::DISPATCH_MEMORYPRESSURE_NORMAL.0 == 0x1);
const _: () = assert!(Flags::DISPATCH_MEMORYPRESSURE_WARN.0 == 0x2);
const _: () = assert!(Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0 == 0x4);

/// A live memory-pressure source. Dropping it cancels the source; no event is delivered after.
#[must_use = "dropping the subscription cancels it"]
pub struct PressureSubscription {
    /// `None` when `subscribe` was called off the main thread (it then delivers nothing).
    source: Option<DispatchRetained<DispatchSource>>,
}

impl PressureSubscription {
    /// Whether a source is installed (false only for a call off the main thread).
    pub fn is_active(&self) -> bool {
        self.source.is_some()
    }
}

impl Drop for PressureSubscription {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            // Cancelling releases the handler block, and with it the block's own reference to
            // the source; the source is freed once both are gone.
            source.cancel();
        }
    }
}

/// The level a source's data reports, most severe bit first; `None` for no known bit.
pub fn from_flags(data: usize) -> Option<Pressure> {
    if data & CRITICAL != 0 {
        Some(Pressure::Critical)
    } else if data & WARN != 0 {
        Some(Pressure::Warning)
    } else if data & NORMAL != 0 {
        Some(Pressure::Normal)
    } else {
        None
    }
}

/// Calls `on` on the main thread each time the system's memory pressure changes.
///
/// Call it on the main thread (the app does, from GPUI). Off the main thread it installs nothing
/// and reports that once through the trampoline sink, because `on` need not be `Send` and the
/// events arrive on the main queue.
pub fn subscribe(on: impl Fn(Pressure) + 'static) -> PressureSubscription {
    if MainThreadMarker::new().is_none() {
        trampoline::report("pressure::subscribe called off the main thread; no events will arrive");
        return PressureSubscription { source: None };
    }
    let kind = std::ptr::addr_of!(_dispatch_source_type_memorypressure).cast_mut();
    // SAFETY: `kind` is libdispatch's memory-pressure source type; for that type the handle must
    // be 0 and the mask a set of DISPATCH_MEMORYPRESSURE_* flags, which it is. The main queue is
    // valid forever.
    let source = unsafe {
        DispatchSource::new(
            kind,
            0,
            NORMAL | WARN | CRITICAL,
            Some(DispatchQueue::main()),
        )
    };
    let reader = source.clone();
    let handler = RcBlock::new(move || {
        trampoline::guard(|| {
            if let Some(level) = from_flags(reader.data()) {
                on(level);
            }
        })
    });
    // SAFETY: libdispatch copies the block and runs it only on the source's target queue, the
    // main queue; we are on the main thread (checked above), so `on`, which need not be `Send`,
    // never runs on another thread. The block is `'static` and its body is guarded.
    unsafe { source.set_event_handler_with_block(RcBlock::as_ptr(&handler)) };
    source.activate();
    PressureSubscription {
        source: Some(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_map_to_pressure_most_severe_first() {
        assert_eq!(from_flags(0x1), Some(Pressure::Normal));
        assert_eq!(from_flags(0x2), Some(Pressure::Warning));
        assert_eq!(from_flags(0x4), Some(Pressure::Critical));
        assert_eq!(from_flags(0x2 | 0x4), Some(Pressure::Critical));
        assert_eq!(from_flags(0x1 | 0x2), Some(Pressure::Warning));
        assert_eq!(from_flags(0), None);
        assert_eq!(from_flags(0x80), None);
    }

    #[test]
    fn subscribe_off_the_main_thread_installs_nothing() {
        // libtest runs tests on worker threads, never the main one.
        let subscription = subscribe(|_| {});
        assert!(!subscription.is_active());
    }
}
