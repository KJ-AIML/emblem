//! The history page (`emblem://history`, ⌘Y): a search field, then the pages visited, grouped by
//! day (Today, Yesterday, then the date), newest first. A row shows the title, the site and the
//! time of the last visit; clicking it opens the page in a new tab (`tab.new`: the history is an
//! internal tab, which `tab.navigate` would turn into the page). Hovering a row shows **Remove**
//! (`history.remove`). **Clear…** opens a card: what to clear (the history, cookies and site data, the
//! cache; `Kinds`) and three ranges (the last hour, the last 24 hours, everything); a range asks for a
//! confirmation before `history.clear` and `data.clear` run. Where the web engine can clear the
//! history only (Windows, parity G-17) it is the three ranges alone.
//!
//! The list is what `history.search` answers (the address field's fuzzy scorer, at most 200 pages,
//! days counted on the person's clock). The page asks again when the text changes or the state's
//! history changed (`BrowserState::history_rev`), never while drawing. A private or bench tab's
//! page is never in the history, so it is never listed (R4).
//!
//! Chrome as the downloads page: a column of at most 720 points, a 22 point title, hairline rules.
//! Every button is `Browser::ui`.

use emblem_domain::InternalPage;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    MouseButton, Render, Subscription, Window, div, prelude::*, px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::guarded;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

/// What the page says with nothing to list.
pub const EMPTY: &str = "The pages you visit will be listed here.";
/// What it says when a search finds nothing.
const NOTHING_FOUND: &str = "No pages match.";

// ---- what history.search answers --------------------------------------------------------------

/// `history.search`'s answer (its wire form).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Answer {
    /// The day of now on the person's clock.
    pub today: i64,
    /// How many pages matched; `days` has the best 200.
    pub matched: usize,
    /// Newest day first.
    pub days: Vec<Day>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Day {
    pub day: i64,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Row {
    pub key: String,
    pub url: String,
    pub title: String,
    pub site: String,
    pub at: u64,
    pub count: u32,
}

impl Answer {
    /// `history.search`'s answer as one; anything else is an empty list.
    pub fn of(answer: Option<Value>) -> Answer {
        answer
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// How many rows are listed.
    pub fn shown(&self) -> usize {
        self.days.iter().map(|d| d.rows.len()).sum()
    }

    /// "Showing the newest 200 of 1,234 pages." when some matches are left out.
    pub fn more_note(&self) -> Option<String> {
        let shown = self.shown();
        (self.matched > shown).then(|| {
            format!(
                "Showing the best {shown} of {} pages. Search to narrow them down.",
                thousands(self.matched)
            )
        })
    }
}

impl Row {
    /// What a row is called: its title, or its address when the page has none.
    pub fn name(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.url
        } else {
            &self.title
        }
    }
}

/// `n` with a comma between the thousands (`1,234`).
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---- days and times ---------------------------------------------------------------------------

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// The calendar date of day number `days` since 1970-01-01 (proleptic Gregorian), as
/// `(year, month 1..=12, day 1..=31)`.
fn civil_from_days(days: i64) -> (i64, usize, u32) {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (
        year,
        usize::try_from(month).unwrap_or(1).clamp(1, 12),
        u32::try_from(day).unwrap_or(1),
    )
}

/// What heads a day: "Today", "Yesterday", else "Monday, 9 November 2026".
pub fn day_label(day: i64, today: i64) -> String {
    match today.saturating_sub(day) {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            let (year, month, date) = civil_from_days(day);
            // 1970-01-01 was a Thursday.
            let weekday = usize::try_from((day.saturating_add(4)).rem_euclid(7)).unwrap_or(0);
            format!(
                "{}, {date} {} {year}",
                WEEKDAYS.get(weekday).copied().unwrap_or(""),
                MONTHS.get(month - 1).copied().unwrap_or("")
            )
        }
    }
}

/// The time of day of `at_ms` (milliseconds since the epoch) on a clock `tz_offset_min` minutes
/// ahead of UTC: "14:05".
pub fn time_label(at_ms: u64, tz_offset_min: i32) -> String {
    let local = i64::try_from(at_ms / 60_000)
        .unwrap_or(i64::MAX)
        .saturating_add(i64::from(tz_offset_min));
    let minute_of_day = local.rem_euclid(24 * 60);
    format!("{:02}:{:02}", minute_of_day / 60, minute_of_day % 60)
}

// ---- what the buttons do ----------------------------------------------------------------------

/// The ranges of **Clear…**, as `history.clear` and `data.clear` name them, with the menu's words.
pub const RANGES: [(&str, &str); 3] = [
    ("hour", "Last hour"),
    ("day", "Last 24 hours"),
    ("all", "All history"),
];

/// The last range where more than the history can be cleared.
const ALL_TIME: &str = "All time";

/// What **Clear…** clears (#8). The history alone to begin with, as it always was: nobody is signed
/// out who did not ask for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kinds {
    pub history: bool,
    /// Cookies and site data, sign-ins with them.
    pub cookies: bool,
    pub cache: bool,
}

