//! Save a sign-in only after it worked (P4 decision 9): a pure tracker over the engine clock,
//! ported from Search's `Tab.sentSignIn` and `settleSignIn`. It holds no secret: tabs, sites,
//! usernames, hold ids and times. The engine replaces it whole after each step
//! (`Event::VaultSignIn`).
//!
//! - **Hold.** A sent sign-in (`on_sent`) is held as (site at send time, username, hold), one per
//!   tab: a second one from the same tab drops the first. A "Never" site is dropped at once.
//! - **Check.** Within `SENT_WINDOW_MS`, a new main-frame document (`on_committed`) asks at once
//!   whether a password box is still on the page, and again when it has loaded
//!   (`on_load_finished`: at the commit its forms script is not there yet, which answers "a box is
//!   there"); a form gone in place (`on_forms_gone`) asks after
//!   `SETTLE_MS` (`expire` gives the `Check` when the time has come; `next_due` says when).
//! - **Settle.** No box (`on_checked(.., false, ..)`): a prompt, or a `Compare` when the same
//!   (site, username) is saved already; a box: keep waiting until the window ends, then drop.
//! - **The first navigation decides (P4 defects fix, defect 1).** The first committed navigation
//!   after the send settles the sign-in: the check asked when its page has loaded (the settle
//!   check) answering "a box is still there" means the sign-in was refused, and the hold is
//!   dropped at once; once the settle check has been asked, a later commit never settles it and
//!   drops it too. Otherwise a wrong password, then a visit to any page with no password box
//!   within the window, read as "it worked" and offered to overwrite the saved password. Answers
//!   to the checks asked before the settle check (at the commit, where the forms script is not
//!   there yet and answers "a box is there", review M1) are counted (`early`) and never decide a
//!   refusal: the page answers checks in the order they were asked.
//! - **A page that says no without loading another (#15).** A site that checks the password by
//!   script and refuses it leaves its password box where it was, and no navigation of its own ever
//!   decides. So the page the sign-in was sent from does: the person moving on from it with the box
//!   still there (`on_refused`, said by the forms script) drops the hold at once; and when they
//!   leave by the browser (an address, back, forward: `on_leaving`), that page is asked before it
//!   goes, and its answer is the settle check's.
//! - **Second step.** A first-step name (`on_first_step`) is kept per tab for `FIRST_STEP_MS`, and
//!   is the username of a password-only send on the same registrable domain (the same site when
//!   there is none).
//!
//! The tracker also carries, for the engine, the two vault facts the skeleton's events have no
//! event of their own for (they are mirrored into `VaultState` when `Event::VaultSignIn` is
//! applied): the sign-in field that waits for the index (`pending_field`) and the last import's
//! report (`last_import`); and the one one-shot timer the engine has armed (`armed`).

use std::collections::BTreeSet;

use emblem_primitives::{HoldId, LoginId, Millis, ReplyId, TabId, Username};
use serde::{Deserialize, Serialize};

use super::import::ImportReport;
use super::{
    FIRST_STEP_MS, FieldKind, HOLD_MAX_MS, Kept, PageRect, SENT_WINDOW_MS, SETTLE_MS, SavePrompt,
    Site,
};

/// A focused sign-in field waiting for the index: (tab, site, kind, wide, rect).
pub type PendingField = (TabId, Site, FieldKind, bool, PageRect);

/// The sign-ins in flight, per tab.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracker {
    sent: Vec<Sent>,
    names: Vec<Named>,
    field: Option<PendingField>,
    report: Option<ImportReport>,
    timer: Option<Armed>,
}

/// One sent sign-in, its password held by the web engine as `hold`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Sent {
    tab: TabId,
    /// The site at send time: where the password belongs, wherever the page goes next.
    site: Site,
    user: Username,
    hold: HoldId,
    at: Millis,
    /// The form went away in place: check at this time.
    settle_due: Option<Millis>,
    /// The page said it worked and the same (site, username) is saved: compared off-screen.
    comparing: Option<LoginId>,
    /// A new main-frame document committed since the send: it is asked again when it has loaded
    /// (`on_load_finished`), since at the commit its forms script is not there yet.
    #[serde(default)]
    committed: bool,
    /// The settle check (at the load of the first committed page, or of the page being left:
    /// `on_leaving`) has been asked: its "a box" is a refusal, and a later commit drops the sign-in.
    #[serde(default)]
    settling: bool,
    /// Checks asked before the settle check and not yet answered: their answers come first.
    #[serde(default)]
    early: u32,
}

