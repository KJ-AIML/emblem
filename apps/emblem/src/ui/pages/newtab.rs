//! The new-tab page: what a blank tab (a tab with no address) shows (P6 Task D).
//!
//! A blank tab is not an `emblem://` page: it is an ordinary tab that has no address yet. The page
//! slot draws this page for it (`shows`: the tab is blank, `Tab::is_blank`: no address and no web
//! view, and was not opened by a page: a pop-up that has no address yet, `window.open('')` filled by
//! script, holds a live document of its own that the page must never cover), and places no web view for it
//! (`placed_surface`: the engine makes none for a blank tab until its first navigation, P6 F3, and
//! this keeps one that exists from covering the page). The moment the tab has an address
//! (`TabNavigated`) the page is gone and the slot places the view as for any tab.
//!
//! **What it draws.** On the card colour of the space (`theme::frame_colours`), a centred column:
//! Emblem's mark (the app icon, `assets/newtab-mark.png`, 9.7 KB; a rounded square with an "E" if
//! it cannot be decoded), a search card at most 600 points wide with one large input (17 point
//! text) and a hint row on a neutral grey (`theme::neutral_card`: the same on every tint, radius
//! `CARD_RADIUS`), and under it up to 8 site tiles in two rows of four (`Metrics` is the
//! arithmetic; fewer columns and more rows on a narrow page). At the top-left a chip with the
//! current profile's name opens the profile menu (`chip_visible`: the `spaces` flag on). No
//! animation, no network, nothing that asks a page for anything.
//!
//! **Tiles.** The most visited sites of this profile, from `BrowserState::history` (`tiles`): one
//! per site (the host, with its port, whatever the scheme and a leading `www.`), the visits of its
//! pages added, ranked by visits and then by the latest visit, web pages only, 8 at most. A click
//! opens the site's https address when it has one (else the http one visited most). The favicon is
//! the state's (`BrowserState::icons`, 24 points in a 48 point tile), else the site's first letter.
//! A click (`on_click`: a press that began on the tile) navigates THIS tab to the site
//! (`tab.navigate {id, url}`). **R4:** a private tab has none, and the page does not read the
//! history for it at all: not for tiles and not for suggestions (`PageModel::sync`,
//! `PageModel::typed`); the decision is the tab's own `private` flag. An empty history has no tiles
//! and the page says nothing about it. **Cost:** the tiles are made again only when the visits
//! changed (`TileCache`: `history_rev` also moves on every title of every tab, which cannot change a
//! tile) and when the page appears.
//!
//! **The model.** Every decision the page makes is `PageModel`'s, plain data over `BrowserState`
//! with no GPUI in it, so each rule (which tab, private or not, the tiles, what is asked) is a unit
//! test; `NewTabPage` is the view over it.
//!
//! **Enter.** The text goes to `field.submit`, the command the address field runs (its
//! `interpret`, the settings' search engine), which loads it in the selected tab: this tab, since
//! the page is only drawn for the selected one (`submit_command`). Esc does nothing here (the
//! input's `Cancel` is not listened to), and so does Tab. Under the input, the suggestions
//! (`field.suggest`, as the address field's, in the page itself and not in a child window: the
//! page is GPUI, so there is nothing to cover) with Up and Down and Enter; none in a private tab.
//!
//! **The keyboard** follows the window's hand-off rules (`window.rs` module docs): GPUI focus on
//! the input and AppKit's first responder moved to the GPUI view (`HostView::focus_gpui`), when the
//! page appears and when another blank tab is selected, and again when GPUI focus lands on the slot
//! (the window's "to the page") while the page is there (`wants_keyboard`), with the tabs on the
//! left. With the tabs across the top the strip's field is always on screen and wins: ⌘T and ⌘L
//! focus it and the page leaves the keyboard there; its input still takes it by a click.
//!
//! Every listener is under `guarded` (R5); the observers run under `trampoline::guard`.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::platform::sys::trampoline;
use emblem_blueprint::{Settings, TabsPosition};
use emblem_domain::{BrowserState, History, IconKey, Strip, Tab};
use emblem_primitives::{Millis, SiteUrl, SurfaceId, TabId};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, Empty, Entity, FocusHandle,
    FontWeight, Hsla, Image, ImageFormat, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ObjectFit, Pixels, Render, RenderOnce, Subscription, Window, canvas, div, hsla, img,
    prelude::*, px, relative,
};
use serde_json::{Value, json};

use crate::app::{Browser, BrowserEvent, with_browser};
use crate::ui::foot;
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::layout;
use crate::ui::page_slot::SharedHost;
use crate::ui::suggestions::{self, Line};
use crate::ui::tab_row::{Stand, is_machine_host};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::{Theme, current_accent, frame_colours, neutral_card};

/// The most site tiles the page shows.
pub const MAX_TILES: usize = 8;

/// What the input says while it is empty.
pub const PLACEHOLDER: &str = "Search or enter an address";

// ---- when the page is the tab's page ----------------------------------------------------------

/// Does the page slot draw the new-tab page for `tab`? When the tab is blank: no address and no web
/// view (`Tab::is_blank`: `Life::Record` with no address, which is what the engine makes of a new
/// tab and keeps until its first navigation, P6 F3) and it was not opened by a page.
///
/// An internal page has an address and a crashed or sleeping tab has a life of its own, so none of
/// them is blank. The `opener` test is the pop-up's: `window.open('')` (or `about:blank`) opens a
/// tab with no address (`popup::open_from` keeps `None` for `about:blank`) that adopts a live view
/// already holding the document the page writes into it, and WebKit commits nothing for that
/// initial empty document, so its address stays `None` for good. The new-tab page over it would
/// hide the content (P6 review theme H1, layout L6). Its view makes it not blank already, and every
/// pop-up has an `opener`, so a pop-up whose view is gone is still not the page: a tab the person
/// or a script opened never has one.
pub fn shows(tab: &Tab) -> bool {
    tab.is_blank() && tab.opener.is_none()
}

/// The surface the page slot places over the page area: the selected tab's, except for a tab that
/// shows this page, whose empty web view stays hidden (a native view would cover the GPUI page).
pub fn placed_surface(strip: &Strip) -> Option<SurfaceId> {
    strip
        .selected_tab()
        .filter(|t| !shows(t))
        .and_then(|t| t.surface)
}

/// The selected tab when it is one that shows the page.
fn selected_blank(strip: &Strip) -> Option<&Tab> {
    strip.selected_tab().filter(|t| shows(t))
}

// ---- the tiles --------------------------------------------------------------------------------

/// One site tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    /// Where a click goes: the origin of the site's most visited address.
    pub url: SiteUrl,
    /// What is written under the tile: the host (and the port, if not the scheme's own), without a
    /// leading `www.`. Never prettified: an internationalised name stays in punycode.
    pub label: String,
    /// What the tile shows when the site has no icon: the label's first letter or digit, or the
    /// globe for a machine (an IP address or `localhost`, `tab_row::is_machine_host`, the tab
    /// rows' rule: the "1" of `127.0.0.1` stands for nothing, P3e).
    pub face: Stand,
    /// The visits of the site's pages, added.
    pub visits: u32,
    /// The latest visit to the site.
    pub last: Millis,
}

/// The site `origin` is on, as a tile's label: `example.com`, `127.0.0.1:8080`.
fn site_label(origin: &SiteUrl) -> Option<String> {
    let text = origin.as_str();
    let (_, rest) = text.split_once("://")?;
    let host = rest.trim_end_matches('/');
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_owned())
}

/// The tiles of the most visited sites in `history`, at most `MAX_TILES`; none for a private tab
/// (`private`), whose history is not read.
pub fn tiles(history: &History, private: bool) -> Vec<Tile> {
    // R4: the decision is the tab's, made before anything is read.
    if private {
        return Vec::new();
    }
    struct Site {
        visits: u32,
        last: Millis,
        /// The origins visited, with their visits: http and https, with or without `www.`.
        origins: Vec<(SiteUrl, u32)>,
    }
    let mut sites: HashMap<String, Site> = HashMap::new();
    for entry in history.entries.values() {
        // Web pages only (an `emblem://` page, `file:` and `about:` have no site).
        if IconKey::of(&entry.url).is_none() {
            continue;
        }
        let origin = entry.url.origin();
        let Some(label) = site_label(&origin) else {
            continue;
        };
        let site = sites.entry(label).or_insert_with(|| Site {
            visits: 0,
            last: Millis(0),
            origins: Vec::new(),
        });
        site.visits = site.visits.saturating_add(entry.count);
        site.last = site.last.max(entry.last);
        match site.origins.iter_mut().find(|(o, _)| *o == origin) {
            Some((_, visits)) => *visits = visits.saturating_add(entry.count),
            None => site.origins.push((origin, entry.count)),
        }
    }
    let mut tiles: Vec<Tile> = sites
        .into_iter()
        .filter_map(|(label, site)| {
            // An https address when the site has one (the most visited of them), else the http one
            // visited most: a site seen over both opens secured (P6 review theme L6).
            let (url, _) = site.origins.into_iter().max_by(|(a, av), (b, bv)| {
                (a.scheme() == "https")
                    .cmp(&(b.scheme() == "https"))
                    .then_with(|| av.cmp(bv))
            })?;
            let face = if url.host_str().is_some_and(is_machine_host) {
                Stand::Globe
            } else {
                Stand::Letter(
                    label
                        .chars()
                        .find(|c| c.is_alphanumeric())
                        .map_or_else(|| "\u{2022}".to_owned(), |c| c.to_uppercase().collect()),
                )
            };
            Some(Tile {
                url,
                label,
                face,
                visits: site.visits,
                last: site.last,
            })
        })
        .collect();
    // Most visits first, then the most recent; the label settles a tie so the order is stable.
    tiles.sort_by(|a, b| {
        b.visits
            .cmp(&a.visits)
            .then_with(|| b.last.cmp(&a.last))
            .then_with(|| a.label.cmp(&b.label))
    });
    tiles.truncate(MAX_TILES);
    tiles
}

