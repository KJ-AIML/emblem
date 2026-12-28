//! Several browser windows (#29) over one `BrowserState`.
//!
//! **The swap model**, one level above the spaces' (`BrowserState::parked`). `strip`, `parked` and
//! `spaces.current()` are the FRONT window's: its tabs, its other spaces' tabs and the space it shows.
//! Every other window is a `BackWindow` that holds the same things. The two trade places when the
//! person goes to another window (`Event::WindowFocused`), so everything that means "this window"
//! (a key, a menu, a command that names no tab) reads the fields it always did.
//!
//! Two things reach a window that is not in front, and neither changes which one is:
//! - an event about a tab of it (`BrowserState::apply` applies it there: `Event::strip_tab`);
//! - a command about a tab of it (the engine runs it there: `BrowserState::act_for`), a page's own
//!   report included.
//!
//! The list of spaces, the history, the bookmarks, the downloads, the settings and the profile are
//! shared by every window. A window's tabs, its current space, its sidebar fold and its frame are its
//! own. Two windows may show the same space, each with tabs of its own in it.
//!
//! What is saved: every open window, in the one session document (`SessionDoc::capture_all`). The
//! window that has been open the longest is the document's top level, so a build that knows one
//! window reads a real one.

use std::collections::BTreeMap;

use emblem_primitives::{SpaceId, TabId, WindowId};
use serde::{Deserialize, Serialize};

use crate::session::SessionWindow;
use crate::state::BrowserState;
use crate::tabs::{Life, Strip};

/// How many windows can be open at once.
pub const MAX_WINDOWS: usize = 8;

/// How many closed windows are kept for `window.reopen`, this run only.
pub const CLOSED_WINDOWS_CAP: usize = 10;

/// Where a window is on the screens, in points, as the window system gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowFrame {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowFrame {
    /// Is it a size a window can have? A frame that is not is no frame: the window opens where a new
    /// one would. Whether it still fits a screen is the app's to say.
    pub fn sane(&self) -> bool {
        (400..=10_000).contains(&self.width) && (300..=10_000).contains(&self.height)
    }
}

/// A window that is not in front: what `BrowserState` holds of the front one in its own fields.
#[derive(Debug, Clone, Default)]
pub struct BackWindow {
    /// The space it shows, whose tabs are `strip`.
    pub space: Option<SpaceId>,
    pub strip: Strip,
    /// Its tabs in the other spaces.
    pub parked: BTreeMap<SpaceId, Strip>,
    pub frame: Option<WindowFrame>,
    /// Its sidebar is folded away (`BrowserState::sidebar_folded`).
    pub folded: bool,
}

/// One window, in front or not, as `BrowserState::window_views` gives it.
#[derive(Debug, Clone, Copy)]
pub struct WindowView<'a> {
    pub id: WindowId,
    pub space: SpaceId,
    pub strip: &'a Strip,
    pub parked: &'a BTreeMap<SpaceId, Strip>,
    pub frame: Option<WindowFrame>,
}

/// The windows of the browser (`BrowserState::windows`).
#[derive(Debug, Clone)]
pub struct Windows {
    /// The window the state's own fields belong to now.
    current: WindowId,
    /// While the engine works for another window (`BrowserState::act_for`): the one in front of the
    /// person, which has not changed.
    front: Option<WindowId>,
    /// The current window's frame.
    frame: Option<WindowFrame>,
    /// The windows that are not `current`.
    back: BTreeMap<WindowId, BackWindow>,
    /// The windows closed this run, the newest last (`window.reopen`). No private tab is in one.
    closed: Vec<SessionWindow>,
    /// Saved windows that are not open (the `several_windows` flag is off, or there were more than
    /// `MAX_WINDOWS`): written back whole with every session, so turning the flag off loses no tab.
    dormant: Vec<SessionWindow>,
    /// The app can show more than one window. The app sets it before the engine starts.
    pub host: bool,
}