impl Sent {
    /// Nothing has said yet whether it worked: no new document since, and no answer waited for.
    fn undecided(&self) -> bool {
        self.comparing.is_none() && !self.committed && !self.settling
    }
}

/// A first step's name, for the password-only step after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Named {
    tab: TabId,
    site: Site,
    user: Username,
    at: Millis,
}

/// The one-shot timer the engine armed for the tracker: its reply, and when it fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Armed {
    pub reply: ReplyId,
    pub due: Millis,
}

/// What the engine does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Ask the page whether a password box is still there (`Effect::VaultCheckSignIn`).
    Check {
        tab: TabId,
        hold: HoldId,
    },
    /// Show the save prompt.
    Prompt(SavePrompt),
    /// Compare the held password with the saved one off-screen (`Effect::VaultCompare`).
    Compare {
        hold: HoldId,
        login: LoginId,
    },
    /// Forget the held password (`Effect::VaultDropHold`).
    Drop {
        hold: HoldId,
    },
}

fn since(now: Millis, then: Millis) -> u64 {
    now.0.saturating_sub(then.0)
}

/// Are `a` and `b` the same sign-in's sites for a first-step name: the same registrable domain,
/// or the same site when there is none (an IP address, `localhost`)?
fn same_sign_in(a: &Site, b: &Site) -> bool {
    match (a.registrable(), b.registrable()) {
        (Some(x), Some(y)) => x == y && a.is_clear() == b.is_clear(),
        (None, None) => a == b,
        _ => false,
    }
}

impl Tracker {
    /// A sign-in was sent from `tab` on `site` as `user`, its password held as `hold`. An empty
    /// `user` takes the tab's first-step name when it is the same sign-in's and recent. A site of
    /// the Never list (`never`, `Site::text`s) is dropped at once.
    pub fn on_sent(
        &mut self,
        tab: TabId,
        site: Site,
        user: Username,
        hold: HoldId,
        now: Millis,
        never: &BTreeSet<String>,
    ) -> Vec<Step> {
        let mut steps: Vec<Step> = Vec::new();
        // One sign-in in flight per tab: the one before is no longer the page's.
        self.sent.retain(|s| {
            if s.tab == tab && s.hold != hold {
                steps.push(Step::Drop { hold: s.hold });
                false
            } else {
                s.hold != hold
            }
        });
        if never.contains(&site.text()) {
            steps.push(Step::Drop { hold });
            return steps;
        }
        let user = if user.is_empty() {
            self.names
                .iter()
                .find(|n| {
                    n.tab == tab && since(now, n.at) < FIRST_STEP_MS && same_sign_in(&n.site, &site)
                })
                .map_or(user, |n| n.user.clone())
        } else {
            user
        };
        self.sent.push(Sent {
            tab,
            site,
            user,
            hold,
            at: now,
            settle_due: None,
            comparing: None,
            committed: false,
            settling: false,
            early: 0,
        });
        steps
    }

    /// A first step's name was sent from `tab` on `site` (the tab's last one wins).
    pub fn on_first_step(
        &mut self,
        tab: TabId,
        site: Site,
        user: Username,
        now: Millis,
    ) -> Vec<Step> {
        self.names.retain(|n| n.tab != tab);
        if !user.is_empty() {
            self.names.push(Named {
                tab,
                site,
                user,
                at: now,
            });
        }
        vec![]
    }

