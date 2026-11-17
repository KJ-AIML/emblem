//! The lifecycle state machine (R1): which tabs keep a live web view.
//!
//! This module only decides. `tick` says which Background tabs should go to sleep, `on_select`
//! says which tab to wake; the engine does the work (destroying or creating web views, a
//! snapshot before sleeping) and reports back with `Event::TabLife`. Time comes in as `Millis`;
//! nothing here reads a clock.
//!
//! A tab never sleeps while it is selected, while it has a hold (audio, unsent form text, "keep
//! awake") or while its host is in `Settings::keep_awake_hosts`, or while it floats a video
//! (`Tab::pip`, picture in picture: putting it to sleep would destroy its view and the floating
//! window with it); nor, unless memory is critical, while its page waits on a dialog
//! (`Tab::dialogs`: sleeping would answer it with a cancel before the person saw it). Like a
//! hold, a floating video keeps its tab awake under every pressure. `tick` reads `Tab::pip` as the
//! state has it; the engine brings that flag in line with what the web engine says floats just before
//! the sleeper runs (`due_if_nothing_floated` names the tabs to ask about), so this module stays
//! pure. Only a `Background` tab sleeps:
//! a `Record`, `Crashed` or `Internal` tab has no web view to give up.

use emblem_blueprint::Settings;
use emblem_primitives::{Millis, TabId};
use serde::{Deserialize, Serialize};

use super::strip::Strip;
use super::{Life, Tab};

/// How tight memory is, as the OS reports it (the L5 crate maps the OS signal into this).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// A change of life the engine should carry out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Destroy the tab's web view (after a snapshot): `Background` to `Sleeping`.
    Sleep(TabId),
    /// Give the tab a web view: `Record`, `Sleeping` or `Crashed` to `Active` (or `Background`).
    Wake(TabId),
}

impl Transition {
    /// The tab it concerns.
    pub fn tab(self) -> TabId {
        match self {
            Transition::Sleep(id) | Transition::Wake(id) => id,
        }
    }

    /// The life the tab has once the engine has carried this out, given which tab is selected:
    /// `Sleeping` after a `Sleep`; after a `Wake`, `Active` for the selected tab and
    /// `Background` for any other.
    pub fn target_life(self, selected: Option<TabId>) -> Life {
        match self {
            Transition::Sleep(_) => Life::Sleeping,
            Transition::Wake(id) if selected == Some(id) => Life::Active,
            Transition::Wake(_) => Life::Background,
        }
    }
}

/// The Background tabs to put to sleep now, oldest `last_used` first.
///
/// A tab sleeps once `now - last_used` reaches the threshold: `sleep_after_ms` normally,
/// `pressure_warning_ms` under a memory warning (never more than `sleep_after_ms`), 0 under
/// critical pressure. If `now` is before `last_used` (the clock went backwards) the tab is left
/// alone.
pub fn tick(strip: &Strip, now: Millis, s: &Settings, pressure: Pressure) -> Vec<Transition> {
    due(strip, now, s, pressure, true, true)
        .into_iter()
        .map(Transition::Sleep)
        .collect()
}

/// `tick` for the strip of a space the person is not in (`BrowserState::parked`): the same rule and
/// the same exemptions (a hold, a keep-awake site, a floating video, a page's own dialog), except
/// that the tab the strip remembers as selected is not on screen, so it sleeps like any other
/// `Background` tab. Its pins sleep at once when the space is left (`sleep_on_leave`), not here.
pub fn tick_parked(
    strip: &Strip,
    now: Millis,
    s: &Settings,
    pressure: Pressure,
) -> Vec<Transition> {
    due(strip, now, s, pressure, true, false)
        .into_iter()
        .map(Transition::Sleep)
        .collect()
}

