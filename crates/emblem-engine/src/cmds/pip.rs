//! Picture in picture (F9): `pip.toggle` (⇧⌘P), `float_on_leave`, and the two engine commands
//! behind them, `pip.finish` and `pip.leave`.
//!
//! The page does the floating: web-wk runs one script in the page's isolated world (see
//! `Effect::PictureInPicture`) that answers with one of five fixed words (`PipAnswer`: `started`,
//! `stopped`, `none`, `denied`, `error`). This file is the engine's part: ask for it, wait for the
//! answer with a timeout, remember which tabs float (`Tab::pip`, so the sleeper leaves them awake:
//! R1), and say nothing of the page's own words, because there are none.
//!
//! - **`pip.toggle {id?}`, UI (⇧⌘P).** Asks the page of the tab (the selected one when `id` is
//!   left out) with `Effect::PictureInPicture {only_start: false}` and answers `Pending` with a 5 s
//!   timer on the same reply, as `reader.toggle` and `page.find` do (`Wait::Pip`). The script
//!   floats the largest playing video, or puts the floating one back. Off (`Unavailable`) when the
//!   web engine cannot do it at all (`BrowserState::pip_missing`, the capability `pip`: the same
//!   way `curtain.pick` refuses without the sheet SPI); and, per tab, for an internal page, a blank
//!   tab, a reader tab (JavaScript off, no video), an address that is not `http(s)`, and a tab with
//!   no page loaded (no view: asleep, crashed, never opened). Nothing is asked of any of them.
//! - **`pip.finish {tab, navs, answer}`, INTERNAL.** The engine runs it when the page answers
//!   (`Wait::Pip`): its answer is the reply's, `{outcome}` (one of the five words). It is applied
//!   only if the tab is still there, still with its view and still on the page that was asked
//!   (`Tab::navs`): a stale answer is dropped (`NotFound`). `started` makes the tab float
//!   (`Event::PipChanged`); `stopped`, `none` and `denied` say nothing floated when the script
//!   looked, so they clear a flag that was left on; `error` leaves it as it is. The floating ends
//!   by itself too: the script's listener reports the video leaving picture in picture
//!   (`WebEvent::PipChanged {active: false}`; it ignores an event a page dispatched while the
//!   document still says the video floats), **the page's commit** of another page does
//!   (`tab.webEvent` turns `Committed` into `PipChanged {false}`: a navigation that is only asked
//!   for, a refused address, a `#fragment` or `pushState` of the same page never commits and leaves
//!   it set), and a sleep, a crash or a close clear it in the state (`BrowserState::apply`).
//! - **The web engine's own word beats the flag, when the sleeper runs.** `Tab::pip` is what the
//!   page's events said, and a page can swallow the leave event (the flag stays on for ever: the tab
//!   is never slept), or float a video with its own controls (never known). Before `tabs.tick`,
//!   `tabs.memoryPressure` and `tabs.pressureForTest` choose, the engine asks the web engine
//!   (`WebEngine::pip_active`, the native view's state) about the tabs the sleeper would choose if
//!   nothing floated (`lifecycle::due_if_nothing_floated`): floating makes the tab float in the state
//!   and keeps it awake, not floating clears the flag, `None` leaves it (`Engine::sync_floating`).
//!   No timer, no polling, nothing at idle; the work is bounded by those candidates.
//! - **`pip.leave {tab}`, INTERNAL.** `float_on_leave`'s half: the engine runs it, after a call that
//!   moved the selection off `tab` to another tab (any way there is: a key, a click, a new tab, an
//!   internal page, a page that opens a window), when the flag is on, **except to the reader of
//!   `tab`**: reading mode is the same page seen another way (the reader tab takes the selection when
//!   it opens), so nothing floats over the article the person asked to read. It asks the page of `tab`
//!   to **start** floating, never to stop (`only_start: true`), for a live `http(s)` web tab that does
//!   not float already, with the same pending reply and 5 s timer. It is the engine's own request, so
//!   it never speaks: no notice, no reply to anyone, nothing recorded, whatever the page answers or
//!   whether it answers (`none`, `denied`, `error`, a timeout, a page that moved on, a tab that
//!   closed). With the flag off the engine does not even run it: no effect, no timer, no pending
//!   state. Window blur and another app are not a tab switch; "put it back when you return to the
//!   tab" is not built.
//! - **`pip.toggleForTest {id?}`, SCRIPT, test worlds only.** `pip.toggle` for the bench: the same
//!   code, refused outside a test world.
//!
//! **R6/R7.** Nothing starts by itself unless the person turned `float_on_leave` on (a Settings
//! switch, off by default); a press only ever acts when the person makes it.
//!
//! **Idle.** No timer unless a request is pending; no listener in any page until a request started
//! one video floating.

