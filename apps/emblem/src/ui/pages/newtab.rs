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
//! Emblem's mark (the Peel mark, `ui::mark`: drawn from two paths and two gradients, cobalt on a
//! light page and paper on a dark one; no picture), a search card at most 600 points wide with one large input (17 point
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

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use crate::platform::sys::trampoline;
use emblem_blueprint::{
    NEWTAB_MAX_PINS, NEWTAB_SCRIM_MAX, NewTabCanvas, NewTabSettings, NewTabShortcut, Settings,
    TabsPosition, TileSource, WallpaperPreset, clamp_newtab_scrim, normalize_site_key,
    sanitize_shortcut, site_key_from_url,
};
use emblem_domain::spaces::SPACE_ACCENT_NAMES;
use emblem_domain::{BrowserState, History, IconKey, Strip, Tab};
use emblem_primitives::{Clock as _, Millis, SiteUrl, SpaceId, SurfaceId, TabId};
use gpui::{
    AnyElement, App, AsyncApp, Bounds, ClickEvent, Context, CursorStyle, Empty, Entity,
    FocusHandle, FontWeight, Hsla, Image, ImageFormat, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ObjectFit, PathPromptOptions, Pixels, Render, RenderOnce, SharedString,
    Subscription, WeakEntity, Window, canvas, div, hsla, img, prelude::*, px, relative, rgba,
};
use serde_json::{Value, json};

use super::newtab_canvas::{
    backdrop, effective_dark_surface, import_wallpaper, load_wallpaper, preset_thumb,
    remove_wallpapers, style_thumb,
};
use crate::app::{Browser, BrowserEvent, with_browser};
use crate::ui::foot;
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::layout;
use crate::ui::mark;
use crate::ui::notice::Notice;
use crate::ui::page_slot::SharedHost;
use crate::ui::split_view;
use crate::ui::suggestions::{self, Line};
use crate::ui::tab_row::{Stand, is_machine_host};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::{
    Finish, Theme, accent_swatch, current_accent, finish_of, frame_colours, neutral_card,
};
use crate::wiring::SystemClock;

/// The most auto-history site tiles the page shows in classic 4-column mode.
pub const MAX_TILES: usize = 8;
/// The most auto+pinned site tiles filled automatically in compact 5-column mode (two rows of five).
pub const COMPACT_MAX_TILES: usize = 10;
/// Width of the right-hand Atelier customization drawer in points.
pub const DRAWER_W: f32 = 312.;
/// Tile column width in compact 5-column mode.
pub const COMPACT_CELL_W: f32 = 80.;
/// Maximum tile columns in compact 5-column mode.
pub const COMPACT_COLS_MAX: usize = 5;
/// Contrast scrim quick-pick steps shown in the Atelier drawer (percent).
const SCRIM_STEPS: [u8; 6] = [0, 15, 30, 45, 60, 75];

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
    /// Where a click goes: the origin of the site's most visited address (or a pinned shortcut's URL).
    pub url: SiteUrl,
    /// What is written under the tile: the host (and the port, if not the scheme's own), without a
    /// leading `www.`, or the pinned shortcut's custom name.
    pub label: String,
    /// Normalised host[:port] key (`youtube.com`, `accounts.google.com`) used to deduplicate
    /// pinned shortcuts against auto-history tiles and to dismiss unwanted hosts.
    pub site_key: String,
    /// True when this tile comes from the person's pinned shortcuts rather than auto-history.
    pub pinned: bool,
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

/// The fallback glyph for a site without a cached favicon: globe for IPs/localhost, else first
/// alphanumeric character of `label`.
fn face_for(url: &SiteUrl, label: &str) -> Stand {
    if url.host_str().is_some_and(is_machine_host) {
        Stand::Globe
    } else {
        Stand::Letter(
            label
                .chars()
                .find(|c| c.is_alphanumeric())
                .map_or_else(|| "\u{2022}".to_owned(), |c| c.to_uppercase().collect()),
        )
    }
}

/// Ranked web-site tiles from `history` without truncation; none for a private tab (`private`).
fn ranked_history_tiles(history: &History, private: bool) -> Vec<Tile> {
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
            let face = face_for(&url, &label);
            let site_key = normalize_site_key(&label).unwrap_or_else(|| label.to_ascii_lowercase());
            Some(Tile {
                url,
                label,
                site_key,
                pinned: false,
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
    tiles
}

/// The tiles of the most visited sites in `history`, at most `MAX_TILES`; none for a private tab
/// (`private`), whose history is not read.
pub fn tiles(history: &History, private: bool) -> Vec<Tile> {
    let mut list = ranked_history_tiles(history, private);
    list.truncate(MAX_TILES);
    list
}

/// Merges the person's pinned shortcuts and auto-history top sites according to `cfg`.
///
/// - **R4:** A private tab returns no tiles and never reads `history`.
/// - `TileSource::Off` returns no tiles and never reads `history`.
/// - `TileSource::Pinned` returns only pinned shortcuts and never reads `history`.
/// - `TileSource::All` places pinned shortcuts first, then fills remaining slots up to `MAX_TILES`
///   (8) or `COMPACT_MAX_TILES` (10 in compact mode) with top visited sites whose `site_key` is
///   neither dismissed (`hidden_hosts`) nor already represented by a pinned shortcut.
pub fn merged_tiles(history: &History, private: bool, cfg: &NewTabSettings) -> Vec<Tile> {
    if private || cfg.tile_source == TileSource::Off {
        return Vec::new();
    }
    if cfg.tile_source == TileSource::All
        && !cfg.compact_tiles
        && cfg.pinned_shortcuts.is_empty()
        && cfg.hidden_hosts.is_empty()
    {
        return tiles(history, false);
    }
    let mut out = Vec::new();
    let mut pinned_sites = BTreeSet::new();
    for shortcut in &cfg.pinned_shortcuts {
        let Ok(url) = SiteUrl::parse(&shortcut.url) else {
            continue;
        };
        let site_key = site_key_from_url(&shortcut.url)
            .or_else(|| site_label(&url).and_then(|l| normalize_site_key(&l)))
            .unwrap_or_else(|| shortcut.label.to_ascii_lowercase());
        pinned_sites.insert(site_key.clone());
        let face = face_for(&url, &shortcut.label);
        out.push(Tile {
            url,
            label: shortcut.label.clone(),
            site_key,
            pinned: true,
            face,
            visits: 0,
            last: Millis(0),
        });
    }
    if cfg.tile_source == TileSource::Pinned {
        return out;
    }
    let target = if cfg.compact_tiles {
        COMPACT_MAX_TILES
    } else {
        MAX_TILES
    };
    if out.len() >= target {
        return out;
    }
    for tile in ranked_history_tiles(history, false) {
        if out.len() >= target {
            break;
        }
        if cfg.hidden_hosts.contains(&tile.site_key) || pinned_sites.contains(&tile.site_key) {
            continue;
        }
        out.push(tile);
    }
    out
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

/// The subset of `NewTabSettings` that affects which tiles are shown.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TilesConfigKey {
    tile_source: TileSource,
    compact_tiles: bool,
    pinned_shortcuts: Vec<NewTabShortcut>,
    hidden_hosts: BTreeSet<String>,
}

impl TilesConfigKey {
    fn of(cfg: &NewTabSettings) -> Self {
        TilesConfigKey {
            tile_source: cfg.tile_source,
            compact_tiles: cfg.compact_tiles,
            pinned_shortcuts: cfg.pinned_shortcuts.clone(),
            hidden_hosts: cfg.hidden_hosts.clone(),
        }
    }
}

/// The tiles and what they were made from: the tiles are made again only when the visits changed
/// (not for a title), when the tab's privacy changed, when tile settings changed, and when the
/// page appears (a new cache).
#[derive(Debug, Default)]
pub struct TileCache {
    /// The privacy and the history revision the last `refresh` saw.
    seen: Option<(bool, u64)>,
    /// The visits the tiles were made from; `None` when history was not read.
    stamp: Option<VisitsStamp>,
    /// The tile settings the tiles were built from.
    cfg_key: Option<TilesConfigKey>,
    tiles: Vec<Tile>,
}

impl TileCache {
    /// The tiles now.
    pub fn tiles(&self) -> &[Tile] {
        &self.tiles
    }

    /// Brings the tiles up to date with `history` at revision `rev` for a tab that is `private` or
    /// not, applying `cfg`'s pinned shortcuts, dismissed hosts, source mode, and density.
    /// **R4:** a private tab's history is not read at all: the tiles go before anything is looked at.
    pub fn refresh_with(
        &mut self,
        history: &History,
        private: bool,
        rev: u64,
        cfg: &NewTabSettings,
    ) -> bool {
        let key = TilesConfigKey::of(cfg);
        let cfg_changed = self.cfg_key.as_ref() != Some(&key);
        if !cfg_changed && self.seen == Some((private, rev)) {
            return false;
        }
        self.seen = Some((private, rev));
        self.cfg_key = Some(key);
        if private || cfg.tile_source == TileSource::Off {
            self.stamp = None;
            return !std::mem::take(&mut self.tiles).is_empty();
        }
        if cfg.tile_source == TileSource::Pinned {
            self.stamp = None;
            let next = merged_tiles(history, false, cfg);
            let changed = next != self.tiles;
            self.tiles = next;
            return changed;
        }
        let stamp = visits_stamp(history);
        if !cfg_changed && self.stamp == Some(stamp) {
            return false;
        }
        self.stamp = Some(stamp);
        self.tiles = merged_tiles(history, false, cfg);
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
    /// The shortcuts are another space's (or Spaces was turned on or off): what was removed from
    /// the old one's is no longer offered back, so Undo never lands in another space.
    pub space_changed: bool,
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
    /// The space whose shortcuts are shown; `None` with Spaces off.
    space: Option<SpaceId>,
    tiles: TileCache,
    /// `field.suggest`'s lines for `asked`, and the one chosen.
    pub lines: Vec<Line>,
    pub chosen: Option<usize>,
    pub asked: String,
    /// Whether a site's name could be filled in when `asked` was asked for (`typed`).
    filling: bool,
}

impl PageModel {
    /// The tiles to draw.
    pub fn tiles(&self) -> &[Tile] {
        self.tiles.tiles()
    }

    /// Reads the state: which blank tab is shown (`selected_blank`: none when the selected tab is not
    /// one), whether it is private, and the tiles for it. The history is read only for a tab that is
    /// not private, and only when the visits or tile settings changed.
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
            self.filling = false;
            synced.tab_changed = true;
        }
        self.private = private;
        let space = state.settings.flags.spaces.then(|| state.spaces.current());
        synced.space_changed = space != self.space;
        self.space = space;
        if tab.is_some() {
            synced.tiles_changed =
                self.tiles
                    .refresh_with(&state.history, private, rev, &state.new_tab());
        }
        synced
    }

    /// The text is now `text`: ask for suggestions (`ask`), unless it is the text already asked
    /// for, empty or the tab is private (R4: the page reads no history there; the suggestions are
    /// made of it). `filling` says that text was just typed, so the rest of a site's name may be
    /// filled in: the site's line is then the chosen one (`filled_in`), and Enter goes there; the
    /// same text left by a deletion chooses nothing, and Enter searches. True when something
    /// changed.
    pub fn typed(
        &mut self,
        text: &str,
        filling: bool,
        ask: impl FnOnce(&str) -> Vec<Line>,
    ) -> bool {
        if text == self.asked && filling == self.filling {
            return false;
        }
        self.asked = text.to_owned();
        self.filling = filling;
        self.chosen = None;
        self.lines = if wants_suggestions(text, self.private) {
            ask(text)
        } else {
            Vec::new()
        };
        if self.filled_in().is_some() {
            self.chosen = Some(0);
        }
        true
    }

    /// What the input fills in after `asked`: the rest of the name of the site on the first line
    /// (`suggestions::completion`), when text was just typed.
    pub fn filled_in(&self) -> Option<String> {
        self.filling
            .then(|| suggestions::completion(&self.lines, &self.asked))
            .flatten()
    }
}

/// What the hint row under the input says on macOS (`pc == false`) or Windows (`pc == true`, `D-20`).
pub fn hint_for(private: bool, pc: bool) -> &'static str {
    if private {
        "Private tab. Nothing you do here is saved."
    } else {
        crate::ui::os_copy::for_pc(pc).newtab_hint
    }
}

