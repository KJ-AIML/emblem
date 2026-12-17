//! WebView2 CDP console and network diagnostics for Phase 2b (test worlds only).
//!
//! Subscribes to `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Log.entryAdded`,
//! `Network.requestWillBeSent`, `Network.responseReceived`, `Network.loadingFinished`, and
//! `Network.loadingFailed` via `ICoreWebView2::GetDevToolsProtocolEventReceiver` and forwards
//! parsed entries to the engine as `WebEvent::AgentConsole` / `WebEvent::AgentNetwork`.
//!
//! `fetch_network_body` invokes `Network.getRequestPostData` and/or `Network.getResponseBody`
//! strictly in test worlds.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use emblem_engine::WebEvent;
use emblem_engine::cmds::{
    AgentNetworkBodyKind, AgentStorageKind, AgentStorageOutput, ConsoleEntry, NetworkEntry,
    StorageEntry,
};
use emblem_primitives::TabId;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use webview2_com::{DevToolsProtocolEventReceivedEventHandler, take_pwstr};
use windows::core::{HSTRING, PCWSTR, PWSTR};

use crate::{Events, cdp, wv};

/// Subscribes to CDP `Runtime`, `Log`, and `Network` events on `webview` and enables those three
/// domains. Callers MUST invoke this only in test worlds (`world.is_test()`).
pub(crate) fn install_cdp_diag(
    webview: &ICoreWebView2,
    events: &Events,
    tab_getter: impl Fn() -> Option<TabId> + 'static,
) {
    let tab_getter = Rc::new(tab_getter);

    subscribe(webview, "Runtime.consoleAPICalled", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_console_api_called(&raw)
            {
                events(WebEvent::AgentConsole { tab, entry });
            }
        }
    });

    subscribe(webview, "Runtime.exceptionThrown", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_exception_thrown(&raw)
            {
                events(WebEvent::AgentConsole { tab, entry });
            }
        }
    });

    subscribe(webview, "Log.entryAdded", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_log_entry_added(&raw)
            {
                events(WebEvent::AgentConsole { tab, entry });
            }
        }
    });

    subscribe(webview, "Network.requestWillBeSent", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_request_will_be_sent(&raw)
            {
                events(WebEvent::AgentNetwork {
                    tab,
                    entry: Box::new(entry),
                });
            }
        }
    });

    subscribe(webview, "Network.responseReceived", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_response_received(&raw)
            {
                events(WebEvent::AgentNetwork {
                    tab,
                    entry: Box::new(entry),
                });
            }
        }
    });

    subscribe(webview, "Network.loadingFinished", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_loading_finished(&raw)
            {
                events(WebEvent::AgentNetwork {
                    tab,
                    entry: Box::new(entry),
                });
            }
        }
    });

    subscribe(webview, "Network.loadingFailed", {
        let events = Rc::clone(events);
        let tab_getter = Rc::clone(&tab_getter);
        move |raw| {
            if let Some(tab) = tab_getter()
                && let Some(entry) = parse_loading_failed(&raw)
            {
                events(WebEvent::AgentNetwork {
                    tab,
                    entry: Box::new(entry),
                });
            }
        }
    });

    cdp::call(webview, "Runtime.enable", &json!({}), |_| {});
    cdp::call(webview, "Log.enable", &json!({}), |_| {});
    cdp::call(
        webview,
        "Network.enable",
        &json!({
            "maxTotalBufferSize": 8 * 1024 * 1024,
            "maxResourceBufferSize": 512 * 1024,
            "maxPostDataSize": 256 * 1024
        }),
        |_| {},
    );
}

