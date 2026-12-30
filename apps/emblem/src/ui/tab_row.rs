//! The tab row across the top of the window (`settings.tabs_position` = top), and the tab itself,
//! which the sidebar (`sidebar`) draws too, in its own `Look`s.
//!
//! - A pinned tab is its tile.
//! - Another tab is its tile and its title.
//! - The tile is the site's icon when the state has one for the tab's site (`BrowserState::icons`,
//!   drawn by GPUI from the PNG's bytes, one image per site: `IconImages`), else what stands for the
//!   site (`stand_in`): the globe for an address that is a number, `localhost` or a blank tab, the
//!   site's letter for a named host. In the sidebar the tile is round (P6 tuning).
//! - The selected tab shows its site (`site_identity::of`): the registrable domain in strong ink,
//!   the subdomain dimmed, and "Not secure" for a page that is not `https`.
//!
//! A tab that plays sound, or is muted, has a speaker between its tile and its title (`speaker`, #6):
//! a press mutes the tab or lets it be heard again. Not at the row's end, where the × comes up under
//! the pointer.
//!
//! A tab whose page had pop-ups blocked shows "⧉ N" beside its title (`blocked_popups::badge`).
//!
//! **Titlebar (P3c).** The window's titlebar is transparent: the traffic lights are drawn over the
//! window's top-left. The window puts the lights' room before the row, and what is left of the row
//! after the "+" is a drag area (`window::drag_area`) that moves the window.
//!
//! A click selects (`tab.select`), a middle click or the × closes (`tab.close`), dropping a tab
//! on another moves it there (`tab.move`), and + opens a tab (`tab.new`). Everything goes through
//! `Browser::ui`.
//!
//! The sidebar draws its pins and rows with the same `tab`, in the `Look`s `Pin` and `Side`, on veils
//! of the ink over the space's own sidebar (`tints`); this file's own row is the top strip.

use std::collections::HashMap;
use std::sync::Arc;

use crate::platform::sys::trampoline;
use emblem_domain::{BrowserState, IconKey, Life, Tab, site_identity};
use emblem_primitives::TabId;
use gpui::{
    AnyElement, App, Background, BoxShadow, Context, Div, Entity, FontWeight, Hsla, Image,
    ImageFormat, MouseButton, MouseDownEvent, ObjectFit, SharedString, Stateful, WeakEntity,
    Window, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::blocked_popups;
use crate::ui::icons::{Icon, icon};
use crate::ui::tab_drag;
use crate::ui::theme::Theme;
use crate::ui::window::{WindowView, drag_area};

/// The height of the row at the top.
pub const TOP_HEIGHT: f32 = 36.;

/// What the row shows of a tab's site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    /// The selected tab on a web page: the site's identity.
    Site {
        subdomain: String,
        registrable: String,
        not_secure: bool,
    },
    /// Its title (or what stands for one).
    Title(String),
}

/// What a reader tab's title starts with, so a page's own `h1` cannot pass as another site.
const READER_PREFIX: &str = "Reader: ";

/// The tile of a reader tab: a pilcrow.
const READER_TILE: &str = "\u{b6}";

/// The label of `tab`; `selected` shows the site. A tab the person named (`Tab::name`, Rename Tab…,
/// P3e) shows its name everywhere, the selected row of the top strip too (`[decided-by-agent]`:
/// the person chose the words, and that window's address field shows the page's address beside
/// it).
pub fn label(tab: &Tab, selected: bool) -> Label {
    if let Some(name) = tab.name.as_deref() {
        return Label::Title(name.to_owned());
    }
    if selected && let Some(url) = &tab.url {
        let id = site_identity::of(url);
        if !id.registrable.is_empty() {
            return Label::Site {
                subdomain: id.subdomain,
                registrable: id.registrable,
                not_secure: !id.secure,
            };
        }
    }
    let title = tab.title.trim();
    if !title.is_empty() {
        // A reader's title is the page's own words (a page can call itself anything, and the
        // address field shows `emblem://reader?tab=N`, not a site): "Reader: " says what it is.
        if tab.is_reader() {
            return Label::Title(format!("{READER_PREFIX}{title}"));
        }
        return Label::Title(title.to_owned());
    }
    match tab.url.as_ref().and_then(|u| u.host_str()) {
        Some(host) => Label::Title(host.to_owned()),
        None => Label::Title("New Tab".to_owned()),
    }
}

/// The first letter or digit of `tab`'s site, else of its title; `None` when it has neither.
fn letter_of(tab: &Tab) -> Option<String> {
    let site = tab
        .url
        .as_ref()
        .map(|u| site_identity::of(u).registrable)
        .unwrap_or_default();
    site.chars()
        .chain(tab.title.chars())
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
}

/// Is `host` a machine and not a name: an IP address (IPv4, or IPv6 with or without its brackets)
/// or `localhost` and what is under it (`app.localhost`)? The page's own title says nothing about
/// such a site, and its address's first character is a digit or a bracket: a letter for it
/// (the "1" of `127.0.0.1`) would stand for nothing. The new-tab page's tiles use the same rule
/// (P3e).
pub(crate) fn is_machine_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok()
}

/// What stands for a tab's site when there is no icon for it (or GPUI cannot decode it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stand {
    /// The globe glyph (`Icon::Globe`): a page that has no named site (an IP address, `localhost`, a
    /// blank tab) and has no letter to show either.
    Globe,
    /// A letter on a tile: the first letter or digit of a named site (else of the title), a
    /// pilcrow for a reader.
    Letter(String),
}

/// What stands for `tab`'s site without an icon. A reader tab (reading mode) has a pilcrow, so it is
/// not taken for the page it reads (whose tile is that page's letter, and whose title may be the
/// same). A blank tab and a machine (`is_machine_host`) have the globe; a named host has its letter
/// (its registrable domain's, else its title's), the globe again if it has no letter at all.
pub fn stand_in(tab: &Tab) -> Stand {
    if tab.is_reader() {
        return Stand::Letter(READER_TILE.to_owned());
    }
    let machine = match &tab.url {
        None => true,
        Some(url) => url.host_str().is_some_and(is_machine_host),
    };
    if machine {
        return Stand::Globe;
    }
    letter_of(tab).map_or(Stand::Globe, Stand::Letter)
}

/// The site icons as GPUI images, one per site, made once from the state's PNG bytes (GPUI
/// decodes an image once per image id, so a redraw costs nothing).
#[derive(Default)]
pub struct IconImages {
    images: HashMap<IconKey, Arc<Image>>,
}

impl IconImages {
    /// The image of `tab`'s site, if the state has an icon for it.
    pub fn of(&mut self, state: &BrowserState, tab: &Tab) -> Option<Arc<Image>> {
        let key = tab.url.as_ref().and_then(IconKey::of)?;
        let png = state.icons.get(&key)?;
        let image = self
            .images
            .entry(key)
            .and_modify(|cached| {
                if cached.bytes != png.bytes() {
                    *cached = Arc::new(Image::from_bytes(ImageFormat::Png, png.bytes().to_vec()));
                }
            })
            .or_insert_with(|| Arc::new(Image::from_bytes(ImageFormat::Png, png.bytes().to_vec())));
        Some(Arc::clone(image))
    }

    /// Forgets the images of sites the state has no icon for any more.
    pub fn prune(&mut self, state: &BrowserState) {
        if self.images.len() > state.icons.len() {
            self.images.retain(|key, _| state.icons.contains_key(key));
        }
    }
}

/// A tab being dragged.
#[derive(Debug, Clone)]
pub struct DraggedTab {
    pub id: TabId,
    pub title: SharedString,
    pub(super) theme: Theme,
    /// True when dragging a whole pair row (`pair_tab`), false for a plain row or a single half
    /// (`pair_half`): a whole pair row reorders and never breaks its pair to join another tab.
    pub(super) whole_pair: bool,
}

impl DraggedTab {
    /// What follows the pointer.
    pub(super) fn pill(&self) -> Div {
        div()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.tab_selected)
            .border_1()
            .border_color(self.theme.rule)
            .text_size(px(12.))
            .text_color(self.theme.ink)
            .child(div().truncate().child(self.title.clone()))
    }
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Outside its window the tab has a picture of its own (`tab_drag`).
        div().when(!tab_drag::floats(), |d| d.child(self.pill()))
    }
}

/// Runs a tab command from the row, then tells the window, which ends an edit in the field
/// (`WindowView::tab_clicked`). All of it is under the guard (R5; P6 review L11: `root.update` was
/// outside it), on top of `with_browser` that guards the command itself.
pub(super) fn run(
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    id: &'static str,
    params: Value,
    window: &mut Window,
    cx: &mut App,
) {
    trampoline::guard(|| {
        with_browser(browser, cx, |b, cx| b.ui(id, params, cx));
        let _gone = root.update(cx, |root, cx| {
            trampoline::guard(|| root.tab_clicked(window, cx));
        });
    });
}

/// `f` as an element hook (`on_mouse_down`, `on_drop`: what a row or the sidebar's new-tab row hands
/// GPUI) that cannot unwind into AppKit: a panic in it is caught and reported once (R5; P6 review
/// L11). `ui::guarded` is the same for a view's `cx.listener`; a row has no view of its own, so its
/// hooks take the window and the app, and this is their `guarded`.
pub(super) fn guard_hook<E: ?Sized>(
    f: impl Fn(&E, &mut Window, &mut App) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    move |event, window, cx| trampoline::guard(|| f(event, window, cx))
}

/// Whether any drag is in flight (`split_drop_zones` gates its own highlights on `d.id != target`).
pub(super) fn has_active_drag(cx: &App) -> bool {
    cx.has_active_drag()
}

