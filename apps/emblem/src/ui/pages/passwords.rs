//! The Passwords page (`emblem://passwords`, P4 decision 19), opened with ⌥⌘L or the App menu's
//! Passwords….
//!
//! - **List and search:** drawn from the state's index (`state.vault.index`, names and sites only),
//!   grouped by site (`manage::by_site`), searched by site or username (`manage::filter`). Opening
//!   the page with no index asks for one (`vault.load`), never while drawing.
//! - **Rows:** the username (or "No username"), ten dots (never the length) or the password shown
//!   for 15 s, and Show/Hide, Copy, Copy username, Edit, Remove. Show and Copy ask Touch ID first
//!   (the keeper, `vault::effects`).
//! - **Add and Edit:** a card with the site, the username and the password. The typed password goes
//!   into a pad (`vault::pad`) and the command carries only its `PadId`; the input is cleared on
//!   submit and on close.
//! - **Remove:** one row's Remove, and "Remove N shown…", each confirmed by a card whose default
//!   (what Return presses) is Cancel.
//! - **Footer:** the "Never saved for" sites with Remove, Import… (a CSV file, or Search's keychain),
//!   the last import's report with the plain-text warning and **Move to Trash**, and the count.
//! - **Flag off:** only the line that says where the switch is.
//!
//! Every click runs its command at the input event with `Call::ui_with_gesture()`; every listener
//! is under `ui::guarded` or `trampoline::guard`. A card takes the keyboard: Tab and the arrows move
//! between its buttons, Return presses the one with the ring, Escape cancels.

use std::collections::BTreeSet;

use crate::platform::sys::trampoline;
use emblem_domain::vault::{Kept, import::ImportReport, manage};
use emblem_domain::{BrowserState, InternalPage};
use emblem_engine::Call;
use emblem_primitives::{LoginId, PadId, Secret};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    MouseButton, Render, RenderOnce, SharedString, Subscription, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use super::PageView;
use crate::app::{Browser, with_browser};
use crate::ui::guarded;
use crate::ui::notice;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;
use crate::vault::effects::VaultCtx;
use crate::vault::import::{PLAINTEXT_WARNING, SEARCH_PROMPT_NOTE, report_lines};

/// What the page says with the `passwords` flag off.
pub const OFF: &str =
    "Turn on Passwords in Settings to save sign-ins and offer them under sign-in fields.";

/// What the page says with the flag on and nothing to list.
pub const EMPTY: &str = "The passwords you save will be listed here.";

/// While the index is read.
pub const LOADING: &str = "Reading the keychain\u{2026}";

/// The last read of the index failed (V-L8: the keychain was locked, its unlock cancelled): the
/// page says so, with Try Again, instead of reading forever.
pub const LIST_FAILED: &str = "Couldn't read the keychain.";

/// What a search that finds nothing says.
pub const NOTHING_FOUND: &str = "No passwords match.";

/// A row whose username is empty (a password-only sign-in).
pub const NO_USERNAME: &str = "No username";

/// A hidden password: always ten dots, never its length (Search's rule).
pub const DOTS: &str =
    "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

/// The page's one line for `state` on macOS (`pc == false`) or Windows (`pc == true`, parity
/// `B-03`/`G-03`): when the web engine cannot handle sign-in forms on Windows, say so directly
/// instead of pointing to a dimmed Settings switch.
pub fn line_for(state: &BrowserState, pc: bool) -> &'static str {
    if pc && !state.has_sign_in_forms {
        return crate::ui::os_copy::for_pc(true).passwords_not_on_os;
    }
    if state.settings.flags.passwords {
        EMPTY
    } else {
        OFF
    }
}

/// The page's one line for `state` (the placeholder's, and the flag-off page's).
pub fn line(state: &BrowserState) -> &'static str {
    line_for(state, crate::ui::os_copy::IS_WINDOWS)
}

/// The page as the slot draws it: the unavailable/switch line when off or unsupported on Windows,
/// else the page's view.
pub fn page(state: &BrowserState, browser: &Entity<Browser>) -> AnyElement {
    let pc = crate::ui::os_copy::IS_WINDOWS;
    if (pc && !state.has_sign_in_forms) || !state.settings.flags.passwords {
        return PageView {
            title: InternalPage::Passwords.title(),
            empty: line(state),
        }
        .into_any_element();
    }
    PasswordsSlot {
        browser: browser.clone(),
    }
    .into_any_element()
}

// ---- the pure part ----------------------------------------------------------------------------

/// One site's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub site: String,
    pub rows: Vec<Row>,
}

/// One saved sign-in as a row draws it (no secret: the dots or the reveal come at draw time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub login: LoginId,
    pub site: String,
    /// The username, or `NO_USERNAME`.
    pub user: String,
    pub no_user: bool,
}