    /// `tab` committed a new main-frame document: check its sign-in at once (or drop it, if its
    /// window is over).
    pub fn on_committed(&mut self, tab: TabId, now: Millis) -> Vec<Step> {
        let mut steps = Vec::new();
        self.sent.retain_mut(|s| {
            if s.tab != tab || s.comparing.is_some() {
                return true;
            }
            if since(now, s.at) >= SENT_WINDOW_MS || s.settling {
                // Past its window, or a navigation after the settle check: never settles it.
                steps.push(Step::Drop { hold: s.hold });
                return false;
            }
            s.settle_due = None;
            s.committed = true;
            s.early = s.early.saturating_add(1);
            steps.push(Step::Check { tab, hold: s.hold });
            true
        });
        steps
    }

    /// `tab`'s page has loaded: a sign-in whose tab committed a new document since the send is
    /// asked again now (at the commit the new document had no forms script yet, and a check then
    /// answers "a password box is still there"). A load with no commit since the send asks
    /// nothing. Still bounded by `SENT_WINDOW_MS`.
    pub fn on_load_finished(&mut self, tab: TabId, now: Millis) -> Vec<Step> {
        let mut steps = Vec::new();
        self.sent.retain_mut(|s| {
            if s.tab != tab || s.comparing.is_some() || !s.committed {
                return true;
            }
            if since(now, s.at) >= SENT_WINDOW_MS {
                steps.push(Step::Drop { hold: s.hold });
                return false;
            }
            s.committed = false;
            s.settling = true;
            steps.push(Step::Check { tab, hold: s.hold });
            true
        });
        steps
    }

    /// `tab`'s sign-in form went away in place: it is checked `SETTLE_MS` from now (a page that
    /// puts the form back when the server says no has had its moment). Nothing to do now; the
    /// engine arms a timer for `next_due`, and `expire` gives the `Check`.
    pub fn on_forms_gone(&mut self, tab: TabId, now: Millis) -> Vec<Step> {
        for s in &mut self.sent {
            if s.tab == tab && s.comparing.is_none() && since(now, s.at) < SENT_WINDOW_MS {
                s.settle_due = Some(Millis(now.0.saturating_add(SETTLE_MS)));
            }
        }
        vec![]
    }

    /// The person moved on from the sign-in `tab`'s page sent, its password box still there: refused,
    /// and dropped. Once a new document has committed, that document decides instead. A first-step
    /// name stays: the person may try again.
    pub fn on_refused(&mut self, tab: TabId) -> Vec<Step> {
        let mut steps = Vec::new();
        self.sent.retain(|s| {
            if s.tab != tab || !s.undecided() {
                return true;
            }
            steps.push(Step::Drop { hold: s.hold });
            false
        });
        steps
    }

    /// The person takes `tab` to another page, and the page that sent the sign-in is still there:
    /// it is asked now, and its answer settles the sign-in (`on_checked`). The page they go to says
    /// nothing about it. Nothing to do once a new document has committed.
    pub fn on_leaving(&mut self, tab: TabId, now: Millis) -> Vec<Step> {
        let mut steps = Vec::new();
        self.sent.retain_mut(|s| {
            if s.tab != tab || !s.undecided() {
                return true;
            }
            if since(now, s.at) >= SENT_WINDOW_MS {
                steps.push(Step::Drop { hold: s.hold });
                return false;
            }
            s.settle_due = None;
            s.settling = true;
            steps.push(Step::Check { tab, hold: s.hold });
            true
        });
        steps
    }

