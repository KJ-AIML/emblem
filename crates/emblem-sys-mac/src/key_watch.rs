//! The keys the recent-tab switcher (⌃Tab, P3e) needs while it runs: an `NSEvent` local monitor for
//! key-down and flags-changed, installed by `start` and removed by `stop` (the page may have the
//! keyboard, and `flagsChanged:` goes to its first responder, not to GPUI). No monitor at rest.
//!
//! The monitor also sees mouse-down (a click anywhere ends a switch, as in Search: `Other`). A
//! flags change is reported only when ⌃ is let go (`ControlUp`); ⇧ going down or up while ⌃ is
//! held is not a key. The callback answers whether it took the key: a taken key is swallowed (it
//! reaches neither the page nor GPUI), any other goes on unchanged.
//!
//! A key-down without ⌃ also ends a switch (`Other`, let through): ⌃ was let go where the monitor
//! could not see it (a menu's own tracking loop takes the events, the release among them). For the
//! same reason the beginning of a menu's tracking (`NSMenuDidBeginTrackingNotification`, a click
//! in the menu bar or a pop-up) is `Other` too: the panel never stays up over a switch that
//! cannot end. The observer of that notification lives exactly as long as the monitor.
//!
//! The callback must not call `start` or `stop` itself: it runs inside AppKit's dispatch of the
//! event, and the app defers what it does with the key (a task). If it does anyway, nothing is
//! freed under it: the handler of a monitor removed from inside its own call is kept until the
//! next `start` or `stop`.
//!
//! **The pairing** of install and remove is plain logic (`Slot` over `Monitors`): AppKit's
//! monitor in the app, a counter in the tests, so a `stop` that forgot to remove the monitor, or
//! a `start` that left the old one, fails a test off the main thread.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSMenuDidBeginTrackingNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter};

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
    /// Any other key, a key without ⌃, a mouse button going down, or a menu that began
    /// tracking.
    Other,
}

/// What an event is, as far as the switcher cares (a test builds these without AppKit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    KeyDown {
        code: u16,
        shift: bool,
        control: bool,
    },
    Flags {
        control: bool,
    },
    MouseDown,
    /// A menu began its own tracking loop (the menu bar, a pop-up).
    MenuTracking,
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
        // A key-down without ⌃ during a switch: its release was missed, the switch is over, and
        // the key goes on to the page.
        Seen::KeyDown { control: false, .. } => Some(WatchedKey::Other),
        Seen::KeyDown {
            code: TAB, shift, ..
        } => Some(WatchedKey::Tab { back: shift }),
        Seen::KeyDown { code: ESCAPE, .. } => Some(WatchedKey::Escape),
        Seen::KeyDown {
            code: UP | LEFT, ..
        } => Some(WatchedKey::Up),
        Seen::KeyDown {
            code: DOWN | RIGHT, ..
        } => Some(WatchedKey::Down),
        Seen::KeyDown { .. } | Seen::MouseDown | Seen::MenuTracking => Some(WatchedKey::Other),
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
            control: flags.contains(NSEventModifierFlags::Control),
        }
    } else if kind == NSEventType::FlagsChanged {
        Seen::Flags {
            control: flags.contains(NSEventModifierFlags::Control),
        }
    } else {
        Seen::MouseDown
    }
}

/// Installs and removes a monitor: AppKit's in the app, a counter in a test.
trait Monitors {
    /// What `add` gives back and `remove` takes.
    type Monitor;
    /// What the monitor calls (kept alive for as long as it may be called).
    type Handler;
    fn add(&mut self, handler: &Self::Handler) -> Option<Self::Monitor>;
    fn remove(&mut self, monitor: Self::Monitor);
}

/// The monitor that runs with its handler, and the handlers retired from inside their own call.
struct Slot<M: Monitors> {
    live: Option<(M::Monitor, M::Handler)>,
    retired: Vec<M::Handler>,
}

impl<M: Monitors> Slot<M> {
    const fn new() -> Slot<M> {
        Slot {
            live: None,
            retired: Vec::new(),
        }
    }

    /// One monitor at a time: the running one is removed, then `handler`'s added. `false` when
    /// none was added.
    fn start(&mut self, monitors: &mut M, handler: M::Handler, in_handler: bool) -> bool {
        self.stop(monitors, in_handler);
        let Some(monitor) = monitors.add(&handler) else {
            return false;
        };
        self.live = Some((monitor, handler));
        true
    }

    /// The running monitor is removed. From inside a handler's call its handler is kept (it is
    /// running); outside one, the handlers kept so far go.
    fn stop(&mut self, monitors: &mut M, in_handler: bool) {
        if !in_handler {
            self.retired.clear();
        }
        let Some((monitor, handler)) = self.live.take() else {
            return;
        };
        monitors.remove(monitor);
        if in_handler {
            self.retired.push(handler);
        }
    }