use emblem_domain::{BrowserState, Event, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{MaybeTab, target, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, PipAnswer,
    Surfaces, Wait, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<PipToggle>(),
        spec::<PipToggleForTest>(),
        spec::<PipFinish>(),
        spec::<PipLeave>(),
    ]
}

/// How long a request waits for the page before it gives up (`Effect::Timer`, only while pending).
pub(crate) const PIP_TIMEOUT_MS: u64 = 5_000;

/// Why `pip.toggle` is off when the web engine cannot float a video at all: the message of that
/// refusal. The window says exactly this, with a full stop, and knows it by this text (it echoes
/// none of the engine's other messages).
pub const NO_PIP_MESSAGE: &str = "Picture in picture is not available on this version of macOS";

/// Why a tab that cannot float a video is refused. One sentence for every kind of such tab: the
/// window says exactly this, with a full stop.
pub const NO_VIDEO_PAGE: &str = "Picture in picture is not available on this page";

const NO_PIP: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: NO_PIP_MESSAGE,
};

/// What a press answers: the page's answer, one of five words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct Floated {
    pub outcome: PipAnswer,
}

fn unavailable(why: &str) -> CmdError {
    CmdError::new(ErrorCode::Unavailable, why)
}

/// May a request be made of `tab`'s page at all? Not an internal page (the window draws it), not a
/// reader tab (its page has JavaScript off and no video), not a blank tab or an address that is not
/// `http(s)`, not a tab with no page loaded (no view). `Unavailable`, in the one sentence a person
/// can read.
pub(crate) fn floatable(tab: &Tab) -> Result<(), CmdError> {
    let web = tab.life != emblem_domain::Life::Internal
        && !tab.is_reader()
        && tab.life.has_view()
        && tab
            .url
            .as_ref()
            .is_some_and(|u| matches!(u.scheme(), "http" | "https"));
    if web {
        Ok(())
    } else {
        Err(unavailable(NO_VIDEO_PAGE))
    }
}

/// Asks `tab`'s page (`Effect::PictureInPicture`), waits with a timer, and answers `Pending`.
fn ask(
    ctx: &mut Ctx<'_>,
    tab: &Tab,
    only_start: bool,
    automatic: bool,
) -> Result<Outcome<Floated>, CmdError> {
    let reply = ctx.pending(Wait::Pip {
        tab: tab.id,
        navs: tab.navs,
        automatic,
    });
    ctx.effect(Effect::PictureInPicture {
        tab: tab.id,
        only_start,
        reply,
    });
    ctx.effect(Effect::Timer {
        after_ms: PIP_TIMEOUT_MS,
        reply,
    });
    Ok(Outcome::Pending(reply))
}

/// The press (see the module docs).
fn toggle(ctx: &mut Ctx<'_>, id: Option<TabId>) -> Result<Outcome<Floated>, CmdError> {
    let tab = target(ctx, id)?;
    floatable(tab)?;
    ask(ctx, tab, false, false)
}

