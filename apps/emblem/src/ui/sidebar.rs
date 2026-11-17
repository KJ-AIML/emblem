//! The sidebar: the tabs, the address field and the navigation, down the left of the window.
//!
//! From the top:
//! - the traffic row: room for the window's three buttons (empty, and a place to drag the window
//!   by), then ‹ › ↻ pushed to the right;
//! - the address field at the sidebar's full width, with the loading line under it;
//! - the pinned tabs, as tiles in rows of four (at most three rows show; more scroll);
//! - the other tabs, a list that scrolls: a `uniform_list` of rows of one height, so only the rows
//!   in view are built, whatever the tab count (500 tabs cost what 15 do);
//! - a "New tab" row at the bottom of the sidebar (not of the list, so it never scrolls away);
//! - the foot (P5, `foot`): one row of space icons under the "New tab" row, only with the `spaces`
//!   flag on and the tabs on the left; fixed in height (`foot::FOOT_H`), so the list takes what is
//!   left and its row maths hold (`below_list_h`).
//!
//! `split`, `selected_index` and `scroll_step` are the pure part (which tab is a tile, which a row,
//! which row is selected, when the list scrolls to it); `parts` builds the elements of the tabs and
//! `sidebar` puts them together. The window owns the field and the navigation buttons (they are
//! views of its own) and hands them in.

use std::cell::RefCell;
use std::rc::Rc;

use emblem_domain::{BrowserState, Strip};
use emblem_primitives::TabId;
use gpui::{
    AnyElement, Entity, MouseButton, ScrollHandle, UniformListScrollHandle, WeakEntity, div,
    prelude::*, px, uniform_list,
};
use serde_json::json;

use crate::app::Browser;
use crate::ui::foot::FOOT_H;
use crate::ui::layout::Rect;
use crate::ui::tab_row::{IconImages, Look, PIN_H, Place, SIDE_ROW_H, run, tab};
use crate::ui::theme::Theme;
use crate::ui::window::{WindowView, drag_area};

/// Pinned tabs per row of tiles.
pub const PIN_COLUMNS: usize = 4;
/// The gap between rows of pinned tiles, and the padding above them.
const PIN_GAP: f32 = 6.;
const PIN_TOP: f32 = 8.;
/// The pin block shows this many rows of tiles; more scroll inside it, so a hundred pins cannot
/// squeeze the list to nothing or push "New tab" out of the window.
pub const PIN_ROWS_SHOWN: f32 = 3.;
/// The tallest the pin block gets: its rows, the gaps between them and the padding above.
pub const PINS_MAX_H: f32 = PIN_ROWS_SHOWN * PIN_H + (PIN_ROWS_SHOWN - 1.) * PIN_GAP + PIN_TOP;
/// The gap under each list row; a list row and its gap are one item of the `uniform_list`.
pub const ROW_GAP: f32 = 2.;
/// What one list item takes: the row and the gap under it.
pub const ROW_PITCH: f32 = SIDE_ROW_H + ROW_GAP;
/// The height of the top row where the lights have no room (full screen): it still holds ‹ › ↻.
pub const NAV_ROW_H: f32 = 34.;
/// The padding under the "New tab" row when it is the last row; with the foot under it the foot's
/// own padding takes its place.
const NEW_TAB_PAD_B: f32 = 8.;

/// The "New tab" block's height: the row, and under it the padding when it is the last thing in
/// the sidebar (with the foot under it, the foot's own padding takes the place). The foot is
/// `foot::FOOT_H` more; the list is `flex_1` above them, so every other height here (`ROW_PITCH`,
/// `PINS_MAX_H`) is unchanged by it.
pub fn new_tab_block_h(foot: bool) -> f32 {
    if foot {
        SIDE_ROW_H
    } else {
        SIDE_ROW_H + NEW_TAB_PAD_B
    }
}

/// What the bottom of the sidebar takes: the "New tab" block and the foot under it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bottom {
    pub new_tab_h: f32,
    /// The foot's height (`foot::FOOT_H`), or nothing without one.
    pub foot_h: f32,
}

impl Bottom {
    /// Everything the sidebar's bottom takes from the list above it.
    pub fn total(self) -> f32 {
        self.new_tab_h + self.foot_h
    }
}

