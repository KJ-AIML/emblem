//! Dialogs held per tab (`emblem_domain::dialogs`): a page's `alert`, `confirm` and `prompt`, a
//! sign-in, a certificate warning, and "open this app?".
//!
//! - `WebEvent::Dialog` (from `tab.webEvent`, `on_dialog`): the dialog waits on its tab
//!   (`Event::DialogQueued`). Only the selected tab's first dialog is shown
//!   (`BrowserState::shown_dialog`), so a background tab's waits until it is selected, and one of
//!   a space that is not on screen until the person goes there. Answered
//!   at once with a cancel (`Effect::AnswerDialog`), and not queued: a dialog of a tab that is not
//!   there or shows an internal page, and one past `dialogs::DIALOG_CAP` (a page that calls
//!   `alert` in a loop never grows the queue past it). A certificate error for a site the person
//!   let through this run (`BrowserState::cert_bypass`) is accepted at once.
//! - `queue_external`: a link for another app that is not `mailto:` or `tel:`, after a gesture
//!   (`popup::on_external`), waits as `DialogKind::External` under an id of the engine's own
//!   (`IdGen::next_dialog`).
//! - `drop_dialogs`: a tab's queue goes when the engine takes the tab off its page (it closes,
//!   navigates, reloads, moves in its history, crashes, shows an internal page): every dialog a
//!   page waits on is answered with a cancel, so none waits for ever, even when the load never
//!   commits. (The web engine also answers on its own at a commit, a crash and a view's end; an
//!   answer to an id it no longer holds does nothing, so each is answered exactly once.)
//! - `dialog.answer {id, answer}`, UI only: the person's answer (`answer`). `dialog.answerForTest`
//!   is the same for a script, in a test world only: a script on a real world can see what
//!   waits (`window.probe` lists the kinds) but never answer it.
//!
//! What an answer does (`answer`): the dialog leaves its queue (`DialogClosed`); a page's dialog
//! gets `AnswerDialog`; `Download` with `Accept` also lets the site download without asking for
//! the run, in tabs of the same privacy (`DownloadSiteAllowed`); `External` with `Accept` is
//! `OpenExternal {confirmed: true}`; `Permission` (camera, microphone, #80) with `Accept` lets the
//! site use them from then on (`CaptureSiteAllowed`, `let_site_capture`); `CertError` with
//! `Accept` (**Visit anyway**) also lets the
//! site through for the run, in tabs of the same privacy only (`CertBypassed`, never written), and
//! accepts the other certificate errors of that site that wait in such tabs. The password of a
//! sign-in goes from the params to the effect only (`Secret`): never into an event, the state or a
//! log.

use emblem_domain::dialogs::{self, Capture, Device, Dialog, DialogAnswer, DialogKind};
use emblem_domain::{BrowserState, Event, ExternalUrl, Life, Tab, popups};
use emblem_primitives::{DialogId, DisabledReason, ErrorCode, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::test_world_only;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<DialogAnswerCmd>(), spec::<DialogAnswerForTest>()]
}

