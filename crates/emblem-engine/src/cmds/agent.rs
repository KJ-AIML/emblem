//! `agent.*`: the `emblem-mcp` v2 command family (ADR-009, `Surfaces::SCRIPT` only).
//!
//! Phase 0b ships `agent.capabilities` (live, reporting the active engine, OS, mode and
//! `Capabilities` flags) and the skeleton commands for Phase 1 (`agent.snapshot`, `agent.act`,
//! `agent.fillForm`, `agent.waitFor`, `agent.handleDialog`, `agent.findRefs`), each answering
//! `ErrorCode::Unavailable` ("not built yet") until its Phase 1 slice lands.
//!
//! No generic `evaluate`, `cdp`, or `run_code` command exists here (ADR-009 decision 3). R3
//! (vault is UI-only) and R4 (private tabs hidden from scripts outside test worlds) apply as on
//! every other `Surfaces::SCRIPT` command.

use std::sync::atomic::{AtomicU32, Ordering};

use emblem_domain::dialogs::MAX_ANSWER;
use emblem_domain::{BrowserState, DialogAnswer, DialogKind, Event};
use emblem_primitives::{DisabledReason, ErrorCode, ReplyId, SpaceId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NoParams;
use super::tab::require_view;
use super::target;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, EngineError, EngineKind, Example, Kind,
    Outcome, Surfaces, Wait, spec,
};

/// Message returned by Phase 1 `agent.*` skeleton commands before their slice lands.
pub const NOT_BUILT_YET: &str = "not built yet";

/// Message returned when an `agent.*` command (other than `agent.capabilities`) is called outside
/// a test world while Settings › Agent access is off (ADR-009 decision 1, ADR-010 decision 1).
pub const AGENT_TEST_WORLD_ONLY: &str = "agent commands work only in a test world, or with Settings > Agent access on (ADR-009, ADR-010)";

/// Message returned on the real profile, with Agent access on, to a call that has no approved
/// agent session (ADR-010 decision 3).
pub const AGENT_NEEDS_SESSION: &str =
    "this needs an approved agent session: call agent.requestSession first (ADR-010)";

/// Message returned by `agent.requestSession` on the real profile when the person said no, or did
/// not answer within `AGENT_SESSION_ASK_MS` (ADR-010 decision 3).
pub const AGENT_SESSION_DENIED: &str = "the person denied this agent session";

/// What an agent's request still waiting is answered when Settings › Agent access goes from on to
/// off (ADR-010 decision 3): an approval the sheet still shows (`Engine::deny_agent_session_asks`),
/// and, in the app, every request of a live session (the script router).
pub const AGENT_ACCESS_OFF: &str = emblem_domain::agent_activity::SessionEnd::AccessOff.words();

/// Message returned when one call would do two different things that a person must allow.
pub const AGENT_ONE_ASK_PER_CALL: &str = "these fields need the person's yes for different things, and one yes covers one: send each of them in a call of its own";

/// Message returned to a call on a frame whose origin cannot be told, or that has none.
pub const AGENT_FRAME_NO_ORIGIN: &str =
    "this page or frame has no site of its own (it is sandboxed), so the person cannot allow it";

/// Message returned to a call on a frame of `origin`, for which the session holds no act grant. The
/// tab's grant is for the site in its address, not for every site it embeds (ADR-010 decision 4).
pub fn frame_needs_grant(origin: &emblem_primitives::WebOrigin) -> String {
    format!(
        "this frame is a page of {origin}, which the person has not allowed: open that address in a tab of its own and call agent.requestOrigin there"
    )
}

/// Message returned by `agent.act` and `agent.fillForm` where the web engine's flags are off: what
/// does not work, and what still does (the tools' names are `emblem-mcp`'s).
pub const AGENT_CANT_ACT_HERE: &str = "Emblem can't act in pages on this profile yet. Reading them works: read_page, and find without refs";

/// The same for `agent.snapshot`, `agent.findRefs` and `agent.waitFor`.
pub const AGENT_CANT_MAP_HERE: &str = "Emblem can't give snapshots or refs, or wait for a page's parts, on this profile yet. Reading pages works: read_page, and find without refs";

/// The same for a ref or a snapshot of a frame inside a page.
pub const AGENT_CANT_FRAMES_HERE: &str =
    "Emblem can't work in the frames of a page on this profile yet. The page around them works";

/// The same for a `page.screenshot` with marks, or of one element.
pub const AGENT_CANT_MARK_HERE: &str = "Emblem can't mark refs in a screenshot, or picture one element, on this profile yet. A plain screenshot works";

/// How long `agent.requestSession` waits for the person on the real profile before it is denied.
pub const AGENT_SESSION_ASK_MS: u64 = 120_000;

/// How the error begins when an action was done and the page could not be read after it.
pub const ACT_UNREAD_PREFIX: &str = "done, not read: ";

/// What a call that needs the page answers while the page's own question (`alert`, `confirm`,
/// `prompt`) waits (#183): nothing is sent to the page, so nothing happens when it is answered.
pub const AGENT_QUESTION_WAITS: &str =
    "the page asks a question and stands still until it is answered: call agent.handleDialog first";

/// The `summary` of an `agent.act` during which the page asked a question (#183).
pub const AGENT_ACT_ASKED: &str = "the action was sent, and the page now asks a question: do not send it again, answer with agent.handleDialog and then look at the page";

/// What an `agent.fillForm` answers when the page asked a question before it was done (#183).
pub const AGENT_FILL_ASKED: &str = "the page asked a question while the form was being filled, so some fields may not be filled: call agent.handleDialog, then look at the page";

/// The commands that need the page's script to run, and so can't while its question waits.
pub(crate) const NEEDS_A_RUNNING_PAGE: [&str; 8] = [
    "agent.act",
    "agent.fillForm",
    "agent.snapshot",
    "agent.findRefs",
    "agent.waitFor",
    "agent.pageInfo",
    "agent.storage",
    "page.text",
];

/// Message returned when a ref is no longer valid in the current document (ADR-009 decision 2).
pub const STALE_REF_MESSAGE: &str = "stale-ref: take a new snapshot";

/// Message returned when `agent.snapshot { since }` names an unknown or evicted snapshot id.
pub const STALE_SNAPSHOT_MESSAGE: &str = "stale-snapshot: take a new snapshot";

/// Message returned when `agent.snapshot { frame }` names a frame that is not tracked.
pub const FRAME_NOT_FOUND_MESSAGE: &str = "frame-not-found: unknown frame";

/// Default character budget for `agent.snapshot`.
pub const DEFAULT_SNAPSHOT_CHARS: usize = 20_000;

/// Maximum character budget for `agent.snapshot`.
pub const MAX_SNAPSHOT_CHARS: usize = 100_000;

/// How long `agent.snapshot` waits for the isolated-world script before timing out.
pub const SNAPSHOT_TIMEOUT_MS: u64 = 10_000;

/// Maximum UTF-16 units accepted from `Effect::Eval` for `agent.snapshot` (R1 backstop).
pub const MAX_SNAPSHOT_EVAL_UNITS: usize = 1 << 18;

/// How long `agent.act` waits for the isolated-world action + post-action snapshot.
pub const ACT_TIMEOUT_MS: u64 = 10_000;

/// Maximum byte length for `agent.act` `value`, `agent.fillForm` field `value`, and
/// `agent.handleDialog` `text` (16 KiB).
pub const MAX_ACT_VALUE_BYTES: usize = 16 * 1024;

/// Maximum character length for `agent.act` `keys` chord spec.
pub const MAX_ACT_KEYS_CHARS: usize = 64;

/// Maximum number of fields in a single `agent.fillForm` call.
pub const MAX_FILL_FORM_FIELDS: usize = 100;

/// Maximum character length for `agent.findRefs` `query`.
pub const MAX_FIND_REFS_QUERY_CHARS: usize = 256;

/// Default maximum results returned by `agent.findRefs`.
pub const DEFAULT_FIND_REFS_MAX: usize = 20;

/// Hard maximum results returned by `agent.findRefs`.
pub const MAX_FIND_REFS_RESULTS: usize = 100;

/// Default timeout for `agent.waitFor` (milliseconds).
pub const DEFAULT_WAIT_FOR_TIMEOUT_MS: u64 = 5_000;

/// Minimum timeout for `agent.waitFor` (milliseconds).
pub const MIN_WAIT_FOR_TIMEOUT_MS: u64 = 50;

/// Maximum timeout for `agent.waitFor` (milliseconds).
pub const MAX_WAIT_FOR_TIMEOUT_MS: u64 = 30_000;

const AGENT_FILL_FORM_JS: &str = include_str!("agent_fill_form.js");
/// Puts text into a field and reads it back, for the two scripts that fill (`typer`).
const AGENT_TYPE_JS: &str = include_str!("agent_type.js");
const AGENT_WAIT_FOR_JS: &str = include_str!("agent_wait_for.js");
const AGENT_FIND_REFS_JS: &str = include_str!("agent_find_refs.js");
const AGENT_SHIM_JS: &str = include_str!("agent_shim.js");
const AGENT_STORAGE_JS: &str = include_str!("agent_storage.js");
const AGENT_PAGE_INFO_JS: &str = include_str!("agent_page_info.js");

/// The ported Playwright ARIA role/name and snapshot script (Apache-2.0).
const AGENT_SNAPSHOT_JS: &str = include_str!("agent_snapshot.js");

/// Isolated-world JS action dispatcher for `agent.act` (ADR-009 Slice 1c).
pub(super) const AGENT_ACT_JS: &str = include_str!("agent_act.js");

fn agent_test_world_only(s: &BrowserState) -> Result<(), DisabledReason> {
    // A test world (ADR-009), or the real profile with Agent access on (ADR-010): there the
    // engine's central gate (`agent_access`) still needs an approved session for each call.
    if s.world_is_test || s.settings.agent_access {
        Ok(())
    } else {
        Err(DisabledReason {
            code: ErrorCode::Unavailable,
            message: AGENT_TEST_WORLD_ONLY,
        })
    }
}

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<AgentCapabilities>(),
        spec::<AgentRequestSession>(),
        spec::<AgentRequestOrigin>(),
        spec::<AgentSnapshot>(),
        spec::<AgentAct>(),
        spec::<AgentFillForm>(),
        spec::<AgentWaitFor>(),
        spec::<AgentHandleDialog>(),
        spec::<AgentFindRefs>(),
        spec::<AgentConsoleMessages>(),
        spec::<AgentNetworkRequests>(),
        spec::<AgentNetworkRequest>(),
        spec::<AgentEnableShim>(),
        spec::<AgentStorage>(),
        spec::<AgentPageInfo>(),
    ]
}