// ---- the cost of the tiles --------------------------------------------------------------------

/// What the tiles depend on, in one pass and no allocation: how many pages the history has, how many
/// visits they add up to and the sum of their last-visit times. A visit moves the visits (a page
/// seen again) or the pages (a new one), a removal and a clear move the pages, and a title
/// (`History::retitle`) moves none of them: it cannot change a tile, which is made of an address,
/// a count and a last visit. (`BrowserState::history_rev` moves on titles too, and a background
/// tab's title can change every second: the stamp is what tells the two apart, at the cost of one
/// walk over the pages with no allocation, about 10 microseconds for the 10,000 the history keeps,
/// where `tiles` itself is about 10 milliseconds.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisitsStamp {
    pages: usize,
    visits: u64,
    last: u64,
}

/// The stamp of `history`'s visits.
pub fn visits_stamp(history: &History) -> VisitsStamp {
    let (mut visits, mut last) = (0_u64, 0_u64);
    for entry in history.entries.values() {
        visits = visits.wrapping_add(u64::from(entry.count));
        last = last.wrapping_add(entry.last.0);
    }
    VisitsStamp {
        pages: history.len(),
        visits,
        last,
    }
}

/// The tiles and what they were made from: the tiles are made again only when the visits changed
/// (not for a title), when the tab's privacy changed, and when the page appears (a new cache).
#[derive(Debug, Default)]
pub struct TileCache {
    /// The privacy and the history revision the last `refresh` saw.
    seen: Option<(bool, u64)>,
    /// The visits the tiles were made from; `None` for a private tab (nothing was read).
    stamp: Option<VisitsStamp>,
    tiles: Vec<Tile>,
}

impl TileCache {
    /// The tiles now.
    pub fn tiles(&self) -> &[Tile] {
        &self.tiles
    }

    /// Brings the tiles up to date with `history` at revision `rev` for a tab that is `private` or
    /// not; true when they were made again (or dropped: a tab that became private). A revision already seen costs nothing; a new one costs a walk
    /// (`visits_stamp`), and the tiles are made only when the visits differ from the last time.
    /// **R4:** a private tab's history is not read at all: the tiles go before anything is looked at.
    pub fn refresh(&mut self, history: &History, private: bool, rev: u64) -> bool {
        if self.seen == Some((private, rev)) {
            return false;
        }
        self.seen = Some((private, rev));
        if private {
            self.stamp = None;
            return !std::mem::take(&mut self.tiles).is_empty();
        }
        let stamp = visits_stamp(history);
        if self.stamp == Some(stamp) {
            return false;
        }
        self.stamp = Some(stamp);
        self.tiles = tiles(history, false);
        true
    }
}

// ---- the page's decisions ---------------------------------------------------------------------

/// What `PageModel::sync` changed, for the view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Synced {
    /// Another blank tab is shown (or none): what was typed for the old one is gone.
    pub tab_changed: bool,
    /// The tiles are not what they were.
    pub tiles_changed: bool,
}

/// The page's state and every decision it makes, as plain data over `BrowserState` (no GPUI): which
/// blank tab it is for, whether that tab is private, the tiles, and what is typed and asked.
/// `NewTabPage` only draws it and forwards what the person does, so a mutation of any rule here is a
/// unit test's failure (P6 review theme M4).
#[derive(Debug, Default)]
pub struct PageModel {
    /// The blank tab shown (its id), and whether it is private: from the state, by `sync`.
    pub tab: Option<TabId>,
    pub private: bool,
    tiles: TileCache,
    /// `field.suggest`'s lines for `asked`, and the one chosen.
    pub lines: Vec<Line>,
    pub chosen: Option<usize>,
    pub asked: String,
}

impl PageModel {
    /// The tiles to draw.
    pub fn tiles(&self) -> &[Tile] {
        self.tiles.tiles()
    }

    /// Reads the state: which blank tab is shown (`selected_blank`: none when the selected tab is not
    /// one), whether it is private, and the tiles for it. The history is read only for a tab that is
    /// not private, and only when the visits changed.
    pub fn sync(&mut self, state: &BrowserState) -> Synced {
        let (tab, private, rev) = match selected_blank(&state.strip) {
            Some(t) => (Some(t.id), t.private, state.history_rev),
            None => (None, false, 0),
        };
        let mut synced = Synced::default();
        if tab != self.tab {
            // Another tab, or none: nothing typed here belongs to it any more.
            self.tab = tab;
            self.lines.clear();
            self.chosen = None;
            self.asked.clear();
            synced.tab_changed = true;
        }
        self.private = private;
        if tab.is_some() {
            synced.tiles_changed = self.tiles.refresh(&state.history, private, rev);
        }
        synced
    }

    /// The text is now `text`: ask for suggestions (`ask`), unless it is the text already asked
    /// for, empty or the tab is private (R4: the page reads no history there; the suggestions are
    /// made of it). True when something changed.
    pub fn typed(&mut self, text: &str, ask: impl FnOnce(&str) -> Vec<Line>) -> bool {
        if text == self.asked {
            return false;
        }
        self.asked = text.to_owned();
        self.chosen = None;
        self.lines = if wants_suggestions(text, self.private) {
            ask(text)
        } else {
            Vec::new()
        };
        true
    }
}

/// What the hint row under the input says.
pub fn hint(private: bool) -> &'static str {
    if private {
        "Private tab. Nothing you do here is saved."
    } else {
        "Press Return to search or open an address"
    }
}

// ---- the layout maths -------------------------------------------------------------------------

/// The search card is at most this wide (600 since the P6 tuning, the reference's is about 630).
pub const CARD_MAX_W: f32 = 600.;
/// The search card's corner radius (the reference's is about 14; it was 22).
pub const CARD_RADIUS: f32 = 14.;
/// The search card is never narrower than this (the page scrolls rather than squeeze it further).
pub const CARD_MIN_W: f32 = 200.;
/// The room between the page's edge and the card, each side.
pub const SIDE_PAD: f32 = 24.;
/// A site tile's square.
pub const TILE_SIZE: f32 = 48.;
/// A tile's column: the square, centred, with the label under it.
pub const CELL_W: f32 = 92.;
/// The room between two columns.
pub const CELL_GAP: f32 = 4.;
/// The most columns.
pub const COLS_MAX: usize = 4;

/// `n` as an `f32` (a count of columns: a few).
fn count(n: usize) -> f32 {
    f32::from(u16::try_from(n).unwrap_or(u16::MAX))
}

/// The width of `cols` columns of tiles.
pub fn grid_width(cols: usize) -> f32 {
    count(cols) * CELL_W + count(cols.saturating_sub(1)) * CELL_GAP
}

/// The sizes of the page's parts for a page area `page_w` points wide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    /// The search card's width.
    pub card_w: f32,
    /// The columns of the tiles' grid, at least one.
    pub cols: usize,
    /// The rows the tiles fill.
    pub rows: usize,
}

/// The card is `CARD_MAX_W` at most and the page less its side margins when narrower (not under
/// `CARD_MIN_W`); the grid has as many columns as fit under the card, up to `COLS_MAX`; `tiles`
/// of them fill the rows. A page width that is not a number is a page of no width.
pub fn metrics(page_w: f32, tiles: usize) -> Metrics {
    let page = if page_w.is_finite() { page_w } else { 0. };
    let card_w = (page - 2. * SIDE_PAD).clamp(CARD_MIN_W, CARD_MAX_W);
    let mut cols = 1;
    while cols < COLS_MAX && grid_width(cols + 1) <= card_w {
        cols += 1;
    }
    Metrics {
        card_w,
        cols,
        rows: tiles.div_ceil(cols),
    }
}

/// The page area's width now: the card of the window's plan (the same inputs as the window's own
/// frame, but for a sidebar being dragged).
fn page_width(window: &Window, state: &BrowserState) -> f32 {
    let viewport = window.viewport_size();
    layout::plan(layout::Input {
        window: (f32::from(viewport.width), f32::from(viewport.height)),
        left: state.settings.tabs_position == TabsPosition::Left,
        folded: state.sidebar_folded,
        full_screen: crate::platform::sys::is_full_screen(window),
        sidebar_w: count(usize::try_from(state.settings.sidebar_width).unwrap_or(usize::MAX)),
    })
    .card
    .w
}

// ---- what Enter and a click run ---------------------------------------------------------------

