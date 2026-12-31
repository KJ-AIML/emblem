//! Agent sessions in Emblem's own chrome (ADR-010 decision 3, MCP Phase 3c-ii), all drawn by GPUI:
//!
//! - **The approval sheet** (`AgentSheet`): the oldest waiting agent ask (`agent_session::
//!   AgentBoard::shown`). It names the client and its version, the process on the other end of the
//!   socket (pid, executable path, signature; "Unsigned binary" or "Unknown signature" in the
//!   warning colour), the mode asked with one sentence of what it allows, and a picker to lower it.
//!   Three buttons: **Deny**, **Allow once**, **Allow for this session**. Esc is Deny. While Settings
//!   offers it (ADR-015, off by default), a fourth, **Full access**, stands apart on the left, with a
//!   line of what it allows. Further asks
//!   wait ("2 more waiting"); the sheet closes when its ask times out.
//!   Under the mode chips, **the "Spaces:" row** (ADR-010 decision 4, MCP 3d-ii): the Agent Space
//!   as a fixed chip ("Agent (signed out)", always in the session's scope), then one toggle
//!   chip per other space of the profile (icon and name), all off. Under the rows one sentence names
//!   every space turned on ("The agent can use your sign-ins in <names>."): the rows stay in place. The chips take the same `PersonsClick` and click
//!   guard as the buttons: only the person widens a session's scope, and only before it begins.
//! - **The grant prompt** (the same `AgentSheet`, ADR-010 decision 4, MCP 3d-i): when the oldest
//!   waiting ask is a session's ask for an origin (`agent_session::AgentBoard::shown_origin`),
//!   "“<client>” wants to act on <origin>" (or "…use developer tools on <origin>"), the tab's
//!   title, and **Deny** / **Allow for this session**. Same place, same queue, same click token,
//!   same click guard; Esc denies. It closes on the engine's timer and when its session ends.
//! - **The confirmation bar** (the same `AgentSheet`, ADR-010 decision 5, MCP 3e-i): when the
//!   oldest waiting ask is a session's held call (`agent_session::AgentBoard::shown_confirm`),
//!   "“<client>” wants to submit a form on https://shop.example" (or "click “Place order”", "type
//!   into a password field", "upload a file", "download a file", "answer a permission prompt",
//!   "open a link carrying data to <site> (<total> bytes so far this session)", ADR-011), then the
//!   element as Emblem read it in the page (`•••` for a secret's value; for an address carrying
//!   data, its byte count, never the address) and the tab line. **Deny** / **Allow once**; Esc denies; no "always": each answer covers one
//!   call. Same place, same queue, same click token, same click guard, drawn in the warning
//!   colour. It closes on the engine's timer and when its session ends.
//! - **The tab's banner** (`banner`): on a tab an agent session read or acted on, "Controlled by
//!   <client> (<mode>)" and **Stop**.
//! - **The toolbar's indicator** (`indicator`): every live session's client and mode, and **Stop**.
//!
//! The three asks are drawn in the asking pill (`ask_bar`), an overlay window that grows out of the
//! address bar; the banner and the indicator in the window's chrome, above the page slot. A page is a
//! native view: it covers anything GPUI paints over it in the window, and it can paint nothing here.
//!
//! A whole high-risk site asked for in a session with Full access (ADR-015) has **Allow for this
//! session** in the confirmation bar, not **Allow once**.
//!
//! **Options.** The approval sheet always shows who asks (name, signature, pid, path), the mode with
//! its sentence, the spaces in scope, every warning and the three buttons (ADR-010 decision 3). The
//! two pickers, for a lower mode and for more spaces, are behind **Options**.
//!
//! **Agent input never reaches this.** An approval is made only by `Browser::agent_decided`, which
//! takes a `PersonsClick`; one is built only here, in the sheet's own mouse-up and key-down
//! listeners, which GPUI calls only for events the OS delivered to a GPUI view of Emblem's: real input
//! (or `NSApp sendEvent:`, which nothing in Emblem calls). The input an agent causes is delivered
//! as method calls on one page's `WKWebView` (`emblem_web_wk::agent_input`, `mouseDown:` straight
//! to the web view) or through WebView2's CDP `Input.*` into one page, so it never passes GPUI's
//! hit test. No command, script call or web event approves (tests `no_command_approves_an_agent_
//! session` in the engine and `only_the_sheet_approves` here). As the dialog banner does, the
//! buttons act on mouse-up and ignore clicks for `dialog_banner::CLICK_GUARD` after an ask appears.

use std::time::Instant;

use emblem_domain::Spaces;
use emblem_domain::consequence::Consequence;
use emblem_domain::spaces::AGENT_SPACE_NAME;
use emblem_engine::agent_access::AgentMode;
use emblem_primitives::{ReplyId, SpaceId, TabId};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Subscription,
    Window, div, prelude::*, px,
};

use crate::agent_session::{self, AgentBoard, Choice, Waiting};
use crate::app::{Browser, with_browser};
use crate::platform::sys::trampoline;
use crate::ui::ask_bar;
use crate::ui::dialog_banner::click_counts;
use crate::ui::icons::{Icon, icon};
use crate::ui::mark;
use crate::ui::os_copy;
use crate::ui::theme::Theme;

/// Proof that the person clicked a button of the approval sheet (or pressed Esc in it). The field
/// is private and `new` is this module's own, called only inside the sheet's GPUI listeners:
/// nothing else in Emblem can make one, so nothing else can approve an agent session.
pub struct PersonsClick(());

impl PersonsClick {
    fn new() -> PersonsClick {
        PersonsClick(())
    }
}

/// What a button (or Esc) of the bar answers: the approval sheet's choice, or the grant prompt's
/// (`true`: **Allow for this session**).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Session(Choice),
    Origin(bool),
    /// The confirmation bar's (`true`: **Allow once**).
    Confirm(bool),
}

impl Answer {
    /// The strongest answer of its kind: drawn in the accent colour.
    fn strong(self) -> bool {
        matches!(
            self,
            Answer::Session(Choice::AllowSession) | Answer::Origin(true) | Answer::Confirm(true)
        )
    }
}

/// The three buttons, left to right; the last is the strongest.
pub const BUTTONS: [(&str, Choice); 3] = [
    ("Deny", Choice::Deny),
    ("Allow once", Choice::AllowOnce),
    ("Allow for this session", Choice::AllowSession),
];

/// The button that gives a session Full access (ADR-015), shown only while `Look::full` is there. It
/// stands apart from the three, on the left: it never moves them, and it is never the bright one.
pub const FULL_BUTTON: (&str, Choice) = ("Full access", Choice::FullAccess);

/// What Full access allows, in the sheet.
const FULL_WORDS: &str = "Full access: works on any site for hours without asking for each one. It still asks before it pays or types a password or code.";

/// The grant prompt's two buttons, left to right (ADR-010 decision 4): an origin grant lasts as
/// long as its session, so there is no "once".
pub const ORIGIN_BUTTONS: [(&str, bool); 2] = [("Deny", false), ("Allow for this session", true)];

