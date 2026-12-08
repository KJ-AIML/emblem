//! The icon-link collector on Windows (F1, G-11, mirrors `emblem-web-wk::collect`).
//!
//! When a non-private page finishes loading (`NavigationCompleted`, or once on `AdoptView` if the
//! page already finished while pending), a read-only script evaluated in an isolated CDP script
//! world (`cdp::eval_isolated`) collects all `<link rel="…icon…">` and Apple touch-icon elements
//! (up to `icons::MAX_LINKS` = 16) and emits `WebEvent::IconLinks`.
//!
//! - Private tabs are never queried (R4).
//! - All length caps match `emblem-web-wk::collect` and `emblem_domain::icons::report_from_json`
//!   so memory and IPC payloads stay strictly bounded (R1).
//! - If CDP evaluation fails (e.g. page navigated away or runtime rejected the call), callers may
//!   optionally fall back to `ICoreWebView2_15::FaviconUri`.

#![allow(unsafe_code)]

use emblem_domain::{IconLink, icons};
use emblem_engine::WebEvent;
use emblem_primitives::{SiteUrl, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_15};
use webview2_com::take_pwstr;
use windows::core::{Interface, PWSTR};

use crate::cdp;

/// Isolated CDP script world name for icon collection.
pub(crate) const WORLD_NAME: &str = "emblem-icons";

/// Read-only DOM collector script (identical to `emblem-web-wk::collect::ICON_LINKS_SCRIPT`).
pub(crate) const ICON_LINKS_SCRIPT: &str = r#"(() => {
  const page = String(document.URL);
  if (page.length > 2048) return '';
  const out = [];
  for (const l of document.querySelectorAll('link[rel][href]')) {
    const rel = (l.getAttribute('rel') || '').toLowerCase();
    if (rel.length > 64) continue;
    if (!/(^|\s)(icon|apple-touch-icon|apple-touch-icon-precomposed)(\s|$)/.test(rel)) continue;
    const href = String(l.href || '');
    const sizes = String(l.getAttribute('sizes') || '');
    const type = String(l.getAttribute('type') || '');
    if (href.length > 2048 || sizes.length > 64 || type.length > 64) continue;
    out.push({ href: href, rel: rel, sizes: sizes, type: type });
    if (out.length >= 16) break;
  }
  return JSON.stringify({ page: page, links: out });
})()"#;

/// Maximum UTF-16 units accepted for the collector's JSON payload (matches `emblem-web-wk`).
const MAX_ANSWER_UNITS: usize = 64 * 1024;

/// Parses a raw CDP `Runtime.evaluate` reply from [`ICON_LINKS_SCRIPT`] into `(page, links)`.
pub(crate) fn parse_eval_report(raw_json: &str) -> Option<(SiteUrl, Vec<IconLink>)> {
    let text = cdp::extract_string_result(raw_json, MAX_ANSWER_UNITS)?;
    icons::report_from_json(&text)
}

/// Runs the isolated-world icon-link collector on `webview`'s main frame and emits
/// `WebEvent::IconLinks` for `tab` via `events`. If CDP evaluation fails and `fallback_page` is
/// present, falls back once to `ICoreWebView2_15::FaviconUri` so icons still load on restricted
/// frames.
pub(crate) fn icon_links(
    webview: &ICoreWebView2,
    tab: TabId,
    fallback_page: Option<SiteUrl>,
    events: crate::Events,
) {
    let wv_fallback = webview.clone();
    cdp::eval_isolated(
        webview,
        WORLD_NAME,
        ICON_LINKS_SCRIPT.to_owned(),
        false,
        false,
        move |raw_json| {
            if let Some((page, links)) = raw_json.as_deref().and_then(parse_eval_report) {
                events(WebEvent::IconLinks { tab, page, links });
                return;
            }
            if let Some(page) = fallback_page
                && let Some(link) = fallback_favicon(&wv_fallback)
            {
                events(WebEvent::IconLinks {
                    tab,
                    page,
                    links: vec![link],
                });
            }
        },
    );
}

fn fallback_favicon(webview: &ICoreWebView2) -> Option<IconLink> {
    let wv15 = webview.cast::<ICoreWebView2_15>().ok()?;
    let mut raw = PWSTR::null();
    // SAFETY: `FaviconUri` writes a `CoTaskMemAlloc` string freed by `take_pwstr`.
    if unsafe { wv15.FaviconUri(&mut raw) }.is_err() || raw.is_null() {
        return None;
    }
    let uri = take_pwstr(raw);
    let href = SiteUrl::parse(&uri).ok()?;
    Some(IconLink {
        href,
        rel: "icon".to_owned(),
        sizes: String::new(),
        mime: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_reads_icon_links_only_and_matches_bounds() {
        for forbidden in [
            "fetch(",
            "XMLHttpRequest",
            "window.",
            "document.write",
            "postMessage",
        ] {
            assert!(!ICON_LINKS_SCRIPT.contains(forbidden), "{forbidden}");
        }
        assert!(ICON_LINKS_SCRIPT.contains("const page = String(document.URL);"));
        assert!(ICON_LINKS_SCRIPT.contains("JSON.stringify({ page: page, links: out })"));
        assert!(ICON_LINKS_SCRIPT.contains(&format!(">= {}", icons::MAX_LINKS)));
        assert!(ICON_LINKS_SCRIPT.contains("if (page.length > 2048) return '';"));
        assert!(
            ICON_LINKS_SCRIPT
                .contains("href.length > 2048 || sizes.length > 64 || type.length > 64")
        );
        assert!(ICON_LINKS_SCRIPT.contains("if (rel.length > 64) continue;"));
        const { assert!(2_048 + icons::MAX_LINKS * (2_048 + 6 * 3 * 64 + 64) <= MAX_ANSWER_UNITS) };
    }

    #[test]
    fn parse_eval_report_decodes_multiple_links_and_drops_invalid_payloads() {
        let payload = serde_json::json!({
            "page": "https://example.test/docs",
            "links": [
                { "href": "https://example.test/icon-32.png", "rel": "icon", "sizes": "32x32", "type": "image/png" },
                { "href": "https://example.test/touch-180.png", "rel": "apple-touch-icon", "sizes": "180x180", "type": "image/png" },
                { "href": "javascript:alert(1)", "rel": "icon", "sizes": "", "type": "" }
            ]
        })
        .to_string();
        let cdp_reply = serde_json::json!({
            "result": { "type": "string", "value": payload }
        })
        .to_string();

        let (page, links) = parse_eval_report(&cdp_reply).expect("valid report");
        assert_eq!(page.as_str(), "https://example.test/docs");
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].href.as_str(), "https://example.test/icon-32.png");
        assert_eq!(links[0].sizes, "32x32");
        assert_eq!(links[1].rel, "apple-touch-icon");
        assert_eq!(links[1].sizes, "180x180");

        // Exception or empty page yields None.
        assert!(parse_eval_report(r#"{"result":{"type":"string","value":""}}"#).is_none());
        assert!(
            parse_eval_report(r#"{"result":{"type":"string","value":"{}"},"exceptionDetails":{}}"#)
                .is_none()
        );
    }
}