/// The row across the top, for the state as it is now; `icons` keeps the site icons' images between
/// redraws.
pub fn tab_row(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
    root: WeakEntity<WindowView>,
    icons: &mut IconImages,
) -> AnyElement {
    let selected = state.strip.selected;
    icons.prune(state);
    let strip = &state.strip;
    let all: Vec<usize> = (0..strip.tabs.len()).collect();
    // With split view on, a pair is one tab of the strip (#28).
    let tabs: Vec<AnyElement> =
        crate::ui::split_view::rows(strip, state.settings.flags.split_view, &all)
            .into_iter()
            .filter_map(|row| match row {
                crate::ui::split_view::Row::Tab(index) => {
                    let t = strip.tabs.get(index)?;
                    let at = Place {
                        index,
                        selected: selected == Some(t.id),
                        look: Look::Top,
                        split_drop: false,
                        aside: false,
                    };
                    Some(tab(t, at, theme, icons.of(state, t), browser, &root))
                }
                crate::ui::split_view::Row::Pair { left, right } => {
                    let (l, r) = (strip.tabs.get(left)?, strip.tabs.get(right)?);
                    let at = PairPlace {
                        left,
                        right,
                        selected: selected.is_some_and(|s| s == l.id || s == r.id),
                        look: Look::Top,
                        axis: strip
                            .pair_of(l.id)
                            .map_or(emblem_domain::tabs::SplitAxis::Columns, |p| p.axis),
                    };
                    let favicons = (icons.of(state, l), icons.of(state, r));
                    Some(pair_tab((l, r), at, theme, favicons, browser, &root))
                }
            })
            .collect();
    let new_tab = {
        let (browser, root) = (browser.clone(), root.clone());
        div()
            .id("new-tab")
            .flex()
            .items_center()
            .justify_center()
            .size(px(26.))
            .flex_none()
            .rounded(px(6.))
            .text_color(theme.ink_dim)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_down(
                MouseButton::Left,
                guard_hook(move |_: &MouseDownEvent, window, cx| {
                    run(&browser, &root, "tab.new", json!({}), window, cx);
                }),
            )
            .child("+")
    };
    // The tabs shown aside while the `spaces` flag is off (`sidebar::aside`): the Agent Space's
    // after the person's, behind a "Agent" mark, whichever of the two is current.
    let (before, after) = match crate::ui::sidebar::aside(state) {
        None => (Vec::new(), Vec::new()),
        Some(aside) => {
            let parked = state.parked.get(&aside.space);
            let mark = div()
                .id("aside-mark")
                .flex()
                .flex_none()
                .items_center()
                .h_full()
                .px(px(4.))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.ink_dim)
                .gap(px(5.))
                .children(
                    aside
                        .marked
                        .then(|| crate::ui::mark::agent_mark(px(14.), theme.dark)),
                )
                .child(aside.heading.clone())
                .into_any_element();
            let tabs = aside.tabs.iter().enumerate().filter_map(|(index, id)| {
                let t = parked?.get(*id)?;
                let at = Place {
                    index,
                    selected: false,
                    look: Look::Top,
                    split_drop: false,
                    aside: true,
                };
                Some(tab(t, at, theme, icons.of(state, t), browser, &root))
            });
            match aside.place {
                crate::ui::sidebar::AsidePlace::After => {
                    (Vec::new(), std::iter::once(mark).chain(tabs).collect())
                }
                crate::ui::sidebar::AsidePlace::Before => {
                    let mut before: Vec<AnyElement> = tabs.collect();
                    before.push(mark);
                    (before, Vec::new())
                }
            }
        }
    };
    // A filler after the "+" that takes only what the tabs cannot: a tab grows by `TAB_GROW`
    // (1000), the filler by `FILLER_GROW` (1), so the filler gets the space only once every tab is
    // at its widest.
    let filler = grow_filler(drag_area().h_full().min_w(px(0.)));
    div()
        .id("tab-row")
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .p(px(5.))
        .bg(theme.chrome)
        .text_size(px(12.))
        .text_color(theme.ink)
        .flex_1()
        .min_w(px(0.))
        .h(px(TOP_HEIGHT))
        .overflow_hidden()
        .children(before)
        .children(tabs)
        .children(after)
        .child(new_tab)
        .child(filler)
        .into_any_element()
}

/// How a tab is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    /// In the strip along the top: a share of the strip's width.
    Top,
    /// A list row of the sidebar: its whole width, tile, title and ×.
    Side,
    /// A pinned tab of the sidebar: a tile that takes its share of a row of four.
    Pin,
}

impl Look {
    /// The height of the tab, in points.
    fn height(self) -> f32 {
        match self {
            Look::Top => 26.,
            Look::Side => SIDE_ROW_H,
            Look::Pin => PIN_H,
        }
    }

    /// The radius of its corners, in points: the sidebar's rows and tiles are pills (`PILL_R`).
    fn radius(self) -> f32 {
        match self {
            Look::Top => 6.,
            Look::Side | Look::Pin => PILL_R,
        }
    }
}

/// The height of a list row of the sidebar (36 since the P6 tuning, the reference's), and of a pinned
/// tile (a tile, not a row: 40).
pub(super) const SIDE_ROW_H: f32 = 36.;
pub(super) const PIN_H: f32 = 40.;

/// How a private tab is marked: the word "Private" after a row's title, a dot in the corner of a
/// pinned tile. The top strip has no mark (it never had one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Word,
    Dot,
}

pub(super) fn mark(t: &Tab, look: Look) -> Option<Mark> {
    match look {
        Look::Side if t.private => Some(Mark::Word),
        Look::Pin if t.private => Some(Mark::Dot),
        _ => None,
    }
}

/// The gap between a row's icon and its title.
pub(super) const CONTENT_GAP: f32 = 8.;
/// The padding at each side of a sidebar row's content, inside its ring (the ring's point and this
/// make 8 from the pill's edge to the icon, as the reference's row has).
pub(super) const SIDE_PAD_X: f32 = 7.;

/// The radius of a sidebar row's pill, and of a pinned tile (P6, decision 3).
pub(super) const PILL_R: f32 = 10.;

/// The grounds a tab is drawn on: the selected tab, one under the pointer, a tile resting. The strip
/// across the top keeps the chrome's greys. The sidebar's are **veils**: the theme's ink at a low
/// alpha laid over whatever the sidebar is (a neutral grey, or the gradient of a space's accent:
/// `theme::frame_colours`), so the selected row is a lighter pill on a dark sidebar and a slightly
/// darker one on a light sidebar, in every space's tint, with no colour of its own to keep in step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Tints {
    pub selected: Hsla,
    /// The foot of the selected pill: `selected` again, but for a raised pill (`Finish::raised`),
    /// which is lit from above.
    pub selected_foot: Hsla,
    pub hover: Hsla,
    pub tile: Hsla,
    /// The hairline around the selected pill (the top strip's selected tab has none: clear).
    pub ring: Hsla,
}

/// How much of the ink a sidebar row's veil is: the selected pill, the pill under the pointer
/// (fainter), a pinned tile at rest (fainter still), and the selected pill's hairline ring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Veils {
    pub selected: f32,
    pub hover: f32,
    pub rest: f32,
    pub ring: f32,
}

/// The selected pill's ring: one point (a hairline) of the ink at 12 %, in both appearances (the
/// reference's pill has a fine ring a little lighter than itself).
pub(super) const RING_VEIL: f32 = 0.12;

/// The veils for a dark or a light sidebar. Dark: ink is near white, so the pill is lighter (the
/// reference's selected row is about 16 % lighter than its sidebar); light: ink is near black and
/// the pill is a touch darker, as the sidebar's greys were before P6.
pub(super) const fn veils(dark: bool) -> Veils {
    if dark {
        Veils {
            selected: 0.16,
            hover: 0.08,
            rest: 0.05,
            ring: RING_VEIL,
        }
    } else {
        Veils {
            selected: 0.08,
            hover: 0.045,
            rest: 0.03,
            ring: RING_VEIL,
        }
    }
}

pub(super) fn tints(look: Look, theme: Theme) -> Tints {
    match look {
        Look::Top => Tints {
            selected: theme.tab_selected.into(),
            selected_foot: theme.tab_selected.into(),
            hover: theme.tab_hover.into(),
            tile: theme.tile.into(),
            ring: Hsla::default(),
        },
        Look::Side | Look::Pin => {
            let (ink, v) = (Hsla::from(theme.ink), veils(theme.dark));
            let flat = Tints {
                selected: ink.opacity(v.selected),
                selected_foot: ink.opacity(v.selected),
                hover: ink.opacity(v.hover),
                tile: ink.opacity(v.rest),
                ring: ink.opacity(v.ring),
            };
            if theme.finish.raised() {
                raised_pill(flat, theme)
            } else {
                flat
            }
        }
    }
}

/// `flat` with the raised window's selected pill: lit from above. Dark: a veil of the ink that is
/// stronger at the top. Light: near-white paper on the frame, with a fainter edge (its shadow draws
/// it). The hover pill and the resting tile stay as they are.
fn raised_pill(flat: Tints, theme: Theme) -> Tints {
    let ink = Hsla::from(theme.ink);
    let (from, to, ring) = if theme.dark {
        (ink.opacity(0.20), ink.opacity(0.14), 0.13)
    } else {
        (hsla(0., 0., 1., 0.96), hsla(0., 0., 1., 0.86), 0.06)
    };
    Tints {
        selected: from,
        selected_foot: to,
        ring: ink.opacity(ring),
        ..flat
    }
}

/// What the selected pill is filled with: one colour, or a raised pill's two.
fn selected_ground(tint: Tints) -> Background {
    if tint.selected == tint.selected_foot {
        return tint.selected.into();
    }
    linear_gradient(
        180.,
        linear_color_stop(tint.selected, 0.),
        linear_color_stop(tint.selected_foot, 1.),
    )
}

/// The shadow of the selected pill (`theme::pill_shadows`); the strip across the top has none.
fn selected_shadow(look: Look, theme: Theme) -> Vec<BoxShadow> {
    match look {
        Look::Top => Vec::new(),
        Look::Side | Look::Pin => crate::ui::theme::pill_shadows(theme.finish, theme.dark),
    }
}

/// The opacity of a sidebar row's close button, at rest and with the pointer on the row: only on
/// hover, the selected row's too (P6 tuning: the reference's selected row shows none at rest; plan
/// decision 3 had it on the selected row). The button is always laid out, so a row's text never
/// moves when it appears; a hover style raises it.
pub(super) const fn close_opacity() -> (f32, f32) {
    (0., 1.)
}

/// Does a row show its site (the registrable domain in strong ink, "Not secure") instead of its
/// title? Only the top strip's selected tab does; the sidebar's rows show titles (the address pill
/// of the toolbar says which site the page is).
pub(super) const fn shows_site(look: Look, selected: bool) -> bool {
    matches!(look, Look::Top) && selected
}

/// The side of the square a tab's icon or letter sits in: the sidebar's row 16 (the site icon at
/// 16 pt), a pinned tile 18 (its icon), the top strip 18 (26 pinned).
pub(super) const fn tile_size(look: Look, pinned: bool) -> f32 {
    match look {
        Look::Side => 16.,
        Look::Pin => 18.,
        Look::Top => {
            if pinned {
                26.
            } else {
                18.
            }
        }
    }
}

/// The side of the site's icon inside its square: 16 pt, 18 on a pinned tile.
pub(super) const fn icon_size(pinned: bool) -> f32 {
    if pinned { 18. } else { 16. }
}

