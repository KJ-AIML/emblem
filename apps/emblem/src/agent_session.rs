//! Agent sessions as the window shows them (ADR-010 decision 3, MCP Phase 3c-ii): a pure model, no
//! GPUI, no socket, no clock of its own (every `now` is given, so the tests inject the time).
//!
//! - **The approval sheet's queue.** Each `Effect::AskAgentSession` the engine owes the app is one
//!   ask (`ask`). The sheet shows one at a time, the oldest first (`shown`); the others wait. The
//!   person may lower the mode of the shown one (`lower`, never above what the agent asked) and
//!   answers it (`decide`): **Allow for this session**, **Allow once** or **Deny**. The person may
//!   also turn on their own spaces for the session (`toggle_space`, MCP 3d-ii; off by default, the
//!   Agent Space is always in): both approvals carry them (`Decision::spaces`). An ask goes
//!   without an answer when the engine's 120 s timer denies it, when the agent's connection closes,
//!   or when the profile changes (`forget_ask`, `forget_asks`).
//! - **The live sessions.** An approval becomes a live session when the script router binds it
//!   (`began`, with the engine's session id). Each call of the session restarts its idle clock and
//!   adds the tab it read or acted on to the session's touched tabs (`called`): the tab's banner
//!   ("Controlled by <client> (<mode>)" + Stop) shows on those tabs only (`banner_for`). The
//!   toolbar's indicator lists every live session (`live`).
//! - **Lifetime.** A session ends when its connection closes, when the person presses **Stop**,
//!   when its one call is done (**Allow once**), after `IDLE` without a call (`idle_expired`),
//!   (`FULL_IDLE` for one with Full access) and when the Mac sleeps or locks, the profile changes, or Emblem quits (`end_all`), and when
//!   Settings › Agent access goes from on to off (`access`, which clears the whole bar too). "Allow
//!   for this session" never outlives these.
//!
//! - **The grant prompt's asks** (ADR-010 decision 4, MCP 3d-i). Each `Effect::AskAgentOrigin` is
//!   one origin ask (`ask_origin`): a live session wants to act on, or use developer tools on, an
//!   origin. It waits in the same queue as the session asks (`front`), and the person answers it
//!   with **Allow for this session** or **Deny** (`decide_origin`). It goes without an answer on
//!   the engine's 120 s timer, and when its session ends (`ended`, `end_all`).
//! - **The confirmation bar's asks** (ADR-010 decision 5, MCP 3e-i). Each `Effect::AskAgentConfirm`
//!   is one held call (`ask_confirm`): a live session's consequential action, which runs only if
//!   the person allows it. It waits in the same queue (`front`, `shown_confirm`), and the person
//!   answers it with **Allow once** or **Deny** (`decide_confirm`). Each answer covers that one
//!   call. It goes without an answer on the engine's 120 s timer, and when its session ends.
//!
//! The router's news reaches `began` and `called` only through the script socket.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::time::{Duration, Instant};

use emblem_engine::agent_access::AgentMode;
use emblem_primitives::{ReplyId, SpaceId, TabId};
use serde_json::Value;

use crate::wiring::{AgentAsk, HeldAsk, OriginAsk};

/// A session with no call for this long ends (ADR-010 decision 3).
pub const IDLE: Duration = Duration::from_secs(30 * 60);

/// The same for a session with **Full access** (ADR-015): long enough to be left at work.
pub const FULL_IDLE: Duration = Duration::from_secs(8 * 60 * 60);

/// The buttons of the approval sheet (Esc is `Deny`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// **Allow for this session**: until the connection closes, Stop, or the lifetime rules.
    AllowSession,
    /// **Allow once**: the session ends after its first completed tool call (the router).
    AllowOnce,
    /// **Full access** (ADR-015): as `AllowSession`, and the session need not ask for each site and
    /// each submit. Offered only while `AgentBoard::offers_full` says so.
    FullAccess,
    /// **Deny** (or Esc).
    Deny,
}

/// What the person decided for one ask: the engine's decision event is made of
/// it (`app::Browser::agent_decided`, and nowhere else).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub reply: ReplyId,
    /// `Some(mode)`: approved in that mode (never above what was asked); `None`: denied.
    pub approved: Option<AgentMode>,
    pub once: bool,
    /// The person chose **Full access** (ADR-015).
    pub full: bool,
    /// The person's own spaces the person turned on for the session (MCP 3d-ii), besides the
    /// Agent Space, which is always in its scope. None for a denial.
    pub spaces: Vec<SpaceId>,
}

/// One ask waiting in the sheet's queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub ask: AgentAsk,
    /// The mode the person picked in the sheet: the asked one, or lower.
    pub chosen: AgentMode,
    /// The person's own spaces the person turned on in the sheet's "Spaces:" row (MCP 3d-ii):
    /// none until they click one.
    pub spaces: BTreeSet<SpaceId>,
}

/// What the person decided for one origin ask (the grant prompt): the engine's decision event is
/// made of it (`app::Browser::origin_decided`, and nowhere else).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginDecision {
    pub reply: ReplyId,
    pub allowed: bool,
}

/// What the person decided for one held call (the confirmation bar): the engine's decision event
/// is made of it (`app::Browser::confirm_decided`, and nowhere else).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmDecision {
    pub reply: ReplyId,
    pub allowed: bool,
}

/// One ask in the bar's queue: an agent asking for a session (the approval sheet), a session
/// asking for an origin grant (the grant prompt), or a session's held call (the confirmation bar).
/// Every kind waits in one queue, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waiting {
    Session(Ask),
    Origin(OriginAsk),
    Confirm(HeldAsk),
}

impl Waiting {
    /// The engine's reply the ask waits on.
    pub fn reply(&self) -> ReplyId {
        match self {
            Waiting::Session(a) => a.ask.reply,
            Waiting::Origin(a) => a.reply,
            Waiting::Confirm(a) => a.reply,
        }
    }

    /// The live session the ask belongs to; none for a session ask.
    fn session(&self) -> Option<u64> {
        match self {
            Waiting::Session(_) => None,
            Waiting::Origin(a) => Some(a.session),
            Waiting::Confirm(a) => Some(a.session),
        }
    }
}

