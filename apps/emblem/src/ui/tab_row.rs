//! The tab row, at the top of the window or down its left side (`settings.tabs_position`).
//!
//! - A pinned tab is a letter tile.
//! - Another tab is its letter and its title.
//! - The selected tab shows its site (`site_identity::of`): the registrable domain in strong ink,
//!   the subdomain dimmed, and "Not secure" for a page that is not `https`.
//!
//! A click selects (`tab.select`), a middle click or the × closes (`tab.close`), dropping a tab
//! on another moves it there (`tab.move`), and + opens a tab (`tab.new`). Everything goes through
//! `Browser::ui`.

use emblem_blueprint::TabsPosition;
use emblem_domain::{BrowserState, Life, Tab, site_identity};
use emblem_primitives::TabId;
use emblem_sys_mac::trampoline;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, MouseButton, SharedString,
    Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::Browser;
use crate::ui::theme::Theme;

/// The height of the row at the top, and the width of the column on the left.
pub const TOP_HEIGHT: f32 = 36.;
pub const LEFT_WIDTH: f32 = 220.;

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
        return Label::Title(title.to_owned());
    }
    match tab.url.as_ref().and_then(|u| u.host_str()) {
        Some(host) => Label::Title(host.to_owned()),
        None => Label::Title("New Tab".to_owned()),
    }
}

/// The letter of `tab`'s tile: the first letter or digit of its site, else of its title.
pub fn letter(tab: &Tab) -> String {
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

/// Runs a tab command from the row (R5: the listener is guarded).
fn run(browser: &Entity<Browser>, id: &'static str, params: Value, cx: &mut App) {
    trampoline::guard(|| {
        browser.update(cx, |b, cx| b.ui(id, params, cx));
    });
}

/// The row, for the state as it is now.
pub fn tab_row(state: &BrowserState, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let vertical = state.settings.tabs_position == TabsPosition::Left;
    let selected = state.strip.selected;
    let tabs = state
        .strip
        .tabs
        .iter()
        .enumerate()
        .map(|(index, t)| tab(t, index, selected == Some(t.id), vertical, theme, browser));
    let new_tab = {
        let browser = browser.clone();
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
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                run(&browser, "tab.new", json!({}), cx);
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
        row.flex_col()
            .w(px(LEFT_WIDTH))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(theme.rule)
            .overflow_y_scroll()
            .children(tabs)
            .child(new_tab)
            .into_any_element()
    } else {
        row.flex_row()
            .items_center()
            .w_full()
            .h(px(TOP_HEIGHT))
            .flex_none()
            .overflow_hidden()
            .children(tabs)
            .child(new_tab)
            .into_any_element()
    }
}

fn tab(
    t: &Tab,
    index: usize,
    selected: bool,
    vertical: bool,
    theme: Theme,
    browser: &Entity<Browser>,
) -> impl IntoElement {
    let id = t.id;
    let asleep = !t.life.has_view() && t.life != Life::Active;
    let ink = if asleep && !selected {
        theme.ink_dim
    } else {
        theme.ink
    };
    let tile_size = if t.pinned { 26. } else { 18. };
    let tile = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(tile_size))
        .rounded(px(5.))
        .bg(theme.tile)
        .text_size(px(if t.pinned { 12. } else { 10. }))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(letter(t));
    let title: SharedString = match label(t, false) {
        Label::Title(s) | Label::Site { registrable: s, .. } => s.into(),
    };
    let (select, middle, drop) = (browser.clone(), browser.clone(), browser.clone());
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
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            run(&select, "tab.select", json!({ "id": id.0 }), cx);
        })
        .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
            run(&middle, "tab.close", json!({ "id": id.0 }), cx);
        })
        .on_drag(dragged, |d: &DraggedTab, _, _, cx| cx.new(|_| d.clone()))
        .on_drop(move |d: &DraggedTab, _, cx| {
            if d.id != id {
                run(&drop, "tab.move", json!({ "id": d.id.0, "to": index }), cx);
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
        let browser = browser.clone();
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
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                run(&browser, "tab.close", json!({ "id": id.0 }), cx);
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
        .when(!vertical, |d| d.flex_1().min_w(px(60.)).max_w(px(220.)))
        .child(tile)
        .child(text)
        .child(close)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{Millis, SiteUrl};

    fn tab_at(url: Option<&str>, title: &str) -> Tab {
        let mut t = Tab::new(TabId(1), Millis(0));
        t.url = url.map(|u| SiteUrl::parse(u).unwrap());
        t.title = title.to_owned();
        t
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
    fn a_tile_has_the_sites_letter() {
        assert_eq!(
            letter(&tab_at(Some("https://www.rust-lang.org/"), "Rust")),
            "R"
        );
        assert_eq!(letter(&tab_at(None, "émile")), "É");
        assert_eq!(letter(&tab_at(None, "  ")), "\u{2022}");
    }
}
