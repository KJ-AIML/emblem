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
//! - [`Pointer`] and [`pointer`]: where the mouse is, in whole points from the window's top-left,
//!   for the folded sidebar's peek (a resting pointer sends no event, so a timer asks).

#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{NSEvent, NSWindow, NSWindowButton, NSWindowStyleMask};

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

/// `Ok` on the main thread, where AppKit may be called, else `SysError::NotMainThread` (as
/// `HostView::attach`).
fn on_main_thread() -> Result<MainThreadMarker, SysError> {
    MainThreadMarker::new().ok_or(SysError::NotMainThread)
}

/// Hides (or shows) the window's three traffic-light buttons: close, minimise and zoom. Their
/// positions are GPUI's (`TitlebarOptions::traffic_light_position`); this changes only whether they
/// are drawn, so hiding then showing puts them back where they were. A window without one of them
/// (a panel has no zoom button) is not an error.
///
/// **It sets the state on every call, changed or not.** AppKit may show the buttons again by
/// itself (it rebuilds the titlebar when a window leaves full screen), so a caller that wants them
/// hidden calls again after anything that can bring them back (a resize, a full-screen change), as
/// the app does, and need not call on every frame.
///
/// `Err(NotMainThread)` off the main thread; a panic in the AppKit calls is caught (R5) and is an
/// `Err(Window)`.
pub fn set_traffic_lights_hidden(window: &gpui::Window, hidden: bool) -> Result<(), SysError> {
    on_main_thread()?;
    let (_, ns_window) = native_of(window)?;
    let done = trampoline::guard(|| {
        for which in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(button) = ns_window.standardWindowButton(which) {
                button.setHidden(hidden);
            }
        }
        true
    });
    if done {
        Ok(())
    } else {
        Err(SysError::Window(
            "the traffic lights could not be changed (a panic was caught)".to_owned(),
        ))
    }
}

/// Whether the window is in macOS full screen (or on its way in or out: the style mask changes
/// when the transition starts). `false` when the window has no AppKit window yet, and off the
/// main thread.
pub fn is_full_screen(window: &gpui::Window) -> bool {
    trampoline::guard(|| {
        on_main_thread().is_ok()
            && native_of(window)
                .is_ok_and(|(_, ns_window)| mask_is_full_screen(ns_window.styleMask()))
    })
}

fn mask_is_full_screen(mask: NSWindowStyleMask) -> bool {
    mask.contains(NSWindowStyleMask::FullScreen)
}

/// Where the mouse is, in whole points from a window's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    /// Points to the right of the window's left edge (negative: left of it).
    pub x: f32,
    /// Points below the window's top edge (negative: above it).
    pub y: f32,
    /// Whether the mouse is over the window's frame.
    pub inside: bool,
}

/// A coordinate as a number of whole points an `f32` holds exactly: rounded, and kept within
/// plus and minus 30,000 (a NaN is 0). This is the one place a float of AppKit's (`f64`) becomes
/// a smaller number: `as` is not allowed in this code base, so it goes through an `i16`.
pub fn whole_points(v: f64) -> f32 {
    let v = if v.is_finite() { v } else { 0.0 };
    let v = v.round().clamp(-30_000.0, 30_000.0);
    // SAFETY: `v` is finite (a NaN or infinity was replaced above), already rounded to a whole
    // number and within -30,000..=30,000, which an `i16` (-32,768..=32,767) holds, so
    // `to_int_unchecked`'s requirement (the value is in range once truncated) holds.
    let whole: i16 = unsafe { v.to_int_unchecked() };
    f32::from(whole)
}

/// `screen` (AppKit screen coordinates: origin at the bottom-left of the main display) as a
/// [`Pointer`] for a window whose frame is `frame` (origin x, origin y, width, height).
fn pointer_in_frame(frame: (f64, f64, f64, f64), screen: (f64, f64)) -> Pointer {
    let (left, bottom, width, height) = frame;
    let x = screen.0 - left;
    let y = bottom + height - screen.1;
    Pointer {
        x: whole_points(x),
        y: whole_points(y),
        inside: x >= 0.0 && x < width && y >= 0.0 && y < height,
    }
}

/// Where the mouse is relative to `window` now (`NSEvent.mouseLocation`: asked of AppKit, so a
/// pointer that rests is found as well as one that moves). Call it on the main thread.
pub fn pointer_in(window: &NSWindow) -> Pointer {
    let frame = window.frame();
    let at = NSEvent::mouseLocation();
    pointer_in_frame(
        (
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        ),
        (at.x, at.y),
    )
}

/// [`pointer_in`] for a GPUI window; `None` when it has no AppKit window yet.
pub fn pointer(window: &gpui::Window) -> Option<Pointer> {
    trampoline::guard(|| {
        native_of(window)
            .ok()
            .map(|(_, ns_window)| pointer_in(&ns_window))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A libtest worker is not the main thread: AppKit calls are refused there (R5).
    #[test]
    fn appkit_is_refused_off_the_main_thread() {
        assert!(matches!(on_main_thread(), Err(SysError::NotMainThread)));
    }

    #[test]
    fn a_pointer_is_in_points_from_the_top_left_of_the_window() {
        // A window 1200 x 800 whose bottom-left is at (135, 49) on the screen.
        let frame = (135.0, 49.0, 1200.0, 800.0);
        // Its top-left corner is (135, 849) in AppKit's screen coordinates.
        let at = |x: f64, y: f64| pointer_in_frame(frame, (x, y));
        assert_eq!(
            at(135.0, 849.0),
            Pointer {
                x: 0.0,
                y: 0.0,
                inside: true
            }
        );
        assert_eq!(
            at(300.0, 800.0),
            Pointer {
                x: 165.0,
                y: 49.0,
                inside: true
            }
        );
        // Just outside the left edge: negative x, not inside.
        let left = at(100.0, 500.0);
        assert_eq!((left.x, left.inside), (-35.0, false));
        // The right and bottom edges are outside (the frame is half open).
        assert!(!at(1335.0, 500.0).inside);
        assert!(!at(500.0, 49.0).inside);
        assert!(at(1334.0, 50.0).inside);
        // Above the window.
        assert!(!at(500.0, 900.0).inside);
    }

    #[test]
    fn a_coordinate_is_a_whole_number_of_points_and_never_a_nan() {
        assert_eq!(whole_points(3.4), 3.0);
        assert_eq!(whole_points(3.6), 4.0);
        assert_eq!(whole_points(-0.4), 0.0);
        assert_eq!(whole_points(-48.5), -49.0);
        assert_eq!(whole_points(f64::NAN), 0.0);
        assert_eq!(whole_points(f64::INFINITY), 0.0);
        assert_eq!(whole_points(1.0e9), 30_000.0);
        assert_eq!(whole_points(-1.0e9), -30_000.0);
    }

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
