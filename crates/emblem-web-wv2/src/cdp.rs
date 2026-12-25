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
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_11};
use windows::core::{HSTRING, Interface as _, PCWSTR};

use crate::wv;

/// Maximum child frames tracked per tab (matches `emblem-web-wk` R1 cap).
pub(crate) const MAX_FRAMES_PER_TAB: usize = 32;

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

/// Invokes a CDP method on `webview` or on a flattened OOPIF target session (`session_id`,
/// `ICoreWebView2_11::CallDevToolsProtocolMethodForSession`).
pub(crate) fn call_for_session(
    webview: &ICoreWebView2,
    session_id: Option<&str>,
    method: &str,
    params: &Value,
    done: impl FnOnce(Option<String>) + 'static,
) {
    let Some(sid) = session_id else {
        call(webview, method, params, done);
        return;
    };
    let Ok(wv11) = webview.cast::<ICoreWebView2_11>() else {
        done(None);
        return;
    };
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
    let s = HSTRING::from(sid);
    let m = HSTRING::from(method);
    let p = HSTRING::from(params.to_string());
    // SAFETY: invokes CDP session method on live `ICoreWebView2_11` with live wide strings and
    // guarded handler.
    if unsafe {
        wv11.CallDevToolsProtocolMethodForSession(
            PCWSTR::from_raw(s.as_ptr()),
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

/// Arguments for `eval_in_frame`.
pub(crate) struct EvalInFrameRequest<'a> {
    pub(crate) frame_id: &'a str,
    pub(crate) session_id: Option<&'a str>,
    pub(crate) world_name: &'static str,
    pub(crate) expression: String,
    pub(crate) user_gesture: bool,
    pub(crate) await_promise: bool,
}

/// Evaluates `expression` inside the named isolated world on `frame_id` (optionally inside an
/// OOPIF CDP session), passing the raw `Runtime.evaluate` JSON reply (or `None` on failure).
pub(crate) fn eval_in_frame(
    webview: &ICoreWebView2,
    req: EvalInFrameRequest<'_>,
    done: impl FnOnce(Option<String>) + 'static,
) {
    let finish: CdpCallback = Rc::new(RefCell::new(Some(Box::new(done))));
    let wv2 = webview.clone();
    let sid_owned = req.session_id.map(str::to_owned);
    let expression = req.expression;
    let user_gesture = req.user_gesture;
    let await_promise = req.await_promise;
    let finish1 = Rc::clone(&finish);
    call_for_session(
        webview,
        req.session_id,
        "Page.createIsolatedWorld",
        &json!({
            "frameId": req.frame_id,
            "worldName": req.world_name,
            "grantUniveralAccess": false
        }),
        move |world_json| {
            let ctx_id = world_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| v.get("executionContextId").and_then(Value::as_i64));
            let Some(ctx_id) = ctx_id else {
                if let Some(f) = finish1.borrow_mut().take() {
                    f(None);
                }
                return;
            };
            let finish2 = Rc::clone(&finish1);
            call_for_session(
                &wv2,
                sid_owned.as_deref(),
                "Runtime.evaluate",
                &json!({
                    "contextId": ctx_id,
                    "expression": expression,
                    "userGesture": user_gesture,
                    "awaitPromise": await_promise,
                    "returnByValue": true
                }),
                move |eval_json| {
                    if let Some(f) = finish2.borrow_mut().take() {
                        f(eval_json);
                    }
                },
            );
        },
    );
}

/// The main frame's loader id from a CDP `Page.getFrameTree` JSON reply: a new one per document.
pub(crate) fn main_loader_id(tree_json: &str) -> Option<String> {
    let root = serde_json::from_str::<Value>(tree_json).ok()?;
    let id = root.get("frameTree")?.get("frame")?.get("loaderId")?;
    Some(id.as_str()?.to_owned())
}

/// Parses a CDP `Page.getFrameTree` JSON reply into `(main_frame_id, child_frame_ids)` with
/// child frames capped at [`MAX_FRAMES_PER_TAB`].
pub(crate) fn collect_frame_tree(tree_json: &str) -> Option<(String, Vec<String>)> {
    fn walk_children(node: &Value, out: &mut Vec<String>) {
        let Some(children) = node.get("childFrames").and_then(Value::as_array) else {
            return;
        };
        for child in children {
            if out.len() >= MAX_FRAMES_PER_TAB {
                return;
            }
            if let Some(id) = child
                .get("frame")
                .and_then(|f| f.get("id"))
                .and_then(Value::as_str)
            {
                out.push(id.to_owned());
            }
            walk_children(child, out);
        }
    }

    let root = serde_json::from_str::<Value>(tree_json).ok()?;
    let tree = root.get("frameTree")?;
    let main_id = tree
        .get("frame")
        .and_then(|f| f.get("id"))
        .and_then(Value::as_str)?
        .to_owned();
    let mut children = Vec::new();
    walk_children(tree, &mut children);
    Some((main_id, children))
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

    #[test]
    fn the_main_document_has_its_own_id() {
        let tree = r#"{"frameTree":{"frame":{"id":"F","loaderId":"L"},"childFrames":[]}}"#;
        assert_eq!(main_loader_id(tree).as_deref(), Some("L"));
        assert_eq!(main_loader_id("{}"), None);
    }

    #[test]
    fn collect_frame_tree_walks_nested_children_and_caps_at_32() {
        let sample = json!({
            "frameTree": {
                "frame": { "id": "main-1" },
                "childFrames": [
                    {
                        "frame": { "id": "child-1" },
                        "childFrames": [
                            { "frame": { "id": "grandchild-1" } }
                        ]
                    },
                    { "frame": { "id": "child-2" } }
                ]
            }
        });
        let (main, children) = collect_frame_tree(&sample.to_string()).expect("valid frame tree");
        assert_eq!(main, "main-1");
        assert_eq!(children, vec!["child-1", "grandchild-1", "child-2"]);

        let many_children: Vec<Value> = (0..50)
            .map(|i| json!({ "frame": { "id": format!("c-{i}") } }))
            .collect();
        let big = json!({
            "frameTree": {
                "frame": { "id": "main-big" },
                "childFrames": many_children
            }
        });
        let (_, capped) = collect_frame_tree(&big.to_string()).expect("capped frame tree");
        assert_eq!(capped.len(), MAX_FRAMES_PER_TAB);
    }
}