/// The groups the page lists for `kept` and the search `query`: by site, then each site's rows;
/// a site with no row that matches is left out.
pub fn groups(kept: &[Kept], query: &str) -> Vec<Group> {
    let shown: BTreeSet<LoginId> = if query.trim().is_empty() {
        kept.iter().map(|k| k.id).collect()
    } else {
        manage::filter(kept, query.trim()).into_iter().collect()
    };
    manage::by_site(kept)
        .into_iter()
        .filter_map(|(site, ids)| {
            let rows: Vec<Row> = ids
                .into_iter()
                .filter(|id| shown.contains(id))
                .filter_map(|id| kept.iter().find(|k| k.id == id))
                .map(|k| Row {
                    login: k.id,
                    site: k.site.text(),
                    user: if k.user.is_empty() {
                        NO_USERNAME.to_owned()
                    } else {
                        k.user.as_str().to_owned()
                    },
                    no_user: k.user.is_empty(),
                })
                .collect();
            (!rows.is_empty()).then(|| Group {
                site: site.text(),
                rows,
            })
        })
        .collect()
}

/// Every login the groups show (what "Remove N shown…" removes).
pub fn shown_logins(groups: &[Group]) -> Vec<LoginId> {
    groups
        .iter()
        .flat_map(|g| g.rows.iter().map(|r| r.login))
        .collect()
}

/// "1 password", "12 passwords".
pub fn count_line(n: usize) -> String {
    match n {
        1 => "1 password".to_owned(),
        n => format!("{n} passwords"),
    }
}

/// The longest part (the site, the username) of an entry's name a card shows, in characters; a
/// cut one ends in an ellipsis.
pub const ENTRY_PART_CHARS: usize = 40;

/// `text` as part of a sentence: no control or direction-changing characters (a username is
/// whatever a site or an import put there), blanks run together, cut at `ENTRY_PART_CHARS`.
fn entry_part(text: &str) -> String {
    let clean: String = text
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .collect();
    let words = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    let mut part: String = chars.by_ref().take(ENTRY_PART_CHARS).collect();
    if chars.next().is_some() {
        part.push('\u{2026}');
    }
    part
}

/// How a card names one saved sign-in: "alice on example.com", or the site alone when it has no
/// username (`user` empty). Built from the row's site and username only: never the password,
/// which the page does not have.
pub fn entry_name(site: &str, user: &str) -> String {
    let site = entry_part(site);
    let user = entry_part(user);
    if user.is_empty() {
        site
    } else {
        format!("{user} on {site}")
    }
}

/// The question before a remove of `n` sign-ins; one row's Remove names its entry (`entry`, from
/// `entry_name`).
pub fn remove_question(n: usize, entry: Option<&str>) -> String {
    match n {
        1 => match entry.filter(|name| !name.is_empty()) {
            Some(name) => format!("Remove the password for {name} from your keychain?"),
            None => "Remove this password from your keychain?".to_owned(),
        },
        n => format!("Remove these {n} passwords from your keychain?"),
    }
}

/// `vault.edit`'s params: only what changed, and the pad when a new password was typed.
pub fn edit_params(
    login: LoginId,
    old: (&str, &str),
    new: (&str, &str),
    pad: Option<PadId>,
) -> Value {
    let mut params = json!({ "login": login });
    if new.0.trim() != old.0 {
        params["site"] = json!(new.0.trim());
    }
    if new.1.trim() != old.1 {
        params["user"] = json!(new.1.trim());
    }
    if let Some(pad) = pad {
        params["pad"] = json!(pad);
    }
    params
}

/// A card of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Card {
    Add,
    Edit {
        login: LoginId,
        site: String,
        user: String,
    },
    Remove {
        logins: Vec<LoginId>,
        /// The entry's name (`entry_name`) when one row's Remove opened the card.
        entry: Option<String>,
    },
    Import,
    FromSearch,
}

/// A button of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Cancel,
    Save,
    Remove,
    Csv,
    Search,
    Import,
}

impl Button {
    pub fn label(self) -> &'static str {
        match self {
            Button::Cancel => "Cancel",
            Button::Save => "Save",
            Button::Remove => "Remove",
            Button::Csv => "A CSV File\u{2026}",
            Button::Search => "From Search\u{2026}",
            Button::Import => "Import",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Button::Cancel => "passwords-card-cancel",
            Button::Save => "passwords-card-save",
            Button::Remove => "passwords-card-remove",
            Button::Csv => "passwords-card-csv",
            Button::Search => "passwords-card-search",
            Button::Import => "passwords-card-import",
        }
    }
}

/// The card's buttons, in order (Tab order), Cancel first.
pub fn buttons(card: &Card) -> Vec<Button> {
    match card {
        Card::Add | Card::Edit { .. } => vec![Button::Cancel, Button::Save],
        Card::Remove { .. } => vec![Button::Cancel, Button::Remove],
        Card::Import => vec![Button::Cancel, Button::Csv, Button::Search],
        Card::FromSearch => vec![Button::Cancel, Button::Import],
    }
}

/// What Return presses on a card just opened. **Every destructive or prompting card defaults to
/// Cancel**; only Add and Edit default to Save (Return in their fields).
pub fn default_button(card: &Card) -> Button {
    match card {
        Card::Add | Card::Edit { .. } => Button::Save,
        Card::Remove { .. } | Card::Import | Card::FromSearch => Button::Cancel,
    }
}

