//! Window-wide settings of a GPUI window's AppKit side.
//!
//! - [`limit_drawables`]: how many drawables GPUI's `CAMetalLayer` may hold at once. GPUI asks
//!   for 3 (`gpui_apple::metal_renderer`, `setMaximumDrawableCount(3)`); each one is an
//!   `IOSurface` the size of the window in pixels (1200×800 pt at 2× is 2400×1600 px, about
//!   15 MB each), and they are counted in the app's own footprint. Two is double buffering.
//!   The app sets 2 on its windows (apps/emblem `ui::window::DRAWABLES`, with the numbers).
//! - [`set_traffic_lights_hidden`]: the close, minimise and zoom buttons of a window with a
//!   transparent titlebar, hidden while the sidebar is folded away and shown again after.
//! - [`is_full_screen`]: whether the window is in macOS full screen (no traffic lights then).

#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSWindowButton, NSWindowStyleMask};

use crate::host_view::native_of;
use crate::{SysError, trampoline};

/// Sets `maximumDrawableCount` of the GPUI window's `CAMetalLayer` to `count` (Core Animation
/// accepts 2 or 3). Answers `Ok(true)` when it was set, `Ok(false)` when the view's layer is not a
/// `CAMetalLayer` (or does not answer the setter), so nothing was changed. Call it on the main
/// thread, once the window is open (inside `open_window`'s build closure or later).
pub fn limit_drawables(window: &gpui::Window, count: usize) -> Result<bool, SysError> {
    if !(2..=3).contains(&count) {
        return Err(SysError::Window(format!(
            "maximumDrawableCount must be 2 or 3, not {count}"
        )));
    }
    let (gpui_view, _) = native_of(window)?;
    // SAFETY: `layer` is NSView's property getter (`- (CALayer *)layer`), called on a live
    // NSView; it returns the backing layer (autoreleased, retained here) or nil.
    let layer: Option<Retained<AnyObject>> = unsafe { msg_send![&*gpui_view, layer] };
    let Some(layer) = layer else {
        return Ok(false);
    };
    let Some(metal) = AnyClass::get(c"CAMetalLayer") else {
        return Ok(false);
    };
    // SAFETY: `isKindOfClass:` is NSObject's (`- (BOOL)isKindOfClass:(Class)aClass`), sent to a
    // live object with a class pointer from the runtime.
    let is_metal: bool = unsafe { msg_send![&*layer, isKindOfClass: metal] };
    // SAFETY: `respondsToSelector:` is NSObject's (`- (BOOL)respondsToSelector:(SEL)aSelector`).
    let answers: bool =
        unsafe { msg_send![&*layer, respondsToSelector: sel!(setMaximumDrawableCount:)] };
    if !(is_metal && answers) {
        return Ok(false);
    }
    // SAFETY: the layer is a CAMetalLayer that answers the setter (checked above), whose
    // prototype is `- (void)setMaximumDrawableCount:(NSUInteger)count`; `count` is 2 or 3, the
    // values Core Animation accepts. Called on the main thread, where GPUI drives the layer.
    let () = unsafe { msg_send![&*layer, setMaximumDrawableCount: count] };
    Ok(true)
}

/// Hides (or shows) the window's three traffic-light buttons: close, minimise and zoom. Their
/// positions are GPUI's (`TitlebarOptions::traffic_light_position`); this changes only whether they
/// are drawn, so hiding then showing puts them back where they were. A window without one of them
/// (a panel has no zoom button) is not an error. Call it on the main thread.
pub fn set_traffic_lights_hidden(window: &gpui::Window, hidden: bool) -> Result<(), SysError> {
    let (_, ns_window) = native_of(window)?;
    for which in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = ns_window.standardWindowButton(which) {
            button.setHidden(hidden);
        }
    }
    Ok(())
}

/// Whether the window is in macOS full screen (or on its way in or out: the style mask changes
/// when the transition starts). `false` when the window has no AppKit window yet.
pub fn is_full_screen(window: &gpui::Window) -> bool {
    trampoline::guard(|| {
        native_of(window).is_ok_and(|(_, ns_window)| mask_is_full_screen(ns_window.styleMask()))
    })
}

fn mask_is_full_screen(mask: NSWindowStyleMask) -> bool {
    mask.contains(NSWindowStyleMask::FullScreen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_full_screen_bit_means_full_screen() {
        let ordinary = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        assert!(!mask_is_full_screen(ordinary));
        assert!(mask_is_full_screen(
            ordinary | NSWindowStyleMask::FullScreen
        ));
        assert!(!mask_is_full_screen(NSWindowStyleMask::empty()));
    }
}
