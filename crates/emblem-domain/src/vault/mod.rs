//! The vault's rules (P4, ADR-001 F10, R3, R7): which saved sign-ins a page is offered, when a
//! sign-in is worth saving, the CSV import, the Passwords page's lists and the clipboard's clock.
//!
//! Nothing here holds a password except `import::ImportRow` (which is not `Clone`): the state
//! carries only ids (`LoginId`, `HoldId`, `PadId`) and `Username`s, whose `Debug` is redacted.
//! The password type is `emblem_primitives::Secret` (not the dialogs' `crate::Secret`).

pub mod clip;
pub mod import;
pub mod manage;
pub mod offers;
#[cfg(test)]
mod props;
pub mod signin;
pub mod site;

use std::collections::BTreeSet;

use emblem_primitives::{HoldId, LoginId, Millis, TabId, Username};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use offers::{FieldKind, Offers, PageRect, offers};
pub use site::{Scheme, Site};

/// The clickjack guard: an offer can be picked only this long after it was shown or moved.
pub const CLICK_GUARD_MS: u64 = 500;
/// A copied password is cleared from the clipboard after this long, if nothing else was copied.
pub const CLIP_CLEAR_MS: u64 = 90_000;
/// A revealed password is hidden again after this long.
pub const REVEAL_MS: u64 = 15_000;
/// A sent sign-in is watched this long for a sign that it worked.
pub const SENT_WINDOW_MS: u64 = 45_000;
/// A form gone in place for this long counts as a new page.
pub const SETTLE_MS: u64 = 1_500;
/// A first-step name is kept this long for a password-only second step.
pub const FIRST_STEP_MS: u64 = 300_000;
/// The longest a page-sent password is held by the web engine.
pub const HOLD_MAX_MS: u64 = 300_000;

/// One saved sign-in, as the index knows it: never its password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Kept {
    pub id: LoginId,
    pub site: Site,
    pub user: Username,
    pub last_used_s: Option<u64>,
}

/// The offer list under a sign-in field: one tab, one site, at most one at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferShown {
    pub tab: TabId,
    pub site: Site,
    pub kind: FieldKind,
    pub rect: PageRect,
    pub offers: Offers,
    pub shown_at: Millis,
}

/// The "Save password?" bar of one tab, for one held password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavePrompt {
    pub tab: TabId,
    pub site: Site,
    pub user: Username,
    pub hold: HoldId,
    /// `Some`: the bar says "Update password?" for that saved sign-in.
    pub update_of: Option<LoginId>,
    pub shown_at: Millis,
}

/// The person's answer to a save prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PromptAnswer {
    Save,
    NotNow,
    Never,
}

/// The vault's part of `BrowserState` (`state.vault`). Runtime only, except `never`, which the
/// world file keeps (`Record::VaultNever`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VaultState {
    /// The saved sign-ins' metadata, loaded the first time it is needed (`Effect::VaultLoadIndex`).
    pub index: Option<Vec<Kept>>,
    pub offer: Option<OfferShown>,
    pub prompt: Option<SavePrompt>,
    /// The sites (`Site::text`) never to offer a save for.
    pub never: BTreeSet<String>,
    pub signin: signin::Tracker,
    /// A focused sign-in field waiting for the index: (tab, site, kind, wide, rect).
    pub pending_field: Option<(TabId, Site, FieldKind, bool, PageRect)>,
    pub last_import: Option<import::ImportReport>,
}

impl VaultState {
    /// `Event::VaultSignIn`: the tracker is replaced whole, and the two facts it carries for the
    /// state are mirrored (the waiting field; the last import's report, which a tracker reset
    /// by `VaultOff` or a profile switch does not forget).
    pub(crate) fn take_tracker(&mut self, tracker: &signin::Tracker) {
        self.signin = tracker.clone();
        self.pending_field = tracker.pending_field().cloned();
        if let Some(report) = tracker.last_import() {
            self.last_import = Some(report.clone());
        }
    }