/// Off when the web engine cannot float a video (`Capabilities::pip`, copied into
/// `BrowserState::pip_missing` by the app).
fn pip_available(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.pip_missing { Err(NO_PIP) } else { Ok(()) }
}

fn toggle_examples() -> Vec<Example<MaybeTab>> {
    vec![
        Example::ok(
            MaybeTab { id: None },
            "shift-cmd-p: float the largest playing video of the selected page, or put the \
             floating one back; answers later with one of started, stopped, none, denied, error",
        ),
        Example::err(
            MaybeTab { id: Some(TabId(2)) },
            ErrorCode::Unavailable,
            "a tab with no page loaded has no video to float",
        ),
        Example::err(
            MaybeTab {
                id: Some(TabId(99)),
            },
            ErrorCode::NotFound,
            "no such tab",
        ),
    ]
}

// ---- pip.toggle -------------------------------------------------------------------------------

/// `pip.toggle {id?}`, UI (⇧⌘P): see the module docs.
pub(crate) struct PipToggle;

impl Command for PipToggle {
    const ID: &'static str = "pip.toggle";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = Floated;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        pip_available(s)
    }

    fn examples() -> Vec<Example<MaybeTab>> {
        toggle_examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<Floated>, CmdError> {
        toggle(ctx, p.id)
    }
}

// ---- pip.toggleForTest ------------------------------------------------------------------------

/// `pip.toggleForTest {id?}`, SCRIPT, test worlds only: `pip.toggle` for the bench. The same code
/// runs, so what it proves is what the window's key does.
pub(crate) struct PipToggleForTest;

impl Command for PipToggleForTest {
    const ID: &'static str = "pip.toggleForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = MaybeTab;
    type Output = Floated;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)?;
        pip_available(s)
    }

    fn examples() -> Vec<Example<MaybeTab>> {
        toggle_examples()
    }

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<Floated>, CmdError> {
        toggle(ctx, p.id)
    }
}

// ---- pip.finish -------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinishParams {
    /// The tab that was asked.
    pub tab: TabId,
    /// `Tab::navs` of it when it was asked.
    pub navs: u32,
    /// What the page answered: one of the five words.
    pub answer: PipAnswer,
}

/// `pip.finish {tab, navs, answer}`, INTERNAL: what the engine runs when the page answers a
/// request (see the module docs). Answers `{outcome}`.
pub(crate) struct PipFinish;

impl Command for PipFinish {
    const ID: &'static str = "pip.finish";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = FinishParams;
    type Output = Floated;

    fn examples() -> Vec<Example<FinishParams>> {
        vec![
            Example::ok(
                FinishParams {
                    tab: TabId(1),
                    navs: 0,
                    answer: PipAnswer::Started,
                },
                "the page floated its video: the tab floats, and the sleeper leaves it awake",
            ),
            Example::err(
                FinishParams {
                    tab: TabId(99),
                    navs: 0,
                    answer: PipAnswer::Started,
                },
                ErrorCode::NotFound,
                "the tab is gone: a stale answer is dropped",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: FinishParams) -> Result<Outcome<Floated>, CmdError> {
        let tab = ctx
            .state()
            .strip
            .get(p.tab)
            .ok_or_else(|| CmdError::not_found("the tab is gone"))?;
        // A page that moved on, or lost its view, is not the page that was asked: the answer is
        // about a video that went with it.
        if tab.navs != p.navs || !tab.life.has_view() {
            return Err(CmdError::not_found("the page changed since it was asked"));
        }
        let floats = match p.answer {
            PipAnswer::Started => Some(true),
            // `stopped` put it back; `none` and `denied` mean nothing floated when the script
            // looked (it looks first), so a flag that was left on is stale.
            PipAnswer::Stopped | PipAnswer::NoVideo | PipAnswer::Denied => Some(false),
            // The script went wrong: it says nothing of what floats.
            PipAnswer::Error => None,
        };
        if let Some(active) = floats.filter(|active| *active != tab.pip) {
            ctx.emit(Event::PipChanged {
                tab: tab.id,
                active,
            });
        }
        Ok(Outcome::Ready(Floated { outcome: p.answer }))
    }
}

// ---- pip.leave --------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeaveParams {
    /// The tab the selection moved off.
    pub tab: TabId,
}

/// `pip.leave {tab}`, INTERNAL: `float_on_leave`'s request (see the module docs). Never answers
/// anyone: its reply is the engine's own and is dropped without a word.
pub(crate) struct PipLeave;

impl Command for PipLeave {
    const ID: &'static str = "pip.leave";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = LeaveParams;
    type Output = Floated;

