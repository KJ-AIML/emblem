//! The updater's commands (F15): the daily check, "Check now", Install, and the engine's own
//! halves. Commands do no I/O: they return events (the updater's state) and effects (fetch the feed,
//! stage the archive), and the app does the work through `emblem-net` (R2) and `emblem-sys-mac`.
//!
//! **Off means nothing runs (R6).** With no feed address or no key in the blueprint
//! (`BrowserState::update.config` is `None`: the build ships both empty until the owner fills
//! them), or an app that is not an installed bundle, `update.start` schedules no timer, and the
//! other commands are refused with "Updates are not set up in this build." Not one request, one
//! timer or one thread.
//!
//! - **`update.start`, INTERNAL.** The app runs it once at launch. With updates on it arms the first
//!   check, 60 s away, as a one-shot `Effect::Timer`; refused if already armed.
//! - **`update.check`, INTERNAL.** What the engine runs when that timer fires (`Wait::UpdateTick`).
//!   It arms the next one first (24 h, one-shot, never a repeating timer: the schedule survives a
//!   failed check), then, unless a check or a download is already out, starts a silent check: nobody
//!   asked, so nobody is told. A silent check that fails leaves the state as it was.
//! - **`update.checkNow {}`, UI** (the Settings button, "Check for Updates…"). The same check,
//!   `Pending` with a 30 s timer on the same reply (`Wait::UpdateFeed`), answered with the state.
//!   Refused while another check or a download is out.
//! - **`update.install {}`, UI** (the Install button). Only when the state is an offer: the archive is
//!   downloaded, verified and staged (`Effect::UpdateStage`), `Pending` with a 20 minute timer on the
//!   same reply (`Wait::UpdateStage`). A second click while it runs is refused.
//! - **`update.finish {reply, silent, outcome}`, INTERNAL.** The engine runs it when the app answers
//!   (`WebEvent::UpdateFeed`, `UpdateStaged`, `UpdateFailed`) or the timer ends the wait. It checks the
//!   feed (`emblem_domain::update::check`: the signature first, then everything else), moves the state
//!   and, with `auto_update` on, starts the staging of an offer at once. A stale answer (a reply the
//!   engine no longer waits on is dropped before it gets here; this also refuses one when nothing is
//!   out, or the state is not the one it answers) is `NotFound`.
//! - **`update.checkForTest`, `update.installForTest`, SCRIPT, test worlds only.** The two presses for
//!   the bench, the same code, refused outside a test world.
//!
//! **Late answers and timers.** Every check and every install has a reply id of its own, and so does
//! its timer (the same one): a timer or an answer for an earlier request finds no wait and changes
//! nothing, so it can never end, or corrupt, a newer one. The state is only changed by `update.finish`
//! for a reply the engine was still waiting on.
//!
//! **Never by itself.** Nothing here restarts the app. A staged update waits for the next launch,
//! which the person starts (`emblem_sys_mac::relaunch`).

use emblem_domain::update::{
    Checked, Offer, UpdateConfig, UpdateFailure, UpdateState, UpdateStep, check,
};
use emblem_domain::{BrowserState, Event};
use emblem_primitives::{DisabledReason, ErrorCode, ReplyId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<UpdateStart>(),
        spec::<UpdateCheck>(),
        spec::<UpdateCheckNow>(),
        spec::<UpdateCheckForTest>(),
        spec::<UpdateInstall>(),
        spec::<UpdateInstallForTest>(),
        spec::<UpdateFinish>(),
    ]
}

/// How long after launch the first check runs.
pub const FIRST_CHECK_MS: u64 = 60_000;
/// How long after a check the next one runs: a day.
pub const CHECK_INTERVAL_MS: u64 = 24 * 60 * 60 * 1_000;
/// How long a check waits for the app (two small requests of 8 s each, and slack).
pub const CHECK_TIMEOUT_MS: u64 = 30_000;
/// How long an install waits for the app. The app's stage job gives up after 15 minutes (its own
/// budget, `updater::STAGE_BUDGET`, over the download's 10); the engine waits 20, a clear margin for
/// what is left to run after the download (verify, a dry-run unpack, `codesign`), so the engine never
/// reports a failure for a stage that then finishes.
pub const INSTALL_TIMEOUT_MS: u64 = 20 * 60 * 1_000;