    /// The page of `tab` answered a check of `hold`: is a password box still on it? `never` is
    /// the Never list, `kept` the saved sign-ins (empty when the index is not loaded).
    pub fn on_checked(
        &mut self,
        tab: TabId,
        hold: HoldId,
        password_box: bool,
        now: Millis,
        never: &BTreeSet<String>,
        kept: &[Kept],
    ) -> Vec<Step> {
        let Some(at) = self
            .sent
            .iter()
            .position(|s| s.tab == tab && s.hold == hold && s.comparing.is_none())
        else {
            return vec![];
        };
        if since(now, self.sent[at].at) >= SENT_WINDOW_MS {
            self.sent.remove(at);
            return vec![Step::Drop { hold }];
        }
        let s = &mut self.sent[at];
        // The answer to the settle check, or to one asked before it.
        let settles = s.settling && s.early == 0;
        s.early = s.early.saturating_sub(1);
        if password_box {
            if settles {
                // The page the send loaded still asks for a password: refused.
                self.sent.remove(at);
                return vec![Step::Drop { hold }];
            }
            // Not decided yet: keep waiting (`expire` drops it at the end of the window).
            return vec![];
        }
        // It worked: the name was this sign-in's, and goes.
        self.names.retain(|n| n.tab != tab);
        if never.contains(&self.sent[at].site.text()) {
            self.sent.remove(at);
            return vec![Step::Drop { hold }];
        }
        let s = &mut self.sent[at];
        if let Some(k) = kept.iter().find(|k| k.site == s.site && k.user == s.user) {
            s.comparing = Some(k.id);
            s.settle_due = None;
            return vec![Step::Compare { hold, login: k.id }];
        }
        let s = self.sent.remove(at);
        vec![Step::Prompt(SavePrompt {
            tab: s.tab,
            site: s.site,
            user: s.user,
            hold: s.hold,
            update_of: None,
            shown_at: now,
        })]
    }

    /// The app compared the held password with the saved one: the same is nothing more to do,
    /// another (or one that could not be read) is "Update password?".
    pub fn on_compared(&mut self, hold: HoldId, same: bool, now: Millis) -> Vec<Step> {
        let Some(at) = self
            .sent
            .iter()
            .position(|s| s.hold == hold && s.comparing.is_some())
        else {
            return vec![];
        };
        let s = self.sent.remove(at);
        if same {
            return vec![Step::Drop { hold }];
        }
        vec![Step::Prompt(SavePrompt {
            tab: s.tab,
            site: s.site,
            user: s.user,
            hold: s.hold,
            update_of: s.comparing,
            shown_at: now,
        })]
    }

    /// `tab` closed: its sign-ins in flight, its first-step name and its waiting field go.
    pub fn on_tab_closed(&mut self, tab: TabId) -> Vec<Step> {
        let mut steps = Vec::new();
        self.sent.retain(|s| {
            if s.tab == tab {
                steps.push(Step::Drop { hold: s.hold });
                false
            } else {
                true
            }
        });
        self.names.retain(|n| n.tab != tab);
        if self.field.as_ref().is_some_and(|f| f.0 == tab) {
            self.field = None;
        }
        steps
    }

    /// Time passed: a settled form is checked; a sign-in past its window (or a compare past
    /// `HOLD_MAX_MS`) is dropped; an old first-step name is forgotten.
    pub fn expire(&mut self, now: Millis) -> Vec<Step> {
        let mut steps = Vec::new();
        self.sent.retain_mut(|s| {
            let limit = if s.comparing.is_some() {
                HOLD_MAX_MS
            } else {
                SENT_WINDOW_MS
            };
            if since(now, s.at) >= limit {
                steps.push(Step::Drop { hold: s.hold });
                return false;
            }
            if s.settle_due.is_some_and(|due| due <= now) {
                s.settle_due = None;
                if !s.settling {
                    s.early = s.early.saturating_add(1);
                }
                steps.push(Step::Check {
                    tab: s.tab,
                    hold: s.hold,
                });
            }
            true
        });
        self.names.retain(|n| since(now, n.at) < FIRST_STEP_MS);
        steps
    }

    /// When `expire` next has something to do: the earliest settle check or end of a window.
    pub fn next_due(&self) -> Option<Millis> {
        self.sent
            .iter()
            .flat_map(|s| {
                let limit = if s.comparing.is_some() {
                    HOLD_MAX_MS
                } else {
                    SENT_WINDOW_MS
                };
                [s.settle_due, Some(Millis(s.at.0.saturating_add(limit)))]
            })
            .flatten()
            .min()
    }

    /// Every password held for a sign-in in flight.
    pub fn holds(&self) -> Vec<HoldId> {
        self.sent.iter().map(|s| s.hold).collect()
    }