    fn is_live(&self) -> bool {
        self.live.is_some()
    }
}

/// The app's callback, shared by the key handler and the menu observer.
type OnEvent = Rc<RefCell<Box<dyn FnMut(WatchedKey) -> bool>>>;

/// AppKit's local monitor, and the observer of menus that begin tracking.
struct AppKit;

/// The blocks AppKit calls: the monitor's (it captures the callback) and the observer's (it
/// captures nothing: it finds the callback in `WATCH`, on the main thread only).
struct Handlers {
    key: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent>,
    menus: RcBlock<dyn Fn(NonNull<NSNotification>)>,
    on_event: OnEvent,
}

/// What `add` installed: the monitor and the observer's token.
struct Installed {
    monitor: Retained<AnyObject>,
    menus: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Monitors for AppKit {
    type Monitor = Installed;
    type Handler = Handlers;

    fn add(&mut self, handlers: &Handlers) -> Option<Installed> {
        let mask = NSEventMask::KeyDown
            | NSEventMask::FlagsChanged
            | NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown;
        // SAFETY: the handler returns the event it was given (a valid pointer) or nil, which the
        // method allows (nil swallows the event). AppKit runs local monitors on the main thread
        // only (`start` checks it is there), inside `sendEvent:`, so the non-`Send` captures never
        // leave this thread; the block is `'static`, its body guarded, and kept alive in `WATCH`
        // until the monitor is removed.
        let monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handlers.key) }?;
        // SAFETY: an AppKit constant, set when AppKit is loaded (this crate links it and uses its
        // classes); it is read, never written.
        let name = unsafe { NSMenuDidBeginTrackingNotification };
        // SAFETY: the block captures nothing, so it is `Send` and `Sync` (with no queue it runs on
        // whichever thread posts); its body is guarded and does work on the main thread only. No
        // object filter is of the wrong type (there is none). The token is kept in `WATCH` and
        // removed with the monitor.
        let menus = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                None,
                &handlers.menus,
            )
        };
        Some(Installed { monitor, menus })
    }

    fn remove(&mut self, installed: Installed) {
        // SAFETY: `monitor` is the object `addLocalMonitorForEventsMatchingMask:handler:` returned,
        // removed once (it was moved out of the slot).
        unsafe { NSEvent::removeMonitor(&installed.monitor) };
        let token: &AnyObject = (*installed.menus).as_ref();
        // SAFETY: `token` is the observer `addObserverForName:object:queue:usingBlock:` returned
        // (the type that method expects back), removed once with its monitor.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(token) };
    }
}

thread_local! {
    /// The watch that runs (at most one), and handlers removed from inside their own call (kept
    /// until the next `start` or `stop` outside one, so none is freed while it runs).
    static WATCH: RefCell<Slot<AppKit>> = const { RefCell::new(Slot::new()) };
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

/// Hands what was seen to the callback: whether it took the key. A call while the callback runs
/// (AppKit does not nest them, but nothing relies on that) lets the key through.
fn deliver(on_event: &OnEvent, seen: Seen) -> bool {
    classify(seen).is_some_and(|key| on_event.try_borrow_mut().is_ok_and(|mut on| on(key)))
}

/// A menu began tracking: the running watch's callback hears `Other` (main thread only; there is
/// no watch on any other thread, so the lookup finds nothing there). The observer's block runs it
/// under `trampoline::guard`.
fn menu_began() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let _inside = Inside::enter();
    let on_event = WATCH.with(|w| {
        w.try_borrow()
            .ok()
            .and_then(|w| w.live.as_ref().map(|(_, h)| h.on_event.clone()))
    });
    if let Some(on_event) = on_event {
        let _taken = deliver(&on_event, Seen::MenuTracking);
    }
}

/// Starts watching: `on_event` gets each key and answers whether it took it (`true`: the key goes
/// no further). A watch already running is stopped first (one at a time). `false` when no monitor
/// was installed (off the main thread, or AppKit gave none).
pub fn start(on_event: Box<dyn FnMut(WatchedKey) -> bool>) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let on_event: OnEvent = Rc::new(RefCell::new(on_event));
    let on_key = on_event.clone();
    let key = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        trampoline::guard(|| {
            // Marks the call (`stop` from inside it keeps the handler), unmarked on the way out,
            // a panic's too. A panic lets the event through: `guard` answers `false`.
            let _inside = Inside::enter();
            // SAFETY: AppKit passes a valid NSEvent that lives for the whole call.
            let seen = seen(unsafe { event.as_ref() });
            deliver(&on_key, seen)
        })
        // Taken: nil swallows the event. Else it goes on unchanged.
        .then(std::ptr::null_mut)
        .unwrap_or_else(|| event.as_ptr())
    });
    let menus = RcBlock::new(|_: NonNull<NSNotification>| trampoline::guard(menu_began));
    let handlers = Handlers {
        key,
        menus,
        on_event,
    };
    let in_handler = IN_HANDLER.with(Cell::get);
    WATCH.with(|w| {
        w.try_borrow_mut()
            .is_ok_and(|mut w| w.start(&mut AppKit, handlers, in_handler))
    })
}

