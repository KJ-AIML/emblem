//! The recent-tab switcher (⌃Tab, P3e decision 8, flag `tab_switching`): a ring of this space's
//! tabs in use order (`emblem_domain::tabs::recent_ring`); nothing is selected until ⌃ is let go,
//! a panel (a popup window over the page, hosted by the window: `SwitcherHost`) shows after one
//! 150 ms one-shot timer, and `emblem_sys_mac::key_watch` runs only during a switch.
//!
//! **The machine** (`Switch`, then `Switcher`, both pure and tested alone): ⌃Tab starts a switch
//! pointing at `ring[1]` (⌃⇧Tab at the last; a ring of one tab starts nothing); each further ⌃Tab,
//! Tab, ⇧Tab or arrow steps, wrapping at the ends, and shows the panel at once; letting go of ⌃
//! commits (`tab.select` of the tab pointed at, or the next one in the ring that is still open:
//! a tab closed meanwhile is skipped); Esc, any other key, a click, or the window losing the
//! keyboard (the app going to the back) cancels. `Switcher::input` answers what the window must
//! do (`Do`): watch the keys, start the timer, show, redraw or hide the panel, select a tab. A tab
//! is selected only by `Do::Select`, at the commit (R1: passing over a tab makes no web view).
//!
//! **At rest** nothing of it exists: no monitor, no timer, no panel window, no observer. A switch
//! makes the key monitor (removed at its end), one 150 ms timer (dropped at its end) and an
//! observer of the window's activation (dropped at its end); the panel's window is made when it
//! first shows and closed at the end. With `tab_switching` off the keys are not bound and nothing
//! here is reached.
//!
//! A ⌃Tab whose ⌃ was let go before the switch started (the action runs at the end of GPUI's turn)
//! commits at once: the keyboard's state says so (`key_watch::control_down`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use crate::platform::sys::key_watch::{self, WatchedKey};
use crate::platform::sys::{Overlay, trampoline};
use emblem_domain::tabs::recent_ring;
use emblem_primitives::TabId;
use gpui::{
    AnyElement, App, AsyncWindowContext, Bounds, Context, Entity, FontWeight, IntoElement, Pixels,
    Render, Subscription, Task, WeakEntity, Window, div, img, point, prelude::*, px, size,
};
use serde_json::json;

use crate::app::{Browser, with_browser};
use crate::ui::page_slot::SharedHost;
use crate::ui::tab_row::{self, IconImages};
use crate::ui::theme::Theme;
use crate::ui::window::WindowView;
use crate::wiring::log;

/// How many tabs the ring holds (Search's 10).
pub const RING_CAP: usize = 10;

/// How long ⌃ must be held before the panel shows: a quick tap switches with no panel.
pub const PANEL_DELAY: Duration = Duration::from_millis(150);

/// The tabs a switch walks (`recent_ring`), and whether the first is the selected tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ring {
    pub tabs: Vec<TabId>,
    pub from_selected: bool,
}

/// A switch in progress: the ring, the tab pointed at, whether the panel shows, and whether the
/// ring's first tab is the selected one (then it is never selected again).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    ring: Vec<TabId>,
    at: usize,
    shown: bool,
    from_selected: bool,
}

impl Switch {
    /// A switch over `ring`, pointing at the first tab after the selected one (`ring[1]`), or at
    /// the last with `back`. `None` when there is nothing to switch to: a ring of the selected tab
    /// alone, or none. With nothing selected (`from_selected` false) the first tab, the newest, is
    /// one to switch to: the switch points at it, and a ring of one is enough.
    pub fn start(ring: Ring, back: bool) -> Option<Switch> {
        let Ring {
            tabs: ring,
            from_selected,
        } = ring;
        let first = usize::from(from_selected);
        if ring.len() <= first {
            return None;
        }
        let at = if back { ring.len() - 1 } else { first };
        Some(Switch {
            ring,
            at,
            shown: false,
            from_selected,
        })
    }