/// A live (approved and bound) agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub client: String,
    pub mode: AgentMode,
    pub once: bool,
    /// The engine gave it **Full access** (ADR-015).
    pub full: bool,
    /// When its last call started (or when it began).
    last_call: Instant,
    /// The tabs its calls read or acted on: where its banner shows.
    touched: BTreeSet<TabId>,
}

impl Live {
    /// How the indicator and the banner name the session: "act", "act, once", or "act, full
    /// access".
    pub fn mode_words(&self) -> String {
        if self.full {
            format!("{}, full access", self.mode.as_str())
        } else if self.once {
            format!("{}, once", self.mode.as_str())
        } else {
            self.mode.as_str().to_owned()
        }
    }

    /// When it goes idle, if it makes no more calls.
    fn idle_at(&self) -> Instant {
        let after = if self.full { FULL_IDLE } else { IDLE };
        self.last_call.checked_add(after).unwrap_or(self.last_call)
    }
}

/// The sheet's queue and the live sessions (see the module docs).
#[derive(Debug, Default)]
pub struct AgentBoard {
    asks: VecDeque<Waiting>,
    /// Approvals the router has not bound yet, by the ask's reply: what the person saw.
    approved: HashMap<ReplyId, Live>,
    live: BTreeMap<u64, Live>,
    /// Settings › Agent access as the window last saw it (`access`).
    access_on: bool,
    /// Settings › Offer Full access to agents as the window last saw it (`full_access`).
    full_on: bool,
}

impl AgentBoard {
    /// An agent asks to use this profile: it waits behind any ask already in the bar.
    pub fn ask(&mut self, ask: AgentAsk) {
        let chosen = ask.mode;
        self.asks.push_back(Waiting::Session(Ask {
            ask,
            chosen,
            spaces: BTreeSet::new(),
        }));
    }

    /// A session asks for an origin grant: it waits behind any ask already in the bar (session
    /// asks and origin asks share the queue).
    pub fn ask_origin(&mut self, ask: OriginAsk) {
        self.asks.push_back(Waiting::Origin(ask));
    }

    /// A session's call is held for the person: it waits behind any ask already in the bar.
    pub fn ask_confirm(&mut self, ask: HeldAsk) {
        self.asks.push_back(Waiting::Confirm(ask));
    }

    /// The ask the bar shows: the oldest, of any kind.
    pub fn front(&self) -> Option<&Waiting> {
        self.asks.front()
    }

    /// The session ask the bar shows, when the oldest ask is one (the approval sheet).
    pub fn shown(&self) -> Option<&Ask> {
        match self.asks.front()? {
            Waiting::Session(a) => Some(a),
            Waiting::Origin(_) | Waiting::Confirm(_) => None,
        }
    }

    /// The origin ask the bar shows, when the oldest ask is one (the grant prompt).
    pub fn shown_origin(&self) -> Option<&OriginAsk> {
        match self.asks.front()? {
            Waiting::Origin(a) => Some(a),
            Waiting::Session(_) | Waiting::Confirm(_) => None,
        }
    }

    /// The held call the bar shows, when the oldest ask is one (the confirmation bar).
    pub fn shown_confirm(&self) -> Option<&HeldAsk> {
        match self.asks.front()? {
            Waiting::Confirm(a) => Some(a),
            Waiting::Session(_) | Waiting::Origin(_) => None,
        }
    }

    /// No session is live and nothing is asked: there is no agent to work around.
    pub fn is_idle(&self) -> bool {
        self.live.is_empty() && self.asks.is_empty()
    }

    /// Does the shown ask (`reply`) want the keyboard when it comes up? A session that wants to start
    /// is about the whole of Emblem: yes. A live session's question is about one tab: only where
    /// that tab is on screen (`shown`), else the person is at something else and it waits for them
    /// to look.
    pub fn takes_keyboard(&self, reply: ReplyId, shown: impl Fn(TabId) -> bool) -> bool {
        match self.asks.front() {
            Some(front) if front.reply() == reply => match front {
                Waiting::Session(_) => true,
                Waiting::Origin(ask) => shown(ask.tab),
                Waiting::Confirm(ask) => ask.tab.is_some_and(shown),
            },
            _ => false,
        }
    }

    /// How many asks wait behind the shown one.
    pub fn waiting(&self) -> usize {
        self.asks.len().saturating_sub(1)
    }

    /// The person picked `mode` in the shown ask (`reply`): never above what the agent asked. An
    /// ask that is not the shown one is left alone.
    pub fn lower(&mut self, reply: ReplyId, mode: AgentMode) {
        if let Some(Waiting::Session(front)) = self.asks.front_mut()
            && front.ask.reply == reply
        {
            front.chosen = mode.min(front.ask.mode);
        }
    }

    /// The person clicked the chip of their space `space` in the shown ask (`reply`): it turns on
    /// for the session if it was off, off if it was on (MCP 3d-ii). Called only by
    /// `app::Browser::toggle_agent_space`, which needs the sheet's `PersonsClick`. An ask that is
    /// not the shown one is left alone. Whether the space is on now.
    pub fn toggle_space(&mut self, reply: ReplyId, space: SpaceId) -> bool {
        let Some(Waiting::Session(front)) = self.asks.front_mut() else {
            return false;
        };
        if front.ask.reply != reply {
            return false;
        }
        if front.spaces.remove(&space) {
            false
        } else {
            front.spaces.insert(space)
        }
    }

    /// The person answered the shown ask (`reply`) with `choice` at `now`: it leaves the queue and
    /// the next one is shown. `None` when `reply` is not the shown ask (it timed out, or a click
    /// that was meant for another one).
    pub fn decide(&mut self, reply: ReplyId, choice: Choice, now: Instant) -> Option<Decision> {
        if self.shown().map(|a| a.ask.reply) != Some(reply) {
            return None;
        }
        let Some(Waiting::Session(Ask {
            ask,
            chosen,
            spaces,
        })) = self.asks.pop_front()
        else {
            return None;
        };
        let once = choice == Choice::AllowOnce;
        let full = choice == Choice::FullAccess && self.full_on && chosen >= AgentMode::Act;
        let approved = (choice != Choice::Deny).then_some(chosen);
        if approved.is_some() {
            self.approved.insert(
                reply,
                Live {
                    client: ask.client,
                    mode: chosen,
                    once,
                    // The engine's word counts (`got_full`), not the button's.
                    full: false,
                    last_call: now,
                    touched: BTreeSet::new(),
                },
            );
        }
        let spaces = if approved.is_some() {
            spaces.into_iter().collect()
        } else {
            Vec::new()
        };
        Some(Decision {
            reply,
            approved,
            once,
            full,
            spaces,
        })
    }