/// The confirmation bar's two buttons, left to right (ADR-010 decision 5): one answer covers one
/// call, so there is no "always".
pub const CONFIRM_BUTTONS: [(&str, bool); 2] = [("Deny", false), ("Allow once", true)];

/// The confirmation bar's **Allow** for a whole high-risk site (ADR-015): it lasts, and says so.
const ALLOW_SITE: &str = "Allow for this session";

/// What the confirmation bar says for the held call shown (pure: tested without a window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmLook {
    /// "“claude-code” wants to submit a form on https://shop.example".
    pub title: String,
    /// The element as Emblem read it: `button “Place order”`, `password field “Password” · value
    /// •••`, "412 bytes of data in the address". Empty when there is nothing to say.
    pub element: String,
    /// "Tab: Shop · Agent" (`agent_session::tab_line`); none for a tab not opened yet.
    pub tab: Option<String>,
    /// A high-risk site (MCP 3e-ii): "🔒 Banking or payments site: Touch ID or your password is
    /// needed" (`Risk::line`). **Allow once** then asks for it before the call goes on.
    pub touch_id: Option<String>,
    /// The strong button's words: "Allow once", or `ALLOW_SITE` for a whole site.
    pub allow: &'static str,
    /// "2 more waiting".
    pub waiting: Option<String>,
}

/// The confirmation bar's words for the board's shown held call, if the shown ask is one.
/// `state` says which space the tab is in.
pub fn confirm_look(
    board: &AgentBoard,
    state: &emblem_domain::BrowserState,
) -> Option<ConfirmLook> {
    let held = board.shown_confirm()?;
    let client = board.client_of(held.session).unwrap_or("An agent");
    let tab = held.tab.map(|tab| {
        let space = state.space_holding(tab).and_then(|id| state.spaces.get(id));
        agent_session::tab_line(&held.title, space)
    });
    Some(ConfirmLook {
        title: held.ask.title(client),
        element: held.ask.element.clone(),
        tab,
        touch_id: held
            .ask
            .risk
            .line()
            .map(|line| os_copy::proof_words(line, os_copy::IS_WINDOWS)),
        allow: match held.ask.consequence {
            Consequence::Site => ALLOW_SITE,
            _ => CONFIRM_BUTTONS[1].0,
        },
        waiting: match board.waiting() {
            0 => None,
            n => Some(format!("{n} more waiting")),
        },
    })
}

/// What the grant prompt says for the origin ask shown (pure: tested without a window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginLook {
    /// "“claude-code” wants to act on https://a.example" (or "…use developer tools on …").
    pub title: String,
    /// "Tab: Inbox · 🏠 Personal" (`agent_session::tab_line`).
    pub tab: String,
    /// One sentence of what the grant allows, and for how long.
    pub allows: &'static str,
    /// "2 more waiting".
    pub waiting: Option<String>,
}

/// The grant prompt's words for the board's shown origin ask, if the shown ask is one.
/// `state` says which space the tab is in (MCP 3d-ii).
pub fn origin_look(board: &AgentBoard, state: &emblem_domain::BrowserState) -> Option<OriginLook> {
    use emblem_engine::agent_access::OriginLevel;
    let ask = board.shown_origin()?;
    let client = board.client_of(ask.session).unwrap_or("An agent");
    let (what, allows) = match ask.level {
        OriginLevel::Act => (
            "act on",
            "It may click, type and answer dialogs on this site until the session ends.",
        ),
        OriginLevel::Dev => (
            "use developer tools on",
            "It may read console messages and request bodies, hook into pages and act on this site until the session ends.",
        ),
    };
    let space = state
        .space_holding(ask.tab)
        .and_then(|id| state.spaces.get(id));
    let tab = agent_session::tab_line(&ask.title, space);
    Some(OriginLook {
        title: format!("\u{201c}{client}\u{201d} wants to {what} {}", ask.origin),
        tab,
        allows,
        waiting: match board.waiting() {
            0 => None,
            n => Some(format!("{n} more waiting")),
        },
    })
}

/// One chip of the sheet's "Spaces:" row (MCP 3d-ii).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceChip {
    /// The space a click turns on or off; `None` for the Agent Space's fixed chip, which takes no
    /// click (it is always in).
    pub space: Option<SpaceId>,
    /// "Agent (signed out)", "💼 Work".
    pub label: String,
    /// In the session's scope: the Agent Space always, another space once the person turned it on.
    pub on: bool,
}

/// What the sheet says for the ask shown (pure: tested without a window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub title: String,
    pub process: String,
    pub signing: String,
    pub warning: bool,
    /// The modes the person may pick, weakest first, with whether each is the chosen one.
    pub modes: Vec<(AgentMode, bool)>,
    /// One sentence of what the chosen mode allows.
    pub allows: &'static str,
    /// "Asked for act." when the person lowered it.
    pub asked: Option<String>,
    /// "2 more waiting".
    pub waiting: Option<String>,
    /// The "Spaces:" row: the Agent Space's fixed chip first, then the profile's other spaces in
    /// its order.
    pub spaces: Vec<SpaceChip>,
    /// "The agent can use your sign-ins in Work and Home.": one sentence for all the spaces turned
    /// on, so that turning on another one adds no line.
    pub space_warning: Option<String>,
    /// While the `spaces` flag is off the window shows no spaces, but it shows the Agent Space's
    /// tabs after the person's, under "Agent" (`sidebar::aside`): the sheet says where.
    pub spaces_hint: Option<String>,
    /// `FULL_WORDS`, when the person may give Full access (ADR-015); then its button shows too.
    pub full: Option<&'static str>,
}

/// What the sheet says while the `spaces` flag is off, with the Agent Space's icon and name (or
/// Agent before Emblem made it): where its tabs show.
pub fn spaces_off_hint(spaces: &Spaces) -> String {
    let words = agent_space_words(spaces);
    format!("The agent\u{2019}s tabs show after yours, under \u{201c}{words}\u{201d}.")
}

/// The Agent Space in words, or "Agent" before Emblem made it.
fn agent_space_words(spaces: &Spaces) -> String {
    spaces
        .agent_space()
        .map_or_else(|| AGENT_SPACE_NAME.to_owned(), agent_session::space_words)
}

/// The sheet's words for the board's shown ask, if any. `spaces` is the profile's list, and
/// `spaces_on` the `spaces` flag.
pub fn look(board: &AgentBoard, spaces: &Spaces, spaces_on: bool) -> Option<Look> {
    let shown = board.shown()?;
    let ask = &shown.ask;
    let peer = agent_session::peer_look(ask.peer.as_ref());
    let title = if ask.version.is_empty() {
        format!("\u{201c}{}\u{201d} wants to use Emblem", ask.client)
    } else {
        format!(
            "\u{201c}{}\u{201d} {} wants to use Emblem",
            ask.client, ask.version
        )
    };
    let waiting = match board.waiting() {
        0 => None,
        n => Some(format!("{n} more waiting")),
    };
    Some(Look {
        title,
        process: peer.process,
        signing: peer.signing,
        warning: peer.warning,
        modes: agent_session::modes_up_to(ask.mode)
            .into_iter()
            .map(|m| (m, m == shown.chosen))
            .collect(),
        allows: agent_session::mode_sentence(shown.chosen),
        asked: (shown.chosen != ask.mode).then(|| format!("Asked for {}.", ask.mode.as_str())),
        waiting,
        spaces: space_chips(&shown.spaces, spaces),
        space_warning: sign_ins_words(
            &spaces
                .list()
                .iter()
                .filter(|s| !s.agent && shown.spaces.contains(&s.id))
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
        ),
        spaces_hint: (!spaces_on).then(|| spaces_off_hint(spaces)),
        full: board.offers_full().then_some(FULL_WORDS),
    })
}

