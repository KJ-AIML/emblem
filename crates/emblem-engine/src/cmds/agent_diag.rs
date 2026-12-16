//! Bounded per-tab and engine-wide diagnostic ring buffers for Phase 2 (`agent.consoleMessages`,
//! `agent.networkRequests`, `agent.networkRequest`, R1).
//!
//! Every ingested console message and network record is redacted on write using
//! `emblem_primitives::redact` so sensitive headers (`Authorization`, `Cookie`, `Set-Cookie`,
//! `Proxy-Authorization`), sensitive URL query parameters, and token-looking strings (JWTs,
//! Bearer/Basic credentials, API keys, long base64) never enter the cache unredacted.

use std::collections::{BTreeMap, VecDeque};

use emblem_primitives::TabId;
use emblem_primitives::redact::{redact_headers, redact_tokens, redact_url};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Maximum console entries retained per tab.
pub const MAX_CONSOLE_PER_TAB: usize = 500;
/// Maximum UTF-8 bytes of console entries retained per tab (512 KiB, R1).
pub const MAX_CONSOLE_BYTES_PER_TAB: usize = 512 * 1024;
/// Maximum UTF-8 bytes of console entries retained across all tabs (8 MiB, R1).
pub const MAX_CONSOLE_BYTES_TOTAL: usize = 8 * 1024 * 1024;

/// Maximum network entries retained per tab.
pub const MAX_NETWORK_PER_TAB: usize = 500;
/// Maximum UTF-8 bytes of network entries retained per tab (512 KiB, R1).
pub const MAX_NETWORK_BYTES_PER_TAB: usize = 512 * 1024;
/// Maximum UTF-8 bytes of network entries retained across all tabs (8 MiB, R1).
pub const MAX_NETWORK_BYTES_TOTAL: usize = 8 * 1024 * 1024;

/// Default maximum bytes returned for a single request/response body.
pub const DEFAULT_BODY_MAX_BYTES: usize = 64 * 1024;
/// Hard ceiling on bytes returned for a single request/response body (256 KiB).
pub const HARD_BODY_MAX_BYTES: usize = 256 * 1024;

/// One captured console or browser log entry (already redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConsoleEntry {
    /// Monotonic sequence number within the tab (usable as `since`).
    #[serde(default)]
    pub seq: u64,
    /// Severity level (`log`, `info`, `warning`, `error`, `debug`, `trace`).
    pub level: String,
    /// Redacted message text.
    pub text: String,
    /// Origin of the entry (`console`, `exception`, `log`, `shim`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Redacted script or document URL, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 1-based line number, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// 1-based column number, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// Redacted stack trace summary, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    /// Timestamp in epoch milliseconds (0 if unavailable).
    #[serde(default)]
    pub timestamp_ms: u64,
}

impl ConsoleEntry {
    fn byte_len(&self) -> usize {
        self.level
            .len()
            .saturating_add(self.text.len())
            .saturating_add(self.source.as_ref().map_or(0, String::len))
            .saturating_add(self.url.as_ref().map_or(0, String::len))
            .saturating_add(self.stack.as_ref().map_or(0, String::len))
            .saturating_add(48)
    }

    fn redacted(mut self) -> Self {
        self.text = redact_tokens(&self.text);
        self.url = self.url.as_deref().map(redact_url);
        self.stack = self.stack.as_deref().map(redact_tokens);
        self
    }
}

