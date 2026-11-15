//! Hide anything (the Curtain, F7): what a page hides for a person, and the element picker that
//! chooses it.
//!
//! # The sheet (`Effect::SetHidden`)
//!
//! **Mechanism: a per-host user style sheet** (`spi::host_sheet`, WebKit's `_WKUserStyleSheet`),
//! not a user script and not a `<style>` in the page. WebKit applies it to the document before the
//! first style recalculation, so an element it hides never has a layout box (WindowServer test
//! `hidden_before_first_paint`, with a control); it leaves nothing in the page's DOM or
//! `document.styleSheets` for a page to remove or detect; and at the user's cascade level its
//! `!important` beats a page's own `!important` (`hidden_beats_the_pages_own_important`).
//!
//! - **One sheet per view, for one host.** `Sheets` holds what the engine told us
//!   (`Effect::SetHidden`): the person's rules per host, and what a private or bench tab hid for
//!   itself per tab and host. A view's `Slot` holds the one sheet its controller has now: the sheet
//!   of the host its page is on, or is going to (the main-frame navigation policy decides, before
//!   the new document exists), made of the person's rules for that host and the tab's own. A host
//!   with no rules gets no sheet at all (no empty one): a tab on it carries nothing.
//! - **The sheet is matched to its host** (`*://host/*`, `spi::host_pattern`) as well as swapped
//!   at navigation. A window a page opens shares its opener's controller, and a late swap must not
//!   hide anything on another host: the pattern makes a sheet that is on the wrong page do
//!   nothing. Each view owns its own sheet object, so two views on one controller never take each
//!   other's away.
//! - **When it changes (`Slot::arm`).** At the policy decision of a main-frame `http(s)`
//!   navigation that is allowed (the destination's host), at commit, at the end of a load and on a
//!   failed one (the host of the page the view is really on: a navigation that never commits puts
//!   the old page's sheet back), when a window is adopted by its tab, and when the engine sends a
//!   `SetHidden` that concerns the view (a live page takes the new sheet at once: no reload).
//!   Main frame only (`forMainFrameOnly`).
//!   **The sheet is the same only for the same host *and* the same text** (`is_current`): its match
//!   pattern is its host's, so two hosts with equal text of sheet (`#cookie-banner` hidden on
//!   `example.com` and on `www.example.com`) need a sheet each, and a tab that goes from one to the
//!   other gets the second's (WindowServer test `hidden_follows_between_hosts_with_the_same_sheet`).
//! - **Without the SPI** (`spi::has_host_sheets` false) nothing is hidden by sheet. That is the
//!   capability `Capabilities::host_style_sheets`; the app copies it into the state and
//!   `curtain.pick` is refused ("this version of macOS cannot hide parts of a page") rather than
//!   ending with "Hidden." and nothing hidden.
//!
//! # The picker (`Effect::StartPick`, `Effect::EndPick`)
//!
//! `PICKER_SCRIPT` runs in the isolated world (`eval::WORLD_NAME`) only while a pick is on. It
//! draws one overlay element (fixed, `pointer-events: none`, the highest z-index, appended to
//! `documentElement`), outlines what is under the pointer, and on a click builds a selector in the
//! Rust grammar (`emblem_domain::curtain`): a plain `#id` if it is unique in the document, else the
//! element's plain classes if they select it alone, else an `nth-of-type` path from the nearest
//! ancestor with a unique plain id or from `body`; it checks with `querySelectorAll` that the
//! selector matches that element and no other, and answers "no selector" rather than a broad one.
//! Its listeners are on `window` in the capture phase and ignore events whose `isTrusted` is false
//! (a page cannot drive the picker by synthesising events, and its own events are not touched); the
//! person's click, and the other mouse, pointer and touch events of it, are prevented and stopped
//! so the page does not act on a click it is not meant to get. Esc cancels. When the pick ends
//! (click, Esc, `EndPick`) the overlay and every listener are removed and nothing is left in the
//! DOM. It uses no timer: the timeout is the engine's. A click made with the keyboard (Enter or
//! Space on a focused control: `detail` 0, at (0, 0)) is stopped and picks nothing.
//!
//! **Limits** (Task 13, kept): the picker is in the main frame only, so a click inside an iframe
//! is the iframe's (it never reaches the picker's listeners): the pick stays on until Esc or the
//! engine's timeout. A label's text is cut per text node (200 units, never half a pair) before its
//! white space is collapsed, then to `MAX_LABEL` characters. The sheet of a private or bench tab is
//! the person's rules for the host joined with the tab's own (`Sheets`), each held to
//! `MAX_CSS_BYTES` by the domain, so one sheet can reach twice that; it is neither cut nor
//! refused (a person's rules past the cap are left out of their sheet, silently, by `css_of`).
//!
//! **What the page can do about it.** The picker's answer goes through the script message handler
//! `HANDLER_NAME`, registered in the isolated world only: the page's own scripts cannot call it
//! (`page_cannot_post_to_curtain_handler`). A page that listens for clicks on `window` in the capture
//! phase *before* a pick starts sees the pick's click before the picker stops it (listeners on one
//! target run in the order they were added); only a script installed at every document start could
//! come first, and the Curtain installs nothing in a page that is not being picked.
//!
//! **Bounded input.** The handler length-checks every string the page's text can reach before it is
//! copied (`NSString::length` counts UTF-16 units, a read of a number): the selector at most
//! `MAX_SELECTOR_UNITS`, the label at most `MAX_LABEL_UNITS`, the dictionary at most `MAX_KEYS`
//! entries. An answer that is not that shape ends the pick as `PickEnd::Failed`. A string is read
//! from its UTF-16 units (`text::text_of`), never with `NSString::to_string()`: a page's text can
//! hold half a surrogate pair, `UTF8String` answers NULL for it and a debug build of objc2 0.6.5
//! aborts on that (R5); the half becomes U+FFFD. The picker itself cuts a label by code point, so it
//! never makes such a string out of an emoji across the cut.
//!
//! The message handler runs inside `wk::guard` (R5).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;