impl Default for Kinds {
    fn default() -> Kinds {
        Kinds {
            history: true,
            cookies: false,
            cache: false,
        }
    }
}

/// The rows of `Kinds`: what each is called, and what goes with it.
const KINDS: [(&str, &str); 3] = [
    ("History", "The pages you visited"),
    (
        "Cookies and site data",
        "Your sign-ins, and what sites keep in this browser",
    ),
    (
        "Cache",
        "Files kept to load pages faster. You stay signed in",
    ),
];

impl Kinds {
    /// As `KINDS` lists them.
    fn on(self) -> [bool; 3] {
        [self.history, self.cookies, self.cache]
    }

    fn any(self) -> bool {
        self.on().contains(&true)
    }

    fn flip(&mut self, row: usize) {
        match row {
            0 => self.history = !self.history,
            1 => self.cookies = !self.cookies,
            _ => self.cache = !self.cache,
        }
    }
}

/// What the person confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clearing {
    pub range: &'static str,
    pub kinds: Kinds,
}

impl Clearing {
    /// The commands that do it. The history goes first: it is there at once, and the notice at the end
    /// of `data.clear` is true of both.
    pub fn commands(self) -> Vec<(&'static str, Value)> {
        let Clearing { range, kinds } = self;
        let mut run = Vec::new();
        if kinds.history {
            run.push(("history.clear", json!({ "range": range })));
        }
        if kinds.cookies || kinds.cache {
            run.push((
                "data.clear",
                json!({ "range": range, "cookies": kinds.cookies, "cache": kinds.cache }),
            ));
        }
        run
    }
}

/// A key in the **Clear…** menu or its question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearKey {
    /// Tab or →: the next button.
    Next,
    /// ⇧Tab or ←: the one before.
    Prev,
    /// Return or Space: the button that has the keyboard.
    Press,
    Escape,
}

impl ClearKey {
    /// The key GPUI names (`keystroke.key`, with ⇧ for ⇧Tab), if it is one of the menu's.
    pub fn named(key: &str, shift: bool) -> Option<ClearKey> {
        match key {
            "tab" if shift => Some(ClearKey::Prev),
            "tab" | "right" | "down" => Some(ClearKey::Next),
            "left" | "up" => Some(ClearKey::Prev),
            "enter" | "space" => Some(ClearKey::Press),
            "escape" => Some(ClearKey::Escape),
            _ => None,
        }
    }
}

/// The **Clear…** menu (P3e decision 11): closed, open on its kinds and three ranges, or asking about
/// the range chosen. `focus` is the button with the keyboard: a range's index in the menu, and after
/// the ranges the kinds (they are drawn above the ranges; the keyboard goes round); in the question 0
/// is **Cancel** (the default: Return on a question just opened cancels) and 1 **Clear**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClearMenu {
    pub open: bool,
    /// The range that waits for a confirmation.
    pub confirming: Option<&'static str>,
    pub focus: usize,
    pub kinds: Kinds,
    /// More than the history can be cleared (`BrowserState::can_clear_site_data`): the kinds are
    /// offered.
    pub offers_kinds: bool,
}

/// The question's buttons, in their order on screen and for the keyboard.
const CANCEL: usize = 0;
const CLEAR: usize = 1;

impl ClearMenu {
    /// The menu open on its ranges, the keyboard on the first one, nothing asked yet.
    pub fn opened(offers_kinds: bool) -> ClearMenu {
        ClearMenu {
            open: true,
            offers_kinds,
            ..ClearMenu::default()
        }
    }

    /// Closed, and whatever it asked forgotten.
    pub fn close(&mut self) {
        *self = ClearMenu::default();
    }

    /// A range was chosen (a click, or Return on it): the question, on **Cancel**. With nothing
    /// ticked there is nothing to ask.
    pub fn choose(&mut self, range: &'static str) {
        if self.kinds.any() {
            self.confirming = Some(range);
            self.focus = CANCEL;
        }
    }

    /// The row `row` of `KINDS` was pressed.
    pub fn flip(&mut self, row: usize) {
        self.kinds.flip(row);
        self.focus = RANGES.len() + row;
    }

    /// A key: what it does to the menu, and what to clear when it pressed **Clear** (the only
    /// way to one). Keys do nothing while the menu is closed.
    pub fn key(&mut self, key: ClearKey) -> Option<Clearing> {
        if !self.open {
            return None;
        }
        let buttons = if self.confirming.is_some() {
            2
        } else if self.offers_kinds {
            RANGES.len() + KINDS.len()
        } else {
            RANGES.len()
        };
        match key {
            ClearKey::Escape => self.close(),
            ClearKey::Next => self.focus = (self.focus + 1) % buttons,
            ClearKey::Prev => self.focus = (self.focus + buttons - 1) % buttons,
            ClearKey::Press => match self.confirming {
                None => match RANGES.get(self.focus) {
                    Some((range, _)) => self.choose(range),
                    None => self.flip(self.focus - RANGES.len()),
                },
                Some(range) if self.focus == CLEAR => {
                    let kinds = self.kinds;
                    self.close();
                    return Some(Clearing { range, kinds });
                }
                // Cancel: back to the ranges, on the one that was chosen.
                Some(range) => {
                    self.confirming = None;
                    self.focus = RANGES.iter().position(|(r, _)| *r == range).unwrap_or(0);
                }
            },
        }
        None
    }
}

