//! The tab row, at the top of the window or down its left side (`settings.tabs_position`).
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
//! window's top-left. At the top the window puts the lights' room before the row, and what is left
//! of the row after the "+" is a drag area (`window::drag_area`) that moves the window. On the left
//! the row fills the sidebar's rect under the window's traffic row, on the frame colour the card
//! sits on.
//!
//! A click selects (`tab.select`), a middle click or the × closes (`tab.close`), dropping a tab
//! on another moves it there (`tab.move`), and + opens a tab (`tab.new`). Everything goes through
//! `Browser::ui`.

use std::collections::HashMap;
use std::sync::Arc;

use emblem_blueprint::TabsPosition;
use emblem_domain::{BrowserState, IconKey, Life, Tab, site_identity};
use emblem_primitives::TabId;
use emblem_sys_mac::trampoline;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, Image, ImageFormat, MouseButton,
    ObjectFit, SharedString, WeakEntity, Window, div, img, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::blocked_popups;
use crate::ui::theme::Theme;
use crate::ui::window::{WindowView, drag_area};

/// The height of the row at the top (the column on the left has the width of the sidebar's rect).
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
fn run(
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

/// The row, for the state as it is now; `icons` keeps the site icons' images between redraws.
pub fn tab_row(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
    root: WeakEntity<WindowView>,
    icons: &mut IconImages,
) -> AnyElement {
    let vertical = state.settings.tabs_position == TabsPosition::Left;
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
                vertical,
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
    let row = div()
        .id("tab-row")
        .flex()
        .gap(px(4.))
        .p(px(5.))
        .bg(theme.chrome)
        .text_size(px(12.))
        .text_color(theme.ink);
    if vertical {
        // The window gives the column its width (the sidebar's rect) and what is left below its
        // traffic row; it lies on the frame, beside the page's card, which has its own edge.
        row.flex_col()
            .w_full()
            .flex_1()
            .min_h(px(0.))
            .bg(theme.frame)
            .overflow_y_scroll()
            .children(tabs)
            .child(new_tab)
            .into_any_element()
    } else {
        // A filler after the "+" that takes only what the tabs cannot use (see `TAB_GROW`).
        let mut filler = drag_area().h_full().min_w(px(0.));
        filler.style().flex_grow = Some(FILLER_GROW);
        row.flex_row()
            .items_center()
            .flex_1()
            .min_w(px(0.))
            .h(px(TOP_HEIGHT))
            .overflow_hidden()
            .children(tabs)
            .child(new_tab)
            .child(filler)
            .into_any_element()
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
const _: () = assert!(FILLER_GROW >= 1. && TAB_GROW >= 1000. * FILLER_GROW);
/// A top-strip tab's narrowest and widest.
const TAB_MIN_W: f32 = 60.;
const TAB_MAX_W: f32 = 220.;

/// Where a tab sits in the row.
#[derive(Debug, Clone, Copy)]
struct Place {
    index: usize,
    selected: bool,
    vertical: bool,
}

/// The tile of a tab: its site's `letter` on a rounded square of `size` points.
fn letter_tile(
    letter: String,
    size: f32,
    pinned: bool,
    theme: Theme,
    ink: gpui::Rgba,
) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(5.))
        .bg(theme.tile)
        .text_size(px(if pinned { 12. } else { 10. }))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(letter)
        .into_any_element()
}

fn tab(
    t: &Tab,
    at: Place,
    theme: Theme,
    icon: Option<Arc<Image>>,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let Place {
        index,
        selected,
        vertical,
    } = at;
    let id = t.id;
    // An internal page has no web view either, but it is never asleep: the window draws it.
    let asleep = !t.life.has_view() && !matches!(t.life, Life::Active | Life::Internal);
    let ink = if asleep && !selected {
        theme.ink_dim
    } else {
        theme.ink
    };
    let tile_size = if t.pinned { 26. } else { 18. };
    let tile = match icon {
        // The icon, 16 points (18 pinned) inside the tile's square; the letter if GPUI cannot
        // decode it.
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
                        .size(px(if pinned { 18. } else { 16. }))
                        .object_fit(ObjectFit::Contain)
                        .with_fallback(move || {
                            letter_tile(initial.clone(), tile_size, pinned, theme, ink)
                        }),
                )
                .into_any_element()
        }
        None => letter_tile(letter(t), tile_size, t.pinned, theme, ink),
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
    let base = div()
        .id(("tab", id.0))
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .rounded(px(6.))
        .text_color(ink)
        .when(selected, |d| d.bg(theme.tab_selected))
        .when(!selected, |d| d.hover(|s| s.bg(theme.tab_hover)))
        .drag_over::<DraggedTab>(move |s, _, _, _| s.bg(theme.tab_hover))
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
        return base
            .flex_none()
            .w(px(30.))
            .justify_center()
            .child(tile)
            .into_any_element();
    }
    let close = {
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
            .hover(|s| s.bg(theme.tab_hover))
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
    };
    let text = div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .gap(px(4.))
        .overflow_hidden()
        .whitespace_nowrap();
    let text = match label(t, selected) {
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
        Label::Title(title) => text.child(div().overflow_hidden().text_ellipsis().child(title)),
    };
    base.px(px(6.))
        .when(vertical, |d| d.w_full())
        .when(!vertical, |d| {
            let mut d = d.flex_1().min_w(px(TAB_MIN_W)).max_w(px(TAB_MAX_W));
            d.style().flex_grow = Some(TAB_GROW);
            d
        })
        .child(tile)
        .child(text)
        .children(blocked_popups::badge(t, theme))
        .child(close)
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