/// The button a key moves the ring to from `at`, among `order` (Tab, the arrows; wraps).
pub fn step(order: &[Button], at: Button, back: bool) -> Button {
    let n = order.len();
    let i = order.iter().position(|b| *b == at).unwrap_or(0);
    let next = if back {
        (i + n - 1) % n.max(1)
    } else {
        (i + 1) % n.max(1)
    };
    order.get(next).copied().unwrap_or(at)
}

/// Runs `id` with a gesture (the click or the key that called this), as the person's own action;
/// a refusal or a failure goes to the notice bar. Answers the command's answer.
fn gesture(browser: &Entity<Browser>, id: &str, params: Value, cx: &mut App) -> Option<Value> {
    with_browser(browser, cx, |b, cx| {
        let out = b.run(id, params, Call::ui_with_gesture(), cx);
        let shown = match out {
            Ok(emblem_engine::Outcome::Ready(v)) => Ok(v),
            Ok(emblem_engine::Outcome::Pending(_)) => return None,
            Err(e) => Err(e),
        };
        if let Some(said) = notice::for_result(id, &shown) {
            b.show_notice(said, cx);
        }
        shown.ok()
    })
}

// ---- the view ---------------------------------------------------------------------------------

/// The page in the slot: its entity lives while it is drawn in consecutive frames
/// (`use_keyed_state`), and goes when another page takes the slot (taking the password shown and
/// the pads with it: `PasswordsPage`'s `Drop`).
#[derive(IntoElement)]
struct PasswordsSlot {
    browser: Entity<Browser>,
}

impl RenderOnce for PasswordsSlot {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let browser = self.browser;
        window
            .use_keyed_state("passwords-page", cx, move |_, cx| {
                PasswordsPage::new(browser, cx)
            })
            .into_any_element()
    }
}

/// The page's view: the search, the card that is open, and its inputs.
pub struct PasswordsPage {
    browser: Entity<Browser>,
    search: Entity<TextInput>,
    site: Entity<TextInput>,
    user: Entity<TextInput>,
    password: Entity<TextInput>,
    card: Option<Card>,
    /// The card button with the ring (Return presses it).
    focus: Button,
    card_focus: FocusHandle,
    /// `vault.load` was asked for the index that is missing now.
    asked_load: bool,
    _subscriptions: Vec<Subscription>,
}

impl Drop for PasswordsPage {
    fn drop(&mut self) {
        // Leaving the page: nothing typed or shown outlives it.
        if let Some(ctx) = self.vault_ctx_unchecked() {
            ctx.with(|k| k.forget_page());
        }
    }
}

/// The field Tab goes to from field `at` of `count` in the Add form (site, username, password): the
/// next one, and from the last back to the first.
fn next_field(at: usize, count: usize) -> usize {
    if count == 0 { 0 } else { (at + 1) % count }
}

