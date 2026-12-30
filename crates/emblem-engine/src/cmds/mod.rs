//! The commands of the browser, by entity. `all()` is what `Registry::build` takes at start and
//! what the `commands-complete` gate (`cargo xtask verify`) checks; the app builds its registry
//! from `all()` only.
//!
//! A command file builds its specs only through `spec::<C>()`, so the policy of each command
//! (surfaces, access, `available`) is the one its own constants state.
//!
//! - `tab`: one tab (`tab.new`, `tab.close`, `tab.select`, `tab.navigate`, ..., and the internal
//!   `tab.webEvent`, which turns what the web engine reports into events: crash recovery, R5);
//! - `tab_menu`: the Tabs and Edit menus' own commands, for the window only (`tab.duplicate`,
//!   `tab.copyAddress`, `tab.copyCleanLink`, `tab.closeOthers`); the two copies ask the app to write
//!   the clipboard (`Effect::CopyText`);
//! - `zoom`: page zoom (`page.zoom {step, id?}`, UI only, `⌘+` `⌘-` `⌘0`), per tab and per site
//!   (`emblem_domain::zoom`; a site's level is written, a private tab's never, #9); the web engine
//!   shows the level (`Effect::SetPageZoom`); `zoom.remove {host}` and `zoom.clear`, UI only, are
//!   the list in Settings;
//! - `tabs`: the lifecycle of all of them (`tabs.tick`, `tabs.memoryPressure`, R1);
//! - `window`: the window (`window.toggleTabsPosition`, `window.toggleSidebar`,
//!   `window.setSidebarWidth`, `window.probe`);
//! - `session`: `session.restore`, the strip at start;
//! - `field`: the address field (`field.focus`, `field.suggest`, `field.submit`);
//! - `shield`: `shield.pause` and `shield.install` (the Shield rules, `InstallRules` or
//!   `RemoveRules`);
//! - `page`: what a script reads of a page and waits for (`page.text`, `page.screenshot`,
//!   `tab.wait`), each `Pending` with a timeout;
//! - `find`: find on page (`page.find {id, query, case, word, step}`, `page.findEnd {id}`; UI and
//!   SCRIPT), `Pending` with a 5 s timeout: the answer is `{index, total, capped}`;
//! - `dialog`: dialogs held per tab (`dialog.answer`, UI only; `dialog.answerForTest`, test
//!   worlds), and what a page's `alert`, a sign-in, a certificate error or a link for another app
//!   puts on its tab;
//! - `download`: downloads (`download.pause`, `resume`, `cancel`, `reveal`, `remove`, `clear`,
//!   UI only; `download.startForTest`, test worlds), and what the web engine reports of them;
//! - `history`: the history page (`history.search`, `remove`, `clear`, UI only; clearing is erased
//!   and compacted on disk; `history.clearForTest`, test worlds, is `history.clear` for the bench);
//! - `data`: cookies, site data and the cache of the profile (`data.clear`, UI only, `Pending` until
//!   the web engine is done);
//! - `bookmark`: the person's bookmarks (`bookmark.add`, `move`, `rename`, `remove`, `newFolder`,
//!   `import`, `export`, UI only; the app does the file pickers; `bookmark.addForTest`, test
//!   worlds, is `bookmark.add` for the bench);
//! - `settings`: the Settings page's one command (`settings.set {key, value}`, UI only; it checks
//!   the value against the field's kind in the blueprint's schema, refuses a change that would
//!   break a safety rule, and saves the whole settings; `settings.setForTest`, test worlds, is the
//!   same for the bench: a script on a real world still cannot change a setting);
//! - `internal`: the internal pages (`page.open`, UI only: `emblem://history`, `bookmarks`,
//!   `downloads`, `settings`), tabs the window draws with `Life::Internal` and no web view;
//! - `reader`: reading mode (`reader.toggle` {id?}, UI only, ⇧⌘R; `reader.toggleForTest`, test
//!   worlds; the engine's own `reader.finish`): a reader tab (`emblem://reader?tab=N`) that is a
//!   web view of the article, never an internal page, `Pending` with a 5 s timeout while the
//!   page's HTML is asked for;
//! - `curtain`: hide anything (`curtain.pick` {id?}, UI only, ⇧⌘H, `Pending` with a 60 s timeout
//!   while the person chooses an element; `curtain.list`, UI only, ⇧⌘U, opens `emblem://hidden`;
//!   `curtain.remove` {host, index, selector}, UI only; the engine's own `curtain.finish` and
//!   `curtain.sync`; `curtain.hideForTest`, test worlds): rules per host, written for a normal tab
//!   and kept in the tab for a private or bench one (R4), applied by the web engine as a style
//!   sheet from the first paint;
//! - `pip`: picture in picture (`pip.toggle` {id?}, UI only, ⇧⌘P, `Pending` with a 5 s timeout while
//!   the page floats its video; `pip.toggleForTest`, test worlds; the engine's own `pip.finish`, run
//!   on the page's answer, and `pip.leave`, run after a tab switch when the `float_on_leave` flag is
//!   on): the tabs that float a video are kept awake by the sleeper (`Tab::pip`, R1);
//! - `live_work`: what keeps a page's tab awake (`Hold`): sound, camera and microphone, typed text;
//!   the engine's own `tab.askLiveWork` asks a page that left the screen;
//! - `spaces` and `profiles` (P5, behind the `spaces` flag): the space commands (`space.*`,
//!   `tab.moveToSpace`) and the profile commands (`profile.new`, `rename`, `switch`,
//!   `delete`: UI and SCRIPT; a switch destroys the leaving profile's views and hands over to the app,
//!   `Effect::SwitchProfile`, which installs the new state with `Engine::install_state`);
//! - `update`: the signed updater (F15): `update.start` and `update.check` (the engine's own: the
//!   first check 60 s after launch, then one a day, each a one-shot timer), `update.checkNow` and
//!   `update.install` (UI only, `Pending` with a timeout), `update.finish` (the engine's own, run on
//!   what the app answered), and `update.checkForTest` and `update.installForTest` (test worlds).
//!   With no feed or key in the build nothing runs at all (R6);
//! - `vault` (P4, behind the `passwords` flag): the sixteen `vault.*` commands, UI or internal only
//!   (R3: `Registry::build` refuses one on the script surface), and what the forms script reports
//!   (`vault::on_web_event`, from `tab.webEvent`);
//! - `split` (#28, with the `split_view` flag, on by default): the six `split.*` commands (`split.open`,
//!   `focus`, `swap`, `separate`, `closeBoth`, `resize`), UI and SCRIPT; two pages side by side;
//! - `windows` (#29, behind the `several_windows` flag): `window.new`, `focus`, `close`, `reopen`,
//!   `list`, `setFrame` and `tab.moveToWindow`; the windows themselves are the app's to draw.
//!
//! **Who holds a web view (R1).** Only the tabs on screen (the selected tab, and in split view its
//! partner: `BrowserState::on_screen`) and `Background` tabs. A command that
//! selects a tab asks `lifecycle::on_select` and carries out its `Wake` (`wake_effect`); a tab
//! opened in the background with an address gets its view at once and `last_used = now` (its
//! `TabOpened`), so it does not sleep at the next tick; a script's `tab.navigate` wakes the tab it
//! names, off screen too (#168); nothing else wakes a tab that is off screen. **A blank tab (no address: ⌘T, `tab.new {}`, the one a last close or an empty space
//! leaves) holds no view**: it is a `Record` with no address (`Tab::is_blank`), the window draws its
//! new-tab page, and its first navigation (`navigate_tab`) makes the view (P6, `tests/blank_tab.rs`).
//! A pop-up has the view its page made, with or without an address. An internal
//! page (`Life::Internal`) never holds one: no opener, wake, tick or restore makes it a view. A
//! reader tab does, and wakes from the page the state keeps for it (`Effect::CreateReaderView`).