/// The pinned tabs of the strip of a space the person is leaving that go to sleep at once (R1:
/// the pins of the spaces that are not shown do not keep a page alive each): every pinned tab with a
/// view, the selected one included, unless something keeps it awake (the exemptions of the sleeper:
/// a hold, which is audio, a call or unsent text, a keep-awake site, a floating video, a page's own
/// dialog). The other tabs go by the normal timer (`tick_parked`). Oldest `last_used` first.
pub fn sleep_on_leave(strip: &Strip, s: &Settings) -> Vec<Transition> {
    let mut pins: Vec<&Tab> = strip
        .tabs
        .iter()
        .filter(|t| t.pinned && t.life.has_view())
        .filter(|t| !is_held(t, s) && !t.pip && !t.dialogs.iter().any(|d| d.kind.from_page()))
        .collect();
    pins.sort_by_key(|t| t.last_used);
    pins.into_iter().map(|t| Transition::Sleep(t.id)).collect()
}

/// The Background tabs `tick` would sleep **if no video floated**, oldest first: its candidates
/// before the picture-in-picture exemption (`Tab::pip`). The engine asks the native view about
/// exactly these before the sleeper runs (`WebEngine::pip_active`), so the exemption rests on what
/// the web engine says is floating and not on a page's events alone: the work is bounded by this
/// list, and the sleeper itself (`tick`) stays pure and reads `Tab::pip` as the state has it.
pub fn due_if_nothing_floated(
    strip: &Strip,
    now: Millis,
    s: &Settings,
    pressure: Pressure,
) -> Vec<TabId> {
    due(strip, now, s, pressure, false, true)
}

/// `due_if_nothing_floated` for a parked strip (`tick_parked`'s candidates).
pub fn due_parked_if_nothing_floated(
    strip: &Strip,
    now: Millis,
    s: &Settings,
    pressure: Pressure,
) -> Vec<TabId> {
    due(strip, now, s, pressure, false, false)
}

/// The sleep candidates; `floating_stays` is the exemption of a tab that floats a video, and
/// `selected_stays` that of the strip's selected tab (it is on screen: false for a parked strip,
/// whose remembered selection is not).
fn due(
    strip: &Strip,
    now: Millis,
    s: &Settings,
    pressure: Pressure,
    floating_stays: bool,
    selected_stays: bool,
) -> Vec<TabId> {
    let threshold = threshold_ms(s, pressure);
    let mut candidates: Vec<&Tab> = strip
        .tabs
        .iter()
        .filter(|t| t.life == Life::Background)
        .collect();
    // Oldest first; equal times keep the strip's order (the sort is stable).
    candidates.sort_by_key(|t| t.last_used);
    candidates
        .into_iter()
        .filter(|t| {
            !(selected_stays && strip.selected == Some(t.id))
                && !is_held(t, s)
                && !(floating_stays && t.pip)
        })
        .filter(|t| pressure == Pressure::Critical || !t.dialogs.iter().any(|d| d.kind.from_page()))
        .filter(|t| {
            // `None` is a clock that went backwards: no reading says the tab is idle.
            now.0
                .checked_sub(t.last_used.0)
                .is_some_and(|idle| idle >= threshold)
        })
        .map(|t| t.id)
        .collect()
}

/// How long a Background tab may sit unused, in ms, under this pressure.
fn threshold_ms(s: &Settings, pressure: Pressure) -> u64 {
    match pressure {
        Pressure::Normal => s.sleep_after_ms,
        // A warning shortens the wait; it must never lengthen it.
        Pressure::Warning => s.pressure_warning_ms.min(s.sleep_after_ms),
        Pressure::Critical => 0,
    }
}

/// Does something keep this tab awake: a hold, or its host being on the keep-awake list?
fn is_held(tab: &Tab, s: &Settings) -> bool {
    tab.hold.any()
        || tab.host().is_some_and(|host| {
            s.keep_awake_hosts
                .iter()
                .any(|kept| kept.eq_ignore_ascii_case(host))
        })
}