use emblem_domain::curtain::{MAX_LABEL_CHARS, MAX_SELECTOR_CHARS};
use emblem_engine::{PickEnd, WebEvent};
use emblem_primitives::{ReplyId, TabId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
};

use crate::delegates::Delegate;
use crate::{eval, spi, wk};

/// The name of the script message handler (in the isolated world only).
pub const HANDLER_NAME: &str = "emblemCurtain";

/// The longest selector the handler copies, in UTF-16 units: the grammar's own cap.
pub(crate) const MAX_SELECTOR_UNITS: usize = MAX_SELECTOR_CHARS;
/// The longest label the handler copies, in UTF-16 units: the picker sends at most
/// `MAX_LABEL_CHARS`; this leaves room for a script that sends a bit more.
pub(crate) const MAX_LABEL_UNITS: usize = MAX_LABEL_CHARS * 5;
/// The most entries of the answer's dictionary.
const MAX_KEYS: usize = 8;

/// What the engine told us to hide (`Effect::SetHidden`), shared by every view's delegate.
#[derive(Debug, Default)]
pub(crate) struct Sheets {
    /// The person's rules: host to sheet.
    world: HashMap<String, String>,
    /// What a private or bench tab hid for itself: tab, then host, to sheet.
    tabs: HashMap<TabId, HashMap<String, String>>,
}

impl Sheets {
    /// `Effect::SetHidden`: the sheet of `host` for `tab` (`None`: the person's), or nothing when
    /// `css` is empty.
    pub(crate) fn set(&mut self, tab: Option<TabId>, host: &str, css: &str) {
        match tab {
            None => {
                if css.is_empty() {
                    self.world.remove(host);
                } else {
                    self.world.insert(host.to_owned(), css.to_owned());
                }
            }
            Some(tab) => {
                let hosts = self.tabs.entry(tab).or_default();
                if css.is_empty() {
                    hosts.remove(host);
                } else {
                    hosts.insert(host.to_owned(), css.to_owned());
                }
                if hosts.is_empty() {
                    self.tabs.remove(&tab);
                }
            }
        }
    }

    /// What `tab`'s page on `host` gets: the person's sheet and then the tab's own (empty: none).
    pub(crate) fn css_for(&self, tab: Option<TabId>, host: &str) -> String {
        let mut css = self.world.get(host).cloned().unwrap_or_default();
        if let Some(own) = tab
            .and_then(|t| self.tabs.get(&t))
            .and_then(|hosts| hosts.get(host))
        {
            css.push_str(own);
        }
        css
    }

    /// How many hosts the person has rules for, and how many tabs hide something of their own.
    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.world.len(), self.tabs.len())
    }
}

/// The curtain of one engine: what to hide, shared with the delegates (weakly).
#[derive(Debug, Default)]
pub(crate) struct Curtain {
    pub(crate) sheets: RefCell<Sheets>,
}

impl Curtain {
    /// What `tab`'s page on `host` gets (`Sheets::css_for`).
    pub(crate) fn css_for(&self, tab: Option<TabId>, host: &str) -> String {
        self.sheets
            .try_borrow()
            .map(|s| s.css_for(tab, host))
            .unwrap_or_default()
    }
}

/// The sheet a view's controller has now: for which host (its match pattern is that host's), with
/// what text.
struct Installed {
    host: String,
    css: String,
    sheet: Retained<AnyObject>,
}

