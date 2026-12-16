//! macOS public-API network collector for `emblem-mcp` v2 Phase 2c (test worlds only).
//!
//! Uses only public WebKit/Foundation APIs (zero SPI):
//! 1. `WKNavigationResponse` → `NSHTTPURLResponse` (`statusCode`, `MIMEType`, `allHeaderFields`)
//!    for the main document response headers (`source = "navigation"`).
//! 2. Isolated-world `performance.getEntriesByType('resource')` on `didFinishNavigation:` for
//!    subresource URLs, timings, transfer/encoded sizes, and `responseStatus` when exposed by
//!    WebKit (`source = "resource-timing"`).
//!
//! Capability flags (`agent_network_bodies = false`, `agent_console_native = false` on macOS)
//! continue to state plainly that public WKWebView API cannot read subresource bodies or native
//! console output.

#![allow(unsafe_code)]

use block2::RcBlock;
use emblem_engine::WebEvent;
use emblem_engine::cmds::{NetworkEntry, agent_diag::parse_resource_timing_json};
use emblem_primitives::TabId;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSError, NSHTTPURLResponse, NSString};
use objc2_web_kit::{WKContentWorld, WKWebView};

use crate::{eval, wk};

/// Read-only isolated-world script harvesting up to 200 Resource Timing entries.
pub(crate) const RESOURCE_TIMING_SCRIPT: &str = r#"(() => {
  if (!window.performance || typeof performance.getEntriesByType !== 'function') return '[]';
  const list = performance.getEntriesByType('resource') || [];
  const out = [];
  const start = list.length > 200 ? list.length - 200 : 0;
  for (let i = start; i < list.length; i++) {
    const e = list[i];
    const url = String(e.name || '');
    if (!url || url.length > 2048) continue;
    out.push({
      index: i,
      url: url,
      initiator: String(e.initiatorType || 'other'),
      duration_ms: Math.max(0, Math.round(Number(e.duration) || 0)),
      transfer_size: Math.max(0, Math.round(Number(e.transferSize) || 0)),
      encoded_size: Math.max(0, Math.round(Number(e.encodedBodySize) || 0)),
      status: typeof e.responseStatus === 'number' && e.responseStatus > 0 ? Math.round(e.responseStatus) : null,
      start_ms: Math.max(0, Math.round((Number(performance.timeOrigin) || 0) + (Number(e.startTime) || 0)))
    });
  }
  return JSON.stringify(out);
})()"#;

/// Maximum UTF-16 units accepted from `RESOURCE_TIMING_SCRIPT` (R1).
const MAX_ANSWER_UNITS: usize = 128 * 1024;

/// Builds a `NetworkEntry` for the main document from a public `NSHTTPURLResponse`.
pub(crate) fn main_doc_entry(resp: &NSHTTPURLResponse, seq: u64) -> NetworkEntry {
    let url = resp
        .URL()
        .and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let status_code = resp.statusCode();
    let status = u16::try_from(status_code).ok();
    let mime_type = resp.MIMEType().map(|s| s.to_string());
    let expected_len = resp.expectedContentLength();
    let encoded_data_length = u64::try_from(expected_len).ok();

    let mut response_headers = Vec::new();
    let fields = resp.allHeaderFields();
    let (keys, values) = fields.to_vecs();
    for (k, v) in keys.into_iter().zip(values) {
        if let (Some(ks), Some(vs)) = (k.downcast_ref::<NSString>(), v.downcast_ref::<NSString>()) {
            response_headers.push((ks.to_string(), vs.to_string()));
        }
    }

    NetworkEntry {
        seq: 0,
        id: format!("wk-nav-{seq}"),
        method: "GET".to_owned(),
        url,
        resource_type: "Document".to_owned(),
        status,
        status_text: None,
        mime_type,
        request_headers: Vec::new(),
        response_headers,
        encoded_data_length,
        duration_ms: None,
        failed: status.is_some_and(|s| s >= 400),
        error_text: None,
        blocked_reason: None,
        cors_error: None,
        from_cache: false,
        started_ms: 0,
        source: "navigation".to_owned(),
        shim_request_body: None,
        shim_response_body: None,
    }
}

/// Runs `RESOURCE_TIMING_SCRIPT` in `world` on `web`'s main frame and emits each parsed entry as
/// `WebEvent::AgentNetwork` into `events`.
pub(crate) fn collect_resource_timing(
    web: &WKWebView,
    world: &WKContentWorld,
    tab: TabId,
    events: crate::Events,
) {
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            if !error.is_null() {
                return;
            }
            // SAFETY: WebKit hands an owned-for-the-call Objective-C object on the main thread.
            let Ok(text) = eval::result_text(unsafe { result.as_ref() }, MAX_ANSWER_UNITS) else {
                return;
            };
            for entry in parse_resource_timing_json(&text) {
                events(WebEvent::AgentNetwork {
                    tab,
                    entry: Box::new(entry),
                });
            }
        });
    });
    let js = NSString::from_str(RESOURCE_TIMING_SCRIPT);
    // SAFETY: invokes public `evaluateJavaScript:inFrame:inContentWorld:completionHandler:` on
    // the main thread with a guarded completion block.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &js,
            None,
            world,
            Some(&done),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_resource_timing_entries() {
        let raw = r#"[
            {"index":0,"url":"http://127.0.0.1/app.js","initiator":"script","duration_ms":14,"transfer_size":4096,"encoded_size":3800,"status":200,"start_ms":1700000000000},
            {"index":1,"url":"http://127.0.0.1/api/save","initiator":"fetch","duration_ms":22,"transfer_size":0,"encoded_size":256,"status":422,"start_ms":1700000000050}
        ]"#;
        let entries = parse_resource_timing_json(raw);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "wk-rt-0");
        assert_eq!(entries[0].resource_type, "Script");
        assert_eq!(entries[0].encoded_data_length, Some(4096));
        assert_eq!(entries[0].duration_ms, Some(14));
        assert_eq!(entries[0].status, Some(200));
        assert!(!entries[0].failed);
        assert_eq!(entries[0].source, "resource-timing");

        assert_eq!(entries[1].resource_type, "Fetch");
        assert_eq!(entries[1].status, Some(422));
        assert!(entries[1].failed);
        assert!(entries[1].from_cache);
    }
}
