//! The share picker (`NSSharingServicePicker`) for a page's address (Share…, P3e): the address
//! only, as Search does, shown from a 1 × 1 point rect near the page's top-right corner.
//!
//! The app gives the anchor in screen points (`ScreenRect`, from its layout: 12 points in from the
//! page card's top-right corner, under the toolbar). It is turned into the coordinates of the key
//! window's content view; one that falls outside that view (or a zero rect) is replaced by Search's
//! own rule, 12 points in from the content view's top-right corner. The picker hangs below the
//! anchor, flipped view or not (Search's edge: `MaxY` in a flipped view, `MinY` otherwise).
//!
//! Main thread only: off it, or with no key or main window, nothing is shown and `show` answers
//! `false`. Nothing is shared until the person picks a service in the picker (which AppKit runs).

#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSSharingServicePicker};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSRectEdge, NSSize, NSString, NSURL};

/// A rect on the screen, in points, AppKit's way: the origin at the bottom left of the main
/// screen, `y` going up.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// How far in from the corner the picker points, as Search: at the page, not at its edge.
pub const INSET: f64 = 12.0;

/// The 1 × 1 anchor in a view of `bounds` (`width`, `height`, `flipped`): `local` when it lies
/// inside the view, else `INSET` points in from the view's top-right corner (Search's rule). Also
/// the edge the picker opens from, so it hangs below the point.
pub fn anchor_in(local: Option<(f64, f64)>, width: f64, height: f64, flipped: bool) -> (f64, f64) {
    match local {
        Some((x, y))
            if x.is_finite()
                && y.is_finite()
                && (0.0..width).contains(&x)
                && (0.0..height).contains(&y) =>
        {
            (x, y)
        }
        _ => {
            let y = if flipped { INSET } else { height - INSET };
            ((width - INSET).max(0.0), y.max(0.0))
        }
    }
}

/// The 1 × 1 rect on the screen at `(x, y)` points from the top-left corner of `window`'s GPUI view
/// (the window's own coordinates, as the app's layout plans them): what `show` takes. `None` off
/// the main thread or without an AppKit window.
pub fn screen_rect(window: &gpui::Window, x: f32, y: f32) -> Option<ScreenRect> {
    MainThreadMarker::new()?;
    let (view, ns_window) = crate::host_view::native_of(window).ok()?;
    let bounds = gpui::Bounds::new(
        gpui::point(gpui::px(x), gpui::px(y)),
        gpui::size(gpui::px(1.0), gpui::px(1.0)),
    );
    let local = crate::host_view::flipped_rect(&view, bounds);
    let in_window = view.convertRect_toView(local, None);
    let on_screen = ns_window.convertRectToScreen(in_window);
    Some(ScreenRect {
        x: on_screen.origin.x,
        y: on_screen.origin.y,
        width: on_screen.size.width,
        height: on_screen.size.height,
    })
}

/// Shows the share picker for `url`, pointing at `anchor`. `false` when nothing was shown (off the
/// main thread, no window, an address AppKit cannot read).
pub fn show(url: &str, anchor: ScreenRect) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(window) = app.keyWindow().or_else(|| app.mainWindow()) else {
        return false;
    };
    let Some(view) = window.contentView() else {
        return false;
    };
    let Some(item) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return false;
    };
    let local = (anchor.width > 0.0 && anchor.height > 0.0).then(|| {
        let in_window = window.convertRectFromScreen(NSRect::new(
            NSPoint::new(anchor.x, anchor.y),
            NSSize::new(anchor.width, anchor.height),
        ));
        let in_view = view.convertRect_fromView(in_window, None);
        (in_view.origin.x, in_view.origin.y)
    });
    let bounds = view.bounds();
    let flipped = view.isFlipped();
    let (x, y) = anchor_in(local, bounds.size.width, bounds.size.height, flipped);
    let item: Retained<AnyObject> = Retained::into_super(Retained::into_super(item));
    let items = NSArray::from_retained_slice(&[item]);
    // SAFETY: the designated initializer on a fresh allocation, with an array of one `NSURL` (an
    // item the picker takes); main thread.
    let picker =
        unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &items) };
    let edge = if flipped {
        NSRectEdge::MaxY
    } else {
        NSRectEdge::MinY
    };
    // AppKit keeps the picker while it is up.
    picker.showRelativeToRect_ofView_preferredEdge(
        NSRect::new(NSPoint::new(x, y), NSSize::new(1.0, 1.0)),
        &view,
        edge,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_anchor_inside_the_view_is_kept_and_one_outside_is_the_top_right_corner() {
        assert_eq!(
            anchor_in(Some((700.0, 40.0)), 800.0, 600.0, true),
            (700.0, 40.0)
        );
        // Outside, missing, or not a number: 12 points in from the top right.
        let corner_flipped = (788.0, 12.0);
        let corner = (788.0, 588.0);
        assert_eq!(
            anchor_in(Some((900.0, 40.0)), 800.0, 600.0, true),
            corner_flipped
        );
        assert_eq!(anchor_in(Some((10.0, -1.0)), 800.0, 600.0, false), corner);
        assert_eq!(anchor_in(None, 800.0, 600.0, false), corner);
        assert_eq!(
            anchor_in(Some((f64::NAN, 1.0)), 800.0, 600.0, true),
            corner_flipped
        );
        // A view smaller than the inset does not go negative.
        assert_eq!(anchor_in(None, 5.0, 5.0, false), (0.0, 0.0));
    }

    #[test]
    fn off_the_main_thread_nothing_is_shown() {
        // libtest runs this on a worker thread.
        assert!(!show("https://example.com/", ScreenRect::default()));
    }
}