/// The command Enter runs for `text`: `field.submit`, the address field's own (so what is a page
/// and what is a search is `interpret`'s call, and the search engine the settings'), which loads
/// it in the selected tab. `None` for nothing typed.
pub fn submit_command(text: &str) -> Option<(&'static str, Value)> {
    (!text.trim().is_empty()).then(|| ("field.submit", json!({ "text": text })))
}

/// The command a click on `tile` runs: this tab goes to the site. The tab is named, so a tab
/// selected in between is never the one that moves.
pub fn tile_command(tab: TabId, tile: &Tile) -> (&'static str, Value) {
    (
        "tab.navigate",
        json!({ "id": tab.0, "url": tile.url.as_str() }),
    )
}

// ---- the profile chip -------------------------------------------------------------------------

/// Is the profile chip drawn? With the `spaces` flag on (R6: off, there is no chip) and the tabs on
/// the left: the profile menu it opens (`foot::open_profile_menu`) is drawn by the sidebar's bottom
/// bar, which exists on every left-tabs window (with the sidebar folded the press says where the
/// profiles are) and not in the tabs-on-top mode, where the chip would do nothing.
pub fn chip_visible(settings: &Settings) -> bool {
    settings.flags.spaces && settings.tabs_position == TabsPosition::Left
}

/// What the chip says: the current profile's name; `None` where there is no chip.
pub fn chip_label(state: &BrowserState) -> Option<String> {
    chip_visible(&state.settings).then(|| state.profiles.current_profile().name.clone())
}

// ---- the keys and the keyboard ----------------------------------------------------------------

/// The suggestion Up (`delta < 0`) or Down chooses from `chosen`, of `n` lines, wrapping; none
/// chosen goes to the first (Down) or the last (Up).
pub fn step(chosen: Option<usize>, n: usize, delta: isize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    Some(match (chosen, delta < 0) {
        (None, false) => 0,
        (None, true) => n - 1,
        (Some(i), false) => (i % n + 1) % n,
        (Some(i), true) => (i % n + n - 1) % n,
    })
}

/// Are suggestions asked for `text`? Not for nothing typed, and not in a private tab (R4: the page
/// reads no history or bookmarks there; the suggestions are made of them).
pub fn wants_suggestions(text: &str, private: bool) -> bool {
    !private && !text.trim().is_empty()
}

/// Does the input take the keyboard now? `before` is the blank tab it was last given for, `now`
/// the blank tab that is shown (none: the page is not there). Yes when the page appears or another
/// blank tab is shown, and when GPUI focus is on the slot (the window sent the keyboard "to the
/// page") and not in the input; no while it is in the input, and no when the person put it
/// elsewhere (the find bar, a dialog): that is neither of the two.
///
/// Only with the tabs on the left (`tabs_left`). With them across the top the strip's field is on
/// screen on every page and wins: ⌘T and ⌘L focus it, and an input that then took the keyboard
/// would leave the field editing with no focus (P6 review theme L3). The page's input works by a
/// click there (`NewTabPage::take_keyboard`).
pub fn wants_keyboard(
    before: Option<TabId>,
    now: Option<TabId>,
    slot_focused: bool,
    input_focused: bool,
    tabs_left: bool,
) -> bool {
    tabs_left && now.is_some() && (before != now || (slot_focused && !input_focused))
}

// ---- colours ----------------------------------------------------------------------------------

/// The veil over the card for the search card and the tiles: white at 6 % in the dark appearance (a
/// touch lighter than the page), black at 4 % in the light one (a touch darker).
pub fn veil(dark: bool) -> Hsla {
    if dark {
        hsla(0., 0., 1., 0.06)
    } else {
        hsla(0., 0., 0., 0.04)
    }
}

// ---- the view ---------------------------------------------------------------------------------

/// What the page slot adds for the selected tab: the page when it is blank, else nothing. It is a
/// component so the page's entity (`NewTabPage`) is made, in the window, only when a blank tab is
/// selected, and lives as long as the page is drawn in consecutive frames (`use_keyed_state`).
#[derive(IntoElement)]
pub struct NewTabSlot {
    browser: Entity<Browser>,
    host: SharedHost,
    slot: FocusHandle,
}

impl NewTabSlot {
    pub fn new(browser: &Entity<Browser>, host: &SharedHost, slot: &FocusHandle) -> NewTabSlot {
        NewTabSlot {
            browser: browser.clone(),
            host: host.clone(),
            slot: slot.clone(),
        }
    }
}

impl RenderOnce for NewTabSlot {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if selected_blank(&self.browser.read(cx).state().strip).is_none() {
            return Empty.into_any_element();
        }
        let NewTabSlot {
            browser,
            host,
            slot,
        } = self;
        window
            .use_keyed_state("newtab-page", cx, move |window, cx| {
                NewTabPage::new(browser, host, slot, window, cx)
            })
            .into_any_element()
    }
}

/// The page's view: the input, the suggestions, the tiles it shows.
pub struct NewTabPage {
    browser: Entity<Browser>,
    host: SharedHost,
    /// The slot's own focus handle: GPUI focus on it while this page is drawn means "to the page".
    slot: FocusHandle,
    input: Entity<TextInput>,
    mark: Arc<Image>,
    /// The page's decisions and state: the tab, its privacy, the tiles, what is asked.
    model: PageModel,
    /// The blank tab the input was last given the keyboard for.
    handed: Option<TabId>,
    images: HashMap<IconKey, Arc<Image>>,
    /// Where the chip was drawn last frame, for the menu it opens.
    chip: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

impl NewTabPage {
    fn new(
        browser: Entity<Browser>,
        host: SharedHost,
        slot: FocusHandle,
        _window: &mut Window,
        cx: &mut Context<NewTabPage>,
    ) -> NewTabPage {
        let input = cx.new(|cx| TextInput::new(String::new(), false, PLACEHOLDER, cx).large());
        let subscriptions = vec![
            // Every engine notify: the tab, the history, the icons may have changed.
            cx.observe(&browser, |this, _, cx| {
                trampoline::guard(|| this.sync(cx));
            }),
            // A key or a click in the input: the text may have changed.
            cx.observe(&input, |this, _, cx| {
                trampoline::guard(|| this.typed(cx));
            }),
            cx.subscribe(&input, |this, _, e: &InputEvent, cx| {
                // Esc does nothing here, and neither does Tab; Enter goes.
                if matches!(e, InputEvent::Submit) {
                    trampoline::guard(|| this.submit(cx));
                }
            }),
        ];
        NewTabPage {
            browser,
            host,
            slot,
            input,
            mark: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../../assets/newtab-mark.png").to_vec(),
            )),
            model: PageModel::default(),
            handed: None,
            images: HashMap::new(),
            chip: Rc::default(),
            _subscriptions: subscriptions,
        }
    }

    /// Reads the state into the model (`PageModel::sync`) and redraws what changed.
    fn sync(&mut self, cx: &mut Context<NewTabPage>) {
        let synced = self.model.sync(self.browser.read(cx).state());
        if synced.tab_changed {
            self.handed = None;
            self.input.update(cx, |input, cx| input.clear(cx));
        }
        if synced.tab_changed || synced.tiles_changed {
            cx.notify();
        }
    }

    /// The text changed: ask for suggestions through the model, which asks none for an empty text or
    /// in a private tab (R4: the page reads no history there).
    fn typed(&mut self, cx: &mut Context<NewTabPage>) {
        let text = self.input.read(cx).text().to_owned();
        let browser = self.browser.clone();
        let changed = self.model.typed(&text, |text| {
            let answer = with_browser(&browser, cx, |b, cx| {
                b.ui("field.suggest", json!({ "text": text }), cx)
            });
            suggestions::lines_of(answer)
        });
        if changed {
            cx.notify();
        }
    }

    /// Enter: the chosen suggestion, else the text.
    fn submit(&mut self, cx: &mut Context<NewTabPage>) {
        let text = self.input.read(cx).text().to_owned();
        let command = match self.model.chosen.and_then(|i| self.model.lines.get(i)) {
            Some(line) => Some(line.command()),
            None => submit_command(&text),
        };
        if let Some((id, params)) = command {
            self.run(id, params, cx);
        }
    }

    /// Runs a command of the page's, then asks the window to give the keyboard to "the page" (the
    /// tab's web view when it has an address now, else the input again), as the address field does.
    fn run(&mut self, id: &'static str, params: Value, cx: &mut Context<NewTabPage>) {
        with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
        self.browser
            .update(cx, |_, cx| cx.emit(BrowserEvent::FocusPage));
    }

    fn open_tile(&mut self, index: usize, cx: &mut Context<NewTabPage>) {
        let command = self
            .model
            .tab
            .zip(self.model.tiles().get(index))
            .map(|(tab, tile)| tile_command(tab, tile));
        if let Some((id, params)) = command {
            self.run(id, params, cx);
        }
    }

    /// Gives the keyboard to the input: GPUI focus, and AppKit's first responder to the GPUI view
    /// (GPUI focus alone leaves a web view or another field with the keys).
    fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<NewTabPage>) {
        let focus = self.input.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        if let Ok(mut host) = self.host.try_borrow_mut()
            && let Some(host) = host.as_mut()
        {
            let _moved = host.focus_gpui();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<NewTabPage>) {
        let key = &event.keystroke;
        if key.modifiers.modified() || self.model.lines.is_empty() {
            return;
        }
        let delta = match key.key.as_str() {
            "down" => 1,
            "up" => -1,
            _ => return,
        };
        self.model.chosen = step(self.model.chosen, self.model.lines.len(), delta);
        cx.notify();
    }
}

