//! The save prompt (P4 decision 10): a bar at the top of the page card, as the held-dialog banner
//! is: "Save password for **user** on **site**?" with Save (Update) / Not now / Never for this
//! site, and "Not secure" on http. Save and Never need a gesture (`vault.answerPrompt`).
//!
//! P4 Task 0: an empty view, mounted after the dialog banner; it draws nothing (Stream C).

use gpui::{Context, Entity, IntoElement, Render, Window, div};

use crate::app::Browser;

/// The window's save prompt bar. Task 0: nothing.
pub struct SavePromptBar {}

impl SavePromptBar {
    pub fn new(_browser: Entity<Browser>, _cx: &mut Context<SavePromptBar>) -> SavePromptBar {
        SavePromptBar {}
    }
}

impl Render for SavePromptBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