impl Windows {
    /// One window, `id`.
    pub fn new(id: WindowId) -> Windows {
        Windows {
            current: id,
            front: None,
            frame: None,
            back: BTreeMap::new(),
            closed: Vec::new(),
            dormant: Vec::new(),
            host: false,
        }
    }

    /// The window the person has in front.
    pub fn front(&self) -> WindowId {
        self.front.unwrap_or(self.current)
    }

    /// The state's own fields are those of a window behind now (`BrowserState::act_for`).
    pub fn acting(&self) -> bool {
        self.front.is_some_and(|front| front != self.current)
    }

    /// The window the state's own fields belong to: the front one, but while a command runs for
    /// another (`BrowserState::act_for`).
    pub fn current(&self) -> WindowId {
        self.current
    }

    /// Is there more than one?
    pub fn several(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn count(&self) -> usize {
        self.back.len() + 1
    }

    pub fn contains(&self, id: WindowId) -> bool {
        id == self.current || self.back.contains_key(&id)
    }

    /// The windows that are not `current`, by id.
    pub fn back(&self) -> &BTreeMap<WindowId, BackWindow> {
        &self.back
    }

    /// The closed window `window.reopen` brings back: the last one.
    pub fn last_closed(&self) -> Option<&SessionWindow> {
        self.closed.last()
    }

    /// The saved windows that are not open.
    pub fn dormant(&self) -> &[SessionWindow] {
        &self.dormant
    }

    /// `Windows` for the same app after a profile switch: one window, where it was. The tabs, and the
    /// saved and closed windows, were the other profile's.
    pub fn emptied(self) -> Windows {
        Windows {
            frame: self.frame,
            host: self.host,
            ..Windows::new(self.current)
        }
    }

    pub(crate) fn back_mut(&mut self) -> &mut BTreeMap<WindowId, BackWindow> {
        &mut self.back
    }

    pub(crate) fn forget_closed(&mut self) {
        self.closed.clear();
    }

    pub(crate) fn take_closed(&mut self) {
        self.closed.pop();
    }

    pub(crate) fn set_dormant(&mut self, dormant: Vec<SessionWindow>) {
        self.dormant = dormant;
    }
}

impl BrowserState {
    /// Every window, the longest open first (ids only grow).
    pub fn window_views(&self) -> Vec<WindowView<'_>> {
        let mut views = vec![WindowView {
            id: self.windows.current,
            space: self.spaces.current(),
            strip: &self.strip,
            parked: &self.parked,
            frame: self.windows.frame,
        }];
        views.extend(self.windows.back.iter().map(|(id, w)| WindowView {
            id: *id,
            space: w.space.unwrap_or(SpaceId::FIRST),
            strip: &w.strip,
            parked: &w.parked,
            frame: w.frame,
        }));
        views.sort_by_key(|v| v.id);
        views
    }

