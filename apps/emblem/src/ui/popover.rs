//! A popover: a small panel that opens over the sidebar, above its foot, and goes away on an
//! outside click, on Esc and when the keyboard leaves it.
//!
//! It is drawn by GPUI inside the sidebar's own element tree, not as a native overlay: the sidebar
//! is outside the page's card, so nothing here is covered by a page. That is also why it works in
//! the peek's panel (the sidebar drawn in a child window when it is folded): the popover is part
//! of whichever sidebar shows it.
//!
//! Two modes:
//! - **menu**: rows with an optional check mark and a disabled state, and status lines and rules
//!   that cannot be chosen; Up, Down, Home, End and Enter work it, a click picks;
//! - **card**: any child (a form, a question); the card is its own view and its own keys.
//!
//! `Popover` is the pure state machine (open, close, which row has the focus, what a key does);
//! `left_for` and `width_for` are the pure geometry (the panel stays inside the sidebar's width);
//! `panel` and `menu` are the GPUI elements. A tab's context menu will use the same pieces.

use gpui::{Div, ScrollHandle, Stateful, div, prelude::*, px};

use crate::ui::theme::Theme;

/// The room kept between a popover and the sidebar's edges, in points.
pub const MARGIN: f32 = 8.;
/// The narrowest a panel gets, in points (a sidebar is never narrower than 180).
pub const MIN_W: f32 = 120.;
/// How wide a menu would like to be.
pub const MENU_W: f32 = 212.;
/// A menu row's height.
pub const ROW_H: f32 = 26.;
/// A status line's height.
pub const STATUS_H: f32 = 22.;
/// A rule's height with the room above and below it (a 1 pt line, 3 pt each side).
pub const RULE_H: f32 = 7.;
/// The panel's edge, one point each side.
const BORDER: f32 = 1.;
/// The padding between the panel's edge and its rows. A row's corners are `ROW_R`, the panel's are
/// `RADIUS`: concentric (the inner radius plus the gap is the outer).
pub const PAD: f32 = 4.;
pub const ROW_R: f32 = 6.;
pub const RADIUS: f32 = ROW_R + PAD;
/// The gap between a panel and the foot it opens above.
pub const GAP_ABOVE: f32 = 6.;
/// The column a check mark takes when any row of a menu has one.
const CHECK_W: f32 = 14.;
/// The cell of a row's emoji.
const LEAD_W: f32 = 20.;

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// Can be chosen (unless disabled).
    Item,
    /// A line of dim text that says how things are; never chosen.
    Status,
    /// A line between groups.
    Rule,
}

/// What stands before a row's label: a space's emoji, or the agent's mark (the Agent Space).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lead {
    Emoji(String),
    Agent,
}

/// One row of a menu; `A` is what choosing it asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row<A> {
    pub kind: RowKind,
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
    /// The row stays in view when the menu scrolls (the actions under a long list: `New
    /// Profile…`). Pinned rows are the last ones of a menu, in order.
    pub pinned: bool,
    /// An emoji before the label (a space's icon).
    pub lead: Option<Lead>,
    /// A dim hint at the row's right edge (the key that does the same: `⌃2`).
    pub hint: Option<String>,
    pub action: Option<A>,
}

impl<A> Row<A> {
    /// A row that asks for `action` when chosen.
    pub fn item(label: impl Into<String>, action: A) -> Row<A> {
        Row {
            kind: RowKind::Item,
            label: label.into(),
            checked: false,
            enabled: true,
            pinned: false,
            lead: None,
            hint: None,
            action: Some(action),
        }
    }

    /// A line of status text.
    pub fn status(label: impl Into<String>) -> Row<A> {
        Row {
            kind: RowKind::Status,
            label: label.into(),
            checked: false,
            enabled: false,
            pinned: false,
            lead: None,
            hint: None,
            action: None,
        }
    }

    /// A rule between groups.
    pub fn rule() -> Row<A> {
        Row {
            kind: RowKind::Rule,
            label: String::new(),
            checked: false,
            enabled: false,
            pinned: false,
            lead: None,
            hint: None,
            action: None,
        }
    }

    pub fn checked(mut self, on: bool) -> Row<A> {
        self.checked = on;
        self
    }

    /// Keeps the row in view when the menu scrolls.
    pub fn pinned(mut self) -> Row<A> {
        self.pinned = true;
        self
    }

    /// Puts an emoji before the label.
    pub fn lead(mut self, lead: Lead) -> Row<A> {
        self.lead = Some(lead);
        self
    }

    /// Puts a dim hint at the right edge.
    pub fn hint(mut self, hint: impl Into<String>) -> Row<A> {
        self.hint = Some(hint.into());
        self
    }

    /// This row's height in a menu.
    pub fn height(&self) -> f32 {
        match self.kind {
            RowKind::Item => ROW_H,
            RowKind::Status => STATUS_H,
            RowKind::Rule => RULE_H,
        }
    }

    /// Can the focus rest on it and can it be chosen?
    pub fn selectable(&self) -> bool {
        self.kind == RowKind::Item && self.enabled && self.action.is_some()
    }
}

/// A key a popover reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Home,
    End,
    Enter,
    Escape,
}

impl Key {
    /// The key GPUI names `name` (`Keystroke::key`), when a popover reads it.
    pub fn named(name: &str) -> Option<Key> {
        match name {
            "up" => Some(Key::Up),
            "down" => Some(Key::Down),
            "home" => Some(Key::Home),
            "end" => Some(Key::End),
            "enter" => Some(Key::Enter),
            "escape" => Some(Key::Escape),
            _ => None,
        }
    }
}