    /// Only with the flag on and a web engine that can float a video.
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if !s.settings.flags.float_on_leave {
            return Err(DisabledReason {
                code: ErrorCode::Unavailable,
                message: "float_on_leave is off",
            });
        }
        pip_available(s)
    }

    fn examples() -> Vec<Example<LeaveParams>> {
        vec![
            Example::err(
                LeaveParams { tab: TabId(1) },
                ErrorCode::Unavailable,
                "float_on_leave is off (it is by default): nothing is asked",
            ),
            Example::err(
                LeaveParams { tab: TabId(99) },
                ErrorCode::Unavailable,
                "with the flag off nothing is looked at, so not even a tab that is gone is found",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: LeaveParams) -> Result<Outcome<Floated>, CmdError> {
        let tab = ctx
            .state()
            .strip
            .get(p.tab)
            .ok_or_else(|| CmdError::not_found("the tab is gone"))?;
        floatable(tab)?;
        // A tab thought to float is asked too (Task 14 M-3): this request only ever starts, so a
        // video that floats is left floating, and a leave event that was missed (`Tab::pip` stuck
        // on) does not stop float-on-leave for the tab: the page's answer puts the flag right.
        ask(ctx, tab, true, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::Life;
    use emblem_primitives::{Millis, SiteUrl};

    fn tab(url: Option<&str>, life: Life) -> Tab {
        let mut t = Tab::new(TabId(1), Millis(0));
        t.url = url.map(|u| SiteUrl::parse(u).unwrap());
        t.life = life;
        t
    }

    #[test]
    fn only_a_web_page_with_a_view_is_floatable() {
        for (url, life, ok) in [
            (Some("https://a.example/"), Life::Active, true),
            (Some("http://a.example/"), Life::Background, true),
            (Some("https://a.example/"), Life::Sleeping, false),
            (Some("https://a.example/"), Life::Record, false),
            (
                Some("https://a.example/"),
                Life::Crashed {
                    auto_reloaded: false,
                },
                false,
            ),
            (Some("https://a.example/"), Life::Internal, false),
            (None, Life::Active, false),
            (Some("about:blank"), Life::Active, false),
            (Some("file:///a.html"), Life::Active, false),
            (Some("emblem://history"), Life::Internal, false),
            (Some("emblem://reader?tab=3"), Life::Active, false),
        ] {
            let t = tab(url, life);
            assert_eq!(floatable(&t).is_ok(), ok, "{url:?} {life:?}");
            if let Err(e) = floatable(&t) {
                assert_eq!(e.code, ErrorCode::Unavailable);
                assert_eq!(e.message, NO_VIDEO_PAGE);
            }
        }
    }

    #[test]
    fn the_notice_sentences_are_the_ones_the_plan_words() {
        assert_eq!(
            NO_PIP.message,
            "Picture in picture is not available on this version of macOS"
        );
        assert_eq!(NO_PIP.message, NO_PIP_MESSAGE);
        assert_eq!(NO_PIP.code, ErrorCode::Unavailable);
        assert_eq!(
            NO_VIDEO_PAGE,
            "Picture in picture is not available on this page"
        );
        assert_eq!(PIP_TIMEOUT_MS, 5_000);
    }
}