/// One captured network request/response record (headers and URL already redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkEntry {
    /// Monotonic sequence number within the tab (usable as `since`).
    #[serde(default)]
    pub seq: u64,
    /// Engine-assigned request id (CDP `requestId` on Windows; synthetic id on macOS).
    pub id: String,
    /// HTTP method (`GET`, `POST`, ...).
    pub method: String,
    /// Redacted request URL.
    pub url: String,
    /// Resource type (`Document`, `XHR`, `Fetch`, `Script`, `Stylesheet`, `Image`, `Other`, ...).
    #[serde(default)]
    pub resource_type: String,
    /// HTTP status code, once a response was received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// HTTP status text, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_text: Option<String>,
    /// MIME type, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Redacted request headers.
    #[serde(default)]
    pub request_headers: Vec<(String, String)>,
    /// Redacted response headers.
    #[serde(default)]
    pub response_headers: Vec<(String, String)>,
    /// Encoded transfer size in bytes, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoded_data_length: Option<u64>,
    /// Duration in milliseconds, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Whether the request failed or returned an HTTP 4xx/5xx error.
    #[serde(default)]
    pub failed: bool,
    /// Network-layer error text (e.g. `net::ERR_FAILED`, `net::ERR_BLOCKED_BY_CLIENT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
    /// Blocked reason (e.g. `csp`, `mixed-content`, `origin`, `inspector`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// CORS failure reason, if any (CDP `corsErrorStatus.corsError`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cors_error: Option<String>,
    /// Whether served from disk/memory cache.
    #[serde(default)]
    pub from_cache: bool,
    /// Start timestamp in epoch milliseconds (0 if unavailable).
    #[serde(default)]
    pub started_ms: u64,
    /// Capture source (`cdp`, `resource-timing`, `navigation`, `shim`).
    #[serde(default)]
    pub source: String,
    /// Redacted request body captured by the opt-in macOS page-world shim (Phase 2d), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_request_body: Option<String>,
    /// Redacted response body captured by the opt-in macOS page-world shim (Phase 2d), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_response_body: Option<String>,
}

impl NetworkEntry {
    fn byte_len(&self) -> usize {
        let req_h: usize = self
            .request_headers
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()))
            .sum();
        let resp_h: usize = self
            .response_headers
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()))
            .sum();
        self.id
            .len()
            .saturating_add(self.method.len())
            .saturating_add(self.url.len())
            .saturating_add(self.resource_type.len())
            .saturating_add(self.status_text.as_ref().map_or(0, String::len))
            .saturating_add(self.mime_type.as_ref().map_or(0, String::len))
            .saturating_add(req_h)
            .saturating_add(resp_h)
            .saturating_add(self.error_text.as_ref().map_or(0, String::len))
            .saturating_add(self.blocked_reason.as_ref().map_or(0, String::len))
            .saturating_add(self.cors_error.as_ref().map_or(0, String::len))
            .saturating_add(self.source.len())
            .saturating_add(self.shim_request_body.as_ref().map_or(0, String::len))
            .saturating_add(self.shim_response_body.as_ref().map_or(0, String::len))
            .saturating_add(96)
    }

    fn redacted(mut self) -> Self {
        self.url = redact_url(&self.url);
        self.request_headers = redact_headers(self.request_headers);
        self.response_headers = redact_headers(self.response_headers);
        self.error_text = self.error_text.as_deref().map(redact_tokens);
        self.shim_request_body = self.shim_request_body.as_deref().map(redact_tokens);
        self.shim_response_body = self.shim_response_body.as_deref().map(redact_tokens);
        self
    }

    /// Merges newer lifecycle fields (e.g. `responseReceived`, `loadingFinished`, `loadingFailed`)
    /// into an existing record with the same `id`.
    fn merge_from(&mut self, incoming: NetworkEntry) {
        if !incoming.method.is_empty() {
            self.method = incoming.method;
        }
        if !incoming.url.is_empty() {
            self.url = incoming.url;
        }
        if !incoming.resource_type.is_empty() {
            self.resource_type = incoming.resource_type;
        }
        if incoming.status.is_some() {
            self.status = incoming.status;
        }
        if incoming.status_text.is_some() {
            self.status_text = incoming.status_text;
        }
        if incoming.mime_type.is_some() {
            self.mime_type = incoming.mime_type;
        }
        if !incoming.request_headers.is_empty() {
            self.request_headers = incoming.request_headers;
        }
        if !incoming.response_headers.is_empty() {
            self.response_headers = incoming.response_headers;
        }
        if incoming.encoded_data_length.is_some() {
            self.encoded_data_length = incoming.encoded_data_length;
        }
        if incoming.duration_ms.is_some() {
            self.duration_ms = incoming.duration_ms;
        }
        if incoming.failed || self.status.is_some_and(|s| s >= 400) {
            self.failed = true;
        }
        if incoming.error_text.is_some() {
            self.error_text = incoming.error_text;
        }
        if incoming.blocked_reason.is_some() {
            self.blocked_reason = incoming.blocked_reason;
        }
        if incoming.cors_error.is_some() {
            self.cors_error = incoming.cors_error;
        }
        if incoming.from_cache {
            self.from_cache = true;
        }
        if self.started_ms == 0 && incoming.started_ms > 0 {
            self.started_ms = incoming.started_ms;
        }
        if !incoming.source.is_empty() {
            self.source = incoming.source;
        }
        if incoming.shim_request_body.is_some() {
            self.shim_request_body = incoming.shim_request_body;
        }
        if incoming.shim_response_body.is_some() {
            self.shim_response_body = incoming.shim_response_body;
        }
    }
}

