//! The save prompt (P4 decision 10): a bar at the top of the page card, as the held-dialog banner
//! is, while `state.vault.prompt` is the selected tab's.
//!
//! - It reads "Save password for **user** on **site**?" ("Update password for …?" when the
//!   prompt replaces a saved sign-in, `update_of`; "Save password on **site**?" for a sign-in with
//!   no username), and "Not secure" on plain http.
//! - Its buttons: Save (or Update), Not now, Never for this site. Save and Never run
//!   `vault.answerPrompt` with `Call::ui_with_gesture()` (R7; made only here, in the buttons'
//!   input handlers); Not now with `Call::ui()`.
//! - **No clickjacking**, as the banner: a button acts on mouse-up, and only once
//!   `dialog_banner::CLICK_GUARD` has passed since the bar appeared; Enter or Space on a focused
//!   button the same (`dialog_banner::key_counts`), so a page cannot raise the bar under a click
//!   or a key press already on its way.
//! - **The keyboard.** Each button is a focus stop (`tab_index` 0, 1, 2) and answers Enter and
//!   Space while it has the focus, as the banner's fields answer theirs. The bar never takes the
//!   keyboard from the page by itself: a password field may be where the person is typing.
//!
//! The bar belongs to its tab and its hold: the engine closes it on an answer, the tab's close or
//! expiry (`VaultPromptClosed`), and it is not drawn for another tab.

use std::time::Instant;

use emblem_domain::BrowserState;
use emblem_domain::vault::{PromptAnswer, SavePrompt};
use emblem_engine::Call;
use emblem_primitives::HoldId;
use emblem_sys_mac::trampoline;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, MouseButton,
    MouseUpEvent, Render, Subscription, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::dialog_banner::{Choice, click_counts, key_counts};
use crate::ui::guarded;
use crate::ui::offer_list::site_label;
use crate::ui::theme::Theme;

