//! A page's right-click menu on Windows, in Emblem's own style (#154, parity `G-09`; the design is
//! `docs/emblem/design/win-context-menu.png`). The Mac keeps the system's menu.
//!
//! WebView2 says what is in the menu and does what is picked (`emblem_web_wv2::context_menu`); this
//! module draws it in an overlay above the page and answers once.
//!
//! - **Pure part:** `Menu` (which panels are open, what the pointer and the keys do), `place_root`
//!   and `place_sub` (where a panel goes), `label_of` (Windows' `&` access keys).
//! - **One overlay** holds the menu and its open submenus. It has the keyboard while it is open.
//! - **It closes** on Esc, on a press or a wheel turn outside it (`Overlay::watch_outside`), when it
//!   loses the keyboard, when Alt goes down, and when another tab comes up. Closed with nothing picked, the answer is dropped, which tells WebView2
//!   so. No menu, no window (idle cost 0).
//! - **A pick** gives the page the keyboard back before WebView2 hears of it: Copy and Paste act on
//!   what has it.

use std::cell::RefCell;
use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, BoxShadow, Context, Div, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, ScrollEvent, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, TextRun, Window, WindowHandle, div, point,
    prelude::FluentBuilder as _, px, size,
};

use emblem_primitives::SurfaceId;

use crate::app::Browser;
use crate::platform::context_menu::{MenuAnswer, PageMenu, Row};
use crate::platform::sys::outside_watch::{Outside, OutsideWatch};
use crate::platform::sys::{Overlay, trampoline};
use crate::ui::guarded;
use crate::ui::offer_list::Frame;
use crate::ui::page_slot::SharedHost;
use crate::ui::popover::{self, MENU_W, PAD, ROW_H, RULE_H};
use crate::ui::theme::Theme;
use crate::ui::window::{WindowView, limit_drawables};

/// The room kept between a panel and the window's edges.
const MARGIN: f32 = 4.;
/// How far a submenu lies over the panel it opens from.
const OVERLAP: f32 = 6.;
/// The panel's own border.
const BORDER: f32 = 1.;
const LABEL_SIZE: f32 = 12.;
const HINT_SIZE: f32 = 11.;
/// The padding at each end of a row, the least gap before its shortcut, and a check mark's column.
const ROW_PAD: f32 = 8.;
const HINT_GAP: f32 = 24.;
const CHECK_W: f32 = 18.;
const DISABLED: f32 = 0.45;
/// Room around the panels for their shadow, inside the overlay.
const RING: f32 = 20.;
const RING_BOTTOM: f32 = 32.;
/// How long the pointer rests on a row before a submenu opens or closes: on the way to a submenu it
/// crosses other rows.
const SETTLE: Duration = Duration::from_millis(180);
/// How long a press outside the menu may take to give something the keyboard, before the page has it
/// back.
const PRESSED: Duration = Duration::from_millis(200);
const CHEVRON: &str = "\u{203a}";

/// One row, as it is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Rule,
    Command {
        label: String,
        access: Option<char>,
        hint: String,
        id: i32,
        enabled: bool,
        checked: bool,
    },
    Sub {
        label: String,
        access: Option<char>,
        enabled: bool,
        lines: Vec<Line>,
    },
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Rule => RULE_H,
            Line::Command { .. } | Line::Sub { .. } => ROW_H,
        }
    }

    fn selectable(&self) -> bool {
        match self {
            Line::Rule => false,
            Line::Command { enabled, .. } | Line::Sub { enabled, .. } => *enabled,
        }
    }

    fn access(&self) -> Option<char> {
        match self {
            Line::Rule => None,
            Line::Command { access, .. } | Line::Sub { access, .. } => *access,
        }
    }
}

/// A label without its `&` marks, and the letter one of them marks (`"&Copy"`: `"Copy"`, `c`;
/// `"A && B"`: `"A & B"`, none).
fn label_of(raw: &str) -> (String, Option<char>) {
    let mut label = String::with_capacity(raw.len());
    let mut access = None;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            label.push(c);
            continue;
        }
        if let Some(next) = chars.next() {
            if next != '&' && access.is_none() {
                access = next.to_lowercase().next();
            }
            label.push(next);
        }
    }
    (label, access)
}

fn lines_of(rows: &[Row]) -> Vec<Line> {
    rows.iter()
        .map(|row| match row {
            Row::Separator => Line::Rule,
            Row::Item {
                label,
                shortcut,
                command_id,
                enabled,
                checked,
                ..
            } => {
                let (label, access) = label_of(label);
                Line::Command {
                    label,
                    access,
                    hint: shortcut.clone(),
                    id: *command_id,
                    enabled: *enabled,
                    checked: *checked,
                }
            }
            Row::Submenu {
                label,
                enabled,
                rows,
            } => {
                let (label, access) = label_of(label);
                Line::Sub {
                    label,
                    access,
                    enabled: *enabled,
                    lines: lines_of(rows),
                }
            }
        })
        .collect()
}

/// A key the menu reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Enter,
    Escape,
    Letter(char),
}

