//! Find on page on WebView2 (`Effect::Find` / `Effect::FindEnd`; P7 S3, Issue #24 minimum).
//!
//! Primary path (WebView2 Runtime >= 134, including 158 on Windows 11):
//! - Uses native `ICoreWebView2_28::Find()` + `ICoreWebView2Environment15::CreateFindOptions()`,
//!   suppressing Edge's built-in find dialog (`SetSuppressDefaultFindDialog(true)`) so Emblem's
//!   own GPUI find bar owns the UI while Chromium highlights all matches natively (including
//!   across frames and scrollbar tick marks).
//! - `FindStep::Start` (or any query/option change) starts a fresh native find session via
//!   `ICoreWebView2Find::Start`; `FindStep::Next` / `FindStep::Prev` step via `FindNext` /
//!   `FindPrevious` and wait for a one-shot `ActiveMatchIndexChanged` event (replying directly
//!   when `total <= 1`) so `ActiveMatchIndex` and `MatchCount` are exact before replying.
//! - `Effect::FindEnd` (and cross-document navigation commits) call `ICoreWebView2Find::Stop()`.
//!
//! Fallback path (older WebView2 runtimes lacking `ICoreWebView2_28` / `Environment15`):
//! - Runs a bounded `TreeWalker` + `indexOf` (never `RegExp`) + `CSS.highlights` search via
//!   `ExecuteScript`, decoding the JSON reply with `FindStatus::from_json`.
//!
//! **R4:** `FindState`'s `Debug` redacts the query, and no query text is ever logged or included
//! in error messages. Every COM completion handler is wrapped in `wv::guard` (R5).

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use emblem_domain::find::MAX_MATCHES;
use emblem_domain::{FindQuery, FindStatus, FindStep};
use emblem_engine::WebEvent;
use emblem_primitives::ReplyId;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_28, ICoreWebView2Environment, ICoreWebView2Environment15,
    ICoreWebView2Find,
};
use webview2_com::{
    ExecuteScriptCompletedHandler, FindActiveMatchIndexChangedEventHandler,
    FindMatchCountChangedEventHandler, FindStartCompletedHandler,
};
use windows::core::{HSTRING, Interface, PCWSTR};

use crate::{Events, view, wv};

/// Parameters for one `Effect::Find` invocation.
pub(crate) struct FindRequest<'a> {
    pub(crate) query: &'a FindQuery,
    pub(crate) case: bool,
    pub(crate) word: bool,
    pub(crate) step: FindStep,
    pub(crate) reply: ReplyId,
}

/// Outcome of dispatching `run` so the caller can update [`FindState`] without holding a `RefCell`
/// borrow across COM calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DispatchMode {
    /// Active native `ICoreWebView2Find` session started or stepped.
    Native,
    /// Fallback DOM highlight script ran.
    Fallback,
    /// Dispatch failed before a session became active; clear stored key.
    Cleared,
}

/// Per-view find state. R4: `Debug` never reveals the query text, and the fallback match cursor
/// lives strictly in Rust memory (never in a page-readable `globalThis` property).
#[derive(Default)]
pub(crate) struct FindState {
    active_key: Option<(String, bool, bool)>,
    used_fallback: bool,
    fallback_index: Rc<Cell<u32>>,
}

impl fmt::Debug for FindState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FindState")
            .field("active", &self.active_key.is_some())
            .field("used_fallback", &self.used_fallback)
            .finish()
    }
}

impl FindState {
    /// Clears stored search state (called on `FindEnd`, navigation commit, and crash/reset).
    pub(crate) fn clear(&mut self) {
        self.active_key = None;
        self.fallback_index.set(0);
    }

    /// Clears stored search state and returns whether the fallback DOM script had been used.
    pub(crate) fn take_end(&mut self) -> bool {
        self.active_key = None;
        self.fallback_index.set(0);
        std::mem::replace(&mut self.used_fallback, false)
    }

