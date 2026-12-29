//! Several browser windows (#29): which windows the app shows, and whose state each one draws.
//!
//! **One state, a view for each window.** The windows, their tabs and which one is in front are the
//! state's (`emblem_domain::Windows`); this module keeps one GPUI window for each. `sync` compares
//! the two after every change of the browser, so a window opened or closed by a key, a menu, a script
//! or the session comes and goes the same way, and nothing has to be told twice.
//!
//! **Whose state a window draws.** The state's own fields (`strip`, `parked`, the current space, the
//! fold) are the front window's. While a window behind draws, `InWindow` points them at that window
//! and puts them back (`Engine::look_from`), so no view has to know which window it is in: the tab
//! row, the toolbar, the sidebar, the page slot and the internal pages read what they always did.
//! `look` does the same around what a window does when the browser changed. Nothing else runs in
//! between: a draw and an observer are one call each.
//!
//! **What is in front.** A press in a window makes it the front one before anything hears the press
//! (`InWindow::paint`); so does the window system when it makes it the active one, and a key or a
//! menu first asks which that is (`before_command`). So a command that names no tab is always about
//! the window the person works in.
//!
//! **What there is one of.** The notice, the find bar, the asking pill, the save prompt and the list
//! of accounts are the front window's: a window behind draws none (`Browser::behind`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use crate::platform::sys::trampoline;
use emblem_domain::browser_windows::WindowFrame;
use emblem_engine::Call;
use emblem_primitives::WindowId;
use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Subscription, Window, WindowHandle, point, px, size,
};
use serde_json::json;

use super::tab_drag;
use super::window::WindowView;
use crate::app::{Browser, with_browser};
use crate::wiring::log;

/// How far a new window is from the one it came from, down and to the right, in points.
const CASCADE: f32 = 28.;

/// The windows on screen.
#[derive(Default)]
struct Shown {
    by_id: BTreeMap<WindowId, WindowHandle<WindowView>>,
    /// Windows the system would not open: not asked for again at every change.
    failed: BTreeSet<WindowId>,
    front: Option<WindowId>,
    /// A `sync` is on its way.
    due: bool,
}

thread_local! {
    /// Main thread only, as every window is.
    static SHOWN: RefCell<Shown> = RefCell::new(Shown::default());
}

fn shown<R: Default>(f: impl FnOnce(&mut Shown) -> R) -> R {
    SHOWN.with(|s| {
        s.try_borrow_mut()
            .map(|mut s| f(&mut s))
            .unwrap_or_default()
    })
}

/// The browser window in front (never the suggestions, a peek or another panel, which are windows
/// too).
pub fn front(cx: &App) -> Option<WindowHandle<WindowView>> {
    shown(|s| s.front.and_then(|id| s.by_id.get(&id).copied())).or_else(|| {
        cx.windows()
            .into_iter()
            .find_map(|w| w.downcast::<WindowView>())
    })
}

/// The windows on screen but `id`. By the handle that does not take the window's view along: what
/// `tab_drag` hands a window reaches rows that update that view, which GPUI allows once at a time.
pub(super) fn others(id: WindowId) -> Vec<(WindowId, AnyWindowHandle)> {
    shown(|s| {
        s.by_id
            .iter()
            .filter(|(other, _)| **other != id)
            .map(|(id, handle)| (*id, (*handle).into()))
            .collect()
    })
}

/// The window `id`, once it is on screen.
pub(super) fn handle(id: WindowId) -> Option<WindowHandle<WindowView>> {
    shown(|s| s.by_id.get(&id).copied())
}

/// Which of the browser's windows `handle` is.
pub(super) fn id_of(handle: AnyWindowHandle) -> Option<WindowId> {
    shown(|s| {
        s.by_id
            .iter()
            .find(|(_, h)| h.window_id() == handle.window_id())
            .map(|(id, _)| *id)
    })
}

/// Opens the windows of the state, at launch: the front one last, so it is on top with the keyboard.
/// An error when that one does not open.
pub fn open_all(browser: &Entity<Browser>, cx: &mut App) -> Result<(), String> {
    let (front, _) = sync(browser, cx);
    cx.observe(browser, |browser, cx| {
        trampoline::guard(|| {
            if browser.read(cx).behind() && browser.update(cx, |b, _| b.look_ends()) {
                log("a window's draw did not end; the front window's state is back");
            }
            // Opened and closed after this turn: an observer runs inside the call that changed the
            // browser, which may be a window's own.
            let differs = {
                let state = browser.read(cx).state();
                shown(|s| {
                    s.front = Some(state.windows.front());
                    let (open, close) = difference(&state.windows, s);
                    let due = !s.due && !(open.is_empty() && close.is_empty());
                    s.due |= due;
                    due
                })
            };
            if differs {
                cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                    let torn = cx.update(|cx| {
                        trampoline::guard(|| {
                            shown(|s| s.due = false);
                            let _said = sync(&browser, cx);
                            tab_drag::settles(cx)
                        })
                    });
                    // The window of a tab dropped on the desktop goes where it was dropped.
                    if let Some((window, at, grab)) = torn {
                        window.hold_at(at, grab);
                    }
                })
                .detach();
            }
        });
    })
    .detach();
    front
}