/// The "Spaces:" row for an ask whose person turned `on` on: the Agent Space's fixed chip (its
/// icon and name, or Agent before Emblem made it), then every other space of the profile.
fn space_chips(on: &std::collections::BTreeSet<SpaceId>, spaces: &Spaces) -> Vec<SpaceChip> {
    let words = agent_space_words(spaces);
    std::iter::once(SpaceChip {
        space: None,
        label: format!("{words} (signed out)"),
        on: true,
    })
    .chain(
        spaces
            .list()
            .iter()
            .filter(|s| !s.agent)
            .map(|s| SpaceChip {
                space: Some(s.id),
                label: agent_session::space_words(s),
                on: on.contains(&s.id),
            }),
    )
    .collect()
}

/// "Controlled by claude-code (act)" for the tab `tab`, with the session to stop, if any session
/// read or acted on it. While the person uses the page themselves (`person`) it says that the agent
/// waits, which it does (`script::Router`): the page is not changed under their hands.
pub fn banner_words(board: &AgentBoard, tab: TabId, person: bool) -> Option<(u64, String)> {
    let (session, live) = board.banner_for(tab)?;
    let words = if person {
        format!(
            "You\u{2019}re using this tab. {} waits until you stop.",
            live.client
        )
    } else {
        format!("Controlled by {} ({})", live.client, live.mode_words())
    };
    Some((session, words))
}

/// "claude-code · act" for each live session, with the session to stop: the toolbar's indicator.
pub fn indicator_words(board: &AgentBoard) -> Vec<(u64, String)> {
    board
        .live()
        .map(|(session, live)| {
            (
                session,
                format!("{} \u{00b7} {}", live.client, live.mode_words()),
            )
        })
        .collect()
}

/// The approval sheet (see the module docs). It redraws whenever the browser changes.
pub struct AgentSheet {
    browser: Entity<Browser>,
    focus: FocusHandle,
    /// The ask shown, and when it appeared (`click_counts`).
    shown: Option<ReplyId>,
    shown_at: Instant,
    /// The kind of the ask shown: Esc denies it with its own kind's answer.
    shown_kind: Kind,
    /// The person opened **Options** for the ask shown.
    options: bool,
    /// The pill's width, and the tallest it gets.
    room: ask_bar::Room,
    _browser: Subscription,
}

impl AgentSheet {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<AgentSheet>) -> AgentSheet {
        let observed = cx.observe(&browser, |_, _, cx| cx.notify());
        AgentSheet {
            browser,
            focus: cx.focus_handle(),
            shown: None,
            shown_at: Instant::now(),
            shown_kind: Kind::Session,
            options: false,
            room: ask_bar::Room::WIDEST,
            _browser: observed,
        }
    }

    pub fn set_room(&mut self, room: ask_bar::Room) {
        self.room = room;
    }

    /// The ask comes on screen: the click guard starts now. The sheet wants the keyboard (Esc
    /// denies) where `Browser::ask_takes_keyboard` says so.
    pub fn appeared(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.sync(cx);
        self.shown_at = Instant::now();
        self.focus.clone()
    }

    /// The sheet follows the board's oldest waiting ask.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let now = self.browser.read(cx).agents().front().map(Waiting::reply);
        if now != self.shown {
            self.shown = now;
            self.shown_at = Instant::now();
            self.options = false;
        }
    }

    /// The person answered the shown ask (a button, or Esc). Called only from this sheet's GPUI
    /// listeners.
    fn answer(&mut self, answer: Answer, click: PersonsClick, cx: &mut Context<Self>) {
        let Some(reply) = self.shown else {
            return;
        };
        with_browser(&self.browser, cx, |b, cx| match answer {
            Answer::Session(choice) => b.agent_decided(click, reply, choice, cx),
            Answer::Origin(allow) => b.origin_decided(click, reply, allow, cx),
            Answer::Confirm(allow) => b.confirm_decided(click, reply, allow, cx),
        });
    }

    /// The person clicked the chip of `space` in the shown session ask (MCP 3d-ii). Called only
    /// from the chip's own GPUI listener.
    fn space_clicked(&mut self, space: SpaceId, click: PersonsClick, cx: &mut Context<Self>) {
        let Some(reply) = self.shown else {
            return;
        };
        with_browser(&self.browser, cx, |b, cx| {
            b.toggle_agent_space(click, reply, space, cx);
        });
    }

    /// What Esc answers for the ask shown: Deny, of its kind.
    fn deny(&self) -> Answer {
        match self.shown_kind {
            Kind::Session => Answer::Session(Choice::Deny),
            Kind::Origin => Answer::Origin(false),
            Kind::Confirm => Answer::Confirm(false),
        }
    }

    fn button(
        &self,
        n: usize,
        label: &'static str,
        choice: Answer,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ask_bar::button(("agent-sheet-button", n), label, choice.strong(), theme)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    trampoline::guard(|| {
                        if click_counts(this.shown_at, Instant::now()) {
                            this.answer(choice, PersonsClick::new(), cx);
                        }
                    });
                }),
            )
            .into_any_element()
    }

    /// One chip of the "Spaces:" row (MCP 3d-ii): the Agent Space's takes no click; another
    /// space's turns it on or off for the session, with the buttons' click guard.
    fn space_chip(
        &self,
        n: usize,
        chip: &SpaceChip,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = chip.on;
        let chip_div = div()
            .id(("agent-sheet-space", n))
            .flex_none()
            .px(px(10.))
            .py(px(3.))
            .rounded_full()
            .border_1()
            .border_color(if on { theme.accent } else { theme.rule })
            .text_color(if on { theme.accent } else { theme.ink_dim })
            .when(on, |d| d.bg(theme.panel_chosen))
            .child(chip.label.clone());
        let Some(space) = chip.space else {
            return chip_div.into_any_element();
        };
        chip_div
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    trampoline::guard(|| {
                        if click_counts(this.shown_at, Instant::now()) {
                            this.space_clicked(space, PersonsClick::new(), cx);
                        }
                    });
                }),
            )
            .into_any_element()
    }

    fn mode_chip(&self, reply: ReplyId, mode: AgentMode, chosen: bool, theme: Theme) -> AnyElement {
        let browser = self.browser.clone();
        div()
            .id(("agent-sheet-mode", mode_index(mode)))
            .flex_none()
            .px(px(10.))
            .py(px(3.))
            .rounded_full()
            .border_1()
            .border_color(if chosen { theme.accent } else { theme.rule })
            .text_color(if chosen { theme.accent } else { theme.ink_dim })
            .when(chosen, |d| d.bg(theme.panel_chosen))
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                trampoline::guard(|| {
                    with_browser(&browser, cx, |b, cx| b.lower_agent_mode(reply, mode, cx));
                });
            })
            .child(mode_label(mode))
            .into_any_element()
    }
}

