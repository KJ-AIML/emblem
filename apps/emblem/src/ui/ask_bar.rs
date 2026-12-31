//! The asking pill: the address bar grows into the question when a site or an agent asks something.
//!
//! It holds one ask at a time (`current`): the oldest waiting agent ask (`agent_sheet`), else the
//! selected tab's first dialog (`dialog_banner`), else the bookmark the person edits
//! (`bookmark_card`). Those views say what is asked and answer it; this module says where they are
//! and draws the pill around them.
//!
//! - **An overlay over the toolbar and the page's top edge** (as `save_prompt`): the page keeps its
//!   frame, so nothing jumps when a site asks. `anchor`'s canvas asks for it on every frame, and it
//!   is placed after the frame. No ask, no window (idle cost 0).
//! - **Where** (`place`): in the address field's place, between the buttons and whatever is at the
//!   toolbar's right end (the caption buttons, the agent indicator with its **Stop**, the split
//!   buttons), which it never covers. Where that leaves less than `INLINE_MIN_W` it hangs under the
//!   toolbar. Its top edge is on the toolbar in the first case, where no page can draw.
//! - **How tall**: as its content is (`CONTENT_H`, measured in the overlay), at most
//!   `MAX_H_SHARE` of the window.
//! - **Every button is always in view** (`layout`): buttons that do not fit in one row go on to the
//!   next, and where the pill can't be as tall as its content the words scroll above them.
//! - **The address field wins.** While the person edits it the pill waits, and comes back when the
//!   edit ends. A new agent ask, which runs out by itself, ends the edit once they have stopped typing.
//! - **No clickjacking.** The half second in which clicks do not count (`dialog_banner::CLICK_GUARD`)
//!   starts when an ask comes on screen, again when it comes back from behind another
//!   (`DialogBanner::appeared`, `AgentSheet::appeared`), never when it began to wait.
//! - **The keyboard** goes to the pill for an agent's ask (Esc denies), for a dialog with a field
//!   and for the bookmark card; it goes back to the page when the pill leaves. An agent's ask comes up
//!   without it while the person types, or when it is about a tab they are not at
//!   (`Browser::ask_takes_keyboard`): the letter they were typing must not answer it.
//!
//! Shared code: both systems have `Overlay` and draw the same pill.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, AsyncApp, Bounds, Context, Div, Entity, FontWeight,
    Hsla, IntoElement, Render, SharedString, Stateful, WeakEntity, Window, WindowHandle, canvas,
    div, point, prelude::*, px, size,
};

use crate::app::Browser;
use crate::platform::sys::{Overlay, trampoline};
use crate::ui::agent_sheet::AgentSheet;
use crate::ui::bookmark_card::BookmarkCard;
use crate::ui::bookmark_edit::BookmarkEdit;
use crate::ui::dialog_banner::DialogBanner;
use crate::ui::icons::{Icon, icon};
use crate::ui::offer_list::Frame;
use crate::ui::page_slot::SharedHost;
use crate::ui::theme::Theme;
use crate::ui::window::{WindowView, limit_drawables};
use emblem_primitives::{DialogId, ReplyId, WindowId};

/// The pill's width where there is room, and the least that still goes in the address field's place.
pub const MAX_W: f32 = 600.;
pub const INLINE_MIN_W: f32 = 440.;
/// The pill's least height: one round icon and its padding.
pub const MIN_H: f32 = 48.;
/// Half of `MIN_H`: a pill at its least height, a card with the same corners when it is taller.
pub const RADIUS: f32 = 24.;
/// Under this width the buttons go under the words.
pub const STACK_W: f32 = 440.;
/// Room around the pill for its shadow, inside the overlay.
const RING_X: f32 = 10.;
const RING_TOP: f32 = 2.;
const RING_BOTTOM: f32 = 14.;
/// The gap kept from the toolbar's buttons, and from the card's edges.
const GAP: f32 = 8.;
/// The address field's height, which the pill grows from.
const FIELD_H: f32 = 26.;
/// The pill is never taller than this share of the window.
const MAX_H_SHARE: f32 = 0.7;
/// The words of one ask are never taller than this, however tall the window is: they scroll.
pub const WORDS_MAX_H: f32 = 320.;
/// How long the pill takes to grow. Shorter than the click guard, so it is still when clicks count.
const GROW: Duration = Duration::from_millis(160);