/// What the bar says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// "Save password for" or "Update password for" (or "Save password" / "Update password" with
    /// no username).
    pub verb: &'static str,
    /// The username, in bold; `None` for a sign-in with none.
    pub user: Option<String>,
    /// The site, in bold (its host, and its port when it has one).
    pub site: String,
    /// Plain http: "Not secure".
    pub not_secure: bool,
    /// Left to right; the first is the main one.
    pub buttons: [(&'static str, PromptAnswer); 3],
}

/// What the bar says for `prompt`.
pub fn look(prompt: &SavePrompt) -> Look {
    let update = prompt.update_of.is_some();
    let user = (!prompt.user.is_empty()).then(|| prompt.user.as_str().to_owned());
    let verb = match (update, user.is_some()) {
        (false, true) => "Save password for",
        (true, true) => "Update password for",
        (false, false) => "Save password",
        (true, false) => "Update password",
    };
    Look {
        verb,
        user,
        site: site_label(&prompt.site),
        not_secure: prompt.site.is_clear(),
        buttons: [
            (if update { "Update" } else { "Save" }, PromptAnswer::Save),
            ("Not now", PromptAnswer::NotNow),
            ("Never for this site", PromptAnswer::Never),
        ],
    }
}

/// Does `answer` need the person's gesture (R7)? Save and Never write; Not now does not.
pub fn needs_gesture(answer: PromptAnswer) -> bool {
    matches!(answer, PromptAnswer::Save | PromptAnswer::Never)
}

/// The params of `vault.answerPrompt` for `answer` on `prompt`'s tab.
pub fn answer_params(prompt: &SavePrompt, answer: PromptAnswer) -> Value {
    json!({ "tab": prompt.tab, "answer": answer })
}

/// The selected tab's prompt, if it has one.
pub fn shown_prompt(state: &BrowserState) -> Option<&SavePrompt> {
    let prompt = state.vault.prompt.as_ref()?;
    let selected = state.strip.selected_tab()?;
    (selected.id == prompt.tab).then_some(prompt)
}

/// The prompt an answer goes to: `prompt` (the selected tab's), and only if it is the one the bar
/// drew (`drawn`, its hold). A prompt that took its place since the last frame is not answered by
/// a click or a key meant for the one before, whose click guard it would skip (review L4).
pub fn answerable(prompt: Option<&SavePrompt>, drawn: Option<HoldId>) -> Option<&SavePrompt> {
    prompt.filter(|p| drawn == Some(p.hold))
}

/// Is a key a press of the focused button? Enter and Space.
pub fn presses(key: &str) -> bool {
    matches!(key, "enter" | "space")
}

/// The window's save prompt bar (see the module docs). It redraws whenever the browser changes.
pub struct SavePromptBar {
    browser: Entity<Browser>,
    /// The prompt the bar shows (its hold), and when it appeared (`click_counts`).
    shown: Option<HoldId>,
    shown_at: Instant,
    buttons: [FocusHandle; 3],
    _browser: Subscription,
}

impl SavePromptBar {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<SavePromptBar>) -> SavePromptBar {
        let observed = cx.observe(&browser, |_, _, cx| trampoline::guard(|| cx.notify()));
        let buttons = [0, 1, 2].map(|i| cx.focus_handle().tab_index(i).tab_stop(true));
        SavePromptBar {
            browser,
            shown: None,
            shown_at: Instant::now(),
            buttons,
            _browser: observed,
        }
    }

    /// The person answered with `answer` (a click or a key; `key` for a key, which counts only as
    /// `key_counts` says).
    fn answer(&mut self, answer: PromptAnswer, key: bool, cx: &mut Context<Self>) {
        // The prompt the bar drew, whose time `shown_at` is: no other.
        let Some(prompt) =
            answerable(shown_prompt(self.browser.read(cx).state()), self.shown).cloned()
        else {
            return;
        };
        let now = Instant::now();
        let counts = if key {
            // Not now refuses: like the banner's Escape, it always counts.
            let choice = if answer == PromptAnswer::NotNow {
                Choice::Cancel
            } else {
                Choice::Accept
            };
            key_counts(choice, self.shown_at, now)
        } else {
            click_counts(self.shown_at, now)
        };
        if !counts {
            return;
        }
        let params = answer_params(&prompt, answer);
        with_browser(&self.browser, cx, |b, cx| {
            if needs_gesture(answer) {
                if let Err(e) = b.run("vault.answerPrompt", params, Call::ui_with_gesture(), cx) {
                    crate::wiring::log(&format!("vault.answerPrompt: {:?}", e.code));
                }
            } else {
                b.ui("vault.answerPrompt", params, cx);
            }
        });
    }

    fn button(
        &self,
        n: usize,
        label: &'static str,
        answer: PromptAnswer,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self
            .buttons
            .get(n)
            .cloned()
            .unwrap_or_else(|| cx.focus_handle());
        let primary = n == 0;
        let focused = focus.is_focused(window);
        div()
            .id(("save-prompt-button", n))
            .track_focus(&focus)
            .flex_none()
            .px(px(10.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(if primary || focused {
                theme.accent
            } else {
                theme.rule
            })
            .text_color(if primary { theme.accent } else { theme.ink })
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut SavePromptBar,
                          _: &MouseUpEvent,
                          _: &mut Window,
                          cx: &mut Context<SavePromptBar>| {
                        this.answer(answer, false, cx)
                    },
                )),
            )
            .on_key_down(cx.listener(guarded(
                move |this: &mut SavePromptBar,
                      e: &KeyDownEvent,
                      _: &mut Window,
                      cx: &mut Context<SavePromptBar>| {
                    if presses(&e.keystroke.key) {
                        cx.stop_propagation();
                        this.answer(answer, true, cx);
                    }
                },
            )))
            .child(label)
            .into_any_element()
    }
}