fn subscribe(webview: &ICoreWebView2, event_name: &str, on_json: impl Fn(String) + 'static) {
    let name = HSTRING::from(event_name);
    // SAFETY: obtains WebView2's CDP event receiver for a static CDP event name on a live view.
    let Ok(receiver) =
        (unsafe { webview.GetDevToolsProtocolEventReceiver(PCWSTR::from_raw(name.as_ptr())) })
    else {
        return;
    };
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_wv, args| {
        wv::guard(|| {
            let Some(args) = args else { return };
            let mut raw = PWSTR::null();
            // SAFETY: reads COM-allocated JSON event payload, freed by `take_pwstr`.
            if unsafe { args.ParameterObjectAsJson(&mut raw) }.is_ok() && !raw.is_null() {
                on_json(take_pwstr(raw));
            }
        });
        Ok(())
    }));
    let mut token = 0_i64;
    // SAFETY: attaches guarded CDP event handler on live receiver.
    let _ok = unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) };
}

type BodyDone = Rc<RefCell<Option<Box<dyn FnOnce(Result<String, String>)>>>>;

/// Fetches request post data and/or response body via CDP (`Network.getRequestPostData`,
/// `Network.getResponseBody`). Callers MUST invoke this only in test worlds.
pub(crate) fn fetch_network_body(
    webview: &ICoreWebView2,
    request_id: &str,
    kind: AgentNetworkBodyKind,
    max_bytes: usize,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let want_req = matches!(
        kind,
        AgentNetworkBodyKind::Request | AgentNetworkBodyKind::Both
    );
    let want_resp = matches!(
        kind,
        AgentNetworkBodyKind::Response | AgentNetworkBodyKind::Both
    );

    let done_slot: BodyDone = Rc::new(RefCell::new(Some(Box::new(done))));

    let finish =
        |slot: &BodyDone, req_body: Option<String>, resp_body: Option<String>, truncated: bool| {
            if let Some(cb) = slot.borrow_mut().take() {
                let payload = json!({
                    "request_body": req_body,
                    "response_body": resp_body,
                    "truncated": truncated,
                });
                cb(Ok(payload.to_string()));
            }
        };

    if want_req && want_resp {
        let wv2 = webview.clone();
        let req_id_owned = request_id.to_owned();
        let slot1 = Rc::clone(&done_slot);
        cdp::call(
            webview,
            "Network.getRequestPostData",
            &json!({ "requestId": request_id }),
            move |req_raw| {
                let (req_body, mut trunc) = parse_post_data(req_raw.as_deref(), max_bytes);
                let slot2 = Rc::clone(&slot1);
                cdp::call(
                    &wv2,
                    "Network.getResponseBody",
                    &json!({ "requestId": req_id_owned }),
                    move |resp_raw| {
                        let (resp_body, t2) = parse_response_body(resp_raw.as_deref(), max_bytes);
                        trunc = trunc || t2;
                        finish(&slot2, req_body, resp_body, trunc);
                    },
                );
            },
        );
    } else if want_req {
        let slot1 = Rc::clone(&done_slot);
        cdp::call(
            webview,
            "Network.getRequestPostData",
            &json!({ "requestId": request_id }),
            move |req_raw| {
                let (req_body, trunc) = parse_post_data(req_raw.as_deref(), max_bytes);
                finish(&slot1, req_body, None, trunc);
            },
        );
    } else if want_resp {
        let slot1 = Rc::clone(&done_slot);
        cdp::call(
            webview,
            "Network.getResponseBody",
            &json!({ "requestId": request_id }),
            move |resp_raw| {
                let (resp_body, trunc) = parse_response_body(resp_raw.as_deref(), max_bytes);
                finish(&slot1, None, resp_body, trunc);
            },
        );
    } else {
        finish(&done_slot, None, None, false);
    }
}

fn cap_string(mut s: String, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    (s, true)
}

fn parse_post_data(raw: Option<&str>, max_bytes: usize) -> (Option<String>, bool) {
    let Some(s) = raw else {
        return (None, false);
    };
    let Ok(v) = serde_json::from_str::<Value>(s) else {
        return (None, false);
    };
    let Some(post) = v.get("postData").and_then(Value::as_str) else {
        return (None, false);
    };
    let (capped, trunc) = cap_string(post.to_owned(), max_bytes);
    (Some(capped), trunc)
}