/// Compact summary row returned by `agent.networkRequests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkRequestSummary {
    pub seq: u64,
    pub id: String,
    pub method: String,
    pub url: String,
    pub resource_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoded_data_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cors_error: Option<String>,
    pub source: String,
}

impl From<&NetworkEntry> for NetworkRequestSummary {
    fn from(e: &NetworkEntry) -> Self {
        Self {
            seq: e.seq,
            id: e.id.clone(),
            method: e.method.clone(),
            url: e.url.clone(),
            resource_type: e.resource_type.clone(),
            status: e.status,
            encoded_data_length: e.encoded_data_length,
            duration_ms: e.duration_ms,
            failed: e.failed,
            error_text: e.error_text.clone(),
            blocked_reason: e.blocked_reason.clone(),
            cors_error: e.cors_error.clone(),
            source: e.source.clone(),
        }
    }
}

/// Filter options for `agent.networkRequests`.
#[derive(Debug, Default, Clone)]
pub struct NetworkFilter<'a> {
    pub url_contains: Option<&'a str>,
    pub status: Option<u16>,
    pub resource_type: Option<&'a str>,
    pub failed_only: bool,
    pub method: Option<&'a str>,
    pub since: Option<u64>,
}

#[derive(Debug, Default)]
struct ConsoleTabRing {
    entries: VecDeque<ConsoleEntry>,
    bytes: usize,
    next_seq: u64,
    last_touch: u64,
}

impl ConsoleTabRing {
    fn pop_oldest(&mut self) -> usize {
        if let Some(old) = self.entries.pop_front() {
            let b = old.byte_len();
            self.bytes = self.bytes.saturating_sub(b);
            b
        } else {
            0
        }
    }
}

#[derive(Debug, Default)]
struct NetworkTabRing {
    entries: VecDeque<NetworkEntry>,
    bytes: usize,
    next_seq: u64,
    last_touch: u64,
}

impl NetworkTabRing {
    fn pop_oldest(&mut self) -> usize {
        if let Some(old) = self.entries.pop_front() {
            let b = old.byte_len();
            self.bytes = self.bytes.saturating_sub(b);
            b
        } else {
            0
        }
    }
}

/// Bounded engine-wide console + network diagnostic caches (R1).
#[derive(Debug, Default)]
pub struct AgentDiagCache {
    console_tabs: BTreeMap<TabId, ConsoleTabRing>,
    console_total_bytes: usize,
    network_tabs: BTreeMap<TabId, NetworkTabRing>,
    network_total_bytes: usize,
    touch_seq: u64,
}

