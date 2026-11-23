//! Save a sign-in only after it worked (P4 decision 9): a pure tracker over the engine clock,
//! ported from Search's `Tab.sentSignIn` and `settleSignIn`. It holds no secret: tabs, sites,
//! usernames, hold ids and times. The engine replaces it whole after each step
//! (`Event::VaultSignIn`).
//!
//! P4 Task 0: every step answers nothing (Stream B writes the tracker and its fields).

use emblem_primitives::{HoldId, LoginId, Millis, TabId, Username};
use serde::{Deserialize, Serialize};

use super::{SavePrompt, Site};

/// The sign-ins in flight, per tab.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracker {}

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

impl Tracker {
    /// A sign-in was sent from `tab` on `site` as `user`, its password held as `hold`.
    pub fn on_sent(
        &mut self,
        _tab: TabId,
        _site: Site,
        _user: Username,
        _hold: HoldId,
        _now: Millis,
    ) -> Vec<Step> {
        vec![]
    }

    /// A first step's name was sent from `tab` on `site`.
    pub fn on_first_step(
        &mut self,
        _tab: TabId,
        _site: Site,
        _user: Username,
        _now: Millis,
    ) -> Vec<Step> {
        vec![]
    }

    /// `tab` committed a new main-frame document.
    pub fn on_committed(&mut self, _tab: TabId, _now: Millis) -> Vec<Step> {
        vec![]
    }

    /// `tab`'s sign-in form went away in place.
    pub fn on_forms_gone(&mut self, _tab: TabId, _now: Millis) -> Vec<Step> {
        vec![]
    }

    /// The page answered a check: is a password box still on it?
    pub fn on_checked(
        &mut self,
        _tab: TabId,
        _hold: HoldId,
        _password_box: bool,
        _now: Millis,
    ) -> Vec<Step> {
        vec![]
    }

    /// The app compared the held password with the saved one.
    pub fn on_compared(&mut self, _hold: HoldId, _same: bool, _now: Millis) -> Vec<Step> {
        vec![]
    }

    /// `tab` closed.
    pub fn on_tab_closed(&mut self, _tab: TabId) -> Vec<Step> {
        vec![]
    }

    /// Time passed: drop what is too old.
    pub fn expire(&mut self, _now: Millis) -> Vec<Step> {
        vec![]
    }
}