    /// `Event::TabClosed`: what was `tab`'s goes (its offer, prompt, waiting field, sign-ins in
    /// flight and first-step name). The engine has told the web engine to drop the holds.
    pub(crate) fn forget_tab(&mut self, tab: TabId) {
        let _dropped = self.signin.on_tab_closed(tab);
        if self.offer.as_ref().is_some_and(|o| o.tab == tab) {
            self.offer = None;
        }
        if self.prompt.as_ref().is_some_and(|p| p.tab == tab) {
            self.prompt = None;
        }
        if self.pending_field.as_ref().is_some_and(|f| f.0 == tab) {
            self.pending_field = None;
        }
    }

    /// Another tab was selected: an offer, or a field waiting for the index, of any other tab
    /// goes (the list is drawn over the selected tab's page only).
    pub(crate) fn on_selected(&mut self, tab: TabId) {
        if self.offer.as_ref().is_some_and(|o| o.tab != tab) {
            self.offer = None;
        }
        if self.pending_field.as_ref().is_some_and(|f| f.0 != tab) {
            self.pending_field = None;
            self.signin.set_pending_field(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BrowserState, Event, Persistence};

    fn site() -> Site {
        Site::parse("https://example.com").unwrap()
    }

    #[test]
    fn only_the_never_list_is_written() {
        let st = BrowserState::default();
        let user = Username::new("t4-user").unwrap();
        let offer = OfferShown {
            tab: TabId(1),
            site: site(),
            kind: FieldKind::Password,
            rect: PageRect {
                x: 1.0,
                y: 2.0,
                w: 3.0,
                h: 4.0,
            },
            offers: Offers::default(),
            shown_at: Millis(5),
        };
        let prompt = SavePrompt {
            tab: TabId(1),
            site: site(),
            user: user.clone(),
            hold: HoldId(2),
            update_of: None,
            shown_at: Millis(6),
        };
        let never = [
            Event::VaultIndexLoaded {
                entries: vec![Kept {
                    id: LoginId(1),
                    site: site(),
                    user,
                    last_used_s: None,
                }],
            },
            Event::VaultOfferShown { offer },
            Event::VaultOfferClosed { tab: TabId(1) },
            Event::VaultSignIn {
                tracker: signin::Tracker::default(),
            },
            Event::VaultPromptShown { prompt },
            Event::VaultPromptClosed { tab: TabId(1) },
            Event::VaultOff,
        ];
        for e in never {
            assert_eq!(e.persistence(&st), Persistence::Never, "{e:?}");
        }
        for e in [
            Event::VaultNeverAdded {
                site: "https://example.com".to_owned(),
            },
            Event::VaultNeverRemoved {
                site: "https://example.com".to_owned(),
            },
        ] {
            assert_eq!(e.persistence(&st), Persistence::Always, "{e:?}");
        }
    }

    #[test]
    fn apply_sets_and_clears_the_fields() {
        let mut st = BrowserState::default();
        st.apply(&Event::VaultIndexLoaded { entries: vec![] });
        assert_eq!(st.vault.index, Some(vec![]));
        st.apply(&Event::VaultNeverAdded {
            site: "https://example.com".to_owned(),
        });
        assert!(st.vault.never.contains("https://example.com"));
        st.apply(&Event::VaultOfferShown {
            offer: OfferShown {
                tab: TabId(3),
                site: site(),
                kind: FieldKind::Username,
                rect: PageRect {
                    x: 0.0,
                    y: 0.0,
                    w: 1.0,
                    h: 1.0,
                },
                offers: Offers::default(),
                shown_at: Millis(1),
            },
        });
        st.apply(&Event::VaultOfferClosed { tab: TabId(4) });
        assert!(st.vault.offer.is_some(), "another tab's close leaves it");
        st.apply(&Event::VaultOfferClosed { tab: TabId(3) });
        assert!(st.vault.offer.is_none());
        st.apply(&Event::VaultOff);
        assert_eq!(st.vault.index, None);
        assert!(
            st.vault.never.contains("https://example.com"),
            "the Never list stays"
        );
        st.apply(&Event::VaultNeverRemoved {
            site: "https://example.com".to_owned(),
        });
        assert!(st.vault.never.is_empty());
    }

    #[test]
    fn a_username_in_an_event_debug_is_redacted() {
        let e = Event::VaultIndexLoaded {
            entries: vec![Kept {
                id: LoginId(1),
                site: site(),
                user: Username::new("t4-user-zz").unwrap(),
                last_used_s: Some(1),
            }],
        };
        assert!(!format!("{e:?}").contains("t4-user-zz"));
    }
}