    /// One step on (or back), wrapping at the ends of the ring.
    pub fn step(&mut self, back: bool) {
        let n = self.ring.len();
        self.at = if back {
            (self.at + n - 1) % n
        } else {
            (self.at + 1) % n
        };
    }

    /// The panel is showing from now on.
    pub fn show(&mut self) {
        self.shown = true;
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    pub fn ring(&self) -> &[TabId] {
        &self.ring
    }

    pub fn at(&self) -> usize {
        self.at
    }

    /// The tab to select as ⌃ is let go: the one pointed at, or, if it closed meanwhile, the next
    /// in the ring that is still open (`is_open`). `None` when that comes round to the first
    /// (the tab that was selected: nothing changes; with nothing selected the first is a tab
    /// like the others) or nothing is left.
    pub fn commit(self, is_open: impl Fn(TabId) -> bool) -> Option<TabId> {
        let n = self.ring.len();
        (self.at..n)
            .take_while(|i| !(self.from_selected && *i == 0))
            .filter_map(|i| self.ring.get(i).copied())
            .find(|id| is_open(*id))
    }

    /// The switch ends with nothing selected.
    pub fn cancel(self) {}
}

/// What reaches the switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// ⌃Tab (`back`: ⌃⇧Tab) as GPUI's action: the first press starts a switch.
    Press { back: bool },
    /// A key the monitor saw during a switch.
    Key(WatchedKey),
    /// The 150 ms timer fired.
    Timer,
    /// The window lost the keyboard (the app went to the back, another window came forward).
    FocusLost,
}

/// What the window must do for an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    /// Install the key monitor (`key_watch::start`).
    Watch,
    /// Remove it (`key_watch::stop`).
    Unwatch,
    /// Start the one-shot 150 ms timer.
    Timer,
    /// Show the panel (make its window).
    Show,
    /// The pointed tab changed: redraw the shown panel.
    Redraw,
    /// Close the panel.
    Hide,
    /// Select this tab (`tab.select`): the commit.
    Select(TabId),
}

/// Does the monitor swallow `key` (it reaches neither the page nor GPUI)? The switcher's own
/// keys; ⌃ let go and any other key go on (the other key also ends the switch).
pub fn takes(key: WatchedKey) -> bool {
    matches!(
        key,
        WatchedKey::Tab { .. } | WatchedKey::Up | WatchedKey::Down | WatchedKey::Escape
    )
}

/// The switcher's state: a switch, or none at rest.
#[derive(Debug, Default)]
pub struct Switcher {
    switch: Option<Switch>,
}

impl Switcher {
    pub fn running(&self) -> Option<&Switch> {
        self.switch.as_ref()
    }

    /// What `input` does. `ring` is asked only when a press starts a switch; `control_down` is
    /// the keyboard's ⌃ then; `is_open` says which tabs are still in the strip at a commit.
    pub fn input(
        &mut self,
        input: Input,
        ring: impl FnOnce() -> Ring,
        control_down: bool,
        is_open: impl Fn(TabId) -> bool,
    ) -> Vec<Do> {
        match (input, self.switch.as_mut()) {
            (Input::Press { back }, None) => {
                let Some(switch) = Switch::start(ring(), back) else {
                    return Vec::new();
                };
                if !control_down {
                    // ⌃ already up: a tap, done before the monitor could see the release.
                    return switch.commit(is_open).map(Do::Select).into_iter().collect();
                }
                self.switch = Some(switch);
                vec![Do::Watch, Do::Timer]
            }
            (Input::Press { back }, Some(switch))
            | (Input::Key(WatchedKey::Tab { back }), Some(switch)) => Self::walk(switch, back),
            (Input::Key(WatchedKey::Up), Some(switch)) => Self::walk(switch, true),
            (Input::Key(WatchedKey::Down), Some(switch)) => Self::walk(switch, false),
            (Input::Timer, Some(switch)) if !switch.shown() => {
                switch.show();
                vec![Do::Show]
            }
            (Input::Key(WatchedKey::ControlUp), Some(_)) => {
                let Some(switch) = self.switch.take() else {
                    return Vec::new();
                };
                let mut out = Self::ending(&switch);
                out.extend(switch.commit(is_open).map(Do::Select));
                out
            }
            (Input::Key(WatchedKey::Escape | WatchedKey::Other) | Input::FocusLost, Some(_)) => {
                let Some(switch) = self.switch.take() else {
                    return Vec::new();
                };
                let out = Self::ending(&switch);
                switch.cancel();
                out
            }
            // A key or a timer after the end (queued before it): nothing.
            (Input::Key(_) | Input::Timer | Input::FocusLost, _) => Vec::new(),
        }
    }