/// The kinds of ask the bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Session,
    Origin,
    Confirm,
}

/// A mode's name as the sheet's picker shows it.
fn mode_label(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Observe => "Observe",
        AgentMode::Act => "Act",
        AgentMode::Dev => "Dev",
    }
}

fn mode_index(mode: AgentMode) -> usize {
    match mode {
        AgentMode::Observe => 0,
        AgentMode::Act => 1,
        AgentMode::Dev => 2,
    }
}

impl Render for AgentSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        self.sync(cx);
        let browser = self.browser.read(cx);
        let board = browser.agents();
        let state = browser.state();
        let origin = origin_look(board, state);
        let confirm = confirm_look(board, state);
        let look = look(board, &state.spaces, state.settings.flags.spaces);
        self.shown_kind = if confirm.is_some() {
            Kind::Confirm
        } else if origin.is_some() {
            Kind::Origin
        } else {
            Kind::Session
        };
        let Some(reply) = self.shown else {
            return div().into_any_element();
        };
        let inside = match (look, origin, confirm) {
            (Some(look), _, _) => self.session_parts(reply, look, theme, cx),
            (None, Some(origin), _) => self.origin_parts(origin, theme, cx),
            (None, None, Some(confirm)) => self.confirm_parts(confirm, theme, cx),
            (None, None, None) => return div().into_any_element(),
        };
        div()
            .id("agent-sheet")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                trampoline::guard(|| {
                    if e.keystroke.key == "escape" {
                        this.answer(this.deny(), PersonsClick::new(), cx);
                    }
                });
            }))
            .on_mouse_down(MouseButton::Left, |_, _, _| {
                trampoline::guard(ask_bar::take_keyboard);
            })
            .child(inside)
            .into_any_element()
    }
}

/// A dim line of the sheet. It wraps: nothing that says who asks is cut.
fn dim(words: impl Into<gpui::SharedString>, theme: Theme) -> gpui::Div {
    div().text_color(theme.ink_dim).child(words.into())
}

impl AgentSheet {
    /// The approval sheet for the session ask `reply`: who asks, what for, in which spaces; the
    /// pickers under **Options**; the three buttons.
    fn session_parts(
        &self,
        reply: ReplyId,
        look: Look,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scope = scope_words(&look);
        let mut words = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(ask_bar::title(look.title))
            .child(
                div()
                    .text_color(if look.warning {
                        theme.attention
                    } else {
                        theme.ink_dim
                    })
                    .child(look.signing),
            )
            .child(dim(look.process, theme));
        // Before all that a choice changes: a chip stays under the pointer that turned it on.
        if self.options {
            let mut picker = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .pt(px(8.))
                .child(dim("Mode", theme).w(px(48.)));
            for (mode, chosen) in &look.modes {
                picker = picker.child(self.mode_chip(reply, *mode, *chosen, theme));
            }
            let mut space_row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .pt(px(6.))
                .child(dim("Spaces", theme).w(px(48.)));
            for (n, chip) in look.spaces.iter().enumerate() {
                space_row = space_row.child(self.space_chip(n, chip, theme, cx));
            }
            words = words
                .child(picker.children(look.asked.map(|asked| dim(asked, theme))))
                .child(space_row)
                .children(look.spaces_hint.map(|hint| dim(hint, theme).pt(px(4.))));
        }
        words = words
            .child(div().pt(px(4.)).child(scope))
            .children(
                look.space_warning
                    .map(|w| div().text_color(theme.attention).child(w)),
            )
            .child(dim(look.allows, theme));
        let full = look.full.map(|says| {
            let (label, choice) = FULL_BUTTON;
            let n = BUTTONS.len();
            let button = self.button(n, label, Answer::Session(choice), theme, cx);
            (says, button)
        });
        let (says, full) = full.unzip();
        words = words.children(says.map(|says| dim(says, theme).pt(px(4.))));
        // Two groups, so that a narrow pill keeps the three answers together, under the other two.
        let more = div()
            .flex()
            .flex_auto()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(self.options_button(theme, cx))
            .children(full)
            .children(look.waiting.map(|waiting| dim(waiting, theme)));
        let mut answers = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .max_w_full()
            .gap(px(8.));
        for (n, (label, choice)) in BUTTONS.iter().enumerate() {
            answers = answers.child(self.button(n, label, Answer::Session(*choice), theme, cx));
        }
        let buttons = div().child(more).child(answers);
        ask_bar::layout(
            ask_bar::agent_badge(theme),
            words.into_any_element(),
            buttons,
            true,
            self.room,
        )
        .into_any_element()
    }

    /// Opens and closes the pickers. It answers nothing.
    fn options_button(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("agent-sheet-options")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(32.))
            .px(px(12.))
            .rounded_full()
            .cursor_pointer()
            .text_color(theme.ink_dim)
            .hover(|s| s.bg(theme.tab_hover))
            .when(self.options, |d| d.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    trampoline::guard(|| {
                        this.options = !this.options;
                        // The buttons move under the pointer: their guard starts again.
                        this.shown_at = Instant::now();
                        cx.notify();
                    });
                }),
            )
            .child("Options")
            .child(icon(Icon::ChevronDown, px(12.), theme.ink_dim.into()))
            .into_any_element()
    }

    /// The grant prompt (ADR-010 decision 4): who wants what on which origin, the tab, what the
    /// grant allows; **Deny** and **Allow for this session**.
    fn origin_parts(&self, look: OriginLook, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let words = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(ask_bar::title(look.title))
            .child(dim(look.tab, theme))
            .child(dim(look.allows, theme))
            .children(look.waiting.map(|waiting| dim(waiting, theme)));
        let mut buttons = div();
        for (n, (label, allow)) in ORIGIN_BUTTONS.iter().enumerate() {
            buttons = buttons.child(self.button(n, label, Answer::Origin(*allow), theme, cx));
        }
        ask_bar::layout(
            ask_bar::agent_badge(theme),
            words.into_any_element(),
            buttons,
            self.room.stacks(),
            self.room,
        )
        .into_any_element()
    }

    /// The confirmation bar (ADR-010 decision 5): who wants to do what where, the element, the tab;
    /// **Deny** and **Allow once**.
    fn confirm_parts(&self, look: ConfirmLook, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let element = (!look.element.is_empty()).then_some(look.element);
        let words = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(ask_bar::title(look.title))
            .children(element)
            .children(look.tab.map(|tab| dim(tab, theme)))
            .children(
                look.touch_id
                    .map(|proof| div().text_color(theme.attention).child(proof)),
            )
            .children(look.waiting.map(|waiting| dim(waiting, theme)));
        let mut buttons = div();
        for (n, (label, allow)) in CONFIRM_BUTTONS.iter().enumerate() {
            let label = if *allow { look.allow } else { label };
            buttons = buttons.child(self.button(n, label, Answer::Confirm(*allow), theme, cx));
        }
        ask_bar::layout(
            ask_bar::agent_badge(theme),
            words.into_any_element(),
            buttons,
            self.room.stacks(),
            self.room,
        )
        .into_any_element()
    }
}

