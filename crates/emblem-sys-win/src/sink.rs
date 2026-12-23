//! A hidden message-only window that hands what it hears to a closure, on the thread that made it:
//! how a notification, or another thread's "look now", reaches the UI thread.
//!
//! Any program of the same user can post a message to it, so a message never carries an answer
//! that matters: `auth` sends its answers through a channel and posts only a wake-up.

#![allow(unsafe_code)]

use std::rc::Rc;
use std::sync::OnceLock;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, HWND_MESSAGE,
    RegisterClassW, SetWindowLongPtrW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_NCDESTROY, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::trampoline;

const CLASS: PCWSTR = w!("EmblemMessageSink");

/// What the window calls: the message and its `wparam`. `Some` is the answer to give Windows;
/// `None` leaves the message to the default procedure.
type Hear = Rc<dyn Fn(u32, WPARAM) -> Option<LRESULT>>;

/// The window. Dropping it destroys the window; nothing is heard after that.
pub(crate) struct Sink {
    hwnd: HWND,
}

impl Sink {
    /// A window on this thread, which must have a message loop. `None` when Windows refuses one.
    pub(crate) fn new(hear: impl Fn(u32, WPARAM) -> Option<LRESULT> + 'static) -> Option<Sink> {
        let instance = register()?;
        // SAFETY: a message-only window of our own class, owned by the calling thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance),
                None,
            )
        }
        .ok()?;
        let hear: Hear = Rc::new(hear);
        let state = Box::into_raw(Box::new(hear))
            .expose_provenance()
            .cast_signed();
        // SAFETY: our own window; the box is taken back in `WM_NCDESTROY`.
        let _none = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state) };
        Some(Sink { hwnd })
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        // SAFETY: made by this thread (`HWND` keeps `Sink` from being sent), destroyed once.
        let _gone = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn register() -> Option<HINSTANCE> {
    static DONE: OnceLock<bool> = OnceLock::new();
    // SAFETY: asks for this executable's own module, which is never unloaded.
    let module = unsafe { GetModuleHandleW(None) }.ok()?;
    let instance = HINSTANCE(module.0);
    DONE.get_or_init(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: CLASS,
            ..WNDCLASSW::default()
        };
        // SAFETY: a class of this process, whose procedure is guarded.
        unsafe { RegisterClassW(&raw const class) != 0 }
    })
    .then_some(instance)
}

// SAFETY: the `WNDPROC` ABI; the whole body runs under `trampoline::guard`.
unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    trampoline::guard(|| {
        if message == WM_NCDESTROY {
            // SAFETY: our own window; clearing the slot first means the box is freed once.
            let state = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            if state != 0 {
                let state = std::ptr::with_exposed_provenance_mut::<Hear>(state.cast_unsigned());
                // SAFETY: made by `Box::into_raw` in `Sink::new`.
                drop(unsafe { Box::from_raw(state) });
            }
        } else {
            // SAFETY: our own window; the slot is null or the box `Sink::new` stored.
            let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if state != 0 {
                let state = std::ptr::with_exposed_provenance::<Hear>(state.cast_unsigned());
                // SAFETY: valid until `WM_NCDESTROY`, on this same thread. A clone is called, so
                // the closure may drop its own `Sink`.
                let hear = Rc::clone(unsafe { &*state });
                if let Some(answer) = hear(message, wparam) {
                    return answer;
                }
            }
        }
        // SAFETY: what we do not answer goes to the default procedure, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    })
}