/// The bottom for a sidebar that has `foot` or not. **The one place that decides it**: with the
/// `spaces` flag off the foot is `None` and the bottom is the "New tab" row and its padding, as it
/// was before the foot existed (R6). `sidebar` takes its heights from here; a test holds both
/// cases (and `T` is only what is there, so a test needs no element).
pub fn bottom<T>(foot: &Option<T>) -> Bottom {
    let has_foot = foot.is_some();
    Bottom {
        new_tab_h: new_tab_block_h(has_foot),
        foot_h: if has_foot { FOOT_H } else { 0. },
    }
}

/// The top row's size: the lights' room (`Plan::traffic_room`) when there is one, else the row of
/// the three buttons alone (full screen: an open sidebar there has no empty band where the
/// lights are not).
pub fn traffic_row_size(room: Option<Rect>) -> (f32, f32) {
    room.map_or((0., NAV_ROW_H), |r| (r.w.max(0.), r.h.max(NAV_ROW_H)))
}

/// What a sidebar is given when it is asked for a width that is no number or less than a point.
const FALLBACK_WIDTH: f32 = 240.;

/// The strip as the sidebar shows it: positions in the whole strip (`tab.move` takes positions of
/// the whole strip), and the row or tile is drawn from the tab at that position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Split {
    /// The pinned tabs, in rows of `PIN_COLUMNS` (the last row may be shorter).
    pub pin_rows: Vec<Vec<usize>>,
    /// The other tabs, in the strip's order.
    pub list: Vec<usize>,
}

/// Which tabs are tiles and which are list rows; the order of the strip is kept in both.
pub fn split(strip: &Strip) -> Split {
    let mut out = Split::default();
    let mut pins: Vec<usize> = Vec::new();
    for (index, t) in strip.tabs.iter().enumerate() {
        if t.pinned {
            pins.push(index);
        } else {
            out.list.push(index);
        }
    }
    out.pin_rows = pins.chunks(PIN_COLUMNS).map(<[usize]>::to_vec).collect();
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

/// What decides whether the list scrolls to the selected tab: which tab is selected and how many
/// there are. A frame where neither changed scrolls nothing (the person's own scrolling stays).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollKey {
    selected: Option<TabId>,
    count: usize,
}

/// The row to scroll into view on this frame, and the key to remember for the next: a row only
/// when the selected tab or the tab count differs from `last` (`None` the first time means "now").
pub fn scroll_step(last: Option<ScrollKey>, strip: &Strip) -> (ScrollKey, Option<usize>) {
    let key = ScrollKey {
        selected: strip.selected,
        count: strip.tabs.len(),
    };
    let row = if last == Some(key) {
        None
    } else {
        selected_index(strip)
    };
    (key, row)
}

/// The row of the pin block to scroll into view on this frame: the one that holds the selected tab
/// when it is a pin, and only when the selection or the tab count changed (as `scroll_step`). The
/// block shows three rows and scrolls inside itself, so a selected pin in a hidden row would be
/// nowhere on screen otherwise.
pub fn pin_row_to_scroll(last: Option<ScrollKey>, strip: &Strip) -> Option<usize> {
    let key = ScrollKey {
        selected: strip.selected,
        count: strip.tabs.len(),
    };
    if last == Some(key) {
        return None;
    }
    let selected = strip.selected?;
    strip
        .tabs
        .iter()
        .filter(|t| t.pinned)
        .position(|t| t.id == selected)
        .map(|n| n / PIN_COLUMNS)
}

/// A width the layout can use.
fn usable_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(1.)
    } else {
        FALLBACK_WIDTH
    }
}

/// The elements of the tabs and of the "New tab" row, for the state as it is now.
pub struct Parts {
    /// One element per row of pinned tiles.
    pub pins: Vec<AnyElement>,
    /// The list of the other tabs: the rows in view only.
    pub list: AnyElement,
    pub new_tab: AnyElement,
    /// The foot (P5): the spaces row under "New tab", `None` while there is no foot (the `spaces`
    /// flag is off, the tabs are across the top). `parts()` leaves it empty; the window and the
    /// peek's panel set it from `foot::part`.
    pub foot: Option<AnyElement>,
    /// The pin block's scroll state (it shows three rows).
    pub pin_scroll: ScrollHandle,
}

/// A part of the traffic row that moves the window (`drag_area`), or a plain one where the sidebar
/// is not in the window it would move.
fn grab(drags: bool) -> gpui::Div {
    if drags { drag_area() } else { div() }
}

