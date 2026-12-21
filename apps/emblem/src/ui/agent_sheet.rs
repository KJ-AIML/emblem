//! Agent sessions in Emblem's own chrome (ADR-010 decision 3, MCP Phase 3c-ii), all drawn by GPUI:
//!
//! - **The approval sheet** (`AgentSheet`): the oldest waiting agent ask (`agent_session::
//!   AgentBoard::shown`). It names the client and its version, the process on the other end of the
//!   socket (pid, executable path, signature; "Unsigned binary" or "Unknown signature" in the
//!   warning colour), the mode asked with one sentence of what it allows, and a picker to lower it.
//!   Three buttons: **Deny**, **Allow once**, **Allow for this session**. Esc is Deny. Further asks
//!   wait ("2 more waiting"); the sheet closes when its ask times out.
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

use crate::agent_session::{self, AgentBoard, Choice};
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

/// The three buttons, left to right; the last is the strongest.
pub const BUTTONS: [(&str, Choice); 3] = [
    ("Deny", Choice::Deny),
    ("Allow once", Choice::AllowOnce),
    ("Allow for this session", Choice::AllowSession),
];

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
            _browser: observed,
        }
    }

    /// The person chose `choice` for the shown ask (a button, or Esc). Called only from this
    /// sheet's GPUI listeners.
    fn answer(&mut self, choice: Choice, click: PersonsClick, cx: &mut Context<Self>) {
        let Some(reply) = self.shown else {
            return;
        };
        with_browser(&self.browser, cx, |b, cx| {
            b.agent_decided(click, reply, choice, cx);
        });
        cx.emit(SheetEvent::Answered);
    }

    fn button(
        &self,
        n: usize,
        label: &'static str,
        choice: Choice,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strong = choice == Choice::AllowSession;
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
        let now = board.shown().map(|a| a.ask.reply);
        let look = look(board);
        if now != self.shown {
            self.shown = now;
            self.shown_at = Instant::now();
            if now.is_some() {
                cx.emit(SheetEvent::WantsKeyboard(self.focus.clone()));
            }
        }
        let (Some(reply), Some(look)) = (self.shown, look) else {
            return div().into_any_element();
        };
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
            buttons = buttons.child(self.button(n, label, *choice, theme, cx));
        }
        div()
            .id("agent-sheet")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                trampoline::guard(|| {
                    if e.keystroke.key == "escape" {
                        this.answer(Choice::Deny, PersonsClick::new(), cx);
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
            .border_color(if look.warning {
                theme.warn
            } else {
                theme.accent
            })
            .text_size(px(12.))
            .child(text)
            .child(buttons)
            .into_any_element()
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
