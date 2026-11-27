//! The find bar (F9, ⌘F): a strip between the toolbar and the page, in the window's chrome (a
//! page covers anything GPUI paints over it), like the dialog banner. It has a text field
//! (`TextInput`, so `FieldText`'s editing), the answer as "3 of 17", a case toggle, a whole-word
//! toggle, previous and next, and a close.
//!
//! - **The model is pure** (`FindModel`, unit tested) and held by `Browser`: it knows what the
//!   bar searches (a tab and the page it was on, `Anchor`), the text, the two options, the last
//!   answer for them, the search that is on its way, and a debounce. `Browser` turns what it
//!   returns into commands (`page.find`, `page.findEnd`) and one GPUI timer.
//! - **Typing** searches after `DEBOUNCE` (150 ms) with no key: `edit` answers `Wait(serial)`,
//!   one GPUI timer waits, and `due(serial)` gives the search only if no later key came and a
//!   change is still pending. No periodic timer: a bar with nothing pending has no timer. Emptying
//!   the field ends the search at once. Enter, ⌘G go next, ⇧Enter, ⇧⌘G previous; a toggle searches
//!   again at once.
//! - **One search at a time counts.** Each `page.find` is `Pending`; only the latest reply is
//!   shown, older ones are dropped (`take_stale`) so no answer waits for ever in the host.
//! - **The bar belongs to a page.** It closes, ending the search on that page (`page.findEnd`),
//!   when the selected tab changes, the tab navigates or starts a load (a reload, a link, back
//!   and forward), or the tab goes (`FindModel::sync`).
//! - **R4.** The text is in this model and in the field only: never persisted, never logged,
//!   never in an event. It goes to the page as the `query` of `page.find`. The `Debug` of `Search`
//!   and of `FindModel` shows none of it, and **a closing bar takes its text with it** (the model's
//!   and the field's: `FindBar::browser_changed`), so what was typed for one page, in a private
//!   tab above all, is never in the bar when it opens on another.
//! - **Not on every page.** An internal page, a blank tab and a tab with no page loaded cannot be
//!   searched: ⌘F says so in the notice bar and does not open (`Browser::find_open`).

use std::fmt;
use std::time::Duration;

use crate::platform::sys::trampoline;
use emblem_domain::find::MAX_QUERY_CHARS;
use emblem_domain::{FindStatus, FindStep, Tab};
use emblem_primitives::{ReplyId, SiteUrl, TabId};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, MouseButton, Subscription, Window, div,
    prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

/// How long the bar waits after the last key before it searches.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// What a tab was when the bar opened on it: the tab, its page, and whether it was loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub tab: TabId,
    pub url: Option<SiteUrl>,
    pub loading: bool,
}

impl Anchor {
    /// `tab` as it is now.
    pub fn of(tab: &Tab) -> Anchor {
        Anchor {
            tab: tab.id,
            url: tab.url.clone(),
            loading: tab.loading,
        }
    }
}

/// One `page.find` to run. R4: its `Debug` never shows the query (as `FindQuery`'s).
#[derive(Clone, PartialEq, Eq)]
pub struct Search {
    pub tab: TabId,
    pub query: String,
    pub case: bool,
    pub word: bool,
    pub step: FindStep,
}

impl fmt::Debug for Search {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Search")
            .field("tab", &self.tab)
            .field("query", &format_args!("<redacted>"))
            .field("case", &self.case)
            .field("word", &self.word)
            .field("step", &self.step)
            .finish()
    }
}

impl Search {
    /// The params of `page.find` for this search.
    pub fn params(&self) -> Value {
        json!({
            "id": self.tab.0,
            "query": self.query,
            "case": self.case,
            "word": self.word,
            "step": match self.step {
                FindStep::Start => "start",
                FindStep::Next => "next",
                FindStep::Prev => "prev",
            },
        })
    }
}

/// What ⌘F says for a page that cannot be searched (an internal page, a blank or sleeping tab).
pub const UNAVAILABLE: &str = "Find isn't available on this page";

/// What an edit of the field asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindEdit {
    /// The text is what it was (a caret move redraws the field), or the bar is closed: nothing.
    Same,
    /// Start the debounce timer for this serial; `due(serial)` gives the search if it is still
    /// the latest.
    Wait(u64),
    /// The field was emptied: end the search on the page now (`page.findEnd`).
    Cleared,
}

