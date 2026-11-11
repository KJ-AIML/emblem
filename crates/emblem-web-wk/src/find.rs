//! Find on page (F9, `Effect::Find` and `Effect::FindEnd`): our own search, because WebKit's
//! `find` cannot say "3 of 17".
//!
//! **Where it runs.** `find_script()` is a function body run with `callAsyncJavaScript` in the
//! `"Emblem"` content world (`eval::WORLD_NAME`, the one the icon collector and the gesture ledger
//! use), main frame only. The query and the options go in as the call's *arguments*
//! (`q`, `cs`, `word`, `step`), never into the script's text, so nothing the person typed can be
//! read as code. The page's own scripts run in another world: what a page replaces (`RegExp`, the
//! `TreeWalker` prototype, `Range`, `String.prototype.indexOf`, `Array.prototype.push`, `Map`) is
//! not what the search uses (WindowServer test `find_isolated_from_page`).
//!
//! **What it does.**
//! - It walks the page's text with a `TreeWalker` (every open shadow root too, in place), skipping
//!   `script`, `style`, `noscript` and `template`, an element that is `display: none` (and all
//!   inside it), and text whose element is not visible (`visibility` other than `visible`).
//! - The text of a run (the text nodes of one block, with inline elements in between) is one string
//!   with its white space collapsed (a no-break space is a space), so "brown fox" finds "brown" and
//!   "fox" over a line break and "foobar" finds `foo<b>bar</b>`. A block, a `br` and a shadow root
//!   end a run. The match is a plain `indexOf` over that string: the query is never made into a
//!   pattern (`a.*b` and `(` are only characters). Case is folded with `toLowerCase` (one code
//!   point at a time where that would change the length), so an offset in the folded text is an
//!   offset in the page's. White space is what JavaScript's `\s` is
//!   (`emblem_domain::find::SPACE_CODE_POINTS`, the list `FindQuery::parse` collapses too). `word` asks for
//!   whole words by Unicode word boundaries (`Intl.Segmenter`, UAX #29: `cat's` is one word,
//!   `cat-like` is two); with no `Intl.Segmenter` it asks that no letter, digit, mark or `_`
//!   touches the match.
//! - **Limits** (the answer says `capped`): 200,000 text nodes, 10,000 matches (a 10,001st one
//!   stops the scan; exactly 10,000 is not capped) and about 250 ms of scanning, whichever comes
//!   first: a huge page gets the partial count, never a long stall.
//! - **Highlights.** The CSS Custom Highlight API: `CSS.highlights` has `emblem-find` (the matches:
//!   every one, up to `HIGHLIGHT_LIMIT` = 1,000 round the current one; the count is all of them)
//!   and `emblem-find-current` (the current one, higher priority). The colours come from a user
//!   style sheet (`HIGHLIGHT_CSS`, `spi::add_user_style_sheet`), so no `<style>` is added to the
//!   page's DOM and `document.styleSheets` does not change. Without `CSS.highlights` (an old
//!   WebKit) the search still counts, scrolls and answers; the matches are just not coloured.
//!   **Whether a page can read the highlights.** The ranges are registered from the isolated world.
//!   Measured on this machine's WebKit (macOS 27), with the page's own listener asking from the
//!   page's world: `CSS.highlights.size` is 0 and `CSS.highlights.has('emblem-find')` is false
//!   while the isolated world's own registry holds both (WindowServer test
//!   `find_isolated_from_page`, which fails on anything else). The registry is per content world
//!   in this WebKit, so a page cannot read the matches, their text or that a search is open. That
//!   is a property of this WebKit version, not a promise of the API: the Custom Highlight API
//!   specifies one registry per document, and another WebKit may share it, in which case a page
//!   could see the two names and read the matched text. The page never sees the query, the
//!   options or the state, which are plain variables of the isolated world.
//! - **Scrolling.** A match that is not well inside the viewport (a margin of 48 points, less in
//!   a small window) is first scrolled to the centre with `scrollIntoView` on the range's start
//!   element. That aligns the *element's* box, which is wrong inside a block taller than the
//!   viewport (a `<pre>`, a `text/plain` page: one text node), so the script then corrects with the
//!   range's own `getBoundingClientRect()`: every scrolling ancestor (`overflow-y` auto, scroll or
//!   overlay, shadow hosts crossed) and then the window are each moved once with `scrollBy`, by
//!   what puts the match near their vertical centre (`find_scrolls_to_match_inside_tall_block`). A
//!   match that is well inside the viewport and every scrolling box is left where it is; so is one
//!   whose range has no box (a textarea's text: `scrollIntoView` brought the textarea into view),
//!   and a scroll that did not move the match (it is in a `position: fixed` box) is taken back
//!   (`find_does_not_scroll_for_a_fixed_or_an_empty_match`). Only the vertical axis is corrected.
//! - **State.** `{q, cs, word, index}` is kept on the isolated world's global, so `next` and
//!   `prev` go on from it. A new document is a new global: a navigation resets it. A `next` or
//!   `prev` whose query or options differ from the stored ones starts a new search.
//!
//! **The answer** is JSON text, `{"index":3,"total":17,"capped":false}` (`FindStatus::from_json`
//! refuses anything else), sent as `WebEvent::FindResult`. A script that throws is `Err` with the
//! exception's message (which never has the query in it). R4: nothing of a search is stored or
//! logged here.
//!
//! The completion handler runs inside `wk::guard` (R5).