// ---- agent.capabilities -----------------------------------------------------------------------

/// The per-capability flags reported by `agent.capabilities`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentCapabilityFlags {
    pub isolated_world: bool,
    pub agent_snapshot: bool,
    pub agent_frames: bool,
    pub agent_trusted_input: bool,
    pub agent_js_input: bool,
    pub agent_screenshot_marks: bool,
    pub agent_network_bodies: bool,
    pub agent_console_native: bool,
}

/// What `agent.capabilities` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentCapabilitiesAnswer {
    pub engine: EngineKind,
    pub os: String,
    pub mode: String,
    pub capabilities: AgentCapabilityFlags,
}

/// `agent.capabilities {}`, SCRIPT: reports the active web engine, OS, mode (`test` or `real`)
/// and per-capability flags so `emblem-mcp` clients know what this platform supports.
/// Longest client name and version `agent.requestSession` accepts.
pub const MAX_AGENT_CLIENT_CHARS: usize = 100;

/// Parameters for `agent.requestSession` (ADR-010 decision 3).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentRequestSessionParams {
    /// The client's name, as its MCP `initialize` gave it (shown to the person).
    pub client: String,
    /// The client's version.
    #[serde(default)]
    pub version: String,
    /// The mode it asks for.
    pub mode: crate::agent_access::AgentMode,
    /// Who is on the other end of the socket (pid, executable path, code signature), as the app's
    /// script router read it from the connection (ADR-010 decision 3), for the approval sheet.
    /// **A client-supplied value is always replaced:** the router strips any `peer` a client sent
    /// and puts in its own (or none, where the platform cannot tell), so this is never the
    /// client's word. Shown to the person only; nothing trusts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<serde_json::Value>,
    /// Test worlds only (the owner's hand test, ADR-010 3c-ii): `true` asks the person through the
    /// same approval sheet as the real profile, instead of the test world's session granted at
    /// once. Refused on the real profile, where the person is always asked anyway.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approval: bool,
}

/// Message returned when `agent.requestSession {approval: true}` is sent on the real profile.
pub const AGENT_APPROVAL_TEST_ONLY: &str =
    "approval is for test worlds: the real profile always asks the person";

/// What `agent.requestSession` answers: the session's mode (`test` in a test world, where no
/// approval is needed, ADR-009) and its id. `once`: the person chose **Allow once**, so the
/// session ends after its first completed tool call.
///
/// `spaces` (MCP 3d-ii): the spaces an approved session may use, in the profile's order, by id
/// and name, the Agent Space marked `agent: true`. Never a tab or an address. A test world's
/// session granted at once (session 0, ADR-009) has none, and is not scoped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSessionAnswer {
    pub session: u64,
    pub mode: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// The person gave it **Full access** (ADR-015): it need not ask for each site.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<AgentSessionSpace>,
}

/// One space of an approved session's scope, as its answer names it (MCP 3d-ii).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSessionSpace {
    pub id: SpaceId,
    pub name: String,
    /// The profile's Agent Space: signed out of everything, the session's by default.
    pub agent: bool,
}

/// What an approval answers when the profile has no Agent Space and no room for one (MCP 3d-ii).
pub const AGENT_SPACE_NO_ROOM: &str = "Emblem could not make the Agent Space: this profile has the most spaces it may have; delete one, then ask again";

/// What `tab.new` from an agent session answers when no space of its scope is left (the person
/// deleted its Agent Space during the session, MCP 3d-ii).
pub const AGENT_NO_SPACE: &str =
    "this agent session has no space left to open a tab in: ask for a new session";

/// `agent.requestSession {client, version, mode}`, SCRIPT: an agent asks to use this profile.
/// In a test world it is granted at once (`mode: "test"`, session 0). On the real profile (with
/// Settings › Agent access on) the call waits for the person (ADR-010 decision 3): `Pending`, with
/// `Effect::AskAgentSession` for the app and a `AGENT_SESSION_ASK_MS` timer. The app answers with
/// `WebEvent::AgentSessionDecided`: approved, the answer is a new session id (never 0) and the mode
/// the person chose (never stronger than asked); denied or timed out, `Unavailable`
/// (`AGENT_SESSION_DENIED`).
struct AgentRequestSession;

