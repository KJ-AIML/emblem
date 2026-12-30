//! The dialog banner: the selected tab's first waiting dialog (`BrowserState::shown_dialog`,
//! `emblem_domain::dialogs`), in the asking pill (`ask_bar`): the address bar grows into the
//! question. The pill is an overlay window, because a page covers anything GPUI paints over it.
//!
//! - It names the site that asks (its registrable domain, `site_name`), never the page's own
//!   words as the browser's: "example.com says", "example.com asks you to sign in".
//! - **Sign in** has a user name and a password field (`TextInput`, the password masked); the
//!   password goes from its field to `dialog.answer` and nowhere else (never logged).
//! - A certificate warning offers **Go back** and **Visit anyway (this site)**. Only the page's
//!   own server asks (web-wk). **Go back** refuses it, and the tab stays on the page it was on,
//!   because the bad page never committed.
//! - "Open <app> to handle this link?" names the app macOS would use
//!   (`emblem_sys_mac::app::app_name_for`), or the link's scheme.
//!
//! **No clickjacking.** A page can raise a dialog just under where the person is about to click.
//! So a button acts on mouse-up, not mouse-down, and ignores clicks for `CLICK_GUARD` after a
//! dialog comes on screen, also when it comes back from behind an agent's ask
//! (`click_counts`, `DialogBanner::appeared`). The keyboard too: Enter in a prompt's or a sign-in's field
//! (which takes the keyboard when the dialog appears) is ignored for `CLICK_GUARD` (`key_counts`);
//! Escape is not, since it cancels.
//!
//! A background tab's dialog is not drawn: it waits until its tab is selected. Every answer goes
//! through `Browser::ui` (`dialog.answer`).

use std::time::{Duration, Instant};

use crate::platform::sys::trampoline;
use emblem_domain::dialogs::{Capture, Dialog, DialogKind};
use emblem_domain::popups;
use emblem_primitives::{DialogId, SiteUrl};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, MouseButton, Subscription, Window, div, prelude::*,
    px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::ask_bar::{self, Tone};
use crate::ui::icons::Icon;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

/// How long after a dialog appears its buttons ignore clicks.
pub const CLICK_GUARD: Duration = Duration::from_millis(500);

/// Does a button click at `now` count, for a dialog shown at `shown_at`? Only once
/// `CLICK_GUARD` has passed (a clock that went backwards counts as no time passed).
pub fn click_counts(shown_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(shown_at) >= CLICK_GUARD
}

/// Does a key's `choice` at `now` count, for a dialog shown at `shown_at`? Escape's cancel always
/// does (it refuses: a page gains nothing by making the person press it); Enter's (accept, submit)
/// only once `CLICK_GUARD` has passed, as a click: the keyboard analogue of the click guard.
pub fn key_counts(choice: Choice, shown_at: Instant, now: Instant) -> bool {
    choice == Choice::Cancel || click_counts(shown_at, now)
}

/// What a key in a dialog's field answers at `now`, for a dialog shown at `shown_at`: Enter submits
/// and Escape cancels when `key_counts` says the key counts; Tab (`Next`) answers nothing.
pub fn key_answer(e: InputEvent, shown_at: Instant, now: Instant) -> Option<Choice> {
    let choice = match e {
        InputEvent::Submit => Choice::Submit,
        InputEvent::Cancel => Choice::Cancel,
        InputEvent::Next => return None,
    };
    key_counts(choice, shown_at, now).then_some(choice)
}

/// What a button (or Enter, Escape) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Accept,
    Cancel,
    /// OK with what was typed: a prompt's text, or a sign-in.
    Submit,
}

/// The fields a dialog has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inputs {
    None,
    /// A prompt: one line, starting with its default.
    Text(String),
    /// A sign-in: a user name and a password.
    Credentials,
}