/// What `update.checkNow` and `update.install` answer with, and `update.finish` (the engine hands the
/// reply what `finish` answered): where the updater is now. `failure` is set when the step that
/// finished failed; the engine then answers the reply with that error, in the fixed sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateReport {
    /// `idle`, `checking`, `upToDate`, `needsNewerMacOs`, `offer`, `downloading`, `staged`, `failed`
    /// (`UpdateState::word`).
    pub state: String,
    /// The version of the offer, the download or the staged build.
    pub version: Option<String>,
    /// The build of the same.
    pub build: Option<u32>,
    /// Set when the step failed: why.
    pub failure: Option<UpdateFailure>,
    /// An update could be installed here (the app's folder can be written: `UpdateRuntime::apply_here`).
    /// `false` means a check may show an offer but Install is refused and nothing is downloaded.
    #[serde(rename = "canInstall")]
    pub can_install: bool,
}

impl UpdateReport {
    fn of(state: &UpdateState, failure: Option<UpdateFailure>, can_install: bool) -> UpdateReport {
        let (version, build) = match state {
            UpdateState::Offer(o) => (Some(o.version.clone()), Some(o.build)),
            UpdateState::Downloading { version, build }
            | UpdateState::Staged { version, build } => (Some(version.clone()), Some(*build)),
            _ => (None, None),
        };
        UpdateReport {
            state: state.word().to_owned(),
            version,
            build,
            failure,
            can_install,
        }
    }
}

/// What `update.start` answers: whether the daily check is scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Started {
    pub scheduled: bool,
}

/// What `update.install` says when there is no offer: a fixed sentence the window shows as it is.
pub const NO_UPDATE_MESSAGE: &str = "There is no update to install.";

fn off_reason() -> DisabledReason {
    DisabledReason {
        code: ErrorCode::Unavailable,
        message: UpdateFailure::Off.sentence(),
    }
}

/// Off when there is no config: no feed, no key, or not an installed bundle.
fn on(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.update.config.is_some() {
        Ok(())
    } else {
        Err(off_reason())
    }
}

fn refused(why: UpdateFailure) -> CmdError {
    CmdError::new(why.code(), why.sentence())
}

/// Arms one one-shot timer of `after_ms` for the schedule (`Wait::UpdateTick`).
fn arm(ctx: &mut Ctx<'_>, after_ms: u64) {
    let reply = ctx.pending(Wait::UpdateTick);
    ctx.effect(Effect::Timer { after_ms, reply });
}

/// Starts a check: the state becomes `Checking` (a silent one leaves it as it is, so a background
/// check never flickers the Settings line; a staged update stays staged), the feed is asked for, and
/// a timer on the same reply ends the wait. `scheduled` is carried through. The reply.
fn begin_check(
    ctx: &mut Ctx<'_>,
    config: &UpdateConfig,
    silent: bool,
    scheduled: bool,
) -> Result<ReplyId, CmdError> {
    let sig_url = config.signature_url().ok_or_else(|| {
        CmdError::new(
            ErrorCode::Internal,
            "the feed's signature address is not a URL",
        )
    })?;
    let current = ctx.state().update.state.clone();
    let state = if silent || matches!(current, UpdateState::Staged { .. }) {
        current
    } else {
        UpdateState::Checking
    };
    let reply = ctx.pending(Wait::UpdateFeed { silent });
    ctx.emit(Event::UpdateChanged {
        state,
        busy: true,
        scheduled,
    });
    ctx.effect(Effect::UpdateFetchFeed {
        reply,
        url: config.feed().clone(),
        sig_url,
    });
    ctx.effect(Effect::Timer {
        after_ms: CHECK_TIMEOUT_MS,
        reply,
    });
    Ok(reply)
}

/// A check the person asked for: `Pending`.
fn check_now(ctx: &mut Ctx<'_>) -> Result<Outcome<UpdateReport>, CmdError> {
    let rt = &ctx.state().update;
    let config = rt
        .config
        .clone()
        .ok_or_else(|| refused(UpdateFailure::Off))?;
    if rt.busy {
        return Err(refused(UpdateFailure::Busy));
    }
    let scheduled = rt.scheduled;
    let reply = begin_check(ctx, &config, false, scheduled)?;
    Ok(Outcome::Pending(reply))
}