/// A bar that closed: the tab whose page still has the highlights of a search (`page.findEnd`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Closed {
    pub end: Option<TabId>,
}

/// The most replies kept that the bar no longer waits for (each is dropped from the host as soon
/// as it lands).
const MAX_STALE: usize = 16;

/// The bar's state (see the module docs). R4: its `Debug` never shows the query or the address.
#[derive(Default)]
pub struct FindModel {
    /// Where the bar is open; `None` while it is closed.
    anchor: Option<Anchor>,
    /// The field's text. Gone when the bar closes (`close`): a query never carries over to the
    /// next page, least of all from a private tab to another.
    query: String,
    case: bool,
    word: bool,
    /// The last answer for the query, until the next one (no flicker while typing on).
    result: Option<FindStatus>,
    /// The `page.find` the bar waits for.
    pending: Option<ReplyId>,
    /// Replies the bar stopped waiting for, until the browser drops them from the host.
    stale: Vec<ReplyId>,
    /// The latest edit's serial.
    serial: u64,
    /// An edit waits for its debounce.
    waiting: bool,
    /// A search went out on this page: its highlights are there until `page.findEnd`.
    searched: bool,
}

impl fmt::Debug for FindModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FindModel")
            .field("open", &self.anchor.is_some())
            .field(
                "query",
                &format_args!("<redacted: {} chars>", self.query.chars().count()),
            )
            .field("case", &self.case)
            .field("word", &self.word)
            .field("result", &self.result)
            .field("pending", &self.pending)
            .field("stale", &self.stale)
            .field("serial", &self.serial)
            .field("waiting", &self.waiting)
            .field("searched", &self.searched)
            .finish()
    }
}

/// `n` with a comma between thousands: 10,000.
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What the bar says of an answer: "3 of 17"; "3 of 10,000+" when the page had more than the
/// script counts; "Not found"; "Page too large" when the script ran out of time or nodes before
/// it found anything; nothing before an answer, or with no text.
pub fn label(query_empty: bool, result: Option<FindStatus>) -> String {
    let Some(status) = result.filter(|_| !query_empty) else {
        return String::new();
    };
    match (status.total, status.capped) {
        (0, false) => "Not found".to_owned(),
        (0, true) => "Page too large".to_owned(),
        (total, capped) => format!(
            "{} of {}{}",
            grouped(status.index),
            grouped(total),
            if capped { "+" } else { "" }
        ),
    }
}

impl FindModel {
    pub fn is_open(&self) -> bool {
        self.anchor.is_some()
    }

    /// The tab the open bar searches.
    pub fn tab(&self) -> Option<TabId> {
        self.anchor.as_ref().map(|a| a.tab)
    }

    /// The field's text as the model has it.
    #[cfg(test)]
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn case(&self) -> bool {
        self.case
    }

    pub fn word(&self) -> bool {
        self.word
    }

    /// The search for the text now, from `step`, on the bar's tab.
    fn search(&mut self, step: FindStep) -> Option<Search> {
        let tab = self.tab()?;
        if self.query.is_empty() {
            return None;
        }
        self.waiting = false;
        self.searched = true;
        Some(Search {
            tab,
            // A search is at most `MAX_QUERY_CHARS` characters: a longer text is searched as far
            // as that.
            query: self.query.chars().take(MAX_QUERY_CHARS).collect(),
            case: self.case,
            word: self.word,
            step,
        })
    }

    /// Opens the bar on `anchor` (⌘F). A bar already open on that page stays as it is. A bar
    /// opens empty: the text of an earlier one is gone (`close`), so nothing is searched until
    /// something is typed.
    pub fn open(&mut self, anchor: Anchor) {
        if let Some(open) = &self.anchor
            && open.tab == anchor.tab
            && open.url == anchor.url
        {
            return;
        }
        if self.anchor.is_some() {
            // Another page than the one the text was typed for.
            self.query.clear();
        }
        self.drop_pending();
        self.anchor = Some(anchor);
        self.result = None;
        self.waiting = false;
        self.searched = false;
    }