mod agent;
pub mod agent_diag;
mod agent_diff;
mod agent_frame_aim;
mod agent_marks;
mod bookmark;
mod curtain;
mod data;
mod dialog;
mod download;
mod field;
mod find;
mod history;
mod internal;
mod live_work;
mod page;
mod page_tools;
mod pip;
mod popup;
mod profiles;
mod reader;
mod session;
mod settings;
mod shield;
mod spaces;
mod split;
mod tab;
mod tab_menu;
mod tabs;
mod update;
mod vault;
mod window;
mod windows;
mod zoom;

pub use agent::{
    ACT_TIMEOUT_MS, ACT_UNREAD_PREFIX, AGENT_ACCESS_OFF, AGENT_ACT_ASKED, AGENT_ADDRESS_USERINFO,
    AGENT_APPROVAL_TEST_ONLY, AGENT_ASK_WAITING, AGENT_CANT_ACT_HERE, AGENT_CANT_FRAMES_HERE,
    AGENT_CANT_MAP_HERE, AGENT_CANT_MARK_HERE, AGENT_CONFIRM_ASK_MS, AGENT_CONFIRM_CANT_PROVE,
    AGENT_CONFIRM_DECLINED, AGENT_CONFIRM_PAGE_CHANGED, AGENT_CONFIRM_SESSION_ENDED,
    AGENT_FILL_ASKED, AGENT_FRAME_NO_ORIGIN, AGENT_INTERNAL_PAGE, AGENT_NEEDS_SESSION,
    AGENT_NO_SPACE, AGENT_NO_WEB_ORIGIN, AGENT_ONE_ASK_PER_CALL, AGENT_ORIGIN_ASK_MS,
    AGENT_ORIGIN_DENIED, AGENT_ORIGIN_SESSION_ENDED, AGENT_QUESTION_WAITS, AGENT_SESSION_ASK_MS,
    AGENT_SESSION_DENIED, AGENT_SPACE_NO_ROOM, AGENT_STOPPED, AGENT_TEST_WORLD_ONLY,
    AGENT_TOO_MANY_CALLS, AgentActOutput, AgentAction, AgentCapabilitiesAnswer,
    AgentCapabilityFlags, AgentConsoleMessagesOutput, AgentEnableShimOutput, AgentFillFormOutput,
    AgentFindRefsOutput, AgentFormField, AgentHandleDialogOutput, AgentNetworkBodyKind,
    AgentNetworkRequestOutput, AgentNetworkRequestsOutput, AgentOriginAnswer, AgentPageInfoOutput,
    AgentRefMatch, AgentRequestOriginParams, AgentSessionAnswer, AgentSessionSpace,
    AgentSnapshotOutput, AgentStorageKind, AgentStorageOutput, AgentWaitCondition,
    AgentWaitForOutput, DEFAULT_DIAG_LIMIT, DEFAULT_FIND_REFS_MAX, DEFAULT_SNAPSHOT_CHARS,
    DEFAULT_WAIT_FOR_TIMEOUT_MS, DetectedFramework, FRAME_NOT_FOUND_MESSAGE, FillFieldResult,
    FrameSummary, LocateOutcome, MAX_ACT_KEYS_CHARS, MAX_ACT_VALUE_BYTES, MAX_DIAG_LIMIT,
    MAX_FILL_FORM_FIELDS, MAX_FIND_REFS_QUERY_CHARS, MAX_FIND_REFS_RESULTS, MAX_SNAPSHOT_CHARS,
    MAX_SNAPSHOT_EVAL_UNITS, MAX_WAIT_FOR_TIMEOUT_MS, MIN_WAIT_FOR_TIMEOUT_MS, NOT_BUILT_YET,
    PageFrameInfo, PageScriptInfo, PageSourceMapsInfo, SNAPSHOT_TIMEOUT_MS, STALE_REF_MESSAGE,
    STALE_SNAPSHOT_MESSAGE, SnapshotMode, StorageEntry, WebVitalsInfo, agent_act_locate_script,
    agent_act_script, agent_cancel_script, agent_facts_script, agent_fill_form_script,
    agent_find_refs_script, agent_snapshot_script, agent_snapshot_script_for_frame,
    agent_wait_for_body, build_agent_shim_script, build_agent_storage_script, facts_frame,
    format_agent_act_result, frame_needs_grant, is_valid_frame_id, is_valid_ref,
    parse_agent_act_locate, parse_snapshot_id, redact_page_info_output, redact_storage_output,
};
pub(crate) use agent::{
    NEEDS_A_RUNNING_PAGE, parse_agent_act_payload, parse_agent_facts_payload,
    parse_agent_fill_form_payload, parse_agent_find_refs_payload, parse_agent_snapshot_payload,
    parse_agent_wait_for_payload,
};
pub use agent_diag::{
    AgentDiagCache, ConsoleEntry, DEFAULT_BODY_MAX_BYTES, HARD_BODY_MAX_BYTES,
    MAX_CONSOLE_BYTES_PER_TAB, MAX_CONSOLE_BYTES_TOTAL, MAX_CONSOLE_PER_TAB,
    MAX_NETWORK_BYTES_PER_TAB, MAX_NETWORK_BYTES_TOTAL, MAX_NETWORK_PER_TAB, NetworkEntry,
    NetworkFilter, NetworkRequestSummary,
};
pub use agent_diff::{
    MAX_SNAPSHOT_BYTES_PER_TAB, MAX_SNAPSHOT_BYTES_TOTAL, MAX_SNAPSHOTS_PER_TAB, SnapshotCache,
    diff_trees,
};
pub use agent_frame_aim::{FrameAim, FrameAimStep};
pub use agent_marks::{
    MARK_COLOR, MARK_TEXT_COLOR, MAX_SCREENSHOT_MARKS, MarkRect, MarksPayload, agent_marks_script,
    crop_png_to_rect, parse_agent_marks_payload, render_marks_on_png,
};
pub use curtain::NO_SHEETS_MESSAGE;
pub(crate) use curtain::{MAX_LABEL_BYTES, PickResult};
pub use data::CLEAR_BACKSTOP_MS;
pub use field::NO_SUCH_PAGE;
pub(crate) use live_work::can_be_asked;
pub use live_work::{LIVE_WORK_SCRIPT, LIVE_WORK_WORD_UNITS, LiveWorkAnswer};
pub(crate) use page::text_answer;
pub use page::{EDITING_TIMEOUT_MS, MAX_PAGE_TEXT_UNITS, page_editing_script, page_text_script};
pub use page_tools::{CANNOT_MUTE, SAVE_BACKSTOP_MS, SAVE_TIMEOUT_MS, suggested_file_name};
pub use pip::{NO_PIP_MESSAGE, NO_VIDEO_PAGE};
pub use profiles::{CLOSE_PRIVATE_FIRST, DOWNLOADS_STOPPED, MAX_PROFILES};
pub use reader::{NO_READER_MESSAGE, page_script as reader_page_script};
pub(crate) use spaces::MAX_SPACES;
pub use split::{CANT_SPLIT_MESSAGE, NO_SPLIT_MESSAGE, SplitShown};
pub(crate) use tab::clean_url;
pub use tab_menu::markdown_link;
pub use update::{
    CHECK_INTERVAL_MS, CHECK_TIMEOUT_MS, FIRST_CHECK_MS, INSTALL_TIMEOUT_MS, NO_UPDATE_MESSAGE,
};
pub(crate) use update::{Finished, UpdateReport};
pub use windows::{CLOSE_OTHER_WINDOWS_FIRST, LAST_WINDOW, ONLY_TAB, ONLY_TABS, OTHER_SPACE};
pub(crate) use zoom::level_for_new_view;