#![allow(unsafe_code)]

use std::ptr::NonNull;

use block2::RcBlock;
use emblem_domain::{FindQuery, FindStatus, FindStep};
use emblem_engine::WebEvent;
use emblem_primitives::ReplyId;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use objc2_web_kit::{WKContentWorld, WKWebView};

use crate::{eval, wk};

/// The name of the highlight of every match (`::highlight(emblem-find)`).
pub const HIGHLIGHT_ALL: &str = "emblem-find";

/// The name of the highlight of the current match (`::highlight(emblem-find-current)`).
pub const HIGHLIGHT_CURRENT: &str = "emblem-find-current";

/// The colours of the highlights, as a user style sheet: yellow for every match and orange for the
/// current one, with dark text that reads on both.
pub(crate) const HIGHLIGHT_CSS: &str = "\
::highlight(emblem-find) { background-color: #ffe14a; color: #1d1d1f; }\n\
::highlight(emblem-find-current) { background-color: #ff9a1f; color: #1d1d1f; }\n";

/// The search, as written (`__SPACE_TEST__` stands for `space_test`): see `find_script`.
const FIND_SCRIPT: &str = r#"
const NODE_LIMIT = 200000, MATCH_LIMIT = 10000, BUDGET_MS = 250, HIGHLIGHT_LIMIT = 1000;
const t0 = performance.now();
const ALL = 'emblem-find', CURRENT = 'emblem-find-current';
const registry = (typeof CSS !== 'undefined' && CSS.highlights && typeof Highlight === 'function')
  ? CSS.highlights : null;
const SKIP = { script: 1, style: 1, noscript: 1, template: 1 };

// Case is folded one code point at a time where lower-casing would change the length, so an
// offset in the folded text is an offset in the original.
const fold = (s) => {
  if (cs) return s;
  const l = s.toLowerCase();
  if (l.length === s.length) return l;
  let out = '';
  for (const ch of s) { const x = ch.toLowerCase(); out += (x.length === ch.length) ? x : ch; }
  return out;
};
const needle = fold(q);

const info = new Map();           // Element -> { display, hidden }
const matches = [];               // Range[]
let nodes = 0, elements = 0, capped = false, stop = false, full = false;
let run = null;                   // { block, segs: [{ node, text }] }

const WORD_CHAR = /[\p{L}\p{N}\p{M}_]/u;
const segmenter = (typeof Intl !== 'undefined' && Intl.Segmenter)
  ? new Intl.Segmenter(undefined, { granularity: 'word' }) : null;

// Is hay[a, b) a whole word (or words)?
let bounds = null;
const whole = (hay, a, b) => {
  if (segmenter) {
    if (bounds === null) {
      bounds = new Set();
      for (const part of segmenter.segment(hay)) {
        bounds.add(part.index);
        bounds.add(part.index + part.segment.length);
      }
    }
    return bounds.has(a) && bounds.has(b);
  }
  const before = a > 0 ? String.fromCodePoint(hay.codePointAt(a - 1)) : '';
  const after = b < hay.length ? String.fromCodePoint(hay.codePointAt(b)) : '';
  return !(before && WORD_CHAR.test(before)) && !(after && WORD_CHAR.test(after));
};