/// The sidebar's tabs. `icons` keeps the site icons' images between redraws (shared with the list's
/// row builder, which runs when the list is laid out); `scroll` is the list's scroll handle, which
/// the window keeps and scrolls (`scroll_step`).
pub fn parts(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
    scroll: &UniformListScrollHandle,
    pin_scroll: &ScrollHandle,
) -> Parts {
    icons.borrow_mut().prune(state);
    let Split { pin_rows, list } = split(&state.strip);
    let selected = state.strip.selected;
    let pins = pin_rows
        .iter()
        .map(|row| {
            let tiles: Vec<AnyElement> = row
                .iter()
                .filter_map(|&index| {
                    let t = state.strip.tabs.get(index)?;
                    let at = Place {
                        index,
                        selected: selected == Some(t.id),
                        look: Look::Pin,
                    };
                    let icon = icons.borrow_mut().of(state, t);
                    Some(tab(t, at, theme, icon, browser, root))
                })
                .collect();
            // A short row keeps the width of a tile: the gaps are the same as in a full one.
            let blanks = PIN_COLUMNS.saturating_sub(tiles.len());
            div()
                .flex()
                .gap(px(PIN_GAP))
                .w_full()
                .children(tiles)
                .children((0..blanks).map(|_| div().flex_1().min_w(px(0.))))
                .into_any_element()
        })
        .collect();
    Parts {
        pins,
        list: rows(list, theme, browser, root, icons, scroll),
        new_tab: new_tab_row(theme, browser, root),
        foot: None,
        pin_scroll: pin_scroll.clone(),
    }
}

/// The list of the unpinned tabs: one item per tab (`ROW_PITCH` high), built only while in view.
/// The builder reads the strip again when the list is laid out, so what is drawn is what the state
/// holds then; `list` is the strip positions of the rows (`split`).
fn rows(
    list: Vec<usize>,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
    scroll: &UniformListScrollHandle,
) -> AnyElement {
    let (browser, root, icons) = (browser.clone(), root.clone(), icons.clone());
    let count = list.len();
    uniform_list("tab-list", count, move |range, _, cx| {
        let state = browser.read(cx).state();
        range
            .filter_map(|row| {
                let index = *list.get(row)?;
                let t = state.strip.tabs.get(index)?;
                let at = Place {
                    index,
                    selected: state.strip.selected == Some(t.id),
                    look: Look::Side,
                };
                let icon = icons.borrow_mut().of(state, t);
                Some(
                    div()
                        .w_full()
                        .h(px(ROW_PITCH))
                        .pb(px(ROW_GAP))
                        .child(tab(t, at, theme, icon, &browser, &root)),
                )
            })
            .collect::<Vec<_>>()
    })
    .track_scroll(scroll)
    .flex_1()
    .min_h(px(0.))
    .w_full()
    .p(px(8.))
    .into_any_element()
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
        .hover(|s| s.bg(theme.side_hover))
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

/// How a sidebar sits where it is drawn: its width, where the window's buttons are
/// (`Plan::traffic_room`: the first row has their room, or none in full screen), whether its top row
/// moves the window (the main window's does; the peek's panel is a child window and cannot), and
/// the radius of its left corners (the peek's panel lies over the window's own rounded corners).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub width: f32,
    pub traffic_room: Option<Rect>,
    pub drags: bool,
    pub corner: f32,
}