use emblem_domain::tabs::lifecycle;
use std::borrow::Cow;

use emblem_domain::{BrowserState, Event, Life, Space, Strip, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, SpaceId, StoreKey, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CmdError, CommandSpec, Ctx, Effect, Surface};

/// Every command of this build, in groups; the order of the groups and of the specs in each is
/// the order of `Registry::iter`.
pub fn all() -> Vec<Vec<CommandSpec>> {
    vec![
        tab::all(),
        tab_menu::all(),
        tabs::all(),
        window::all(),
        session::all(),
        field::all(),
        shield::all(),
        page::all(),
        page_tools::all(),
        find::all(),
        internal::all(),
        reader::all(),
        curtain::all(),
        pip::all(),
        live_work::all(),
        update::all(),
        popup::all(),
        dialog::all(),
        download::all(),
        history::all(),
        data::all(),
        bookmark::all(),
        settings::all(),
        zoom::all(),
        spaces::all(),
        profiles::all(),
        vault::all(),
        split::all(),
        windows::all(),
        agent::all(),
    ]
}

/// The params of a command that takes none: `{}`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoParams {}

/// `{ id? }`: a tab, the selected one when left out.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaybeTab {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
}

/// `{ id }`: one tab.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OneTab {
    pub id: TabId,
}

