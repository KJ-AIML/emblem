//! Agent access to the real profile (ADR-010, `emblem-mcp` Phase 3): the modes an approved agent
//! session can hold and which commands each mode allows.
//!
//! An agent session is approved by the person in Emblem's own UI (ADR-010 decision 3); the app
//! then calls the engine with [`Call::script_for_agent`](crate::Call::script_for_agent), which
//! carries an [`AgentGrant`]. `Engine::execute` checks every such call against [`permits`] before
//! anything else of the command runs, in one place, so no command can forget the check. A test
//! world is untouched (ADR-009). Without a grant, a script call on the real profile behaves as it
//! did before Phase 3 (the person's own script socket opt-in; `agent.*` stays refused).
//!
//! The table is an allow-list: a command that is not in it is refused to every agent session,
//! whatever its mode, so a new command never slips through by default.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What an approved agent session may do (ADR-010 decision 2), weakest first: each mode allows
/// everything the one before it does.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum AgentMode {
    /// Read-only tools.
    Observe,
    /// `Observe`, plus actions on pages and tabs (origin grants and confirmations: later slices).
    Act,
    /// `Act`, plus debugging: console, request bodies, page-world hooks.
    Dev,
}

impl AgentMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            AgentMode::Observe => "observe",
            AgentMode::Act => "act",
            AgentMode::Dev => "dev",
        }
    }
}

/// The kind of a command an agent may call: the least mode that allows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentClass {
    /// Reads the page or the tabs.
    Read,
    /// Changes a page or the tabs.
    Mutate,
    /// Debugging that can see more of a page than a person would.
    Dev,
}

impl AgentClass {
    /// The least mode that allows this class.
    pub const fn needs(self) -> AgentMode {
        match self {
            AgentClass::Read => AgentMode::Observe,
            AgentClass::Mutate => AgentMode::Act,
            AgentClass::Dev => AgentMode::Dev,
        }
    }
}

/// An approved agent session, as the app hands it to the engine with each call on that
/// connection. Only the app builds one, after the person approved the session in Emblem's own UI;
/// a script never names its own grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentGrant {
    session: u64,
    mode: AgentMode,
}

impl AgentGrant {
    /// The grant of the approved session `session` in `mode`.
    pub const fn approved(session: u64, mode: AgentMode) -> AgentGrant {
        AgentGrant { session, mode }
    }

    pub const fn session(&self) -> u64 {
        self.session
    }

    pub const fn mode(&self) -> AgentMode {
        self.mode
    }
}

/// The class of command `id` for an agent session, or `None` when no agent session may call it.
pub fn class_of(id: &str) -> Option<AgentClass> {
    use AgentClass::{Dev, Mutate, Read};
    Some(match id {
        // What the person can see anyway, read through the isolated world.
        "agent.capabilities"
        | "agent.requestSession"
        | "agent.snapshot"
        | "agent.findRefs"
        | "agent.waitFor"
        | "agent.pageInfo"
        | "agent.storage"
        | "agent.networkRequests"
        | "window.probe"
        | "page.text"
        | "page.screenshot"
        | "page.find"
        | "page.findEnd"
        | "tab.wait" => Read,
        // What changes a page or the tabs.
        "agent.act" | "agent.fillForm" | "agent.handleDialog" | "tab.new" | "tab.navigate"
        | "tab.close" | "tab.select" | "tab.back" | "tab.forward" | "tab.reload" => Mutate,
        // Debugging: console text, request and response bodies, hooks in the page's own world.
        "agent.consoleMessages" | "agent.networkRequest" | "agent.enableShim" => Dev,
        _ => return None,
    })
}

/// On the real profile, does a script call to `id` that carries **no** grant need one?
/// `agent_access` and `script_socket` are the two settings that open the socket there.
/// - `agent.capabilities` and `agent.requestSession` never do: they are how a session starts.
/// - Every other `agent.*` command always does (ADR-010 decision 1).
/// - Any other command does when the socket is open only for agents (`script_socket` off): the
///   person's own script socket (`emblem-bench`) is unchanged when they turned it on themselves.
pub fn needs_session(id: &str, agent_access: bool, script_socket: bool) -> bool {
    match id {
        "agent.capabilities" | "agent.requestSession" => false,
        _ if id.starts_with("agent.") => true,
        _ => agent_access && !script_socket,
    }
}

/// Does `grant` allow command `id`? `Err` says why not, in a sentence for the agent.
pub fn permits(grant: &AgentGrant, id: &str) -> Result<(), String> {
    let Some(class) = class_of(id) else {
        return Err(format!("`{id}` is not available to agent sessions"));
    };
    if grant.mode >= class.needs() {
        Ok(())
    } else {
        Err(format!(
            "`{id}` needs an agent session in {} mode; this one is {}",
            class.needs().as_str(),
            grant.mode.as_str()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_ordered_and_each_allows_the_one_before() {
        assert!(AgentMode::Observe < AgentMode::Act && AgentMode::Act < AgentMode::Dev);
        let observe = AgentGrant::approved(1, AgentMode::Observe);
        let act = AgentGrant::approved(1, AgentMode::Act);
        let dev = AgentGrant::approved(1, AgentMode::Dev);
        for (id, o, a, d) in [
            ("agent.snapshot", true, true, true),
            ("page.text", true, true, true),
            ("agent.act", false, true, true),
            ("tab.navigate", false, true, true),
            ("agent.networkRequest", false, false, true),
            ("agent.enableShim", false, false, true),
        ] {
            assert_eq!(permits(&observe, id).is_ok(), o, "observe {id}");
            assert_eq!(permits(&act, id).is_ok(), a, "act {id}");
            assert_eq!(permits(&dev, id).is_ok(), d, "dev {id}");
        }
    }

    #[test]
    fn a_command_not_in_the_table_is_refused_to_every_mode() {
        for id in [
            "settings.set",
            "settings.setForTest",
            "vault.list",
            "bookmark.addForTest",
            "history.clearForTest",
            "profile.switch",
            "tab.newPrivate",
            "download.startForTest",
            "no.such",
        ] {
            assert_eq!(class_of(id), None, "{id}");
            let err = permits(&AgentGrant::approved(9, AgentMode::Dev), id).unwrap_err();
            assert!(err.contains("not available to agent sessions"), "{err}");
        }
    }

    #[test]
    fn without_a_grant_only_the_session_start_is_open_on_the_real_profile() {
        for (agent_access, script_socket) in [(true, false), (true, true), (false, true)] {
            assert!(!needs_session(
                "agent.capabilities",
                agent_access,
                script_socket
            ));
            assert!(!needs_session(
                "agent.requestSession",
                agent_access,
                script_socket
            ));
            assert!(needs_session("agent.snapshot", agent_access, script_socket));
            assert!(needs_session("agent.act", agent_access, script_socket));
        }
        // The socket open only for agents: everything else needs a session too.
        assert!(needs_session("tab.new", true, false));
        assert!(needs_session("page.text", true, false));
        // The person's own script socket: as before Phase 3.
        assert!(!needs_session("tab.new", true, true));
        assert!(!needs_session("tab.new", false, true));
    }

    #[test]
    fn the_refusal_names_the_mode_needed() {
        let err = permits(&AgentGrant::approved(2, AgentMode::Observe), "agent.act").unwrap_err();
        assert_eq!(
            err,
            "`agent.act` needs an agent session in act mode; this one is observe"
        );
    }
}
