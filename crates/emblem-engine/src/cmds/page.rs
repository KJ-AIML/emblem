//! `page.*` and `tab.wait`: what a script reads of a page, and waits for. Their answers depend on
//! the web engine, so each returns `Outcome::Pending` and the engine resolves the reply when the
//! page answers (`WebEvent::EvalResult`, `ScreenshotDone`, `LoadFinished`).
//!
//! **Every wait has a timeout.** The command registers the reply with one `Wait` and puts a
//! `Effect::Timer` on the same reply id; the first answer wins and the other is ignored (the
//! engine forgets a reply once it is resolved). A timer that fires first resolves the reply with
//! `ErrorCode::Timeout`. A tab that is closed, whose page crashes, or that becomes an internal
//! page fails its waits at once (`NotFound`, `WebEngine`, `Unavailable`).
//!
//! A tab without a web view has no page to read: `page.text` and `page.screenshot` are
//! `Unavailable` at once and send nothing; so is `tab.wait`, which has no page to wait for. R4:
//! like `window.probe`, they act on a private tab only in a test world; on a real one it is
//! `NotFound`, so a script cannot read a private page or learn that one is open.

use emblem_domain::Tab;
use emblem_primitives::{ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::tab::require_view;
use super::{MaybeTab, OneTab, target};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<PageText>(),
        spec::<PageEditing>(),
        spec::<PageScreenshot>(),
        spec::<TabWait>(),
    ]
}

/// How long `page.text` and `page.screenshot` wait for the page before they give up.
const PAGE_TIMEOUT_MS: u64 = 10_000;

/// The longest `tab.wait` may be asked to wait: ten minutes. A wait that could last for ever has
/// no timeout.
const MAX_WAIT_MS: u64 = 600_000;

/// The most of a page's text `page.text` answers: 262,144 UTF-16 units (256 Ki; a character
/// outside the Basic Multilingual Plane is two). See "Size" on `PageText`.
pub const MAX_PAGE_TEXT_UNITS: usize = 1 << 18;

/// What `page.text` runs in the page's isolated world: the page's text, cut in the page one unit
/// past `MAX_PAGE_TEXT_UNITS` (so the engine can tell a longer text from one at the cap, and the
/// whole text never crosses from the page). `slice` of a shorter string is the string itself. The
/// cut may leave half a pair as the last unit: it is past the cap, so it is never answered.
/// (Public so the web engine's window test can run the very script.)
pub fn page_text_script() -> String {
    format!(
        "(document.body ? document.body.innerText : '').slice(0, {})",
        MAX_PAGE_TEXT_UNITS + 1
    )
}

/// The answer of `page.text` for the page's `text` (as the script cut it): the text itself when it
/// is at most `MAX_PAGE_TEXT_UNITS` UTF-16 units; otherwise `{"text": <its first characters, at
/// most the cap>, "truncated": true}`, cut before the first character that does not fit whole (a
/// pair is never split).
pub(crate) fn text_answer(text: &str) -> serde_json::Value {
    let mut units = 0usize;
    for (at, c) in text.char_indices() {
        units = units.saturating_add(c.len_utf16());
        if units > MAX_PAGE_TEXT_UNITS {
            return serde_json::json!({ "text": &text[..at], "truncated": true });
        }
    }
    serde_json::Value::String(text.to_owned())
}

/// What `page.text` answers (its schema): the text, or the first `MAX_PAGE_TEXT_UNITS` of it
/// marked `truncated`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum PageTextAnswer {
    /// The whole text of the page.
    Whole(String),
    /// The page's text was longer than `MAX_PAGE_TEXT_UNITS`: its first characters, and
    /// `truncated: true`.
    Cut { text: String, truncated: bool },
}

/// The tab `id` names, as a script may see it: a private tab does not exist for a script outside a
/// test world (R4, `target`).
fn script_tab<'a>(ctx: &Ctx<'a>, id: TabId) -> Result<&'a Tab, CmdError> {
    target(ctx, Some(id))
}

// ---- page.text --------------------------------------------------------------------------------