/// Which ask the pill shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Agent(ReplyId),
    Dialog(DialogId),
    /// The bookmark being edited, by the serial of its card (`BookmarkEdit::serial`).
    Bookmark(u64),
}

/// The ask to show now: an agent's first (it runs out), else the selected tab's dialog (its page
/// waits), else the bookmark being edited, which keeps what was typed until its turn comes back.
pub fn current(browser: &Browser) -> Option<Ask> {
    first(
        browser
            .agents()
            .front()
            .map(crate::agent_session::Waiting::reply),
        browser.state().shown_dialog().map(|d| d.id),
        browser.bookmark_edit().map(BookmarkEdit::serial),
    )
}

fn first(agent: Option<ReplyId>, dialog: Option<DialogId>, bookmark: Option<u64>) -> Option<Ask> {
    agent
        .map(Ask::Agent)
        .or(dialog.map(Ask::Dialog))
        .or(bookmark.map(Ask::Bookmark))
}

/// The toolbar the pill grows from, in points of the window: its box, how much of its left end the
/// buttons take, and of its right end whatever is there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub left: f32,
    pub right: f32,
}

/// The tallest the pill gets in a window `window_h` high.
fn tallest(window_h: f32) -> f32 {
    (window_h * MAX_H_SHARE).max(MIN_H)
}

/// The room a view has in the pill: how wide the pill is, and the tallest it gets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    pub w: f32,
    pub h: f32,
}

impl Room {
    /// A pill at its widest that nothing was placed for yet.
    pub const WIDEST: Room = Room {
        w: MAX_W,
        h: WORDS_MAX_H,
    };

    /// Too narrow for the buttons beside the words: they go under them.
    pub fn stacks(self) -> bool {
        self.w < STACK_W
    }
}

/// Where a pill `height` tall goes for `bar` in a window `window_h` high (the pill itself, without
/// the overlay's ring). `None` for a toolbar with no room at all.
pub fn place(bar: Bar, height: f32, window_h: f32) -> Option<Frame> {
    let all = bar.w - 2. * GAP;
    if !(all.is_finite() && window_h.is_finite()) || all <= 0. {
        return None;
    }
    let room = bar.w - bar.left - bar.right - 2. * GAP;
    let (x, y, w) = if room >= INLINE_MIN_W {
        let w = room.min(MAX_W);
        let from = bar.x + bar.left + GAP;
        let to = bar.x + bar.w - bar.right - GAP - w;
        let centred = bar.x + (bar.w - w) / 2.;
        let y = bar.y + ((bar.h - 1. - FIELD_H) / 2.).max(0.);
        (centred.max(from).min(to), y, w)
    } else {
        let w = all.min(MAX_W);
        (bar.x + (bar.w - w) / 2., bar.y + bar.h + 4., w)
    };
    Some(Frame {
        x,
        y,
        w,
        h: height.max(MIN_H).min(tallest(window_h)),
    })
}

/// The overlay's bounds for a pill at `pill`: the pill and the ring its shadow falls in.
fn with_ring(pill: Frame) -> Bounds<gpui::Pixels> {
    Bounds::new(
        point(px(pill.x - RING_X), px(pill.y - RING_TOP)),
        size(
            px(pill.w + 2. * RING_X),
            px(pill.h + RING_TOP + RING_BOTTOM),
        ),
    )
}