/// The windows of the state that are not on screen (the front one last), and those on screen that are
/// not in the state.
fn difference(windows: &emblem_domain::Windows, shown: &Shown) -> (Vec<WindowId>, Vec<WindowId>) {
    let front = windows.front();
    let mut open: Vec<WindowId> = windows
        .back()
        .keys()
        .copied()
        .chain([windows.current()])
        .filter(|id| !shown.by_id.contains_key(id) && !shown.failed.contains(id))
        .collect();
    open.sort_by_key(|id| (*id == front, *id));
    let close = shown
        .by_id
        .keys()
        .copied()
        .filter(|id| !windows.contains(*id))
        .collect();
    (open, close)
}

/// Opens and closes windows until they are the state's. Answers how opening the front one went.
fn sync(browser: &Entity<Browser>, cx: &mut App) -> (Result<(), String>, usize) {
    let (open, close, front) = {
        let windows = &browser.read(cx).state().windows;
        let (open, close) = shown(|s| difference(windows, s));
        (open, close, windows.front())
    };
    for id in close {
        let handle = shown(|s| s.by_id.remove(&id));
        if let Some(handle) = handle {
            // Gone already when the person closed it with the red button.
            let _gone = handle.update(cx, |_, window, _| window.remove_window());
        }
    }
    let mut said = Ok(());
    let count = open.len();
    for id in open {
        let bounds = place(browser, id, cx);
        match super::window::open(browser.clone(), id, id == front, bounds, cx) {
            Ok(handle) => shown(|s| {
                s.by_id.insert(id, handle);
            }),
            Err(e) => {
                log(&format!("window {}: {e}", id.0));
                shown(|s| {
                    s.failed.insert(id);
                });
                if id == front {
                    said = Err(e);
                }
            }
        }
    }
    shown(|s| s.front = Some(front));
    (said, count)
}

// ---- where a window goes --------------------------------------------------------------------------

/// Where the window `id` opens: where it was, else a step from the front one, else the middle of the
/// screen.
fn place(browser: &Entity<Browser>, id: WindowId, cx: &mut App) -> Bounds<Pixels> {
    let centred = Bounds::centered(None, size(px(1200.), px(800.)), cx);
    let Some(screen) = cx.primary_display().map(|d| d.visible_bounds()) else {
        return centred;
    };
    let kept = browser
        .read(cx)
        .state()
        .window_view(id)
        .and_then(|view| view.frame);
    if let Some(frame) = kept {
        return fit(bounds_of(frame), screen);
    }
    // The newest of the others: the one the person was in.
    let from = active(cx).or_else(|| shown(|s| s.by_id.values().next_back().copied()));
    let beside = from.and_then(|handle| {
        handle
            .update(cx, |_, window, _| window.window_bounds().get_bounds())
            .ok()
    });
    beside.map_or(centred, |b| cascade(b, screen))
}

fn bounds_of(f: WindowFrame) -> Bounds<Pixels> {
    // No screen is further away, and a frame that is `sane` is at most 10,000 points each way.
    let at = |v: i32| px(f32::from(i16::try_from(v).unwrap_or_default()));
    let long = |v: u32| px(f32::from(u16::try_from(v).unwrap_or_default()));
    Bounds::new(point(at(f.x), at(f.y)), size(long(f.width), long(f.height)))
}

/// `b` as the state keeps it, in whole points.
pub(super) fn frame_of(b: Bounds<Pixels>) -> Option<WindowFrame> {
    let whole = |v: Pixels| format!("{:.0}", f32::from(v)).parse::<i32>().ok();
    let frame = WindowFrame {
        x: whole(b.origin.x)?,
        y: whole(b.origin.y)?,
        width: u32::try_from(whole(b.size.width)?).ok()?,
        height: u32::try_from(whole(b.size.height)?).ok()?,
    };
    frame.sane().then_some(frame)
}

