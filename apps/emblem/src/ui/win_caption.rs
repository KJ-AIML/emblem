//! Custom Windows caption buttons (Minimize, Maximize/Restore, Close) drawn inside Emblem's
//! transparent titlebar (P7 W1, Issue #21).
//!
//! Each button carries its `WindowControlArea` (`Min`, `Max`, `Close`) so `gpui_windows` answers
//! `WM_NCHITTEST` with `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`: Windows 11 handles minimize,
//! maximize/restore, Snap Layouts flyout on hover, and `WM_CLOSE` natively.

use gpui::{AnyElement, Hsla, WindowControlArea, div, prelude::*, px, rgb};

use crate::ui::icons::{Icon, icon};
use crate::ui::tab_row::{Look, tints};
use crate::ui::theme::Theme;

/// Width of one caption button, in logical points.
pub const BUTTON_W: f32 = 36.;
/// Total width of the three caption buttons (Minimize, Maximize/Restore, Close).
pub const CAPTION_W: f32 = BUTTON_W * 3.;

/// Horizontal room reserved on the right side of the toolbar for caption buttons: `CAPTION_W` on
/// Windows, `0` on macOS (which has traffic lights on the left).
pub const fn right_reserve(is_windows: bool) -> f32 {
    if is_windows { CAPTION_W } else { 0. }
}

/// Pure descriptor of one Windows caption button (D-02, B-05), tested on every OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptionButton {
    pub id: &'static str,
    pub area: WindowControlArea,
    pub name: &'static str,
    pub destructive: bool,
}

/// The three Windows caption buttons in left-to-right order (Minimize, Maximize/Restore, Close).
pub const fn buttons(maximized: bool) -> [CaptionButton; 3] {
    [
        CaptionButton {
            id: "win-caption-min",
            area: WindowControlArea::Min,
            name: "Minimize",
            destructive: false,
        },
        CaptionButton {
            id: "win-caption-max",
            area: WindowControlArea::Max,
            name: if maximized { "Restore" } else { "Maximize" },
            destructive: false,
        },
        CaptionButton {
            id: "win-caption-close",
            area: WindowControlArea::Close,
            name: "Close",
            destructive: true,
        },
    ]
}

/// The three Windows caption buttons as one non-shrinking flex row (`CAPTION_W` wide, full height
/// of its bar). Drawn on Windows only; `None` on macOS.
pub fn controls(theme: Theme, maximized: bool) -> Option<AnyElement> {
    if !cfg!(windows) {
        return None;
    }
    let ink = Hsla::from(theme.ink_dim);
    let hover_bg = tints(Look::Side, theme).hover;
    let close_hover = rgb(0xc42b1c);
    let close_ink = rgb(0xffffff);

    let min_glyph = div().w(px(10.)).h(px(1.)).bg(ink);
    let max_glyph = if maximized {
        // Two overlapping 8 pt squares for Restore.
        div()
            .relative()
            .size(px(10.))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(px(8.))
                    .border_1()
                    .border_color(ink),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .size(px(8.))
                    .border_1()
                    .border_color(ink),
            )
    } else {
        // Single 9 pt square for Maximize.
        div().size(px(9.)).border_1().border_color(ink)
    };

    let specs = buttons(maximized);
    let min_btn = div()
        .id(specs[0].id)
        .window_control_area(specs[0].area)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(BUTTON_W))
        .h_full()
        .hover(move |s| s.bg(hover_bg))
        .child(min_glyph);

    let max_btn = div()
        .id(specs[1].id)
        .window_control_area(specs[1].area)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(BUTTON_W))
        .h_full()
        .hover(move |s| s.bg(hover_bg))
        .child(max_glyph);

    let close_btn = div()
        .id(specs[2].id)
        .window_control_area(specs[2].area)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(BUTTON_W))
        .h_full()
        .text_color(ink)
        .hover(move |s| s.bg(close_hover).text_color(close_ink))
        .child(icon(Icon::Close, px(14.), ink));

    Some(
        div()
            .id("win-caption-controls")
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .h_full()
            .w(px(CAPTION_W))
            .child(min_btn)
            .child(max_btn)
            .child(close_btn)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_reserve_matches_platform_and_button_count() {
        assert_eq!(CAPTION_W, 108.);
        assert_eq!(right_reserve(true), CAPTION_W);
        assert_eq!(right_reserve(false), 0.);
    }

    /// D-02, B-05: Windows caption buttons carry Win32 hit-test areas (`Min`, `Max`, `Close`),
    /// switch Maximize/Restore labels, and only Close has the destructive red hover.
    #[test]
    fn caption_buttons_define_hit_areas_and_maximize_restore_states() {
        let normal = buttons(false);
        let max = buttons(true);
        assert_eq!(normal.len(), 3);
        assert_eq!(BUTTON_W * 3., CAPTION_W);
        assert_eq!(normal[0].area, WindowControlArea::Min);
        assert_eq!(normal[1].area, WindowControlArea::Max);
        assert_eq!(normal[2].area, WindowControlArea::Close);
        assert_eq!(normal[1].name, "Maximize");
        assert_eq!(max[1].name, "Restore");
        assert!(!normal[0].destructive && !normal[1].destructive && normal[2].destructive);
    }
}