/// Is the sheet a view has (`installed`: its host and text) the one it should have for a page on
/// `host` with the sheet text `css`? The sheet is matched to its host (`*://host/*`), so it is the
/// same only when the host is the same **and** the text is: two hosts with equal text of sheet need
/// a sheet each (the one left from the first matches nothing on the second). No sheet is wanted
/// for no text.
fn is_current(installed: Option<(&str, &str)>, host: Option<&str>, css: &str) -> bool {
    match installed {
        Some((on_host, on_css)) => host == Some(on_host) && on_css == css,
        None => css.is_empty(),
    }
}

/// One view's curtain: the host its page is on (or going to), and the sheet that is on its
/// controller for it, if there is one.
#[derive(Default)]
pub(crate) struct Slot {
    host: Option<String>,
    installed: Option<Installed>,
}

impl Slot {
    /// The host the view's page is on, or is going to.
    pub(crate) fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// Is a sheet on the controller now?
    pub(crate) fn has_sheet(&self) -> bool {
        self.installed.is_some()
    }

    /// The view is on `host` (`None`: a page with no host the Curtain keeps rules for): its
    /// controller gets the sheet `curtain` has for it, in place of the one it had. Nothing happens
    /// when the sheet is the same (the same host and the same text: `is_current`), and a host with no
    /// rules leaves no sheet.
    pub(crate) fn arm(
        &mut self,
        mtm: MainThreadMarker,
        web: &WKWebView,
        curtain: &Curtain,
        tab: Option<TabId>,
        host: Option<&str>,
    ) {
        let css = host.map(|h| curtain.css_for(tab, h)).unwrap_or_default();
        self.host = host.map(str::to_owned);
        let on = self
            .installed
            .as_ref()
            .map(|on| (on.host.as_str(), on.css.as_str()));
        if is_current(on, host, &css) {
            return;
        }
        // SAFETY: property reads of a live view on the main thread.
        let controller = unsafe { web.configuration().userContentController() };
        if let Some(old) = self.installed.take() {
            spi::remove_sheet(&controller, &old.sheet);
        }
        let (Some(host), false) = (host, css.is_empty()) else {
            return;
        };
        if let Some(sheet) = spi::host_sheet(mtm, &css, host) {
            spi::add_sheet(&controller, &sheet);
            self.installed = Some(Installed {
                host: host.to_owned(),
                css,
                sheet,
            });
        }
    }

    /// The view goes: its sheet is taken off the controller (a window shares its opener's).
    pub(crate) fn clear(&mut self, web: &WKWebView) {
        if let Some(old) = self.installed.take() {
            // SAFETY: property reads of a live view on the main thread.
            let controller = unsafe { web.configuration().userContentController() };
            spi::remove_sheet(&controller, &old.sheet);
        }
        self.host = None;
    }
}

/// The host of the page at `url` as the Curtain keeps rules for it (`curtain::host_of`): `None`
/// for a page that is not `http(s)` or has no usable host.
pub(crate) fn host_of_text(url: &str) -> Option<String> {
    emblem_primitives::SiteUrl::parse(url)
        .ok()
        .and_then(|u| emblem_domain::curtain::host_of(&u))
}

/// `host_of_text` of the address in `url`, if it is within the limit (`text::url_text`): one over
/// 2 MiB is not copied or scanned and names no host. The page's address is read here at every commit,
/// finish and failure and at a wake, and a page can make its own address that long without a
/// navigation (`history.pushState`).
pub(crate) fn host_of_nsstring(url: &objc2_foundation::NSString) -> Option<String> {
    crate::text::url_text(url)
        .ok()
        .and_then(|text| host_of_text(&text))
}

