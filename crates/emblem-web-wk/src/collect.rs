//! The icon-link collector (F1): when a page has loaded (`didFinishNavigation:`), a script in the
//! isolated world (`eval::WORLD_NAME`, so the page cannot see or change it) reads the page's
//! `<link rel="…icon…">` elements and the answer goes out as `WebEvent::IconLinks`.
//!
//! - Only for a view that is not private (`Delegate`'s `icons` flag): a private tab's page is
//!   never asked (R4), and the engine would not fetch for it anyway.
//! - The script returns JSON text: `page` (`document.URL`, the document it read) and `links`
//!   (`href` already resolved against the page by the DOM, `rel`, `sizes`, `type`, at most
//!   `icons::MAX_LINKS`). `icons::report_from_json` keeps only `http` and `https` links without
//!   credentials, and nothing at all without a web `page`: the engine drops a report whose page is
//!   not on the tab's current site. A script that fails (the view went, or another page
//!   replaced this one) sends nothing: its answer would be about a page the tab is no longer on.
//! - The completion handler runs inside `wk::guard` (R5).

#![allow(unsafe_code)]

use block2::RcBlock;
use emblem_domain::icons;
use emblem_engine::WebEvent;
use emblem_primitives::TabId;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{WKContentWorld, WKWebView};

use crate::{eval, wk};

/// The collector. It reads the DOM only, in the isolated world: no page script runs, nothing is
/// written.
pub(crate) const ICON_LINKS_SCRIPT: &str = r#"(() => {
  const out = [];
  for (const l of document.querySelectorAll('link[rel][href]')) {
    const rel = (l.getAttribute('rel') || '').toLowerCase();
    if (!/(^|\s)(icon|apple-touch-icon|apple-touch-icon-precomposed)(\s|$)/.test(rel)) continue;
    out.push({
      href: String(l.href || ''),
      rel: rel,
      sizes: String(l.getAttribute('sizes') || ''),
      type: String(l.getAttribute('type') || '')
    });
    if (out.length >= 16) break;
  }
  return JSON.stringify({ page: String(document.URL), links: out });
})()"#;

/// Runs the collector on `web`'s main frame in `world`; `IconLinks` for `tab` goes to `events`.
pub(crate) fn icon_links(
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
            // SAFETY: WebKit passes a valid object or nil, alive for the call.
            let text = eval::result_text(unsafe { result.as_ref() });
            if let Some((page, links)) = icons::report_from_json(&text) {
                events(WebEvent::IconLinks { tab, page, links });
            }
        });
    });
    // SAFETY: `web`, the script, `world` and the handler are live; a nil frame is the main frame;
    // WebKit copies the handler and calls it once, on the main thread.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(ICON_LINKS_SCRIPT),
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
    fn the_script_reads_icon_links_only_and_answers_json_text() {
        // It never touches the page's own state or sends anything anywhere.
        for forbidden in [
            "fetch(",
            "XMLHttpRequest",
            "window.",
            "document.write",
            "postMessage",
        ] {
            assert!(!ICON_LINKS_SCRIPT.contains(forbidden), "{forbidden}");
        }
        assert!(ICON_LINKS_SCRIPT.contains("JSON.stringify({ page: String(document.URL)"));
        assert!(ICON_LINKS_SCRIPT.contains(&format!(">= {}", icons::MAX_LINKS)));
    }
}