/// What Clear Browsing Data… does to the page, given how to run a command: it opens (or selects) the
/// History page and opens its **Clear…** menu on the ranges. Nothing else runs: no range is chosen
/// and nothing is cleared.
pub fn begin_clear(
    menu: &mut ClearMenu,
    offers_kinds: bool,
    run: &mut dyn FnMut(&'static str, Value),
) {
    run("page.open", json!({ "page": "history" }));
    *menu = ClearMenu::opened(offers_kinds);
}

/// Clear Browsing Data… (⇧⌘⌫, P3e decision 11): opens (or selects) the History page with its **Clear…**
/// menu open and the keyboard on it. It never clears: a range and then **Clear** must be pressed,
/// and the question's default is Cancel. The page is drawn after `page.open` (it is not on screen
/// yet when another tab was selected), so the keyboard is given to the menu after the next frame.
pub fn ask_clear(
    browser: &Entity<Browser>,
    page: &Entity<HistoryPage>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut asked = Vec::new();
    let offers_kinds = browser.read(cx).state().can_clear_site_data;
    page.update(cx, |page, _| {
        begin_clear(&mut page.clear, offers_kinds, &mut |id, params| {
            asked.push((id, params));
        });
    });
    for (id, params) in asked {
        with_browser(browser, cx, |b, cx| b.ui(id, params, cx));
    }
    let focus = page.update(cx, |page, cx| {
        cx.notify();
        page.clear_focus.clone()
    });
    window.on_next_frame(move |window, cx| {
        crate::platform::sys::trampoline::guard(|| window.focus(&focus, cx));
    });
}

/// The question that comes before anything is cleared.
pub fn confirm_text(Clearing { range, kinds }: Clearing) -> String {
    if !kinds.cookies && !kinds.cache {
        return match range {
            "hour" => "Clear the last hour of history?",
            "day" => "Clear the last 24 hours of history?",
            _ => {
                "Clear all history? Visited pages, their icons and where downloads came from are erased."
            }
        }
        .to_owned();
    }
    let what = match (kinds.history, kinds.cookies, kinds.cache) {
        (true, true, true) => "history, cookies, site data and the cache",
        (true, true, false) => "history, cookies and site data",
        (true, false, _) => "history and the cache",
        (false, true, true) => "cookies, site data and the cache",
        (false, true, false) => "cookies and site data",
        (false, false, _) => "the cache",
    };
    match range {
        "hour" => format!("Clear {what} from the last hour?"),
        "day" => format!("Clear {what} from the last 24 hours?"),
        _ => format!("Clear all {}?", what.replace("the cache", "cached files")),
    }
}

/// What signing out means for the range, said in the question when cookies go.
pub fn signed_out_text(Clearing { range, kinds }: Clearing) -> Option<&'static str> {
    kinds.cookies.then_some(if range == "all" {
        "You will be signed out of every site, and what sites keep in this browser is erased."
    } else {
        "You will be signed out of sites that set their cookies in that time."
    })
}

/// What a clear covers: every space of the profile the person is in, and nothing else.
pub fn covers_text(profile: &str, spaces: usize, profiles: usize) -> String {
    let mut text = if spaces > 1 {
        format!("Covers the {spaces} Spaces of the profile {profile}, signed-out ones too.")
    } else {
        format!("Covers the profile {profile}.")
    };
    text.push_str(if profiles > 1 {
        " Other profiles and open private tabs keep their data."
    } else {
        " Open private tabs keep their data until you close them."
    });
    text
}

/// The command that clicking a row runs: the page opens in the selected tab, or in a new tab when
/// the selected tab is an internal page (as this page is: `tab.navigate` would turn it into the
/// page and lose the history).
pub fn open_command(selected_is_internal: bool, url: &str) -> (&'static str, Value) {
    if selected_is_internal {
        ("tab.new", json!({ "url": url }))
    } else {
        ("tab.navigate", json!({ "url": url }))
    }
}

/// The params of `history.search` for `text`, on a clock `tz_offset_min` ahead of UTC.
pub fn search_params(text: &str, tz_offset_min: i32) -> Value {
    json!({ "text": text, "tz_offset_min": tz_offset_min })
}

// ---- the view ---------------------------------------------------------------------------------