/// The install the person asked for: `Pending`.
fn install(ctx: &mut Ctx<'_>) -> Result<Outcome<UpdateReport>, CmdError> {
    let rt = &ctx.state().update;
    if rt.config.is_none() {
        return Err(refused(UpdateFailure::Off));
    }
    if rt.busy {
        return Err(refused(UpdateFailure::Busy));
    }
    // An update could never be swapped in where the app or its folder cannot be written: refuse before
    // anything is downloaded.
    if !rt.apply_here {
        return Err(refused(UpdateFailure::NotWritable));
    }
    let UpdateState::Offer(offer) = &rt.state else {
        return Err(CmdError::new(ErrorCode::Unavailable, NO_UPDATE_MESSAGE));
    };
    let offer = offer.clone();
    let scheduled = rt.scheduled;
    let reply = begin_stage(ctx, offer, false, false, scheduled);
    Ok(Outcome::Pending(reply))
}

/// Starts the download and staging of `offer`: the state is `Downloading`, the app is asked, and a
/// timer on the same reply ends the wait.
fn begin_stage(
    ctx: &mut Ctx<'_>,
    offer: Box<Offer>,
    auto: bool,
    silent: bool,
    scheduled: bool,
) -> ReplyId {
    let build = offer.build;
    let reply = ctx.pending(Wait::UpdateStage { build, silent });
    ctx.emit(Event::UpdateChanged {
        state: UpdateState::Downloading {
            version: offer.version.clone(),
            build,
        },
        busy: true,
        scheduled,
    });
    ctx.effect(Effect::UpdateStage { reply, offer, auto });
    ctx.effect(Effect::Timer {
        after_ms: INSTALL_TIMEOUT_MS,
        reply,
    });
    reply
}

// ---- update.start -----------------------------------------------------------------------------

/// `update.start {}`, INTERNAL: see the module docs.
pub(crate) struct UpdateStart;

impl Command for UpdateStart {
    const ID: &'static str = "update.start";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = NoParams;
    type Output = Started;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "at launch: with a feed and a key, the first check is 60 s away; without them nothing \
             is scheduled (the answer says `scheduled: false`)",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Started>, CmdError> {
        let rt = &ctx.state().update;
        if rt.config.is_none() {
            // Updates are off: no timer, no request, nothing to remember.
            return Ok(Outcome::Ready(Started { scheduled: false }));
        }
        if rt.scheduled {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "the daily check is already scheduled",
            ));
        }
        let (state, busy) = (rt.state.clone(), rt.busy);
        arm(ctx, FIRST_CHECK_MS);
        ctx.emit(Event::UpdateChanged {
            state,
            busy,
            scheduled: true,
        });
        Ok(Outcome::Ready(Started { scheduled: true }))
    }
}

// ---- update.check -----------------------------------------------------------------------------

/// `update.check {}`, INTERNAL: the daily check; see the module docs.
pub(crate) struct UpdateCheck;

impl Command for UpdateCheck {
    const ID: &'static str = "update.check";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = NoParams;
    type Output = UpdateReport;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "the daily timer fired: arm the next one (24 h) and start a silent check; refused \
             (`Unavailable`) when the build has no feed or no key",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<UpdateReport>, CmdError> {
        let rt = &ctx.state().update;
        let config = rt
            .config
            .clone()
            .ok_or_else(|| refused(UpdateFailure::Off))?;
        let (state, busy) = (rt.state.clone(), rt.busy);
        // The next one first: whatever this check does, the schedule goes on.
        arm(ctx, CHECK_INTERVAL_MS);
        if busy {
            // A check or a download is out: today's is skipped, and the schedule is as it was.
            ctx.emit(Event::UpdateChanged {
                state: state.clone(),
                busy,
                scheduled: true,
            });
            return Ok(Outcome::Ready(UpdateReport::of(
                &state,
                None,
                ctx.state().update.apply_here,
            )));
        }
        begin_check(ctx, &config, true, true)?;
        Ok(Outcome::Ready(UpdateReport::of(
            &state,
            None,
            ctx.state().update.apply_here,
        )))
    }
}

// ---- update.checkNow --------------------------------------------------------------------------

/// `update.checkNow {}`, UI: see the module docs.
pub(crate) struct UpdateCheckNow;

