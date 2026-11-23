//! The keys the recent-tab switcher (⌃Tab, P3e) needs while it runs: an `NSEvent` local monitor for
//! key-down and flags-changed, installed by `start` and removed by `stop` (the page may have the
//! keyboard, and `flagsChanged:` goes to its first responder, not to GPUI). No monitor at rest.
//!
//! The monitor also sees mouse-down (a click anywhere ends a switch, as in Search: `Other`). A
//! flags change is reported only when ⌃ is let go (`ControlUp`); ⇧ going down or up while ⌃ is
//! held is not a key. The callback answers whether it took the key: a taken key is swallowed (it
//! reaches neither the page nor GPUI), any other goes on unchanged.
//!
//! The callback must not call `start` or `stop` itself: it runs inside AppKit's dispatch of the
//! event, and the app defers what it does with the key (a task). If it does anyway, nothing is
//! freed under it: the handler of a monitor removed from inside its own call is kept until the
//! next `start` or `stop`.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType};

use crate::trampoline;

/// A key the switcher reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchedKey {
    /// Tab (`back`: with ⇧).
    Tab {
        back: bool,
    },
    /// ↑ or ←: a step back.
    Up,
    /// ↓ or →: a step on.
    Down,
    Escape,
    /// ⌃ was let go: the switch commits.
    ControlUp,
    /// Any other key, or a mouse button going down.
    Other,
}

/// What an event is, as far as the switcher cares (a test builds these without AppKit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    KeyDown { code: u16, shift: bool },
    Flags { control: bool },
    MouseDown,
}

/// The virtual key codes of the keys `classify` names (Carbon's `kVK_*`, the same on every
/// keyboard layout and input source).
const TAB: u16 = 48;
const ESCAPE: u16 = 53;
const LEFT: u16 = 123;
const RIGHT: u16 = 124;
const DOWN: u16 = 125;
const UP: u16 = 126;

/// The key an event is, or `None` when it is no key for the switcher (a modifier change with ⌃
/// still held).
fn classify(seen: Seen) -> Option<WatchedKey> {
    match seen {
        Seen::KeyDown { code: TAB, shift } => Some(WatchedKey::Tab { back: shift }),
        Seen::KeyDown { code: ESCAPE, .. } => Some(WatchedKey::Escape),
        Seen::KeyDown {
            code: UP | LEFT, ..
        } => Some(WatchedKey::Up),
        Seen::KeyDown {
            code: DOWN | RIGHT, ..
        } => Some(WatchedKey::Down),
        Seen::KeyDown { .. } | Seen::MouseDown => Some(WatchedKey::Other),
        Seen::Flags { control: false } => Some(WatchedKey::ControlUp),
        Seen::Flags { control: true } => None,
    }
}

/// What AppKit's event is.
fn seen(event: &NSEvent) -> Seen {
    let flags = event.modifierFlags();
    let kind = event.r#type();
    if kind == NSEventType::KeyDown {
        Seen::KeyDown {
            code: event.keyCode(),
            shift: flags.contains(NSEventModifierFlags::Shift),
        }
    } else if kind == NSEventType::FlagsChanged {
        Seen::Flags {
            control: flags.contains(NSEventModifierFlags::Control),
        }
    } else {
        Seen::MouseDown
    }
}

type Handler = RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent>;

/// The monitor that runs and its handler.
struct Watch {
    monitor: Retained<AnyObject>,
    handler: Handler,
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    /// A handler whose monitor was removed from inside its own call: kept until the next
    /// `start` or `stop` (outside a call), so it is not freed while it runs.
    static RETIRED: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// Inside a handler's call.
    static IN_HANDLER: Cell<bool> = const { Cell::new(false) };
}

/// `IN_HANDLER` set for as long as this lives.
struct Inside;

impl Inside {
    fn enter() -> Inside {
        IN_HANDLER.with(|h| h.set(true));
        Inside
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        IN_HANDLER.with(|h| h.set(false));
    }
}