/// The corner radius of a site icon and of the letter tile that stands for it in the top strip.
pub(super) const ICON_R: f32 = 4.;

/// The corner radius of a tab's icon of `size` points: half of it in the sidebar (a circle, the
/// reference's round favicon; the letter tile that stands for it is round too, so the two read as
/// one kind of thing), `ICON_R` in the top strip.
pub(super) fn icon_radius(look: Look, size: f32) -> f32 {
    match look {
        Look::Side | Look::Pin => size / 2.,
        Look::Top => ICON_R,
    }
}

/// The top strip's flex numbers. A tab grows by `TAB_GROW`, the drag filler after the "+" by
/// `FILLER_GROW`; so the tabs share the row first (the filler gets `1 / (1000 n + 1)` of it while a
/// tab can still grow, under a point), and once every tab is at `TAB_MAX_W` the filler, alone,
/// takes the rest. Not a filler of grow 0.0001 against tabs of 1: when the unfrozen grow factors
/// sum to less than 1 the free space is scaled by that sum, so a filler alone got a tenth of a
/// point, 0 pt wide, and the strip's empty tail did not move the window.
pub const TAB_GROW: f32 = 1000.;
pub const FILLER_GROW: f32 = 1.;
// The filler alone must be able to take all that is left, and the tabs must still come first.
/// A tab of the top strip grows by `TAB_GROW` (the wiring the strip's numbers are tested through).
fn grow_top_tab<E: Styled>(mut tab: E) -> E {
    tab.style().flex_grow = Some(TAB_GROW);
    tab
}

/// The drag filler after the "+" grows by `FILLER_GROW`.
fn grow_filler<E: Styled>(mut filler: E) -> E {
    filler.style().flex_grow = Some(FILLER_GROW);
    filler
}

const _: () = assert!(FILLER_GROW >= 1. && TAB_GROW >= 1000. * FILLER_GROW);
/// A top-strip tab's narrowest and widest.
const TAB_MIN_W: f32 = 60.;
const TAB_MAX_W: f32 = 220.;

/// Where a tab sits in the row, and how it is drawn.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub index: usize,
    pub selected: bool,
    pub look: Look,
    /// Whether this sidebar row should expose the 3-band split/reorder drop zones while another
    /// tab is being dragged over it (`split_view` flag on).
    pub split_drop: bool,
    /// A tab of the space the window shows aside while the `spaces` flag is off
    /// (`BrowserState::agent_aside`): it is clicked and closed as any tab (the engine enters its
    /// space, or closes it there), but never dragged nor dropped on: `index` is a position in
    /// its own strip, not in the one `tab.move` orders.
    pub aside: bool,
}

/// The tile of a tab that has no icon of its own (`stand_in`), `size` points on a side with corners
/// of `radius` (a circle in the sidebar, `ICON_R` in the top strip, the same as the site icon's, so
/// the two read as one kind of thing): the globe glyph, or a letter on the tile's `ground`.
pub(super) fn stand_tile(
    stand: Stand,
    size: f32,
    radius: f32,
    pinned: bool,
    ground: Hsla,
    (ink, dim): (gpui::Rgba, gpui::Rgba),
) -> AnyElement {
    let tile = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(radius));
    match stand {
        Stand::Globe => tile
            .child(icon(Icon::Globe, px(size), Hsla::from(dim)))
            .into_any_element(),
        Stand::Letter(letter) => tile
            .bg(ground)
            .text_size(px(if pinned { 11. } else { 10. }))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ink)
            .child(letter)
            .into_any_element(),
    }
}

/// The close button of a sidebar row: the close icon in a small rounded square that takes the hover
/// veil under the pointer. It is laid over the row's right end (absolute: it takes no room in the
/// row, so a title has the whole width at rest) and shown only while the pointer is on the row
/// (`close_opacity`, raised by the row's own hover group; the selected row's too); the row makes
/// room for it on hover (`row_pad_right`), so the title ends before it and nothing shows through. It
/// stops the press from selecting.
fn close_button(
    id: TabId,
    group: SharedString,
    theme: Theme,
    hover: Hsla,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let (browser, root) = (browser.clone(), root.clone());
    let (rest, raised) = close_opacity();
    div()
        .id(("close", id.0))
        .absolute()
        .right(px(SIDE_PAD_X))
        .top(px(CLOSE_TOP))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CLOSE_BOX))
        .rounded(px(ICON_R + 1.))
        .opacity(rest)
        .group_hover(group, move |s| s.opacity(raised))
        .hover(move |s| s.bg(hover))
        .on_mouse_down(
            MouseButton::Left,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                run(
                    &browser,
                    &root,
                    "tab.close",
                    json!({ "id": id.0 }),
                    window,
                    cx,
                );
            }),
        )
        .child(icon(
            Icon::Close,
            px(CLOSE_GLYPH),
            gpui::Hsla::from(theme.ink_dim),
        ))
        .into_any_element()
}

/// The close button's square and the glyph in it, in points.
const CLOSE_BOX: f32 = 18.;
const CLOSE_GLYPH: f32 = 10.;
/// The close button's distance from the top of the row's padding box: centred in it (the row's
/// height less its 1 pt ring on each side).
const CLOSE_TOP: f32 = (SIDE_ROW_H - 2. - CLOSE_BOX) / 2.;

/// The right padding of a sidebar row: the plain one at rest; with the pointer on it, room for the
/// close button laid over the row's end (its square and the gap to the content), so the title ends
/// before it.
const fn row_pad_right(hovered: bool) -> f32 {
    if hovered {
        SIDE_PAD_X + CLOSE_BOX + CONTENT_GAP
    } else {
        SIDE_PAD_X
    }
}

/// The speaker of `t` (#6): crossed out for a muted tab, whether it plays or not; the plain one while
/// its page plays; none for the others.
fn speaker_icon(t: &Tab) -> Option<Icon> {
    if t.muted {
        Some(Icon::SpeakerOff)
    } else {
        t.plays_sound().then_some(Icon::Speaker)
    }
}

/// The speaker's square and the glyph in it, in points.
const SPEAKER_BOX: f32 = 18.;
const SPEAKER_GLYPH: f32 = 12.;

/// The speaker of `t` as a button: a press runs `tab.mute`, and does not select the tab.
fn speaker(t: &Tab, hands: Hands<'_>) -> Option<Stateful<Div>> {
    let glyph = speaker_icon(t)?;
    let id = t.id;
    let (browser, root) = (hands.browser.clone(), hands.root.clone());
    let hover = hands.hover;
    Some(
        div()
            .id(("speaker", id.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(SPEAKER_BOX))
            .rounded(px(ICON_R + 1.))
            .hover(move |s| s.bg(hover))
            .on_mouse_down(
                MouseButton::Left,
                guard_hook(move |_: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    run(
                        &browser,
                        &root,
                        "tab.mute",
                        json!({ "id": id.0 }),
                        window,
                        cx,
                    );
                }),
            )
            .child(icon(
                glyph,
                px(SPEAKER_GLYPH),
                Hsla::from(hands.theme.ink_dim),
            )),
    )
}

/// The speaker in a row: its square reaches into the gaps beside it, so that the glyph is as far from
/// the tile and the title as they are from each other.
fn row_speaker(t: &Tab, hands: Hands<'_>) -> Option<Stateful<Div>> {
    let reach = (SPEAKER_BOX - SPEAKER_GLYPH) / 2.;
    speaker(t, hands).map(|s| s.mx(px(-reach)))
}

/// The speaker in the corner of a pinned tile, the one no dot is in.
fn pin_speaker(t: &Tab, hands: Hands<'_>) -> Option<Stateful<Div>> {
    speaker(t, hands).map(|s| s.absolute().right(px(1.)).bottom(px(1.)))
}

/// Is the tab drawn dimmed, as asleep: it has no web view and is not a tab that never has one for
/// a reason other than sleep? An internal page has no web view either, but the window draws it; a
/// blank tab has none until its first navigation (P6 F3: `Life::Record` with no address), and a
/// tab nobody put to sleep must not look asleep.
fn is_asleep(t: &Tab) -> bool {
    !t.life.has_view() && !matches!(t.life, Life::Active | Life::Internal) && !t.is_blank()
}

/// The tile of `t` in `look`: the site's icon (16 points, 18 pinned, inside the tile's square,
/// round in the sidebar), or what stands for the site (`stand_in`) when there is none or GPUI
/// cannot decode it.
fn tile(
    t: &Tab,
    look: Look,
    theme: Theme,
    favicon: Option<Arc<Image>>,
    ink: gpui::Rgba,
) -> AnyElement {
    let tint = tints(look, theme);
    let tile_size = tile_size(look, t.pinned);
    let inks = (ink, theme.ink_dim);
    let stand = stand_in(t);
    match favicon {
        // The icon, 16 points (18 pinned) inside the tile's square, round in the sidebar; what
        // stands for the site if GPUI cannot decode it.
        Some(image) => {
            let pinned = t.pinned;
            let side = icon_size(pinned);
            let (round, ground) = (icon_radius(look, tile_size), tint.tile);
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(tile_size))
                .child(
                    img(image)
                        .size(px(side))
                        .rounded(px(icon_radius(look, side)))
                        .object_fit(ObjectFit::Contain)
                        .with_fallback(move || {
                            stand_tile(stand.clone(), tile_size, round, pinned, ground, inks)
                        }),
                )
                .into_any_element()
        }
        None => stand_tile(
            stand,
            tile_size,
            icon_radius(look, tile_size),
            t.pinned,
            tint.tile,
            inks,
        ),
    }
}

