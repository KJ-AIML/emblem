//! Overlay windows above WebView2 on Windows (P7 W1, audit `c2`): a GPUI `WindowKind::PopUp`
//! window whose Win32 owner is set to the main window (`GWLP_HWNDPARENT`), with `WS_EX_TOPMOST`
//! cleared (so it never floats above other applications) and `WS_EX_NOACTIVATE` set (so showing
//! suggestions never steals focus from the address field).
//!
//! Because Windows guarantees owned windows draw above their owner and all of their owner's child
//! windows, the suggestions overlay renders cleanly over the WebView2 `HWND`, and `HostView`'s
//! `WM_MOVE` / `WM_WINDOWPOSCHANGED` subclass keeps it locked to the main window.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Entity, Pixels, Render, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOP, IsWindow,
    IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_CAPTION,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
};

use crate::host_view::{HostView, OverlayTrack, native_of, screen_physical_rect};
use crate::outside_watch::{self, Outside, OutsideWatch};
use crate::{SysError, trampoline};

/// A GPUI window shown above the main window (and above WebView2) as an owned popup window.
pub struct Overlay<V: 'static> {
    handle: WindowHandle<V>,
    hwnd: HWND,
    parent_hwnd: HWND,
    track: Rc<OverlayTrack>,
}

impl<V: 'static + Render> Overlay<V> {
    /// Opens the overlay window hidden with `build` as its root view. Show with [`Overlay::show_at`].
    pub fn open(
        cx: &mut App,
        parent: &HostView,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> Result<Overlay<V>, SysError> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(1.0), px(1.0)),
            ))),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..WindowOptions::default()
        };
        let mut native = None;
        let handle = cx
            .open_window(options, |window, cx| {
                native = Some(native_of(window));
                window
                    .observe_window_visibility(|visibility, window, _| {
                        trampoline::guard(|| {
                            if visibility.is_visible() {
                                window.refresh();
                            }
                        });
                    })
                    .detach();
                build(window, cx)
            })
            .map_err(|e| SysError::Window(e.to_string()))?;
        let hwnd = match native {
            Some(Ok(hwnd)) => hwnd,
            Some(Err(err)) => {
                close_gpui_window(cx, handle);
                return Err(err);
            }
            None => {
                close_gpui_window(cx, handle);
                return Err(SysError::NoNativeWindow(
                    "GPUI did not build the overlay".to_owned(),
                ));
            }
        };

        let parent_hwnd = parent.hwnd();
        configure_owned_popup(hwnd, parent_hwnd);

        let track = Rc::new(OverlayTrack {
            hwnd,
            rect: RefCell::new(None),
        });
        parent.register_overlay(&track);

        Ok(Overlay {
            handle,
            hwnd,
            parent_hwnd,
            track,
        })
    }

    /// The GPUI window handle, to update the overlay's root view.
    pub fn handle(&self) -> WindowHandle<V> {
        self.handle
    }

    /// The overlay's Win32 `HWND` (named `ns_window` to match `emblem-sys-mac`).
    pub fn ns_window(&self) -> HWND {
        self.hwnd
    }

    /// Whether the overlay is currently visible on screen.
    pub fn is_shown(&self) -> bool {
        // SAFETY: `IsWindow` and `IsWindowVisible` accept any `HWND` safely on the UI thread.
        unsafe { IsWindow(Some(self.hwnd)).as_bool() && IsWindowVisible(self.hwnd).as_bool() }
    }

    /// Shows the overlay at `rect` (GPUI logical coordinates of the main window, top-left origin).
    pub fn show_at(&self, rect: Bounds<Pixels>) {
        // SAFETY: validates the overlay `HWND` before positioning.
        if !unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            return;
        }
        *self.track.rect.borrow_mut() = Some(rect);
        let (sx, sy, w, h) = screen_physical_rect(self.parent_hwnd, rect);
        // SAFETY: positions the owned popup above the main window without activating it.
        let _ok = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                sx,
                sy,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
        // SAFETY: ensures the window is visible without stealing keyboard focus.
        if !unsafe { IsWindowVisible(self.hwnd).as_bool() } {
            // SAFETY: `self.hwnd` is live on the UI thread.
            let _was = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        }
    }

    /// Gives Win32 keyboard focus to the overlay (e.g., folded sidebar peek input).
    pub fn make_key(&self) {
        if self.is_shown() {
            set_noactivate(self.hwnd, false);
            // SAFETY: `self.hwnd` is live and visible on the UI thread.
            let _ok = unsafe { SetFocus(Some(self.hwnd)) };
        }
    }

    /// Returns Win32 keyboard focus to the main window if the overlay currently holds it.
    pub fn give_key_back(&self) {
        if self.is_key() {
            set_noactivate(self.hwnd, true);
            // SAFETY: `self.parent_hwnd` is the live main window on the UI thread.
            let _ok = unsafe { SetFocus(Some(self.parent_hwnd)) };
        }
    }

    /// Calls `told` when a mouse button goes down or the wheel turns outside the overlay, until the
    /// answer is dropped (`outside_watch`).
    pub fn watch_outside(&self, told: impl Fn(Outside) + 'static) -> Option<OutsideWatch> {
        outside_watch::watch(self.hwnd, self.parent_hwnd, told)
    }

    /// Whether the overlay currently holds Win32 keyboard focus.
    pub fn is_key(&self) -> bool {
        // SAFETY: `GetFocus` returns the calling thread's focused window.
        unsafe { GetFocus() == self.hwnd }
    }

    /// Raises the overlay above sibling overlays owned by the main window.
    pub fn raise(&self) {
        if self.is_shown() {
            // SAFETY: raises the owned popup in z-order without stealing activation.
            let _ok = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
        }
    }

    /// For an overlay that draws its own shadow. Nothing to do here: only AppKit adds one to a
    /// borderless window (the Mac's turns it off).
    pub fn draws_own_shadow(&self) {}

    /// `show_at`: only a tab dragged out of its window asks, and there is one window here.
    pub fn show_over_all(&self, rect: Bounds<Pixels>) {
        self.show_at(rect);
    }

    /// Nothing on Windows yet: only a tab dragged out of its window asks, and there is one window
    /// (parity `G-18`).
    pub fn lets_the_mouse_through(&self) {}

    /// Hides the overlay. [`Overlay::show_at`] shows it again.
    pub fn hide(&self) {
        *self.track.rect.borrow_mut() = None;
        set_noactivate(self.hwnd, true);
        // SAFETY: hides the live popup window on the UI thread.
        if unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            // SAFETY: `self.hwnd` is live.
            let _was = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
    }

    /// Hides the overlay and closes its GPUI window.
    pub fn close(self, cx: &mut App) {
        self.hide();
        close_gpui_window(cx, self.handle);
    }
}