    /// The window `id`, if it is open.
    pub fn window_view(&self, id: WindowId) -> Option<WindowView<'_>> {
        self.window_views().into_iter().find(|v| v.id == id)
    }

    /// The window that holds the open tab `tab`, in the space it shows or in another.
    pub fn window_of(&self, tab: TabId) -> Option<WindowId> {
        let mine = std::iter::once(&self.strip).chain(self.parked.values());
        if mine.into_iter().any(|s| s.get(tab).is_some()) {
            return Some(self.windows.current);
        }
        self.windows
            .back
            .iter()
            .find(|(_, w)| {
                std::iter::once(&w.strip)
                    .chain(w.parked.values())
                    .any(|s| s.get(tab).is_some())
            })
            .map(|(id, _)| *id)
    }

    /// Every strip of every window: the current window's first (its space's, then the parked ones by
    /// space id), then the others' the same way, by window id.
    pub fn strips(&self) -> impl Iterator<Item = &Strip> {
        std::iter::once(&self.strip)
            .chain(self.parked.values())
            .chain(
                self.windows
                    .back
                    .values()
                    .flat_map(|w| std::iter::once(&w.strip).chain(w.parked.values())),
            )
    }

    /// `strips`, to change them.
    pub fn strips_mut(&mut self) -> impl Iterator<Item = &mut Strip> {
        std::iter::once(&mut self.strip)
            .chain(self.parked.values_mut())
            .chain(
                self.windows
                    .back
                    .values_mut()
                    .flat_map(|w| std::iter::once(&mut w.strip).chain(w.parked.values_mut())),
            )
    }

    /// The state's own fields become the window `id`'s, and the window they were is a back one.
    /// False (and nothing changes) when `id` is not a back window.
    pub(crate) fn swap_window(&mut self, id: WindowId) -> bool {
        let Some(next) = self.windows.back.remove(&id) else {
            return false;
        };
        let left = BackWindow {
            space: Some(self.spaces.current()),
            strip: std::mem::replace(&mut self.strip, next.strip),
            parked: std::mem::replace(&mut self.parked, next.parked),
            frame: std::mem::replace(&mut self.windows.frame, next.frame),
            folded: std::mem::replace(&mut self.sidebar_folded, next.folded),
        };
        let before = std::mem::replace(&mut self.windows.current, id);
        self.windows.back.insert(before, left);
        self.spaces
            .set_current(next.space.unwrap_or(SpaceId::FIRST));
        true
    }

    /// The engine works for the window `id` until `stop_acting`: the state's own fields are that
    /// window's, and the window in front of the person (`Windows::front`) stays what it is. False, and
    /// nothing changes, when `id` is the current window or none.
    pub fn act_for(&mut self, id: WindowId) -> bool {
        let front = self.windows.front();
        let swapped = self.swap_window(id);
        if swapped {
            self.windows.front = Some(front);
        }
        swapped
    }

    /// Ends one `act_for` of several: the state's own fields are `before`'s again, the window they
    /// were when that one began (the front one, or the one an outer `act_for` works for).
    pub fn act_back(&mut self, before: WindowId) {
        if before == self.windows.front() {
            self.stop_acting();
        } else {
            self.act_for(before);
        }
    }

    /// Ends `act_for`: the state's own fields are the front window's again.
    pub fn stop_acting(&mut self) {
        if let Some(front) = self.windows.front.take() {
            self.swap_window(front);
        }
    }

    /// The person went to the window `id` (`Event::WindowFocused`). No tab's life changes: both
    /// windows stay on screen.
    pub(crate) fn focus_window(&mut self, id: WindowId) {
        if self.windows.contains(id) {
            self.windows.front = None;
            self.swap_window(id);
        }
    }

    /// A window opens in front (`Event::WindowOpened`), empty, in `space` (the first one when that is
    /// gone), with the sidebar as the window it came from has it.
    pub(crate) fn open_window(&mut self, id: WindowId, space: SpaceId, frame: Option<WindowFrame>) {
        if self.windows.contains(id) || self.windows.count() >= MAX_WINDOWS {
            return;
        }
        let space = self.spaces.get(space).map_or(SpaceId::FIRST, |s| s.id);
        self.windows.back.insert(
            id,
            BackWindow {
                space: Some(space),
                frame: frame.filter(WindowFrame::sane),
                folded: self.sidebar_folded,
                ..BackWindow::default()
            },
        );
        self.focus_window(id);
    }

    /// The window `id` is gone (`Event::WindowClosed`) with what is left of its tabs; `kept` is what
    /// `window.reopen` brings back. When it was in front, the one opened last of the others is. The
    /// last window never closes this way.
    pub(crate) fn close_window(&mut self, id: WindowId, kept: Option<SessionWindow>) {
        if !self.windows.several() || !self.windows.contains(id) {
            return;
        }
        if id == self.windows.current
            && let Some(next) = self.windows.back.keys().next_back().copied()
        {
            self.focus_window(next);
        }
        if self.windows.front == Some(id) {
            self.windows.front = None;
        }
        if let Some(gone) = self.windows.back.remove(&id) {
            for strip in std::iter::once(&gone.strip).chain(gone.parked.values()) {
                self.forget_tabs_of(strip);
            }
        }
        if let Some(kept) = kept {
            self.windows.closed.push(kept);
            if self.windows.closed.len() > CLOSED_WINDOWS_CAP {
                self.windows.closed.remove(0);
            }
        }
    }

    /// The window `id` is at `frame` (`Event::WindowFramed`).
    pub(crate) fn frame_window(&mut self, id: WindowId, frame: WindowFrame) {
        if !frame.sane() {
            return;
        }
        if id == self.windows.current {
            self.windows.frame = Some(frame);
        } else if let Some(window) = self.windows.back.get_mut(&id) {
            window.frame = Some(frame);
        }
    }

    /// The tab `tab` goes to the end of the strip the window `to` shows, a pin to the end of its pins
    /// (`Event::TabMovedToWindow`), with its page. It is not selected there; the strip it left
    /// selects a neighbour. Nothing for a tab or a window that is not there, or the tab's own window.
    pub(crate) fn move_tab_to_window(&mut self, tab: TabId, to: WindowId) {
        let Some(from) = self.window_of(tab) else {
            return;
        };
        if from == to || !self.windows.contains(to) {
            return;
        }
        let shown = self
            .window_view(from)
            .is_some_and(|v| v.strip.get(tab).is_some());
        let Some(source) = self.strip_holding_mut(tab) else {
            return;
        };
        let Some(mut moved) = source.take(tab) else {
            return;
        };
        // Only a strip on screen has an `Active` tab, whichever neighbour a parked one picked.
        if !shown {
            source.leave();
        }
        if moved.life == Life::Active {
            moved.life = Life::Background;
        }
        if to == self.windows.current {
            self.strip.push_moved(moved);
        } else if let Some(window) = self.windows.back.get_mut(&to) {
            window.strip.push_moved(moved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionDoc;
    use crate::spaces::Space;
    use crate::tabs::fixtures::*;
    use crate::{Event, Persistence, Spaces};
    use emblem_primitives::Millis;

    const W1: WindowId = WindowId(1);
    const W2: WindowId = WindowId(2);

    fn sid(n: u64) -> SpaceId {
        SpaceId::from_raw(n)
    }

    fn page(n: u64, life: Life) -> crate::Tab {
        let mut t = tab(n, life, 0);
        t.url = Some(url(&format!("https://t{n}.example/")));
        t
    }

    fn frame(x: i32) -> WindowFrame {
        WindowFrame {
            x,
            y: 10,
            width: 1200,
            height: 800,
        }
    }

    /// Window 1 (space 1: tabs 1, 2 selected; space 2 parked: tab 3) behind window 2 in front
    /// (space 1: tabs 11 selected, 12).
    fn two() -> BrowserState {
        let space = |n: u64, name: &str| Space {
            id: sid(n),
            name: name.to_owned(),
            icon: "💼".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        };
        let mut st = BrowserState {
            strip: strip(
                vec![page(1, Life::Background), page(2, Life::Active)],
                Some(2),
            ),
            spaces: Spaces::from_parts(vec![space(1, "Personal"), space(2, "Work")], sid(1)),
            ..BrowserState::default()
        };
        st.parked
            .insert(sid(2), strip(vec![page(3, Life::Background)], Some(3)));
        st.apply(&Event::WindowOpened {
            id: W2,
            space: sid(1),
            frame: Some(frame(20)),
        });
        for t in [page(11, Life::Active), page(12, Life::Background)] {
            st.strip.tabs.push(t);
        }
        st.strip.selected = Some(TabId(11));
        st
    }

    fn life(st: &BrowserState, n: u64) -> Life {
        st.find_tab(TabId(n)).unwrap().life
    }

    fn shown(st: &BrowserState, id: WindowId) -> Vec<u64> {
        ids(st.window_view(id).unwrap().strip)
    }

    #[test]
    fn a_new_state_has_one_window_and_a_new_window_opens_in_front_with_no_tab() {
        let mut st = BrowserState::default();
        assert_eq!((st.windows.front(), st.windows.count()), (W1, 1));
        assert_eq!(st.ids.clone().next_window(), W2, "the first id is taken");
        st.sidebar_folded = true;
        st.apply(&Event::WindowOpened {
            id: W2,
            space: sid(9),
            frame: Some(WindowFrame {
                width: 5,
                ..frame(0)
            }),
        });
        assert_eq!(st.windows.front(), W2);
        assert!(st.strip.tabs.is_empty());
        let new = st.window_view(W2).unwrap();
        assert_eq!(
            (new.space, new.frame),
            (sid(1), None),
            "a space that is gone is the first one, and 5 points wide is no window"
        );
        assert!(st.sidebar_folded, "folded as the window it came from");
        // The fold is each window's own.
        st.apply(&Event::SidebarFolded(false));
        st.apply(&Event::WindowFocused { id: W1 });
        assert!(st.sidebar_folded);
    }

    #[test]
    fn at_most_eight_windows_open() {
        let mut st = BrowserState::default();
        for n in 2..20 {
            st.apply(&Event::WindowOpened {
                id: WindowId(n),
                space: sid(1),
                frame: None,
            });
        }
        assert_eq!(st.windows.count(), MAX_WINDOWS);
        assert_eq!(st.windows.front(), WindowId(8));
    }

    #[test]
    fn going_to_another_window_trades_places_and_changes_no_tabs_life() {
        let mut st = two();
        assert_eq!((shown(&st, W1), shown(&st, W2)), (vec![1, 2], vec![11, 12]));
        st.apply(&Event::WindowFocused { id: W1 });
        assert_eq!(st.windows.front(), W1);
        assert_eq!(ids(&st.strip), [1, 2]);
        assert_eq!(ids(&st.parked[&sid(2)]), [3]);
        assert_eq!((shown(&st, W1), shown(&st, W2)), (vec![1, 2], vec![11, 12]));
        for n in [2, 11] {
            assert_eq!(life(&st, n), Life::Active, "{n} is on screen in its window");
            assert!(st.on_screen(TabId(n)));
        }
        for n in [1, 3, 12] {
            assert_eq!(life(&st, n), Life::Background, "{n}");
            assert!(!st.on_screen(TabId(n)));
        }
        // A window that is not there, and the one in front: nothing.
        st.apply(&Event::WindowFocused { id: WindowId(7) });
        st.apply(&Event::WindowFocused { id: W1 });
        assert_eq!(st.windows.front(), W1);
    }

    #[test]
    fn each_window_has_its_own_current_space() {
        let mut st = two();
        st.apply(&Event::SpaceEntered { space: sid(2) });
        assert_eq!(st.window_view(W2).unwrap().space, sid(2));
        assert_eq!(st.window_view(W1).unwrap().space, sid(1));
        st.apply(&Event::WindowFocused { id: W1 });
        assert_eq!(st.spaces.current(), sid(1));
        assert_eq!(st.space_holding(TabId(11)), Some(sid(1)));
        assert_eq!(st.space_holding(TabId(3)), Some(sid(2)));
    }

    #[test]
    fn an_event_about_a_tab_of_a_window_behind_is_applied_there() {
        let mut st = two();
        // Selecting: that window's page on screen changes, the front one's does not.
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(5),
        });
        assert_eq!(
            (life(&st, 1), life(&st, 2)),
            (Life::Active, Life::Background)
        );
        assert_eq!(st.windows.front(), W2);
        assert_eq!(st.strip.selected, Some(TabId(11)));
        // Closing: its neighbour comes up in its window.
        st.apply(&Event::TabClosed(TabId(1)));
        assert_eq!(shown(&st, W1), [2]);
        assert_eq!(life(&st, 2), Life::Active);
        // A page there opens another: beside it, in its window.
        let mut child = page(30, Life::Record);
        child.opener = Some(TabId(2));
        st.apply(&Event::TabOpened(child));
        assert_eq!(shown(&st, W1), [2, 30]);
        assert_eq!(shown(&st, W2), [11, 12]);
        // A tab closed in a space that window does not show brings nothing on screen.
        st.apply(&Event::TabClosed(TabId(3)));
        assert!(st.window_of(TabId(3)).is_none());
        // A view made for a tab on screen there is `Active`.
        st.apply(&Event::TabLife {
            id: TabId(2),
            life: Life::Background,
            surface: None,
        });
        assert_eq!(life(&st, 2), Life::Active);
    }

    #[test]
    fn working_for_a_window_behind_leaves_the_front_one_in_front() {
        let mut st = two();
        assert!(st.act_for(W1));
        assert_eq!((st.windows.current(), st.windows.front()), (W1, W2));
        assert_eq!(ids(&st.strip), [1, 2]);
        assert!(!st.act_for(W1), "it is that window already");
        st.stop_acting();
        assert_eq!((st.windows.current(), st.windows.front()), (W2, W2));
        assert_eq!(ids(&st.strip), [11, 12]);
        st.stop_acting();
        assert_eq!(st.windows.front(), W2, "twice is once");
        assert!(!st.act_for(WindowId(9)));
        // One in another: each ends where it began.
        assert!(st.act_for(W1) && st.windows.acting());
        assert!(
            st.act_for(W2) && !st.windows.acting(),
            "the front one's own turn"
        );
        assert_eq!(st.windows.front(), W2);
        st.act_back(W1);
        assert_eq!((st.windows.current(), st.windows.front()), (W1, W2));
        assert!(st.windows.acting());
        st.act_back(W2);
        assert_eq!((st.windows.current(), st.windows.front()), (W2, W2));
        assert!(!st.windows.acting());
    }

    #[test]
    fn closing_a_window_drops_its_tabs_and_keeps_what_may_come_back() {
        let mut st = two();
        st.zoom.set_tab(TabId(12), 1500);
        let kept = SessionWindow::capture(&st.window_view(W2).unwrap(), &st.spaces);
        for n in [11, 12] {
            st.apply(&Event::TabClosed(TabId(n)));
        }
        st.apply(&Event::WindowClosed {
            id: W2,
            kept: Some(Box::new(kept.clone())),
        });
        assert_eq!((st.windows.front(), st.windows.count()), (W1, 1));
        assert_eq!(ids(&st.strip), [1, 2]);
        assert!(
            st.find_tab(TabId(11)).is_none(),
            "not on a reopen list either"
        );
        assert_eq!(st.zoom.of_tab(TabId(12)), crate::zoom::DEFAULT);
        assert_eq!(st.windows.last_closed(), Some(&kept));
        // The last window never closes this way.
        st.apply(&Event::WindowClosed { id: W1, kept: None });
        assert_eq!(ids(&st.strip), [1, 2]);
        // Clearing the history takes the closed windows, as it takes the closed tabs.
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(9),
        });
        assert_eq!(st.windows.last_closed(), None);
    }

    #[test]
    fn closing_a_window_behind_leaves_the_front_one() {
        let mut st = two();
        // What the state keeps beside a tab goes with it, a tab of a space not shown included.
        for n in [2, 3, 11] {
            st.zoom.set_tab(TabId(n), 1500);
        }
        st.apply(&Event::WindowClosed { id: W1, kept: None });
        assert_eq!(st.zoom.of_tab(TabId(2)), crate::zoom::DEFAULT);
        assert_eq!(st.zoom.of_tab(TabId(3)), crate::zoom::DEFAULT);
        assert_eq!(st.zoom.of_tab(TabId(11)), 1500);
        assert_eq!((st.windows.front(), st.windows.count()), (W2, 1));
        assert_eq!(ids(&st.strip), [11, 12]);
        assert!(
            st.parked.is_empty(),
            "the parked tabs were the other window's"
        );
        assert!(st.find_tab(TabId(3)).is_none());
    }

    #[test]
    fn a_tab_moves_to_another_window_with_its_view() {
        let mut st = two();
        st.strip.get_mut(TabId(11)).unwrap().surface = Some(emblem_primitives::SurfaceId(4));
        st.apply(&Event::TabMovedToWindow {
            tab: TabId(11),
            window: W1,
        });
        assert_eq!((shown(&st, W1), shown(&st, W2)), (vec![1, 2, 11], vec![12]));
        let moved = st.find_tab(TabId(11)).unwrap();
        assert_eq!(
            moved.life,
            Life::Background,
            "the target chooses to select it"
        );
        assert_eq!(moved.surface, Some(emblem_primitives::SurfaceId(4)));
        assert_eq!(st.strip.selected, Some(TabId(12)));
        assert_eq!(life(&st, 12), Life::Active);
        // From a space that is not shown: no tab left behind there is on screen.
        st.windows
            .back
            .get_mut(&W1)
            .unwrap()
            .parked
            .get_mut(&sid(2))
            .unwrap()
            .tabs
            .push(page(4, Life::Background));
        st.apply(&Event::TabMovedToWindow {
            tab: TabId(3),
            window: W2,
        });
        assert_eq!(shown(&st, W2), [12, 3]);
        assert_eq!(life(&st, 4), Life::Background);
        // To its own window, or to none: nothing.
        for window in [W2, WindowId(9)] {
            st.apply(&Event::TabMovedToWindow {
                tab: TabId(3),
                window,
            });
        }
        assert_eq!(shown(&st, W2), [12, 3]);
    }

    #[test]
    fn a_window_remembers_where_it_is_but_not_a_size_no_window_has() {
        let mut st = two();
        let at = |st: &BrowserState, id| st.window_view(id).unwrap().frame;
        for id in [W1, W2] {
            st.apply(&Event::WindowFramed {
                id,
                frame: frame(70),
            });
            assert_eq!(at(&st, id), Some(frame(70)));
            for (width, height) in [(0, 800), (1200, 5), (90_000, 800)] {
                st.apply(&Event::WindowFramed {
                    id,
                    frame: WindowFrame {
                        width,
                        height,
                        ..frame(0)
                    },
                });
            }
            assert_eq!(at(&st, id), Some(frame(70)));
        }
    }

    #[test]
    fn deleting_a_space_takes_its_tabs_from_every_window() {
        let mut st = two();
        st.apply(&Event::SpaceRemoved { space: sid(2) });
        assert!(st.find_tab(TabId(3)).is_none());
        assert_eq!(shown(&st, W1), [1, 2]);
        // Even one a window shows: that window goes to the first space.
        let mut st = two();
        st.act_for(W1);
        st.apply(&Event::SpaceEntered { space: sid(2) });
        st.stop_acting();
        st.apply(&Event::SpaceRemoved { space: sid(2) });
        assert_eq!(shown(&st, W1), [1, 2]);
        assert_eq!(life(&st, 2), Life::Active);
    }

    // ---- the session ----------------------------------------------------------------------------

    fn read_back(doc: &SessionDoc) -> SessionDoc {
        SessionDoc::from_json(&serde_json::to_vec(doc).unwrap()).unwrap()
    }

    #[test]
    fn every_window_is_saved_the_first_opened_as_the_documents_own() {
        let mut st = two();
        let doc = SessionDoc::capture_all(&st);
        assert_eq!((doc.tabs.len(), doc.selected), (2, Some(1)));
        assert_eq!(doc.spaces.len(), 1);
        assert_eq!(doc.windows.len(), 1);
        assert_eq!(doc.windows[0].tabs.len(), 2);
        assert_eq!(doc.windows[0].frame, Some(frame(20)));
        assert_eq!(doc.front, Some(0), "the second window is in front");
        assert_eq!(read_back(&doc), doc);
        // While the engine works for another window, the one in front is still the front one.
        st.act_for(W1);
        assert_eq!(SessionDoc::capture_all(&st), doc);
        st.stop_acting();
        st.apply(&Event::WindowFocused { id: W1 });
        assert_eq!(SessionDoc::capture_all(&st).front, None);
        assert_eq!(SessionDoc::capture_all(&st).tabs, doc.tabs);
    }

    #[test]
    fn one_window_writes_the_document_it_always_did() {
        let mut st = two();
        st.apply(&Event::WindowClosed { id: W2, kept: None });
        let text = serde_json::to_string(&SessionDoc::capture_all(&st)).unwrap();
        for field in ["windows", "front", "frame"] {
            assert!(!text.contains(field), "{field}: {text}");
        }
    }

    #[test]
    fn a_window_of_private_tabs_leaves_no_trace_in_the_session() {
        let mut st = two();
        for t in &mut st.strip.tabs {
            t.private = true;
        }
        let doc = SessionDoc::capture_all(&st);
        assert_eq!((doc.windows.len(), doc.front), (0, None));
        // Should it be the first window, the next one is the document's own.
        let mut st = two();
        st.act_for(W1);
        for t in st.strip.tabs.iter_mut() {
            t.private = true;
        }
        st.parked.clear();
        st.stop_acting();
        let doc = SessionDoc::capture_all(&st);
        assert_eq!((doc.tabs.len(), doc.windows.len(), doc.front), (2, 0, None));
        assert_eq!(doc.frame, Some(frame(20)));
    }

    #[test]
    fn saved_windows_that_are_not_open_are_written_back() {
        let mut st = two();
        let kept = SessionWindow::capture(&st.window_view(W2).unwrap(), &st.spaces);
        st.apply(&Event::WindowClosed { id: W2, kept: None });
        st.apply(&Event::WindowsKept {
            dormant: vec![kept.clone()],
        });
        let doc = SessionDoc::capture_all(&st);
        assert_eq!((doc.windows, doc.front), (vec![kept], None));
    }

    #[test]
    fn a_bad_window_costs_that_window_only() {
        let doc = SessionDoc::from_json(
            serde_json::json!({
                "version": 1,
                "tabs": [{"url": "https://a.example/"}],
                "frame": {"x": 1, "y": 2, "width": 3, "height": 4},
                "front": 3,
                "windows": [
                    5,
                    {"selected": 0},
                    {"tabs": []},
                    {"tabs": [{"url": "https://b.example/"}], "current_space": 2,
                     "frame": {"x": -5, "y": 2, "width": 900, "height": 700}},
                    {"tabs": [{"url": "https://c.example/"}], "frame": "wide"}
                ]
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(doc.frame, None, "three points wide is no window");
        assert_eq!(doc.windows.len(), 2);
        assert_eq!(doc.front, Some(0), "it follows its window");
        assert_eq!(doc.windows[0].current_space, sid(2));
        assert_eq!(doc.windows[0].frame.unwrap().x, -5);
        assert_eq!(doc.windows[1].frame, None);
    }

    #[test]
    fn the_window_events_are_written_and_a_moved_tab_as_its_own_persistence_says() {
        let mut st = two();
        for e in [
            Event::WindowOpened {
                id: W2,
                space: sid(1),
                frame: None,
            },
            Event::WindowFocused { id: W1 },
            Event::WindowClosed { id: W1, kept: None },
            Event::WindowFramed {
                id: W1,
                frame: frame(0),
            },
        ] {
            assert_eq!(e.persistence(&st), Persistence::Always, "{e:?}");
        }
        assert_eq!(
            Event::ClosedWindowTaken.persistence(&st),
            Persistence::Never
        );
        let moved = Event::TabMovedToWindow {
            tab: TabId(1),
            window: W2,
        };
        assert_eq!(moved.persistence(&st), Persistence::Always);
        st.act_for(W1);
        st.strip.get_mut(TabId(1)).unwrap().private = true;
        st.stop_acting();
        assert_eq!(moved.persistence(&st), Persistence::Never);
    }
}