impl Key {
    fn named(name: &str) -> Option<Key> {
        Some(match name {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "enter" => Key::Enter,
            "escape" => Key::Escape,
            _ => {
                let mut chars = name.chars();
                let first = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                Key::Letter(first.to_lowercase().next()?)
            }
        })
    }
}

/// What a key or a click did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Did {
    Nothing,
    Changed,
    Close,
    Pick(i32),
}

/// One open panel.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Level {
    lines: Vec<Line>,
    focus: Option<usize>,
}

/// The open panels: the menu, then the submenu open from it, and so on. Every level but the last has
/// the focus on the row its submenu opened from, except while the pointer crosses other rows.
#[derive(Debug, Clone, PartialEq)]
struct Menu {
    levels: Vec<Level>,
    /// The row each submenu opened from: `opened[n]` is in `levels[n]`.
    opened: Vec<usize>,
    /// The level the keys work.
    at: usize,
    /// Where the pointer was last seen over a row, in points of the main window.
    pointer: Option<(f32, f32)>,
    /// Counts what the pointer and the keys did: only the last of it settles.
    moves: usize,
}

impl Menu {
    fn new(lines: Vec<Line>) -> Menu {
        Menu {
            levels: vec![Level { lines, focus: None }],
            opened: Vec::new(),
            at: 0,
            pointer: None,
            moves: 0,
        }
    }

    /// Closes every submenu below `level`.
    fn close_below(&mut self, level: usize) {
        self.levels.truncate(level + 1);
        self.opened.truncate(level);
        self.at = self.at.min(level);
    }

    /// Opens the submenu of row `row` of `level`. False when that row has none to open.
    fn open(&mut self, level: usize, row: usize) -> bool {
        let Some(Line::Sub {
            enabled: true,
            lines,
            ..
        }) = self.levels.get(level).and_then(|l| l.lines.get(row))
        else {
            return false;
        };
        let lines = lines.clone();
        self.close_below(level);
        if let Some(l) = self.levels.get_mut(level) {
            l.focus = Some(row);
        }
        self.levels.push(Level { lines, focus: None });
        self.opened.push(row);
        true
    }

    /// Opens a submenu from the keyboard: its first row has the focus.
    fn enter(&mut self, level: usize, row: usize) -> Did {
        if !self.open(level, row) {
            return Did::Nothing;
        }
        self.at = level + 1;
        self.key(Key::Home);
        Did::Changed
    }

    /// The pointer is over a row, at `at` in the main window. When that moved the focus: what to
    /// `settle` once it has rested there.
    ///
    /// The overlay moves when a submenu opens to the left or reaches above the menu, and Windows then
    /// tells of a pointer that has not moved at a new place *in the overlay*. That is no move: the
    /// keyboard keeps its row.
    fn hover(&mut self, level: usize, row: usize, at: (f32, f32)) -> Option<usize> {
        let moved = self
            .pointer
            .is_none_or(|p| (p.0 - at.0).abs() >= 1. || (p.1 - at.1).abs() >= 1.);
        if !moved {
            return None;
        }
        self.pointer = Some(at);
        if !self
            .levels
            .get(level)
            .and_then(|l| l.lines.get(row))
            .is_some_and(Line::selectable)
        {
            return None;
        }
        let before = (self.at, self.focused());
        // It got here through the rows these submenus opened from, whatever it crossed since.
        for (l, &from) in self.levels.iter_mut().zip(&self.opened).take(level) {
            l.focus = Some(from);
        }
        if let Some(l) = self.levels.get_mut(level) {
            l.focus = Some(row);
        }
        self.at = level;
        if (self.at, self.focused()) == before {
            return None;
        }
        self.moves = self.moves.wrapping_add(1);
        Some(self.moves)
    }

    /// The row with the focus, at every level.
    fn focused(&self) -> Vec<Option<usize>> {
        self.levels.iter().map(|l| l.focus).collect()
    }

    /// The pointer has rested since `hover` answered `due`: the submenu of the row under it opens,
    /// any other closes. True when something did.
    fn settle(&mut self, due: usize) -> bool {
        if due != self.moves {
            return false;
        }
        let level = self.at;
        let Some(row) = self.levels.get(level).and_then(|l| l.focus) else {
            return false;
        };
        if self.opened.get(level) == Some(&row) {
            return false;
        }
        let had = self.levels.len();
        self.close_below(level);
        self.open(level, row) || self.levels.len() != had
    }

    /// A row was clicked.
    fn click(&mut self, level: usize, row: usize) -> Did {
        match self.levels.get(level).and_then(|l| l.lines.get(row)) {
            Some(Line::Command {
                enabled: true, id, ..
            }) => Did::Pick(*id),
            Some(Line::Sub { enabled: true, .. }) => {
                if self.opened.get(level) != Some(&row) {
                    self.open(level, row);
                }
                Did::Changed
            }
            _ => Did::Nothing,
        }
    }