// What JavaScript's `\s` calls white space: `emblem_domain::find::SPACE_CODE_POINTS`, the list the
// query is normalised with, written in here from that list (`space_test`; WindowServer test
// `find_white_space_is_javascripts` compares the list with this WebKit's `\s`).
const isSpace = (c) => __SPACE_TEST__;

const flush = () => {
  const segs = run ? run.segs : null;
  run = null;
  if (!segs || segs.length === 0 || full) return;
  // One string with collapsed white space; `si[i]` and `so[i]` say where character i came from.
  const parts = [], si = [], so = [];
  let lastSpace = true;
  for (let k = 0; k < segs.length; k++) {
    const d = segs[k].text;
    for (let o = 0; o < d.length; o++) {
      const c = d.charCodeAt(o);
      if (isSpace(c)) {
        if (lastSpace) continue;
        parts.push(' '); lastSpace = true;
      } else {
        parts.push(d[o]); lastSpace = false;
      }
      si.push(k); so.push(o);
    }
  }
  const hay = fold(parts.join(''));
  bounds = null;
  let from = 0;
  for (;;) {
    const at = hay.indexOf(needle, from);
    if (at < 0) break;
    const end = at + needle.length;
    if (word && !whole(hay, at, end)) { from = at + 1; continue; }
    if (matches.length >= MATCH_LIMIT) { capped = true; stop = true; full = true; break; }
    const r = document.createRange();
    r.setStart(segs[si[at]].node, so[at]);
    r.setEnd(segs[si[end - 1]].node, so[end - 1] + 1);
    matches.push(r);
    from = end;
  }
};

// Looks at an element: false when nothing in it is to be searched. A block, a line break ends the run.
const visit = (el) => {
  if (stop || SKIP[el.localName]) return false;
  if ((++elements & 255) === 0 && performance.now() - t0 > BUDGET_MS) { capped = true; stop = true; return false; }
  const style = getComputedStyle(el);
  const display = style.display;
  if (display === 'none') return false;
  info.set(el, { display, hidden: style.visibility !== 'visible' });
  if (el.localName === 'br' || (display !== 'inline' && display !== 'contents')) flush();
  return true;
};

const walk = (root) => {
  const filter = {
    acceptNode(n) {
      // Stopped (a limit): hand the next node back at once, so the loop below ends.
      if (stop || n.nodeType === 3) return NodeFilter.FILTER_ACCEPT;
      if (!visit(n)) return NodeFilter.FILTER_REJECT;
      if (n.shadowRoot) { flush(); walk(n.shadowRoot); flush(); }
      return NodeFilter.FILTER_SKIP;
    }
  };
  const tw = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, filter);
  let n;
  while (!stop && (n = tw.nextNode())) {
    if (stop) break;
    if (++nodes > NODE_LIMIT) { capped = true; stop = true; break; }
    if ((nodes & 255) === 0 && performance.now() - t0 > BUDGET_MS) { capped = true; stop = true; break; }
    const parent = n.parentNode;
    const pi = parent && parent.nodeType === 1 ? info.get(parent) : null;
    if (pi && pi.hidden) continue;
    let block = parent;
    while (block && block.nodeType === 1) {
      const i = info.get(block);
      if (i && i.display !== 'inline' && i.display !== 'contents') break;
      block = block.parentNode;
    }
    if (!run || run.block !== block) { flush(); run = { block, segs: [] }; }
    run.segs.push({ node: n, text: n.nodeValue });
  }
  flush();
};

const root = document.documentElement;
if (root && visit(root)) walk(root);

const total = matches.length;
const prev = globalThis.__emblemFind;
const same = !!prev && prev.q === q && prev.cs === cs && prev.word === word;
let index = 0;
if (total > 0) {
  if (step === 'start' || !same) {
    // The first match at or after the top of the viewport (not wholly above it); else the first.
    index = 1;
    for (let i = 0; i < total; i++) {
      const rect = matches[i].getBoundingClientRect();
      if ((rect.width > 0 || rect.height > 0) && rect.bottom > 0) { index = i + 1; break; }
    }
  } else if (step === 'prev') {
    const i = Math.min(prev.index, total);
    index = i <= 1 ? total : i - 1;
  } else {
    index = prev.index >= total ? 1 : prev.index + 1;
  }
}
globalThis.__emblemFind = { q, cs, word, index };

