//! Picture in picture on Windows via Chromium DevTools Protocol in an isolated script world
//! (F9, `Effect::PictureInPicture`, `WebEvent::PipResult`, `WebEvent::PipChanged`).
//!
//! Runs the same 5-word video-selection and toggle script as `emblem-web-wk::pip` inside a
//! per-request isolated execution context (`Page.createIsolatedWorld`), invoked with
//! `Runtime.evaluate({ userGesture: true, awaitPromise: true, returnByValue: true })` so
//! `HTMLVideoElement.requestPictureInPicture()` receives transient user activation without
//! injecting anything into pages that are never asked.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use emblem_engine::PipAnswer;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    take_pwstr,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::wv;

/// Name of the isolated CDP script world used for Emblem PiP requests.
pub(crate) const WORLD_NAME: &str = "emblem-pip";

/// Name of the isolated-world-only CDP binding that reports `leavepictureinpicture`.
pub(crate) const LEAVE_BINDING: &str = "__emblemPipLeave";

/// Maximum UTF-16 units accepted for the five-word answer (`started`/`stopped`/`none`/`denied`/`error`).
const MAX_WORD_UNITS: usize = 16;

/// Builds the async IIFE evaluated inside the isolated world (`only_start`: `true` for
/// `float_on_leave`, `false` for `Ctrl+Shift+P` toggle).
pub(crate) fn script_for(only_start: bool) -> String {
    let only = if only_start { "true" } else { "false" };
    format!(
        r#"(async (onlyStart) => {{
  const MAX_VIDEOS = 200;
  const notifyLeft = () => {{
    try {{
      if (typeof globalThis.{LEAVE_BINDING} === 'function') {{
        globalThis.{LEAVE_BINDING}('false');
      }}
    }} catch (e) {{}}
  }};
  const watch = (v) => {{
    try {{
      if (v.__emblemPipLeft) {{
        v.removeEventListener('leavepictureinpicture', v.__emblemPipLeft);
      }}
      const left = () => {{
        if (document.pictureInPictureElement === v) {{ return; }}
        v.removeEventListener('leavepictureinpicture', left);
        delete v.__emblemPipLeft;
        notifyLeft();
      }};
      v.__emblemPipLeft = left;
      v.addEventListener('leavepictureinpicture', left);
    }} catch (e) {{}}
  }};
  try {{
    const floating = document.pictureInPictureElement;
    if (floating) {{
      if (!onlyStart) {{
        try {{ await document.exitPictureInPicture(); }} catch (e) {{ return 'error'; }}
        return 'stopped';
      }}
      watch(floating);
      return 'started';
    }}
    const videos = document.getElementsByTagName('video');
    let best = null, bestArea = 0;
    for (let i = 0; i < MAX_VIDEOS; i++) {{
      const v = videos[i];
      if (!v) {{ break; }}
      if (v.paused || v.ended || v.readyState < 2 || !v.videoWidth || v.disablePictureInPicture) {{
        continue;
      }}
      const r = v.getBoundingClientRect();
      const area = r.width * r.height;
      if (!(r.width > 0 && r.height > 0 && Number.isFinite(area))) {{ continue; }}
      if (area > bestArea) {{ best = v; bestArea = area; }}
    }}
    if (!best) {{ return 'none'; }}
    let req;
    try {{ req = best.requestPictureInPicture(); }} catch (e) {{ return 'error'; }}
    try {{ await req; }} catch (e) {{ return 'denied'; }}
    watch(best);
    return 'started';
  }} catch (e) {{
    return 'error';
  }}
}})({only})"#
    )
}

/// Parses the JSON reply from CDP `Runtime.evaluate` into one of the five fixed [`PipAnswer`] words.
pub(crate) fn parse_eval_answer(raw_json: &str) -> PipAnswer {
    let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
        return PipAnswer::Error;
    };
    if val.get("exceptionDetails").is_some() {
        return PipAnswer::Error;
    }
    let Some(word) = val
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(Value::as_str)
    else {
        return PipAnswer::Error;
    };
    if word.encode_utf16().count() > MAX_WORD_UNITS {
        return PipAnswer::Error;
    }
    PipAnswer::from_word(word)
}

/// Parses a `Runtime.bindingCalled` CDP event JSON payload; returns `true` only when it is our
/// exact isolated-world leave notification (`name == LEAVE_BINDING && payload == "false"`).
pub(crate) fn is_leave_binding_event(raw_json: &str) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
        return false;
    };
    val.get("name").and_then(Value::as_str) == Some(LEAVE_BINDING)
        && val.get("payload").and_then(Value::as_str) == Some("false")
}

/// Registers the `Runtime.bindingCalled` CDP receiver on `webview` so our isolated-world
/// `leavepictureinpicture` listener notifies `on_leave` on the UI thread inside `wv::guard`.
pub(crate) fn register_leave_receiver(webview: &ICoreWebView2, on_leave: impl Fn() + 'static) {
    // SAFETY: obtains WebView2's CDP event receiver for `Runtime.bindingCalled`.
    let Ok(receiver) =
        (unsafe { webview.GetDevToolsProtocolEventReceiver(w!("Runtime.bindingCalled")) })
    else {
        return;
    };
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_wv, args| {
        wv::guard(|| {
            let Some(args) = args else { return };
            let mut raw = PWSTR::null();
            // SAFETY: reads JSON event payload allocated with `CoTaskMemAlloc`, freed by `take_pwstr`.
            if unsafe { args.ParameterObjectAsJson(&mut raw) }.is_ok() && !raw.is_null() {
                let text = take_pwstr(raw);
                if is_leave_binding_event(&text) {
                    on_leave();
                }
            }
        });
        Ok(())
    }));
    let mut token = 0_i64;
    // SAFETY: attaches guarded CDP event handler on live receiver.
    let _ok = unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) };
}

