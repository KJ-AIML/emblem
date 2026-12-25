//! Tells when the person presses a mouse button or turns the wheel outside a window of ours: what
//! closes an open menu (#154).
//!
//! Losing the keyboard says most of it, but not all: a wheel turned over a page scrolls it without a
//! focus change, and the page is another process's window. So while a menu is open, and only then, a
//! low-level mouse hook watches. It never takes an event: the click or the wheel does what it would
//! have done.
//!
//! **R5:** the hook runs inside `trampoline::guard`. The callback is called with nothing borrowed, so
//! it may drop the watch.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetWindowRect, HHOOK, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_MOUSE_LL, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN,
    WM_NCRBUTTONDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};

use crate::trampoline;

/// What happened outside the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outside {
    /// The wheel turned.
    Wheel,
    /// A button went down in the window's owner: what is there is about to get the press.
    PressInOwner,
    /// A button went down anywhere else.
    PressElsewhere,
}

type Told = Rc<dyn Fn(Outside)>;

struct Watching {
    hook: HHOOK,
    window: HWND,
    owner: HWND,
    told: Told,
}

thread_local! {
    static WATCHING: RefCell<Option<Watching>> = const { RefCell::new(None) };
}

/// A running watch. Dropping it takes the hook away.
#[derive(Debug)]
pub struct OutsideWatch(());

impl Drop for OutsideWatch {
    fn drop(&mut self) {
        let ended = WATCHING.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.take()));
        if let Some(ended) = ended {
            // SAFETY: the hook came from `SetWindowsHookExW` in `watch` and is removed once.
            let _ok = unsafe { UnhookWindowsHookEx(ended.hook) };
        }
    }
}

/// Calls `told` for every press and wheel turn outside `window` (a popup of `owner`), on this thread,
/// until the answer is dropped. `None` when one is running already or Windows gives no hook.
pub(crate) fn watch(
    window: HWND,
    owner: HWND,
    told: impl Fn(Outside) + 'static,
) -> Option<OutsideWatch> {
    WATCHING.with(|w| {
        let mut w = w.try_borrow_mut().ok()?;
        if w.is_some() {
            return None;
        }
        // SAFETY: a hook of this thread whose callback is guarded; `OutsideWatch` removes it.
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) }.ok()?;
        *w = Some(Watching {
            hook,
            window,
            owner,
            told: Rc::new(told),
        });
        Some(OutsideWatch(()))
    })
}

/// What message `msg` means when it happens outside the window, in its owner or not. `None`: nothing.
fn meaning(msg: u32, in_owner: bool) -> Option<Outside> {
    match msg {
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Some(Outside::Wheel),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_NCLBUTTONDOWN
        | WM_NCRBUTTONDOWN => Some(if in_owner {
            Outside::PressInOwner
        } else {
            Outside::PressElsewhere
        }),
        _ => None,
    }
}

fn within(at: POINT, r: RECT) -> bool {
    at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom
}

fn seen(msg: u32, at: POINT) {
    if meaning(msg, false).is_none() {
        return;
    }
    let told = WATCHING.with(|w| {
        let w = w.try_borrow().ok()?;
        let w = w.as_ref()?;
        let holds = |window: HWND| {
            let mut rect = RECT::default();
            // SAFETY: `GetWindowRect` accepts any `HWND`; `rect` lives for the call.
            let known = unsafe { GetWindowRect(window, &raw mut rect) }.is_ok();
            known && within(at, rect)
        };
        if holds(w.window) {
            return None;
        }
        Some((Rc::clone(&w.told), meaning(msg, holds(w.owner))?))
    });
    if let Some((told, what)) = told {
        told(what);
    }
}

// SAFETY: matches Win32 `HOOKPROC` (`extern "system"`) ABI for `WH_MOUSE_LL`; body starts with `trampoline::guard`.
unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    trampoline::guard(|| {
        if code >= 0 {
            let info =
                std::ptr::with_exposed_provenance::<MSLLHOOKSTRUCT>(lparam.0.cast_unsigned());
            if !info.is_null() {
                // SAFETY: for `WH_MOUSE_LL` with `code >= 0`, `lparam` points to a valid
                // `MSLLHOOKSTRUCT` for the length of the callback.
                let at = unsafe { (*info).pt };
                seen(u32::try_from(wparam.0).unwrap_or(0), at);
            }
        }
        // SAFETY: every event goes on to the window it was for.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_MOUSEMOVE};

    #[test]
    fn a_press_or_a_wheel_ends_a_menu_and_a_move_does_not() {
        for msg in [WM_LBUTTONDOWN, WM_RBUTTONDOWN] {
            assert_eq!(meaning(msg, true), Some(Outside::PressInOwner));
            assert_eq!(meaning(msg, false), Some(Outside::PressElsewhere));
        }
        assert_eq!(meaning(WM_MOUSEWHEEL, true), Some(Outside::Wheel));
        for msg in [WM_MOUSEMOVE, WM_LBUTTONUP] {
            assert_eq!(meaning(msg, true), None);
        }
    }

    #[test]
    fn the_right_and_bottom_edges_are_outside() {
        let r = RECT {
            left: 10,
            top: 20,
            right: 30,
            bottom: 40,
        };
        assert!(within(POINT { x: 10, y: 20 }, r));
        assert!(within(POINT { x: 29, y: 39 }, r));
        assert!(!within(POINT { x: 30, y: 39 }, r));
        assert!(!within(POINT { x: 29, y: 40 }, r));
    }

    /// One watch at a time; the callback may drop it; nobody is told afterwards.
    #[test]
    fn a_watch_may_end_from_its_own_callback() {
        let held: Rc<RefCell<Option<OutsideWatch>>> = Rc::default();
        let times = Rc::new(Cell::new(0));
        let (held_in, times_in) = (Rc::clone(&held), Rc::clone(&times));
        // No window: every point is outside.
        let first = watch(HWND::default(), HWND::default(), move |_| {
            times_in.set(times_in.get() + 1);
            held_in.borrow_mut().take();
        });
        assert!(first.is_some());
        *held.borrow_mut() = first;
        assert!(watch(HWND::default(), HWND::default(), |_| {}).is_none());
        seen(WM_MOUSEMOVE, POINT::default());
        assert_eq!(times.get(), 0);
        seen(WM_MOUSEWHEEL, POINT::default());
        seen(WM_MOUSEWHEEL, POINT::default());
        assert_eq!(times.get(), 1);
        assert!(held.borrow().is_none());
    }
}
