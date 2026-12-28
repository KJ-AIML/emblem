//! The save prompt (P4 decision 10): a bar over the top of the page, while `state.vault.prompt`
//! is the selected tab's.
//!
//! - **An overlay, never a flex child (review V-M5).** The bar is a native overlay window over the
//!   top `bar_height` points of the page slot (`place`), as the offer list is: it never takes room
//!   from the page, so the page view keeps its frame and a page cannot learn from a `resize` (or a
//!   new `innerHeight`) whether a prompt came, when, or not at all: whether the keychain already
//!   holds that username, and that password, for the site. It is placed from the page slot's
//!   canvas (`anchor`, mounted in `page_slot`) after the frame (AppKit's resize must not happen
//!   inside GPUI's draw); no prompt, no window (idle cost 0). The overlay never takes the keyboard
//!   (`Overlay` is `becomesKeyOnlyIfNeeded`), so the buttons are answered by a click.
//!
//! - It reads "Save password for **user** on **site**?" ("Update password for …?" when the
//!   prompt replaces a saved sign-in, `update_of`; "Save password on **site**?" for a sign-in with
//!   no username), and "Not secure" on plain http.
//! - Its buttons: Save (or Update), Not now, Never for this site. All three run
//!   `vault.answerPrompt` with `Call::ui_with_gesture()` (R7; made only here, in the buttons'
//!   input handlers): the command takes a gesture for every answer, Not now too (P4 defects fix,
//!   defect 2: Not now sent without one was refused, "That is not allowed here.").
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

use std::cell::{Cell, RefCell};
use std::time::Instant;