/// What the banner says for one dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub icon: Icon,
    pub title: String,
    /// Who asks, on a line of its own under a title that does not say it.
    pub site: Option<String>,
    pub detail: Option<String>,
    pub inputs: Inputs,
    /// Left to right; the last one is what Enter does.
    pub buttons: Vec<(&'static str, Choice)>,
    /// A warning (a certificate error): drawn in the warning colour.
    pub warning: bool,
}

/// The site a dialog names: the registrable domain of `origin`, its host when it has none, or
/// "This page" (a `file:` or `about:` page).
pub fn site_name(origin: &SiteUrl) -> String {
    popups::site_of(origin)
        .or_else(|| origin.host_str().map(str::to_owned))
        .unwrap_or_else(|| "This page".to_owned())
}

/// What the banner shows for `dialog`; `app` is the name of the app for an `External` one.
pub fn look(dialog: &Dialog, app: Option<&str>) -> Look {
    let site = site_name(&dialog.origin);
    let says = format!("{site} says");
    let ok_cancel = vec![("Cancel", Choice::Cancel), ("OK", Choice::Accept)];
    match &dialog.kind {
        DialogKind::Alert { message } => Look {
            icon: Icon::Globe,
            title: says,
            site: None,
            detail: Some(message.clone()),
            inputs: Inputs::None,
            buttons: vec![("OK", Choice::Accept)],
            warning: false,
        },
        DialogKind::Confirm { message } => Look {
            icon: Icon::Globe,
            title: says,
            site: None,
            detail: Some(message.clone()),
            inputs: Inputs::None,
            buttons: ok_cancel,
            warning: false,
        },
        DialogKind::Prompt { message, default } => Look {
            icon: Icon::Globe,
            title: says,
            site: None,
            detail: Some(message.clone()),
            inputs: Inputs::Text(default.clone()),
            buttons: vec![("Cancel", Choice::Cancel), ("OK", Choice::Submit)],
            warning: false,
        },
        DialogKind::BasicAuth { realm, host } => Look {
            icon: Icon::Lock,
            title: format!("{site} asks you to sign in"),
            site: None,
            detail: Some(if realm.is_empty() {
                host.clone()
            } else {
                format!("\u{201c}{realm}\u{201d} on {host}")
            }),
            inputs: Inputs::Credentials,
            buttons: vec![("Cancel", Choice::Cancel), ("Sign In", Choice::Submit)],
            warning: false,
        },
        DialogKind::CertError { summary } => Look {
            icon: Icon::Alert,
            title: format!("{site}: this connection is not private"),
            site: None,
            detail: Some(summary.clone()),
            inputs: Inputs::None,
            buttons: vec![
                ("Visit anyway (this site)", Choice::Accept),
                ("Go back", Choice::Cancel),
            ],
            warning: true,
        },
        DialogKind::External { url } => {
            let app = app.map_or_else(
                || format!("\u{201c}{}\u{201d}", url.scheme()),
                str::to_owned,
            );
            Look {
                icon: Icon::Globe,
                title: format!("Open {app} to handle this link?"),
                site: None,
                detail: Some(format!("{site} wants to open another app.")),
                inputs: Inputs::None,
                buttons: vec![("Cancel", Choice::Cancel), ("Open", Choice::Accept)],
                warning: false,
            }
        }
        DialogKind::Download { site, name } => Look {
            icon: Icon::Download,
            title: format!("Download \u{201c}{name}\u{201d}?"),
            site: Some(site.clone()),
            detail: Some(
                "The page started it without a click. Download allows this site for now."
                    .to_owned(),
            ),
            inputs: Inputs::None,
            buttons: vec![("Cancel", Choice::Cancel), ("Download", Choice::Accept)],
            warning: false,
        },
        // #80: named by its exact host, the key **Allow** is kept under (`capture_site`), so the
        // person sees which site they let in (`meet.google.com`, not `google.com`).
        DialogKind::Permission { what } => {
            let host = emblem_domain::dialogs::capture_site(&dialog.origin).unwrap_or(site);
            Look {
                icon: match what {
                    Capture::Camera | Capture::CameraAndMicrophone => Icon::Camera,
                    Capture::Microphone => Icon::Microphone,
                },
                title: format!("Use your {}?", what.words()),
                site: Some(host),
                detail: Some("Allow is remembered for this site".to_owned()),
                inputs: Inputs::None,
                buttons: vec![
                    ("Don\u{2019}t Allow", Choice::Cancel),
                    ("Allow", Choice::Accept),
                ],
                warning: false,
            }
        }
    }
}

