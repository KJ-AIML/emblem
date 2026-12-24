//! Downloads (F8): what the web engine reports about a download, and the downloads page's
//! buttons.
//!
//! - `on_event` (from `tab.webEvent`): `DownloadStarted` lists the download (`Event::
//!   DownloadStarted`, with the tab's persistence: a private tab's is never written, R4, and a
//!   download of a tab the state does not know is taken as private); `DownloadProgress`,
//!   `DownloadFinished` and `DownloadFailed` change its row. A failure the engine itself caused
//!   (a cancel, a pause that kept its resume data) changes nothing.
//! - `download.pause`, `download.resume`, `download.cancel` (UI): the web engine does it
//!   (`PauseDownload`, `ResumeDownload`, `CancelDownload`; the resume data stays in its memory)
//!   and the row says so at once. A download whose server cannot send the rest later
//!   (`DownloadStarted {no_pause}`) is never paused: a pause would only end it.
//! - `DownloadHeld` marks a row the web engine will not finish by itself (`DownloadEntry::held`).
//!   Emblem never answers for the person: `download.keep {id}` (UI) goes to its tab and shows the
//!   web engine's own question there (`AskToKeep`); where that can't be shown,
//!   `download.openInEdge {id}` (UI) hands the address to Microsoft Edge. `download.cancel` deletes
//!   the file. No agent and no script may do any of it.
//! - `download.reveal {id}` (UI): `Effect::RevealInFinder`.
//! - `download.remove {id}` (UI): the row goes (a live download is cancelled first); the file
//!   stays. `download.clear {}` (UI): every row that is over goes; no file is ever deleted.
//! - `download.startForTest {id, url}` (SCRIPT, test worlds): `Effect::StartDownload` on the tab
//!   `id`'s view.
//!
//! Progress is read only while the downloads page is on screen: the engine sends
//! `Effect::WatchDownloads` itself when that changes (`Engine`).

use emblem_domain::downloads::Held;
use emblem_domain::{DownloadEntry, DownloadState, Event};
use emblem_primitives::{DisabledReason, DownloadId, ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, target, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces,
    WebEvent, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<DownloadPause>(),
        spec::<DownloadResume>(),
        spec::<DownloadCancel>(),
        spec::<DownloadKeep>(),
        spec::<DownloadOpenInEdge>(),
        spec::<DownloadReveal>(),
        spec::<DownloadRemove>(),
        spec::<DownloadClear>(),
        spec::<DownloadStartForTest>(),
    ]
}

/// The longest address kept with a row (bytes); a longer one is dropped (`from: None`).
const MAX_FROM_BYTES: usize = 8 * 1024;
/// The longest name kept with a row (bytes).
const MAX_NAME_BYTES: usize = 1024;
/// The longest path kept with a row (bytes).
const MAX_PATH_BYTES: usize = 4 * 1024;

/// `s` cut to at most `max` bytes, on a character boundary.
fn cut(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    s.get(..end).unwrap_or_default().to_owned()
}

/// Is `e` a download event? Then `on_event` takes it.
pub(super) fn is_download_event(e: &WebEvent) -> bool {
    matches!(
        e,
        WebEvent::DownloadStarted { .. }
            | WebEvent::DownloadProgress { .. }
            | WebEvent::DownloadHeld { .. }
            | WebEvent::DownloadFinished { .. }
            | WebEvent::DownloadFailed { .. }
    )
}

/// A download event from the web engine (see the module docs).
pub(super) fn on_event(ctx: &mut Ctx<'_>, e: WebEvent) {
    let downloads = &ctx.state().downloads;
    match e {
        WebEvent::DownloadStarted {
            tab,
            id,
            url,
            name,
            path,
            no_pause,
        } => {
            if downloads.entries.contains_key(&id) {
                return;
            }
            // A tab that is not there (closed, or a pending view's): private, to be safe.
            let private = ctx.state().find_tab(tab).is_none_or(|t| t.private);
            // A row stays well inside the store's 64 KiB: a long address is not kept, a long
            // name or path is cut.
            let from = url
                .and_then(|u| SiteUrl::parse(&u.display_without_credentials()).ok())
                .filter(|u| u.as_str().len() <= MAX_FROM_BYTES);
            let name = cut(&name, MAX_NAME_BYTES);
            let path = cut(&path, MAX_PATH_BYTES);
            ctx.emit(Event::DownloadStarted {
                tab,
                id,
                entry: DownloadEntry {
                    name,
                    from,
                    path,
                    at: ctx.now(),
                    state: DownloadState::Running,
                    done: 0,
                    total: None,
                    private,
                    no_pause,
                    held: None,
                },
            });
        }
        WebEvent::DownloadProgress { id, done, total } => {
            if let Some(d) = downloads.entries.get(&id)
                && d.state == DownloadState::Running
                && (d.done, d.total) != (done, total)
            {
                ctx.emit(Event::DownloadProgress { id, done, total });
            }
        }
        WebEvent::DownloadHeld { id, tab } => {
            let held = Held { tab };
            if downloads
                .entries
                .get(&id)
                .is_some_and(|d| d.state == DownloadState::Running && d.held != Some(held))
            {
                ctx.emit(Event::DownloadHeld { id, held });
            }
        }
        WebEvent::DownloadFinished { id } => {
            if downloads
                .entries
                .get(&id)
                .is_some_and(|d| d.state.is_live())
            {
                ctx.emit(Event::DownloadChanged {
                    id,
                    state: DownloadState::Finished,
                });
            }
        }
        WebEvent::DownloadFailed { id, resumable } => {
            let Some(d) = downloads.entries.get(&id) else {
                return;
            };
            let ours = match d.state {
                DownloadState::Cancelled | DownloadState::Finished => true,
                // The pause kept its resume data: that is the pause, not a failure.
                DownloadState::Paused => resumable,
                DownloadState::Running | DownloadState::Failed { .. } => false,
            };
            if !ours && d.state != (DownloadState::Failed { resumable }) {
                ctx.emit(Event::DownloadChanged {
                    id,
                    state: DownloadState::Failed { resumable },
                });
            }
        }
        _ => {}
    }
}