impl Command for AgentRequestSession {
    const ID: &'static str = "agent.requestSession";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentRequestSessionParams;
    type Output = AgentSessionAnswer;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentRequestSessionParams>> {
        vec![Example::ok(
            AgentRequestSessionParams {
                client: "claude-code".to_owned(),
                version: "2.1".to_owned(),
                mode: crate::agent_access::AgentMode::Observe,
                peer: None,
                approval: false,
            },
            "ask for an observe session (granted at once in a test world)",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentRequestSessionParams,
    ) -> Result<Outcome<AgentSessionAnswer>, CmdError> {
        let client = p.client.trim();
        if client.is_empty() || client.chars().count() > MAX_AGENT_CLIENT_CHARS {
            return Err(CmdError::bad_params(format!(
                "client must be 1 to {MAX_AGENT_CLIENT_CHARS} characters"
            )));
        }
        if p.version.chars().count() > MAX_AGENT_CLIENT_CHARS {
            return Err(CmdError::bad_params(format!(
                "version must be at most {MAX_AGENT_CLIENT_CHARS} characters"
            )));
        }
        let test_world = ctx.state().world_is_test;
        if p.approval && !test_world {
            return Err(CmdError::bad_params(AGENT_APPROVAL_TEST_ONLY));
        }
        if test_world && !p.approval {
            return Ok(Outcome::Ready(AgentSessionAnswer {
                session: 0,
                mode: "test".to_owned(),
                once: false,
                full: false,
                spaces: Vec::new(),
            }));
        }
        let reply = ctx.pending(Wait::AgentSession { mode: p.mode });
        ctx.effect(Effect::AskAgentSession {
            reply,
            client: client.to_owned(),
            version: p.version,
            mode: p.mode,
            peer: p.peer,
        });
        ctx.effect(Effect::Timer {
            after_ms: AGENT_SESSION_ASK_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

/// How long `agent.requestOrigin` waits for the person before it is denied.
pub const AGENT_ORIGIN_ASK_MS: u64 = 120_000;

/// The start of what `agent.requestOrigin` answers when the person said no, or did not answer
/// within `AGENT_ORIGIN_ASK_MS`: "the person denied act on https://example.com".
pub const AGENT_ORIGIN_DENIED: &str = "the person denied";

/// What a pending `agent.requestOrigin` answers when its session ends first (Stop, idle, sleep,
/// Allow once spent, a profile switch).
pub const AGENT_ORIGIN_SESSION_ENDED: &str = "the agent session ended before the person answered";

/// What a session is told about an internal page (`emblem://…`): never readable or scriptable
/// (ADR-010 decision 4).
pub const AGENT_INTERNAL_PAGE: &str = "internal pages (emblem://) are never open to agent sessions";

/// What a session is told about a tab with no http or https page (a blank tab, `about:`,
/// `file:`): there is no web origin to grant.
pub const AGENT_NO_WEB_ORIGIN: &str = "only an http or https page has an origin to grant";

// ---- consequential actions (ADR-010 decision 5, MCP 3e-i) ------------------------------------

/// How long a held consequential call waits for the person before it is declined.
pub const AGENT_CONFIRM_ASK_MS: u64 = 120_000;

/// The start of what a held call answers when the person said no, pressed Esc, or did not answer
/// within `AGENT_CONFIRM_ASK_MS`: "the person declined: submit a form on https://shop.example".
pub const AGENT_CONFIRM_DECLINED: &str = "the person declined";

/// What a held call on a high-risk site answers when the person allowed it but the Mac can't ask
/// for Touch ID or the password (MCP 3e-ii): a decline, never a run.
pub const AGENT_CONFIRM_CANT_PROVE: &str =
    "this site needs Touch ID, Windows Hello or your password, and this computer can't ask";

/// What a held call answers when the element it acts on is not what the person was shown by the
/// time they allowed it (the page changed while the bar showed).
pub const AGENT_CONFIRM_PAGE_CHANGED: &str =
    "the page changed while the person was asked; ask again";

/// What an agent session's navigation, new tab or link click answers when the address carries a
/// user name or a password (`user@site`, ADR-012): refused outright, never counted or asked.
pub const AGENT_ADDRESS_USERINFO: &str = "addresses with a user name are not opened for agents";

/// What a held call answers when its session ends while the bar shows (Stop, idle, sleep, a
/// profile switch, Agent access off).
pub const AGENT_CONFIRM_SESSION_ENDED: &str =
    "session ended: the agent session ended before the person answered";

/// What a call answers when its session ended while it was changing the page.
pub const AGENT_STOPPED: &str =
    "session ended: stopped while it was working in the page, so part of it may be done";

/// What a session's ask answers while another ask of the same session waits for the person (an
/// origin prompt or a confirmation bar, ADR-011 decision 2): refused at once, never queued. The
/// approval sheet is not a session's ask.
pub const AGENT_ASK_WAITING: &str = "an ask from this session is already waiting";

/// What a session's call answers past 20 calls in a second or 600 in a minute (ADR-011 decision
/// 2), until the window has passed.
pub const AGENT_TOO_MANY_CALLS: &str = "too many calls; slow down";

/// The isolated-world script that reads the facts of the elements a call acts on.
const AGENT_FACTS_JS: &str = include_str!("agent_facts.js");

/// Builds the isolated-world JavaScript invocation that reads the facts of `refs`
/// (`agent_facts.js`): what each element is, never what it holds. Arguments are serialized as
/// JSON data, never hand-spliced into code.
pub fn agent_facts_script(refs: &[String]) -> String {
    let opts = serde_json::json!({ "refs": refs });
    format!("({AGENT_FACTS_JS})({opts})")
}

/// The child frame whose isolated world holds every ref of `refs` (`f<M>` when each is `f<M>:…`),
/// or `None` for the main frame: the frame the web engines run `agent_facts_script` in. Refs of
/// several frames, or of the main frame and a child, go to the main frame, where a child's ref is
/// stale (an error, never facts of the wrong element).
pub fn facts_frame(refs: &[String]) -> Option<&str> {
    let first = refs.first()?.split_once(':')?.0;
    refs.iter()
        .all(|r| r.split_once(':').map(|(f, _)| f) == Some(first))
        .then_some(first)
}

/// Parses what `agent_facts.js` answered: one `ElementFacts` per ref asked, in order, each tidied
/// (`ElementFacts::tidy`). A stale ref is `NotFound` (`STALE_REF_MESSAGE`); any other answer that
/// is not one fact per ref is an error, never facts made up.
pub(crate) fn parse_agent_facts_payload(
    raw: &str,
    asked: usize,
) -> Result<Vec<emblem_domain::consequence::ElementFacts>, EngineError> {
    #[derive(Deserialize)]
    struct ScriptError {
        error: String,
    }
    #[derive(Deserialize)]
    struct Facts {
        facts: Vec<emblem_domain::consequence::ElementFacts>,
    }
    if let Ok(err) = serde_json::from_str::<ScriptError>(raw) {
        if err.error.starts_with("stale-ref:") {
            return Err(EngineError::new(ErrorCode::NotFound, STALE_REF_MESSAGE));
        }
        if err.error.starts_with("frame-not-found:") {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                FRAME_NOT_FOUND_MESSAGE,
            ));
        }
        return Err(EngineError::new(ErrorCode::WebEngine, err.error));
    }
    let parsed: Facts = serde_json::from_str(raw).map_err(|e| {
        EngineError::new(
            ErrorCode::WebEngine,
            format!("malformed element facts: {e}"),
        )
    })?;
    if parsed.facts.len() != asked {
        return Err(EngineError::new(
            ErrorCode::WebEngine,
            format!("element facts: {} for {asked} refs", parsed.facts.len()),
        ));
    }
    Ok(parsed
        .facts
        .into_iter()
        .map(emblem_domain::consequence::ElementFacts::tidy)
        .collect())
}

/// Parameters for `agent.requestOrigin` (ADR-010 decision 4).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentRequestOriginParams {
    /// The tab whose page's origin the session asks for.
    pub id: TabId,
    /// `act` (change pages of the origin) or `dev` (also developer tools; a dev session only).
    pub level: crate::agent_access::OriginLevel,
}

/// What `agent.requestOrigin` answers when the origin is granted (now or before).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOriginAnswer {
    pub origin: String,
    pub level: crate::agent_access::OriginLevel,
    pub granted: bool,
}

/// `agent.requestOrigin {id, level}`, SCRIPT, class Read (any session may ask): an approved
/// agent session asks the person for `level` on the origin of tab `id`'s page (ADR-010 decision
/// 4). Already held: answered at once. Otherwise `Pending`, with `Effect::AskAgentOrigin` for the
/// app's grant prompt and an `AGENT_ORIGIN_ASK_MS` timer; the app answers with
/// `WebEvent::AgentOriginDecided`. Allowed: `{origin, level, granted: true}`, and the session holds
/// the grant until it ends. Denied or timed out: `Unavailable` ("the person denied …").
///
/// Refused: with no session (`AGENT_NEEDS_SESSION`); for a private tab (R4: as if it did not
/// exist, `NotFound`); for an internal page (`AGENT_INTERNAL_PAGE`) or a tab with no http(s) page
/// (`AGENT_NO_WEB_ORIGIN`); `dev` on a session that isn't dev; `act` on an observe session (it
/// could not use it).
struct AgentRequestOrigin;

impl Command for AgentRequestOrigin {
    const ID: &'static str = "agent.requestOrigin";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentRequestOriginParams;
    type Output = AgentOriginAnswer;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentRequestOriginParams>> {
        vec![Example::err(
            AgentRequestOriginParams {
                id: TabId(1),
                level: crate::agent_access::OriginLevel::Act,
            },
            ErrorCode::Unavailable,
            "ask the person to let this session act on tab 1's site (needs an approved session)",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentRequestOriginParams,
    ) -> Result<Outcome<AgentOriginAnswer>, CmdError> {
        use crate::agent_access::{AgentMode, OriginLevel};
        let Some(grant) = ctx.agent() else {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_NEEDS_SESSION));
        };
        // A private tab does not exist for a session (R4, `target`).
        let tab = target(ctx, Some(p.id))?;
        let origin = match tab.url.as_ref() {
            Some(url) if url.is_internal() => {
                return Err(CmdError::new(ErrorCode::Unavailable, AGENT_INTERNAL_PAGE));
            }
            Some(url) => url.web_origin(),
            None => None,
        };
        let Some(origin) = origin else {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_NO_WEB_ORIGIN));
        };
        let needs = match p.level {
            OriginLevel::Act => AgentMode::Act,
            OriginLevel::Dev => AgentMode::Dev,
        };
        if grant.mode() < needs {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                format!(
                    "{} grants need an agent session in {} mode; this one is {}",
                    p.level.as_str(),
                    needs.as_str(),
                    grant.mode().as_str()
                ),
            ));
        }
        if ctx
            .agent_origins()
            .is_some_and(|held| held.allows(grant.mode(), &origin, p.level))
        {
            return Ok(Outcome::Ready(AgentOriginAnswer {
                origin: origin.to_string(),
                level: p.level,
                granted: true,
            }));
        }
        let reply = ctx.pending(Wait::AgentOrigin {
            session: grant.session(),
        });
        ctx.effect(Effect::AskAgentOrigin {
            reply,
            session: grant.session(),
            tab: tab.id,
            origin,
            level: p.level,
            title: tab.label().to_owned(),
        });
        ctx.effect(Effect::Timer {
            after_ms: AGENT_ORIGIN_ASK_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

struct AgentCapabilities;

impl Command for AgentCapabilities {
    const ID: &'static str = "agent.capabilities";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = NoParams;
    type Output = AgentCapabilitiesAnswer;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "report engine, OS, mode and agent capability flags",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<AgentCapabilitiesAnswer>, CmdError> {
        let caps = ctx.caps();
        let mode = if ctx.state().world_is_test {
            "test"
        } else {
            "real"
        };
        Ok(Outcome::Ready(AgentCapabilitiesAnswer {
            engine: caps.engine,
            os: std::env::consts::OS.to_owned(),
            mode: mode.to_owned(),
            capabilities: AgentCapabilityFlags {
                isolated_world: caps.isolated_world,
                agent_snapshot: caps.agent_snapshot,
                agent_frames: caps.agent_frames,
                agent_trusted_input: caps.agent_trusted_input,
                agent_js_input: caps.agent_js_input,
                agent_screenshot_marks: caps.agent_screenshot_marks,
                agent_network_bodies: caps.agent_network_bodies,
                agent_console_native: caps.agent_console_native,
            },
        }))
    }
}

// ---- agent.snapshot ---------------------------------------------------------------------------

/// Snapshot detail level for `agent.snapshot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotMode {
    /// Pruned tree centered on interactive controls, landmarks, headings, and alerts.
    #[default]
    Interactive,
    /// Full semantic tree including visible text nodes.
    Full,
}

/// Summary of a child frame included in a multi-frame `agent.snapshot` (ADR-009 Slice 1b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FrameSummary {
    pub frame_id: String,
    pub url: String,
    pub title: String,
    pub ref_count: usize,
}

/// Typed output of `agent.snapshot` (ADR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentSnapshotOutput {
    pub snapshot_id: String,
    pub url: String,
    pub title: String,
    pub mode: SnapshotMode,
    pub tree: String,
    pub ref_count: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<FrameSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
}

/// Parameters for `agent.snapshot`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentSnapshotParams {
    id: TabId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<SnapshotMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ref_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<String>,
}

fn is_positive_digits(s: &str, max_len: usize) -> bool {
    !s.is_empty() && s.len() <= max_len && s.bytes().all(|b| b.is_ascii_digit()) && s != "0"
}

/// Validates a frame identifier (`"main"` or `"f<M>"`, positive integer).
pub fn is_valid_frame_id(frame: &str) -> bool {
    frame == "main"
        || frame
            .strip_prefix('f')
            .is_some_and(|digits| is_positive_digits(digits, 6))
}

/// Parses a snapshot identifier (`"s<N>"`) into its positive integer sequence number.
pub fn parse_snapshot_id(id: &str) -> Option<u32> {
    let digits = id.strip_prefix('s')?;
    if !is_positive_digits(digits, 9) {
        return None;
    }
    digits.parse::<u32>().ok().filter(|n| *n > 0)
}

/// Validates a ref identifier (`e<N>` or `f<M>:e<N>`, positive integers).
pub fn is_valid_ref(ref_id: &str) -> bool {
    let local = match ref_id.split_once(':') {
        Some((frame, rest)) => {
            if frame == "main" || !is_valid_frame_id(frame) {
                return false;
            }
            rest
        }
        None => ref_id,
    };
    local
        .strip_prefix('e')
        .is_some_and(|digits| is_positive_digits(digits, 9))
}

/// Builds the isolated-world JavaScript invocation for `agent.snapshot` on the main frame.
pub fn agent_snapshot_script(mode: SnapshotMode, ref_id: Option<&str>, max_chars: usize) -> String {
    agent_snapshot_script_for_frame(mode, ref_id, max_chars, "")
}

/// Builds the isolated-world JavaScript invocation for `agent.snapshot` with an optional
/// `ref_prefix` (empty for the main frame, `"f1:"` for child frame `f1`).
/// Arguments are serialized as JSON data, never hand-spliced into code.
pub fn agent_snapshot_script_for_frame(
    mode: SnapshotMode,
    ref_id: Option<&str>,
    max_chars: usize,
    ref_prefix: &str,
) -> String {
    let opts = serde_json::json!({
        "mode": mode,
        "refId": ref_id,
        "maxChars": max_chars,
        "refPrefix": ref_prefix,
    });
    format!("({AGENT_SNAPSHOT_JS})({opts})")
}