/// The params of `dialog.answer` for `choice` on dialog `id` of `kind`; `first` and `second` are
/// what the fields hold (a prompt's text; a user name and a password).
pub fn answer_params(
    id: DialogId,
    kind: &DialogKind,
    choice: Choice,
    first: &str,
    second: &str,
) -> Value {
    let answer = match (choice, kind) {
        (Choice::Cancel, _) => json!("cancel"),
        (Choice::Submit, DialogKind::Prompt { .. }) => json!({ "text": first }),
        (Choice::Submit, DialogKind::BasicAuth { .. }) => {
            json!({ "credentials": { "user": first, "password": second } })
        }
        (Choice::Accept | Choice::Submit, _) => json!("accept"),
    };
    json!({ "id": id.0, "answer": answer })
}

/// The banner (see the module docs). It redraws whenever the browser changes.
pub struct DialogBanner {
    browser: Entity<Browser>,
    /// The dialog its fields belong to.
    shown: Option<Dialog>,
    app: Option<String>,
    first: Option<Entity<TextInput>>,
    second: Option<Entity<TextInput>>,
    _inputs: Vec<Subscription>,
    _browser: Subscription,
    /// When the shown dialog came on screen (`click_counts`).
    shown_at: Instant,
    /// The pill's width, and the tallest it gets.
    room: ask_bar::Room,
}