    /// True if an active native session matches `(query, case, word)` and can step via
    /// `FindNext` / `FindPrevious`.
    pub(crate) fn can_step_native(&self, query: &str, case: bool, word: bool) -> bool {
        !self.used_fallback && self.matches_key(query, case, word)
    }

    /// Prepares the Rust-side fallback cursor `(prev_index, slot)` before running `run`: keeps the
    /// previous match index only when stepping within the same fallback query, otherwise resets it
    /// to `0`.
    pub(crate) fn prepare_fallback(
        &self,
        query: &str,
        case: bool,
        word: bool,
        step: FindStep,
    ) -> (u32, Rc<Cell<u32>>) {
        let same = self.used_fallback && self.matches_key(query, case, word);
        let prev = if step == FindStep::Start || !same {
            self.fallback_index.set(0);
            0
        } else {
            self.fallback_index.get()
        };
        (prev, Rc::clone(&self.fallback_index))
    }

    /// Updates state after `run` finishes dispatching.
    pub(crate) fn apply_mode(&mut self, query: &str, case: bool, word: bool, mode: DispatchMode) {
        match mode {
            DispatchMode::Native => {
                self.fallback_index.set(0);
                self.set_key(query, case, word, false);
            }
            DispatchMode::Fallback => self.set_key(query, case, word, true),
            DispatchMode::Cleared => self.clear(),
        }
    }

    fn matches_key(&self, query: &str, case: bool, word: bool) -> bool {
        self.active_key
            .as_ref()
            .is_some_and(|(q, c, w)| q == query && *c == case && *w == word)
    }

    fn set_key(&mut self, query: &str, case: bool, word: bool, fallback: bool) {
        self.active_key = Some((query.to_owned(), case, word));
        self.used_fallback = fallback;
    }
}

/// Converts WebView2's `ICoreWebView2Find::{ActiveMatchIndex, MatchCount}` (`i32`, where `-1` or
/// `0` means no matches and `1..=count` is the active match) into Emblem's validated `FindStatus`.
pub(crate) fn status_from_native(active: i32, count: i32) -> FindStatus {
    if count <= 0 {
        return FindStatus::NONE;
    }
    let raw_total = u32::try_from(count).unwrap_or(0);
    let capped = raw_total > MAX_MATCHES;
    let total = raw_total.min(MAX_MATCHES);
    if total == 0 {
        return FindStatus::NONE;
    }
    let index = if active <= 0 {
        1
    } else {
        u32::try_from(active).unwrap_or(1).clamp(1, total)
    };
    FindStatus {
        index,
        total,
        capped,
    }
}

fn read_native_status(find: &ICoreWebView2Find) -> FindStatus {
    let mut active = -1_i32;
    let mut count = 0_i32;
    // SAFETY: reads active match index from live `ICoreWebView2Find`.
    let _a = unsafe { find.ActiveMatchIndex(&mut active) };
    // SAFETY: reads match count from live `ICoreWebView2Find`.
    let _c = unsafe { find.MatchCount(&mut count) };
    status_from_native(active, count)
}

#[derive(Default)]
struct StepWait {
    active_token: Option<i64>,
    count_token: Option<i64>,
    done: bool,
}

fn cleanup_step_tokens(find: &ICoreWebView2Find, wait: &Rc<RefCell<StepWait>>) {
    let (active_tok, count_tok) = {
        let mut st = wait.borrow_mut();
        st.done = true;
        (st.active_token.take(), st.count_token.take())
    };
    if let Some(tok) = active_tok {
        // SAFETY: unregisters our one-shot `ActiveMatchIndexChanged` handler on live `ICoreWebView2Find`.
        let _r = unsafe { find.remove_ActiveMatchIndexChanged(tok) };
    }
    if let Some(tok) = count_tok {
        // SAFETY: unregisters our one-shot `MatchCountChanged` handler on live `ICoreWebView2Find`.
        let _r = unsafe { find.remove_MatchCountChanged(tok) };
    }
}