impl PasswordsPage {
    fn new(browser: Entity<Browser>, cx: &mut Context<PasswordsPage>) -> PasswordsPage {
        let search = cx
            .new(|cx| TextInput::new(String::new(), false, "Search passwords", cx).width(px(360.)));
        let site = cx.new(|cx| TextInput::new(String::new(), false, "https://example.com", cx));
        let user = cx.new(|cx| TextInput::new(String::new(), false, "Username", cx));
        let password = cx.new(|cx| TextInput::new(String::new(), true, "Password", cx));
        let mut subscriptions = vec![
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, input, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Cancel) {
                    input.update(cx, |i, cx| i.clear(cx));
                }
            }),
            crate::ui::windows::follow(&browser, cx, |this, cx| {
                trampoline::guard(|| this.sync(cx));
            }),
        ];
        for input in [&site, &user, &password] {
            subscriptions.push(cx.subscribe(input, |this, from, e: &InputEvent, cx| {
                trampoline::guard(|| match e {
                    InputEvent::Submit => this.press(Button::Save, cx),
                    InputEvent::Cancel => this.close(cx),
                    // Tab: the keyboard goes to the next field of the form (QA pass C: it went
                    // nowhere, so a person who tabbed to the password typed it, in plain text, into
                    // the site field).
                    InputEvent::Next => this.focus_next_field(&from, cx),
                });
            }));
        }
        // The page may be on screen from the start: ask for the index once it is built.
        cx.spawn(
            async move |this: gpui::WeakEntity<PasswordsPage>, cx: &mut gpui::AsyncApp| {
                let _gone = this.update(cx, |page, cx| trampoline::guard(|| page.sync(cx)));
            },
        )
        .detach();
        PasswordsPage {
            browser,
            search,
            site,
            user,
            password,
            card: None,
            focus: Button::Cancel,
            card_focus: cx.focus_handle(),
            asked_load: false,
            _subscriptions: subscriptions,
        }
    }

    /// Tab in the Add form: the field after `from` takes the keyboard (`next_field`). Done once the
    /// event that asked has finished (`defer`): the window is being updated now.
    fn focus_next_field(&mut self, from: &Entity<TextInput>, cx: &mut Context<PasswordsPage>) {
        let fields = [&self.site, &self.user, &self.password];
        let Some(at) = fields.iter().position(|field| *field == from) else {
            return;
        };
        let to = fields[next_field(at, fields.len())]
            .read(cx)
            .focus_handle()
            .clone();
        // The person is typing in it, so the app's active window is the one the field is in.
        let Some(window) = cx.active_window() else {
            return;
        };
        cx.defer(move |cx| {
            let _gone = cx.update_window(window, |_, window, cx| window.focus(&to, cx));
        });
    }

    /// The keeper, if the app has one yet.
    fn vault_ctx(&self, cx: &App) -> Option<VaultCtx> {
        VaultCtx::find(cx)
    }

    /// For `Drop`, which has no context: the keeper is found through the browser's global the
    /// last time the page drew (`seen`).
    fn vault_ctx_unchecked(&self) -> Option<VaultCtx> {
        SEEN.with(|s| s.borrow().clone())
    }

    fn on_screen(&self, cx: &App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .and_then(|t| t.url.as_ref())
            .and_then(InternalPage::from_url)
            == Some(InternalPage::Passwords)
    }

    /// The state changed: ask for the index if it is missing (once), close a card whose subject
    /// went, and hide what is shown when the flag went off.
    fn sync(&mut self, cx: &mut Context<PasswordsPage>) {
        let state = self.browser.read(cx).state();
        let on = state.settings.flags.passwords;
        let missing = state.vault.index.is_none();
        if !on {
            if let Some(ctx) = self.vault_ctx(cx) {
                ctx.with(|k| k.forget_page());
            }
            self.close(cx);
            return;
        }
        if !missing {
            self.asked_load = false;
        } else if !self.asked_load && self.on_screen(cx) {
            self.asked_load = true;
            with_browser(&self.browser, cx, |b, cx| {
                b.ui("vault.load", json!({}), cx);
            });
        }
        cx.notify();
    }

    fn open(&mut self, card: Card, window: &mut Window, cx: &mut Context<PasswordsPage>) {
        self.clear_inputs(cx);
        match &card {
            Card::Edit { site, user, .. } => {
                let (site, user) = (site.clone(), user.clone());
                self.site.update(cx, |i, cx| {
                    *i = TextInput::new(site, false, "https://example.com", cx)
                });
                self.user
                    .update(cx, |i, cx| *i = TextInput::new(user, false, "Username", cx));
            }
            Card::Add | Card::Remove { .. } | Card::Import | Card::FromSearch => {}
        }
        self.focus = default_button(&card);
        let takes = match card {
            Card::Add | Card::Edit { .. } => self.site.read(cx).focus_handle().clone(),
            _ => self.card_focus.clone(),
        };
        self.card = Some(card);
        window.focus(&takes, cx);
        cx.notify();
    }

    fn clear_inputs(&mut self, cx: &mut Context<PasswordsPage>) {
        for input in [&self.site, &self.user, &self.password] {
            input.update(cx, |i, cx| i.clear(cx));
        }
    }

    /// The card closes; its inputs are emptied (the typed password with them).
    fn close(&mut self, cx: &mut Context<PasswordsPage>) {
        self.clear_inputs(cx);
        if self.card.take().is_some() {
            cx.notify();
        }
    }

    /// A card's button, pressed (a click, or Return on the ring).
    fn press(&mut self, button: Button, cx: &mut Context<PasswordsPage>) {
        let Some(card) = self.card.clone() else {
            return;
        };
        match (card, button) {
            (_, Button::Cancel) => self.close(cx),
            (Card::Add, Button::Save) => {
                let site = self.site.read(cx).text().trim().to_owned();
                let user = self.user.read(cx).text().trim().to_owned();
                let typed = self.password.read(cx).text().to_owned();
                self.password.update(cx, |i, cx| i.clear(cx));
                if typed.is_empty() {
                    return;
                }
                let pad = self.pad(Secret::new(typed), cx);
                let Some(pad) = pad else {
                    return;
                };
                let done = gesture(
                    &self.browser,
                    "vault.add",
                    json!({ "site": site, "user": user, "pad": pad }),
                    cx,
                );
                self.after_pad(pad, done.is_some(), cx);
            }
            (Card::Edit { login, site, user }, Button::Save) => {
                let new_site = self.site.read(cx).text().to_owned();
                let new_user = self.user.read(cx).text().to_owned();
                let typed = self.password.read(cx).text().to_owned();
                self.password.update(cx, |i, cx| i.clear(cx));
                let pad = if typed.is_empty() {
                    None
                } else {
                    self.pad(Secret::new(typed), cx)
                };
                let params = edit_params(login, (&site, &user), (&new_site, &new_user), pad);
                let done = gesture(&self.browser, "vault.edit", params, cx);
                match pad {
                    Some(pad) => self.after_pad(pad, done.is_some(), cx),
                    None if done.is_some() => self.close(cx),
                    None => {}
                }
            }
            (Card::Remove { logins, .. }, Button::Remove) => {
                gesture(
                    &self.browser,
                    "vault.delete",
                    json!({ "logins": logins }),
                    cx,
                );
                self.close(cx);
            }
            (Card::Import, Button::Csv) => {
                self.close(cx);
                gesture(
                    &self.browser,
                    "vault.import",
                    json!({ "source": "csv" }),
                    cx,
                );
            }
            (Card::Import, Button::Search) => {
                self.card = Some(Card::FromSearch);
                self.focus = default_button(&Card::FromSearch);
                cx.notify();
            }
            (Card::FromSearch, Button::Import) => {
                self.close(cx);
                gesture(
                    &self.browser,
                    "vault.import",
                    json!({ "source": "search" }),
                    cx,
                );
            }
            _ => {}
        }
    }

    /// Holds `secret` in a pad for the command that follows.
    fn pad(&mut self, secret: Secret, cx: &mut Context<PasswordsPage>) -> Option<PadId> {
        self.vault_ctx(cx)?.with(|k| k.pads.put(secret))
    }

    /// The command that carried `pad` answered: on a refusal the pad is dropped here (nobody else
    /// will take it), and the card stays open to be fixed; on success it closes.
    fn after_pad(&mut self, pad: PadId, ok: bool, cx: &mut Context<PasswordsPage>) {
        if !ok {
            if let Some(ctx) = self.vault_ctx(cx) {
                ctx.with(|k| k.pads.drop_pad(pad));
            }
            return;
        }
        self.close(cx);
    }

    fn card_key(&mut self, e: &KeyDownEvent, cx: &mut Context<PasswordsPage>) {
        let m = &e.keystroke.modifiers;
        if m.platform || m.control || m.alt || m.function {
            return;
        }
        let Some(card) = self.card.clone() else {
            return;
        };
        let order = buttons(&card);
        match e.keystroke.key.as_str() {
            "tab" => self.focus = step(&order, self.focus, m.shift),
            "right" | "down" => self.focus = step(&order, self.focus, false),
            "left" | "up" => self.focus = step(&order, self.focus, true),
            "enter" | "space" => {
                let pressed = self.focus;
                self.press(pressed, cx);
            }
            "escape" => self.close(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        theme: Theme,
        ring: bool,
        cx: &mut Context<PasswordsPage>,
        on: impl Fn(&mut PasswordsPage, &mut Window, &mut Context<PasswordsPage>) + 'static,
    ) -> AnyElement {
        div()
            .id(id.into())
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(if ring { theme.accent } else { theme.rule })
            .text_size(px(12.))
            .text_color(theme.ink)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(guarded(
                    move |this: &mut PasswordsPage,
                          _: &gpui::MouseUpEvent,
                          window: &mut Window,
                          cx: &mut Context<PasswordsPage>| {
                        on(this, window, cx);
                        cx.stop_propagation();
                    },
                )),
            )
            .child(label.into())
            .into_any_element()
    }

    fn card_view(&self, theme: Theme, cx: &mut Context<PasswordsPage>) -> Option<AnyElement> {
        let card = self.card.clone()?;
        let title: String = match &card {
            Card::Add => "Add a password".to_owned(),
            Card::Edit { .. } => "Edit the password".to_owned(),
            Card::Remove { logins, entry } => remove_question(logins.len(), entry.as_deref()),
            Card::Import => "Import passwords from\u{2026}".to_owned(),
            Card::FromSearch => SEARCH_PROMPT_NOTE.to_owned(),
        };
        let mut panel = div()
            .id("passwords-card")
            .track_focus(&self.card_focus)
            .on_key_down(cx.listener(guarded(
                |this: &mut PasswordsPage,
                 e: &KeyDownEvent,
                 _: &mut Window,
                 cx: &mut Context<PasswordsPage>| this.card_key(e, cx),
            )))
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .my(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.rule)
            .bg(theme.panel)
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(title),
            );
        if matches!(card, Card::Add | Card::Edit { .. }) {
            let edit = matches!(card, Card::Edit { .. });
            panel = panel
                .child(self.site.clone())
                .child(self.user.clone())
                .child(self.password.clone());
            if edit {
                panel = panel.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.ink_dim)
                        .child("Leave the password empty to keep the one saved."),
                );
            }
        }
        let mut row = div().flex().gap(px(8.)).justify_end();
        for b in buttons(&card) {
            row = row.child(self.button(
                b.id(),
                b.label(),
                theme,
                self.focus == b,
                cx,
                move |this, _, cx| {
                    this.focus = b;
                    this.press(b, cx);
                    cx.notify();
                },
            ));
        }
        Some(panel.child(row).into_any_element())
    }

    fn row_view(
        &self,
        n: usize,
        row: &Row,
        shown: Option<SharedString>,
        theme: Theme,
        cx: &mut Context<PasswordsPage>,
    ) -> AnyElement {
        let login = row.login;
        let revealed = shown.is_some();
        // Hidden: ten dots, whatever the length. Shown: the reveal's one shared text (V-L10).
        let secret_text: SharedString = shown.unwrap_or_else(|| DOTS.into());
        let (site, user) = (
            row.site.clone(),
            if row.no_user {
                String::new()
            } else {
                row.user.clone()
            },
        );
        // What the Remove card calls this entry: its site and username, never its password.
        let entry = entry_name(&site, &user);
        div()
            .id(("passwords-row", n))
            .flex()
            .items_center()
            .gap(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(theme.rule)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .text_color(if row.no_user {
                        theme.ink_dim
                    } else {
                        theme.ink
                    })
                    .truncate()
                    .child(row.user.clone()),
            )
            .child(
                div()
                    .w(px(160.))
                    .text_size(px(13.))
                    .text_color(theme.ink_dim)
                    .truncate()
                    .child(secret_text),
            )
            .child(self.button(
                ("passwords-show", n),
                if revealed { "Hide" } else { "Show" },
                theme,
                false,
                cx,
                move |this, _, cx| {
                    if revealed {
                        if let Some(ctx) = this.vault_ctx(cx) {
                            ctx.with(|k| k.reveal.hide());
                        }
                        cx.notify();
                    } else {
                        gesture(&this.browser, "vault.reveal", json!({ "login": login }), cx);
                    }
                },
            ))
            .child(self.button(
                ("passwords-copy", n),
                "Copy",
                theme,
                false,
                cx,
                move |this, _, cx| {
                    gesture(
                        &this.browser,
                        "vault.copyPassword",
                        json!({ "login": login }),
                        cx,
                    );
                },
            ))
            .child(self.button(
                ("passwords-copy-user", n),
                "Copy Username",
                theme,
                false,
                cx,
                move |this, _, cx| {
                    gesture(
                        &this.browser,
                        "vault.copyUsername",
                        json!({ "login": login }),
                        cx,
                    );
                },
            ))
            .child(self.button(
                ("passwords-edit", n),
                "Edit",
                theme,
                false,
                cx,
                move |this, window, cx| {
                    let card = Card::Edit {
                        login,
                        site: site.clone(),
                        user: user.clone(),
                    };
                    this.open(card, window, cx);
                },
            ))
            .child(self.button(
                ("passwords-remove", n),
                "Remove",
                theme,
                false,
                cx,
                move |this, window, cx| {
                    this.open(
                        Card::Remove {
                            logins: vec![login],
                            entry: Some(entry.clone()),
                        },
                        window,
                        cx,
                    );
                },
            ))
            .into_any_element()
    }

    fn report_view(
        &self,
        report: &ImportReport,
        theme: Theme,
        cx: &mut Context<PasswordsPage>,
    ) -> AnyElement {
        let mut view = div().flex().flex_col().gap(px(4.)).py(px(8.));
        for line in report_lines(report) {
            view = view.child(div().text_size(px(12.)).text_color(theme.ink).child(line));
        }
        let trashable = report.plaintext_file
            && self
                .vault_ctx(cx)
                .and_then(|ctx| ctx.with(|k| k.import.path.is_some()))
                .unwrap_or(false);
        if trashable {
            view = view.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.warn)
                            .child(PLAINTEXT_WARNING),
                    )
                    .child(self.button(
                        "passwords-trash",
                        "Move to Trash",
                        theme,
                        false,
                        cx,
                        |this, _, cx| {
                            with_browser(&this.browser, cx, |_, cx| {
                                crate::vault::effects::trash_imported_file(cx);
                            });
                        },
                    )),
            );
        }
        view.into_any_element()
    }
}