    fn key(&mut self, key: Key) -> Did {
        // The row the pointer rested on is not the keyboard's.
        self.moves = self.moves.wrapping_add(1);
        let level = self.at;
        let Some(this) = self.levels.get(level) else {
            return Did::Nothing;
        };
        let rows: Vec<usize> = this
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.selectable())
            .map(|(i, _)| i)
            .collect();
        let focus = this.focus;
        let here = focus.and_then(|f| rows.iter().position(|&i| i == f));
        let to = match key {
            Key::Escape => return Did::Close,
            Key::Left => {
                if level == 0 {
                    return Did::Nothing;
                }
                self.close_below(level - 1);
                return Did::Changed;
            }
            Key::Right => return focus.map_or(Did::Nothing, |row| self.enter(level, row)),
            Key::Enter => return focus.map_or(Did::Nothing, |row| self.choose(level, row)),
            Key::Letter(c) => {
                let mut hits = rows
                    .iter()
                    .copied()
                    .filter(|&i| this.lines.get(i).and_then(Line::access) == Some(c));
                let first = hits.next();
                match (first, hits.next()) {
                    (Some(only), None) => return self.choose(level, only),
                    // Several rows share the letter: it goes round them.
                    (Some(first), Some(_)) => rows
                        .iter()
                        .copied()
                        .filter(|&i| this.lines.get(i).and_then(Line::access) == Some(c))
                        .find(|&i| focus.is_some_and(|f| i > f))
                        .or(Some(first)),
                    _ => None,
                }
            }
            Key::Down => match here {
                Some(n) => rows.get(n + 1).or_else(|| rows.first()).copied(),
                None => rows.first().copied(),
            },
            Key::Up => match here {
                Some(0) | None => rows.last().copied(),
                Some(n) => rows.get(n - 1).copied(),
            },
            Key::Home => rows.first().copied(),
            Key::End => rows.last().copied(),
        };
        let Some(to) = to.filter(|_| to != focus) else {
            return Did::Nothing;
        };
        self.close_below(level);
        if let Some(l) = self.levels.get_mut(level) {
            l.focus = Some(to);
        }
        Did::Changed
    }

    /// Enter, or its letter, on a row: a command is picked, a submenu entered.
    fn choose(&mut self, level: usize, row: usize) -> Did {
        match self.click(level, row) {
            Did::Changed => self.enter(level, row),
            did => did,
        }
    }
}

fn natural_height(lines: &[Line]) -> f32 {
    lines.iter().map(Line::height).sum::<f32>() + 2. * (PAD + BORDER)
}

/// The panel's size: never narrower than the design's, never larger than the window's room.
fn fitted(content_w: f32, natural_h: f32, window: (f32, f32)) -> (f32, f32) {
    let room = |v: f32| (v - 2. * MARGIN).max(ROW_H + 2. * (PAD + BORDER));
    (
        content_w.max(MENU_W).min(room(window.0)),
        natural_h.min(room(window.1)),
    )
}

/// `at`, pushed back so that `len` from there stays inside `window` with the margin.
fn kept_in(at: f32, len: f32, window: f32) -> f32 {
    at.min(window - MARGIN - len).max(MARGIN)
}

/// Where the menu goes for a pointer at `at`: below and right of it, or on the other side of it where
/// the window ends.
fn place_root(at: (f32, f32), (w, h): (f32, f32), window: (f32, f32)) -> Frame {
    let along = |at: f32, len: f32, window: f32| {
        let from = if at + len > window - MARGIN && at - len >= MARGIN {
            at - len
        } else {
            at
        };
        kept_in(from, len, window)
    };
    Frame {
        x: along(at.0, w, window.0),
        y: along(at.1, h, window.1),
        w,
        h,
    }
}

/// Where a submenu goes: right of `parent`, its first row level with the row at `row_y` it opens
/// from; left of it where the window ends.
fn place_sub(parent: Frame, row_y: f32, (w, h): (f32, f32), window: (f32, f32)) -> Frame {
    let right = parent.x + parent.w - OVERLAP;
    let left = parent.x + OVERLAP - w;
    let x = if right + w > window.0 - MARGIN && left >= MARGIN {
        left
    } else {
        right
    };
    Frame {
        x: kept_in(x, w, window.0),
        y: kept_in(row_y - PAD - BORDER, h, window.1),
        w,
        h,
    }
}

/// The overlay's bounds: every panel, and the ring their shadows fall in.
fn around(panels: &[Frame]) -> Frame {
    let least = |of: fn(&Frame) -> f32| panels.iter().map(of).fold(f32::INFINITY, f32::min);
    let most = |of: fn(&Frame) -> f32| panels.iter().map(of).fold(f32::NEG_INFINITY, f32::max);
    let (x, y) = (least(|f| f.x), least(|f| f.y));
    Frame {
        x: x - RING,
        y: y - RING,
        w: most(|f| f.x + f.w) - x + 2. * RING,
        h: most(|f| f.y + f.h) - y + RING + RING_BOTTOM,
    }
}

fn bounds_of(f: Frame) -> Bounds<Pixels> {
    Bounds::new(point(px(f.x), px(f.y)), size(px(f.w), px(f.h)))
}