/// What to do when `next` is selected: wake it if it has no web view and is not just
/// `Background` or `Active`. Whether `prev` steps back to `Background` is the strip's business
/// (`Strip::select`), so the answer depends on `next` only; `_prev` is there for the caller's
/// symmetry and for rules that may look at it later.
///
/// An `Internal` tab is never woken: the window draws it, and it has no web view to make.
pub fn on_select(_prev: Option<&Tab>, next: &Tab) -> Vec<Transition> {
    match next.life {
        Life::Record | Life::Sleeping | Life::Crashed { .. } => vec![Transition::Wake(next.id)],
        Life::Active | Life::Background | Life::Internal => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::*;
    use super::*;

    const MIN: u64 = 60_000;
    const HOUR: u64 = 60 * MIN;

    fn defaults() -> Settings {
        Settings::default()
    }

    /// One selected Active tab (id 1) and Background tabs 2.. with the given `last_used` times.
    fn with_background(last_used: &[u64]) -> Strip {
        let mut tabs = vec![tab(1, Life::Active, 0)];
        for (i, lu) in (2..).zip(last_used) {
            tabs.push(tab(i, Life::Background, *lu));
        }
        strip(tabs, Some(1))
    }

    fn sleeps(ids: &[u64]) -> Vec<Transition> {
        ids.iter().map(|i| Transition::Sleep(TabId(*i))).collect()
    }

    #[test]
    fn a_page_waiting_on_a_dialog_stays_awake_unless_memory_is_critical() {
        use crate::dialogs::{Dialog, DialogKind};
        use crate::popups::ExternalUrl;
        use emblem_primitives::DialogId;
        let mut s = with_background(&[0, 0]);
        s.tabs[1].dialogs.push(Dialog {
            id: DialogId(1),
            kind: DialogKind::Alert {
                message: "wait".to_owned(),
            },
            origin: url("https://a.example/"),
        });
        // The engine's own "open this app?" holds nothing: no page waits on it.
        s.tabs[2].dialogs.push(Dialog {
            id: DialogId(DialogId::ENGINE_FIRST),
            kind: DialogKind::External {
                url: ExternalUrl::parse("zoommtg://x").unwrap(),
            },
            origin: url("https://b.example/"),
        });
        let now = Millis(100 * HOUR);
        assert_eq!(tick(&s, now, &defaults(), Pressure::Normal), sleeps(&[3]));
        assert_eq!(tick(&s, now, &defaults(), Pressure::Warning), sleeps(&[3]));
        assert_eq!(
            tick(&s, now, &defaults(), Pressure::Critical),
            sleeps(&[2, 3])
        );
    }

    #[test]
    fn fifty_restored_tabs_one_active() {
        // Restore 50 tabs: all Record, nothing selected, no web view anywhere.
        let mut s = Strip::default();
        for i in 1..=50 {
            assert!(s.insert_after_selected(tab(i, Life::Record, 0)));
        }
        assert!(s.tabs.iter().all(|t| t.life == Life::Record));
        assert!(s.tabs.iter().all(|t| t.surface.is_none()));

        // Select the first tab (key 1). Only that one is woken.
        let prev = s.selected_tab().cloned();
        let id = s.select_index(1).unwrap();
        let moves = on_select(prev.as_ref(), s.get(id).unwrap());
        assert_eq!(moves, [Transition::Wake(id)]);
        for m in &moves {
            let life = m.target_life(s.selected);
            s.get_mut(m.tab()).unwrap().life = life;
        }

        let active: Vec<TabId> = s
            .tabs
            .iter()
            .filter(|t| t.life == Life::Active)
            .map(|t| t.id)
            .collect();
        assert_eq!(active, [id]);
        assert_eq!(s.tabs.iter().filter(|t| t.life == Life::Record).count(), 49);

        // Nothing sleeps or wakes on a tick: the 49 Records have no view to give up.
        let now = Millis(100 * HOUR);
        assert_eq!(tick(&s, now, &defaults(), Pressure::Critical), []);
    }

    #[test]
    fn switching_keeps_exactly_one_active() {
        let mut s = Strip::default();
        for i in 1..=4 {
            s.insert_after_selected(tab(i, Life::Record, 0));
        }
        for n in [1, 3, 2, 3, 4, 1] {
            let prev = s.selected_tab().cloned();
            let id = s.select_index(n).unwrap();
            for m in on_select(prev.as_ref(), s.get(id).unwrap()) {
                let life = m.target_life(s.selected);
                s.get_mut(m.tab()).unwrap().life = life;
            }
            let active: Vec<TabId> = s
                .tabs
                .iter()
                .filter(|t| t.life == Life::Active)
                .map(|t| t.id)
                .collect();
            assert_eq!(active, [id], "after selecting {n}");
        }
        // Tabs 1 to 4 have all been opened once, and only the selected one is Active.
        assert_eq!(
            s.tabs.iter().filter(|t| t.life == Life::Background).count(),
            3
        );
    }

    #[test]
    fn background_sleeps_after_15_min() {
        let s = with_background(&[0]);
        assert_eq!(tick(&s, Millis(899_999), &defaults(), Pressure::Normal), []);
        assert_eq!(
            tick(&s, Millis(900_000), &defaults(), Pressure::Normal),
            sleeps(&[2])
        );
        assert_eq!(
            tick(&s, Millis(900_001), &defaults(), Pressure::Normal),
            sleeps(&[2])
        );
        // The timer counts from `last_used`, not from zero.
        let later = with_background(&[10_000]);
        assert_eq!(
            tick(&later, Millis(909_999), &defaults(), Pressure::Normal),
            []
        );
        assert_eq!(
            tick(&later, Millis(910_000), &defaults(), Pressure::Normal),
            sleeps(&[2])
        );
    }

    #[test]
    fn the_threshold_follows_settings() {
        let s = with_background(&[0]);
        let quick = Settings {
            sleep_after_ms: 1000,
            ..defaults()
        };
        assert_eq!(tick(&s, Millis(999), &quick, Pressure::Normal), []);
        assert_eq!(
            tick(&s, Millis(1000), &quick, Pressure::Normal),
            sleeps(&[2])
        );
    }

    #[test]
    fn pressure_warning_uses_5_min() {
        let s = with_background(&[0]);
        assert_eq!(
            tick(&s, Millis(299_999), &defaults(), Pressure::Warning),
            []
        );
        assert_eq!(
            tick(&s, Millis(300_000), &defaults(), Pressure::Warning),
            sleeps(&[2])
        );
        // The same moment is too early without the warning.
        assert_eq!(tick(&s, Millis(300_000), &defaults(), Pressure::Normal), []);
    }

    #[test]
    fn a_warning_never_makes_a_tab_wait_longer_than_normal() {
        let s = with_background(&[0]);
        let odd = Settings {
            sleep_after_ms: 60_000,
            pressure_warning_ms: 300_000,
            ..defaults()
        };
        assert_eq!(
            tick(&s, Millis(60_000), &odd, Pressure::Warning),
            sleeps(&[2])
        );
    }

    #[test]
    fn pressure_critical_sleeps_all_background_now() {
        // Used 100, 50 and 75 ms ago ... at the very moment `now`.
        let s = with_background(&[100, 50, 75]);
        let got = tick(&s, Millis(100), &defaults(), Pressure::Critical);
        // All three, oldest first: tab 3 (50), tab 4 (75), tab 2 (100).
        assert_eq!(got, sleeps(&[3, 4, 2]));
        // Without the pressure, none of them is old enough.
        assert_eq!(tick(&s, Millis(100), &defaults(), Pressure::Normal), []);
    }

    #[test]
    fn selected_never_sleeps() {
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            // The selected tab is Active, or even (wrongly) Background and very old.
            for life in [Life::Active, Life::Background] {
                let s = strip(vec![tab(1, life, 0), tab(2, Life::Background, 0)], Some(1));
                let got = tick(&s, Millis(100 * HOUR), &defaults(), pressure);
                assert_eq!(got, sleeps(&[2]), "{pressure:?} {life:?}");
            }
        }
    }

    #[test]
    fn holds_prevent_sleep() {
        let mut audio = tab(2, Life::Background, 0);
        audio.hold.audio = true;
        let mut form = tab(3, Life::Background, 0);
        form.hold.form_dirty = true;
        let mut awake = tab(4, Life::Background, 0);
        awake.hold.keep_awake = true;
        let mut meet = tab(5, Life::Background, 0);
        meet.url = Some(url("https://meet.example/room"));
        let mut other = tab(6, Life::Background, 0);
        other.url = Some(url("https://news.example/"));
        let plain = tab(7, Life::Background, 0);
        let s = strip(
            vec![
                tab(1, Life::Active, 0),
                audio,
                form,
                awake,
                meet,
                other,
                plain,
            ],
            Some(1),
        );
        let settings = Settings {
            keep_awake_hosts: ["meet.example".to_owned()].into(),
            ..defaults()
        };
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            let got = tick(&s, Millis(100 * HOUR), &settings, pressure);
            // Only the tab on another host and the tab without a URL go to sleep.
            assert_eq!(got, sleeps(&[6, 7]), "{pressure:?}");
        }
    }

    #[test]
    fn a_tab_that_floats_a_video_is_not_slept_and_the_others_are_as_before() {
        // R1: putting a floating tab to sleep would destroy its view and so the floating window.
        // Table: tab 2 floats, tab 3 is a plain background tab, tab 4 floats and is also private,
        // tab 5 has a hold of its own. Every pressure, however long they sat.
        let mut floating = tab(2, Life::Background, 0);
        floating.pip = true;
        let plain = tab(3, Life::Background, 0);
        let mut private = tab(4, Life::Background, 0);
        private.pip = true;
        private.private = true;
        let mut audio = tab(5, Life::Background, 0);
        audio.hold.audio = true;
        let s = strip(
            vec![tab(1, Life::Active, 0), floating, plain, private, audio],
            Some(1),
        );
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            let got = tick(&s, Millis(100 * HOUR), &defaults(), pressure);
            assert_eq!(got, sleeps(&[3]), "{pressure:?}");
        }
        // The same strip with nothing floating sleeps exactly what it always did.
        let mut calm = s.clone();
        for t in &mut calm.tabs {
            t.pip = false;
        }
        assert_eq!(
            tick(&calm, Millis(100 * HOUR), &defaults(), Pressure::Normal),
            sleeps(&[2, 3, 4])
        );
        // Not yet old enough: nothing sleeps, floating or not (the exemption adds no early sleep).
        assert_eq!(tick(&s, Millis(1), &defaults(), Pressure::Normal), []);
    }

    #[test]
    fn a_floating_tab_whose_window_closes_becomes_sleepable_and_a_navigation_asked_for_does_not() {
        use crate::{BrowserState, Event};
        let mut st = BrowserState {
            strip: strip(
                vec![tab(1, Life::Active, 0), tab(2, Life::Background, 0)],
                Some(1),
            ),
            ..BrowserState::default()
        };
        let sleepers =
            |st: &BrowserState| tick(&st.strip, Millis(100 * HOUR), &defaults(), Pressure::Normal);
        st.apply(&Event::PipChanged {
            tab: TabId(2),
            active: true,
        });
        assert_eq!(sleepers(&st), []);
        // A navigation that was only asked for (the old page may stay, and its video): still awake.
        st.apply(&Event::TabNavigated {
            id: TabId(2),
            url: url("https://other.example/"),
        });
        assert_eq!(sleepers(&st), []);
        // The person closes the floating window (or the page commits another one): sleepable.
        st.apply(&Event::PipChanged {
            tab: TabId(2),
            active: false,
        });
        assert_eq!(sleepers(&st), sleeps(&[2]));
    }

    #[test]
    fn due_if_nothing_floated_is_what_tick_would_sleep_without_the_exemption() {
        // The engine asks the native view about exactly these before the sleeper runs: the tabs the
        // sleeper would choose if no video floated, oldest first, for the pressure it will use.
        let mut floating = tab(2, Life::Background, 0);
        floating.pip = true;
        let plain = tab(3, Life::Background, 50);
        let mut held = tab(4, Life::Background, 0);
        held.hold.audio = true;
        let fresh = tab(5, Life::Background, 100 * HOUR);
        let s = strip(
            vec![tab(1, Life::Active, 0), floating, plain, held, fresh],
            Some(1),
        );
        let now = Millis(100 * HOUR);
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            // Floating or not, the same tabs but for the exemption itself: a floating tab is in the
            // first list and not the second; the held tab and the selected one are in neither.
            let due = due_if_nothing_floated(&s, now, &defaults(), pressure);
            let slept: Vec<TabId> = tick(&s, now, &defaults(), pressure)
                .iter()
                .map(|t| t.tab())
                .collect();
            assert!(due.contains(&TabId(2)), "{pressure:?}");
            assert!(!slept.contains(&TabId(2)), "{pressure:?}");
            assert!(due.contains(&TabId(3)) && slept.contains(&TabId(3)));
            assert!(!due.contains(&TabId(4)) && !due.contains(&TabId(1)));
        }
        // Oldest first, as `tick`; a fresh tab is not due unless the pressure is critical.
        assert_eq!(
            due_if_nothing_floated(&s, now, &defaults(), Pressure::Normal),
            [TabId(2), TabId(3)]
        );
        assert_eq!(
            due_if_nothing_floated(&s, now, &defaults(), Pressure::Critical),
            [TabId(2), TabId(3), TabId(5)]
        );
    }

    #[test]
    fn keep_awake_hosts_match_without_regard_to_case() {
        let mut meet = tab(2, Life::Background, 0);
        meet.url = Some(url("https://Meet.Example/room"));
        let s = strip(vec![tab(1, Life::Active, 0), meet], Some(1));
        let settings = Settings {
            keep_awake_hosts: ["MEET.example".to_owned()].into(),
            ..defaults()
        };
        assert_eq!(
            tick(&s, Millis(100 * HOUR), &settings, Pressure::Normal),
            []
        );
    }

    #[test]
    fn clock_jump_keeps_active_awake() {
        // A laptop lid closed for eight hours: every tab is "idle" for 8 h at the next tick.
        let mut private = tab(4, Life::Background, 1000);
        private.private = true;
        let mut pinned = tab(5, Life::Background, 1000);
        pinned.pinned = true;
        let s = strip(
            vec![
                tab(1, Life::Active, 1000),
                tab(2, Life::Background, 1000),
                tab(3, Life::Background, 1000),
                private,
                pinned,
            ],
            Some(1),
        );
        let now = Millis(1000 + 8 * HOUR);
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            let got = tick(&s, now, &defaults(), pressure);
            // Every Background tab, in strip order for equal times; the Active tab is untouched.
            assert_eq!(got, sleeps(&[2, 3, 4, 5]), "{pressure:?}");
        }
    }

    #[test]
    fn clock_backwards_is_noop() {
        let s = with_background(&[10_000, 20_000]);
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            assert_eq!(tick(&s, Millis(5_000), &defaults(), pressure), []);
        }
        // Between the two readings only the tab whose reading is behind `now` can be old.
        assert_eq!(
            tick(&s, Millis(15_000), &defaults(), Pressure::Critical),
            sleeps(&[2])
        );
    }

    #[test]
    fn tick_goes_through_the_oldest_first() {
        let s = with_background(&[300, 100, 200, 100]);
        let got = tick(&s, Millis(10 * HOUR), &defaults(), Pressure::Normal);
        // Equal times keep the strip order (tab 3 before tab 5).
        assert_eq!(got, sleeps(&[3, 5, 4, 2]));
    }

    #[test]
    fn only_background_tabs_sleep() {
        let s = strip(
            vec![
                tab(1, Life::Active, 0),
                tab(2, Life::Record, 0),
                tab(3, Life::Sleeping, 0),
                tab(
                    4,
                    Life::Crashed {
                        auto_reloaded: false,
                    },
                    0,
                ),
                tab(5, Life::Background, 0),
            ],
            // Nothing selected: the Active tab 1 is still not a candidate.
            None,
        );
        assert_eq!(
            tick(&s, Millis(100 * HOUR), &defaults(), Pressure::Critical),
            sleeps(&[5])
        );
        assert_eq!(
            tick(
                &Strip::default(),
                Millis(1),
                &defaults(),
                Pressure::Critical
            ),
            []
        );
    }

    #[test]
    fn on_select_wakes_a_tab_without_a_view() {
        let prev = tab(9, Life::Active, 0);
        for life in [
            Life::Record,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
            Life::Crashed {
                auto_reloaded: true,
            },
        ] {
            let next = tab(1, life, 0);
            assert_eq!(on_select(Some(&prev), &next), [Transition::Wake(TabId(1))]);
            assert_eq!(on_select(None, &next), [Transition::Wake(TabId(1))]);
        }
        for life in [Life::Active, Life::Background] {
            assert_eq!(on_select(Some(&prev), &tab(1, life, 0)), []);
            assert_eq!(on_select(None, &tab(1, life, 0)), []);
        }
    }

    #[test]
    fn internal_tab_never_gets_a_view() {
        let mut history = tab(2, Life::Internal, 0);
        history.url = Some(url("emblem://history"));
        // Selected or not, it is never woken.
        let prev = tab(1, Life::Active, 0);
        assert_eq!(on_select(Some(&prev), &history), []);
        assert_eq!(on_select(None, &history), []);
        // And never put to sleep, whatever the pressure and however long it sat.
        for selected in [Some(1), Some(2), None] {
            let s = strip(vec![tab(1, Life::Active, 0), history.clone()], selected);
            for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
                assert_eq!(
                    tick(&s, Millis(100 * HOUR), &defaults(), pressure),
                    [],
                    "{selected:?} {pressure:?}"
                );
            }
        }
    }

    #[test]
    fn a_transition_names_its_tab_and_its_life() {
        let (sleep, wake) = (Transition::Sleep(TabId(3)), Transition::Wake(TabId(4)));
        assert_eq!((sleep.tab(), wake.tab()), (TabId(3), TabId(4)));
        assert_eq!(sleep.target_life(Some(TabId(3))), Life::Sleeping);
        assert_eq!(wake.target_life(Some(TabId(4))), Life::Active);
        assert_eq!(wake.target_life(Some(TabId(1))), Life::Background);
        assert_eq!(wake.target_life(None), Life::Background);
    }

    #[test]
    fn pressure_has_lowercase_names_and_defaults_to_normal() {
        assert_eq!(Pressure::default(), Pressure::Normal);
        let p: Pressure = serde_json::from_str(r#""critical""#).unwrap();
        assert_eq!(p, Pressure::Critical);
        assert_eq!(
            serde_json::to_string(&Pressure::Warning).unwrap(),
            r#""warning""#
        );
    }

    // ---- spaces (P5): the strips of the spaces that are not shown --------------------------------

    fn pinned(mut t: Tab) -> Tab {
        t.pinned = true;
        t
    }

    /// A strip no one is looking at: tab 1 is the one it remembers as selected (`Background`).
    fn parked_strip(tabs: Vec<Tab>) -> Strip {
        strip(tabs, Some(1))
    }

    #[test]
    fn a_parked_strips_remembered_tab_sleeps_like_any_other_background_tab() {
        let s = parked_strip(vec![
            tab(1, Life::Background, 0),
            tab(2, Life::Background, 0),
        ]);
        let now = Millis(100 * HOUR);
        // On screen, the selected tab never sleeps; parked, it is just a tab.
        assert_eq!(tick(&s, now, &defaults(), Pressure::Normal), sleeps(&[2]));
        assert_eq!(
            tick_parked(&s, now, &defaults(), Pressure::Normal),
            sleeps(&[1, 2])
        );
    }

    #[test]
    fn a_parked_strip_waits_the_normal_fifteen_minutes() {
        let s = parked_strip(vec![
            tab(1, Life::Background, 0),
            tab(2, Life::Background, 0),
        ]);
        assert_eq!(
            tick_parked(&s, Millis(899_999), &defaults(), Pressure::Normal),
            []
        );
        assert_eq!(
            tick_parked(&s, Millis(900_000), &defaults(), Pressure::Normal),
            sleeps(&[1, 2])
        );
        assert_eq!(
            tick_parked(&s, Millis(300_000), &defaults(), Pressure::Warning),
            sleeps(&[1, 2])
        );
        assert_eq!(
            tick_parked(&s, Millis(1), &defaults(), Pressure::Critical),
            sleeps(&[1, 2])
        );
    }

    #[test]
    fn a_parked_strip_keeps_the_exemptions_of_the_sleeper() {
        let mut audio = tab(1, Life::Background, 0);
        audio.hold.audio = true;
        let mut float = tab(2, Life::Background, 0);
        float.pip = true;
        let mut meet = tab(3, Life::Background, 0);
        meet.url = Some(url("https://meet.example/room"));
        let plain = tab(4, Life::Background, 0);
        let s = parked_strip(vec![audio, float, meet, plain]);
        let settings = Settings {
            keep_awake_hosts: ["meet.example".to_owned()].into(),
            ..defaults()
        };
        for pressure in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            assert_eq!(
                tick_parked(&s, Millis(100 * HOUR), &settings, pressure),
                sleeps(&[4]),
                "{pressure:?}"
            );
        }
        // What the engine asks the web engine about: the candidates before the floating exemption.
        assert_eq!(
            due_parked_if_nothing_floated(&s, Millis(100 * HOUR), &settings, Pressure::Normal),
            [TabId(2), TabId(4)]
        );
    }

    #[test]
    fn leaving_a_space_sleeps_its_pins_at_once_and_nothing_else() {
        let s = strip(
            vec![
                pinned(tab(1, Life::Active, 30)),
                pinned(tab(2, Life::Background, 10)),
                pinned(tab(3, Life::Sleeping, 0)),
                pinned(tab(4, Life::Record, 0)),
                tab(5, Life::Background, 0),
            ],
            Some(1),
        );
        // The selected pin and the other pin with a view, the older first; a pin with no view has
        // nothing to give up, and a tab that is not a pin waits for the timer.
        assert_eq!(sleep_on_leave(&s, &defaults()), sleeps(&[2, 1]));
    }

    #[test]
    fn a_pin_with_a_reason_to_stay_awake_is_not_slept_on_leaving() {
        let mut audio = pinned(tab(1, Life::Background, 0));
        audio.hold.audio = true;
        let mut call = pinned(tab(2, Life::Background, 0));
        call.hold.form_dirty = true;
        let mut kept = pinned(tab(3, Life::Background, 0));
        kept.hold.keep_awake = true;
        let mut site = pinned(tab(4, Life::Background, 0));
        site.url = Some(url("https://meet.example/room"));
        let mut float = pinned(tab(5, Life::Background, 0));
        float.pip = true;
        let plain = pinned(tab(6, Life::Background, 0));
        let s = strip(vec![audio, call, kept, site, float, plain], Some(1));
        let settings = Settings {
            keep_awake_hosts: ["meet.example".to_owned()].into(),
            ..defaults()
        };
        assert_eq!(sleep_on_leave(&s, &settings), sleeps(&[6]));
    }
}