impl Command for UpdateCheckNow {
    const ID: &'static str = "update.checkNow";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = UpdateReport;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "Check now: fetch the signed feed; answers later with where the updater is \
             (`upToDate`, `offer`, `needsNewerMacOs`, `failed`, `downloading`); refused \
             (`Unavailable`, \"Updates are not set up in this build.\") when the build has no feed \
             or no key",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<UpdateReport>, CmdError> {
        check_now(ctx)
    }
}

/// `update.checkForTest {}`, SCRIPT, test worlds only: `update.checkNow` for the bench.
pub(crate) struct UpdateCheckForTest;

impl Command for UpdateCheckForTest {
    const ID: &'static str = "update.checkForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = NoParams;
    type Output = UpdateReport;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        // A test world with no feed injected is refused by the command itself, with the same words.
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "`update.checkNow` for the bench: answers later with where the updater is; refused when \
             the test world has no update feed injected",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<UpdateReport>, CmdError> {
        check_now(ctx)
    }
}

// ---- update.install ---------------------------------------------------------------------------

/// `update.install {}`, UI: see the module docs.
pub(crate) struct UpdateInstall;

impl Command for UpdateInstall {
    const ID: &'static str = "update.install";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = UpdateReport;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        on(s)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "Install with no offer (or no feed in the build): nothing to install. With an offer it \
             downloads, verifies and stages the update, answers later with `staged`, and the next \
             launch swaps it in",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<UpdateReport>, CmdError> {
        install(ctx)
    }
}

/// `update.installForTest {}`, SCRIPT, test worlds only: `update.install` for the bench.
pub(crate) struct UpdateInstallForTest;