/// The page's view: it keeps the search field, the last answer, and which menu is open.
pub struct HistoryPage {
    browser: Entity<Browser>,
    search: Entity<TextInput>,
    answer: Answer,
    /// The clock offset the answer's days were counted on.
    tz_offset_min: i32,
    /// What the answer was asked for: the history's revision and the text.
    asked: Option<(u64, String)>,
    /// The **Clear…** menu and its question.
    clear: ClearMenu,
    /// The keyboard of the Clear menu (Clear Browsing Data… gives it to the menu).
    clear_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl HistoryPage {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<HistoryPage>) -> HistoryPage {
        let search =
            cx.new(|cx| TextInput::new(String::new(), false, "Search history", cx).width(px(360.)));
        let subscriptions = vec![
            // A key in the field, or a click in it: the text may have changed.
            cx.observe(&search, |this, _, cx| this.look(cx)),
            cx.subscribe(&search, |this, input, e: &InputEvent, cx| {
                // Escape empties the field.
                if matches!(e, InputEvent::Cancel) {
                    input.update(cx, |i, cx| i.clear(cx));
                    this.look(cx);
                }
            }),
            // The history changed (a page was visited, removed, cleared), or the page was
            // selected: ask again if what was asked is out of date.
            crate::ui::windows::follow(&browser, cx, |this, cx| this.look(cx)),
        ];
        // The page may be the selected tab from the start (a restored session): nothing notifies
        // the browser after this view exists, so it asks once, after it is built.
        cx.spawn(
            async move |this: gpui::WeakEntity<HistoryPage>, cx: &mut gpui::AsyncApp| {
                let _gone = this.update(cx, |page, cx| {
                    crate::platform::sys::trampoline::guard(|| page.look(cx));
                });
            },
        )
        .detach();
        HistoryPage {
            browser,
            search,
            answer: Answer::default(),
            tz_offset_min: 0,
            asked: None,
            clear: ClearMenu::default(),
            clear_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Is the history page the selected tab? Nothing is asked while it is not on screen.
    fn on_screen(&self, cx: &App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .and_then(|t| t.url.as_ref())
            .and_then(InternalPage::from_url)
            == Some(InternalPage::History)
    }

    /// Asks `history.search` again if the history or the text is not what the answer was for.
    fn look(&mut self, cx: &mut Context<HistoryPage>) {
        if !self.on_screen(cx) {
            // Another tab (or space) took the screen: the menu and its question close, so nothing
            // waits to be confirmed behind the person's back.
            if self.clear != ClearMenu::default() {
                self.clear.close();
                cx.notify();
            }
            return;
        }
        let rev = self.browser.read(cx).state().history_rev;
        let text = self.search.read(cx).text().to_owned();
        if self.asked.as_ref() == Some(&(rev, text.clone())) {
            cx.notify();
            return;
        }
        let tz = crate::platform::sys::time_zone::utc_offset_min();
        let params = search_params(&text, tz);
        let answer = with_browser(&self.browser, cx, |b, cx| {
            b.ui("history.search", params, cx)
        });
        // The search is a query: it changes nothing, so the revision is still the one read.
        self.answer = Answer::of(answer);
        self.tz_offset_min = tz;
        self.asked = Some((rev, text));
        cx.notify();
    }

    fn run(&mut self, command: &'static str, params: Value, cx: &mut Context<HistoryPage>) {
        with_browser(&self.browser, cx, |b, cx| b.ui(command, params, cx));
    }

    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        theme: Theme,
        focused: bool,
        cx: &mut Context<HistoryPage>,
        on: impl Fn(&mut HistoryPage, &mut Context<HistoryPage>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            // The button with the keyboard (Return presses it) has the accent's ring.
            .border_color(if focused { theme.accent } else { theme.rule })
            .text_size(px(12.))
            .text_color(theme.ink)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    crate::platform::sys::trampoline::guard(|| on(this, cx));
                }),
            )
            .child(label)
            .into_any_element()
    }

    /// What **Clear** in the question runs, the one place that clears.
    fn clear_now(&mut self, what: Clearing, cx: &mut Context<HistoryPage>) {
        for (command, params) in what.commands() {
            self.run(command, params, cx);
        }
    }

    /// A key while the Clear menu has the keyboard (`ClearMenu::key`).
    fn clear_key(&mut self, e: &KeyDownEvent, cx: &mut Context<HistoryPage>) {
        let m = &e.keystroke.modifiers;
        if m.platform || m.control || m.alt || m.function {
            return;
        }
        let Some(key) = ClearKey::named(&e.keystroke.key, m.shift) else {
            return;
        };
        if let Some(what) = self.clear.key(key) {
            self.clear_now(what, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The menu under **Clear…**, or the question that follows a choice. It holds the keyboard of
    /// the menu (`clear_focus`).
    fn clear_panel(&self, theme: Theme, cx: &mut Context<HistoryPage>) -> Option<AnyElement> {
        if !self.clear.open {
            return None;
        }
        let panel = div()
            .id("history-clear-panel")
            .track_focus(&self.clear_focus)
            .on_key_down(cx.listener(guarded(
                |this: &mut HistoryPage,
                 e: &KeyDownEvent,
                 _: &mut Window,
                 cx: &mut Context<HistoryPage>| this.clear_key(e, cx),
            )))
            .flex()
            .gap(px(8.));
        let offers_kinds = self.clear.offers_kinds;
        let panel = if offers_kinds {
            // The Passwords page's card.
            panel
                .p(px(12.))
                .my(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme.rule)
                .bg(theme.panel)
        } else {
            panel.items_center().py(px(8.))
        };
        let focus = self.clear.focus;
        let dim = |text: String| {
            div()
                .text_size(px(11.))
                .text_color(theme.ink_dim)
                .child(text)
        };
        let covers = offers_kinds.then(|| {
            let state = self.browser.read(cx).state();
            let profiles = &state.profiles;
            covers_text(
                &profiles.current_profile().name,
                state.spaces.list().len(),
                profiles.list().len(),
            )
        });
        if let Some(range) = self.clear.confirming {
            let what = Clearing {
                range,
                kinds: self.clear.kinds,
            };
            // Cancel first: the default, and what Return presses on a question just opened.
            let panel = panel
                .items_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .text_color(theme.ink)
                        .child(confirm_text(what))
                        .children(
                            signed_out_text(what).map(|text| div().text_size(px(12.)).child(text)),
                        )
                        .children(covers.map(dim)),
                )
                .child(self.button(
                    "history-clear-cancel",
                    "Cancel",
                    theme,
                    focus == CANCEL,
                    cx,
                    move |this, cx| {
                        this.clear.focus = CANCEL;
                        this.clear.key(ClearKey::Press);
                        cx.notify();
                    },
                ))
                .child(self.button(
                    "history-clear-go",
                    "Clear",
                    theme,
                    focus == CLEAR,
                    cx,
                    move |this, cx| {
                        this.clear.focus = CLEAR;
                        if let Some(what) = this.clear.key(ClearKey::Press) {
                            this.clear_now(what, cx);
                        }
                        cx.notify();
                    },
                ));
            return Some(panel.into_any_element());
        }
        let mut ranges = div().flex().items_center().gap(px(8.));
        for (n, (range, label)) in RANGES.into_iter().enumerate() {
            let label = if offers_kinds && range == "all" {
                ALL_TIME
            } else {
                label
            };
            let id: &'static str = [
                "history-range-hour",
                "history-range-day",
                "history-range-all",
            ]
            .get(n)
            .copied()
            .unwrap_or("history-range");
            ranges =
                ranges.child(
                    self.button(id, label, theme, focus == n, cx, move |this, cx| {
                        this.clear.choose(range);
                        cx.notify();
                    }),
                );
        }
        if !offers_kinds {
            return Some(panel.child(ranges).into_any_element());
        }
        // Nothing ticked: a range has nothing to ask about.
        if !self.clear.kinds.any() {
            ranges = ranges.opacity(0.4);
        }
        let rows = (0..KINDS.len()).map(|row| self.kind_row(row, theme, cx));
        let rows: Vec<AnyElement> = rows.collect();
        Some(
            panel
                .flex_col()
                .children(rows)
                .children(covers.map(dim))
                .child(ranges)
                .into_any_element(),
        )
    }

    /// One of `KINDS` with its switch, as a row of Settings; a click anywhere on it flips it.
    fn kind_row(&self, row: usize, theme: Theme, cx: &mut Context<HistoryPage>) -> AnyElement {
        let (label, note) = KINDS.get(row).copied().unwrap_or_default();
        let on = self.clear.kinds.on().get(row).copied().unwrap_or_default();
        let focused = self.clear.focus == RANGES.len() + row;
        let switch = div()
            .relative()
            .flex_none()
            .w(px(36.))
            .h(px(20.))
            .rounded(px(10.))
            .bg(if on { theme.accent } else { theme.tile })
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(if on { 18. } else { 2. }))
                    .size(px(16.))
                    .rounded(px(8.))
                    .bg(crate::ui::theme::switch_knob()),
            );
        // The ring of the row that has the keyboard.
        let ring: gpui::Hsla = if focused {
            theme.accent.into()
        } else {
            gpui::transparent_black()
        };
        div()
            .id(("history-clear-kind", row))
            .flex()
            .items_center()
            .gap(px(12.))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    crate::platform::sys::trampoline::guard(|| {
                        this.clear.flip(row);
                        cx.notify();
                    });
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(13.)).text_color(theme.ink).child(label))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.ink_dim)
                            .child(note),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .border_2()
                    .border_color(ring)
                    .rounded(px(12.))
                    .child(switch),
            )
            .into_any_element()
    }

    fn row(&self, n: usize, row: &Row, theme: Theme, cx: &mut Context<HistoryPage>) -> AnyElement {
        let group: gpui::SharedString = format!("history-row-{n}").into();
        let url = row.url.clone();
        let key = row.key.clone();
        let detail = format!("{} · {}", row.site, time_label(row.at, self.tz_offset_min));
        let remove = div()
            .id(("history-remove", n))
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.rule)
            .text_size(px(12.))
            .text_color(theme.ink)
            .hover(|s| s.bg(theme.tab_hover))
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    let key = key.clone();
                    crate::platform::sys::trampoline::guard(|| {
                        this.run("history.remove", json!({ "key": key }), cx);
                    });
                    cx.stop_propagation();
                }),
            )
            .child("Remove");
        div()
            .id(("history-row", n))
            .group(group)
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(theme.rule)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    let internal = this
                        .browser
                        .read(cx)
                        .state()
                        .strip
                        .selected_tab()
                        .is_some_and(|t| t.life == emblem_domain::Life::Internal);
                    let (command, params) = open_command(internal, &url);
                    crate::platform::sys::trampoline::guard(|| this.run(command, params, cx));
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.ink)
                            .truncate()
                            .child(row.name().to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.ink_dim)
                            .truncate()
                            .child(detail),
                    ),
            )
            .child(remove)
            .into_any_element()
    }
}

