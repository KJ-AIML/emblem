//! Shared Chromium DevTools Protocol (CDP) helpers for `emblem-web-wv2`.
//!
//! Runs small, bounded scripts inside per-request isolated execution contexts
//! (`Page.createIsolatedWorld` + `Runtime.evaluate`) so Emblem can inspect DOM metadata (icon
//! links, scroll position, video elements for PiP) without injecting anything into the page's main
//! world or letting page scripts observe or spoof Emblem's state (R4, R5).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Value, json};
use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use windows::core::{HSTRING, PCWSTR};

use crate::wv;

type CdpCallback = Rc<RefCell<Option<Box<dyn FnOnce(Option<String>)>>>>;

/// Invokes a CDP method on `webview` and passes the raw JSON result (or `None` on COM/CDP error)
/// once to `done` on the UI thread inside `wv::guard` (R5).
pub(crate) fn call(
    webview: &ICoreWebView2,
    method: &str,
    params: &Value,
    done: impl FnOnce(Option<String>) + 'static,
) {
    let slot: CdpCallback = Rc::new(RefCell::new(Some(Box::new(done))));
    let slot_cb = Rc::clone(&slot);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, json| {
        wv::guard(|| {
            let Some(f) = slot_cb.borrow_mut().take() else {
                return;
            };
            if res.is_ok() {
                f(Some(json));
            } else {
                f(None);
            }
        });
        Ok(())
    }));
    let m = HSTRING::from(method);
    let p = HSTRING::from(params.to_string());
    // SAFETY: invokes CDP method on live `ICoreWebView2` with live wide strings and guarded handler.
    if unsafe {
        webview.CallDevToolsProtocolMethod(
            PCWSTR::from_raw(m.as_ptr()),
            PCWSTR::from_raw(p.as_ptr()),
            &handler,
        )
    }
    .is_err()
        && let Some(f) = slot.borrow_mut().take()
    {
        f(None);
    }
}

/// Evaluates `expression` inside a fresh isolated world named `world_name` on `webview`'s main
/// frame, passing the raw `Runtime.evaluate` JSON reply (or `None` on failure) once to `done`.
pub(crate) fn eval_isolated(
    webview: &ICoreWebView2,
    world_name: &'static str,
    expression: String,
    user_gesture: bool,
    await_promise: bool,
    done: impl FnOnce(Option<String>) + 'static,
) {
    let finish: CdpCallback = Rc::new(RefCell::new(Some(Box::new(done))));
    let send = |slot: &CdpCallback, val: Option<String>| {
        if let Some(f) = slot.borrow_mut().take() {
            f(val);
        }
    };

    let wv1 = webview.clone();
    let finish1 = Rc::clone(&finish);
    call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let frame_id = tree_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| {
                v.get("frameTree")
                    .and_then(|ft| ft.get("frame"))
                    .and_then(|f| f.get("id"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            });
        let Some(frame_id) = frame_id else {
            send(&finish1, None);
            return;
        };

        let wv2 = wv1.clone();
        let finish2 = Rc::clone(&finish1);
        call(
            &wv1,
            "Page.createIsolatedWorld",
            &json!({
                "frameId": frame_id,
                "worldName": world_name,
                "grantUniveralAccess": false
            }),
            move |world_json| {
                let ctx_id = world_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| v.get("executionContextId").and_then(Value::as_i64));
                let Some(ctx_id) = ctx_id else {
                    send(&finish2, None);
                    return;
                };

                let finish3 = Rc::clone(&finish2);
                call(
                    &wv2,
                    "Runtime.evaluate",
                    &json!({
                        "contextId": ctx_id,
                        "expression": expression,
                        "userGesture": user_gesture,
                        "awaitPromise": await_promise,
                        "returnByValue": true
                    }),
                    move |eval_json| {
                        send(&finish3, eval_json);
                    },
                );
            },
        );
    });
}

/// Extracts a bounded string value from a CDP `Runtime.evaluate` JSON reply, returning `None` if
/// the script threw an exception, returned a non-string, or exceeded `max_units` UTF-16 code units.
pub(crate) fn extract_string_result(raw_json: &str, max_units: usize) -> Option<String> {
    let val = serde_json::from_str::<Value>(raw_json).ok()?;
    if val.get("exceptionDetails").is_some() {
        return None;
    }
    let text = val
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(Value::as_str)?;
    if text.encode_utf16().count() > max_units {
        return None;
    }
    Some(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_string_result_enforces_bounds_and_rejects_exceptions() {
        assert_eq!(
            extract_string_result(r#"{"result":{"type":"string","value":"hello"}}"#, 16),
            Some("hello".to_owned())
        );
        assert_eq!(
            extract_string_result(
                r#"{"result":{"type":"string","value":"hello"},"exceptionDetails":{}}"#,
                16
            ),
            None
        );
        assert_eq!(
            extract_string_result(r#"{"result":{"type":"number","value":42}}"#, 16),
            None
        );
        assert_eq!(
            extract_string_result(r#"{"result":{"type":"string","value":"toolong"}}"#, 4),
            None
        );
        assert_eq!(extract_string_result("not-json", 16), None);
    }
}