/// The picker, a function of the pick's token (see the module docs). One line per concern, no
/// timers, no `eval`, nothing sent but the token and strings it checked.
pub(crate) const PICKER_SCRIPT: &str = r#"(function (token) {
  var previous = window.__emblemPick;
  if (previous && previous.stop) { previous.stop(); }
  var doc = document, root = doc.documentElement;
  if (!root) { return 'nodoc'; }
  var MAX_SELECTOR = 512, MAX_COMPOUNDS = 12, MAX_NTH = 999, MAX_LABEL = 40, MAX_LABEL_NODES = 500;
  var MAX_CLASSES = 8, MAX_CLASS_ATTR = 4096, MAX_SIBLINGS = 5000;
  var IDENT = '-?[A-Za-z_][A-Za-z0-9_-]*';
  var COMPOUND = '(?:[A-Za-z][A-Za-z0-9-]*)?(?:#' + IDENT + '|\\.' + IDENT + '|:nth-of-type\\([1-9][0-9]{0,2}\\))*';
  var IDENT_RE = new RegExp('^' + IDENT + '$');
  var TAG_RE = /^[A-Za-z][A-Za-z0-9-]*$/;
  var GRAMMAR = new RegExp('^' + COMPOUND + '(?:[ >]' + COMPOUND + ')*$');
  var box = null, finished = false, lastX = -1, lastY = -1, listeners = [];
  var post = function (m) {
    try { window.webkit.messageHandlers.emblemCurtain.postMessage(m); } catch (e) {}
  };
  function isPage(el) { return el === root || el === doc.body || el === doc.head; }
  function plain(s) { return typeof s === 'string' && s.length <= 255 && IDENT_RE.test(s); }
  function onlyIs(sel, el) {
    try { var l = doc.querySelectorAll(sel); return l.length === 1 && l[0] === el; } catch (e) { return false; }
  }
  function tagOf(el) { var t = el.localName; return typeof t === 'string' && TAG_RE.test(t) ? t : ''; }
  function classesOf(el) {
    var c = el.getAttribute('class');
    if (!c) { return []; }
    var parts = c.slice(0, MAX_CLASS_ATTR).split(/\s+/), out = [];
    for (var i = 0; i < parts.length && out.length < MAX_CLASSES; i++) {
      if (parts[i] && plain(parts[i])) { out.push(parts[i]); }
    }
    return out;
  }
  // A selector that names el and nothing else, by its id or its classes (or null).
  function alone(el) {
    var id = el.getAttribute('id');
    if (plain(id) && onlyIs('#' + id, el)) { return '#' + id; }
    var tag = tagOf(el), cl = classesOf(el), s, i;
    for (i = 0; i < cl.length; i++) {
      s = '.' + cl[i];
      if (onlyIs(s, el)) { return s; }
      if (tag) { s = tag + '.' + cl[i]; if (onlyIs(s, el)) { return s; } }
    }
    if (cl.length > 1) {
      s = '.' + cl.join('.');
      if (onlyIs(s, el)) { return s; }
      if (tag) { s = tag + s; if (onlyIs(s, el)) { return s; } }
    }
    return null;
  }
  // `tag` or `tag:nth-of-type(k)`: its place among its parent's children of that tag.
  function piece(el) {
    var tag = tagOf(el), p = el.parentNode;
    if (!tag || !p) { return null; }
    var same = 0, at = 0, steps = 0;
    for (var n = p.firstElementChild; n; n = n.nextElementSibling) {
      if (++steps > MAX_SIBLINGS) { return null; }
      if (n.localName === el.localName && n.namespaceURI === el.namespaceURI) {
        same++;
        if (n === el) { at = same; }
      }
    }
    if (!at || at > MAX_NTH) { return null; }
    return same === 1 ? tag : tag + ':nth-of-type(' + at + ')';
  }
  function build(el) {
    if (!el || el.nodeType !== 1 || isPage(el)) { return null; }
    var sel = alone(el);
    if (!sel) {
      var parts = [], node = el, anchor = null;
      while (node && !anchor) {
        if (node === doc.body) { anchor = 'body'; break; }
        if (node === root) { anchor = 'html'; break; }
        if (node !== el) {
          var id = node.getAttribute && node.getAttribute('id');
          if (plain(id) && onlyIs('#' + id, node)) { anchor = '#' + id; break; }
        }
        if (parts.length >= MAX_COMPOUNDS - 1) { return null; }
        var one = piece(node);
        if (!one) { return null; }
        parts.unshift(one);
        node = node.parentNode;
        if (!node || node.nodeType !== 1) { return null; }
      }
      if (!anchor) { return null; }
      sel = anchor + '>' + parts.join('>');
    }
    var compounds = sel.split(/[ >]/);
    if (sel.length > MAX_SELECTOR || !GRAMMAR.test(sel) || compounds.length > MAX_COMPOUNDS) { return null; }
    // The Rust grammar's other rule: every compound names something (a tag, an id or a class), never
    // `:nth-of-type(N)` alone, which WebKit matches on html, head and body too.
    for (var c = 0; c < compounds.length; c++) {
      if (!/^[A-Za-z]|[#.]/.test(compounds[c])) { return null; }
    }
    var last = compounds[compounds.length - 1].match(/^[A-Za-z][A-Za-z0-9-]*/);
    if (last && /^(html|body|head)$/i.test(last[0])) { return null; }
    return onlyIs(sel, el) ? sel : null;
  }
  // The first `n` code points of `s`, never half of a pair of UTF-16 units (a page's text can have an
  // emoji across the cut; half a pair is not a string the app can read).
  function cut(s, n) { return Array.from(s).slice(0, n).join(''); }
  // The first `n` UTF-16 units of `s`, one fewer when the last would be half a pair: a cheap first
  // cut of a long text (no array of its code points) that leaves no half behind either.
  function head(s, n) {
    var t = s.slice(0, n), c = t.charCodeAt(t.length - 1);
    return c >= 0xD800 && c <= 0xDBFF ? t.slice(0, -1) : t;
  }
  function labelOf(el) {
    var text = '', n = 0, node, w = doc.createTreeWalker(el, 4);
    while (text.length < MAX_LABEL && n++ < MAX_LABEL_NODES && (node = w.nextNode())) {
      var p = node.parentNode;
      if (p && /^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE)$/i.test(p.nodeName)) { continue; }
      var v = node.nodeValue;
      if (v) { text += ' ' + head(v, 200); }
    }
    text = cut(text.replace(/\s+/g, ' ').trim(), MAX_LABEL);
    if (!text) {
      text = cut(head(el.getAttribute('aria-label') || el.getAttribute('alt') || el.getAttribute('title') || '', 200)
        .replace(/\s+/g, ' ').trim(), MAX_LABEL);
    }
    var tag = el.localName || 'element';
    return cut(text ? tag + ' ' + text : tag, 80);
  }
  function ensureBox() {
    if (box) { return box; }
    box = doc.createElement('div');
    box.style.cssText = 'all:initial;position:fixed;pointer-events:none;z-index:2147483647;' +
      'box-sizing:border-box;border:2px solid #0a84ff;background:rgba(10,132,255,0.18);' +
      'left:0;top:0;width:0;height:0;display:none';
    root.appendChild(box);
    return box;
  }
  function hover() {
    if (finished || lastX < 0) { return; }
    var el = doc.elementFromPoint(lastX, lastY), b = ensureBox();
    if (!el || isPage(el)) { b.style.display = 'none'; return; }
    var r = el.getBoundingClientRect();
    b.style.left = r.left + 'px'; b.style.top = r.top + 'px';
    b.style.width = r.width + 'px'; b.style.height = r.height + 'px';
    b.style.display = 'block';
  }
  function stop() {
    if (finished) { return; }
    finished = true;
    for (var i = 0; i < listeners.length; i++) {
      window.removeEventListener(listeners[i][0], listeners[i][1], { capture: true });
    }
    listeners = [];
    if (box && box.parentNode) { box.parentNode.removeChild(box); }
    box = null;
    if (window.__emblemPick === api) { delete window.__emblemPick; }
  }
  function choose(el) {
    var sel = build(el), label = sel ? labelOf(el) : '';
    stop();
    if (sel) { post({ t: token, k: 'picked', s: sel, l: label }); }
    else { post({ t: token, k: 'none' }); }
  }
  function swallow(e) { e.preventDefault(); e.stopImmediatePropagation(); }
  function onMove(e) {
    if (!e.isTrusted) { return; }
    lastX = e.clientX; lastY = e.clientY; hover();
  }
  function onScroll(e) { if (!e.isTrusted) { return; } hover(); }
  function onBlocked(e) {
    if (!e.isTrusted) { return; }
    swallow(e);
    // A click the keyboard made (Enter or Space on a focused control: `detail` 0) has no point, and
    // its coordinates (0, 0) would pick the top-left element: it is stopped and picks nothing.
    if (e.type === 'click' && e.detail !== 0 && !finished) { choose(doc.elementFromPoint(e.clientX, e.clientY)); }
  }
  function onKey(e) {
    if (!e.isTrusted || e.key !== 'Escape') { return; }
    swallow(e);
    stop();
    post({ t: token, k: 'cancelled' });
  }
  function on(type, fn) {
    window.addEventListener(type, fn, { capture: true, passive: false });
    listeners.push([type, fn]);
  }
  var api = { stop: stop };
  window.__emblemPick = api;
  on('mousemove', onMove); on('pointermove', onMove); on('scroll', onScroll);
  ['click', 'dblclick', 'auxclick', 'mousedown', 'mouseup', 'pointerdown', 'pointerup',
   'touchstart', 'touchend', 'contextmenu'].forEach(function (t) { on(t, onBlocked); });
  on('keydown', onKey);
  ensureBox();
  return 'started';
})"#;