fn resolve_step_once(
    find: &ICoreWebView2Find,
    wait: &Rc<RefCell<StepWait>>,
    reply: ReplyId,
    events: &Events,
) {
    let already_done = wait.borrow().done;
    if already_done {
        return;
    }
    cleanup_step_tokens(find, wait);
    let status = read_native_status(find);
    events(WebEvent::FindResult {
        reply,
        value: Ok(status),
    });
}

/// Steps an active native `ICoreWebView2Find` session to the next or previous match and answers
/// `reply` once WebView2 fires `ActiveMatchIndexChanged` (or `MatchCountChanged` if DOM changes
/// collapse matches). When `total <= 1`, the active index cannot change, so it replies directly.
fn step_native(find: &ICoreWebView2Find, step: FindStep, reply: ReplyId, events: Events) {
    let before = read_native_status(find);
    let wait = Rc::new(RefCell::new(StepWait::default()));
    let needs_event = before.total > 1;

    if needs_event {
        let w1 = Rc::clone(&wait);
        let f1 = find.clone();
        let ev1 = events.clone();
        let active_handler =
            FindActiveMatchIndexChangedEventHandler::create(Box::new(move |_sender, _args| {
                wv::guard(|| resolve_step_once(&f1, &w1, reply, &ev1));
                Ok(())
            }));
        let mut active_tok = 0_i64;
        // SAFETY: registers guarded one-shot `ActiveMatchIndexChanged` handler before stepping.
        if unsafe { find.add_ActiveMatchIndexChanged(&active_handler, &mut active_tok) }.is_ok() {
            wait.borrow_mut().active_token = Some(active_tok);
        }

        let w2 = Rc::clone(&wait);
        let f2 = find.clone();
        let ev2 = events.clone();
        let count_handler =
            FindMatchCountChangedEventHandler::create(Box::new(move |_sender, _args| {
                wv::guard(|| {
                    if read_native_status(&f2).total <= 1 {
                        resolve_step_once(&f2, &w2, reply, &ev2);
                    }
                });
                Ok(())
            }));
        let mut count_tok = 0_i64;
        // SAFETY: registers guarded one-shot `MatchCountChanged` handler before stepping.
        if unsafe { find.add_MatchCountChanged(&count_handler, &mut count_tok) }.is_ok() {
            wait.borrow_mut().count_token = Some(count_tok);
        }
    }

    let step_res = match step {
        FindStep::Next => {
            // SAFETY: steps to next match in the active native find session.
            unsafe { find.FindNext() }
        }
        FindStep::Prev => {
            // SAFETY: steps to previous match in the active native find session.
            unsafe { find.FindPrevious() }
        }
        FindStep::Start => Ok(()),
    };
    if let Err(e) = step_res {
        cleanup_step_tokens(find, &wait);
        events(WebEvent::FindResult {
            reply,
            value: Err(format!("find step failed: {e}")),
        });
        return;
    }

    // If only 0 or 1 match existed (or handler registration failed), `ActiveMatchIndexChanged`
    // will not fire; answer immediately with the current validated status.
    if !needs_event || wait.borrow().active_token.is_none() {
        resolve_step_once(find, &wait, reply, &events);
    }
}

