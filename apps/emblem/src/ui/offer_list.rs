//! The offer list (P4 decisions 6, 7 and 24): the saved accounts for the page's site, under the
//! focused sign-in field, as a native overlay window above the page (never DOM). A click runs
//! `vault.fill` with `Call::ui_with_gesture()`; Esc or a click outside runs `vault.closeOffer`.
//!
//! P4 Task 0: an empty view, mounted beside the find bar; it draws nothing (Stream C).

use gpui::{Context, Entity, IntoElement, Render, Window, div};

use crate::app::Browser;

/// The window's offer list. Task 0: nothing.
pub struct OfferList {}

impl OfferList {
    pub fn new(_browser: Entity<Browser>, _cx: &mut Context<OfferList>) -> OfferList {
        OfferList {}
    }
}

impl Render for OfferList {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
