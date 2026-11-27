//! macOS Safari version placeholder on Windows (WebView2 provides its own version/user agent).

/// Always `None` on Windows (`emblem-web-wv2` supplies the WebView2 runtime version directly).
pub fn version() -> Option<String> {
    None
}