    /// Closes the bar: the search on its page ends (`Closed::end`), and the text goes (the field
    /// is emptied by the view).
    pub fn close(&mut self) -> Closed {
        let Some(anchor) = self.anchor.take() else {
            return Closed::default();
        };
        self.query.clear();
        self.drop_pending();
        self.result = None;
        self.waiting = false;
        Closed {
            end: std::mem::take(&mut self.searched).then_some(anchor.tab),
        }
    }

    /// The bar stops waiting for its pending reply.
    fn drop_pending(&mut self) {
        if let Some(reply) = self.pending.take() {
            if self.stale.len() >= MAX_STALE {
                self.stale.remove(0);
            }
            self.stale.push(reply);
        }
    }

    /// The field now holds `text`.
    pub fn edit(&mut self, text: &str) -> FindEdit {
        if !self.is_open() || text == self.query {
            return FindEdit::Same;
        }
        self.query = text.to_owned();
        if text.is_empty() {
            self.waiting = false;
            self.result = None;
            self.drop_pending();
            // The page's highlights go with `page.findEnd`, which the caller runs.
            self.searched = false;
            return FindEdit::Cleared;
        }
        self.serial += 1;
        self.waiting = true;
        FindEdit::Wait(self.serial)
    }

    /// The debounce timer of edit `serial` ran out: the search, if that edit is the latest and
    /// still not searched.
    pub fn due(&mut self, serial: u64) -> Option<Search> {
        if !self.waiting || serial != self.serial {
            return None;
        }
        self.search(FindStep::Start)
    }

    /// The case option flips; the text is searched again at once, from the viewport.
    pub fn toggle_case(&mut self) -> Option<Search> {
        if !self.is_open() {
            return None;
        }
        self.case = !self.case;
        self.search(FindStep::Start)
    }

    /// The whole-word option flips; as `toggle_case`.
    pub fn toggle_word(&mut self) -> Option<Search> {
        if !self.is_open() {
            return None;
        }
        self.word = !self.word;
        self.search(FindStep::Start)
    }

    /// Enter, ⌘G (next) or ⇧Enter, ⇧⌘G (previous). With a key still waiting on its debounce the
    /// page holds the search for the old text, so this is a new search from the viewport.
    pub fn step(&mut self, step: FindStep) -> Option<Search> {
        let step = if self.waiting { FindStep::Start } else { step };
        self.search(step)
    }

    /// `page.find` went out and its answer will come as `reply`: the one before it is not waited
    /// for any more.
    pub fn began(&mut self, reply: ReplyId) {
        self.drop_pending();
        self.pending = Some(reply);
    }

    /// The reply the bar waits for.
    pub fn pending(&self) -> Option<ReplyId> {
        self.pending
    }

    /// The replies the bar stopped waiting for: the browser drops each from the host once it has
    /// landed (`forget`).
    pub fn stale(&self) -> &[ReplyId] {
        &self.stale
    }

    /// `reply` landed and was dropped: it is not stale any more.
    pub fn forget(&mut self, reply: ReplyId) {
        self.stale.retain(|r| *r != reply);
    }

    /// The search could not be run at all (the tab has no page any more): no count to show.
    pub fn failed(&mut self) {
        self.drop_pending();
        self.result = None;
    }

    /// The answer to `reply`: `Some` the page's, `None` it failed (a timeout, a crash). Only the
    /// reply the bar waits for counts; `false` for any other.
    pub fn answered(&mut self, reply: ReplyId, status: Option<FindStatus>) -> bool {
        if self.pending != Some(reply) {
            return false;
        }
        self.pending = None;
        self.result = status;
        true
    }

    /// The selected tab is `now` (`None`: no tab is selected). The bar closes when it is not the
    /// page the bar opened on: another tab, another address, a load that began since, or no tab.
    pub fn sync(&mut self, now: Option<&Anchor>) -> Option<Closed> {
        let anchor = self.anchor.as_mut()?;
        match now {
            Some(now)
                if now.tab == anchor.tab
                    && now.url == anchor.url
                    && (anchor.loading || !now.loading) =>
            {
                anchor.loading = now.loading;
                None
            }
            _ => Some(self.close()),
        }
    }

    /// What the bar says of the last answer.
    pub fn label(&self) -> String {
        label(self.query.is_empty(), self.result)
    }
}

// ---- the view -----------------------------------------------------------------------------------

/// The key context of the bar: ⇧Enter (previous) is bound in it only.
pub const FIND_CONTEXT: &str = "EmblemFind";

