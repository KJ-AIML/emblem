//! The share picker (`NSSharingServicePicker`) for a page's address (Share…, P3e): the address
//! only, as Search does, shown from a small rect near the page's top-right corner.
//!
//! Stream A of P3e builds `show`; the skeleton shows nothing and answers `false`.

/// A rect on the screen, in points, AppKit's way: the origin at the bottom left of the main
/// screen, `y` going up.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Shows the share picker for `url`, pointing at `anchor`. `false` when nothing was shown (off the
/// main thread, no window, the skeleton).
pub fn show(url: &str, anchor: ScreenRect) -> bool {
    let _ = (url, anchor);
    false
}