/// Stops watching: the monitor goes. Nothing to do when none runs.
pub fn stop() {
    let in_handler = IN_HANDLER.with(Cell::get);
    WATCH.with(|w| {
        if let Ok(mut w) = w.try_borrow_mut() {
            w.stop(&mut AppKit, in_handler);
        }
    });
}

/// Is a monitor installed now (on this thread)? `false` at rest.
pub fn is_live() -> bool {
    WATCH.with(|w| w.try_borrow().is_ok_and(|w| w.is_live()))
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
        let down = |code, shift| {
            classify(Seen::KeyDown {
                code,
                shift,
                control: true,
            })
        };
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
        assert_eq!(classify(Seen::MenuTracking), Some(WatchedKey::Other));
    }

    #[test]
    fn a_key_without_control_means_the_release_was_missed() {
        // M1: ⌃ let go inside a menu's tracking loop; the next Tab, arrow or Esc has no ⌃. It
        // ends the switch and is not one of the switcher's keys (it reaches the page).
        for code in [TAB, ESCAPE, UP, LEFT, DOWN, RIGHT, 13] {
            for shift in [false, true] {
                assert_eq!(
                    classify(Seen::KeyDown {
                        code,
                        shift,
                        control: false
                    }),
                    Some(WatchedKey::Other),
                    "{code} {shift}"
                );
            }
        }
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

    /// A fake AppKit: which monitors are installed now, and how many were ever.
    #[derive(Default)]
    struct Counter {
        live: Vec<usize>,
        added: usize,
        refuse: bool,
    }

    impl Monitors for Counter {
        type Monitor = usize;
        type Handler = Rc<()>;

        fn add(&mut self, _handler: &Rc<()>) -> Option<usize> {
            if self.refuse {
                return None;
            }
            self.added += 1;
            self.live.push(self.added);
            Some(self.added)
        }

        fn remove(&mut self, monitor: usize) {
            assert!(self.live.contains(&monitor), "{monitor} removed twice");
            self.live.retain(|m| *m != monitor);
        }
    }

    #[test]
    fn every_start_removes_the_running_monitor_and_stop_removes_it() {
        // L6: the pairing `start` and `stop` run on AppKit, here on a counter.
        let mut c = Counter::default();
        let mut slot: Slot<Counter> = Slot::new();
        assert!(slot.start(&mut c, Rc::new(()), false));
        assert_eq!(c.live, [1]);
        assert!(slot.start(&mut c, Rc::new(()), false));
        assert_eq!(c.live, [2], "one monitor at a time");
        assert!(slot.is_live());
        slot.stop(&mut c, false);
        assert!(c.live.is_empty(), "stop removes the monitor");
        assert!(!slot.is_live());
        // A second stop has nothing to remove.
        slot.stop(&mut c, false);
        assert_eq!(c.added, 2);
    }

    #[test]
    fn a_stop_inside_a_handlers_call_keeps_that_handler_until_the_next_stop() {
        let mut c = Counter::default();
        let mut slot: Slot<Counter> = Slot::new();
        let first = Rc::new(());
        let second = Rc::new(());
        assert!(slot.start(&mut c, first.clone(), false));
        // Inside `first`'s call: a start, then a stop. Neither handler is freed while it may run.
        assert!(slot.start(&mut c, second.clone(), true));
        slot.stop(&mut c, true);
        assert!(c.live.is_empty());
        assert_eq!(Rc::strong_count(&first), 2);
        assert_eq!(Rc::strong_count(&second), 2);
        // Outside any call: they go.
        slot.stop(&mut c, false);
        assert_eq!(Rc::strong_count(&first), 1);
        assert_eq!(Rc::strong_count(&second), 1);
    }

    #[test]
    fn no_monitor_given_is_no_watch() {
        let mut c = Counter {
            refuse: true,
            ..Counter::default()
        };
        let mut slot: Slot<Counter> = Slot::new();
        assert!(!slot.start(&mut c, Rc::new(()), false));
        assert!(!slot.is_live());
        assert!(c.live.is_empty());
    }
}