/// `{ id }`: one download.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OneDownload {
    pub id: DownloadId,
}

/// The row `id`, or `NotFound`.
fn row<'a>(ctx: &Ctx<'a>, id: DownloadId) -> Result<&'a DownloadEntry, CmdError> {
    ctx.state()
        .downloads
        .entries
        .get(&id)
        .ok_or_else(|| CmdError::not_found(format!("no download {}", id.0)))
}

fn wrong_state(id: DownloadId, d: &DownloadEntry, what: &str) -> CmdError {
    CmdError::new(
        ErrorCode::Unavailable,
        format!(
            "download {} is {}: it cannot be {what}",
            id.0,
            d.state.name()
        ),
    )
}

fn one_examples(note: &'static str) -> Vec<Example<OneDownload>> {
    vec![
        Example::ok(OneDownload { id: DownloadId(1) }, note),
        Example::err(
            OneDownload {
                id: DownloadId(999),
            },
            ErrorCode::NotFound,
            "no such download",
        ),
    ]
}

/// `download.pause {id}`, UI: a running download pauses (`PauseDownload`; its resume data stays
/// in the web engine's memory). `Unavailable` when it is not running, or when its server did not
/// say it can send the rest later (`DownloadEntry::no_pause`): WebKit would keep no resume data,
/// and the pause would end the download as a failure.
pub(crate) struct DownloadPause;

impl Command for DownloadPause {
    const ID: &'static str = "download.pause";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("pause download 1")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        let d = row(ctx, p.id)?;
        if d.state != DownloadState::Running || d.held.is_some() {
            return Err(wrong_state(p.id, d, "paused"));
        }
        if d.no_pause {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                format!(
                    "download {} can't be paused: its server doesn't allow it",
                    p.id.0
                ),
            ));
        }
        ctx.effect(Effect::PauseDownload { id: p.id });
        ctx.emit(Event::DownloadChanged {
            id: p.id,
            state: DownloadState::Paused,
        });
        Ok(Outcome::Ready(()))
    }
}

/// `download.resume {id}`, UI: a paused download, or one that failed with resume data, goes on
/// (`ResumeDownload`). `Unavailable` for any other.
pub(crate) struct DownloadResume;

impl Command for DownloadResume {
    const ID: &'static str = "download.resume";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("resume download 1")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        let d = row(ctx, p.id)?;
        if !matches!(
            d.state,
            DownloadState::Paused | DownloadState::Failed { resumable: true }
        ) {
            return Err(wrong_state(p.id, d, "resumed"));
        }
        ctx.effect(Effect::ResumeDownload { id: p.id });
        ctx.emit(Event::DownloadChanged {
            id: p.id,
            state: DownloadState::Running,
        });
        Ok(Outcome::Ready(()))
    }
}

/// `download.cancel {id}`, UI: a running or paused download stops for good (`CancelDownload`).
/// `Unavailable` for one that is over.
pub(crate) struct DownloadCancel;

impl Command for DownloadCancel {
    const ID: &'static str = "download.cancel";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("cancel download 1")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        let d = row(ctx, p.id)?;
        let is_live = d.state.is_live();
        if !is_live {
            return Err(wrong_state(p.id, d, "cancelled"));
        }
        ctx.effect(Effect::CancelDownload { id: p.id });
        ctx.emit(Event::DownloadChanged {
            id: p.id,
            state: DownloadState::Cancelled,
        });
        Ok(Outcome::Ready(()))
    }
}

/// `download.keep {id}`, UI: the web engine asks the person about the file it holds
/// (`DownloadEntry::held`), in the tab the download came from, which comes to the front
/// (`AskToKeep`). The row says Done when the web engine reports it finished. `Unavailable` for a
/// download that is not held, or whose question can't be shown (`BrowserState::asks_in`).
pub(crate) struct DownloadKeep;

