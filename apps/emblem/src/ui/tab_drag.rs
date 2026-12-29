//! A tab dragged out of its window (#29): onto another window, or onto nothing, which gives it a
//! window of its own.
//!
//! **Who hears the drag.** The window system sends every move and the release of a drag to the window
//! it began in, wherever the pointer goes, so the window under the pointer hears nothing. The first
//! window's `InWindow` therefore asks here at each move (`moved`) and at the release (`dropped`). What
//! is dragged is the app's in GPUI, not a window's, so for another window it is enough to be told where
//! the pointer is: the move is given to it as one of its own, and its rows show where the tab would go,
//! and take it, with the code they have for a drag of their own.
//!
//! **What a release does** is `verdict`, one pure function over the state: nothing inside the window
//! or right beside it (a row dropped a little past the edge), `tab.moveToWindow` onto the window under
//! the pointer or into a new one, or nothing with the reason why. The picture that follows the pointer
//! says which (`Ghost`): outside a window GPUI can draw none, so it is a panel of its own.
//!
//! All of it is off without `flags.several_windows` (R6: `on`), and there is no second window on
//! Windows yet (parity `G-18`).

use std::cell::{Cell, RefCell};

use emblem_domain::BrowserState;
use emblem_domain::browser_windows::MAX_WINDOWS;
use emblem_engine::cmds::{ONLY_TAB, ONLY_TABS, OTHER_SPACE};
use emblem_primitives::{TabId, WindowId};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, InputEvent as _, IntoElement,
    MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    SharedString, Size, Styled as _, WeakEntity, Window, div, point, px, size,
};
use serde_json::{Value, json};

use super::tab_row::{self, DraggedTab};
use super::window::{WindowView, limit_drawables};
use super::windows;
use crate::app::{Browser, with_browser};
use crate::platform::sys::overlay::Overlay;
use crate::platform::sys::window::{self as native, Placed, ScreenPoint};
use crate::wiring::log;

/// How far outside its window a tab is dropped to get a window of its own, in points: a row let go
/// just past the edge of the sidebar was on its way to another row.
const TEAR: f32 = 32.;

/// The room of the picture that follows the pointer.
const GHOST: (f32, f32) = (280., 64.);

/// How far below the top of its new window the pointer is, at most: the tab is near the top there,
/// however far down the list it was.
const GRAB_MAX_Y: f32 = 120.;

/// The tab being dragged.
struct Drag {
    tab: DraggedTab,
    /// The window the drag began in, which hears all of it.
    source: AnyWindowHandle,
    /// Where the pointer is in the picture, and where in the window it took the tab.
    offset: Point<Pixels>,
    grab: Point<Pixels>,
    /// The other window that shows where the tab would go.
    told: Option<AnyWindowHandle>,
    ghost: Option<Overlay<Ghost>>,
    /// The picture is on screen.
    floats: bool,
    /// The picture could not be opened: not tried again in this drag.
    no_ghost: bool,
}

/// The window a tab was given on a release, until it is on screen: it goes where the tab was let go.
struct Torn {
    window: WindowId,
    at: ScreenPoint,
    grab: Point<Pixels>,
}

thread_local! {
    /// Main thread only, as every window is.
    static DRAG: RefCell<Option<Drag>> = const { RefCell::new(None) };
    static TORN: RefCell<Option<Torn>> = const { RefCell::new(None) };
    /// The last drag was let go outside its window (`pressed`).
    static OUT: Cell<bool> = const { Cell::new(false) };
}