/// Is `tab` one a script may not see (R4, ADR-001 F13)? A private tab, on the script surface of a
/// real world: it is not in `window.probe` or in `field.suggest`, a command that names it by `id`
/// (or by being selected) says `NotFound`, and the selection steps go over it
/// (`tab.selectIndex`, `selectNext`, `selectPrev`). A test world shows it (R9), and the window
/// always does.
///
/// **Space scope (ADR-010 decision 4, MCP 3d-ii).** For an approved agent session, a tab of a space
/// outside the session's scope is hidden exactly as a private tab is (`Ctx::may_use_space`), and so
/// is a tab no strip holds.
pub(crate) fn hidden_from_script(ctx: &Ctx<'_>, tab: &Tab) -> bool {
    (tab.private && script_on_real_world(ctx)) || !in_scope(ctx, tab.id)
}

/// Is the tab `id` in a space the call may use? Always, but for an agent session (MCP 3d-ii):
/// then the tab must be in a strip of a space of its scope.
fn in_scope(ctx: &Ctx<'_>, id: TabId) -> bool {
    ctx.agent().is_none()
        || ctx
            .state()
            .space_holding(id)
            .is_some_and(|space| ctx.may_use_space(space))
}

/// Where an agent session's `tab.new` opens (MCP 3d-ii): the Agent Space when it is in the
/// session's scope, else the first space of its scope in the profile's order; `None` when no space
/// of its scope is left (the person deleted them during the session).
pub(crate) fn agent_home_space<'a>(ctx: &Ctx<'a>) -> Option<&'a Space> {
    let spaces = &ctx.state().spaces;
    spaces
        .agent_space()
        .filter(|s| ctx.may_use_space(s.id))
        .or_else(|| spaces.list().iter().find(|s| ctx.may_use_space(s.id)))
}

/// Is the call a script's, in a world that is not a test world? There private tabs are out of
/// its reach (`hidden_from_script`). An approved agent session counts as one in a test world too
/// (ADR-010 decision 4, MCP 3d-i): the person approved it through the same sheet as on the real
/// profile (`agent.requestSession {approval: true}`), so it is held to the real profile's rules
/// and never sees a private tab.
pub(crate) fn script_on_real_world(ctx: &Ctx<'_>) -> bool {
    ctx.surface() == Surface::Script && (!ctx.state().world_is_test || ctx.agent().is_some())
}

/// A script on a real world cannot open a private tab (it could not name it afterwards, and it
/// would hold the id of one): `Unavailable`, "private tabs are not scriptable here", the same
/// words from every command that can open one (`tab.new`, `tab.newPrivate`, `field.submit`).
/// Test worlds and the window may.
pub(crate) fn refuse_private_for_script(ctx: &Ctx<'_>) -> Result<(), CmdError> {
    if script_on_real_world(ctx) {
        Err(CmdError::new(
            ErrorCode::Unavailable,
            "private tabs are not scriptable here",
        ))
    } else {
        Ok(())
    }
}

/// The tab `id` names, or the selected one; `NotFound` when there is none. For a script on a real
/// world a private tab is none, named by `id` or selected (`hidden_from_script`): the error is
/// the one for a tab that was never there, so a script cannot tell a private tab from no tab.
///
/// An agent session (MCP 3d-ii) may also name a tab of a space that is not on screen, if that space
/// is in its scope: it works on the tab where it is, and the person's space does not change. A tab
/// of a space outside its scope is none, as a private tab is.
pub(crate) fn target<'a>(ctx: &Ctx<'a>, id: Option<TabId>) -> Result<&'a Tab, CmdError> {
    let state = ctx.state();
    let strip = &state.strip;
    match id {
        Some(id) => if ctx.agent().is_some() {
            state.strip_holding(id).and_then(|s| s.get(id))
        } else {
            strip.get(id)
        }
        .filter(|t| !hidden_from_script(ctx, t))
        .ok_or_else(|| CmdError::not_found(format!("no tab {}", id.0))),
        None => strip
            .selected_tab()
            .filter(|t| !hidden_from_script(ctx, t))
            .ok_or_else(|| CmdError::not_found("no tab is selected")),
    }
}

