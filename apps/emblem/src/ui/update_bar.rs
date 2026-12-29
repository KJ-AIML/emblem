//! The update bar (#213): a new version is there, and what the person can do about it, in the
//! window's chrome under the address field (with the notice and the pop-up bar, so no page covers it
//! or draws one).
//!
//! - **An update is downloaded** (`UpdateState::Staged`): "Emblem X is ready.", **Restart now** and
//!   **Later**. Unlike a notice it does not go by itself: it stays until one is pressed.
//! - **A newer version is there and nothing was downloaded** (`UpdateState::Offer`, automatic updates
//!   off): "Emblem X is available.", **Install** (`update.install`) and **Later**. After Install the
//!   bar says that it downloads, then that it is ready.
//! - **Later** hides it for this version for a day (`LATER`; no timer: the next frame after it draws
//!   the bar again), or until the person asks for a check. Pressed on an offer it does not hide that
//!   the update is ready afterwards.
//! - **Restart now** is the normal quit (`Browser::restart`: everything pending is written, the tabs
//!   come back) and then the app opens again, which installs the update (`updater::Restart`). When
//!   that loses something (`Losses`) the bar first says what, with **Restart anyway** and **Cancel**.
//! - Nothing here is a command: no page, script or agent can press it, and Emblem never restarts by
//!   itself.
//!
//! `shown` is the pure part: what the bar says for a state and what was pressed. A copy that cannot
//! open itself again (`can_restart`: not an installed app, Windows until it has an updater) says that
//! the update comes the next time Emblem opens, with no **Restart now**.

use std::time::{Duration, Instant};

use emblem_domain::update::{UpdateRuntime, UpdateState};
use emblem_domain::{BrowserState, DownloadState};
use gpui::{AnyElement, App, Entity, MouseButton, div, prelude::*, px};
use serde_json::json;

use crate::app::{Browser, UPDATE_INSTALL, with_browser};
use crate::platform::sys::trampoline;
use crate::ui::notice::list;
use crate::ui::theme::Theme;

/// How long **Later** hides the bar.
pub const LATER: Duration = Duration::from_secs(24 * 60 * 60);

/// What the button that restarts says, here and in Settings.
pub const RESTART: &str = "Restart now";

/// What is said when the app cannot be opened again by itself: nothing was quit.
pub const RESTART_FAILED: &str =
    "Emblem couldn't restart by itself. Quit it and open it again to finish the update.";

/// What the person answered the bar so far. Memory only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Answers {
    /// **Later**: which build, whether it was downloaded, and when it was pressed.
    later: Option<(u32, bool, Instant)>,
    /// **Restart now** was pressed and something would be lost: the bar asks.
    asking: bool,
}

impl Answers {
    /// **Later** (or **Cancel**) at `now`, about what `rt` is at.
    pub fn later(&mut self, rt: &UpdateRuntime, now: Instant) {
        if std::mem::take(&mut self.asking) {
            return;
        }
        self.later = about(rt).map(|(build, staged)| (build, staged, now));
    }

    /// The person asked for a check, or for the restart: what they put off is shown again.
    pub fn again(&mut self) {
        self.later = None;
    }

    /// **Restart now** or **Restart anyway**: may the restart go on? Not when it loses something the
    /// person was not told of yet: then the bar asks.
    pub fn restart(&mut self, losses: Losses) -> bool {
        self.again();
        let go = self.asking || losses == Losses::default();
        self.asking = !go;
        go
    }

    fn hides(&self, build: u32, staged: bool, now: Instant) -> bool {
        self.later.is_some_and(|(b, s, at)| {
            (b, s) == (build, staged) && now.saturating_duration_since(at) < LATER
        })
    }
}

/// The build the bar is about, and whether it is downloaded.
fn about(rt: &UpdateRuntime) -> Option<(u32, bool)> {
    match &rt.state {
        UpdateState::Offer(offer) => Some((offer.build, false)),
        UpdateState::Staged { build, .. } => Some((*build, true)),
        _ => None,
    }
}

