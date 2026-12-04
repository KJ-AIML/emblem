//! Key watcher for the recent-tab switcher (`Ctrl+Tab`, parity `G-06`; mirrors
//! `emblem-sys-mac::key_watch`).
//!
//! While a recent-tab switch is running (`start` .. `stop`), installs thread-local low-level
//! keyboard and mouse hooks (`WH_KEYBOARD_LL` and `WH_MOUSE_LL`) on GPUI's UI thread so `Tab`,
//! `Shift+Tab`, arrows, `Esc`, `Ctrl` release, and clicks are observed even when a child WebView2
//! `HWND` (`msedgewebview2.exe`) holds keyboard focus. At rest, zero hooks exist.
//!
//! - **R5 (never crash):** both hook callbacks run inside `trampoline::guard` and never unwind
//!   across the Win32 C ABI.
//! - **Re-entrancy:** if the callback calls `stop()`, the active closure is retired into a
//!   holding slot and dropped only after the callback returns (never freed underneath itself).
//! - **Testability:** event classification (`classify`) and install/remove pairing (`Slot` over
//!   `HookApi`) are pure logic unit-tested without touching live Win32 hooks.

#![allow(unsafe_code)]

use std::cell::RefCell;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LCONTROL, VK_LEFT, VK_LSHIFT, VK_RCONTROL,
    VK_RIGHT, VK_RSHIFT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HHOOK, KBDLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::trampoline;

/// A key the switcher reacts to (mirrors `emblem-sys-mac::key_watch::WatchedKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchedKey {
    /// Tab (`back`: with Shift).
    Tab {
        back: bool,
    },
    /// Up or Left: a step back.
    Up,
    /// Down or Right: a step on.
    Down,
    Escape,
    /// Ctrl was let go: the switch commits.
    ControlUp,
    /// Any other key, a key without Ctrl, or a mouse button going down.
    Other,
}

/// What a Win32 hook saw, factored out so `classify` is pure and unit-tested without hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    KeyDown { vk: u16, shift: bool, control: bool },
    KeyUp { vk: u16 },
    MouseDown,
}

fn is_control_vk(vk: u16) -> bool {
    vk == VK_CONTROL.0 || vk == VK_LCONTROL.0 || vk == VK_RCONTROL.0
}

fn is_shift_vk(vk: u16) -> bool {
    vk == VK_SHIFT.0 || vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0
}

/// Classifies a hook event into a switcher `WatchedKey`, or `None` when the event is irrelevant
/// (for example Shift going down/up while Ctrl is held, or non-Ctrl key-up).
fn classify(seen: Seen) -> Option<WatchedKey> {
    match seen {
        Seen::KeyUp { vk } => is_control_vk(vk).then_some(WatchedKey::ControlUp),
        Seen::KeyDown { vk, .. } if is_control_vk(vk) || is_shift_vk(vk) => None,
        Seen::KeyDown { control: false, .. } => Some(WatchedKey::Other),
        Seen::KeyDown { vk, shift, .. } if vk == VK_TAB.0 => Some(WatchedKey::Tab { back: shift }),
        Seen::KeyDown { vk, .. } if vk == VK_ESCAPE.0 => Some(WatchedKey::Escape),
        Seen::KeyDown { vk, .. } if vk == VK_UP.0 || vk == VK_LEFT.0 => Some(WatchedKey::Up),
        Seen::KeyDown { vk, .. } if vk == VK_DOWN.0 || vk == VK_RIGHT.0 => Some(WatchedKey::Down),
        Seen::KeyDown { .. } | Seen::MouseDown => Some(WatchedKey::Other),
    }
}

/// Hook install/remove backend so `Slot` pairing can be unit-tested deterministically.
trait HookApi {
    type Handle;
    fn install(&mut self) -> Option<Self::Handle>;
    fn remove(&mut self, handle: Self::Handle);
}

type Handler = Box<dyn FnMut(WatchedKey) -> bool>;

struct Slot<A: HookApi> {
    api: A,
    handle: Option<A::Handle>,
    handler: Option<Handler>,
    /// Handler retired while `dispatch` is on the call stack (dropped on return or next op).
    retired: Vec<Handler>,
    in_callback: bool,
}

impl<A: HookApi> Slot<A> {
    const fn new(api: A) -> Self {
        Self {
            api,
            handle: None,
            handler: None,
            retired: Vec::new(),
            in_callback: false,
        }
    }

    fn is_live(&self) -> bool {
        self.handle.is_some()
    }

    fn start(&mut self, on_event: Handler) -> bool {
        self.stop();
        if !self.in_callback {
            self.retired.clear();
        }
        let Some(handle) = self.api.install() else {
            return false;
        };
        self.handle = Some(handle);
        self.handler = Some(on_event);
        true
    }

    fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.api.remove(handle);
        }
        if let Some(old) = self.handler.take()
            && self.in_callback
        {
            self.retired.push(old);
        }
        if !self.in_callback {
            self.retired.clear();
        }
    }

    /// Invokes the active handler safely even if the handler calls `stop()` re-entrantly.
    fn dispatch(&mut self, key: WatchedKey) -> bool {
        let Some(mut handler) = self.handler.take() else {
            return false;
        };
        self.in_callback = true;
        let taken = handler(key);
        self.in_callback = false;
        // Restore handler only if hooks are still installed and no replacement was installed.
        if self.handle.is_some() && self.handler.is_none() {
            self.handler = Some(handler);
        }
        self.retired.clear();
        taken
    }
}

struct WinHookHandles {
    kb: HHOOK,
    mouse: HHOOK,
}

struct WinHookApi;

impl HookApi for WinHookApi {
    type Handle = WinHookHandles;

    fn install(&mut self) -> Option<WinHookHandles> {
        // SAFETY: installs thread-owned low-level keyboard and mouse hooks whose callbacks are
        // guarded by `trampoline::guard` and uninstalled on `stop()`.
        let kb = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), None, 0) }.ok()?;
        // SAFETY: pairs the mouse hook with the keyboard hook; if mouse installation fails, the
        // keyboard hook is immediately unhooked so no hook leaks.
        let Ok(mouse) = (unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) })
        else {
            // SAFETY: `kb` was just installed by `SetWindowsHookExW` above.
            let _unhooked = unsafe { UnhookWindowsHookEx(kb) };
            return None;
        };
        Some(WinHookHandles { kb, mouse })
    }

    fn remove(&mut self, handle: WinHookHandles) {
        // SAFETY: both handles came from `SetWindowsHookExW` in `install` and are removed once.
        let _kb = unsafe { UnhookWindowsHookEx(handle.kb) };
        // SAFETY: `handle.mouse` came from `SetWindowsHookExW` in `install` and is removed once.
        let _mouse = unsafe { UnhookWindowsHookEx(handle.mouse) };
    }
}

thread_local! {
    static SLOT: RefCell<Slot<WinHookApi>> = const { RefCell::new(Slot::new(WinHookApi)) };
}

fn dispatch_seen(seen: Seen) -> bool {
    let Some(key) = classify(seen) else {
        return false;
    };
    SLOT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return false;
        };
        slot.dispatch(key)
    })
}

fn shift_down() -> bool {
    // SAFETY: `GetAsyncKeyState` is a pure read of keyboard state for a valid virtual-key code.
    unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0 }
}

// SAFETY: matches Win32 `HOOKPROC` (`extern "system"`) ABI for `WH_KEYBOARD_LL`; body starts with `trampoline::guard`.
unsafe extern "system" fn kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    trampoline::guard(|| {
        let mut swallow = false;
        if code >= 0 {
            let msg = u32::try_from(wparam.0).unwrap_or(0);
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if is_down || is_up {
                let ptr =
                    std::ptr::with_exposed_provenance::<KBDLLHOOKSTRUCT>(lparam.0.cast_unsigned());
                if !ptr.is_null() {
                    // SAFETY: for `WH_KEYBOARD_LL` with `code >= 0`, Win32 guarantees `lparam`
                    // points to a valid `KBDLLHOOKSTRUCT` for the duration of the callback.
                    let info = unsafe { *ptr };
                    if let Ok(vk) = u16::try_from(info.vkCode) {
                        let seen = if is_up {
                            Seen::KeyUp { vk }
                        } else {
                            Seen::KeyDown {
                                vk,
                                shift: shift_down(),
                                control: control_down(),
                            }
                        };
                        // Never swallow key-up events (especially Ctrl release), or Windows's own
                        // modifier state could stay stuck down.
                        let taken = dispatch_seen(seen);
                        swallow = is_down && taken;
                    }
                }
            }
        }
        if swallow {
            LRESULT(1)
        } else {
            // SAFETY: passes unhandled or key-up events to the next hook in the chain.
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }
    })
}

// SAFETY: matches Win32 `HOOKPROC` (`extern "system"`) ABI for `WH_MOUSE_LL`; body starts with `trampoline::guard`.
unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    trampoline::guard(|| {
        if code >= 0 {
            let msg = u32::try_from(wparam.0).unwrap_or(0);
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                let _taken = dispatch_seen(Seen::MouseDown);
            }
        }
        // SAFETY: mouse clicks always propagate to the window under the pointer.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    })
}

/// Starts watching keys and mouse clicks for the recent-tab switcher (`G-06`).
/// Returns `true` if both hooks were installed.
pub fn start(on_event: Box<dyn FnMut(WatchedKey) -> bool>) -> bool {
    SLOT.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return false;
        };
        slot.start(on_event)
    })
}

/// Stops watching and removes both Win32 hooks cleanly. Safe to call when idle or from inside the
/// watcher callback.
pub fn stop() {
    SLOT.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            slot.stop();
        }
    });
}

/// Whether the watcher hooks are currently installed.
pub fn is_live() -> bool {
    SLOT.with(|cell| cell.try_borrow().is_ok_and(|s| s.is_live()))
}