/// `b` moved, and made smaller if it has to be, until all of it is on `screen`: a window saved on a
/// screen that is gone, or on a larger one, is never out of reach.
fn fit(b: Bounds<Pixels>, screen: Bounds<Pixels>) -> Bounds<Pixels> {
    let w = b.size.width.min(screen.size.width);
    let h = b.size.height.min(screen.size.height);
    let x = b.origin.x.min(screen.right() - w).max(screen.left());
    let y = b.origin.y.min(screen.bottom() - h).max(screen.top());
    Bounds::new(point(x, y), size(w, h))
}

/// A window as large as `b`, a step down and to the right of it. A way with no room for the step
/// starts again at the screen's edge, by itself: on a laptop's screen a window is often as high as
/// there is room for, and two windows must not lie exactly on each other for that.
fn cascade(b: Bounds<Pixels>, screen: Bounds<Pixels>) -> Bounds<Pixels> {
    let step = |from: Pixels, long: Pixels, start: Pixels, end: Pixels| {
        let next = from + px(CASCADE);
        if next + long <= end {
            next
        } else {
            start + px(CASCADE / 2.)
        }
    };
    let x = step(b.origin.x, b.size.width, screen.left(), screen.right());
    let y = step(b.origin.y, b.size.height, screen.top(), screen.bottom());
    fit(Bounds::new(point(x, y), b.size), screen)
}

// ---- which one is in front ------------------------------------------------------------------------

/// The browser window the window system has as its main one.
fn active(cx: &App) -> Option<WindowHandle<WindowView>> {
    cx.active_window().and_then(|w| w.downcast::<WindowView>())
}

/// The person went to the window `id`: the state follows (`window.focus`).
pub(super) fn came_to_front(browser: &Entity<Browser>, id: WindowId, cx: &mut App) {
    let windows = &browser.read(cx).state().windows;
    if windows.front() == id || !windows.contains(id) {
        return;
    }
    with_browser(browser, cx, |b, cx| {
        if let Err(e) = b.run("window.focus", json!({ "id": id.0 }), Call::ui(), cx) {
            log(&format!("window.focus: {e}"));
        }
    });
    shown(|s| s.front = Some(id));
}

/// A key or a menu item is about to run: it is about the window that is active, also when the
/// window system's word of it has not reached the window yet.
pub fn before_command(browser: &Entity<Browser>, cx: &mut App) {
    if !browser.read(cx).state().windows.several() {
        return;
    }
    let Some(active) = active(cx) else {
        return;
    };
    let id = shown(|s| {
        s.by_id
            .iter()
            .find(|(_, h)| **h == active)
            .map(|(id, _)| *id)
    });
    if let Some(id) = id {
        came_to_front(browser, id, cx);
    }
}

/// The app raises the window `id` (`Effect::FocusWindow`): at the end of the turn, a window cannot be
/// updated in its own update.
pub fn raise(id: WindowId, cx: &mut App) {
    let Some(handle) = shown(|s| s.by_id.get(&id).copied()) else {
        return;
    };
    cx.defer(move |cx| {
        trampoline::guard(|| {
            let _gone = handle.update(cx, |_, window, _| window.activate_window());
        });
    });
}

/// Closes the window `id` with its tabs, or quits when it is the last one: the red button, and Close
/// Window. Says whether the window may go.
pub(super) fn close(browser: &Entity<Browser>, id: WindowId, cx: &mut App) -> bool {
    let windows = &browser.read(cx).state().windows;
    if !windows.several() {
        Browser::quit(browser, cx);
        return true;
    }
    if !windows.contains(id) {
        return true;
    }
    with_browser(browser, cx, |b, cx| {
        b.run("window.close", json!({ "id": id.0 }), Call::ui(), cx)
            .map_err(|e| log(&format!("window.close: {e}")))
            .is_ok()
    })
}

/// Close Window (⇧⌘W): the front one.
pub fn close_front(browser: &Entity<Browser>, cx: &mut App) {
    before_command(browser, cx);
    let id = browser.read(cx).state().windows.front();
    close(browser, id, cx);
}

// ---- whose state a window draws -------------------------------------------------------------------

/// Points the state at the window `id`; `None` when it is that window's already. `look_back` with
/// the answer ends it, in the same call.
pub(super) fn look(browser: &Entity<Browser>, id: WindowId, cx: &mut App) -> Option<WindowId> {
    if browser.read(cx).state().windows.current() == id {
        return None;
    }
    browser.update(cx, |b, _| b.look_from(id))
}