/// What the bar tells the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindEvent {
    /// The bar closed (Escape, or the tab or page changed under it) while its field had the
    /// keyboard, or Tab was pressed in it: the page takes the keyboard.
    FocusPage,
}

/// The bar (see the module docs). It redraws whenever the browser changes, and tells the browser
/// what the person does in it (`Browser::find_*`).
pub struct FindBar {
    browser: Entity<Browser>,
    input: Entity<TextInput>,
    /// The text last told to the browser, so a caret move (which also redraws the field) is not
    /// an edit.
    told: String,
    /// The bar was open at the last look, to see it close under the field's keyboard.
    was_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FindEvent> for FindBar {}

impl FindBar {
    pub fn new(
        browser: Entity<Browser>,
        window: &mut Window,
        cx: &mut Context<FindBar>,
    ) -> FindBar {
        let input = cx.new(|cx| {
            TextInput::new(String::new(), false, "Find in page", cx).width(px(FIELD_WIDTH))
        });
        let subscriptions = vec![
            // A key, a paste or a click in the field: the text may have changed.
            cx.observe(&input, |this, input, cx| {
                trampoline::guard(|| this.edited(&input, cx));
            }),
            cx.subscribe(&input, |this, _, e: &InputEvent, cx| {
                trampoline::guard(|| match e {
                    InputEvent::Submit => {
                        with_browser(&this.browser, cx, |b, cx| b.find_step(FindStep::Next, cx));
                    }
                    InputEvent::Cancel => {
                        with_browser(&this.browser, cx, |b, cx| b.find_close(cx));
                    }
                    InputEvent::Next => cx.emit(FindEvent::FocusPage),
                });
            }),
            // Every browser change: the bar may have closed under the field's keyboard.
            cx.observe_in(&browser, window, |this, _, window, cx| {
                trampoline::guard(|| this.browser_changed(window, cx));
            }),
        ];
        FindBar {
            browser,
            input,
            told: String::new(),
            was_open: false,
            _subscriptions: subscriptions,
        }
    }

    /// The field's focus, for the window to give it the keyboard (⌘F).
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle().clone()
    }

    /// Selects all the text in the field: what ⌘F on a bar with a text in it does.
    pub fn select_all(&mut self, cx: &mut Context<FindBar>) {
        self.input.update(cx, |input, cx| input.select_all_text(cx));
    }

    /// Tells the browser the text if it is not what it was told last.
    fn edited(&mut self, input: &Entity<TextInput>, cx: &mut Context<FindBar>) {
        let text = input.read(cx).text().to_owned();
        if text == self.told {
            return;
        }
        self.told.clone_from(&text);
        with_browser(&self.browser, cx, |b, cx| b.find_edited(&text, cx));
    }

    fn browser_changed(&mut self, window: &mut Window, cx: &mut Context<FindBar>) {
        let open = self.browser.read(cx).find().is_open();
        if self.was_open && !open {
            // The bar closed (Escape, ×, another tab, a load): its text goes with it.
            let focused = self.input.read(cx).focus_handle().is_focused(window);
            self.told.clear();
            self.input.update(cx, |input, cx| input.clear(cx));
            if focused {
                cx.emit(FindEvent::FocusPage);
            }
        }
        self.was_open = open;
        cx.notify();
    }

    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        theme: Theme,
        run: fn(&mut Browser, &mut Context<Browser>),
    ) -> impl IntoElement {
        let browser = self.browser.clone();
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded(px(5.))
            .text_color(theme.ink_dim)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                trampoline::guard(|| {
                    with_browser(&browser, cx, run);
                });
            })
            .child(label)
    }

    fn toggle(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        theme: Theme,
        run: fn(&mut Browser, &mut Context<Browser>),
    ) -> impl IntoElement {
        let browser = self.browser.clone();
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.))
            .px(px(7.))
            .rounded(px(5.))
            .border_1()
            .border_color(if on { theme.accent } else { theme.rule })
            .bg(if on { theme.panel_chosen } else { theme.panel })
            .text_color(if on { theme.accent } else { theme.ink_dim })
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                trampoline::guard(|| {
                    with_browser(&browser, cx, run);
                });
            })
            .child(label)
    }
}

/// How wide the field is drawn.
const FIELD_WIDTH: f32 = 260.;