/// `WebEvent::Dialog` (see the module docs).
pub(super) fn on_dialog(
    ctx: &mut Ctx<'_>,
    tab: TabId,
    id: DialogId,
    kind: DialogKind,
    origin: SiteUrl,
) {
    // The web engine never sends the engine's own kind; nothing would wait on its answer.
    if !kind.from_page() {
        return;
    }
    let reply = |ctx: &mut Ctx<'_>, answer| ctx.effect(Effect::AnswerDialog { id, answer });
    // A page whose tab is gone, shows an internal page now, or has no view (a late report): no
    // one will see it. A tab of a space that is not on screen (an agent's, most often) is there.
    let state = ctx.state();
    let Some(t) = state
        .strip_holding(tab)
        .and_then(|strip| strip.get(tab))
        .filter(|t| t.life.has_view())
    else {
        return reply(ctx, DialogAnswer::Cancel);
    };
    if matches!(kind, DialogKind::CertError { .. })
        && cert_let_through(ctx.state(), &origin, t.private)
    {
        return reply(ctx, DialogAnswer::Accept);
    }
    // Camera and microphone (#80): refused while the flag is off (R6), and for a page with no
    // host to keep a choice for; let through at once for a site already allowed, in a tab of the
    // same kind; asked otherwise.
    if let DialogKind::Permission { what } = &kind {
        let state = ctx.state();
        let Some(site) =
            dialogs::capture_site(&origin).filter(|_| state.settings.flags.site_permissions)
        else {
            return reply(ctx, DialogAnswer::Cancel);
        };
        if state.capture_allowed(t.private, &site, *what) {
            return reply(ctx, DialogAnswer::Accept);
        }
    }
    // A site the person let download this run, in a tab of the same kind: no question.
    if let DialogKind::Download { site, .. } = &kind
        && ctx
            .state()
            .download_allow
            .contains(&(t.private, site.clone()))
    {
        return reply(ctx, DialogAnswer::Accept);
    }
    if t.dialogs.iter().any(|d| d.id == id) {
        return; // it waits already
    }
    if t.dialogs.len() >= dialogs::DIALOG_CAP {
        return reply(ctx, DialogAnswer::Cancel);
    }
    ctx.emit(Event::DialogQueued {
        tab,
        dialog: Dialog {
            id,
            kind: kind.clipped(),
            origin,
        },
    });
}

/// Is a certificate error of `origin`, in a tab that is `private` (or not), let through without
/// asking: the machine itself (`dialogs::cert_excused`), or a site the person let through this run
/// in a tab of the same kind?
fn cert_let_through(state: &BrowserState, origin: &SiteUrl, private: bool) -> bool {
    origin.host_str().is_some_and(dialogs::cert_excused)
        || popups::site_of(origin).is_some_and(|site| state.cert_bypass.contains(&(private, site)))
}

/// A link for another app that asks first (see the module docs). Past `DIALOG_CAP` it is
/// dropped: nothing waits on it.
pub(super) fn queue_external(ctx: &mut Ctx<'_>, tab: &Tab, url: ExternalUrl) {
    if tab.dialogs.len() >= dialogs::DIALOG_CAP || tab.life == Life::Internal {
        return;
    }
    let origin = tab
        .url
        .clone()
        .or_else(|| SiteUrl::parse("about:blank").ok());
    let Some(origin) = origin else {
        return;
    };
    let id = ctx.next_dialog_id();
    ctx.emit(Event::DialogQueued {
        tab: tab.id,
        dialog: Dialog {
            id,
            kind: DialogKind::External { url },
            origin,
        },
    });
}