impl AgentDiagCache {
    /// Appends a console entry for `tab`, redacting it and enforcing per-tab + engine-wide caps.
    pub fn push_console(&mut self, tab: TabId, entry: ConsoleEntry) {
        let mut entry = entry.redacted();
        self.touch_seq = self.touch_seq.saturating_add(1);
        let touch = self.touch_seq;

        let ring = self.console_tabs.entry(tab).or_default();
        ring.next_seq = ring.next_seq.saturating_add(1);
        entry.seq = ring.next_seq;
        ring.last_touch = touch;

        let added = entry.byte_len();
        if added > MAX_CONSOLE_BYTES_PER_TAB {
            // Single entry exceeds the entire per-tab budget; truncate its text/stack.
            let budget = MAX_CONSOLE_BYTES_PER_TAB / 2;
            truncate_utf8(&mut entry.text, budget);
            if let Some(ref mut s) = entry.stack {
                truncate_utf8(s, budget / 2);
            }
        }
        let added = entry.byte_len();
        ring.entries.push_back(entry);
        ring.bytes = ring.bytes.saturating_add(added);
        self.console_total_bytes = self.console_total_bytes.saturating_add(added);

        while ring.entries.len() > MAX_CONSOLE_PER_TAB
            || (ring.bytes > MAX_CONSOLE_BYTES_PER_TAB && ring.entries.len() > 1)
        {
            let freed = ring.pop_oldest();
            self.console_total_bytes = self.console_total_bytes.saturating_sub(freed);
        }

        // Engine-wide byte cap: evict least-recently-touched other tabs first.
        while self.console_total_bytes > MAX_CONSOLE_BYTES_TOTAL {
            let victim = self
                .console_tabs
                .iter()
                .filter(|(t, _)| **t != tab)
                .min_by_key(|(_, r)| r.last_touch)
                .map(|(t, _)| *t);
            if let Some(v) = victim {
                if let Some(removed) = self.console_tabs.remove(&v) {
                    self.console_total_bytes =
                        self.console_total_bytes.saturating_sub(removed.bytes);
                }
            } else {
                break;
            }
        }
    }

    /// Inserts or merges a network entry for `tab`, redacting it and enforcing per-tab +
    /// engine-wide byte caps.
    pub fn upsert_network(&mut self, tab: TabId, entry: NetworkEntry) {
        let mut entry = entry.redacted();
        if entry.status.is_some_and(|s| s >= 400) {
            entry.failed = true;
        }
        self.touch_seq = self.touch_seq.saturating_add(1);
        let touch = self.touch_seq;

        let ring = self.network_tabs.entry(tab).or_default();
        ring.last_touch = touch;

        // If an entry with the same `id` already exists in this tab's ring, merge in place.
        if let Some(existing) = ring.entries.iter_mut().rev().find(|e| e.id == entry.id) {
            let before = existing.byte_len();
            existing.merge_from(entry);
            let after = existing.byte_len();
            if after >= before {
                let delta = after - before;
                ring.bytes = ring.bytes.saturating_add(delta);
                self.network_total_bytes = self.network_total_bytes.saturating_add(delta);
            } else {
                let delta = before - after;
                ring.bytes = ring.bytes.saturating_sub(delta);
                self.network_total_bytes = self.network_total_bytes.saturating_sub(delta);
            }
        } else {
            ring.next_seq = ring.next_seq.saturating_add(1);
            entry.seq = ring.next_seq;
            let added = entry.byte_len();
            ring.entries.push_back(entry);
            ring.bytes = ring.bytes.saturating_add(added);
            self.network_total_bytes = self.network_total_bytes.saturating_add(added);
        }

        while ring.entries.len() > MAX_NETWORK_PER_TAB
            || (ring.bytes > MAX_NETWORK_BYTES_PER_TAB && ring.entries.len() > 1)
        {
            let freed = ring.pop_oldest();
            self.network_total_bytes = self.network_total_bytes.saturating_sub(freed);
        }

        while self.network_total_bytes > MAX_NETWORK_BYTES_TOTAL {
            let victim = self
                .network_tabs
                .iter()
                .filter(|(t, _)| **t != tab)
                .min_by_key(|(_, r)| r.last_touch)
                .map(|(t, _)| *t);
            if let Some(v) = victim {
                if let Some(removed) = self.network_tabs.remove(&v) {
                    self.network_total_bytes =
                        self.network_total_bytes.saturating_sub(removed.bytes);
                }
            } else {
                break;
            }
        }
    }

