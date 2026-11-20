//! The tab row across the top of the window (`settings.tabs_position` = top), and the tab itself,
//! which the sidebar (`sidebar`) draws too, in its own `Look`s.
//!
//! - A pinned tab is its tile.
//! - Another tab is its tile and its title.
//! - The tile is the site's icon when the state has one for the tab's site (`BrowserState::icons`,
//!   drawn by GPUI from the PNG's bytes, one image per site: `IconImages`), else the site's
//!   letter.
//! - The selected tab shows its site (`site_identity::of`): the registrable domain in strong ink,
//!   the subdomain dimmed, and "Not secure" for a page that is not `https`.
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
//! The sidebar draws its pins and rows with the same `tab`, in the `Look`s `Pin` and `Side`, on the
//! sidebar's own greys (`theme.side_*`); this file's own row is the top strip.

use std::collections::HashMap;
use std::sync::Arc;

use emblem_domain::{BrowserState, IconKey, Life, Tab, site_identity};
use emblem_primitives::TabId;
use emblem_sys_mac::trampoline;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, Hsla, Image, ImageFormat,
    MouseButton, ObjectFit, SharedString, WeakEntity, Window, div, img, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::blocked_popups;
use crate::ui::icons::{Icon, icon};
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

/// The label of `tab`; `selected` shows the site.
pub fn label(tab: &Tab, selected: bool) -> Label {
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

/// The letter of `tab`'s tile: the first letter or digit of its site, else of its title. A reader
/// tab (reading mode) has a pilcrow, so it is not taken for the page it reads (whose tile is that
/// page's letter, and whose title may be the same).
pub fn letter(tab: &Tab) -> String {
    if tab.is_reader() {
        return READER_TILE.to_owned();
    }
    let site = tab
        .url
        .as_ref()
        .map(|u| site_identity::of(u).registrable)
        .unwrap_or_default();
    site.chars()
        .chain(tab.title.chars())
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "\u{2022}".to_owned(), |c| c.to_uppercase().collect())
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
    theme: Theme,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.theme.tab_selected)
            .border_1()
            .border_color(self.theme.rule)
            .text_size(px(12.))
            .text_color(self.theme.ink)
            .child(self.title.clone())
    }
}

/// Runs a tab command from the row (R5: under `with_browser`), then tells the window, which ends
/// an edit in the field (`WindowView::tab_clicked`).
pub(super) fn run(
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    id: &'static str,
    params: Value,
    window: &mut Window,
    cx: &mut App,
) {
    with_browser(browser, cx, |b, cx| b.ui(id, params, cx));
    let _gone = root.update(cx, |root, cx| {
        trampoline::guard(|| root.tab_clicked(window, cx));
    });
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
    let tabs: Vec<AnyElement> = state
        .strip
        .tabs
        .iter()
        .enumerate()
        .map(|(index, t)| {
            let at = Place {
                index,
                selected: selected == Some(t.id),
                look: Look::Top,
            };
            tab(t, at, theme, icons.of(state, t), browser, &root)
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
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                run(&browser, &root, "tab.new", json!({}), window, cx);
            })
            .child("+")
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
        .children(tabs)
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

/// The height of a list row of the sidebar, and of a pinned tile.
pub(super) const SIDE_ROW_H: f32 = 32.;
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
    pub hover: Hsla,
    pub tile: Hsla,
}

/// How much of the ink a sidebar row's veil is: the selected pill, the pill under the pointer
/// (fainter), and a pinned tile at rest (fainter still).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Veils {
    pub selected: f32,
    pub hover: f32,
    pub rest: f32,
}

/// The veils for a dark or a light sidebar. Dark: ink is near white, so the pill is lighter (the
/// reference's selected row is about 16 % lighter than its sidebar); light: ink is near black and
/// the pill is a touch darker, as the sidebar's greys were before P6 (`side_selected` on `frame`).
pub(super) const fn veils(dark: bool) -> Veils {
    if dark {
        Veils {
            selected: 0.16,
            hover: 0.08,
            rest: 0.05,
        }
    } else {
        Veils {
            selected: 0.08,
            hover: 0.045,
            rest: 0.03,
        }
    }
}

pub(super) fn tints(look: Look, theme: Theme) -> Tints {
    match look {
        Look::Top => Tints {
            selected: theme.tab_selected.into(),
            hover: theme.tab_hover.into(),
            tile: theme.tile.into(),
        },
        Look::Side | Look::Pin => {
            let (ink, v) = (Hsla::from(theme.ink), veils(theme.dark));
            Tints {
                selected: ink.opacity(v.selected),
                hover: ink.opacity(v.hover),
                tile: ink.opacity(v.rest),
            }
        }
    }
}