    /// May the shown session ask be given Full access (ADR-015)? Only while Settings offers it, and
    /// only when the mode picked lets the session act: reading alone never asks.
    pub fn offers_full(&self) -> bool {
        self.full_on && self.shown().is_some_and(|a| a.chosen >= AgentMode::Act)
    }

    /// Settings › Offer Full access to agents is `on` now (the app says so after every call and
    /// event). Off, no live session has it any more (the engine does the same), so the 30 idle
    /// minutes count again: `true` when that changed a session.
    pub fn full_access(&mut self, on: bool) -> bool {
        self.full_on = on;
        let mut changed = false;
        for live in self.live.values_mut().filter(|l| !on && l.full) {
            live.full = false;
            changed = true;
        }
        changed
    }

    /// The engine gave the live session `session` Full access.
    pub fn got_full(&mut self, session: u64) {
        if let Some(live) = self.live.get_mut(&session) {
            live.full = self.full_on;
        }
    }

    /// The person answered the shown origin ask (`reply`): **Allow for this session** (`allow`) or
    /// **Deny** (or Esc). It leaves the queue and the next ask is shown. `None` when `reply` is not
    /// the shown origin ask.
    pub fn decide_origin(&mut self, reply: ReplyId, allow: bool) -> Option<OriginDecision> {
        if self.shown_origin().map(|a| a.reply) != Some(reply) {
            return None;
        }
        self.asks.pop_front();
        Some(OriginDecision {
            reply,
            allowed: allow,
        })
    }

    /// The person answered the shown held call (`reply`): **Allow once** (`allow`) or **Deny** (or
    /// Esc). It leaves the queue and the next ask is shown; nothing is kept for a later call.
    /// `None` when `reply` is not the shown held call.
    pub fn decide_confirm(&mut self, reply: ReplyId, allow: bool) -> Option<ConfirmDecision> {
        if self.shown_confirm().map(|a| a.reply) != Some(reply) {
            return None;
        }
        self.asks.pop_front();
        Some(ConfirmDecision {
            reply,
            allowed: allow,
        })
    }

    /// The client of the live session `session`, as the person approved it.
    pub fn client_of(&self, session: u64) -> Option<&str> {
        self.live.get(&session).map(|l| l.client.as_str())
    }

    /// The ask `reply` is over without the person (the engine's timer denied it, its connection
    /// closed): it leaves the sheet. Says whether it was there.
    pub fn forget_ask(&mut self, reply: ReplyId) -> bool {
        self.approved.remove(&reply);
        let before = self.asks.len();
        self.asks.retain(|a| a.reply() != reply);
        self.asks.len() != before
    }

    /// Every ask is over (the profile changed: the engine failed them).
    pub fn forget_asks(&mut self) {
        self.asks.clear();
        self.approved.clear();
    }

    /// The router bound session `session` (the answer to ask `reply`): it is live from `now`, in
    /// the mode the engine granted. What the person approved names it; an approval the board did
    /// not see (none in practice) is named by the router's word.
    pub fn began(
        &mut self,
        session: u64,
        reply: Option<ReplyId>,
        client: String,
        mode: AgentMode,
        once: bool,
        now: Instant,
    ) {
        let seen = reply.and_then(|r| self.approved.remove(&r));
        let mut live = seen.unwrap_or(Live {
            client,
            mode,
            once,
            full: false,
            last_call: now,
            touched: BTreeSet::new(),
        });
        live.mode = mode;
        live.once = once;
        live.last_call = now;
        self.live.insert(session, live);
    }

    /// A call of `session` at `now`: its idle clock starts again, and `tab` (the tab it read or
    /// acted on, if any) gets its banner.
    pub fn called(&mut self, session: u64, tab: Option<TabId>, now: Instant) {
        if let Some(live) = self.live.get_mut(&session) {
            live.last_call = now;
            live.touched.extend(tab);
        }
    }

    /// Session `session` is over: its origin asks and its held calls leave the bar (the engine
    /// denies them, and answers a held call "session ended"). Says whether it was live.
    pub fn ended(&mut self, session: u64) -> bool {
        self.asks.retain(|a| a.session() != Some(session));
        self.live.remove(&session).is_some()
    }

    /// Every session is over (sleep, lock, a profile switch, quit): the ids that were live. Every
    /// origin ask and held call leaves the bar; session asks wait for the person or their timer.
    pub fn end_all(&mut self) -> Vec<u64> {
        self.asks.retain(|a| matches!(a, Waiting::Session(_)));
        let all = self.live.keys().copied().collect();
        self.live.clear();
        all
    }

    /// Settings › Agent access is `on` now (the app says so after every call and event). From on
    /// to off ends every session at once, as **Stop** does for each (ADR-010 decision 3): the ids
    /// that were live, and every ask leaves the bar, the approval sheet's too (the engine answers
    /// them: `Engine::deny_agent_session_asks`, and `Engine::end_agent_session` for a session's).
    /// `None` for anything else: off to off (a test world, whose sheet approvals the setting does
    /// not tie, keeps them), on to on, off to on.
    pub fn access(&mut self, on: bool) -> Option<Vec<u64>> {
        let was = std::mem::replace(&mut self.access_on, on);
        if !was || on {
            return None;
        }
        self.forget_asks();
        Some(self.end_all())
    }

    /// The live sessions, oldest id first: the toolbar's indicator.
    pub fn live(&self) -> impl Iterator<Item = (u64, &Live)> {
        self.live.iter().map(|(id, live)| (*id, live))
    }

    /// The session whose banner `tab` shows: the oldest live one that read or acted on it.
    pub fn banner_for(&self, tab: TabId) -> Option<(u64, &Live)> {
        self.live().find(|(_, live)| live.touched.contains(&tab))
    }

