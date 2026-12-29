//! The agent session this server holds when it runs with `--mode` or `--real-profile` (MCP 3g,
//! ADR-010 decision 3), and how Emblem's answers about it are read.
//!
//! **When the person is asked.** At the first tool call that needs the browser, not at MCP
//! `initialize`: clients start every server they know of when they start, and many give
//! `initialize` far less than the 120 s the person has to answer, so an ask there would pop the
//! sheet whenever the client starts and could fail the server before anyone looked. Emblem refuses
//! every tab command until the session is approved, so no tool runs before the person said yes.
//! `capabilities` (which reads nothing of the person's) is answered without a session.
//!
//! **Never asked again on its own.** Once a session has been denied or has ended (Stop, Agent
//! access off, 30 minutes idle, sleep, Allow once spent, quit), every tool answers that it ended,
//! and only the `request_session` tool asks the person again. After `MAX_DENIALS` denials in a row
//! the server stops asking for the rest of its run.
//!
//! The sentences below are Emblem's own (`emblem_engine::cmds`, the app's script router); a test
//! pins each to its source.

use serde_json::Value;

use crate::world::Mode;

/// How many denials in a row end this server's asking for the rest of its run.
pub const MAX_DENIALS: u32 = 3;

/// `emblem_engine::cmds::AGENT_SESSION_DENIED`.
pub const SESSION_DENIED: &str = "the person denied this agent session";
/// `emblem_engine::cmds::AGENT_NEEDS_SESSION`.
pub const NEEDS_SESSION: &str =
    "this needs an approved agent session: call agent.requestSession first (ADR-010)";
/// `emblem_engine::cmds::AGENT_TEST_WORLD_ONLY`: an agent command on the real profile with
/// Settings › Agent access off.
pub const ACCESS_IS_OFF: &str = "agent commands work only in a test world, or with Settings > Agent access on (ADR-009, ADR-010)";
/// `emblem_engine::cmds::AGENT_ACCESS_OFF`: Agent access went from on to off.
pub const ACCESS_TURNED_OFF: &str = "Agent access was turned off";
/// The app's `script::AGENT_SESSION_STOPPED`: the person pressed Stop.
pub const SESSION_STOPPED: &str = "the person stopped this agent session";
/// `emblem_engine::cmds::AGENT_CONFIRM_SESSION_ENDED`.
pub const CONFIRM_SESSION_ENDED: &str =
    "session ended: the agent session ended before the person answered";
/// What a call answers when its session ended while it was changing the page:
/// `emblem_engine::cmds::AGENT_STOPPED`.
pub const STOPPED_WORKING: &str =
    "session ended: stopped while it was working in the page, so part of it may be done";
/// `emblem_engine::cmds::AGENT_ORIGIN_SESSION_ENDED`.
pub const ORIGIN_SESSION_ENDED: &str = "the agent session ended before the person answered";
/// What the engine answers every wait when the profile changes.
pub const PROFILE_CHANGED: &str = "the profile changed";
/// The start of `emblem_engine::agent_access::missing_grant`'s sentence's end.
pub const NEEDS_GRANT: &str = "call agent.requestOrigin";
/// `emblem_engine::cmds::AGENT_CONFIRM_DECLINED`.
pub const DECLINED: &str = "the person declined";
/// How the message about a ref the page does not have begins (`STALE_REF_MESSAGE`).
pub const STALE_REF: &str = "stale-ref";

/// How the error begins when an action was done and the page could not be read (`ACT_UNREAD_PREFIX`).
pub const ACT_UNREAD: &str = "done, not read: ";
/// `emblem_engine::cmds::AGENT_QUESTION_WAITS`.
pub const QUESTION_WAITS: &str =
    "the page asks a question and stands still until it is answered: call agent.handleDialog first";