fn parse_response_body(raw: Option<&str>, max_bytes: usize) -> (Option<String>, bool) {
    let Some(s) = raw else {
        return (None, false);
    };
    let Ok(v) = serde_json::from_str::<Value>(s) else {
        return (None, false);
    };
    let Some(body) = v.get("body").and_then(Value::as_str) else {
        return (None, false);
    };
    let base64_encoded = v
        .get("base64Encoded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = if base64_encoded {
        format!("[base64: {} bytes]", body.len())
    } else {
        body.to_owned()
    };
    let (capped, trunc) = cap_string(text, max_bytes);
    (Some(capped), trunc)
}

/// Inspects cookies (`Network.getCookies`), `localStorage`, `sessionStorage`, or IndexedDB
/// database names on WebView2 (Phase 2e, test worlds only). Cookie values are ALWAYS redacted to
/// `"•••"`.
pub(crate) fn collect_storage(
    webview: &ICoreWebView2,
    kind: AgentStorageKind,
    key: Option<String>,
    script: String,
    current_url: Option<String>,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    if kind == AgentStorageKind::Cookies {
        let params = match &current_url {
            Some(u) => json!({ "urls": [u] }),
            None => json!({}),
        };
        let origin = current_url;
        cdp::call(webview, "Network.getCookies", &params, move |raw| {
            let Some(s) = raw else {
                done(Err("Network.getCookies failed".to_owned()));
                return;
            };
            let out = parse_cdp_cookies(&s, origin, key.as_deref());
            match serde_json::to_string(&out) {
                Ok(text) => done(Ok(text)),
                Err(e) => done(Err(format!("serialize cookies: {e}"))),
            }
        });
        return;
    }

    let expr = format!("(async () => {{ {script} }})()");
    let wv2 = webview.clone();
    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_raw| {
        let frame_id = tree_raw
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| {
                v.get("frameTree")
                    .and_then(|ft| ft.get("frame"))
                    .and_then(|f| f.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let Some(fid) = frame_id else {
            done(Err("could not locate main frame for storage".to_owned()));
            return;
        };
        cdp::eval_in_frame(
            &wv2,
            cdp::EvalInFrameRequest {
                frame_id: &fid,
                session_id: None,
                world_name: "Emblem",
                expression: expr,
                user_gesture: false,
                await_promise: true,
            },
            move |eval_raw| {
                let Some(s) = eval_raw else {
                    done(Err("storage eval failed".to_owned()));
                    return;
                };
                match cdp::extract_string_result(&s, emblem_engine::cmds::MAX_SNAPSHOT_EVAL_UNITS) {
                    Some(text) => done(Ok(text)),
                    None => done(Err("storage eval returned non-string".to_owned())),
                }
            },
        );
    });
}

pub(crate) fn parse_cdp_cookies(
    raw: &str,
    origin: Option<String>,
    filter_key: Option<&str>,
) -> AgentStorageOutput {
    let mut entries = Vec::new();
    let mut total = 0_usize;
    if let Ok(v) = serde_json::from_str::<Value>(raw)
        && let Some(arr) = v.get("cookies").and_then(Value::as_array)
    {
        for c in arr {
            let Some(name) = c.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(fk) = filter_key
                && fk != name
            {
                continue;
            }
            total += 1;
            if entries.len() >= 200 {
                continue;
            }
            let val_len = c.get("value").and_then(Value::as_str).map(str::len);
            let expires_ms = c
                .get("expires")
                .and_then(Value::as_f64)
                .filter(|&e| e > 0.0)
                .and_then(|e| non_neg_f64_to_u64(e * 1000.0));
            entries.push(StorageEntry {
                name: name.to_owned(),
                value: Some(emblem_primitives::redact::REDACTED.to_owned()),
                value_len: val_len,
                domain: c.get("domain").and_then(Value::as_str).map(str::to_owned),
                path: c.get("path").and_then(Value::as_str).map(str::to_owned),
                secure: c.get("secure").and_then(Value::as_bool),
                http_only: c.get("httpOnly").and_then(Value::as_bool),
                same_site: c.get("sameSite").and_then(Value::as_str).map(str::to_owned),
                expires_ms,
                version: None,
            });
        }
    }
    AgentStorageOutput {
        kind: AgentStorageKind::Cookies,
        origin,
        truncated: total > entries.len(),
        entries,
        total,
    }
}

// ---- CDP JSON parsers -------------------------------------------------------------------------

pub(crate) fn parse_console_api_called(raw: &str) -> Option<ConsoleEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let level = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("log")
        .to_owned();
    let args = v
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(format_remote_object)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let (url, line, column, stack) = parse_stack_trace(v.get("stackTrace"));
    let timestamp_ms = cdp_timestamp_ms(v.get("timestamp"));
    Some(ConsoleEntry {
        seq: 0,
        level,
        text: args,
        source: Some("console".to_owned()),
        url,
        line,
        column,
        stack,
        timestamp_ms,
    })
}