    /// A step: the panel shows at once from the second press on (as in Search), else redraws.
    fn walk(switch: &mut Switch, back: bool) -> Vec<Do> {
        switch.step(back);
        if switch.shown() {
            vec![Do::Redraw]
        } else {
            switch.show();
            vec![Do::Show]
        }
    }

    /// What every end does: the monitor goes, and the panel if it showed.
    fn ending(switch: &Switch) -> Vec<Do> {
        let mut out = vec![Do::Unwatch];
        if switch.shown() {
            out.push(Do::Hide);
        }
        out
    }
}

/// What follows `Do::Watch` in an answer (`rest`): as it was when the monitor was installed
/// (`watched`). Without one the release of ⌃ can never be seen, so the switch ends at once as a
/// tap would (the pointed tab is selected), and the rest (the panel's timer) is dropped.
pub fn after_watch(
    machine: &mut Switcher,
    watched: bool,
    rest: Vec<Do>,
    is_open: impl Fn(TabId) -> bool,
) -> Vec<Do> {
    if watched {
        return rest;
    }
    machine.input(
        Input::Key(WatchedKey::ControlUp),
        || Ring {
            tabs: Vec::new(),
            from_selected: true,
        },
        true,
        is_open,
    )
}

// ---- the window's part ------------------------------------------------------------------------

/// The panel: the ring's tabs, a row each (icon and label), the pointed one highlighted. The root
/// view of an `Overlay` over the page, made when it first shows and closed at the end.
pub struct SwitcherPanel {
    browser: Entity<Browser>,
    icons: Rc<RefCell<IconImages>>,
    ring: Vec<TabId>,
    at: usize,
}

type PanelOverlay = Overlay<SwitcherPanel>;

/// The panel's width, a row's height and the padding around the rows, in points.
const PANEL_W: f32 = 340.;
const ROW_H: f32 = 30.;
const PAD: f32 = 8.;
const ICON: f32 = 16.;

/// Where the panel goes in a window of `window` size with `rows` rows: centred across, a third of
/// the way down, inside the window.
pub fn panel_bounds(window: (f32, f32), rows: usize) -> Bounds<Pixels> {
    let rows = u16::try_from(rows).unwrap_or(u16::MAX);
    let height = f32::from(rows) * ROW_H + 2. * PAD;
    let width = PANEL_W.min(window.0);
    let left = ((window.0 - width) / 2.).max(0.);
    let top = ((window.1 - height) / 3.).max(0.);
    Bounds::new(point(px(left), px(top)), size(px(width), px(height)))
}

impl Render for SwitcherPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let state = self.browser.read(cx).state();
        let mut icons = self.icons.borrow_mut();
        let rows: Vec<AnyElement> = self
            .ring
            .iter()
            .enumerate()
            .filter_map(|(n, id)| {
                let tab = state.strip.get(*id)?;
                let label = if tab.label().trim().is_empty() {
                    "New Tab".to_owned()
                } else {
                    tab.label().to_owned()
                };
                let icon: AnyElement = match icons.of(state, tab) {
                    Some(image) => img(image).size(px(ICON)).flex_none().into_any_element(),
                    None => tab_row::stand_tile(
                        tab_row::stand_in(tab),
                        ICON,
                        ICON / 2.,
                        false,
                        theme.tile.into(),
                        (theme.ink, theme.ink_dim),
                    ),
                };
                let row = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(ROW_H))
                    .px(px(10.))
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .text_color(theme.ink)
                    .child(icon)
                    .child(div().flex_1().min_w_0().truncate().child(label));
                Some(
                    if n == self.at {
                        row.bg(theme.panel_chosen).font_weight(FontWeight::MEDIUM)
                    } else {
                        row
                    }
                    .into_any_element(),
                )
            })
            .collect();
        div()
            .size_full()
            .p(px(PAD))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.rule)
            .bg(theme.panel)
            .flex()
            .flex_col()
            .children(rows)
    }
}

