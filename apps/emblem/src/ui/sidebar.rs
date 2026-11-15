//! The sidebar: the tabs, the address field and the navigation, down the left of the window.
//!
//! From the top:
//! - the traffic row: room for the window's three buttons (empty, and a place to drag the window
//!   by), then ‹ › ↻ pushed to the right;
//! - the address field at the sidebar's full width, with the loading line under it;
//! - the pinned tabs, as tiles in rows of four;
//! - the other tabs, a list that scrolls;
//! - a "New tab" row at the bottom of the sidebar (not of the list, so it never scrolls away).
//!
//! `split` and `selected_index` are the pure part (which tab is a tile, which a row, which row is
//! selected); `parts` builds the elements of the tabs and `sidebar` puts them together. The window
//! owns the field and the navigation buttons (they are views of its own) and hands them in.

#![allow(dead_code, reason = "wired by the window at integration")]

use emblem_domain::{BrowserState, Strip};
use emblem_primitives::TabId;
use gpui::{AnyElement, Entity, MouseButton, WeakEntity, WindowControlArea, div, prelude::*, px};
use serde_json::json;

use crate::app::Browser;
use crate::ui::tab_row::{IconImages, Look, Place, SIDE_ROW_H, run, tab};
use crate::ui::theme::Theme;
use crate::ui::window::WindowView;

/// The height of the traffic row. The same value as `layout::TRAFFIC_ROW_H`, which replaces this
/// one when the window is wired to the layout.
pub const TRAFFIC_ROW_H: f32 = 38.;
/// The room the traffic lights take at the left of that row (`layout::TRAFFIC_ROOM_W`).
pub const TRAFFIC_ROOM_W: f32 = 78.;
/// Pinned tabs per row of tiles.
pub const PIN_COLUMNS: usize = 4;
/// What a sidebar is given when it is asked for a width that is no number or less than a point.
const FALLBACK_WIDTH: f32 = 240.;

/// What a row or a tile of the sidebar needs to know of its tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub id: TabId,
    /// Its position in the strip (`tab.move` takes positions of the whole strip).
    pub index: usize,
    /// A private tab keeps its mark.
    pub private: bool,
}

/// The strip as the sidebar shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Split {
    /// The pinned tabs, in rows of `PIN_COLUMNS` (the last row may be shorter).
    pub pin_rows: Vec<Vec<Entry>>,
    /// The other tabs, in the strip's order.
    pub list: Vec<Entry>,
}

/// Which tabs are tiles and which are list rows; the order of the strip is kept in both.
pub fn split(strip: &Strip) -> Split {
    let mut out = Split::default();
    let mut pins: Vec<Entry> = Vec::new();
    for (index, t) in strip.tabs.iter().enumerate() {
        let entry = Entry {
            id: t.id,
            index,
            private: t.private,
        };
        if t.pinned {
            pins.push(entry);
        } else {
            out.list.push(entry);
        }
    }
    out.pin_rows = pins.chunks(PIN_COLUMNS).map(<[Entry]>::to_vec).collect();
    out
}

/// The position of the selected tab among the list rows (the pinned tabs are not counted), for
/// scrolling it into view. `None` for a pinned tab, for no selection, and for an empty strip.
pub fn selected_index(strip: &Strip) -> Option<usize> {
    let selected = strip.selected?;
    strip
        .tabs
        .iter()
        .filter(|t| !t.pinned)
        .position(|t| t.id == selected)
}

/// A width the layout can use.
fn usable_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(1.)
    } else {
        FALLBACK_WIDTH
    }
}

/// The elements of the tabs and of the "New tab" row, for the state as it is now; `icons` keeps
/// the site icons' images between redraws.
pub struct Parts {
    /// One element per row of pinned tiles.
    pub pins: Vec<AnyElement>,
    /// One element per list row.
    pub rows: Vec<AnyElement>,
    pub new_tab: AnyElement,
}