pub(super) fn tab(
    t: &Tab,
    at: Place,
    theme: Theme,
    favicon: Option<Arc<Image>>,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let Place {
        index,
        selected,
        look,
        split_drop,
        aside,
    } = at;
    // No drop zones on a tab shown aside (`Place::aside`).
    let split_drop = split_drop && !aside;
    let id = t.id;
    let ink = if is_asleep(t) && !selected {
        theme.ink_dim
    } else {
        theme.ink
    };
    let tint = tints(look, theme);
    let tile = tile(t, look, theme, favicon, ink);
    let title: SharedString = match label(t, false) {
        Label::Title(s) | Label::Site { registrable: s, .. } => s.into(),
    };
    let (select, middle, drop) = (
        (browser.clone(), root.clone()),
        (browser.clone(), root.clone()),
        (browser.clone(), root.clone()),
    );
    let dragged = DraggedTab {
        id,
        title: title.clone(),
        theme,
        whole_pair: false,
    };
    // A pinned tile of the sidebar rests on a ground of its own, so it reads as a tile.
    let pin = look == Look::Pin;
    let hover = tint.hover;
    let side = matches!(look, Look::Side | Look::Pin);
    // A sidebar row (not a tile) has the close button laid over its end.
    let closes_over = look == Look::Side && !t.pinned;
    let hands = Hands {
        theme,
        hover,
        browser,
        root,
    };
    let group = SharedString::from(format!("tab-{}", id.0));
    let base = div()
        .id(("tab", id.0))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(CONTENT_GAP))
        .h(px(look.height()))
        .rounded(px(look.radius()))
        .text_color(ink)
        // The sidebar's pill has a hairline ring when selected; the border is there (clear) on every
        // sidebar row, so the content never moves by a point when a row is selected.
        .when(side, |d| {
            d.border_1().border_color(if selected {
                tint.ring
            } else {
                Hsla::transparent_black()
            })
        })
        .when(selected, |d| {
            d.bg(selected_ground(tint))
                .shadow(selected_shadow(look, theme))
        })
        .when(!selected && pin, |d| d.bg(tint.tile))
        // The hover style, once (GPUI keeps one): the pill under the pointer on a row that is not
        // selected, and, on a sidebar row (not a pinned tile: it has no close button), the room the
        // close button laid over its end needs.
        .when(!selected || closes_over, |d| {
            d.hover(move |s| {
                let s = if selected { s } else { s.bg(hover) };
                if closes_over {
                    s.pr(px(row_pad_right(true)))
                } else {
                    s
                }
            })
        })
        .when(!aside, |d| {
            d.drag_over::<DraggedTab>({
                let browser = browser.clone();
                move |s, d, _, cx| {
                    let joinable = split_drop
                        && !d.whole_pair
                        && crate::ui::split_view::can_join(
                            &browser.read(cx).state().strip,
                            d.id,
                            id,
                        );
                    if d.id == id || joinable {
                        s
                    } else {
                        s.bg(hover)
                    }
                }
            })
        })
        .on_mouse_down(
            MouseButton::Left,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                run(
                    &select.0,
                    &select.1,
                    "tab.select",
                    json!({ "id": id.0 }),
                    window,
                    cx,
                );
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                run(
                    &middle.0,
                    &middle.1,
                    "tab.close",
                    json!({ "id": id.0 }),
                    window,
                    cx,
                );
            }),
        )
        .when(!aside, |d| {
            // The drag's closure is `tab_drag::begin`, which only notes the drag and builds its view.
            d.on_drag(dragged, tab_drag::begin).on_drop(guard_hook(
                move |d: &DraggedTab, window, cx| {
                    if tab_drag::landed(&drop.0, &drop.1, d, index, window, cx) {
                        return;
                    }
                    let asked = crate::ui::split_view::drop_command(
                        &drop.0.read(cx).state().strip,
                        d.id,
                        crate::ui::split_view::Row::Tab(index),
                    );
                    if let Some((cmd, params)) = asked {
                        run(&drop.0, &drop.1, cmd, params, window, cx);
                    }
                },
            ))
        });
    if t.pinned {
        if pin {
            // A private tab keeps a mark in the corner of its tile.
            return base
                .relative()
                .flex_1()
                .min_w(px(0.))
                .justify_center()
                .child(tile)
                .when(mark(t, look) == Some(Mark::Dot), |d| {
                    d.child(private_dot(theme))
                })
                .children(crate::ui::capture::dot(t, theme))
                .children(pin_speaker(t, hands))
                .into_any_element();
        }
        return base
            .relative()
            .flex_none()
            .w(px(30.))
            .justify_center()
            .child(tile)
            .children(crate::ui::capture::dot(t, theme))
            // No room for a button beside a press that selects: the mark alone.
            .children(speaker_icon(t).map(|glyph| {
                div().absolute().right(px(0.)).bottom(px(0.)).child(icon(
                    glyph,
                    px(10.),
                    Hsla::from(theme.ink_dim),
                ))
            }))
            .into_any_element();
    }
    // The top strip keeps its "×"; the sidebar's rows have the close icon, shown on hover.
    let close = if side {
        close_button(id, group, theme, hover, browser, root)
    } else {
        let (browser, root) = (browser.clone(), root.clone());
        div()
            .id(("close", id.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(px(4.))
            .text_color(theme.ink_dim)
            .hover(|s| s.bg(hover))
            .on_mouse_down(
                MouseButton::Left,
                guard_hook(move |_: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    run(
                        &browser,
                        &root,
                        "tab.close",
                        json!({ "id": id.0 }),
                        window,
                        cx,
                    );
                }),
            )
            .child("\u{00d7}")
            .into_any_element()
    };
    let text = div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .gap(px(4.))
        .overflow_hidden()
        .whitespace_nowrap();
    let text = match label(t, shows_site(look, selected)) {
        Label::Site {
            subdomain,
            registrable,
            not_secure,
        } => text
            .when(!subdomain.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(theme.ink_dim)
                        .child(format!("{subdomain}.")),
                )
            })
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(registrable),
            )
            .when(not_secure, |d| {
                d.child(div().flex_none().text_color(theme.warn).child("Not secure"))
            }),
        Label::Title(title) => text.child(
            div()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(if side { 13. } else { 12. }))
                .child(title),
        ),
    };
    base.px(px(if look == Look::Side { SIDE_PAD_X } else { 6. }))
        .when(side, |d| d.w_full())
        .when(!side, |d| {
            grow_top_tab(d.flex_1().min_w(px(TAB_MIN_W)).max_w(px(TAB_MAX_W)))
        })
        .child(tile)
        .children(row_speaker(t, hands))
        .child(text)
        .when(mark(t, look) == Some(Mark::Word), |d| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(10.))
                    .text_color(theme.ink_dim)
                    .child("Private"),
            )
        })
        .children(blocked_popups::badge(t, theme))
        .children(crate::ui::capture::mark(t, theme))
        .child(close)
        .when(split_drop, |d| {
            d.child(split_drop_zones(
                id, index, look, theme, hover, browser, root,
            ))
        })
        .into_any_element()
}

/// The three vertical drop bands laid over a sidebar plain tab row while another tab is being
/// dragged and `split_view` is on (#28): top/bottom 25% reorder with a horizontal accent line,
/// middle 50% splits left or right with a tinted half.
fn split_drop_zones(
    target: TabId,
    index: usize,
    look: Look,
    theme: Theme,
    hover: Hsla,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    use crate::ui::split_view::{RowDropZone, edge_band_height};

    let edge_h = edge_band_height(look.height());
    let radius = look.radius();
    let accent = Hsla::from(theme.accent);
    let zone = |key: &'static str, zone: RowDropZone| {
        let (browser, root) = (browser.clone(), root.clone());
        div()
            .id((key, target.0))
            .on_drop(guard_hook(move |d: &DraggedTab, window, cx| {
                cx.stop_propagation();
                // A tab of another window only takes a place: it is not joined on the way.
                let place = index + usize::from(zone == RowDropZone::ReorderBelow);
                if tab_drag::landed(&browser, &root, d, place, window, cx) {
                    return;
                }
                let asked = {
                    let state = browser.read(cx).state();
                    crate::ui::split_view::tab_row_drop_command(
                        &state.strip,
                        state.settings.flags.split_view,
                        d.id,
                        d.whole_pair,
                        target,
                        index,
                        zone,
                    )
                };
                if let Some((cmd, params)) = asked {
                    run(&browser, &root, cmd, params, window, cx);
                }
            }))
    };
    let top = zone("tab-drop-top", RowDropZone::ReorderAbove)
        .w_full()
        .h(px(edge_h))
        .drag_over::<DraggedTab>(move |s, d, _, _| {
            if d.id == target {
                s
            } else {
                s.border_t_2().border_color(accent)
            }
        });
    let left = {
        let browser = browser.clone();
        zone("tab-drop-left", RowDropZone::JoinLeft)
            .flex_1()
            .h_full()
            .drag_over::<DraggedTab>(move |s, d, _, cx| {
                if d.whole_pair
                    || !crate::ui::split_view::can_join(
                        &browser.read(cx).state().strip,
                        d.id,
                        target,
                    )
                {
                    s
                } else {
                    s.bg(hover)
                        .border_1()
                        .border_color(accent)
                        .rounded_l(px(radius))
                }
            })
    };
    let right = {
        let browser = browser.clone();
        zone("tab-drop-right", RowDropZone::JoinRight)
            .flex_1()
            .h_full()
            .drag_over::<DraggedTab>(move |s, d, _, cx| {
                if d.whole_pair
                    || !crate::ui::split_view::can_join(
                        &browser.read(cx).state().strip,
                        d.id,
                        target,
                    )
                {
                    s
                } else {
                    s.bg(hover)
                        .border_1()
                        .border_color(accent)
                        .rounded_r(px(radius))
                }
            })
    };
    let bottom = zone("tab-drop-bottom", RowDropZone::ReorderBelow)
        .w_full()
        .h(px(edge_h))
        .drag_over::<DraggedTab>(move |s, d, _, _| {
            if d.id == target {
                s
            } else {
                s.border_b_2().border_color(accent)
            }
        });
    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .child(top)
        .child(
            div()
                .flex_1()
                .w_full()
                .flex()
                .flex_row()
                .child(left)
                .child(right),
        )
        .child(bottom)
        .into_any_element()
}

/// The mark of a private tab's tile in the sidebar: a small dot in its top right corner.
fn private_dot(theme: Theme) -> AnyElement {
    div()
        .absolute()
        .top(px(5.))
        .right(px(5.))
        .size(px(5.))
        .rounded_full()
        .bg(theme.ink_dim)
        .into_any_element()
}

/// Where a pair's row sits and how it is drawn (split view, #28): the strip positions of its two
/// pages, whether one of them is selected, the look.
#[derive(Debug, Clone, Copy)]
pub(super) struct PairPlace {
    pub left: usize,
    pub right: usize,
    pub selected: bool,
    pub look: Look,
    pub axis: emblem_domain::tabs::SplitAxis,
}

/// The text of `t` in a pair's row: its title, or what stands for one.
fn title_of(t: &Tab) -> String {
    match label(t, false) {
        Label::Title(s) | Label::Site { registrable: s, .. } => s,
    }
}