impl DialogBanner {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<DialogBanner>) -> DialogBanner {
        let observed = cx.observe(&browser, |_, _, cx| cx.notify());
        DialogBanner {
            browser,
            shown: None,
            app: None,
            first: None,
            second: None,
            _inputs: Vec::new(),
            _browser: observed,
            shown_at: Instant::now(),
            room: ask_bar::Room::WIDEST,
        }
    }

    pub fn set_room(&mut self, room: ask_bar::Room) {
        self.room = room;
    }

    /// The dialog comes on screen (new, or back from behind an agent's ask): the click guard starts
    /// now. Its first field, if it has one, wants the keyboard.
    pub fn appeared(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<FocusHandle> {
        self.sync(window, cx);
        self.shown_at = Instant::now();
        let first = self.first.as_ref()?;
        Some(first.read(cx).focus_handle().clone())
    }

    /// The fields follow the browser's shown dialog.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.browser.read(cx).state().shown_dialog().cloned();
        if now.as_ref().map(|d| d.id) != self.shown.as_ref().map(|d| d.id) {
            self.show(now, window, cx);
        }
    }

    /// A new dialog is shown (or none): fresh fields, so nothing typed for one goes to another.
    fn show(&mut self, dialog: Option<Dialog>, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_fields(cx);
        self.first = None;
        self.second = None;
        self._inputs.clear();
        self.app = match dialog.as_ref().map(|d| &d.kind) {
            Some(DialogKind::External { url }) => crate::platform::sys::app::app_name_for(url),
            _ => None,
        };
        let inputs = dialog.as_ref().map(|d| look(d, None).inputs);
        match inputs {
            Some(Inputs::Text(default)) => {
                self.first = Some(cx.new(|cx| TextInput::new(default, false, "", cx)));
            }
            Some(Inputs::Credentials) => {
                self.first =
                    Some(cx.new(|cx| TextInput::new(String::new(), false, "User name", cx)));
                self.second =
                    Some(cx.new(|cx| TextInput::new(String::new(), true, "Password", cx)));
            }
            Some(Inputs::None) | None => {}
        }
        for (n, input) in [self.first.clone(), self.second.clone()]
            .into_iter()
            .enumerate()
        {
            if let Some(input) = input {
                let sub = cx.subscribe_in(
                    &input,
                    window,
                    move |this, _, e: &InputEvent, window, cx| {
                        trampoline::guard(|| this.on_input(n, *e, window, cx));
                    },
                );
                self._inputs.push(sub);
            }
        }
        self.shown = dialog;
        self.shown_at = Instant::now();
    }

    fn on_input(&mut self, n: usize, e: InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(choice) = key_answer(e, self.shown_at, Instant::now()) {
            self.answer(choice, cx);
            return;
        }
        match e {
            InputEvent::Submit | InputEvent::Cancel => {}
            InputEvent::Next => {
                let next = if n == 0 { &self.second } else { &self.first };
                if let Some(next) = next.as_ref().or(self.first.as_ref()) {
                    let focus = next.read(cx).focus_handle().clone();
                    window.focus(&focus, cx);
                }
            }
        }
    }

    fn text_of(&self, input: &Option<Entity<TextInput>>, cx: &Context<Self>) -> String {
        input
            .as_ref()
            .map(|i| i.read(cx).text().to_owned())
            .unwrap_or_default()
    }

    fn clear_fields(&mut self, cx: &mut Context<Self>) {
        for input in [&self.first, &self.second].into_iter().flatten() {
            input.update(cx, |i, cx| i.clear(cx));
        }
    }

    /// The person answered the shown dialog with `choice`.
    fn answer(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(dialog) = &self.shown else {
            return;
        };
        let (first, second) = (
            self.text_of(&self.first, cx),
            self.text_of(&self.second, cx),
        );
        let params = answer_params(dialog.id, &dialog.kind, choice, &first, &second);
        drop((first, second));
        self.clear_fields(cx);
        with_browser(&self.browser, cx, |b, cx| b.ui("dialog.answer", params, cx));
    }

    fn button(
        &self,
        n: usize,
        label: &'static str,
        choice: Choice,
        primary: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ask_bar::button(("dialog-button", n), label, primary, theme)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    trampoline::guard(|| {
                        if click_counts(this.shown_at, Instant::now()) {
                            this.answer(choice, cx);
                        }
                    });
                }),
            )
            .into_any_element()
    }
}