    /// Queries console entries for `tab`.
    pub fn console_messages(
        &self,
        tab: TabId,
        level: Option<&str>,
        since: Option<u64>,
        limit: usize,
    ) -> (Vec<ConsoleEntry>, usize, bool) {
        let Some(ring) = self.console_tabs.get(&tab) else {
            return (Vec::new(), 0, false);
        };
        let filtered: Vec<&ConsoleEntry> = ring
            .entries
            .iter()
            .filter(|e| since.is_none_or(|s| e.seq > s))
            .filter(|e| level.is_none_or(|l| e.level.eq_ignore_ascii_case(l)))
            .collect();
        let total = filtered.len();
        let truncated = total > limit;
        let skip = total.saturating_sub(limit);
        let out = filtered.into_iter().skip(skip).cloned().collect();
        (out, total, truncated)
    }

    /// Queries network summaries for `tab`.
    pub fn network_requests(
        &self,
        tab: TabId,
        filter: &NetworkFilter<'_>,
        limit: usize,
    ) -> (Vec<NetworkRequestSummary>, usize, bool) {
        let Some(ring) = self.network_tabs.get(&tab) else {
            return (Vec::new(), 0, false);
        };
        let filtered: Vec<&NetworkEntry> = ring
            .entries
            .iter()
            .filter(|e| filter.since.is_none_or(|s| e.seq > s))
            .filter(|e| !filter.failed_only || e.failed)
            .filter(|e| filter.status.is_none_or(|st| e.status == Some(st)))
            .filter(|e| {
                filter
                    .method
                    .is_none_or(|m| e.method.eq_ignore_ascii_case(m))
            })
            .filter(|e| {
                filter
                    .resource_type
                    .is_none_or(|rt| e.resource_type.eq_ignore_ascii_case(rt))
            })
            .filter(|e| {
                filter.url_contains.is_none_or(|sub| {
                    e.url
                        .to_ascii_lowercase()
                        .contains(&sub.to_ascii_lowercase())
                })
            })
            .collect();
        let total = filtered.len();
        let truncated = total > limit;
        let skip = total.saturating_sub(limit);
        let out = filtered
            .into_iter()
            .skip(skip)
            .map(NetworkRequestSummary::from)
            .collect();
        (out, total, truncated)
    }

    /// Looks up a full network entry by `request_id` for `tab`.
    pub fn network_request(&self, tab: TabId, request_id: &str) -> Option<NetworkEntry> {
        self.network_tabs
            .get(&tab)?
            .entries
            .iter()
            .rev()
            .find(|e| e.id == request_id)
            .cloned()
    }

    /// Looks up a full network entry by its monotonic `seq` for `tab`.
    pub fn network_request_by_seq(&self, tab: TabId, seq: u64) -> Option<NetworkEntry> {
        self.network_tabs
            .get(&tab)?
            .entries
            .iter()
            .rev()
            .find(|e| e.seq == seq)
            .cloned()
    }

    /// Drops all diagnostic entries for `tab` (called on tab close or renderer crash).
    pub fn remove_tab(&mut self, tab: TabId) {
        if let Some(r) = self.console_tabs.remove(&tab) {
            self.console_total_bytes = self.console_total_bytes.saturating_sub(r.bytes);
        }
        if let Some(r) = self.network_tabs.remove(&tab) {
            self.network_total_bytes = self.network_total_bytes.saturating_sub(r.bytes);
        }
    }

    /// Clears all diagnostic entries across all tabs (called on profile switch).
    pub fn clear(&mut self) {
        self.console_tabs.clear();
        self.console_total_bytes = 0;
        self.network_tabs.clear();
        self.network_total_bytes = 0;
    }

    /// Current total retained bytes across console buffers (for tests).
    #[cfg(test)]
    pub fn console_total_bytes(&self) -> usize {
        self.console_total_bytes
    }

    /// Current total retained bytes across network buffers (for tests).
    #[cfg(test)]
    pub fn network_total_bytes(&self) -> usize {
        self.network_total_bytes
    }
}