/// Closes both pages of a pair from its row: `split.closeBoth` when it is the pair on screen,
/// else each page (`tab.close`).
fn close_pair(
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    pair: (TabId, TabId),
    window: &mut Window,
    cx: &mut App,
) {
    let state = browser.read(cx).state();
    let on_screen = crate::ui::split_view::shown(&state.strip, state.settings.flags.split_view)
        .is_some_and(|s| s.pair.left == pair.0 && s.pair.right == pair.1);
    if on_screen {
        run(browser, root, "split.closeBoth", json!({}), window, cx);
    } else {
        for id in [pair.1, pair.0] {
            run(
                browser,
                root,
                "tab.close",
                json!({ "id": id.0 }),
                window,
                cx,
            );
        }
    }
}

/// What a button of a row draws and runs with.
#[derive(Clone, Copy)]
struct Hands<'a> {
    theme: Theme,
    hover: Hsla,
    browser: &'a Entity<Browser>,
    root: &'a WeakEntity<WindowView>,
}

/// A small square button of a sidebar pair row (a page's × or the row's "separate"): hidden at rest,
/// shown while the pointer is on `group` (`close_opacity`), its own hover ground. The press never
/// reaches the row (no select, no drag).
fn pair_button(
    key: (&'static str, u64),
    glyph: Icon,
    group: SharedString,
    command: (&'static str, Value),
    hands: Hands<'_>,
) -> AnyElement {
    let (browser, root) = (hands.browser.clone(), hands.root.clone());
    let (rest, raised) = close_opacity();
    let hover = hands.hover;
    div()
        .id(key)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CLOSE_BOX))
        .rounded(px(ICON_R + 1.))
        .opacity(rest)
        .group_hover(group, move |s| s.opacity(raised))
        .hover(move |s| s.bg(hover))
        .on_mouse_down(
            MouseButton::Left,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                run(&browser, &root, command.0, command.1.clone(), window, cx);
            }),
        )
        .child(icon(
            glyph,
            px(CLOSE_GLYPH),
            Hsla::from(hands.theme.ink_dim),
        ))
        .into_any_element()
}

/// One page of a sidebar pair row: its tile and title, selected by a press on it (a drag still
/// starts from it — onto its partner to swap the pair, or onto another row to move the whole
/// pair), and its own × that closes that page only; the other page stays open as a plain tab (the
/// engine takes the pair apart).
fn pair_half(
    t: &Tab,
    partner: TabId,
    row: crate::ui::split_view::Row,
    look: Look,
    favicon: Option<Arc<Image>>,
    ink: gpui::Rgba,
    hands: Hands<'_>,
) -> AnyElement {
    let id = t.id;
    let group = SharedString::from(format!("pair-half-{}", id.0));
    let select = (hands.browser.clone(), hands.root.clone());
    let drop = (hands.browser.clone(), hands.root.clone());
    let hover = hands.hover;
    let dragged = DraggedTab {
        id,
        title: title_of(t).into(),
        theme: hands.theme,
        whole_pair: false,
    };
    div()
        .id(("pair-half", id.0))
        .group(group.clone())
        .flex()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .items_center()
        .gap(px(6.))
        .drag_over::<DraggedTab>(move |s, d, _, _| {
            if d.id == partner {
                s.rounded(px(ICON_R + 1.)).bg(hover)
            } else {
                s
            }
        })
        .on_mouse_down(
            MouseButton::Left,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                run(
                    &select.0,
                    &select.1,
                    "tab.select",
                    json!({ "id": id.0 }),
                    window,
                    cx,
                );
            }),
        )
        // The drag's closure is `tab_drag::begin`, which only notes the drag and builds its view.
        .on_drag(dragged, tab_drag::begin)
        .on_drop(guard_hook(move |d: &DraggedTab, window, cx| {
            cx.stop_propagation();
            if tab_drag::landed(&drop.0, &drop.1, d, row.first(), window, cx) {
                return;
            }
            let asked = crate::ui::split_view::pair_half_drop_command(
                &drop.0.read(cx).state().strip,
                d.id,
                id,
                row,
            );
            if let Some((cmd, params)) = asked {
                run(&drop.0, &drop.1, cmd, params, window, cx);
            }
        }))
        .child(tile(t, look, hands.theme, favicon, ink))
        .children(row_speaker(t, hands))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(13.))
                .child(title_of(t)),
        )
        .children(crate::ui::capture::mark(t, hands.theme))
        .child(pair_button(
            ("close-page", id.0),
            Icon::Close,
            group,
            ("tab.close", json!({ "id": id.0 })),
            hands,
        ))
        .into_any_element()
}