/// Parses and validates the JSON string returned by `Effect::AgentSnapshot` (either a single-frame
/// `AgentSnapshotOutput` or a multi-frame `{ main, frames }` envelope), stitching child frames
/// into the combined tree and enforcing `max_chars`.
pub(crate) fn parse_agent_snapshot_payload(
    raw: &str,
    max_chars: usize,
) -> Result<AgentSnapshotOutput, EngineError> {
    #[derive(Deserialize)]
    struct ScriptError {
        error: String,
    }
    #[derive(Deserialize)]
    struct ChildFramePayload {
        frame_id: String,
        snapshot: AgentSnapshotOutput,
    }
    #[derive(Deserialize)]
    struct MultiFrameEnvelope {
        main: AgentSnapshotOutput,
        frames: Vec<ChildFramePayload>,
    }

    if let Ok(err) = serde_json::from_str::<ScriptError>(raw) {
        if err.error.starts_with("stale-ref:") {
            return Err(EngineError::new(ErrorCode::NotFound, STALE_REF_MESSAGE));
        }
        if err.error.starts_with("frame-not-found:") {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                FRAME_NOT_FOUND_MESSAGE,
            ));
        }
        return Err(EngineError::new(ErrorCode::WebEngine, err.error));
    }

    let mut out = if let Ok(multi) = serde_json::from_str::<MultiFrameEnvelope>(raw) {
        let mut combined = multi.main;
        for child in multi.frames {
            let summary = FrameSummary {
                frame_id: child.frame_id.clone(),
                url: child.snapshot.url.clone(),
                title: child.snapshot.title.clone(),
                ref_count: child.snapshot.ref_count,
            };
            combined.ref_count = combined.ref_count.saturating_add(child.snapshot.ref_count);
            combined.frames.push(summary);
            if !combined.tree.is_empty() {
                combined.tree.push('\n');
            }
            let title_part = if child.snapshot.title.is_empty() {
                String::new()
            } else {
                format!(
                    " {}",
                    serde_json::to_string(&child.snapshot.title).unwrap_or_default()
                )
            };
            let url_json = serde_json::to_string(&child.snapshot.url).unwrap_or_default();
            combined.tree.push_str(&format!(
                "- iframe{title_part} [frame={}] [url={url_json}]:",
                child.frame_id
            ));
            for line in child.snapshot.tree.lines() {
                combined.tree.push_str("\n  ");
                combined.tree.push_str(line);
            }
            if child.snapshot.truncated {
                combined.truncated = true;
            }
        }
        combined
    } else {
        serde_json::from_str::<AgentSnapshotOutput>(raw).map_err(|e| {
            EngineError::new(
                ErrorCode::WebEngine,
                format!("malformed agent.snapshot payload: {e}"),
            )
        })?
    };

    // Host-side backstop if the stitched tree exceeds max_chars.
    if out.tree.chars().count() > max_chars {
        let cut: String = out.tree.chars().take(max_chars).collect();
        out.tree = format!(
            "{cut}\n... [truncated at {max_chars} chars; pass ref_id or a higher max_chars to inspect more]"
        );
        out.truncated = true;
    }
    Ok(out)
}

struct AgentSnapshot;

impl Command for AgentSnapshot {
    const ID: &'static str = "agent.snapshot";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentSnapshotParams;
    type Output = AgentSnapshotOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentSnapshotParams>> {
        vec![Example::ok(
            AgentSnapshotParams {
                id: TabId(1),
                mode: Some(SnapshotMode::Interactive),
                ref_id: None,
                frame: None,
                max_chars: Some(DEFAULT_SNAPSHOT_CHARS),
                since: None,
            },
            "capture interactive ARIA snapshot with stable refs for tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentSnapshotParams,
    ) -> Result<Outcome<AgentSnapshotOutput>, CmdError> {
        if !ctx.caps().agent_snapshot {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_CANT_MAP_HERE));
        }
        if let Some(ref frame) = p.frame {
            if !is_valid_frame_id(frame) {
                return Err(CmdError::bad_params(
                    "frame must be \"main\" or f<N> (a positive integer frame id)",
                ));
            }
            if frame != "main" && !ctx.caps().agent_frames {
                return Err(CmdError::new(
                    ErrorCode::Unavailable,
                    AGENT_CANT_FRAMES_HERE,
                ));
            }
        }
        let since = match p.since {
            Some(ref s) => {
                let Some(seq) = parse_snapshot_id(s) else {
                    return Err(CmdError::bad_params(
                        "since must be s<N> (a snapshot_id from a previous snapshot)",
                    ));
                };
                Some(seq)
            }
            None => None,
        };
        let max_chars = p.max_chars.unwrap_or(DEFAULT_SNAPSHOT_CHARS);
        if max_chars == 0 || max_chars > MAX_SNAPSHOT_CHARS {
            return Err(CmdError::bad_params(format!(
                "max_chars must be from 1 to {MAX_SNAPSHOT_CHARS}"
            )));
        }
        if let Some(ref ref_id) = p.ref_id
            && !is_valid_ref(ref_id)
        {
            return Err(CmdError::bad_params(
                "ref_id must be e<N> or f<M>:e<N> (a ref from snapshot)",
            ));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let mode = p.mode.unwrap_or_default();
        let reply = ctx.pending(Wait::AgentSnapshot {
            tab: tab.id,
            max_chars,
            since,
        });
        ctx.effect(Effect::AgentSnapshot {
            tab: tab.id,
            mode,
            ref_id: p.ref_id,
            frame: p.frame,
            max_chars,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: SNAPSHOT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}
// ---- agent.act --------------------------------------------------------------------------------

/// Supported actions for `agent.act` (ADR-009).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AgentAction {
    Click,
    Dblclick,
    Hover,
    Fill,
    Select,
    Check,
    Press,
    Scroll,
    Focus,
}

/// Parameters for `agent.act`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentActParams {
    id: TabId,
    ref_id: String,
    action: AgentAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keys: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_chars: Option<usize>,
}

/// Typed output of `agent.act` (ADR-009): one-line result + short diff + `is_trusted` honesty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentActOutput {
    pub summary: String,
    /// False also when it is not known: the page asked a question before it answered.
    pub is_trusted: bool,
    /// Empty when the page asked a question before it could be read.
    pub snapshot_id: String,
    pub diff: String,
    pub changed: bool,
    /// The tab already showed another address, or a new page, when the call answered. A page may
    /// still move
    /// later: `url` and `loading` say where it was then.
    pub navigated: bool,
    /// The tab's address when the call answered.
    #[serde(default)]
    pub url: String,
    /// The tab was loading when the call answered: the page it shows, or the next one.
    #[serde(default)]
    pub loading: bool,
    pub dialog_opened: bool,
}

/// Raw JSON returned by `agent_act.js`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawActResult {
    pub summary: String,
    pub is_trusted: bool,
    pub navigated: bool,
    /// The tab's address before the action; none from a frame, whose address is not the tab's.
    #[serde(default)]
    pub url_before: Option<String>,
    /// The engine saw another page on its way that had not arrived yet.
    #[serde(default)]
    pub loading: bool,
}

fn call_token(settle: Option<ReplyId>) -> String {
    settle.map_or_else(|| "null".to_owned(), |reply| reply.0.to_string())
}

/// Builds the isolated-world JavaScript invocation for `agent.act`.
/// Arguments are serialized as JSON data, never hand-spliced into code.
///
/// `settle`: `Some(the call's reply)` when the engine awaits the promise the script then answers. It
/// gives the page time to take the text and draw it before the field is read back, and
/// `agent_cancel_script` stops it. `None` for an engine that cannot await it (WebKit's
/// `evaluateJavaScript`): it answers at once, and rich text is set the old way.
pub fn agent_act_script(
    ref_id: &str,
    action: AgentAction,
    value: Option<&str>,
    keys: Option<&str>,
    checked: Option<bool>,
    settle: Option<ReplyId>,
) -> String {
    let opts = serde_json::json!({
        "refId": ref_id,
        "action": action,
        "value": value,
        "keys": keys,
        "checked": checked,
    });
    format!(
        "({AGENT_ACT_JS})({opts},({AGENT_TYPE_JS})({}))",
        call_token(settle)
    )
}

/// Tells the script of the call `reply` (`agent_act_script`, `agent_fill_form_script`) in this
/// frame to do nothing more, also when it has not started (`Effect::AgentCancel`).
pub fn agent_cancel_script(reply: ReplyId) -> String {
    format!(
        "(globalThis.__emblemAgentStopped ??= new Set()).add({}); ''",
        reply.0
    )
}

/// Builds the isolated-world JavaScript invocation that resolves a ref, scrolls it into view,
/// and returns its viewport CSS center coordinates + summary for native trusted input dispatch
/// (ADR-009 Slice 1d), without synthesizing DOM events.
pub fn agent_act_locate_script(ref_id: &str, action: AgentAction, keys: Option<&str>) -> String {
    let opts = serde_json::json!({
        "refId": ref_id,
        "action": action,
        "keys": keys,
        "locateOnly": true,
    });
    format!("({AGENT_ACT_JS})({opts})")
}

/// Outcome of `agent_act_locate_script` for native trusted-input dispatch (ADR-009 Slice 1d).
#[derive(Debug, Clone, PartialEq)]
pub enum LocateOutcome {
    /// Element located at viewport CSS center `(x, y)` and ready for native input.
    Ready {
        x: f64,
        y: f64,
        summary: String,
        url_before: String,
    },
    /// Element is zero-area or action is not native-eligible: fall back to JS path.
    Fallback,
    /// Stale ref or invalid action JSON error payload (`{"error":"..."}`).
    Error(String),
}

/// Parses the JSON returned by `agent_act_locate_script`.
pub fn parse_agent_act_locate(raw: &str) -> LocateOutcome {
    #[derive(Deserialize)]
    struct LocatePayload {
        ok: Option<bool>,
        fallback: Option<bool>,
        error: Option<String>,
        x: Option<f64>,
        y: Option<f64>,
        summary: Option<String>,
        url_before: Option<String>,
    }
    let Ok(p) = serde_json::from_str::<LocatePayload>(raw) else {
        return LocateOutcome::Fallback;
    };
    if let Some(err) = p.error {
        return LocateOutcome::Error(serde_json::json!({ "error": err }).to_string());
    }
    if p.fallback == Some(true) || p.ok != Some(true) {
        return LocateOutcome::Fallback;
    }
    let (Some(x), Some(y), Some(summary)) = (p.x, p.y, p.summary) else {
        return LocateOutcome::Fallback;
    };
    LocateOutcome::Ready {
        x,
        y,
        summary,
        url_before: p.url_before.unwrap_or_default(),
    }
}