/// The opacity of a sidebar row's close button, at rest and with the pointer on the row (P6,
/// decision 3: "a close button only on hover and on the selected row"). The button is always laid
/// out, so a row's text never moves when it appears; a hover style raises it.
pub(super) const fn close_opacity(selected: bool) -> (f32, f32) {
    if selected { (1., 1.) } else { (0., 1.) }
}

/// Does a row show its site (the registrable domain in strong ink, "Not secure") instead of its
/// title? Only the top strip's selected tab does; the sidebar's rows show titles (the address pill
/// of the toolbar says which site the page is).
pub(super) const fn shows_site(look: Look, selected: bool) -> bool {
    matches!(look, Look::Top) && selected
}

/// The side of the square a tab's icon or letter sits in: the sidebar's row 16 (the site icon at
/// 16 pt), a pinned tile 26, the top strip 18 (26 pinned).
pub(super) const fn tile_size(look: Look, pinned: bool) -> f32 {
    match look {
        Look::Side => 16.,
        Look::Pin => 26.,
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

/// The corner radius of a site icon and of the letter tile that stands for it.
pub(super) const ICON_R: f32 = 4.;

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
}

/// The tile of a tab: its site's `letter` on a rounded square of `size` points (the corners are
/// `ICON_R`, the same as the site icon's, so the two read as one kind of thing).
pub(super) fn letter_tile(
    letter: String,
    size: f32,
    pinned: bool,
    ground: Hsla,
    ink: gpui::Rgba,
) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(ICON_R))
        .bg(ground)
        .text_size(px(if pinned { 12. } else { 10. }))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(letter)
        .into_any_element()
}