/// The tab `id` when the window shows it aside, and the space it is in: a tab of the Agent Space
/// drawn after the person's while the `spaces` flag is off, or one of the first space's while the
/// person is in the Agent Space (`BrowserState::agent_aside`). Only for the window (`Surface::Ui`):
/// a script and an agent session name tabs as before.
pub(crate) fn aside_tab<'a>(ctx: &Ctx<'a>, id: Option<TabId>) -> Option<(SpaceId, &'a Tab)> {
    if ctx.surface() != Surface::Ui || ctx.agent().is_some() {
        return None;
    }
    let id = id?;
    let state = ctx.state();
    let space = state.aside_space_of(id)?;
    Some((space, state.parked.get(&space)?.get(id)?))
}

/// The strip as the caller may see it: the whole one, except for a script on a real world, which
/// sees the tabs that are not private, in order, with the selection only if it is one of them
/// (a private selected tab counts as no selection). The selection steps (`tab.selectIndex`,
/// `selectNext`, `selectPrev`) count and move in this strip, so they never land on a private tab
/// or answer its id.
pub(crate) fn visible_strip<'a>(ctx: &Ctx<'a>) -> Cow<'a, Strip> {
    let strip = &ctx.state().strip;
    if !script_on_real_world(ctx) {
        return Cow::Borrowed(strip);
    }
    // An agent session sees no tab of the space on screen when that space is not in its scope.
    let in_scope = ctx.may_use_space(ctx.state().spaces.current());
    Cow::Owned(Strip {
        tabs: strip
            .tabs
            .iter()
            .filter(|t| in_scope && !t.private)
            .cloned()
            .collect(),
        selected: strip
            .selected_tab()
            .filter(|t| in_scope && !t.private)
            .map(|t| t.id),
        closed: Vec::new(),
        splits: Vec::new(),
    })
}

/// What gives `tab` a web view again (`Transition::Wake`):
/// - `Record` with an address: a new view at its URL;
/// - `Record` with none, a blank tab (`Tab::is_blank`): nothing. The window draws its new-tab page,
///   and its first navigation (`tab.navigate`, `field.submit`) makes the view (P6: a blank tab
///   costs no web view, R1);
/// - `Sleeping`: the view the web engine kept the state of (`RestoreView`; if the web engine
///   refuses it for the selected tab, the engine gives the tab a fresh view at its URL);
/// - `Crashed`: a new view at its URL. A crashed tab has no view, in the state or in the web
///   engine (its view was destroyed with the crash), so the new one is clean; it takes the tab
///   back to `Active` and clears `reload_spent` (R5);
/// - a reader tab (`Record`, `Sleeping` or `Crashed`): a new reading view from the page the state
///   keeps for it (`CreateReaderView`), never a restored interaction state (that would load the
///   page's address from the network) and never a view of its `emblem://reader` URL; nothing when
///   the state has no page for it;
/// - `Active`, `Background`: nothing, it has one;
/// - `Internal`: nothing, ever: the window draws an internal page, and it never has a view.
pub(crate) fn wake_effect(state: &BrowserState, tab: &Tab) -> Option<Effect> {
    wake_effect_in(state, tab, space_of(state, tab))
}

/// `wake_effect` for a tab that is, or is about to be, in `space` (a command that enters a space and
/// wakes a tab of it in one go: the state it reads is still the one before the switch).
pub(crate) fn wake_effect_in(state: &BrowserState, tab: &Tab, space: &Space) -> Option<Effect> {
    if tab.is_reader() && !tab.life.has_view() && tab.life != Life::Internal {
        return state
            .readers
            .of_tab(tab.id)
            .map(|page| Effect::CreateReaderView {
                tab: tab.id,
                source: page.url.clone(),
                html: page.html.clone(),
            });
    }
    match tab.life {
        Life::Record if tab.is_blank() => None,
        Life::Record | Life::Crashed { .. } => Some(Effect::CreateView {
            tab: tab.id,
            url: tab.url.clone(),
            private: tab.private,
            share_store_with: None,
            store: store_key_in(state, tab, space),
        }),
        Life::Sleeping => Some(Effect::RestoreView { tab: tab.id }),
        Life::Active | Life::Background | Life::Internal => None,
    }
}

/// The space `tab` is in: the one whose strip holds it (the current space's, or a parked one's),
/// else the current space (a tab that is being opened goes in the current space).
pub(crate) fn space_of<'a>(state: &'a BrowserState, tab: &Tab) -> &'a Space {
    state
        .space_holding(tab.id)
        .and_then(|id| state.spaces.get(id))
        .unwrap_or_else(|| state.spaces.current_space())
}