thread_local! {
    /// The keeper the page last drew with, for its `Drop` (main thread only).
    static SEEN: std::cell::RefCell<Option<VaultCtx>> = const { std::cell::RefCell::new(None) };
}

impl Render for PasswordsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let ctx = self.vault_ctx(cx);
        SEEN.with(|s| *s.borrow_mut() = ctx.clone());
        let state = self.browser.read(cx).state();
        let index = state.vault.index.clone();
        let never: Vec<String> = state.vault.never.iter().cloned().collect();
        let last_import = state.vault.last_import.clone();
        let query = self.search.read(cx).text().to_owned();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .pb(px(12.))
            .child(
                div()
                    .text_size(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(InternalPage::Passwords.title()),
            )
            .child(self.button(
                "passwords-add",
                "Add\u{2026}",
                theme,
                false,
                cx,
                |this, window, cx| {
                    this.open(Card::Add, window, cx);
                },
            ));
        let mut list = div().flex().flex_col().w_full();
        let mut count = 0;
        match &index {
            None if ctx.as_ref().and_then(|c| c.with(|k| k.list_failed())) == Some(true) => {
                list = list.child(
                    div()
                        .py(px(24.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .text_color(theme.ink_dim)
                        .child(LIST_FAILED)
                        .child(self.button(
                            "passwords-try-again",
                            "Try Again",
                            theme,
                            false,
                            cx,
                            |this, _, cx| {
                                with_browser(&this.browser, cx, |b, cx| {
                                    b.ui("vault.load", json!({}), cx);
                                });
                                cx.notify();
                            },
                        )),
                );
            }
            None => {
                list = list.child(
                    div()
                        .py(px(24.))
                        .text_size(px(13.))
                        .text_color(theme.ink_dim)
                        .child(LOADING),
                );
            }
            Some(kept) => {
                count = kept.len();
                let groups = groups(kept, &query);
                if groups.is_empty() {
                    list = list.child(
                        div()
                            .py(px(24.))
                            .text_size(px(13.))
                            .text_color(theme.ink_dim)
                            .child(if kept.is_empty() {
                                EMPTY
                            } else {
                                NOTHING_FOUND
                            }),
                    );
                }
                let shown_all = shown_logins(&groups);
                if !query.trim().is_empty() && !shown_all.is_empty() {
                    let logins = shown_all.clone();
                    list = list.child(div().flex().justify_end().py(px(4.)).child(self.button(
                        "passwords-remove-shown",
                        format!("Remove {} Shown\u{2026}", shown_all.len()),
                        theme,
                        false,
                        cx,
                        move |this, window, cx| {
                            this.open(
                                Card::Remove {
                                    logins: logins.clone(),
                                    entry: None,
                                },
                                window,
                                cx,
                            );
                        },
                    )));
                }
                let mut n = 0;
                for group in &groups {
                    list = list.child(
                        div()
                            .pt(px(14.))
                            .pb(px(2.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.ink_dim)
                            .child(group.site.clone()),
                    );
                    for row in &group.rows {
                        let shown = ctx
                            .as_ref()
                            .and_then(|c| c.with(|k| k.reveal.shown_text(row.login)))
                            .flatten();
                        list = list.child(self.row_view(n, row, shown, theme, cx));
                        n += 1;
                    }
                }
            }
        }
        let mut foot = div().flex().flex_col().w_full().gap(px(6.)).pt(px(20.));
        if !never.is_empty() {
            foot = foot.child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink_dim)
                    .child("Never saved for"),
            );
            for (n, site) in never.into_iter().enumerate() {
                let remove = site.clone();
                foot = foot.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(theme.ink)
                                .child(site),
                        )
                        .child(self.button(
                            ("passwords-never-remove", n),
                            "Remove",
                            theme,
                            false,
                            cx,
                            move |this, _, cx| {
                                gesture(
                                    &this.browser,
                                    "vault.removeNever",
                                    json!({ "site": remove }),
                                    cx,
                                );
                            },
                        )),
                );
            }
        }
        if let Some(report) = &last_import {
            foot = foot.child(self.report_view(report, theme, cx));
        }
        foot = foot.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(self.button(
                    "passwords-import",
                    "Import\u{2026}",
                    theme,
                    false,
                    cx,
                    |this, window, cx| {
                        this.open(Card::Import, window, cx);
                    },
                ))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.ink_dim)
                        .child(count_line(count)),
                ),
        );
        div()
            .id("passwords-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.))
                    .px(px(24.))
                    .py(px(28.))
                    .child(header)
                    .children(self.card_view(theme, cx))
                    .child(div().pb(px(4.)).child(self.search.clone()))
                    .child(list)
                    .child(foot),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::vault::Site;
    use emblem_primitives::Username;

    #[test]
    fn the_line_follows_the_flag() {
        let mut st = BrowserState::default();
        assert_eq!(line_for(&st, false), OFF);
        // On Windows without `sign_in_forms`, the page says Passwords are not available yet
        // instead of pointing to a dimmed Settings switch (parity B-03, G-03).
        assert_eq!(
            line_for(&st, true),
            crate::ui::os_copy::OsCopy::WINDOWS.passwords_not_on_os
        );
        st.settings.flags.passwords = true;
        assert_eq!(line_for(&st, false), EMPTY);
        assert_eq!(
            line_for(&st, true),
            crate::ui::os_copy::OsCopy::WINDOWS.passwords_not_on_os
        );
        st.has_sign_in_forms = true;
        assert_eq!(line_for(&st, true), EMPTY);
        st.settings.flags.passwords = false;
        assert_eq!(line_for(&st, true), OFF);
        assert_eq!(line(&st), line_for(&st, crate::ui::os_copy::IS_WINDOWS));
        assert_eq!(InternalPage::Passwords.title(), "Passwords");
    }

    #[test]
    fn a_hidden_password_is_always_ten_dots() {
        assert_eq!(DOTS.chars().count(), 10);
        assert!(DOTS.chars().all(|c| c == '\u{2022}'));
    }

    #[test]
    fn every_destructive_or_prompting_card_defaults_to_cancel() {
        for card in [
            Card::Remove {
                logins: vec![LoginId(1)],
                entry: None,
            },
            Card::Import,
            Card::FromSearch,
        ] {
            assert_eq!(default_button(&card), Button::Cancel, "{card:?}");
            assert_eq!(buttons(&card).first(), Some(&Button::Cancel), "{card:?}");
        }
        assert_eq!(default_button(&Card::Add), Button::Save);
    }

    #[test]
    fn the_keyboard_moves_the_ring_round_the_buttons() {
        let order = buttons(&Card::Import);
        assert_eq!(step(&order, Button::Cancel, false), Button::Csv);
        assert_eq!(step(&order, Button::Search, false), Button::Cancel);
        assert_eq!(step(&order, Button::Cancel, true), Button::Search);
    }

    #[test]
    fn an_edit_sends_only_what_changed() {
        let p = edit_params(
            LoginId(3),
            ("https://example.com", "t4-user"),
            ("https://example.com", "t4-user"),
            None,
        );
        assert_eq!(p, json!({ "login": 3 }));
        let p = edit_params(
            LoginId(3),
            ("https://example.com", "t4-user"),
            (" https://example.org ", "t4-user2"),
            Some(PadId(9)),
        );
        assert_eq!(
            p,
            json!({ "login": 3, "site": "https://example.org", "user": "t4-user2", "pad": 9 })
        );
    }

    #[test]
    fn counts_and_questions_read_as_sentences() {
        assert_eq!(count_line(1), "1 password");
        assert_eq!(count_line(0), "0 passwords");
        assert_eq!(
            remove_question(1, None),
            "Remove this password from your keychain?"
        );
        assert_eq!(
            remove_question(3, None),
            "Remove these 3 passwords from your keychain?"
        );
    }

    /// QA: the card before one row's Remove did not say which entry it removes.
    #[test]
    fn one_rows_remove_names_its_entry_never_its_password() {
        let name = entry_name("example.com", "alice@example.com");
        assert_eq!(name, "alice@example.com on example.com");
        assert_eq!(
            remove_question(1, Some(&name)),
            "Remove the password for alice@example.com on example.com from your keychain?"
        );
        // No username: the site alone.
        assert_eq!(entry_name("example.com", ""), "example.com");
        assert_eq!(
            remove_question(1, Some("example.com")),
            "Remove the password for example.com from your keychain?"
        );
        // Many: the count, never one name.
        assert_eq!(
            remove_question(2, Some(&name)),
            "Remove these 2 passwords from your keychain?"
        );
        // Long parts are cut, each with an ellipsis; control and direction marks never show.
        let long = entry_name(&format!("{}.example", "s".repeat(80)), &"u".repeat(80));
        let (user, site) = long.split_once(" on ").unwrap_or_default();
        assert_eq!(user.chars().count(), ENTRY_PART_CHARS + 1);
        assert!(user.ends_with('\u{2026}') && site.ends_with('\u{2026}'));
        let odd = entry_name("example.com", "bob\n\u{202e}evil\u{0007}  x");
        assert_eq!(odd, "bobevil x on example.com");
        // What the page draws for a row's Remove is built from the row's site and username.
        let row_group = groups(&[kept(1, "https://example.com", "alice")], "");
        let row = row_group
            .first()
            .and_then(|g| g.rows.first())
            .map(|r| entry_name(&r.site, if r.no_user { "" } else { &r.user }));
        assert_eq!(row.as_deref(), Some("alice on https://example.com"));
    }

    fn kept(id: u64, site: &str, user: &str) -> Kept {
        Kept {
            id: LoginId(id),
            site: Site::parse(site).unwrap(),
            user: Username::new(user).unwrap(),
            last_used_s: None,
        }
    }

    /// B's real `manage::by_site` and `manage::filter` (the seam with Stream B).
    #[test]
    fn rows_group_by_site_and_search_by_site_or_username() {
        let all = vec![
            kept(1, "https://a.example", "t4-user"),
            kept(2, "https://a.example", ""),
            kept(3, "https://b.example", "t4-other"),
        ];
        let g = groups(&all, "");
        assert_eq!(g.len(), 2);
        assert_eq!(shown_logins(&g).len(), 3);
        assert!(
            g.iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.no_user && r.user == NO_USERNAME)
        );
        let g = groups(&all, "OTHER");
        assert_eq!(shown_logins(&g), vec![LoginId(3)]);
        let g = groups(&all, "a.example");
        assert_eq!(shown_logins(&g).len(), 2);
    }
    /// QA pass C: Tab did nothing in the Add form, so a password typed after a Tab landed, in plain
    /// text, in the site field. Tab goes site -> username -> password -> site.
    #[test]
    fn tab_walks_the_add_form_fields_in_order_and_wraps() {
        assert_eq!(next_field(0, 3), 1, "site to username");
        assert_eq!(next_field(1, 3), 2, "username to password");
        assert_eq!(next_field(2, 3), 0, "password back to site");
        assert_eq!(next_field(0, 0), 0, "no field: no panic");
        // Every field of the form asks for it (a field left out would trap the keyboard).
        let source = include_str!("passwords.rs");
        assert!(
            source.contains("InputEvent::Next => this.focus_next_field(&from, cx)"),
            "the form's fields must all run `focus_next_field` on Tab"
        );
    }
}
