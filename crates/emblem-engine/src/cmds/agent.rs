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

use emblem_domain::BrowserState;
use emblem_primitives::{DisabledReason, ErrorCode, TabId};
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
/// a test world (ADR-009 decision 1).
pub const AGENT_TEST_WORLD_ONLY: &str = "agent commands work only in a test world (ADR-009)";

/// Message returned when a ref is no longer valid in the current document (ADR-009 decision 2).
pub const STALE_REF_MESSAGE: &str = "stale-ref: take a new snapshot";

/// Default character budget for `agent.snapshot`.
pub const DEFAULT_SNAPSHOT_CHARS: usize = 20_000;

/// Maximum character budget for `agent.snapshot`.
pub const MAX_SNAPSHOT_CHARS: usize = 100_000;

/// How long `agent.snapshot` waits for the isolated-world script before timing out.
pub const SNAPSHOT_TIMEOUT_MS: u64 = 10_000;

/// Maximum UTF-16 units accepted from `Effect::Eval` for `agent.snapshot` (R1 backstop).
pub const MAX_SNAPSHOT_EVAL_UNITS: usize = 1 << 18;

/// The ported Playwright ARIA role/name and snapshot script (Apache-2.0).
const AGENT_SNAPSHOT_JS: &str = include_str!("agent_snapshot.js");

fn agent_test_world_only(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.world_is_test {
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
        spec::<AgentSnapshot>(),
        spec::<AgentAct>(),
        spec::<AgentFillForm>(),
        spec::<AgentWaitFor>(),
        spec::<AgentHandleDialog>(),
        spec::<AgentFindRefs>(),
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

// ---- Phase 1 skeletons (answer Unavailable: "not built yet") ----------------------------------

fn not_built_yet() -> CmdError {
    CmdError::new(ErrorCode::Unavailable, NOT_BUILT_YET)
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

/// Validates a ref identifier (`e<N>`, 1..=9 digits).
pub fn is_valid_ref(ref_id: &str) -> bool {
    let Some(digits) = ref_id.strip_prefix('e') else {
        return false;
    };
    !digits.is_empty()
        && digits.len() <= 9
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits != "0"
}

/// Builds the isolated-world JavaScript invocation for `agent.snapshot`.
/// Arguments are serialized as JSON data, never hand-spliced into code.
pub fn agent_snapshot_script(mode: SnapshotMode, ref_id: Option<&str>, max_chars: usize) -> String {
    let opts = serde_json::json!({
        "mode": mode,
        "refId": ref_id,
        "maxChars": max_chars,
    });
    format!("({AGENT_SNAPSHOT_JS})({opts})")
}

/// Parses and validates the JSON string returned by `agent_snapshot_script` in the isolated world.
pub(crate) fn agent_snapshot_answer(
    raw: &str,
    max_chars: usize,
) -> Result<serde_json::Value, EngineError> {
    #[derive(Deserialize)]
    struct ScriptError {
        error: String,
    }
    if let Ok(err) = serde_json::from_str::<ScriptError>(raw) {
        if err.error.starts_with("stale-ref:") {
            return Err(EngineError::new(ErrorCode::NotFound, STALE_REF_MESSAGE));
        }
        return Err(EngineError::new(ErrorCode::WebEngine, err.error));
    }
    let mut out: AgentSnapshotOutput = serde_json::from_str(raw).map_err(|e| {
        EngineError::new(
            ErrorCode::WebEngine,
            format!("malformed agent.snapshot payload: {e}"),
        )
    })?;
    // Host-side backstop if the script's tree exceeds max_chars without setting truncated.
    if !out.truncated && out.tree.chars().count() > max_chars {
        let cut: String = out.tree.chars().take(max_chars).collect();
        out.tree = format!(
            "{cut}\n... [truncated at {max_chars} chars; pass ref_id or a higher max_chars to inspect more]"
        );
        out.truncated = true;
    }
    serde_json::to_value(out)
        .map_err(|e| EngineError::new(ErrorCode::Internal, format!("snapshot answer: {e}")))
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
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "agent.snapshot is not supported by this engine",
            ));
        }
        if p.frame.is_some() || p.since.is_some() {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "frames and snapshot diffs land in Slice 1b",
            ));
        }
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
                "ref_id must be e<N> (a positive integer ref from snapshot)",
            ));
        }
        let tab = target(ctx, Some(p.id))?;
        require_view(tab)?;
        let mode = p.mode.unwrap_or_default();
        let reply = ctx.pending(Wait::AgentSnapshot {
            tab: tab.id,
            max_chars,
        });
        ctx.effect(Effect::Eval {
            tab: tab.id,
            script: agent_snapshot_script(mode, p.ref_id.as_deref(), max_chars),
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

/// Parameters for `agent.act` (implemented in Slices 1c, 1d, 1g).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentActParams {
    id: TabId,
    ref_id: String,
    action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keys: Option<String>,
}

struct AgentAct;

impl Command for AgentAct {
    const ID: &'static str = "agent.act";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentActParams;
    type Output = serde_json::Value;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentActParams>> {
        vec![Example::err(
            AgentActParams {
                id: TabId(1),
                ref_id: "e1".to_owned(),
                action: "click".to_owned(),
                value: None,
                keys: None,
            },
            ErrorCode::Unavailable,
            "skeleton until Slice 1c lands",
        )]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: AgentActParams) -> Result<Outcome<serde_json::Value>, CmdError> {
        Err(not_built_yet())
    }
}

/// One field entry for `agent.fillForm`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentFormField {
    ref_id: String,
    value: String,
}