/// What the window keeps of the switcher: the machine, and while a switch runs its timer, its
/// activation observer and its panel. Empty at rest.
#[derive(Default)]
pub struct SwitcherHost {
    machine: Switcher,
    timer: Option<Task<()>>,
    activation: Option<Subscription>,
    panel: Option<PanelOverlay>,
}

impl SwitcherHost {
    /// Is a switch running?
    pub fn running(&self) -> bool {
        self.machine.running().is_some()
    }

    /// The window's view is going: a switch in progress ends with nothing selected (its monitor,
    /// timer, observer and panel go), so no key is swallowed for a window that is gone.
    pub fn release(&mut self, cx: &mut App) {
        if self.machine.switch.take().is_some() {
            key_watch::stop();
        }
        self.timer = None;
        self.activation = None;
        if let Some(panel) = self.panel.take() {
            panel.close(cx);
        }
    }
}

impl Drop for SwitcherHost {
    /// The backstop of `release`: a host dropped mid-switch removes its monitor.
    fn drop(&mut self) {
        if self.machine.switch.take().is_some() {
            key_watch::stop();
        }
    }
}

/// What of the window the switcher uses: the browser, the native view (the panel is a child
/// window of it) and the site icons.
pub struct Parts<'a> {
    pub browser: &'a Entity<Browser>,
    pub native: &'a SharedHost,
    pub icons: &'a Rc<RefCell<IconImages>>,
}

/// ⌃Tab (`back`: ⌃⇧Tab): starts a switch, or steps the one in progress.
pub fn step(
    host: &mut SwitcherHost,
    parts: Parts<'_>,
    back: bool,
    window: &mut Window,
    cx: &mut Context<WindowView>,
) {
    input(host, parts, Input::Press { back }, window, cx);
}

/// Hands `input` to the machine and does what it answers.
pub fn input(
    host: &mut SwitcherHost,
    parts: Parts<'_>,
    input: Input,
    window: &mut Window,
    cx: &mut Context<WindowView>,
) {
    let browser = parts.browser;
    let starting = matches!(input, Input::Press { .. }) && !host.running();
    let todo = {
        let state = browser.read(cx).state();
        host.machine.input(
            input,
            || Ring {
                tabs: recent_ring(&state.strip, RING_CAP),
                from_selected: state.strip.selected_tab().is_some(),
            },
            !starting || key_watch::control_down(),
            |id| state.strip.get(id).is_some(),
        )
    };
    let mut todo: VecDeque<Do> = todo.into();
    while let Some(what) = todo.pop_front() {
        match what {
            Do::Watch => {
                let watched = watch(host, window, cx);
                if !watched {
                    let rest = todo.drain(..).collect();
                    let state = browser.read(cx).state();
                    todo = after_watch(&mut host.machine, watched, rest, |id| {
                        state.strip.get(id).is_some()
                    })
                    .into();
                }
            }
            Do::Unwatch => {
                key_watch::stop();
                host.timer = None;
                host.activation = None;
                log(&format!(
                    "switcher: ended; key monitor live: {}",
                    key_watch::is_live()
                ));
            }
            Do::Timer => {
                let executor = cx.background_executor().clone();
                host.timer = Some(cx.spawn_in(
                    window,
                    async move |this: WeakEntity<WindowView>, cx: &mut AsyncWindowContext| {
                        executor.timer(PANEL_DELAY).await;
                        let _gone = this.update_in(cx, |view, window, cx| {
                            trampoline::guard(|| view.switcher_input(Input::Timer, window, cx));
                        });
                    },
                ));
            }
            Do::Show => show(host, &parts, window, cx),
            Do::Redraw => redraw(host, cx),
            Do::Hide => {
                if let Some(panel) = host.panel.take() {
                    panel.hide();
                    cx.defer(move |cx| panel.close(cx));
                }
            }
            Do::Select(id) => {
                with_browser(browser, cx, |b, cx| {
                    b.ui("tab.select", json!({ "id": id.0 }), cx);
                });
            }
        }
    }
}