    /// The sessions with no call for `IDLE` (`FULL_IDLE`) at `now`.
    pub fn idle_expired(&self, now: Instant) -> Vec<u64> {
        self.live
            .iter()
            .filter(|(_, live)| now >= live.idle_at())
            .map(|(id, _)| *id)
            .collect()
    }

    /// When the next session would go idle: the one timer the app keeps while any is live.
    pub fn next_idle(&self) -> Option<Instant> {
        self.live.values().map(Live::idle_at).min()
    }
}

/// What the sheet says about the process on the other end of the socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerLook {
    /// "pid 123, /usr/local/bin/agent".
    pub process: String,
    /// The signature in words: "Signed com.example.agent (team ABCD1234)", "Unsigned binary", ...
    pub signing: String,
    /// Unsigned, an invalid signature, or one that could not be read: drawn as a warning.
    pub warning: bool,
}

/// `peer` (the router's `{pid, path, signing}`, `platform::peer_label`) in the sheet's words. No
/// peer at all (a platform that cannot tell) is a warning too.
pub fn peer_look(peer: Option<&Value>) -> PeerLook {
    let Some(peer) = peer else {
        return PeerLook {
            process: "Process unknown".to_owned(),
            signing: "Unknown signature".to_owned(),
            warning: true,
        };
    };
    let pid = peer.get("pid").and_then(Value::as_u64);
    let path = peer.get("path").and_then(Value::as_str);
    let process = match (pid, path) {
        (Some(pid), Some(path)) => format!("pid {pid}, {path}"),
        (Some(pid), None) => format!("pid {pid}, path unknown"),
        (None, Some(path)) => path.to_owned(),
        (None, None) => "Process unknown".to_owned(),
    };
    let said = peer.get("signing").and_then(Value::as_str).unwrap_or("");
    let (signing, warning) = if let Some(rest) = said.strip_prefix("signed ") {
        match rest.split_once(" team ") {
            Some((id, team)) => (format!("Signed {id} (team {team})"), false),
            None => (format!("Signed {rest}"), false),
        }
    } else if let Some(id) = said.strip_prefix("ad-hoc signed ") {
        // A valid signature with no team: ad hoc, or one of the system's own (3c-i cannot tell).
        (format!("Signed {id}, no team"), false)
    } else {
        match said {
            "unsigned" => ("Unsigned binary".to_owned(), true),
            "invalid signature" => ("Invalid signature".to_owned(), true),
            _ => ("Unknown signature".to_owned(), true),
        }
    };
    PeerLook {
        process,
        signing,
        warning,
    }
}

/// One plain sentence of what `mode` allows, for the sheet.
pub fn mode_sentence(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Observe => "Read your tabs and pages, but not click, type or open anything.",
        AgentMode::Act => {
            "Read, click, type, open and close tabs on the sites you are signed in to."
        }
        AgentMode::Dev => {
            "Everything Act allows, plus console messages, request bodies and hooks in the page."
        }
    }
}

/// Is `space` the Agent Space with the icon Emblem gave it? Then the agent's mark stands for that
/// icon (`ui::mark::agent_mark`), and in a line of words only the name does. A space whose icon the
/// person chose keeps it.
pub fn has_agent_mark(space: &emblem_domain::Space) -> bool {
    space.agent && space.icon == emblem_domain::spaces::AGENT_SPACE_ICON
}

/// A space in a line of words: "💼 Work", or "Agent" (`has_agent_mark`).
pub fn space_words(space: &emblem_domain::Space) -> String {
    if has_agent_mark(space) {
        space.name.clone()
    } else {
        format!("{} {}", space.icon, space.name)
    }
}

/// The grant prompt's tab line: "Tab: Example Domain · Agent" (MCP 3d-ii). Sessions act in
/// spaces the person may not be looking at, and two tabs may share a title, so the line names the
/// tab's space (its icon and name) for every space: the person always sees whether the agent works
/// where their sign-ins are. A blank title is "Untitled"; a tab no space holds (closed meanwhile)
/// has no space part.
pub fn tab_line(title: &str, space: Option<&emblem_domain::Space>) -> String {
    let title = if title.trim().is_empty() {
        "Untitled"
    } else {
        title
    };
    match space {
        Some(space) => format!("Tab: {title} \u{00b7} {}", space_words(space)),
        None => format!("Tab: {title}"),
    }
}

