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

    let min_btn = div()
        .id("win-caption-min")
        .window_control_area(WindowControlArea::Min)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(BUTTON_W))
        .h_full()
        .hover(move |s| s.bg(hover_bg))
        .child(min_glyph);

    let max_btn = div()
        .id("win-caption-max")
        .window_control_area(WindowControlArea::Max)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(BUTTON_W))
        .h_full()
        .hover(move |s| s.bg(hover_bg))
        .child(max_glyph);

    let close_btn = div()
        .id("win-caption-close")
        .window_control_area(WindowControlArea::Close)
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
}