/// The key monitor for this switch, and the observer that cancels it when the window loses the
/// keyboard. The monitor's callback only answers whether it takes the key and hands the key to the
/// window in a task (it runs inside AppKit's dispatch of the event). Once the view is gone it
/// takes no key and removes the monitor. `false` when no monitor could be installed.
fn watch(host: &mut SwitcherHost, window: &mut Window, cx: &mut Context<WindowView>) -> bool {
    let view = cx.weak_entity();
    let async_window = window.to_async(cx);
    let started = key_watch::start(Box::new(move |key| {
        if view.upgrade().is_none() {
            // The window is gone (its `release` should have stopped this): let every key
            // through. A stop from inside the call is safe (`key_watch` keeps the handler).
            key_watch::stop();
            return false;
        }
        let view = view.clone();
        async_window
            .spawn(async move |cx: &mut AsyncWindowContext| {
                let _gone = view.update_in(cx, |view, window, cx| {
                    trampoline::guard(|| view.switcher_input(Input::Key(key), window, cx));
                });
            })
            .detach();
        takes(key)
    }));
    if !started {
        log("switcher: no key monitor: the switch ends at once");
        return false;
    }
    host.activation = Some(cx.observe_window_activation(window, |view, window, cx| {
        trampoline::guard(|| {
            if !window.is_window_active() {
                view.switcher_input(Input::FocusLost, window, cx);
            }
        });
    }));
    true
}

/// The panel, made now, over the page.
fn show(
    host: &mut SwitcherHost,
    parts: &Parts<'_>,
    window: &mut Window,
    cx: &mut Context<WindowView>,
) {
    let Some(switch) = host.machine.running() else {
        return;
    };
    let (ring, at) = (switch.ring().to_vec(), switch.at());
    let viewport = window.viewport_size();
    let rect = panel_bounds(
        (f32::from(viewport.width), f32::from(viewport.height)),
        ring.len(),
    );
    if host.panel.is_none() {
        let opened = {
            let Ok(native) = parts.native.try_borrow() else {
                return;
            };
            let Some(native) = native.as_ref() else {
                return;
            };
            let panel = SwitcherPanel {
                browser: parts.browser.clone(),
                icons: parts.icons.clone(),
                ring,
                at,
            };
            Overlay::open(cx, native, move |window, cx| {
                crate::ui::window::limit_drawables(window);
                cx.new(|_| panel)
            })
        };
        match opened {
            Ok(panel) => host.panel = Some(panel),
            Err(e) => {
                log(&format!("switcher: no panel: {e}"));
                return;
            }
        }
    }
    let Some(panel) = host.panel.as_ref() else {
        return;
    };
    panel.show_at(rect);
    let handle = panel.handle();
    // Told its size and redrawn: the resize came from outside a frame.
    let _gone = handle.update(cx, |_, window, cx| {
        window.bounds_changed(cx);
        window.refresh();
    });
}