/// Runs `Effect::Find` on a live `ICoreWebView2`, using native `ICoreWebView2Find` when available
/// or falling back to our bounded DOM script on older WebView2 runtimes.
pub(crate) fn run(
    webview: &ICoreWebView2,
    environment: Option<&ICoreWebView2Environment>,
    can_step_native: bool,
    fallback_cursor: (u32, Rc<Cell<u32>>),
    req: FindRequest<'_>,
    events: Events,
) -> DispatchMode {
    if let (Some(env), Ok(wv28)) = (environment, webview.cast::<ICoreWebView2_28>())
        && let (Ok(env15), Ok(find)) = (
            env.cast::<ICoreWebView2Environment15>(),
            // SAFETY: queries `ICoreWebView2Find` from live `ICoreWebView2_28`.
            unsafe { wv28.Find() },
        )
    {
        if req.step != FindStep::Start && can_step_native {
            step_native(&find, req.step, req.reply, events);
            return DispatchMode::Native;
        }

        // Start a fresh native find session with the new query/options.
        // SAFETY: allocates `ICoreWebView2FindOptions` on live `ICoreWebView2Environment15`.
        if let Ok(options) = unsafe { env15.CreateFindOptions() } {
            let term = HSTRING::from(req.query.as_str());
            // SAFETY: sets plain-text search term on live `ICoreWebView2FindOptions`.
            let _t = unsafe { options.SetFindTerm(PCWSTR::from_raw(term.as_ptr())) };
            // SAFETY: sets case-sensitivity flag on live options.
            let _c = unsafe { options.SetIsCaseSensitive(req.case) };
            // SAFETY: sets whole-word flag on live options.
            let _w = unsafe { options.SetShouldMatchWord(req.word) };
            // SAFETY: highlights all matches in the page.
            let _h = unsafe { options.SetShouldHighlightAllMatches(true) };
            // SAFETY: suppresses Edge's default find box so Emblem's find bar owns the UI.
            let _s = unsafe { options.SetSuppressDefaultFindDialog(true) };

            let find_cb = find.clone();
            let ev = events.clone();
            let reply = req.reply;
            let handler = FindStartCompletedHandler::create(Box::new(move |res| {
                wv::guard(|| match res {
                    Ok(()) => {
                        let status = read_native_status(&find_cb);
                        ev(WebEvent::FindResult {
                            reply,
                            value: Ok(status),
                        });
                    }
                    Err(e) => {
                        ev(WebEvent::FindResult {
                            reply,
                            value: Err(format!("find start failed: {e}")),
                        });
                    }
                });
                Ok(())
            }));
            // SAFETY: starts native WebView2 find session with a `wv::guard`-wrapped handler.
            return if let Err(e) = unsafe { find.Start(&options, &handler) } {
                events(WebEvent::FindResult {
                    reply,
                    value: Err(format!("find start call failed: {e}")),
                });
                DispatchMode::Cleared
            } else {
                DispatchMode::Native
            };
        }
    }

    // Fallback for older WebView2 runtimes without `ICoreWebView2_28` / `Environment15`.
    run_fallback_script(webview, fallback_cursor, req, events);
    DispatchMode::Fallback
}

/// Stops any active find session and removes match highlights (`Effect::FindEnd` or navigation).
pub(crate) fn end(webview: &ICoreWebView2, used_fallback: bool) {
    if let Ok(wv28) = webview.cast::<ICoreWebView2_28>()
        // SAFETY: queries `ICoreWebView2Find` on live `ICoreWebView2_28`.
        && let Ok(find) = unsafe { wv28.Find() }
    {
        // SAFETY: stops the active find session and clears native highlights.
        let _ok = unsafe { find.Stop() };
    }
    if used_fallback {
        let handler = ExecuteScriptCompletedHandler::create(Box::new(|_res, _json| {
            wv::guard(|| {});
            Ok(())
        }));
        let script = HSTRING::from(FALLBACK_END_SCRIPT);
        // SAFETY: clears fallback CSS highlights on live `ICoreWebView2` with guarded handler.
        let _ok = unsafe { webview.ExecuteScript(PCWSTR::from_raw(script.as_ptr()), &handler) };
    }
}