/// What takes the picker out of the page: its overlay and listeners go. A page with none does
/// nothing.
pub(crate) const END_SCRIPT: &str = "(function () { var p = window.__emblemPick; if (p && p.stop) { p.stop(); } return 'ended'; })()";

/// Starts the picker of pick `token` in `tab`'s page. A script that cannot run ends the pick as
/// `Failed`.
pub(crate) fn start(
    web: &WKWebView,
    world: &WKContentWorld,
    tab: TabId,
    token: ReplyId,
    events: crate::Events,
) {
    let script = format!("{PICKER_SCRIPT}({})", token.0);
    let done = block2::RcBlock::new(
        move |result: *mut AnyObject, error: *mut objc2_foundation::NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes a valid result or nil, alive for the call.
                let text = unsafe { result.as_ref() }
                    .and_then(|r| eval::result_text(Some(r), "started".len()).ok());
                if !error.is_null() || text.as_deref() != Some("started") {
                    events(WebEvent::PickEnded {
                        tab,
                        token,
                        why: PickEnd::Failed,
                    });
                }
            });
        },
    );
    // SAFETY: `web`, the script, `world` and the handler are live; a nil frame is the main frame;
    // WebKit copies the handler and calls it once, on the main thread.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&script),
            None,
            world,
            Some(&done),
        );
    }
}