/// What the hint row under the input says.
pub fn hint(private: bool) -> &'static str {
    hint_for(private, crate::ui::os_copy::IS_WINDOWS)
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

/// The width of `cols` columns of tiles in classic 4-column mode.
pub fn grid_width(cols: usize) -> f32 {
    grid_width_with(cols, CELL_W)
}

fn grid_width_with(cols: usize, cell_w: f32) -> f32 {
    count(cols) * cell_w + count(cols.saturating_sub(1)) * CELL_GAP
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
    metrics_for(page_w, tiles, false, false)
}

/// Layout metrics accounting for compact 5-column tile density and the open Atelier drawer.
pub fn metrics_for(page_w: f32, tiles: usize, compact: bool, drawer_open: bool) -> Metrics {
    let page = if page_w.is_finite() { page_w } else { 0. };
    let available = if drawer_open {
        (page - DRAWER_W).max(0.)
    } else {
        page
    };
    let card_w = (available - 2. * SIDE_PAD).clamp(CARD_MIN_W, CARD_MAX_W);
    let max_cols = if compact { COMPACT_COLS_MAX } else { COLS_MAX };
    let mut cols = 1;
    while cols < max_cols {
        let next_w = if compact {
            grid_width_with(cols + 1, COMPACT_CELL_W)
        } else {
            grid_width(cols + 1)
        };
        if next_w > card_w {
            break;
        }
        cols += 1;
    }
    Metrics {
        card_w,
        cols,
        rows: tiles.div_ceil(cols),
    }
}

/// The page area's width now: the card of the window's plan (the same inputs as the window's own
/// frame, but for a sidebar being dragged), or in a split (#28) the focused pane's, where the page
/// is drawn (`focused_width`).
fn page_width(window: &Window, state: &BrowserState) -> f32 {
    let viewport = window.viewport_size();
    let shown = split_view::shown(&state.strip, state.settings.flags.split_view);
    let plan = layout::plan(layout::Input {
        window: (f32::from(viewport.width), f32::from(viewport.height)),
        left: state.settings.tabs_position == TabsPosition::Left,
        folded: state.sidebar_folded,
        full_screen: crate::platform::sys::is_full_screen(window),
        sidebar_w: count(usize::try_from(state.settings.sidebar_width).unwrap_or(usize::MAX)),
        split: shown.map(|s| (s.pair.permille, s.pair.axis)),
    });
    focused_width(&plan, shown.map(|s| s.focused))
}

/// The width the page is drawn in: the card's, or with a pair on screen the focused pane's (the
/// page is only ever drawn in the focused pane: one `NewTabSlot` per window, and it draws for the
/// selected tab, which is the focused page; an unfocused blank pane is the page slot's).
pub fn focused_width(plan: &layout::Plan, focused: Option<split_view::Side>) -> f32 {
    match (focused, plan.pages.second) {
        (Some(split_view::Side::Left), Some(_)) => plan.pages.first.w,
        (Some(split_view::Side::Right), Some(right)) => right.w,
        _ => plan.card.w,
    }
}

// ---- Atelier Drawer pure mutations ------------------------------------------------------------

/// Whether the tile grid appends the `+ Add shortcut` tile (#42 follow-up: shown only while the
/// Customize drawer is open so the default 8-tile New Tab layout stays classic 2×4 at rest).
pub fn shows_add_tile(private: bool, tile_source: TileSource, drawer_open: bool) -> bool {
    !private && tile_source != TileSource::Off && drawer_open
}

/// What removing a tile changed, so the Undo pill can reverse it cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoRemoved {
    /// Human-readable label shown in the Undo toast.
    pub label: String,
    /// Original index and shortcut if the removed tile was pinned.
    pub shortcut: Option<(usize, NewTabShortcut)>,
    /// Site key added to `hidden_hosts` (only if it was not already hidden).
    pub added_hidden: Option<String>,
}

/// Engine command that persists `NewTabSettings`.
pub fn set_new_tab_command(cfg: NewTabSettings) -> (&'static str, Value) {
    ("window.setNewTab", json!({ "settings": cfg }))
}

/// What stands in place of the Space's colours while Spaces is off (the drawer, Settings).
pub const SPACES_OFF_HINT: &str = "Turn on Spaces in Settings to tint spaces.";

/// Engine command that sets the current space's accent colour (0..=7).
pub fn set_space_accent_command(accent: u8) -> (&'static str, Value) {
    ("space.setAccent", json!({ "accent": accent }))
}

/// Whose shortcuts the drawer shows, said in it while Spaces is on: the shared ones, or the current
/// space's own (`BrowserState::new_tab`). `None` with Spaces off, when there is one set.
pub fn shortcuts_line(state: &BrowserState) -> Option<String> {
    if !state.settings.flags.spaces {
        return None;
    }
    let space = state.spaces.current_space();
    Some(if space.new_tab.is_some() {
        format!("These shortcuts are only in {}.", space.name)
    } else {
        format!(
            "Shared shortcuts. Change one and {} gets its own.",
            space.name
        )
    })
}

/// Pins `tile` into `cfg.pinned_shortcuts` (preserving order and removing its host from
/// `hidden_hosts`).
pub fn pin_tile(cfg: &NewTabSettings, tile: &Tile) -> NewTabSettings {
    let mut next = cfg.clone();
    let Some(shortcut) = sanitize_shortcut(&tile.label, tile.url.as_str()) else {
        return next;
    };
    if !next.pinned_shortcuts.iter().any(|s| s.url == shortcut.url)
        && next.pinned_shortcuts.len() < NEWTAB_MAX_PINS
    {
        next.pinned_shortcuts.push(shortcut);
    }
    next.hidden_hosts.remove(&tile.site_key);
    next.sanitized()
}

/// Unpins a pinned tile (removes its shortcut without hiding the site from auto-history).
pub fn unpin_tile(cfg: &NewTabSettings, tile: &Tile) -> NewTabSettings {
    let mut next = cfg.clone();
    let url = tile.url.as_str();
    next.pinned_shortcuts.retain(|s| s.url != url);
    next.sanitized()
}

/// Removes `tile` from the new-tab grid and returns the undo record.
///
/// - For an auto-history tile: adds `tile.site_key` to `hidden_hosts`.
/// - For a pinned tile: removes it from `pinned_shortcuts` and, when no other pinned shortcut
///   uses the same host, also adds `tile.site_key` to `hidden_hosts` so it does not immediately
///   reappear as an auto-history tile.
pub fn remove_tile(cfg: &NewTabSettings, tile: &Tile) -> (NewTabSettings, UndoRemoved) {
    let mut next = cfg.clone();
    let mut removed_shortcut = None;
    if tile.pinned
        && let Some(pos) = next
            .pinned_shortcuts
            .iter()
            .position(|s| s.url == tile.url.as_str())
    {
        let shortcut = next.pinned_shortcuts.remove(pos);
        removed_shortcut = Some((pos, shortcut));
    }
    let another_pin_shares_host = next
        .pinned_shortcuts
        .iter()
        .any(|s| site_key_from_url(&s.url).as_deref() == Some(tile.site_key.as_str()));
    let mut added_hidden = None;
    if !another_pin_shares_host
        && let Some(key) = normalize_site_key(&tile.site_key)
        && next.hidden_hosts.insert(key.clone())
    {
        added_hidden = Some(key);
    }
    let undo = UndoRemoved {
        label: tile.label.clone(),
        shortcut: removed_shortcut,
        added_hidden,
    };
    (next.sanitized(), undo)
}

/// Reverses a previous `remove_tile`.
pub fn undo_remove(cfg: &NewTabSettings, undo: &UndoRemoved) -> NewTabSettings {
    let mut next = cfg.clone();
    if let Some(key) = &undo.added_hidden {
        next.hidden_hosts.remove(key);
    }
    if let Some((pos, shortcut)) = &undo.shortcut
        && !next.pinned_shortcuts.iter().any(|s| s.url == shortcut.url)
    {
        let at = (*pos).min(next.pinned_shortcuts.len());
        next.pinned_shortcuts.insert(at, shortcut.clone());
    }
    next.sanitized()
}

/// Validates and appends a custom shortcut from the inline Atelier form.
pub fn add_shortcut(
    cfg: &NewTabSettings,
    label: &str,
    raw_url: &str,
) -> Result<NewTabSettings, &'static str> {
    if cfg.pinned_shortcuts.len() >= NEWTAB_MAX_PINS {
        return Err("You can pin at most 24 shortcuts.");
    }
    let shortcut = sanitize_shortcut(label, raw_url)
        .ok_or("Enter a valid web address (e.g. github.com or https://docs.rs).")?;
    if cfg.pinned_shortcuts.iter().any(|s| s.url == shortcut.url) {
        return Err("That site is already pinned.");
    }
    let mut next = cfg.clone();
    if let Some(key) = site_key_from_url(&shortcut.url) {
        next.hidden_hosts.remove(&key);
    }
    next.pinned_shortcuts.push(shortcut);
    if next.tile_source == TileSource::Off {
        next.tile_source = TileSource::Pinned;
    }
    Ok(next.sanitized())
}

/// Clears all dismissed auto-history hosts so they may appear again.
pub fn restore_hidden_hosts(cfg: &NewTabSettings) -> NewTabSettings {
    let mut next = cfg.clone();
    next.hidden_hosts.clear();
    next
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

/// Per-tab draft text typed in a blank tab's New Tab input (#28): survives focus moving to the
/// other pane (whether the other pane is a web page — which drops `NewTabPage` — or another blank
/// tab). Pure and memory-only (never written to disk, R4-safe for private tabs); pruned to blank
/// tabs still in the state so closed or navigated tabs never leak.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Drafts {
    by_tab: HashMap<TabId, String>,
}