/// Attaches `overlay` to `owner` via `GWLP_HWNDPARENT`, clears `WS_EX_TOPMOST`, and sets
/// `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` (Plan audit `c2`).
fn configure_owned_popup(overlay: HWND, owner: HWND) {
    let owner_bits = owner.0.expose_provenance().cast_signed();
    // SAFETY: `overlay` is a live top-level popup window and `owner` is the live main window on
    // the same UI thread; `GWLP_HWNDPARENT` sets the Win32 owner relationship.
    let _prev = unsafe { SetWindowLongPtrW(overlay, GWLP_HWNDPARENT, owner_bits) };

    // SAFETY: reads extended style bits of the live popup window.
    let ex = unsafe { GetWindowLongPtrW(overlay, GWL_EXSTYLE) }.cast_unsigned();
    let topmost = usize::try_from(WS_EX_TOPMOST.0).unwrap_or(0);
    let wanted = usize::try_from((WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0).unwrap_or(0);
    let new_ex = (ex & !topmost) | wanted;
    // SAFETY: clears `WS_EX_TOPMOST` and sets `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
    let _prev = unsafe { SetWindowLongPtrW(overlay, GWL_EXSTYLE, new_ex.cast_signed()) };

    // GPUI makes the popup with a caption's frame (`WS_CAPTION`), which Windows takes out of the
    // drawing area: 8 px at the left, the right and the bottom. Without it the window is all drawing
    // area, so an overlay is where `show_at` puts it.
    // SAFETY: reads the style bits of the live popup window.
    let style = unsafe { GetWindowLongPtrW(overlay, GWL_STYLE) }.cast_unsigned();
    let frame = usize::try_from((WS_CAPTION | WS_THICKFRAME).0).unwrap_or(0);
    let popup = usize::try_from(WS_POPUP.0).unwrap_or(0);
    let frameless = (style & !frame) | popup;
    // SAFETY: sets the style bits of the live popup window; `SWP_FRAMECHANGED` below applies them.
    let _prev = unsafe { SetWindowLongPtrW(overlay, GWL_STYLE, frameless.cast_signed()) };

    // SAFETY: drops topmost band and applies extended style change without showing or activating.
    let _ok = unsafe {
        SetWindowPos(
            overlay,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
    };
}

/// Toggles `WS_EX_NOACTIVATE` on `overlay`.
fn set_noactivate(overlay: HWND, noactivate: bool) {
    // SAFETY: checks window validity before reading/updating extended style.
    if !unsafe { IsWindow(Some(overlay)).as_bool() } {
        return;
    }
    // SAFETY: reads extended style bits.
    let ex = unsafe { GetWindowLongPtrW(overlay, GWL_EXSTYLE) }.cast_unsigned();
    let bit = usize::try_from(WS_EX_NOACTIVATE.0).unwrap_or(0);
    let new_ex = if noactivate { ex | bit } else { ex & !bit };
    if new_ex != ex {
        // SAFETY: updates `WS_EX_NOACTIVATE` on a live window.
        let _prev = unsafe { SetWindowLongPtrW(overlay, GWL_EXSTYLE, new_ex.cast_signed()) };
    }
}

fn close_gpui_window<V: 'static>(cx: &mut App, handle: WindowHandle<V>) {
    let _gone = handle.update(cx, |_, window, _| window.remove_window());
}

impl<V: 'static> Drop for Overlay<V> {
    fn drop(&mut self) {
        *self.track.rect.borrow_mut() = None;
        // SAFETY: hides the popup window if it is still alive.
        if unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            // SAFETY: `self.hwnd` is live.
            let _was = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
    }
}