/// Builds the JSON-parameterized fallback search script (query is serialized as a JSON string
/// literal and matched via plain `indexOf`, never `RegExp`). R4: stores nothing on `globalThis`;
/// `prev_index` is carried in Rust by [`FindState`].
pub(crate) fn build_fallback_script(
    query: &FindQuery,
    case: bool,
    word: bool,
    step: FindStep,
    prev_index: u32,
) -> Option<String> {
    let q_json = serde_json::to_string(query.as_str()).ok()?;
    let step_str = match step {
        FindStep::Start => "start",
        FindStep::Next => "next",
        FindStep::Prev => "prev",
    };
    Some(format!(
        "((q, cs, word, step, prevIndex) => {{ {FALLBACK_BODY} }})({q_json}, {case}, {word}, \"{step_str}\", {prev_index})"
    ))
}

fn run_fallback_script(
    webview: &ICoreWebView2,
    (prev_index, index_slot): (u32, Rc<Cell<u32>>),
    req: FindRequest<'_>,
    events: Events,
) {
    let Some(script) = build_fallback_script(req.query, req.case, req.word, req.step, prev_index)
    else {
        events(WebEvent::FindResult {
            reply: req.reply,
            value: Err("could not encode find query".to_owned()),
        });
        return;
    };
    let wide = HSTRING::from(script);
    let ev = events.clone();
    let reply = req.reply;
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |res, json_text| {
        wv::guard(|| {
            let value = match res {
                Ok(()) => view::decode_eval_json(&json_text, 256).and_then(|text| {
                    FindStatus::from_json(&text)
                        .ok_or_else(|| "invalid find status from page".to_owned())
                }),
                Err(e) => Err(format!("fallback find failed: {e}")),
            };
            if let Ok(status) = value {
                index_slot.set(status.index);
            }
            ev(WebEvent::FindResult { reply, value });
        });
        Ok(())
    }));
    // SAFETY: runs bounded plain-text fallback search on live `ICoreWebView2` with guarded handler.
    if let Err(e) = unsafe { webview.ExecuteScript(PCWSTR::from_raw(wide.as_ptr()), &handler) } {
        events(WebEvent::FindResult {
            reply,
            value: Err(format!("fallback find call failed: {e}")),
        });
    }
}

const FALLBACK_END_SCRIPT: &str = r#"(() => {
  if (typeof CSS !== 'undefined' && CSS.highlights) {
    CSS.highlights.delete('emblem-find');
    CSS.highlights.delete('emblem-find-current');
  }
})();"#;

