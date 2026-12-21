//! Agent sessions in Emblem's own chrome (ADR-010 decision 3, MCP Phase 3c-ii), all drawn by GPUI:
//!
//! - **The approval sheet** (`AgentSheet`): the oldest waiting agent ask (`agent_session::
//!   AgentBoard::shown`). It names the client and its version, the process on the other end of the
//!   socket (pid, executable path, signature; "Unsigned binary" or "Unknown signature" in the
//!   warning colour), the mode asked with one sentence of what it allows, and a picker to lower it.
//!   Three buttons: **Deny**, **Allow once**, **Allow for this session**. Esc is Deny. Further asks
//!   wait ("2 more waiting"); the sheet closes when its ask times out.
//! - **The grant prompt** (the same `AgentSheet`, ADR-010 decision 4, MCP 3d-i): when the oldest
//!   waiting ask is a session's ask for an origin (`agent_session::AgentBoard::shown_origin`),
//!   "“<client>” wants to act on <origin>" (or "…use developer tools on <origin>"), the tab's
//!   title, and **Deny** / **Allow for this session**. Same place, same queue, same click token,
//!   same click guard; Esc denies. It closes on the engine's timer and when its session ends.
//! - **The tab's banner** (`banner`): on a tab an agent session read or acted on, "Controlled by
//!   <client> (<mode>)" and **Stop**.
//! - **The toolbar's indicator** (`indicator`): every live session's client and mode, and **Stop**.
//!
//! They are in the window's chrome, above the page slot, like the dialog banner: a page is a native
//! view and covers anything GPUI paints over it, and it can paint nothing here.
//!
//! **Agent input never reaches this.** An approval is made only by `Browser::agent_decided`, which
//! takes a `PersonsClick`; one is built only here, in the sheet's own mouse-up and key-down
//! listeners, which GPUI calls only for events AppKit delivered to Emblem's GPUI view: real input
//! (or `NSApp sendEvent:`, which nothing in Emblem calls). The input an agent causes is delivered
//! as method calls on one page's `WKWebView` (`emblem_web_wk::agent_input`, `mouseDown:` straight
//! to the web view) or through WebView2's CDP `Input.*` into one page, so it never passes GPUI's
//! hit test. No command, script call or web event approves (tests `no_command_approves_an_agent_
//! session` in the engine and `only_the_sheet_approves` here). As the dialog banner does, the
//! buttons act on mouse-up and ignore clicks for `dialog_banner::CLICK_GUARD` after an ask appears.

use std::time::Instant;

use emblem_engine::agent_access::AgentMode;
use emblem_primitives::{ReplyId, TabId};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, MouseButton,
    Subscription, Window, div, prelude::*, px,
};

use crate::agent_session::{self, AgentBoard, Choice, Waiting};
use crate::app::{Browser, with_browser};
use crate::platform::sys::trampoline;
use crate::ui::dialog_banner::click_counts;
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
}

impl Answer {
    /// The strongest answer of its kind: drawn in the accent colour.
    fn strong(self) -> bool {
        matches!(
            self,
            Answer::Session(Choice::AllowSession) | Answer::Origin(true)
        )
    }
}

/// The three buttons, left to right; the last is the strongest.
pub const BUTTONS: [(&str, Choice); 3] = [
    ("Deny", Choice::Deny),
    ("Allow once", Choice::AllowOnce),
    ("Allow for this session", Choice::AllowSession),
];

/// The grant prompt's two buttons, left to right (ADR-010 decision 4): an origin grant lasts as
/// long as its session, so there is no "once".
pub const ORIGIN_BUTTONS: [(&str, bool); 2] = [("Deny", false), ("Allow for this session", true)];

/// What the grant prompt says for the origin ask shown (pure: tested without a window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginLook {
    /// "“claude-code” wants to act on https://a.example" (or "…use developer tools on …").
    pub title: String,
    /// "Tab: Inbox".
    pub tab: String,
    /// One sentence of what the grant allows, and for how long.
    pub allows: &'static str,
    /// "2 more waiting".
    pub waiting: Option<String>,
}

/// The grant prompt's words for the board's shown origin ask, if the shown ask is one.
pub fn origin_look(board: &AgentBoard) -> Option<OriginLook> {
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
    let tab = if ask.title.trim().is_empty() {
        "Tab: Untitled".to_owned()
    } else {
        format!("Tab: {}", ask.title)
    };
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
}