/// What a restart does not bring back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Losses {
    /// Downloads that run or are paused: what they have is in memory only.
    pub downloads: usize,
    /// Private tabs: nothing of them is on the disk (R4).
    pub private_tabs: usize,
    /// A page uses the camera, the microphone or the screen.
    pub capture: bool,
    /// Agent sessions that are live (ADR-010: none outlives Emblem).
    pub agents: usize,
}

impl Losses {
    pub fn of(state: &BrowserState, agents: usize) -> Losses {
        Losses {
            downloads: state
                .downloads
                .entries
                .values()
                .filter(|d| matches!(d.state, DownloadState::Running | DownloadState::Paused))
                .count(),
            private_tabs: state.tabs_everywhere().filter(|t| t.private).count(),
            capture: state.capturing_tab().is_some(),
            agents,
        }
    }

    /// "Restarting stops 2 downloads and closes 1 private tab."
    fn sentence(self) -> String {
        let counted = |n: usize, verb: &str, one: &str| {
            (n > 0).then(|| format!("{verb} {n} {one}{}", if n == 1 { "" } else { "s" }))
        };
        let parts: Vec<String> = [
            counted(self.downloads, "stops", "download"),
            counted(self.private_tabs, "closes", "private tab"),
            self.capture
                .then(|| "ends a call or a recording".to_owned()),
            (self.agents > 0).then(|| "stops the agent at work".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let words: Vec<&str> = parts.iter().map(String::as_str).collect();
        format!("Restarting {}.", list(&words))
    }
}

/// What the bar's main button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Install,
    Restart,
}

/// What the bar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub words: String,
    /// The main button.
    pub main: Option<(&'static str, Press)>,
    /// The other one: it only hides the bar, or takes the question back.
    pub other: Option<&'static str>,
}

/// What the bar needs besides the updater's state.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    /// Updates download by themselves (`flags.auto_update`).
    pub auto_update: bool,
    /// The person's own check or install is out.
    pub asked: bool,
    /// This copy can open itself again.
    pub can_restart: bool,
    pub losses: Losses,
    pub now: Instant,
}

