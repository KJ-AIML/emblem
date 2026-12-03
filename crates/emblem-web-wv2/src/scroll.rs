//! Sleeping-tab scroll position capture and restore on Windows (G-08, ADR-001 §4).
//!
//! WebView2 has no `WKWebView.interactionState` back/forward deserialization (`session_state:
//! false`), so on sleep (`Effect::DestroyView { snapshot: true }`) `emblem-web-wv2` captures the
//! page's scroll offset in an isolated CDP script world (`cdp::eval_isolated`, without injecting
//! anything at document start) before destroying the retiring view, and restores `(x, y)` once
//! when `Effect::RestoreView` finishes loading the sleeping tab's URL.

#![allow(unsafe_code)]

use serde_json::Value;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

use crate::cdp;

/// Isolated CDP script world name for sleeping-tab scroll capture/restore.
pub(crate) const WORLD_NAME: &str = "emblem-scroll";

/// Maximum accepted scroll coordinate in CSS pixels (sanity cap).
pub(crate) const MAX_SCROLL_COORD: i32 = 10_000_000;

/// Read-only DOM script reading `[scrollX, scrollY]` in the isolated world.
pub(crate) const READ_SCROLL_SCRIPT: &str = r#"(() => JSON.stringify([Math.round(window.scrollX || 0), Math.round(window.scrollY || 0)]))()"#;

/// Maximum UTF-16 units accepted for the serialized `[x, y]` reply.
const MAX_REPLY_UNITS: usize = 64;

/// Saved CSS-pixel scroll offset for a sleeping tab (`Nap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScrollPos {
    pub(crate) x: i32,
    pub(crate) y: i32,
}

impl ScrollPos {
    pub(crate) fn new(x: i32, y: i32) -> Option<Self> {
        let clamped_x = x.clamp(0, MAX_SCROLL_COORD);
        let clamped_y = y.clamp(0, MAX_SCROLL_COORD);
        (clamped_x > 0 || clamped_y > 0).then_some(Self {
            x: clamped_x,
            y: clamped_y,
        })
    }
}

/// Parses a CDP `Runtime.evaluate` reply from [`READ_SCROLL_SCRIPT`]. Returns `None` if `(0, 0)`
/// or malformed.
pub(crate) fn parse_eval_scroll(raw_json: &str) -> Option<ScrollPos> {
    let text = cdp::extract_string_result(raw_json, MAX_REPLY_UNITS)?;
    let arr: Vec<Value> = serde_json::from_str(&text).ok()?;
    if arr.len() != 2 {
        return None;
    }
    let x = i32::try_from(arr[0].as_i64()?).ok()?;
    let y = i32::try_from(arr[1].as_i64()?).ok()?;
    ScrollPos::new(x, y)
}

/// Builds the isolated-world scroll-restore script using instant scroll behavior so CSS
/// `scroll-behavior: smooth` never delays or animates wake restoration.
pub(crate) fn restore_script(pos: ScrollPos) -> String {
    let x = pos.x.clamp(0, MAX_SCROLL_COORD);
    let y = pos.y.clamp(0, MAX_SCROLL_COORD);
    format!(
        "(() => {{ document.documentElement.offsetHeight; window.scrollTo({{ left: {x}, top: {y}, behavior: 'instant' }}); return 'ok'; }})()"
    )
}

/// Reads the current scroll position of `webview`'s main frame in an isolated CDP world.
pub(crate) fn read_isolated(
    webview: &ICoreWebView2,
    done: impl FnOnce(Option<ScrollPos>) + 'static,
) {
    cdp::eval_isolated(
        webview,
        WORLD_NAME,
        READ_SCROLL_SCRIPT.to_owned(),
        false,
        false,
        move |raw_json| {
            let pos = raw_json.as_deref().and_then(parse_eval_scroll);
            done(pos);
        },
    );
}

/// Restores `pos` on `webview`'s main frame in an isolated CDP world and notifies `done` once
/// complete.
pub(crate) fn restore_isolated(
    webview: &ICoreWebView2,
    pos: ScrollPos,
    done: impl FnOnce() + 'static,
) {
    cdp::eval_isolated(
        webview,
        WORLD_NAME,
        restore_script(pos),
        false,
        false,
        move |_| done(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_eval_scroll_accepts_positive_offsets_and_skips_origin_or_noise() {
        assert_eq!(
            parse_eval_scroll(r#"{"result":{"type":"string","value":"[120,600]"}}"#),
            Some(ScrollPos { x: 120, y: 600 })
        );
        // Zero scroll needs no restore script.
        assert_eq!(
            parse_eval_scroll(r#"{"result":{"type":"string","value":"[0,0]"}}"#),
            None
        );
        // Negative scroll clamps cleanly to 0; out-of-range oversized clamps to MAX_SCROLL_COORD.
        assert_eq!(
            parse_eval_scroll(r#"{"result":{"type":"string","value":"[-10,250]"}}"#),
            Some(ScrollPos { x: 0, y: 250 })
        );
        assert_eq!(
            parse_eval_scroll(r#"{"result":{"type":"string","value":"[0,99999999]"}}"#),
            Some(ScrollPos {
                x: 0,
                y: MAX_SCROLL_COORD
            })
        );
        // Exceptions / malformed payloads fail closed to None.
        assert_eq!(
            parse_eval_scroll(
                r#"{"result":{"type":"string","value":"[0,600]"},"exceptionDetails":{}}"#
            ),
            None
        );
        assert_eq!(
            parse_eval_scroll(r#"{"result":{"type":"string","value":"[1]"}}"#),
            None
        );
        assert_eq!(parse_eval_scroll("not-json"), None);
    }

    #[test]
    fn restore_script_uses_instant_scroll_and_bounded_ints() {
        let script = restore_script(ScrollPos { x: 48, y: 900 });
        assert!(script.contains("left: 48, top: 900, behavior: 'instant'"));
        assert!(!script.contains("eval("));
    }
}