if (registry) {
  registry.delete(ALL);
  registry.delete(CURRENT);
  if (total > 0) {
    // At most HIGHLIGHT_LIMIT matches are painted, those round the current one: WebKit's cost of
    // painting highlights grows with their number times the text nodes (10,000 matches took the
    // page about 5 s per search), and a person sees a screenful at a time.
    const from = Math.max(0, Math.min(index - 1 - HIGHLIGHT_LIMIT / 2, total - HIGHLIGHT_LIMIT));
    const every = new Highlight();
    for (let i = from; i < Math.min(total, from + HIGHLIGHT_LIMIT); i++) every.add(matches[i]);
    every.priority = 0;
    registry.set(ALL, every);
    const now = new Highlight(matches[index - 1]);
    now.priority = 1;
    registry.set(CURRENT, now);
  }
}

if (total > 0) {
  const r = matches[index - 1];
  const vh = window.innerHeight || document.documentElement.clientHeight;
  const vw = window.innerWidth || document.documentElement.clientWidth;
  const jump = (box, top, behavior) => {
    try { box.scrollBy({ top, left: 0, behavior }); } catch (_) { box.scrollBy(0, top); }
  };
  // Moves `box` (an element or the window) until the match is near the middle of the part of it
  // that shows, [top, top + height]; a match well inside it is left where it is. A range with no
  // box (a textarea's text: nothing to centre) moves nothing, and a scroll that did not move the
  // match (it is in a `position: fixed` box, or the box cannot scroll that way) is taken back.
  const keep = (box, top, height) => {
    const rect = r.getBoundingClientRect();
    // Belt and braces (Task 17 fix round 1, m-7): an empty range's rectangle is (0, 0) wherever the
    // page is scrolled, so the take-back below would also undo the scroll; this only saves the two
    // scrolls (and a page's `scroll` events). No test can tell it from the take-back.
    if (rect.width === 0 && rect.height === 0) return;
    const margin = Math.min(48, height / 4);
    if (rect.top >= top + margin && rect.bottom <= top + height - margin) return;
    const by = (rect.top + rect.bottom) / 2 - (top + height / 2);
    const before = box === window ? window.scrollY : box.scrollTop;
    jump(box, by, 'instant');
    const after = box === window ? window.scrollY : box.scrollTop;
    if (after !== before && r.getBoundingClientRect().top === rect.top) {
      jump(box, before - after, 'instant');
    }
  };
  let el = r.startContainer;
  if (el.nodeType !== 1) el = el.parentElement || (el.getRootNode() && el.getRootNode().host);
  const at = r.getBoundingClientRect();
  const margin = Math.min(48, vh / 4);
  const inView = at.top >= margin && at.bottom <= vh - margin && at.left >= 0 && at.right <= vw;
  if (!inView && el && el.scrollIntoView) {
    try { el.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' }); }
    catch (_) { el.scrollIntoView({ block: 'center', inline: 'nearest' }); }
  }
  // `scrollIntoView` aligns the element's box, not the match: inside a block taller than the view
  // the match can be anywhere. Correct with the range's own rectangle, innermost box first.
  for (let p = el; p && p.nodeType === 1; p = p.parentElement || (p.getRootNode() && p.getRootNode().host)) {
    if (p === document.documentElement || p === document.body) continue;
    const overflow = getComputedStyle(p).overflowY;
    if (!(overflow === 'auto' || overflow === 'scroll' || overflow === 'overlay')) continue;
    if (p.scrollHeight <= p.clientHeight) continue;
    const box = p.getBoundingClientRect();
    keep(p, box.top + p.clientTop, p.clientHeight);
  }
  keep(window, 0, vh);
}
return JSON.stringify({ index, total, capped });
"#;

/// The search: a function body for `callAsyncJavaScript` (arguments `q`, `cs`, `word`, `step`),
/// answering JSON text (see the module docs). Its white-space test is written from
/// `SPACE_CODE_POINTS` (`space_test`), so the script and `FindQuery` cannot drift apart.
pub(crate) fn find_script() -> &'static str {
    static SCRIPT: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| FIND_SCRIPT.replace("__SPACE_TEST__", &space_test()));
    &SCRIPT
}

