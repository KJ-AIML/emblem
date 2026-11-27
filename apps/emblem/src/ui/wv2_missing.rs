//! The fallback window shown on Windows when the Microsoft Edge WebView2 Runtime is not installed
//! (P7 W1, Issue #21).
//!
//! Emblem never downloads the installer itself (R2): clicking the button asks Windows to open
//! Microsoft's download page in the system default browser.

// The window is Windows only; on other systems the module holds the copy for its tests.
#[cfg(windows)]
use gpui::{
    App, AppContext as _, Bounds, Context, MouseButton, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, size,
};

#[cfg(windows)]
use crate::platform::sys::trampoline;
#[cfg(windows)]
use crate::ui::theme::Theme;

/// Official Microsoft WebView2 Runtime download page (never fetched by Emblem, R2).
pub const DOWNLOAD_URL: &str = "https://developer.microsoft.com/en-us/microsoft-edge/webview2/";

/// Title shown in the fallback window.
pub const HEADING: &str = "Microsoft Edge WebView2 Runtime is required";

/// Body copy explaining what is missing and how to proceed.
pub const MESSAGE: &str = "Emblem uses the Microsoft Edge WebView2 Runtime to display web pages. \
    Install the Evergreen Runtime from Microsoft, then reopen Emblem.";

#[cfg(windows)]
struct Wv2MissingView;

#[cfg(windows)]
impl Render for Wv2MissingView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(theme.chrome)
            .text_color(theme.ink)
            .p(px(32.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .max_w(px(460.))
                    .p(px(24.))
                    .rounded(px(10.))
                    .bg(theme.bar)
                    .border_1()
                    .border_color(theme.rule)
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(HEADING),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.ink_dim)
                            .child(MESSAGE),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .pt(px(4.))
                            .child(
                                div()
                                    .id("wv2-download")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .bg(theme.accent)
                                    .text_size(px(13.))
                                    .text_color(gpui::rgb(0xffffff))
                                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                                        trampoline::guard(|| {
                                            #[cfg(windows)]
                                            let _ok = crate::platform::sys::app::open_https_url(
                                                DOWNLOAD_URL,
                                            );
                                        });
                                    })
                                    .child("Download WebView2 Runtime"),
                            )
                            .child(
                                div()
                                    .id("wv2-quit")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(theme.rule)
                                    .text_size(px(13.))
                                    .text_color(theme.ink)
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        trampoline::guard(|| cx.quit());
                                    })
                                    .child("Quit"),
                            ),
                    ),
            )
    }
}

/// Opens the standalone "WebView2 Runtime missing" window.
#[cfg(windows)]
pub fn open(cx: &mut App) -> Result<(), String> {
    let bounds = Bounds::centered(None, size(px(560.), px(320.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Emblem".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        ..WindowOptions::default()
    };
    let handle = cx
        .open_window(options, |window, cx| {
            let _applied = crate::platform::sys::icon::apply_to_window(window);
            window.on_window_should_close(cx, |_, cx| {
                trampoline::guard(|| cx.quit());
                true
            });
            cx.new(|_| Wv2MissingView)
        })
        .map_err(|e| e.to_string())?;
    let _ = handle;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_url_is_microsoft_https_only() {
        assert!(DOWNLOAD_URL.starts_with("https://developer.microsoft.com/"));
        assert!(!HEADING.is_empty());
        assert!(!MESSAGE.is_empty());
    }
}