pub(crate) fn parse_exception_thrown(raw: &str) -> Option<ConsoleEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let details = v.get("exceptionDetails")?;
    let mut text = details
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("Uncaught exception")
        .to_owned();
    if let Some(desc) = details
        .get("exception")
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        && !desc.is_empty()
    {
        text = desc.to_owned();
    }
    let (st_url, st_line, st_col, stack) = parse_stack_trace(details.get("stackTrace"));
    let url = details
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(st_url);
    let line = details
        .get("lineNumber")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n.saturating_add(1)).ok())
        .or(st_line);
    let column = details
        .get("columnNumber")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n.saturating_add(1)).ok())
        .or(st_col);
    let timestamp_ms = cdp_timestamp_ms(v.get("timestamp"));
    Some(ConsoleEntry {
        seq: 0,
        level: "error".to_owned(),
        text,
        source: Some("exception".to_owned()),
        url,
        line,
        column,
        stack,
        timestamp_ms,
    })
}

pub(crate) fn parse_log_entry_added(raw: &str) -> Option<ConsoleEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let entry = v.get("entry")?;
    let level = entry
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .to_owned();
    let text = entry
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let source = entry
        .get("source")
        .and_then(Value::as_str)
        .map(|s| format!("log:{s}"))
        .or_else(|| Some("log".to_owned()));
    let url = entry
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let line = entry
        .get("lineNumber")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n.saturating_add(1)).ok());
    let (_, _, _, stack) = parse_stack_trace(entry.get("stackTrace"));
    let timestamp_ms = cdp_timestamp_ms(entry.get("timestamp"));
    Some(ConsoleEntry {
        seq: 0,
        level,
        text,
        source,
        url,
        line,
        column: None,
        stack,
        timestamp_ms,
    })
}

pub(crate) fn parse_request_will_be_sent(raw: &str) -> Option<NetworkEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let id = v.get("requestId").and_then(Value::as_str)?.to_owned();
    let req = v.get("request")?;
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_owned();
    let url = req
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let resource_type = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("Other")
        .to_owned();
    let request_headers = parse_headers_map(req.get("headers"));
    let started_ms = cdp_wall_time_ms(v.get("wallTime"));
    Some(NetworkEntry {
        seq: 0,
        id,
        method,
        url,
        resource_type,
        status: None,
        status_text: None,
        mime_type: None,
        request_headers,
        response_headers: Vec::new(),
        encoded_data_length: None,
        duration_ms: None,
        failed: false,
        error_text: None,
        blocked_reason: None,
        cors_error: None,
        from_cache: false,
        started_ms,
        source: "cdp".to_owned(),
        shim_request_body: None,
        shim_response_body: None,
    })
}