/// The favicon of the site of `tile`, as a GPUI image made once from the state's PNG (`images` keeps
/// them between frames, so a redraw decodes nothing).
fn favicon(
    images: &mut HashMap<IconKey, Arc<Image>>,
    state: &BrowserState,
    tile: &Tile,
) -> Option<Arc<Image>> {
    let key = IconKey::of(&tile.url)?;
    let png = state.icons.get(&key)?;
    let image = images
        .entry(key)
        .and_modify(|cached| {
            if cached.bytes != png.bytes() {
                *cached = Arc::new(Image::from_bytes(ImageFormat::Png, png.bytes().to_vec()));
            }
        })
        .or_insert_with(|| Arc::new(Image::from_bytes(ImageFormat::Png, png.bytes().to_vec())));
    Some(Arc::clone(image))
}

/// What stands for a site without an icon, in the tile's place: its letter (`letter_square`) or
/// the globe.
fn face_square(face: &Stand, size: f32, text: f32, ink: Hsla) -> AnyElement {
    match face {
        Stand::Letter(letter) => letter_square(letter.clone(), size, text, ink),
        Stand::Globe => div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .child(icon(Icon::Globe, px(text), ink))
            .into_any_element(),
    }
}

/// A letter on a rounded square, in the tile's place.
fn letter_square(letter: String, size: f32, text: f32, ink: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .text_size(px(text))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(letter)
        .into_any_element()
}