impl Drafts {
    /// Records `text` as `tab`'s draft (empty text removes the entry).
    pub fn set(&mut self, tab: TabId, text: &str) {
        if text.is_empty() {
            self.by_tab.remove(&tab);
        } else {
            self.by_tab.insert(tab, text.to_owned());
        }
    }

    /// The draft saved for `tab`, if any.
    pub fn get(&self, tab: TabId) -> Option<&str> {
        self.by_tab.get(&tab).map(String::as_str)
    }

    /// Drops `tab`'s draft (on submit).
    pub fn clear(&mut self, tab: TabId) {
        self.by_tab.remove(&tab);
    }

    /// Keeps only drafts for tabs that are still blank in `state` (current or parked spaces).
    pub fn prune(&mut self, state: &BrowserState) {
        self.by_tab
            .retain(|id, _| state.find_tab(*id).is_some_and(shows));
    }
}

/// Shared handle to one window's per-tab New Tab drafts, kept on `WindowView` across frames.
pub type DraftHold = Rc<RefCell<Drafts>>;

/// What the page slot adds for the selected tab: the page when it is blank, else nothing. It is a
/// component so the page's entity (`NewTabPage`) is made, in the window, only when a blank tab is
/// selected, and lives as long as the page is drawn in consecutive frames (`use_keyed_state`).
#[derive(IntoElement)]
pub struct NewTabSlot {
    browser: Entity<Browser>,
    host: SharedHost,
    slot: FocusHandle,
    drafts: DraftHold,
}

impl NewTabSlot {
    pub fn new(
        browser: &Entity<Browser>,
        host: &SharedHost,
        slot: &FocusHandle,
        drafts: &DraftHold,
    ) -> NewTabSlot {
        NewTabSlot {
            browser: browser.clone(),
            host: host.clone(),
            slot: slot.clone(),
            drafts: drafts.clone(),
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
            drafts,
        } = self;
        window
            .use_keyed_state("newtab-page", cx, move |window, cx| {
                NewTabPage::new(browser, host, slot, drafts, window, cx)
            })
            .into_any_element()
    }
}

/// Inputs passed to `NewTabPage::render_drawer`.
struct DrawerProps<'a> {
    cfg: &'a NewTabSettings,
    accent: u8,
    spaces_on: bool,
    shortcuts_line: Option<String>,
    theme: Theme,
    frame_card: Hsla,
    hairline: Hsla,
    custom_image: Option<Arc<Image>>,
}
/// Cached look snapshot so `NewTabPage::sync` triggers a repaint when canvas settings, space
/// accent, spaces flag, or favicons change even if the tab and tiles stay the same.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LookStamp {
    new_tab: NewTabSettings,
    shortcuts_line: Option<String>,
    accent: u8,
    finish: Finish,
    spaces_on: bool,
    icons_len: usize,
}

impl LookStamp {
    fn of(state: &BrowserState) -> Self {
        LookStamp {
            new_tab: state.new_tab().into_owned(),
            shortcuts_line: shortcuts_line(state),
            accent: current_accent(state),
            finish: finish_of(state),
            spaces_on: state.settings.flags.spaces,
            icons_len: state.icons.len(),
        }
    }
}

/// The page's view: the input, the suggestions, the tiles, and the right-hand Atelier Drawer.
pub struct NewTabPage {
    browser: Entity<Browser>,
    host: SharedHost,
    /// The slot's own focus handle: GPUI focus on it while this page is drawn means "to the page".
    slot: FocusHandle,
    input: Entity<TextInput>,
    /// Inline "Add Shortcut" inputs inside the Atelier Drawer.
    add_label: Entity<TextInput>,
    add_url: Entity<TextInput>,
    /// Whether the right-hand Atelier Drawer is currently open (per-view UI state, never on private tabs).
    drawer_open: bool,
    /// Whether the inline Add Shortcut form inside the drawer is expanded.
    adding: bool,
    /// Validation error for the inline Add Shortcut form.
    add_error: Option<&'static str>,
    /// Most recently removed tile, backing the bottom-left Undo pill.
    last_removed: Option<UndoRemoved>,
    /// Cached local wallpaper image keyed by managed filename (avoids disk I/O on redraw).
    wallpaper_cache: Option<(String, Option<Arc<Image>>)>,
    /// Last rendered look snapshot for `sync` change detection.
    last_look: Option<LookStamp>,
    /// The page's decisions and state: the tab, its privacy, the tiles, what is asked.
    model: PageModel,
    /// The blank tab the input was last given the keyboard for.
    handed: Option<TabId>,
    images: HashMap<IconKey, Arc<Image>>,
    /// Where the chip was drawn last frame, for the menu it opens.
    chip: Rc<Cell<Bounds<Pixels>>>,
    /// Per-tab draft text kept on the window across focus moves (#28).
    drafts: DraftHold,
    _subscriptions: Vec<Subscription>,
}

