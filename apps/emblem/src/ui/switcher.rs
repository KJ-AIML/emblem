//! The recent-tab switcher (⌃Tab, P3e decision 8, flag `tab_switching`): a ring of this space's
//! tabs in use order (`emblem_domain::tabs::recent_ring`); nothing is selected until ⌃ is let go,
//! a panel (a popup window over the page, hosted by the window: `SwitcherHost`) shows after one
//! 150 ms one-shot timer, and `emblem_sys_mac::key_watch` runs only during a switch.
//!
//! Stream C of P3e builds this; the skeleton's step does nothing.

use gpui::{App, Entity, Window};

use crate::app::Browser;

/// What the window keeps of the switcher: the switch in progress and its panel. Empty at rest.
#[derive(Debug, Default)]
pub struct SwitcherHost {}

/// ⌃Tab (`back`: ⌃⇧Tab): starts a switch, or steps the one in progress.
pub fn step(
    host: &mut SwitcherHost,
    browser: &Entity<Browser>,
    back: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let _ = (host, browser, back, window, cx);
}