/// Serializes the `act` object of the `{ act, snapshot }` envelope returned by `Effect::AgentAct`.
pub fn format_agent_act_result(
    summary: &str,
    is_trusted: bool,
    navigated: bool,
    url_before: &str,
) -> String {
    serde_json::json!({
        "summary": summary,
        "is_trusted": is_trusted,
        "navigated": navigated,
        "url_before": url_before,
    })
    .to_string()
}

/// Parses the `{ act, snapshot }` JSON envelope returned by `Effect::AgentAct`.
pub(crate) fn parse_agent_act_payload(
    raw: &str,
    max_chars: usize,
) -> Result<(RawActResult, AgentSnapshotOutput), EngineError> {
    #[derive(Deserialize)]
    struct ScriptError {
        error: String,
    }
    #[derive(Deserialize)]
    struct ActEnvelope {
        act: RawActResult,
        snapshot: serde_json::Value,
    }

    if let Ok(err) = serde_json::from_str::<ScriptError>(raw) {
        if err.error.starts_with("stale-ref:") {
            return Err(EngineError::new(ErrorCode::NotFound, STALE_REF_MESSAGE));
        }
        if err.error.starts_with("frame-not-found:") {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                FRAME_NOT_FOUND_MESSAGE,
            ));
        }
        return Err(EngineError::new(ErrorCode::WebEngine, err.error));
    }

    let env: ActEnvelope = serde_json::from_str(raw).map_err(|e| {
        EngineError::new(
            ErrorCode::WebEngine,
            format!("malformed agent.act payload: {e}"),
        )
    })?;
    let snap_raw = env.snapshot.to_string();
    let snap = parse_agent_snapshot_payload(&snap_raw, max_chars)?;
    Ok((env.act, snap))
}

struct AgentAct;