/// The close button of a sidebar row: the close icon in a small rounded square that takes the hover
/// veil under the pointer. It is shown on the selected row and while the pointer is on the row
/// (`close_opacity`, raised by the row's own hover group), and it stops the press from selecting.
fn close_button(
    id: TabId,
    group: SharedString,
    selected: bool,
    theme: Theme,
    hover: Hsla,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let (browser, root) = (browser.clone(), root.clone());
    let (rest, raised) = close_opacity(selected);
    div()
        .id(("close", id.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CLOSE_BOX))
        .rounded(px(ICON_R + 1.))
        .opacity(rest)
        .group_hover(group, move |s| s.opacity(raised))
        .hover(move |s| s.bg(hover))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            run(
                &browser,
                &root,
                "tab.close",
                json!({ "id": id.0 }),
                window,
                cx,
            );
        })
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
    } = at;
    let id = t.id;
    // An internal page has no web view either, but it is never asleep: the window draws it.
    let asleep = !t.life.has_view() && !matches!(t.life, Life::Active | Life::Internal);
    let ink = if asleep && !selected {
        theme.ink_dim
    } else {
        theme.ink
    };
    let tint = tints(look, theme);
    let tile_size = tile_size(look, t.pinned);
    let tile = match favicon {
        // The icon, 16 points (18 pinned) inside the tile's square, its corners rounded; the
        // letter if GPUI cannot decode it.
        Some(image) => {
            let (pinned, initial) = (t.pinned, letter(t));
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(tile_size))
                .child(
                    img(image)
                        .size(px(icon_size(pinned)))
                        .rounded(px(ICON_R))
                        .object_fit(ObjectFit::Contain)
                        .with_fallback(move || {
                            letter_tile(initial.clone(), tile_size, pinned, tint.tile, ink)
                        }),
                )
                .into_any_element()
        }
        None => letter_tile(letter(t), tile_size, t.pinned, tint.tile, ink),
    };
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
    };
    // A pinned tile of the sidebar rests on a ground of its own, so it reads as a tile.
    let pin = look == Look::Pin;
    let hover = tint.hover;
    let group = SharedString::from(format!("tab-{}", id.0));
    let base = div()
        .id(("tab", id.0))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(look.height()))
        .rounded(px(look.radius()))
        .text_color(ink)
        .when(selected, |d| d.bg(tint.selected))
        .when(!selected, |d| {
            d.when(pin, |d| d.bg(tint.tile)).hover(|s| s.bg(hover))
        })
        .drag_over::<DraggedTab>(move |s, _, _, _| s.bg(hover))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            run(
                &select.0,
                &select.1,
                "tab.select",
                json!({ "id": id.0 }),
                window,
                cx,
            );
        })
        .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
            run(
                &middle.0,
                &middle.1,
                "tab.close",
                json!({ "id": id.0 }),
                window,
                cx,
            );
        })
        .on_drag(dragged, |d: &DraggedTab, _, _, cx| cx.new(|_| d.clone()))
        .on_drop(move |d: &DraggedTab, window, cx| {
            if d.id != id {
                let params = json!({ "id": d.id.0, "to": index });
                run(&drop.0, &drop.1, "tab.move", params, window, cx);
            }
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
                .into_any_element();
        }
        return base
            .flex_none()
            .w(px(30.))
            .justify_center()
            .child(tile)
            .into_any_element();
    }
    let side = matches!(look, Look::Side | Look::Pin);
    // The top strip keeps its "×"; the sidebar's rows have the close icon, shown on the selected
    // row and on hover.
    let close = if side {
        close_button(id, group, selected, theme, hover, browser, root)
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
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                run(
                    &browser,
                    &root,
                    "tab.close",
                    json!({ "id": id.0 }),
                    window,
                    cx,
                );
            })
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
    base.px(px(if look == Look::Side { 10. } else { 6. }))
        .when(side, |d| d.w_full())
        .when(!side, |d| {
            grow_top_tab(d.flex_1().min_w(px(TAB_MIN_W)).max_w(px(TAB_MAX_W)))
        })
        .child(tile)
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
        .child(close)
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

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(letter(&reader), "\u{b6}");
        let page = tab_at(Some("https://harbor.example/a"), "The Quiet Lighthouse");
        assert_eq!(letter(&page), "H");
        // A settings page is not a reader.
        assert_ne!(
            letter(&tab_at(Some("emblem://settings"), "Settings")),
            "\u{b6}"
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
        // A row keeps its height: the list maths hold (`sidebar::ROW_PITCH`).
        assert_eq!((SIDE_ROW_H, PIN_H), (32., 40.));
        assert_eq!(Look::Side.height(), SIDE_ROW_H);
        assert_eq!(Look::Pin.height(), PIN_H);
    }

    /// The text of a row stays readable on its pill in every space's tint: the ink on the selected
    /// pill over the sidebar's top and bottom, for all eight accents in both appearances, is at
    /// least 4.5 : 1 (the veil changes the ground the ink sits on, so the contrast is checked here
    /// and not assumed from the sidebar's).
    #[test]
    fn the_ink_is_readable_on_the_pill_over_every_accents_sidebar() {
        fn over(veil: Hsla, base: Hsla) -> gpui::Rgba {
            let (v, b) = (gpui::Rgba::from(veil), gpui::Rgba::from(base));
            let mix = |top: f32, under: f32| top * v.a + under * (1. - v.a);
            gpui::Rgba {
                r: mix(v.r, b.r),
                g: mix(v.g, b.g),
                b: mix(v.b, b.b),
                a: 1.,
            }
        }
        fn luminance(c: gpui::Rgba) -> f32 {
            let linear = |c: f32| {
                if c <= 0.040_45 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        }
        let contrast = |a: gpui::Rgba, b: gpui::Rgba| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for dark in [false, true] {
            let theme = Theme::new(dark);
            let pill = tints(Look::Side, theme);
            for accent in 0..8 {
                let frame = crate::ui::theme::frame_colours(accent, dark);
                for ground in [frame.sidebar_top, frame.sidebar_bottom] {
                    for veil in [pill.selected, pill.hover, pill.tile] {
                        let seen = over(veil, ground);
                        let ratio = contrast(theme.ink, seen);
                        assert!(
                            ratio >= 4.5,
                            "accent {accent}, dark {dark}: ink on its pill is {ratio:.2}:1"
                        );
                    }
                }
            }
        }
    }

    /// P6 decision 3: the close button shows on the selected row and under the pointer, and
    /// nowhere else; it is always laid out, so the title never moves when it appears.
    #[test]
    fn the_close_button_shows_on_the_selected_row_and_on_hover_only() {
        // (at rest, with the pointer on the row)
        assert_eq!(close_opacity(true), (1., 1.));
        assert_eq!(close_opacity(false), (0., 1.));
        // The row builds the button from these numbers, through its hover group (source: a row
        // cannot be drawn in a test).
        let source = include_str!("tab_row.rs");
        let button = &source[source.find("fn close_button(").unwrap()..];
        let button = &button[..button.find("/// The close button's square").unwrap()];
        assert!(button.contains("close_opacity(selected)"), "{button}");
        assert!(button.contains(".opacity(rest)"), "{button}");
        assert!(button.contains(".group_hover(group,"), "{button}");
        assert!(button.contains("Icon::Close"), "{button}");
        assert!(button.contains("cx.stop_propagation()"), "{button}");
        assert!(button.contains("\"tab.close\""), "{button}");
        // The sidebar's rows use it, the strip keeps its ×.
        let row = &source[source.find("pub(super) fn tab(").unwrap()..];
        assert!(row.contains("close_button(id, group, selected, theme, hover, browser, root)"));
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

    /// The site's icon is 16 pt (18 on a pinned tile), its corners are rounded 4, and so are those
    /// of the letter that stands for it.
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
        assert_eq!(ICON_R, 4.);
    }

    #[test]
    fn a_tile_has_the_sites_letter() {
        assert_eq!(
            letter(&tab_at(Some("https://www.rust-lang.org/"), "Rust")),
            "R"
        );
        assert_eq!(letter(&tab_at(None, "émile")), "É");
        assert_eq!(letter(&tab_at(None, "  ")), "\u{2022}");
    }
}