/// The menu on screen.
struct Open {
    overlay: Overlay<MenuView>,
    answer: MenuAnswer,
    main: WindowHandle<WindowView>,
    _watch: Option<OutsideWatch>,
    _tabs: Subscription,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

/// Draws `menu` above the page and gives it the keyboard. One that was open closes.
pub fn show(
    menu: PageMenu,
    host: &SharedHost,
    browser: &Entity<Browser>,
    main: WindowHandle<WindowView>,
    window: (f32, f32),
    cx: &mut App,
) {
    let PageMenu {
        surface,
        at,
        rows,
        answer,
    } = menu;
    finish(None, false, cx);
    let opened = {
        let Ok(host) = host.try_borrow() else {
            return;
        };
        let Some(host) = host.as_ref() else {
            return;
        };
        let at = host.from_screen(at);
        let at = (f32::from(at.x), f32::from(at.y));
        let lines = lines_of(&rows);
        Overlay::open(cx, host, move |overlay, cx| {
            limit_drawables(overlay);
            cx.new(|cx| MenuView::new(lines, at, window, overlay, cx))
        })
    };
    let overlay = match opened {
        Ok(overlay) => overlay,
        Err(e) => {
            // The answer drops here: WebView2 hears that nothing was picked.
            crate::wiring::log(&format!("no page menu: {e}"));
            return;
        }
    };
    overlay.draws_own_shadow();
    let shown = overlay.handle().update(cx, |view, _, _| view.bounds());
    if let Ok(bounds) = shown {
        overlay.show_at(bounds);
    }
    let _gone = overlay.handle().update(cx, |view, window, cx| {
        window.bounds_changed(cx);
        window.focus(&view.focus, cx);
        window.refresh();
    });
    overlay.make_key();
    let app = cx.to_async();
    let watch = overlay.watch_outside(move |what| {
        // Deferred: this is a hook, and may run inside a GPUI update.
        app.spawn(async move |cx| {
            if what != Outside::PressInOwner {
                trampoline::guard(|| cx.update(|cx| finish(None, true, cx)));
                return;
            }
            // The press is still on its way, to the address field maybe. WebView2 takes the keyboard
            // in its own time: given to the page now, it would come back out of that field.
            trampoline::guard(|| cx.update(|cx| finish(None, false, cx)));
            cx.background_executor().timer(PRESSED).await;
            trampoline::guard(|| {
                let _gone = main.update(cx, |root, window, cx| root.page_menu_pressed(window, cx));
            });
        })
        .detach();
    });
    let was = selected_surface(browser, cx);
    let tabs = cx.observe(browser, move |browser, cx| {
        trampoline::guard(|| {
            if left(surface, was, selected_surface(&browser, cx)) {
                cx.defer(|cx| finish(None, false, cx));
            }
        });
    });
    OPEN.with(|o| {
        if let Ok(mut o) = o.try_borrow_mut() {
            *o = Some(Open {
                overlay,
                answer,
                main,
                _watch: watch,
                _tabs: tabs,
            });
        }
    });
}

fn selected_surface(browser: &Entity<Browser>, cx: &App) -> Option<SurfaceId> {
    let tab = browser.read(cx).state().strip.selected_tab();
    tab.and_then(|t| t.surface)
}

/// Has another tab come up since the menu of page `menu` opened, with `was` selected? (A right click
/// in the other half of a split selects that half: its menu stays.)
fn left(menu: SurfaceId, was: Option<SurfaceId>, now: Option<SurfaceId>) -> bool {
    now != was && now != Some(menu)
}

/// Closes the menu, if one is open, and answers it: `picked`, or nothing. `to_page` gives the page
/// the keyboard back, unless something else has taken it.
fn finish(picked: Option<i32>, to_page: bool, cx: &mut App) {
    let Some(open) = OPEN.with(|o| o.try_borrow_mut().ok().and_then(|mut o| o.take())) else {
        return;
    };
    let Open {
        overlay,
        answer,
        main,
        _watch,
        _tabs,
    } = open;
    let had_keyboard = overlay.is_key();
    overlay.give_key_back();
    overlay.close(cx);
    if to_page && had_keyboard {
        let _gone = main.update(cx, |root, window, cx| root.page_menu_left(window, cx));
    }
    match picked {
        Some(id) => answer.pick(id),
        None => drop(answer),
    }
}

/// The overlay's root view.
struct MenuView {
    menu: Menu,
    /// Where each level's panel is, in points of the main window.
    panels: Vec<Frame>,
    scrolls: Vec<ScrollHandle>,
    /// The rows the panels in `panels` opened from (`Menu::opened`, when they were placed).
    placed: Vec<usize>,
    /// Where the overlay is, in points of the main window.
    origin: (f32, f32),
    window: (f32, f32),
    /// Esc is down: nothing is drawn any more, and the menu closes when it is let go. A page in full
    /// screen that got the release would leave it.
    closing: bool,
    focus: FocusHandle,
    _activation: Subscription,
    _focus_out: Subscription,
}

impl MenuView {
    fn new(
        lines: Vec<Line>,
        at: (f32, f32),
        main: (f32, f32),
        window: &mut Window,
        cx: &mut Context<MenuView>,
    ) -> MenuView {
        let focus = cx.focus_handle();
        let activation = cx.observe_window_activation(window, |_, window, cx| {
            trampoline::guard(|| {
                if !window.is_window_active() {
                    cx.defer(|cx| finish(None, false, cx));
                }
            });
        });
        let focus_out = cx.on_focus_out(&focus, window, |_, _, _, cx| {
            trampoline::guard(|| cx.defer(|cx| finish(None, false, cx)));
        });
        let size = fitted(content_width(&lines, window), natural_height(&lines), main);
        let panels = vec![place_root(at, size, main)];
        let all = around(&panels);
        MenuView {
            menu: Menu::new(lines),
            panels,
            scrolls: vec![ScrollHandle::new()],
            placed: Vec::new(),
            origin: (all.x, all.y),
            window: main,
            closing: false,
            focus,
            _activation: activation,
            _focus_out: focus_out,
        }
    }