impl Render for SavePromptBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let prompt = shown_prompt(self.browser.read(cx).state()).cloned();
        let hold = prompt.as_ref().map(|p| p.hold);
        if hold != self.shown {
            self.shown = hold;
            self.shown_at = Instant::now();
        }
        let Some(prompt) = prompt else {
            return div().into_any_element();
        };
        let look = look(&prompt);
        let bold = |text: String| div().font_weight(FontWeight::SEMIBOLD).child(text);
        let mut words = div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(4.))
            .text_color(theme.ink)
            .child(look.verb);
        if let Some(user) = look.user.clone() {
            words = words.child(bold(user));
        }
        // The "?" sits against the site, outside the gap between words.
        words = words
            .child("on")
            .child(div().flex().child(bold(look.site.clone())).child("?"));
        let mut text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(2.))
            .child(words);
        if look.not_secure {
            text = text.child(
                div()
                    .text_color(theme.warn)
                    .child("Not secure: this page was sent without encryption."),
            );
        }
        let mut row = div()
            .id("save-prompt")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .min_h(px(44.))
            .px(px(12.))
            .py(px(6.))
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.rule)
            .text_size(px(12.))
            .child(text);
        for (n, (label, answer)) in look.buttons.iter().enumerate() {
            row = row.child(self.button(n, label, *answer, theme, window, cx));
        }
        row.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::vault::Site;
    use emblem_primitives::{LoginId, Millis, TabId, Username};

    /// The bar's words as one line.
    fn sentence(look: &Look) -> String {
        match &look.user {
            Some(user) => format!("{} {user} on {}?", look.verb, look.site),
            None => format!("{} on {}?", look.verb, look.site),
        }
    }

    fn prompt(site: &str, user: &str, update: bool) -> SavePrompt {
        SavePrompt {
            tab: TabId(2),
            site: Site::parse(site).unwrap(),
            user: Username::new(user).unwrap(),
            hold: HoldId(5),
            update_of: update.then_some(LoginId(9)),
            shown_at: Millis(0),
        }
    }

    #[test]
    fn the_bar_says_save_or_update_for_the_user_on_the_site() {
        let save = look(&prompt("https://www.example.com/login", "t4-user", false));
        assert_eq!(sentence(&save), "Save password for t4-user on example.com?");
        assert!(!save.not_secure);
        assert_eq!(
            save.buttons,
            [
                ("Save", PromptAnswer::Save),
                ("Not now", PromptAnswer::NotNow),
                ("Never for this site", PromptAnswer::Never)
            ]
        );
        let update = look(&prompt("https://example.com", "t4-user", true));
        assert_eq!(
            sentence(&update),
            "Update password for t4-user on example.com?"
        );
        assert_eq!(update.buttons[0], ("Update", PromptAnswer::Save));
        let clear = look(&prompt("http://127.0.0.1:8123", "", false));
        assert_eq!(sentence(&clear), "Save password on 127.0.0.1:8123?");
        assert!(clear.not_secure, "plain http says Not secure");
    }

    #[test]
    fn save_and_never_need_the_gesture_and_the_params_are_the_commands() {
        assert!(needs_gesture(PromptAnswer::Save));
        assert!(needs_gesture(PromptAnswer::Never));
        assert!(!needs_gesture(PromptAnswer::NotNow));
        let p = prompt("https://example.com", "t4-user", false);
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let spec = registry.get("vault.answerPrompt").unwrap();
        for answer in [
            PromptAnswer::Save,
            PromptAnswer::NotNow,
            PromptAnswer::Never,
        ] {
            let params = answer_params(&p, answer);
            assert!(spec.check_params(&params).is_ok(), "{params}");
        }
        assert_eq!(
            answer_params(&p, PromptAnswer::NotNow),
            json!({ "tab": 2, "answer": "notNow" })
        );
        // The gesture is made in one place, `answer`, and only behind `needs_gesture`.
        let source = include_str!("save_prompt.rs");
        let source = source.split("#[cfg(test)]").next().unwrap();
        // Its code, not its comments.
        let code: String = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(code.matches("Call::ui_with_gesture()").count(), 1);
        let answer = &source[source.find("fn answer(").unwrap()..];
        let answer = &answer[..answer.find("\n    }\n").unwrap()];
        assert!(
            answer.contains("if needs_gesture(answer)")
                && answer.contains("Call::ui_with_gesture()")
        );
        assert!(answer.contains("click_counts(self.shown_at, now)"));
        // Review L4: it answers the prompt the bar drew.
        assert!(
            answer.contains("answerable(shown_prompt(self.browser.read(cx).state()), self.shown)")
        );
    }

    /// Review L4: a click answers the prompt the bar drew (its hold), never one that replaced it
    /// before the next frame.
    #[test]
    fn an_answer_goes_only_to_the_prompt_the_bar_drew() {
        let p = prompt("https://example.com", "t4-user", false);
        assert_eq!(answerable(Some(&p), Some(HoldId(5))), Some(&p));
        assert_eq!(
            answerable(Some(&p), Some(HoldId(4))),
            None,
            "another prompt now"
        );
        assert_eq!(answerable(Some(&p), None), None, "drawn nothing yet");
        assert_eq!(answerable(None, Some(HoldId(5))), None);
    }

    #[test]
    fn enter_and_space_press_a_focused_button() {
        assert!(presses("enter") && presses("space"));
        assert!(!presses("tab") && !presses("escape") && !presses("a"));
    }

    #[test]
    fn no_prompt_for_another_tab() {
        let mut state = BrowserState::default();
        state.vault.prompt = Some(prompt("https://example.com", "t4-user", false));
        assert!(shown_prompt(&state).is_none(), "tab 2 is not selected");
    }
}