/// A version as the signed feed wrote it: digits and dots, or it is not shown.
fn plain(version: &str) -> Option<&str> {
    (!version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .then_some(version)
}

/// What the bar says now, or `None`: no bar.
pub fn shown(rt: &UpdateRuntime, answers: &Answers, facts: Facts) -> Option<Shown> {
    // Where nothing can be installed, Settings says why and what to do.
    if rt.config.is_none() || !rt.apply_here {
        return None;
    }
    if about(rt).is_some_and(|(build, staged)| answers.hides(build, staged, facts.now)) {
        return None;
    }
    match &rt.state {
        // With automatic updates on an offer is one that failed to install before: Settings has it.
        UpdateState::Offer(offer) if !facts.auto_update => Some(Shown {
            words: format!("Emblem {} is available.", plain(&offer.version)?),
            main: (!rt.busy).then_some(("Install", Press::Install)),
            other: Some("Later"),
        }),
        // One that runs by itself is not talked about until it is ready.
        UpdateState::Downloading { version, .. } if facts.asked => Some(Shown {
            words: format!("Downloading Emblem {}\u{2026}", plain(version)?),
            main: None,
            other: None,
        }),
        UpdateState::Staged { version, .. } => {
            let version = plain(version)?;
            Some(if !facts.can_restart {
                Shown {
                    words: format!(
                        "Emblem {version} is ready. It will be installed the next time you open Emblem."
                    ),
                    main: None,
                    other: Some("OK"),
                }
            } else if answers.asking && facts.losses != Losses::default() {
                Shown {
                    words: facts.losses.sentence(),
                    main: Some(("Restart anyway", Press::Restart)),
                    other: Some("Cancel"),
                }
            } else {
                Shown {
                    words: format!("Emblem {version} is ready. Your tabs will come back."),
                    main: Some((RESTART, Press::Restart)),
                    other: Some("Later"),
                }
            })
        }
        _ => None,
    }
}

fn press(browser: &Entity<Browser>, what: Press, cx: &mut App) {
    match what {
        Press::Install => {
            with_browser(browser, cx, |b, cx| b.ui(UPDATE_INSTALL, json!({}), cx));
        }
        Press::Restart => Browser::restart(browser, cx),
    }
}

/// The bar for `shown`.
pub fn bar(shown: &Shown, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let button = |id: &'static str, label: &'static str, main: bool| {
        div()
            .id(id)
            .flex_none()
            .px(px(10.))
            .py(px(2.))
            .rounded(px(6.))
            .border_1()
            .map(|d| {
                if main {
                    d.bg(theme.accent_fill)
                        .border_color(theme.accent_fill)
                        .text_color(theme.on_accent_fill)
                        .hover(|s| s.opacity(0.88))
                } else {
                    d.border_color(theme.rule).hover(|s| s.bg(theme.tab_hover))
                }
            })
            .child(label)
    };
    div()
        .id("update-bar")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(34.))
        .px(px(10.))
        .bg(theme.bar)
        .border_b_1()
        .border_color(theme.rule)
        .text_size(px(12.))
        .text_color(theme.ink)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(shown.words.clone()),
        )
        .children(shown.other.map(|label| {
            let browser = browser.clone();
            button("update-later", label, false).on_mouse_up(MouseButton::Left, move |_, _, cx| {
                trampoline::guard(|| with_browser(&browser, cx, |b, cx| b.update_later(cx)));
            })
        }))
        .children(shown.main.map(|(label, what)| {
            let browser = browser.clone();
            button("update-main", label, true).on_mouse_up(MouseButton::Left, move |_, _, cx| {
                trampoline::guard(|| press(&browser, what, cx));
            })
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::update::{
        Offer, OsVersion, Running, SignedFeed, UpdateConfig, UpdateFailure, UpdateStep,
    };
    use emblem_domain::{DownloadEntry, InUse, Tab};
    use emblem_primitives::{DownloadId, Millis, SiteUrl, TabId};

    fn runtime(state: UpdateState) -> UpdateRuntime {
        UpdateRuntime {
            running: Running {
                version: "0.1.11".to_owned(),
                build: 1011,
                os: OsVersion {
                    major: 15,
                    minor: 0,
                    patch: 0,
                },
            },
            config: UpdateConfig::new(
                "https://updates.emblem.test/appcast.json",
                emblem_blueprint::UPDATE_KEY,
                false,
            )
            .unwrap(),
            state,
            ..UpdateRuntime::default()
        }
    }

    fn staged(version: &str, build: u32) -> UpdateRuntime {
        runtime(UpdateState::Staged {
            version: version.to_owned(),
            build,
        })
    }

    fn offered(version: &str, build: u32) -> UpdateRuntime {
        runtime(UpdateState::Offer(Box::new(Offer {
            version: version.to_owned(),
            build,
            url: SiteUrl::parse("https://updates.emblem.test/E.zip").unwrap(),
            sha256: "0".repeat(64),
            min_os: "14.0".to_owned(),
            notes: String::new(),
            signed: SignedFeed {
                feed: String::new(),
                sig: String::new(),
            },
        })))
    }

    fn tab(id: u64) -> Tab {
        Tab::new(TabId(id), Millis(0))
    }

    fn entry(state: DownloadState) -> DownloadEntry {
        DownloadEntry {
            name: "a.bin".to_owned(),
            from: None,
            path: "/tmp/a.bin".to_owned(),
            at: Millis(1),
            state,
            done: 0,
            total: None,
            private: false,
            no_pause: false,
            held: None,
        }
    }

    fn facts(now: Instant) -> Facts {
        Facts {
            auto_update: false,
            asked: false,
            can_restart: true,
            losses: Losses::default(),
            now,
        }
    }

    const ONE_DOWNLOAD: Losses = Losses {
        downloads: 1,
        private_tabs: 0,
        capture: false,
        agents: 0,
    };

    #[test]
    fn a_downloaded_update_is_said_until_it_is_answered() {
        let now = Instant::now();
        for auto_update in [true, false] {
            let facts = Facts {
                auto_update,
                ..facts(now)
            };
            let bar = shown(&staged("0.1.12", 1012), &Answers::default(), facts).unwrap();
            assert!(bar.words.starts_with("Emblem 0.1.12 is ready."), "{bar:?}");
            assert_eq!(bar.main, Some(("Restart now", Press::Restart)));
            assert_eq!(bar.other, Some("Later"));
        }
    }

    #[test]
    fn an_offer_has_install_only_while_updates_are_not_automatic() {
        let now = Instant::now();
        let rt = offered("0.1.12", 1012);
        let bar = shown(&rt, &Answers::default(), facts(now)).unwrap();
        assert_eq!(bar.words, "Emblem 0.1.12 is available.");
        assert_eq!(bar.main, Some(("Install", Press::Install)));
        let auto = Facts {
            auto_update: true,
            ..facts(now)
        };
        assert_eq!(shown(&rt, &Answers::default(), auto), None);
        // Another check is out: the engine would refuse the install.
        let busy = UpdateRuntime { busy: true, ..rt };
        let bar = shown(&busy, &Answers::default(), facts(now)).unwrap();
        assert_eq!((bar.main, bar.other), (None, Some("Later")));
    }

    #[test]
    fn a_download_is_said_only_when_the_person_asked_for_it() {
        let now = Instant::now();
        let rt = runtime(UpdateState::Downloading {
            version: "0.1.12".to_owned(),
            build: 1012,
        });
        assert_eq!(shown(&rt, &Answers::default(), facts(now)), None);
        let asked = Facts {
            asked: true,
            ..facts(now)
        };
        let bar = shown(&rt, &Answers::default(), asked).unwrap();
        assert_eq!(bar.words, "Downloading Emblem 0.1.12\u{2026}");
        assert_eq!((bar.main, bar.other), (None, None));
    }

    #[test]
    fn nothing_is_said_where_there_is_nothing_to_do() {
        let now = Instant::now();
        let states = [
            UpdateState::Idle,
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::NeedsNewerMacOs {
                min_os: "99.0".to_owned(),
            },
            UpdateState::Failed {
                step: UpdateStep::Check,
                why: UpdateFailure::Offline,
            },
        ];
        for state in states {
            assert_eq!(
                shown(&runtime(state.clone()), &Answers::default(), facts(now)),
                None,
                "{state:?}"
            );
        }
        // Updates off, and a copy that can never be replaced.
        let off = UpdateRuntime {
            config: None,
            ..staged("0.1.12", 1012)
        };
        assert_eq!(shown(&off, &Answers::default(), facts(now)), None);
        let fixed = UpdateRuntime {
            apply_here: false,
            ..offered("0.1.12", 1012)
        };
        assert_eq!(shown(&fixed, &Answers::default(), facts(now)), None);
        // A version that is not digits and dots is never shown.
        for rt in [staged("0.1.12 <b>", 1012), offered("", 1012)] {
            assert_eq!(shown(&rt, &Answers::default(), facts(now)), None);
        }
    }

    #[test]
    fn later_hides_that_version_for_a_day_and_not_what_comes_after_it() {
        let now = Instant::now();
        let visible = |rt: &UpdateRuntime, answers: &Answers, at: Instant| {
            shown(rt, answers, facts(at)).is_some()
        };
        let mut answers = Answers::default();
        answers.later(&offered("0.1.12", 1012), now);
        assert!(!visible(&offered("0.1.12", 1012), &answers, now));
        // It was downloaded since (Install in Settings), and a newer version came.
        assert!(visible(&staged("0.1.12", 1012), &answers, now));
        assert!(visible(&offered("0.1.13", 1013), &answers, now));

        answers.later(&staged("0.1.12", 1012), now);
        let rt = staged("0.1.12", 1012);
        let almost = LATER - Duration::from_secs(1);
        assert!(!visible(&rt, &answers, now + almost));
        assert!(visible(&rt, &answers, now + LATER));
        // The person asked for a check: at once.
        answers.again();
        assert!(visible(&rt, &answers, now));
    }

    #[test]
    fn a_restart_that_loses_something_asks_once() {
        let now = Instant::now();
        let rt = staged("0.1.12", 1012);
        let losing = Facts {
            losses: ONE_DOWNLOAD,
            ..facts(now)
        };
        let mut answers = Answers::default();
        assert!(!answers.restart(ONE_DOWNLOAD), "it was not said yet");
        let bar = shown(&rt, &answers, losing).unwrap();
        assert_eq!(bar.words, "Restarting stops 1 download.");
        assert_eq!(bar.main, Some(("Restart anyway", Press::Restart)));
        assert_eq!(bar.other, Some("Cancel"));
        // Cancel goes back to the bar, it does not hide it.
        let mut cancelled = answers;
        cancelled.later(&rt, now);
        let bar = shown(&rt, &cancelled, losing).unwrap();
        assert_eq!(bar.other, Some("Later"));
        assert!(!cancelled.restart(ONE_DOWNLOAD), "asked again");
        assert!(answers.restart(ONE_DOWNLOAD), "Restart anyway");
        // Nothing to lose: at once, also after a Later (the button in Settings).
        let mut answers = Answers::default();
        answers.later(&rt, now);
        assert!(answers.restart(Losses::default()));
    }

    #[test]
    fn what_a_restart_loses_is_counted_and_said() {
        let mut state = BrowserState::default();
        assert_eq!(Losses::of(&state, 0), Losses::default());
        for (n, download) in [
            DownloadState::Running,
            DownloadState::Paused,
            DownloadState::Finished,
        ]
        .into_iter()
        .enumerate()
        {
            state
                .downloads
                .entries
                .insert(DownloadId(u64::try_from(n).unwrap()), entry(download));
        }
        let mut private = tab(1);
        private.private = true;
        let mut call = tab(2);
        call.hold.in_use = InUse {
            microphone: true,
            ..InUse::default()
        };
        state.strip.tabs = vec![private, call, tab(3)];
        let losses = Losses::of(&state, 1);
        assert_eq!(
            losses,
            Losses {
                downloads: 2,
                private_tabs: 1,
                capture: true,
                agents: 1
            }
        );
        assert_eq!(
            losses.sentence(),
            "Restarting stops 2 downloads, closes 1 private tab, ends a call or a recording and \
             stops the agent at work."
        );
    }

    #[test]
    fn a_copy_that_cannot_open_itself_again_offers_no_restart() {
        let facts = Facts {
            can_restart: false,
            losses: ONE_DOWNLOAD,
            ..facts(Instant::now())
        };
        let bar = shown(&staged("0.1.12", 1012), &Answers::default(), facts).unwrap();
        assert_eq!((bar.main, bar.other), (None, Some("OK")));
        assert!(bar.words.ends_with("the next time you open Emblem."));
    }

    /// The bar is in both windows (the tabs on the left and across the top), a restart starts the
    /// waiting command before it quits, and quits only when that worked.
    #[test]
    fn the_bar_is_in_both_layouts_and_a_restart_quits_last() {
        let window = include_str!("window.rs");
        assert_eq!(window.matches(".children(update)\n").count(), 2);
        let app = include_str!("../app.rs");
        let body = &app[app.find("    pub fn restart(").unwrap()..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        let at = |what: &str| body.find(what).unwrap_or_else(|| panic!("{what}: {body}"));
        assert!(at("update_answers.restart(losses)") < at("Restart::start"));
        assert!(at("Restart::start") < at("if go {"));
        assert!(at("if go {") < at("Browser::quit(browser, cx);"));
    }
}