pub(super) fn look_back(browser: &Entity<Browser>, before: Option<WindowId>, cx: &mut App) {
    if before.is_some() {
        browser.update(cx, |b, _| b.look_back(before));
    }
}

/// `cx.observe(browser, ..)` for a view of one window: `f` runs with the state pointed at the window
/// the view was made in (views are made while their window is drawn or opened), so a page of a window
/// behind follows its own tab and not the front one's.
pub(super) fn follow<T: 'static>(
    browser: &Entity<Browser>,
    cx: &mut Context<T>,
    mut f: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Subscription {
    let id = browser.read(cx).state().windows.current();
    cx.observe(browser, move |this, browser, cx| {
        if !browser.read(cx).state().windows.contains(id) {
            return;
        }
        let before = look(&browser, id, cx);
        // Under the guard, so that the state is the front window's again whatever `f` does.
        trampoline::guard(|| f(this, cx));
        look_back(&browser, before, cx);
    })
}

/// The whole of the window `id`: `child`, laid out and painted with the state pointed at that window
/// (see the module docs). It adds nothing of its own to the window.
pub(super) struct InWindow {
    pub browser: Entity<Browser>,
    pub id: WindowId,
    pub child: AnyElement,
}

impl InWindow {
    fn here<R>(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut AnyElement, &mut Window, &mut App) -> R,
    ) -> R {
        let before = look(&self.browser, self.id, cx);
        let out = f(&mut self.child, window, cx);
        look_back(&self.browser, before, cx);
        out
    }
}

impl IntoElement for InWindow {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for InWindow {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let id = self.here(window, cx, |child, window, cx| {
            child.request_layout(window, cx)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.here(window, cx, |child, window, cx| {
            child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if browser_has_several(&self.browser, cx) {
            // Heard before any other listener of the window (the first one added, on the way down):
            // what is pressed acts on this window.
            let (browser, id) = (self.browser.clone(), self.id);
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase.capture() && browser.read(cx).state().windows.front() != id {
                    trampoline::guard(|| {
                        came_to_front(&browser, id, cx);
                        // A right click does not make a window the active one by itself.
                        window.activate_window();
                    });
                }
            });
        }
        if tab_drag::on(self.browser.read(cx).state()) {
            // A tab dragged out of this window: this one alone hears where it goes.
            let (browser, id) = (self.browser.clone(), self.id);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() {
                    trampoline::guard(|| tab_drag::moved(&browser, id, event, window, cx));
                }
            });
            let (browser, id) = (self.browser.clone(), self.id);
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.capture() {
                    trampoline::guard(|| tab_drag::dropped(&browser, id, event, window, cx));
                }
            });
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, _| {
                if phase.capture() {
                    trampoline::guard(|| tab_drag::pressed(window));
                }
            });
        }
        self.here(window, cx, |child, window, cx| child.paint(window, cx));
    }
}

