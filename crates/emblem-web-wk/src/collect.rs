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
///
/// Sizes (Task 17, R1): a page address over 2,048 units sends no report, and a link whose `href` is
/// over 2,048 units or whose `rel`, `sizes` or `type` is over 64 is left out here (the domain would
/// leave it out anyway, `icons::report_from_json`), so the answer is at most about 54,000 units
/// even with every attribute character escaped (`MAX_ANSWER_UNITS`).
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

/// The most UTF-16 units of the collector's answer read: more than the JSON of a 2,048-unit page
/// address and 16 links of a 2,048-unit `href` and three 64-unit attributes each escaped six units
/// a character (2,048 + 16 x 3,264 = 54,272). A longer answer is not copied and sends nothing.
const MAX_ANSWER_UNITS: usize = 64 * 1024;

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
            let Ok(text) = eval::result_text(unsafe { result.as_ref() }, MAX_ANSWER_UNITS) else {
                return;
            };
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
        assert!(ICON_LINKS_SCRIPT.contains("const page = String(document.URL);"));
        assert!(ICON_LINKS_SCRIPT.contains("JSON.stringify({ page: page, links: out })"));
        assert!(ICON_LINKS_SCRIPT.contains(&format!(">= {}", icons::MAX_LINKS)));
        // Task 17 (R1): what the domain would leave out is left out in the page, so the answer is
        // bounded below what is read of it.
        assert!(ICON_LINKS_SCRIPT.contains("if (page.length > 2048) return '';"));
        assert!(
            ICON_LINKS_SCRIPT
                .contains("href.length > 2048 || sizes.length > 64 || type.length > 64")
        );
        assert!(ICON_LINKS_SCRIPT.contains("if (rel.length > 64) continue;"));
        const { assert!(2_048 + icons::MAX_LINKS * (2_048 + 6 * 3 * 64 + 64) <= MAX_ANSWER_UNITS) };
    }
}