/// Starts watching: `on_event` gets each key and answers whether it took it (`true`: the key goes
/// no further). A watch already running is stopped first (one at a time). `false` when no monitor
/// was installed (off the main thread, or AppKit gave none).
pub fn start(on_event: Box<dyn FnMut(WatchedKey) -> bool>) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    stop();
    let on_event = RefCell::new(on_event);
    let handler: Handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        trampoline::guard(|| {
            // Marks the call (`stop` from inside it keeps the handler), unmarked on the way out,
            // a panic's too. A panic lets the event through: `guard` answers `false`.
            let _inside = Inside::enter();
            // SAFETY: AppKit passes a valid NSEvent that lives for the whole call.
            let seen = seen(unsafe { event.as_ref() });
            // A call while the callback runs (it cannot: AppKit does not nest a monitor's
            // calls, but nothing here relies on that) lets the key through.
            classify(seen).is_some_and(|key| on_event.try_borrow_mut().is_ok_and(|mut on| on(key)))
        })
        // Taken: nil swallows the event. Else it goes on unchanged.
        .then(std::ptr::null_mut)
        .unwrap_or_else(|| event.as_ptr())
    });
    let mask = NSEventMask::KeyDown
        | NSEventMask::FlagsChanged
        | NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown;
    // SAFETY: the handler returns the event it was given (a valid pointer) or nil, which the method
    // allows (nil swallows the event). AppKit runs local monitors on the main thread only (checked
    // above), inside `sendEvent:`, so the non-`Send` captures never leave this thread; the block is
    // `'static`, its body guarded, and kept alive here until the monitor is removed.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
    let Some(monitor) = monitor else {
        return false;
    };
    WATCH.with(|w| {
        if let Ok(mut w) = w.try_borrow_mut() {
            *w = Some(Watch { monitor, handler });
        }
    });
    is_live()
}

/// Stops watching: the monitor goes. Nothing to do when none runs.
pub fn stop() {
    let in_handler = IN_HANDLER.with(Cell::get);
    if !in_handler {
        RETIRED.with(|r| r.try_borrow_mut().map(|mut r| r.take()).ok());
    }
    let Some(watch) = WATCH.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.take())) else {
        return;
    };
    // SAFETY: `monitor` is the object `addLocalMonitorForEventsMatchingMask:handler:` returned,
    // removed once (it was taken out of the slot).
    unsafe { NSEvent::removeMonitor(&watch.monitor) };
    if in_handler {
        RETIRED.with(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                *r = Some(watch.handler);
            }
        });
    }
}

/// Is a monitor installed now (on this thread)? `false` at rest.
pub fn is_live() -> bool {
    WATCH.with(|w| w.try_borrow().is_ok_and(|w| w.is_some()))
}

/// Is ⌃ held down now (the keyboard's state, not an event's)? A switch started after ⌃ was let go
/// (a quick tap whose release came first) commits at once.
pub fn control_down() -> bool {
    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_arrows_and_escape_are_the_switchers_keys() {
        let down = |code, shift| classify(Seen::KeyDown { code, shift });
        assert_eq!(down(TAB, false), Some(WatchedKey::Tab { back: false }));
        assert_eq!(down(TAB, true), Some(WatchedKey::Tab { back: true }));
        assert_eq!(down(ESCAPE, false), Some(WatchedKey::Escape));
        assert_eq!(down(UP, false), Some(WatchedKey::Up));
        assert_eq!(down(LEFT, false), Some(WatchedKey::Up));
        assert_eq!(down(DOWN, false), Some(WatchedKey::Down));
        assert_eq!(down(RIGHT, true), Some(WatchedKey::Down));
        // `w`, Return, Space: another key.
        for code in [13, 36, 49] {
            assert_eq!(down(code, false), Some(WatchedKey::Other), "{code}");
        }
        assert_eq!(classify(Seen::MouseDown), Some(WatchedKey::Other));
    }

    #[test]
    fn only_letting_go_of_control_is_a_flags_key() {
        assert_eq!(
            classify(Seen::Flags { control: false }),
            Some(WatchedKey::ControlUp)
        );
        // ⇧ pressed for ⌃⇧Tab while ⌃ is held: nothing.
        assert_eq!(classify(Seen::Flags { control: true }), None);
    }

    #[test]
    fn no_monitor_off_the_main_thread_and_none_at_rest() {
        // libtest runs this on a worker thread.
        assert!(!is_live());
        assert!(!start(Box::new(|_| true)));
        assert!(!is_live());
        stop();
        assert!(!is_live());
    }
}