/// `page.text {id}`, SCRIPT: the text of the page (`document.body.innerText`, run in the isolated
/// world, so the page cannot see or change the script). Answers a string, later; `Timeout` after
/// 10 s. `Unavailable` for a tab with no view.
///
/// **Size (R1, R5).** The answer is at most `MAX_PAGE_TEXT_UNITS` (262,144) UTF-16 units of text.
/// A longer page answers `{"text": <the first 262,144 units, or one fewer when a pair would be
/// split>, "truncated": true}` instead of the string (`text_answer`): a caller can tell, and the
/// answer is the cap plus 28 bytes of JSON. The page's text is cut in the page (`page_text_script`),
/// so no more than the cap and one unit crosses into the browser, and the web engine copies no
/// more than that (`Effect::Eval::max_units`). Why this number: it is more than 11 times the
/// longest page of the bench fixtures (`xtask/fixtures/long.html`, 23 KB), 2.6 times the most
/// `emblem-mcp`'s `read_page` ever shows (100,000 characters), and a long article's text is tens
/// of kilobytes; a book-length page is cut, not refused. What it bounds: the router parks up to 256
/// requests, and each answer, with WebKit's copy of it, was as long as the page's text. Measured
/// (debug build, test world, a loopback page of 1,050,010 characters of text, 16 connections that
/// each send 400 `page.text` and reconnect for 20 s, `ps -o rss` every 20 ms): before the cap the
/// browser went from 135.2 MB to a peak of 398.7 MB (+263.5 MB; the Task 16 run of the same
/// scenario: 155 to 671 MB), with the cap from 128.9 MB to 198.5 MB (+69.6 MB), while answering
/// half as many requests again (1.6 million written, against 1.06 million). Now one answer is at
/// most 512 KiB of UTF-16 in WebKit's copy and at
/// most 768 KiB of UTF-8 in ours (3 bytes a unit), 6 x 262,144 = 1.5 MiB as a JSON line in the
/// worst case (every unit a control character, `\u0001`): below the script socket's
/// `MAX_QUEUED_BYTES` (4 MiB), so a `page.text` answer is never a "lone answer over the budget".
/// The bound by construction, for any number of clients: the router parks at most `MAX_PARKED`
/// (256) requests, so at most 256 evaluations' replies (each at most 512 KiB of UTF-16) can wait
/// in the browser before the main thread turns them into lines, 128 MiB; plus the script socket's
/// queues (16 MiB queued and 16 x 1.5 MiB being written, 40 MiB) and the one answer in hand (about
/// 3 MiB of copies): about 170 MiB above the baseline. Measured: +69.6 MB (above).
pub(crate) struct PageText;

impl Command for PageText {
    const ID: &'static str = "page.text";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = OneTab;
    type Output = PageTextAnswer;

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