/// `SPACE_CODE_POINTS` as a JavaScript test of a code unit `c`: each run of consecutive code points
/// one range (`(c >= 9 && c <= 13)`), each lone one an equality (`c === 32`), joined by `||`.
fn space_test() -> String {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &cp in emblem_domain::find::SPACE_CODE_POINTS.iter() {
        match runs.last_mut() {
            Some((_, end)) if end.checked_add(1) == Some(cp) => *end = cp,
            _ => runs.push((cp, cp)),
        }
    }
    runs.iter()
        .map(|&(a, b)| {
            if a == b {
                format!("c === {a}")
            } else {
                format!("(c >= {a} && c <= {b})")
            }
        })
        .collect::<Vec<_>>()
        .join(" || ")
}

/// Ends a search: the highlights go and the stored search is forgotten. A function body for
/// `callAsyncJavaScript`.
pub(crate) const FIND_END_SCRIPT: &str = r#"
if (typeof CSS !== 'undefined' && CSS.highlights) {
  CSS.highlights.delete('emblem-find');
  CSS.highlights.delete('emblem-find-current');
}
delete globalThis.__emblemFind;
return null;
"#;

/// The wire word of a step, as the script reads it.
fn step_word(step: FindStep) -> &'static str {
    match step {
        FindStep::Start => "start",
        FindStep::Next => "next",
        FindStep::Prev => "prev",
    }
}

/// What a search asks (the fields of `Effect::Find`).
pub(crate) struct Search<'a> {
    pub query: &'a FindQuery,
    pub case: bool,
    pub word: bool,
    pub step: FindStep,
}

/// Searches `web`'s main frame in `world`; the answer goes to `events` as `FindResult`.
pub(crate) fn find(
    web: &WKWebView,
    world: &WKContentWorld,
    search: &Search<'_>,
    reply: ReplyId,
    events: crate::Events,
) {
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            let value = match NonNull::new(error) {
                // SAFETY: a non-null NSError that WebKit keeps alive for the call.
                Some(e) => Err(eval::error_text(unsafe { e.as_ref() })),
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                None => eval::result_text(unsafe { result.as_ref() }, MAX_ANSWER_UNITS)
                    .and_then(|text| status_of(&text)),
            };
            events(WebEvent::FindResult { reply, value });
        })
    });
    let q = NSString::from_str(search.query.as_str());
    let cs = NSNumber::new_bool(search.case);
    let whole = NSNumber::new_bool(search.word);
    let step = NSString::from_str(step_word(search.step));
    let keys = [
        &*NSString::from_str("q"),
        &*NSString::from_str("cs"),
        &*NSString::from_str("word"),
        &*NSString::from_str("step"),
    ];
    let values: [&AnyObject; 4] = [&q, &cs, &whole, &step];
    let arguments: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &values);
    // SAFETY: `web`, the script, the arguments (strings and numbers only, which WebKit takes),
    // `world` and the handler are live; a nil frame is the main frame; WebKit copies the handler
    // and calls it once, on the main thread.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(find_script()),
            Some(&arguments),
            None,
            world,
            Some(&done),
        );
    }
}

/// Ends the search in `web`'s main frame. No answer: a page that cannot run it has no
/// highlights either.
pub(crate) fn end(web: &WKWebView, world: &WKContentWorld) {
    // SAFETY: `web`, the script and `world` are live; a nil frame is the main frame; no handler.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(FIND_END_SCRIPT),
            None,
            None,
            world,
            None,
        );
    }
}

/// The most UTF-16 units of the search's answer read (`{"index":…,"total":…,"capped":…}` is a few
/// dozen); a longer one is not copied and is an error.
const MAX_ANSWER_UNITS: usize = 256;

