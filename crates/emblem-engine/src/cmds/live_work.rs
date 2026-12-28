//! What a page is in the middle of (#114): the holds (`Hold`) that keep its tab awake.
//!
//! - **Sound** (`WebEvent::Sound`): held while the page is audible, and `SOUND_GAP_MS` longer, so the
//!   gap between two songs does not end it: one one-shot timer per stop (`Hold::quiet`), none
//!   while nothing stopped.
//! - **Camera and microphone** (`WebEvent::Capturing`): held while the page captures, or until it
//!   loads another document (`Committed`).
//!   `WebEvent::InUse` is the same from a web engine that says which device and when it ends: the
//!   window shows it (`Hold::in_use`), and `tab.stopCapture` (#80) ends it.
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

use super::OneTab;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    WebEvent, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<TabAskLiveWork>(), spec::<TabStopCapture>()]
}

/// The question. Its answer is `none`, `text`, `floats` or `both`.
///
/// Text counts when a text field's value is not the one the page came with, when the person changed
/// the field (`:user-valid`, `:user-invalid`: a page may write the typed value back as the field's
/// default, as React does), or when the field has the caret and is not empty (what was typed last is
/// not "changed" until the caret leaves). A rich editor with anything in it counts, since nothing
/// says who wrote it. Fields inside a closed shadow root cannot be seen.
pub const LIVE_WORK_SCRIPT: &str = r#"(() => {
  const NOT_TEXT = ['hidden', 'button', 'submit', 'reset', 'image', 'checkbox', 'radio', 'range',
    'color', 'file'];
  const changed = (el) => {
    try { return el.matches(':user-valid, :user-invalid'); } catch (e) { return false; }
  };
  const field = (el, root) => el.value !== '' &&
    (el.value !== el.defaultValue || changed(el) || root.activeElement === el);
  const text = (root) => {
    for (const el of root.querySelectorAll('input, textarea')) {
      if ((el.localName === 'textarea' || !NOT_TEXT.includes(el.type)) && field(el, root)) {
        return true;
      }
    }
    for (const el of root.querySelectorAll('[contenteditable]')) {
      if (el.isContentEditable && el.textContent.trim() !== '') { return true; }
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot && text(el.shadowRoot)) { return true; }
    }
    return false;
  };
  const typed = text(document) ||
    (document.designMode === 'on' && !!document.body && document.body.textContent.trim() !== '');
  const own = globalThis.documentPictureInPicture;
  const floats = !!document.pictureInPictureElement || !!(own && own.window);
  return typed ? (floats ? 'both' : 'text') : (floats ? 'floats' : 'none');
})()"#;

/// The longest word a frame may answer with, in UTF-16 units.
pub const LIVE_WORK_WORD_UNITS: usize = 8;

/// What a page said to `LIVE_WORK_SCRIPT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiveWorkAnswer {
    pub text: bool,
    pub floats: bool,
}

impl LiveWorkAnswer {
    /// One frame's word. `None` for anything else.
    pub fn from_word(word: &str) -> Option<LiveWorkAnswer> {
        let (text, floats) = match word {
            "none" => (false, false),
            "text" => (true, false),
            "floats" => (false, true),
            "both" => (true, true),
            _ => return None,
        };
        Some(LiveWorkAnswer { text, floats })
    }

    /// Two frames of one page together.
    #[must_use]
    pub fn and(self, other: LiveWorkAnswer) -> LiveWorkAnswer {
        LiveWorkAnswer {
            text: self.text || other.text,
            floats: self.floats || other.floats,
        }
    }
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

/// `tab.stopCapture {id}`, UI only (#80): ends what the page captures now, its camera, microphone
/// and shared screen. The site keeps its Allow: it may start again.
pub(crate) struct TabStopCapture;

impl Command for TabStopCapture {
    const ID: &'static str = "tab.stopCapture";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = OneTab;
    type Output = ();

    fn examples() -> Vec<Example<OneTab>> {
        vec![Example::err(
            OneTab { id: TabId(99) },
            ErrorCode::NotFound,
            "no such tab",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<()>, CmdError> {
        let tab = ctx
            .state()
            .find_tab(p.id)
            .ok_or_else(|| CmdError::not_found("the tab is gone"))?;
        // Nothing left to end (it just did): the click is not an error.
        if tab.life.has_view() && tab.hold.in_use.any() {
            ctx.effect(Effect::StopCapture { tab: tab.id });
        }
        Ok(Outcome::Ready(()))
    }
}

/// `Sound`, `Capturing`, `InUse`, `LiveWork` and `PipChanged` about `tab`, which is not a reader tab.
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
        WebEvent::InUse { what, .. } => {
            change(
                ctx,
                tab,
                Hold {
                    capture: what.any(),
                    in_use: what,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_answers_with_one_of_four_words_and_nothing_else() {
        let yes_no = |w: &str| LiveWorkAnswer::from_word(w).map(|a| (a.text, a.floats));
        assert_eq!(yes_no("none"), Some((false, false)));
        assert_eq!(yes_no("text"), Some((true, false)));
        assert_eq!(yes_no("floats"), Some((false, true)));
        assert_eq!(yes_no("both"), Some((true, true)));
        for other in ["", "None", "my secret", "text "] {
            assert_eq!(yes_no(other), None, "{other}");
        }
        let longest = ["none", "text", "floats", "both"].map(str::len);
        assert!(longest.iter().all(|n| *n <= LIVE_WORK_WORD_UNITS));
    }

    /// Nothing a page holds may come back in the answer: every way out of the script is one of the
    /// four words.
    #[test]
    fn the_script_returns_only_the_words() {
        assert_eq!(LIVE_WORK_SCRIPT.matches("return typed ?").count(), 1);
        let last = LIVE_WORK_SCRIPT.lines().rev().nth(1).unwrap_or_default();
        assert_eq!(
            last.trim(),
            "return typed ? (floats ? 'both' : 'text') : (floats ? 'floats' : 'none');"
        );
    }
}