impl Command for DownloadKeep {
    const ID: &'static str = "download.keep";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("ask about download 1, which Windows does not recognise")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        let state = ctx.state();
        let d = row(ctx, p.id)?;
        let Some(tab) = state
            .asks_in(d)
            .filter(|_| d.state == DownloadState::Running)
        else {
            return Err(wrong_state(p.id, d, "kept"));
        };
        match (state.strip.get(tab), state.space_holding(tab)) {
            (Some(t), _) => super::select_and_wake(ctx, t),
            (None, Some(space)) => {
                super::spaces::enter_at(ctx, space, super::spaces::Pick::Tab(tab))
            }
            (None, None) => return Err(wrong_state(p.id, d, "kept")),
        }
        ctx.effect(Effect::AskToKeep { id: p.id, tab });
        Ok(Outcome::Ready(()))
    }
}

/// `download.openInEdge {id}`, UI: Microsoft Edge opens the address of a held download, and asks
/// about it itself. The held file here stays until it is deleted or Emblem closes.
pub(crate) struct DownloadOpenInEdge;

impl Command for DownloadOpenInEdge {
    const ID: &'static str = "download.openInEdge";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("open the address of download 1, which Windows holds, in Microsoft Edge")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        let d = row(ctx, p.id)?;
        let url = d
            .edge_address()
            .ok_or_else(|| wrong_state(p.id, d, "opened in Edge"))?;
        ctx.effect(Effect::OpenExternal {
            url,
            confirmed: true,
        });
        Ok(Outcome::Ready(()))
    }
}

/// `download.reveal {id}`, UI: the file in the Finder (`RevealInFinder`).
pub(crate) struct DownloadReveal;

impl Command for DownloadReveal {
    const ID: &'static str = "download.reveal";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("show download 1 in the Finder")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        let path = row(ctx, p.id)?.path.clone();
        ctx.effect(Effect::RevealInFinder { path });
        Ok(Outcome::Ready(()))
    }
}

/// `download.remove {id}`, UI: the row leaves the list. A live download is cancelled first (its
/// partial file goes, as with `download.cancel`); a failed one's resume data is dropped. A
/// finished file stays.
pub(crate) struct DownloadRemove;

impl Command for DownloadRemove {
    const ID: &'static str = "download.remove";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneDownload;
    type Output = ();

    fn examples() -> Vec<Example<OneDownload>> {
        one_examples("remove download 1 from the list")
    }

    fn run(ctx: &mut Ctx<'_>, p: OneDownload) -> Result<Outcome<()>, CmdError> {
        // A live download stops; one that kept resume data lets it go.
        let state = row(ctx, p.id)?.state;
        if state.is_live() || state == (DownloadState::Failed { resumable: true }) {
            ctx.effect(Effect::CancelDownload { id: p.id });
        }
        ctx.emit(Event::DownloadRemoved { id: p.id });
        Ok(Outcome::Ready(()))
    }
}

/// What `download.clear` answers.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Cleared {
    /// How many rows left the list.
    pub removed: usize,
}

/// `download.clear {}`, UI: "Clear list": every row that is over (finished, failed, cancelled)
/// leaves the list. Running and paused ones stay; no file is deleted.
pub(crate) struct DownloadClear;

impl Command for DownloadClear {
    const ID: &'static str = "download.clear";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = Cleared;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "clear the finished rows")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Cleared>, CmdError> {
        let over: Vec<DownloadId> = ctx
            .state()
            .downloads
            .entries
            .iter()
            .filter(|(_, d)| !d.state.is_live())
            .map(|(id, _)| *id)
            .collect();
        for id in &over {
            ctx.emit(Event::DownloadRemoved { id: *id });
        }
        Ok(Outcome::Ready(Cleared {
            removed: over.len(),
        }))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartParams {
    /// The tab whose view downloads.
    pub id: TabId,
    /// What it downloads.
    pub url: SiteUrl,
}

/// `download.startForTest {id, url}`, SCRIPT, test worlds only: the tab `id`'s view downloads
/// `url` (`Effect::StartDownload`), so the bench can check a download end to end. The download
/// is reported as any other (`WebEvent::DownloadStarted`). `Unavailable` for a tab without a
/// view.
pub(crate) struct DownloadStartForTest;

impl Command for DownloadStartForTest {
    const ID: &'static str = "download.startForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = StartParams;
    type Output = ();

    fn available(s: &emblem_domain::BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<StartParams>> {
        let url = SiteUrl::parse("http://127.0.0.1:8000/file.bin").ok();
        url.map(|url| {
            vec![Example::ok(
                StartParams { id: TabId(1), url },
                "tab 1 downloads a file (test worlds)",
            )]
        })
        .unwrap_or_default()
    }

    fn run(ctx: &mut Ctx<'_>, p: StartParams) -> Result<Outcome<()>, CmdError> {
        let tab = super::tab::require_view(target(ctx, Some(p.id))?)?;
        ctx.effect(Effect::StartDownload {
            tab: tab.id,
            url: p.url,
        });
        Ok(Outcome::Ready(()))
    }
}