pub(crate) fn parse_response_received(raw: &str) -> Option<NetworkEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let id = v.get("requestId").and_then(Value::as_str)?.to_owned();
    let resp = v.get("response")?;
    let url = resp
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let resource_type = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let status = resp
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok());
    let status_text = resp
        .get("statusText")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mime_type = resp
        .get("mimeType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let response_headers = parse_headers_map(resp.get("headers"));
    let encoded_data_length = resp
        .get("encodedDataLength")
        .and_then(Value::as_f64)
        .and_then(non_neg_f64_to_u64);
    let from_cache = resp
        .get("fromDiskCache")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || resp
            .get("fromServiceWorker")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let failed = status.is_some_and(|s| s >= 400);
    Some(NetworkEntry {
        seq: 0,
        id,
        method: String::new(),
        url,
        resource_type,
        status,
        status_text,
        mime_type,
        request_headers: Vec::new(),
        response_headers,
        encoded_data_length,
        duration_ms: None,
        failed,
        error_text: None,
        blocked_reason: None,
        cors_error: None,
        from_cache,
        started_ms: 0,
        source: "cdp".to_owned(),
        shim_request_body: None,
        shim_response_body: None,
    })
}

pub(crate) fn parse_loading_finished(raw: &str) -> Option<NetworkEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let id = v.get("requestId").and_then(Value::as_str)?.to_owned();
    let encoded_data_length = v
        .get("encodedDataLength")
        .and_then(Value::as_f64)
        .and_then(non_neg_f64_to_u64);
    Some(NetworkEntry {
        seq: 0,
        id,
        method: String::new(),
        url: String::new(),
        resource_type: String::new(),
        status: None,
        status_text: None,
        mime_type: None,
        request_headers: Vec::new(),
        response_headers: Vec::new(),
        encoded_data_length,
        duration_ms: None,
        failed: false,
        error_text: None,
        blocked_reason: None,
        cors_error: None,
        from_cache: false,
        started_ms: 0,
        source: "cdp".to_owned(),
        shim_request_body: None,
        shim_response_body: None,
    })
}