/// Parameters for `agent.fillForm` (implemented in Slices 1e, 1g).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentFillFormParams {
    id: TabId,
    fields: Vec<AgentFormField>,
}

struct AgentFillForm;

impl Command for AgentFillForm {
    const ID: &'static str = "agent.fillForm";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentFillFormParams;
    type Output = serde_json::Value;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentFillFormParams>> {
        vec![Example::err(
            AgentFillFormParams {
                id: TabId(1),
                fields: vec![AgentFormField {
                    ref_id: "e1".to_owned(),
                    value: "hello".to_owned(),
                }],
            },
            ErrorCode::Unavailable,
            "skeleton until Slice 1e lands",
        )]
    }

    fn run(
        _ctx: &mut Ctx<'_>,
        _p: AgentFillFormParams,
    ) -> Result<Outcome<serde_json::Value>, CmdError> {
        Err(not_built_yet())
    }
}

/// Parameters for `agent.waitFor` (implemented in Slices 1e, 1g).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentWaitForParams {
    id: TabId,
    condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
}

struct AgentWaitFor;

impl Command for AgentWaitFor {
    const ID: &'static str = "agent.waitFor";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentWaitForParams;
    type Output = serde_json::Value;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentWaitForParams>> {
        vec![Example::err(
            AgentWaitForParams {
                id: TabId(1),
                condition: "load".to_owned(),
                value: None,
                timeout_ms: Some(5_000),
            },
            ErrorCode::Unavailable,
            "skeleton until Slice 1e lands",
        )]
    }

    fn run(
        _ctx: &mut Ctx<'_>,
        _p: AgentWaitForParams,
    ) -> Result<Outcome<serde_json::Value>, CmdError> {
        Err(not_built_yet())
    }
}

/// Parameters for `agent.handleDialog` (implemented in Slices 1e, 1g).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentHandleDialogParams {
    id: TabId,
    accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

struct AgentHandleDialog;

impl Command for AgentHandleDialog {
    const ID: &'static str = "agent.handleDialog";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentHandleDialogParams;
    type Output = serde_json::Value;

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
            ErrorCode::Unavailable,
            "skeleton until Slice 1e lands",
        )]
    }

    fn run(
        _ctx: &mut Ctx<'_>,
        _p: AgentHandleDialogParams,
    ) -> Result<Outcome<serde_json::Value>, CmdError> {
        Err(not_built_yet())
    }
}

/// Parameters for `agent.findRefs` (implemented in Slices 1e, 1g).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentFindRefsParams {
    id: TabId,
    query: String,
}

struct AgentFindRefs;

impl Command for AgentFindRefs {
    const ID: &'static str = "agent.findRefs";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AgentFindRefsParams;
    type Output = serde_json::Value;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        agent_test_world_only(s)
    }

    fn examples() -> Vec<Example<AgentFindRefsParams>> {
        vec![Example::err(
            AgentFindRefsParams {
                id: TabId(1),
                query: "submit".to_owned(),
            },
            ErrorCode::Unavailable,
            "skeleton until Slice 1e lands",
        )]
    }

    fn run(
        _ctx: &mut Ctx<'_>,
        _p: AgentFindRefsParams,
    ) -> Result<Outcome<serde_json::Value>, CmdError> {
        Err(not_built_yet())
    }
}