/// The shown panel points at the switch's tab now.
fn redraw(host: &mut SwitcherHost, cx: &mut App) {
    let (Some(switch), Some(panel)) = (host.machine.running(), host.panel.as_ref()) else {
        return;
    };
    let at = switch.at();
    let _gone = panel.handle().update(cx, |panel, _, cx| {
        panel.at = at;
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: u64) -> Vec<TabId> {
        (1..=n).map(TabId).collect()
    }

    /// The ring 1..=n with 1 the selected tab.
    fn ring(n: u64) -> Ring {
        Ring {
            tabs: ids(n),
            from_selected: true,
        }
    }

    /// The ring 1..=n of a strip with nothing selected: 1 is the newest, not the selected tab.
    fn unselected(n: u64) -> Ring {
        Ring {
            tabs: ids(n),
            from_selected: false,
        }
    }

    /// Runs `inputs` through a switcher over the ring 1..=n (1 selected), ⌃ held, tabs open unless
    /// in `closed`; every answer in order.
    fn run(n: u64, inputs: &[Input], closed: &[u64]) -> Vec<Do> {
        let mut s = Switcher::default();
        let mut out = Vec::new();
        for i in inputs {
            out.extend(s.input(*i, || ring(n), true, |id| !closed.contains(&id.0)));
        }
        out
    }

    const PRESS: Input = Input::Press { back: false };
    const BACK: Input = Input::Press { back: true };
    const UP: Input = Input::Key(WatchedKey::ControlUp);
    const TAB: Input = Input::Key(WatchedKey::Tab { back: false });

    #[test]
    fn a_tap_commits_the_previous_tab_without_a_panel() {
        assert_eq!(
            run(4, &[PRESS, UP], &[]),
            [Do::Watch, Do::Timer, Do::Unwatch, Do::Select(TabId(2))]
        );
        // ⌃ let go before the switch began: the same tab, with no monitor at all.
        let mut s = Switcher::default();
        assert_eq!(
            s.input(PRESS, || ring(4), false, |_| true),
            [Do::Select(TabId(2))]
        );
        assert!(s.running().is_none());
    }

    #[test]
    fn tab_tab_commits_the_third_and_shows_the_panel_at_the_second_press() {
        assert_eq!(
            run(4, &[PRESS, TAB, UP], &[]),
            [
                Do::Watch,
                Do::Timer,
                Do::Show,
                Do::Unwatch,
                Do::Hide,
                Do::Select(TabId(3))
            ]
        );
        // A second ⌃Tab as GPUI's action (no monitor yet) is a step too.
        assert_eq!(
            run(4, &[PRESS, PRESS, UP], &[]).last(),
            Some(&Do::Select(TabId(3)))
        );
    }

    #[test]
    fn shift_starts_at_the_last_and_the_ring_wraps() {
        assert_eq!(run(4, &[BACK, UP], &[]).last(), Some(&Do::Select(TabId(4))));
        // Back from the last: 3. On from the last: round to the first (the selected tab), then 2.
        assert_eq!(
            run(4, &[BACK, Input::Key(WatchedKey::Up), UP], &[]).last(),
            Some(&Do::Select(TabId(3)))
        );
        let mut sw = Switch::start(ring(3), true).unwrap();
        sw.step(false);
        assert_eq!(sw.at(), 0);
        sw.step(false);
        assert_eq!(sw.at(), 1);
        sw.step(true);
        sw.step(true);
        assert_eq!(sw.at(), 2, "back past the first wraps to the last");
        // Pointing at the selected tab when ⌃ goes: nothing to select.
        assert_eq!(
            run(3, &[PRESS, TAB, TAB, UP], &[]),
            [
                Do::Watch,
                Do::Timer,
                Do::Show,
                Do::Redraw,
                Do::Unwatch,
                Do::Hide
            ]
        );
    }

    #[test]
    fn escape_another_key_and_focus_loss_select_nothing() {
        for end in [
            Input::Key(WatchedKey::Escape),
            Input::Key(WatchedKey::Other),
            Input::FocusLost,
        ] {
            let out = run(4, &[PRESS, TAB, end], &[]);
            assert_eq!(
                out,
                [Do::Watch, Do::Timer, Do::Show, Do::Unwatch, Do::Hide],
                "{end:?}"
            );
            // A key queued before the end changes nothing after it.
            assert_eq!(run(4, &[PRESS, end, UP, TAB, Input::Timer], &[]).len(), 3);
        }
    }

    #[test]
    fn a_tab_closed_meanwhile_is_skipped_at_the_commit() {
        assert_eq!(
            run(4, &[PRESS, UP], &[2]).last(),
            Some(&Do::Select(TabId(3)))
        );
        // Every other tab gone: nothing.
        assert_eq!(
            run(4, &[PRESS, UP], &[2, 3, 4]),
            [Do::Watch, Do::Timer, Do::Unwatch]
        );
        // The pass does not come round to the selected tab.
        assert_eq!(
            Switch::start(ring(3), true).unwrap().commit(|id| id.0 != 3),
            None
        );
    }

    #[test]
    fn nothing_is_selected_before_the_commit_and_the_monitor_lives_only_during_a_switch() {
        let mut s = Switcher::default();
        let mut live = false;
        let mut selected = Vec::new();
        let script = [
            PRESS,
            TAB,
            Input::Timer,
            BACK,
            Input::Key(WatchedKey::Down),
            UP,
        ];
        for (n, i) in script.iter().enumerate() {
            for what in s.input(*i, || ring(5), true, |_| true) {
                match what {
                    Do::Watch => {
                        assert!(!live, "one monitor at a time");
                        live = true;
                    }
                    Do::Unwatch => live = false,
                    Do::Select(id) => selected.push((n, id)),
                    _ => {}
                }
            }
            let last = n == script.len() - 1;
            assert_eq!(live, !last, "after input {n}");
            assert_eq!(selected.is_empty(), !last, "after input {n}");
        }
        assert_eq!(selected, [(script.len() - 1, TabId(3))]);
        // The timer that fires once the panel already shows does nothing.
        assert_eq!(run(4, &[PRESS, TAB, Input::Timer], &[])[2..], [Do::Show]);
        // The timer of a switch still held shows the panel.
        assert_eq!(run(4, &[PRESS, Input::Timer], &[])[2..], [Do::Show]);
    }

    #[test]
    fn one_tab_starts_nothing() {
        assert!(run(1, &[PRESS, TAB, UP], &[]).is_empty());
        assert!(run(0, &[PRESS], &[]).is_empty());
    }

    #[test]
    fn the_monitor_takes_the_switchers_keys_and_lets_the_others_through() {
        assert!(takes(WatchedKey::Tab { back: true }));
        assert!(takes(WatchedKey::Escape));
        assert!(takes(WatchedKey::Up) && takes(WatchedKey::Down));
        assert!(!takes(WatchedKey::ControlUp));
        assert!(!takes(WatchedKey::Other));
    }

    #[test]
    fn the_panel_is_centred_a_third_down_inside_the_window() {
        let b = panel_bounds((1000., 700.), 4);
        assert_eq!(f32::from(b.size.width), PANEL_W);
        assert_eq!(f32::from(b.origin.x), (1000. - PANEL_W) / 2.);
        let h = 4. * ROW_H + 2. * PAD;
        assert_eq!(f32::from(b.size.height), h);
        assert_eq!(f32::from(b.origin.y), (700. - h) / 3.);
        let narrow = panel_bounds((200., 100.), 10);
        assert_eq!(f32::from(narrow.size.width), 200.);
        assert_eq!(f32::from(narrow.origin.x), 0.);
        assert_eq!(f32::from(narrow.origin.y), 0.);
    }

    #[test]
    fn only_the_commit_selects_a_tab() {
        // The window's code runs `tab.select` in one place: `Do::Select`.
        let source = include_str!("switcher.rs");
        let source = &source[..source.find("#[cfg(test)]").unwrap()];
        assert_eq!(source.matches("\"tab.select\"").count(), 1);
        let at = source.find("\"tab.select\"").unwrap();
        let before = &source[..at];
        assert_eq!(before.rfind("Do::"), before.rfind("Do::Select(id) =>"));
    }

    #[test]
    fn with_nothing_selected_the_newest_tab_is_reachable() {
        // L5: `recent_ring` puts the newest tab first when nothing is selected; it is a tab to
        // switch to, not the one to stay on.
        let mut s = Switcher::default();
        let out = s.input(PRESS, || unselected(3), true, |_| true);
        assert_eq!(out, [Do::Watch, Do::Timer]);
        assert_eq!(
            s.input(UP, || unselected(3), true, |_| true).last(),
            Some(&Do::Select(TabId(1)))
        );
        // A tap with ⌃ already up: the newest, at once.
        let mut s = Switcher::default();
        assert_eq!(
            s.input(PRESS, || unselected(3), false, |_| true),
            [Do::Select(TabId(1))]
        );
        // One tab, none selected: ⌃Tab selects it.
        let mut s = Switcher::default();
        assert_eq!(
            s.input(PRESS, || unselected(1), false, |_| true),
            [Do::Select(TabId(1))]
        );
        // Back starts at the last; on from the last comes round to the newest, and selects it.
        let mut sw = Switch::start(unselected(3), true).unwrap();
        assert_eq!(sw.at(), 2);
        sw.step(false);
        assert_eq!(sw.at(), 0);
        assert_eq!(sw.commit(|_| true), Some(TabId(1)));
        // With a selected tab the first is still never selected.
        assert!(Switch::start(ring(1), false).is_none());
        assert!(Switch::start(unselected(0), false).is_none());
    }

    #[test]
    fn with_no_key_monitor_the_switch_ends_at_once_as_a_tap() {
        // L2: AppKit gave no monitor, so the release can never be seen: the switch commits now
        // and the panel's timer never starts.
        let mut s = Switcher::default();
        let todo = s.input(PRESS, || ring(4), true, |_| true);
        assert_eq!(todo, [Do::Watch, Do::Timer]);
        let rest = todo[1..].to_vec();
        assert_eq!(
            after_watch(&mut s, false, rest.clone(), |_| true),
            [Do::Unwatch, Do::Select(TabId(2))]
        );
        assert!(s.running().is_none());
        // With a monitor the rest goes on as it was.
        let mut s = Switcher::default();
        let _start = s.input(PRESS, || ring(4), true, |_| true);
        assert_eq!(after_watch(&mut s, true, rest, |_| true), [Do::Timer]);
        assert!(s.running().is_some());
    }

    #[test]
    fn a_missed_release_lets_the_next_key_through_and_ends_the_switch() {
        // M1: ⌃ let go inside a menu's tracking loop. The monitor's next key-down has no ⌃
        // (`key_watch` names it `Other`), and the beginning of the menu's tracking is `Other`
        // too: the switch ends, the key is not swallowed.
        let out = run(4, &[PRESS, TAB, Input::Key(WatchedKey::Other)], &[]);
        assert_eq!(out, [Do::Watch, Do::Timer, Do::Show, Do::Unwatch, Do::Hide]);
        assert!(!takes(WatchedKey::Other));
    }

    #[test]
    fn a_window_that_goes_mid_switch_takes_its_key_monitor_with_it() {
        // L1: the window's release ends the switch, a dropped host removes the monitor, and the
        // callback of a view that is gone takes no key and removes the monitor.
        let window = include_str!("window.rs");
        let release = &window[window.find("cx.on_release(").unwrap()..];
        let release = &release[..release.find("}),").unwrap()];
        assert!(release.contains("this.switcher.release(cx);"), "{release}");
        let source = include_str!("switcher.rs");
        let source = &source[..source.find("#[cfg(test)]").unwrap()];
        let body = |from: &str, to: &str| {
            let at = &source[source.find(from).unwrap()..];
            at[..at.find(to).unwrap()].to_owned()
        };
        assert!(body("pub fn release(", "\n    }\n").contains("key_watch::stop();"));
        assert!(body("impl Drop for SwitcherHost", "\n}\n").contains("key_watch::stop();"));
        let gone = body("fn watch(", "let view = view.clone();");
        assert!(gone.contains("view.upgrade().is_none()"), "{gone}");
        assert!(gone.contains("key_watch::stop();") && gone.contains("return false;"));
    }
}