pub(crate) fn parse_loading_failed(raw: &str) -> Option<NetworkEntry> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let id = v.get("requestId").and_then(Value::as_str)?.to_owned();
    let resource_type = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let error_text = v
        .get("errorText")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let blocked_reason = v
        .get("blockedReason")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cors_error = v
        .get("corsErrorStatus")
        .and_then(|c| c.get("corsError"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(NetworkEntry {
        seq: 0,
        id,
        method: String::new(),
        url: String::new(),
        resource_type,
        status: None,
        status_text: None,
        mime_type: None,
        request_headers: Vec::new(),
        response_headers: Vec::new(),
        encoded_data_length: None,
        duration_ms: None,
        failed: true,
        error_text,
        blocked_reason,
        cors_error,
        from_cache: false,
        started_ms: 0,
        source: "cdp".to_owned(),
        shim_request_body: None,
        shim_response_body: None,
    })
}

fn format_remote_object(obj: &Value) -> String {
    if let Some(s) = obj.get("value").and_then(Value::as_str) {
        return s.to_owned();
    }
    if let Some(v) = obj.get("value")
        && !v.is_null()
    {
        return v.to_string();
    }
    if let Some(desc) = obj.get("description").and_then(Value::as_str) {
        return desc.to_owned();
    }
    obj.get("type")
        .and_then(Value::as_str)
        .unwrap_or("undefined")
        .to_owned()
}

fn parse_stack_trace(
    st: Option<&Value>,
) -> (Option<String>, Option<u32>, Option<u32>, Option<String>) {
    let Some(frames) = st
        .and_then(|s| s.get("callFrames"))
        .and_then(Value::as_array)
    else {
        return (None, None, None, None);
    };
    let first = frames.first();
    let url = first
        .and_then(|f| f.get("url"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let line = first
        .and_then(|f| f.get("lineNumber"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n.saturating_add(1)).ok());
    let col = first
        .and_then(|f| f.get("columnNumber"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n.saturating_add(1)).ok());
    let summary: Vec<String> = frames
        .iter()
        .take(8)
        .map(|f| {
            let fn_name = f
                .get("functionName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("(anonymous)");
            let f_url = f.get("url").and_then(Value::as_str).unwrap_or("");
            let f_line = f
                .get("lineNumber")
                .and_then(Value::as_u64)
                .map_or(0, |n| n.saturating_add(1));
            format!("{fn_name} ({f_url}:{f_line})")
        })
        .collect();
    let stack = if summary.is_empty() {
        None
    } else {
        Some(summary.join("\n"))
    };
    (url, line, col, stack)
}

fn parse_headers_map(val: Option<&Value>) -> Vec<(String, String)> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Vec::new();
    };
    obj.iter()
        .map(|(k, v)| {
            let s = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            (k.clone(), s)
        })
        .collect()
}

fn non_neg_f64_to_u64(n: f64) -> Option<u64> {
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let rounded = n.floor();
    // Avoid `as` casts (`as_conversions = "deny"`): format integer part and parse.
    let s = format!("{rounded:.0}");
    s.parse::<u64>().ok()
}

fn cdp_timestamp_ms(v: Option<&Value>) -> u64 {
    let Some(val) = v else { return 0 };
    if let Some(u) = val.as_u64() {
        return u;
    }
    val.as_f64()
        .and_then(|f| {
            if f > 1e11 {
                non_neg_f64_to_u64(f)
            } else {
                non_neg_f64_to_u64(f * 1000.0)
            }
        })
        .unwrap_or(0)
}

fn cdp_wall_time_ms(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_f64)
        .and_then(|f| non_neg_f64_to_u64(f * 1000.0))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_console_exception_and_log_events() {
        let c = parse_console_api_called(
            r#"{"type":"warning","args":[{"type":"string","value":"hello"},{"type":"number","value":42}],"timestamp":1700000000000,"stackTrace":{"callFrames":[{"functionName":"save","url":"http://127.0.0.1/app.js","lineNumber":9,"columnNumber":3}]}}"#,
        )
        .unwrap();
        assert_eq!(c.level, "warning");
        assert_eq!(c.text, "hello 42");
        assert_eq!(c.line, Some(10));
        assert_eq!(c.column, Some(4));

        let ex = parse_exception_thrown(
            r#"{"timestamp":1700000001000,"exceptionDetails":{"text":"Uncaught","url":"http://127.0.0.1/app.js","lineNumber":20,"columnNumber":1,"exception":{"description":"TypeError: boom"}}}"#,
        )
        .unwrap();
        assert_eq!(ex.level, "error");
        assert_eq!(ex.text, "TypeError: boom");
        assert_eq!(ex.line, Some(21));

        let l = parse_log_entry_added(
            r#"{"entry":{"source":"network","level":"error","text":"Failed to load resource: 422","url":"http://127.0.0.1/api","lineNumber":0,"timestamp":1700000002000}}"#,
        )
        .unwrap();
        assert_eq!(l.level, "error");
        assert_eq!(l.source.as_deref(), Some("log:network"));
    }

    #[test]
    fn parses_network_lifecycle_and_cors_failure() {
        let req = parse_request_will_be_sent(
            r#"{"requestId":"100.1","type":"Fetch","wallTime":1700000000.5,"request":{"method":"POST","url":"http://127.0.0.1/save","headers":{"Authorization":"Bearer secret"}}}"#,
        )
        .unwrap();
        assert_eq!(req.id, "100.1");
        assert_eq!(req.method, "POST");
        assert_eq!(req.resource_type, "Fetch");

        let resp = parse_response_received(
            r#"{"requestId":"100.1","type":"Fetch","response":{"url":"http://127.0.0.1/save","status":422,"statusText":"Unprocessable","mimeType":"application/json","headers":{"Set-Cookie":"sid=1"},"encodedDataLength":128}}"#,
        )
        .unwrap();
        assert_eq!(resp.status, Some(422));
        assert!(resp.failed);

        let fail = parse_loading_failed(
            r#"{"requestId":"100.2","type":"XHR","errorText":"net::ERR_FAILED","blockedReason":"origin","corsErrorStatus":{"corsError":"MissingAllowOriginHeader"}}"#,
        )
        .unwrap();
        assert!(fail.failed);
        assert_eq!(fail.blocked_reason.as_deref(), Some("origin"));
        assert_eq!(fail.cors_error.as_deref(), Some("MissingAllowOriginHeader"));
    }
}
