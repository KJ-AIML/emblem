//! `page.*` and `tab.wait`: what a script reads of a page, and waits for. Their answers depend on
//! the web engine, so each returns `Outcome::Pending` and the engine resolves the reply when the
//! page answers (`WebEvent::EvalResult`, `ScreenshotDone`, `LoadFinished`).
//!
//! **Every wait has a timeout.** The command registers the reply with one `Wait` and puts a
//! `Effect::Timer` on the same reply id; the first answer wins and the other is ignored (the
//! engine forgets a reply once it is resolved). A timer that fires first resolves the reply with
//! `ErrorCode::Timeout`. A tab that is closed or whose page crashes fails its waits at once
//! (`NotFound`, `WebEngine`).
//!
//! A tab without a web view has no page to read: `page.text` and `page.screenshot` are
//! `Unavailable` at once and send nothing. R4: like `window.probe`, they act on a private tab only
//! in a test world; on a real one it is `NotFound`, so a script cannot read a private page or
//! learn that one is open.

use std::path::{Component, Path, PathBuf};

use emblem_domain::Tab;
use emblem_primitives::{ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::OneTab;
use super::tab::require_view;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<PageText>(),
        spec::<PageScreenshot>(),
        spec::<TabWait>(),
    ]
}

/// How long `page.text` and `page.screenshot` wait for the page before they give up.
const PAGE_TIMEOUT_MS: u64 = 10_000;

/// The longest `tab.wait` may be asked to wait: ten minutes. A wait that could last for ever has
/// no timeout.
const MAX_WAIT_MS: u64 = 600_000;

/// What `page.text` runs in the page's isolated world.
const PAGE_TEXT_SCRIPT: &str = "document.body ? document.body.innerText : ''";

/// The tab `id` names, as a script may see it: a private tab does not exist for a script outside a
/// test world (R4, as in `window.probe`).
fn script_tab<'a>(ctx: &Ctx<'a>, id: TabId) -> Result<&'a Tab, CmdError> {
    ctx.state()
        .strip
        .get(id)
        .filter(|t| !t.private || ctx.state().world_is_test)
        .ok_or_else(|| CmdError::not_found(format!("no tab {}", id.0)))
}

// ---- page.text --------------------------------------------------------------------------------

/// `page.text {id}`, SCRIPT: the text of the page (`document.body.innerText`, run in the isolated
/// world, so the page cannot see or change the script). Answers a string, later; `Timeout` after
/// 10 s. `Unavailable` for a tab with no view.
pub(crate) struct PageText;

impl Command for PageText {
    const ID: &'static str = "page.text";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = OneTab;
    type Output = String;

    fn examples() -> Vec<Example<OneTab>> {
        vec![
            Example::ok(OneTab { id: TabId(1) }, "the text of tab 1"),
            Example::err(
                OneTab { id: TabId(2) },
                ErrorCode::Unavailable,
                "no view yet",
            ),
            Example::err(OneTab { id: TabId(99) }, ErrorCode::NotFound, "no such tab"),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<String>, CmdError> {
        let tab = require_view(script_tab(ctx, p.id)?)?;
        let reply = ctx.pending(Wait::Eval(tab.id));
        ctx.effect(Effect::Eval {
            tab: tab.id,
            script: PAGE_TEXT_SCRIPT.to_owned(),
            reply,
        });
        ctx.effect(Effect::Timer {
            after_ms: PAGE_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- page.screenshot --------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScreenshotParams {
    pub id: TabId,
    /// Where to write the picture: an absolute path without `..`.
    pub path: String,
}

/// An absolute path with no `..` and no NUL: where the app may be asked to write a picture. (The
/// path is the caller's, so it is only checked for a shape that means one thing.)
fn screenshot_path(path: &str) -> Result<PathBuf, CmdError> {
    let p = Path::new(path);
    if path.is_empty() || path.contains('\0') || !p.is_absolute() {
        return Err(CmdError::bad_params("path must be an absolute file path"));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(CmdError::bad_params("path must not contain `..`"));
    }
    Ok(p.to_path_buf())
}

/// `page.screenshot {id, path}`, SCRIPT: writes a picture of the page to `path`. Answers `null`,
/// later, when the file is written; `WebEngine` if it could not be, `Timeout` after 10 s.
/// `Unavailable` for a tab with no view.
///
/// The reply waits as `Wait::Eval(tab)`, like `page.text`: the engine already answers it from
/// `WebEvent::ScreenshotDone` and fails it when the tab closes or crashes, so it needs no wait of
/// its own.
pub(crate) struct PageScreenshot;

impl Command for PageScreenshot {
    const ID: &'static str = "page.screenshot";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = ScreenshotParams;
    type Output = ();

    fn examples() -> Vec<Example<ScreenshotParams>> {
        vec![
            Example::ok(
                ScreenshotParams {
                    id: TabId(1),
                    path: "/tmp/emblem-shot.png".to_owned(),
                },
                "a picture of tab 1",
            ),
            Example::err(
                ScreenshotParams {
                    id: TabId(1),
                    path: "shot.png".to_owned(),
                },
                ErrorCode::BadParams,
                "the path is not absolute",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ScreenshotParams) -> Result<Outcome<()>, CmdError> {
        let path = screenshot_path(&p.path)?;
        let tab = require_view(script_tab(ctx, p.id)?)?;
        let reply = ctx.pending(Wait::Eval(tab.id));
        ctx.effect(Effect::Screenshot {
            tab: tab.id,
            path,
            reply,
        });
        ctx.effect(Effect::Timer {
            after_ms: PAGE_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- tab.wait ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitParams {
    pub id: TabId,
    /// How long to wait, from 1 ms to 600 000 ms (ten minutes).
    pub timeout_ms: u64,
}

/// `tab.wait {id, timeout_ms}`, SCRIPT: answers `null`, later, when the tab finishes loading
/// (`WebEvent::LoadFinished`); `Timeout` after `timeout_ms`. A tab that is closed while waited
/// for is `NotFound`, and one whose page crashes `WebEngine`. A tab with no view yet may be waited
/// for: it loads when it is selected. It does not look back: a load that finished before the call
/// is not seen, so call it before the navigation that is waited for has had time to end.
pub(crate) struct TabWait;

impl Command for TabWait {
    const ID: &'static str = "tab.wait";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = WaitParams;
    type Output = ();

    fn examples() -> Vec<Example<WaitParams>> {
        vec![
            Example::ok(
                WaitParams {
                    id: TabId(1),
                    timeout_ms: 5_000,
                },
                "wait up to 5 s for tab 1 to load",
            ),
            Example::err(
                WaitParams {
                    id: TabId(1),
                    timeout_ms: 0,
                },
                ErrorCode::BadParams,
                "a wait needs a timeout",
            ),
            Example::err(
                WaitParams {
                    id: TabId(99),
                    timeout_ms: 5_000,
                },
                ErrorCode::NotFound,
                "no such tab",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: WaitParams) -> Result<Outcome<()>, CmdError> {
        if p.timeout_ms == 0 || p.timeout_ms > MAX_WAIT_MS {
            return Err(CmdError::bad_params(format!(
                "timeout_ms must be between 1 and {MAX_WAIT_MS}"
            )));
        }
        let tab = script_tab(ctx, p.id)?;
        let reply = ctx.pending(Wait::Loaded(tab.id));
        ctx.effect(Effect::Timer {
            after_ms: p.timeout_ms,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}