use crate::platform::sys::{Overlay, trampoline};
use emblem_domain::BrowserState;
use emblem_domain::vault::{PromptAnswer, SavePrompt};
use emblem_engine::Call;
use emblem_primitives::{HoldId, WindowId};
use gpui::{
    AnyElement, App, AsyncApp, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    MouseButton, MouseUpEvent, Render, Subscription, Window, canvas, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::dialog_banner::{Choice, click_counts, key_counts};
use crate::ui::guarded;
use crate::ui::offer_list::{Frame, site_label};
use crate::ui::page_slot::SharedHost;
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

/// Does `answer` need the person's gesture (R7)? Every answer does: `vault.answerPrompt` is
/// `Access::Gesture`, and Not now ends the hold as surely as Save uses it.
pub fn needs_gesture(answer: PromptAnswer) -> bool {
    match answer {
        PromptAnswer::Save | PromptAnswer::NotNow | PromptAnswer::Never => true,
    }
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

/// The bar's height in points: one line of words, and a second for "Not secure" on plain http.
pub const BAR_H: f32 = 44.;
pub const BAR_H_NOT_SECURE: f32 = 58.;

/// How tall the bar is for `look` (fixed: the overlay is placed before the bar is drawn).
pub fn bar_height(look: &Look) -> f32 {
    if look.not_secure {
        BAR_H_NOT_SECURE
    } else {
        BAR_H
    }
}

/// Where the bar goes over the page slot `slot` (points of the window): its top edge, its full
/// width, `height` tall (never taller than the slot). `None` for an empty slot. The slot itself is
/// not changed: the bar covers the page, it does not push it down (V-M5).
pub fn place(slot: Frame, height: f32) -> Option<Frame> {
    if slot.w <= 0. || slot.h <= 0. {
        return None;
    }
    Some(Frame {
        x: slot.x,
        y: slot.y,
        w: slot.w,
        h: height.min(slot.h),
    })
}

/// What the overlay should be: where, for which prompt.
#[derive(Debug, Clone, PartialEq)]
struct Want {
    frame: Frame,
    hold: HoldId,
}

fn want_of(state: &BrowserState, slot: Frame) -> Option<Want> {
    let prompt = shown_prompt(state)?;
    let frame = place(slot, bar_height(&look(prompt)))?;
    Some(Want {
        frame,
        hold: prompt.hold,
    })
}

/// The overlay and what was asked of it (as the offer list's `Place`).
#[derive(Default)]
struct Placed {
    overlay: Option<Overlay<SavePromptBar>>,
    wanted: Option<Want>,
    applied: Option<Option<Want>>,
    /// The browser window the overlay is a child of: another one in front needs its own.
    of: Option<WindowId>,
    scheduled: bool,
}

thread_local! {
    /// The save prompt overlay: one in the app, in the front window (main thread only).
    static PLACED: RefCell<Placed> = RefCell::new(Placed::default());
    /// Where the overlay is (points of the main window), while it is shown: for the probe.
    static SHOWN: Cell<Option<Frame>> = const { Cell::new(None) };
    /// The buttons' boxes, in points of the overlay, as the last frame drew them: for the probe.
    static BUTTONS: RefCell<[Option<Frame>; 3]> = const { RefCell::new([None; 3]) };
}

/// The page slot's canvas: it measures the slot every frame and asks for the overlay the state
/// wants there (mounted in `page_slot`, beside the offer list's `anchor`).
pub fn anchor(browser: &Entity<Browser>, host: &SharedHost) -> impl IntoElement {
    let (browser, host) = (browser.clone(), host.clone());
    canvas(
        move |bounds, _, cx| {
            trampoline::guard(|| {
                if browser.read(cx).behind() {
                    return;
                }
                let slot = Frame::anchor(browser.read(cx).state(), bounds);
                want(&browser, &host, slot, cx);
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Records what this frame wants; starts a task when that differs from what is applied.
fn want(browser: &Entity<Browser>, host: &SharedHost, slot: Frame, cx: &mut App) {
    let wanted = want_of(browser.read(cx).state(), slot);
    let of = browser.read(cx).state().windows.front();
    let go = PLACED.with(|p| {
        let Ok(mut p) = p.try_borrow_mut() else {
            return false;
        };
        let applied_none = p.applied.is_none() && p.overlay.is_none();
        let moved = p.overlay.is_some() && p.of != Some(of);
        p.wanted = wanted;
        if (applied_none && p.wanted.is_none())
            || (p.applied.as_ref() == Some(&p.wanted) && !moved)
            || p.scheduled
        {
            return false;
        }
        p.scheduled = true;
        true
    });
    if go {
        let (browser, host) = (browser.clone(), host.clone());
        cx.spawn(async move |cx: &mut AsyncApp| {
            trampoline::guard(|| apply(&browser, &host, of, cx));
        })
        .detach();
    }
}

/// Shows, moves or closes the overlay as the latest frame wanted, outside any GPUI update.
fn apply(browser: &Entity<Browser>, host: &SharedHost, of: WindowId, cx: &mut AsyncApp) {
    let (wanted, overlay) = PLACED.with(|p| match p.try_borrow_mut() {
        Ok(mut p) => {
            p.scheduled = false;
            p.applied = Some(p.wanted.clone());
            let left = p.of.replace(of) != Some(of);
            (p.wanted.clone(), p.overlay.take().map(|o| (o, left)))
        }
        Err(_) => (None, None),
    });
    let overlay = match overlay {
        // It hangs from the window that was in front.
        Some((overlay, true)) => {
            cx.update(|cx| overlay.close(cx));
            None
        }
        Some((overlay, false)) => Some(overlay),
        None => None,
    };
    let Some(want) = wanted else {
        SHOWN.with(|s| s.set(None));
        if let Some(overlay) = overlay {
            cx.update(|cx| overlay.close(cx));
        }
        return;
    };
    let overlay = match overlay {
        Some(overlay) => Some(overlay),
        None => {
            let browser = browser.clone();
            cx.update(|cx| {
                let host = host.try_borrow().ok()?;
                let view = host.as_ref()?;
                Overlay::open(cx, view, move |_, cx| {
                    cx.new(|cx| SavePromptBar::new(browser, cx))
                })
                .map_err(|e| crate::wiring::log(&format!("no save prompt: {e}")))
                .ok()
            })
        }
    };
    let Some(overlay) = overlay else {
        return;
    };
    overlay.show_at(want.frame.bounds());
    SHOWN.with(|s| s.set(Some(want.frame)));
    let _gone = overlay.handle().update(cx, |_, window, cx| {
        window.bounds_changed(cx);
        window.refresh();
        cx.notify();
    });
    PLACED.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.overlay = Some(overlay);
        }
    });
}

/// A test world's `window.probe`, with what only the window knows added under `vault` (the engine
/// puts `vault` there in a test world only, so a real world's probe is returned as it is): `slot`,
/// the page slot in points of the window (an offer row is at `slot` + `offerRect`, see
/// `offer_list::place`), and while the bar is up `promptRect` and `promptButtons` (each label's
/// box), in points of the window. Never a site, a username or a password.
pub fn probe_ui(probe: serde_json::Value) -> serde_json::Value {
    let buttons = BUTTONS.with(|b| b.try_borrow().map(|b| *b).unwrap_or([None; 3]));
    add_ui(
        probe,
        crate::ui::offer_list::last_slot(),
        SHOWN.with(Cell::get),
        buttons,
    )
}

fn frame_json(f: Frame) -> Value {
    json!({ "x": f.x, "y": f.y, "w": f.w, "h": f.h })
}

/// `probe_ui`'s pure part: `buttons` are in points of the overlay at `prompt`.
pub fn add_ui(
    mut probe: Value,
    slot: Option<Frame>,
    prompt: Option<Frame>,
    buttons: [Option<Frame>; 3],
) -> Value {
    let Some(vault) = probe.get_mut("vault").and_then(Value::as_object_mut) else {
        return probe;
    };
    vault.insert("slot".into(), slot.map_or(Value::Null, frame_json));
    vault.insert("promptRect".into(), prompt.map_or(Value::Null, frame_json));
    let labels = ["save", "notNow", "never"];
    let placed: serde_json::Map<String, Value> = match prompt {
        Some(at) => labels
            .iter()
            .zip(buttons)
            .filter_map(|(label, b)| {
                b.map(|b| {
                    let f = Frame {
                        x: at.x + b.x,
                        y: at.y + b.y,
                        w: b.w,
                        h: b.h,
                    };
                    ((*label).to_owned(), frame_json(f))
                })
            })
            .collect(),
        None => serde_json::Map::new(),
    };
    vault.insert("promptButtons".into(), Value::Object(placed));
    probe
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
        if !needs_gesture(answer) {
            return;
        }
        with_browser(&self.browser, cx, |b, cx| {
            if let Err(e) = b.run("vault.answerPrompt", params, Call::ui_with_gesture(), cx) {
                crate::wiring::log(&format!("vault.answerPrompt: {:?}", e.code));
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
            .child(
                // Measures the button for the probe (`probe_ui`); draws nothing.
                canvas(
                    move |bounds, _, _| {
                        BUTTONS.with(|b| {
                            if let Ok(mut b) = b.try_borrow_mut()
                                && let Some(slot) = b.get_mut(n)
                            {
                                *slot = Some(Frame::of(bounds));
                            }
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .relative()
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
            BUTTONS.with(|b| {
                if let Ok(mut b) = b.try_borrow_mut() {
                    *b = [None; 3];
                }
            });
            return div().into_any_element();
        };
        let look = look(&prompt);
        let bold = |text: String| div().font_weight(FontWeight::SEMIBOLD).child(text);
        let mut words = div()
            .flex()
            .whitespace_nowrap()
            .overflow_hidden()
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
            .size_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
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
    fn every_answer_needs_the_gesture_and_the_params_are_the_commands() {
        // Defect 2: each of the bar's three buttons goes with the gesture.
        let p = prompt("https://example.com", "t4-user", false);
        for (_, answer) in look(&p).buttons {
            assert!(needs_gesture(answer), "{answer:?} goes with the gesture");
        }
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
            answer.contains("if !needs_gesture(answer)")
                && answer.contains("Call::ui_with_gesture()")
        );
        // No answer goes without it (defect 2: Not now went with `Call::ui()`).
        assert!(!answer.contains("b.ui(") && !answer.contains("Call::ui()"));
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

    fn slot() -> Frame {
        Frame {
            x: 220.,
            y: 52.,
            w: 1000.,
            h: 700.,
        }
    }

    /// Review V-M5: the bar covers the top of the page slot and never takes room from it, so the
    /// page view's bounds are the same with a prompt and without one (no `resize`, no new
    /// `innerHeight` for a page to watch).
    #[test]
    fn the_bar_covers_the_page_and_the_page_keeps_its_bounds() {
        let slot = slot();
        let mut state = BrowserState::default();
        state
            .strip
            .tabs
            .push(emblem_domain::Tab::new(TabId(2), Millis(0)));
        state.strip.selected = Some(TabId(2));
        let p = prompt("https://example.com", "t4-user", false);
        assert_eq!(want_of(&state, slot), None, "no prompt: no overlay");
        state.vault.prompt = Some(p.clone());
        let want = want_of(&state, slot).unwrap();
        assert_eq!(
            want.frame,
            Frame {
                x: 220.,
                y: 52.,
                w: 1000.,
                h: BAR_H
            },
            "over the slot's top, its full width"
        );
        assert_eq!(want.hold, p.hold);
        let clear = prompt("http://127.0.0.1:8123", "t4-user", false);
        assert_eq!(
            place(slot, bar_height(&look(&clear))).unwrap().h,
            BAR_H_NOT_SECURE
        );
        assert_eq!(place(Frame { h: 30., ..slot }, BAR_H).unwrap().h, 30.);
        assert_eq!(place(Frame { w: 0., ..slot }, BAR_H), None);

        // The page view is placed from the page slot's bounds (`page_slot::place_pages`), and the
        // slot is a flex child of the card. The bar is not in that flow (in either layout), so the
        // slot's bounds, and the page view's, cannot depend on the prompt: the bar is mounted in
        // the slot, as an overlay, beside the offer list's.
        let window = include_str!("window.rs");
        let window = window.split("#[cfg(test)]").next().unwrap();
        assert!(
            !window.contains("save_prompt"),
            "the bar is not a child of the card"
        );
        assert!(!window.contains("SavePromptBar"));
        let slot_src = include_str!("page_slot.rs");
        assert!(slot_src.contains(".child(crate::ui::save_prompt::anchor(&browser, &host))"));
        let source = include_str!("save_prompt.rs");
        let source = source.split("#[cfg(test)]").next().unwrap();
        assert!(source.contains("Overlay::open(cx, view"));
        assert!(
            !source.contains("min_h("),
            "a fixed height: the overlay is placed first"
        );
    }

    /// The probe's window facts: added under a test world's `vault` only.
    #[test]
    fn the_probe_gets_the_slot_and_the_buttons_only_under_vault() {
        let bar = place(slot(), BAR_H).unwrap();
        let b = Frame {
            x: 10.,
            y: 8.,
            w: 40.,
            h: 24.,
        };
        let real = json!({ "tabs": [], "selected": null, "downloads": [] });
        assert_eq!(
            add_ui(real.clone(), Some(slot()), Some(bar), [Some(b); 3]),
            real
        );
        let test = json!({ "tabs": [], "vault": { "offerOpen": false, "promptOpen": true } });
        let got = add_ui(test, Some(slot()), Some(bar), [Some(b), Some(b), None]);
        assert_eq!(got["vault"]["slot"]["x"], json!(220.0));
        assert_eq!(got["vault"]["promptButtons"]["save"]["x"], json!(230.0));
        assert_eq!(got["vault"]["promptButtons"]["notNow"]["y"], json!(60.0));
        assert!(got["vault"]["promptButtons"].get("never").is_none());
        let none = add_ui(json!({ "vault": {} }), None, None, [Some(b); 3]);
        assert_eq!(none["vault"]["promptRect"], Value::Null);
        assert_eq!(none["vault"]["promptButtons"], json!({}));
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

    /// #28: in a split the bar covers the top of the focused pane only, never the partner's page.
    #[test]
    fn in_a_split_the_bar_covers_the_focused_pane() {
        use emblem_domain::tabs::TabPair;
        let mut state = BrowserState::default();
        for id in [1, 2] {
            state
                .strip
                .tabs
                .push(emblem_domain::Tab::new(TabId(id), Millis(0)));
        }
        state.strip.selected = Some(TabId(2));
        state.strip.splits = vec![TabPair::new(TabId(1), TabId(2), 500)];
        state.settings.flags.split_view = true;
        state.vault.prompt = Some(prompt("https://example.com", "t4-user", false));
        let b = gpui::Bounds::new(
            gpui::point(gpui::px(220.), gpui::px(52.)),
            gpui::size(gpui::px(808.), gpui::px(600.)),
        );
        let want = want_of(&state, Frame::anchor(&state, b)).unwrap();
        // The right pane: after the left one (400) and the 8 point gap, under the marker band.
        assert_eq!(
            want.frame,
            Frame {
                x: 220. + 400. + crate::ui::split_view::GAP,
                y: 52. + crate::ui::split_view::MARKER_H,
                w: 400.,
                h: BAR_H
            }
        );
    }
}