/// `f` with the drag, if there is one. Nothing of GPUI may be called in it.
fn with_drag<R>(f: impl FnOnce(&mut Drag) -> R) -> Option<R> {
    DRAG.with(|d| d.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Can a tab be dragged out of its window?
pub(super) fn on(state: &BrowserState) -> bool {
    state.settings.flags.several_windows && state.windows.host
}

/// A drag of `tab` begins in `window` (a row's `on_drag`): the view GPUI draws for it. `offset` is
/// where in the row the pointer is.
pub(super) fn begin(
    tab: &DraggedTab,
    offset: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<DraggedTab> {
    let drag = Drag {
        tab: tab.clone(),
        source: window.window_handle(),
        offset,
        grab: window.mouse_position(),
        told: None,
        ghost: None,
        floats: false,
        no_ghost: false,
    };
    let old = DRAG.with(|d| d.try_borrow_mut().ok().and_then(|mut d| d.replace(drag)));
    if let Some(ghost) = old.and_then(|d| d.ghost) {
        ghost.close(cx);
    }
    cx.new(|_| tab.clone())
}

/// Is the tab's picture outside its window, in a panel of its own? The one GPUI draws is left out
/// then.
pub(super) fn floats() -> bool {
    with_drag(|d| d.floats).unwrap_or_default()
}

// ---- what a release does --------------------------------------------------------------------------

/// Where the pointer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    /// Inside the window the drag began in, or right beside it.
    Home,
    /// Over another window of the browser.
    Window(WindowId),
    /// Over the desktop or another app.
    Outside,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// The window's own rows see to it.
    Stay,
    Join(WindowId),
    /// A window of its own.
    Tear,
    /// Nothing, and why.
    No(SharedString),
}

/// What letting go of `tab` (with `pair`, of its whole pair) of the window `from` does. The words of
/// a refusal are the command's.
fn verdict(state: &BrowserState, from: WindowId, tab: TabId, pair: bool, over: Over) -> Verdict {
    let Some(home) = state.window_view(from) else {
        return Verdict::Stay;
    };
    if over == Over::Home || home.strip.get(tab).is_none() {
        return Verdict::Stay;
    }
    let both = pair && home.strip.pair_of(tab).is_some();
    let going = if both { 2 } else { 1 };
    match over {
        Over::Home => Verdict::Stay,
        Over::Window(to) => match state.window_view(to) {
            None => Verdict::Stay,
            Some(there) if there.space != home.space => Verdict::No(OTHER_SPACE.into()),
            Some(_) => Verdict::Join(to),
        },
        Over::Outside if home.strip.tabs.len() == going => {
            Verdict::No(if both { ONLY_TABS } else { ONLY_TAB }.into())
        }
        Over::Outside if state.windows.count() >= MAX_WINDOWS => {
            Verdict::No(format!("There are already {MAX_WINDOWS} windows.").into())
        }
        Over::Outside => Verdict::Tear,
    }
}

/// What the picture says beside the tab's title.
fn says(verdict: &Verdict) -> Option<SharedString> {
    match verdict {
        Verdict::Stay => None,
        Verdict::Join(_) => Some("Move to this window".into()),
        Verdict::Tear => Some("Move to a new window".into()),
        Verdict::No(why) => Some(why.clone()),
    }
}

/// Is `at` outside a window of `size` by more than `by`?
fn is_past(at: Point<Pixels>, size: Size<Pixels>, by: f32) -> bool {
    let by = px(by);
    at.x < -by || at.y < -by || at.x > size.width + by || at.y > size.height + by
}

/// `tab.moveToWindow`'s parameters; `to` is the row it takes there.
fn asks(tab: &DraggedTab, window: Option<WindowId>, to: Option<usize>) -> Value {
    let mut params = json!({ "tab": tab.id.0 });
    if let Some(params) = params.as_object_mut() {
        if tab.whole_pair {
            params.insert("pair".to_owned(), json!(true));
        }
        if let Some(window) = window {
            params.insert("window".to_owned(), json!(window.0));
        }
        if let Some(to) = to {
            params.insert("to".to_owned(), json!(to));
        }
    }
    params
}

// ---- the drag, move by move -----------------------------------------------------------------------

/// The window under the pointer, when it is another one of the browser's, and where in it the pointer
/// is.
type Under = Option<(WindowId, AnyWindowHandle, Point<Pixels>)>;

fn look_under(from: WindowId, at: Point<Pixels>, window: &Window, cx: &mut App) -> (Over, Under) {
    if !is_past(at, window.viewport_size(), 0.) {
        return (Over::Home, None);
    }
    let hit = native::under_pointer();
    let under = windows::others(from).into_iter().find_map(|(id, handle)| {
        let (number, at) = handle
            .update(cx, |_, window, _| {
                (native::number(window), native::pointer(window))
            })
            .ok()?;
        let at = at.filter(|_| number.is_some() && number == hit)?;
        Some((id, handle, point(px(at.x), px(at.y))))
    });
    let over = match under {
        Some((id, ..)) => Over::Window(id),
        None if is_past(at, window.viewport_size(), TEAR) => Over::Outside,
        None => Over::Home,
    };
    (over, under)
}

/// The pointer moved, in the window `id`, before anything in that window hears it.
pub(super) fn moved(
    browser: &Entity<Browser>,
    id: WindowId,
    event: &MouseMoveEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let me = window.window_handle();
    let Some(Some(tab)) = with_drag(|d| (d.source == me).then(|| d.tab.clone())) else {
        return;
    };
    if !cx.has_active_drag() || event.pressed_button != Some(MouseButton::Left) {
        // It ended where no one heard.
        end(cx);
        return;
    }
    let (over, under) = look_under(id, event.position, window, cx);
    let verdict = verdict(browser.read(cx).state(), id, tab.id, tab.whole_pair, over);
    let to = under.filter(|_| matches!(verdict, Verdict::Join(_)));
    tell(to.map(|(_, handle, at)| (handle, at)), event, cx);
    if is_past(event.position, window.viewport_size(), 0.) {
        float(event.position, says(&verdict), window, cx);
    } else {
        with_drag(|d| {
            if let Some(ghost) = d.ghost.as_ref().filter(|_| d.floats) {
                ghost.hide();
            }
            d.floats = false;
        });
    }
}

/// The other window that shows where the tab would go is `to` now; the one before it shows nothing.
fn tell(to: Option<(AnyWindowHandle, Point<Pixels>)>, event: &MouseMoveEvent, cx: &mut App) {
    let now = to.map(|(handle, _)| handle);
    let before = with_drag(|d| std::mem::replace(&mut d.told, now)).flatten();
    let left = before
        .filter(|before| Some(*before) != now)
        .map(|handle| (handle, point(px(-1.), px(-1.))));
    for (handle, position) in left.into_iter().chain(to) {
        let moved = MouseMoveEvent {
            position,
            ..event.clone()
        };
        let _gone = handle.update(cx, |_, window, cx| {
            window.dispatch_event(moved.to_platform_input(), cx);
        });
    }
    // The other window's listeners may have stopped their event; this one goes on.
    cx.propagate();
}

/// The button went up, in the window `id`, before anything in that window hears it.
pub(super) fn dropped(
    browser: &Entity<Browser>,
    id: WindowId,
    event: &MouseUpEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let me = window.window_handle();
    let Some(Some((tab, grab))) = with_drag(|d| (d.source == me).then(|| (d.tab.clone(), d.grab)))
    else {
        return;
    };
    if event.button != MouseButton::Left || !cx.has_active_drag() {
        end(cx);
        return;
    }
    OUT.set(is_past(event.position, window.viewport_size(), 0.));
    let (over, under) = look_under(id, event.position, window, cx);
    match verdict(browser.read(cx).state(), id, tab.id, tab.whole_pair, over) {
        Verdict::Stay => {}
        Verdict::No(_) => {
            cx.stop_active_drag(window);
        }
        Verdict::Join(to) => {
            if let Some((_, handle, position)) = under {
                let up = MouseUpEvent {
                    position,
                    ..event.clone()
                };
                let _gone = handle.update(cx, |_, window, cx| {
                    window.dispatch_event(up.to_platform_input(), cx);
                });
                cx.propagate();
            }
            // No row took it (`landed`): it goes after the others.
            if with_drag(|_| ()).is_some() {
                ask(browser, asks(&tab, Some(to), None), cx);
            }
            cx.stop_active_drag(window);
        }
        Verdict::Tear => {
            let at = native::mouse();
            ask(browser, asks(&tab, None, None), cx);
            let given = browser.read(cx).state().window_of(tab.id);
            if let Some(window) = given.filter(|given| *given != id) {
                let grab = point(grab.x, grab.y.min(px(GRAB_MAX_Y)));
                TORN.with(|t| t.replace(Some(Torn { window, at, grab })));
            }
            cx.stop_active_drag(window);
        }
    }
    end(cx);
}

/// A press in `window`. After a drag let go outside its window, macOS brings that window to the front
/// at the next press, whichever window that is in, and leaves it over the one the person works in: the
/// pressed one goes back in front.
pub(super) fn pressed(window: &Window) {
    if OUT.take() {
        window.activate_window();
    }
}

fn ask(browser: &Entity<Browser>, params: Value, cx: &mut App) {
    with_browser(browser, cx, |b, cx| {
        b.ui("tab.moveToWindow", params, cx);
    });
}

/// `d` was let go on a row of `window`, whose place in the strip is `to`. When it came from another
/// window it moves here, and this says so: the row has nothing more to do.
pub(super) fn landed(
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    d: &DraggedTab,
    to: usize,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let me = window.window_handle();
    if !with_drag(|drag| drag.source != me).unwrap_or_default() {
        return false;
    }
    let Some(id) = windows::id_of(me) else {
        return false;
    };
    end(cx);
    let params = asks(d, Some(id), Some(to));
    tab_row::run(browser, root, "tab.moveToWindow", params, window, cx);
    true
}

/// The drag is over: its picture goes.
fn end(cx: &mut App) {
    let drag = DRAG.with(|d| d.try_borrow_mut().ok().and_then(|mut d| d.take()));
    let Some(drag) = drag else {
        return;
    };
    if let Some(ghost) = drag.ghost {
        ghost.close(cx);
    }
    if let Some(told) = drag.told {
        // Its rows no longer say where the tab would go. Not now: the release may be that window's.
        cx.defer(move |cx| {
            let _gone = told.update(cx, |_, window, _| window.refresh());
        });
    }
}

/// The windows of the state are on screen (`windows::sync`): the one a dropped tab was given, and
/// where it goes. For `Placed::hold_at`, outside every update.
pub(super) fn settles(cx: &mut App) -> Option<(Placed, ScreenPoint, (f32, f32))> {
    let window = TORN.with(|t| t.borrow().as_ref().map(|t| t.window))?;
    let handle = windows::handle(window)?;
    let torn = TORN.with(|t| t.take())?;
    let placed = handle
        .update(cx, |_, window, _| Placed::of(window))
        .ok()
        .flatten()?;
    Some((placed, torn.at, (torn.grab.x.into(), torn.grab.y.into())))
}

// ---- the picture ----------------------------------------------------------------------------------

/// The tab, following the pointer outside its window, with what letting go does.
struct Ghost {
    tab: DraggedTab,
    says: Option<SharedString>,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().items_start().child(
            self.tab
                .pill()
                .max_w(px(GHOST.0))
                .overflow_hidden()
                .children(self.says.clone().map(|says| {
                    div()
                        .text_size(px(11.))
                        .text_color(self.tab.theme.ink_dim)
                        .child(says)
                })),
        )
    }
}

/// Shows the picture with the pointer at `at` (in `window`'s own points), saying `says`.
fn float(at: Point<Pixels>, says: Option<SharedString>, window: &Window, cx: &mut App) {
    let Some((tab, offset, none, failed)) =
        with_drag(|d| (d.tab.clone(), d.offset, d.ghost.is_none(), d.no_ghost))
    else {
        return;
    };
    if none && !failed {
        let opened = open_ghost(tab, window, cx);
        with_drag(|d| {
            d.no_ghost = opened.is_none();
            d.ghost = opened;
        });
    }
    // The row was taken by its left part, or the picture would not be under the pointer.
    let offset = point(offset.x.min(px(GHOST.0 / 4.)), offset.y);
    let place = Bounds::new(at - offset, size(px(GHOST.0), px(GHOST.1)));
    let shown = with_drag(|d| {
        d.ghost.as_ref().map(|ghost| {
            let first = !std::mem::replace(&mut d.floats, true);
            ghost.show_over_all(place);
            (ghost.handle(), first)
        })
    });
    if let Some((handle, first)) = shown.flatten() {
        let _gone = handle.update(cx, |ghost, window, cx| {
            if first {
                window.bounds_changed(cx);
            }
            if first || ghost.says != says {
                ghost.says = says;
                window.refresh();
            }
        });
    }
}

fn open_ghost(tab: DraggedTab, window: &Window, cx: &mut App) -> Option<Overlay<Ghost>> {
    let host = window.root::<WindowView>()??.read(cx).host();
    let host = host.try_borrow().ok()?;
    Overlay::open(cx, host.as_ref()?, move |window, cx| {
        limit_drawables(window);
        cx.new(|_| Ghost { tab, says: None })
    })
    .inspect(|ghost| {
        ghost.draws_own_shadow();
        ghost.lets_the_mouse_through();
    })
    .map_err(|e| log(&format!("no picture of the dragged tab: {e}")))
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Theme;
    use emblem_domain::spaces::Space;
    use emblem_domain::{Event, Spaces, Tab};
    use emblem_engine::{Call, Engine, Registry, cmds};
    use emblem_primitives::{Millis, SpaceId};
    use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
    use std::sync::Arc;

    const W1: WindowId = WindowId(1);
    const W2: WindowId = WindowId(12);
    const W3: WindowId = WindowId(13);

    /// Window 1 with tabs 1, 2 and 3, window 12 with tab 4, window 13 in another space with tab 5; the
    /// pages 2 and 3 are a pair.
    fn three() -> BrowserState {
        let space = |n: u64| Space {
            id: SpaceId::from_raw(n),
            name: format!("Space {n}"),
            icon: "\u{1f4bc}".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        };
        let mut st = BrowserState {
            spaces: Spaces::from_parts(vec![space(1), space(2)], SpaceId::FIRST),
            ..BrowserState::default()
        };
        st.windows.host = true;
        st.settings.flags.several_windows = true;
        st.settings.flags.split_view = true;
        let open = |st: &mut BrowserState, tabs: &[u64]| {
            for n in tabs {
                st.apply(&Event::TabOpened(Tab::new(TabId(*n), Millis(1))));
            }
            st.apply(&Event::TabSelected {
                id: TabId(tabs[0]),
                at: Millis(1),
            });
        };
        open(&mut st, &[1, 2, 3]);
        let (a, b) = {
            let pages: Vec<TabId> = st.strip.tabs.iter().skip(1).map(|t| t.id).collect();
            (pages[0], pages[1])
        };
        st.apply(&Event::SplitMade { left: a, right: b });
        assert_eq!(st.strip.splits.len(), 1);
        for (id, space, tab) in [(W2, SpaceId::FIRST, 4), (W3, SpaceId::from_raw(2), 5)] {
            st.apply(&Event::WindowOpened {
                id,
                space,
                frame: None,
            });
            open(&mut st, &[tab]);
        }
        st
    }

    #[test]
    fn a_release_moves_the_tab_to_the_window_under_it_or_gives_it_one() {
        let st = three();
        let one = TabId(1);
        assert_eq!(verdict(&st, W1, one, false, Over::Home), Verdict::Stay);
        assert_eq!(
            verdict(&st, W1, one, false, Over::Window(W2)),
            Verdict::Join(W2)
        );
        assert_eq!(verdict(&st, W1, one, false, Over::Outside), Verdict::Tear);
        // The only tab of a window: onto another window, never into one of its own.
        let four = TabId(4);
        assert_eq!(
            verdict(&st, W2, four, false, Over::Window(W1)),
            Verdict::Join(W1)
        );
        assert_eq!(
            verdict(&st, W2, four, false, Over::Outside),
            Verdict::No(ONLY_TAB.into())
        );
        assert_eq!(
            verdict(&st, W1, one, false, Over::Window(W3)),
            Verdict::No(OTHER_SPACE.into())
        );
        // A tab or a window that went away meanwhile (a page closed itself, a script).
        assert_eq!(
            verdict(&st, W1, TabId(9), false, Over::Outside),
            Verdict::Stay
        );
        let gone = WindowId(9);
        assert_eq!(verdict(&st, gone, one, false, Over::Outside), Verdict::Stay);
        assert_eq!(
            verdict(&st, W1, one, false, Over::Window(gone)),
            Verdict::Stay
        );
    }

    #[test]
    fn a_whole_pair_that_is_all_a_window_has_gets_no_window_of_its_own() {
        let mut st = three();
        let pair = st.window_view(W1).unwrap().strip.splits[0];
        assert_eq!(
            verdict(&st, W1, pair.left, true, Over::Outside),
            Verdict::Tear
        );
        st.apply(&Event::TabClosed(TabId(1)));
        assert_eq!(
            verdict(&st, W1, pair.left, true, Over::Outside),
            Verdict::No(ONLY_TABS.into())
        );
        // One page of it does.
        assert_eq!(
            verdict(&st, W1, pair.left, false, Over::Outside),
            Verdict::Tear
        );
    }

    #[test]
    fn past_the_last_window_there_may_be_the_picture_says_so() {
        let mut st = three();
        for n in 4..=8 {
            st.apply(&Event::WindowOpened {
                id: WindowId(n),
                space: SpaceId::FIRST,
                frame: None,
            });
        }
        assert_eq!(st.windows.count(), MAX_WINDOWS);
        let got = verdict(&st, W1, TabId(1), false, Over::Outside);
        assert_eq!(says(&got).unwrap(), "There are already 8 windows.");
    }

    /// What the picture says is what the command does: every verdict of `three`, asked of the engine
    /// with the parameters a release sends.
    #[test]
    fn the_engine_agrees_with_every_verdict() {
        for (from, tab, pair) in [
            (W1, 1, false),
            (W1, 2, true),
            (W2, 4, false),
            (W3, 5, false),
        ] {
            for over in [
                Over::Outside,
                Over::Window(W1),
                Over::Window(W2),
                Over::Window(W3),
            ] {
                if over == Over::Window(from) {
                    continue;
                }
                let st = three();
                let verdict = verdict(&st, from, TabId(tab), pair, over);
                let dragged = DraggedTab {
                    id: TabId(tab),
                    title: "Tab".into(),
                    theme: Theme::new(false),
                    whole_pair: pair,
                };
                let to = match over {
                    Over::Window(to) => Some(to),
                    _ => None,
                };
                let mut engine = Engine::new(
                    Registry::build(cmds::all()).unwrap(),
                    st,
                    Arc::new(FakeClock::new(1)),
                );
                let got = engine.execute(
                    "tab.moveToWindow",
                    asks(&dragged, to, None),
                    Call::ui(),
                    &mut FakeWeb::new(),
                    &mut FakeHost::new(),
                );
                let at = engine.snapshot().window_of(TabId(tab));
                if pair {
                    // Tabs 2 and 3 are the pair: they are together wherever that is.
                    assert_eq!(engine.snapshot().window_of(TabId(3)), at);
                }
                match verdict {
                    Verdict::Join(to) => assert_eq!(at, Some(to), "{from:?} {over:?}"),
                    Verdict::Tear => {
                        assert_eq!(at, Some(WindowId(2)), "{from:?} {over:?}: {got:?}");
                    }
                    Verdict::No(why) => assert_eq!(got.unwrap_err().message, why.as_ref()),
                    Verdict::Stay => panic!("{from:?} {over:?} stays"),
                }
            }
        }
    }

    #[test]
    fn a_row_let_go_just_past_the_edge_stays() {
        let window = size(px(1000.), px(700.));
        let past = |x: f32, y: f32| is_past(point(px(x), px(y)), window, TEAR);
        assert!(!past(500., 300.) && !past(-20., 300.) && !past(1020., 720.));
        assert!(past(-40., 300.) && past(500., -40.) && past(1040., 10.) && past(5., 740.));
        assert!(is_past(point(px(-1.), px(5.)), window, 0.));
    }

    #[test]
    fn nothing_leaves_its_window_with_several_windows_off() {
        let mut st = three();
        assert!(on(&st));
        st.settings.flags.several_windows = false;
        assert!(!on(&st));
        st.settings.flags.several_windows = true;
        st.windows.host = false;
        assert!(!on(&st), "Windows (parity G-18)");
        // The listeners are there only then, and first: before the window's own.
        let windows = include_str!("windows.rs");
        let paint = &windows[windows.find("    fn paint(").unwrap()..];
        let at = |what: &str| paint.find(what).unwrap_or_else(|| panic!("no {what}"));
        assert!(at("if tab_drag::on(") < at("tab_drag::moved("));
        assert!(at("tab_drag::moved(") < at("tab_drag::dropped("));
        assert!(at("tab_drag::dropped(") < at("child.paint(window, cx)"));
        assert_eq!(paint.matches("if phase.capture() {").count(), 3);
        assert!(paint.contains("trampoline::guard(|| tab_drag::pressed(window));"));
    }

    /// A window is handed an event through the handle that does not take its view along: a row that
    /// takes the tab updates that view, and GPUI panics at the second update of one.
    #[test]
    fn another_window_is_told_without_its_view_being_held() {
        let source = include_str!("tab_drag.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert_eq!(production.matches("window.dispatch_event(").count(), 2);
        assert!(!production.contains("WindowHandle<WindowView>"));
        let windows = include_str!("windows.rs");
        assert!(windows.contains("fn others(id: WindowId) -> Vec<(WindowId, AnyWindowHandle)>"));
    }

    /// Every row that takes a drop asks first whether the tab is from another window: the strip the
    /// rows' own rules read is the front window's, where that tab is, and not theirs.
    #[test]
    fn every_drop_on_a_row_asks_first_where_the_tab_is_from() {
        let source = include_str!("tab_row.rs");
        let rows = &source[..source.find("#[cfg(test)]").unwrap()];
        let drops: Vec<&str> = rows.split(".on_drop(guard_hook(").skip(1).collect();
        assert_eq!(drops.len(), 4);
        for drop in drops {
            let ask = drop.find("tab_drag::landed(").unwrap();
            let own = drop.find("let asked =").unwrap();
            assert!(ask < own, "{}", &drop[..own]);
        }
        assert_eq!(rows.matches("on_drag(dragged, tab_drag::begin)").count(), 3);
    }
}