    fn bounds(&self) -> Bounds<Pixels> {
        bounds_of(around(&self.panels))
    }

    /// Places the panels of the levels that opened, drops those of the ones that closed, and sizes
    /// the overlay to them.
    fn arrange(&mut self, window: &mut Window, cx: &mut Context<MenuView>) {
        let before = around(&self.panels);
        // The first level never closes; a submenu may have been swapped for another.
        self.panels.truncate(1);
        let kept = self
            .placed
            .iter()
            .zip(&self.menu.opened)
            .take_while(|(was, is)| was == is)
            .count();
        self.scrolls.truncate(kept + 1);
        self.placed.clone_from(&self.menu.opened);
        for (level, from) in self.menu.opened.iter().enumerate() {
            let (Some(&parent), Some(above), Some(this)) = (
                self.panels.get(level),
                self.menu.levels.get(level),
                self.menu.levels.get(level + 1),
            ) else {
                break;
            };
            let over: f32 = above.lines.iter().take(*from).map(Line::height).sum();
            let scrolled = self
                .scrolls
                .get(level)
                .map_or(0., |s| f32::from(s.offset().y));
            let size = fitted(
                content_width(&this.lines, window),
                natural_height(&this.lines),
                self.window,
            );
            let row_y = parent.y + BORDER + PAD + over + scrolled;
            self.panels
                .push(place_sub(parent, row_y, size, self.window));
        }
        self.scrolls
            .resize_with(self.menu.levels.len(), ScrollHandle::new);
        let now = around(&self.panels);
        if now != before {
            let this = cx.entity().downgrade();
            let handle = window.window_handle();
            cx.defer(move |cx| {
                OPEN.with(|o| {
                    if let Ok(o) = o.try_borrow()
                        && let Some(open) = o.as_ref()
                    {
                        open.overlay.show_at(bounds_of(now));
                    }
                });
                let _closed = this.update(cx, |view, _| view.origin = (now.x, now.y));
                let _gone = handle.update(cx, |_, window, cx| {
                    window.bounds_changed(cx);
                    window.refresh();
                });
            });
        }
        cx.notify();
    }

    fn did(&mut self, did: Did, window: &mut Window, cx: &mut Context<MenuView>) {
        match did {
            Did::Nothing => {}
            Did::Changed => {
                self.arrange(window, cx);
                let at = self.menu.at;
                if let (Some(row), Some(scroll)) = (
                    self.menu.levels.get(at).and_then(|l| l.focus),
                    self.scrolls.get(at),
                ) {
                    scroll.scroll_to_item(row);
                }
            }
            Did::Close => {
                self.closing = true;
                cx.notify();
            }
            Did::Pick(id) => cx.defer(move |cx| finish(Some(id), true, cx)),
        }
    }

    fn hovered(
        &mut self,
        level: usize,
        row: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<MenuView>,
    ) {
        let at = (
            self.origin.0 + f32::from(at.x),
            self.origin.1 + f32::from(at.y),
        );
        let Some(due) = self.menu.hover(level, row, at) else {
            return;
        };
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(SETTLE).await;
            trampoline::guard(|| {
                let _gone = view.update_in(cx, |view, window, cx| {
                    if view.menu.settle(due) {
                        view.arrange(window, cx);
                    }
                });
            });
        })
        .detach();
    }

    fn row(
        &self,
        level: usize,
        row: usize,
        line: &Line,
        checks: bool,
        theme: Theme,
        cx: &mut Context<MenuView>,
    ) -> Stateful<Div> {
        let base = div().id(("page-menu-row", row)).flex_none();
        let (label, hint, checked) = match line {
            Line::Rule => {
                return base
                    .h(px(1.))
                    .mx(px(ROW_PAD - PAD))
                    .my(px((RULE_H - 1.) / 2.))
                    .bg(theme.rule);
            }
            Line::Command {
                label,
                hint,
                checked,
                ..
            } => (label.clone(), hint.clone(), *checked),
            Line::Sub { label, .. } => (label.clone(), CHEVRON.to_owned(), false),
        };
        let focused = self.menu.levels.get(level).and_then(|l| l.focus) == Some(row);
        base.flex()
            .items_center()
            .h(px(ROW_H))
            .px(px(ROW_PAD))
            .rounded(px(popover::ROW_R))
            .when(!line.selectable(), |d| d.opacity(DISABLED))
            .when(focused, |d| d.bg(theme.panel_chosen))
            .when(checks, |d| {
                d.child(div().flex_none().w(px(CHECK_W)).child(if checked {
                    "\u{2713}"
                } else {
                    ""
                }))
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(label),
            )
            .when(!hint.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .pl(px(HINT_GAP))
                        .text_size(px(HINT_SIZE))
                        .text_color(theme.ink_dim)
                        .child(hint),
                )
            })
            .on_mouse_move(cx.listener(guarded(
                move |view: &mut MenuView,
                      e: &MouseMoveEvent,
                      window: &mut Window,
                      cx: &mut Context<MenuView>| {
                    view.hovered(level, row, e.position, window, cx);
                },
            )))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(guarded(
                    move |view: &mut MenuView,
                          _: &MouseUpEvent,
                          window: &mut Window,
                          cx: &mut Context<MenuView>| {
                        let did = view.menu.click(level, row);
                        view.did(did, window, cx);
                    },
                )),
            )
    }
}