impl Render for NewTabPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<NewTabPage>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        // A page that was drawn before the observer ran (its first frame) reads the state now.
        self.sync(cx);

        let slot_focused = self.slot.is_focused(window);
        let input_focused = self.input.read(cx).focus_handle().is_focused(window);
        let tabs_left = self.browser.read(cx).state().settings.tabs_position == TabsPosition::Left;
        if wants_keyboard(
            self.handed,
            self.model.tab,
            slot_focused,
            input_focused,
            tabs_left,
        ) {
            self.handed = self.model.tab;
            cx.defer_in(window, |this, window, cx| {
                trampoline::guard(|| this.take_keyboard(window, cx));
            });
        }

        let state = self.browser.read(cx).state();
        let frame = frame_colours(current_accent(state), theme.dark);
        let metrics = metrics(page_width(window, state), self.model.tiles().len());
        let chip = chip_label(state);
        let hint = hint(self.model.private);
        let (ink, dim): (Hsla, Hsla) = (theme.ink.into(), theme.ink_dim.into());
        let (fill, hover) = (veil(theme.dark), veil(theme.dark).opacity(1.6));

        // The mark: the app icon, or a rounded square with an E.
        let mark = img(Arc::clone(&self.mark))
            .size(px(64.))
            .flex_none()
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(64.))
                    .rounded(px(16.))
                    .bg(fill)
                    .text_size(px(30.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink)
                    .child("E")
                    .into_any_element()
            });

        // The search card: the input row and the hint row. A press in it gives the input the keyboard
        // (with the tabs across the top the input does not take it by itself).
        let card = div()
            .w(px(metrics.card_w))
            .flex_none()
            .flex()
            .flex_col()
            .rounded(px(CARD_RADIUS))
            .bg(neutral_card(theme.dark))
            .border_1()
            .border_color(frame.hairline)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(guarded(
                    |this: &mut NewTabPage,
                     _: &MouseDownEvent,
                     window: &mut Window,
                     cx: &mut Context<NewTabPage>| {
                        this.take_keyboard(window, cx)
                    },
                )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(60.))
                    .px(px(20.))
                    .child(icon(Icon::Search, px(20.), dim))
                    .child(self.input.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(32.))
                    .px(px(20.))
                    .pb(px(4.))
                    .text_size(px(12.))
                    .text_color(dim)
                    .child(hint),
            );

        // Under the card: the suggestions while there are some, else the tiles.
        let below: AnyElement = if self.model.lines.is_empty() {
            let mut grid = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(CELL_GAP))
                .mt(px(32.));
            for (row, chunk) in self.model.tiles().chunks(metrics.cols).enumerate() {
                let mut line = div().flex().justify_center().gap(px(CELL_GAP));
                for (col, tile) in chunk.iter().enumerate() {
                    let index = row * metrics.cols + col;
                    let face = match favicon(&mut self.images, state, tile) {
                        Some(image) => {
                            let face = tile.face.clone();
                            img(image)
                                .size(px(24.))
                                .object_fit(ObjectFit::Contain)
                                .with_fallback(move || face_square(&face, 24., 16., dim))
                                .into_any_element()
                        }
                        None => face_square(&tile.face, 24., 18., dim),
                    };
                    line = line.child(
                        div()
                            .id(("newtab-tile", index))
                            .w(px(CELL_W))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .py(px(6.))
                            .rounded(px(12.))
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(veil(theme.dark)))
                            // A click, not a mouse-up: a press that began elsewhere and ends over the
                            // tile (a drag out of another area) opens nothing (P6 review theme L4).
                            .on_click(cx.listener(guarded(
                                move |this: &mut NewTabPage,
                                      _: &ClickEvent,
                                      _: &mut Window,
                                      cx: &mut Context<NewTabPage>| {
                                    this.open_tile(index, cx);
                                },
                            )))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(TILE_SIZE))
                                    .rounded(px(14.))
                                    .bg(fill)
                                    .child(face),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px(px(2.))
                                    .text_size(px(11.))
                                    .text_color(dim)
                                    .text_center()
                                    .truncate()
                                    .child(tile.label.clone()),
                            ),
                    );
                }
                grid = grid.child(line);
            }
            grid.into_any_element()
        } else {
            let rows = self.model.lines.iter().enumerate().map(|(i, line)| {
                let (strong, weak) = line.texts();
                let chosen = self.model.chosen == Some(i);
                div()
                    .id(("newtab-suggestion", i))
                    .h(px(suggestions::ROW))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .when(chosen, |row| row.bg(theme.panel_chosen))
                    .hover(|row| row.bg(theme.panel_chosen))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(guarded(
                            move |this: &mut NewTabPage,
                                  _: &MouseDownEvent,
                                  _: &mut Window,
                                  cx: &mut Context<NewTabPage>| {
                                let command = this.model.lines.get(i).map(Line::command);
                                if let Some((id, params)) = command {
                                    this.run(id, params, cx);
                                }
                            },
                        )),
                    )
                    .child(
                        div()
                            .text_color(theme.ink)
                            .font_weight(FontWeight::MEDIUM)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(strong),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_color(theme.ink_dim)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(weak),
                    )
            });
            div()
                .w(px(metrics.card_w))
                .mt(px(8.))
                .p(px(suggestions::PAD))
                .bg(theme.panel)
                .border_1()
                .border_color(frame.hairline)
                .rounded(px(14.))
                .text_size(px(13.))
                .children(rows)
                .into_any_element()
        };

        // The chip, top-left of the page area, with the profile's name.
        let chip = chip.map(|name| {
            let bounds = Rc::clone(&self.chip);
            div()
                .id("newtab-chip")
                .absolute()
                .top(px(12.))
                .left(px(14.))
                .h(px(28.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(14.))
                .bg(fill)
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(guarded(
                        |this: &mut NewTabPage,
                         _: &MouseDownEvent,
                         window: &mut Window,
                         cx: &mut Context<NewTabPage>| {
                            foot::open_profile_menu(window, cx, this.chip.get());
                        },
                    )),
                )
                .child(icon(Icon::Folder, px(14.), dim))
                .child(
                    div()
                        .max_w(px(160.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink)
                        .truncate()
                        .child(name),
                )
                .child(icon(Icon::ChevronDown, px(12.), dim))
                .child(
                    // It only measures the chip, for the menu's anchor; it draws nothing.
                    canvas(move |b, _, _| bounds.set(b), |_, (), _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
        });

        div()
            .id("newtab-page")
            .relative()
            .size_full()
            .bg(frame.card)
            .on_key_down(cx.listener(guarded(
                |this: &mut NewTabPage,
                 event: &KeyDownEvent,
                 _: &mut Window,
                 cx: &mut Context<NewTabPage>| this.key_down(event, cx),
            )))
            .child(
                div()
                    .id("newtab-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .px(px(SIDE_PAD))
                    .pb(px(32.))
                    // Where the reference has it: the mark a third of the way down.
                    .child(div().flex_none().h(relative(0.24)).min_h(px(40.)))
                    .child(mark)
                    .child(div().flex_none().h(px(28.)))
                    .child(card)
                    .child(below),
            )
            .children(chip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use emblem_blueprint::TabsPosition;
    use emblem_domain::{Life, Strip, Tab};
    use emblem_engine::{
        Call, Capabilities, Effect, Engine, Host, Outcome, Registry, WebEngine, cmds,
    };

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// A history with `(page, visits, last visit)` rows.
    fn history(rows: &[(&str, u32, u64)]) -> History {
        let mut h = History::default();
        for (page, visits, last) in rows {
            for n in 0..*visits {
                // The last visit is the row's `last`; the others come before it.
                let at = last.saturating_sub(u64::from(visits - 1 - n));
                h.record(&url(page), "t", Millis(at));
            }
        }
        h
    }

    fn labels(tiles: &[Tile]) -> Vec<&str> {
        tiles.iter().map(|t| t.label.as_str()).collect()
    }

    // ---- the tiles -----------------------------------------------------------------------

    #[test]
    fn tiles_are_ranked_by_visits_then_by_the_latest_visit() {
        let h = history(&[
            ("https://a.example/", 3, 1_000),
            ("https://b.example/", 5, 500),
            ("https://c.example/", 3, 2_000),
            ("https://d.example/", 1, 9_000),
        ]);
        let tiles = tiles(&h, false);
        // b has the most visits; c and a tie on 3, and c is the more recent; d has one.
        assert_eq!(
            labels(&tiles),
            ["b.example", "c.example", "a.example", "d.example"]
        );
        assert_eq!(tiles[0].visits, 5);
        assert_eq!(tiles[1].last, Millis(2_000));
    }

    #[test]
    fn a_site_is_one_tile_with_its_visits_added_and_its_address_is_the_origin() {
        let h = history(&[
            ("https://a.example/one", 2, 10),
            ("https://a.example/two?q=1", 3, 20),
            ("https://a.example/deep/page#top", 1, 30),
            ("https://b.example/", 4, 5),
        ]);
        let tiles = tiles(&h, false);
        assert_eq!(labels(&tiles), ["a.example", "b.example"]);
        // The visits of the pages of a site add up (the fragment is not a page).
        assert_eq!(tiles[0].visits, 6);
        assert_eq!(tiles[0].last, Millis(30));
        // The tile goes to the site, not to one of its pages.
        assert_eq!(tiles[0].url, url("https://a.example/"));
    }

    #[test]
    fn a_site_is_its_host_whatever_the_scheme_and_a_leading_www() {
        let h = history(&[
            ("http://example.com/", 1, 10),
            ("https://example.com/a", 4, 20),
            ("https://www.example.com/b", 2, 30),
            ("http://127.0.0.1:8080/x", 2, 5),
            ("http://127.0.0.1:9090/y", 1, 5),
        ]);
        let tiles = tiles(&h, false);
        assert_eq!(
            labels(&tiles),
            ["example.com", "127.0.0.1:8080", "127.0.0.1:9090"]
        );
        // 1 + 4 + 2 visits; it opens the origin that was visited most (https, 4).
        assert_eq!(tiles[0].visits, 7);
        assert_eq!(tiles[0].url, url("https://example.com/"));
        // A port is part of the site.
        assert_ne!(tiles[1].url, tiles[2].url);
    }

    /// P6 review theme L6: a site seen over both http and https opens secured, whichever was
    /// visited more; a site seen over http only keeps its http address.
    /// (Mutation: visits compared before the scheme in the tile's choice of address.)
    #[test]
    fn a_site_with_both_http_and_https_visits_opens_https() {
        let h = history(&[
            ("http://example.com/old", 9, 10),
            ("https://example.com/new", 1, 20),
            ("http://plain.example/", 3, 5),
        ]);
        let tiles = tiles(&h, false);
        assert_eq!(labels(&tiles), ["example.com", "plain.example"]);
        assert_eq!(tiles[0].visits, 10);
        assert_eq!(tiles[0].url, url("https://example.com/"));
        assert_eq!(tiles[1].url, url("http://plain.example/"));
        // Of several https addresses of one site the most visited wins.
        let h = history(&[
            ("https://www.example.com/a", 2, 10),
            ("https://example.com/b", 5, 20),
            ("http://example.com/c", 50, 30),
        ]);
        assert_eq!(tiles_of(&h)[0].url, url("https://example.com/"));
    }

    fn tiles_of(h: &History) -> Vec<Tile> {
        tiles(h, false)
    }

    #[test]
    fn only_web_pages_have_a_tile() {
        let h = history(&[
            ("https://a.example/", 1, 10),
            ("http://b.example/", 1, 9),
            ("emblem://history", 9, 99),
            ("emblem://settings", 9, 99),
            ("file:///tmp/notes.html", 9, 99),
            ("about:blank", 9, 99),
        ]);
        assert_eq!(labels(&tiles(&h, false)), ["a.example", "b.example"]);
    }

    #[test]
    fn at_most_eight_tiles() {
        let rows: Vec<(String, u32, u64)> = (0..20)
            .map(|n| (format!("https://s{n:02}.example/"), 20 - n, 100))
            .collect();
        let rows: Vec<(&str, u32, u64)> =
            rows.iter().map(|(u, v, l)| (u.as_str(), *v, *l)).collect();
        let tiles = tiles(&history(&rows), false);
        assert_eq!(tiles.len(), MAX_TILES);
        // The eight with the most visits.
        assert_eq!(tiles[0].label, "s00.example");
        assert_eq!(tiles[7].label, "s07.example");
    }

    #[test]
    fn a_private_tab_has_no_tiles_and_an_empty_history_has_none() {
        let h = history(&[("https://a.example/", 5, 10)]);
        assert!(tiles(&h, true).is_empty());
        assert_eq!(tiles(&h, false).len(), 1);
        assert!(tiles(&History::default(), false).is_empty());
    }

    /// A named site's tile has its first letter. P3e changed this test on purpose: a machine (an
    /// IP address, `[::1]`, `localhost`) has the globe, as its tab row does (it expected "1" for
    /// `127.0.0.1`). (Mutation: `is_machine_host` not asked.)
    #[test]
    fn a_tile_has_the_first_letter_of_its_site_and_a_machine_the_globe() {
        let h = history(&[
            ("https://rust-lang.org/", 6, 10),
            ("http://127.0.0.1:8080/", 5, 10),
            ("https://émile.example/", 4, 10),
            ("http://[::1]:3000/", 3, 10),
            ("http://localhost:5173/", 2, 10),
            ("http://1password.example/", 1, 10),
        ]);
        let tiles = tiles(&h, false);
        let faces: Vec<&Stand> = tiles.iter().map(|t| &t.face).collect();
        let letter = |l: &str| Stand::Letter(l.to_owned());
        assert_eq!(
            faces,
            [
                &letter("R"),
                &Stand::Globe,
                &letter("X"),
                &Stand::Globe,
                &Stand::Globe,
                &letter("1"),
            ]
        );
    }

    // ---- the page's decisions and the cost of the tiles ---------------------------------

    fn state_with(tabs: Vec<Tab>) -> BrowserState {
        BrowserState {
            strip: Strip {
                selected: tabs.first().map(|t| t.id),
                tabs,
                ..Strip::default()
            },
            ..BrowserState::default()
        }
    }

    fn loaded(id: u64, address: &str) -> Tab {
        let mut t = blank(id, false);
        t.url = Some(url(address));
        t
    }

    fn visited(tab: u64, address: &str, at: u64) -> emblem_domain::Event {
        emblem_domain::Event::Visited {
            tab: TabId(tab),
            url: url(address),
            title: "t".to_owned(),
            at: Millis(at),
        }
    }

    fn titled(tab: u64, address: &str, title: &str) -> emblem_domain::Event {
        emblem_domain::Event::VisitTitled {
            tab: TabId(tab),
            url: url(address),
            title: title.to_owned(),
        }
    }

    /// P6 review theme M2: `history_rev` moves on every title of every tab (a background tab's page
    /// retitling itself once a second), and a title cannot change a tile; the tiles are made again
    /// only when the visits changed: a visit to a new page, one to a page seen before, a removal,
    /// a clear. And when the page appears (a new model). With 10,000 pages one `tiles` is about
    /// 10 ms. (Mutation: `refresh` without the stamp: titles make the tiles again.)
    #[test]
    fn a_title_only_change_does_not_make_the_tiles_again() {
        let mut state = state_with(vec![blank(1, false), loaded(2, "https://a.example/x")]);
        let mut model = PageModel::default();
        state.apply(&visited(2, "https://a.example/x", 10));
        let synced = model.sync(&state);
        assert!(synced.tab_changed && synced.tiles_changed);
        assert_eq!(labels(model.tiles()), ["a.example"]);

        // A background tab's title changes, again and again: the revision moves, nothing else.
        let rev = state.history_rev;
        for n in 0..5 {
            state.apply(&titled(2, "https://a.example/x", &format!("title {n}")));
            assert_ne!(state.history_rev, rev);
            let synced = model.sync(&state);
            assert!(!synced.tiles_changed && !synced.tab_changed, "title {n}");
        }
        assert_eq!(
            labels(model.tiles()),
            ["a.example"],
            "a title is not a visit"
        );

        // A new page: made again. Then the same page seen again (no new page, a count moves).
        state.apply(&visited(2, "https://b.example/", 20));
        assert!(model.sync(&state).tiles_changed);
        state.apply(&visited(2, "https://b.example/", 30));
        assert!(model.sync(&state).tiles_changed);
        assert_eq!(labels(model.tiles()), ["b.example", "a.example"]);
        // A removal and a clear.
        state.apply(&emblem_domain::Event::HistoryRemoved {
            key: History::key(&url("https://b.example/")),
        });
        assert!(model.sync(&state).tiles_changed);
        assert_eq!(labels(model.tiles()), ["a.example"]);
        state.apply(&emblem_domain::Event::HistoryCleared {
            since: Millis(0),
            at: Millis(40),
        });
        assert!(model.sync(&state).tiles_changed);
        assert!(model.tiles().is_empty());
        // A page that appears makes them once, from what the history is then.
        state.apply(&visited(2, "https://c.example/", 50));
        let mut fresh = PageModel::default();
        assert!(fresh.sync(&state).tiles_changed);
        assert_eq!(labels(fresh.tiles()), ["c.example"]);
    }

    /// The stamp moves with a visit and with a removal, and with nothing else.
    #[test]
    fn the_visits_stamp_moves_with_visits_and_not_with_titles() {
        let mut h = history(&[
            ("https://a.example/", 2, 100),
            ("https://b.example/", 1, 50),
        ]);
        let before = visits_stamp(&h);
        h.retitle(&url("https://a.example/"), "A new title");
        assert_eq!(visits_stamp(&h), before);
        h.record(&url("https://a.example/"), "", Millis(200));
        assert_ne!(visits_stamp(&h), before);
        let again = visits_stamp(&h);
        h.record(&url("https://c.example/"), "C", Millis(5));
        assert_ne!(visits_stamp(&h), again);
        let with_c = visits_stamp(&h);
        h.remove(&History::key(&url("https://c.example/")));
        assert_ne!(visits_stamp(&h), with_c);
    }

    /// P6 review theme M4 (R4): a private blank tab reads no history and asks for no suggestions;
    /// the model keeps the tab's privacy from the state, and `typed` obeys it. A blank tab that is
    /// not private does ask, once for a text. (Mutations: `self.private = private` deleted from
    /// `sync`; the `wants_suggestions` guard dropped from `typed`.)
    #[test]
    fn a_private_blank_tab_reads_no_history_and_asks_no_suggestions() {
        let mut state = state_with(vec![blank(1, true), loaded(2, "https://a.example/")]);
        state.apply(&visited(2, "https://a.example/", 10));
        assert_eq!(state.history.len(), 1);
        let mut model = PageModel::default();
        let synced = model.sync(&state);
        assert_eq!((model.tab, model.private), (Some(TabId(1)), true));
        assert!(model.tiles().is_empty());
        assert!(!synced.tiles_changed, "the history was not read");

        let mut asked = Vec::new();
        let line = || Line::Search {
            query: "rust".to_owned(),
        };
        assert!(model.typed("rust", |text| {
            asked.push(text.to_owned());
            vec![line()]
        }));
        assert!(
            asked.is_empty(),
            "a private tab asked for suggestions: {asked:?}"
        );
        assert!(model.lines.is_empty());

        // The same state with a blank tab that is not private asks, and only once for a text.
        let mut open = PageModel::default();
        open.sync(&state_with(vec![blank(3, false)]));
        assert!(!open.private);
        assert!(open.typed("rust", |text| {
            asked.push(text.to_owned());
            vec![line()]
        }));
        assert_eq!(asked, ["rust"]);
        assert_eq!(open.lines.len(), 1);
        assert!(!open.typed("rust", |_| panic!("asked twice for one text")));
        // Nothing typed, or only blanks: no question, and the lines go.
        assert!(open.typed("  ", |_| panic!("asked for blanks")));
        assert!(open.lines.is_empty());
    }

    /// What was typed belongs to the blank tab it was typed in: another blank tab, or none, starts
    /// clean (and the next sync tells the view so it can clear the input).
    #[test]
    fn another_blank_tab_starts_with_nothing_typed() {
        let mut state = state_with(vec![blank(1, false), blank(2, false)]);
        let mut model = PageModel::default();
        model.sync(&state);
        model.typed("rust", |_| {
            vec![Line::Search {
                query: "rust".to_owned(),
            }]
        });
        model.chosen = Some(0);
        assert!(!model.lines.is_empty());
        assert!(!model.sync(&state).tab_changed, "the same tab");
        assert!(!model.lines.is_empty());
        state.strip.selected = Some(TabId(2));
        assert!(model.sync(&state).tab_changed);
        assert_eq!(model.tab, Some(TabId(2)));
        assert!(model.lines.is_empty() && model.chosen.is_none() && model.asked.is_empty());
    }

    /// P6 review theme M4: the model is for a BLANK selected tab only: on a loaded page it has no
    /// tab and reads no history. (Mutation: `selected_blank` returning any selected tab.)
    #[test]
    fn the_model_is_for_a_blank_selected_tab_only() {
        let mut state = state_with(vec![loaded(1, "https://a.example/"), blank(2, false)]);
        state.apply(&visited(1, "https://a.example/", 10));
        let mut model = PageModel::default();
        let synced = model.sync(&state);
        assert_eq!(model.tab, None, "a loaded page is not the new-tab page");
        assert!(!synced.tab_changed && !synced.tiles_changed);
        assert!(model.tiles().is_empty(), "no tiles for a loaded page");
        state.strip.selected = Some(TabId(2));
        model.sync(&state);
        assert_eq!(model.tab, Some(TabId(2)));
        assert_eq!(labels(model.tiles()), ["a.example"]);
    }

    /// The hint says the tab is private, and the view uses it.
    #[test]
    fn the_hint_says_when_the_tab_is_private() {
        assert!(hint(true).starts_with("Private tab"));
        assert!(hint(false).starts_with("Press Return"));
        let source = include_str!("newtab.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert!(production.contains("let hint = hint(self.model.private);"));
    }

    /// P6 review theme L4: a tile opens on a click (a press that began on it), not on any mouse-up:
    /// a drag out of another area that ends over a tile opens nothing. (Mutation: `on_click` back to
    /// `on_mouse_up`.)
    #[test]
    fn a_tile_opens_on_a_click_not_on_a_mouse_up() {
        let source = include_str!("newtab.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let tile = &production[production.find(".id((\"newtab-tile\", index))").unwrap()..];
        let tile = &tile[..tile.find(".child(").unwrap()];
        assert!(tile.contains(".on_click("), "{tile}");
        assert!(!tile.contains("on_mouse_up"), "{tile}");
        assert!(!production.contains(".on_mouse_up("));
    }

    // ---- the layout maths ----------------------------------------------------------------

    #[test]
    fn the_card_is_600_wide_at_most_and_shrinks_with_the_page() {
        assert_eq!(CARD_MAX_W, 600.);
        // The widest the card gets is at a page of 648 points (600 and the side margins).
        for page in [648., 800., 1_000., 1_400.] {
            assert_eq!(metrics(page, 8).card_w, CARD_MAX_W, "page {page}");
        }
        assert_eq!(metrics(600., 8).card_w, 600. - 2. * SIDE_PAD);
        // 520 points: the side margins are left, the card is not 600.
        assert_eq!(metrics(520., 8).card_w, 520. - 2. * SIDE_PAD);
        // The narrowest page the window can have (520 wide, the narrowest sidebar and the gap).
        let narrowest = 520. - 180. - 6.;
        assert_eq!(metrics(narrowest, 8).card_w, narrowest - 2. * SIDE_PAD);
    }

    #[test]
    fn eight_tiles_are_two_rows_of_four_where_there_is_room() {
        for page in [520., 800., 1_400.] {
            let m = metrics(page, 8);
            assert_eq!((m.cols, m.rows), (4, 2), "page {page}");
        }
    }

    #[test]
    fn a_narrow_page_has_fewer_columns_and_more_rows() {
        let m = metrics(334., 8);
        assert_eq!((m.cols, m.rows), (3, 3));
        // The narrowest card the plan gives (320 points) leaves 272 for the card: two columns.
        let m = metrics(320., 8);
        assert_eq!((m.cols, m.rows), (2, 4));
        // Fewer tiles, fewer rows; none, none.
        assert_eq!(metrics(1_400., 5).rows, 2);
        assert_eq!(metrics(1_400., 4).rows, 1);
        assert_eq!(metrics(1_400., 0).rows, 0);
    }

    #[test]
    fn the_grid_never_wider_than_the_card_and_nothing_is_zero_or_nan() {
        let mut page = 0.;
        while page < 1_600. {
            let m = metrics(page, 8);
            assert!(
                m.card_w >= CARD_MIN_W && m.card_w <= CARD_MAX_W,
                "page {page}"
            );
            assert!(m.cols >= 1 && m.cols <= 4, "page {page}");
            assert_eq!(m.rows, 8_usize.div_ceil(m.cols), "page {page}");
            let grid = grid_width(m.cols);
            // Where one cell fits the card at all, the whole row does.
            if m.card_w >= CELL_W {
                assert!(
                    grid <= m.card_w + 0.001,
                    "page {page}: {grid} > {}",
                    m.card_w
                );
            }
            page += 7.;
        }
        for page in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -50.] {
            let m = metrics(page, 8);
            assert!(m.card_w.is_finite() && m.card_w >= CARD_MIN_W, "{page}");
            assert!(m.cols >= 1, "{page}");
        }
    }

    // ---- what Enter and a click run ------------------------------------------------------

    struct NoWeb;
    impl WebEngine for NoWeb {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn apply(&mut self, _: &Effect) -> Result<Option<SurfaceId>, emblem_engine::WebError> {
            Ok(None)
        }
    }
    struct NoHost;
    impl Host for NoHost {
        fn persist(&mut self, _: emblem_store::Persisted<emblem_store::Record>) {}
        fn reply(
            &mut self,
            _: emblem_primitives::ReplyId,
            _: Result<Value, emblem_engine::EngineError>,
        ) {
        }
    }

    /// The tab the engine makes for a new tab (P6 F3): no address, no view, `Life::Record`.
    fn blank(id: u64, private: bool) -> Tab {
        let mut t = Tab::new(TabId(id), Millis(0));
        t.private = private;
        t
    }

    /// A tab showing a page: an address and a live view.
    fn page(id: u64, address: &str) -> Tab {
        let mut t = blank(id, false);
        t.url = Some(url(address));
        t.life = Life::Active;
        t.surface = Some(SurfaceId(id));
        t
    }

    /// An engine whose strip is `tabs`, the first selected.
    fn engine_with(tabs: Vec<Tab>) -> Engine {
        Engine::new(
            Registry::build(cmds::all()).unwrap(),
            state_with(tabs),
            Arc::new(crate::wiring::SystemClock),
        )
    }

    fn run(engine: &mut Engine, (id, params): (&'static str, Value)) -> Outcome<Value> {
        engine
            .execute(id, params, Call::ui(), &mut NoWeb, &mut NoHost)
            .unwrap()
    }

    #[test]
    fn nothing_typed_runs_nothing() {
        for text in ["", " ", "\t \n"] {
            assert_eq!(submit_command(text), None, "{text:?}");
        }
    }

    /// Enter goes to the resolver of the address field (`field.submit`: the same `interpret`, the
    /// same search engine of the settings), and loads in THIS tab, blank or private, opening none.
    #[test]
    fn enter_runs_the_address_fields_resolver_and_navigates_this_tab() {
        for private in [false, true] {
            let mut engine = engine_with(vec![blank(1, private)]);
            let command = submit_command("example.com/docs").unwrap();
            assert_eq!(command.0, "field.submit");
            run(&mut engine, command);
            let strip = &engine.snapshot().strip;
            assert_eq!(strip.tabs.len(), 1, "private {private}: no tab was opened");
            let tab = strip.selected_tab().unwrap();
            assert_eq!(tab.id, TabId(1));
            assert_eq!(tab.url, Some(url("https://example.com/docs")), "{private}");
            assert_eq!(tab.private, private);
            // It has an address now: the page no longer shows for it.
            assert!(!shows(tab));
        }
    }

    #[test]
    fn a_search_goes_to_the_settings_engine_in_this_tab() {
        let mut engine = engine_with(vec![blank(1, false)]);
        run(&mut engine, submit_command("rust lifetimes").unwrap());
        let tab = engine.snapshot().strip.selected_tab().unwrap().clone();
        let host = tab
            .url
            .as_ref()
            .and_then(|u| u.host_str().map(str::to_owned));
        assert_ne!(host.as_deref(), Some("rust"), "{:?}", tab.url);
        assert!(
            tab.url
                .as_ref()
                .unwrap()
                .as_str()
                .contains("rust+lifetimes"),
            "{:?}",
            tab.url
        );
    }

    #[test]
    fn a_tile_navigates_the_tab_it_is_on_even_when_another_is_selected_later() {
        let mut engine = engine_with(vec![blank(1, false), blank(2, false)]);
        let tile = tiles(&history(&[("https://a.example/deep", 2, 10)]), false).remove(0);
        let command = tile_command(TabId(2), &tile);
        assert_eq!(command.0, "tab.navigate");
        run(&mut engine, command);
        let strip = &engine.snapshot().strip;
        assert_eq!(strip.tabs[1].url, Some(url("https://a.example/")));
        assert_eq!(
            strip.tabs[0].url, None,
            "the selected tab was not the target"
        );
    }

    // ---- when the page is the tab's page -------------------------------------------------

    /// P6 integration seam 3: the page is for the blank tab: no address, no view
    /// (`Tab::is_blank`, F3) and no opener (F1), and for nothing else, whatever the life, the
    /// address or the opener. (Mutation: the old rule, "no address, not internal, no opener".)
    #[test]
    fn the_page_is_for_a_blank_tab_with_no_opener_and_for_nothing_else() {
        let lives = [
            Life::Record,
            Life::Active,
            Life::Background,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
            Life::Internal,
        ];
        for life in lives {
            for address in [None, Some("https://a.example/"), Some("emblem://history")] {
                for opener in [None, Some(TabId(9))] {
                    let mut tab = blank(1, false);
                    tab.life = life;
                    tab.url = address.map(url);
                    tab.opener = opener;
                    let expected = life == Life::Record && address.is_none() && opener.is_none();
                    assert_eq!(
                        shows(&tab),
                        expected,
                        "{life:?} {address:?} opener {opener:?}"
                    );
                }
            }
        }
        // The tab the engine makes of a new tab is the one.
        assert!(shows(&blank(1, false)) && shows(&blank(1, true)));
        // A tab with an address, an internal page and a tab with a view are not.
        assert!(!shows(&page(2, "https://a.example/")));
        let mut settings = blank(3, false);
        settings.life = Life::Internal;
        settings.url = Some(url("emblem://history"));
        assert!(!shows(&settings));
        settings.url = None;
        assert!(
            !shows(&settings),
            "an internal tab is never the new-tab page"
        );
        // A tab that has a view and no address (nothing makes one: the pop-up is the nearest) is
        // not blank: a view holds a document the page would hide.
        let mut viewed = blank(4, false);
        viewed.life = Life::Active;
        viewed.surface = Some(SurfaceId(4));
        assert!(!shows(&viewed));
    }

    /// The real engine's new tab (`tab.new`, no address) is a tab `shows` is true for, and its first
    /// navigation ends it: the three places that decide "blank" (the engine, `Tab::is_blank`,
    /// `shows`) agree.
    #[test]
    fn the_engines_new_tab_is_the_one_the_page_shows_for() {
        // (An id the engine's own counter will not give.)
        let mut engine = engine_with(vec![page(900, "https://a.example/")]);
        for private in [false, true] {
            run(&mut engine, ("tab.new", json!({"private": private})));
            let strip = &engine.snapshot().strip;
            let tab = strip.selected_tab().unwrap();
            assert_eq!(tab.private, private);
            assert!(tab.is_blank() && shows(tab), "private {private}: {tab:?}");
            assert_eq!(tab.surface, None, "no view yet");
            assert_eq!(placed_surface(strip), None);
            assert!(selected_blank(strip).is_some());
        }
    }

    /// P6 review theme H1 and layout L6: a pop-up that `window.open('')` opened, filled by script
    /// (`w.document.write(..)`), has no address (WebKit commits nothing for the initial empty
    /// document) and a live view that holds the document. The new-tab page must not be drawn over
    /// it, and its view must be the one the slot places. A tab the person opened has no opener and
    /// is blank. (Mutation: `&& tab.opener.is_none()` removed from `shows`: the second part, a
    /// pop-up with no view, then reads as blank.)
    #[test]
    fn a_popup_with_no_address_and_a_live_view_is_not_covered_by_the_page() {
        let mut popup = blank(5, false);
        popup.life = Life::Active;
        popup.surface = Some(SurfaceId(5));
        popup.opener = Some(TabId(1));
        assert!(popup.url.is_none() && popup.surface.is_some());
        assert!(!shows(&popup), "the page would hide the script's document");
        // The slot places its view, and it is not the page's tab.
        let strip = Strip {
            tabs: vec![blank(1, false), popup],
            selected: Some(TabId(5)),
            ..Strip::default()
        };
        assert_eq!(placed_surface(&strip), Some(SurfaceId(5)));
        assert!(selected_blank(&strip).is_none());
        // Were its view gone (a restore: `Record`, no address), it still has its opener and is no
        // blank tab of the person's.
        let mut gone = strip.clone();
        gone.tabs[1].life = Life::Record;
        gone.tabs[1].surface = None;
        assert!(
            gone.tabs[1].is_blank(),
            "the domain's rule alone says blank"
        );
        assert!(!shows(&gone.tabs[1]), "the opener keeps the page off it");
        assert!(selected_blank(&gone).is_none());
        // The same tab as the person's own (no opener, no view) is a blank tab: the page.
        let mut plain = gone.clone();
        plain.tabs[1].opener = None;
        assert_eq!(placed_surface(&plain), None);
        assert!(selected_blank(&plain).is_some());
    }

    /// P6 review theme M4: the page draws for the selected tab only when it is a blank one:
    /// `selected_blank` is the guard that keeps it off every loaded page, a pinned one and a
    /// private one with an address.
    /// (Mutation: `selected_blank` returning the selected tab whatever it is.)
    #[test]
    fn selected_blank_is_none_for_a_loaded_page_and_for_no_tab() {
        let mut loaded = blank(1, false);
        loaded.url = Some(url("https://a.example/"));
        let mut strip = Strip {
            tabs: vec![loaded, blank(2, false)],
            selected: Some(TabId(1)),
            ..Strip::default()
        };
        assert!(selected_blank(&strip).is_none(), "a loaded page");
        strip.selected = Some(TabId(2));
        assert_eq!(selected_blank(&strip).map(|t| t.id), Some(TabId(2)));
        strip.selected = None;
        assert!(selected_blank(&strip).is_none(), "no tab");
    }

    #[test]
    fn the_slot_places_no_web_view_over_the_page() {
        let mut strip = Strip {
            tabs: vec![blank(1, false), page(2, "https://a.example/")],
            selected: Some(TabId(1)),
            ..Strip::default()
        };
        // A blank tab's empty web view stays hidden: the page is drawn there.
        assert_eq!(placed_surface(&strip), None);
        strip.selected = Some(TabId(2));
        assert_eq!(placed_surface(&strip), Some(SurfaceId(2)));
        strip.selected = None;
        assert_eq!(placed_surface(&strip), None);
    }

    // ---- the profile chip ----------------------------------------------------------------

    #[test]
    fn the_chip_is_there_with_the_spaces_flag_on_and_the_sidebar_on_the_left() {
        let mut settings = Settings::default();
        assert!(!chip_visible(&settings), "the flag is off by default");
        settings.flags.spaces = true;
        settings.tabs_position = TabsPosition::Left;
        assert!(chip_visible(&settings));
        // With the tabs across the top there is no foot and no profile menu to open.
        settings.tabs_position = TabsPosition::Top;
        assert!(!chip_visible(&settings));
        settings.tabs_position = TabsPosition::Left;
        settings.flags.spaces = false;
        assert!(!chip_visible(&settings));
    }

    /// P6 (integration): the chip opens the bottom bar's profile menu at the chip, not a stub.
    #[test]
    fn the_chip_opens_the_bars_profile_menu() {
        let source = include_str!("newtab.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert!(
            production.contains("foot::open_profile_menu(window, cx, this.chip.get());"),
            "the chip's press must call `foot::open_profile_menu` with the chip's bounds"
        );
        assert!(
            !production.contains("fn open_profile_menu"),
            "a local stub of the profile menu is back"
        );
    }

    #[test]
    fn the_chip_names_the_current_profile() {
        let mut state = BrowserState::default();
        assert_eq!(chip_label(&state), None, "flag off: no chip");
        state.settings.flags.spaces = true;
        state.settings.tabs_position = TabsPosition::Left;
        assert_eq!(
            chip_label(&state).as_deref(),
            Some(state.profiles.current_profile().name.as_str())
        );
        assert!(!chip_label(&state).unwrap().is_empty());
    }

    // ---- the keys and the keyboard -------------------------------------------------------

    #[test]
    fn up_and_down_step_through_the_suggestions_and_wrap() {
        assert_eq!(step(None, 3, 1), Some(0));
        assert_eq!(step(None, 3, -1), Some(2));
        assert_eq!(step(Some(0), 3, 1), Some(1));
        assert_eq!(step(Some(2), 3, 1), Some(0));
        assert_eq!(step(Some(0), 3, -1), Some(2));
        assert_eq!(step(Some(5), 3, 1), Some(0), "a stale index is wrapped");
        assert_eq!(step(None, 0, 1), None);
        assert_eq!(step(Some(1), 0, -1), None);
    }

    /// The page takes the keyboard when it appears, when another blank tab is selected, and when
    /// the keyboard lands on the slot (focus moved "to the page"): never while it is already in
    /// the input, never with no blank tab.
    #[test]
    fn the_input_takes_the_keyboard_when_the_page_appears_and_when_the_slot_has_it() {
        let (a, b) = (Some(TabId(1)), Some(TabId(2)));
        assert!(
            wants_keyboard(None, a, false, false, true),
            "the page appears"
        );
        assert!(
            wants_keyboard(a, b, false, false, true),
            "another blank tab"
        );
        assert!(
            wants_keyboard(a, a, true, false, true),
            "focus went to the slot"
        );
        assert!(
            !wants_keyboard(a, a, false, true, true),
            "already in the input"
        );
        assert!(
            !wants_keyboard(a, a, false, false, true),
            "elsewhere, on purpose"
        );
        assert!(!wants_keyboard(a, None, true, false, true), "no blank tab");
        assert!(!wants_keyboard(None, None, false, false, true));
    }

    /// P6 review theme L3: with the tabs across the top the strip's field is always on screen and
    /// wins. Cmd-T focuses it and the page then appears: an input that took the keyboard would leave
    /// the field editing with no focus. In that mode the page never takes it, in none of the three
    /// cases (it appears, another blank tab, the slot has focus); a click does
    /// (`the_card_takes_the_keyboard_by_a_press`).
    /// (Mutation: `tabs_left &&` removed from `wants_keyboard`.)
    #[test]
    fn with_the_tabs_across_the_top_the_strip_field_keeps_the_keyboard() {
        let (a, b) = (Some(TabId(1)), Some(TabId(2)));
        assert!(
            !wants_keyboard(None, a, false, false, false),
            "the page appears"
        );
        assert!(
            !wants_keyboard(a, b, false, false, false),
            "another blank tab"
        );
        assert!(
            !wants_keyboard(a, a, true, false, false),
            "focus is on the slot"
        );
        // And the same inputs with the tabs on the left do take it.
        assert!(wants_keyboard(None, a, false, false, true));
        assert!(wants_keyboard(a, b, false, false, true));
        assert!(wants_keyboard(a, a, true, false, true));
        // The window reads the position from the settings, and the page draws no second hand-off.
        let source = include_str!("newtab.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let squeezed: String = production.split_whitespace().collect();
        assert!(
            squeezed.contains("state().settings.tabs_position==TabsPosition::Left;")
                && squeezed.contains("input_focused,tabs_left,"),
            "the render must hand `wants_keyboard` the tab position"
        );
    }

    /// A press on the search card gives the input the keyboard, so the page's input works by a click
    /// in the Top mode too (where it does not take it by itself).
    #[test]
    fn the_card_takes_the_keyboard_by_a_press() {
        let source = include_str!("newtab.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let card = &production[production.find("let card = div()").unwrap()..];
        let card = &card[..card.find("// Under the card").unwrap()];
        assert!(card.contains(".on_mouse_down("), "{card}");
        assert!(card.contains("this.take_keyboard(window, cx)"), "{card}");
    }

    // ---- the colours and the listeners ---------------------------------------------------

    /// P6 tuning: the search card is the neutral grey of the theme on every tint (not the ink veil,
    /// which takes the warmth of a maroon or the cold of a teal), 14 points at the corners; the
    /// tiles and the chip keep their veil. Source: the page is a view that is not drawn in a test.
    #[test]
    fn the_search_card_is_a_neutral_grey_with_14_point_corners_and_the_tiles_keep_the_veil() {
        assert_eq!(CARD_RADIUS, 14.);
        let source = include_str!("newtab.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let card = &production[production.find("let card = div()").unwrap()..];
        let card = &card[..card.find("// Under the card").unwrap()];
        assert!(card.contains(".rounded(px(CARD_RADIUS))"), "{card}");
        assert!(card.contains(".bg(neutral_card(theme.dark))"), "{card}");
        assert!(!card.contains(".bg(fill)"), "{card}");
        // The tiles and the chip are veils still.
        let below = &production[production.find("// Under the card").unwrap()..];
        assert!(below.matches(".bg(fill)").count() >= 2, "tile and chip");
        // The same grey on every accent: it is not read from the frame.
        assert!(!card.contains("frame.card"), "{card}");
    }

    #[test]
    fn the_veil_is_lighter_than_the_card_in_the_dark_and_darker_in_the_light() {
        assert_eq!(veil(true), hsla(0., 0., 1., 0.06), "white at 6 %");
        for dark in [false, true] {
            let card = frame_colours(0, dark).card;
            let over = card.blend(veil(dark));
            if dark {
                assert!(over.l > card.l, "dark: {} vs {}", over.l, card.l);
            } else {
                assert!(over.l < card.l, "light: {} vs {}", over.l, card.l);
            }
            // A veil, not a new colour: the card still reads as the page's.
            assert!((over.l - card.l).abs() < 0.08);
        }
    }

    #[test]
    fn suggestions_are_for_typed_text_and_never_in_a_private_tab() {
        assert!(wants_suggestions("rust", false));
        assert!(!wants_suggestions("rust", true));
        assert!(!wants_suggestions("  ", false));
        assert!(!wants_suggestions("", false));
    }

    /// R5: GPUI's macOS layer cannot catch a panic. Every listener this file makes with the
    /// context is directly followed by `guarded(` (the scan's own pattern is spelled in two
    /// pieces, so that it does not find itself).
    #[test]
    fn every_listener_of_the_page_is_guarded() {
        let source = include_str!("newtab.rs");
        let pattern = concat!("cx.", "listener(");
        let mut listeners = 0;
        for (at, _) in source.match_indices(pattern) {
            listeners += 1;
            let after = source[at + pattern.len()..].trim_start();
            let line = source[..at].matches('\n').count() + 1;
            assert!(
                after.starts_with("guarded("),
                "newtab.rs:{line}: a listener that is not wrapped in `guarded(`"
            );
        }
        // The tile, the suggestion row, the chip and the key handler.
        assert!(listeners >= 4, "only {listeners} listeners found");
    }
}