/// Whether Ctrl is currently held down (`GetAsyncKeyState(VK_CONTROL)` high bit).
pub fn control_down() -> bool {
    // SAFETY: `GetAsyncKeyState` is a pure read of keyboard state for a valid virtual-key code.
    let state = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) };
    state < 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[derive(Default)]
    struct FakeHooks {
        installed: usize,
        removed: usize,
        live: usize,
        fail_next: bool,
    }

    impl HookApi for FakeHooks {
        type Handle = usize;

        fn install(&mut self) -> Option<usize> {
            if self.fail_next {
                self.fail_next = false;
                return None;
            }
            self.installed += 1;
            self.live += 1;
            Some(self.installed)
        }

        fn remove(&mut self, _handle: usize) {
            self.removed += 1;
            self.live = self.live.saturating_sub(1);
        }
    }

    #[test]
    fn classify_maps_switcher_keys_and_ignores_modifier_presses() {
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_TAB.0,
                shift: false,
                control: true
            }),
            Some(WatchedKey::Tab { back: false })
        );
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_TAB.0,
                shift: true,
                control: true
            }),
            Some(WatchedKey::Tab { back: true })
        );
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_UP.0,
                shift: false,
                control: true
            }),
            Some(WatchedKey::Up)
        );
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_LEFT.0,
                shift: false,
                control: true
            }),
            Some(WatchedKey::Up)
        );
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_DOWN.0,
                shift: false,
                control: true
            }),
            Some(WatchedKey::Down)
        );
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_RIGHT.0,
                shift: false,
                control: true
            }),
            Some(WatchedKey::Down)
        );
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_ESCAPE.0,
                shift: false,
                control: true
            }),
            Some(WatchedKey::Escape)
        );
        // Any key without Ctrl held ends the switch.
        assert_eq!(
            classify(Seen::KeyDown {
                vk: VK_TAB.0,
                shift: false,
                control: false
            }),
            Some(WatchedKey::Other)
        );
        // Modifier-only presses (Ctrl / Shift) are ignored while Ctrl is held.
        for vk in [
            VK_CONTROL.0,
            VK_LCONTROL.0,
            VK_RCONTROL.0,
            VK_SHIFT.0,
            VK_LSHIFT.0,
            VK_RSHIFT.0,
        ] {
            assert_eq!(
                classify(Seen::KeyDown {
                    vk,
                    shift: true,
                    control: true
                }),
                None
            );
        }
        // Only Ctrl release emits ControlUp; Shift/Tab release is ignored.
        assert_eq!(
            classify(Seen::KeyUp { vk: VK_LCONTROL.0 }),
            Some(WatchedKey::ControlUp)
        );
        assert_eq!(
            classify(Seen::KeyUp { vk: VK_RCONTROL.0 }),
            Some(WatchedKey::ControlUp)
        );
        assert_eq!(classify(Seen::KeyUp { vk: VK_SHIFT.0 }), None);
        assert_eq!(classify(Seen::KeyUp { vk: VK_TAB.0 }), None);
        assert_eq!(classify(Seen::MouseDown), Some(WatchedKey::Other));
    }

    #[test]
    fn slot_pairs_install_and_remove_cleanly_even_on_restart_and_failure() {
        let mut slot = Slot::new(FakeHooks::default());
        assert!(!slot.is_live());

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = Rc::clone(&seen);
        assert!(slot.start(Box::new(move |k| {
            seen_cb.borrow_mut().push(k);
            matches!(k, WatchedKey::Tab { .. })
        })));
        assert!(slot.is_live());
        assert_eq!(
            (slot.api.installed, slot.api.removed, slot.api.live),
            (1, 0, 1)
        );

        assert!(slot.dispatch(WatchedKey::Tab { back: false }));
        assert!(!slot.dispatch(WatchedKey::ControlUp));
        assert_eq!(
            *seen.borrow(),
            vec![WatchedKey::Tab { back: false }, WatchedKey::ControlUp]
        );

        // Starting again removes the previous handle before installing the new one.
        assert!(slot.start(Box::new(|_| false)));
        assert_eq!(
            (slot.api.installed, slot.api.removed, slot.api.live),
            (2, 1, 1)
        );

        // Failed install leaves no dangling hook.
        slot.api.fail_next = true;
        assert!(!slot.start(Box::new(|_| false)));
        assert!(!slot.is_live());
        assert_eq!(
            (slot.api.installed, slot.api.removed, slot.api.live),
            (2, 2, 0)
        );

        // Redundant stop is a no-op.
        slot.stop();
        assert_eq!(
            (slot.api.installed, slot.api.removed, slot.api.live),
            (2, 2, 0)
        );
    }

    #[test]
    fn live_win32_hooks_install_and_uninstall_cleanly() {
        assert!(!is_live());
        let called = Rc::new(Cell::new(false));
        let cb_flag = Rc::clone(&called);
        assert!(start(Box::new(move |_| {
            cb_flag.set(true);
            false
        })));
        assert!(is_live());
        stop();
        assert!(!is_live());
        assert!(!called.get());
    }
}