/// Which WebKit data store a hidden page view of `tab` is made on (`Effect::CreateView::store`), the
/// one place that says it (every `CreateView` asks here, a wake from a parked space included):
///
/// - a private tab: `World`, which the web engine ignores (a private tab has a store of its own that
///   keeps nothing, R4);
/// - a tab of a space that shares the profile's sign-ins: `World` for the Personal profile (today's
///   store), `Profile(id)` for any other;
/// - a tab of a signed-out space: `Space(profile, space)`, a store of its own.
///
/// The tab's space is the one whose strip holds it, found through the strips (a parked tab keeps its
/// own space's store), and the current space for a tab no strip has yet.
pub(crate) fn store_key_for(state: &BrowserState, tab: &Tab) -> StoreKey {
    store_key_in(state, tab, space_of(state, tab))
}

/// `store_key_for` for a tab that is in `space`, whichever strip holds it now.
pub(crate) fn store_key_in(state: &BrowserState, tab: &Tab, space: &Space) -> StoreKey {
    if tab.private {
        return StoreKey::World;
    }
    let profile = state.profiles.current();
    if !space.shares_sign_ins {
        StoreKey::Space(profile.clone(), space.id)
    } else if profile.is_personal() {
        StoreKey::World
    } else {
        StoreKey::Profile(profile.clone())
    }
}

/// Every WebKit data store of the current profile: the one its spaces share, then one for each
/// signed-out space, whether or not a tab is open on it.
pub(crate) fn store_keys_of_profile(state: &BrowserState) -> Vec<StoreKey> {
    let profile = state.profiles.current();
    let shared = if profile.is_personal() {
        StoreKey::World
    } else {
        StoreKey::Profile(profile.clone())
    };
    let own = state
        .spaces
        .list()
        .iter()
        .filter(|space| !space.shares_sign_ins)
        .map(|space| StoreKey::Space(profile.clone(), space.id));
    std::iter::once(shared).chain(own).collect()
}

/// Selects `id` (stamping it and the tab it leaves with `now`, `Event::TabSelected`) and wakes it
/// as `lifecycle::on_select` says. `next` is the tab as the state has it before the event; its
/// life is what `on_select` reads, and selecting does not change a life without a view.
///
/// In split view (#28) its partner is on screen with it, and is woken too (`wake_partner`).
pub(crate) fn select_and_wake(ctx: &mut Ctx<'_>, next: &Tab) {
    let prev = ctx.state().strip.selected_tab();
    ctx.emit(Event::TabSelected {
        id: next.id,
        at: ctx.now(),
    });
    wake(ctx, prev, next);
    let strip = &ctx.state().strip;
    wake_partner(ctx, strip, next.id, None);
}

/// `select_and_wake` for a tab that is, or is about to be, in `space` (a command that fills a space
/// it then shows: the state it reads is still the one before, so the tab's space is named).
/// Its partner is the caller's to wake (`wake_partner`), from the strip the command shows.
pub(crate) fn select_and_wake_in(ctx: &mut Ctx<'_>, next: &Tab, space: &Space) {
    ctx.emit(Event::TabSelected {
        id: next.id,
        at: ctx.now(),
    });
    for t in lifecycle::on_select(None, next) {
        if let lifecycle::Transition::Wake(id) = t
            && id == next.id
            && let Some(effect) = wake_effect_in(ctx.state(), next, space)
        {
            ctx.effect(effect);
        }
    }
}

/// Split view (#28, plan decision 4): `focused` is about to be the selected tab of `strip` (the
/// strip as it will be: the state's own, or one a command is about to show), so with the
/// `split_view` flag on its partner is on screen too, and is woken as a selected tab would be
/// (`lifecycle::on_select`): a sleeping one restored, a record or a crashed one made again. On the
/// data store of `space` when it is named (a strip that is not the state's yet), else of its own
/// space. Nothing without the flag or a pair.
pub(crate) fn wake_partner(
    ctx: &mut Ctx<'_>,
    strip: &Strip,
    focused: TabId,
    space: Option<&Space>,
) {
    if ctx.state().settings.flags.split_view {
        wake_partner_anyway(ctx, strip, focused, space);
    }
}

/// `wake_partner` whatever the flag says now (a command that turns it on: the state it reads has
/// it off still).
pub(crate) fn wake_partner_anyway(
    ctx: &mut Ctx<'_>,
    strip: &Strip,
    focused: TabId,
    space: Option<&Space>,
) {
    let Some(partner) = strip.partner_of(focused).and_then(|id| strip.get(id)) else {
        return;
    };
    for t in lifecycle::on_select(None, partner) {
        if let lifecycle::Transition::Wake(id) = t
            && id == partner.id
        {
            let effect = match space {
                Some(space) => wake_effect_in(ctx.state(), partner, space),
                None => wake_effect(ctx.state(), partner),
            };
            if let Some(effect) = effect {
                ctx.effect(effect);
            }
        }
    }
}

/// The wakes `lifecycle::on_select` asks for when `next` becomes the selected tab.
pub(crate) fn wake(ctx: &mut Ctx<'_>, prev: Option<&Tab>, next: &Tab) {
    for t in lifecycle::on_select(prev, next) {
        if let lifecycle::Transition::Wake(id) = t
            && id == next.id
            && let Some(effect) = wake_effect(ctx.state(), next)
        {
            ctx.effect(effect);
        }
    }
}