impl Render for FindBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let find = self.browser.read(cx).find();
        if !find.is_open() {
            return div().into_any_element();
        }
        let (label, case, word) = (find.label(), find.case(), find.word());
        div()
            .key_context(FIND_CONTEXT)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(36.))
            .px(px(12.))
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.rule)
            .text_size(px(12.))
            .child(self.input.clone())
            .child(
                div()
                    .flex_none()
                    .min_w(px(96.))
                    .text_color(theme.ink_dim)
                    .child(label),
            )
            .child(self.toggle("find-case", "Aa", case, theme, |b, cx| {
                b.find_toggle_case(cx);
            }))
            .child(self.toggle("find-word", "Word", word, theme, |b, cx| {
                b.find_toggle_word(cx);
            }))
            .child(self.button("find-prev", "\u{2039}", theme, |b, cx| {
                b.find_step(FindStep::Prev, cx);
            }))
            .child(self.button("find-next", "\u{203a}", theme, |b, cx| {
                b.find_step(FindStep::Next, cx);
            }))
            .child(div().flex_1())
            .child(self.button("find-close", "\u{00d7}", theme, |b, cx| {
                b.find_close(cx);
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T1: TabId = TabId(1);
    const T2: TabId = TabId(2);

    fn url(s: &str) -> Option<SiteUrl> {
        Some(SiteUrl::parse(s).unwrap())
    }

    fn anchor(tab: TabId, page: &str) -> Anchor {
        Anchor {
            tab,
            url: url(page),
            loading: false,
        }
    }

    fn status(index: u32, total: u32, capped: bool) -> Option<FindStatus> {
        Some(FindStatus {
            index,
            total,
            capped,
        })
    }

    /// A bar open on tab 1 at `https://a.example/`.
    fn open_bar() -> FindModel {
        let mut m = FindModel::default();
        m.open(anchor(T1, "https://a.example/"));
        assert!(m.is_open());
        m
    }

    /// The search a model would run after `text` was typed and its debounce ran out.
    fn typed(m: &mut FindModel, text: &str) -> Search {
        let FindEdit::Wait(serial) = m.edit(text) else {
            panic!("typing {text:?} did not start a debounce");
        };
        m.due(serial)
            .expect("the debounce ran out with a search due")
    }

    fn search(query: &str, case: bool, word: bool, step: FindStep) -> Search {
        Search {
            tab: T1,
            query: query.to_owned(),
            case,
            word,
            step,
        }
    }

    // ---- the label ----------------------------------------------------------------------------

    #[test]
    fn the_label_says_which_match_of_how_many() {
        assert_eq!(label(false, status(3, 17, false)), "3 of 17");
        assert_eq!(label(false, status(1, 1, false)), "1 of 1");
        assert_eq!(label(false, status(0, 0, false)), "Not found");
    }

    #[test]
    fn a_capped_count_has_a_plus() {
        assert_eq!(label(false, status(3, 17, true)), "3 of 17+");
        assert_eq!(label(false, status(2, 10_000, true)), "2 of 10,000+");
        // Nothing found before the limit: the page was too big, not "not found".
        assert_eq!(label(false, status(0, 0, true)), "Page too large");
    }

    #[test]
    fn big_counts_are_grouped_and_nothing_says_nothing() {
        assert_eq!(label(false, status(1_234, 1_234, false)), "1,234 of 1,234");
        assert_eq!(label(false, None), "");
        // An answer for a query that is gone says nothing.
        assert_eq!(label(true, status(3, 17, false)), "");
    }

    #[test]
    fn the_label_follows_the_last_answer_for_the_query() {
        let mut m = open_bar();
        assert_eq!(m.label(), "");
        let s = typed(&mut m, "needle");
        assert_eq!(s, search("needle", false, false, FindStep::Start));
        m.began(ReplyId(1));
        assert!(m.stale().is_empty());
        assert!(m.answered(ReplyId(1), status(1, 17, false)));
        assert_eq!(m.label(), "1 of 17");
        // Typing on keeps what was shown until the new answer comes (no flicker)...
        assert_eq!(m.edit("needles"), FindEdit::Wait(2));
        assert_eq!(m.label(), "1 of 17");
        // ... and emptying the field says nothing at all.
        assert_eq!(m.edit(""), FindEdit::Cleared);
        assert_eq!(m.label(), "");
    }

    // ---- the debounce -------------------------------------------------------------------------

    #[test]
    fn typing_waits_150_ms_and_only_the_last_key_searches() {
        assert_eq!(DEBOUNCE, Duration::from_millis(150));
        let mut m = open_bar();
        let first = m.edit("n");
        let second = m.edit("ne");
        let third = m.edit("nee");
        assert_eq!(
            (first, second, third),
            (FindEdit::Wait(1), FindEdit::Wait(2), FindEdit::Wait(3))
        );
        // The timers of the first two keys fire late and find a newer key: nothing.
        assert_eq!(m.due(1), None);
        assert_eq!(m.due(2), None);
        assert_eq!(
            m.due(3),
            Some(search("nee", false, false, FindStep::Start)),
            "the last key's timer searches for the whole text"
        );
        // A change that is not pending any more starts nothing: the timer is not periodic.
        assert_eq!(m.due(3), None);
        assert_eq!(m.due(4), None);
    }

    #[test]
    fn the_same_text_is_not_a_change() {
        let mut m = open_bar();
        typed(&mut m, "abc");
        // A caret move or a click redraws the field with the same text: nothing to do.
        assert_eq!(m.edit("abc"), FindEdit::Same);
        assert_eq!(m.due(2), None);
    }

    #[test]
    fn emptying_the_field_ends_the_search_at_once_and_cancels_the_wait() {
        let mut m = open_bar();
        let FindEdit::Wait(serial) = m.edit("abc") else {
            panic!("no debounce");
        };
        assert_eq!(m.edit(""), FindEdit::Cleared);
        assert_eq!(
            m.due(serial),
            None,
            "the key before the empty field no longer searches"
        );
        // Nothing was searched, so a close has no highlights to clear.
        assert_eq!(m.close().end, None);
    }

    #[test]
    fn emptying_the_field_hands_back_the_search_that_was_on_its_way() {
        let mut m = open_bar();
        typed(&mut m, "abc");
        m.began(ReplyId(3));
        assert_eq!(m.edit(""), FindEdit::Cleared);
        assert_eq!(m.pending(), None);
        assert_eq!(m.stale(), [ReplyId(3)]);
        assert!(!m.answered(ReplyId(3), status(1, 2, false)));
        // The page's highlights were cleared by the caller (`page.findEnd`): a close has none.
        assert_eq!(m.close().end, None);
    }

    #[test]
    fn a_closed_bar_takes_no_edit_and_runs_no_search() {
        let mut m = FindModel::default();
        assert!(!m.is_open());
        assert_eq!(m.edit("abc"), FindEdit::Same);
        assert_eq!(m.step(FindStep::Next), None);
        assert_eq!(m.toggle_case(), None);
        assert_eq!(m.due(1), None);
    }

    // ---- the options and the steps ------------------------------------------------------------

    #[test]
    fn a_toggle_searches_again_at_once_with_the_option_flipped() {
        let mut m = open_bar();
        // Nothing typed: nothing to search; the option still flips.
        assert_eq!(m.toggle_case(), None);
        assert!(m.case());
        typed(&mut m, "cat");
        assert_eq!(
            m.toggle_word(),
            Some(search("cat", true, true, FindStep::Start))
        );
        assert_eq!(
            m.toggle_case(),
            Some(search("cat", false, true, FindStep::Start))
        );
        assert!(!m.case() && m.word());
    }

    #[test]
    fn a_toggle_during_the_wait_takes_the_wait_over() {
        let mut m = open_bar();
        let FindEdit::Wait(serial) = m.edit("cat") else {
            panic!("no debounce");
        };
        assert_eq!(
            m.toggle_case(),
            Some(search("cat", true, false, FindStep::Start))
        );
        assert_eq!(m.due(serial), None, "the search the toggle ran is the one");
    }

    #[test]
    fn enter_and_the_arrows_step_from_the_last_search() {
        let mut m = open_bar();
        assert_eq!(
            m.step(FindStep::Next),
            None,
            "nothing typed, nothing to step"
        );
        typed(&mut m, "cat");
        assert_eq!(
            m.step(FindStep::Next),
            Some(search("cat", false, false, FindStep::Next))
        );
        assert_eq!(
            m.step(FindStep::Prev),
            Some(search("cat", false, false, FindStep::Prev))
        );
    }

    #[test]
    fn enter_before_the_wait_is_up_searches_the_new_text_from_the_viewport() {
        let mut m = open_bar();
        typed(&mut m, "cat");
        let FindEdit::Wait(serial) = m.edit("cats") else {
            panic!("no debounce");
        };
        // The page still holds the search for "cat": a Next there would step in the wrong one.
        assert_eq!(
            m.step(FindStep::Next),
            Some(search("cats", false, false, FindStep::Start))
        );
        assert_eq!(m.due(serial), None);
    }

    // ---- the answers --------------------------------------------------------------------------

    #[test]
    fn only_the_latest_search_is_answered_and_the_older_ones_are_stale() {
        let mut m = open_bar();
        typed(&mut m, "a");
        m.began(ReplyId(10));
        typed(&mut m, "ab");
        m.began(ReplyId(11));
        assert_eq!(m.stale(), [ReplyId(10)], "the first is now stale");
        m.forget(ReplyId(10));
        assert!(m.stale().is_empty(), "and is gone once the host dropped it");
        assert_eq!(m.pending(), Some(ReplyId(11)));
        // The first one's answer comes late: not shown.
        assert!(!m.answered(ReplyId(10), status(1, 9, false)));
        assert_eq!(m.label(), "");
        assert!(m.answered(ReplyId(11), status(2, 4, false)));
        assert_eq!(m.label(), "2 of 4");
        assert_eq!(m.pending(), None);
        // An answer that comes twice is applied once.
        assert!(!m.answered(ReplyId(11), status(1, 1, false)));
        assert_eq!(m.label(), "2 of 4");
    }

    #[test]
    fn a_search_that_failed_leaves_no_label() {
        let mut m = open_bar();
        typed(&mut m, "a");
        m.began(ReplyId(1));
        assert!(m.answered(ReplyId(1), status(1, 2, false)));
        typed(&mut m, "ab");
        m.began(ReplyId(2));
        // A timeout or a crash: the old count is about another query.
        assert!(m.answered(ReplyId(2), None));
        assert_eq!(m.label(), "");
    }

    #[test]
    fn a_search_that_cannot_run_leaves_no_label_and_no_wait() {
        let mut m = open_bar();
        typed(&mut m, "a");
        m.began(ReplyId(1));
        assert!(m.answered(ReplyId(1), status(1, 2, false)));
        typed(&mut m, "ab");
        m.began(ReplyId(2));
        m.failed();
        assert_eq!((m.label().as_str(), m.pending()), ("", None));
        assert_eq!(m.stale(), [ReplyId(2)]);
    }

    #[test]
    fn a_text_longer_than_a_search_may_be_is_searched_as_far_as_it_may() {
        let mut m = open_bar();
        let long = "x".repeat(MAX_QUERY_CHARS + 50);
        let s = typed(&mut m, &long);
        assert_eq!(s.query.chars().count(), MAX_QUERY_CHARS);
        // The field still holds all of it.
        assert_eq!(m.query().chars().count(), MAX_QUERY_CHARS + 50);
    }

    #[test]
    fn the_stale_list_is_bounded() {
        let mut m = open_bar();
        typed(&mut m, "a");
        for n in 0..(u64::try_from(MAX_STALE).unwrap() + 10) {
            m.began(ReplyId(n));
        }
        assert_eq!(m.stale().len(), MAX_STALE);
    }

    #[test]
    fn a_search_is_the_params_page_find_takes() {
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let spec = registry.get("page.find").unwrap();
        assert!(spec.surfaces().contains(emblem_engine::Surface::Ui));
        for step in [FindStep::Start, FindStep::Next, FindStep::Prev] {
            for (case, word) in [(false, false), (true, false), (false, true), (true, true)] {
                let params = Search {
                    tab: T1,
                    query: "needle".to_owned(),
                    case,
                    word,
                    step,
                }
                .params();
                assert!(spec.check_params(&params).is_ok(), "{params}");
            }
        }
        let params = search("a b", true, false, FindStep::Prev).params();
        assert_eq!(
            params,
            json!({ "id": 1, "query": "a b", "case": true, "word": false, "step": "prev" })
        );
    }

    // ---- opening, closing, and the page the bar belongs to -------------------------------------

    #[test]
    fn closing_forgets_the_query_so_it_reaches_no_other_page() {
        let mut m = open_bar();
        typed(&mut m, "needle");
        let closed = m.close();
        assert!(!m.is_open());
        assert_eq!(closed.end, Some(T1), "a search was made: its highlights go");
        assert_eq!(m.query(), "", "the text is not kept");
        // Opened again, on the same page or on another, the bar is empty and searches nothing.
        m.open(anchor(T1, "https://a.example/"));
        assert_eq!(m.label(), "");
        assert_eq!(m.step(FindStep::Next), None);
        assert_eq!(m.close().end, None, "nothing was searched this time");
        m.open(anchor(T2, "https://b.example/"));
        assert_eq!(m.query(), "");
        assert_eq!(m.step(FindStep::Start), None);
        // Opening again on an open bar changes nothing; on another page it empties the bar.
        typed(&mut m, "x");
        m.open(anchor(T2, "https://b.example/"));
        assert_eq!(m.query(), "x");
        m.open(anchor(T1, "https://a.example/"));
        assert_eq!(m.query(), "", "a bar moved to another page starts empty");
    }

    #[test]
    fn a_bar_that_closes_under_a_tab_change_takes_its_query_with_it() {
        // Typed in a private tab; the person goes to a normal tab and opens the bar there.
        let mut m = open_bar();
        typed(&mut m, "private thing");
        assert!(m.sync(Some(&anchor(T2, "https://news.example/"))).is_some());
        assert_eq!(m.query(), "");
        m.open(anchor(T2, "https://news.example/"));
        assert_eq!(
            m.edit("private thing"),
            FindEdit::Wait(2),
            "only what is typed there"
        );
        assert_eq!(m.label(), "");
    }

    #[test]
    fn the_debug_of_a_search_and_of_the_model_never_shows_the_query() {
        let mut m = open_bar();
        let s = typed(&mut m, "my secret search");
        let shown = format!("{s:?} {m:?} {:?}", Some(&s));
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("redacted"), "{shown}");
        // What is not secret is still shown, so a failing test says something.
        assert!(shown.contains("case") && shown.contains("step"), "{shown}");
    }

    #[test]
    fn closing_ends_the_search_and_hands_back_what_is_stale() {
        let mut m = open_bar();
        typed(&mut m, "x");
        m.began(ReplyId(5));
        let closed = m.close();
        assert_eq!(closed.end, Some(T1));
        assert_eq!(
            m.stale(),
            [ReplyId(5)],
            "the answer that is still on its way"
        );
        assert_eq!(m.pending(), None);
        assert_eq!(m.label(), "");
        // Closing a closed bar is nothing.
        assert_eq!(m.close(), Closed::default());
    }

    #[test]
    fn the_bar_closes_when_the_tab_or_its_page_changes() {
        let here = anchor(T1, "https://a.example/");
        // Another tab is selected.
        let mut m = open_bar();
        typed(&mut m, "x");
        let closed = m.sync(Some(&anchor(T2, "https://a.example/")));
        assert_eq!(closed.map(|c| c.end), Some(Some(T1)));
        assert!(!m.is_open());
        // The tab navigated.
        let mut m = open_bar();
        assert!(m.sync(Some(&anchor(T1, "https://b.example/"))).is_some());
        // The tab is gone, or nothing is selected.
        let mut m = open_bar();
        assert!(m.sync(None).is_some());
        // The page started loading again (a reload, a link, back).
        let mut m = open_bar();
        let loading = Anchor {
            loading: true,
            ..here.clone()
        };
        assert!(m.sync(Some(&loading)).is_some());
        // The same page, still there: the bar stays.
        let mut m = open_bar();
        assert_eq!(m.sync(Some(&here)), None);
        assert!(m.is_open());
    }

    #[test]
    fn a_load_that_ends_does_not_close_the_bar_but_a_new_one_does() {
        // Opened while the page was still loading.
        let mut m = FindModel::default();
        let loading = Anchor {
            loading: true,
            ..anchor(T1, "https://a.example/")
        };
        m.open(loading.clone());
        assert_eq!(m.sync(Some(&loading)), None);
        let done = anchor(T1, "https://a.example/");
        assert_eq!(
            m.sync(Some(&done)),
            None,
            "the load finished: the bar stays"
        );
        assert!(
            m.sync(Some(&loading)).is_some(),
            "a new load: the bar closes"
        );
    }
}