/// The script's answer as a `FindStatus`, or why not.
pub(crate) fn status_of(text: &str) -> Result<FindStatus, String> {
    FindStatus::from_json(text)
        .ok_or_else(|| "the page's answer to a search was not a result".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Task 9 carry-over (Task 17): the white-space test is written from `SPACE_CODE_POINTS`: what
    /// it says is white space is exactly the list, and the script carries it.
    #[test]
    fn the_scripts_white_space_is_written_from_the_list() {
        let test = space_test();
        assert_eq!(
            test,
            "(c >= 9 && c <= 13) || c === 32 || c === 160 || c === 5760 || (c >= 8192 && c <= 8202) \
             || (c >= 8232 && c <= 8233) || c === 8239 || c === 8287 || c === 12288 || c === 65279"
        );
        assert!(find_script().contains(&format!("const isSpace = (c) => {test};")));
        assert!(!find_script().contains("__SPACE_TEST__"));
        assert!(
            !FIND_SCRIPT.contains("c === 32"),
            "the list is written in, not kept by hand"
        );
    }

    #[test]
    fn the_script_never_makes_a_pattern_of_the_query_or_puts_it_in_the_page() {
        // The query is `q`, an argument: used as text for `toLowerCase` and `indexOf` only.
        assert!(!find_script().contains("new RegExp"));
        assert!(!find_script().contains("RegExp("));
        assert!(!find_script().contains("eval("));
        assert!(!find_script().contains("Function("));
        assert!(find_script().contains("hay.indexOf(needle, from)"));
        // The only regular expression is one fixed character class, tried on the page's text.
        assert!(find_script().contains(r"const WORD_CHAR = /[\p{L}\p{N}\p{M}_]/u;"));
        assert_eq!(find_script().matches("WORD_CHAR.test(").count(), 2);
        // Nothing is added to the page's DOM or sent anywhere.
        for forbidden in [
            "createElement",
            "appendChild",
            "adoptedStyleSheets",
            "insertRule",
            "innerHTML",
            "setAttribute",
            "postMessage",
            "fetch(",
            "XMLHttpRequest",
            "dispatchEvent",
            "window.__",
        ] {
            assert!(!find_script().contains(forbidden), "{forbidden}");
            assert!(!FIND_END_SCRIPT.contains(forbidden), "{forbidden}");
        }
        // The limits are the ruling's.
        for limit in [
            "NODE_LIMIT = 200000",
            "MATCH_LIMIT = 10000",
            "BUDGET_MS = 250",
        ] {
            assert!(find_script().contains(limit), "{limit}");
        }
        // The state is on the isolated world's global, and the end clears it.
        assert!(find_script().contains("globalThis.__emblemFind"));
        assert!(FIND_END_SCRIPT.contains("delete globalThis.__emblemFind"));
    }

    #[test]
    fn the_highlight_names_are_the_styles_names() {
        assert!(HIGHLIGHT_CSS.contains(&format!("::highlight({HIGHLIGHT_ALL})")));
        assert!(HIGHLIGHT_CSS.contains(&format!("::highlight({HIGHLIGHT_CURRENT})")));
        assert!(find_script().contains(&format!("'{HIGHLIGHT_ALL}'")));
        assert!(find_script().contains(&format!("'{HIGHLIGHT_CURRENT}'")));
        assert!(FIND_END_SCRIPT.contains(&format!("'{HIGHLIGHT_ALL}'")));
        assert!(FIND_END_SCRIPT.contains(&format!("'{HIGHLIGHT_CURRENT}'")));
        // Yellow and orange, text dark enough to read on both.
        assert!(HIGHLIGHT_CSS.contains("#ffe14a") && HIGHLIGHT_CSS.contains("#ff9a1f"));
    }

    #[test]
    fn a_status_is_read_from_the_scripts_text() {
        assert_eq!(
            status_of(r#"{"index":3,"total":17,"capped":false}"#),
            Ok(FindStatus {
                index: 3,
                total: 17,
                capped: false
            })
        );
        assert!(status_of("null").is_err());
        assert!(status_of(r#"{"index":3,"total":2,"capped":false}"#).is_err());
    }

    #[test]
    fn steps_have_their_words() {
        assert_eq!(step_word(FindStep::Start), "start");
        assert_eq!(step_word(FindStep::Next), "next");
        assert_eq!(step_word(FindStep::Prev), "prev");
    }
}