/// What a key did to an open popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome<A> {
    /// Nothing changed (the key is not for the popover, or the popover is closed).
    Nothing,
    /// The focus moved: draw again.
    Moved,
    /// Escape: the popover is closed.
    Closed,
    /// A row was chosen: the popover is closed, and this is what it asked for.
    Picked(A),
}

/// What is in an open popover. `C` is the card (what the owner draws for it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content<A, C> {
    Menu {
        rows: Vec<Row<A>>,
        /// The row the keyboard or the pointer rests on.
        focus: Option<usize>,
    },
    Card(C),
}

/// An open popover: where it hangs from and what it holds.
#[derive(Debug, Clone, PartialEq)]
struct Open<A, C> {
    /// The x of the thing it opened from, in the sidebar's own coordinates (`left_for` centres the
    /// panel on it).
    anchor: f32,
    content: Content<A, C>,
}

/// The popover's state: closed, or open with a menu or a card. Pure: no window, no GPUI.
#[derive(Debug, Clone, PartialEq)]
pub struct Popover<A, C> {
    open: Option<Open<A, C>>,
}

impl<A, C> Default for Popover<A, C> {
    fn default() -> Popover<A, C> {
        Popover { open: None }
    }
}

impl<A: Clone, C> Popover<A, C> {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Opens a menu of `rows` hanging from `anchor`; nothing has the focus until a key or the
    /// pointer asks. Whatever was open is replaced.
    pub fn open_menu(&mut self, anchor: f32, rows: Vec<Row<A>>) {
        self.open = Some(Open {
            anchor,
            content: Content::Menu { rows, focus: None },
        });
    }

    /// Opens a card hanging from `anchor`. Whatever was open is replaced.
    pub fn open_card(&mut self, anchor: f32, card: C) {
        self.open = Some(Open {
            anchor,
            content: Content::Card(card),
        });
    }

    /// Closes it. True when it was open.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    pub fn anchor(&self) -> Option<f32> {
        self.open.as_ref().map(|o| o.anchor)
    }

    pub fn content(&self) -> Option<&Content<A, C>> {
        self.open.as_ref().map(|o| &o.content)
    }

    /// The row that has the focus, when a menu is open and one does.
    pub fn focus(&self) -> Option<usize> {
        match self.content()? {
            Content::Menu { focus, .. } => *focus,
            Content::Card(_) => None,
        }
    }

    /// The pointer is over row `index`: it takes the focus when it can be chosen (a status line or
    /// a rule leaves the focus where it was). True when the focus changed.
    pub fn hover(&mut self, index: usize) -> bool {
        let Some(Open {
            content: Content::Menu { rows, focus },
            ..
        }) = self.open.as_mut()
        else {
            return false;
        };
        if rows.get(index).is_some_and(Row::selectable) && *focus != Some(index) {
            *focus = Some(index);
            return true;
        }
        false
    }

    /// Row `index` was clicked: what it asks for, and the popover closes. `None` (and it stays open)
    /// for a row that cannot be chosen.
    pub fn pick(&mut self, index: usize) -> Option<A> {
        let action = match self.open.as_ref()?.content {
            Content::Menu { ref rows, .. } => rows
                .get(index)
                .filter(|r| r.selectable())
                .and_then(|r| r.action.clone())?,
            Content::Card(_) => return None,
        };
        self.open = None;
        Some(action)
    }

    /// What `key` does. Escape closes either mode; the rest work a menu.
    pub fn key(&mut self, key: Key) -> Outcome<A> {
        let Some(open) = self.open.as_mut() else {
            return Outcome::Nothing;
        };
        if key == Key::Escape {
            self.open = None;
            return Outcome::Closed;
        }
        let Content::Menu { rows, focus } = &mut open.content else {
            return Outcome::Nothing;
        };
        let chosen: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.selectable())
            .map(|(i, _)| i)
            .collect();
        let at = focus.and_then(|f| chosen.iter().position(|&i| i == f));
        let to = match key {
            Key::Down => match at {
                Some(n) => chosen.get(n + 1).or_else(|| chosen.first()),
                None => chosen.first(),
            },
            Key::Up => match at {
                Some(0) | None => chosen.last(),
                Some(n) => chosen.get(n - 1),
            },
            Key::Home => chosen.first(),
            Key::End => chosen.last(),
            Key::Enter => {
                let action = focus
                    .and_then(|f| rows.get(f))
                    .filter(|r| r.selectable())
                    .and_then(|r| r.action.clone());
                return match action {
                    Some(action) => {
                        self.open = None;
                        Outcome::Picked(action)
                    }
                    None => Outcome::Nothing,
                };
            }
            Key::Escape => None,
        };
        match to {
            Some(&i) if *focus != Some(i) => {
                *focus = Some(i);
                Outcome::Moved
            }
            _ => Outcome::Nothing,
        }
    }
}

/// A width the geometry can use: a sidebar that is no number counts as none.
fn usable(w: f32) -> f32 {
    if w.is_finite() { w.max(0.) } else { 0. }
}

/// The width a panel gets: `want`, but never wider than the sidebar less the margin on both sides
/// (and never narrower than `MIN_W`).
pub fn width_for(want: f32, sidebar: f32) -> f32 {
    let room = (usable(sidebar) - 2. * MARGIN).max(MIN_W);
    if want.is_finite() {
        want.clamp(MIN_W, room.max(MIN_W))
    } else {
        room
    }
}

/// The left edge of a panel `width` wide that hangs from `anchor`: centred on it, then pushed back
/// inside the sidebar so that `MARGIN` is left on each side (the left margin wins when the panel is
/// wider than the room).
pub fn left_for(anchor: f32, width: f32, sidebar: f32) -> f32 {
    let widest = (usable(sidebar) - MARGIN - usable(width)).max(MARGIN);
    if !anchor.is_finite() {
        return MARGIN;
    }
    (anchor - usable(width) / 2.).clamp(MARGIN, widest)
}