/// `emblem_engine::cmds::AGENT_FILL_ASKED`.
pub const FILL_ASKED: &str = "the page asked a question while the form was being filled, so some fields may not be filled: call agent.handleDialog, then look at the page";
/// `emblem_engine::cmds::AGENT_CONFIRM_PAGE_CHANGED`.
pub const PAGE_CHANGED: &str = "the page changed while the person was asked; ask again";
/// `emblem_engine::cmds::AGENT_CONFIRM_CANT_PROVE`.
pub const CANT_PROVE: &str =
    "this site needs Touch ID, Windows Hello or your password, and this computer can't ask";
/// The start of `emblem_engine::cmds::AGENT_ORIGIN_DENIED`'s sentence.
pub const ORIGIN_DENIED: &str = "the person denied";

/// What the person approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub session: u64,
    /// The mode the person chose (never above the one asked).
    pub mode: Mode,
    /// **Allow once**: the session ends after its first call.
    pub once: bool,
    /// **Full access** (ADR-015): no question for each site or submit.
    pub full: bool,
    /// The names of the spaces it may use (the Agent Space first, as Emblem lists them).
    pub spaces: Vec<String>,
}

/// Where the session stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Not asked yet: the first tool call that needs the browser asks.
    NotAsked,
    Live(Live),
    /// Denied or ended, and why (in words for the agent). Only `request_session` asks again.
    Over(String),
}

/// Reads `agent.requestSession`'s answer: `{session, mode, once?, spaces?}`. A session 0 (a test
/// world's session granted without the person) or a mode that is not one is no approval.
pub fn approved(answer: &Value) -> Option<Live> {
    let session = answer.get("session").and_then(Value::as_u64)?;
    let mode = Mode::parse(answer.get("mode").and_then(Value::as_str)?)?;
    if session == 0 {
        return None;
    }
    let once = answer.get("once").and_then(Value::as_bool).unwrap_or(false);
    let full = answer.get("full").and_then(Value::as_bool).unwrap_or(false);
    let spaces = answer
        .get("spaces")
        .and_then(Value::as_array)
        .map(|spaces| {
            spaces
                .iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .map(|name| crate::untrusted::clean_and_cut(name, 60).0)
                .collect()
        })
        .unwrap_or_default();
    Some(Live {
        session,
        mode,
        once,
        full,
        spaces,
    })
}

/// The commands that look into a page and that Emblem holds for the person in a session with Full
/// access, the first time on a bank's, an email's or a health site
/// (`emblem_engine::agent_access::uses_page`).
const FULL_ACCESS_HOLDS: [&str; 16] = [
    "agent.snapshot",
    "agent.findRefs",
    "agent.waitFor",
    "agent.pageInfo",
    "agent.storage",
    "agent.networkRequests",
    "page.text",
    "page.screenshot",
    "page.find",
    "page.findEnd",
    "agent.act",
    "agent.fillForm",
    "agent.handleDialog",
    "agent.consoleMessages",
    "agent.networkRequest",
    "agent.enableShim",
];

/// May Emblem hold `cmd` for the person in the session `live`?
pub fn may_be_held(live: &Live, cmd: &str) -> bool {
    live.full && FULL_ACCESS_HOLDS.contains(&cmd)
}

/// Does Emblem's refusal say the session is over (or that there is none any more)? The reason, in
/// words for the agent.
pub fn ended_by(message: &str) -> Option<String> {
    let reason = if message.starts_with(SESSION_STOPPED) {
        "the person pressed Stop in Emblem"
    } else if message.starts_with(ACCESS_TURNED_OFF) || message.starts_with(ACCESS_IS_OFF) {
        "Settings › Agent access is off in Emblem"
    } else if message.starts_with(NEEDS_SESSION)
        || message.starts_with(CONFIRM_SESSION_ENDED)
        || message.starts_with(STOPPED_WORKING)
        || message.starts_with(ORIGIN_SESSION_ENDED)
    {
        "Emblem no longer holds this session (Stop, too long without a call, the computer slept or was locked, or Allow once was spent)"
    } else if message.starts_with(PROFILE_CHANGED) {
        "the person switched profiles in Emblem"
    } else {
        return None;
    };
    Some(reason.to_owned())
}