/// The modes the person may pick for an ask of `asked`: the asked one and every weaker one.
pub fn modes_up_to(asked: AgentMode) -> Vec<AgentMode> {
    [AgentMode::Observe, AgentMode::Act, AgentMode::Dev]
        .into_iter()
        .filter(|m| *m <= asked)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask(reply: u64, client: &str, mode: AgentMode) -> AgentAsk {
        AgentAsk {
            reply: ReplyId(reply),
            client: client.to_owned(),
            version: "1.0".to_owned(),
            mode,
            peer: None,
        }
    }

    /// One sheet at a time, the oldest first; the next shows when it is answered; an answer for
    /// an ask that is not the shown one does nothing.
    #[test]
    fn the_sheet_shows_one_ask_at_a_time_and_queues_the_rest() {
        let now = Instant::now();
        let mut board = AgentBoard::default();
        assert!(board.shown().is_none());
        board.ask(ask(1, "first", AgentMode::Act));
        board.ask(ask(2, "second", AgentMode::Dev));
        board.ask(ask(3, "third", AgentMode::Observe));
        assert_eq!(board.shown().map(|a| a.ask.client.as_str()), Some("first"));
        assert_eq!(board.waiting(), 2);
        // A click meant for another ask (a stale sheet) does nothing.
        assert_eq!(board.decide(ReplyId(2), Choice::AllowSession, now), None);
        assert_eq!(
            board.decide(ReplyId(1), Choice::Deny, now),
            Some(Decision {
                reply: ReplyId(1),
                approved: None,
                once: false,
                full: false,
                spaces: Vec::new(),
            })
        );
        assert_eq!(board.shown().map(|a| a.ask.reply), Some(ReplyId(2)));
        assert_eq!(
            board.decide(ReplyId(2), Choice::AllowOnce, now),
            Some(Decision {
                reply: ReplyId(2),
                approved: Some(AgentMode::Dev),
                once: true,
                full: false,
                spaces: Vec::new(),
            })
        );
        assert_eq!(
            board.decide(ReplyId(3), Choice::AllowSession, now),
            Some(Decision {
                reply: ReplyId(3),
                approved: Some(AgentMode::Observe),
                once: false,
                full: false,
                spaces: Vec::new(),
            })
        );
        assert!(board.shown().is_none());
        assert_eq!(board.waiting(), 0);
    }

    /// The engine's timer denied an ask (or its connection closed): the sheet closes, or the ask
    /// leaves the queue; an answer after that does nothing.
    #[test]
    fn a_timed_out_ask_closes_its_sheet() {
        let now = Instant::now();
        let mut board = AgentBoard::default();
        board.ask(ask(1, "a", AgentMode::Act));
        board.ask(ask(2, "b", AgentMode::Act));
        assert!(
            board.forget_ask(ReplyId(2)),
            "a waiting one leaves the queue"
        );
        assert_eq!(board.waiting(), 0);
        assert!(board.forget_ask(ReplyId(1)), "the shown one closes");
        assert!(board.shown().is_none());
        assert!(!board.forget_ask(ReplyId(1)));
        assert_eq!(board.decide(ReplyId(1), Choice::AllowSession, now), None);
        // A profile switch: every ask goes.
        board.ask(ask(3, "c", AgentMode::Act));
        board.ask(ask(4, "d", AgentMode::Act));
        board.forget_asks();
        assert!(board.shown().is_none());
    }

    /// The person may lower the mode, never raise it above what the agent asked; the lowered mode
    /// is what the approval carries. Only the shown ask can be lowered.
    #[test]
    fn the_person_may_lower_the_mode() {
        let now = Instant::now();
        let mut board = AgentBoard::default();
        board.ask(ask(1, "a", AgentMode::Act));
        board.ask(ask(2, "b", AgentMode::Dev));
        board.lower(ReplyId(1), AgentMode::Dev);
        assert_eq!(board.shown().map(|a| a.chosen), Some(AgentMode::Act));
        board.lower(ReplyId(2), AgentMode::Observe);
        board.lower(ReplyId(1), AgentMode::Observe);
        assert_eq!(board.shown().map(|a| a.chosen), Some(AgentMode::Observe));
        let decided = board.decide(ReplyId(1), Choice::AllowSession, now);
        assert_eq!(decided.and_then(|d| d.approved), Some(AgentMode::Observe));
        assert_eq!(board.shown().map(|a| a.chosen), Some(AgentMode::Dev));
        assert_eq!(
            modes_up_to(AgentMode::Act),
            [AgentMode::Observe, AgentMode::Act]
        );
        assert_eq!(modes_up_to(AgentMode::Observe), [AgentMode::Observe]);
        assert_eq!(modes_up_to(AgentMode::Dev).len(), 3);
    }

    /// MCP 3d-ii: the person's spaces are off for a new ask; a click turns one on, a second off;
    /// only the shown ask's chips count. Allow once and Allow for this session both carry them;
    /// a denial carries none; the next ask starts with none.
    #[test]
    fn the_person_turns_spaces_on_for_the_shown_ask_only() {
        let now = Instant::now();
        let mut board = AgentBoard::default();
        let (work, play) = (SpaceId::from_raw(2), SpaceId::from_raw(3));
        board.ask(ask(1, "a", AgentMode::Act));
        board.ask(ask(2, "b", AgentMode::Act));
        board.ask(ask(3, "c", AgentMode::Act));
        assert!(board.shown().unwrap().spaces.is_empty(), "off by default");
        assert!(!board.toggle_space(ReplyId(2), work), "not the shown ask");
        assert!(board.toggle_space(ReplyId(1), work));
        assert!(board.toggle_space(ReplyId(1), play));
        assert!(
            !board.toggle_space(ReplyId(1), play),
            "a second click turns it off"
        );
        assert_eq!(
            board.shown().unwrap().spaces,
            BTreeSet::from([work]),
            "{:?}",
            board.shown()
        );
        let once = board.decide(ReplyId(1), Choice::AllowOnce, now).unwrap();
        assert_eq!((once.once, once.spaces), (true, vec![work]));
        assert!(
            board.shown().unwrap().spaces.is_empty(),
            "the next starts with none"
        );
        board.toggle_space(ReplyId(2), play);
        let session = board.decide(ReplyId(2), Choice::AllowSession, now).unwrap();
        assert_eq!(session.spaces, [play]);
        board.toggle_space(ReplyId(3), work);
        let denied = board.decide(ReplyId(3), Choice::Deny, now).unwrap();
        assert_eq!((denied.approved, denied.spaces), (None, Vec::new()));
        assert!(!board.toggle_space(ReplyId(3), work), "answered");
    }

    fn live_board(now: Instant) -> AgentBoard {
        let mut board = AgentBoard::default();
        board.ask(ask(1, "claude-code", AgentMode::Act));
        board.decide(ReplyId(1), Choice::AllowSession, now);
        board.began(
            7,
            Some(ReplyId(1)),
            "router-word".to_owned(),
            AgentMode::Act,
            false,
            now,
        );
        board
    }

    /// The tabs a session read or acted on get its banner; others do not. The banner names the
    /// client the person approved and the mode the engine granted.
    #[test]
    fn the_banner_shows_on_the_tabs_a_session_touched() {
        let now = Instant::now();
        let mut board = live_board(now);
        let (id, live) = board.live().next().unwrap();
        assert_eq!((id, live.client.as_str()), (7, "claude-code"));
        assert!(board.banner_for(TabId(3)).is_none(), "nothing touched yet");
        board.called(7, Some(TabId(3)), now);
        board.called(7, None, now);
        board.called(7, Some(TabId(5)), now);
        board.called(99, Some(TabId(9)), now);
        assert_eq!(board.banner_for(TabId(3)).map(|(id, _)| id), Some(7));
        assert_eq!(board.banner_for(TabId(5)).map(|(id, _)| id), Some(7));
        assert!(board.banner_for(TabId(4)).is_none());
        assert!(board.banner_for(TabId(9)).is_none(), "an unknown session");
        assert_eq!(board.banner_for(TabId(3)).unwrap().1.mode_words(), "act");
        assert!(board.ended(7));
        assert!(
            board.banner_for(TabId(3)).is_none(),
            "gone with its session"
        );
        assert!(!board.ended(7));
        // Allow once says so.
        board.began(8, None, "x".to_owned(), AgentMode::Observe, true, now);
        assert_eq!(board.live().next().unwrap().1.mode_words(), "observe, once");
        assert_eq!(board.live().next().unwrap().1.client, "x");
    }

    /// Idle for 30 minutes (an injected clock): the session ends; a call restarts the clock. The
    /// next check is due when the oldest idle clock runs out.
    #[test]
    fn a_session_ends_after_thirty_idle_minutes() {
        let t0 = Instant::now();
        let mut board = live_board(t0);
        board.began(8, None, "other".to_owned(), AgentMode::Observe, false, t0);
        assert_eq!(board.next_idle(), Some(t0 + IDLE));
        let minute = Duration::from_secs(60);
        assert!(board.idle_expired(t0 + 29 * minute).is_empty());
        board.called(8, None, t0 + 20 * minute);
        assert_eq!(board.idle_expired(t0 + IDLE), [7]);
        assert_eq!(board.next_idle(), Some(t0 + IDLE));
        board.ended(7);
        assert_eq!(board.next_idle(), Some(t0 + 20 * minute + IDLE));
        assert!(board.idle_expired(t0 + 49 * minute).is_empty());
        assert_eq!(board.idle_expired(t0 + 50 * minute), [8]);
        board.ended(8);
        assert_eq!(board.next_idle(), None, "no session, no timer");
    }

    /// ADR-015: Full access is offered only while Settings says so and the picked mode may act; the
    /// decision carries it; a session has it only once the engine said so, and then it may be idle
    /// for 8 hours. Settings off takes it from a live session: its 30 minutes count again.
    #[test]
    fn full_access_is_offered_by_settings_and_lasts_eight_idle_hours() {
        let t0 = Instant::now();
        let hour = Duration::from_secs(3600);
        let mut board = AgentBoard::default();
        assert!(!board.offers_full(), "no ask");
        board.ask(ask(1, "a", AgentMode::Dev));
        assert!(!board.offers_full(), "off by default");
        let refused = board.decide(ReplyId(1), Choice::FullAccess, t0).unwrap();
        assert_eq!(
            (refused.approved, refused.full),
            (Some(AgentMode::Dev), false)
        );

        assert!(!board.full_access(true));
        board.ask(ask(2, "b", AgentMode::Dev));
        assert!(board.offers_full());
        board.lower(ReplyId(2), AgentMode::Observe);
        assert!(!board.offers_full(), "reading alone never asks");
        board.lower(ReplyId(2), AgentMode::Act);
        assert!(board.offers_full());
        let given = board.decide(ReplyId(2), Choice::FullAccess, t0).unwrap();
        assert_eq!(
            (given.approved, given.once, given.full),
            (Some(AgentMode::Act), false, true)
        );
        board.ask(ask(3, "c", AgentMode::Act));
        let plain = board.decide(ReplyId(3), Choice::AllowSession, t0).unwrap();
        assert!(!plain.full, "another button never gives it");

        board.began(
            7,
            Some(ReplyId(2)),
            "b".to_owned(),
            AgentMode::Act,
            false,
            t0,
        );
        board.began(
            8,
            Some(ReplyId(3)),
            "c".to_owned(),
            AgentMode::Act,
            false,
            t0,
        );
        let words = |b: &AgentBoard, n: usize| b.live().nth(n).unwrap().1.mode_words();
        assert_eq!(words(&board, 0), "act", "not before the engine says so");
        board.got_full(7);
        assert_eq!(words(&board, 0), "act, full access");
        assert_eq!(words(&board, 1), "act");
        assert_eq!(board.next_idle(), Some(t0 + IDLE), "the other one's");
        assert_eq!(board.idle_expired(t0 + 7 * hour), [8]);
        board.ended(8);
        assert_eq!(board.next_idle(), Some(t0 + 8 * hour));
        assert_eq!(board.idle_expired(t0 + 8 * hour), [7]);

        assert!(!board.full_access(true), "still on");
        assert!(board.full_access(false));
        assert_eq!(words(&board, 0), "act");
        assert_eq!(board.next_idle(), Some(t0 + IDLE));
        assert!(!board.full_access(false), "once");
        board.got_full(7);
        assert_eq!(words(&board, 0), "act", "Settings is off");
    }

    /// Sleep, a locked screen, a profile switch, quit: every live session ends at once.
    #[test]
    fn sleep_and_a_profile_switch_end_every_session() {
        let now = Instant::now();
        let mut board = live_board(now);
        board.began(9, None, "b".to_owned(), AgentMode::Dev, false, now);
        board.called(9, Some(TabId(1)), now);
        assert_eq!(board.end_all(), [7, 9]);
        assert_eq!(board.live().count(), 0);
        assert!(board.banner_for(TabId(1)).is_none());
        assert!(board.end_all().is_empty());
    }

    /// Agent access from on to off: every live session ends (no indicator, no banner) and every
    /// ask leaves the bar, the approval sheet's, the grant prompt's and the confirmation bar's.
    /// Off to off (a test world's sheet sessions), off to on and on to on change nothing.
    #[test]
    fn agent_access_turned_off_ends_every_session_and_clears_the_bar() {
        let now = Instant::now();
        let mut board = live_board(now);
        board.began(9, None, "b".to_owned(), AgentMode::Dev, false, now);
        board.called(9, Some(TabId(1)), now);
        board.ask_origin(origin_ask(3, 7, "https://a.example"));
        board.ask_confirm(held_ask(4, 9));
        board.ask(ask(5, "late", AgentMode::Act));
        // Off to off: a test world's sessions stay, and so does the bar.
        assert_eq!(board.access(false), None);
        assert_eq!(board.live().count(), 2);
        assert_eq!(board.waiting(), 2);
        // Off to on, then on to on: nothing ends.
        assert_eq!(board.access(true), None);
        assert_eq!(board.access(true), None);
        assert_eq!(board.live().count(), 2);
        // On to off: everything goes.
        assert_eq!(board.access(false), Some(vec![7, 9]));
        assert_eq!(board.live().count(), 0);
        assert!(board.banner_for(TabId(1)).is_none());
        assert!(board.front().is_none());
        assert_eq!(board.waiting(), 0);
        // Once: off again is off to off.
        assert_eq!(board.access(false), None);
    }

    /// An approval the router never binds (the connection closed) is forgotten with its ask.
    #[test]
    fn an_approval_that_never_binds_is_forgotten() {
        let now = Instant::now();
        let mut board = AgentBoard::default();
        board.ask(ask(1, "a", AgentMode::Act));
        board.decide(ReplyId(1), Choice::AllowSession, now);
        board.forget_ask(ReplyId(1));
        board.began(
            3,
            Some(ReplyId(1)),
            "router".to_owned(),
            AgentMode::Act,
            false,
            now,
        );
        assert_eq!(board.live().next().unwrap().1.client, "router");
    }

    fn origin_ask(reply: u64, session: u64, origin: &str) -> OriginAsk {
        OriginAsk {
            reply: ReplyId(reply),
            session,
            tab: TabId(2),
            origin: origin.to_owned(),
            level: emblem_engine::agent_access::OriginLevel::Act,
            title: "Inbox".to_owned(),
        }
    }

    /// MCP 3d-i: an origin ask waits in the same queue as the session asks, behind one already
    /// shown; each kind is answered only with its own buttons; a stale answer does nothing.
    #[test]
    fn an_origin_ask_queues_behind_an_approval_ask() {
        let now = Instant::now();
        let mut board = live_board(now);
        board.ask(ask(2, "cursor", AgentMode::Act));
        board.ask_origin(origin_ask(3, 7, "https://a.example"));
        assert_eq!(board.shown().map(|a| a.ask.reply), Some(ReplyId(2)));
        assert!(board.shown_origin().is_none());
        assert_eq!(board.waiting(), 1);
        // The prompt's answer can't answer the sheet's ask, nor an ask that is not shown.
        assert_eq!(board.decide_origin(ReplyId(2), true), None);
        assert_eq!(board.decide_origin(ReplyId(3), true), None);
        board.decide(ReplyId(2), Choice::Deny, now);
        let shown = board.shown_origin().unwrap();
        assert_eq!(
            (shown.reply, shown.origin.as_str()),
            (ReplyId(3), "https://a.example")
        );
        assert_eq!(board.front().map(Waiting::reply), Some(ReplyId(3)));
        assert!(board.shown().is_none());
        assert_eq!(board.client_of(7), Some("claude-code"));
        assert_eq!(board.client_of(99), None);
        // The sheet's answer can't answer the prompt's ask.
        assert_eq!(board.decide(ReplyId(3), Choice::AllowSession, now), None);
        assert_eq!(
            board.decide_origin(ReplyId(3), true),
            Some(OriginDecision {
                reply: ReplyId(3),
                allowed: true
            })
        );
        assert!(board.front().is_none());
        assert_eq!(
            board.decide_origin(ReplyId(3), false),
            None,
            "answered once"
        );
        // The engine's timer: the prompt closes.
        board.ask_origin(origin_ask(4, 7, "https://b.example"));
        assert!(board.forget_ask(ReplyId(4)));
        assert!(board.front().is_none());
    }

    /// A session that ends (Stop, idle, Allow once spent, its connection closed) takes its origin
    /// asks out of the bar, and only its own; sleep, a profile switch or quit takes them all.
    #[test]
    fn a_sessions_end_closes_its_prompt() {
        let now = Instant::now();
        let mut board = live_board(now);
        board.began(8, None, "other".to_owned(), AgentMode::Dev, false, now);
        board.ask_origin(origin_ask(3, 7, "https://a.example"));
        board.ask(ask(4, "cursor", AgentMode::Act));
        board.ask_origin(origin_ask(5, 8, "https://b.example"));
        board.ask_origin(origin_ask(6, 7, "https://c.example"));
        assert!(board.ended(7));
        let left: Vec<ReplyId> = board.asks.iter().map(Waiting::reply).collect();
        assert_eq!(left, [ReplyId(4), ReplyId(5)]);
        // An ask whose session the board never saw goes the same way when it ends.
        board.ask_origin(origin_ask(9, 42, "https://d.example"));
        assert!(!board.ended(42));
        assert_eq!(board.waiting(), 1);
        board.end_all();
        let left: Vec<ReplyId> = board.asks.iter().map(Waiting::reply).collect();
        assert_eq!(left, [ReplyId(4)], "a session ask waits for the person");
    }

    fn held_ask(reply: u64, session: u64) -> HeldAsk {
        use emblem_domain::consequence::{ConfirmAsk, Consequence};
        HeldAsk {
            reply: ReplyId(reply),
            session,
            tab: Some(TabId(2)),
            title: "Shop".to_owned(),
            ask: ConfirmAsk::new(Consequence::Submit, None, None),
        }
    }

    /// A live session's question takes the keyboard only over the tab it is about; one from a program
    /// that wants to start a session has no tab.
    #[test]
    fn a_question_about_another_tab_leaves_the_keyboard_alone() {
        let on = |tab: u64| move |t: TabId| t == TabId(tab);
        let mut board = AgentBoard::default();
        assert!(board.is_idle());
        let about = origin_ask(1, 5, "https://a.example");
        let tab = about.tab.0;
        board.ask_origin(about);
        assert!(!board.is_idle());
        assert!(board.takes_keyboard(ReplyId(1), on(tab)));
        assert!(!board.takes_keyboard(ReplyId(1), on(tab + 1)));
        assert!(
            !board.takes_keyboard(ReplyId(2), on(tab)),
            "not the one shown"
        );
        board.forget_asks();
        board.ask_confirm(held_ask(3, 5));
        assert!(board.takes_keyboard(ReplyId(3), on(2)));
        assert!(!board.takes_keyboard(ReplyId(3), on(9)));
        board.forget_asks();
        board.ask(AgentAsk {
            reply: ReplyId(4),
            client: "claude-code".to_owned(),
            version: "1".to_owned(),
            mode: AgentMode::Act,
            peer: None,
        });
        assert!(board.takes_keyboard(ReplyId(4), on(9)));
    }

    /// MCP 3e-i: a held call waits in the same queue as approval and grant asks, oldest first;
    /// each kind is answered only by its own buttons; an answer covers that one call; a stale or
    /// second answer does nothing; the engine's timer closes it.
    #[test]
    fn a_held_call_queues_with_approval_and_grant_asks() {
        let now = Instant::now();
        let mut board = live_board(now);
        board.ask(ask(2, "cursor", AgentMode::Act));
        board.ask_origin(origin_ask(3, 7, "https://a.example"));
        board.ask_confirm(held_ask(4, 7));
        board.ask_confirm(held_ask(5, 7));
        assert_eq!(board.front().map(Waiting::reply), Some(ReplyId(2)));
        assert!(board.shown_confirm().is_none());
        assert_eq!(board.waiting(), 3);
        // Not shown yet: its buttons can't answer it, and other kinds' can't either.
        assert_eq!(board.decide_confirm(ReplyId(4), true), None);
        board.decide(ReplyId(2), Choice::Deny, now);
        assert_eq!(board.decide_confirm(ReplyId(3), true), None, "a grant ask");
        board.decide_origin(ReplyId(3), true);
        assert_eq!(board.shown_confirm().map(|a| a.reply), Some(ReplyId(4)));
        assert!(board.shown().is_none() && board.shown_origin().is_none());
        assert_eq!(board.decide(ReplyId(4), Choice::AllowSession, now), None);
        assert_eq!(board.decide_origin(ReplyId(4), true), None);
        assert_eq!(
            board.decide_confirm(ReplyId(4), true),
            Some(ConfirmDecision {
                reply: ReplyId(4),
                allowed: true
            })
        );
        assert_eq!(
            board.decide_confirm(ReplyId(4), true),
            None,
            "answered once"
        );
        // The next held call of the same session is asked again: nothing was remembered.
        assert_eq!(board.shown_confirm().map(|a| a.reply), Some(ReplyId(5)));
        assert!(board.forget_ask(ReplyId(5)), "its timer closes it");
        assert!(board.front().is_none());
    }

    /// A session that ends takes its held calls out of the bar, and only its own; sleep, a
    /// profile switch or quit takes them all.
    #[test]
    fn a_sessions_end_closes_its_held_calls() {
        let now = Instant::now();
        let mut board = live_board(now);
        board.began(8, None, "other".to_owned(), AgentMode::Act, false, now);
        board.ask_confirm(held_ask(3, 7));
        board.ask(ask(4, "cursor", AgentMode::Act));
        board.ask_confirm(held_ask(5, 8));
        board.ask_origin(origin_ask(6, 7, "https://c.example"));
        assert!(board.ended(7));
        let left: Vec<ReplyId> = board.asks.iter().map(Waiting::reply).collect();
        assert_eq!(left, [ReplyId(4), ReplyId(5)]);
        board.end_all();
        let left: Vec<ReplyId> = board.asks.iter().map(Waiting::reply).collect();
        assert_eq!(left, [ReplyId(4)]);
    }

    #[test]
    fn the_peer_in_words_warns_of_an_unsigned_or_unknown_binary() {
        let signed = json!({ "pid": 42, "path": "/usr/local/bin/agent", "signing": "signed com.example.agent team ABCD1234" });
        assert_eq!(
            peer_look(Some(&signed)),
            PeerLook {
                process: "pid 42, /usr/local/bin/agent".to_owned(),
                signing: "Signed com.example.agent (team ABCD1234)".to_owned(),
                warning: false,
            }
        );
        let adhoc = json!({ "pid": 1, "path": "/a", "signing": "ad-hoc signed a.out" });
        assert_eq!(peer_look(Some(&adhoc)).signing, "Signed a.out, no team");
        let unsigned = json!({ "pid": 1, "path": null, "signing": "unsigned" });
        let look = peer_look(Some(&unsigned));
        assert_eq!(look.signing, "Unsigned binary");
        assert_eq!(look.process, "pid 1, path unknown");
        assert!(look.warning);
        for said in ["invalid signature", "unknown", ""] {
            assert!(
                peer_look(Some(&json!({ "signing": said }))).warning,
                "{said}"
            );
        }
        let none = peer_look(None);
        assert!(none.warning);
        assert_eq!(none.signing, "Unknown signature");
    }

    /// MCP 3d-ii: the grant prompt's tab line names the tab's space, whichever it is, so two tabs
    /// with one title in Personal and in Agent can't be mistaken for each other.
    #[test]
    fn the_tab_line_names_the_tabs_space() {
        let space = |id: u64, name: &str, icon: &str, agent: bool| emblem_domain::Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: !agent,
            accent: 0,
            agent,
            new_tab: None,
        };
        let agent = space(3, "Agent", "\u{1F916}", true);
        let personal = space(1, "Personal", "\u{1F3E0}", false);
        let work = space(2, "Work", "\u{1F4BC}", false);
        assert_eq!(
            tab_line("Example Domain", Some(&agent)),
            "Tab: Example Domain \u{00b7} Agent"
        );
        assert_eq!(
            tab_line("Example Domain", Some(&personal)),
            "Tab: Example Domain \u{00b7} \u{1F3E0} Personal"
        );
        assert_eq!(
            tab_line("Inbox", Some(&work)),
            "Tab: Inbox \u{00b7} \u{1F4BC} Work"
        );
        assert_ne!(
            tab_line("Example Domain", Some(&agent)),
            tab_line("Example Domain", Some(&personal))
        );
        assert_eq!(tab_line(" ", Some(&agent)), "Tab: Untitled \u{00b7} Agent");
        assert_eq!(tab_line("Inbox", None), "Tab: Inbox");
        // An icon the person chose for the Agent Space is shown; a robot on their own space too.
        let chosen = space(3, "Agent", "\u{1F3E0}", true);
        assert_eq!(space_words(&chosen), "\u{1F3E0} Agent");
        let own = space(4, "Robots", "\u{1F916}", false);
        assert_eq!(space_words(&own), "\u{1F916} Robots");
    }

    #[test]
    fn each_mode_has_one_plain_sentence() {
        for mode in [AgentMode::Observe, AgentMode::Act, AgentMode::Dev] {
            let s = mode_sentence(mode);
            assert!(s.ends_with('.') && !s.contains(". "), "{s}");
        }
        assert!(mode_sentence(AgentMode::Observe).contains("not click"));
    }
}