impl Command for AgentAct {
    const ID: &'static str = "agent.act";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentActParams;
    type Output = AgentActOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentActParams>> {
        vec![Example::ok(
            AgentActParams {
                id: TabId(1),
                ref_id: "e1".to_owned(),
                action: AgentAction::Click,
                value: None,
                keys: None,
                checked: None,
                max_chars: None,
            },
            "click element ref e1 on tab 1 and return one-line result plus diff",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: AgentActParams) -> Result<Outcome<AgentActOutput>, CmdError> {
        let caps = ctx.caps();
        if !caps.agent_js_input && !caps.agent_trusted_input {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_CANT_ACT_HERE));
        }
        if !is_valid_ref(&p.ref_id) {
            return Err(CmdError::bad_params(
                "ref_id must be e<N> or f<M>:e<N> (a ref from snapshot)",
            ));
        }
        if p.ref_id.contains(':') && !caps.agent_frames {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                AGENT_CANT_FRAMES_HERE,
            ));
        }
        if let Some(val) = p.value.as_deref()
            && val.len() > MAX_ACT_VALUE_BYTES
        {
            return Err(CmdError::bad_params(format!(
                "value exceeds {MAX_ACT_VALUE_BYTES} bytes"
            )));
        }
        if let Some(k) = p.keys.as_deref()
            && k.chars().count() > MAX_ACT_KEYS_CHARS
        {
            return Err(CmdError::bad_params(format!(
                "keys exceeds {MAX_ACT_KEYS_CHARS} characters"
            )));
        }
        match p.action {
            AgentAction::Fill | AgentAction::Select if p.value.is_none() => {
                return Err(CmdError::bad_params(
                    "fill and select actions require `value`",
                ));
            }
            AgentAction::Press if p.keys.as_deref().is_none_or(str::is_empty) => {
                return Err(CmdError::bad_params(
                    "press action requires non-empty `keys`",
                ));
            }
            _ => {}
        }
        let max_chars = p.max_chars.unwrap_or(DEFAULT_SNAPSHOT_CHARS);
        if max_chars == 0 || max_chars > MAX_SNAPSHOT_CHARS {
            return Err(CmdError::bad_params(format!(
                "max_chars must be from 1 to {MAX_SNAPSHOT_CHARS}"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentAct {
            tab: tab.id,
            max_chars,
        });
        ctx.effect(Effect::AgentAct {
            tab: tab.id,
            ref_id: p.ref_id,
            action: p.action,
            value: p.value,
            keys: p.keys,
            checked: p.checked,
            max_chars,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: ACT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

/// One field entry for `agent.fillForm`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentFormField {
    pub ref_id: String,
    pub value: String,
}

/// Parameters for `agent.fillForm` (ADR-009 Slice 1e).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentFillFormParams {
    pub id: TabId,
    pub fields: Vec<AgentFormField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<usize>,
}

/// Per-field outcome in `AgentFillFormOutput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FillFieldResult {
    pub ref_id: String,
    pub ok: bool,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Output of `agent.fillForm` (ADR-009 Slice 1e).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentFillFormOutput {
    pub results: Vec<FillFieldResult>,
    pub snapshot_id: String,
    pub diff: String,
    pub changed: bool,
}

/// Builds the isolated-world JavaScript invocation for `agent.fillForm`.
/// Arguments are serialized as JSON data, never hand-spliced into code.
pub fn agent_fill_form_script(fields: &[(String, String)], settle: Option<ReplyId>) -> String {
    let list: Vec<serde_json::Value> = fields
        .iter()
        .map(|(ref_id, value)| serde_json::json!({ "ref_id": ref_id, "value": value }))
        .collect();
    let opts = serde_json::json!({ "fields": list });
    format!(
        "({AGENT_FILL_FORM_JS})({opts},({AGENT_TYPE_JS})({}))",
        call_token(settle)
    )
}

/// Parses the `{ fill, snapshot }` JSON envelope returned by `Effect::AgentFillForm`.
pub(crate) fn parse_agent_fill_form_payload(
    raw: &str,
    max_chars: usize,
) -> Result<(Vec<FillFieldResult>, AgentSnapshotOutput), EngineError> {
    #[derive(Deserialize)]
    struct ScriptError {
        error: String,
    }
    #[derive(Deserialize)]
    struct RawFill {
        results: Vec<FillFieldResult>,
    }
    #[derive(Deserialize)]
    struct FillEnvelope {
        fill: RawFill,
        snapshot: serde_json::Value,
    }
    if let Ok(err) = serde_json::from_str::<ScriptError>(raw) {
        if err.error.starts_with("stale-ref:") {
            return Err(EngineError::new(ErrorCode::NotFound, STALE_REF_MESSAGE));
        }
        if err.error.starts_with("frame-not-found:") {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                FRAME_NOT_FOUND_MESSAGE,
            ));
        }
        return Err(EngineError::new(ErrorCode::WebEngine, err.error));
    }
    let env: FillEnvelope = serde_json::from_str(raw).map_err(|e| {
        EngineError::new(
            ErrorCode::WebEngine,
            format!("invalid fillForm payload: {e}"),
        )
    })?;
    let snap = parse_agent_snapshot_payload(&env.snapshot.to_string(), max_chars)?;
    Ok((env.fill.results, snap))
}

struct AgentFillForm;

impl Command for AgentFillForm {
    const ID: &'static str = "agent.fillForm";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentFillFormParams;
    type Output = AgentFillFormOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentFillFormParams>> {
        vec![Example::ok(
            AgentFillFormParams {
                id: TabId(1),
                fields: vec![AgentFormField {
                    ref_id: "e1".to_owned(),
                    value: "hello".to_owned(),
                }],
                max_chars: None,
            },
            "fill form fields by ref and return per-field results plus diff",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentFillFormParams,
    ) -> Result<Outcome<AgentFillFormOutput>, CmdError> {
        let caps = ctx.caps();
        if !caps.agent_js_input && !caps.agent_trusted_input {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_CANT_ACT_HERE));
        }
        if p.fields.is_empty() || p.fields.len() > MAX_FILL_FORM_FIELDS {
            return Err(CmdError::bad_params(format!(
                "fields must contain from 1 to {MAX_FILL_FORM_FIELDS} entries"
            )));
        }
        let mut pairs = Vec::with_capacity(p.fields.len());
        for f in p.fields {
            if !is_valid_ref(&f.ref_id) {
                return Err(CmdError::bad_params(
                    "every ref_id must be e<N> or f<M>:e<N> (a ref from snapshot)",
                ));
            }
            if f.ref_id.contains(':') && !caps.agent_frames {
                return Err(CmdError::new(
                    ErrorCode::Unavailable,
                    AGENT_CANT_FRAMES_HERE,
                ));
            }
            if f.value.len() > MAX_ACT_VALUE_BYTES {
                return Err(CmdError::bad_params(format!(
                    "field value exceeds {MAX_ACT_VALUE_BYTES} bytes"
                )));
            }
            pairs.push((f.ref_id, f.value));
        }
        let max_chars = p.max_chars.unwrap_or(DEFAULT_SNAPSHOT_CHARS);
        if max_chars == 0 || max_chars > MAX_SNAPSHOT_CHARS {
            return Err(CmdError::bad_params(format!(
                "max_chars must be from 1 to {MAX_SNAPSHOT_CHARS}"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentFillForm {
            tab: tab.id,
            max_chars,
        });
        ctx.effect(Effect::AgentFillForm {
            tab: tab.id,
            fields: pairs,
            max_chars,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: ACT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

/// Condition supported by `agent.waitFor` (ADR-009 Slice 1e).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentWaitCondition {
    Load,
    Text,
    RefVisible,
    RefGone,
    NetworkIdle,
}

impl AgentWaitCondition {
    /// Wire name passed into `agent_wait_for.js`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::Text => "text",
            Self::RefVisible => "ref_visible",
            Self::RefGone => "ref_gone",
            Self::NetworkIdle => "network_idle",
        }
    }
}

/// Parameters for `agent.waitFor` (ADR-009 Slice 1e).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentWaitForParams {
    pub id: TabId,
    pub condition: AgentWaitCondition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Output of `agent.waitFor` (ADR-009 Slice 1e).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentWaitForOutput {
    pub condition: AgentWaitCondition,
    pub met: bool,
    pub timed_out: bool,
    pub elapsed_ms: u64,
}

/// Returns the async JS body for `agent.waitFor` (`callAsyncJavaScript` with `opts` argument).
pub fn agent_wait_for_body() -> &'static str {
    AGENT_WAIT_FOR_JS
}

/// Parses the JSON returned by `Effect::AgentWaitFor`.
pub(crate) fn parse_agent_wait_for_payload(
    raw: &str,
    condition: AgentWaitCondition,
) -> Result<AgentWaitForOutput, EngineError> {
    #[derive(Deserialize)]
    struct RawWait {
        met: bool,
        timed_out: bool,
        elapsed_ms: u64,
    }
    let r: RawWait = serde_json::from_str(raw).map_err(|e| {
        EngineError::new(
            ErrorCode::WebEngine,
            format!("invalid waitFor payload: {e}"),
        )
    })?;
    Ok(AgentWaitForOutput {
        condition,
        met: r.met,
        timed_out: r.timed_out,
        elapsed_ms: r.elapsed_ms,
    })
}

/// `agent.waitFor {id, condition, value?, timeout_ms?}`, SCRIPT: waits in the page for a condition
/// (`agent_wait_for.js`). `load` on a tab that is loading (a navigation started and not finished,
/// `Tab::loading`, what `tab.wait` reads) is waited for in the engine instead, until the new
/// document's `WebEvent::LoadFinished` (`Wait::AgentLoad`): the document there now is the old
/// one. The answer has the same shape either way.
struct AgentWaitFor;

impl Command for AgentWaitFor {
    const ID: &'static str = "agent.waitFor";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentWaitForParams;
    type Output = AgentWaitForOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentWaitForParams>> {
        vec![Example::ok(
            AgentWaitForParams {
                id: TabId(1),
                condition: AgentWaitCondition::Load,
                value: None,
                timeout_ms: Some(5_000),
            },
            "wait until the tab document finishes loading",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentWaitForParams,
    ) -> Result<Outcome<AgentWaitForOutput>, CmdError> {
        let caps = ctx.caps();
        if !caps.agent_snapshot {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_CANT_MAP_HERE));
        }
        match p.condition {
            AgentWaitCondition::Text => {
                let Some(val) = p.value.as_deref() else {
                    return Err(CmdError::bad_params("text condition requires `value`"));
                };
                if val.is_empty() || val.chars().count() > MAX_FIND_REFS_QUERY_CHARS {
                    return Err(CmdError::bad_params(format!(
                        "text value must be 1..={MAX_FIND_REFS_QUERY_CHARS} characters"
                    )));
                }
            }
            AgentWaitCondition::RefVisible | AgentWaitCondition::RefGone => {
                let Some(rid) = p.value.as_deref() else {
                    return Err(CmdError::bad_params(
                        "ref_visible and ref_gone conditions require `value` (a ref id)",
                    ));
                };
                if !is_valid_ref(rid) {
                    return Err(CmdError::bad_params(
                        "value must be e<N> or f<M>:e<N> (a ref from snapshot)",
                    ));
                }
                if rid.contains(':') && !caps.agent_frames {
                    return Err(CmdError::new(
                        ErrorCode::Unavailable,
                        AGENT_CANT_FRAMES_HERE,
                    ));
                }
            }
            AgentWaitCondition::Load | AgentWaitCondition::NetworkIdle => {}
        }
        let timeout_ms = p.timeout_ms.unwrap_or(DEFAULT_WAIT_FOR_TIMEOUT_MS);
        if !(MIN_WAIT_FOR_TIMEOUT_MS..=MAX_WAIT_FOR_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(CmdError::bad_params(format!(
                "timeout_ms must be from {MIN_WAIT_FOR_TIMEOUT_MS} to {MAX_WAIT_FOR_TIMEOUT_MS}"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        // A navigation started on the tab and not finished (`Tab::loading`, what `tab.wait`
        // reads): the document there now is the old one, and it may well be complete already.
        // Wait for the new one's load, in the engine, as `tab.wait` does.
        if p.condition == AgentWaitCondition::Load && tab.loading {
            let reply = ctx.pending(Wait::AgentLoad {
                tab: tab.id,
                since: ctx.now(),
                timeout_ms,
            });
            ctx.effect(Effect::Timer {
                after_ms: timeout_ms,
                reply,
            });
            return Ok(Outcome::Pending(reply));
        }
        let reply = ctx.pending(Wait::AgentWaitFor {
            tab: tab.id,
            condition: p.condition,
        });
        ctx.effect(Effect::AgentWaitFor {
            tab: tab.id,
            condition: p.condition,
            value: p.value,
            timeout_ms,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: timeout_ms.saturating_add(2_000),
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

/// Parameters for `agent.handleDialog` (ADR-009 Slice 1e).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentHandleDialogParams {
    pub id: TabId,
    pub accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Output of `agent.handleDialog` (ADR-009 Slice 1e).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentHandleDialogOutput {
    pub handled: bool,
    pub kind: String,
    pub message: String,
}

struct AgentHandleDialog;

impl Command for AgentHandleDialog {
    const ID: &'static str = "agent.handleDialog";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentHandleDialogParams;
    type Output = AgentHandleDialogOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentHandleDialogParams>> {
        vec![Example::err(
            AgentHandleDialogParams {
                id: TabId(1),
                accept: true,
                text: None,
            },
            ErrorCode::NotFound,
            "returns NotFound when no JavaScript dialog is waiting on tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentHandleDialogParams,
    ) -> Result<Outcome<AgentHandleDialogOutput>, CmdError> {
        if let Some(ref t) = p.text
            && (t.len() > MAX_ACT_VALUE_BYTES || t.len() > MAX_ANSWER)
        {
            return Err(CmdError::bad_params(format!(
                "text exceeds maximum dialog answer length ({MAX_ANSWER} bytes)"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        let dialog = tab
            .dialogs
            .first()
            .ok_or_else(|| CmdError::not_found("no dialog is waiting on this tab"))?;
        let dialog_id = dialog.id;
        let tab_id = tab.id;
        let (kind_name, message, answer) = match &dialog.kind {
            DialogKind::Alert { message } => (
                "alert".to_owned(),
                message.clone(),
                if p.accept {
                    DialogAnswer::Accept
                } else {
                    DialogAnswer::Cancel
                },
            ),
            DialogKind::Confirm { message } => (
                "confirm".to_owned(),
                message.clone(),
                if p.accept {
                    DialogAnswer::Accept
                } else {
                    DialogAnswer::Cancel
                },
            ),
            DialogKind::Prompt { message, default } => (
                "prompt".to_owned(),
                message.clone(),
                if p.accept {
                    DialogAnswer::Text(p.text.unwrap_or_else(|| default.clone()))
                } else {
                    DialogAnswer::Cancel
                },
            ),
            _ => {
                return Err(CmdError::new(
                    ErrorCode::Unavailable,
                    "agent.handleDialog only handles JavaScript alert, confirm, and prompt dialogs",
                ));
            }
        };
        ctx.emit(Event::DialogClosed {
            tab: tab_id,
            id: dialog_id,
        });
        ctx.effect(Effect::AnswerDialog {
            id: dialog_id,
            answer,
        });
        Ok(Outcome::Ready(AgentHandleDialogOutput {
            handled: true,
            kind: kind_name,
            message,
        }))
    }
}

/// Parameters for `agent.findRefs` (ADR-009 Slice 1e).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentFindRefsParams {
    pub id: TabId,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_results: Option<usize>,
}

/// One matching ref returned by `agent.findRefs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentRefMatch {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Output of `agent.findRefs` (ADR-009 Slice 1e).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentFindRefsOutput {
    pub matches: Vec<AgentRefMatch>,
    pub count: usize,
    pub truncated: bool,
}

/// How many searches were made: each starts a page nobody has named at numbers of its own.
static FINDS: AtomicU32 = AtomicU32::new(0);

/// Builds the isolated-world JavaScript invocation for `agent.findRefs`: it maps the page as it is
/// now (`agent_snapshot.js`, with the frame's `ref_prefix`), then searches that map, so it finds
/// what no snapshot has named yet. Arguments are serialized as JSON data, never hand-spliced into
/// code.
pub fn agent_find_refs_script(query: &str, max_results: usize, ref_prefix: &str) -> String {
    let opts = serde_json::json!({
        "query": query,
        "maxResults": max_results,
    });
    let turn = FINDS.fetch_add(1, Ordering::Relaxed) % 500;
    let first = turn.saturating_add(1).saturating_mul(2_000);
    let map = serde_json::json!({
        "mode": SnapshotMode::Interactive,
        "maxChars": 1,
        "refPrefix": ref_prefix,
        "firstRef": first,
    });
    // One expression: the engines take what it evaluates to.
    format!("(({AGENT_SNAPSHOT_JS})({map}), ({AGENT_FIND_REFS_JS})({opts}))")
}

/// Parses the single-frame or multi-frame `{ main, frames }` JSON returned by `Effect::AgentFindRefs`.
pub(crate) fn parse_agent_find_refs_payload(
    raw: &str,
    max_results: usize,
) -> Result<AgentFindRefsOutput, EngineError> {
    #[derive(Deserialize)]
    struct MultiFind {
        main: AgentFindRefsOutput,
        frames: Vec<AgentFindRefsOutput>,
    }
    if let Ok(multi) = serde_json::from_str::<MultiFind>(raw) {
        let mut matches = multi.main.matches;
        let mut count = multi.main.count;
        for f in multi.frames {
            count = count.saturating_add(f.count);
            for m in f.matches {
                if matches.len() < max_results {
                    matches.push(m);
                }
            }
        }
        matches.truncate(max_results);
        let truncated = count > matches.len();
        return Ok(AgentFindRefsOutput {
            matches,
            count,
            truncated,
        });
    }
    let mut out: AgentFindRefsOutput = serde_json::from_str(raw).map_err(|e| {
        EngineError::new(
            ErrorCode::WebEngine,
            format!("invalid findRefs payload: {e}"),
        )
    })?;
    if out.matches.len() > max_results {
        out.matches.truncate(max_results);
    }
    out.truncated = out.count > out.matches.len();
    Ok(out)
}

struct AgentFindRefs;

impl Command for AgentFindRefs {
    const ID: &'static str = "agent.findRefs";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentFindRefsParams;
    type Output = AgentFindRefsOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentFindRefsParams>> {
        vec![Example::ok(
            AgentFindRefsParams {
                id: TabId(1),
                query: "submit".to_owned(),
                max_results: None,
            },
            "find interactive refs matching \"submit\" in tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentFindRefsParams,
    ) -> Result<Outcome<AgentFindRefsOutput>, CmdError> {
        if !ctx.caps().agent_snapshot {
            return Err(CmdError::new(ErrorCode::Unavailable, AGENT_CANT_MAP_HERE));
        }
        let trimmed = p.query.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_FIND_REFS_QUERY_CHARS {
            return Err(CmdError::bad_params(format!(
                "query must be 1..={MAX_FIND_REFS_QUERY_CHARS} non-whitespace characters"
            )));
        }
        let max_results = p.max_results.unwrap_or(DEFAULT_FIND_REFS_MAX);
        if max_results == 0 || max_results > MAX_FIND_REFS_RESULTS {
            return Err(CmdError::bad_params(format!(
                "max_results must be from 1 to {MAX_FIND_REFS_RESULTS}"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentFindRefs {
            tab: tab.id,
            max_results,
        });
        ctx.effect(Effect::AgentFindRefs {
            tab: tab.id,
            query: trimmed.to_owned(),
            max_results,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: SNAPSHOT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- agent.consoleMessages (Phase 2b / 2d) ----------------------------------------------------

/// Default maximum entries returned by `agent.consoleMessages` and `agent.networkRequests`.
pub const DEFAULT_DIAG_LIMIT: usize = 50;
/// Hard ceiling on entries returned by `agent.consoleMessages` and `agent.networkRequests`.
pub const MAX_DIAG_LIMIT: usize = 200;

/// Parameters for `agent.consoleMessages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentConsoleMessagesParams {
    /// Tab to query.
    pub id: TabId,
    /// Optional severity filter (`log`, `info`, `warning`, `error`, `debug`, `trace`).
    #[serde(default)]
    pub level: Option<String>,
    /// Return only entries with `seq > since`.
    #[serde(default)]
    pub since: Option<u64>,
    /// Maximum entries to return (1..=200; default 50).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Output of `agent.consoleMessages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentConsoleMessagesOutput {
    pub messages: Vec<super::ConsoleEntry>,
    pub total: usize,
    pub truncated: bool,
    /// Whether native CDP console capture is active (`true` on Windows WebView2 test worlds,
    /// `false` on macOS WebKit where console requires the opt-in page-world shim).
    pub native: bool,
}

pub(crate) struct AgentConsoleMessages;

impl Command for AgentConsoleMessages {
    const ID: &'static str = "agent.consoleMessages";
    const KIND: Kind = Kind::Query;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    const ACCESS: Access = Access::Open;
    type Params = AgentConsoleMessagesParams;
    type Output = AgentConsoleMessagesOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentConsoleMessagesParams>> {
        vec![Example::ok(
            AgentConsoleMessagesParams {
                id: TabId(1),
                level: None,
                since: None,
                limit: Some(50),
            },
            "list up to 50 recent console messages for tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentConsoleMessagesParams,
    ) -> Result<Outcome<AgentConsoleMessagesOutput>, CmdError> {
        let limit = p.limit.unwrap_or(DEFAULT_DIAG_LIMIT);
        if limit == 0 || limit > MAX_DIAG_LIMIT {
            return Err(CmdError::bad_params(format!(
                "limit must be from 1 to {MAX_DIAG_LIMIT}"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        let (messages, total, truncated) = ctx.agent_diag().map_or_else(
            || (Vec::new(), 0, false),
            |diag| diag.console_messages(tab.id, p.level.as_deref(), p.since, limit),
        );
        Ok(Outcome::Ready(AgentConsoleMessagesOutput {
            messages,
            total,
            truncated,
            native: ctx.caps().agent_console_native,
        }))
    }
}

// ---- agent.networkRequests (Phase 2b / 2c / 2d) -----------------------------------------------

/// Parameters for `agent.networkRequests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentNetworkRequestsParams {
    /// Tab to query.
    pub id: TabId,
    /// Case-insensitive substring filter on the redacted URL.
    #[serde(default)]
    pub url_contains: Option<String>,
    /// Filter by exact HTTP status code.
    #[serde(default)]
    pub status: Option<u16>,
    /// Filter by resource type (`Document`, `XHR`, `Fetch`, `Script`, ...).
    #[serde(default)]
    pub resource_type: Option<String>,
    /// When `true`, return only failed requests (network error, blocked, CORS, or HTTP 4xx/5xx).
    #[serde(default)]
    pub failed_only: bool,
    /// Filter by HTTP method (`GET`, `POST`, ...).
    #[serde(default)]
    pub method: Option<String>,
    /// Return only entries with `seq > since`.
    #[serde(default)]
    pub since: Option<u64>,
    /// Maximum entries to return (1..=200; default 50).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Output of `agent.networkRequests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentNetworkRequestsOutput {
    pub requests: Vec<super::NetworkRequestSummary>,
    pub total: usize,
    pub truncated: bool,
    /// Whether native subresource headers and bodies are supported (`true` on Windows WebView2
    /// test worlds, `false` on macOS WebKit).
    pub bodies_supported: bool,
}

pub(crate) struct AgentNetworkRequests;

impl Command for AgentNetworkRequests {
    const ID: &'static str = "agent.networkRequests";
    const KIND: Kind = Kind::Query;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    const ACCESS: Access = Access::Open;
    type Params = AgentNetworkRequestsParams;
    type Output = AgentNetworkRequestsOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentNetworkRequestsParams>> {
        vec![Example::ok(
            AgentNetworkRequestsParams {
                id: TabId(1),
                url_contains: None,
                status: None,
                resource_type: None,
                failed_only: false,
                method: None,
                since: None,
                limit: Some(50),
            },
            "list up to 50 recent network requests for tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentNetworkRequestsParams,
    ) -> Result<Outcome<AgentNetworkRequestsOutput>, CmdError> {
        let limit = p.limit.unwrap_or(DEFAULT_DIAG_LIMIT);
        if limit == 0 || limit > MAX_DIAG_LIMIT {
            return Err(CmdError::bad_params(format!(
                "limit must be from 1 to {MAX_DIAG_LIMIT}"
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        let filter = super::NetworkFilter {
            url_contains: p.url_contains.as_deref(),
            status: p.status,
            resource_type: p.resource_type.as_deref(),
            failed_only: p.failed_only,
            method: p.method.as_deref(),
            since: p.since,
        };
        let (requests, total, truncated) = ctx.agent_diag().map_or_else(
            || (Vec::new(), 0, false),
            |diag| diag.network_requests(tab.id, &filter, limit),
        );
        Ok(Outcome::Ready(AgentNetworkRequestsOutput {
            requests,
            total,
            truncated,
            bodies_supported: ctx.caps().agent_network_bodies,
        }))
    }
}

// ---- agent.networkRequest (Phase 2b / 2c / 2d) ------------------------------------------------

/// Which bodies `agent.networkRequest` should fetch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AgentNetworkBodyKind {
    #[default]
    None,
    Request,
    Response,
    Both,
}

/// Parameters for `agent.networkRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentNetworkRequestParams {
    /// Tab that owns the request.
    pub id: TabId,
    /// Request id from `agent.networkRequests`.
    pub request_id: String,
    /// Whether to include request/response bodies (`none`, `request`, `response`, `both`).
    #[serde(default)]
    pub body: AgentNetworkBodyKind,
    /// Maximum UTF-8 bytes per body (1..=262_144; default 65_536).
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

/// Output of `agent.networkRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentNetworkRequestOutput {
    pub request: super::NetworkEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body: Option<String>,
    pub body_truncated: bool,
}

pub(crate) struct AgentNetworkRequest;

impl Command for AgentNetworkRequest {
    const ID: &'static str = "agent.networkRequest";
    const KIND: Kind = Kind::Action;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    const ACCESS: Access = Access::Open;
    type Params = AgentNetworkRequestParams;
    type Output = AgentNetworkRequestOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentNetworkRequestParams>> {
        vec![Example::err(
            AgentNetworkRequestParams {
                id: TabId(1),
                request_id: "req-missing".to_owned(),
                body: AgentNetworkBodyKind::None,
                max_bytes: None,
            },
            ErrorCode::NotFound,
            "unknown request id returns not-found",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentNetworkRequestParams,
    ) -> Result<Outcome<AgentNetworkRequestOutput>, CmdError> {
        let trimmed = p.request_id.trim();
        if trimmed.is_empty() || trimmed.len() > 128 {
            return Err(CmdError::bad_params(
                "request_id must be 1..=128 non-whitespace characters",
            ));
        }
        let max_bytes = p.max_bytes.unwrap_or(super::DEFAULT_BODY_MAX_BYTES);
        if max_bytes == 0 || max_bytes > super::HARD_BODY_MAX_BYTES {
            return Err(CmdError::bad_params(format!(
                "max_bytes must be from 1 to {}",
                super::HARD_BODY_MAX_BYTES
            )));
        }
        let tab = target(ctx, Some(p.id))?;
        let Some(entry) = ctx
            .agent_diag()
            .and_then(|diag| diag.network_request(tab.id, trimmed))
        else {
            return Err(CmdError::new(
                ErrorCode::NotFound,
                format!("network request not found: {trimmed}"),
            ));
        };

        if p.body == AgentNetworkBodyKind::None {
            return Ok(Outcome::Ready(AgentNetworkRequestOutput {
                request: entry,
                request_body: None,
                response_body: None,
                body_truncated: false,
            }));
        }

        if !ctx.caps().agent_network_bodies {
            // On macOS WebKit, if the opt-in page-world shim captured request/response bodies for
            // this entry, return them directly (already redacted on ingest).
            if entry.source == "shim" {
                let req_body = matches!(
                    p.body,
                    AgentNetworkBodyKind::Request | AgentNetworkBodyKind::Both
                )
                .then(|| entry.shim_request_body.clone())
                .flatten();
                let resp_body = matches!(
                    p.body,
                    AgentNetworkBodyKind::Response | AgentNetworkBodyKind::Both
                )
                .then(|| entry.shim_response_body.clone())
                .flatten();
                return Ok(Outcome::Ready(AgentNetworkRequestOutput {
                    request: entry,
                    request_body: req_body,
                    response_body: resp_body,
                    body_truncated: false,
                }));
            }
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "network request/response bodies are not supported by this engine (on macOS, opt in per tab with agent.enableShim for fetch/XHR bodies)",
            ));
        }
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentNetworkBody {
            tab: tab.id,
            seq: entry.seq,
            max_bytes,
        });
        ctx.effect(Effect::AgentNetworkBody {
            tab: tab.id,
            request_id: trimmed.to_owned(),
            body: p.body,
            max_bytes,
            reply,
        });
        ctx.effect(Effect::Timer {
            after_ms: SNAPSHOT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- agent.enableShim (Phase 2d: macOS opt-in page-world shim) --------------------------------

/// Parameters for `agent.enableShim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentEnableShimParams {
    /// Tab to install, drain, or remove the opt-in page-world shim on.
    pub id: TabId,
    /// `true` to install (or drain if already installed); `false` to disable and restore globals.
    pub enabled: bool,
}

/// Output of `agent.enableShim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentEnableShimOutput {
    pub enabled: bool,
    pub active: bool,
    /// `true` if page scripts overwrote any shimmed global (`window.fetch`, `XMLHttpRequest`,
    /// `console.*`) after the shim was installed.
    pub tampered: bool,
    #[serde(default)]
    pub tampered_apis: Vec<String>,
    /// Number of console entries drained into `agent.consoleMessages` during this call.
    pub drained_console: usize,
    /// Number of fetch/XHR entries drained into `agent.networkRequests` during this call.
    pub drained_network: usize,
    /// `true` when the page-world shim is active on this engine (pages can detect patched
    /// globals via `Function.prototype.toString`, stack frames, or property inspection).
    pub detectable_by_page: bool,
    pub note: String,
}

/// Builds the page-world IIFE call for `agent.enableShim`.
pub fn build_agent_shim_script(enabled: bool) -> String {
    let params = serde_json::json!({ "enabled": enabled }).to_string();
    let encoded = serde_json::to_string(&params).unwrap_or_else(|_| "\"{}\"".to_owned());
    format!("({AGENT_SHIM_JS})({encoded})")
}

pub(crate) struct AgentEnableShim;

impl Command for AgentEnableShim {
    const ID: &'static str = "agent.enableShim";
    const KIND: Kind = Kind::Action;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    const ACCESS: Access = Access::Open;
    type Params = AgentEnableShimParams;
    type Output = AgentEnableShimOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentEnableShimParams>> {
        vec![Example::ok(
            AgentEnableShimParams {
                id: TabId(1),
                enabled: false,
            },
            "disable the opt-in page-world shim on tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentEnableShimParams,
    ) -> Result<Outcome<AgentEnableShimOutput>, CmdError> {
        let tab = target(ctx, Some(p.id))?;
        // On engines with native CDP console + network (Windows WebView2), no page-world shim is
        // needed and nothing is injected into the page world.
        if ctx.caps().agent_console_native && ctx.caps().agent_network_bodies {
            return Ok(Outcome::Ready(AgentEnableShimOutput {
                enabled: false,
                active: false,
                tampered: false,
                tampered_apis: Vec::new(),
                drained_console: 0,
                drained_network: 0,
                detectable_by_page: false,
                note: "Native CDP console and network capture is active; page-world shim is not needed."
                    .to_owned(),
            }));
        }
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentPageShim { tab: tab.id });
        ctx.effect(Effect::AgentPageShim {
            tab: tab.id,
            enabled: p.enabled,
            script: build_agent_shim_script(p.enabled),
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: SNAPSHOT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- agent.storage (Phase 2e) -----------------------------------------------------------------

/// Storage kind inspected by `agent.storage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AgentStorageKind {
    Cookies,
    Local,
    Session,
    Indexeddb,
}

impl AgentStorageKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cookies => "cookies",
            Self::Local => "local",
            Self::Session => "session",
            Self::Indexeddb => "indexeddb",
        }
    }
}

/// Parameters for `agent.storage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentStorageParams {
    /// Tab to inspect.
    pub id: TabId,
    /// Storage backend (`cookies`, `local`, `session`, `indexeddb`).
    pub kind: AgentStorageKind,
    /// Optional exact key/cookie/database name filter.
    #[serde(default)]
    pub key: Option<String>,
}

/// One redacted storage or cookie metadata entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StorageEntry {
    pub name: String,
    /// Redacted value (`"•••"` for all cookies and sensitive storage keys; token-scrubbed for
    /// benign local/session storage values; omitted for IndexedDB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_len: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secure: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

/// Output of `agent.storage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentStorageOutput {
    pub kind: AgentStorageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub entries: Vec<StorageEntry>,
    pub total: usize,
    pub truncated: bool,
}

/// Builds the async isolated-world script body for `agent.storage` (`local`, `session`,
/// `indexeddb`).
pub fn build_agent_storage_script(kind: AgentStorageKind, key: Option<&str>) -> String {
    let k_json = serde_json::to_string(kind.as_str()).unwrap_or_else(|_| "\"local\"".to_owned());
    let key_json = match key {
        Some(k) => serde_json::to_string(k).unwrap_or_else(|_| "null".to_owned()),
        None => "null".to_owned(),
    };
    format!("{AGENT_STORAGE_JS}\nreturn await collectStorage({k_json}, {key_json});")
}

/// Redacts every entry in `AgentStorageOutput` using `emblem_primitives::redact` (defense in
/// depth: cookies ALWAYS become `"•••"`, sensitive storage keys become `"•••"`, other values are
/// token-scrubbed, and IndexedDB never returns values).
pub fn redact_storage_output(mut out: AgentStorageOutput) -> AgentStorageOutput {
    for entry in &mut out.entries {
        match out.kind {
            AgentStorageKind::Cookies => {
                entry.value = Some(emblem_primitives::redact::redact_cookie_value("").to_owned());
            }
            AgentStorageKind::Local | AgentStorageKind::Session => {
                if let Some(ref val) = entry.value {
                    entry.value = Some(emblem_primitives::redact::redact_storage_value(
                        &entry.name,
                        val,
                    ));
                }
            }
            AgentStorageKind::Indexeddb => {
                entry.value = None;
            }
        }
    }
    out
}

pub(crate) struct AgentStorage;

impl Command for AgentStorage {
    const ID: &'static str = "agent.storage";
    const KIND: Kind = Kind::Action;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    const ACCESS: Access = Access::Open;
    type Params = AgentStorageParams;
    type Output = AgentStorageOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentStorageParams>> {
        vec![Example::ok(
            AgentStorageParams {
                id: TabId(1),
                kind: AgentStorageKind::Local,
                key: None,
            },
            "list redacted localStorage metadata for tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentStorageParams,
    ) -> Result<Outcome<AgentStorageOutput>, CmdError> {
        if let Some(ref k) = p.key
            && (k.is_empty() || k.len() > 256)
        {
            return Err(CmdError::bad_params("key must be 1..=256 bytes"));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentStorage {
            tab: tab.id,
            kind: p.kind,
        });
        let script = if p.kind == AgentStorageKind::Cookies {
            String::new()
        } else {
            build_agent_storage_script(p.kind, p.key.as_deref())
        };
        ctx.effect(Effect::AgentStorage {
            tab: tab.id,
            kind: p.kind,
            key: p.key,
            script,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: SNAPSHOT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- agent.pageInfo (Phase 2f) ----------------------------------------------------------------

/// Parameters for `agent.pageInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentPageInfoParams {
    /// Tab to inspect.
    pub id: TabId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PageFrameInfo {
    pub index: usize,
    pub src: String,
    pub name: String,
    pub title: String,
    pub same_origin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DetectedFramework {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub signal: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PageScriptInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    pub inline: bool,
    pub module: bool,
    pub async_attr: bool,
    pub defer: bool,
    pub has_source_map_hint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PageSourceMapsInfo {
    pub inline_hints: usize,
    pub scripts_scanned: usize,
    #[serde(default)]
    pub detected: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebVitalsInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttfb_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fcp_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lcp_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cls: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dom_content_loaded_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_ms: Option<u64>,
}

/// Output of `agent.pageInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentPageInfoOutput {
    pub url: String,
    pub title: String,
    pub ready_state: String,
    #[serde(default)]
    pub frames: Vec<PageFrameInfo>,
    #[serde(default)]
    pub frameworks: Vec<DetectedFramework>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundler: Option<String>,
    #[serde(default)]
    pub scripts: Vec<PageScriptInfo>,
    pub source_maps: PageSourceMapsInfo,
    pub web_vitals: WebVitalsInfo,
}

/// Redacts URLs and tokens in `AgentPageInfoOutput` using `emblem_primitives::redact`.
pub fn redact_page_info_output(mut out: AgentPageInfoOutput) -> AgentPageInfoOutput {
    out.url = emblem_primitives::redact::redact_url(&out.url);
    for f in &mut out.frames {
        f.src = emblem_primitives::redact::redact_url(&f.src);
    }
    for s in &mut out.scripts {
        s.src = s.src.as_deref().map(emblem_primitives::redact::redact_url);
    }
    for m in &mut out.source_maps.detected {
        *m = emblem_primitives::redact::redact_url(m);
    }
    out
}

pub(crate) struct AgentPageInfo;

impl Command for AgentPageInfo {
    const ID: &'static str = "agent.pageInfo";
    const KIND: Kind = Kind::Action;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    const ACCESS: Access = Access::Open;
    type Params = AgentPageInfoParams;
    type Output = AgentPageInfoOutput;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentPageInfoParams>> {
        vec![Example::ok(
            AgentPageInfoParams { id: TabId(1) },
            "inspect frames, frameworks, scripts, source maps, and web vitals for tab 1",
        )]
    }

    fn run(
        ctx: &mut Ctx<'_>,
        p: AgentPageInfoParams,
    ) -> Result<Outcome<AgentPageInfoOutput>, CmdError> {
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let reply = ctx.pending(Wait::AgentPageInfo { tab: tab.id });
        ctx.effect(Effect::Eval {
            tab: tab.id,
            script: AGENT_PAGE_INFO_JS.to_owned(),
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: SNAPSHOT_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}