/// The engine takes `tab` off its page: its dialogs go, and a page's are answered with a cancel
/// (see the module docs).
pub(super) fn drop_dialogs(ctx: &mut Ctx<'_>, tab: &Tab) {
    for d in &tab.dialogs {
        ctx.emit(Event::DialogClosed {
            tab: tab.id,
            id: d.id,
        });
        if d.kind.from_page() {
            ctx.effect(Effect::AnswerDialog {
                id: d.id,
                answer: DialogAnswer::Cancel,
            });
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnswerParams {
    /// The dialog (`Dialog::id`, as `window.probe` and the window know it).
    pub id: DialogId,
    /// `"accept"`, `"cancel"`, `{"text": "…"}` (a prompt) or
    /// `{"credentials": {"user": "…", "password": "…"}}` (a sign-in).
    pub answer: DialogAnswer,
}

fn examples() -> Vec<Example<AnswerParams>> {
    vec![
        Example::ok(
            AnswerParams {
                id: DialogId(1),
                answer: DialogAnswer::Accept,
            },
            "OK (or Open, or Visit anyway) on dialog 1",
        ),
        Example::ok(
            AnswerParams {
                id: DialogId(2),
                answer: DialogAnswer::Text("Ann".to_owned()),
            },
            "answer a prompt",
        ),
        Example::err(
            AnswerParams {
                id: DialogId(99),
                answer: DialogAnswer::Cancel,
            },
            ErrorCode::NotFound,
            "no such dialog",
        ),
    ]
}

/// The answer to `p.id`, for either command (see the module docs). `NotFound` for a dialog that
/// is not waiting (any more); `BadParams` for an answer that does not fit its kind
/// (`DialogAnswer::fits`), and the message never repeats the answer.
fn answer(ctx: &mut Ctx<'_>, p: AnswerParams) -> Result<Outcome<()>, CmdError> {
    let state = ctx.state();
    let (tab, dialog) = state
        .strip
        .tabs
        .iter()
        .find_map(|t| t.dialogs.iter().find(|d| d.id == p.id).map(|d| (t.id, d)))
        .ok_or_else(|| CmdError::not_found(format!("no dialog {} is waiting", p.id.0)))?;
    if !p.answer.fits(&dialog.kind) {
        return Err(CmdError::bad_params(format!(
            "that answer does not fit a `{}` dialog",
            dialog.kind.name()
        )));
    }
    ctx.emit(Event::DialogClosed { tab, id: dialog.id });
    match (&dialog.kind, p.answer) {
        (DialogKind::External { url }, DialogAnswer::Accept) => {
            ctx.effect(Effect::OpenExternal {
                url: url.clone(),
                confirmed: true,
            });
        }
        (DialogKind::External { .. }, _) => {}
        (DialogKind::CertError { .. }, DialogAnswer::Accept) => {
            ctx.effect(Effect::AnswerDialog {
                id: dialog.id,
                answer: DialogAnswer::Accept,
            });
            let private = state.strip.get(tab).is_some_and(|t| t.private);
            if let Some(site) = popups::site_of(&dialog.origin) {
                let_site_through(ctx, private, &site, dialog.id);
            }
        }
        (DialogKind::Download { site, .. }, DialogAnswer::Accept) => {
            ctx.effect(Effect::AnswerDialog {
                id: dialog.id,
                answer: DialogAnswer::Accept,
            });
            let private = state.strip.get(tab).is_some_and(|t| t.private);
            let_site_download(ctx, private, site, dialog.id);
        }
        (DialogKind::Permission { what }, DialogAnswer::Accept) => {
            ctx.effect(Effect::AnswerDialog {
                id: dialog.id,
                answer: DialogAnswer::Accept,
            });
            let private = state.strip.get(tab).is_some_and(|t| t.private);
            if let Some(site) = dialogs::capture_site(&dialog.origin) {
                let_site_capture(ctx, private, *what, &site, dialog.id);
            }
        }
        (_, answer) => ctx.effect(Effect::AnswerDialog {
            id: dialog.id,
            answer,
        }),
    }
    Ok(Outcome::Ready(()))
}

/// **Download** for `site` in a tab that is `private` (or not): it may download without a
/// question for this run in tabs of that kind (`DownloadSiteAllowed`, never written), and its
/// other download questions waiting in such tabs are accepted with it.
fn let_site_download(ctx: &mut Ctx<'_>, private: bool, site: &str, answered: DialogId) {
    let state = ctx.state();
    if !state.download_allow.contains(&(private, site.to_owned())) {
        ctx.emit(Event::DownloadSiteAllowed {
            private,
            site: site.to_owned(),
        });
    }
    for t in state.strip.tabs.iter().filter(|t| t.private == private) {
        for d in &t.dialogs {
            let same = matches!(&d.kind, DialogKind::Download { site: s, .. } if s == site)
                && d.id != answered;
            if same {
                ctx.emit(Event::DialogClosed {
                    tab: t.id,
                    id: d.id,
                });
                ctx.effect(Effect::AnswerDialog {
                    id: d.id,
                    answer: DialogAnswer::Accept,
                });
            }
        }
    }
}

/// **Allow** on a camera or microphone question (#80) of `site` in a tab that is `private` (or
/// not): the site may use `what` from now on, in tabs of that kind (`CaptureSiteAllowed`: written
/// from a normal tab, this run only from a private one), and every other such question of that
/// site waiting in a tab of that kind that is now fully allowed (what was allowed before, with
/// `what`) is accepted with it. (The event is applied after the command, so the state does not
/// hold the new choice yet.)
fn let_site_capture(
    ctx: &mut Ctx<'_>,
    private: bool,
    what: Capture,
    site: &str,
    answered: DialogId,
) {
    let state = ctx.state();
    if !state.capture_allowed(private, site, what) {
        ctx.emit(Event::CaptureSiteAllowed {
            private,
            what,
            site: site.to_owned(),
        });
    }
    let allowed_now = |w: Capture| {
        w.devices().iter().all(|device| {
            what.devices().contains(device) || state.capture_allowed(private, site, single(*device))
        })
    };
    for t in state.strip.tabs.iter().filter(|t| t.private == private) {
        for d in &t.dialogs {
            let covered = match &d.kind {
                DialogKind::Permission { what: w } => {
                    d.id != answered
                        && dialogs::capture_site(&d.origin).as_deref() == Some(site)
                        && allowed_now(*w)
                }
                _ => false,
            };
            if covered {
                ctx.emit(Event::DialogClosed {
                    tab: t.id,
                    id: d.id,
                });
                ctx.effect(Effect::AnswerDialog {
                    id: d.id,
                    answer: DialogAnswer::Accept,
                });
            }
        }
    }
}

/// The request for `device` alone.
fn single(device: Device) -> Capture {
    match device {
        Device::Camera => Capture::Camera,
        Device::Microphone => Capture::Microphone,
    }
}

/// **Visit anyway** for `site` in a tab that is `private` (or not): it is let through for this
/// run in tabs of that kind (`CertBypassed`, never written), and every other certificate error of
/// it that waits in a tab of that kind is accepted with it. A private tab's choice never excuses
/// a normal tab, nor the reverse.
fn let_site_through(ctx: &mut Ctx<'_>, private: bool, site: &str, answered: DialogId) {
    let state = ctx.state();
    if !state.cert_bypass.contains(&(private, site.to_owned())) {
        ctx.emit(Event::CertBypassed {
            private,
            site: site.to_owned(),
        });
    }
    for t in state.strip.tabs.iter().filter(|t| t.private == private) {
        for d in &t.dialogs {
            let same_site = matches!(d.kind, DialogKind::CertError { .. })
                && d.id != answered
                && popups::site_of(&d.origin).as_deref() == Some(site);
            if same_site {
                ctx.emit(Event::DialogClosed {
                    tab: t.id,
                    id: d.id,
                });
                ctx.effect(Effect::AnswerDialog {
                    id: d.id,
                    answer: DialogAnswer::Accept,
                });
            }
        }
    }
}

/// `dialog.answer {id, answer}`, UI only: the person answered the dialog the window shows (see
/// the module docs).
pub(crate) struct DialogAnswerCmd;

impl Command for DialogAnswerCmd {
    const ID: &'static str = "dialog.answer";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = AnswerParams;
    type Output = ();

    fn examples() -> Vec<Example<AnswerParams>> {
        examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: AnswerParams) -> Result<Outcome<()>, CmdError> {
        answer(ctx, p)
    }
}

/// `dialog.answerForTest {id, answer}`, SCRIPT, test worlds only: `dialog.answer` for a script,
/// so the bench can drive a page's dialog. On a real world a script cannot answer one (R9).
pub(crate) struct DialogAnswerForTest;

impl Command for DialogAnswerForTest {
    const ID: &'static str = "dialog.answerForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = AnswerParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<AnswerParams>> {
        examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: AnswerParams) -> Result<Outcome<()>, CmdError> {
        answer(ctx, p)
    }
}
