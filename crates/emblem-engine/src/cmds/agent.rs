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

/// The ported Playwright ARIA role/name and snapshot script (Apache-2.0).
const AGENT_SNAPSHOT_JS: &str = include_str!("agent_snapshot.js");

/// Isolated-world JS action dispatcher for `agent.act` (ADR-009 Slice 1c).
const AGENT_ACT_JS: &str = include_str!("agent_act.js");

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
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "agent.snapshot is not supported by this engine",
            ));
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
                    "agent.snapshot frames are not supported by this engine",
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
    pub is_trusted: bool,
    pub snapshot_id: String,
    pub diff: String,
    pub changed: bool,
    pub navigated: bool,
    pub dialog_opened: bool,
}

/// Raw JSON returned by `agent_act.js`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawActResult {
    pub summary: String,
    pub is_trusted: bool,
    pub navigated: bool,
}

/// Builds the isolated-world JavaScript invocation for `agent.act`.
/// Arguments are serialized as JSON data, never hand-spliced into code.
pub fn agent_act_script(
    ref_id: &str,
    action: AgentAction,
    value: Option<&str>,
    keys: Option<&str>,
    checked: Option<bool>,
) -> String {
    let opts = serde_json::json!({
        "refId": ref_id,
        "action": action,
        "value": value,
        "keys": keys,
        "checked": checked,
    });
    format!("({AGENT_ACT_JS})({opts})")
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
pub fn format_agent_act_result(summary: &str, is_trusted: bool, navigated: bool) -> String {
    serde_json::json!({
        "summary": summary,
        "is_trusted": is_trusted,
        "navigated": navigated,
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
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "agent.act is not supported by this engine",
            ));
        }
        if !is_valid_ref(&p.ref_id) {
            return Err(CmdError::bad_params(
                "ref_id must be e<N> or f<M>:e<N> (a ref from snapshot)",
            ));
        }
        if p.ref_id.contains(':') && !caps.agent_frames {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "cross-frame agent.act is not supported by this engine",
            ));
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
