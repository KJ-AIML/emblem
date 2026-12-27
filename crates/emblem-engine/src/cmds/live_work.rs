//! What a page is in the middle of (#114): the holds (`Hold`) that keep its tab awake.
//!
//! - **Sound** (`WebEvent::Sound`): held while the page is audible, and `SOUND_GAP_MS` longer, so the
//!   gap between two songs does not end it: one one-shot timer per stop (`Hold::quiet`), none
//!   while nothing stopped.
//! - **Camera and microphone** (`WebEvent::Capturing`): held while the page captures, or until it
//!   loads another document (`Committed`).
//! - **Typed text and a floating video** (`tab.askLiveWork`, `Effect::AskLiveWork`,
//!   `WebEvent::LiveWork`): the page is asked once, when it leaves the screen. Until it answers it is
//!   held (`Hold::asking`): a page nobody could ask is not known to be idle. An answer to an older
//!   question, or about a document that went, is ignored.
//!
//! **A pin of a space that is not shown** sleeps as soon as nothing holds it: when the space is left
//! (`spaces::arrive`) if that is known then, else when the answer or the end of the sound says so
//! (`change`).
//!
//! All of it needs `Capabilities::live_work`; a web engine without it sends none of these events,
//! is asked nothing, and its tabs sleep by time alone.
//!
//! **Not seen:** a call with no sound and no capture; text an agent puts in a page that is already
//! off screen (a page is asked when it leaves the screen, not after).

use emblem_domain::tabs::lifecycle;
use emblem_domain::{Event, Hold, Life, Strip, Tab};
use emblem_primitives::{ErrorCode, ReplyId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    WebEvent, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<TabAskLiveWork>()]
}

/// How long after its sound stopped a page is still held.
pub(crate) const SOUND_GAP_MS: u64 = 30_000;

/// Has this tab a web page that can be asked what it holds? Not a reading view (its page has no
/// scripts and nothing to lose), nor a tab with no view.
pub(crate) fn can_be_asked(tab: &Tab) -> bool {
    tab.life.has_view() && !tab.is_reader()
}

/// Must `tab` wait for its page's answer before it may sleep, although its space is being left? It
/// is on screen, so nobody asked it yet.
pub(super) fn unasked(ctx: &Ctx<'_>, tab: &Tab) -> bool {
    ctx.caps().live_work && ctx.state().on_screen(tab.id) && can_be_asked(tab)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskParams {
    /// The tab whose page left the screen.
    pub tab: TabId,
}

/// `tab.askLiveWork {tab}`, INTERNAL: the engine runs it for each page a call took off the screen
/// (`Engine::ask_what_left_the_screen`). It holds the tab and asks the page.
pub(crate) struct TabAskLiveWork;

impl Command for TabAskLiveWork {
    const ID: &'static str = "tab.askLiveWork";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = AskParams;
    type Output = ();

    fn examples() -> Vec<Example<AskParams>> {
        vec![Example::err(
            AskParams { tab: TabId(99) },
            ErrorCode::NotFound,
            "no such tab",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: AskParams) -> Result<Outcome<()>, CmdError> {
        let tab = ctx
            .state()
            .strip_holding(p.tab)
            .and_then(|strip| strip.get(p.tab))
            .ok_or_else(|| CmdError::not_found("the tab is gone"))?;
        if !ctx.caps().live_work || !can_be_asked(tab) {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "this page cannot be asked",
            ));
        }
        let ask = ctx.next_ask();
        ctx.emit(Event::TabHold {
            id: tab.id,
            hold: Hold {
                asking: Some(ask),
                ..tab.hold
            },
        });
        ctx.effect(Effect::AskLiveWork { tab: tab.id, ask });
        Ok(Outcome::Ready(()))
    }
}

/// `Sound`, `Capturing`, `LiveWork` and `PipChanged` about `tab`, which is not a reader tab.
pub(super) fn on_web_event(ctx: &mut Ctx<'_>, tab: &Tab, event: &WebEvent) {
    let hold = tab.hold;
    match *event {
        // A report that comes after the view went is late.
        _ if !tab.life.has_view() => {}
        WebEvent::Sound { playing: true, .. } => change(
            ctx,
            tab,
            Hold {
                audio: true,
                quiet: None,
                ..hold
            },
            tab.pip,
        ),
        WebEvent::Sound { playing: false, .. } if hold.audio && hold.quiet.is_none() => {
            let reply = ctx.pending(Wait::Timer);
            ctx.effect(Effect::Timer {
                after_ms: SOUND_GAP_MS,
                reply,
            });
            change(
                ctx,
                tab,
                Hold {
                    quiet: Some(reply),
                    ..hold
                },
                tab.pip,
            );
        }
        WebEvent::Capturing { on, .. } => {
            change(
                ctx,
                tab,
                Hold {
                    capture: on,
                    ..hold
                },
                tab.pip,
            );
        }
        WebEvent::LiveWork {
            ask, text, floats, ..
        } if hold.asking == Some(ask) => change(
            ctx,
            tab,
            Hold {
                asking: None,
                form_dirty: text,
                ..hold
            },
            // Only ever turned on here: a request to float (`pip.leave`) may run beside this one,
            // and the end of a floating video has its own event.
            tab.pip || floats,
        ),
        WebEvent::PipChanged { active, .. } => change(ctx, tab, hold, active),
        _ => {}
    }
}

/// `tab`'s page committed another document: what the last one held is over. Its sound is not: the
/// web engine says when that stops.
pub(super) fn on_commit(ctx: &mut Ctx<'_>, tab: &Tab) {
    let hold = Hold {
        audio: tab.hold.audio,
        quiet: tab.hold.quiet,
        ..tab.hold.without_page()
    };
    change(ctx, tab, hold, false);
}

/// The timer of `reply` fired: the sound that stopped then has not come back.
pub(super) fn on_timer(ctx: &mut Ctx<'_>, reply: ReplyId) {
    let st = ctx.state();
    let tab = std::iter::once(&st.strip)
        .chain(st.parked.values())
        .flat_map(|strip| &strip.tabs)
        .find(|t| t.hold.quiet == Some(reply));
    if let Some(tab) = tab {
        let hold = Hold {
            audio: false,
            quiet: None,
            ..tab.hold
        };
        change(ctx, tab, hold, tab.pip);
    }
}

/// `tab` holds `hold` now, and floats a video or not. A pin of a space that is not shown, whose last
/// hold this ended, goes to sleep as it would have when the space was left.
fn change(ctx: &mut Ctx<'_>, tab: &Tab, hold: Hold, pip: bool) {
    if hold != tab.hold {
        ctx.emit(Event::TabHold { id: tab.id, hold });
    }
    if pip != tab.pip {
        ctx.emit(Event::PipChanged {
            tab: tab.id,
            active: pip,
        });
    }
    let st = ctx.state();
    // Something has to have ended: a pin an agent just woke there (#168) held nothing before either,
    // and goes by the normal timer.
    let held = tab.hold.any() || tab.pip;
    if !ctx.caps().live_work || !held || !tab.pinned || st.strip.get(tab.id).is_some() {
        return;
    }
    let alone = Strip {
        tabs: vec![Tab {
            hold,
            pip,
            ..tab.clone()
        }],
        ..Strip::default()
    };
    if !lifecycle::sleep_on_leave(&alone, &st.settings).is_empty() {
        ctx.emit(Event::TabLife {
            id: tab.id,
            life: Life::Sleeping,
            surface: None,
        });
        ctx.effect(Effect::DestroyView {
            tab: tab.id,
            snapshot: true,
        });
    }
}