pub fn parts(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &mut IconImages,
) -> Parts {
    icons.prune(state);
    let Split { pin_rows, list } = split(&state.strip);
    let selected = state.strip.selected;
    let mut build = |entry: &Entry, look: Look| -> Option<AnyElement> {
        let t = state.strip.tabs.get(entry.index)?;
        let at = Place {
            index: entry.index,
            selected: selected == Some(t.id),
            look,
        };
        Some(tab(t, at, theme, icons.of(state, t), browser, root))
    };
    let pins = pin_rows
        .iter()
        .map(|row| {
            let tiles: Vec<AnyElement> = row
                .iter()
                .filter_map(|entry| build(entry, Look::Pin))
                .collect();
            // A short row keeps the width of a tile: the gaps are the same as in a full one.
            let blanks = PIN_COLUMNS.saturating_sub(tiles.len());
            div()
                .flex()
                .gap(px(6.))
                .w_full()
                .children(tiles)
                .children((0..blanks).map(|_| div().flex_1().min_w(px(0.))))
                .into_any_element()
        })
        .collect();
    let rows = list
        .iter()
        .filter_map(|entry| build(entry, Look::Side))
        .collect();
    Parts {
        pins,
        rows,
        new_tab: new_tab_row(theme, browser, root),
    }
}

/// The "New tab" row: the +, and its label, the sidebar's whole width.
fn new_tab_row(
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let (browser, root) = (browser.clone(), root.clone());
    div()
        .id("new-tab")
        .flex()
        .items_center()
        .gap(px(8.))
        .w_full()
        .h(px(SIDE_ROW_H))
        .px(px(8.))
        .rounded(px(8.))
        .text_color(theme.ink_dim)
        .hover(|s| s.bg(theme.tab_hover))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            run(&browser, &root, "tab.new", json!({}), window, cx);
        })
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(18.))
                .child("+"),
        )
        .child("New tab")
        .into_any_element()
}