impl Render for DialogBanner {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        self.sync(window, cx);
        let Some(dialog) = self.shown.clone() else {
            return div().into_any_element();
        };
        let look = look(&dialog, self.app.as_deref());
        let tone = if look.warning {
            Tone::Alert
        } else {
            Tone::Site
        };
        // Every line wraps: a site's name is never cut, or its end (who it really is) could be.
        let words = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(
                ask_bar::title(look.title.clone()).when(look.warning, |d| d.text_color(theme.warn)),
            )
            .child(
                // The site and a short note share a line; what does not fit goes under it.
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(6.))
                    .children(look.site.clone().map(|site| div().max_w_full().child(site)))
                    .children(
                        look.detail.clone().map(|detail| {
                            div().max_w_full().text_color(theme.ink_dim).child(detail)
                        }),
                    ),
            );
        let mut fields = div().flex().flex_wrap().gap(px(8.)).pt(px(6.));
        for input in [&self.first, &self.second].into_iter().flatten() {
            fields = fields.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        trampoline::guard(ask_bar::take_keyboard);
                    })
                    .child(input.clone()),
            );
        }
        let has_fields = self.first.is_some();
        let words = words.when(has_fields, |d| d.child(fields));
        let last = look.buttons.len().saturating_sub(1);
        let mut buttons = div();
        for (n, (label, choice)) in look.buttons.iter().enumerate() {
            buttons = buttons.child(self.button(n, label, *choice, n == last, theme, cx));
        }
        ask_bar::layout(
            ask_bar::badge(look.icon, tone, theme),
            words.into_any_element(),
            buttons,
            has_fields || self.room.stacks(),
            self.room,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod download_look {
    use super::*;
    use emblem_primitives::DialogId;

    #[test]
    fn a_download_asks_with_its_site_and_name() {
        let dialog = Dialog {
            id: DialogId(1),
            kind: DialogKind::Download {
                site: "files.example".to_owned(),
                name: "x.bin".to_owned(),
            },
            origin: SiteUrl::parse("https://files.example/").unwrap(),
        };
        let look = look(&dialog, None);
        assert_eq!(look.title, "Download \u{201c}x.bin\u{201d}?");
        assert_eq!(look.site.as_deref(), Some("files.example"));
        assert_eq!(look.buttons.last(), Some(&("Download", Choice::Accept)));
    }

    /// #80: the question names the exact host (what **Allow** is kept for) and what is asked;
    /// **Allow** is the answer Enter gives, **Don't Allow** a cancel.
    #[test]
    fn a_camera_question_names_the_host_and_the_devices() {
        let dialog = Dialog {
            id: DialogId(2),
            kind: DialogKind::Permission {
                what: emblem_domain::Capture::CameraAndMicrophone,
            },
            origin: SiteUrl::parse("https://meet.google.com/").unwrap(),
        };
        let look = look(&dialog, None);
        assert_eq!(look.title, "Use your camera and microphone?");
        assert_eq!(look.site.as_deref(), Some("meet.google.com"));
        assert_eq!(
            look.buttons,
            [
                ("Don\u{2019}t Allow", Choice::Cancel),
                ("Allow", Choice::Accept)
            ]
        );
        let params = answer_params(DialogId(2), &dialog.kind, Choice::Accept, "", "");
        assert_eq!(params, serde_json::json!({ "id": 2, "answer": "accept" }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::ExternalUrl;

    fn dialog(kind: DialogKind, origin: &str) -> Dialog {
        Dialog {
            id: DialogId(7),
            kind,
            origin: SiteUrl::parse(origin).unwrap(),
        }
    }

    #[test]
    fn the_banner_names_the_site_not_the_page() {
        let d = dialog(
            DialogKind::Alert {
                message: "Your Mac is infected".to_owned(),
            },
            "https://ads.news.example.co.uk/x",
        );
        let l = look(&d, None);
        assert_eq!(l.title, "example.co.uk says");
        assert_eq!(l.detail.as_deref(), Some("Your Mac is infected"));
        assert_eq!(l.buttons, [("OK", Choice::Accept)]);
        assert_eq!(
            site_name(&SiteUrl::parse("http://127.0.0.1:8080/").unwrap()),
            "127.0.0.1"
        );
        assert_eq!(
            site_name(&SiteUrl::parse("about:blank").unwrap()),
            "This page"
        );
    }

    #[test]
    fn each_kind_has_its_buttons() {
        let cert = look(
            &dialog(
                DialogKind::CertError {
                    summary: "Not private.".to_owned(),
                },
                "https://www.bad.example/",
            ),
            None,
        );
        assert!(cert.warning);
        assert_eq!(
            cert.buttons,
            [
                ("Visit anyway (this site)", Choice::Accept),
                ("Go back", Choice::Cancel)
            ]
        );
        let auth = look(
            &dialog(
                DialogKind::BasicAuth {
                    realm: "Staff".to_owned(),
                    host: "intranet.example".to_owned(),
                },
                "https://intranet.example/",
            ),
            None,
        );
        assert_eq!(auth.inputs, Inputs::Credentials);
        assert_eq!(auth.title, "intranet.example asks you to sign in");
        let ext = dialog(
            DialogKind::External {
                url: ExternalUrl::parse("zoommtg://zoom.us/join").unwrap(),
            },
            "https://meet.example/",
        );
        assert_eq!(
            look(&ext, Some("zoom.us")).title,
            "Open zoom.us to handle this link?"
        );
        assert_eq!(
            look(&ext, None).title,
            "Open \u{201c}zoommtg\u{201d} to handle this link?"
        );
        let prompt = look(
            &dialog(
                DialogKind::Prompt {
                    message: "Name?".to_owned(),
                    default: "Ann".to_owned(),
                },
                "https://a.example/",
            ),
            None,
        );
        assert_eq!(prompt.inputs, Inputs::Text("Ann".to_owned()));
    }

    #[test]
    fn a_click_counts_only_once_the_dialog_has_been_up_half_a_second() {
        let t0 = Instant::now();
        assert!(!click_counts(t0, t0));
        assert!(!click_counts(t0, t0 + Duration::from_millis(499)));
        assert!(click_counts(t0, t0 + CLICK_GUARD));
        assert!(click_counts(t0, t0 + Duration::from_secs(5)));
        // A `now` before it was shown (it cannot happen with `Instant`, but never panics).
        assert!(!click_counts(t0 + Duration::from_secs(1), t0));
    }

    /// Task 4 carry-over (Task 17): the keyboard analogue of the click guard. A page can raise a
    /// prompt or a sign-in just as the person presses Enter (in the page, the field it takes the
    /// keyboard from): Enter counts only once `CLICK_GUARD` has passed. Escape always counts: it
    /// cancels, the answer that gives the page nothing.
    #[test]
    fn enter_waits_for_the_guard_and_escape_does_not() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_millis(100);
        assert!(!key_counts(Choice::Submit, t0, soon));
        assert!(!key_counts(Choice::Accept, t0, soon));
        assert!(key_counts(Choice::Cancel, t0, soon));
        assert!(key_counts(Choice::Cancel, t0, t0));
        assert!(key_counts(Choice::Submit, t0, t0 + CLICK_GUARD));
        assert!(key_counts(Choice::Accept, t0, t0 + CLICK_GUARD));
    }

    /// Task 17 fix round 1 (m-8): what a key in a dialog's field answers, the seam `on_input` acts
    /// on: Enter submits only once the guard has passed, Escape cancels at once, Tab answers nothing.
    #[test]
    fn a_field_key_answers_the_dialog_only_when_it_counts() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_millis(100);
        let later = t0 + CLICK_GUARD;
        assert_eq!(key_answer(InputEvent::Submit, t0, soon), None);
        assert_eq!(
            key_answer(InputEvent::Submit, t0, later),
            Some(Choice::Submit)
        );
        assert_eq!(
            key_answer(InputEvent::Cancel, t0, soon),
            Some(Choice::Cancel)
        );
        assert_eq!(
            key_answer(InputEvent::Cancel, t0, later),
            Some(Choice::Cancel)
        );
        assert_eq!(key_answer(InputEvent::Next, t0, later), None);
    }

    #[test]
    fn answers_are_what_dialog_answer_takes() {
        let auth = DialogKind::BasicAuth {
            realm: String::new(),
            host: "h".to_owned(),
        };
        let prompt = DialogKind::Prompt {
            message: String::new(),
            default: String::new(),
        };
        assert_eq!(
            answer_params(DialogId(3), &auth, Choice::Submit, "ann", "pw"),
            json!({ "id": 3, "answer": { "credentials": { "user": "ann", "password": "pw" } } })
        );
        assert_eq!(
            answer_params(DialogId(3), &prompt, Choice::Submit, "x", ""),
            json!({ "id": 3, "answer": { "text": "x" } })
        );
        assert_eq!(
            answer_params(DialogId(3), &auth, Choice::Cancel, "ann", "pw"),
            json!({ "id": 3, "answer": "cancel" })
        );
        let registry = emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap();
        let spec = registry.get("dialog.answer").unwrap();
        for choice in [Choice::Accept, Choice::Cancel, Choice::Submit] {
            for kind in [&auth, &prompt] {
                let params = answer_params(DialogId(1), kind, choice, "a", "b");
                assert!(spec.check_params(&params).is_ok(), "{params}");
            }
        }
    }
}