type CdpCallback = Rc<RefCell<Option<Box<dyn FnOnce(Option<String>)>>>>;
type PipCallback = Rc<RefCell<Option<Box<dyn FnOnce(PipAnswer)>>>>;

fn call_cdp(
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

/// Runs `expression` via CDP `Runtime.evaluate` with `userGesture: true` (fire-and-forget, used
/// only by `WvEngine::eval_with_gesture_for_test` in test worlds, R9).
pub(crate) fn eval_with_gesture_fire_and_forget(webview: &ICoreWebView2, expression: &str) {
    call_cdp(
        webview,
        "Runtime.evaluate",
        &json!({
            "expression": expression,
            "userGesture": true,
            "awaitPromise": true
        }),
        |_| {},
    );
}

/// Runs a PiP toggle / start-only request in an isolated CDP world on `webview`'s main frame and
/// delivers one of the five fixed [`PipAnswer`] words to `done` on the UI thread.
pub(crate) fn request(
    webview: &ICoreWebView2,
    only_start: bool,
    done: impl FnOnce(PipAnswer) + 'static,
) {
    let finish: PipCallback = Rc::new(RefCell::new(Some(Box::new(done))));
    let send = |slot: &PipCallback, ans: PipAnswer| {
        if let Some(f) = slot.borrow_mut().take() {
            f(ans);
        }
    };

    let wv1 = webview.clone();
    let finish1 = Rc::clone(&finish);
    call_cdp(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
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
            send(&finish1, PipAnswer::Error);
            return;
        };

        let wv2 = wv1.clone();
        let finish2 = Rc::clone(&finish1);
        call_cdp(
            &wv1,
            "Page.createIsolatedWorld",
            &json!({
                "frameId": frame_id,
                "worldName": WORLD_NAME,
                "grantUniveralAccess": false
            }),
            move |world_json| {
                let ctx_id = world_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| v.get("executionContextId").and_then(Value::as_i64));
                let Some(ctx_id) = ctx_id else {
                    send(&finish2, PipAnswer::Error);
                    return;
                };

                let wv3 = wv2.clone();
                let finish3 = Rc::clone(&finish2);
                // Bind `LEAVE_BINDING` exclusively inside this isolated execution context so page
                // scripts can never see or forge it.
                call_cdp(
                    &wv2,
                    "Runtime.addBinding",
                    &json!({
                        "name": LEAVE_BINDING,
                        "executionContextId": ctx_id
                    }),
                    move |_| {
                        let expr = script_for(only_start);
                        call_cdp(
                            &wv3,
                            "Runtime.evaluate",
                            &json!({
                                "contextId": ctx_id,
                                "expression": expr,
                                "userGesture": true,
                                "awaitPromise": true,
                                "returnByValue": true
                            }),
                            move |eval_json| {
                                let ans = eval_json
                                    .as_deref()
                                    .map_or(PipAnswer::Error, parse_eval_answer);
                                send(&finish3, ans);
                            },
                        );
                    },
                );
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_eval_answer_maps_five_words_and_rejects_noise() {
        assert_eq!(
            parse_eval_answer(r#"{"result":{"type":"string","value":"started"}}"#),
            PipAnswer::Started
        );
        assert_eq!(
            parse_eval_answer(r#"{"result":{"type":"string","value":"stopped"}}"#),
            PipAnswer::Stopped
        );
        assert_eq!(
            parse_eval_answer(r#"{"result":{"type":"string","value":"none"}}"#),
            PipAnswer::NoVideo
        );
        assert_eq!(
            parse_eval_answer(r#"{"result":{"type":"string","value":"denied"}}"#),
            PipAnswer::Denied
        );
        assert_eq!(
            parse_eval_answer(r#"{"result":{"type":"string","value":"error"}}"#),
            PipAnswer::Error
        );
        assert_eq!(
            parse_eval_answer(r#"{"result":{"type":"string","value":"arbitrary"}}"#),
            PipAnswer::Error
        );
        assert_eq!(
            parse_eval_answer(
                r#"{"result":{"type":"string","value":"started"},"exceptionDetails":{}}"#
            ),
            PipAnswer::Error
        );
        assert_eq!(parse_eval_answer("not-json"), PipAnswer::Error);
    }

    #[test]
    fn leave_binding_event_checks_exact_name_and_payload() {
        assert!(is_leave_binding_event(
            r#"{"name":"__emblemPipLeave","payload":"false","executionContextId":4}"#
        ));
        assert!(!is_leave_binding_event(
            r#"{"name":"__emblemPipLeave","payload":"true"}"#
        ));
        assert!(!is_leave_binding_event(
            r#"{"name":"other","payload":"false"}"#
        ));
        assert!(!is_leave_binding_event("bad"));
    }
}