/// "The agent can use your sign-ins in Work, Home and Side."; nothing for no space.
fn sign_ins_words(names: &[&str]) -> Option<String> {
    let names = match names {
        [] => return None,
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    Some(format!("The agent can use your sign-ins in {names}."))
}

/// "Act in Agent (signed out), 💼 Work": the chosen mode and every space in scope.
fn scope_words(look: &Look) -> String {
    let mode = look
        .modes
        .iter()
        .find(|(_, chosen)| *chosen)
        .map_or("", |(mode, _)| mode_label(*mode));
    let spaces: Vec<&str> = look
        .spaces
        .iter()
        .filter(|s| s.on)
        .map(|s| s.label.as_str())
        .collect();
    format!("{mode} in {}", spaces.join(", "))
}

/// A **Stop** button for `session`.
fn stop_button(
    id: (&'static str, u64),
    session: u64,
    theme: Theme,
    browser: &Entity<Browser>,
) -> AnyElement {
    let browser = browser.clone();
    let n = usize::try_from(id.1).unwrap_or(usize::MAX);
    div()
        .id((id.0, n))
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme.rule)
        .text_color(theme.ink)
        .font_weight(FontWeight::MEDIUM)
        .hover(|s| s.bg(theme.tab_hover))
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            trampoline::guard(|| {
                with_browser(&browser, cx, |b, cx| {
                    b.stop_agent(session, emblem_domain::agent_activity::SessionEnd::Stop, cx);
                });
            });
        })
        .child("Stop")
        .into_any_element()
}

/// The banner at the top of the selected tab, when an agent session read or acted on it.
pub fn banner(
    tab: Option<TabId>,
    theme: Theme,
    browser: &Entity<Browser>,
    board: &AgentBoard,
    person: bool,
) -> Option<AnyElement> {
    let (session, words) = banner_words(board, tab?, person)?;
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(10.))
            .bg(theme.bar)
            .border_b_1()
            .border_color(theme.rule)
            .text_size(px(12.))
            .child(mark::agent_mark(px(18.), theme.dark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.ink)
                    .child(words),
            )
            .child(stop_button(
                ("agent-banner-stop", session),
                session,
                theme,
                browser,
            ))
            .into_any_element(),
    )
}