/// The sidebar, `width` points wide and as high as its parent.
///
/// `field` is the address field (the window's own, with its suggestions canvas) and `nav` the
/// back, forward and reload buttons. `parts` are the tabs and the "New tab" row (`parts()`). The
/// line under the field is the accent while the selected page loads and the rule otherwise.
///
/// The plan's list of arguments had `rows`, `pins` and `new_tab` apart: eight, one over what
/// clippy allows, so they travel together as the `Parts` that `parts()` makes.
pub fn sidebar(
    state: &BrowserState,
    theme: Theme,
    field: AnyElement,
    nav: [AnyElement; 3],
    parts: Parts,
    width: f32,
) -> AnyElement {
    let Parts {
        pins,
        rows,
        new_tab,
    } = parts;
    let loading = state.strip.selected_tab().is_some_and(|t| t.loading);
    let traffic_row = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .w_full()
        .h(px(TRAFFIC_ROW_H))
        .pr(px(8.))
        // The window moves by what is left empty here: the room of its buttons, and the gap.
        .child(
            div()
                .flex_none()
                .w(px(TRAFFIC_ROOM_W))
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .window_control_area(WindowControlArea::Drag),
        )
        .children(nav);
    let field = div()
        .flex()
        .flex_none()
        .w_full()
        .px(px(8.))
        .pb(px(8.))
        .border_b_1()
        .border_color(if loading { theme.accent } else { theme.rule })
        .child(field);
    let pins = (!pins.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .w_full()
            .px(px(8.))
            .pt(px(8.))
            .children(pins)
    });
    let list = div()
        .id("tab-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .gap(px(2.))
        .w_full()
        .p(px(8.))
        .overflow_y_scroll()
        .children(rows);
    let new_tab = div()
        .flex()
        .flex_none()
        .w_full()
        .px(px(8.))
        .pb(px(8.))
        .child(new_tab);
    div()
        .id("sidebar")
        .flex()
        .flex_col()
        .flex_none()
        .w(px(usable_width(width)))
        .h_full()
        .bg(theme.chrome)
        .text_size(px(12.))
        .text_color(theme.ink)
        .child(traffic_row)
        .child(field)
        .children(pins)
        .child(list)
        .child(new_tab)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::Tab;
    use emblem_primitives::Millis;

    fn tab_n(n: u64, pinned: bool, private: bool) -> Tab {
        let mut t = Tab::new(TabId(n), Millis(0));
        t.pinned = pinned;
        t.private = private;
        t
    }

    fn strip_of(tabs: Vec<Tab>, selected: Option<u64>) -> Strip {
        Strip {
            tabs,
            selected: selected.map(TabId),
            ..Strip::default()
        }
    }

    /// Six pins (the fifth private: a private pin is a pin too), then four tabs, the third of
    /// them private.
    fn six_pins_four_tabs() -> Strip {
        let mut tabs: Vec<Tab> = (1..=6).map(|n| tab_n(n, true, n == 5)).collect();
        tabs.extend([
            tab_n(7, false, false),
            tab_n(8, false, false),
            tab_n(9, false, true),
            tab_n(10, false, false),
        ]);
        strip_of(tabs, Some(9))
    }

    fn ids(entries: &[Entry]) -> Vec<u64> {
        entries.iter().map(|e| e.id.0).collect()
    }

    #[test]
    fn rows_split_pins_from_tabs() {
        let got = split(&six_pins_four_tabs());
        // Pins are tiles, four to a row; the last row is what is left.
        assert_eq!(got.pin_rows.len(), 2);
        assert_eq!(ids(&got.pin_rows[0]), [1, 2, 3, 4]);
        assert_eq!(ids(&got.pin_rows[1]), [5, 6]);
        // The others are list rows, in the strip's order.
        assert_eq!(ids(&got.list), [7, 8, 9, 10]);
        // Each keeps its place in the whole strip (a drop on it moves a tab there).
        let indexes: Vec<usize> = got.list.iter().map(|e| e.index).collect();
        assert_eq!(indexes, [6, 7, 8, 9]);
        assert_eq!(got.pin_rows[1][0].index, 4);
        // A private tab keeps its mark, as a row and as a tile, and no other gets it.
        let private: Vec<u64> = got
            .pin_rows
            .iter()
            .flatten()
            .chain(&got.list)
            .filter(|e| e.private)
            .map(|e| e.id.0)
            .collect();
        assert_eq!(private, [5, 9]);
        // Exactly four make a full row and no empty row follows; no tab makes no rows.
        let four = strip_of((1..=4).map(|n| tab_n(n, true, false)).collect(), None);
        assert_eq!(split(&four).pin_rows.len(), 1);
        assert_eq!(split(&four).list, []);
        assert_eq!(split(&Strip::default()), Split::default());
        // Without pins there is no tile row.
        let plain = strip_of(
            vec![tab_n(1, false, false), tab_n(2, false, false)],
            Some(1),
        );
        assert!(split(&plain).pin_rows.is_empty());
        assert_eq!(ids(&split(&plain).list), [1, 2]);
    }

    #[test]
    fn selected_row_index() {
        let mut strip = six_pins_four_tabs();
        // Tab 9 is the third list row: the six pins do not count.
        assert_eq!(selected_index(&strip), Some(2));
        strip.selected = Some(TabId(7));
        assert_eq!(selected_index(&strip), Some(0));
        strip.selected = Some(TabId(10));
        assert_eq!(selected_index(&strip), Some(3));
        // A pin is a tile, not a row.
        strip.selected = Some(TabId(3));
        assert_eq!(selected_index(&strip), None);
        // Nothing selected, a tab that is not there, and an empty strip.
        strip.selected = None;
        assert_eq!(selected_index(&strip), None);
        strip.selected = Some(TabId(99));
        assert_eq!(selected_index(&strip), None);
        assert_eq!(selected_index(&Strip::default()), None);
        // It agrees with the split: the row at that index is the selected tab.
        let strip = six_pins_four_tabs();
        let at = selected_index(&strip).and_then(|i| split(&strip).list.get(i).copied());
        assert_eq!(at.map(|e| e.id), strip.selected);
    }

    #[test]
    fn the_width_is_always_one_the_layout_can_use() {
        assert_eq!(usable_width(240.), 240.);
        assert_eq!(usable_width(f32::NAN), FALLBACK_WIDTH);
        assert_eq!(usable_width(f32::INFINITY), FALLBACK_WIDTH);
        assert_eq!(usable_width(f32::NEG_INFINITY), FALLBACK_WIDTH);
        assert_eq!(usable_width(0.), 1.);
        assert_eq!(usable_width(-30.), 1.);
    }
}