/// Takes the picker out of `web`'s page (`EndPick`). No answer.
pub(crate) fn end(web: &WKWebView, world: &WKContentWorld) {
    // SAFETY: `web`, the script and `world` are live; a nil frame is the main frame; a nil handler
    // is allowed.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(END_SCRIPT),
            None,
            world,
            None,
        );
    }
}

/// What the picker's answer said, once checked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Picked { selector: String, label: String },
    Cancelled,
    NoSelector,
}

/// The answer `body` (a `WKScriptMessage.body`) holds, with the pick it is for: `Err(Some(token))`
/// when it is not one the web engine will take (wrong shape, too long) but names its pick, so the
/// pick can end; `Err(None)` when not even that can be told. Every string is length-checked on the
/// object before it is copied.
pub(crate) fn read_answer(body: &AnyObject) -> Result<(ReplyId, Answer), Option<ReplyId>> {
    let Some(dict) = body.downcast_ref::<NSDictionary>() else {
        return Err(None);
    };
    if dict.count() > MAX_KEYS {
        return Err(None);
    }
    let field = |key: &str| -> Option<Retained<AnyObject>> {
        let key = NSString::from_str(key);
        // SAFETY: `dict` is a live NSDictionary (checked above); `objectForKey:` takes an object
        // and answers an object or nil.
        unsafe { msg_send![dict, objectForKey: &*key] }
    };
    let token = field("t")
        .and_then(|n| n.downcast_ref::<NSNumber>().map(NSNumber::as_i64))
        .and_then(|n| u64::try_from(n).ok())
        .map(ReplyId)
        .ok_or(None)?;
    let text = |key: &str, max: usize| -> Option<String> {
        let value = field(key)?;
        let string = value.downcast_ref::<NSString>()?;
        // The length of the object is checked before anything of it is copied, and its UTF-16 units
        // are read, not `to_string()` (which aborts a debug build on half a surrogate pair): see `text`.
        crate::text::text_of(string, max)
    };
    let kind = text("k", 16).ok_or(Some(token))?;
    match kind.as_str() {
        "cancelled" => Ok((token, Answer::Cancelled)),
        "none" => Ok((token, Answer::NoSelector)),
        "picked" => {
            let selector = text("s", MAX_SELECTOR_UNITS).ok_or(Some(token))?;
            let label = text("l", MAX_LABEL_UNITS).ok_or(Some(token))?;
            Ok((token, Answer::Picked { selector, label }))
        }
        _ => Err(Some(token)),
    }
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; no ivars; main thread
    // only. The protocol method has the exact signature WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkCurtainHandler"]
    pub(crate) struct CurtainHandler;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for CurtainHandler {}

    // SAFETY: matches `WKScriptMessageHandler`'s declaration (objc2-web-kit's).
    unsafe impl WKScriptMessageHandler for CurtainHandler {
        // SAFETY: `- userContentController:didReceiveScriptMessage:`.
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            wk::guard(|| {
                // SAFETY: a property read of a live message on the main thread.
                let Some(web) = (unsafe { message.webView() }) else {
                    return;
                };
                // SAFETY: a property read of a live view on the main thread.
                let delegate = unsafe { web.navigationDelegate() };
                let Some(delegate) = delegate
                    .as_deref()
                    .and_then(|d| AsRef::<AnyObject>::as_ref(d).downcast_ref::<Delegate>())
                else {
                    return;
                };
                // SAFETY: a property read of a live message on the main thread.
                let body = unsafe { message.body() };
                delegate.picked(read_answer(&body));
            });
        }
    }
);