/// The sidebar, as high as its parent.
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
    frame: Frame,
) -> AnyElement {
    let Parts {
        pins,
        list,
        new_tab,
        foot,
        pin_scroll,
    } = parts;
    let Frame {
        width,
        traffic_room,
        drags,
        corner,
    } = frame;
    let loading = state.strip.selected_tab().is_some_and(|t| t.loading);
    let (room_w, row_h) = traffic_row_size(traffic_room);
    let traffic_row = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .w_full()
        .h(px(row_h))
        .pr(px(8.))
        // The window moves by what is left empty here: the room of its buttons, and the gap.
        .child(grab(drags).flex_none().w(px(room_w)).h_full())
        .child(grab(drags).flex_1().h_full())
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
            .id("pins")
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(PIN_GAP))
            .w_full()
            .max_h(px(PINS_MAX_H))
            .overflow_y_scroll()
            .track_scroll(&pin_scroll)
            .px(px(8.))
            .pt(px(PIN_TOP))
            .children(pins)
    });
    let new_tab = div()
        .flex()
        .flex_none()
        .w_full()
        .px(px(8.))
        .h(px(bottom(&foot).new_tab_h))
        .child(new_tab);
    div()
        .id("sidebar")
        .flex()
        .flex_col()
        .flex_none()
        .overflow_hidden()
        .w(px(usable_width(width)))
        .h_full()
        .rounded_tl(px(corner))
        .rounded_bl(px(corner))
        .bg(theme.frame)
        .text_size(px(12.))
        .text_color(theme.ink)
        .child(traffic_row)
        .child(field)
        .children(pins)
        .child(list)
        .child(new_tab)
        .children(foot)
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

    /// The tab ids at `positions` of `strip`.
    fn ids(strip: &Strip, positions: &[usize]) -> Vec<u64> {
        positions
            .iter()
            .filter_map(|&i| strip.tabs.get(i))
            .map(|t| t.id.0)
            .collect()
    }

    #[test]
    fn rows_split_pins_from_tabs() {
        let strip = six_pins_four_tabs();
        let got = split(&strip);
        // Pins are tiles, four to a row; the last row is what is left.
        assert_eq!(got.pin_rows.len(), 2);
        assert_eq!(ids(&strip, &got.pin_rows[0]), [1, 2, 3, 4]);
        assert_eq!(ids(&strip, &got.pin_rows[1]), [5, 6]);
        // The others are list rows, in the strip's order.
        assert_eq!(ids(&strip, &got.list), [7, 8, 9, 10]);
        // Each keeps its place in the whole strip (a drop on it moves a tab there).
        assert_eq!(got.list, [6, 7, 8, 9]);
        assert_eq!(got.pin_rows[1][0], 4);
        // Exactly four make a full row and no empty row follows; no tab makes no rows.
        let four = strip_of((1..=4).map(|n| tab_n(n, true, false)).collect(), None);
        assert_eq!(split(&four).pin_rows.len(), 1);
        assert_eq!(split(&four).list, Vec::<usize>::new());
        assert_eq!(split(&Strip::default()), Split::default());
        // Without pins there is no tile row.
        let plain = strip_of(
            vec![tab_n(1, false, false), tab_n(2, false, false)],
            Some(1),
        );
        assert!(split(&plain).pin_rows.is_empty());
        assert_eq!(ids(&plain, &split(&plain).list), [1, 2]);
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
        assert_eq!(
            at.and_then(|i| strip.tabs.get(i)).map(|t| t.id),
            strip.selected
        );
    }

    /// A strip of `n` tabs (every tenth pinned), the one with id `selected` selected.
    fn many(n: u64, selected: u64) -> Strip {
        strip_of(
            (1..=n).map(|k| tab_n(k, k % 10 == 0, false)).collect(),
            Some(selected),
        )
    }

    /// Review Focus 5: the list scrolls to the selected tab when the selection or the number of
    /// tabs changes, and on no other frame (a loading page or a hover redraws the window every few
    /// milliseconds, and must not undo the person's own scrolling).
    #[test]
    fn the_list_scrolls_when_the_selection_or_the_count_changes_and_not_otherwise() {
        let strip = many(500, 7);
        // The first frame scrolls to the selected row (tab 7, the 7th row: no pin before it).
        let (key, first) = scroll_step(None, &strip);
        assert_eq!(first, Some(6));
        // A frame where nothing changed scrolls nothing.
        let (again, none) = scroll_step(Some(key), &strip);
        assert_eq!((again, none), (key, None));
        // ⌘1 to ⌘9, ⌃Tab and a click select another tab: scroll to it. Tab 495 is the 446th row
        // (49 pins before it are not rows).
        let moved = many(500, 495);
        let (key, row) = scroll_step(Some(again), &moved);
        assert_eq!(row, Some(495 - 49 - 1));
        assert_eq!(selected_index(&moved), row);
        // A new tab changes the count (and the selection): scroll to it, the last row.
        let mut grown = many(500, 499);
        grown.tabs.push(tab_n(501, false, false));
        grown.selected = Some(TabId(501));
        let (key, row) = scroll_step(Some(key), &grown);
        assert_eq!(row, Some(grown.tabs.len() - 50 - 1));
        // The count alone changing (a tab closed elsewhere) scrolls to the still selected tab.
        let mut fewer = grown.clone();
        fewer.tabs.remove(3);
        assert_eq!(scroll_step(Some(key), &fewer).1, selected_index(&fewer));
        // A pinned tab is selected: nothing to scroll to, but the key moves on, so the next frame
        // does not scroll either.
        let pinned = many(500, 10);
        let (key, row) = scroll_step(Some(key), &pinned);
        assert_eq!(row, None);
        assert_eq!(scroll_step(Some(key), &pinned), (key, None));
        // An empty strip has nothing selected.
        assert_eq!(scroll_step(None, &Strip::default()).1, None);
    }

    /// Review Focus 5 at 500 tabs: the pure part of the list stays cheap and exact, and every
    /// tab but the pins is one row of one height (so the list can build only the rows in view).
    #[test]
    fn five_hundred_tabs_make_four_hundred_fifty_rows_of_one_height() {
        let strip = many(500, 499);
        let got = split(&strip);
        assert_eq!(got.list.len(), 450);
        assert_eq!(got.pin_rows.len(), 13);
        assert_eq!(got.pin_rows.iter().flatten().count(), 50);
        assert_eq!(selected_index(&strip), Some(449));
        assert_eq!(ROW_PITCH, SIDE_ROW_H + ROW_GAP);
    }

    /// A helper, not a check: writes a session of `EMBLEM_SEED_TABS` tabs (default 500, every tenth
    /// pinned, the `EMBLEM_SEED_SELECTED`th selected, default the first) into the test world named
    /// by `EMBLEM_SEED_WORLD`, the way a person's quit would (each tab's `TabOpened` and the last
    /// `TabSelected` through `Persisted::from_event`), so a window run of that world restores
    /// them as sleeping records: the realistic 500 tabs. The script socket cannot do this: it caps
    /// the tabs a script opens at 64. Run it before the app, with the world not running:
    /// `EMBLEM_SEED_WORLD=t3cint500 cargo test -p emblem seed_a_world_with_many_tabs -- --ignored`.
    #[test]
    #[ignore = "a helper: seeds the test world named by EMBLEM_SEED_WORLD"]
    fn seed_a_world_with_many_tabs() {
        use emblem_domain::Event;
        use emblem_primitives::{SiteUrl, World};
        use emblem_store::{Persisted, Store, profile_dir};
        let Ok(name) = std::env::var("EMBLEM_SEED_WORLD") else {
            return;
        };
        let number = |key: &str, default: u64| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let (count, selected) = (
            number("EMBLEM_SEED_TABS", 500),
            number("EMBLEM_SEED_SELECTED", 1),
        );
        let world = World::parse(&name).unwrap();
        let dir = profile_dir(&crate::wiring::home().unwrap(), &world);
        // Not the debug build's own world, and not a world that already holds a store (unless
        // `EMBLEM_SEED_REPLACE=1` says to replace its session).
        assert!(name != "dev", "the world `dev` is not seeded");
        assert!(
            !dir.join("emblem.redb").exists() || std::env::var("EMBLEM_SEED_REPLACE").is_ok(),
            "{name} already has a store: EMBLEM_SEED_REPLACE=1 replaces its session"
        );
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        let mut state = BrowserState::default();
        let mut last = None;
        let mut apply = |state: &mut BrowserState, event: Event| {
            state.apply(&event);
            if let Some(p) = Persisted::from_event(&event, state) {
                last = Some(p);
            }
        };
        for k in 1..=count {
            let id = state.ids.next_tab();
            let mut t = Tab::new(id, Millis(0));
            t.url = Some(SiteUrl::parse(&format!("https://site{k}.example/")).unwrap());
            t.title = format!("Tab {k}");
            t.pinned = k % 10 == 0;
            apply(&mut state, Event::TabOpened(t));
            if k == selected {
                apply(&mut state, Event::TabSelected { id, at: Millis(0) });
            }
        }
        let record = last.unwrap();
        store.write(|tx| tx.put(&record)).unwrap();
    }

    /// L1: a selected pin in a row of the pin block that is out of view is scrolled to, once.
    #[test]
    fn a_selected_pin_in_a_hidden_row_is_scrolled_to_once() {
        // Pins are tabs 10, 20, ... 500: 50 of them, four to a row.
        let strip = many(500, 130);
        // Tab 130 is the 13th pin: row 3 (the fourth row, hidden under the three that show).
        assert_eq!(pin_row_to_scroll(None, &strip), Some(3));
        let (key, _) = scroll_step(None, &strip);
        assert_eq!(pin_row_to_scroll(Some(key), &strip), None);
        // A pin in the first row, or a tab that is not a pin: nothing past row 0 / no row.
        assert_eq!(pin_row_to_scroll(None, &many(500, 20)), Some(0));
        assert_eq!(pin_row_to_scroll(None, &many(500, 7)), None);
        assert_eq!(pin_row_to_scroll(None, &Strip::default()), None);
    }

    /// L5: however many pins there are, the pin block takes three rows at most.
    #[test]
    fn the_pin_block_is_three_rows_at_most() {
        assert_eq!(PINS_MAX_H, 3. * PIN_H + 2. * 6. + 8.);
        let pins = strip_of((1..=100).map(|n| tab_n(n, true, false)).collect(), Some(1));
        assert_eq!(split(&pins).pin_rows.len(), 25);
    }

    /// L1: the top row's size comes from the plan: the lights' room when they are there, the row of
    /// buttons alone when they are not (full screen).
    #[test]
    fn the_top_row_is_sized_by_the_lights_room() {
        let room = Rect {
            x: 0.,
            y: 0.,
            w: 78.,
            h: 38.,
        };
        assert_eq!(traffic_row_size(Some(room)), (78., 38.));
        assert_eq!(traffic_row_size(None), (0., NAV_ROW_H));
        // A room smaller than the buttons' own row does not squash them.
        let small = Rect { h: 10., ..room };
        assert_eq!(traffic_row_size(Some(small)).1, NAV_ROW_H);
        // The plan's own: full screen has no room, a window has.
        use crate::ui::layout::{Input, plan};
        let input = |full_screen| Input {
            window: (1200., 800.),
            left: true,
            folded: false,
            full_screen,
            sidebar_w: 240.,
        };
        assert_eq!(
            traffic_row_size(plan(input(false)).traffic_room),
            (78., 38.)
        );
        assert_eq!(
            traffic_row_size(plan(input(true)).traffic_room),
            (0., NAV_ROW_H)
        );
    }

    /// P5: the foot is a row of fixed height under "New tab", so what the list loses to it is a
    /// constant and every other height here is unchanged by it.
    #[test]
    fn the_foot_is_a_fixed_row_and_leaves_the_list_maths_alone() {
        assert_eq!(FOOT_H, 26. + 2. + 8.);
        // Without the foot: the row and its padding, as before the foot existed.
        assert_eq!(new_tab_block_h(false), SIDE_ROW_H + 8.);
        // With it: the row alone, and the foot's own padding under it. The two take the sidebar's
        // bottom 28 points more than the row and its padding did.
        assert_eq!(new_tab_block_h(true), SIDE_ROW_H);
        assert_eq!(
            new_tab_block_h(true) + FOOT_H - new_tab_block_h(false),
            FOOT_H - 8.
        );
        // The list's item and the pin block do not depend on it.
        assert_eq!(ROW_PITCH, 32. + 2.);
        assert_eq!(PINS_MAX_H, 3. * PIN_H + 2. * 6. + 8.);
    }

    /// M4: what the sidebar's bottom takes is a function of whether there is a foot, and `sidebar`
    /// uses it. With no foot (the flag off, the tabs on top) the bottom is what it was before P5:
    /// the "New tab" row and 8 points, nothing more. A sidebar whose foot test were always true would
    /// lose its 8 points and gain a 36 point foot nobody draws.
    #[test]
    fn a_sidebar_with_no_foot_has_the_bottom_it_had_before_the_foot() {
        let none = bottom(&None::<()>);
        assert_eq!(
            none,
            Bottom {
                new_tab_h: SIDE_ROW_H + 8.,
                foot_h: 0.
            }
        );
        assert_eq!(
            none.total(),
            40.,
            "the old block: the 32 pt row and 8 pt of padding"
        );
        // With a foot: the row alone, and the foot's own padding under it.
        let with = bottom(&Some(()));
        assert_eq!(
            with,
            Bottom {
                new_tab_h: SIDE_ROW_H,
                foot_h: FOOT_H
            }
        );
        assert_eq!(with.total(), SIDE_ROW_H + FOOT_H);
        assert_ne!(none, with, "the flag-off layout is not the flag-on one");
        // The foot takes 28 points more than the old block did, no more.
        assert_eq!(with.total() - none.total(), FOOT_H - 8.);
    }

    /// Source: `sidebar()` takes the bottom's heights from `bottom` and has no foot test of its own
    /// to get wrong.
    #[test]
    fn the_sidebar_asks_bottom_for_the_heights_and_decides_nothing_itself() {
        let source = include_str!("sidebar.rs");
        let body = &source[source.find("pub fn sidebar(").unwrap()..];
        let body = &body[..body.find("#[cfg(test)]").unwrap()];
        assert!(body.contains("bottom(&foot).new_tab_h"), "{body}");
        assert!(
            !body.contains("foot.is_some()"),
            "sidebar() decides the foot itself"
        );
        assert!(
            !body.contains("new_tab_block_h("),
            "sidebar() bypasses bottom()"
        );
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