impl NewTabPage {
    fn new(
        browser: Entity<Browser>,
        host: SharedHost,
        slot: FocusHandle,
        drafts: DraftHold,
        window: &mut Window,
        cx: &mut Context<NewTabPage>,
    ) -> NewTabPage {
        let input = cx.new(|cx| TextInput::new(String::new(), false, PLACEHOLDER, cx).large());
        let add_label = cx
            .new(|cx| TextInput::new(String::new(), false, "Name (optional)", cx).width(px(252.)));
        let add_url = cx.new(|cx| {
            TextInput::new(String::new(), false, "https://github.com", cx).width(px(252.))
        });
        let subscriptions = vec![
            // Every engine notify: the tab, the history, the settings, the icons may have changed.
            crate::ui::windows::follow(&browser, cx, |this, cx| {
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
            cx.subscribe_in(&add_label, window, |this, _, e: &InputEvent, window, cx| {
                trampoline::guard(|| match e {
                    InputEvent::Next => this.focus_input(&this.add_url.clone(), window, cx),
                    InputEvent::Submit => {
                        if this.add_url.read(cx).text().trim().is_empty() {
                            this.focus_input(&this.add_url.clone(), window, cx);
                        } else {
                            this.submit_add_shortcut(window, cx);
                        }
                    }
                    InputEvent::Cancel => this.close_add_form(window, cx),
                });
            }),
            cx.subscribe_in(&add_url, window, |this, _, e: &InputEvent, window, cx| {
                trampoline::guard(|| match e {
                    InputEvent::Submit => this.submit_add_shortcut(window, cx),
                    InputEvent::Cancel => this.close_add_form(window, cx),
                    InputEvent::Next => this.focus_input(&this.add_label.clone(), window, cx),
                });
            }),
        ];
        NewTabPage {
            browser,
            host,
            slot,
            input,
            add_label,
            add_url,
            drawer_open: false,
            adding: false,
            add_error: None,
            last_removed: None,
            wallpaper_cache: None,
            last_look: None,
            model: PageModel::default(),
            handed: None,
            images: HashMap::new(),
            chip: Rc::default(),
            drafts,
            _subscriptions: subscriptions,
        }
    }

    /// Reads the state into the model (`PageModel::sync`) and redraws what changed.
    fn sync(&mut self, cx: &mut Context<NewTabPage>) {
        let (synced, look, private, draft) = {
            let state = self.browser.read(cx).state();
            let synced = self.model.sync(state);
            let look = LookStamp::of(state);
            let draft = if synced.tab_changed {
                if let Ok(mut d) = self.drafts.try_borrow_mut() {
                    d.prune(state);
                    self.model.tab.and_then(|id| d.get(id).map(str::to_owned))
                } else {
                    None
                }
            } else {
                None
            };
            (synced, look, self.model.private, draft)
        };
        let look_changed = self.last_look.as_ref() != Some(&look);
        self.last_look = Some(look);
        if synced.tab_changed {
            self.handed = None;
            match draft {
                Some(text) => self.input.update(cx, |input, cx| input.set_text(text, cx)),
                None => self.input.update(cx, |input, cx| input.clear(cx)),
            }
            self.last_removed = None;
        }
        if synced.space_changed {
            self.last_removed = None;
        }
        if private {
            self.drawer_open = false;
            self.adding = false;
            self.add_error = None;
            self.last_removed = None;
        }
        if synced.tab_changed || synced.tiles_changed || look_changed {
            cx.notify();
        }
    }

    /// Resolves the custom local wallpaper image from `<world_dir>/wallpapers/` (cached per file name).
    fn cached_wallpaper(&mut self, cx: &App) -> Option<Arc<Image>> {
        let filename = self
            .browser
            .read(cx)
            .state()
            .settings
            .new_tab
            .wallpaper_file
            .clone();
        let Some(name) = filename else {
            self.wallpaper_cache = None;
            return None;
        };
        if let Some((cached_name, cached_img)) = &self.wallpaper_cache
            && *cached_name == name
        {
            return cached_img.clone();
        }
        let loaded = self
            .browser
            .read(cx)
            .world_dir()
            .and_then(|dir| load_wallpaper(dir, &name));
        self.wallpaper_cache = Some((name, loaded.clone()));
        loaded
    }

    /// Persists an updated `NewTabSettings` through the engine (`window.setNewTab`).
    fn save_new_tab(&mut self, next: NewTabSettings, cx: &mut Context<NewTabPage>) {
        let (id, params) = set_new_tab_command(next);
        with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
        cx.notify();
    }

    /// Updates the current `NewTabSettings` via `f` and persists it.
    fn update_new_tab(
        &mut self,
        cx: &mut Context<NewTabPage>,
        f: impl FnOnce(&NewTabSettings) -> NewTabSettings,
    ) {
        let next = f(&self.browser.read(cx).state().new_tab());
        self.save_new_tab(next, cx);
    }

    fn toggle_drawer(&mut self, cx: &mut Context<NewTabPage>) {
        if self.model.private {
            return;
        }
        self.drawer_open = !self.drawer_open;
        if !self.drawer_open {
            self.adding = false;
            self.add_error = None;
        }
        cx.notify();
    }

    fn open_add_form(&mut self, window: &mut Window, cx: &mut Context<NewTabPage>) {
        if self.model.private {
            return;
        }
        self.drawer_open = true;
        self.adding = true;
        self.add_error = None;
        self.add_label.update(cx, |i, cx| i.clear(cx));
        self.add_url.update(cx, |i, cx| i.clear(cx));
        let label_input = self.add_label.clone();
        self.focus_input(&label_input, window, cx);
        cx.notify();
    }

    fn close_add_form(&mut self, window: &mut Window, cx: &mut Context<NewTabPage>) {
        self.adding = false;
        self.add_error = None;
        self.take_keyboard(window, cx);
        cx.notify();
    }

    fn submit_add_shortcut(&mut self, window: &mut Window, cx: &mut Context<NewTabPage>) {
        let label = self.add_label.read(cx).text().to_owned();
        let raw_url = self.add_url.read(cx).text().to_owned();
        let current = self.browser.read(cx).state().new_tab().into_owned();
        match add_shortcut(&current, &label, &raw_url) {
            Ok(next) => {
                self.adding = false;
                self.add_error = None;
                self.add_label.update(cx, |i, cx| i.clear(cx));
                self.add_url.update(cx, |i, cx| i.clear(cx));
                self.save_new_tab(next, cx);
                self.take_keyboard(window, cx);
            }
            Err(msg) => {
                self.add_error = Some(msg);
                cx.notify();
            }
        }
    }

    fn toggle_pin_tile(&mut self, index: usize, cx: &mut Context<NewTabPage>) {
        let Some(tile) = self.model.tiles().get(index).cloned() else {
            return;
        };
        let current = self.browser.read(cx).state().new_tab().into_owned();
        let next = if tile.pinned {
            unpin_tile(&current, &tile)
        } else {
            pin_tile(&current, &tile)
        };
        self.save_new_tab(next, cx);
    }

    fn dismiss_tile(&mut self, index: usize, cx: &mut Context<NewTabPage>) {
        let Some(tile) = self.model.tiles().get(index).cloned() else {
            return;
        };
        let current = self.browser.read(cx).state().new_tab().into_owned();
        let (next, undo) = remove_tile(&current, &tile);
        self.last_removed = Some(undo);
        self.save_new_tab(next, cx);
    }

    fn undo_last_remove(&mut self, cx: &mut Context<NewTabPage>) {
        let Some(undo) = self.last_removed.take() else {
            return;
        };
        let current = self.browser.read(cx).state().new_tab().into_owned();
        let next = undo_remove(&current, &undo);
        self.save_new_tab(next, cx);
    }

    fn pick_wallpaper(&mut self, cx: &mut Context<NewTabPage>) {
        let Some(world_dir) = self
            .browser
            .read(cx)
            .world_dir()
            .map(std::path::Path::to_path_buf)
        else {
            with_browser(&self.browser, cx, |b, cx| {
                b.show_notice(
                    Notice::problem("Wallpaper storage is unavailable in this session."),
                    cx,
                );
            });
            return;
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(
            async move |this: WeakEntity<NewTabPage>, cx: &mut AsyncApp| {
                let Ok(Ok(Some(paths))) = rx.await else {
                    return;
                };
                let Some(source) = paths.into_iter().next() else {
                    return;
                };
                let stamp = SystemClock.now().0;
                let imported = cx
                    .background_executor()
                    .spawn(async move { import_wallpaper(&source, &world_dir, stamp) })
                    .await;
                let _updated = this.update(cx, |page, cx| {
                    trampoline::guard(|| match imported {
                        Ok((filename, image)) => {
                            page.wallpaper_cache = Some((filename.clone(), Some(image)));
                            page.update_new_tab(cx, |cfg| {
                                let mut next = cfg.clone();
                                next.canvas = NewTabCanvas::Wallpaper;
                                next.wallpaper_file = Some(filename);
                                next
                            });
                        }
                        Err(err) => {
                            with_browser(&page.browser, cx, |b, cx| {
                                b.show_notice(
                                    Notice::problem(format!("Could not load wallpaper: {err}.")),
                                    cx,
                                );
                            });
                        }
                    });
                });
            },
        )
        .detach();
    }

    fn clear_custom_wallpaper(&mut self, cx: &mut Context<NewTabPage>) {
        if let Some(world_dir) = self
            .browser
            .read(cx)
            .world_dir()
            .map(std::path::Path::to_path_buf)
        {
            cx.background_executor()
                .spawn(async move { remove_wallpapers(&world_dir) })
                .detach();
        }
        self.wallpaper_cache = None;
        self.update_new_tab(cx, |cfg| {
            let mut next = cfg.clone();
            next.wallpaper_file = None;
            next
        });
    }

    fn reset_defaults(&mut self, cx: &mut Context<NewTabPage>) {
        if let Some(world_dir) = self
            .browser
            .read(cx)
            .world_dir()
            .map(std::path::Path::to_path_buf)
        {
            cx.background_executor()
                .spawn(async move { remove_wallpapers(&world_dir) })
                .detach();
        }
        self.wallpaper_cache = None;
        self.last_removed = None;
        self.adding = false;
        self.add_error = None;
        self.save_new_tab(NewTabSettings::default(), cx);
    }

    fn set_space_accent(&mut self, accent: u8, cx: &mut Context<NewTabPage>) {
        let (id, params) = set_space_accent_command(accent);
        with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
        cx.notify();
    }

    fn any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle().is_focused(window)
            || (self.adding
                && (self.add_label.read(cx).focus_handle().is_focused(window)
                    || self.add_url.read(cx).focus_handle().is_focused(window)))
    }

    /// Focuses `target` and moves native window responder to GPUI.
    fn focus_input(
        &mut self,
        target: &Entity<TextInput>,
        window: &mut Window,
        cx: &mut Context<NewTabPage>,
    ) {
        let focus = target.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        if let Ok(mut host) = self.host.try_borrow_mut()
            && let Some(host) = host.as_mut()
        {
            let _moved = host.focus_gpui();
        }
    }

    /// The text changed: ask for suggestions through the model, which asks none for an empty text or
    /// in a private tab (R4: the page reads no history there).
    fn typed(&mut self, cx: &mut Context<NewTabPage>) {
        let (text, filling) = {
            let input = self.input.read(cx);
            (input.typed().to_owned(), input.grew())
        };
        if let Some(tab) = self.model.tab
            && let Ok(mut d) = self.drafts.try_borrow_mut()
        {
            d.set(tab, &text);
        }
        let browser = self.browser.clone();
        let changed = self.model.typed(&text, filling, |text| {
            let answer = with_browser(&browser, cx, |b, cx| {
                b.ui("field.suggest", json!({ "text": text }), cx)
            });
            suggestions::lines_of(answer)
        });
        if changed {
            if let Some(rest) = self.model.filled_in() {
                self.input.update(cx, |input, cx| input.complete(&rest, cx));
            }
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
            if let Some(tab) = self.model.tab
                && let Ok(mut d) = self.drafts.try_borrow_mut()
            {
                d.clear(tab);
            }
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
            if let Some(tab) = self.model.tab
                && let Ok(mut d) = self.drafts.try_borrow_mut()
            {
                d.clear(tab);
            }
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

    fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<NewTabPage>,
    ) {
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return;
        }
        if key.key.as_str() == "escape" {
            if self.adding {
                self.close_add_form(window, cx);
            } else if self.drawer_open {
                self.drawer_open = false;
                cx.notify();
            }
            return;
        }
        if self.model.lines.is_empty() {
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

    /// Renders a tactile pill toggle switch inside the Atelier Drawer.
    fn toggle_row(
        id: &'static str,
        label: &'static str,
        on: bool,
        theme: Theme,
        cx: &mut Context<NewTabPage>,
        on_toggle: impl Fn(&mut NewTabPage, &mut Context<NewTabPage>) + 'static,
    ) -> AnyElement {
        let track_bg: Hsla = if on {
            theme.accent.into()
        } else {
            veil(theme.dark).opacity(2.2)
        };
        let knob_bg = hsla(0., 0., 1., 0.96);
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .py(px(4.))
            .cursor(CursorStyle::PointingHand)
            .on_click(cx.listener(guarded(
                move |this: &mut NewTabPage,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<NewTabPage>| {
                    on_toggle(this, cx);
                },
            )))
            .child(div().text_size(px(12.5)).text_color(theme.ink).child(label))
            .child(
                div()
                    .w(px(34.))
                    .h(px(19.))
                    .p(px(2.))
                    .rounded(px(99.))
                    .bg(track_bg)
                    .flex()
                    .items_center()
                    .when(on, |d| d.justify_end())
                    .when(!on, |d| d.justify_start())
                    .child(div().size(px(15.)).rounded(px(99.)).bg(knob_bg)),
            )
            .into_any_element()
    }

    /// Renders the right-hand Atelier customization drawer (`312 pt` wide).
    fn render_drawer(&self, props: DrawerProps<'_>, cx: &mut Context<NewTabPage>) -> AnyElement {
        let DrawerProps {
            cfg,
            accent,
            spaces_on,
            shortcuts_line,
            theme,
            frame_card,
            hairline,
            custom_image,
        } = props;
        let drawer_bg: Hsla = if theme.dark {
            rgba(0x16181df2).into()
        } else {
            rgba(0xfbfbfdf5).into()
        };
        let surface_bg = veil(theme.dark);
        let surface_hover = veil(theme.dark).opacity(1.8);
        let accent_ring: Hsla = theme.accent.into();
        let active_bg: Hsla = if theme.dark {
            hsla(0., 0., 1., 0.13)
        } else {
            hsla(0., 0., 1., 0.92)
        };
        let ink: Hsla = theme.ink.into();
        let dim: Hsla = theme.ink_dim.into();

        // ---- Section 1: Canvas Style --------------------------------------------------------
        let mut style_rows = div().flex().flex_col().gap(px(6.));
        for (row_idx, pair) in NewTabCanvas::ALL.chunks(2).enumerate() {
            let mut row = div().flex().gap(px(6.));
            for (col_idx, &style) in pair.iter().enumerate() {
                let style_id = row_idx * 2 + col_idx;
                let active = cfg.canvas == style;
                let thumb = style_thumb(
                    style,
                    cfg.wallpaper_preset,
                    accent,
                    theme.dark,
                    frame_card,
                    custom_image.clone(),
                );
                row = row.child(
                    div()
                        .id(("newtab-style", style_id))
                        .flex_1()
                        .min_w(px(0.))
                        .p(px(5.))
                        .rounded(px(9.))
                        .bg(surface_bg)
                        .border_1()
                        .border_color(if active { accent_ring } else { hairline })
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(surface_hover))
                        .on_click(cx.listener(guarded(
                            move |this: &mut NewTabPage,
                                  _: &ClickEvent,
                                  _: &mut Window,
                                  cx: &mut Context<NewTabPage>| {
                                this.update_new_tab(cx, |c| {
                                    let mut next = c.clone();
                                    next.canvas = style;
                                    next
                                });
                            },
                        )))
                        .child(thumb)
                        .child(
                            div()
                                .px(px(2.))
                                .text_size(px(11.))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if active { ink } else { dim })
                                .truncate()
                                .child(style.label()),
                        ),
                );
            }
            if pair.len() == 1 {
                row = row.child(div().flex_1());
            }
            style_rows = style_rows.child(row);
        }

        let wallpaper_controls = (cfg.canvas == NewTabCanvas::Wallpaper).then(|| {
            let has_custom = cfg.wallpaper_file.is_some();
            let mut presets = div().flex().gap(px(6.));
            for (preset_idx, preset) in WallpaperPreset::ALL.into_iter().enumerate() {
                let active = !has_custom && cfg.wallpaper_preset == preset;
                presets = presets.child(
                    div()
                        .id(("newtab-wp", preset_idx))
                        .flex_1()
                        .p(px(3.))
                        .rounded(px(7.))
                        .bg(surface_bg)
                        .border_1()
                        .border_color(if active { accent_ring } else { hairline })
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(guarded(
                            move |this: &mut NewTabPage,
                                  _: &ClickEvent,
                                  _: &mut Window,
                                  cx: &mut Context<NewTabPage>| {
                                this.update_new_tab(cx, |c| {
                                    let mut next = c.clone();
                                    next.canvas = NewTabCanvas::Wallpaper;
                                    next.wallpaper_preset = preset;
                                    next.wallpaper_file = None;
                                    next
                                });
                            },
                        )))
                        .child(preset_thumb(preset)),
                );
            }

            let mut scrim_bar = div().flex().items_center().gap(px(4.));
            scrim_bar = scrim_bar.child(
                div()
                    .id("newtab-scrim-down")
                    .size(px(24.))
                    .rounded(px(6.))
                    .bg(surface_bg)
                    .border_1()
                    .border_color(hairline)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(ink)
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(surface_hover))
                    .on_click(cx.listener(guarded(
                        |this: &mut NewTabPage,
                         _: &ClickEvent,
                         _: &mut Window,
                         cx: &mut Context<NewTabPage>| {
                            this.update_new_tab(cx, |c| {
                                let mut next = c.clone();
                                next.scrim = c.scrim.saturating_sub(5);
                                next
                            });
                        },
                    )))
                    .child("\u{2212}"),
            );
            for step_val in SCRIM_STEPS {
                let filled = cfg.scrim >= step_val && (step_val > 0 || cfg.scrim == 0);
                let active_seg = cfg.scrim >= step_val;
                scrim_bar = scrim_bar.child(
                    div()
                        .id(("newtab-scrim-step", usize::from(step_val)))
                        .flex_1()
                        .h(px(14.))
                        .rounded(px(4.))
                        .bg(if active_seg && filled {
                            accent_ring.opacity(0.75)
                        } else {
                            surface_bg
                        })
                        .border_1()
                        .border_color(if cfg.scrim == step_val {
                            accent_ring
                        } else {
                            hairline
                        })
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(guarded(
                            move |this: &mut NewTabPage,
                                  _: &ClickEvent,
                                  _: &mut Window,
                                  cx: &mut Context<NewTabPage>| {
                                this.update_new_tab(cx, |c| {
                                    let mut next = c.clone();
                                    next.scrim = step_val;
                                    next
                                });
                            },
                        ))),
                );
            }
            scrim_bar = scrim_bar.child(
                div()
                    .id("newtab-scrim-up")
                    .size(px(24.))
                    .rounded(px(6.))
                    .bg(surface_bg)
                    .border_1()
                    .border_color(hairline)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(ink)
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(surface_hover))
                    .on_click(cx.listener(guarded(
                        |this: &mut NewTabPage,
                         _: &ClickEvent,
                         _: &mut Window,
                         cx: &mut Context<NewTabPage>| {
                            this.update_new_tab(cx, |c| {
                                let mut next = c.clone();
                                next.scrim =
                                    clamp_newtab_scrim(u64::from(c.scrim).saturating_add(5));
                                next
                            });
                        },
                    )))
                    .child("+"),
            );

            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .mt(px(4.))
                .child(presets)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("newtab-upload-wp")
                                .flex_1()
                                .h(px(32.))
                                .px(px(10.))
                                .rounded(px(8.))
                                .bg(surface_bg)
                                .border_1()
                                .border_color(hairline)
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ink)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(surface_hover))
                                .on_click(cx.listener(guarded(
                                    |this: &mut NewTabPage,
                                     _: &ClickEvent,
                                     _: &mut Window,
                                     cx: &mut Context<NewTabPage>| {
                                        this.pick_wallpaper(cx);
                                    },
                                )))
                                .child(if has_custom {
                                    "Change Local Photo\u{2026}"
                                } else {
                                    "Upload Wallpaper from PC\u{2026}"
                                }),
                        )
                        .when(has_custom, |row| {
                            row.child(
                                div()
                                    .id("newtab-clear-wp")
                                    .h(px(32.))
                                    .px(px(9.))
                                    .rounded(px(8.))
                                    .bg(surface_bg)
                                    .border_1()
                                    .border_color(hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .text_color(dim)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(surface_hover))
                                    .on_click(cx.listener(guarded(
                                        |this: &mut NewTabPage,
                                         _: &ClickEvent,
                                         _: &mut Window,
                                         cx: &mut Context<NewTabPage>| {
                                            this.clear_custom_wallpaper(cx);
                                        },
                                    )))
                                    .child("Remove"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(11.))
                                .text_color(dim)
                                .child("Contrast Scrim")
                                .child(format!("{}%", cfg.scrim.min(NEWTAB_SCRIM_MAX))),
                        )
                        .child(scrim_bar),
                )
        });

        // ---- Section 2: Space Colour --------------------------------------------------------
        let accent_name = SPACE_ACCENT_NAMES
            .get(usize::from(accent))
            .copied()
            .unwrap_or("Slate");
        let space_section = if spaces_on {
            let mut swatches = div().flex().items_center().justify_between().gap(px(6.));
            for idx in 0..SPACE_ACCENT_NAMES.len() {
                let code = u8::try_from(idx).unwrap_or(0);
                let selected = code == accent;
                let swatch = accent_swatch(code);
                swatches = swatches.child(
                    div()
                        .id(("newtab-accent", idx))
                        .size(px(24.))
                        .rounded(px(99.))
                        .p(px(2.))
                        .border_2()
                        .border_color(if selected { ink } else { hsla(0., 0., 0., 0.) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(guarded(
                            move |this: &mut NewTabPage,
                                  _: &ClickEvent,
                                  _: &mut Window,
                                  cx: &mut Context<NewTabPage>| {
                                this.set_space_accent(code, cx);
                            },
                        )))
                        .child(div().size_full().rounded(px(99.)).bg(swatch)),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(dim)
                                .child("SPACE COLOUR"),
                        )
                        .child(div().text_size(px(11.)).text_color(dim).child(accent_name)),
                )
                .child(swatches)
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(dim)
                        .child("SPACE COLOUR"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(dim)
                        .child(SPACES_OFF_HINT),
                )
        };

        // ---- Section 3: Shortcuts -----------------------------------------------------------
        let mut seg = div()
            .flex()
            .p(px(3.))
            .gap(px(3.))
            .rounded(px(9.))
            .bg(surface_bg)
            .border_1()
            .border_color(hairline);
        for (src_idx, src) in TileSource::ALL.into_iter().enumerate() {
            let active = cfg.tile_source == src;
            seg = seg.child(
                div()
                    .id(("newtab-src", src_idx))
                    .flex_1()
                    .h(px(26.))
                    .rounded(px(6.))
                    .when(active, |d| d.bg(active_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active { ink } else { dim })
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(guarded(
                        move |this: &mut NewTabPage,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<NewTabPage>| {
                            this.update_new_tab(cx, |c| {
                                let mut next = c.clone();
                                next.tile_source = src;
                                next
                            });
                        },
                    )))
                    .child(src.label()),
            );
        }

        let hidden_count = cfg.hidden_hosts.len();
        let hidden_row = (hidden_count > 0).then(|| {
            let text = if hidden_count == 1 {
                "1 hidden site".to_owned()
            } else {
                format!("{hidden_count} hidden sites")
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .py(px(2.))
                .child(div().text_size(px(11.5)).text_color(dim).child(text))
                .child(
                    div()
                        .id("newtab-restore-hidden")
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .bg(surface_bg)
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink)
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(surface_hover))
                        .on_click(cx.listener(guarded(
                            |this: &mut NewTabPage,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<NewTabPage>| {
                                this.update_new_tab(cx, restore_hidden_hosts);
                            },
                        )))
                        .child("Restore all"),
                )
        });

        let add_area: AnyElement = if self.adding {
            div()
                .p(px(10.))
                .rounded(px(10.))
                .bg(surface_bg)
                .border_1()
                .border_color(hairline)
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink)
                        .child("Add Bookmark / Shortcut"),
                )
                .child(
                    div()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(guarded(
                                |this: &mut NewTabPage,
                                 _: &MouseDownEvent,
                                 window: &mut Window,
                                 cx: &mut Context<NewTabPage>| {
                                    let target = this.add_label.clone();
                                    this.focus_input(&target, window, cx);
                                },
                            )),
                        )
                        .child(self.add_label.clone()),
                )
                .child(
                    div()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(guarded(
                                |this: &mut NewTabPage,
                                 _: &MouseDownEvent,
                                 window: &mut Window,
                                 cx: &mut Context<NewTabPage>| {
                                    let target = this.add_url.clone();
                                    this.focus_input(&target, window, cx);
                                },
                            )),
                        )
                        .child(self.add_url.clone()),
                )
                .children(self.add_error.map(|msg| {
                    div()
                        .text_size(px(11.))
                        .text_color(theme.warn)
                        .child(msg)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("newtab-add-cancel")
                                .h(px(28.))
                                .px(px(10.))
                                .rounded(px(7.))
                                .bg(surface_bg)
                                .border_1()
                                .border_color(hairline)
                                .flex()
                                .items_center()
                                .text_size(px(12.))
                                .text_color(dim)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(surface_hover))
                                .on_click(cx.listener(guarded(
                                    |this: &mut NewTabPage,
                                     _: &ClickEvent,
                                     window: &mut Window,
                                     cx: &mut Context<NewTabPage>| {
                                        this.close_add_form(window, cx);
                                    },
                                )))
                                .child("Cancel"),
                        )
                        .child(
                            div()
                                .id("newtab-add-confirm")
                                .h(px(28.))
                                .px(px(12.))
                                .rounded(px(7.))
                                .bg(accent_ring)
                                .flex()
                                .items_center()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(0., 0., 1., 0.98))
                                .cursor(CursorStyle::PointingHand)
                                .on_click(cx.listener(guarded(
                                    |this: &mut NewTabPage,
                                     _: &ClickEvent,
                                     window: &mut Window,
                                     cx: &mut Context<NewTabPage>| {
                                        this.submit_add_shortcut(window, cx);
                                    },
                                )))
                                .child("Add"),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .id("newtab-open-add")
                .h(px(32.))
                .px(px(10.))
                .rounded(px(8.))
                .bg(surface_bg)
                .border_1()
                .border_color(hairline)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(surface_hover))
                .on_click(cx.listener(guarded(
                    |this: &mut NewTabPage,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<NewTabPage>| {
                        this.open_add_form(window, cx);
                    },
                )))
                .child(icon(Icon::Plus, px(13.), dim))
                .child("Add Bookmark / Shortcut\u{2026}")
                .into_any_element()
        };

        let is_custom = *cfg != NewTabSettings::default();

        div()
            .id("newtab-drawer")
            .w(px(DRAWER_W))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(drawer_bg)
            .border_l_1()
            .border_color(hairline)
            .child(
                div()
                    .h(px(46.))
                    .px(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child("Customize New Tab"),
                    )
                    .child(
                        div()
                            .id("newtab-drawer-close")
                            .size(px(26.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(surface_hover))
                            .on_click(cx.listener(guarded(
                                |this: &mut NewTabPage,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<NewTabPage>| {
                                    this.toggle_drawer(cx);
                                },
                            )))
                            .child(icon(Icon::Close, px(13.), dim)),
                    ),
            )
            .child(
                div()
                    .id("newtab-drawer-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(16.))
                    .py(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(dim)
                                            .child("CANVAS STYLE"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(dim)
                                            .child(cfg.canvas.label()),
                                    ),
                            )
                            .child(style_rows)
                            .children(wallpaper_controls),
                    )
                    .child(space_section)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(dim)
                                    .child("SHORTCUTS"),
                            )
                            .child(seg)
                            .child(Self::toggle_row(
                                "newtab-toggle-titles",
                                "Show site labels",
                                cfg.show_titles,
                                theme,
                                cx,
                                |this, cx| {
                                    this.update_new_tab(cx, |c| {
                                        let mut next = c.clone();
                                        next.show_titles = !c.show_titles;
                                        next
                                    });
                                },
                            ))
                            .child(Self::toggle_row(
                                "newtab-toggle-compact",
                                "Compact 5-column grid",
                                cfg.compact_tiles,
                                theme,
                                cx,
                                |this, cx| {
                                    this.update_new_tab(cx, |c| {
                                        let mut next = c.clone();
                                        next.compact_tiles = !c.compact_tiles;
                                        next
                                    });
                                },
                            ))
                            .children(
                                shortcuts_line.map(|line| {
                                    div().text_size(px(11.5)).text_color(dim).child(line)
                                }),
                            )
                            .children(hidden_row)
                            .child(add_area),
                    )
                    .when(is_custom, |body| {
                        body.child(
                            div()
                                .pt(px(10.))
                                .border_t_1()
                                .border_color(hairline)
                                .child(
                                    div()
                                        .id("newtab-reset")
                                        .h(px(30.))
                                        .rounded(px(8.))
                                        .bg(surface_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.5))
                                        .text_color(dim)
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(move |s| s.bg(surface_hover))
                                        .on_click(cx.listener(guarded(
                                            |this: &mut NewTabPage,
                                             _: &ClickEvent,
                                             _: &mut Window,
                                             cx: &mut Context<NewTabPage>| {
                                                this.reset_defaults(cx);
                                            },
                                        )))
                                        .child("Reset New Tab defaults"),
                                ),
                        )
                    }),
            )
            .into_any_element()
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
        let input_focused = self.any_input_focused(window, cx);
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

        let custom_image = if self.model.private {
            None
        } else {
            self.cached_wallpaper(cx)
        };
        let state = self.browser.read(cx).state();
        let cfg = state.new_tab().into_owned();
        let shortcuts_line = shortcuts_line(state);
        let accent = current_accent(state);
        let spaces_on = state.settings.flags.spaces;
        let frame = frame_colours(accent, theme.dark, finish_of(state));
        let drawer_open = self.drawer_open && !self.model.private;
        // #42 follow-up: keep the classic 2x4 grid clean at rest; show the `+ Add shortcut` tile
        // only while the Customize drawer is open.
        let show_add_tile = shows_add_tile(self.model.private, cfg.tile_source, drawer_open);
        let tile_slots = self.model.tiles().len() + usize::from(show_add_tile);
        let page_w = page_width(window, state);
        let metrics = if !cfg.compact_tiles && !drawer_open {
            metrics(page_w, tile_slots)
        } else {
            metrics_for(page_w, tile_slots, cfg.compact_tiles, drawer_open)
        };
        let chip = chip_label(state);
        let hint = hint(self.model.private);
        let has_custom_photo =
            cfg.canvas == NewTabCanvas::Wallpaper && custom_image.is_some() && !self.model.private;
        let surface_dark = effective_dark_surface(&cfg, theme.dark, has_custom_photo);
        let surface_theme = Theme::new(surface_dark);
        let (ink, dim): (Hsla, Hsla) = (surface_theme.ink.into(), surface_theme.ink_dim.into());
        // #42 follow-up: over a custom photo (which may be very bright), put a subtle dark pill
        // behind tile labels and use crisp `ink` so titles stay legible at any scrim level.
        let label_pill: Option<Hsla> = has_custom_photo.then(|| rgba(0x080a0e80).into());
        let tile_label_ink = if has_custom_photo { ink } else { dim };
        let (card_dim, accent_hsla): (Hsla, Hsla) = (theme.ink_dim.into(), theme.accent.into());
        let (fill, hover) = (veil(surface_dark), veil(surface_dark).opacity(1.6));
        let action_bg: Hsla = if surface_dark {
            rgba(0x181a20e6).into()
        } else {
            rgba(0xffffffeb).into()
        };

        // The Peel mark, drawn (two paths, two gradients): cobalt on a light page, paper on a
        // dark one (and on dark wallpapers even in light mode).
        let mark = mark::mark(px(64.), surface_dark);

        // The search card: the input row and the hint row. A press in it gives the input the keyboard
        // (with the tabs across the top the input does not take it by itself).
        let card = div()
            .w(px(metrics.card_w))
            .flex_none()
            .flex()
            .flex_col()
            .rounded(px(CARD_RADIUS))
            .overflow_hidden()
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
                    .min_w_0()
                    .overflow_hidden()
                    .child(icon(Icon::Search, px(20.), card_dim))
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
                    .text_color(card_dim)
                    .child(hint),
            );

        // Under the card: the suggestions while there are some, else the tiles.
        let below: AnyElement = if self.model.lines.is_empty() {
            if self.model.private || cfg.tile_source == TileSource::Off {
                Empty.into_any_element()
            } else {
                let cell_w = if cfg.compact_tiles {
                    COMPACT_CELL_W
                } else {
                    CELL_W
                };
                let tile_box = if cfg.compact_tiles { 44. } else { TILE_SIZE };
                let icon_sz = if cfg.compact_tiles { 20. } else { 24. };
                let mut cells: Vec<AnyElement> = Vec::with_capacity(tile_slots);

                for (index, tile) in self.model.tiles().iter().enumerate() {
                    let face = match favicon(&mut self.images, state, tile) {
                        Some(image) => {
                            let face = tile.face.clone();
                            img(image)
                                .size(px(icon_sz))
                                .object_fit(ObjectFit::Contain)
                                .with_fallback(move || face_square(&face, icon_sz, 16., dim))
                                .into_any_element()
                        }
                        None => face_square(&tile.face, icon_sz, 18., dim),
                    };
                    let tile_group: SharedString = format!("newtab-tile-group-{index}").into();
                    let pinned = tile.pinned;
                    let pin_glyph = if pinned { "\u{2605}" } else { "\u{2606}" };
                    let warn_ink: Hsla = theme.warn.into();
                    let hover_tile = veil(surface_dark);
                    cells.push(
                        div()
                            .id(("newtab-tile", index))
                            .group(tile_group.clone())
                            .relative()
                            .w(px(cell_w))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .py(px(6.))
                            .rounded(px(12.))
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(hover_tile))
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
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(tile_box))
                                    .rounded(px(14.))
                                    .bg(fill)
                                    .child(face)
                                    .when(pinned, |square| {
                                        square.child(
                                            div()
                                                .absolute()
                                                .bottom(px(4.))
                                                .right(px(4.))
                                                .size(px(6.))
                                                .rounded(px(99.))
                                                .bg(accent_hsla),
                                        )
                                    }),
                            )
                            .when(cfg.show_titles, |tile_el| {
                                let mut label = div()
                                    .w_full()
                                    .px(px(if label_pill.is_some() { 5. } else { 2. }))
                                    .py(px(if label_pill.is_some() { 1. } else { 0. }))
                                    .rounded(px(6.))
                                    .text_size(px(11.))
                                    .text_color(tile_label_ink)
                                    .text_center()
                                    .truncate()
                                    .child(tile.label.clone());
                                if let Some(pill) = label_pill {
                                    label = label.bg(pill);
                                }
                                tile_el.child(label)
                            })
                            .child(
                                div()
                                    .absolute()
                                    .top(px(2.))
                                    .right(px(2.))
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .invisible()
                                    .group_hover(tile_group, |s| s.visible())
                                    .child(
                                        div()
                                            .id(("newtab-pin", index))
                                            .size(px(18.))
                                            .rounded(px(99.))
                                            .bg(action_bg)
                                            .border_1()
                                            .border_color(frame.hairline)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(10.))
                                            .text_color(if pinned { accent_hsla } else { ink })
                                            .cursor(CursorStyle::PointingHand)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(guarded(
                                                    |_: &mut NewTabPage,
                                                     _: &MouseDownEvent,
                                                     _: &mut Window,
                                                     cx: &mut Context<NewTabPage>| {
                                                        cx.stop_propagation();
                                                    },
                                                )),
                                            )
                                            .on_click(cx.listener(guarded(
                                                move |this: &mut NewTabPage,
                                                      _: &ClickEvent,
                                                      _: &mut Window,
                                                      cx: &mut Context<NewTabPage>| {
                                                    cx.stop_propagation();
                                                    this.toggle_pin_tile(index, cx);
                                                },
                                            )))
                                            .child(pin_glyph),
                                    )
                                    .child(
                                        div()
                                            .id(("newtab-remove", index))
                                            .size(px(18.))
                                            .rounded(px(99.))
                                            .bg(action_bg)
                                            .border_1()
                                            .border_color(frame.hairline)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .text_color(dim)
                                            .hover(move |s| s.text_color(warn_ink))
                                            .cursor(CursorStyle::PointingHand)
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(guarded(
                                                    |_: &mut NewTabPage,
                                                     _: &MouseDownEvent,
                                                     _: &mut Window,
                                                     cx: &mut Context<NewTabPage>| {
                                                        cx.stop_propagation();
                                                    },
                                                )),
                                            )
                                            .on_click(cx.listener(guarded(
                                                move |this: &mut NewTabPage,
                                                      _: &ClickEvent,
                                                      _: &mut Window,
                                                      cx: &mut Context<NewTabPage>| {
                                                    cx.stop_propagation();
                                                    this.dismiss_tile(index, cx);
                                                },
                                            )))
                                            .child("\u{00d7}"),
                                    ),
                            )
                            .into_any_element(),
                    );
                }

                if show_add_tile {
                    let hover_tile = veil(surface_dark);
                    cells.push(
                        div()
                            .id("newtab-add-tile")
                            .w(px(cell_w))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.))
                            .py(px(6.))
                            .rounded(px(12.))
                            .cursor(CursorStyle::PointingHand)
                            .hover(move |s| s.bg(hover_tile))
                            .on_click(cx.listener(guarded(
                                |this: &mut NewTabPage,
                                 _: &ClickEvent,
                                 window: &mut Window,
                                 cx: &mut Context<NewTabPage>| {
                                    this.open_add_form(window, cx);
                                },
                            )))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(tile_box))
                                    .rounded(px(14.))
                                    .border_1()
                                    .border_color(frame.hairline)
                                    .child(icon(Icon::Plus, px(18.), dim)),
                            )
                            .when(cfg.show_titles, |tile_el| {
                                tile_el.child(
                                    div()
                                        .w_full()
                                        .px(px(2.))
                                        .text_size(px(11.))
                                        .text_color(dim)
                                        .text_center()
                                        .truncate()
                                        .child("Add shortcut"),
                                )
                            })
                            .into_any_element(),
                    );
                }

                let mut grid = div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(CELL_GAP))
                    .mt(px(28.));
                if drawer_open && !cells.is_empty() {
                    let title = match cfg.tile_source {
                        TileSource::Pinned => "PINNED SHORTCUTS",
                        TileSource::All | TileSource::Off => "PINNED & FREQUENT",
                    };
                    grid = grid.child(
                        div()
                            .w(px(metrics.card_w))
                            .mb(px(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(dim)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(dim)
                                    .child("Hover a tile to pin or remove"),
                            ),
                    );
                }
                while !cells.is_empty() {
                    let take = metrics.cols.min(cells.len());
                    let row_cells: Vec<AnyElement> = cells.drain(..take).collect();
                    grid = grid.child(
                        div()
                            .flex()
                            .justify_center()
                            .gap(px(CELL_GAP))
                            .children(row_cells),
                    );
                }
                grid.into_any_element()
            }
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

        // Bottom-left Undo pill after dismissing a site tile.
        let undo_pill = self
            .last_removed
            .as_ref()
            .filter(|_| !self.model.private)
            .map(|removed| {
                div()
                    .id("newtab-undo-bar")
                    .absolute()
                    .bottom(px(16.))
                    .left(px(16.))
                    .h(px(32.))
                    .px(px(12.))
                    .rounded(px(99.))
                    .bg(action_bg)
                    .border_1()
                    .border_color(frame.hairline)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .max_w(px(220.))
                            .text_size(px(12.))
                            .text_color(ink)
                            .truncate()
                            .child(format!("Removed {}", removed.label)),
                    )
                    .child(
                        div()
                            .id("newtab-undo-btn")
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(accent_hsla.opacity(0.18))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent_hsla)
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(guarded(
                                |this: &mut NewTabPage,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<NewTabPage>| {
                                    this.undo_last_remove(cx);
                                },
                            )))
                            .child("Undo"),
                    )
                    .child(
                        div()
                            .id("newtab-undo-close")
                            .text_size(px(12.))
                            .text_color(dim)
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(guarded(
                                |this: &mut NewTabPage,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<NewTabPage>| {
                                    this.last_removed = None;
                                    cx.notify();
                                },
                            )))
                            .child("\u{00d7}"),
                    )
            });

        // Bottom-right quiet Customize / Done pill (Atelier Drawer trigger; never on private tabs).
        let customize_pill = (!self.model.private).then(|| {
            let pill_bg = if drawer_open {
                accent_hsla.opacity(0.18)
            } else {
                action_bg
            };
            let pill_border = if drawer_open {
                accent_hsla
            } else {
                frame.hairline
            };
            div()
                .id("newtab-customize-pill")
                .absolute()
                .bottom(px(16.))
                .right(px(16.))
                .h(px(32.))
                .px(px(12.))
                .rounded(px(99.))
                .bg(pill_bg)
                .border_1()
                .border_color(pill_border)
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(guarded(
                    |this: &mut NewTabPage,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<NewTabPage>| {
                        this.toggle_drawer(cx);
                    },
                )))
                .child(div().size(px(7.)).rounded(px(99.)).bg(accent_hsla))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink)
                        .child(if drawer_open { "Done" } else { "Customize" }),
                )
        });

        // Backdrop canvas: private tabs keep the clean flat space card without custom photos.
        let canvas_backdrop = if self.model.private {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(frame.card)
                .into_any_element()
        } else {
            backdrop(&cfg, accent, theme.dark, frame.card, custom_image.clone())
        };

        let drawer = drawer_open.then(|| {
            self.render_drawer(
                DrawerProps {
                    cfg: &cfg,
                    accent,
                    spaces_on,
                    shortcuts_line,
                    theme,
                    frame_card: frame.card,
                    hairline: frame.hairline,
                    custom_image,
                },
                cx,
            )
        });

        div()
            .id("newtab-page")
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_row()
            .bg(frame.card)
            .on_key_down(cx.listener(guarded(
                |this: &mut NewTabPage,
                 event: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<NewTabPage>| this.key_down(event, window, cx),
            )))
            .child(canvas_backdrop)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .child(
                        div()
                            .id("newtab-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .items_center()
                            .px(px(SIDE_PAD))
                            .pb(px(64.))
                            // Where the reference has it: the mark a third of the way down.
                            .child(div().flex_none().h(relative(0.24)).min_h(px(40.)))
                            .child(mark)
                            .child(div().flex_none().h(px(28.)))
                            .child(card)
                            .child(below),
                    )
                    .children(chip)
                    .children(undo_pill)
                    .children(customize_pill),
            )
            .children(drawer)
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
        assert!(model.typed("rust", true, |text| {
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
        assert!(open.typed("rust", true, |text| {
            asked.push(text.to_owned());
            vec![line()]
        }));
        assert_eq!(asked, ["rust"]);
        assert_eq!(open.lines.len(), 1);
        assert!(!open.typed("rust", true, |_| panic!("asked twice for one text")));
        // Nothing typed, or only blanks: no question, and the lines go.
        assert!(open.typed("  ", true, |_| panic!("asked for blanks")));
        assert!(open.lines.is_empty());
    }

    /// Return goes to the site whose name starts with what was typed; the same text left by a
    /// deletion is a search. (Mutations: `filling` left out of the comparison or of `filled_in`.)
    #[test]
    fn typing_chooses_the_site_and_deleting_its_name_chooses_nothing() {
        let mut model = PageModel::default();
        model.sync(&state_with(vec![blank(1, false)]));
        let lines = || {
            vec![
                Line::Url {
                    url: "https://gemini.google.com/".to_owned(),
                    title: String::new(),
                    inline: true,
                },
                Line::Search {
                    query: "gemini".to_owned(),
                },
            ]
        };
        assert!(model.typed("gemini", true, |_| lines()));
        assert_eq!(model.chosen, Some(0));
        assert_eq!(model.filled_in().as_deref(), Some(".google.com"));
        assert!(
            !model.typed("gemini", true, |_| panic!("asked again")),
            "filling it in is not another edit"
        );
        assert!(model.typed("gemini", false, |_| lines()));
        assert_eq!((model.chosen, model.filled_in()), (None, None));
        assert_eq!(model.lines.len(), 2, "the site is still offered");
        // No site first: nothing chosen.
        assert!(model.typed("rust", true, |_| vec![Line::Search {
            query: "rust".to_owned()
        }]));
        assert_eq!((model.chosen, model.filled_in()), (None, None));
    }

    /// What was typed belongs to the blank tab it was typed in: another blank tab, or none, starts
    /// clean (and the next sync tells the view so it can clear the input).
    #[test]
    fn another_blank_tab_starts_with_nothing_typed() {
        let mut state = state_with(vec![blank(1, false), blank(2, false)]);
        let mut model = PageModel::default();
        model.sync(&state);
        model.typed("rust", true, |_| {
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
        assert!(hint_for(true, false).starts_with("Private tab"));
        assert!(hint_for(true, true).starts_with("Private tab"));
        assert_eq!(
            hint_for(false, false),
            "Press Return to search or open an address"
        );
        assert_eq!(
            hint_for(false, true),
            "Press Enter to search or open an address"
        );
        assert_eq!(hint(false), hint_for(false, crate::ui::os_copy::IS_WINDOWS));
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
        assert!(
            card.contains(".overflow_hidden()"),
            "search card must clip long input text inside its border: {card}"
        );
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
            let card = frame_colours(0, dark, Finish::CLASSIC).card;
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

    // ---- Atelier Drawer customization rules -----------------------------------------------

    #[test]
    fn merged_tiles_places_pinned_first_skips_hidden_and_deduplicates_auto_history() {
        let h = history(&[
            ("https://youtube.com/", 10, 100),
            ("https://github.com/", 9, 90),
            ("https://accounts.google.com/", 8, 80),
            ("https://s04.example/", 7, 70),
            ("https://s05.example/", 6, 60),
            ("https://s06.example/", 5, 50),
            ("https://s07.example/", 4, 40),
            ("https://s08.example/", 3, 30),
            ("https://s09.example/", 2, 20),
            ("https://s10.example/", 1, 10),
            ("https://s11.example/", 1, 5),
        ]);
        let cfg = NewTabSettings {
            pinned_shortcuts: vec![NewTabShortcut {
                label: "GitHub".to_owned(),
                url: "https://github.com/".to_owned(),
            }],
            hidden_hosts: BTreeSet::from(["accounts.google.com".to_owned()]),
            ..NewTabSettings::default()
        };
        let list = merged_tiles(&h, false, &cfg);
        assert_eq!(list.len(), MAX_TILES);
        assert!(list[0].pinned);
        assert_eq!(list[0].label, "GitHub");
        // Hidden accounts.google.com is absent, GitHub is not duplicated, and s09 backfilled slot 8.
        let names = labels(&list);
        assert!(!names.contains(&"accounts.google.com"));
        assert!(!names.contains(&"github.com"));
        assert_eq!(names[1], "youtube.com");
        assert!(names.contains(&"s09.example"));

        // Compact 5-column mode fills up to COMPACT_MAX_TILES (10).
        let compact = NewTabSettings {
            compact_tiles: true,
            ..cfg.clone()
        };
        assert_eq!(merged_tiles(&h, false, &compact).len(), COMPACT_MAX_TILES);

        // Pinned-only mode ignores history.
        let pinned_only = NewTabSettings {
            tile_source: TileSource::Pinned,
            ..cfg.clone()
        };
        let pinned_list = merged_tiles(&h, false, &pinned_only);
        assert_eq!(labels(&pinned_list), ["GitHub"]);

        // Off mode returns nothing.
        let off = NewTabSettings {
            tile_source: TileSource::Off,
            ..cfg.clone()
        };
        assert!(merged_tiles(&h, false, &off).is_empty());

        // R4: private tab shows no tiles even when pins and history exist.
        assert!(merged_tiles(&h, true, &cfg).is_empty());
    }

    #[test]
    fn pin_unpin_remove_and_undo_round_trip_cleanly() {
        let h = history(&[
            ("https://youtube.com/", 5, 20),
            ("https://accounts.google.com/", 4, 10),
        ]);
        let auto = merged_tiles(&h, false, &NewTabSettings::default());
        assert_eq!(labels(&auto), ["youtube.com", "accounts.google.com"]);

        // Pin youtube.com.
        let pinned_cfg = pin_tile(&NewTabSettings::default(), &auto[0]);
        assert_eq!(pinned_cfg.pinned_shortcuts.len(), 1);
        assert_eq!(pinned_cfg.pinned_shortcuts[0].url, "https://youtube.com/");

        // Unpin removes shortcut without hiding host.
        let unpinned = unpin_tile(&pinned_cfg, &merged_tiles(&h, false, &pinned_cfg)[0]);
        assert!(unpinned.pinned_shortcuts.is_empty());
        assert!(unpinned.hidden_hosts.is_empty());

        // Remove auto-history accounts.google.com -> hidden, then Undo restores.
        let (after_hide, undo_auto) = remove_tile(&pinned_cfg, &auto[1]);
        assert!(after_hide.hidden_hosts.contains("accounts.google.com"));
        let restored_auto = undo_remove(&after_hide, &undo_auto);
        assert!(!restored_auto.hidden_hosts.contains("accounts.google.com"));

        // Remove pinned youtube.com -> unpinned AND hidden so it does not bounce back; Undo restores both.
        let pinned_tile = merged_tiles(&h, false, &pinned_cfg).remove(0);
        assert!(pinned_tile.pinned);
        let (after_rm_pin, undo_pin) = remove_tile(&pinned_cfg, &pinned_tile);
        assert!(after_rm_pin.pinned_shortcuts.is_empty());
        assert!(after_rm_pin.hidden_hosts.contains("youtube.com"));
        let restored_pin = undo_remove(&after_rm_pin, &undo_pin);
        assert_eq!(restored_pin.pinned_shortcuts, pinned_cfg.pinned_shortcuts);
        assert!(!restored_pin.hidden_hosts.contains("youtube.com"));

        // Restore all clears hidden_hosts.
        assert!(restore_hidden_hosts(&after_rm_pin).hidden_hosts.is_empty());
    }

    #[test]
    fn add_shortcut_validates_urls_rejects_duplicates_and_reveals_tiles_when_hidden() {
        let hidden_off = NewTabSettings {
            tile_source: TileSource::Off,
            hidden_hosts: BTreeSet::from(["docs.rs".to_owned()]),
            ..NewTabSettings::default()
        };
        let added = add_shortcut(&hidden_off, "Rust Docs", "docs.rs").unwrap();
        assert_eq!(added.tile_source, TileSource::Pinned);
        assert!(!added.hidden_hosts.contains("docs.rs"));
        assert_eq!(added.pinned_shortcuts.len(), 1);
        assert_eq!(added.pinned_shortcuts[0].label, "Rust Docs");
        assert_eq!(added.pinned_shortcuts[0].url, "https://docs.rs/");

        // Duplicate and invalid URLs are rejected cleanly.
        assert!(add_shortcut(&added, "Dup", "https://docs.rs/").is_err());
        assert!(add_shortcut(&added, "Bad", "javascript:alert(1)").is_err());
        assert!(add_shortcut(&added, "Bad", "not a url").is_err());
    }

    /// #28: in a split the page is laid out for the focused pane's width, not the card's.
    #[test]
    fn in_a_split_the_page_is_as_wide_as_the_focused_pane() {
        let input = layout::Input {
            window: (1200., 800.),
            left: true,
            folded: false,
            full_screen: false,
            sidebar_w: layout::SIDEBAR_W,
            split: None,
        };
        let one = layout::plan(input);
        assert_eq!(focused_width(&one, None), one.card.w);
        let split = layout::plan(layout::Input {
            split: Some((300, emblem_domain::tabs::SplitAxis::Columns)),
            ..input
        });
        let room = split.card.w - split_view::GAP;
        let left = focused_width(&split, Some(split_view::Side::Left));
        let right = focused_width(&split, Some(split_view::Side::Right));
        assert!((left - room * 0.3).abs() < 0.01);
        assert!((right - room * 0.7).abs() < 0.01);
        assert!(metrics(right, 8).card_w > metrics(left, 8).card_w);
    }

    #[test]
    fn metrics_for_accounts_for_compact_columns_and_open_drawer() {
        let classic = metrics_for(1_200., 10, false, false);
        assert_eq!((classic.cols, classic.rows), (4, 3));
        let compact = metrics_for(1_200., 10, true, false);
        assert_eq!((compact.cols, compact.rows), (5, 2));
        // Opening the drawer narrows available width cleanly without going below CARD_MIN_W.
        let narrow_open = metrics_for(520., 8, false, true);
        assert!(narrow_open.card_w >= CARD_MIN_W);
        assert!(narrow_open.cols >= 1);
    }

    #[test]
    fn page_model_refreshes_on_new_tab_settings_change() {
        let mut state = state_with(vec![blank(1, false), loaded(2, "https://a.example/")]);
        state.apply(&visited(2, "https://a.example/", 10));
        state.apply(&visited(2, "https://b.example/", 20));
        let mut model = PageModel::default();
        assert!(model.sync(&state).tiles_changed);
        assert_eq!(labels(model.tiles()), ["b.example", "a.example"]);

        // Dismissing b.example updates tiles immediately on sync.
        state
            .settings
            .new_tab
            .hidden_hosts
            .insert("b.example".to_owned());
        assert!(model.sync(&state).tiles_changed);
        assert_eq!(labels(model.tiles()), ["a.example"]);

        // Title-only history updates still do not rebuild tiles.
        state.apply(&titled(2, "https://a.example/", "New Title"));
        assert!(!model.sync(&state).tiles_changed);
    }

    /// A state with Spaces on, a blank tab in each of two spaces (2 private when `private`), one shared
    /// pin and one of Work's own; and a page visited.
    fn two_spaces(private: bool) -> BrowserState {
        let pin = |host: &str| NewTabShortcut {
            label: host.to_owned(),
            url: format!("https://{host}/"),
        };
        let mut state = state_with(vec![blank(1, false), loaded(3, "https://seen.example/")]);
        state.settings.flags.spaces = true;
        state.settings.new_tab.pinned_shortcuts = vec![pin("shared.example")];
        state.apply(&visited(3, "https://seen.example/", 10));
        let work = SpaceId::from_raw(2);
        state.apply(&emblem_domain::Event::SpaceAdded {
            space: emblem_domain::Space {
                id: work,
                name: "Work".to_owned(),
                icon: "💼".to_owned(),
                shares_sign_ins: true,
                agent: false,
                accent: 0,
                new_tab: Some(emblem_blueprint::NewTabSites {
                    pinned_shortcuts: vec![pin("work.example")],
                    ..emblem_blueprint::NewTabSites::default()
                }),
            },
        });
        state.parked.insert(
            work,
            Strip {
                tabs: vec![blank(2, private)],
                selected: Some(TabId(2)),
                ..Strip::default()
            },
        );
        state
    }

    fn enter(state: &mut BrowserState, space: u64) {
        state.apply(&emblem_domain::Event::SpaceEntered {
            space: SpaceId::from_raw(space),
        });
    }

    /// The tiles are the current space's as soon as the space changes; the most visited sites after
    /// the pins are the profile's in each.
    #[test]
    fn the_tiles_follow_the_space_at_once() {
        let mut state = two_spaces(false);
        let mut model = PageModel::default();
        model.sync(&state);
        assert_eq!(labels(model.tiles()), ["shared.example", "seen.example"]);
        enter(&mut state, 2);
        let synced = model.sync(&state);
        assert!(synced.tiles_changed && synced.space_changed);
        assert_eq!(labels(model.tiles()), ["work.example", "seen.example"]);
        assert!(!model.sync(&state).space_changed);
        // Spaces off: the shared set, on the same tab, and Undo is not offered over the change.
        state.settings.flags.spaces = false;
        let synced = model.sync(&state);
        assert!(synced.tiles_changed && synced.space_changed && !synced.tab_changed);
        assert_eq!(labels(model.tiles()), ["shared.example", "seen.example"]);
    }

    /// R4: a private tab shows none, whatever the space has of its own.
    #[test]
    fn a_private_tab_shows_no_shortcut_of_its_space() {
        let mut state = two_spaces(true);
        enter(&mut state, 2);
        let mut model = PageModel::default();
        model.sync(&state);
        assert!(model.private && model.tiles().is_empty());
    }

    /// The drawer is drawn again when the words or the sites change (`LookStamp`).
    #[test]
    fn the_drawer_says_whose_shortcuts_these_are() {
        let mut state = two_spaces(false);
        assert_eq!(
            shortcuts_line(&state).as_deref(),
            Some("Shared shortcuts. Change one and Personal gets its own.")
        );
        let shared = LookStamp::of(&state);
        enter(&mut state, 2);
        assert_eq!(
            shortcuts_line(&state).as_deref(),
            Some("These shortcuts are only in Work.")
        );
        assert_ne!(LookStamp::of(&state), shared);
        state.settings.flags.spaces = false;
        assert_eq!(shortcuts_line(&state), None);
    }

    /// The page reads and changes the sites the current space shows. The shared settings are read by
    /// themselves only for the wallpaper, which every space has in common.
    #[test]
    fn the_page_never_reads_the_shared_sites_past_the_space() {
        let source = include_str!("newtab.rs");
        let code = &source[..source.find("#[cfg(test)]").unwrap()];
        let bare: String = code.split_whitespace().collect();
        assert_eq!(bare.matches(".settings.new_tab").count(), 1);
        assert!(bare.contains(".settings.new_tab.wallpaper_file"));
    }

    /// #42 follow-up: keep the default New Tab grid classic 2x4 at rest by showing the
    /// `+ Add shortcut` tile only while the Customize drawer is open.
    #[test]
    fn add_shortcut_tile_shows_only_when_drawer_is_open() {
        let default_source = TileSource::default();
        assert!(!shows_add_tile(false, default_source, false));
        assert!(!shows_add_tile(false, TileSource::Pinned, false));
        assert!(shows_add_tile(false, default_source, true));
        assert!(shows_add_tile(false, TileSource::Pinned, true));
        assert!(!shows_add_tile(false, TileSource::Off, true));
        assert!(!shows_add_tile(true, default_source, true));
    }

    /// #28: per-tab New Tab drafts survive focus moving to the other pane (whether a web page or
    /// another blank tab), clear on empty/submit, and prune tabs that closed or navigated away.
    #[test]
    fn drafts_keep_text_per_blank_tab_and_prune_navigated_or_closed_tabs() {
        let mut drafts = Drafts::default();
        let (a, b) = (TabId(1), TabId(2));
        drafts.set(a, "rust lang");
        drafts.set(b, "gpui");
        assert_eq!(drafts.get(a), Some("rust lang"));
        assert_eq!(drafts.get(b), Some("gpui"));
        // Setting empty text drops the entry.
        drafts.set(b, "");
        assert_eq!(drafts.get(b), None);
        // State has blank tab `a` and loaded web tab `c` (tab 3); `b` is gone.
        let mut state = state_with(vec![blank(1, false), loaded(3, "https://a.example/")]);
        drafts.set(TabId(3), "stale");
        drafts.prune(&state);
        assert_eq!(drafts.get(a), Some("rust lang"));
        assert_eq!(drafts.get(TabId(3)), None, "navigated tab pruned");
        assert_eq!(drafts.get(b), None, "closed tab pruned");
        // Clear on submit drops the draft.
        drafts.clear(a);
        assert_eq!(drafts.get(a), None);
        // Once `a` navigates, a draft recorded for it is pruned too.
        drafts.set(a, "typed");
        state.strip.tabs[0].url = Some(SiteUrl::parse("https://example.com/").unwrap());
        drafts.prune(&state);
        assert_eq!(drafts.get(a), None);
    }
}