impl Render for HistoryPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .pb(px(12.))
            .child(
                div()
                    .text_size(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child("History"),
            )
            .child(self.button(
                "history-clear",
                "Clear\u{2026}",
                theme,
                false,
                cx,
                |this, cx| {
                    if this.clear.open {
                        this.clear.close();
                    } else {
                        let offers_kinds = this.browser.read(cx).state().can_clear_site_data;
                        this.clear = ClearMenu::opened(offers_kinds);
                    }
                    cx.notify();
                },
            ));
        let searching = !self.search.read(cx).text().trim().is_empty();
        let mut list = div().flex().flex_col().w_full();
        if self.answer.days.is_empty() {
            list = list.child(
                div()
                    .py(px(24.))
                    .text_size(px(13.))
                    .text_color(theme.ink_dim)
                    .child(if searching { NOTHING_FOUND } else { EMPTY }),
            );
        }
        let mut n = 0;
        for day in &self.answer.days {
            list = list.child(
                div()
                    .pt(px(16.))
                    .pb(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink_dim)
                    .child(day_label(day.day, self.answer.today)),
            );
            for row in &day.rows {
                list = list.child(self.row(n, row, theme, cx));
                n += 1;
            }
        }
        if let Some(note) = self.answer.more_note() {
            list = list.child(
                div()
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(theme.ink_dim)
                    .child(note),
            );
        }
        div()
            .id("history-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.))
                    .px(px(24.))
                    .py(px(28.))
                    .child(header)
                    .children(self.clear_panel(theme, cx))
                    .child(div().pb(px(4.)).child(self.search.clone()))
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_named_for_a_person() {
        assert_eq!(day_label(20_766, 20_766), "Today");
        assert_eq!(day_label(20_765, 20_766), "Yesterday");
        // 2026-11-09 is a Monday; a week before it is the 2nd.
        assert_eq!(day_label(20_759, 20_766), "Monday, 2 November 2026");
        assert_eq!(day_label(0, 20_766), "Thursday, 1 January 1970");
        assert_eq!(day_label(19_723, 20_766), "Monday, 1 January 2024");
        // A leap day, and the day after it.
        assert_eq!(day_label(19_782, 20_766), "Thursday, 29 February 2024");
        assert_eq!(day_label(19_783, 20_766), "Friday, 1 March 2024");
        // Before the epoch.
        assert_eq!(day_label(-1, 20_766), "Wednesday, 31 December 1969");
        // A day ahead of the clock (a clock that went back) is not "Yesterday".
        assert_eq!(day_label(20_767, 20_766), "Tuesday, 10 November 2026");
    }

    #[test]
    fn times_follow_the_persons_clock() {
        let two_pm = 14 * 60 * 60 * 1000 + 5 * 60 * 1000;
        assert_eq!(time_label(two_pm, 0), "14:05");
        assert_eq!(time_label(two_pm, 60), "15:05");
        assert_eq!(time_label(two_pm, -15 * 60), "23:05");
        assert_eq!(time_label(two_pm, 10 * 60), "00:05");
        assert_eq!(time_label(0, 0), "00:00");
    }

    #[test]
    fn a_row_opens_in_a_new_tab_from_an_internal_page() {
        assert_eq!(
            open_command(true, "https://a.example/"),
            ("tab.new", json!({ "url": "https://a.example/" }))
        );
        assert_eq!(
            open_command(false, "https://a.example/"),
            ("tab.navigate", json!({ "url": "https://a.example/" }))
        );
    }

    #[test]
    fn the_clear_menu_has_the_three_ranges_the_command_takes() {
        assert_eq!(RANGES.map(|(r, _)| r), ["hour", "day", "all"]);
        for (range, label) in RANGES {
            assert!(!label.is_empty());
            let kinds = Kinds::default();
            assert!(
                confirm_text(Clearing { range, kinds }).contains('?'),
                "{range}"
            );
        }
        // Everything says what goes with it.
        let all = Clearing {
            range: "all",
            kinds: Kinds::default(),
        };
        assert!(confirm_text(all).contains("icons"));
        assert_eq!(signed_out_text(all), None);
    }

    const COOKIES: Kinds = Kinds {
        history: false,
        cookies: true,
        cache: false,
    };

    #[test]
    fn the_question_names_what_goes_and_says_that_cookies_sign_you_out() {
        let ask = |range, history, cookies, cache| {
            confirm_text(Clearing {
                range,
                kinds: Kinds {
                    history,
                    cookies,
                    cache,
                },
            })
        };
        assert_eq!(
            ask("hour", true, true, true),
            "Clear history, cookies, site data and the cache from the last hour?"
        );
        assert_eq!(
            ask("day", false, true, false),
            "Clear cookies and site data from the last 24 hours?"
        );
        assert_eq!(ask("all", false, false, true), "Clear all cached files?");
        assert_eq!(
            ask("all", true, true, true),
            "Clear all history, cookies, site data and cached files?"
        );
        for (range, _) in RANGES {
            let cache = Kinds {
                cookies: false,
                cache: true,
                ..COOKIES
            };
            let said = |kinds| signed_out_text(Clearing { range, kinds });
            assert!(said(COOKIES).is_some_and(|s| s.contains("signed out")));
            assert_eq!(said(cache), None);
        }
    }

    #[test]
    fn the_card_says_what_is_covered() {
        assert_eq!(
            covers_text("Work", 3, 2),
            "Covers the 3 Spaces of the profile Work, signed-out ones too. \
             Other profiles and open private tabs keep their data."
        );
        assert_eq!(
            covers_text("Personal", 1, 1),
            "Covers the profile Personal. Open private tabs keep their data until you close them."
        );
    }

    #[test]
    fn a_clear_runs_the_command_of_each_kind() {
        let run = |kinds| {
            Clearing {
                range: "day",
                kinds,
            }
            .commands()
        };
        assert_eq!(
            run(Kinds::default()),
            [("history.clear", json!({ "range": "day" }))]
        );
        let data = |cookies: bool, cache: bool| {
            (
                "data.clear",
                json!({ "range": "day", "cookies": cookies, "cache": cache }),
            )
        };
        assert_eq!(run(COOKIES), [data(true, false)]);
        let all = Kinds {
            history: true,
            cookies: true,
            cache: true,
        };
        assert_eq!(
            run(all),
            [
                ("history.clear", json!({ "range": "day" })),
                data(true, true)
            ]
        );
    }

    #[test]
    fn the_kinds_are_after_the_ranges_for_the_keyboard_and_start_as_history_only() {
        let mut menu = ClearMenu::opened(true);
        assert_eq!(menu.kinds, Kinds::default());
        // ⇧Tab from the first range: the row above it, Cache; then Cookies.
        menu.key(ClearKey::Prev);
        menu.key(ClearKey::Prev);
        assert_eq!(menu.key(ClearKey::Press), None);
        assert!(menu.kinds.cookies && menu.confirming.is_none());
        // Untick History, and round to the first range.
        menu.key(ClearKey::Prev);
        menu.key(ClearKey::Press);
        assert_eq!(menu.kinds, COOKIES);
        for _ in 0..3 {
            menu.key(ClearKey::Next);
        }
        assert_eq!(menu.focus, 0);
        menu.key(ClearKey::Press);
        assert_eq!((menu.confirming, menu.focus), (Some("hour"), CANCEL));
        // Cancel keeps what was ticked; Clear clears that and forgets it.
        menu.key(ClearKey::Press);
        assert_eq!((menu.kinds, menu.focus), (COOKIES, 0));
        menu.key(ClearKey::Press);
        menu.key(ClearKey::Next);
        let what = Clearing {
            range: "hour",
            kinds: COOKIES,
        };
        assert_eq!(menu.key(ClearKey::Press), Some(what));
        assert_eq!(menu, ClearMenu::default());
        // Nothing ticked: a range asks nothing.
        let mut menu = ClearMenu::opened(true);
        menu.flip(0);
        menu.choose("all");
        assert_eq!(menu.confirming, None);
    }

    #[test]
    fn the_answer_is_read_and_a_bad_one_is_an_empty_list() {
        let answer = Answer::of(Some(json!({
            "today": 5,
            "matched": 1234,
            "days": [{ "day": 5, "rows": [{
                "key": "https://a.example/", "url": "https://a.example/", "title": "",
                "site": "a.example", "at": 100, "count": 2
            }]}]
        })));
        assert_eq!((answer.today, answer.shown(), answer.matched), (5, 1, 1234));
        // A page with no title is called by its address.
        assert_eq!(answer.days[0].rows[0].name(), "https://a.example/");
        assert_eq!(
            answer.more_note().as_deref(),
            Some("Showing the best 1 of 1,234 pages. Search to narrow them down.")
        );
        assert_eq!(Answer::of(Some(json!("nope"))), Answer::default());
        assert_eq!(Answer::of(None), Answer::default());
        assert_eq!(Answer::default().more_note(), None);
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn clear_history_opens_the_menu_and_runs_nothing_but_the_page() {
        let mut menu = ClearMenu::default();
        let mut ran = Vec::new();
        begin_clear(&mut menu, false, &mut |id, params| ran.push((id, params)));
        assert_eq!(ran, [("page.open", json!({ "page": "history" }))]);
        assert!(menu.open);
        assert_eq!(menu.confirming, None);
        assert_eq!(menu.focus, 0);
        // Again while it is open (⇧⌘⌫ twice): the menu, still nothing asked.
        menu.choose("all");
        begin_clear(&mut menu, false, &mut |id, params| ran.push((id, params)));
        assert_eq!(menu, ClearMenu::opened(false));
        assert!(ran.iter().all(|(id, _)| *id == "page.open"));
    }

    #[test]
    fn the_clear_history_action_never_names_the_clearing_command() {
        // The action's whole path (`begin_clear`, `ask_clear`) clears nothing: only the menu's
        // Clear button and Return on it do (`clear_now`).
        let source = include_str!("history.rs");
        let source = &source[..source.find("#[cfg(test)]").unwrap()];
        let path = &source[source.find("pub fn begin_clear(").unwrap()
            ..source.find("/// The question that comes before").unwrap()];
        assert!(path.contains("pub fn ask_clear("));
        assert!(!path.contains("history.clear"), "{path}");
        assert!(!path.contains("data.clear") && !path.contains("clear_now"));
        assert!(!path.contains(".choose("), "the action chooses no range");
        // And the window's handler only calls it.
        let window = include_str!("../window.rs");
        let handler = &window[window.find("pub(crate) fn ask_clear_history(").unwrap()..];
        let handler = &handler[..handler.find("\n    }\n").unwrap()];
        assert!(handler.contains("ask_clear("));
        assert!(!handler.contains("history.clear"));
    }

    #[test]
    fn the_keyboard_moves_through_the_ranges_and_the_question_defaults_to_cancel() {
        let mut menu = ClearMenu::opened(false);
        assert_eq!(menu.key(ClearKey::Next), None);
        assert_eq!(menu.focus, 1);
        assert_eq!(menu.key(ClearKey::Next), None);
        assert_eq!(menu.key(ClearKey::Next), None);
        assert_eq!(menu.focus, 0, "wraps after the third range");
        assert_eq!(menu.key(ClearKey::Prev), None);
        assert_eq!(menu.focus, 2);
        // Return on "All history": the question, on Cancel.
        assert_eq!(menu.key(ClearKey::Press), None);
        assert_eq!((menu.confirming, menu.focus), (Some("all"), CANCEL));
        // Return again: Cancel. Back to the ranges, on the one chosen; nothing cleared.
        assert_eq!(menu.key(ClearKey::Press), None);
        assert_eq!((menu.open, menu.confirming, menu.focus), (true, None, 2));
        // Only Tab to Clear, then Return, clears.
        menu.key(ClearKey::Press);
        assert_eq!(menu.key(ClearKey::Next), None);
        assert_eq!(menu.focus, CLEAR);
        let what = Clearing {
            range: "all",
            kinds: Kinds::default(),
        };
        assert_eq!(menu.key(ClearKey::Press), Some(what));
        assert_eq!(menu, ClearMenu::default());
        // Esc closes the menu, and the question.
        let mut menu = ClearMenu::opened(false);
        menu.key(ClearKey::Escape);
        assert_eq!(menu, ClearMenu::default());
        let mut menu = ClearMenu::opened(false);
        menu.choose("hour");
        assert_eq!(menu.key(ClearKey::Escape), None);
        assert_eq!(menu, ClearMenu::default());
        // A closed menu takes no key.
        let mut closed = ClearMenu::default();
        assert_eq!(closed.key(ClearKey::Press), None);
        assert_eq!(closed, ClearMenu::default());
    }

    #[test]
    fn the_menus_keys_are_tab_arrows_return_space_and_escape() {
        assert_eq!(ClearKey::named("tab", false), Some(ClearKey::Next));
        assert_eq!(ClearKey::named("tab", true), Some(ClearKey::Prev));
        assert_eq!(ClearKey::named("right", false), Some(ClearKey::Next));
        assert_eq!(ClearKey::named("left", false), Some(ClearKey::Prev));
        assert_eq!(ClearKey::named("enter", false), Some(ClearKey::Press));
        assert_eq!(ClearKey::named("space", false), Some(ClearKey::Press));
        assert_eq!(ClearKey::named("escape", false), Some(ClearKey::Escape));
        assert_eq!(ClearKey::named("a", false), None);
    }

    #[test]
    fn search_params_carry_the_clock_offset() {
        assert_eq!(
            search_params("rust", -300),
            json!({ "text": "rust", "tz_offset_min": -300 })
        );
    }
}