    /// The passwords held for `tab`'s sign-ins in flight.
    pub fn holds_of(&self, tab: TabId) -> Vec<HoldId> {
        self.sent
            .iter()
            .filter(|s| s.tab == tab)
            .map(|s| s.hold)
            .collect()
    }

    /// Is `hold` a sign-in in flight?
    pub fn holds_hold(&self, hold: HoldId) -> bool {
        self.sent.iter().any(|s| s.hold == hold)
    }

    /// The focused field waiting for the index.
    pub fn pending_field(&self) -> Option<&PendingField> {
        self.field.as_ref()
    }

    pub fn set_pending_field(&mut self, field: Option<PendingField>) {
        self.field = field;
    }

    /// The last import's report, as `vault.imported` gave it.
    pub fn last_import(&self) -> Option<&ImportReport> {
        self.report.as_ref()
    }

    pub fn set_last_import(&mut self, report: ImportReport) {
        self.report = Some(report);
    }

    /// The one-shot timer the engine armed.
    pub fn armed(&self) -> Option<Armed> {
        self.timer
    }

    pub fn set_armed(&mut self, armed: Option<Armed>) {
        self.timer = armed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: TabId = TabId(1);
    const H: HoldId = HoldId(7);

    fn site(s: &str) -> Site {
        Site::parse(s).unwrap()
    }

    fn user(s: &str) -> Username {
        Username::new(s).unwrap()
    }

    fn none() -> BTreeSet<String> {
        BTreeSet::new()
    }

    fn sent(t: &mut Tracker, page: &str, name: &str, now: u64) -> Vec<Step> {
        t.on_sent(T, site(page), user(name), H, Millis(now), &none())
    }

    fn prompt_of(steps: &[Step]) -> Option<&SavePrompt> {
        steps.iter().find_map(|s| match s {
            Step::Prompt(p) => Some(p),
            _ => None,
        })
    }

    #[test]
    fn a_send_alone_never_prompts() {
        let mut t = Tracker::default();
        assert!(sent(&mut t, "https://example.com", "a", 0).is_empty());
        assert!(t.expire(Millis(10_000)).is_empty());
        assert_eq!(
            t.on_committed(T, Millis(1_000)),
            [Step::Check { tab: T, hold: H }]
        );
    }

    #[test]
    fn checked_without_a_box_prompts_for_the_send_time_site() {
        let mut t = Tracker::default();
        sent(&mut t, "https://accounts.example.com", "a", 0);
        t.on_committed(T, Millis(500));
        let steps = t.on_checked(T, H, false, Millis(600), &none(), &[]);
        let p = prompt_of(&steps).expect("a prompt");
        assert_eq!(p.site, site("https://accounts.example.com"));
        assert_eq!(p.update_of, None);
        assert!(t.holds().is_empty());
    }

    #[test]
    fn a_box_still_there_waits_then_drops_at_the_window() {
        let mut t = Tracker::default();
        sent(&mut t, "https://example.com", "a", 0);
        assert!(
            t.on_checked(T, H, true, Millis(1_000), &none(), &[])
                .is_empty()
        );
        assert_eq!(t.next_due(), Some(Millis(SENT_WINDOW_MS)));
        assert!(t.expire(Millis(SENT_WINDOW_MS - 1)).is_empty());
        assert_eq!(t.expire(Millis(SENT_WINDOW_MS)), [Step::Drop { hold: H }]);
        assert_eq!(t.next_due(), None);
    }

    #[test]
    fn an_answer_after_the_window_drops() {
        let mut t = Tracker::default();
        sent(&mut t, "https://example.com", "a", 0);
        let late = t.on_checked(T, H, false, Millis(SENT_WINDOW_MS), &none(), &[]);
        assert_eq!(late, [Step::Drop { hold: H }]);
    }

    #[test]
    fn forms_gone_checks_after_the_settle_time() {
        let mut t = Tracker::default();
        sent(&mut t, "https://example.com", "a", 0);
        assert!(t.on_forms_gone(T, Millis(100)).is_empty());
        assert_eq!(t.next_due(), Some(Millis(100 + SETTLE_MS)));
        assert!(t.expire(Millis(100 + SETTLE_MS - 1)).is_empty());
        assert_eq!(
            t.expire(Millis(100 + SETTLE_MS)),
            [Step::Check { tab: T, hold: H }]
        );
    }

    #[test]
    fn never_drops_and_saved_compares() {
        let never: BTreeSet<String> = ["https://example.com".to_owned()].into();
        let mut t = Tracker::default();
        let steps = t.on_sent(
            T,
            site("https://example.com"),
            user("a"),
            H,
            Millis(0),
            &never,
        );
        assert_eq!(steps, [Step::Drop { hold: H }]);
        assert!(t.holds().is_empty());

        let kept = [Kept {
            id: LoginId(3),
            site: site("https://example.com"),
            user: user("a"),
            last_used_s: None,
        }];
        sent(&mut t, "https://example.com", "a", 0);
        let steps = t.on_checked(T, H, false, Millis(10), &none(), &kept);
        assert_eq!(
            steps,
            [Step::Compare {
                hold: H,
                login: LoginId(3)
            }]
        );
        assert_eq!(t.on_compared(H, true, Millis(20)), [Step::Drop { hold: H }]);

        sent(&mut t, "https://example.com", "a", 0);
        t.on_checked(T, H, false, Millis(10), &none(), &kept);
        let steps = t.on_compared(H, false, Millis(20));
        assert_eq!(
            prompt_of(&steps).and_then(|p| p.update_of),
            Some(LoginId(3))
        );
    }

    #[test]
    fn a_first_step_name_is_used_on_the_same_registrable_domain_only() {
        let mut t = Tracker::default();
        t.on_first_step(
            T,
            site("https://login.example.com"),
            user("t4-user"),
            Millis(0),
        );
        t.on_sent(
            T,
            site("https://auth.example.com"),
            user(""),
            H,
            Millis(1_000),
            &none(),
        );
        let steps = t.on_checked(T, H, false, Millis(1_100), &none(), &[]);
        assert_eq!(prompt_of(&steps).map(|p| p.user.as_str()), Some("t4-user"));

        let mut t = Tracker::default();
        t.on_first_step(
            T,
            site("https://login.example.com"),
            user("t4-user"),
            Millis(0),
        );
        t.on_sent(
            T,
            site("https://example.org"),
            user(""),
            H,
            Millis(1_000),
            &none(),
        );
        let steps = t.on_checked(T, H, false, Millis(1_100), &none(), &[]);
        assert_eq!(prompt_of(&steps).map(|p| p.user.as_str()), Some(""));

        let mut t = Tracker::default();
        t.on_first_step(T, site("https://example.com"), user("t4-user"), Millis(0));
        t.on_sent(
            T,
            site("https://example.com"),
            user(""),
            H,
            Millis(FIRST_STEP_MS),
            &none(),
        );
        let steps = t.on_checked(T, H, false, Millis(FIRST_STEP_MS + 1), &none(), &[]);
        assert_eq!(
            prompt_of(&steps).map(|p| p.user.as_str()),
            Some(""),
            "too old"
        );

        let mut t = Tracker::default();
        t.on_first_step(
            TabId(2),
            site("https://example.com"),
            user("t4-user"),
            Millis(0),
        );
        t.on_sent(
            T,
            site("https://example.com"),
            user(""),
            H,
            Millis(1),
            &none(),
        );
        let steps = t.on_checked(T, H, false, Millis(2), &none(), &[]);
        assert_eq!(
            prompt_of(&steps).map(|p| p.user.as_str()),
            Some(""),
            "another tab's"
        );
    }

    #[test]
    fn a_closed_tab_drops_its_holds_and_a_second_send_drops_the_first() {
        let mut t = Tracker::default();
        sent(&mut t, "https://example.com", "a", 0);
        let again = t.on_sent(
            T,
            site("https://example.com"),
            user("a"),
            HoldId(8),
            Millis(1),
            &none(),
        );
        assert_eq!(again, [Step::Drop { hold: H }]);
        assert_eq!(t.on_tab_closed(T), [Step::Drop { hold: HoldId(8) }]);
        assert!(t.holds().is_empty());
    }

    /// Defect 1, the reproduction: a wrong password on A (the same site answers the form again),
    /// then the tab goes to B, with no password box, within the window: no prompt, ever.
    #[test]
    fn a_refused_sign_in_is_dropped_when_its_page_has_loaded() {
        let mut t = Tracker::default();
        sent(&mut t, "https://a.example", "a", 0);
        assert_eq!(
            t.on_committed(T, Millis(100)),
            [Step::Check { tab: T, hold: H }]
        );
        // At the commit: no forms script yet, "a box" decides nothing (M1).
        assert!(
            t.on_checked(T, H, true, Millis(110), &none(), &[])
                .is_empty()
        );
        assert!(t.holds_hold(H));
        assert_eq!(
            t.on_load_finished(T, Millis(200)),
            [Step::Check { tab: T, hold: H }]
        );
        // The loaded page still asks for a password: refused, dropped at once.
        assert_eq!(
            t.on_checked(T, H, true, Millis(210), &none(), &[]),
            [Step::Drop { hold: H }]
        );
        assert!(t.holds().is_empty());
        // Then B, within the window: nothing to settle.
        assert!(t.on_committed(T, Millis(1_000)).is_empty());
        assert!(t.on_load_finished(T, Millis(1_100)).is_empty());
        assert!(
            t.on_checked(T, H, false, Millis(1_200), &none(), &[])
                .is_empty()
        );
    }

    /// Defect 1, rule (b): once the settle check is asked, a later navigation never settles the
    /// sign-in (here its answer has not come back yet).
    #[test]
    fn a_second_navigation_never_settles_a_sign_in() {
        let mut t = Tracker::default();
        sent(&mut t, "https://a.example", "a", 0);
        t.on_committed(T, Millis(100));
        t.on_checked(T, H, true, Millis(110), &none(), &[]);
        t.on_load_finished(T, Millis(200));
        assert_eq!(t.on_committed(T, Millis(300)), [Step::Drop { hold: H }]);
        assert!(t.holds().is_empty());
        assert!(t.on_load_finished(T, Millis(400)).is_empty());
        assert!(prompt_of(&t.on_checked(T, H, false, Millis(410), &none(), &[])).is_none());
    }

    /// Defect 1 keeps M1 and SSO: "a box" at the commit, then none at the load of a page on
    /// another site, is a prompt for the send-time site.
    #[test]
    fn an_sso_page_with_no_box_at_its_load_prompts_for_the_send_time_site() {
        let mut t = Tracker::default();
        sent(&mut t, "https://accounts.a.example", "a", 0);
        t.on_committed(T, Millis(100));
        assert!(
            t.on_checked(T, H, true, Millis(110), &none(), &[])
                .is_empty()
        );
        t.on_load_finished(T, Millis(200));
        let steps = t.on_checked(T, H, false, Millis(210), &none(), &[]);
        assert_eq!(
            prompt_of(&steps).map(|p| p.site.clone()),
            Some(site("https://accounts.a.example"))
        );
        // The answer at the commit came after the load's check was asked: still not a refusal.
        let mut t = Tracker::default();
        sent(&mut t, "https://accounts.a.example", "a", 0);
        t.on_committed(T, Millis(100));
        t.on_load_finished(T, Millis(200));
        assert!(
            t.on_checked(T, H, true, Millis(210), &none(), &[])
                .is_empty()
        );
        let steps = t.on_checked(T, H, false, Millis(220), &none(), &[]);
        assert!(prompt_of(&steps).is_some());
    }

    /// Defect 1 keeps the first-step name: a refused password drops its hold, not the name, and
    /// the retry on the same sign-in still takes it.
    /// #15, a page that refuses without loading another: the person moves on, box still there.
    #[test]
    fn a_sign_in_the_person_moved_on_from_is_dropped() {
        let page = "https://example.com";
        let mut t = Tracker::default();
        sent(&mut t, page, "a", 0);
        assert!(t.on_refused(TabId(2)).is_empty(), "another tab's");
        assert_eq!(t.on_refused(T), [Step::Drop { hold: H }]);
        assert!(t.on_refused(T).is_empty());
        assert!(t.on_committed(T, Millis(100)).is_empty());
        assert_eq!(t.next_due(), None);

        // A new document has committed: it decides, not a late word from the page before.
        sent(&mut t, page, "a", 0);
        t.on_committed(T, Millis(100));
        assert!(t.on_refused(T).is_empty());
        let steps = t.on_checked(T, H, false, Millis(200), &none(), &[]);
        assert!(prompt_of(&steps).is_some());
    }

    /// #15, the person leaves by an address, back or forward: the page they leave decides.
    #[test]
    fn the_page_being_left_settles_its_sign_in() {
        let page = "https://example.com";
        let mut t = Tracker::default();
        sent(&mut t, page, "a", 0);
        assert!(t.on_leaving(TabId(2), Millis(50)).is_empty());
        assert_eq!(
            t.on_leaving(T, Millis(50)),
            [Step::Check { tab: T, hold: H }]
        );
        assert!(t.on_leaving(T, Millis(60)).is_empty(), "asked once");
        let refused = t.on_checked(T, H, true, Millis(70), &none(), &[]);
        assert_eq!(refused, [Step::Drop { hold: H }]);

        // Its box had gone: it worked, wherever the person goes next.
        sent(&mut t, page, "a", 0);
        t.on_forms_gone(T, Millis(10));
        t.on_leaving(T, Millis(50));
        let steps = t.on_checked(T, H, false, Millis(70), &none(), &[]);
        assert!(prompt_of(&steps).is_some());

        // No answer before the next page is there: nothing is saved on doubt.
        sent(&mut t, page, "a", 0);
        t.on_leaving(T, Millis(50));
        assert_eq!(t.on_committed(T, Millis(70)), [Step::Drop { hold: H }]);

        // The sign-in's own new page is there already: that one decides, as before.
        sent(&mut t, page, "a", 0);
        t.on_committed(T, Millis(40));
        assert!(t.on_leaving(T, Millis(50)).is_empty());
        assert_eq!(t.holds(), [H]);

        let mut t = Tracker::default();
        sent(&mut t, page, "a", 0);
        assert_eq!(
            t.on_leaving(T, Millis(SENT_WINDOW_MS)),
            [Step::Drop { hold: H }]
        );
    }

    #[test]
    fn a_refused_second_step_keeps_the_first_step_name() {
        let mut t = Tracker::default();
        t.on_first_step(
            T,
            site("https://login.example.com"),
            user("t4-user"),
            Millis(0),
        );
        t.on_sent(
            T,
            site("https://login.example.com"),
            user(""),
            H,
            Millis(10),
            &none(),
        );
        t.on_committed(T, Millis(100));
        t.on_load_finished(T, Millis(200));
        t.on_checked(T, H, true, Millis(210), &none(), &[]);
        assert_eq!(
            t.on_checked(T, H, true, Millis(220), &none(), &[]),
            [Step::Drop { hold: H }]
        );
        let h2 = HoldId(8);
        t.on_sent(
            T,
            site("https://login.example.com"),
            user(""),
            h2,
            Millis(1_000),
            &none(),
        );
        let steps = t.on_checked(T, h2, false, Millis(1_100), &none(), &[]);
        assert_eq!(prompt_of(&steps).map(|p| p.user.as_str()), Some("t4-user"));
    }

    #[test]
    fn a_compare_lives_until_the_hold_limit() {
        let mut t = Tracker::default();
        let kept = [Kept {
            id: LoginId(3),
            site: site("https://example.com"),
            user: user("a"),
            last_used_s: None,
        }];
        sent(&mut t, "https://example.com", "a", 0);
        t.on_checked(T, H, false, Millis(10), &none(), &kept);
        assert!(t.expire(Millis(SENT_WINDOW_MS)).is_empty());
        assert_eq!(t.expire(Millis(HOLD_MAX_MS)), [Step::Drop { hold: H }]);
    }
}