/// A sentence of this server's own for the agent, after Emblem's refusal `message`: what to do
/// next. `None` when there is nothing to add.
pub fn hint(message: &str) -> Option<&'static str> {
    if message.contains(NEEDS_GRANT) {
        Some(
            "Ask the person for this site with the request_origin tool (the tab, and level act or dev), then try again.",
        )
    } else if message.starts_with(DECLINED) || message.starts_with(CANT_PROVE) {
        Some(
            "The person did not allow this in Emblem. Do not try to reach the same result another way: tell the user what you wanted to do and why.",
        )
    } else if message.starts_with(STALE_REF) {
        Some("Take a new snapshot, or `find` with `refs: true`, and use a ref from its answer.")
    } else if message.starts_with(QUESTION_WAITS) {
        Some(
            "Nothing was done. Answer the question with handle_dialog (`accept: false` cancels it, and the answer says what it asked), then try again.",
        )
    } else if message.starts_with(FILL_ASKED) {
        Some(
            "Answer the question with handle_dialog (`accept: false` cancels it, and the answer says what it asked), then take a new snapshot to see what the fields hold.",
        )
    } else if message.starts_with(PAGE_CHANGED) {
        Some("Take a new snapshot before you try again.")
    } else if message.contains("needs an agent session in") {
        Some(
            "This session's mode does not allow it. Another mode needs a new session, which the person approves again (restart this server with another --mode).",
        )
    } else if message.starts_with(ORIGIN_DENIED) {
        Some(
            "The person said no to this site. Do not ask again for it unless the user asks you to.",
        )
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every sentence this server recognises is Emblem's own, word for word: a change on either
    /// side fails here, not in a person's session.
    #[test]
    fn the_sentences_are_emblems_own() {
        use emblem_engine::cmds;
        assert_eq!(SESSION_DENIED, cmds::AGENT_SESSION_DENIED);
        assert!(cmds::STALE_REF_MESSAGE.starts_with(STALE_REF));
        assert_eq!(ACT_UNREAD, cmds::ACT_UNREAD_PREFIX);
        assert!(hint(cmds::STALE_REF_MESSAGE).is_some_and(|h| h.contains("new snapshot")));
        assert_eq!(NEEDS_SESSION, cmds::AGENT_NEEDS_SESSION);
        assert_eq!(ACCESS_IS_OFF, cmds::AGENT_TEST_WORLD_ONLY);
        assert_eq!(ACCESS_TURNED_OFF, cmds::AGENT_ACCESS_OFF);
        assert_eq!(CONFIRM_SESSION_ENDED, cmds::AGENT_CONFIRM_SESSION_ENDED);
        assert_eq!(STOPPED_WORKING, cmds::AGENT_STOPPED);
        assert_eq!(ORIGIN_SESSION_ENDED, cmds::AGENT_ORIGIN_SESSION_ENDED);
        assert_eq!(DECLINED, cmds::AGENT_CONFIRM_DECLINED);
        assert_eq!(PAGE_CHANGED, cmds::AGENT_CONFIRM_PAGE_CHANGED);
        assert_eq!(QUESTION_WAITS, cmds::AGENT_QUESTION_WAITS);
        assert_eq!(FILL_ASKED, cmds::AGENT_FILL_ASKED);
        for asked in [QUESTION_WAITS, FILL_ASKED] {
            assert!(hint(asked).is_some_and(|h| h.contains("handle_dialog")));
        }
        assert_eq!(CANT_PROVE, cmds::AGENT_CONFIRM_CANT_PROVE);
        assert_eq!(ORIGIN_DENIED, cmds::AGENT_ORIGIN_DENIED);
        let origin = emblem_primitives::SiteUrl::parse("https://a.example/")
            .unwrap()
            .web_origin()
            .unwrap();
        assert!(
            emblem_engine::agent_access::missing_grant(
                "agent.act",
                &origin,
                emblem_engine::agent_access::OriginLevel::Act
            )
            .ends_with(NEEDS_GRANT)
        );
        // The app's router is a binary crate: its sentence is read from its source.
        let router = include_str!("../../emblem/src/script.rs");
        assert!(
            router.contains(&format!(
                "pub const AGENT_SESSION_STOPPED: &str = \"{SESSION_STOPPED}\";"
            )),
            "the router's Stop sentence changed"
        );
        assert!(
            router.contains(
                "pub const AGENT_ACCESS_OFF: &str = emblem_engine::cmds::AGENT_ACCESS_OFF;"
            )
        );
    }

    /// ADR-015: Full access is read from the answer, and only then may a read be held: by exactly the
    /// commands the engine holds.
    #[test]
    fn full_access_is_said_and_the_held_commands_are_the_engines() {
        let live =
            |full: bool| approved(&json!({ "session": 4, "mode": "dev", "full": full })).unwrap();
        assert!(live(true).full && !live(false).full);
        let all = emblem_engine::cmds::all();
        for id in all.iter().flatten().map(|s| s.id()) {
            assert_eq!(
                may_be_held(&live(true), id),
                emblem_engine::agent_access::uses_page(id),
                "{id}"
            );
            assert!(!may_be_held(&live(false), id), "{id}");
        }
    }

    #[test]
    fn an_approval_is_a_real_session_in_a_real_mode() {
        assert_eq!(
            approved(&json!({ "session": 4, "mode": "act" })),
            Some(Live {
                session: 4,
                mode: Mode::Act,
                once: false,
                full: false,
                spaces: vec![],
            })
        );
        let live = approved(&json!({
            "session": 5, "mode": "observe", "once": true,
            "spaces": [{ "id": 3, "name": "Agent", "agent": true }, { "id": 1, "name": "Personal\u{1b}", "agent": false }],
        }))
        .unwrap();
        assert!(live.once);
        assert_eq!(live.mode, Mode::Observe);
        assert_eq!(live.spaces, ["Agent", "Personal"]);
        for not in [
            json!({ "session": 0, "mode": "test" }),
            json!({ "session": 0, "mode": "act" }),
            json!({ "session": 3, "mode": "test" }),
            json!({ "session": 3, "mode": "root" }),
            json!({ "mode": "act" }),
            json!({ "session": "3", "mode": "act" }),
            json!(null),
        ] {
            assert_eq!(approved(&not), None, "{not}");
        }
    }

    #[test]
    fn the_ends_and_the_hints_follow_emblems_words() {
        for (message, ends) in [
            (SESSION_STOPPED, true),
            (ACCESS_TURNED_OFF, true),
            (ACCESS_IS_OFF, true),
            (NEEDS_SESSION, true),
            (CONFIRM_SESSION_ENDED, true),
            (STOPPED_WORKING, true),
            (ORIGIN_SESSION_ENDED, true),
            (PROFILE_CHANGED, true),
            (
                "the person declined: submit a form on https://a.example",
                false,
            ),
            ("no tab 9", false),
            (
                "`agent.act` on https://a.example needs an act grant: call agent.requestOrigin",
                false,
            ),
        ] {
            assert_eq!(ended_by(message).is_some(), ends, "{message}");
        }
        assert!(
            hint("`agent.act` on https://a.example needs an act grant: call agent.requestOrigin")
                .unwrap()
                .contains("request_origin")
        );
        assert!(
            hint("the person declined: submit a form on https://a.example")
                .unwrap()
                .contains("Do not try")
        );
        assert!(hint(CANT_PROVE).unwrap().contains("Do not try"));
        assert!(hint(PAGE_CHANGED).unwrap().contains("snapshot"));
        assert!(
            hint("`agent.act` needs an agent session in act mode; this one is observe").is_some()
        );
        assert!(hint("the person denied act on https://a.example").is_some());
        assert_eq!(hint("no tab 9"), None);
    }
}