impl CurtainHandler {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

/// Puts the picker's message handler in `controller`, under `HANDLER_NAME` in `world`. Once per
/// controller: WebKit throws if a name is added twice, so a configuration WebKit hands over for a
/// new window (which shares its opener's controller) is never given it again. No script is added:
/// the picker is run only when a pick starts.
pub(crate) fn install(
    controller: &WKUserContentController,
    handler: &CurtainHandler,
    world: &WKContentWorld,
) {
    let handler = objc2::runtime::ProtocolObject::from_ref(handler);
    // SAFETY: live objects on the main thread; the name is added to this controller only here,
    // once, when its configuration is made (`WkEngine::make_view`).
    unsafe {
        controller.addScriptMessageHandler_contentWorld_name(
            handler,
            world,
            &NSString::from_str(HANDLER_NAME),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WC-3: the Curtain reads the page's address at every commit, finish and failure, and at a wake;
    /// an address a page made over 2 MiB without a policy decision (`history.pushState`) must not be
    /// copied and scanned each time: over the limit it names no host (no sheet change), and an
    /// ordinary address is read as before.
    #[test]
    fn the_host_of_an_address_over_the_limit_is_not_read() {
        use crate::text::{MAX_COMMITTED_URL_UNITS, ns};
        let units = |text: &str, pad: usize| -> Vec<u16> {
            text.encode_utf16()
                .chain(std::iter::repeat_n(0x61, pad))
                .collect()
        };
        let head = "https://a.example/?q=";
        let at_limit = ns(&units(head, MAX_COMMITTED_URL_UNITS - head.len()));
        assert_eq!(host_of_nsstring(&at_limit).as_deref(), Some("a.example"));
        // One unit over, and 3 MiB: a valid address that names a host, and none is read.
        let over = ns(&units(head, MAX_COMMITTED_URL_UNITS - head.len() + 1));
        assert_eq!(host_of_nsstring(&over), None);
        assert_eq!(host_of_nsstring(&ns(&units(head, 3 << 20))), None);
        // Not an http(s) page, or no text: none, as before.
        assert_eq!(host_of_nsstring(&ns(&units("about:blank", 0))), None);
    }

    #[test]
    fn a_tab_gets_the_persons_sheet_and_then_its_own() {
        let mut s = Sheets::default();
        s.set(None, "a.test", "#a{display:none!important}\n");
        s.set(Some(TabId(2)), "a.test", "#own{display:none!important}\n");
        s.set(Some(TabId(2)), "b.test", ".b{display:none!important}\n");
        assert_eq!(
            s.css_for(Some(TabId(2)), "a.test"),
            "#a{display:none!important}\n#own{display:none!important}\n"
        );
        // Another tab sees only the person's; a host with nothing has no sheet at all.
        assert_eq!(
            s.css_for(Some(TabId(3)), "a.test"),
            "#a{display:none!important}\n"
        );
        assert_eq!(s.css_for(None, "a.test"), "#a{display:none!important}\n");
        assert_eq!(s.css_for(Some(TabId(3)), "b.test"), "");
        assert_eq!(s.css_for(Some(TabId(2)), "c.test"), "");
        assert_eq!(s.counts(), (1, 1));
        // An empty sheet forgets; the tab's entry goes with its last host.
        s.set(Some(TabId(2)), "a.test", "");
        s.set(Some(TabId(2)), "b.test", "");
        s.set(None, "a.test", "");
        assert_eq!(s.counts(), (0, 0));
        assert_eq!(s.css_for(Some(TabId(2)), "a.test"), "");
    }

    #[test]
    fn a_sheet_is_current_only_for_its_own_host_and_text() {
        let css = "#a{display:none!important}\n";
        // Nothing installed: nothing is wanted for no text, a sheet for any.
        assert!(is_current(None, Some("a.test"), ""));
        assert!(is_current(None, None, ""));
        assert!(!is_current(None, Some("a.test"), css));
        // Installed for a host with this text.
        let on = Some(("a.test", css));
        assert!(is_current(on, Some("a.test"), css));
        // The same text on another host is NOT the same sheet (its pattern is the first host's).
        assert!(!is_current(on, Some("b.test"), css));
        assert!(!is_current(on, Some("www.a.test"), css));
        // The same host with other text, no text, and no host at all.
        assert!(!is_current(
            on,
            Some("a.test"),
            "#b{display:none!important}\n"
        ));
        assert!(!is_current(on, Some("a.test"), ""));
        assert!(!is_current(on, None, ""));
    }

    #[test]
    fn a_page_s_host_is_the_curtain_s_host() {
        assert_eq!(
            host_of_text("https://News.Example:8443/a?b#c").as_deref(),
            Some("news.example")
        );
        assert_eq!(
            host_of_text("http://127.0.0.1:3000/").as_deref(),
            Some("127.0.0.1")
        );
        for none in [
            "about:blank",
            "file:///a.html",
            "emblem://hidden",
            "not a url",
            "http://[::1]/",
        ] {
            assert_eq!(host_of_text(none), None, "{none}");
        }
    }

    #[test]
    fn the_picker_is_one_function_of_the_token_with_no_timer_and_no_network() {
        assert!(PICKER_SCRIPT.starts_with("(function (token) {"));
        assert!(PICKER_SCRIPT.ends_with("})"));
        // Run as `(…)(token)`; the token is the only thing put in.
        for forbidden in [
            "setTimeout",
            "setInterval",
            "requestAnimationFrame",
            "fetch(",
            "XMLHttpRequest",
            "eval(",
            "Function(",
            "innerHTML",
            "outerHTML",
            "document.write",
            "location",
            "sendBeacon",
            "WebSocket",
        ] {
            assert!(!PICKER_SCRIPT.contains(forbidden), "{forbidden}");
        }
        // Every listener is in the capture phase and ignores untrusted events.
        assert!(PICKER_SCRIPT.contains("{ capture: true, passive: false }"));
        assert!(PICKER_SCRIPT.contains("{ capture: true }"));
        assert_eq!(PICKER_SCRIPT.matches("!e.isTrusted").count(), 4);
        for event in [
            "'click'",
            "'dblclick'",
            "'auxclick'",
            "'mousedown'",
            "'mouseup'",
            "'pointerdown'",
            "'pointerup'",
            "'touchstart'",
            "'touchend'",
            "'contextmenu'",
            "'keydown'",
            "'mousemove'",
            "'pointermove'",
            "'scroll'",
        ] {
            assert!(PICKER_SCRIPT.contains(event), "{event}");
        }
        assert!(PICKER_SCRIPT.contains("e.preventDefault(); e.stopImmediatePropagation();"));
        // Task 13 carry-over (Task 17): a keyboard-made click picks nothing, and no label piece is
        // cut with a plain `slice` (half a pair).
        assert!(PICKER_SCRIPT.contains("e.type === 'click' && e.detail !== 0 && !finished"));
        assert!(!PICKER_SCRIPT.contains(".slice(0, 200)"));
        assert_eq!(PICKER_SCRIPT.matches("head(").count(), 3);
        // One overlay element: fixed, pointer-events none, the highest z-index, on the root.
        for part in [
            "position:fixed",
            "pointer-events:none",
            "z-index:2147483647",
            "root.appendChild(box)",
        ] {
            assert!(PICKER_SCRIPT.contains(part), "{part}");
        }
        // It posts only to its own handler.
        assert!(PICKER_SCRIPT.contains(&format!("messageHandlers.{HANDLER_NAME}.postMessage")));
    }

    #[test]
    fn the_picker_refuses_a_compound_that_names_nothing_as_the_grammar_does() {
        // Every compound of what it answers has a tag, an id or a class: the check is in the script,
        // and the path it builds gives each piece a tag first (`piece` answers null for an element
        // whose name is not a plain tag, so no piece is `:nth-of-type(N)` alone).
        assert!(
            PICKER_SCRIPT.contains("if (!/^[A-Za-z]|[#.]/.test(compounds[c])) { return null; }")
        );
        assert!(PICKER_SCRIPT.contains("if (!tag || !p) { return null; }"));
        assert!(PICKER_SCRIPT.contains("same === 1 ? tag : tag + ':nth-of-type(' + at + ')'"));
    }

    #[test]
    fn the_picker_s_limits_are_the_rust_grammar_s() {
        assert!(PICKER_SCRIPT.contains(&format!("MAX_SELECTOR = {MAX_SELECTOR_CHARS}")));
        assert!(PICKER_SCRIPT.contains(&format!(
            "MAX_COMPOUNDS = {}",
            emblem_domain::curtain::MAX_COMPOUNDS
        )));
        assert!(PICKER_SCRIPT.contains(&format!("MAX_NTH = {}", emblem_domain::curtain::MAX_NTH)));
        // The label is at most 80 characters, as the domain keeps it.
        assert!(PICKER_SCRIPT.contains(&format!("MAX_LABEL = {}", 40)));
        assert!(PICKER_SCRIPT.contains(&format!(
            "cut(text ? tag + ' ' + text : tag, {MAX_LABEL_CHARS})"
        )));
        // Cut by code point, never by UTF-16 unit: no label is made with `.slice` on the page's text.
        assert!(
            PICKER_SCRIPT
                .contains("function cut(s, n) { return Array.from(s).slice(0, n).join(''); }")
        );
        assert!(!PICKER_SCRIPT.contains(".trim().slice(0,"));
        // What the handler copies is bounded above what the script can send.
        const { assert!(MAX_LABEL_UNITS >= MAX_LABEL_CHARS) };
        assert_eq!(MAX_SELECTOR_UNITS, 512);
    }

    #[test]
    fn the_end_script_only_stops_a_picker_that_is_there() {
        assert!(END_SCRIPT.contains("window.__emblemPick"));
        assert!(END_SCRIPT.contains("p.stop()"));
    }
}