fn truncate_utf8(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

/// Serializes an `AgentStorageOutput` to JSON (used by `emblem-web-wk` without adding a direct
/// `serde_json` dependency).
pub fn serialize_storage_output(out: &super::AgentStorageOutput) -> String {
    serde_json::to_string(out).unwrap_or_else(|_| {
        r#"{"kind":"cookies","entries":[],"total":0,"truncated":false}"#.to_owned()
    })
}

/// Parses the JSON array returned by the macOS WebKit Resource Timing collector into
/// `NetworkEntry` records (Phase 2c).
pub fn parse_resource_timing_json(raw: &str) -> Vec<NetworkEntry> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(url) = item.get("url").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        let idx = item
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let initiator = item
            .get("initiator")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("other");
        let resource_type = match initiator.to_ascii_lowercase().as_str() {
            "fetch" => "Fetch",
            "xmlhttprequest" => "XHR",
            "script" => "Script",
            "link" | "css" => "Stylesheet",
            "img" | "image" => "Image",
            "iframe" | "navigation" => "Document",
            "font" => "Font",
            _ => "Other",
        }
        .to_owned();
        let duration_ms = item.get("duration_ms").and_then(serde_json::Value::as_u64);
        let transfer = item
            .get("transfer_size")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let encoded = item
            .get("encoded_size")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let encoded_data_length = if transfer > 0 {
            Some(transfer)
        } else if encoded > 0 {
            Some(encoded)
        } else {
            None
        };
        let status = item
            .get("status")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u16::try_from(n).ok());
        let started_ms = item
            .get("start_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        out.push(NetworkEntry {
            seq: 0,
            id: format!("wk-rt-{idx}"),
            method: "GET".to_owned(),
            url: url.to_owned(),
            resource_type,
            status,
            status_text: None,
            mime_type: None,
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            encoded_data_length,
            duration_ms,
            failed: status.is_some_and(|s| s >= 400),
            error_text: None,
            blocked_reason: None,
            cors_error: None,
            from_cache: transfer == 0 && encoded > 0,
            started_ms,
            source: "resource-timing".to_owned(),
            shim_request_body: None,
            shim_response_body: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::redact::REDACTED;

    fn tab(n: u64) -> TabId {
        TabId(n)
    }

    #[test]
    fn console_ring_redacts_on_ingest_and_enforces_per_tab_and_total_caps() {
        let mut cache = AgentDiagCache::default();
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        cache.push_console(
            tab(1),
            ConsoleEntry {
                seq: 0,
                level: "error".into(),
                text: format!("auth failed: Bearer supersecret12345 {jwt}"),
                source: Some("console".into()),
                url: Some("https://app.test/x?access_token=abc".into()),
                line: Some(12),
                column: Some(4),
                stack: None,
                timestamp_ms: 1,
            },
        );
        let (msgs, total, truncated) = cache.console_messages(tab(1), None, None, 50);
        assert_eq!(total, 1);
        assert!(!truncated);
        assert!(!msgs[0].text.contains("supersecret12345"));
        assert!(!msgs[0].text.contains("eyJhbGci"));
        assert!(msgs[0].text.contains(REDACTED));
        assert_eq!(
            msgs[0].url.as_deref(),
            Some("https://app.test/x?access_token=•••")
        );

        // Per-tab byte cap (512 KiB): pushing 10 × 100 KiB entries keeps total <= 512 KiB.
        for i in 0..10 {
            cache.push_console(
                tab(2),
                ConsoleEntry {
                    seq: 0,
                    level: "log".into(),
                    text: format!("entry-{i}-{}", "a".repeat(100 * 1024)),
                    source: None,
                    url: None,
                    line: None,
                    column: None,
                    stack: None,
                    timestamp_ms: i,
                },
            );
        }
        assert!(cache.console_tabs[&tab(2)].bytes <= MAX_CONSOLE_BYTES_PER_TAB);

        // Engine-wide 8 MiB cap across 20 tabs.
        for t in 10..30 {
            for _ in 0..5 {
                cache.push_console(
                    tab(t),
                    ConsoleEntry {
                        seq: 0,
                        level: "log".into(),
                        text: "b".repeat(100 * 1024),
                        source: None,
                        url: None,
                        line: None,
                        column: None,
                        stack: None,
                        timestamp_ms: t,
                    },
                );
            }
        }
        assert!(cache.console_total_bytes() <= MAX_CONSOLE_BYTES_TOTAL);
    }

    #[test]
    fn network_ring_merges_lifecycle_redacts_headers_and_filters() {
        let mut cache = AgentDiagCache::default();
        cache.upsert_network(
            tab(1),
            NetworkEntry {
                seq: 0,
                id: "req-1".into(),
                method: "POST".into(),
                url: "https://api.test/save?api_key=secret123&page=1".into(),
                resource_type: "Fetch".into(),
                status: None,
                status_text: None,
                mime_type: None,
                request_headers: vec![
                    ("Authorization".into(), "Bearer supersecret123".into()),
                    ("Content-Type".into(), "application/json".into()),
                ],
                response_headers: Vec::new(),
                encoded_data_length: None,
                duration_ms: None,
                failed: false,
                error_text: None,
                blocked_reason: None,
                cors_error: None,
                from_cache: false,
                started_ms: 100,
                source: "cdp".into(),
                shim_request_body: None,
                shim_response_body: None,
            },
        );
        // Merge response + failure (CORS).
        cache.upsert_network(
            tab(1),
            NetworkEntry {
                seq: 0,
                id: "req-1".into(),
                method: String::new(),
                url: String::new(),
                resource_type: String::new(),
                status: Some(403),
                status_text: Some("Forbidden".into()),
                mime_type: Some("application/json".into()),
                request_headers: Vec::new(),
                response_headers: vec![("Set-Cookie".into(), "sid=topsecret".into())],
                encoded_data_length: Some(128),
                duration_ms: Some(42),
                failed: true,
                error_text: Some("net::ERR_FAILED".into()),
                blocked_reason: Some("origin".into()),
                cors_error: Some("MissingAllowOriginHeader".into()),
                from_cache: false,
                started_ms: 0,
                source: "cdp".into(),
                shim_request_body: None,
                shim_response_body: None,
            },
        );

        let full = cache.network_request(tab(1), "req-1").unwrap();
        assert_eq!(full.url, "https://api.test/save?api_key=•••&page=1");
        assert_eq!(full.request_headers[0].1, REDACTED);
        assert_eq!(full.request_headers[1].1, "application/json");
        assert_eq!(full.response_headers[0].1, REDACTED);
        assert_eq!(full.cors_error.as_deref(), Some("MissingAllowOriginHeader"));
        assert!(full.failed);

        let (rows, total, _) = cache.network_requests(
            tab(1),
            &NetworkFilter {
                failed_only: true,
                method: Some("post"),
                ..Default::default()
            },
            50,
        );
        assert_eq!(total, 1);
        assert_eq!(rows[0].id, "req-1");
        assert_eq!(rows[0].status, Some(403));

        // Engine-wide 8 MiB network cap across 20 tabs.
        for t in 10..30 {
            for j in 0..5 {
                cache.upsert_network(
                    tab(t),
                    NetworkEntry {
                        seq: 0,
                        id: format!("r-{t}-{j}"),
                        method: "GET".into(),
                        url: format!("https://example.test/{}", "x".repeat(100 * 1024)),
                        resource_type: "Fetch".into(),
                        status: Some(200),
                        status_text: None,
                        mime_type: None,
                        request_headers: Vec::new(),
                        response_headers: Vec::new(),
                        encoded_data_length: None,
                        duration_ms: None,
                        failed: false,
                        error_text: None,
                        blocked_reason: None,
                        cors_error: None,
                        from_cache: false,
                        started_ms: 0,
                        source: "cdp".into(),
                        shim_request_body: None,
                        shim_response_body: None,
                    },
                );
            }
        }
        assert!(cache.network_total_bytes() <= MAX_NETWORK_BYTES_TOTAL);
    }
}