impl Command for UpdateInstallForTest {
    const ID: &'static str = "update.installForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = NoParams;
    type Output = UpdateReport;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        // A test world with no feed injected is refused by the command itself, with the same words.
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::err(
            NoParams {},
            ErrorCode::Unavailable,
            "`update.install` for the bench: nothing to install without an offer",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<UpdateReport>, CmdError> {
        install(ctx)
    }
}

// ---- update.finish ----------------------------------------------------------------------------

/// How a check or an install ended, as the engine hands it to `update.finish`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Finished {
    /// The app fetched the feed and its signature (text).
    Feed { feed: String, sig: String },
    /// The archive is staged.
    Staged { build: u32 },
    /// The step failed: which half, and the fixed reason (the app's, or `Timeout` when the engine's
    /// own timer ended the wait).
    Failed {
        step: UpdateStep,
        why: UpdateFailure,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinishParams {
    /// The request that is answered (a reply the engine was waiting on).
    pub reply: ReplyId,
    /// The schedule asked, not a person: a failure then leaves the state as it was.
    pub silent: bool,
    pub outcome: Finished,
}

/// `update.finish {reply, silent, outcome}`, INTERNAL: see the module docs.
pub(crate) struct UpdateFinish;

fn stale() -> CmdError {
    CmdError::not_found("no update step is waiting for that answer")
}

/// The state after a step that ended `why`: a check that fails (or any silent one) leaves a staged
/// update and, for a silent one, whatever was shown, as it is.
fn after_failure(
    current: &UpdateState,
    step: UpdateStep,
    why: UpdateFailure,
    silent: bool,
) -> UpdateState {
    match step {
        UpdateStep::Check if silent || matches!(current, UpdateState::Staged { .. }) => {
            current.clone()
        }
        _ => UpdateState::Failed { step, why },
    }
}

impl Command for UpdateFinish {
    const ID: &'static str = "update.finish";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = FinishParams;
    type Output = UpdateReport;

    fn examples() -> Vec<Example<FinishParams>> {
        let params = |outcome| FinishParams {
            reply: ReplyId(1),
            silent: false,
            outcome,
        };
        vec![
            Example::ok(
                params(Finished::Failed {
                    step: UpdateStep::Check,
                    why: UpdateFailure::Offline,
                }),
                "the check that is out failed (no network): the state is `failed`, the answer says why",
            ),
            Example::err(
                params(Finished::Staged { build: 1_001 }),
                ErrorCode::NotFound,
                "nothing is being downloaded (a check is out): a stale answer is dropped",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FinishParams) -> Result<Outcome<UpdateReport>, CmdError> {
        let rt = &ctx.state().update;
        // Only an answer to a step that is out can move the state.
        if !rt.busy {
            return Err(stale());
        }
        let current = rt.state.clone();
        let scheduled = rt.scheduled;
        let downloading = matches!(current, UpdateState::Downloading { .. });
        match p.outcome {
            Finished::Failed { step, why } => {
                if (step == UpdateStep::Download) != downloading {
                    return Err(stale());
                }
                let state = after_failure(&current, step, why, p.silent);
                let report = UpdateReport::of(&state, Some(why), ctx.state().update.apply_here);
                ctx.emit(Event::UpdateChanged {
                    state,
                    busy: false,
                    scheduled,
                });
                Ok(Outcome::Ready(report))
            }
            Finished::Staged { build } => {
                let UpdateState::Downloading {
                    version,
                    build: expected,
                } = current
                else {
                    return Err(stale());
                };
                // The app answered for another build than the one asked: not this update, and the
                // step must not be left busy for ever.
                if build != expected {
                    let why = UpdateFailure::Mismatch;
                    let state = UpdateState::Failed {
                        step: UpdateStep::Download,
                        why,
                    };
                    let report = UpdateReport::of(&state, Some(why), ctx.state().update.apply_here);
                    ctx.emit(Event::UpdateChanged {
                        state,
                        busy: false,
                        scheduled,
                    });
                    return Ok(Outcome::Ready(report));
                }
                let state = UpdateState::Staged { version, build };
                let report = UpdateReport::of(&state, None, ctx.state().update.apply_here);
                ctx.emit(Event::UpdateChanged {
                    state,
                    busy: false,
                    scheduled,
                });
                Ok(Outcome::Ready(report))
            }
            Finished::Feed { feed, sig } => {
                if downloading {
                    return Err(stale());
                }
                let config = rt
                    .config
                    .clone()
                    .ok_or_else(|| refused(UpdateFailure::Off))?;
                let checked = check(
                    feed.as_bytes(),
                    sig.as_bytes(),
                    &config.trust(),
                    &rt.running,
                );
                let next = match checked {
                    Err(e) => {
                        let why = UpdateFailure::from(e);
                        let state = after_failure(&current, UpdateStep::Check, why, p.silent);
                        let report =
                            UpdateReport::of(&state, Some(why), ctx.state().update.apply_here);
                        ctx.emit(Event::UpdateChanged {
                            state,
                            busy: false,
                            scheduled,
                        });
                        return Ok(Outcome::Ready(report));
                    }
                    Ok(next) => next,
                };
                // What a staged update already is: another check that finds the same build, or
                // none, leaves it staged; only a newer build replaces what is shown.
                let staged_build = match &current {
                    UpdateState::Staged { build, .. } => Some(*build),
                    _ => None,
                };
                match next {
                    Checked::Offer(offer) if staged_build.is_none_or(|b| offer.build > b) => {
                        if ctx.state().settings.flags.auto_update && ctx.state().update.apply_here {
                            // The person turned the switch on: stage it without a click, silently.
                            let state = UpdateState::Downloading {
                                version: offer.version.clone(),
                                build: offer.build,
                            };
                            let report =
                                UpdateReport::of(&state, None, ctx.state().update.apply_here);
                            begin_stage(ctx, offer, true, true, scheduled);
                            return Ok(Outcome::Ready(report));
                        }
                        let state = UpdateState::Offer(offer);
                        let report = UpdateReport::of(&state, None, ctx.state().update.apply_here);
                        ctx.emit(Event::UpdateChanged {
                            state,
                            busy: false,
                            scheduled,
                        });
                        Ok(Outcome::Ready(report))
                    }
                    other => {
                        let state = match (other, staged_build) {
                            (_, Some(_)) => current,
                            (Checked::NeedsNewerMacOs { min_os }, None) => {
                                UpdateState::NeedsNewerMacOs { min_os }
                            }
                            (_, None) => UpdateState::UpToDate,
                        };
                        let report = UpdateReport::of(&state, None, ctx.state().update.apply_here);
                        ctx.emit(Event::UpdateChanged {
                            state,
                            busy: false,
                            scheduled,
                        });
                        Ok(Outcome::Ready(report))
                    }
                }
            }
        }
    }
}