/// What a command for test worlds only says when it is called anywhere else (`test_world_only`).
/// `Engine::list` knows such a command by it.
pub(crate) const ONLY_IN_A_TEST_WORLD: &str = "only in a test world";

/// `available` of a command for test worlds only (R9). It must be the first thing the command's
/// `available` checks: `Engine::list` leaves a command that says `ONLY_IN_A_TEST_WORLD` out of
/// what a script on a real world is told it may call.
pub(crate) fn test_world_only(world_is_test: bool) -> Result<(), DisabledReason> {
    if world_is_test {
        Ok(())
    } else {
        Err(DisabledReason {
            code: ErrorCode::Unavailable,
            message: ONLY_IN_A_TEST_WORLD,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Registry;

    #[test]
    fn every_module_of_commands_has_its_group() {
        // One group per module declared above (P5 added `spaces` and `profiles`, P4 `vault`,
        // #28 `split`, ADR-009 `agent`, #114 `live_work`, #29 `windows`): a module whose `all()` is left out of `all()` has no
        // command.
        assert_eq!(all().len(), 30);
    }

    #[test]
    fn the_groups_build_a_registry() {
        // Whatever the groups hold, they must be a valid registry: no duplicate id, no bad id.
        assert!(Registry::build(all()).is_ok());
    }

    #[test]
    fn every_example_passes_its_own_params_check() {
        let registry = Registry::build(all()).unwrap();
        for spec in registry.iter() {
            let examples = spec.examples();
            assert!(!examples.is_empty(), "{}", spec.id());
            for e in examples {
                assert!(
                    spec.check_params(&e.params).is_ok(),
                    "{}: {}",
                    spec.id(),
                    e.note
                );
            }
        }
    }

    #[test]
    fn wake_effect_follows_the_life() {
        let url = emblem_primitives::SiteUrl::parse("https://a.example/").unwrap();
        let mut t = Tab::new(TabId(4), emblem_primitives::Millis(0));
        t.url = Some(url.clone());
        t.private = true;
        let create = Some(Effect::CreateView {
            tab: TabId(4),
            url: Some(url),
            private: true,
            share_store_with: None,
            store: StoreKey::World,
        });
        for (life, want) in [
            (Life::Record, create.clone()),
            (
                Life::Crashed {
                    auto_reloaded: true,
                },
                create.clone(),
            ),
            (
                Life::Crashed {
                    auto_reloaded: false,
                },
                create,
            ),
            (Life::Sleeping, Some(Effect::RestoreView { tab: TabId(4) })),
            (Life::Active, None),
            (Life::Background, None),
        ] {
            t.life = life;
            assert_eq!(wake_effect(&BrowserState::default(), &t), want, "{life:?}");
        }
    }

    #[test]
    fn a_blank_tab_wakes_to_no_view() {
        // P6: no address, no view since it was opened: the new-tab page is the window's, and the
        // first navigation makes the view. Any life that would give a view to a tab with an address
        // does nothing for it, except a crashed one (a pop-up whose view died has a page to show).
        let st = BrowserState::default();
        let mut t = Tab::new(TabId(4), emblem_primitives::Millis(0));
        assert!(t.is_blank());
        assert_eq!(wake_effect(&st, &t), None);
        t.private = true;
        assert_eq!(wake_effect(&st, &t), None);
        t.life = Life::Crashed {
            auto_reloaded: false,
        };
        assert!(matches!(
            wake_effect(&st, &t),
            Some(Effect::CreateView { url: None, .. })
        ));
    }

    // ---- the data store of a hidden view (P5) -----------------------------------------------------

    use emblem_domain::{Profile, Profiles, Spaces};
    use emblem_primitives::{ProfileId, SpaceId};

    fn space_with(id: u64, shares: bool) -> Space {
        Space {
            id: SpaceId::from_raw(id),
            name: format!("Space {id}"),
            icon: "💼".to_owned(),
            shares_sign_ins: shares,
            agent: false,
            accent: 0,
            new_tab: None,
        }
    }

    fn p2() -> ProfileId {
        ProfileId::parse("p2").unwrap()
    }

    /// Spaces 1 (current, shares), 2 (parked, signed out), 3 (parked, shares). Tab 1 is in space 1,
    /// tab 2 (and the private tab 5) in space 2, tab 3 in space 3.
    fn state_of(profile: ProfileId) -> BrowserState {
        let mut private = Tab::new(TabId(5), emblem_primitives::Millis(0));
        private.private = true;
        let mut st = BrowserState {
            strip: emblem_domain::Strip {
                tabs: vec![Tab::new(TabId(1), emblem_primitives::Millis(0))],
                ..emblem_domain::Strip::default()
            },
            spaces: Spaces::from_parts(
                vec![
                    space_with(1, true),
                    space_with(2, false),
                    space_with(3, true),
                ],
                SpaceId::FIRST,
            ),
            profiles: Profiles::from_parts(
                vec![
                    Profile {
                        id: ProfileId::personal(),
                        name: "Personal".to_owned(),
                    },
                    Profile {
                        id: p2(),
                        name: "School".to_owned(),
                    },
                ],
                profile,
            ),
            ..BrowserState::default()
        };
        st.parked.insert(
            SpaceId::from_raw(2),
            emblem_domain::Strip {
                tabs: vec![Tab::new(TabId(2), emblem_primitives::Millis(0)), private],
                ..emblem_domain::Strip::default()
            },
        );
        st.parked.insert(
            SpaceId::from_raw(3),
            emblem_domain::Strip {
                tabs: vec![Tab::new(TabId(3), emblem_primitives::Millis(0))],
                ..emblem_domain::Strip::default()
            },
        );
        st
    }

    fn key(st: &BrowserState, tab: u64) -> StoreKey {
        let tab = st
            .tabs_everywhere()
            .find(|t| t.id == TabId(tab))
            .cloned()
            .unwrap_or_else(|| Tab::new(TabId(tab), emblem_primitives::Millis(0)));
        store_key_for(st, &tab)
    }

    #[test]
    fn a_tab_of_a_space_that_shares_sign_ins_is_on_the_profiles_store() {
        let personal = state_of(ProfileId::personal());
        assert_eq!(key(&personal, 1), StoreKey::World, "today's store");
        assert_eq!(key(&personal, 3), StoreKey::World);
        let school = state_of(p2());
        assert_eq!(key(&school, 1), StoreKey::Profile(p2()));
        assert_eq!(key(&school, 3), StoreKey::Profile(p2()));
    }

    #[test]
    fn a_tab_of_a_signed_out_space_is_on_a_store_of_its_own_even_while_parked() {
        let personal = state_of(ProfileId::personal());
        // Tab 2 is in the parked space 2: its own space's store, not the current space's.
        assert_eq!(
            key(&personal, 2),
            StoreKey::Space(ProfileId::personal(), SpaceId::from_raw(2))
        );
        let school = state_of(p2());
        assert_eq!(key(&school, 2), StoreKey::Space(p2(), SpaceId::from_raw(2)));
    }

    /// MCP 3d-ii: a tab of the Agent Space is always on that space's own store, on any profile:
    /// never the world's or the profile's (where the person's sign-ins are), even when a stored
    /// file said the Agent Space shares sign-ins (`Spaces::from_parts` mends that).
    #[test]
    fn a_tab_of_the_agent_space_is_on_its_own_store_on_every_profile() {
        for profile in [ProfileId::personal(), p2()] {
            let mut st = state_of(profile.clone());
            let mut list = st.spaces.list().to_vec();
            list.push(Space {
                agent: true,
                ..space_with(4, true)
            });
            st.spaces = Spaces::from_parts(list, SpaceId::FIRST);
            st.parked.insert(
                SpaceId::from_raw(4),
                emblem_domain::Strip {
                    tabs: vec![Tab::new(TabId(6), emblem_primitives::Millis(0))],
                    ..emblem_domain::Strip::default()
                },
            );
            let got = key(&st, 6);
            assert_eq!(got, StoreKey::Space(profile.clone(), SpaceId::from_raw(4)));
            assert!(!matches!(got, StoreKey::World | StoreKey::Profile(_)));
            let made = st.spaces.new_agent_space();
            assert!(!made.shares_sign_ins, "{profile:?}");
        }
    }

    #[test]
    fn a_private_tab_is_never_given_a_store_even_in_a_signed_out_space() {
        for st in [state_of(ProfileId::personal()), state_of(p2())] {
            assert_eq!(
                key(&st, 5),
                StoreKey::World,
                "the web engine ignores it for a private tab"
            );
        }
    }

    #[test]
    fn a_tab_no_strip_has_yet_is_in_the_current_space() {
        let mut st = state_of(ProfileId::personal());
        assert_eq!(key(&st, 99), StoreKey::World);
        // The current space is signed out: a new tab opens on its store.
        st.spaces = Spaces::from_parts(st.spaces.list().to_vec(), SpaceId::from_raw(2));
        assert_eq!(
            key(&st, 99),
            StoreKey::Space(ProfileId::personal(), SpaceId::from_raw(2))
        );
    }

    #[test]
    fn waking_a_parked_tab_asks_for_its_own_spaces_store() {
        let st = state_of(p2());
        let mut tab = st.parked[&SpaceId::from_raw(2)].tabs[0].clone();
        // A tab with a page (a blank one is woken to nothing: `a_blank_tab_wakes_to_no_view`).
        let page = emblem_primitives::SiteUrl::parse("https://parked.example/").unwrap();
        tab.url = Some(page.clone());
        assert_eq!(
            wake_effect(&st, &tab),
            Some(Effect::CreateView {
                tab: TabId(2),
                url: Some(page.clone()),
                private: false,
                share_store_with: None,
                store: StoreKey::Space(p2(), SpaceId::from_raw(2)),
            })
        );
        // And for a tab that is about to be in another space, the space it is told.
        assert_eq!(
            wake_effect_in(&st, &tab, &space_with(7, true)),
            Some(Effect::CreateView {
                tab: TabId(2),
                url: Some(page),
                private: false,
                share_store_with: None,
                store: StoreKey::Profile(p2()),
            })
        );
    }
}