/// What is kept clear above a panel, at the sidebar's top: the traffic row (where the window's
/// buttons are) and a margin.
pub const TOP_CLEAR: f32 = 48.;
/// The least tall a panel may be made, however small the window.
const MIN_H: f32 = 120.;

/// The tallest a panel may be in a window `window_h` high, when it hangs `bottom` points above the
/// window's bottom edge: it stops short of the traffic row. A card taller than that scrolls.
pub fn max_height(window_h: f32, bottom: f32) -> f32 {
    (usable(window_h) - usable(bottom) - TOP_CLEAR).max(MIN_H)
}

/// The tallest a panel may be when it hangs under something whose bottom edge is `y` points below the
/// window's top (the new-tab page's chip), in a window `window_h` high: down to a margin above the
/// window's bottom edge, with the gap under the chip. A card taller than that scrolls.
pub fn max_height_below(window_h: f32, y: f32) -> f32 {
    (usable(window_h) - usable(y) - 2. * MARGIN).max(MIN_H)
}

/// How a menu of rows fits the room it has: how tall its scrolling part may be, and whether the
/// rows need it. The pinned rows (the last ones) take their own height and never scroll; the rest
/// scroll in what is left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuFit {
    /// The tallest the scrolling part may be, in points.
    pub scroll_max: f32,
    /// The unpinned rows are taller than that: the part scrolls.
    pub scrolls: bool,
    /// How many rows scroll (the others are pinned): the focus is scrolled into view only for these.
    pub scrolling_rows: usize,
}

/// Are the rows that ask to be pinned (`Row::pinned`) really pinned in a panel at most `max_h` tall?
/// They are while they take no more than half of the room the rows have inside the panel; a menu
/// whose actions would crowd the list out (a window a few rows high) scrolls as one list instead, so
/// that no row is ever out of reach.
pub fn pinning<A>(rows: &[Row<A>], max_h: f32) -> bool {
    let pinned_h: f32 = rows.iter().filter(|r| r.pinned).map(Row::height).sum();
    let room = (usable(max_h) - 2. * BORDER - 2. * PAD).max(0.);
    pinned_h <= room / 2.
}

/// Where row `row` is among the rows that scroll in a panel at most `max_h` tall: the index the
/// scroll area knows it by (a pinned row is not in it, and is always in view), or `None` for a
/// pinned row or one that is not there.
pub fn scroll_index<A>(rows: &[Row<A>], row: usize, max_h: f32) -> Option<usize> {
    let this = rows.get(row)?;
    let pin = pinning(rows, max_h);
    (!(pin && this.pinned)).then(|| rows[..row].iter().filter(|r| !(pin && r.pinned)).count())
}

/// How far down a menu opens scrolled, in points (zero: the top): the offset that puts the first
/// checked row (the current space in the space menu, the current profile in the chip's menu) in the
/// middle of what the scroll area shows, as far as the content lets it be, so that it is on screen
/// however far down a long list it is (P6 review L2). Zero for no checked row and for a pinned one
/// (always in view). The numbers are those `menu` lays out: the padding above the rows (and below
/// them when nothing is pinned under), the rows of the scroll area, and `fit`'s room for them.
pub fn opening_offset<A>(rows: &[Row<A>], max_h: f32) -> f32 {
    let Some(checked) = rows.iter().position(|r| r.checked) else {
        return 0.;
    };
    let pin = pinning(rows, max_h);
    let held = |r: &&Row<A>| pin && r.pinned;
    if rows.get(checked).is_none_or(|r| held(&r)) {
        return 0.;
    }
    let pad_below = if rows.iter().any(|r| held(&r)) {
        0.
    } else {
        PAD
    };
    let content = PAD
        + rows
            .iter()
            .filter(|r| !held(r))
            .map(Row::height)
            .sum::<f32>()
        + pad_below;
    let view = content.min(fit(rows, max_h).scroll_max + PAD + pad_below);
    let before: f32 = rows
        .iter()
        .take(checked)
        .filter(|r| !held(r))
        .map(Row::height)
        .sum();
    let middle = PAD + before + rows.get(checked).map_or(0., Row::height) / 2.;
    (middle - view / 2.).clamp(0., (content - view).max(0.))
}

/// How `rows` fit a panel at most `max_h` points tall (`max_height`): the panel's border and the
/// padding around the rows come off, the pinned rows are kept (`pinning`), and what is left is the
/// scrolling part's room (never less than one row, so a tiny window still shows something to
/// scroll).
pub fn fit<A>(rows: &[Row<A>], max_h: f32) -> MenuFit {
    let pin = pinning(rows, max_h);
    let held = |r: &&Row<A>| pin && r.pinned;
    let pinned_h: f32 = rows.iter().filter(held).map(Row::height).sum();
    let loose_h: f32 = rows.iter().filter(|r| !held(r)).map(Row::height).sum();
    let room = (usable(max_h) - 2. * BORDER - 2. * PAD - pinned_h).max(ROW_H);
    MenuFit {
        scroll_max: room,
        scrolls: loose_h > room,
        scrolling_rows: rows.iter().filter(|r| !held(r)).count(),
    }
}

/// The panel's surface: the suggestions panel's (`theme.panel`, a one-point rule, concentric
/// corners) with a shadow so that it reads as above what is under it, `width` wide and at most
/// `max_h` tall. It takes the mouse (`occlude`): what it covers does not hover or click through it.
/// Not placed: `panel` hangs it above the foot, and an anchored element (`Foot::chip_menu`) places
/// it where the thing that opened it is.
pub fn surface(width: f32, max_h: f32, theme: Theme) -> Div {
    div()
        .w(px(width))
        .max_h(px(max_h))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme.panel)
        .border_1()
        .border_color(theme.rule)
        .rounded(px(RADIUS))
        .shadow_md()
        .text_size(px(12.))
        .text_color(theme.ink)
        .occlude()
}