/// The pill's width and height `t` (0 to 1) of the way from the address field to `to`.
fn grown(to: (f32, f32), t: f32) -> (f32, f32) {
    let t = t.clamp(0., 1.);
    let from = (to.0 * 0.92, FIELD_H.min(to.1));
    (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
}

/// Slows down as it arrives.
fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Want {
    ask: Ask,
    pill: Frame,
    /// The tallest the pill gets in this window.
    tallest: f32,
    /// The pill is in the address field's place (not under the toolbar).
    inline: bool,
}

/// The overlay and what was asked of it (as `save_prompt`'s).
#[derive(Default)]
struct Placed {
    overlay: Option<Overlay<AskBar>>,
    wanted: Option<Want>,
    applied: Option<Want>,
    /// The browser window the overlay is a child of: another one in front needs its own.
    of: Option<WindowId>,
    scheduled: bool,
}

thread_local! {
    static PLACED: RefCell<Placed> = RefCell::new(Placed::default());
    /// The height of what is in the pill, as its last frame laid it out, and for which ask.
    static CONTENT_H: Cell<Option<(Ask, f32)>> = const { Cell::new(None) };
    /// The width of what is at the toolbar's right end besides the OS's own buttons.
    static TRAILING_W: Cell<f32> = const { Cell::new(0.) };
}

/// Measures the element it is laid over, and tells `TRAILING_W` (the toolbar's agent indicator).
pub fn measure_trailing() -> impl IntoElement {
    canvas(
        |bounds, _, _| TRAILING_W.with(|w| w.set(f32::from(bounds.size.width))),
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The room the agent indicator takes at the toolbar's right end, as last measured.
pub fn trailing_room() -> f32 {
    TRAILING_W.with(Cell::get) + GAP
}

/// Is the pill in the address field's place now? Then the field is not drawn: the pill may be
/// narrower or off centre, and the field's end would show beside it.
pub fn covers_field() -> bool {
    PLACED.with(|p| {
        p.try_borrow()
            .is_ok_and(|p| p.applied.is_some_and(|a| a.inline))
    })
}

/// What the pill needs from the window's frame.
pub struct Anchor {
    pub bar: Bar,
    /// The toolbar shows the agent indicator this frame (`measure_trailing` is in it).
    pub trailing: bool,
    /// The address field is being edited: the pill waits.
    pub editing: bool,
}

/// The canvas that asks for the pill. The last child of the window's root, so that the toolbar was
/// laid out (and its indicator measured) before it in the same frame.
pub fn anchor(browser: &Entity<Browser>, host: &SharedHost, at: Anchor) -> impl IntoElement {
    let (browser, host) = (browser.clone(), host.clone());
    canvas(
        move |_, window, cx| {
            trampoline::guard(|| {
                if browser.read(cx).behind() {
                    return;
                }
                let trailing = if at.trailing { trailing_room() } else { 0. };
                let bar = Bar {
                    right: at.bar.right + trailing,
                    ..at.bar
                };
                let window_h = f32::from(window.viewport_size().height);
                let ask = current(browser.read(cx)).filter(|_| !at.editing);
                let wanted = ask.and_then(|ask| {
                    let height = CONTENT_H
                        .with(Cell::get)
                        .filter(|(of, _)| *of == ask)
                        .map_or(MIN_H, |(_, h)| h);
                    place(bar, height, window_h).map(|pill| Want {
                        ask,
                        pill,
                        tallest: tallest(window_h),
                        inline: pill.y < bar.y + bar.h,
                    })
                });
                let main = window.window_handle().downcast::<WindowView>();
                want(&browser, &host, main, wanted, cx);
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Records what this frame wants; starts a task when that differs from what is applied.
fn want(
    browser: &Entity<Browser>,
    host: &SharedHost,
    main: Option<WindowHandle<WindowView>>,
    wanted: Option<Want>,
    cx: &mut App,
) {
    let of = browser.read(cx).state().windows.front();
    let go = PLACED.with(|p| {
        let Ok(mut p) = p.try_borrow_mut() else {
            return false;
        };
        let moved = p.overlay.is_some() && p.of != Some(of);
        p.wanted = wanted;
        if (p.applied == wanted && !moved) || p.scheduled {
            return false;
        }
        p.scheduled = true;
        true
    });
    if go {
        let (browser, host) = (browser.clone(), host.clone());
        cx.spawn(async move |cx: &mut AsyncApp| {
            trampoline::guard(|| apply(&browser, &host, (of, main), cx));
        })
        .detach();
    }
}

/// Shows, moves or closes the overlay as the latest frame wanted, outside any GPUI update.
fn apply(
    browser: &Entity<Browser>,
    host: &SharedHost,
    (of, main): (WindowId, Option<WindowHandle<WindowView>>),
    cx: &mut AsyncApp,
) {
    let (wanted, before, overlay) = PLACED.with(|p| match p.try_borrow_mut() {
        Ok(mut p) => {
            p.scheduled = false;
            let before = p.applied;
            p.applied = p.wanted;
            let left = p.of.replace(of) != Some(of);
            (p.wanted, before, p.overlay.take().map(|o| (o, left)))
        }
        Err(_) => (None, None, None),
    });
    let (before, overlay) = match overlay {
        // It hangs from the window that was in front: the ask comes up again in this one, with its
        // click guard and its keyboard.
        Some((overlay, true)) => {
            cx.update(|cx| overlay.close(cx));
            (None, None)
        }
        Some((overlay, false)) => (before, Some(overlay)),
        None => (before, None),
    };
    if before.is_some_and(|b| b.inline) != wanted.is_some_and(|w| w.inline) {
        // The address field leaves, or comes back (`covers_field`).
        browser.update(cx, |_, cx| cx.notify());
    }
    let page_takes_keyboard = |overlay: &Overlay<AskBar>, cx: &mut AsyncApp| {
        // Only if the pill has it: a person who went to the address field keeps it there.
        if overlay.is_key() {
            overlay.give_key_back();
            if let Some(main) = main {
                let _gone = main.update(cx, |root, window, cx| root.ask_left(window, cx));
            }
        }
    };
    let Some(want) = wanted else {
        CONTENT_H.with(|h| h.set(None));
        if let Some(overlay) = overlay {
            page_takes_keyboard(&overlay, cx);
            cx.update(|cx| overlay.close(cx));
        }
        return;
    };
    let overlay = match overlay {
        Some(overlay) => Some(overlay),
        None => {
            let browser = browser.clone();
            cx.update(|cx| {
                let host = host.try_borrow().ok()?;
                let view = host.as_ref()?;
                Overlay::open(cx, view, move |window, cx| {
                    limit_drawables(window);
                    cx.new(|cx| AskBar::new(browser, cx))
                })
                .inspect(Overlay::draws_own_shadow)
                .map_err(|e| crate::wiring::log(&format!("no asking pill: {e}")))
                .ok()
            })
        }
    };
    let Some(overlay) = overlay else {
        return;
    };
    overlay.show_at(with_ring(want.pill));
    let is_new = before.map(|b| b.ask) != Some(want.ask);
    let keyboard = overlay
        .handle()
        .update(cx, |bar, window, cx| {
            window.bounds_changed(cx);
            window.refresh();
            let keyboard = is_new && bar.ask_appeared(want.ask, window, cx);
            bar.width = want.pill.w;
            bar.height = want.pill.h;
            bar.tallest = want.tallest;
            cx.notify();
            keyboard
        })
        .unwrap_or(false);
    if keyboard {
        overlay.make_key();
    } else if is_new {
        page_takes_keyboard(&overlay, cx);
    }
    PLACED.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.overlay = Some(overlay);
        }
    });
}

/// A click in one of the pill's fields: the pill takes the keyboard (back from the page, when the
/// person clicked there meanwhile).
pub fn take_keyboard() {
    PLACED.with(|p| {
        if let Ok(p) = p.try_borrow()
            && let Some(overlay) = p.overlay.as_ref()
            && !overlay.is_key()
        {
            overlay.make_key();
        }
    });
}

/// The address field or the find bar takes the keyboard (⌘L, ⌘F in one of the pill's fields): the
/// main window has it again before the pill leaves, or the pill would hand it to the page.
pub fn give_keyboard_back() {
    PLACED.with(|p| {
        if let Ok(p) = p.try_borrow()
            && let Some(overlay) = p.overlay.as_ref()
            && overlay.is_key()
        {
            overlay.give_key_back();
        }
    });
}

/// The overlay's root view: the pill, with the view of the ask in it.
pub struct AskBar {
    browser: Entity<Browser>,
    dialog: Entity<DialogBanner>,
    agent: Entity<AgentSheet>,
    bookmark: Entity<BookmarkCard>,
    ask: Option<Ask>,
    /// How many asks this pill has shown: each grows in once.
    asks: usize,
    width: f32,
    height: f32,
    /// The tallest it gets in this window: past it the words scroll.
    tallest: f32,
    still: bool,
}

impl AskBar {
    fn new(browser: Entity<Browser>, cx: &mut Context<AskBar>) -> AskBar {
        AskBar {
            dialog: cx.new(|cx| DialogBanner::new(browser.clone(), cx)),
            agent: cx.new(|cx| AgentSheet::new(browser.clone(), cx)),
            bookmark: cx.new(|cx| BookmarkCard::new(browser.clone(), cx)),
            browser,
            ask: None,
            asks: 0,
            width: MAX_W,
            height: MIN_H,
            tallest: MIN_H,
            still: crate::platform::sys::os::reduce_motion(),
        }
    }

    /// `ask` comes on screen: its click guard starts, and it says whether it wants the keyboard.
    fn ask_appeared(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.ask = Some(ask);
        self.asks = self.asks.wrapping_add(1);
        let focus = match ask {
            Ask::Agent(reply) => {
                let focus = self.agent.update(cx, |a, cx| a.appeared(cx));
                self.browser
                    .read(cx)
                    .ask_takes_keyboard(reply)
                    .then_some(focus)
            }
            Ask::Dialog(_) => self.dialog.update(cx, |d, cx| d.appeared(window, cx)),
            Ask::Bookmark(_) => self.bookmark.update(cx, |b, cx| b.appeared(window, cx)),
        };
        if let Some(focus) = &focus {
            window.focus(focus, cx);
        }
        focus.is_some()
    }
}

impl Render for AskBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let Some(ask) = self.ask else {
            return div().into_any_element();
        };
        let (width, height) = (self.width, self.height);
        let room = Room {
            w: width,
            h: self.tallest,
        };
        let child: AnyElement = match ask {
            Ask::Agent(_) => {
                self.agent.update(cx, |a, _| a.set_room(room));
                self.agent.clone().into_any_element()
            }
            Ask::Dialog(_) => {
                self.dialog.update(cx, |d, _| d.set_room(room));
                self.dialog.clone().into_any_element()
            }
            Ask::Bookmark(_) => {
                self.bookmark.update(cx, |b, _| b.set_room(room));
                self.bookmark.clone().into_any_element()
            }
        };
        let browser: WeakEntity<Browser> = self.browser.downgrade();
        // The content at its own height, whatever the pill's is this frame: its measure is the
        // pill's next height.
        let content = div()
            .absolute()
            .top_0()
            .left_0()
            .w(px(width - 2.))
            .child(child)
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let now = (ask, (f32::from(bounds.size.height) + 2.).ceil());
                        if CONTENT_H.with(|h| h.replace(Some(now))) != Some(now) {
                            // The window's next frame places the pill anew.
                            cx.defer(move |cx| {
                                let _gone = browser.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        let pill = move |t: f32| {
            let (w, h) = grown((width, height), t);
            (px(RING_X + (width - w) / 2.), px(w), px(h))
        };
        let (left, w, h) = pill(1.);
        let shell = div()
            .absolute()
            .top(px(RING_TOP))
            .left(left)
            .w(w)
            .h(h)
            .rounded(px(RADIUS))
            .bg(theme.panel)
            .border_1()
            .border_color(theme.rule)
            .shadow_md()
            .overflow_hidden()
            .text_size(px(12.))
            .text_color(theme.ink)
            .occlude()
            .child(content);
        let root = div().relative().size_full();
        if self.still {
            return root.child(shell).into_any_element();
        }
        root.child(shell.with_animation(
            ("ask-pill", self.asks),
            Animation::new(GROW).with_easing(ease_out),
            move |shell, t| {
                let (left, w, h) = pill(t);
                shell.left(left).w(w).h(h).opacity(0.4 + 0.6 * t)
            },
        ))
        .into_any_element()
    }
}

// ---- what the two views draw with -----------------------------------------------------------

/// Whose ask it is, for the colour of its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A site asks: the accent.
    Site,
    /// Something is wrong: red.
    Alert,
}

impl Tone {
    fn colour(self, theme: Theme) -> Hsla {
        match self {
            Tone::Site => theme.accent.into(),
            Tone::Alert => theme.warn.into(),
        }
    }
}

/// The round icon at the pill's left end.
pub fn badge(glyph: Icon, tone: Tone, theme: Theme) -> Div {
    let colour = tone.colour(theme);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded_full()
        .bg(colour.opacity(0.18))
        .child(icon(glyph, px(17.), colour))
}

/// What stands there when an agent asks: the agent's mark, the same as on its tab and in the toolbar.
pub fn agent_badge(theme: Theme) -> Div {
    div()
        .flex_none()
        .size(px(32.))
        .child(crate::ui::mark::agent_mark(px(32.), theme.dark))
}

/// The question, in the pill's strong line. It wraps: a long site name is never cut.
pub fn title(words: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(words.into())
}

/// A button of the pill; the caller adds what a click does. `main` is the filled one.
pub fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    main: bool,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(14.))
        .rounded_full()
        .border_1()
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .map(|d| {
            if main {
                d.bg(theme.accent_fill)
                    .border_color(theme.accent_fill)
                    .text_color(theme.on_accent_fill)
                    .hover(|s| s.opacity(0.88))
            } else {
                d.border_color(theme.rule)
                    .text_color(theme.ink)
                    .hover(|s| s.bg(theme.tab_hover))
            }
        })
        .child(label.into())
}

/// The pill's inside: the icon and the words, then `buttons` after them, or under them when
/// `stacked`. No button is ever cut: under the words they wrap, and it is the words that give way
/// (they scroll) when all of it is taller than `room`.
pub fn layout(badge: Div, words: AnyElement, buttons: Div, stacked: bool, room: Room) -> Div {
    let head = div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        // Under each other, the words are as tall as this row, or they would not scroll in it.
        .map(|d| {
            if stacked {
                d.items_stretch()
            } else {
                d.items_center()
            }
        })
        .gap(px(10.))
        .child(if stacked { badge.self_start() } else { badge })
        .child(
            div()
                .id("ask-words")
                .flex_1()
                .min_w(px(0.))
                .max_h(px(WORDS_MAX_H))
                .overflow_y_scroll()
                .child(words),
        );
    let buttons = buttons.flex().flex_none().items_center().gap(px(8.));
    // The pill's border is outside this.
    let most = px((room.h - 2.).max(MIN_H - 2.));
    let all = div().flex().w_full().max_h(most).p(px(7.)).gap(px(10.));
    if stacked {
        all.flex_col()
            .child(head.flex_initial().min_h(px(0.)).w_full().pr(px(10.)))
            .child(buttons.w_full().flex_wrap().justify_end())
    } else {
        all.items_center().child(head).child(buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Bar = Bar {
        x: 200.,
        y: 3.,
        w: 994.,
        h: 33.,
        left: 121.,
        right: 108.,
    };

    #[test]
    fn an_agent_asks_before_a_site_and_a_site_before_the_bookmark_card() {
        let (agent, dialog) = (ReplyId(4), DialogId(9));
        let card = Some(2);
        assert_eq!(
            first(Some(agent), Some(dialog), card),
            Some(Ask::Agent(agent))
        );
        assert_eq!(first(None, Some(dialog), card), Some(Ask::Dialog(dialog)));
        assert_eq!(first(None, None, card), Some(Ask::Bookmark(2)));
        assert_eq!(first(None, None, None), None);
    }

    /// The pill is where the address field is: centred in the toolbar, its top on the field's.
    #[test]
    fn the_pill_takes_the_address_fields_place() {
        let pill = place(WIDE, 48., 800.).unwrap();
        assert_eq!((pill.w, pill.h), (MAX_W, 48.));
        assert_eq!(pill.x, 200. + (994. - 600.) / 2.);
        assert_eq!(pill.y, 6.);
    }

    /// Whatever the toolbar's width and what is at its ends, the pill covers neither the buttons
    /// nor the right end (the caption buttons, **Stop**) while it is on the toolbar; under the
    /// toolbar it stays in the card.
    #[test]
    fn the_pill_never_covers_the_toolbars_ends() {
        for w in (300..2000_u16).map(f32::from) {
            for right in [0., 108., 280., 500.] {
                let bar = Bar { w, right, ..WIDE };
                let pill = place(bar, 48., 800.).unwrap();
                let (from, to) = (pill.x - bar.x, pill.x + pill.w - bar.x);
                assert!(
                    from >= GAP - 1e-3 && to <= w - GAP + 1e-3,
                    "{w} {right}: {pill:?}"
                );
                if pill.y < bar.y + bar.h {
                    assert!(
                        from >= bar.left && to <= w - right && pill.w >= INLINE_MIN_W,
                        "{w} {right}: {pill:?}"
                    );
                }
            }
        }
        // No room beside the buttons: it hangs under the toolbar.
        let narrow = place(Bar { w: 508., ..WIDE }, 48., 600.).unwrap();
        assert_eq!((narrow.y, narrow.w), (40., 492.));
    }

    /// What a view may use is what the pill gets: the words scroll before the pill cuts a button.
    #[test]
    fn a_view_never_has_more_room_than_the_pill() {
        use crate::ui::layout::{WINDOW_MIN_H, WINDOW_MIN_W};
        for window_h in [WINDOW_MIN_H, 500., 800., 1400.] {
            let most = tallest(window_h);
            assert_eq!(place(WIDE, 5000., window_h).unwrap().h, most);
            // Three rows of buttons, the paddings, and still two lines of words.
            assert!(most - 2. >= 3. * 32. + 2. * 8. + 2. * 7. + 10. + 2. * 18.);
        }
        let room = |w| Room { w, h: 300. };
        assert!(room(WINDOW_MIN_W - 216.).stacks());
        assert!(!room(MAX_W).stacks() && !room(INLINE_MIN_W).stacks());
    }

    #[test]
    fn the_pill_is_as_tall_as_its_content_up_to_a_share_of_the_window() {
        assert_eq!(place(WIDE, 10., 800.).unwrap().h, MIN_H);
        assert_eq!(place(WIDE, 120., 800.).unwrap().h, 120.);
        assert!(place(WIDE, 5000., 800.).unwrap().h <= 800. * MAX_H_SHARE);
        assert_eq!(place(Bar { w: 0., ..WIDE }, 48., 800.), None);
        assert_eq!(
            place(
                Bar {
                    w: f32::NAN,
                    ..WIDE
                },
                48.,
                800.
            ),
            None
        );
    }

    /// It grows from the field's height to its own and is still before a click counts.
    #[test]
    fn the_pill_grows_from_the_field_and_is_still_before_a_click_counts() {
        assert_eq!(grown((600., 48.), 0.).1, FIELD_H);
        assert_eq!(grown((600., 48.), 1.), (600., 48.));
        assert_eq!((ease_out(0.), ease_out(1.)), (0., 1.));
        assert!(GROW < crate::ui::dialog_banner::CLICK_GUARD);
    }

    /// The window mounts the pill once, for both tab layouts, and the views it holds are in no
    /// other place: nothing draws an ask where a page's view would cover it or a click would skip
    /// the guard.
    #[test]
    fn the_window_mounts_the_pill_and_nothing_else_draws_an_ask() {
        let window = include_str!("window.rs");
        let window = window.split("#[cfg(test)]\nmod ").next().unwrap();
        assert_eq!(window.matches("ask_bar::anchor(").count(), 1);
        assert!(!window.contains("DialogBanner") && !window.contains("AgentSheet"));
        assert!(!window.contains("BookmarkCard"));
    }
}