/// The width the rows ask for: the longest one, with its shortcut and the room around it.
fn content_width(lines: &[Line], window: &Window) -> f32 {
    let checks = lines
        .iter()
        .any(|l| matches!(l, Line::Command { checked: true, .. }));
    let font = window.text_style().font();
    let wide = |text: &str, at: f32| {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            SharedString::from(text.replace('\n', " ")),
            px(at),
            &[run],
            None,
        );
        f32::from(line.width).ceil()
    };
    let longest = lines
        .iter()
        .map(|line| match line {
            Line::Rule => 0.,
            Line::Command { label, hint, .. } if hint.is_empty() => wide(label, LABEL_SIZE),
            Line::Command { label, hint, .. } => {
                wide(label, LABEL_SIZE) + HINT_GAP + wide(hint, HINT_SIZE)
            }
            Line::Sub { label, .. } => {
                wide(label, LABEL_SIZE) + HINT_GAP + wide(CHEVRON, HINT_SIZE)
            }
        })
        .fold(0., f32::max);
    longest + if checks { CHECK_W } else { 0. } + 2. * (ROW_PAD + PAD + BORDER)
}

impl Render for MenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let all = around(&self.panels);
        let mut panels = Vec::with_capacity(self.panels.len());
        for (level, ((frame, this), scroll)) in self
            .panels
            .iter()
            .zip(&self.menu.levels)
            .zip(&self.scrolls)
            .enumerate()
        {
            let checks = this
                .lines
                .iter()
                .any(|l| matches!(l, Line::Command { checked: true, .. }));
            let rows: Vec<Stateful<Div>> = this
                .lines
                .iter()
                .enumerate()
                .map(|(row, line)| self.row(level, row, line, checks, theme, cx))
                .collect();
            panels.push(
                popover::surface(frame.w, frame.h, theme)
                    .absolute()
                    .left(px(frame.x - all.x))
                    .top(px(frame.y - all.y))
                    .h(px(frame.h))
                    .text_size(px(LABEL_SIZE))
                    .shadow(vec![BoxShadow {
                        color: gpui::black().opacity(0.35),
                        offset: point(px(0.), px(8.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(
                        div()
                            .id(("page-menu", level))
                            .flex()
                            .flex_col()
                            .size_full()
                            .p(px(PAD))
                            .overflow_y_scroll()
                            .track_scroll(scroll)
                            .children(rows),
                    ),
            );
        }
        let outside = |_: &mut MenuView, cx: &mut Context<MenuView>| {
            cx.defer(|cx| finish(None, true, cx));
        };
        // The ring around the panels is the overlay's too, but not the menu's.
        let mut root = div()
            .id("page-menu-root")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(guarded(
                |view: &mut MenuView,
                 e: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<MenuView>| {
                    let held = e.keystroke.modifiers;
                    if held.control || held.alt || held.platform || view.closing {
                        return;
                    }
                    if let Some(key) = Key::named(&e.keystroke.key) {
                        let did = view.menu.key(key);
                        view.did(did, window, cx);
                    }
                    cx.stop_propagation();
                },
            )))
            // Alt ends a menu, as it ends Windows' own: Alt+F4 is for the window below.
            .on_modifiers_changed(cx.listener(guarded(
                move |view: &mut MenuView,
                      e: &ModifiersChangedEvent,
                      _: &mut Window,
                      cx: &mut Context<MenuView>| {
                    if e.modifiers.alt && !e.modifiers.control {
                        outside(view, cx);
                    }
                },
            )))
            .on_key_up(cx.listener(guarded(
                move |view: &mut MenuView,
                      e: &KeyUpEvent,
                      _: &mut Window,
                      cx: &mut Context<MenuView>| {
                    if view.closing && e.keystroke.key == "escape" {
                        outside(view, cx);
                    }
                },
            )))
            .on_scroll(cx.listener(guarded(
                move |view: &mut MenuView,
                      _: &ScrollEvent,
                      _: &mut Window,
                      cx: &mut Context<MenuView>| {
                    outside(view, cx);
                },
            )));
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            root = root.on_mouse_down(
                button,
                cx.listener(guarded(
                    move |view: &mut MenuView,
                          _: &MouseDownEvent,
                          _: &mut Window,
                          cx: &mut Context<MenuView>| {
                        outside(view, cx);
                    },
                )),
            );
        }
        root.when(!self.closing, |d| d.children(panels))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(label: &str, id: i32, enabled: bool) -> Row {
        Row::Item {
            label: label.to_owned(),
            shortcut: String::new(),
            command_id: id,
            name: String::new(),
            enabled,
            checked: false,
        }
    }

    /// Back (disabled), Forward, a rule, More tools > (Save page, Select all), Print.
    fn menu() -> Menu {
        Menu::new(lines_of(&[
            command("&Back", 1, false),
            command("&Forward", 2, true),
            Row::Separator,
            Row::Submenu {
                label: "More too&ls".to_owned(),
                enabled: true,
                rows: vec![
                    command("&Save page as", 10, true),
                    command("Select &all", 11, true),
                ],
            },
            command("&Print", 3, true),
        ]))
    }

    fn focus(m: &Menu) -> Vec<Option<usize>> {
        m.levels.iter().map(|l| l.focus).collect()
    }

    #[test]
    fn an_access_key_is_taken_out_of_its_label() {
        assert_eq!(label_of("&Copy"), ("Copy".to_owned(), Some('c')));
        assert_eq!(
            label_of("Save &link as"),
            ("Save link as".to_owned(), Some('l'))
        );
        assert_eq!(label_of("A && B"), ("A & B".to_owned(), None));
        assert_eq!(label_of("Copy"), ("Copy".to_owned(), None));
        assert_eq!(label_of("Tail&"), ("Tail".to_owned(), None));
    }

    #[test]
    fn the_arrows_go_round_the_rows_that_can_be_chosen() {
        let mut m = menu();
        assert_eq!(m.key(Key::Enter), Did::Nothing);
        assert_eq!(m.key(Key::Down), Did::Changed);
        assert_eq!(focus(&m), [Some(1)]);
        m.key(Key::Down);
        assert_eq!(focus(&m), [Some(3)]);
        m.key(Key::Down);
        m.key(Key::Down);
        assert_eq!(focus(&m), [Some(1)]);
        m.key(Key::Up);
        assert_eq!(focus(&m), [Some(4)]);
        assert_eq!(m.key(Key::Enter), Did::Pick(3));
        assert_eq!(m.key(Key::Escape), Did::Close);
    }

    #[test]
    fn the_keyboard_enters_and_leaves_a_submenu() {
        let mut m = menu();
        m.key(Key::Down);
        assert_eq!(m.key(Key::Right), Did::Nothing);
        m.key(Key::Down);
        assert_eq!(m.key(Key::Right), Did::Changed);
        assert_eq!(focus(&m), [Some(3), Some(0)]);
        m.key(Key::Down);
        assert_eq!(m.key(Key::Enter), Did::Pick(11));
        assert_eq!(m.key(Key::Left), Did::Changed);
        assert_eq!(focus(&m), [Some(3)]);
        assert_eq!(m.key(Key::Left), Did::Nothing);
        // Enter opens it as Right does.
        assert_eq!(m.key(Key::Enter), Did::Changed);
        assert_eq!(focus(&m), [Some(3), Some(0)]);
    }

    #[test]
    fn a_letter_picks_its_row_and_goes_round_when_two_share_it() {
        let mut m = menu();
        assert_eq!(m.key(Key::Letter('p')), Did::Pick(3));
        // Back cannot be chosen, and nothing has a z.
        assert_eq!(m.key(Key::Letter('b')), Did::Nothing);
        assert_eq!(m.key(Key::Letter('z')), Did::Nothing);
        assert_eq!(m.key(Key::Letter('l')), Did::Changed);
        assert_eq!(m.key(Key::Letter('a')), Did::Pick(11));

        let mut two = Menu::new(lines_of(&[
            command("&Copy", 1, true),
            command("&Cut", 2, true),
        ]));
        two.key(Key::Letter('c'));
        assert_eq!(focus(&two), [Some(0)]);
        two.key(Key::Letter('c'));
        assert_eq!(focus(&two), [Some(1)]);
        two.key(Key::Letter('c'));
        assert_eq!(focus(&two), [Some(0)]);
    }

    #[test]
    fn a_menu_goes_when_another_tab_comes_up() {
        let (a, b, c) = (SurfaceId(1), SurfaceId(2), SurfaceId(3));
        assert!(!left(a, Some(a), Some(a)));
        assert!(left(a, Some(a), Some(b)));
        assert!(left(a, Some(a), None), "a sleeping tab, or a page of ours");
        // The other half of a split: selected by the click that opened the menu.
        assert!(!left(b, Some(a), Some(b)));
        assert!(!left(b, Some(a), Some(a)));
        assert!(left(b, Some(a), Some(c)));
    }

    #[test]
    fn a_submenu_waits_for_the_pointer_to_rest() {
        let mut m = menu();
        assert_eq!(m.hover(0, 0, (50., 10.)), None, "a disabled row");
        assert_eq!(m.hover(0, 2, (50., 60.)), None, "a rule");
        let due = m.hover(0, 3, (50., 70.)).unwrap();
        assert_eq!(m.hover(0, 3, (52., 72.)), None, "still there");
        assert_eq!(m.levels.len(), 1);
        assert!(m.settle(due));
        assert_eq!(m.levels.len(), 2);
        assert!(!m.settle(due));
        // On the way to the submenu the pointer crosses Print: only the last rest counts.
        let crossed = m.hover(0, 4, (150., 100.)).unwrap();
        let due = m.hover(1, 1, (250., 100.)).unwrap();
        assert!(!m.settle(crossed));
        assert_eq!(focus(&m), [Some(3), Some(1)]);
        assert!(!m.settle(due));
        assert_eq!(m.levels.len(), 2);
        let due = m.hover(0, 4, (50., 100.)).unwrap();
        assert!(m.settle(due));
        assert_eq!(m.levels.len(), 1);
    }

    /// A submenu that opens to the left moves the overlay under a pointer that rests: Windows tells
    /// of it as a move, at the same place in the main window.
    #[test]
    fn a_pointer_that_has_not_moved_leaves_the_keyboard_its_row() {
        let mut m = menu();
        let due = m.hover(0, 4, (50., 100.)).unwrap();
        m.settle(due);
        m.key(Key::Up);
        assert_eq!(m.key(Key::Right), Did::Changed);
        let open = m.clone();
        // Rounding to whole pixels may shift it by a part of a point.
        assert_eq!(m.hover(0, 4, (50.4, 99.7)), None);
        assert_eq!(m, open);
        assert!(m.hover(0, 4, (50., 98.)).is_some(), "a real move");
    }

    #[test]
    fn a_key_ends_the_wait_of_the_row_the_pointer_was_on() {
        let mut m = menu();
        let due = m.hover(0, 1, (50., 40.)).unwrap();
        // Down goes to "More tools" before the pointer's rest is over: its submenu stays shut.
        m.key(Key::Down);
        assert_eq!(focus(&m), [Some(3)]);
        assert!(!m.settle(due));
        assert_eq!(m.levels.len(), 1);
    }

    #[test]
    fn a_click_picks_a_command_and_opens_a_submenu() {
        let mut m = menu();
        assert_eq!(m.click(0, 0), Did::Nothing);
        assert_eq!(m.click(0, 2), Did::Nothing);
        assert_eq!(m.click(0, 9), Did::Nothing);
        assert_eq!(m.click(0, 1), Did::Pick(2));
        assert_eq!(m.click(0, 3), Did::Changed);
        assert_eq!(m.click(1, 0), Did::Pick(10));
        // A second click on it does not close it.
        assert_eq!(m.click(0, 3), Did::Changed);
        assert_eq!(m.levels.len(), 2);
    }

    const WINDOW: (f32, f32) = (800., 600.);

    #[test]
    fn the_menu_opens_at_the_pointer_and_flips_at_the_edges() {
        let at = |x, y| {
            let f = place_root((x, y), (212., 150.), WINDOW);
            (f.x, f.y)
        };
        assert_eq!(at(100., 100.), (100., 100.));
        assert_eq!(at(700., 100.), (488., 100.));
        assert_eq!(at(100., 550.), (100., 400.));
        assert_eq!(at(790., 590.), (578., 440.));
        // No room on either side: inside the window all the same.
        let f = place_root((120., 90.), (212., 150.), (240., 170.));
        assert_eq!((f.x, f.y), (24., 16.));
    }

    #[test]
    fn a_submenu_opens_right_and_flips_left() {
        let parent = Frame {
            x: 100.,
            y: 100.,
            w: 212.,
            h: 150.,
        };
        let f = place_sub(parent, 181., (212., 62.), WINDOW);
        assert_eq!((f.x, f.y), (306., 176.));
        let parent = Frame { x: 488., ..parent };
        let f = place_sub(parent, 181., (212., 62.), WINDOW);
        assert_eq!((f.x, f.y), (282., 176.));
        // Near the bottom it moves up.
        let f = place_sub(parent, 580., (212., 62.), WINDOW);
        assert_eq!(f.y, 534.);
    }

    #[test]
    fn a_panel_is_as_wide_as_the_design_or_its_longest_row_and_never_leaves_the_window() {
        assert_eq!(fitted(90., 150., WINDOW), (212., 150.));
        assert_eq!(fitted(330., 150., WINDOW), (330., 150.));
        assert_eq!(fitted(2000., 2000., WINDOW), (792., 592.));
        assert_eq!(natural_height(&menu().levels[0].lines), 4. * 26. + 7. + 10.);
    }

    #[test]
    fn the_overlay_holds_every_panel_and_their_shadows() {
        let a = Frame {
            x: 100.,
            y: 100.,
            w: 212.,
            h: 150.,
        };
        let b = Frame {
            x: 306.,
            y: 176.,
            w: 212.,
            h: 100.,
        };
        assert_eq!(
            around(&[a, b]),
            Frame {
                x: 80.,
                y: 80.,
                w: 458.,
                h: 228.
            }
        );
    }
}