/// A pair drawn as one row (split view, #28). In the sidebar: each page is its own half (a press
/// selects that page, its × closes that page only) and a "separate" button at the row's end takes
/// the pair apart, both pages kept (`split.separate {tab}`). In the top strip: both tiles and
/// "Left | Right", truncated, a click selecting the page used last (`split_view::pair_click_target`)
/// and the × closing both. Either way a middle click closes both, dragging the row moves the pair (one `tab.move` of its left page, which the engine moves
/// with its partner), and a tab dropped on it lands beside the pair, never between its pages.
pub(super) fn pair_tab(
    (l, r): (&Tab, &Tab),
    at: PairPlace,
    theme: Theme,
    favicons: (Option<Arc<Image>>, Option<Arc<Image>>),
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let PairPlace {
        left,
        right,
        selected,
        look,
        axis,
    } = at;
    let row = crate::ui::split_view::Row::Pair { left, right };
    let ids = (l.id, r.id);
    let asleep = is_asleep(l) && is_asleep(r);
    let ink = if asleep && !selected {
        theme.ink_dim
    } else {
        theme.ink
    };
    let tint = tints(look, theme);
    let hover = tint.hover;
    let side = look == Look::Side;
    let hands = Hands {
        theme,
        hover,
        browser,
        root,
    };
    let title: SharedString = crate::ui::split_view::pair_label(&title_of(l), &title_of(r)).into();
    let target = crate::ui::split_view::pair_click_target(l, r);
    let group = SharedString::from(format!("pair-{}", l.id.0));
    let (select, middle, drop) = (
        (browser.clone(), root.clone()),
        (browser.clone(), root.clone()),
        (browser.clone(), root.clone()),
    );
    let dragged = DraggedTab {
        id: l.id,
        title: title.clone(),
        theme,
        whole_pair: true,
    };
    let close = {
        let (browser, root) = (browser.clone(), root.clone());
        div()
            .id(("close-pair", l.id.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(if side { CLOSE_BOX } else { 16. }))
            .rounded(px(if side { ICON_R + 1. } else { 4. }))
            .text_color(theme.ink_dim)
            .when(side, |d| {
                let (rest, raised) = close_opacity();
                d.absolute()
                    .right(px(SIDE_PAD_X))
                    .top(px(CLOSE_TOP))
                    .opacity(rest)
                    .group_hover(group.clone(), move |s| s.opacity(raised))
            })
            .hover(move |s| s.bg(hover))
            .on_mouse_down(
                MouseButton::Left,
                guard_hook(move |_: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    close_pair(&browser, &root, ids, window, cx);
                }),
            )
            .child(if side {
                icon(Icon::Close, px(CLOSE_GLYPH), Hsla::from(theme.ink_dim)).into_any_element()
            } else {
                "\u{00d7}".into_any_element()
            })
    };
    div()
        .id(("pair", l.id.0))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(CONTENT_GAP))
        .h(px(look.height()))
        .rounded(px(look.radius()))
        .text_color(ink)
        .when(side, |d| {
            d.border_1().border_color(if selected {
                tint.ring
            } else {
                Hsla::transparent_black()
            })
        })
        .when(selected, |d| {
            d.bg(selected_ground(tint))
                .shadow(selected_shadow(look, theme))
        })
        .hover(move |s| if selected { s } else { s.bg(hover) })
        .drag_over::<DraggedTab>(move |s, d, _, _| {
            if d.id == ids.0 || d.id == ids.1 {
                s
            } else {
                s.bg(hover)
            }
        })
        // The top strip's row selects the page used last; in the sidebar each half selects its own.
        .when(!side, |d| {
            d.on_mouse_down(
                MouseButton::Left,
                guard_hook(move |_: &MouseDownEvent, window, cx| {
                    run(
                        &select.0,
                        &select.1,
                        "tab.select",
                        json!({ "id": target.0 }),
                        window,
                        cx,
                    );
                }),
            )
        })
        .on_mouse_down(
            MouseButton::Middle,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                close_pair(&middle.0, &middle.1, ids, window, cx);
            }),
        )
        // The drag's closure is `tab_drag::begin`, which only notes the drag and builds its view.
        .on_drag(dragged, tab_drag::begin)
        .on_drop(guard_hook(move |d: &DraggedTab, window, cx| {
            if tab_drag::landed(&drop.0, &drop.1, d, row.first(), window, cx) {
                return;
            }
            let asked =
                crate::ui::split_view::drop_command(&drop.0.read(cx).state().strip, d.id, row);
            if let Some((id, params)) = asked {
                run(&drop.0, &drop.1, id, params, window, cx);
            }
        }))
        .px(px(if side { SIDE_PAD_X } else { 6. }))
        .when(side, |d| d.w_full())
        .when(!side, |d| {
            grow_top_tab(d.flex_1().min_w(px(TAB_MIN_W)).max_w(px(TAB_MAX_W)))
        })
        .when(side, |d| {
            d.child(pair_half(
                l,
                r.id,
                row,
                look,
                favicons.0.clone(),
                ink,
                hands,
            ))
            .child(
                div()
                    .flex_none()
                    .w(px(if axis == emblem_domain::tabs::SplitAxis::Rows {
                        10.
                    } else {
                        1.
                    }))
                    .h(px(if axis == emblem_domain::tabs::SplitAxis::Rows {
                        1.5
                    } else {
                        14.
                    }))
                    .bg(theme.ink_dim)
                    .opacity(0.35),
            )
            .child(pair_half(
                r,
                l.id,
                row,
                look,
                favicons.1.clone(),
                ink,
                hands,
            ))
            .child(pair_button(
                ("unsplit", l.id.0),
                Icon::Unsplit,
                group.clone(),
                ("split.separate", json!({ "tab": l.id.0 })),
                hands,
            ))
        })
        .when(!side, |d| {
            d.child(tile(l, look, theme, favicons.0.clone(), ink))
                .children(row_speaker(l, hands))
                .child(tile(r, look, theme, favicons.1.clone(), ink))
                .children(row_speaker(r, hands))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .child(title),
                        ),
                )
                .child(close)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{Finish, measure::chrome};
    use emblem_primitives::{Millis, SiteUrl};

    /// H1: the strip's empty tail is a drag area only if it has a width. In a flex row, when the
    /// unfrozen items' grow factors sum to less than 1 the free space is scaled by that sum (CSS
    /// flexbox, and Taffy 0.15.0, probed): once the tabs are frozen at their widest the filler is
    /// alone, and with a grow of 0.0001 it got about 0.1 pt, which rounds to nothing. So the
    /// filler's grow is at least 1, and the tabs' is far larger so that they still share the row
    /// first.
    #[test]
    fn the_strips_empty_tail_has_a_width_once_the_tabs_are_at_their_widest() {
        // (`FILLER_GROW >= 1` and the tabs' lead are also a compile-time assertion beside them.)
        // The numbers the WindowServer test of emblem-sys-mac (`tests/window.rs`, `strip`) lays
        // out in a real window: change them together.
        assert_eq!(
            (TAB_GROW, FILLER_GROW, TAB_MIN_W, TAB_MAX_W),
            (1000., 1., 60., 220.)
        );
    }

    fn tab_at(url: Option<&str>, title: &str) -> Tab {
        let mut t = Tab::new(TabId(1), Millis(0));
        t.url = url.map(|u| SiteUrl::parse(u).unwrap());
        t.title = title.to_owned();
        t
    }

    #[test]
    fn a_reader_tab_has_the_article_title_and_a_pilcrow_tile() {
        let reader = tab_at(Some("emblem://reader?tab=4"), "The Quiet Lighthouse");
        // Selected, it shows its title (it has no site: its address is the window's), not
        // `reader`.
        assert_eq!(
            label(&reader, true),
            Label::Title("Reader: The Quiet Lighthouse".to_owned())
        );
        assert_eq!(
            label(&reader, false),
            Label::Title("Reader: The Quiet Lighthouse".to_owned())
        );
        // A page cannot make its reader read as a site or as another tab.
        let spoof = tab_at(Some("emblem://reader?tab=4"), "github.com");
        assert_eq!(
            label(&spoof, false),
            Label::Title("Reader: github.com".to_owned())
        );
        // The page it reads is not prefixed.
        let page = tab_at(Some("https://harbor.example/a"), "The Quiet Lighthouse");
        assert_eq!(
            label(&page, false),
            Label::Title("The Quiet Lighthouse".to_owned())
        );
        // The page it reads has its own letter, the reader has the pilcrow.
        assert_eq!(stand_in(&reader), Stand::Letter("\u{b6}".to_owned()));
        let page = tab_at(Some("https://harbor.example/a"), "The Quiet Lighthouse");
        assert_eq!(stand_in(&page), Stand::Letter("H".to_owned()));
        // A settings page is not a reader.
        assert_ne!(
            stand_in(&tab_at(Some("emblem://settings"), "Settings")),
            Stand::Letter("\u{b6}".to_owned())
        );
    }

    #[test]
    fn the_selected_tab_shows_its_site() {
        let t = tab_at(Some("http://docs.example.co.uk/a"), "Docs");
        assert_eq!(
            label(&t, true),
            Label::Site {
                subdomain: "docs".to_owned(),
                registrable: "example.co.uk".to_owned(),
                not_secure: true,
            }
        );
        let secure = tab_at(Some("https://example.com/"), "Example");
        assert_eq!(
            label(&secure, true),
            Label::Site {
                subdomain: String::new(),
                registrable: "example.com".to_owned(),
                not_secure: false,
            }
        );
        // Other tabs show their title, or their host, or "New Tab".
        assert_eq!(label(&t, false), Label::Title("Docs".to_owned()));
        assert_eq!(
            label(&tab_at(Some("https://example.com/"), " "), false),
            Label::Title("example.com".to_owned())
        );
        assert_eq!(
            label(&tab_at(None, ""), true),
            Label::Title("New Tab".to_owned())
        );
    }

    /// P3e: a tab the person named shows its name, in every row and selected or not (the drag
    /// ghost and the sidebar rows go through `label` too); a blank tab named keeps its name.
    /// (Mutation: the name looked at after the site.)
    #[test]
    fn a_named_tab_shows_its_name_everywhere() {
        let mut t = tab_at(Some("https://example.com/"), "Example");
        t.name = Some("Work".to_owned());
        assert_eq!(label(&t, true), Label::Title("Work".to_owned()));
        assert_eq!(label(&t, false), Label::Title("Work".to_owned()));
        let mut blank = tab_at(None, "");
        blank.name = Some("Later".to_owned());
        assert_eq!(label(&blank, false), Label::Title("Later".to_owned()));
        // The drag ghost uses the label too.
        let source = include_str!("tab_row.rs");
        assert!(source.contains("let title: SharedString = match label(t, false) {"));
    }

    #[test]
    fn icons_are_made_once_per_site_and_forgotten_with_it() {
        let mut state = BrowserState::default();
        let key = IconKey::of(&SiteUrl::parse("https://a.test/").unwrap()).unwrap();
        state
            .icons
            .insert(key.clone(), emblem_testkit::png_1x1().unwrap());
        let mut images = IconImages::default();
        let one = tab_at(Some("https://a.test/x"), "A");
        let two = tab_at(Some("https://a.test/y"), "A again");
        let first = images.of(&state, &one).unwrap();
        assert_eq!(first.bytes, emblem_testkit::PNG_1X1);
        // The same site, the same image (GPUI decodes it once).
        assert!(Arc::ptr_eq(&first, &images.of(&state, &two).unwrap()));
        // Another port is another site; a blank tab has none: the letter tile.
        assert!(
            images
                .of(&state, &tab_at(Some("https://a.test:8443/"), ""))
                .is_none()
        );
        assert!(images.of(&state, &tab_at(None, "")).is_none());
        // The state forgets the icon: so does the cache.
        state.icons.clear();
        images.prune(&state);
        assert!(images.images.is_empty());
        assert!(images.of(&state, &one).is_none());
    }

    /// L7c: the strip's tabs and its filler are given the numbers the WindowServer layout check
    /// proves (a literal 1 in either place would give the filler the tabs' share again).
    #[test]
    fn the_strips_tabs_and_filler_are_wired_to_their_grow_numbers() {
        let mut tab = grow_top_tab(div());
        assert_eq!(tab.style().flex_grow, Some(TAB_GROW));
        let mut filler = grow_filler(div());
        assert_eq!(filler.style().flex_grow, Some(FILLER_GROW));
    }

    /// L4: the mark of a private tab is what `tab()` draws, so it is tested where it is decided.
    #[test]
    fn a_private_tab_keeps_its_mark_in_the_sidebar_and_only_there() {
        let mut t = tab_at(Some("https://a.test/"), "A");
        assert_eq!(mark(&t, Look::Side), None);
        assert_eq!(mark(&t, Look::Pin), None);
        t.private = true;
        assert_eq!(mark(&t, Look::Side), Some(Mark::Word));
        assert_eq!(mark(&t, Look::Pin), Some(Mark::Dot));
        assert_eq!(mark(&t, Look::Top), None);
    }

    /// P6 decision 3: the sidebar's pill is a veil of the theme's ink (so it follows the sidebar's
    /// tint); the strip across the top keeps the chrome's own greys.
    #[test]
    fn the_sidebar_is_drawn_on_veils_of_the_ink_and_the_strip_on_its_greys() {
        for dark in [false, true] {
            let theme = Theme::new(dark);
            let ink = Hsla::from(theme.ink);
            let v = veils(dark);
            for look in [Look::Side, Look::Pin] {
                let t = tints(look, theme);
                assert_eq!(t.selected, ink.opacity(v.selected), "dark {dark}");
                assert_eq!(t.hover, ink.opacity(v.hover), "dark {dark}");
                assert_eq!(t.tile, ink.opacity(v.rest), "dark {dark}");
                assert_eq!(t.ring, ink.opacity(v.ring), "dark {dark}");
            }
            let top = tints(Look::Top, theme);
            assert_eq!(
                (top.selected, top.hover, top.tile),
                (
                    theme.tab_selected.into(),
                    theme.tab_hover.into(),
                    theme.tile.into()
                )
            );
            // The strip's tab has no ring.
            assert_eq!(top.ring.a, 0.);
        }
    }

    /// The selected row is the strongest pill, the pointer's a fainter one, a pinned tile at rest
    /// the faintest, and all of them are there (not clear), in both appearances.
    #[test]
    fn the_selected_pill_is_stronger_than_the_hover_pill_and_both_than_a_resting_tile() {
        for dark in [false, true] {
            let v = veils(dark);
            assert!(v.selected > v.hover, "dark {dark}");
            assert!(v.hover > v.rest, "dark {dark}");
            assert!(v.rest > 0. && v.selected < 0.5, "dark {dark}");
        }
        // The dark sidebar's pill is the reference's: about 16 % lighter.
        assert!((veils(true).selected - 0.16).abs() < 1e-6);
        assert_eq!(PILL_R, 10.);
        assert_eq!(Look::Side.radius(), 10.);
        assert_eq!(Look::Pin.radius(), 10.);
        // The strip's tab is not a pill.
        assert_eq!(Look::Top.radius(), 6.);
        // A row is 36 points high (the reference's, P6 tuning; it was 32), a pinned tile 40: the
        // list maths hold (`sidebar::ROW_PITCH`).
        assert_eq!((SIDE_ROW_H, PIN_H), (36., 40.));
        assert_eq!(Look::Side.height(), SIDE_ROW_H);
        assert_eq!(Look::Pin.height(), PIN_H);
    }

    /// The selected pill has a hairline ring of the ink at about 12 %: fainter than the pill's own
    /// veil would be as a fill (it is a line, not a ground), but there in both appearances; the row
    /// has the border laid out (clear) when it is not selected, so nothing moves.
    #[test]
    fn the_selected_pill_has_a_hairline_ring_of_about_twelve_percent_ink() {
        for dark in [false, true] {
            let v = veils(dark);
            assert!((v.ring - 0.12).abs() < 1e-6, "dark {dark}");
            let theme = Theme::new(dark);
            for look in [Look::Side, Look::Pin] {
                let ring = tints(look, theme).ring;
                assert!((ring.a - 0.12).abs() < 1e-6, "dark {dark}");
            }
        }
        // The row draws it: a one-point border on every sidebar row (clear when not selected, so the
        // content keeps its place), the ring's colour when it is.
        let source = include_str!("tab_row.rs");
        let row = &source[source.find("pub(super) fn tab(").unwrap()..];
        let row = &row[..row.find("if t.pinned {").unwrap()];
        assert!(row.contains(".when(side, |d| {"), "{row}");
        assert!(
            row.contains("d.border_1().border_color(if selected {"),
            "{row}"
        );
        assert!(row.contains("tint.ring"), "{row}");
        assert!(row.contains("Hsla::transparent_black()"), "{row}");
    }

    /// Each finish with each accent.
    fn looks() -> Vec<(Finish, u8)> {
        crate::ui::theme::measure::finishes()
            .into_iter()
            .flat_map(|finish| (0..8).map(move |accent| (finish, accent)))
            .collect()
    }

    /// The selected pill is one flat veil with no shadow in Classic; in a raised window it is lit
    /// from above and has a shadow. The strip across the top never is, and the other pills are the
    /// same in every style.
    #[test]
    fn the_selected_pill_is_raised_only_in_a_raised_window() {
        for dark in [false, true] {
            let flat = tints(Look::Side, Theme::new(dark));
            assert_eq!(flat.selected, flat.selected_foot);
            for (finish, accent) in looks() {
                let theme = chrome(dark, finish, accent);
                for look in [Look::Side, Look::Pin] {
                    let tint = tints(look, theme);
                    assert_eq!((tint.hover, tint.tile), (flat.hover, flat.tile));
                    assert_eq!(tint.selected != tint.selected_foot, finish.raised());
                    assert_eq!(selected_shadow(look, theme).is_empty(), !finish.raised());
                    if !finish.raised() {
                        assert_eq!(tint, flat);
                    }
                }
                let strip = tints(Look::Top, theme);
                assert_eq!(strip.selected, strip.selected_foot);
                assert!(selected_shadow(Look::Top, theme).is_empty());
            }
        }
    }

    /// The text of a row stays readable on its pill in every space's tint: the ink on the selected
    /// pill over the sidebar's top and bottom, for all eight accents in both appearances, is at
    /// least 4.5 : 1 (the veil changes the ground the ink sits on, so the contrast is checked here
    /// and not assumed from the sidebar's).
    #[test]
    fn the_ink_is_readable_on_the_pill_over_every_accents_sidebar() {
        use crate::ui::theme::measure::{contrast, over};
        for dark in [false, true] {
            for (finish, accent) in looks() {
                let theme = chrome(dark, finish, accent);
                let pill = tints(Look::Side, theme);
                let frame = crate::ui::theme::frame_colours(accent, dark, finish);
                for ground in [frame.sidebar_top, frame.sidebar_bottom] {
                    for veil in [pill.selected, pill.selected_foot, pill.hover, pill.tile] {
                        let ratio = contrast(theme.ink.into(), over(veil, ground));
                        assert!(
                            ratio >= 4.5,
                            "{finish:?}, accent {accent}, dark {dark}: ink on its pill is {ratio:.2}:1"
                        );
                    }
                }
            }
        }
    }

    /// P6 review L1: the muted ink (the `+ New Tab` row's label and plus, a sleeping tab's title, the
    /// "…" of the bar) sits on the hover pill too: at least 3:1 over both stops of all eight accents
    /// in both appearances, and in the light one 4.5:1 as everywhere else (it was 2.8:1).
    #[test]
    fn the_muted_ink_is_readable_on_the_hover_pill_over_every_accents_sidebar() {
        use crate::ui::theme::measure::{contrast, over};
        for dark in [false, true] {
            for (finish, accent) in looks() {
                let theme = chrome(dark, finish, accent);
                let hover = tints(Look::Side, theme).hover;
                let frame = crate::ui::theme::frame_colours(accent, dark, finish);
                for ground in [frame.sidebar_top, frame.sidebar_bottom] {
                    let ratio = contrast(theme.ink_dim.into(), over(hover, ground));
                    let least = if dark { 3. } else { 4.5 };
                    assert!(
                        ratio >= least,
                        "{finish:?}, accent {accent}, dark {dark}: muted ink on the hover pill is {ratio:.2}:1"
                    );
                }
            }
        }
    }

    /// P6 tuning: the close button shows under the pointer and nowhere else (the selected row's
    /// too: the reference shows none at rest).
    #[test]
    fn the_close_button_shows_on_hover_only_the_selected_row_included() {
        // (at rest, with the pointer on the row): the same for every row, selected or not.
        assert_eq!(close_opacity(), (0., 1.));
        // The row builds the button from these numbers, through its hover group (source: a row
        // cannot be drawn in a test).
        let button = squashed_fn("fn close_button(", "/// The close button's square");
        assert!(button.contains("close_opacity()"), "{button}");
        assert!(!button.contains("selected"), "{button}");
        assert!(button.contains(".opacity(rest)"), "{button}");
        assert!(button.contains(".group_hover(group,"), "{button}");
        assert!(button.contains("Icon::Close"), "{button}");
        assert!(button.contains("cx.stop_propagation()"), "{button}");
        assert!(button.contains("\"tab.close\""), "{button}");
        // The sidebar's rows use it, the strip keeps its ×.
        let row = squashed_fn("pub(super) fn tab(", "/// The mark of a private tab's tile");
        assert!(row.contains("close_button(id,group,theme,hover,browser,root)"));
    }

    /// #6: which speaker a tab has, and that it is a button of its own, before the title: the × comes
    /// up at the row's end under the pointer, and a press meant for the speaker would close the tab.
    #[test]
    fn a_tab_that_plays_or_is_muted_has_a_speaker_before_its_title() {
        let mut t = tab_at(Some("https://a.example/"), "A");
        assert_eq!(speaker_icon(&t), None);
        t.hold.audio = true;
        assert_eq!(speaker_icon(&t), Some(Icon::Speaker));
        t.muted = true;
        assert_eq!(speaker_icon(&t), Some(Icon::SpeakerOff));
        // It stopped, and is only kept awake for a while: muted it still says so, else nothing.
        t.hold.quiet = Some(emblem_primitives::ReplyId(1));
        assert_eq!(speaker_icon(&t), Some(Icon::SpeakerOff));
        t.muted = false;
        assert_eq!(speaker_icon(&t), None);

        let button = squashed_fn("fn speaker(", "/// The speaker in a row");
        assert!(button.contains("cx.stop_propagation()"), "{button}");
        assert!(button.contains("\"tab.mute\""), "{button}");
        let row = squashed_fn("pub(super) fn tab(", "/// The mark of a private tab's tile");
        assert!(row.contains(".child(tile).children(row_speaker(t,hands)).child(text)"));
    }

    /// P6 tuning ruling: a long title uses the whole row at rest (it was cut 26 pt early because the
    /// hidden close button kept its room), and the close button is laid over the row's right end
    /// only while the pointer is on it. The button is absolute (it takes no room in the flex row),
    /// and the row makes room for it on hover only, by its right padding: the title is cut short
    /// then, so nothing shows through or under the button.
    #[test]
    fn the_close_button_overlays_the_row_on_hover_and_the_title_has_the_whole_width_at_rest() {
        // At rest: the plain padding. On hover: the button's square and its gap to the content more.
        assert_eq!(row_pad_right(false), SIDE_PAD_X);
        assert_eq!(row_pad_right(true), SIDE_PAD_X + CLOSE_BOX + CONTENT_GAP);
        assert_eq!(
            CLOSE_BOX + CONTENT_GAP,
            26.,
            "the 26 pt that were lost at rest"
        );
        // The button sits where the padding was, centred in the row's height (its border inside).
        assert_eq!(CLOSE_TOP, (SIDE_ROW_H - 2. - CLOSE_BOX) / 2.);
        let button = squashed_fn("fn close_button(", "/// The close button's square");
        assert!(button.contains(".absolute()"), "{button}");
        assert!(button.contains(".right(px(SIDE_PAD_X))"), "{button}");
        assert!(button.contains(".top(px(CLOSE_TOP))"), "{button}");
        // The row: ONE hover style (GPUI refuses two), which makes the room on hover for a sidebar row
        // that has a close button, and the plain padding at rest.
        let row = squashed_fn("pub(super) fn tab(", "/// The mark of a private tab's tile");
        assert_eq!(row.matches(".hover(").count(), 2, "{row}");
        assert!(row.contains("s.pr(px(row_pad_right(true)))"), "{row}");
        assert!(
            row.contains("base.px(px(iflook==Look::Side{SIDE_PAD_X}else{6.}))"),
            "{row}"
        );
        // The close button is a child of the row like any other, but laid out by position: the
        // title's container is `flex_1` and the button is not in its way at rest.
        assert!(row.contains(".child(close)"), "{row}");
    }

    /// The text of a function of this file with its whitespace gone (so that `cargo fmt` cannot make an
    /// assertion fail), from `from` to `to`: the production half only.
    fn squashed_fn(from: &str, to: &str) -> String {
        let source = include_str!("tab_row.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let at = production
            .find(from)
            .unwrap_or_else(|| panic!("`{from}` is not in tab_row.rs"));
        let rest = &production[at..];
        rest[..rest.find(to).unwrap_or(rest.len())]
            .split_whitespace()
            .collect()
    }

    /// P6 review L11: the closures the rows and the sidebar hand to GPUI (a press that selects or
    /// closes, a middle click, a drop, the new-tab row) are guarded like the foot's and the field's
    /// listeners (R5: GPUI's macOS layer does not catch a panic, and one that unwinds out of a hook
    /// aborts the process). They are not `cx.listener`s (a row has no view of its own), so the guard
    /// is `guard_hook`, a `trampoline::guard` around the closure; and `run`, which they all forward to,
    /// is under the guard in whole (`root.update` was outside it). This scan holds both files to it:
    /// every element hook is handed `guard_hook(`; the drag's closure only builds the drag's view from
    /// a clone (it has no body to guard: `trampoline::guard` returns a default and a view has none).
    #[test]
    fn every_hook_of_the_rows_and_the_sidebar_is_guarded() {
        const HOOKS: [&str; 8] = [
            ".on_mouse_down(",
            ".on_mouse_up(",
            ".on_mouse_move(",
            ".on_click(",
            ".on_drop(",
            ".on_scroll_wheel(",
            ".on_scroll(",
            ".on_hover(",
        ];
        let mut found = 0;
        for (name, source) in [
            ("tab_row.rs", include_str!("tab_row.rs")),
            ("sidebar.rs", include_str!("sidebar.rs")),
        ] {
            let production = &source[..source.find("#[cfg(test)]").unwrap()];
            let line = |at: usize| production[..at].matches('\n').count() + 1;
            for hook in HOOKS {
                for (at, _) in production.match_indices(hook) {
                    found += 1;
                    let rest = production[at + hook.len()..].trim_start();
                    let rest = [
                        "MouseButton::Left,",
                        "MouseButton::Middle,",
                        "MouseButton::Right,",
                        "MouseButton::Navigate(NavigationDirection::Back),",
                        "MouseButton::Navigate(NavigationDirection::Forward),",
                    ]
                    .iter()
                    .find_map(|b| rest.strip_prefix(b))
                    .unwrap_or(rest)
                    .trim_start();
                    assert!(
                        rest.starts_with("guard_hook("),
                        "{name}:{}: `{hook}` is not handed `guard_hook(`",
                        line(at)
                    );
                }
            }
            // The hooks that are not: the drag builds its view from a clone, and says so (a tab's
            // row, a split pair's row, and a split pair's half, #28).
            let drags = production.matches(".on_drag(").count();
            assert!(
                drags <= 3 * usize::from(name == "tab_row.rs"),
                "{name}: {drags} drags"
            );
        }
        // The scan found them: the strip's new tab, a row's select, middle click, drop, its close
        // button, the strip's ×, the sidebar's new-tab row.
        assert!(found >= 7, "only {found} hooks found");
        // `run` is under the guard in whole, and `guard_hook` is a `trampoline::guard`.
        let run = squashed_fn("pub(super) fn run(", "/// The row across the top");
        assert!(run.contains("trampoline::guard(||{"), "{run}");
        assert!(
            run.find("trampoline::guard(||{").unwrap() < run.find("with_browser(").unwrap(),
            "{run}"
        );
        let hook = squashed_fn("pub(super) fn guard_hook", "/// The row across the top");
        assert!(
            hook.contains("trampoline::guard(||f(event,window,cx))"),
            "{hook}"
        );
    }

    /// P6 integration seam 1: a blank tab is `Life::Record` with no address and no view (F3), and
    /// it is not asleep: nothing put it to sleep, there is nothing to wake. A tab with an address
    /// and no view (restored, asleep or crashed) is the dimmed one; a page with a view and an
    /// internal page are not.
    #[test]
    fn a_blank_tab_is_not_drawn_as_asleep() {
        let blank = tab_at(None, "");
        assert!(blank.is_blank(), "the tab is a blank one");
        assert!(!is_asleep(&blank), "a blank tab has nothing to wake");
        for life in [
            Life::Record,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
        ] {
            let mut t = tab_at(Some("https://a.example/"), "A");
            t.life = life;
            assert!(is_asleep(&t), "{life:?} with an address and no view");
        }
        for life in [Life::Active, Life::Background, Life::Internal] {
            let mut t = tab_at(Some("https://a.example/"), "A");
            t.life = life;
            assert!(!is_asleep(&t), "{life:?}");
        }
    }

    /// P6 review L13: `tab()` hands the label `shows_site(look, selected)` (not `selected`: the site's
    /// identity would come back into the sidebar's rows), and a private tab's mark is what it draws,
    /// the word "Private" in a row and the dot on a pinned tile, each only where `mark` says so.
    #[test]
    fn the_row_is_drawn_from_shows_site_and_the_private_mark() {
        let row = squashed_fn("pub(super) fn tab(", "/// The mark of a private tab's tile");
        assert!(row.contains("label(t,shows_site(look,selected))"), "{row}");
        // The dimming is `is_asleep`'s (a blank tab is not asleep), not a formula of its own.
        assert!(row.contains("is_asleep(t)&&!selected"), "{row}");
        assert!(!row.contains("label(t,selected)"), "{row}");
        let word = row
            .find(".when(mark(t,look)==Some(Mark::Word),")
            .expect("the Private word");
        assert!(row[word..].contains(".child(\"Private\")"), "{row}");
        let dot = row
            .find(".when(mark(t,look)==Some(Mark::Dot),")
            .expect("the private dot");
        assert!(row[dot..].contains("private_dot(theme)"), "{row}");
        // The mark is only drawn once per place: the word in a row, the dot on a pinned tile.
        assert_eq!(row.matches("Mark::Word").count(), 1);
        assert_eq!(row.matches("Mark::Dot").count(), 1);
    }

    /// The sidebar's rows show titles; only the top strip's selected tab shows its site.
    #[test]
    fn a_sidebar_row_shows_its_title_and_only_the_strips_selected_tab_its_site() {
        assert!(shows_site(Look::Top, true));
        assert!(!shows_site(Look::Top, false));
        assert!(!shows_site(Look::Side, true));
        assert!(!shows_site(Look::Side, false));
        assert!(!shows_site(Look::Pin, true));
    }

    /// The site's icon is 16 pt (18 on a pinned tile), and the tile around it fits.
    #[test]
    fn the_icon_is_16_points_and_the_tile_around_it_fits() {
        assert_eq!(icon_size(false), 16.);
        assert_eq!(icon_size(true), 18.);
        // The combinations that exist: a list row is never pinned, a pinned tile always is.
        for (look, pinned) in [
            (Look::Side, false),
            (Look::Pin, true),
            (Look::Top, false),
            (Look::Top, true),
        ] {
            assert!(
                tile_size(look, pinned) >= icon_size(pinned),
                "{look:?} pinned {pinned}"
            );
        }
        assert_eq!(tile_size(Look::Side, false), 16.);
        assert_eq!(tile_size(Look::Pin, true), 18.);
        assert_eq!(ICON_R, 4.);
    }

    /// P6 tuning: the sidebar's icon, and the tile that stands for it, are circles (the radius is
    /// half the side, so the corners meet); the strip across the top keeps its rounded squares.
    #[test]
    fn the_sidebars_icons_are_round_and_the_strips_are_rounded_squares() {
        for (look, pinned) in [(Look::Side, false), (Look::Pin, true)] {
            let side = icon_size(pinned);
            assert_eq!(icon_radius(look, side), side / 2., "{look:?}");
            let tile = tile_size(look, pinned);
            assert_eq!(icon_radius(look, tile), tile / 2., "{look:?}");
        }
        assert_eq!(icon_radius(Look::Side, 16.), 8.);
        assert_eq!(icon_radius(Look::Top, 18.), ICON_R);
        assert_eq!(icon_radius(Look::Top, 26.), ICON_R);
        // The row builds both through it, and the favicon is clipped by it.
        let source = include_str!("tab_row.rs");
        let row = &source[source.find("fn tile(").unwrap()..];
        let row = &row[..row.find("pub(super) fn tab(").unwrap()];
        assert!(
            row.contains(".rounded(px(icon_radius(look, side)))"),
            "{row}"
        );
        assert!(row.contains("icon_radius(look, tile_size)"), "{row}");
        assert!(row.contains("stand_tile("), "{row}");
    }

    #[test]
    fn a_named_host_has_its_letter() {
        assert_eq!(
            stand_in(&tab_at(Some("https://www.rust-lang.org/"), "Rust")),
            Stand::Letter("R".to_owned())
        );
        assert_eq!(
            stand_in(&tab_at(Some("https://docs.example.co.uk/a"), "Docs")),
            Stand::Letter("E".to_owned())
        );
        // A name whose first character is a digit is still a name: its letter is that digit.
        assert_eq!(
            stand_in(&tab_at(Some("https://1password.com/"), "")),
            Stand::Letter("1".to_owned())
        );
        // A single-label name (an intranet host) is a name too.
        assert_eq!(
            stand_in(&tab_at(Some("http://myserver/"), "My server")),
            Stand::Letter("M".to_owned())
        );
        // A page of no host (a settings page) takes its title's letter, as it always did.
        assert_eq!(
            stand_in(&tab_at(Some("emblem://settings"), "émile")),
            Stand::Letter("É".to_owned())
        );
        assert_eq!(
            stand_in(&tab_at(Some("emblem://settings"), "Settings")),
            Stand::Letter("S".to_owned())
        );
    }

    /// P6 tuning: the loopback page showed a "1" for `127.0.0.1`. An address that is a number,
    /// `localhost` and what is under it, and a blank tab show the globe, whatever the page's title.
    #[test]
    fn an_address_that_is_a_number_localhost_and_a_blank_tab_have_the_globe() {
        for url in [
            "http://127.0.0.1:18781/",
            "http://127.0.0.1/",
            "http://10.0.0.7/admin",
            "https://192.168.1.1/",
            "http://[::1]:8080/",
            "http://[2001:db8::1]/",
            "http://localhost:3000/",
            "http://LOCALHOST./",
            "http://app.localhost/",
            // The URL parser turns other spellings of an IPv4 address into the dotted quad.
            "http://2130706433/",
            "http://0x7f.1/",
        ] {
            for title in ["", "Emblem loopback page", "1 apple", "Login"] {
                assert_eq!(
                    stand_in(&tab_at(Some(url), title)),
                    Stand::Globe,
                    "{url} {title:?}"
                );
            }
        }
        // No address at all: the blank tab.
        assert_eq!(stand_in(&tab_at(None, "")), Stand::Globe);
        assert_eq!(stand_in(&tab_at(None, "New Tab")), Stand::Globe);
        // A page that has no host and no letter either.
        assert_eq!(stand_in(&tab_at(Some("about:blank"), "")), Stand::Globe);
        assert_eq!(stand_in(&tab_at(Some("about:blank"), "  ")), Stand::Globe);
        // A name that merely looks like localhost is a name.
        assert_eq!(
            stand_in(&tab_at(Some("https://localhost.example/"), "")),
            Stand::Letter("L".to_owned())
        );
        assert_eq!(
            stand_in(&tab_at(Some("https://notlocalhost.com/"), "")),
            Stand::Letter("N".to_owned())
        );
        // A reader keeps its pilcrow, whatever the page it reads is.
        assert_eq!(
            stand_in(&tab_at(Some("emblem://reader?tab=4"), "Read")),
            Stand::Letter("\u{b6}".to_owned())
        );
    }

    /// The row's tile is what `stand_in` says (source: a row cannot be drawn in a test), and a
    /// letter is never the first character of an address that is a number.
    #[test]
    fn the_tile_is_drawn_from_the_stand_in_and_a_digit_of_an_address_is_never_a_letter() {
        let source = include_str!("tab_row.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let row = &production[production.find("fn tile(").unwrap()..];
        assert!(row.contains("let stand = stand_in(t);"), "{row}");
        assert!(production.contains("let tile = tile(t, look, theme, favicon, ink);"));
        assert!(
            !production.contains("letter_tile"),
            "the old square tile is gone"
        );
        assert!(production.contains("Icon::Globe"));
        // For every machine host, no letter (nor a digit) can come out whatever the title.
        for url in ["http://127.0.0.1/", "http://[::1]/", "http://localhost/"] {
            let tab = tab_at(Some(url), "9 lives");
            assert!(
                !matches!(stand_in(&tab), Stand::Letter(_)),
                "{url}: {:?}",
                stand_in(&tab)
            );
        }
    }
}