const FALLBACK_BODY: &str = r#"
const MATCH_LIMIT = 10000;
const ALL = 'emblem-find', CURRENT = 'emblem-find-current';
const SKIP = { script: 1, style: 1, noscript: 1, template: 1 };
const needle = cs ? q : q.toLowerCase();
const WORD_CHAR = /[\p{L}\p{N}\p{M}_]/u;
const matches = [];
let capped = false;
const tw = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
let node;
while ((node = tw.nextNode())) {
  const p = node.parentElement;
  if (!p || SKIP[p.localName]) continue;
  const st = getComputedStyle(p);
  if (st.display === 'none' || st.visibility !== 'visible') continue;
  const raw = node.nodeValue || '';
  const hay = cs ? raw : raw.toLowerCase();
  let from = 0;
  for (;;) {
    const at = hay.indexOf(needle, from);
    if (at < 0) break;
    const end = at + needle.length;
    if (word) {
      const before = at > 0 ? raw[at - 1] : '';
      const after = end < raw.length ? raw[end] : '';
      if ((before && WORD_CHAR.test(before)) || (after && WORD_CHAR.test(after))) {
        from = at + 1;
        continue;
      }
    }
    if (matches.length >= MATCH_LIMIT) { capped = true; break; }
    const r = document.createRange();
    r.setStart(node, at);
    r.setEnd(node, end);
    matches.push(r);
    from = end;
  }
  if (capped) break;
}
const total = matches.length;
let index = 0;
if (total > 0) {
  if (step === 'start' || prevIndex <= 0) index = 1;
  else if (step === 'prev') index = prevIndex <= 1 ? total : prevIndex - 1;
  else index = prevIndex >= total ? 1 : prevIndex + 1;
}
if (typeof CSS !== 'undefined' && CSS.highlights && typeof Highlight === 'function') {
  CSS.highlights.delete(ALL);
  CSS.highlights.delete(CURRENT);
  if (total > 0) {
    CSS.highlights.set(ALL, new Highlight(...matches.slice(0, 1000)));
    CSS.highlights.set(CURRENT, new Highlight(matches[index - 1]));
  }
}
if (total > 0) {
  const el = matches[index - 1].startContainer.parentElement;
  if (el && el.scrollIntoView) el.scrollIntoView({ block: 'center', behavior: 'instant' });
}
return JSON.stringify({ index, total, capped });
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_from_native_enforces_find_status_invariants() {
        assert_eq!(status_from_native(-1, 0), FindStatus::NONE);
        assert_eq!(status_from_native(0, 0), FindStatus::NONE);
        assert_eq!(status_from_native(1, 0), FindStatus::NONE);
        assert_eq!(status_from_native(-1, -5), FindStatus::NONE);
        assert_eq!(
            status_from_native(2, 5),
            FindStatus {
                index: 2,
                total: 5,
                capped: false,
            }
        );
        // Clamps out-of-range active index cleanly.
        assert_eq!(
            status_from_native(0, 4),
            FindStatus {
                index: 1,
                total: 4,
                capped: false,
            }
        );
        assert_eq!(
            status_from_native(99, 4),
            FindStatus {
                index: 4,
                total: 4,
                capped: false,
            }
        );
        // Caps at MAX_MATCHES.
        assert_eq!(
            status_from_native(500, 15_000),
            FindStatus {
                index: 500,
                total: MAX_MATCHES,
                capped: true,
            }
        );
    }

    #[test]
    fn find_state_debug_redacts_query_for_r4() {
        let mut st = FindState::default();
        st.apply_mode(
            "super-secret-search-term",
            true,
            false,
            DispatchMode::Native,
        );
        let dbg = format!("{st:?}");
        assert!(!dbg.contains("super-secret-search-term"), "R4 leak: {dbg}");
        assert!(st.can_step_native("super-secret-search-term", true, false));
        assert!(!st.can_step_native("super-secret-search-term", false, false));
        assert!(!st.take_end());
        assert!(!st.can_step_native("super-secret-search-term", true, false));
    }

    #[test]
    fn fallback_script_escapes_query_never_uses_regexp_and_leaves_no_global_for_r4() {
        let q = FindQuery::parse("a.*b\"(c)").unwrap().unwrap();
        let script = build_fallback_script(&q, false, true, FindStep::Next, 3).unwrap();
        assert!(!script.contains("new RegExp"));
        assert!(
            !script.contains("globalThis"),
            "R4: no page-readable global"
        );
        assert!(
            !script.contains("__emblemFind"),
            "R4: no page-readable global"
        );
        assert!(!FALLBACK_END_SCRIPT.contains("globalThis"));
        assert!(script.contains("hay.indexOf(needle, from)"));
        assert!(script.contains(r#""a.*b\"(c)""#));
        assert!(script.ends_with(", 3)"));

        // Rust-side cursor keeps index for same fallback query and resets on new query / end.
        let mut st = FindState::default();
        let (p0, slot) = st.prepare_fallback("needle", false, false, FindStep::Start);
        assert_eq!(p0, 0);
        st.apply_mode("needle", false, false, DispatchMode::Fallback);
        slot.set(2);
        let (p1, _) = st.prepare_fallback("needle", false, false, FindStep::Next);
        assert_eq!(p1, 2);
        let (p2, _) = st.prepare_fallback("other", false, false, FindStep::Next);
        assert_eq!(p2, 0);
        assert!(st.take_end());
        assert_eq!(slot.get(), 0);
    }
}