/// The panel's frame: the surface, hanging `bottom` points above the foot's bottom edge and `left`
/// from the sidebar's left.
pub fn panel(left: f32, width: f32, bottom: f32, max_h: f32, theme: Theme) -> Div {
    surface(width, max_h, theme)
        .absolute()
        .bottom(px(bottom))
        .left(px(left))
}

/// What leads a row: its emoji in a 20 pt cell.
fn lead_element(lead: &Lead, theme: Theme) -> gpui::AnyElement {
    let cell = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(LEAD_W));
    match lead {
        Lead::Emoji(emoji) => cell.text_size(px(13.)).child(emoji.clone()),
        Lead::Agent => cell.child(crate::ui::mark::agent_mark(px(14.), theme.dark)),
    }
    .into_any_element()
}

/// The rows of a menu. `attach` puts the owner's handlers on row `index` (the pointer resting on
/// it, a click on it): the owner has the view context, this has none.
///
/// A menu taller than the room scrolls (`fit`): its rows are in a scroll area that `scroll` keeps
/// (the owner scrolls the focused row into view), and the pinned rows (`Row::pinned`: the actions
/// under a long list) sit under it and stay in reach.
pub fn menu<A>(
    rows: &[Row<A>],
    focus: Option<usize>,
    theme: Theme,
    scroll: &ScrollHandle,
    max_h: f32,
    attach: impl Fn(usize, Stateful<Div>) -> Stateful<Div>,
) -> Div {
    let checks = rows.iter().any(|r| r.checked);
    let build = |i: usize, row: &Row<A>| -> gpui::AnyElement {
        match row.kind {
            RowKind::Rule => div()
                .id(("pop-rule", i))
                .flex_none()
                .h(px(1.))
                .mx(px(4.))
                .my(px(3.))
                .bg(theme.rule)
                .into_any_element(),
            RowKind::Status => div()
                .id(("pop-status", i))
                .flex()
                .flex_none()
                .items_center()
                .h(px(STATUS_H))
                .px(px(8.))
                .text_size(px(11.))
                .text_color(theme.ink_dim)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(row.label.clone())
                .into_any_element(),
            RowKind::Item => {
                let ink = if row.enabled {
                    theme.ink
                } else {
                    theme.ink_dim
                };
                let base = div()
                    .id(("pop-row", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .h(px(ROW_H))
                    .px(px(8.))
                    .rounded(px(ROW_R))
                    .text_color(ink)
                    .when(focus == Some(i) && row.selectable(), |d| {
                        d.bg(theme.panel_chosen)
                    })
                    .when(checks, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .w(px(CHECK_W))
                                .text_color(theme.ink)
                                .child(if row.checked { "\u{2713}" } else { "" }),
                        )
                    })
                    .children(row.lead.as_ref().map(|l| lead_element(l, theme)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(row.label.clone()),
                    )
                    .children(row.hint.as_ref().map(|hint| {
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(theme.ink_dim)
                            .child(hint.clone())
                    }));
                attach(i, base).into_any_element()
            }
        }
    };
    let fit = fit(rows, max_h);
    let pin = pinning(rows, max_h);
    let (loose, pinned): (Vec<_>, Vec<_>) = rows
        .iter()
        .enumerate()
        .partition(|(_, r)| !(pin && r.pinned));
    let loose: Vec<gpui::AnyElement> = loose.iter().map(|(i, r)| build(*i, r)).collect();
    let pinned: Vec<gpui::AnyElement> = pinned.iter().map(|(i, r)| build(*i, r)).collect();
    let has_pinned = !pinned.is_empty();
    // The scroll area carries the padding above (and below, when nothing is pinned under it).
    let pad_below = if has_pinned { 0. } else { PAD };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .id("pop-scroll")
                .flex()
                .flex_col()
                .px(px(PAD))
                .pt(px(PAD))
                .when(!has_pinned, |d| d.pb(px(PAD)))
                .max_h(px(fit.scroll_max + PAD + pad_below))
                .overflow_y_scroll()
                .track_scroll(scroll)
                .children(loose),
        )
        .when(has_pinned, |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .px(px(PAD))
                    .pb(px(PAD))
                    .children(pinned),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    type Pop = Popover<&'static str, &'static str>;

    fn rows() -> Vec<Row<&'static str>> {
        vec![
            Row::status("Signed in"),
            Row::rule(),
            Row::item("Rename", "rename"),
            Row::item("Icon", "icon"),
            Row {
                enabled: false,
                ..Row::item("Move Left", "left")
            },
            Row::item("Delete", "delete"),
        ]
    }

    #[test]
    fn a_new_popover_is_closed_and_a_key_does_nothing() {
        let mut pop = Pop::default();
        assert!(!pop.is_open());
        assert_eq!(pop.key(Key::Down), Outcome::Nothing);
        assert_eq!(pop.key(Key::Escape), Outcome::Nothing);
        assert!(!pop.close());
        assert_eq!(pop.focus(), None);
        assert_eq!(pop.pick(0), None);
        assert!(!pop.hover(0));
    }

    #[test]
    fn down_and_up_skip_what_cannot_be_chosen_and_wrap() {
        let mut pop = Pop::default();
        pop.open_menu(40., rows());
        assert_eq!(pop.focus(), None);
        // Down from nothing goes to the first row that can be chosen (the status line and the
        // rule are not, and neither is the disabled one).
        assert_eq!(pop.key(Key::Down), Outcome::Moved);
        assert_eq!(pop.focus(), Some(2));
        assert_eq!(pop.key(Key::Down), Outcome::Moved);
        assert_eq!(pop.focus(), Some(3));
        // The disabled "Move Left" at 4 is stepped over.
        assert_eq!(pop.key(Key::Down), Outcome::Moved);
        assert_eq!(pop.focus(), Some(5));
        // Past the last it wraps to the first.
        assert_eq!(pop.key(Key::Down), Outcome::Moved);
        assert_eq!(pop.focus(), Some(2));
        // Up from the first wraps to the last, and steps back over the disabled row.
        assert_eq!(pop.key(Key::Up), Outcome::Moved);
        assert_eq!(pop.focus(), Some(5));
        assert_eq!(pop.key(Key::Up), Outcome::Moved);
        assert_eq!(pop.focus(), Some(3));
        // Up from nothing goes to the last.
        pop.open_menu(40., rows());
        assert_eq!(pop.key(Key::Up), Outcome::Moved);
        assert_eq!(pop.focus(), Some(5));
        assert_eq!(pop.key(Key::Home), Outcome::Moved);
        assert_eq!(pop.focus(), Some(2));
        assert_eq!(pop.key(Key::End), Outcome::Moved);
        assert_eq!(pop.focus(), Some(5));
        // Already there: nothing to redraw.
        assert_eq!(pop.key(Key::End), Outcome::Nothing);
    }

    #[test]
    fn enter_picks_the_focused_row_and_closes() {
        let mut pop = Pop::default();
        pop.open_menu(40., rows());
        // Nothing has the focus: Enter does nothing, and the menu stays.
        assert_eq!(pop.key(Key::Enter), Outcome::Nothing);
        assert!(pop.is_open());
        pop.key(Key::Down);
        pop.key(Key::Down);
        assert_eq!(pop.key(Key::Enter), Outcome::Picked("icon"));
        assert!(!pop.is_open());
        // A closed popover has nothing to pick.
        assert_eq!(pop.key(Key::Enter), Outcome::Nothing);
    }

    #[test]
    fn escape_closes_a_menu_and_a_card() {
        let mut pop = Pop::default();
        pop.open_menu(40., rows());
        assert_eq!(pop.key(Key::Escape), Outcome::Closed);
        assert!(!pop.is_open());
        pop.open_card(40., "new space");
        assert!(pop.is_open());
        // The card's keys are its own: the arrows do nothing to it, Escape closes it.
        assert_eq!(pop.key(Key::Down), Outcome::Nothing);
        assert_eq!(pop.key(Key::Enter), Outcome::Nothing);
        assert!(pop.is_open());
        assert_eq!(pop.key(Key::Escape), Outcome::Closed);
        assert!(!pop.is_open());
    }

    #[test]
    fn the_pointer_takes_the_focus_only_on_rows_that_can_be_chosen() {
        let mut pop = Pop::default();
        pop.open_menu(40., rows());
        assert!(!pop.hover(0), "a status line");
        assert!(!pop.hover(1), "a rule");
        assert!(!pop.hover(4), "a disabled row");
        assert!(!pop.hover(99), "no such row");
        assert_eq!(pop.focus(), None);
        assert!(pop.hover(3));
        assert_eq!(pop.focus(), Some(3));
        // The same row again changes nothing; a status line leaves the focus where it was.
        assert!(!pop.hover(3));
        assert!(!pop.hover(0));
        assert_eq!(pop.focus(), Some(3));
        // The keyboard goes on from where the pointer is.
        assert_eq!(pop.key(Key::Down), Outcome::Moved);
        assert_eq!(pop.focus(), Some(5));
    }

    #[test]
    fn a_click_picks_a_row_that_can_be_chosen_and_closes() {
        let mut pop = Pop::default();
        pop.open_menu(40., rows());
        assert_eq!(pop.pick(0), None, "a status line");
        assert_eq!(pop.pick(4), None, "a disabled row");
        assert_eq!(pop.pick(99), None);
        assert!(pop.is_open());
        assert_eq!(pop.pick(5), Some("delete"));
        assert!(!pop.is_open());
        // A card has no rows to click.
        pop.open_card(40., "card");
        assert_eq!(pop.pick(0), None);
        assert!(pop.is_open());
    }

    #[test]
    fn opening_again_replaces_what_was_open() {
        let mut pop = Pop::default();
        pop.open_menu(10., rows());
        pop.key(Key::Down);
        pop.open_card(70., "card");
        assert_eq!(pop.anchor(), Some(70.));
        assert_eq!(pop.content(), Some(&Content::Card("card")));
        assert_eq!(pop.focus(), None);
        assert!(pop.close());
        assert_eq!(pop.anchor(), None);
    }

    #[test]
    fn a_menu_with_nothing_to_choose_takes_no_focus() {
        let mut pop = Pop::default();
        pop.open_menu(10., vec![Row::status("Nothing here"), Row::rule()]);
        for key in [Key::Down, Key::Up, Key::Home, Key::End, Key::Enter] {
            assert_eq!(pop.key(key), Outcome::Nothing, "{key:?}");
        }
        assert!(pop.is_open());
    }

    #[test]
    fn keys_are_named_as_gpui_names_them() {
        assert_eq!(Key::named("up"), Some(Key::Up));
        assert_eq!(Key::named("down"), Some(Key::Down));
        assert_eq!(Key::named("home"), Some(Key::Home));
        assert_eq!(Key::named("end"), Some(Key::End));
        assert_eq!(Key::named("enter"), Some(Key::Enter));
        assert_eq!(Key::named("escape"), Some(Key::Escape));
        assert_eq!(Key::named("a"), None);
        assert_eq!(Key::named("tab"), None);
    }

    /// The panel stays inside the sidebar's width, at its narrowest (180 points) and wider: centred
    /// on its anchor when there is room, pushed back by the margin when there is not.
    #[test]
    fn the_panel_stays_inside_the_sidebar() {
        for sidebar in [180., 240., 420.] {
            let width = width_for(MENU_W, sidebar);
            assert!(width <= sidebar - 2. * MARGIN, "{sidebar}: {width}");
            for anchor in [
                0.,
                13.,
                40.,
                90.,
                sidebar / 2.,
                sidebar - 13.,
                sidebar,
                9_999.,
            ] {
                let left = left_for(anchor, width, sidebar);
                assert!(left >= MARGIN, "{sidebar}/{anchor}: left {left}");
                assert!(
                    left + width <= sidebar - MARGIN + 0.001,
                    "{sidebar}/{anchor}: right edge {}",
                    left + width
                );
            }
        }
        // Centred when it fits: an anchor in the middle of 420.
        assert_eq!(left_for(210., 200., 420.), 110.);
        // Pushed in from the left and from the right.
        assert_eq!(left_for(20., 200., 420.), MARGIN);
        assert_eq!(left_for(400., 200., 420.), 420. - MARGIN - 200.);
    }

    #[test]
    fn a_tall_panel_stops_short_of_the_traffic_row_and_never_below_its_minimum() {
        // 800 high, hanging 42 above the bottom: up to 48 from the top.
        assert_eq!(max_height(800., 42.), 800. - 42. - TOP_CLEAR);
        // At the window's minimum height (360) a New Space card scrolls.
        assert_eq!(max_height(360., 42.), 270.);
        assert_eq!(max_height(100., 42.), MIN_H);
        assert_eq!(max_height(f32::NAN, 42.), MIN_H);
        assert_eq!(max_height(800., f32::NAN), 800. - TOP_CLEAR);
    }

    /// P6: a panel under the new-tab page's chip may be as tall as the room below the chip less a
    /// margin and the gap, and never below its minimum.
    #[test]
    fn a_panel_under_the_chip_has_the_room_below_it() {
        assert_eq!(max_height_below(800., 60.), 800. - 60. - 2. * MARGIN);
        assert_eq!(max_height_below(360., 60.), 360. - 60. - 16.);
        assert_eq!(max_height_below(100., 60.), MIN_H);
        assert_eq!(max_height_below(f32::NAN, 60.), MIN_H);
        assert_eq!(max_height_below(800., f32::NAN), 800. - 2. * MARGIN);
    }

    #[test]
    fn a_panel_wider_than_the_room_is_narrowed_and_a_bad_width_cannot_break_it() {
        // At 180 a 212 wide menu is narrowed to the room (164); the card's 232 too.
        assert_eq!(width_for(MENU_W, 180.), 164.);
        assert_eq!(width_for(232., 180.), 164.);
        // At 240 the menu fits; at 420 the card fits.
        assert_eq!(width_for(MENU_W, 240.), MENU_W);
        assert_eq!(width_for(232., 420.), 232.);
        // No number, and a sidebar too small to hold the minimum: the minimum, margin first.
        assert_eq!(width_for(f32::NAN, 240.), 224.);
        assert_eq!(width_for(MENU_W, f32::NAN), MIN_W);
        assert_eq!(width_for(MENU_W, 20.), MIN_W);
        assert_eq!(left_for(f32::NAN, 100., 240.), MARGIN);
        assert_eq!(left_for(50., f32::NAN, f32::NAN), MARGIN);
        assert_eq!(left_for(50., 300., 100.), MARGIN);
    }

    // ---- M2: a menu taller than the room scrolls, and its actions stay in reach -----------------

    fn spaces_menu(n: usize) -> Vec<Row<&'static str>> {
        (0..n).map(|_| Row::item("Space", "enter")).collect()
    }

    /// 32 spaces (the most there are) at the narrowest sidebar: 3 icons show and the "…" menu has
    /// 29 rows, 29 * 26 + 8 = 762 pt against the 710 pt a window 800 high gives it. The old menu
    /// cut off the last three; now it scrolls, and keeps scrolling at 600 pt and at the smallest
    /// window.
    #[test]
    fn a_menu_of_29_rows_scrolls_in_every_window_that_cannot_hold_it() {
        let rows = spaces_menu(29);
        let tall = fit(&rows, max_height(800., 42.));
        assert_eq!(max_height(800., 42.), 710.);
        assert!(tall.scrolls, "{tall:?}");
        assert_eq!(tall.scroll_max, 710. - 2. - 2. * PAD);
        assert_eq!(tall.scrolling_rows, 29);
        assert!(fit(&rows, max_height(600., 42.)).scrolls);
        assert!(fit(&rows, max_height(360., 42.)).scrolls);
        // A window that holds all 29 rows does not scroll.
        assert!(!fit(&rows, 29. * ROW_H + 2. * PAD + 2.).scrolls);
        assert!(fit(&rows, 29. * ROW_H + 2. * PAD + 1.).scrolls);
        // A short menu never does.
        assert!(!fit(&spaces_menu(4), max_height(360., 42.)).scrolls);
    }

    /// The pinned rows keep their own room: whatever the menu and the window, the scrolling part
    /// plus the pinned rows plus the chrome never go past the panel's height (the minimum of one
    /// row left to scroll aside, for a window too small to matter).
    #[test]
    fn the_scrolling_part_and_the_pinned_rows_never_exceed_the_panel() {
        for pinned in [0_usize, 1, 3] {
            for n in 0..=40_usize {
                let mut rows = spaces_menu(n);
                if pinned > 0 {
                    rows.push(Row::rule().pinned());
                    rows.extend((0..pinned).map(|_| Row::item("Action", "act").pinned()));
                }
                for window in (360..=1200).step_by(60) {
                    let max_h = max_height(f32::from(u16::try_from(window).unwrap()), 42.);
                    let f = fit(&rows, max_h);
                    let loose: f32 = rows.iter().filter(|r| !r.pinned).map(Row::height).sum();
                    let held: f32 = rows.iter().filter(|r| r.pinned).map(Row::height).sum();
                    let drawn = 2. + 2. * PAD + loose.min(f.scroll_max) + held;
                    assert!(
                        drawn <= max_h + ROW_H,
                        "{n} rows, {pinned} pinned, window {window}: {drawn} > {max_h}"
                    );
                    assert_eq!(f.scrolls, loose > f.scroll_max);
                    assert_eq!(f.scrolling_rows, n);
                    assert!(f.scroll_max >= ROW_H);
                }
            }
        }
    }

    /// 16 profiles (the most there are) in a 600 pt window: the list scrolls and the three
    /// actions under it, with their rule, stay pinned in full.
    #[test]
    fn the_actions_under_a_long_list_stay_in_reach() {
        let mut rows = spaces_menu(16);
        rows.push(Row::rule().pinned());
        rows.push(Row::item("New Profile\u{2026}", "new").pinned());
        rows.push(Row::item("Rename Profile\u{2026}", "rename").pinned());
        rows.push(Row::item("Delete Profile\u{2026}", "delete").pinned());
        let f = fit(&rows, max_height(600., 42.));
        assert!(f.scrolls);
        assert_eq!(f.scrolling_rows, 16);
        // The pinned rows' 7 + 3 * 26 points come off what the list may take.
        assert_eq!(f.scroll_max, 510. - 2. - 2. * PAD - (RULE_H + 3. * ROW_H));
        // The menu is all the rows in order: the keyboard walks them as one list.
        let mut pop = Popover::<&str, &str>::default();
        pop.open_menu(40., rows);
        assert_eq!(pop.key(Key::End), Outcome::Moved);
        assert_eq!(pop.focus(), Some(19));
    }

    /// Nothing, or a number that is none, leaves a row to scroll.
    #[test]
    fn a_window_too_small_or_not_a_number_still_gets_a_row_to_scroll() {
        let rows = spaces_menu(10);
        assert_eq!(fit(&rows, 0.).scroll_max, ROW_H);
        assert_eq!(fit(&rows, f32::NAN).scroll_max, ROW_H);
        assert_eq!(fit(&rows, f32::NEG_INFINITY).scroll_max, ROW_H);
        assert!(fit(&rows, 0.).scrolls);
        assert!(!fit::<&str>(&[], 0.).scrolls);
    }

    #[test]
    fn a_rows_height_is_what_the_menu_draws() {
        assert_eq!(Row::item("x", 1).height(), ROW_H);
        assert_eq!(Row::<u8>::status("x").height(), STATUS_H);
        assert_eq!(Row::<u8>::rule().height(), RULE_H);
        // A rule is a 1 pt line with 3 pt above and below.
        assert_eq!(RULE_H, 1. + 2. * 3.);
        assert!(Row::item("x", 1).pinned().pinned);
        assert!(!Row::item("x", 1).pinned);
    }

    /// Source: the rows scroll in an area the owner can scroll to the focused row, and the pinned
    /// rows are not inside it.
    #[test]
    fn the_menu_scrolls_its_loose_rows_and_not_its_pinned_ones() {
        let source = include_str!("popover.rs");
        let menu = between(source, "pub fn menu<A>(", "#[cfg(test)]");
        assert!(menu.contains(".overflow_y_scroll()"));
        assert!(menu.contains(".track_scroll(scroll)"));
        assert!(menu.contains(".max_h(px(fit.scroll_max"));
        let scroll_at = menu.find(".track_scroll(scroll)").unwrap();
        let pinned_at = menu.find(".children(pinned)").unwrap();
        assert!(
            scroll_at < pinned_at,
            "the pinned rows come after the scroll area"
        );
        assert!(menu.contains(".children(loose)"));
    }

    fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
        let from = source.find(start).unwrap_or(0);
        let rest = &source[from..];
        let to = rest.find(end).unwrap_or(rest.len());
        &rest[..to]
    }

    #[test]
    fn the_focused_row_is_scrolled_to_by_its_place_among_the_rows_that_scroll() {
        let mut rows = spaces_menu(5);
        rows.push(Row::rule().pinned());
        rows.push(Row::item("New", "new").pinned());
        let tall = max_height(800., 42.);
        for i in 0..5 {
            assert_eq!(scroll_index(&rows, i, tall), Some(i));
        }
        // A pinned row is always in view; a row that is not there has no place.
        assert_eq!(scroll_index(&rows, 5, tall), None);
        assert_eq!(scroll_index(&rows, 6, tall), None);
        assert_eq!(scroll_index(&rows, 7, tall), None);
        // With a status line and a rule on top of the list they count as rows of the area.
        let mut head = vec![Row::status("Signed in"), Row::rule()];
        head.extend(spaces_menu(2));
        assert_eq!(scroll_index(&head, 3, tall), Some(3));
    }

    /// P6: a long menu of actions (the space menu's: a dozen rows under the spaces) is pinned only
    /// while it leaves the list room; in a window a few rows high the whole menu scrolls as one
    /// list, so that no row is ever out of reach, and `fit`, `scroll_index` and the drawing agree.
    #[test]
    fn pinned_rows_are_pinned_only_while_they_leave_the_list_room() {
        let mut rows = spaces_menu(6);
        rows.push(Row::rule().pinned());
        rows.extend((0..8).map(|_| Row::item("Action", "act").pinned()));
        let held_h = RULE_H + 8. * ROW_H;
        // A tall window: the actions are pinned.
        let tall = max_height(1000., 42.);
        assert!(pinning(&rows, tall));
        let f = fit(&rows, tall);
        assert_eq!(f.scrolling_rows, 6);
        assert_eq!(f.scroll_max, tall - 2. - 2. * PAD - held_h);
        assert_eq!(scroll_index(&rows, 7, tall), None);
        // The smallest window (360): half the room is less than the actions' height, so nothing is
        // pinned and every row scrolls, in order.
        let small = max_height(360., 42.);
        assert!(held_h > (small - 2. - 2. * PAD) / 2.);
        assert!(!pinning(&rows, small));
        let f = fit(&rows, small);
        assert_eq!(f.scrolling_rows, rows.len());
        assert_eq!(f.scroll_max, small - 2. - 2. * PAD);
        assert!(f.scrolls);
        assert_eq!(scroll_index(&rows, 7, small), Some(7));
        assert_eq!(scroll_index(&rows, 14, small), Some(14));
        // No pinned row, nothing to give up; a number that is none pins nothing (the room is nil).
        assert!(pinning(&spaces_menu(4), small));
        assert!(!pinning(&rows, f32::NAN));
        // The drawing partitions by the same rule (source: a window cannot be built in a test).
        let source = include_str!("popover.rs");
        let menu = between(source, "pub fn menu<A>(", "#[cfg(test)]");
        assert!(menu.contains("let pin = pinning(rows, max_h);"));
        assert!(menu.contains(".partition(|(_, r)| !(pin && r.pinned))"));
    }

    /// P6: a row carries an emoji before its label and a hint after it.
    #[test]
    fn a_row_carries_a_lead_and_a_hint() {
        let row = Row::item("Work", 7)
            .checked(true)
            .lead(Lead::Emoji("\u{1f4bc}".to_owned()))
            .hint("\u{2303}2")
            .pinned();
        assert_eq!(
            (
                &row.label,
                row.checked,
                &row.lead,
                &row.hint,
                row.pinned,
                row.enabled,
                row.kind,
                row.action
            ),
            (
                &"Work".to_owned(),
                true,
                &Some(Lead::Emoji("\u{1f4bc}".to_owned())),
                &Some("\u{2303}2".to_owned()),
                true,
                true,
                RowKind::Item,
                Some(7)
            )
        );
        // A plain row has neither.
        assert_eq!(Row::item("x", 1).lead, None);
        assert_eq!(Row::item("x", 1).hint, None);
        // A lead or a hint does not make a status line choosable.
        assert!(!Row::<u8>::status("s").hint("h").selectable());
    }

    /// P6 review L2: a menu opens scrolled to its checked row (the current space), whatever its place
    /// in a long list, in a tall window that pins the actions and in a short one that scrolls the
    /// whole menu: the offset puts the row inside what the scroll area shows (and in its middle where
    /// the list lets it); with nothing checked, or the check on a pinned row (always in view), it
    /// opens at the top. (Found in the real app: asking GPUI to scroll to an item on the first
    /// frame does nothing, the area has no size yet; the offset is set directly.)
    #[test]
    fn a_menu_opens_scrolled_to_its_checked_row() {
        let mut rows: Vec<Row<&'static str>> = (0..32)
            .map(|n| Row::item(format!("Space {n}"), "enter").checked(n == 19))
            .collect();
        rows.push(Row::rule().pinned());
        // Enough pinned actions that the smallest window cannot hold them and scrolls it all.
        rows.extend((0..11).map(|n| Row::item(format!("Action {n}"), "act").pinned()));
        assert!(pinning(&rows, max_height(1000., 42.)));
        assert!(!pinning(&rows, max_height(360., 42.)));
        // What the scroll area shows: `fit.scroll_max` plus the padding above it (a pinned run
        // under it carries the padding below), and where row 19 lies in its content.
        for window_h in [1000., 360.] {
            let max_h = max_height(window_h, 42.);
            let offset = opening_offset(&rows, max_h);
            let pin = pinning(&rows, max_h);
            let view = fit(&rows, max_h).scroll_max + PAD + if pin { 0. } else { PAD };
            let top = PAD + 19. * ROW_H;
            assert!(offset > 0., "window {window_h}: a row far down must scroll");
            assert!(
                offset <= top && top + ROW_H <= offset + view,
                "window {window_h}: row 19 ({top}..{}) is outside {offset}..{}",
                top + ROW_H,
                offset + view
            );
            // Centred, as far as the content lets it be.
            assert!(
                (top + ROW_H / 2. - (offset + view / 2.)).abs() < 0.01,
                "window {window_h}"
            );
        }
        // The first rows are already in view: the top. Nothing checked: the top.
        rows[19].checked = false;
        assert_eq!(opening_offset(&rows, max_height(1000., 42.)), 0.);
        rows[1].checked = true;
        assert_eq!(opening_offset(&rows, max_height(1000., 42.)), 0.);
        // The last of the list cannot be centred: it goes as far as the content goes, no further.
        rows[1].checked = false;
        rows[31].checked = true;
        let max_h = max_height(1000., 42.);
        let view = fit(&rows, max_h).scroll_max + PAD;
        let content = PAD + 32. * ROW_H;
        assert_eq!(opening_offset(&rows, max_h), content - view);
        // A check on a pinned row (a profile) is always in view: the top...
        rows[31].checked = false;
        rows[33].checked = true;
        assert_eq!(opening_offset(&rows, max_height(1000., 42.)), 0.);
        // ...but where the pinned rows give way and everything scrolls, it is a row like the others.
        assert!(opening_offset(&rows, max_height(360., 42.)) > 0.);
        // A short menu that fits has nothing to scroll.
        let short = vec![Row::item("A", "a").checked(true), Row::item("B", "b")];
        assert_eq!(opening_offset(&short, max_height(1000., 42.)), 0.);
    }
}
