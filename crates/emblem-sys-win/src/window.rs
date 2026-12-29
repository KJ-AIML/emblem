//! Window-wide helpers for a GPUI window on Windows (P7 W1, audit `c12`).

#![allow(unsafe_code)]

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos, IsWindow};

use crate::host_view::{dpi_scale, native_of};
use crate::{SysError, trampoline};

/// No-op on Windows (Plan audit `c12`: GPUI's DXGI swap chain is not counted like IOSurfaces).
pub fn limit_drawables(_window: &gpui::Window, count: usize) -> Result<bool, SysError> {
    if !(2..=3).contains(&count) {
        return Err(SysError::Window(format!(
            "maximumDrawableCount must be 2 or 3, not {count}"
        )));
    }
    Ok(true)
}

/// No-op on Windows: macOS traffic lights do not exist here (Windows uses custom GPUI caption
/// buttons that stay visible when the sidebar folds; Plan Decision 6).
pub fn set_traffic_lights_hidden(_window: &gpui::Window, _hidden: bool) -> Result<(), SysError> {
    Ok(())
}

/// Whether `window` is currently full screen.
pub fn is_full_screen(window: &gpui::Window) -> bool {
    trampoline::guard(|| window.is_fullscreen())
}

/// Where the mouse is, in whole logical points from a window's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    /// Points to the right of the window's left edge (negative: left of it).
    pub x: f32,
    /// Points below the window's top edge (negative: above it).
    pub y: f32,
    /// Whether the mouse is over the window's client area.
    pub inside: bool,
}

/// Rounds `v` to a whole point clamped within ±30,000 (NaN becomes `0.0`), avoiding `as`.
pub fn whole_points(v: f64) -> f32 {
    let v = if v.is_finite() { v } else { 0.0 };
    let v = v.round().clamp(-30_000.0, 30_000.0);
    // SAFETY: `v` is finite, rounded, and within -30,000..=30,000 which fits in `i16`.
    let whole: i16 = unsafe { v.to_int_unchecked() };
    f32::from(whole)
}

/// Converts client pixel coordinates and client rect size at `scale` into a [`Pointer`].
fn pointer_in_client(pt: (i32, i32), size: (i32, i32), scale: f32) -> Pointer {
    let s = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let x = f64::from(pt.0) / s;
    let y = f64::from(pt.1) / s;
    Pointer {
        x: whole_points(x),
        y: whole_points(y),
        inside: pt.0 >= 0 && pt.0 < size.0 && pt.1 >= 0 && pt.1 < size.1,
    }
}

/// Where the mouse is relative to `hwnd`'s client area right now, in logical points.
pub fn pointer_in(hwnd: HWND) -> Pointer {
    // SAFETY: `IsWindow` validates `hwnd`.
    if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
        return Pointer {
            x: 0.0,
            y: 0.0,
            inside: false,
        };
    }
    let mut pt = POINT::default();
    // SAFETY: writes current screen cursor coordinates into `pt`.
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return Pointer {
            x: 0.0,
            y: 0.0,
            inside: false,
        };
    }
    // SAFETY: converts screen point to client coordinates of `hwnd`.
    let _ok = unsafe { ScreenToClient(hwnd, &mut pt) };
    let mut rect = RECT::default();
    // SAFETY: writes client rect of `hwnd` into `rect`.
    let _ok = unsafe { GetClientRect(hwnd, &mut rect) };
    let w = rect.right.saturating_sub(rect.left).max(0);
    let h = rect.bottom.saturating_sub(rect.top).max(0);
    pointer_in_client((pt.x, pt.y), (w, h), dpi_scale(hwnd))
}

/// [`pointer_in`] for a GPUI window; `None` when it has no Win32 `HWND`.
pub fn pointer(window: &gpui::Window) -> Option<Pointer> {
    trampoline::guard(|| native_of(window).ok().map(pointer_in))
}

// Tabs dragged from one window to another (parity `G-18`): there is one window here, so nothing of
// this is called; the names are the Mac's.

/// A window of any app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowNumber(isize);

/// The number of a GPUI window; `None` when it has no `HWND`.
pub fn number(window: &gpui::Window) -> Option<WindowNumber> {
    trampoline::guard(|| {
        native_of(window)
            .ok()
            .map(|hwnd| WindowNumber(hwnd.0.addr().cast_signed()))
    })
}

/// Not asked on Windows yet.
pub fn under_pointer() -> Option<WindowNumber> {
    None
}

/// A place on the screens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint;

pub fn mouse() -> ScreenPoint {
    ScreenPoint
}

/// A window that is to be moved.
pub struct Placed;

impl Placed {
    pub fn of(_window: &gpui::Window) -> Option<Placed> {
        None
    }

    pub fn hold_at(&self, _at: ScreenPoint, _grab: (f32, f32)) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_in_client_scales_dpi_and_checks_half_open_bounds() {
        // 150% DPI: physical (150, 75) -> logical (100, 50) inside a 1800x1200 client rect.
        assert_eq!(
            pointer_in_client((150, 75), (1800, 1200), 1.5),
            Pointer {
                x: 100.0,
                y: 50.0,
                inside: true,
            }
        );
        assert!(!pointer_in_client((-1, 10), (1800, 1200), 1.5).inside);
        assert!(!pointer_in_client((1800, 10), (1800, 1200), 1.5).inside);
        assert!(pointer_in_client((1799, 1199), (1800, 1200), 1.5).inside);
    }

    #[test]
    fn whole_points_clamps_and_rejects_nan() {
        assert_eq!(whole_points(3.6), 4.0);
        assert_eq!(whole_points(f64::NAN), 0.0);
        assert_eq!(whole_points(1.0e9), 30_000.0);
        assert_eq!(whole_points(-1.0e9), -30_000.0);
    }
}