/// The sheet's words for the board's shown ask, if any.
pub fn look(board: &AgentBoard) -> Option<Look> {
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
    })
}

/// "Controlled by claude-code (act)" for the tab `tab`, with the session to stop, if any session
/// read or acted on it.
pub fn banner_words(board: &AgentBoard, tab: TabId) -> Option<(u64, String)> {
    let (session, live) = board.banner_for(tab)?;
    Some((
        session,
        format!("Controlled by {} ({})", live.client, live.mode_words()),
    ))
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

/// What the sheet tells the window.
#[derive(Clone)]
pub enum SheetEvent {
    /// An ask is shown: the sheet wants the keyboard (Esc denies).
    WantsKeyboard(FocusHandle),
    /// The person answered: the page may have the keyboard back.
    Answered,
}

/// The approval sheet (see the module docs). It redraws whenever the browser changes.
pub struct AgentSheet {
    browser: Entity<Browser>,
    focus: FocusHandle,
    /// The ask shown, and when it appeared (`click_counts`).
    shown: Option<ReplyId>,
    shown_at: Instant,
    /// The ask shown is an origin ask (the grant prompt): Esc answers it with `Origin(false)`.
    shown_origin: bool,
    _browser: Subscription,
}

impl EventEmitter<SheetEvent> for AgentSheet {}

impl AgentSheet {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<AgentSheet>) -> AgentSheet {
        let observed = cx.observe(&browser, |_, _, cx| cx.notify());
        AgentSheet {
            browser,
            focus: cx.focus_handle(),
            shown: None,
            shown_at: Instant::now(),
            shown_origin: false,
            _browser: observed,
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
        });
        cx.emit(SheetEvent::Answered);
    }

    /// What Esc answers for the ask shown: Deny, of its kind.
    fn deny(&self) -> Answer {
        if self.shown_origin {
            Answer::Origin(false)
        } else {
            Answer::Session(Choice::Deny)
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
        let strong = choice.strong();
        div()
            .id(("agent-sheet-button", n))
            .flex_none()
            .px(px(10.))
            .py(px(3.))
            .rounded(px(5.))
            .border_1()
            .border_color(if strong { theme.accent } else { theme.rule })
            .text_color(if strong { theme.accent } else { theme.ink })
            .hover(|s| s.bg(theme.tab_hover))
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
            .child(label)
            .into_any_element()
    }

    fn mode_chip(&self, reply: ReplyId, mode: AgentMode, chosen: bool, theme: Theme) -> AnyElement {
        let browser = self.browser.clone();
        div()
            .id(("agent-sheet-mode", mode_index(mode)))
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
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
        let board = self.browser.read(cx).agents();
        let now = board.front().map(Waiting::reply);
        let origin = origin_look(board);
        let look = look(board);
        if now != self.shown {
            self.shown = now;
            self.shown_at = Instant::now();
            if now.is_some() {
                cx.emit(SheetEvent::WantsKeyboard(self.focus.clone()));
            }
        }
        self.shown_origin = origin.is_some();
        let Some(reply) = self.shown else {
            return div().into_any_element();
        };
        let (text, buttons, warning) = match (look, origin) {
            (Some(look), _) => self.session_parts(reply, look, theme, cx),
            (None, Some(origin)) => self.origin_parts(origin, theme, cx),
            (None, None) => return div().into_any_element(),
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
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .bg(theme.panel)
            .border_b_1()
            .border_color(if warning { theme.warn } else { theme.accent })
            .text_size(px(12.))
            .child(text)
            .child(buttons)
            .into_any_element()
    }
}

impl AgentSheet {
    /// The approval sheet's text and buttons for the session ask `reply`, and whether the bar is
    /// drawn as a warning (an unsigned or unknown peer).
    fn session_parts(
        &self,
        reply: ReplyId,
        look: Look,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement, bool) {
        let mut picker = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .child(div().text_color(theme.ink_dim).child("Mode"));
        for (mode, chosen) in &look.modes {
            picker = picker.child(self.mode_chip(reply, *mode, *chosen, theme));
        }
        let mut allows = div()
            .flex()
            .gap(px(4.))
            .text_color(theme.ink_dim)
            .child(look.allows);
        if let Some(asked) = look.asked.clone() {
            allows = allows.child(asked);
        }
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(3.))
            .child(div().text_color(theme.ink).child(look.title.clone()))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_color(theme.ink_dim)
                            .truncate()
                            .child(look.process.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(if look.warning {
                                theme.warn
                            } else {
                                theme.ink_dim
                            })
                            .child(look.signing.clone()),
                    ),
            )
            .child(picker)
            .child(allows);
        let mut buttons = div().flex().flex_none().items_center().gap(px(8.));
        if let Some(waiting) = look.waiting.clone() {
            buttons = buttons.child(div().text_color(theme.ink_dim).child(waiting));
        }
        for (n, (label, choice)) in BUTTONS.iter().enumerate() {
            buttons = buttons.child(self.button(n, label, Answer::Session(*choice), theme, cx));
        }
        (
            text.into_any_element(),
            buttons.into_any_element(),
            look.warning,
        )
    }

    /// The grant prompt's text and buttons (ADR-010 decision 4): who wants what on which origin,
    /// the tab, what the grant allows; **Deny** and **Allow for this session**.
    fn origin_parts(
        &self,
        look: OriginLook,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement, bool) {
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(3.))
            .child(div().text_color(theme.ink).truncate().child(look.title))
            .child(div().text_color(theme.ink_dim).truncate().child(look.tab))
            .child(div().text_color(theme.ink_dim).child(look.allows));
        let mut buttons = div().flex().flex_none().items_center().gap(px(8.));
        if let Some(waiting) = look.waiting {
            buttons = buttons.child(div().text_color(theme.ink_dim).child(waiting));
        }
        for (n, (label, allow)) in ORIGIN_BUTTONS.iter().enumerate() {
            buttons = buttons.child(self.button(n, label, Answer::Origin(*allow), theme, cx));
        }
        (text.into_any_element(), buttons.into_any_element(), false)
    }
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
        .border_color(theme.warn)
        .text_color(theme.warn)
        .hover(|s| s.bg(theme.tab_hover))
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            trampoline::guard(|| {
                with_browser(&browser, cx, |b, cx| {
                    b.stop_agent(session, "the person pressed Stop", cx);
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
) -> Option<AnyElement> {
    let (session, words) = banner_words(board, tab?)?;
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
            .border_color(theme.warn)
            .text_size(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.warn)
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
        .text_color(theme.warn);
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
        assert_eq!(look(&board), None, "no ask, no sheet");
        let peer = json!({ "pid": 42, "path": "/opt/agent", "signing": "unsigned" });
        board.ask(ask(1, AgentMode::Act, Some(peer)));
        board.ask(ask(2, AgentMode::Dev, None));
        let l = look(&board).unwrap();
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
        assert_eq!(l.waiting.as_deref(), Some("1 more waiting"));
        // Lowered: the picker and the sentence follow, and it says what was asked.
        board.lower(ReplyId(1), AgentMode::Observe);
        let l = look(&board).unwrap();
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
        assert_eq!(origin_look(&board), None, "behind the session ask");
        assert!(look(&board).is_some());
        board.decide(ReplyId(1), Choice::Deny, now);
        assert_eq!(look(&board), None);
        let l = origin_look(&board).unwrap();
        assert_eq!(
            l.title,
            "\u{201c}claude-code\u{201d} wants to act on https://mail.example.com"
        );
        assert_eq!(l.tab, "Tab: Inbox");
        assert!(
            l.allows.ends_with("until the session ends."),
            "{}",
            l.allows
        );
        assert_eq!(l.waiting.as_deref(), Some("1 more waiting"));
        board.decide_origin(ReplyId(2), false);
        let l = origin_look(&board).unwrap();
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
            origin_look(&board)
                .unwrap()
                .title
                .starts_with("\u{201c}An agent\u{201d}")
        );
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
            banner_words(&board, TabId(8)),
            Some((3, "Controlled by claude-code (act)".to_owned()))
        );
        assert_eq!(banner_words(&board, TabId(9)), None);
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
                if line.contains("PersonsClick::new()") {
                    clicks.push(format!("{name}:{}", n + 1));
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
        // Two buttons' listener (one per button, built by `button`) and Esc's.
        assert_eq!(clicks.len(), 2, "{clicks:?}");
        assert!(clicks.iter().all(|c| c.starts_with("agent_sheet.rs:")));
        let me = include_str!("agent_sheet.rs");
        for listener in [".on_mouse_up(", ".on_key_down("] {
            let at = me.find(listener).unwrap();
            assert!(
                me[at..at + 400].contains("PersonsClick::new()"),
                "{listener}"
            );
        }
    }
}