    fn run(ctx: &mut Ctx<'_>, p: OneTab) -> Result<Outcome<PageTextAnswer>, CmdError> {
        let tab = require_view(script_tab(ctx, p.id)?)?;
        let reply = ctx.pending(Wait::Eval(tab.id));
        ctx.effect(Effect::Eval {
            tab: tab.id,
            script: page_text_script(),
            reply,
            max_units: MAX_PAGE_TEXT_UNITS + 1,
        });
        ctx.effect(Effect::Timer {
            after_ms: PAGE_TIMEOUT_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}

// ---- page.editing -----------------------------------------------------------------------------

/// How long `page.editing` waits for the page: short, because a key press waits for it (`page.text`
/// waits 10 s). A page that is slower than this is not asked again: the window does nothing.
pub const EDITING_TIMEOUT_MS: u64 = 2_000;

/// What `page.editing` runs in the page's isolated world: `'editable'` when the person may be typing
/// in the page, `'no'` when they are not. A page that does not have the keyboard (the person clicked
/// the sidebar or the address field: `document.hasFocus()` is false) has no active editable, however
/// stale its `activeElement` is. Otherwise the element that has the focus decides: a text field, a
/// text area, a content-editable element (the body of a content-editable page, or one in
/// `designMode`, included) or an open shadow root's focused one is editable; so is whatever a page
/// cannot be looked into for, which fails closed: a frame (Google Docs types in one), a custom
/// element (it may hold a field in a closed shadow root) and shadow roots nested deeper than eight.
/// A button, a link, a check box and the like, and a body that is not editable, are `'no'`.
const EDITING_SCRIPT: &str = "(function () {\
 if (!document.hasFocus()) { return 'no'; }\
 var e = document.activeElement, depth = 0;\
 while (e && e.shadowRoot && e.shadowRoot.activeElement && depth < 8) { e = e.shadowRoot.activeElement; depth++; }\
 if (!e) { return 'no'; }\
 if (e.shadowRoot && e.shadowRoot.activeElement) { return 'editable'; }\
 if (e === document.body || e === document.documentElement) {\
  return (document.designMode === 'on' || e.isContentEditable) ? 'editable' : 'no';\
 }\
 var tag = (e.tagName || '').toLowerCase();\
 if (tag.indexOf('-') > 0 || tag === 'iframe' || tag === 'frame' || tag === 'textarea') { return 'editable'; }\
 if (tag === 'input') {\
  var t = (e.type || 'text').toLowerCase();\
  var not = ['button', 'checkbox', 'radio', 'submit', 'reset', 'image', 'file', 'range', 'color', 'hidden'];\
  return not.indexOf(t) < 0 ? 'editable' : 'no';\
 }\
 return e.isContentEditable ? 'editable' : 'no';\
})()";

/// What `page.editing` asks the page (public so the web engine's window test can run the very
/// script).
pub fn page_editing_script() -> &'static str {
    EDITING_SCRIPT
}

/// The most units of the page's answer that cross into the browser (`'editable'` is eight).
const EDITING_MAX_UNITS: usize = 16;

/// `page.editing {id?}`, UI only: is the person typing in the page of the tab (the selected one by
/// default)? Answers `"editable"` or `"no"`, later, from the page (`Wait::Eval`, like `page.text`):
/// Paste and Go asks it before it goes, so ⇧⌘V never navigates away from a page being edited.
/// `Unavailable` for a tab with no web page (blank, an Emblem page, a reading view); `Timeout` after
/// `EDITING_TIMEOUT_MS`.
pub(crate) struct PageEditing;

impl Command for PageEditing {
    const ID: &'static str = "page.editing";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = PageTextAnswer;

    fn examples() -> Vec<Example<MaybeTab>> {
        vec![
            Example::ok(
                MaybeTab { id: None },
                "is the selected page being typed in?",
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

    fn run(ctx: &mut Ctx<'_>, p: MaybeTab) -> Result<Outcome<PageTextAnswer>, CmdError> {
        let tab = require_view(target(ctx, p.id)?)?;
        if tab.is_reader() {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                "a reading view has no field to type in",
            ));
        }
        let reply = ctx.pending(Wait::Eval(tab.id));
        ctx.effect(Effect::Eval {
            tab: tab.id,
            script: EDITING_SCRIPT.to_owned(),
            reply,
            max_units: EDITING_MAX_UNITS,
        });
        ctx.effect(Effect::Timer {
            after_ms: EDITING_TIMEOUT_MS,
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
    /// The file name only: 1 to 64 of `A-Z a-z 0-9 . _ -`, ending in `.png`, not starting with a
    /// dot.
    pub name: String,
    /// Draw host-side set-of-marks boxes and ref labels directly onto the PNG bytes (test worlds
    /// only, ADR-009 Slice 1f). Never mutates the page DOM.
    #[serde(default)]
    pub marks: bool,
    /// Crop the screenshot to the bounding box of snapshot ref `e<N>` (test worlds only, ADR-009
    /// Slice 1f).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
}

/// The most characters a screenshot's file name may have.
const MAX_NAME_LEN: usize = 64;

/// `name` if it is a file name this command may ask the web engine to write: 1 to 64 of
/// `[A-Za-z0-9._-]`, ending in `.png`, not starting with a dot. No `/`, no `..`, no NUL, nothing
/// that is a path, so the file lands in the screenshots folder of the world and nowhere else
/// (`Effect::Screenshot`).
fn screenshot_name(name: &str) -> Result<&str, CmdError> {
    let chars_ok = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if name.is_empty()
        || name.len() > MAX_NAME_LEN
        || !chars_ok
        || name.starts_with('.')
        || !name.ends_with(".png")
    {
        return Err(CmdError::bad_params(
            "name must be a file name: 1 to 64 of A-Z a-z 0-9 . _ -, ending in .png, not starting with a dot",
        ));
    }
    Ok(name)
}

/// `page.screenshot {id, name}`, SCRIPT: writes a picture of the page to the file `name` in the
/// screenshots folder of the world (`<world folder>/screenshots/<name>`, which the web engine
/// makes and writes with `O_NOFOLLOW`: see `Effect::Screenshot`). `name` is a file name only,
/// never a path, so a script cannot make the browser overwrite a file elsewhere. Answers `null`,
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
                    name: "emblem-shot.png".to_owned(),
                    marks: false,
                    ref_id: None,
                },
                "a picture of tab 1, in the world's screenshots folder",
            ),
            Example::err(
                ScreenshotParams {
                    id: TabId(1),
                    name: "../shot.png".to_owned(),
                    marks: false,
                    ref_id: None,
                },
                ErrorCode::BadParams,
                "a file name, not a path",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ScreenshotParams) -> Result<Outcome<()>, CmdError> {
        let name = screenshot_name(&p.name)?.to_owned();
        if p.marks || p.ref_id.is_some() {
            if !ctx.state().world_is_test {
                return Err(CmdError::new(
                    ErrorCode::Unavailable,
                    if ctx.state().settings.agent_access {
                        super::AGENT_CANT_MARK_HERE
                    } else {
                        super::AGENT_TEST_WORLD_ONLY
                    },
                ));
            }
            if !ctx.caps().agent_screenshot_marks {
                return Err(CmdError::new(
                    ErrorCode::Unavailable,
                    super::AGENT_CANT_MARK_HERE,
                ));
            }
            if let Some(ref rid) = p.ref_id
                && (!super::is_valid_ref(rid) || rid.contains(':'))
            {
                return Err(CmdError::bad_params(
                    "ref_id must be a main-frame ref e<N> from snapshot",
                ));
            }
            let tab = require_view(script_tab(ctx, p.id)?)?;
            let reply = ctx.pending(Wait::Eval(tab.id));
            ctx.effect(Effect::AgentScreenshot {
                tab: tab.id,
                name,
                marks: p.marks,
                ref_id: p.ref_id,
                reply,
            });
            ctx.effect(Effect::Timer {
                after_ms: PAGE_TIMEOUT_MS,
                reply,
            });
            return Ok(Outcome::Pending(reply));
        }
        let tab = require_view(script_tab(ctx, p.id)?)?;
        let reply = ctx.pending(Wait::Eval(tab.id));
        ctx.effect(Effect::Screenshot {
            tab: tab.id,
            name,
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

/// `tab.wait {id, timeout_ms}`, SCRIPT: answers `null` when the tab has finished loading.
/// - A tab that has a view and is not loading (`Tab::loading`) answers at once, with no wait and
///   no timer: its load ended before the call, and `LoadFinished` will not come again.
/// - A tab that is loading answers later, on `WebEvent::LoadFinished`, or `Timeout` after
///   `timeout_ms`. It is `NotFound` if the tab is closed meanwhile and `WebEngine` if its page
///   crashes.
/// - A tab with no view (a record, a sleeping or a crashed tab) has no page to wait for:
///   `Unavailable` at once, as for `page.text`. Select it first.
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
                "wait up to 5 s for tab 1 to load (at once if it has)",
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
        let tab = require_view(script_tab(ctx, p.id)?)?;
        if !tab.loading {
            return Ok(Outcome::Ready(()));
        }
        let reply = ctx.pending(Wait::Loaded(tab.id));
        ctx.effect(Effect::Timer {
            after_ms: p.timeout_ms,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}