/// The toolbar's indicator: every live session's client and mode, each with **Stop**.
pub fn indicator(
    theme: Theme,
    browser: &Entity<Browser>,
    board: &AgentBoard,
) -> Option<AnyElement> {
    let live = indicator_words(board);
    if live.is_empty() {
        return None;
    }
    let mut row = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .text_size(px(11.))
        .text_color(theme.ink)
        .child(mark::agent_mark(px(16.), theme.dark));
    for (session, words) in live {
        row = row.child(div().flex_none().child(words)).child(stop_button(
            ("agent-indicator-stop", session),
            session,
            theme,
            browser,
        ));
    }
    Some(row.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiring::AgentAsk;
    use serde_json::json;

    fn ask(reply: u64, mode: AgentMode, peer: Option<serde_json::Value>) -> AgentAsk {
        AgentAsk {
            reply: ReplyId(reply),
            client: "claude-code".to_owned(),
            version: "2.1".to_owned(),
            mode,
            peer,
        }
    }

    #[test]
    fn the_sheet_names_the_client_the_process_and_the_mode() {
        let mut board = AgentBoard::default();
        assert_eq!(
            look(&board, &Spaces::default(), true),
            None,
            "no ask, no sheet"
        );
        let peer = json!({ "pid": 42, "path": "/opt/agent", "signing": "unsigned" });
        board.ask(ask(1, AgentMode::Act, Some(peer)));
        board.ask(ask(2, AgentMode::Dev, None));
        let l = look(&board, &Spaces::default(), true).unwrap();
        assert_eq!(
            l.title,
            "\u{201c}claude-code\u{201d} 2.1 wants to use Emblem"
        );
        assert_eq!(l.process, "pid 42, /opt/agent");
        assert_eq!(l.signing, "Unsigned binary");
        assert!(l.warning);
        assert_eq!(
            l.modes,
            [(AgentMode::Observe, false), (AgentMode::Act, true)]
        );
        assert_eq!(l.allows, agent_session::mode_sentence(AgentMode::Act));
        assert_eq!(l.asked, None);
        assert_eq!(scope_words(&l), "Act in Agent (signed out)");
        assert_eq!(l.waiting.as_deref(), Some("1 more waiting"));
        // Lowered: the picker and the sentence follow, and it says what was asked.
        board.lower(ReplyId(1), AgentMode::Observe);
        let l = look(&board, &Spaces::default(), true).unwrap();
        assert_eq!(
            l.modes,
            [(AgentMode::Observe, true), (AgentMode::Act, false)]
        );
        assert_eq!(l.allows, agent_session::mode_sentence(AgentMode::Observe));
        assert_eq!(l.asked.as_deref(), Some("Asked for act."));
        assert_eq!(
            BUTTONS.map(|(label, _)| label),
            ["Deny", "Allow once", "Allow for this session"]
        );
    }

    /// ADR-015: the sheet offers Full access only while Settings does, says what it allows, never
    /// draws it as the bright button, and takes it back when the mode is lowered to reading.
    #[test]
    fn the_sheet_offers_full_access_only_when_settings_does() {
        let mut board = AgentBoard::default();
        board.ask(ask(1, AgentMode::Dev, None));
        let full = |b: &AgentBoard| look(b, &Spaces::default(), true).unwrap().full;
        assert_eq!(full(&board), None, "off by default");
        board.full_access(true);
        let says = full(&board).unwrap();
        assert!(
            says.starts_with("Full access") && says.contains("still asks"),
            "{says}"
        );
        board.lower(ReplyId(1), AgentMode::Observe);
        assert_eq!(full(&board), None);
        let (label, choice) = FULL_BUTTON;
        assert_eq!((label, choice), ("Full access", Choice::FullAccess));
        assert!(!Answer::Session(choice).strong());
        assert!(
            BUTTONS.iter().all(|(_, c)| *c != choice),
            "apart from the three"
        );
    }

    /// However many spaces are turned on, the warning is one sentence and names each of them.
    #[test]
    fn the_sign_ins_warning_is_one_sentence_that_names_every_space() {
        assert_eq!(sign_ins_words(&[]), None);
        assert_eq!(
            sign_ins_words(&["SC", "KJ"]).unwrap(),
            "The agent can use your sign-ins in SC and KJ."
        );
        assert_eq!(
            sign_ins_words(&["SC", "KJ", "EVH"]).unwrap(),
            "The agent can use your sign-ins in SC, KJ and EVH."
        );
    }

    /// MCP 3d-ii: the "Spaces:" row. The Agent Space is a fixed chip, always on (named Agent
    /// before Emblem made it, then as the space is called); every other space of the profile is a
    /// chip, off until the person turns it on, and each one on says what it allows. While the
    /// `spaces` flag is off the sheet says the window can't show the Agent Space's tabs.
    #[test]
    fn the_spaces_row_has_the_agent_space_fixed_and_the_others_off() {
        use emblem_domain::Space;
        let space = |id: u64, name: &str, icon: &str, agent: bool| Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: !agent,
            accent: 0,
            agent,
            new_tab: None,
        };
        let no_agent = Spaces::from_parts(
            vec![
                space(1, "Personal", "\u{1F3E0}", false),
                space(2, "Work", "\u{1F4BC}", false),
            ],
            SpaceId::FIRST,
        );
        let mut board = AgentBoard::default();
        board.ask(ask(1, AgentMode::Act, None));
        let l = look(&board, &no_agent, true).unwrap();
        assert_eq!(
            l.spaces,
            [
                SpaceChip {
                    space: None,
                    label: "Agent (signed out)".to_owned(),
                    on: true,
                },
                SpaceChip {
                    space: Some(SpaceId::FIRST),
                    label: "\u{1F3E0} Personal".to_owned(),
                    on: false,
                },
                SpaceChip {
                    space: Some(SpaceId::from_raw(2)),
                    label: "\u{1F4BC} Work".to_owned(),
                    on: false,
                },
            ]
        );
        assert_eq!(l.space_warning, None);
        assert_eq!(l.spaces_hint, None);
        board.toggle_space(ReplyId(1), SpaceId::from_raw(2));
        let l = look(&board, &no_agent, true).unwrap();
        assert!(l.spaces[2].on && !l.spaces[1].on);
        assert_eq!(scope_words(&l), "Act in Agent (signed out), \u{1F4BC} Work");
        assert_eq!(
            l.space_warning.as_deref(),
            Some("The agent can use your sign-ins in Work.")
        );
        // Once made (and renamed by the person), the Agent Space is the fixed chip, never a toggle.
        let with_agent = Spaces::from_parts(
            vec![
                space(1, "Personal", "\u{1F3E0}", false),
                space(3, "Bots", "\u{1F916}", true),
            ],
            SpaceId::FIRST,
        );
        let l = look(&board, &with_agent, false).unwrap();
        assert_eq!(l.spaces.len(), 2);
        assert_eq!(l.spaces[0].label, "Bots (signed out)");
        assert_eq!(l.spaces[0].space, None);
        assert_eq!(l.spaces[1].space, Some(SpaceId::FIRST));
        // With Spaces off the sheet says where the agent's tabs show, under the space's own name.
        assert_eq!(
            l.spaces_hint.as_deref(),
            Some("The agent\u{2019}s tabs show after yours, under \u{201c}Bots\u{201d}.")
        );
        assert_eq!(
            spaces_off_hint(&no_agent),
            "The agent\u{2019}s tabs show after yours, under \u{201c}Agent\u{201d}."
        );
    }

    /// MCP 3d-i: the grant prompt names the client, what it wants (act, or developer tools), the
    /// origin and the tab; two buttons; it waits behind a session ask and counts in "N more".
    #[test]
    fn the_grant_prompt_names_the_client_the_origin_and_the_tab() {
        use crate::wiring::OriginAsk;
        use emblem_engine::agent_access::OriginLevel;
        let now = Instant::now();
        let mut board = AgentBoard::default();
        board.began(
            3,
            None,
            "claude-code".to_owned(),
            AgentMode::Dev,
            false,
            now,
        );
        let origin_ask = |reply: u64, level, title: &str| OriginAsk {
            reply: ReplyId(reply),
            session: 3,
            tab: TabId(8),
            origin: "https://mail.example.com".to_owned(),
            level,
            title: title.to_owned(),
        };
        board.ask(ask(1, AgentMode::Act, None));
        board.ask_origin(origin_ask(2, OriginLevel::Act, "Inbox"));
        board.ask_origin(origin_ask(4, OriginLevel::Dev, " "));
        assert_eq!(
            origin_look(&board, &emblem_domain::BrowserState::default()),
            None,
            "behind the session ask"
        );
        assert!(look(&board, &Spaces::default(), true).is_some());
        board.decide(ReplyId(1), Choice::Deny, now);
        assert_eq!(look(&board, &Spaces::default(), true), None);
        let l = origin_look(&board, &emblem_domain::BrowserState::default()).unwrap();
        assert_eq!(
            l.title,
            "\u{201c}claude-code\u{201d} wants to act on https://mail.example.com"
        );
        assert_eq!(l.tab, "Tab: Inbox", "a tab no space holds");
        // MCP 3d-ii: a tab in a space is named with it (the home space here).
        let mut state = emblem_domain::BrowserState::default();
        state.strip.tabs.push(emblem_domain::Tab::new(
            TabId(8),
            emblem_primitives::Millis(0),
        ));
        let l = origin_look(&board, &state).unwrap();
        assert_eq!(l.tab, "Tab: Inbox \u{00b7} \u{1F3E0} Personal");
        assert!(
            l.allows.ends_with("until the session ends."),
            "{}",
            l.allows
        );
        assert_eq!(l.waiting.as_deref(), Some("1 more waiting"));
        board.decide_origin(ReplyId(2), false);
        let l = origin_look(&board, &emblem_domain::BrowserState::default()).unwrap();
        assert_eq!(
            l.title,
            "\u{201c}claude-code\u{201d} wants to use developer tools on https://mail.example.com"
        );
        assert_eq!(l.tab, "Tab: Untitled");
        assert_eq!(l.waiting, None);
        assert_eq!(
            ORIGIN_BUTTONS.map(|(label, _)| label),
            ["Deny", "Allow for this session"]
        );
        assert!(Answer::Origin(true).strong() && !Answer::Origin(false).strong());
        // A session the board does not know (none in practice) is "An agent".
        board.ended(3);
        board.ask_origin(OriginAsk {
            session: 9,
            ..origin_ask(5, OriginLevel::Act, "x")
        });
        assert!(
            origin_look(&board, &emblem_domain::BrowserState::default())
                .unwrap()
                .title
                .starts_with("\u{201c}An agent\u{201d}")
        );
    }

    /// MCP 3e-i: the confirmation bar names the client, the action, the origin, the element and
    /// the tab, for each kind of action; a secret's value is `•••`, an address carrying data is its
    /// byte count; two buttons, no "always"; it waits behind other asks.
    #[test]
    fn the_confirmation_bar_names_the_action_the_element_and_the_tab() {
        use crate::wiring::{HeldAsk, OriginAsk};
        use emblem_domain::consequence::{
            Category, ConfirmAsk, Consequence, ElementFacts, Risk, SensitiveField,
        };
        use emblem_engine::agent_access::OriginLevel;
        let now = Instant::now();
        let origin = |s: &str| emblem_primitives::SiteUrl::parse(s).unwrap().web_origin();
        let facts = |tag: &str, kind: &str, name: &str| ElementFacts {
            tag: tag.to_owned(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            ..ElementFacts::default()
        };
        let mut board = AgentBoard::default();
        board.began(
            3,
            None,
            "claude-code".to_owned(),
            AgentMode::Act,
            false,
            now,
        );
        let mut state = emblem_domain::BrowserState::default();
        state.strip.tabs.push(emblem_domain::Tab::new(
            TabId(8),
            emblem_primitives::Millis(0),
        ));
        let shop = origin("https://shop.example/");
        let held = |reply: u64, consequence, about: Option<&ElementFacts>| HeldAsk {
            reply: ReplyId(reply),
            session: 3,
            tab: Some(TabId(8)),
            title: "Shop".to_owned(),
            ask: ConfirmAsk::new(consequence, shop.clone(), about),
        };
        // Behind a grant ask.
        board.ask_origin(OriginAsk {
            reply: ReplyId(1),
            session: 3,
            tab: TabId(8),
            origin: "https://shop.example".to_owned(),
            level: OriginLevel::Act,
            title: "Shop".to_owned(),
        });
        let order = facts("button", "", "Place order");
        board.ask_confirm(held(2, Consequence::Submit, Some(&order)));
        assert_eq!(confirm_look(&board, &state), None, "behind the grant ask");
        board.decide_origin(ReplyId(1), true);
        let l = confirm_look(&board, &state).unwrap();
        assert_eq!(
            l.title,
            "\u{201c}claude-code\u{201d} wants to submit a form on https://shop.example"
        );
        assert_eq!(l.element, "button \u{201c}Place order\u{201d}");
        assert_eq!(
            l.tab.as_deref(),
            Some("Tab: Shop \u{00b7} \u{1F3E0} Personal")
        );
        assert_eq!(l.waiting, None);
        assert_eq!(l.touch_id, None, "a normal site needs no Touch ID");
        assert_eq!(l.allow, "Allow once");
        board.decide_confirm(ReplyId(2), false);
        let pw = facts("input", "password", "Password");
        let cases = [
            (
                Consequence::Click {
                    name: "Place order".to_owned(),
                },
                Some(facts("div", "", "Place order")),
                "click \u{201c}Place order\u{201d}",
                "div \u{201c}Place order\u{201d}",
            ),
            (
                Consequence::Sensitive(SensitiveField::Password),
                Some(pw),
                "type into a password field",
                "password field \u{201c}Password\u{201d} \u{00b7} value \u{2022}\u{2022}\u{2022}",
            ),
            (
                Consequence::Upload,
                Some(facts("input", "file", "")),
                "upload a file",
                "file field",
            ),
            (
                Consequence::Download,
                Some(facts("a", "", "Report")),
                "download a file",
                "link \u{201c}Report\u{201d}",
            ),
            (
                Consequence::Answer {
                    message: "ลบ 3 ไฟล์?".to_owned(),
                    with: emblem_domain::consequence::AnswerWith::Nothing,
                },
                None,
                "answer OK to a question",
                "the page asks \u{201c}ลบ 3 ไฟล์?\u{201d}",
            ),
            (
                Consequence::Permission,
                None,
                "answer a permission prompt",
                "",
            ),
            (
                Consequence::Exfiltration {
                    to: origin("http://localhost:9000/").unwrap(),
                    site: "localhost".to_owned(),
                    bytes: 412,
                    so_far: 900,
                    rule: emblem_domain::consequence::ExfilRule::SiteBudget,
                },
                None,
                "open a link carrying data to localhost (900 bytes so far this session)",
                "412 bytes of data in the address",
            ),
        ];
        for (n, (consequence, about, action, element)) in cases.into_iter().enumerate() {
            let reply = 10 + u64::try_from(n).unwrap();
            board.ask_confirm(held(reply, consequence, about.as_ref()));
            let l = confirm_look(&board, &state).unwrap();
            assert_eq!(
                l.title,
                format!("\u{201c}claude-code\u{201d} wants to {action} on https://shop.example")
            );
            assert_eq!(l.element, element);
            assert!(
                !l.title.contains("http://localhost:9000/c?"),
                "never the raw address"
            );
            board.decide_confirm(ReplyId(reply), true);
        }
        // A tab not opened yet (`tab.new`) has no tab line; an unknown session is "An agent".
        board.ask_confirm(HeldAsk {
            session: 9,
            tab: None,
            ..held(30, Consequence::Submit, None)
        });
        let l = confirm_look(&board, &state).unwrap();
        assert_eq!(l.tab, None);
        assert!(l.title.starts_with("\u{201c}An agent\u{201d}"));
        board.decide_confirm(ReplyId(30), false);
        // MCP 3e-ii: a high-risk site says Touch ID or the password is needed, under the tab.
        for (category, words) in [
            (Category::Money, "Banking or payments site"),
            (Category::Email, "Email site"),
            (Category::Health, "Health site"),
            (Category::Listed, "Site on your Touch ID list"),
        ] {
            let mut ask = held(40, Consequence::Submit, Some(&order));
            ask.ask = ask.ask.with_risk(Risk::High(category));
            board.ask_confirm(ask);
            let l = confirm_look(&board, &state).unwrap();
            assert_eq!(
                l.touch_id,
                Some(os_copy::proof_words(
                    format!("\u{1f512} {words}: Touch ID or your password is needed"),
                    os_copy::IS_WINDOWS
                ))
            );
            assert_eq!(l.element, "button \u{201c}Place order\u{201d}");
            board.decide_confirm(ReplyId(40), true);
        }
        assert_eq!(
            CONFIRM_BUTTONS.map(|(label, _)| label),
            ["Deny", "Allow once"]
        );
        assert!(Answer::Confirm(true).strong() && !Answer::Confirm(false).strong());
    }

    /// ADR-015: the question about a whole high-risk site says how long the answer lasts, on its
    /// button too, and that Touch ID is needed.
    #[test]
    fn a_whole_sites_question_says_it_lasts() {
        use emblem_domain::consequence::{Category, ConfirmAsk, Risk};
        let mut board = AgentBoard::default();
        board.ask_confirm(crate::wiring::HeldAsk {
            reply: ReplyId(1),
            session: 3,
            tab: Some(TabId(8)),
            title: "Inbox".to_owned(),
            ask: ConfirmAsk::new(Consequence::Site, None, None)
                .with_risk(Risk::High(Category::Email)),
        });
        let l = confirm_look(&board, &emblem_domain::BrowserState::default()).unwrap();
        assert_eq!(l.allow, "Allow for this session");
        assert!(
            l.element.contains("until its session ends"),
            "{}",
            l.element
        );
        assert!(l.touch_id.is_some());
    }

    #[test]
    fn the_banner_and_the_indicator_name_the_session() {
        let now = Instant::now();
        let mut board = AgentBoard::default();
        assert!(indicator_words(&board).is_empty());
        board.began(
            3,
            None,
            "claude-code".to_owned(),
            AgentMode::Act,
            false,
            now,
        );
        board.began(4, None, "cursor".to_owned(), AgentMode::Observe, true, now);
        board.called(3, Some(TabId(8)), now);
        assert_eq!(
            banner_words(&board, TabId(8), false),
            Some((3, "Controlled by claude-code (act)".to_owned()))
        );
        let waits = "You\u{2019}re using this tab. claude-code waits until you stop.";
        assert_eq!(
            banner_words(&board, TabId(8), true),
            Some((3, waits.to_owned()))
        );
        assert_eq!(banner_words(&board, TabId(9), false), None);
        assert_eq!(banner_words(&board, TabId(9), true), None);
        assert_eq!(
            indicator_words(&board),
            [
                (3, "claude-code \u{00b7} act".to_owned()),
                (4, "cursor \u{00b7} observe, once".to_owned())
            ]
        );
    }

    /// ADR-010 decision 3: an approval is made in one place only, `Browser::agent_decided`, which
    /// needs a `PersonsClick`, and a `PersonsClick` is made only inside this sheet's GPUI listeners
    /// (a mouse-up on a button, Esc in the sheet). The app's source outside its tests is read: the
    /// engine's decision event is built nowhere else, and the click nowhere else. (The engine's own
    /// half, that no command approves, is `no_command_approves_an_agent_session`.)
    #[test]
    fn only_the_sheet_approves() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        let mut stack = vec![dir];
        while let Some(at) = stack.pop() {
            for entry in std::fs::read_dir(&at).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path);
                }
            }
        }
        let mut decisions = Vec::new();
        let mut grants = Vec::new();
        let mut clicks = Vec::new();
        let mut toggles = Vec::new();
        let mut confirms = Vec::new();
        let mut proofs = Vec::new();
        let mut proved_calls = Vec::new();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            // Only the code that ships: a file's `#[cfg(test)]` module is at its end.
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or("");
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.ends_with("_tests.rs") {
                continue;
            }
            for (n, line) in code.lines().enumerate() {
                if line.contains("WebEvent::AgentSessionDecided") {
                    decisions.push(format!("{name}:{}", n + 1));
                }
                if line.contains("WebEvent::AgentOriginDecided") {
                    grants.push(format!("{name}:{}", n + 1));
                }
                if line.contains("WebEvent::AgentConfirmDecided") {
                    confirms.push(format!("{name}:{}", n + 1));
                }
                if line.contains("WebEvent::AgentConfirmProved") {
                    proofs.push(format!("{name}:{}", n + 1));
                }
                if line.contains(".agent_proved(") {
                    proved_calls.push(format!("{name}:{}", n + 1));
                }
                if line.contains("PersonsClick::new()") {
                    clicks.push(format!("{name}:{}", n + 1));
                }
                if line.contains(".toggle_space(") && name != "agent_session.rs" {
                    toggles.push(format!("{name}:{}", n + 1));
                }
            }
        }
        assert_eq!(decisions.len(), 1, "{decisions:?}");
        assert!(decisions[0].starts_with("app.rs:"), "{decisions:?}");
        let app = include_str!("../app.rs");
        let decided = &app[app.find("    pub fn agent_decided(").unwrap()..];
        let decided = &decided[..decided.find("\n    }\n").unwrap()];
        assert!(decided.contains("click: crate::ui::agent_sheet::PersonsClick"));
        assert!(decided.contains("WebEvent::AgentSessionDecided"));
        // MCP 3d-i: the grant prompt's decision is made the same way, in `origin_decided`, which
        // takes the same click.
        assert_eq!(grants.len(), 1, "{grants:?}");
        assert!(grants[0].starts_with("app.rs:"), "{grants:?}");
        let granted = &app[app.find("    pub fn origin_decided(").unwrap()..];
        let granted = &granted[..granted.find("\n    }\n").unwrap()];
        assert!(granted.contains("click: crate::ui::agent_sheet::PersonsClick"));
        assert!(granted.contains("WebEvent::AgentOriginDecided"));
        // MCP 3d-ii: a session's spaces are chosen the same way, in `toggle_agent_space`, which
        // takes the same click; the board's `toggle_space` is called nowhere else.
        let toggled = &app[app.find("    pub fn toggle_agent_space(").unwrap()..];
        let toggled = &toggled[..toggled.find("\n    }\n").unwrap()];
        assert!(toggled.contains("click: crate::ui::agent_sheet::PersonsClick"));
        assert!(toggled.contains(".toggle_space("));
        assert_eq!(toggles.len(), 1, "{toggles:?}");
        assert!(toggles[0].starts_with("app.rs:"), "{toggles:?}");
        // MCP 3e-i: a held call is allowed or denied the same way, in `confirm_decided`, which
        // takes the same click; nothing else builds its decision event.
        assert_eq!(confirms.len(), 1, "{confirms:?}");
        assert!(confirms[0].starts_with("app.rs:"), "{confirms:?}");
        let confirmed = &app[app.find("    pub fn confirm_decided(").unwrap()..];
        let confirmed = &confirmed[..confirmed.find("\n    }\n").unwrap()];
        assert!(confirmed.contains("click: crate::ui::agent_sheet::PersonsClick"));
        assert!(confirmed.contains("WebEvent::AgentConfirmDecided"));
        assert!(confirmed.contains(".decide_confirm("));
        // MCP 3e-ii: a high-risk held call goes on only with the authenticator's answer. Its event
        // is built once, in `agent_proved`, which only `prove_agent_confirm`'s callback calls, with
        // what `Authenticator::authenticate` answered (or "can't ask" when there is no vault).
        assert_eq!(proofs.len(), 1, "{proofs:?}");
        assert!(proofs[0].starts_with("app.rs:"), "{proofs:?}");
        let proved = &app[app.find("    fn agent_proved(").unwrap()..];
        let proved = &proved[..proved.find("\n    }\n").unwrap()];
        assert!(proved.contains("WebEvent::AgentConfirmProved { reply, proof }"));
        assert_eq!(proved_calls.len(), 1, "{proved_calls:?}");
        let prove = &app[app.find("    fn prove_agent_confirm(").unwrap()..];
        let prove = &prove[..prove.find("\n    }\n").unwrap()];
        assert!(prove.contains(".authenticate("));
        assert!(prove.contains("b.agent_proved(reply, proof, cx)"));
        assert!(prove.contains("Proof::NotPossible"));
        assert!(
            !prove.contains("Proof::Allowed"),
            "only the authenticator says yes"
        );
        // The buttons' listener (one per button, built by `button`), Esc's, and the space chips'
        // (one per chip, built by `space_chip`).
        assert_eq!(clicks.len(), 3, "{clicks:?}");
        assert!(clicks.iter().all(|c| c.starts_with("agent_sheet.rs:")));
        let me = include_str!("agent_sheet.rs");
        for listener in [".on_mouse_up(", ".on_key_down("] {
            let at = me.find(listener).unwrap();
            assert!(
                me[at..at + 400].contains("PersonsClick::new()"),
                "{listener}"
            );
        }
        let chip = &me[me.find("    fn space_chip(").unwrap()..];
        let chip = &chip[..chip.find("\n    }\n").unwrap()];
        let at = chip.find(".on_mouse_up(").unwrap();
        assert!(chip[at..].contains("click_counts(this.shown_at"));
        assert!(chip[at..].contains("PersonsClick::new()"));
    }
}