fn browser_has_several(browser: &Entity<Browser>, cx: &App) -> bool {
    browser.read(cx).state().windows.several()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::BrowserState;
    use emblem_domain::Event;
    use emblem_primitives::SpaceId;

    fn at(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    const SCREEN: (f32, f32, f32, f32) = (0., 30., 1500., 900.);

    fn screen() -> Bounds<Pixels> {
        at(SCREEN.0, SCREEN.1, SCREEN.2, SCREEN.3)
    }

    #[test]
    fn a_window_comes_back_where_it_was_and_never_out_of_reach() {
        assert_eq!(
            fit(at(90., 80., 1000., 700.), screen()),
            at(90., 80., 1000., 700.)
        );
        // A screen that is gone, to the right, to the left and below.
        assert_eq!(
            fit(at(3000., 80., 1000., 700.), screen()),
            at(500., 80., 1000., 700.)
        );
        assert_eq!(
            fit(at(-900., -50., 1000., 700.), screen()),
            at(0., 30., 1000., 700.)
        );
        assert_eq!(
            fit(at(0., 2000., 1000., 700.), screen()),
            at(0., 230., 1000., 700.)
        );
        // Larger than the screen there is now.
        assert_eq!(
            fit(at(10., 40., 2500., 1400.), screen()),
            at(0., 30., 1500., 900.)
        );
    }

    #[test]
    fn a_new_window_is_a_step_from_the_last_and_starts_again_at_the_corner() {
        assert_eq!(
            cascade(at(100., 100., 1000., 700.), screen()),
            at(128., 128., 1000., 700.)
        );
        assert_eq!(
            cascade(at(490., 100., 1000., 700.), screen()),
            at(14., 128., 1000., 700.)
        );
        // As high as there is room for: to the side only.
        let first = cascade(at(100., 50., 1000., 870.), screen());
        assert_eq!(first, at(128., 44., 1000., 870.));
        assert_eq!(cascade(first, screen()), at(156., 44., 1000., 870.));
        // No room for a step at all: all of it is on the screen.
        assert_eq!(
            cascade(at(0., 30., 1500., 900.), screen()),
            at(0., 30., 1500., 900.)
        );
    }

    #[test]
    fn a_frame_is_kept_in_whole_points() {
        let frame = frame_of(at(10.4, 20.6, 1200., 800.)).unwrap();
        assert_eq!(
            frame,
            WindowFrame {
                x: 10,
                y: 21,
                width: 1200,
                height: 800
            }
        );
        assert_eq!(bounds_of(frame), at(10., 21., 1200., 800.));
        assert_eq!(frame_of(at(0., 0., 20., 800.)), None);
        assert_eq!(frame_of(at(f32::NAN, 0., 1200., 800.)), None);
    }

    #[test]
    fn the_front_window_opens_last_and_one_that_is_gone_closes() {
        let mut state = BrowserState::default();
        for n in [2, 3] {
            state.apply(&Event::WindowOpened {
                id: WindowId(n),
                space: SpaceId::FIRST,
                frame: None,
            });
        }
        state.apply(&Event::WindowFocused { id: WindowId(2) });
        let mut on = Shown::default();
        let (open, close) = difference(&state.windows, &on);
        assert_eq!(open, [WindowId(1), WindowId(3), WindowId(2)]);
        assert!(close.is_empty());
        // One the system would not open is not asked for again.
        on.failed.insert(WindowId(3));
        assert_eq!(
            difference(&state.windows, &on).0,
            [WindowId(1), WindowId(2)]
        );
        // While the state is another window's (a draw), the answer is the same.
        assert!(state.act_for(WindowId(1)));
        assert_eq!(
            difference(&state.windows, &on).0,
            [WindowId(1), WindowId(2)]
        );
    }

    /// The part of this module from `head` to the end of that function.
    fn body(head: &str) -> &'static str {
        let source = include_str!("windows.rs");
        let from = &source[source.find(head).unwrap()..];
        let end = if head.starts_with(' ') {
            "\n    }\n"
        } else {
            "\n}\n"
        };
        &from[..from.find(end).unwrap()]
    }

    fn in_order(text: &str, steps: &[&str]) {
        let at: Vec<usize> = steps
            .iter()
            .map(|step| {
                text.find(step)
                    .unwrap_or_else(|| panic!("{step} is not in {text}"))
            })
            .collect();
        assert!(at.is_sorted(), "{text}");
    }

    /// GPUI windows need a window server, so the hand tests look at what is drawn; this holds the
    /// one rule all of it stands on: the state is pointed at a window, that window does its part,
    /// and the state is put back. With no step back the next click would act in a window behind.
    #[test]
    fn a_window_looks_does_its_part_and_looks_back() {
        in_order(
            body("    fn here<R>("),
            &[
                "let before = look(&self.browser, self.id, cx);",
                "f(&mut self.child, window, cx)",
                "look_back(&self.browser, before, cx);",
            ],
        );
        in_order(
            body("pub(super) fn follow<T"),
            &[
                "windows.contains(id)",
                "let before = look(&browser, id, cx);",
                "trampoline::guard(|| f(this, cx));",
                "look_back(&browser, before, cx);",
            ],
        );
        // One that never got to its last step is ended between two turns.
        in_order(
            body("pub fn open_all("),
            &[
                "if browser.read(cx).behind() && browser.update(cx, |b, _| b.look_ends())",
                "difference(",
            ],
        );
    }

    /// A press is heard on the way down, before what is under it hears it, and only then is the
    /// window drawn: a button of a window behind acts in that window at the first click.
    #[test]
    fn a_press_brings_its_window_to_the_front_before_anything_hears_it() {
        in_order(
            body("    fn paint("),
            &[
                "if phase.capture() && browser.read(cx).state().windows.front() != id {",
                "came_to_front(&browser, id, cx);",
                "window.activate_window();",
                "child.paint(window, cx)",
            ],
        );
    }

    /// The red button of one of several closes that one; only the last one quits.
    #[test]
    fn only_the_last_window_quits() {
        in_order(
            body("pub(super) fn close("),
            &[
                "if !windows.several() {\n        Browser::quit(browser, cx);",
                "b.run(\"window.close\", json!({ \"id\": id.0 }), Call::ui(), cx)",
            ],
        );
    }
}
