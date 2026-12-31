//! `Browser`: the engine as a GPUI entity, and the keys that run its commands (the menu bar is
//! `menu`).
//!
//! Every action is `Engine::execute` (`Browser::run`). After each call the browser:
//! - logs what the ports refused (`Engine::last_effect_errors`);
//! - starts the timers the engine asked for (`timers::schedule`), whose `TimerFired` comes back
//!   through `Browser::web_event`;
//! - hands the icon fetches the engine asked for to the network bridge (`net::NetBridge`, R2),
//!   whose `IconFetched` comes back through the same queue as WebKit's events;
//! - hands the links for other apps (`mailto:`, `tel:`) to macOS (`open_external`), and the files
//!   to show to the Finder (`reveal`);
//! - shows the downloads on the Dock tile (`emblem_sys_mac::Dock`), from the state;
//! - tells the window to focus the field when `field.focus` asked (`BrowserEvent::FocusField`);
//! - for a command the window ran (`ui`), puts what it did in the notice bar when there is
//!   something to say (`notice::for_result`: "Bookmarked", why a bookmark was refused, what an
//!   import found, why a setting was refused). One notice at a time, taken down after its time by
//!   one GPUI timer that exists only while it is showing;
//! - tells the person, once per kind per run, that what they change is not being saved when the
//!   host dropped a record because its kind is read-only (`AppHost::take_withheld`,
//!   `notice::withheld`), unless the launch notice already said so for that kind
//!   (`AppHost::announce`). It never replaces a notice that is showing: it waits (`Board::offer`).
//!   A success a window command would say ("Bookmarked") is not said over a write that was dropped
//!   (`Board::after_ui`);
//! - holds the find bar's model (`find_bar::FindModel`, ⌘F): what the person types becomes
//!   `page.find` after a 150 ms debounce (one GPUI timer that exists only while a change waits),
//!   the `Pending` answer is taken out of the host after each call (`reap_find`; "3 of 17"), and
//!   the bar closes with `page.findEnd` when the selected tab or its page changes (`sync_find`).
//!   The query is never logged or stored (R4);
//! - reading mode (⇧⌘R, `reader.toggle`): the command is `Pending` while the page is asked for its
//!   HTML, so `ui` keeps its reply (`reader_wait`, one at a time: a repeat of the key while one is
//!   out is dropped) and takes the answer out of the host after each call (`reap_reader`). The
//!   engine opens or closes the reader tab by itself; what is left for the window is the notice
//!   "Reading mode is not available on this page" when the page cannot be read. No timer of its
//!   own: the engine's 5 s timeout bounds the wait;
//! - picture in picture (⇧⌘P, `pip.toggle`): the command is `Pending` while the page floats its
//!   video, so `ui` keeps its reply (`pip_wait`, one at a time: a repeat of the key while one is out
//!   is dropped) and takes the answer out of the host after each call (`reap_pip`); the video floats
//!   by itself, so what is left for the window is the notice when there was no playing video or it
//!   could not start. The engine's 5 s timeout bounds the wait; `float_on_leave`'s own requests have no
//!   reply here (the engine answers nobody for them);
//! - hide anything (⇧⌘H, `curtain.pick`): the command is `Pending` for as long as the person is
//!   choosing (the engine's 60 s timeout, Esc, a second ⇧⌘H, the page moving on all end it), so `ui`
//!   keeps its reply (`pick_wait`), puts "Click what you want to hide. Esc cancels." in the notice
//!   bar, gives the page the keyboard (`BrowserEvent::FocusPage`), and takes the answer out of the
//!   host after each call (`reap_pick`): the notice goes down, or says "Hidden" or why it could not
//!   hide that. No timer of its own;
//! - notifies its observers, so the window redraws from `engine.snapshot()`.
//!
//! WebKit's events reach the engine through a queue: the sink given to `WkEngine` only pushes
//! into a `futures` channel (page titles first go through `titles::gate`, at most one per tab
//! every 100 ms, F-4), and one task awaits it and calls `Engine::on_web_event`. An event
//! raised while `execute` runs (a delegate that fires inside `CreateView`) is handled after it
//! returns; the engine is never re-entered from a delegate, and nothing polls.
//!
//! The script socket's requests come the same way (`serve_script`): the socket's threads push
//! them (and the news that a connection ended) into a channel, one task awaits it and runs each
//! through `script::Router`, which parks a `Pending` request. The host claims the id of such a
//! request (`replies::Replies`) and sends its answer to that task when it lands, so a reply that
//! comes from a timer or a web event is answered without polling, and no other reply can push it
//! out of the host.
//!
//! R5: everything in this module that GPUI or AppKit calls (actions, tasks, the pressure source)
//! runs through `trampoline::guard` (`with_browser`, `with_weak_browser`). GPUI's macOS layer does
//! not catch a panic, so the views' listeners need the same: the address field's and the text
//! input's editing listeners go through `ui::guarded`, and the other views wrap their handlers
//! where they are written (`ui/mod.rs`). The `EntityInputHandler` and `Element` callbacks of
//! `Field` and `TextInput` are not listeners and are not wrapped (F-5, listed in the devlog).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use emblem_blueprint::{Flags, Keymap, WindowAction};
use emblem_domain::agent_activity::SessionEnd;
use emblem_domain::{BrowserState, FindStatus, FindStep, Pressure};
use emblem_engine::{Call, Engine, EngineError, Outcome, Proof, SaveKind, WebEvent};
use emblem_primitives::{BookmarkId, Clock, DownloadId, ReplyId, SurfaceId, TabId, WindowId};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    App, AppContext, AsyncApp, Context, Entity, EventEmitter, KeyBinding,
    KeyBindingContextPredicate, Task, WeakEntity, actions,
};
use serde_json::{Value, json};

use crate::agent_session::{AgentBoard, Choice};
use crate::menu::{CardKind, Change, KeptPage, MenuModel};
use crate::net::NetBridge;
use crate::person::Person;
use crate::platform::sys::{Edit, PressureSubscription, pressure, trampoline};
use crate::platform::{self, PageEngine};
use crate::script::{self, Router};
use crate::timers;
use crate::ui::bookmark_edit::{self, BookmarkEdit};
use crate::ui::find_bar::{self, Anchor, FindEdit, FindModel, Search};
use crate::ui::notice::{self, Board, Down, FailureNotice, Notice};
use crate::ui::update_bar;
use crate::ui::window::WindowView;
use crate::wiring::{self, AppHost, ProfileOp, RecordKind, SystemClock, Web, log};

/// The command ⇧⌘R runs: pending while the page is asked for its HTML (`Browser::reap_reader`).
pub(crate) const READER_TOGGLE: &str = "reader.toggle";

/// The command ⇧⌘B runs: on a page that is bookmarked it opens the card instead (`Browser::ui`).
const BOOKMARK_ADD: &str = "bookmark.add";

/// The command ⇧⌘H runs: pending while the person chooses an element (`Browser::reap_pick`).
pub(crate) const CURTAIN_PICK: &str = "curtain.pick";

/// The command ⇧⌘P runs: pending while the page floats its video (`Browser::reap_pip`).
pub(crate) const PIP_TOGGLE: &str = "pip.toggle";

/// The command that clears cookies, site data and the cache: pending until the web engine is done
/// (`Browser::reap_clears`).
const DATA_CLEAR: &str = "data.clear";

/// The command "Check for Updates…" and the Settings button run: pending while the feed is fetched
/// (`Browser::reap_update`).
pub const UPDATE_CHECK_NOW: &str = "update.checkNow";

/// What the notice bar says after **Clear activity** (Settings › Agent activity).
pub const ACTIVITY_CLEARED: &str = "Agent activity cleared.";

/// What it says when the log's files could not be deleted.
pub const ACTIVITY_NOT_CLEARED: &str = "Agent activity couldn\u{2019}t be cleared.";

/// The command the Install button runs: pending while the archive is downloaded and staged.
pub const UPDATE_INSTALL: &str = "update.install";

/// What the window hears from the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserEvent {
    /// `Effect::FocusField`: put the keyboard in the address field.
    FocusField,
    /// ⌘F opened the find bar (or it was open): put the keyboard in its field.
    FocusFind,
    /// ⇧⌘H started a pick: the page takes the keyboard, so Esc reaches its picker.
    FocusPage,
    /// `Effect::ResizeWindowForTest` (test worlds): resize the window to this many points.
    ResizeWindow { width: u32, height: u32 },
    /// A popover of the sidebar's foot (a menu or a card) opened and took the keyboard, in the
    /// main window (`panel: false`) or in the peek's panel (`true`). GPUI focus is the foot's own;
    /// AppKit's first responder is the window's to move, as for every GPUI text entry: the GPUI
    /// view in the main window, the panel made key in the peek. In the peek it also holds the
    /// sidebar out while the popover is open.
    FootOpened { panel: bool },
    /// That popover closed, or the peek's panel lost the keyboard: the peek is no longer held out.
    FootClosed { panel: bool },
}

/// The engine, its ports, and what keeps the app's sources alive.
pub struct Browser {
    engine: Engine,
    web: Web,
    host: AppHost,
    /// The app's `NetWorker` (R2): the icon fetches.
    net: NetBridge,
    /// The memory-pressure source; dropping it cancels it.
    pressure: Option<PressureSubscription>,
    /// The script socket, when R9 let it open; its file is removed on quit.
    script: Option<script::Server>,
    /// The Dock tile: a badge and a bar while downloads run, redrawn from the state only.
    dock: crate::platform::sys::Dock,
    /// The writer is shut down once (on quit), and the app quits once.
    quitting: Rc<Cell<bool>>,
    /// What the notice bar says now, and the notice that waits for it.
    board: Board,
    /// The timer that takes the notice down. It exists only while a notice does (dropping it
    /// cancels it), so an idle browser has no timer for this.
    notice_timer: Option<Task<()>>,
    /// Which failed load of the selected tab the bar says (`FailureNotice`).
    failure: FailureNotice,
    /// The bookmark being edited (issue #7), and how many times its card was asked for.
    bookmark_edit: Option<BookmarkEdit>,
    bookmark_edits: u64,
    /// The kinds the last call dropped a record for (`AppHost::take_dropped`), for `ui`.
    dropped: Vec<RecordKind>,
    /// The find bar (⌘F): what it searches, its text, its answer (`find_bar::FindModel`). R4: only
    /// here and in its field, never stored or logged.
    find: FindModel,
    /// The find bar of the windows behind (`find`): never open.
    no_find: FindModel,
    /// The debounce timer of the find field: it exists only while a typed change waits to be
    /// searched (dropping it cancels it), so an idle browser has no timer for this.
    find_timer: Option<Task<()>>,
    /// The reply of the `reader.toggle` that is out, until its answer is taken (`reap_reader`).
    reader_wait: Option<ReplyId>,
    /// The reply of the `curtain.pick` that is out (the pick the person is making), until its answer
    /// is taken (`reap_pick`).
    pick_wait: Option<ReplyId>,
    /// The reply of the `pip.toggle` that is out, until its answer is taken (`reap_pip`).
    pip_wait: Option<ReplyId>,
    /// The replies of the `data.clear`s that are out, until each answer is taken (`reap_clears`): a
    /// second one is never dropped, or what it was to clear would stay.
    clear_waits: Vec<ReplyId>,
    /// Paste and Go, while the page is asked whether it is being typed in: the question's reply, the
    /// tab that was asked, and the `field.submit` params it waits to run (the clipboard's text: never
    /// logged).
    paste_wait: Option<PasteWait>,
    /// The reply of the `update.checkNow` or `update.install` that is out, with the command that
    /// asked, until its answer is taken (`reap_update`). The engine refuses a second one while it
    /// runs, so there is at most one.
    update_wait: Option<(ReplyId, &'static str)>,
    /// The build of the newer version the person was last told of by a check nobody asked for (the daily
    /// timer's), so each build is announced once (`notice::update_found`).
    announced_update: Option<u32>,
    /// What the person answered the update bar (`ui::update_bar`).
    update_answers: update_bar::Answers,
    /// How this copy of Emblem opens itself again (`with_restart`); `None` where it cannot.
    restart: Option<crate::updater::Restart>,
    /// The saves of Export as PDF… and Save Page As… that are out (the reply, the kind, the file's
    /// name), until each answer is taken (`reap_saves`): two saves at once both answer.
    save_waits: Vec<(ReplyId, SaveKind, String)>,
    /// The vault's app half (P4): the backend and the secrets held for a moment. `None` until the
    /// launch gives it (`with_vault`).
    vault: Option<crate::vault::effects::VaultCtx>,
    /// Agent sessions (ADR-010 decision 3): the approval sheet's queue, the live sessions, the tabs
    /// they touched (`agent_session::AgentBoard`).
    agents: AgentBoard,
    /// Into the script socket's task: stop a session (`Some(id)`) or every one (`None`). Set by
    /// `serve_script`; `None` where there is no socket.
    agent_stops: Option<futures::channel::mpsc::UnboundedSender<(Option<u64>, SessionEnd)>>,
    /// What the person does with the pages now: a session's work in the tab they use waits.
    person: Person,
    /// Due when the person may be done (`person::QUIET`); it exists only while agents are about.
    person_quiet: Option<Task<()>>,
    /// Into the script socket's task: the person may be done with a tab. Set with `agent_stops`.
    person_moves: Option<futures::channel::mpsc::UnboundedSender<()>>,
    /// The one timer that ends an idle session: it exists only while a session is live.
    agent_idle: Option<Task<()>>,
    /// The sleep and screen-lock observers (`platform::watch_away`).
    away: Option<Box<dyn std::any::Any>>,
}

impl EventEmitter<BrowserEvent> for Browser {}

impl Browser {
    /// The browser over `engine`; `events` is the receiving end of `WkEngine`'s sink (and of the
    /// network bridge's `net`). Starts the task that hands each queued web event to the engine.
    pub fn new(
        engine: Engine,
        web: Web,
        host: AppHost,
        net: NetBridge,
        events: UnboundedReceiver<WebEvent>,
        cx: &mut Context<Browser>,
    ) -> Browser {
        cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
            let mut events = events;
            while let Some(e) = events.next().await {
                // A panic in one event is caught inside the lease and reported; the next event
                // is still delivered. The loop ends only when the browser is gone.
                if with_weak_browser(&this, cx, |b, cx| b.web_event(e, cx)).is_none() {
                    break;
                }
            }
        })
        .detach();
        // Any quit (the menu, the last window, the system) writes what is pending first.
        cx.on_app_quit(|browser: &mut Browser, _| {
            trampoline::guard(|| browser.shutdown());
            async {}
        })
        .detach();
        Browser {
            engine,
            web,
            host,
            net,
            pressure: None,
            script: None,
            dock: crate::platform::sys::Dock::default(),
            quitting: Rc::new(Cell::new(false)),
            board: Board::default(),
            notice_timer: None,
            failure: FailureNotice::default(),
            bookmark_edit: None,
            bookmark_edits: 0,
            dropped: Vec::new(),
            find: FindModel::default(),
            no_find: FindModel::default(),
            find_timer: None,
            reader_wait: None,
            pick_wait: None,
            pip_wait: None,
            clear_waits: Vec::new(),
            paste_wait: None,
            update_wait: None,
            announced_update: None,
            update_answers: update_bar::Answers::default(),
            restart: None,
            save_waits: Vec::new(),
            vault: None,
            agents: AgentBoard::default(),
            agent_stops: None,
            person: Person::default(),
            person_quiet: None,
            person_moves: None,
            agent_idle: None,
            away: None,
        }
    }

    /// The browser with the world's vault (P4: `vault::backend::for_world`).
    pub fn with_vault(mut self, vault: crate::vault::effects::VaultCtx) -> Browser {
        self.vault = Some(vault);
        self
    }

    /// The browser that can open itself again after a quit (`updater::Restart::of`).
    pub fn with_restart(mut self, restart: Option<crate::updater::Restart>) -> Browser {
        self.restart = restart;
        self
    }

    /// Can `restart` finish an update?
    pub fn can_restart(&self) -> bool {
        self.restart.is_some()
    }

    /// What the update bar shows (`ui::update_bar`); like the notice, in the front window only.
    pub fn update_bar(&self) -> Option<update_bar::Shown> {
        if self.behind() {
            return None;
        }
        let state = self.state();
        update_bar::shown(
            &state.update,
            &self.update_answers,
            update_bar::Facts {
                auto_update: state.settings.flags.auto_update,
                asked: self.update_wait.is_some(),
                can_restart: self.can_restart(),
                losses: self.restart_losses(),
                now: std::time::Instant::now(),
            },
        )
    }

    fn restart_losses(&self) -> update_bar::Losses {
        update_bar::Losses::of(self.state(), self.agents.live().count())
    }

    /// **Later**, or **Cancel** of the bar's question.
    pub fn update_later(&mut self, cx: &mut Context<Browser>) {
        self.update_answers
            .later(&self.engine.snapshot().update, std::time::Instant::now());
        cx.notify();
    }

    /// The state as the window `id` has it, until `look_back` (`ui::windows`).
    pub(crate) fn look_from(&mut self, id: WindowId) -> Option<WindowId> {
        self.engine.look_from(id)
    }

    pub(crate) fn look_back(&mut self, before: Option<WindowId>) {
        self.engine.look_back(before);
    }

    /// Between two turns: no window looks (`Engine::look_ends`).
    pub(crate) fn look_ends(&mut self) -> bool {
        self.engine.look_ends()
    }

    /// What reads the browser now is a window that is not in front (`ui::windows`): what there is
    /// one of (the notice, the find bar, the asking pill, the vault's panels) is not in it.
    pub fn behind(&self) -> bool {
        self.state().windows.acting()
    }

    /// What the notice bar says now, in the window in front.
    pub fn notice(&self) -> Option<&Notice> {
        self.board.showing().filter(|_| !self.behind())
    }

    /// Puts `notice` in the notice bar, in place of any other, and starts the one timer that takes
    /// it down after its `hold`.
    pub fn show_notice(&mut self, notice: Notice, cx: &mut Context<Browser>) {
        let serial = self.board.show(notice);
        self.start_notice_timer(serial, cx);
    }

    /// The timer of the notice that is up, which is `serial`: it takes it down after its `hold`.
    fn start_notice_timer(&mut self, serial: u64, cx: &mut Context<Browser>) {
        let hold = self.board.showing().map_or(notice::HOLD, |n| n.hold);
        // Replacing the task cancels the one of the notice that was showing.
        self.notice_timer = Some(cx.spawn(
            async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                cx.background_executor().timer(hold).await;
                with_weak_browser(&this, cx, |browser, cx| browser.expire_notice(serial, cx));
            },
        ));
        cx.notify();
    }

    /// The person pressed **×**: the notice goes, and its timer with it; a notice that waited goes
    /// up.
    pub fn dismiss_notice(&mut self, cx: &mut Context<Browser>) {
        // **×** on "Click what you want to hide" is Esc: the pick in the page ends with it. A second
        // ⇧⌘H is how the engine cancels one, and `settle` then takes the notice down (`reap_pick`);
        // taking down only the words left the picker on in the page with no word of how to leave.
        let showing = self.board.showing().map(|n| n.text.as_str());
        if dismiss_cancels_pick(self.pick_wait.is_some(), showing) {
            let _ = self.ui(CURTAIN_PICK, json!({}), cx);
            if self.pick_wait.is_none() {
                return;
            }
        }
        match self.board.take_down(None) {
            Down::Nothing => {}
            Down::Cleared => {
                self.notice_timer = None;
                cx.notify();
            }
            Down::Next => {
                let serial = self.board.serial();
                self.start_notice_timer(serial, cx);
            }
        }
    }

    /// The timer of notice `serial` ran out. A notice that came after it is left alone.
    fn expire_notice(&mut self, serial: u64, cx: &mut Context<Browser>) {
        let down = self.board.take_down(Some(serial));
        if down == Down::Nothing {
            return;
        }
        // This is the timer's own task, running: let it finish rather than cancel it.
        if let Some(timer) = self.notice_timer.take() {
            timer.detach();
        }
        if down == Down::Next {
            let next = self.board.serial();
            self.start_notice_timer(next, cx);
        }
        cx.notify();
    }

    // ---- the bookmark card (its model is `ui::bookmark_edit`, its view `ui::bookmark_card`) ---------

    /// The bookmark being edited, for the card to draw.
    pub fn bookmark_edit(&self) -> Option<&BookmarkEdit> {
        self.bookmark_edit.as_ref()
    }

    /// Opens the card on the bookmark `id`, in place of another one's; asked for again on the same
    /// one it keeps what was typed and takes the keyboard. The page has the keyboard first, so an
    /// edit of the address field ends (the card waits for one: `ui::ask_bar`).
    pub fn edit_bookmark(&mut self, id: BookmarkId, cx: &mut Context<Browser>) {
        self.bookmark_edits = self.bookmark_edits.wrapping_add(1);
        let serial = self.bookmark_edits;
        match &mut self.bookmark_edit {
            Some(open) if open.id() == id => open.show_again(serial),
            _ => {
                self.bookmark_edit = BookmarkEdit::open(self.engine.snapshot(), id, serial);
            }
        }
        if self.bookmark_edit.is_some() {
            cx.emit(BrowserEvent::FocusPage);
        }
        cx.notify();
    }

    /// The card's fields hold `draft` now.
    pub fn bookmark_typed(&mut self, draft: bookmark_edit::Draft, cx: &mut Context<Browser>) {
        if let Some(open) = &mut self.bookmark_edit
            && open.set_draft(draft)
        {
            cx.notify();
        }
    }

    /// **Save**: the card closes when the bookmark is saved, and says why when it is not.
    pub fn bookmark_save(&mut self, cx: &mut Context<Browser>) {
        let Some(open) = &self.bookmark_edit else {
            return;
        };
        if open.fault(&self.state().bookmarks).is_some() {
            return;
        }
        let params = open.save_params();
        match self.run("bookmark.edit", params, Call::ui(), cx) {
            Ok(_) => self.bookmark_edit = None,
            Err(e) => {
                log(&format!("bookmark.edit: {e}"));
                if let Some(open) = &mut self.bookmark_edit {
                    open.refuse(&e.message);
                }
            }
        }
        self.say_after(None, cx);
        cx.notify();
    }

    /// **Remove**: this bookmark goes, and the card with it (`reap_bookmark_edit`).
    pub fn bookmark_remove(&mut self, cx: &mut Context<Browser>) {
        let Some(id) = self.bookmark_edit.as_ref().map(BookmarkEdit::id) else {
            return;
        };
        let said = match self.run("bookmark.remove", json!({ "id": id.0 }), Call::ui(), cx) {
            Ok(_) => Some(Notice::info(notice::BOOKMARK_REMOVED)),
            Err(e) => {
                log(&format!("bookmark.remove: {e}"));
                notice::for_result("bookmark.remove", &Err(e))
            }
        };
        self.say_after(said, cx);
    }

    /// **Cancel** or Escape: nothing is saved.
    pub fn bookmark_cancel(&mut self, cx: &mut Context<Browser>) {
        self.bookmark_edit = None;
        cx.notify();
    }

    /// The card goes when its bookmark went, or another tab, space or profile came on screen.
    fn reap_bookmark_edit(&mut self) {
        if let Some(open) = &self.bookmark_edit
            && !open.stands(self.engine.snapshot())
        {
            self.bookmark_edit = None;
        }
    }

    // ---- find on page (the bar's model is `find_bar::FindModel`) -----------------------------------

    /// The find bar's state, for the bar to draw: closed in a window that is not in front.
    pub fn find(&self) -> &FindModel {
        if self.behind() {
            &self.no_find
        } else {
            &self.find
        }
    }

    /// ⌘F: opens the find bar on the selected tab's page and gives its field the keyboard. A page
    /// that cannot be searched (an internal page, a blank or sleeping tab) says so in the notice
    /// bar and opens nothing.
    pub fn find_open(&mut self, cx: &mut Context<Browser>) {
        let anchor = self
            .engine
            .snapshot()
            .strip
            .selected_tab()
            .filter(|t| t.life.has_view())
            .map(Anchor::of);
        let Some(anchor) = anchor else {
            self.show_notice(Notice::info(find_bar::UNAVAILABLE), cx);
            return;
        };
        self.find.open(anchor);
        cx.emit(BrowserEvent::FocusFind);
        cx.notify();
    }

    /// The field now holds `text`: a search after the debounce, or the end of it for no text.
    pub fn find_edited(&mut self, text: &str, cx: &mut Context<Browser>) {
        match self.find.edit(text) {
            FindEdit::Same => {}
            FindEdit::Wait(serial) => self.start_find_timer(serial, cx),
            FindEdit::Cleared => {
                self.find_timer = None;
                if let Some(tab) = self.find.tab() {
                    self.find_end_page(tab);
                }
                self.reap_find();
                cx.notify();
            }
        }
    }

    /// The case toggle: the text is searched again at once.
    pub fn find_toggle_case(&mut self, cx: &mut Context<Browser>) {
        if let Some(search) = self.find.toggle_case() {
            self.find_run(search, cx);
        }
        cx.notify();
    }

    /// The whole-word toggle: the text is searched again at once.
    pub fn find_toggle_word(&mut self, cx: &mut Context<Browser>) {
        if let Some(search) = self.find.toggle_word() {
            self.find_run(search, cx);
        }
        cx.notify();
    }

    /// Enter, ⌘G or the arrow (next), ⇧Enter, ⇧⌘G (previous). Nothing with the bar closed.
    pub fn find_step(&mut self, step: FindStep, cx: &mut Context<Browser>) {
        if let Some(search) = self.find.step(step) {
            self.find_run(search, cx);
        }
        cx.notify();
    }

    /// Escape or **×**: the bar closes and the page's highlights go.
    pub fn find_close(&mut self, cx: &mut Context<Browser>) {
        let closed = self.find.close();
        self.find_timer = None;
        if let Some(tab) = closed.end {
            self.find_end_page(tab);
        }
        self.reap_find();
        cx.notify();
    }

    /// Starts the one debounce timer, in place of any other (which is cancelled).
    fn start_find_timer(&mut self, serial: u64, cx: &mut Context<Browser>) {
        self.find_timer = Some(cx.spawn(
            async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                cx.background_executor().timer(find_bar::DEBOUNCE).await;
                with_weak_browser(&this, cx, |browser, cx| browser.find_due(serial, cx));
            },
        ));
    }

    /// The debounce of edit `serial` ran out.
    fn find_due(&mut self, serial: u64, cx: &mut Context<Browser>) {
        // This is the timer's own task, running: let it finish rather than cancel it.
        if let Some(timer) = self.find_timer.take() {
            timer.detach();
        }
        if let Some(search) = self.find.due(serial) {
            self.find_run(search, cx);
        }
        cx.notify();
    }

    /// Runs `page.find` for `search` from the window and waits for its answer (`reap_find`).
    /// R4: nothing of the query is logged, not even by a failure (only its code).
    fn find_run(&mut self, search: Search, cx: &mut Context<Browser>) {
        match self.run("page.find", search.params(), Call::ui(), cx) {
            Ok(Outcome::Pending(reply)) => {
                self.find.began(reply);
                self.reap_find();
            }
            Ok(Outcome::Ready(_)) => {}
            Err(e) => {
                log(&format!("page.find: {}", e.code));
                self.find.failed();
            }
        }
    }

    /// `page.findEnd` for the page of `tab`, which the bar leaves. Best effort: a tab that is
    /// gone or asleep has no highlights to take off. It does not settle (the bar is closed).
    fn find_end_page(&mut self, tab: emblem_primitives::TabId) {
        let ended = self.engine.execute(
            "page.findEnd",
            json!({ "id": tab.0 }),
            Call::ui(),
            &mut self.web,
            &mut self.host,
        );
        if let Err(e) = ended {
            log(&format!("page.findEnd: {}", e.code));
        }
    }

    /// Takes the answers the bar waits for out of the host: the latest one shows, the ones it
    /// stopped waiting for are dropped (so none sits in the host for ever).
    fn reap_find(&mut self) {
        for reply in self.find.stale().to_vec() {
            if self.host.take_reply(reply).is_some() {
                self.find.forget(reply);
            }
        }
        let Some(reply) = self.find.pending() else {
            return;
        };
        let Some(answer) = self.host.take_reply(reply) else {
            return;
        };
        let status: Option<FindStatus> = answer
            .ok()
            .and_then(|value| serde_json::from_value(value).ok());
        self.find.answered(reply, status);
    }

    /// The bar closes when the selected tab is not the page it opened on (another tab, another
    /// address, a load that began, a tab that went).
    fn sync_find(&mut self) {
        if !self.find.is_open() {
            return;
        }
        let now = self.engine.snapshot().strip.selected_tab().map(Anchor::of);
        if let Some(closed) = self.find.sync(now.as_ref()) {
            self.find_timer = None;
            if let Some(tab) = closed.end {
                self.find_end_page(tab);
            }
        }
    }

    /// The state the views render. Read-only: only `run` changes it.
    pub fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    /// The active world's folder on disk (for local profile assets such as user-chosen wallpapers;
    /// isolated per world under R9).
    pub fn world_dir(&self) -> Option<&std::path::Path> {
        self.host.world_dir()
    }

    /// Settings › Agent activity (ADR-010 decision 8): what the current profile's log shows, newest
    /// first, grouped by session (read once, then kept: `activity`).
    pub fn agent_activity(&self) -> Vec<emblem_domain::agent_activity::ViewGroup> {
        self.host.agent_activity()
    }

    /// **Clear activity**, after the person confirmed it: deletes the current profile's log (both
    /// files). The notice bar says how it went.
    pub fn clear_agent_activity(&mut self, cx: &mut Context<Browser>) {
        match self.host.clear_agent_activity() {
            Ok(()) => {
                log("agent activity cleared");
                self.show_notice(Notice::info(ACTIVITY_CLEARED), cx);
            }
            Err(e) => {
                log(&format!("agent activity was not cleared: {e}"));
                self.show_notice(Notice::problem(ACTIVITY_NOT_CLEARED), cx);
            }
        }
        cx.notify();
    }

    /// "Pin or Unpin Tab" (the Tabs menu): `tab.pin` for the selected tab, with the opposite of
    /// what it is now. With no tab selected nothing happens.
    pub fn toggle_pin(&mut self, cx: &mut Context<Browser>) {
        let Some(params) = self.state().strip.selected_tab().map(pin_toggle_params) else {
            return;
        };
        self.ui("tab.pin", params, cx);
    }

    /// Paste and Go: what the clipboard holds (`clipboard`, read by the window on the key press or
    /// the menu click, never otherwise: R7) goes to `field.submit`, as if it were typed in the address
    /// field. No text, text of more than one line, or text too long to be an address is said in the
    /// notice bar. With `ask_page` (the ⇧⌘V chord: a page may own that key) **it yields to a page that
    /// is being typed in** (`paste_and_go_step`): with a web page selected the page is asked first
    /// (`page.editing`), and only a page that says it is not being typed in gets its tab navigated; a
    /// page that is, or cannot say, is left alone and the notice bar says why. Without it (the menu
    /// item: a person who clicks a menu item is not typing into a page) the clipboard is opened at
    /// once. One question at a time: a repeat of the key while one is out is dropped.
    pub fn paste_and_go(
        &mut self,
        clipboard: Option<&str>,
        ask_page: bool,
        cx: &mut Context<Browser>,
    ) {
        match paste_and_go_params(clipboard) {
            PasteGo::Empty => self.show_notice(Notice::info(notice::PASTE_EMPTY), cx),
            PasteGo::TooLong => self.show_notice(Notice::info(notice::PASTE_TOO_LONG), cx),
            PasteGo::ManyLines => self.show_notice(Notice::info(notice::PASTE_MANY_LINES), cx),
            PasteGo::Run(params) => {
                if self.paste_wait.is_some() {
                    return;
                }
                let selected = self.state().strip.selected_tab();
                let web = ask_page && has_web_page(selected);
                let asked = selected.map(|t| t.id);
                match (paste_and_go_step(web, PageSaid::NotYet), asked) {
                    (PasteStep::Ask, Some(asked)) => {
                        self.ask_the_page_before_pasting(asked, params, cx);
                    }
                    (PasteStep::Go, _) => {
                        self.ui("field.submit", params, cx);
                    }
                    (PasteStep::Ask | PasteStep::Nothing, _) => {}
                }
            }
        }
    }

    /// Asks the page of the selected tab `asked` whether the person is typing in it; the answer is
    /// taken in `reap_paste`. A page that cannot be asked is not navigated either (fail closed).
    fn ask_the_page_before_pasting(
        &mut self,
        asked: TabId,
        params: Value,
        cx: &mut Context<Browser>,
    ) {
        match self.run("page.editing", json!({ "id": asked.0 }), Call::ui(), cx) {
            Ok(Outcome::Pending(reply)) => {
                self.paste_wait = Some(PasteWait {
                    reply,
                    asked,
                    params,
                });
                self.reap_paste(cx);
            }
            Ok(Outcome::Ready(_)) | Err(_) => {
                self.show_notice(Notice::info(notice::PASTE_UNASKED), cx);
            }
        }
    }

    /// The page's answer to the question Paste and Go asked, if it has come: only a page that says
    /// it is not being typed in is navigated, and only while the tab that was asked is still the
    /// selected one (a late answer after a switch to another tab does nothing: that tab was never
    /// asked). An editable page, a slow one, a crashed one and a refusal leave the page as it is, the
    /// clipboard unopened and a line in the notice bar.
    fn reap_paste(&mut self, cx: &mut Context<Browser>) {
        let Some(wait) = &self.paste_wait else {
            return;
        };
        let Some(answer) = self.host.take_reply(wait.reply) else {
            return;
        };
        let Some(PasteWait { asked, params, .. }) = self.paste_wait.take() else {
            return;
        };
        if let Err(e) = &answer {
            log(&format!("page.editing: {e}"));
        }
        if !answer_still_applies(asked, self.state().strip.selected) {
            return;
        }
        let said = page_said(&answer);
        if paste_and_go_step(true, said) == PasteStep::Go {
            self.ui("field.submit", params, cx);
        } else if let Some(line) = paste_refusal(said) {
            self.show_notice(Notice::info(line), cx);
        }
    }

    /// The page side, for the page slot to find a surface's view.
    pub fn wk(&self) -> &PageEngine {
        &self.web.page
    }

    /// Mutable access to the page engine, used on Windows to install the WebView2 focus callback
    /// once `HostView` is attached to the window.
    #[cfg(windows)]
    pub fn wk_mut(&mut self) -> &mut PageEngine {
        &mut self.web.page
    }

    /// Runs command `id` through `Engine::execute`, then settles what it left (see the module
    /// docs).
    pub fn run(
        &mut self,
        id: &str,
        params: Value,
        call: Call,
        cx: &mut Context<Browser>,
    ) -> Result<Outcome<Value>, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.settle(id, cx);
        // A profile that was deleted but whose files could not be removed says so in its answer.
        wiring::with_delete_answer(id, out, self.host.take_files_left())
    }

    /// `run` from the window (`Call::ui()`): the answer when it is ready, `None` after logging
    /// why it did not run. What the person should be told of it goes to the notice bar
    /// (`notice::for_result`): a refusal or a failure, and the few successes that deserve a word.
    /// (A command from the wiring, a script or a timer says nothing to the person.)
    pub fn ui(&mut self, id: &str, params: Value, cx: &mut Context<Browser>) -> Option<Value> {
        // One reading-mode toggle at a time: a repeat of the key while the page is being asked is
        // dropped, so no pile of replies waits in the host.
        if id == READER_TOGGLE && self.reader_wait.is_some() {
            return None;
        }
        // The same for picture in picture: a repeat of ⇧⌘P while the page is being asked is dropped.
        if id == PIP_TOGGLE && self.pip_wait.is_some() {
            return None;
        }
        // ⇧⌘B on a page that is bookmarked: its card (issue #7). Here, because the key, the menu's
        // item and the App Menu's row all come this way. Without a page to keep (a private tab, R4,
        // an Emblem page) there is none, and the command says why, as before.
        if id == BOOKMARK_ADD
            && params.get("tab").is_none()
            && let Some(kept) = self.state().kept_page()
        {
            self.edit_bookmark(kept, cx);
            return None;
        }
        let out = self.run(id, params, Call::ui(), cx);
        let shown = match out {
            Ok(Outcome::Ready(v)) => Ok(v),
            Ok(Outcome::Pending(reply)) => {
                if id == READER_TOGGLE {
                    self.reader_wait = Some(reply);
                    self.reap_reader(cx);
                }
                if id == PIP_TOGGLE {
                    self.pip_wait = Some(reply);
                    self.reap_pip(cx);
                }
                if id == DATA_CLEAR {
                    self.clear_waits.push(reply);
                    self.show_notice(Notice::info(notice::CLEARING), cx);
                    self.reap_clears(cx);
                }
                if id == UPDATE_CHECK_NOW || id == UPDATE_INSTALL {
                    self.update_wait = Some((
                        reply,
                        if id == UPDATE_INSTALL {
                            UPDATE_INSTALL
                        } else {
                            UPDATE_CHECK_NOW
                        },
                    ));
                    self.reap_update(cx);
                }
                if id == CURTAIN_PICK {
                    // The person is choosing: say how, and give the page the keyboard for Esc.
                    self.pick_wait = Some(reply);
                    self.show_notice(notice::picking(), cx);
                    cx.emit(BrowserEvent::FocusPage);
                    self.reap_pick(cx);
                }
                return None;
            }
            Err(e) => Err(e),
        };
        self.say_after(notice::for_result(id, &shown), cx);
        match shown {
            Ok(v) => Some(v),
            Err(e) => {
                log(&format!("{id}: {e}"));
                None
            }
        }
    }

    /// Puts what a command the window ran has to say in the notice bar. A success is not said over a
    /// write that was dropped ("Bookmarked" while nothing was kept): `Board::after_ui` says why
    /// instead, or leaves what is showing.
    fn say_after(&mut self, said: Option<Notice>, cx: &mut Context<Browser>) {
        let dropped = std::mem::take(&mut self.dropped);
        if let Some(serial) = self.board.after_ui(said, &dropped) {
            self.start_notice_timer(serial, cx);
        }
    }

    /// `run` from the app's own wiring (`Call::internal()`), as `ui` does.
    pub fn internal(
        &mut self,
        id: &str,
        params: Value,
        cx: &mut Context<Browser>,
    ) -> Option<Value> {
        self.ready(id, Call::internal(), params, cx)
    }

    fn ready(
        &mut self,
        id: &str,
        call: Call,
        params: Value,
        cx: &mut Context<Browser>,
    ) -> Option<Value> {
        match self.run(id, params, call, cx) {
            Ok(Outcome::Ready(v)) => Some(v),
            Ok(Outcome::Pending(_)) => None,
            Err(e) => {
                log(&format!("{id}: {e}"));
                None
            }
        }
    }

    /// The answer of the `reader.toggle` that is out, if it has come: the engine has opened (or
    /// closed, or selected) the reader tab by then, so only a failure is the window's to say.
    fn reap_reader(&mut self, cx: &mut Context<Browser>) {
        let Some(reply) = self.reader_wait else {
            return;
        };
        let Some(answer) = self.host.take_reply(reply) else {
            return;
        };
        self.reader_wait = None;
        if let Err(e) = &answer {
            log(&format!("{READER_TOGGLE}: {e}"));
        }
        if let Some(notice) = notice::for_result(READER_TOGGLE, &answer) {
            self.show_notice(notice, cx);
        }
    }

    /// The answer of the `pip.toggle` that is out, if it has come: the video floats (or went back)
    /// on screen, so only "no playing video", a refusal or a failure is the window's to say, in the
    /// notice bar's fixed sentences (`notice::for_result`). `float_on_leave`'s own requests are not
    /// here: they have no reply for the window and say nothing.
    fn reap_pip(&mut self, cx: &mut Context<Browser>) {
        let Some(reply) = self.pip_wait else {
            return;
        };
        let Some(answer) = self.host.take_reply(reply) else {
            return;
        };
        self.pip_wait = None;
        if let Err(e) = &answer {
            log(&format!("{PIP_TOGGLE}: {e}"));
        }
        if let Some(notice) = notice::for_result(PIP_TOGGLE, &answer) {
            self.show_notice(notice, cx);
        }
    }

    /// The answer of the `update.checkNow` or `update.install` that is out, if it has come: the state
    /// is in Settings, so what is left is a line in the notice bar (`notice::for_result`): "Emblem is
    /// up to date.", "Version X is ready.", or the fixed sentence of why it failed. Nothing of what the
    /// network said is in it.
    fn reap_update(&mut self, cx: &mut Context<Browser>) {
        let Some((reply, id)) = self.update_wait else {
            return;
        };
        let Some(answer) = self.host.take_reply(reply) else {
            return;
        };
        self.update_wait = None;
        if let Err(e) = &answer {
            log(&format!("{id}: {e}"));
        }
        // They asked, so what they put off is shown again, and the bar says it better than a line that
        // goes away.
        self.update_answers.again();
        let bar_says = answer.is_ok() && self.update_bar().is_some();
        if !bar_says && let Some(notice) = notice::for_result(id, &answer) {
            self.show_notice(notice, cx);
        }
        // The person was just told of an offer by their own check: the timer need not say it again.
        if let emblem_domain::update::UpdateState::Offer(offer) =
            &self.engine.snapshot().update.state
        {
            self.announced_update = Some(offer.build);
        }
    }

    /// The answers of the `data.clear`s that are out, those that have come: "cleared" is said only
    /// here, when the web engine is done.
    fn reap_clears(&mut self, cx: &mut Context<Browser>) {
        for reply in std::mem::take(&mut self.clear_waits) {
            let Some(answer) = self.host.take_reply(reply) else {
                self.clear_waits.push(reply);
                continue;
            };
            if let Err(e) = &answer {
                log(&format!("{DATA_CLEAR}: {e}"));
            }
            if let Some(notice) = notice::for_result(DATA_CLEAR, &answer) {
                self.show_notice(notice, cx);
            }
        }
    }

    /// Keeps the reply of a save that is out (`page_tools::save`) until it answers (`reap_saves`).
    pub(crate) fn watch_save(
        &mut self,
        reply: ReplyId,
        kind: SaveKind,
        name: String,
        cx: &mut Context<Browser>,
    ) {
        self.save_waits.push((reply, kind, name));
        self.reap_saves(cx);
    }

    /// The answers of the saves that are out, those that have come: "Saved <name>", or "Couldn't
    /// export page" / "Couldn't save page" (`page_tools::saved_notice`; the reason only logged).
    fn reap_saves(&mut self, cx: &mut Context<Browser>) {
        if self.save_waits.is_empty() {
            return;
        }
        let host = &mut self.host;
        let said =
            crate::page_tools::reap_saves(&mut self.save_waits, |reply| host.take_reply(reply));
        for notice in said {
            self.show_notice(notice, cx);
        }
    }

    /// The answer of the `curtain.pick` that is out, if it has come: the picking notice goes down
    /// (or is replaced by the pick's own: "Hidden", or why it could not hide that). Esc, the
    /// timeout, a second ⇧⌘H and the page moving on say nothing.
    fn reap_pick(&mut self, cx: &mut Context<Browser>) {
        let Some(reply) = self.pick_wait else {
            return;
        };
        let Some(answer) = self.host.take_reply(reply) else {
            return;
        };
        self.pick_wait = None;
        if let Err(e) = &answer {
            log(&format!("{CURTAIN_PICK}: {e}"));
        }
        let picking = self
            .board
            .showing()
            .is_some_and(|n| n.text == notice::PICKING);
        match notice::for_result(CURTAIN_PICK, &answer) {
            Some(next) => self.show_notice(next, cx),
            None if picking => self.dismiss_notice(cx),
            None => {}
        }
    }

    /// A web event (from WebKit, or a timer of ours) through `Engine::on_web_event`.
    pub fn web_event(&mut self, e: WebEvent, cx: &mut Context<Browser>) {
        // An agent's ask (a session, an origin, a held call) whose 120 s ran out: the engine denies it, and
        // its bar closes.
        if let WebEvent::TimerFired { reply } = &e
            && self.agents.forget_ask(*reply)
        {
            log("agent ask: nobody answered in time; denied");
        }
        // A download that starts, finishes or fails says so in the notice bar (`notice::for_download`,
        // from its row before and after the engine took the event).
        let download = download_of(&e).map(|id| {
            let row = self.engine.snapshot().downloads.entries.get(&id).cloned();
            (id, row, e.clone())
        });
        if let Err(err) = self.engine.on_web_event(e, &mut self.web, &mut self.host) {
            log(&format!("web event: {err}"));
        }
        if let Some((id, before, e)) = download {
            let after = self.engine.snapshot().downloads.entries.get(&id);
            match notice::for_download(&e, before.as_ref(), after) {
                // The start answers the person's click: it takes the bar.
                Some(said) if matches!(e, WebEvent::DownloadStarted { .. }) => {
                    let serial = self.board.show(said);
                    self.start_notice_timer(serial, cx);
                }
                // The end comes later, on its own: it waits for a notice that shows.
                Some(said) => {
                    if let Some(serial) = self.board.offer(said) {
                        self.start_notice_timer(serial, cx);
                    }
                }
                None => {}
            }
        }
        self.settle("web event", cx);
    }

    /// What a call left: the port errors, the timers, the icon fetches, the field focus; then a
    /// redraw.
    ///
    /// It is about the window in front, also when a view of a window behind made the call.
    fn settle(&mut self, what: &str, cx: &mut Context<Browser>) {
        let front = self.engine.snapshot().windows.front();
        let before = self.engine.look_from(front);
        self.settle_front(what, cx);
        self.engine.look_back(before);
    }

    fn settle_front(&mut self, what: &str, cx: &mut Context<Browser>) {
        for e in self.engine.last_effect_errors() {
            log(&format!("{what}: {e}"));
        }
        // ADR-010 decision 5: what the check after Allow found (field names and codes only).
        for note in self.engine.take_agent_notes() {
            log(&note);
        }
        let owed = self.web.take_owed();
        timers::schedule(owed.timers, cx);
        for fetch in owed.fetches {
            self.net.fetch_icon(fetch.key, fetch.url, fetch.declared);
        }
        for request in owed.updates {
            self.net.update(request);
        }
        for (url, confirmed) in owed.externals {
            open_external(&url, confirmed, self.engine.snapshot().world_is_test);
        }
        apply_copies(
            &owed.copies,
            self.engine.snapshot().world_is_test,
            &mut |text| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned())),
            &mut |line| log(&line),
        );
        for path in owed.reveals {
            reveal(
                &path,
                self.web.page.downloads_dir(),
                self.engine.snapshot().world_is_test,
            );
        }
        // P3e: a save panel for Export as PDF… and Save Page As…, the share picker.
        for (tab, kind, name) in owed.save_paths {
            crate::page_tools::choose_save_path(self, tab, kind, &name, cx);
        }
        for url in owed.shares {
            crate::page_tools::share(self, &url, cx);
        }
        // ADR-010: an agent asks to use this profile: the approval sheet asks the person
        // (`ui::agent_sheet`), one ask at a time.
        for ask in owed.agent_asks {
            log(&format!(
                "agent session asked by {} ({}): waiting for the person",
                ask.client,
                ask.mode.as_str()
            ));
            self.agents.ask(ask);
        }
        // ADR-010 decision 4: a session asks for an origin grant: the same bar asks the person,
        // in the same queue.
        for ask in owed.origin_asks {
            log(&format!(
                "agent session {} asked for {} on {}: waiting for the person",
                ask.session,
                ask.level.as_str(),
                ask.origin
            ));
            self.agents.ask_origin(ask);
        }
        // ADR-010 decision 5: a session's consequential call is held: the same bar asks the
        // person, in the same queue.
        for ask in owed.confirm_asks {
            log(&format!(
                "agent session {} wants to {}: waiting for the person",
                ask.session,
                ask.ask.summary()
            ));
            self.agents.ask_confirm(ask);
        }
        // A question that came while the person types waits for its moment (`ask_takes_keyboard`,
        // the address field): the window looks again when they stop.
        if self.agents.front().is_some() {
            self.watch_person(cx);
        }
        self.follow_person(cx);
        // MCP 3e-ii: the person allowed a held call on a high-risk site: Touch ID or the Mac's
        // password, through the vault's authenticator, before it goes on.
        for ask in owed.proofs {
            self.prove_agent_confirm(ask, cx);
        }
        // P4: the vault's effects (no secret in any), for its app half.
        if let Some(vault) = self.vault.as_mut() {
            for effect in &owed.vault {
                crate::vault::effects::run(effect, vault, &mut self.web.page, cx);
            }
        }
        // A profile switched or deleted (P5): the engine's half is done (the leaving profile's views
        // are gone); the app opens the files and gives the engine the new profile's state.
        if !owed.profile_ops.is_empty() {
            // ADR-010: an agent session never outlives the profile it was approved for; the engine
            // failed the asks that waited ("the profile changed").
            if owed
                .profile_ops
                .iter()
                .any(|op| matches!(op, ProfileOp::Switch(_)))
            {
                self.agents.forget_asks();
                self.end_agent_sessions(SessionEnd::ProfileSwitch, cx);
            }
            self.run_profile_ops(owed.profile_ops, cx);
        }
        // ADR-010 decision 3: Agent access turned off ends every agent session at once, as Stop
        // does for each (after a profile switch, which ended them already, this finds none).
        if let Some(ended) =
            wiring::agent_access_now(&mut self.agents, &mut self.engine, &mut self.host)
        {
            self.agent_sessions_ended(ended, SessionEnd::AccessOff, cx);
        }
        // ADR-015: the sheet offers Full access while Settings does; off, the sessions that had it
        // go idle after 30 minutes again.
        let offered = wiring::offers_full_access(self.engine.snapshot());
        if self.agents.full_access(offered) {
            self.arm_agent_idle(cx);
            cx.notify();
        }
        // F-G: the web engine mirrors the sites allowed to open pop-ups (**Always allow**, a
        // profile switch, settings), so such a page's `window.open` gets a live window, not nil.
        // A copy only when the list changed (`PageEngine::set_popup_sites`).
        self.web
            .page
            .set_popup_sites(&self.engine.snapshot().settings.popup_sites);
        // The Dock follows the downloads list (no timer: only after a call or an event).
        let downloads = &self.engine.snapshot().downloads;
        self.dock.show(downloads.running(), downloads.progress());
        if let Some(id) = owed.raise {
            crate::ui::windows::raise(id, cx);
        }
        if owed.focus_field {
            cx.emit(BrowserEvent::FocusField);
        }
        if let Some((width, height)) = owed.resize {
            cx.emit(BrowserEvent::ResizeWindow { width, height });
        }
        // A record the host dropped because its kind is read-only (a failed read at launch): the
        // person hears it once per kind, since what they just changed is not being saved.
        self.dropped = self.host.take_dropped();
        if let Some(serial) = self.board.after_call(&self.host.take_withheld()) {
            self.start_notice_timer(serial, cx);
        }
        // A page the selected tab could not load: said while it stands, and taken down as soon as
        // it does not (a page came, another load, another tab).
        let failed = self.engine.snapshot().selected_load_failure();
        if let Some(serial) = self.failure.follow(&mut self.board, failed) {
            self.start_notice_timer(serial, cx);
        }
        // Find: the bar leaves a page that is not the one it opened on, and takes its answers.
        self.sync_find();
        self.reap_find();
        self.reap_bookmark_edit();
        self.reap_reader(cx);
        self.reap_pick(cx);
        self.reap_pip(cx);
        self.reap_paste(cx);
        self.reap_update(cx);
        self.reap_saves(cx);
        self.reap_clears(cx);
        self.announce_update(cx);
        cx.notify();
    }

    /// A check the timer ran found a newer build: one notice, once per build. While a check or install
    /// that the person asked for is out (`update_wait`) its own answer speaks (`reap_update`), and where
    /// the update bar is up it says it.
    fn announce_update(&mut self, cx: &mut Context<Browser>) {
        if self.update_wait.is_some() || self.update_bar().is_some() {
            return;
        }
        let snapshot = self.engine.snapshot();
        let Some((build, said)) = notice::update_found(
            &snapshot.update,
            snapshot.settings.flags.auto_update,
            self.announced_update,
        ) else {
            return;
        };
        self.announced_update = Some(build);
        if let Some(serial) = self.board.offer(said) {
            self.start_notice_timer(serial, cx);
        }
    }

    /// What the engine asked of the app about profiles, done in order (`wiring::apply_profile_ops`):
    /// a switch opens the target's file and installs its state, as the launch does; a delete removes
    /// the folder and erases the WebKit stores. What the entered profile's file said at load (a part
    /// that could not be read, a profile that could not be opened) is told in the notice bar, as at
    /// launch. The restore leaves work of its own (a timer, the focus), which `settle` takes.
    fn run_profile_ops(&mut self, ops: Vec<ProfileOp>, cx: &mut Context<Browser>) {
        let clock: Arc<dyn Clock + Send + Sync> = Arc::new(SystemClock);
        let reports =
            wiring::apply_profile_ops(&mut self.engine, &mut self.web, &mut self.host, ops, &clock);
        for report in reports {
            // P4: the flag is off in the profile entered: the pads and the password shown go.
            if !report.forms_on
                && let Some(vault) = self.vault.as_ref()
            {
                vault.with(|k| k.forget_page());
            }
            let failed = report.failed.as_ref().map(|(id, _)| {
                self.engine
                    .snapshot()
                    .profiles
                    .get(id)
                    .map_or_else(|| id.to_string(), |p| p.name.clone())
            });
            self.host.announce(&notice::announced(&report.read_only));
            let said = notice::with_profile_fallback(
                notice::startup_with_curtain(&report.read_only, report.bookmarks, &report.curtain),
                failed.as_deref(),
            );
            if let Some(said) = said {
                self.show_notice(said, cx);
            }
        }
        self.settle("profile switch", cx);
    }

    /// Subscribes to the OS memory signal: each change runs `tabs.memoryPressure`.
    pub fn watch_memory_pressure(&mut self, cx: &mut Context<Browser>) {
        let this = cx.weak_entity();
        let async_cx = cx.to_async();
        let subscription = pressure::subscribe(move |level| {
            let this = this.clone();
            // Deferred to a task: the source fires from the main queue, outside any GPUI update.
            async_cx
                .spawn(async move |cx: &mut AsyncApp| {
                    with_weak_browser(&this, cx, |browser, cx| {
                        browser.internal(
                            "tabs.memoryPressure",
                            json!({ "level": level_name(level) }),
                            cx,
                        )
                    });
                })
                .detach();
        });
        if !subscription.is_active() {
            log("memory pressure: no source (not on the main thread)");
        }
        self.pressure = Some(subscription);
    }

    // ---- agent sessions (ADR-010 decision 3, MCP Phase 3c-ii) ------------------------------------

    /// The approval sheet's queue and the live agent sessions, for the sheet, the toolbar's
    /// indicator and the tabs' banners to draw.
    pub fn agents(&self) -> &AgentBoard {
        &self.agents
    }

    /// The person answered the agent ask `reply` in the approval sheet. **The only place an
    /// approval is made:** `click` can only be built by the sheet's own GPUI handlers
    /// (`ui::agent_sheet`), which only real input reaches (agent-caused input goes to a page's web
    /// view, never to GPUI). The engine grants the weaker of the asked and the chosen mode; the
    /// script router binds the session to the connection when the answer reaches it.
    pub fn agent_decided(
        &mut self,
        click: crate::ui::agent_sheet::PersonsClick,
        reply: ReplyId,
        choice: Choice,
        cx: &mut Context<Browser>,
    ) {
        let _spent = click;
        let Some(decision) = self.agents.decide(reply, choice, Instant::now()) else {
            return;
        };
        log(&format!(
            "agent session {}: {}",
            if decision.approved.is_some() {
                "allowed"
            } else {
                "denied"
            },
            match decision.approved {
                Some(mode) if decision.full => format!("{} with full access", mode.as_str()),
                Some(mode) if decision.once => format!("{} once", mode.as_str()),
                Some(mode) => mode.as_str().to_owned(),
                None => "by the person".to_owned(),
            }
        ));
        if !decision.spaces.is_empty() {
            log(&format!(
                "agent session: {} of the person's spaces turned on",
                decision.spaces.len()
            ));
        }
        self.web_event(
            WebEvent::AgentSessionDecided {
                reply: decision.reply,
                approved: decision.approved,
                once: decision.once,
                full: decision.full,
                spaces: decision.spaces,
            },
            cx,
        );
    }

    /// The person clicked the chip of their space `space` in the approval sheet's "Spaces:" row
    /// for the ask `reply` (MCP 3d-ii): it turns on or off for that session. **The only place a
    /// session's scope is widened**, and only before the session begins: `click` can only be
    /// built by the sheet's own GPUI handlers (`ui::agent_sheet`), as for `agent_decided`.
    pub fn toggle_agent_space(
        &mut self,
        click: crate::ui::agent_sheet::PersonsClick,
        reply: ReplyId,
        space: emblem_primitives::SpaceId,
        cx: &mut Context<Browser>,
    ) {
        let _spent = click;
        self.agents.toggle_space(reply, space);
        cx.notify();
    }

    /// The person answered the origin ask `reply` in the grant prompt: **Allow for this session**
    /// (`allow`) or **Deny**. **The only place an origin grant is made:** `click` can only be
    /// built by the bar's own GPUI handlers (`ui::agent_sheet`), as for `agent_decided`. The
    /// engine keeps the grant with the session until it ends.
    pub fn origin_decided(
        &mut self,
        click: crate::ui::agent_sheet::PersonsClick,
        reply: ReplyId,
        allow: bool,
        cx: &mut Context<Browser>,
    ) {
        let _spent = click;
        let Some(decision) = self.agents.decide_origin(reply, allow) else {
            return;
        };
        log(&format!(
            "agent origin ask: {}",
            if decision.allowed {
                "allowed for the session"
            } else {
                "denied by the person"
            }
        ));
        self.web_event(
            WebEvent::AgentOriginDecided {
                reply: decision.reply,
                allowed: decision.allowed,
            },
            cx,
        );
    }

    /// The person answered the held call `reply` in the confirmation bar: **Allow once** (`allow`)
    /// or **Deny** (ADR-010 decision 5, MCP 3e-i). **The only place a held call is let go:**
    /// `click` can only be built by the bar's own GPUI handlers (`ui::agent_sheet`), as for
    /// `agent_decided`. The answer covers that one call; the engine checks the page still shows
    /// what the person saw before it runs.
    pub fn confirm_decided(
        &mut self,
        click: crate::ui::agent_sheet::PersonsClick,
        reply: ReplyId,
        allow: bool,
        cx: &mut Context<Browser>,
    ) {
        let _spent = click;
        let Some(decision) = self.agents.decide_confirm(reply, allow) else {
            return;
        };
        log(&format!(
            "agent held call: {}",
            if decision.allowed {
                "allowed once"
            } else {
                "declined by the person"
            }
        ));
        self.web_event(
            WebEvent::AgentConfirmDecided {
                reply: decision.reply,
                allowed: decision.allowed,
            },
            cx,
        );
    }

    /// A held call on a high-risk site the person allowed (MCP 3e-ii, `Effect::ProveAgentConfirm`):
    /// the vault's authenticator asks (Touch ID or the Mac's password; a test world's
    /// `EMBLEM_TEST_AUTH`), saying "allow “<client>” to <action> on <origin>". No vault, or an
    /// authenticator that never answers, is a Mac that can't ask: never a run.
    fn prove_agent_confirm(&mut self, ask: crate::wiring::ProveAsk, cx: &mut Context<Browser>) {
        let client = self
            .agents
            .client_of(ask.session)
            .unwrap_or("an agent")
            .to_owned();
        let reason = ask.ask.auth_reason(&client);
        log(&format!(
            "agent session {} on a high-risk site: asking for a proof (Touch ID, Windows Hello or the password)",
            ask.session
        ));
        let auth = self
            .vault
            .as_ref()
            .and_then(|v| v.with(|k| Arc::clone(&k.backend.auth)));
        let (tx, rx) = futures::channel::oneshot::channel();
        match auth {
            Some(auth) => auth.authenticate(
                &reason,
                Box::new(move |proof| {
                    let _gone = tx.send(proof);
                }),
            ),
            None => {
                let _gone = tx.send(Proof::NotPossible);
            }
        }
        let reply = ask.reply;
        cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
            let proof = rx.await.unwrap_or(Proof::NotPossible);
            with_weak_browser(&this, cx, |b, cx| b.agent_proved(reply, proof, cx));
        })
        .detach();
    }

    /// The authenticator answered for the high-risk held call `reply`. **The only place a proof
    /// is made:** only `prove_agent_confirm`'s callback calls it, with what the authenticator said.
    /// The engine lets the call go on only for `Proof::Allowed` (then checks the page as after
    /// **Allow once**).
    fn agent_proved(&mut self, reply: ReplyId, proof: Proof, cx: &mut Context<Browser>) {
        log(&format!(
            "agent held call on a high-risk site: {}",
            match proof {
                Proof::Allowed => "proved",
                Proof::Denied => "declined when asked to prove it",
                Proof::NotPossible => "this computer can't ask for a proof",
            }
        ));
        self.web_event(WebEvent::AgentConfirmProved { reply, proof }, cx);
    }

    /// The person picked a lower mode for the ask `reply` in the sheet.
    pub fn lower_agent_mode(
        &mut self,
        reply: ReplyId,
        mode: emblem_engine::agent_access::AgentMode,
        cx: &mut Context<Browser>,
    ) {
        self.agents.lower(reply, mode);
        cx.notify();
    }

    /// **Stop** (the toolbar's indicator, a tab's banner) or an idle session: the session ends now
    /// in the window, and the script socket's task revokes it, answers its waiting requests
    /// (`script::AGENT_SESSION_STOPPED`) and closes its connection.
    pub fn stop_agent(&mut self, session: u64, why: SessionEnd, cx: &mut Context<Browser>) {
        if self.agents.ended(session) {
            log(&format!("agent session {session} stopped: {}", why.words()));
        }
        if let Some(stops) = &self.agent_stops {
            let _gone = stops.unbounded_send((Some(session), why));
        }
        self.arm_agent_idle(cx);
        cx.notify();
    }

    /// Every agent session ends (`why`: the Mac sleeps or locks, the profile changed, Emblem quits).
    pub fn end_agent_sessions(&mut self, why: SessionEnd, cx: &mut Context<Browser>) {
        let ended = self.agents.end_all();
        self.agent_sessions_ended(ended, why, cx);
    }

    /// The sessions `ended` are over in the window (`why`): the script socket's task stops every
    /// session (`Router::stop_all`: their waiting requests answered, their connections closed).
    fn agent_sessions_ended(
        &mut self,
        ended: Vec<u64>,
        why: SessionEnd,
        cx: &mut Context<Browser>,
    ) {
        if !ended.is_empty() {
            log(&format!("agent sessions {ended:?} ended: {}", why.words()));
        }
        if let Some(stops) = &self.agent_stops {
            let _gone = stops.unbounded_send((None, why));
        }
        self.arm_agent_idle(cx);
        cx.notify();
    }

    /// The one idle timer: due when the next live session has gone `agent_session::IDLE` without a
    /// call; none while no session is live. Replacing the task cancels the one before.
    fn arm_agent_idle(&mut self, cx: &mut Context<Browser>) {
        let Some(due) = self.agents.next_idle() else {
            self.agent_idle = None;
            return;
        };
        let wait = due.saturating_duration_since(Instant::now());
        self.agent_idle = Some(cx.spawn(
            async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                cx.background_executor().timer(wait).await;
                with_weak_browser(&this, cx, |browser, cx| browser.end_idle_agents(cx));
            },
        ));
    }

    /// The idle timer ran out: every session idle for `IDLE` ends; the timer is set again for the
    /// rest.
    fn end_idle_agents(&mut self, cx: &mut Context<Browser>) {
        if let Some(timer) = self.agent_idle.take() {
            timer.detach();
        }
        for session in self.agents.idle_expired(Instant::now()) {
            self.stop_agent(session, SessionEnd::Idle, cx);
        }
        self.arm_agent_idle(cx);
    }

    /// The person clicked in the page of `surface`, typed in it, or (`None`) typed elsewhere in
    /// Emblem (`person`). Called for every key: it costs a note, and a redraw only when an agent's
    /// banner changes.
    pub fn person_used(&mut self, surface: Option<SurfaceId>, cx: &mut Context<Browser>) {
        let now = Instant::now();
        let tab = surface.and_then(|surface| {
            self.engine
                .snapshot()
                .strips()
                .flat_map(|strip| &strip.tabs)
                .find(|tab| tab.surface == Some(surface))
                .map(|tab| tab.id)
        });
        let before = self.person.tab(now);
        self.person.used(tab, now);
        if self.agents.is_idle() {
            return;
        }
        if self.person.tab(now) != before {
            // The page they used before is free, and the banners say so.
            self.tell_person_moved();
            cx.notify();
        }
        self.watch_person(cx);
    }

    /// Is the person clicking or typing now, anywhere in Emblem?
    pub fn person_busy(&self) -> bool {
        self.person.busy(Instant::now())
    }

    /// Does the person use the page of `tab` now?
    pub fn person_uses(&self, tab: TabId) -> bool {
        self.person.tab(Instant::now()) == Some(tab)
    }

    /// The keyboard goes to the agent's question `reply` when it comes up: not while the person
    /// types, and a session's only over the tab it is about.
    pub fn ask_takes_keyboard(&self, reply: ReplyId) -> bool {
        let state = self.engine.snapshot();
        !self.person_busy()
            && self
                .agents
                .takes_keyboard(reply, |tab| state.on_screen(tab))
    }

    /// Looks again when the person has been quiet for long enough. One timer: a key pressed
    /// meanwhile does not start another, the one that runs out waits for the rest.
    fn watch_person(&mut self, cx: &mut Context<Browser>) {
        if self.person_quiet.is_some() {
            return;
        }
        let Some(wait) = self.person.quiet_in(Instant::now()) else {
            return;
        };
        self.person_quiet = Some(cx.spawn(
            async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                cx.background_executor().timer(wait).await;
                with_weak_browser(&this, cx, |browser, cx| {
                    if let Some(timer) = browser.person_quiet.take() {
                        timer.detach();
                    }
                    // Also while they are still at it: a call may have waited long enough.
                    browser.tell_person_moved();
                    browser.watch_person(cx);
                    cx.notify();
                });
            },
        ));
    }

    /// The person's page may have gone off the screen (after every call and event): it is free.
    fn follow_person(&mut self, cx: &mut Context<Browser>) {
        let Some(tab) = self.person.tab(Instant::now()) else {
            return;
        };
        if !self.engine.snapshot().on_screen(tab) {
            self.person.left();
            self.tell_person_moved();
            cx.notify();
        }
    }

    /// The script socket's task looks at the calls that wait for the person.
    fn tell_person_moved(&self) {
        if let Some(moves) = &self.person_moves {
            let _gone = moves.unbounded_send(());
        }
    }

    /// Ends every agent session when the Mac is about to sleep or its screen locks.
    pub fn watch_away(&mut self, cx: &mut Context<Browser>) {
        let this = cx.weak_entity();
        let async_cx = cx.to_async();
        self.away = crate::platform::watch_away(move |why| {
            let this = this.clone();
            // Deferred to a task: the observer fires from the main queue, outside any GPUI update.
            async_cx
                .spawn(async move |cx: &mut AsyncApp| {
                    with_weak_browser(&this, cx, |browser, cx| {
                        log(&format!("agent sessions end: {why}"));
                        browser.end_agent_sessions(SessionEnd::Away, cx);
                    });
                })
                .detach();
        });
    }

    /// What the script router said about its agent sessions (`script::AgentNews`), into the board.
    fn agent_news(&mut self, news: Vec<script::AgentNews>, cx: &mut Context<Browser>) {
        // A call may have begun to wait for the person: the timer that frees it runs, also when their
        // last click came before there was an agent to look out for (`person_used`).
        self.watch_person(cx);
        if news.is_empty() {
            return;
        }
        let now = Instant::now();
        for item in news {
            match item {
                script::AgentNews::Began {
                    session,
                    reply,
                    client,
                    mode,
                    once,
                    full,
                } => {
                    log(&format!(
                        "agent session {session} began: {client} ({}{}{})",
                        mode.as_str(),
                        if once { ", once" } else { "" },
                        if full { ", full access" } else { "" }
                    ));
                    self.agents.began(session, reply, client, mode, once, now);
                    if full {
                        self.agents.got_full(session);
                    }
                }
                script::AgentNews::Called { session, touch } => {
                    let tab = match touch {
                        script::Touch::Nothing => None,
                        script::Touch::Tab(tab) => Some(tab),
                        script::Touch::Selected => self.engine.snapshot().strip.selected,
                    };
                    self.agents.called(session, tab, now);
                }
                script::AgentNews::Ended { session, why } => {
                    if self.agents.ended(session) {
                        log(&format!("agent session {session} ended: {}", why.words()));
                    }
                    // ADR-010 decision 4: its origin grants die with it, and its origin asks still
                    // waiting are answered. Every end reaches here: Stop, idle, Allow once spent,
                    // sleep or lock, a profile switch, quit, its connection closed.
                    self.engine
                        .end_agent_session(session, why, &mut self.web, &mut self.host);
                }
                script::AgentNews::AskGone { reply } => {
                    self.agents.forget_ask(reply);
                }
            }
        }
        self.arm_agent_idle(cx);
        cx.notify();
    }

    /// Serves the script socket `server`, whose threads push into `events`: one task takes each
    /// event (a request, or a connection that ended) and each answer the host delivers for an id the
    /// router claimed, and hands it to a `Router` inside the browser's lease (see the module docs).
    pub fn serve_script(
        &mut self,
        server: script::Server,
        events: UnboundedReceiver<script::Event>,
        cx: &mut Context<Browser>,
    ) {
        let (answers_in, answers) = futures::channel::mpsc::unbounded();
        self.host.deliver_claimed_replies(answers_in);
        let (stops_in, stops) = futures::channel::mpsc::unbounded();
        self.agent_stops = Some(stops_in);
        let (moves_in, moves) = futures::channel::mpsc::unbounded();
        self.person_moves = Some(moves_in);
        self.script = Some(server);
        cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
            let mut wakes = futures::stream::select(
                futures::stream::select(
                    events.map(Wake::Event),
                    answers.map(|(id, answer)| Wake::Answer(id, answer)),
                ),
                futures::stream::select(stops.map(Wake::Stop), moves.map(|()| Wake::PersonMoved)),
            );
            let mut router = Router::default();
            while let Some(wake) = wakes.next().await {
                // A panic is caught inside the lease; a request it held is answered `internal`
                // when its responder drops. The loop ends only when the browser is gone.
                let alive = with_weak_browser(&this, cx, |browser, cx| {
                    match wake {
                        Wake::Event(event) => {
                            let mut target = script::Hosted(ScriptRun {
                                browser: &mut *browser,
                                cx: &mut *cx,
                            });
                            router.event(event, &mut target);
                        }
                        Wake::Answer(id, answer) => router.deliver(id, answer),
                        // ADR-010: Stop, an idle session, sleep, a profile switch, quit.
                        Wake::Stop((Some(session), why)) => router.stop(session, why),
                        Wake::Stop((None, why)) => router.stop_all(why),
                        Wake::PersonMoved => {
                            let mut target = script::Hosted(ScriptRun {
                                browser: &mut *browser,
                                cx: &mut *cx,
                            });
                            router.person_moved(&mut target);
                        }
                    }
                    browser.agent_news(router.take_news(), cx);
                });
                if alive.is_none() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Removes the script socket's file, clears a copied password still waiting for its 90 s
    /// timer (P4 V-M1: the timer dies with the process; cleared only if nothing was copied since),
    /// writes what is pending and stops the writer. Safe to call twice.
    pub fn shutdown(&mut self) {
        // ADR-010: no agent session outlives Emblem (the process ending closes its connections;
        // the socket's task is told too, in case it runs once more).
        self.agents.end_all();
        self.agents.forget_asks();
        if let Some(stops) = &self.agent_stops {
            let _gone = stops.unbounded_send((None, SessionEnd::Quit));
        }
        if let Some(server) = self.script.take() {
            server.remove();
        }
        if let Some(vault) = &self.vault {
            vault.with(crate::vault::effects::Keeper::on_quit);
        }
        self.host.shutdown();
        #[cfg(windows)]
        self.web.page.shutdown();
    }

    /// The quit path: the writer first, then the app.
    pub fn quit(browser: &Entity<Browser>, cx: &mut App) {
        let quitting = browser.read(cx).quitting.replace(true);
        with_browser(browser, cx, |b, _| b.shutdown());
        if !quitting {
            cx.quit();
        }
    }

    /// **Restart now** (the update bar, Settings): the quit path, and Emblem opens again once this
    /// process has gone, which installs the update that is ready (`updater::apply_at_launch`). Nothing
    /// without one. When something would be lost the bar asks first. When the app cannot be opened
    /// again nothing is quit, and the notice bar says what to do.
    pub fn restart(browser: &Entity<Browser>, cx: &mut App) {
        let go = with_browser(browser, cx, |b, cx| {
            let staged = matches!(
                b.state().update.state,
                emblem_domain::update::UpdateState::Staged { .. }
            );
            if !staged || b.quitting.get() {
                return false;
            }
            let losses = b.restart_losses();
            cx.notify();
            if !b.update_answers.restart(losses) {
                return false;
            }
            let started = b.restart.as_ref().map(crate::updater::Restart::start);
            match started {
                Some(Ok(())) => true,
                other => {
                    log(&format!("restart: {other:?}"));
                    b.show_notice(Notice::problem(update_bar::RESTART_FAILED), cx);
                    false
                }
            }
        });
        if go {
            Browser::quit(browser, cx);
        }
    }
}

/// `tab.pin`'s params that flip `tab`: pinned if it is not, unpinned if it is.
pub(crate) fn pin_toggle_params(tab: &emblem_domain::Tab) -> Value {
    json!({ "id": tab.id.0, "pinned": !tab.pinned })
}

/// Can "Pin or Unpin Tab" do anything now? It needs a selected tab (any tab can be pinned: an
/// Emblem page, a private tab, a reading view). The window listens for the action only while this
/// is true (`WindowView::render`), and GPUI greys a menu item whose action nobody listens for
/// (`is_action_available`), so the item is enabled exactly then.
pub(crate) fn can_pin(state: &BrowserState) -> bool {
    state.strip.selected_tab().is_some()
}

/// The download a web event is about when it may change what the notice bar says: one that
/// starts, is held, finishes or fails (never its progress).
fn download_of(e: &WebEvent) -> Option<DownloadId> {
    match e {
        WebEvent::DownloadStarted { id, .. }
        | WebEvent::DownloadHeld { id, .. }
        | WebEvent::DownloadFinished { id }
        | WebEvent::DownloadFailed { id, .. } => Some(*id),
        _ => None,
    }
}

/// Does **×** on the notice that is up end a pick: a pick is out (`pick_wait`) and the notice is the
/// one that told the person how to choose? (`Browser::dismiss_notice`)
fn dismiss_cancels_pick(pick_out: bool, showing: Option<&str>) -> bool {
    pick_out && showing == Some(notice::PICKING)
}

/// A Paste and Go that waits for the page's answer.
struct PasteWait {
    /// The reply of `page.editing`.
    reply: ReplyId,
    /// The tab that was asked: the answer is about its page and no other.
    asked: TabId,
    /// What `field.submit` will run, the clipboard's text in it (never logged).
    params: Value,
}

/// Does the answer of the page of tab `asked` still mean something? Only while that tab is the
/// selected one: the person may have moved to another tab while the page was thinking, and that tab
/// (a form, an editor) was never asked.
pub(crate) fn answer_still_applies(asked: TabId, selected: Option<TabId>) -> bool {
    selected == Some(asked)
}

/// The line the notice bar says when Paste and Go did nothing for `said`, so it is never silent.
pub(crate) fn paste_refusal(said: PageSaid) -> Option<&'static str> {
    match said {
        PageSaid::Editable => Some(notice::PASTE_TYPING),
        PageSaid::Failed => Some(notice::PASTE_UNASKED),
        PageSaid::NotYet | PageSaid::NotEditable => None,
    }
}

/// What Paste and Go does with the clipboard.
#[derive(Debug, PartialEq)]
pub(crate) enum PasteGo {
    /// `field.submit`'s params: the text as one line, trimmed.
    Run(Value),
    /// There is no text, or only blanks.
    Empty,
    /// More text than an address may be (`MAX_URL_BYTES`): it is not even read as one.
    TooLong,
    /// More than one line: an address is one line, and the lines of a copied paragraph would run
    /// into one `http(s)` address with blanks in it (the first line's host, a junk path). The field's
    /// own paste makes them one line of text that the person reads and sends; Paste and Go has no
    /// such look, so it does nothing and says so.
    ManyLines,
}

/// `field.submit`'s params for the clipboard's `text` (`None`: it holds no text). The bound comes
/// first, on the text as it is (nothing is copied or scanned to find out that it is too long); then
/// the text is trimmed, and what is left must be one line (`ManyLines` otherwise). (GPUI hands over
/// the whole clipboard text, so the read itself cannot be bounded.)
pub(crate) fn paste_and_go_params(text: Option<&str>) -> PasteGo {
    let Some(text) = text else {
        return PasteGo::Empty;
    };
    if text.len() > emblem_primitives::MAX_URL_BYTES {
        return PasteGo::TooLong;
    }
    let line = text.trim();
    if line.is_empty() {
        return PasteGo::Empty;
    }
    if line.contains(['\r', '\n', '\u{2028}', '\u{2029}', '\u{85}']) {
        return PasteGo::ManyLines;
    }
    PasteGo::Run(json!({ "text": line }))
}

/// What Paste and Go does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasteStep {
    /// Ask the page whether the person is typing in it (`page.editing`) before anything else.
    Ask,
    /// Open what the clipboard holds (`field.submit`).
    Go,
    /// Do nothing: the key was the page's, or the page could not say.
    Nothing,
}

/// What the page said when it was asked (`page.editing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageSaid {
    /// Not asked yet.
    NotYet,
    /// Focus is in a field the person types in (or a frame, which a page cannot look into).
    Editable,
    /// Focus is on something that is not a field, or nowhere.
    NotEditable,
    /// The page did not answer in time, crashed or refused.
    Failed,
}

/// ⇧⌘V is a global key (ADR-001 F3), and it means "paste without formatting" in the web editors
/// people use, so Paste and Go yields to a page that is being typed in. A text input of Emblem's own
/// never gets here: it has the key's own bindings (`PLAIN_PASTE_CONTEXTS`: a plain paste). With a web
/// page that may own the key (`has_web_page`: the selected tab has a web view that is not a reading
/// view), the page is asked first; editable or silent means nothing happens (a loss pages that
/// paste with ⇧⌘V now have: owner decision). With no web page (a blank tab, an Emblem page), or one
/// that says it is not being typed in, the clipboard is opened.
pub(crate) fn paste_and_go_step(has_web_page: bool, said: PageSaid) -> PasteStep {
    match (has_web_page, said) {
        (false, _) | (true, PageSaid::NotEditable) => PasteStep::Go,
        (true, PageSaid::NotYet) => PasteStep::Ask,
        (true, PageSaid::Editable | PageSaid::Failed) => PasteStep::Nothing,
    }
}

/// What `page.editing` answered, as `PageSaid`.
pub(crate) fn page_said(answer: &Result<Value, EngineError>) -> PageSaid {
    match answer {
        Ok(Value::String(word)) if word == "editable" => PageSaid::Editable,
        Ok(Value::String(word)) if word == "no" => PageSaid::NotEditable,
        _ => PageSaid::Failed,
    }
}

/// Does the web engine hold a page the person may be typing in, for the selected tab `tab`?
pub(crate) fn has_web_page(tab: Option<&emblem_domain::Tab>) -> bool {
    tab.is_some_and(|t| t.life.has_view() && !t.is_reader())
}

/// A key context no element of the window has. A binding in it never fires; it exists so that the
/// menu item "Paste and Go" (`PasteAndGoMenu`) shows the key of the chord (GPUI writes the first
/// binding of an item's action beside it, matching or not).
pub(crate) const MENU_ONLY_CONTEXT: &str = "EmblemMenuOnly";

/// The key contexts of Emblem's own text inputs: in each of them ⇧⌘V is a plain paste into the
/// input (the field's own `EditPaste`, which makes the text one line), bound deeper than the global
/// Paste and Go, so it wins (GPUI prefers the deepest context). The address field, a dialog's or a
/// page's text input, and the find bar.
pub(crate) const PLAIN_PASTE_CONTEXTS: [&str; 3] = [
    FIELD_CONTEXT,
    crate::ui::text_input::INPUT_CONTEXT,
    crate::ui::find_bar::FIND_CONTEXT,
];

/// Does `Effect::CopyText` reach the person's clipboard? Not from a test world: a test run never
/// replaces what the person copied (R9), as it never opens Mail.
fn writes_clipboard(world_is_test: bool) -> bool {
    !world_is_test
}

/// `Effect::CopyText`, as a call left them: the last copy is what stays on the clipboard, written
/// by `write` (GPUI's clipboard in the app, a fake in the tests). A test world writes nothing: it
/// only `say`s how much it would have copied, never what (it may be a private tab's address, R4).
fn apply_copies(
    copies: &[emblem_engine::ClipText],
    world_is_test: bool,
    write: &mut dyn FnMut(&str),
    say: &mut dyn FnMut(String),
) {
    let Some(text) = copies.last() else {
        return;
    };
    if writes_clipboard(world_is_test) {
        write(text.as_str());
    } else {
        say(format!(
            "copy (test world, clipboard untouched): {} bytes",
            text.as_str().len()
        ));
    }
}

/// `Effect::OpenExternal`: the app macOS has for the scheme opens `url`. A test world only logs
/// it (`[decided-by-agent]`): a test run never opens Mail or FaceTime on the person's Mac (R9).
/// `confirmed`: the person said **Open** to "Open <app> to handle this link?".
fn open_external(url: &emblem_domain::ExternalUrl, confirmed: bool, world_is_test: bool) {
    if world_is_test {
        log(&format!(
            "open external (test world, not opened, confirmed {confirmed}): {}",
            url.as_str()
        ));
    } else if !crate::platform::sys::app::open_external(url, confirmed) {
        log(&format!("open external: no app took {}", url.scheme()));
    }
}

/// `Effect::RevealInFinder`: the Finder shows the file, only when it is a regular file directly in
/// the downloads folder `dir` (`may_reveal`). A test world only logs it (`[decided-by-agent]`, as
/// for `open_external`): a test run never brings the Finder up (R9).
fn reveal(path: &std::path::Path, dir: &std::path::Path, world_is_test: bool) {
    if !may_reveal(dir, path) {
        log(&format!(
            "reveal in Finder: refused, not a file in the downloads folder: {}",
            path.display()
        ));
    } else if world_is_test {
        log(&format!(
            "reveal in Finder (test world, not shown): {}",
            path.display()
        ));
    } else if !crate::platform::sys::reveal_in_finder(path) {
        log(&format!("reveal in Finder: cannot show {}", path.display()));
    }
}

/// May the Finder show `path`? Only a regular file (not a link) directly in the downloads folder
/// `dir` (`downloads::is_direct_child`), the same rule a cancelled download's partial file goes by.
pub fn may_reveal(dir: &std::path::Path, path: &std::path::Path) -> bool {
    emblem_domain::downloads::is_direct_child(dir, path)
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
}

/// Updates the browser with `f` under `trampoline::guard`, *inside* GPUI's lease of the entity:
/// a panic in `f` is caught and reported before the lease ends, so GPUI gets the browser back
/// and it goes on (the answer is `R::default()`). Every update of the browser goes through this
/// or `with_weak_browser` (R5).
pub fn with_browser<C: AppContext, R: Default>(
    browser: &Entity<Browser>,
    cx: &mut C,
    f: impl FnOnce(&mut Browser, &mut Context<Browser>) -> R,
) -> R {
    browser.update(cx, |b, cx| trampoline::guard(|| f(b, cx)))
}

/// `with_browser` from a task: `None` once the browser is gone.
pub fn with_weak_browser<R: Default>(
    browser: &WeakEntity<Browser>,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut Browser, &mut Context<Browser>) -> R,
) -> Option<R> {
    browser
        .update(cx, |b, cx| trampoline::guard(|| f(b, cx)))
        .ok()
}

/// What wakes the script socket's task.
enum Wake {
    /// A request from a connection, or the news that one ended.
    Event(script::Event),
    /// The answer to a request the router parked (its id was claimed in the host).
    Answer(ReplyId, Result<Value, EngineError>),
    /// Stop an agent session (`Some(id)`) or every one (`None`), from the window (ADR-010), and
    /// why.
    Stop((Option<u64>, SessionEnd)),
    /// The person may be done with the tab they used (`person`).
    PersonMoved,
}

/// The browser as the script router sees it (`script::Runs`): a command runs as `Browser::run` with
/// `Call::script()`, or `Call::script_for_agent` on a connection with an approved agent session; the claim of a `Pending` id is `script::Hosted`'s (tested without a window).
struct ScriptRun<'a, 'b> {
    browser: &'a mut Browser,
    cx: &'a mut Context<'b, Browser>,
}

impl script::Runs for ScriptRun<'_, '_> {
    fn knows(&self, cmd: &str) -> bool {
        self.browser.engine.knows(cmd)
    }

    fn run(
        &mut self,
        cmd: &str,
        params: Value,
        grant: Option<emblem_engine::agent_access::AgentGrant>,
    ) -> Result<Outcome<Value>, EngineError> {
        // A connection the person approved as an agent session carries its grant (the router's,
        // never the client's); every other call is a plain script call.
        let call = grant.map_or(Call::script(), Call::script_for_agent);
        let out = self.browser.run(cmd, params, call, self.cx);
        // A test world's probe gets the window's facts (the page slot, the save prompt's
        // buttons); a real world's has no `vault` and is returned as it is.
        match out {
            Ok(Outcome::Ready(probe)) if cmd == "window.probe" => {
                Ok(Outcome::Ready(crate::ui::save_prompt::probe_ui(probe)))
            }
            other => other,
        }
    }

    fn host(&mut self) -> &mut AppHost {
        &mut self.browser.host
    }

    fn person_uses(&self, tab: TabId) -> bool {
        self.browser.person_uses(tab)
    }
}

/// `tabs.memoryPressure`'s `level`.
fn level_name(p: Pressure) -> &'static str {
    match p {
        Pressure::Normal => "normal",
        Pressure::Warning => "warning",
        Pressure::Critical => "critical",
    }
}

// ---- actions ----------------------------------------------------------------------------------

/// A menu item or shortcut that runs command `id` from the window with `params`, JSON text as
/// the keymap writes it (`KeyBinding::params`): `cmd-3` is `tab.selectIndex {"index":3}`, `cmd-y`
/// is `page.open {"page":"history"}`. `None` is `{}`.
#[derive(Debug, Clone, PartialEq, Eq, gpui::Action)]
#[action(namespace = emblem, no_json, no_register)]
pub struct RunCommand {
    pub id: &'static str,
    pub params: Option<&'static str>,
}

impl RunCommand {
    pub const fn new(id: &'static str) -> RunCommand {
        RunCommand { id, params: None }
    }

    /// The params `execute` gets. Text that is not JSON is `null`, which every command refuses
    /// (`BadParams`): a broken binding fails loudly instead of running with no params. The
    /// app's tests check that every binding's params pass its command's check.
    pub fn params(&self) -> Value {
        match self.params {
            Some(text) => serde_json::from_str(text).unwrap_or(Value::Null),
            None => json!({}),
        }
    }
}

/// A menu item that runs command `id` with params only known when the bar is built: a space's or
/// a profile's id (`space.enter {"space":10}`, `profile.switch {"profile":"p2"}`,
/// `tab.moveToSpace {"space":3}`). `params` is JSON text as `RunCommand`'s are. These items have no
/// key, so they are not `RunCommand`s (whose params are the keymap's `&'static str`).
#[derive(Debug, Clone, PartialEq, Eq, gpui::Action)]
#[action(namespace = emblem, no_json, no_register)]
pub struct RunCommandWith {
    pub id: &'static str,
    pub params: String,
}

impl RunCommandWith {
    /// The params `execute` gets; text that is not JSON is `null` (every command refuses it).
    pub fn value(&self) -> Value {
        serde_json::from_str(&self.params).unwrap_or(Value::Null)
    }
}

/// Spaces and profiles are off until the person turns the flag on (R6), and then nothing in the
/// bar offers them: a key or a menu item that reaches one of their commands anyway says nothing
/// and does nothing (⌃1 with the flag off must not put up "That is not possible right now").
pub fn silent_without_spaces(id: &str, spaces_on: bool) -> bool {
    !spaces_on
        && (id.starts_with("space.") || id.starts_with("profile.") || id == "tab.moveToSpace")
}

/// The seam for the cards of the sidebar foot: a menu item that needs a name or a confirmation (New
/// Space…, Rename “X”…, New Profile…, Rename Profile…, Delete Profile…) calls this with its kind,
/// and the main window opens the card in its sidebar's foot: the same card the foot's own buttons
/// and menus open, about the current space or profile (`space_forms::card_for`). UI only: no
/// command runs from here, the card's own button runs it. With no foot to draw it (the tabs are
/// across the top, the sidebar is folded away) the window says where the cards are.
///
/// An action runs while GPUI is updating the window the key or the menu reached, and a window
/// cannot be updated again inside its own update, so the open is done at the end of the turn.
pub fn open_space_card(kind: CardKind, cx: &mut App) {
    let Some(main) = crate::ui::windows::front(cx) else {
        return;
    };
    cx.defer(move |cx| {
        trampoline::guard(|| {
            let _gone = main.update(cx, |root, window, cx| {
                root.open_space_card(kind, window, cx);
            });
        });
    });
}

// The edit commands. In the field they edit the field; with a page focused nothing in GPUI
// handles cut, copy, paste or select-all, so the key falls through to the menu item, whose
// `OsAction` sends `cut:` (...) to the page. Undo and redo reach GPUI either way and are passed
// on with `send_edit`.
actions!(
    emblem,
    [
        EditCut,
        EditCopy,
        EditPaste,
        EditSelectAll,
        EditUndo,
        EditRedo,
        Quit,
        FindOpen,
        FindNext,
        FindPrev,
        PasteAndGo,
        PasteAndGoMenu,
        SearchTabs,
        RecentTab,
        RecentTabBack,
        ClearHistory
    ]
);

/// The window's own shortcuts (`Keymap::window_keys`, whatever the flags) as GPUI actions.
#[cfg(test)]
pub fn window_actions(keymap: &Keymap) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    window_actions_of(keymap.window_keys())
}

/// `keys` as GPUI actions.
fn window_actions_of(
    keys: &[emblem_blueprint::WindowKey],
) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    keys.iter()
        .map(|key| {
            let action: Box<dyn gpui::Action> = match key.action {
                WindowAction::FindOpen => Box::new(FindOpen),
                WindowAction::FindNext => Box::new(FindNext),
                WindowAction::FindPrev => Box::new(FindPrev),
                WindowAction::PasteAndGo => Box::new(PasteAndGo),
                WindowAction::SearchTabs => Box::new(SearchTabs),
                WindowAction::RecentTab => Box::new(RecentTab),
                WindowAction::RecentTabBack => Box::new(RecentTabBack),
                WindowAction::ClearHistory => Box::new(ClearHistory),
            };
            (key.accel, action)
        })
        .collect()
}

/// The keymap's `(accelerator, command)` pairs, whatever the flags; each command carries its
/// binding's params.
#[cfg(test)]
pub fn keymap_commands(keymap: &Keymap) -> Vec<(&'static str, RunCommand)> {
    keymap
        .bindings()
        .iter()
        .map(|b| {
            (
                b.accel,
                RunCommand {
                    id: b.id,
                    params: b.params,
                },
            )
        })
        .collect()
}

/// The flags with every key-gating flag on (`spaces`, `web_inspector`, `tab_switching`): what the
/// tests read as "every key there is".
#[cfg(test)]
pub fn every_key_flag_on() -> Flags {
    Flags {
        spaces: true,
        web_inspector: true,
        tab_switching: true,
        split_view: true,
        several_windows: true,
        ..Flags::default()
    }
}

/// Every key the whole app answers (no key context) with every key-gating flag on: the keymap's
/// commands, the window's own keys and the Mac's standard keys, as `(accelerator, action)`. The
/// menu bar's shortcuts come from these bindings, and the tests read the same list.
/// `global_bindings_for` is what is bound for a set of flags.
#[cfg(test)]
pub fn global_bindings(keymap: &Keymap) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    global_bindings_for(keymap, &every_key_flag_on())
}

/// The keys the app binds for the flags `flags`: with `spaces` off the keymap's space and profile
/// keys (⌃1 to ⌃9) are left out, so GPUI does not take them from a page that wants them (a web
/// terminal, an in-browser editor): exactly the keys the app had before spaces (R6). The keys a
/// P3e flag gates (`KeyBinding::flag` and `unless`: ⌥⌘I, ⌘K, ⌃Tab) follow their flag the same way.
pub fn global_bindings_for(
    keymap: &Keymap,
    flags: &Flags,
) -> Vec<(&'static str, Box<dyn gpui::Action>)> {
    let mut all: Vec<(&'static str, Box<dyn gpui::Action>)> = Vec::new();
    for binding in keymap.active_bindings(flags) {
        if silent_without_spaces(binding.id, flags.spaces) {
            continue;
        }
        all.push((
            binding.accel,
            Box::new(RunCommand {
                id: binding.id,
                params: binding.params,
            }),
        ));
    }
    all.extend(window_actions_of(&keymap.active_window_keys(flags)));
    all.extend(crate::menu::system_actions(keymap));
    all
}

/// The key context of the address field: plain keys (Enter, Escape, arrows) are bound only in
/// it, so they never fire for a focused page (P0 finding 5).
pub const FIELD_CONTEXT: &str = "EmblemField";

/// Binds the keymap (commands, the window's keys and the Mac's standard keys) and the field's
/// keys, registers what they do, and builds the menu bar from them (GPUI takes each item's
/// shortcut from its binding).
pub fn install_keys_and_menus(browser: &Entity<Browser>, cx: &mut App) {
    let mut kept = KeptPage::default();
    let mut model = move |state: &BrowserState| MenuModel::with(state, kept.of(state));
    let mut shown = model(browser.read(cx).state());
    bind_keys(&shown.key_flags(), cx);
    install_command_handlers(browser, cx);
    set_menu_bar(&shown, browser, cx);
    // The bar follows the state, but is rebuilt only when what it shows changes (the flag, the
    // spaces and the profiles: `MenuModel`), never for the state's other changes and never per
    // frame. ⌃1 to ⌃9 are bound only while the flag is on, so the keys follow the flag with the bar.
    // The observer's body runs under the guard (R5): it calls AppKit, from GPUI's effect flush.
    cx.observe(browser, move |browser, cx| {
        trampoline::guard(|| {
            let now = model(browser.read(cx).state());
            // `spaces`, `web_inspector` or `tab_switching`: each gates keys (P3e).
            let flag_changed = now.key_flags() != shown.key_flags();
            match crate::menu::refresh(&mut shown, now) {
                Change::Nothing => {}
                // Add This Page or Edit Bookmark…: the item's own words, no new bar.
                Change::PageWords { from, to }
                    if platform::sys::rename_menu_item(crate::menu::BOOKMARKS_MENU, from, to) => {}
                Change::PageWords { .. } | Change::Bar => {
                    if flag_changed {
                        bind_keys(&shown.key_flags(), cx);
                    }
                    set_menu_bar(&shown, &browser, cx);
                }
            }
        });
    })
    .detach();
    // What GPUI calls a digit or punctuation key depends on the keyboard layout on Windows, so the
    // keys are bound again when it has changed (#76). Asked before each key is matched, not when
    // Windows says so: with a page focused it tells the page's process, not this window.
    let browser = browser.clone();
    let mut bound_in = platform::keys::layout();
    cx.intercept_keystrokes(move |_, _, cx| {
        trampoline::guard(|| {
            let now = platform::keys::layout();
            if now != bound_in {
                bound_in = now;
                let flags = MenuModel::with(browser.read(cx).state(), false).key_flags();
                bind_keys(&flags, cx);
            }
        });
    })
    .detach();
}

/// One key to bind: its accelerator, its action, and the key context it lives in (`None`: in every
/// context).
struct KeySpec {
    accelerator: &'static str,
    action: Box<dyn gpui::Action>,
    context: Option<&'static str>,
}

/// Where the keys are bound: GPUI's keymap in the app, a plain list in a test. GPUI adds bindings
/// and has no way to unbind one, so the only way to take a key away is `clear` and bind again;
/// `rebind` is the one place that does it.
trait KeyTable {
    /// Forgets every binding.
    fn clear(&mut self);
    /// Binds `keys`.
    fn bind(&mut self, keys: Vec<KeySpec>);
}

impl KeyTable for App {
    fn clear(&mut self) {
        self.clear_key_bindings();
    }

    fn bind(&mut self, keys: Vec<KeySpec>) {
        let mut bindings = Vec::new();
        for KeySpec {
            accelerator,
            action,
            context,
        } in keys
        {
            let predicate = match context.map(KeyBindingContextPredicate::parse) {
                Some(Ok(predicate)) => Some(Rc::new(predicate)),
                Some(Err(e)) => {
                    log(&format!("the key context of `{accelerator}`: {e}"));
                    continue;
                }
                None => None,
            };
            let accelerator = platform::keys::bound(accelerator);
            push_binding(&mut bindings, &accelerator, action, predicate, self);
        }
        self.bind_keys(bindings);
    }
}

/// The keys the app answers, for the flags `flags`: the keymap's commands (the space and profile
/// ones only with `spaces` on, so with it off a key such as ⌃1 is not taken from a page that wants
/// it: R6; the inspector's and ⌘K, ⌃Tab only with their flags), the window's own keys, the OS's
/// standard keys, and the field's and the dialogs' keys.
fn key_specs(flags: &Flags) -> Vec<KeySpec> {
    key_specs_for(
        &crate::platform::keymap(),
        crate::platform::PLAIN_PASTE_ACCEL,
        flags,
    )
}

/// Parameterized `key_specs` so tests can exercise both Mac and PC keymaps on any OS.
fn key_specs_for(keymap: &Keymap, plain_paste_accel: &'static str, flags: &Flags) -> Vec<KeySpec> {
    let mut keys: Vec<KeySpec> = global_bindings_for(keymap, flags)
        .into_iter()
        .map(|(accelerator, action)| KeySpec {
            accelerator,
            action,
            context: None,
        })
        .collect();
    #[cfg(windows)]
    {
        for extra in crate::win_accel::WINDOWS_EXTRAS {
            keys.push(KeySpec {
                accelerator: extra.accel,
                action: Box::new(RunCommand {
                    id: extra.id,
                    params: extra.params,
                }),
                context: None,
            });
        }
    }
    // ⇧Enter in the find bar goes to the previous match (Enter, Escape and Tab are its field's).
    keys.push(KeySpec {
        accelerator: "shift-enter",
        action: Box::new(FindPrev),
        context: Some(crate::ui::find_bar::FIND_CONTEXT),
    });
    for (accelerator, action) in crate::ui::field::bindings() {
        keys.push(KeySpec {
            accelerator,
            action,
            context: Some(FIELD_CONTEXT),
        });
    }
    // A dialog's fields (a prompt, a sign-in) take the field's keys, but Up, Down and the
    // suggestions are the address field's only.
    for (accelerator, action) in crate::ui::field::bindings() {
        if matches!(accelerator, "up" | "down") {
            continue;
        }
        keys.push(KeySpec {
            accelerator,
            action,
            context: Some(crate::ui::text_input::INPUT_CONTEXT),
        });
    }
    // ⇧⌘V (Ctrl+Shift+V on Windows) in a text input of ours is a plain paste, not Paste and Go.
    for context in PLAIN_PASTE_CONTEXTS {
        keys.push(KeySpec {
            accelerator: plain_paste_accel,
            action: Box::new(EditPaste),
            context: Some(context),
        });
    }
    // The menu item "Paste and Go" has an action of its own (it does not ask the page), and shows
    // the chord through a binding in a context no window ever has, so the chord itself stays the
    // guarded `PasteAndGo` (`MENU_ONLY_CONTEXT`).
    keys.push(KeySpec {
        accelerator: plain_paste_accel,
        action: Box::new(PasteAndGoMenu),
        context: Some(MENU_ONLY_CONTEXT),
    });
    keys
}

/// Dispatches an accelerator captured by WebView2 while the page has Win32 focus (P7 W1).
#[cfg(windows)]
pub(crate) fn run_win_accel(
    browser: &Entity<Browser>,
    action: crate::win_accel::AccelAction,
    cx: &mut App,
) {
    use crate::win_accel::AccelAction;
    match action {
        AccelAction::Command { id, params } => {
            let val = params
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            with_browser(browser, cx, |b, cx| {
                let _ran =
                    run_unless_silent(id, b.state().settings.flags.spaces, || b.ui(id, val, cx));
            });
        }
        AccelAction::Window(action) => match action {
            WindowAction::FindOpen => with_browser(browser, cx, |b, cx| b.find_open(cx)),
            WindowAction::FindNext => {
                with_browser(browser, cx, |b, cx| b.find_step(FindStep::Next, cx));
            }
            WindowAction::FindPrev => {
                with_browser(browser, cx, |b, cx| b.find_step(FindStep::Prev, cx));
            }
            WindowAction::PasteAndGo => paste_and_go_from_clipboard(browser, true, cx),
            WindowAction::SearchTabs => {
                on_window_view(cx, |root, window, cx| root.search_tabs(window, cx));
            }
            WindowAction::RecentTab => {
                on_window_view(cx, |root, window, cx| root.recent_tab(false, window, cx));
            }
            WindowAction::RecentTabBack => {
                on_window_view(cx, |root, window, cx| root.recent_tab(true, window, cx));
            }
            WindowAction::ClearHistory => {
                on_window_view(cx, |root, window, cx| root.ask_clear_history(window, cx));
            }
        },
        AccelAction::Quit => trampoline::guard(|| Browser::quit(browser, cx)),
    }
}

/// Binds the keys for the flags `flags` from nothing: every earlier binding is cleared first (a
/// flag going on and then off must leave its keys, ⌃1 to ⌃9, ⌘K, ⌥⌘I, unbound, or a page loses
/// them: R6).
fn rebind(table: &mut impl KeyTable, flags: &Flags) {
    table.clear();
    table.bind(key_specs(flags));
}

/// `rebind` on GPUI's keymap.
fn bind_keys(flags: &Flags, cx: &mut App) {
    rebind(cx, flags);
}

/// What a menu item or a key that runs command `id` does: nothing, and says nothing, for a space
/// or profile command while the flag is off (`silent_without_spaces`); `run` otherwise. `None` for
/// a silent one, so the caller lets the key go on (a page that wants it gets it).
pub fn run_unless_silent<R>(id: &str, spaces_on: bool, run: impl FnOnce() -> R) -> Option<R> {
    if silent_without_spaces(id, spaces_on) {
        None
    } else {
        Some(run())
    }
}

/// Does command `id` go to a native panel that has the keyboard instead of to the browser? Only
/// Close Tab asks (`ask`: `platform::close_tab_in_native_panel`, which closes the About panel and
/// answers `true`); every other command runs as it always did, and `ask` is not called for it.
pub fn native_panel_takes(id: &str, ask: impl FnOnce() -> bool) -> bool {
    id == "tab.close" && ask()
}

/// Registers what the app's commands, keys and menu items do.
fn install_command_handlers(browser: &Entity<Browser>, cx: &mut App) {
    let runner = browser.clone();
    cx.on_action(move |command: &RunCommand, cx: &mut App| {
        if trampoline::guard(|| {
            native_panel_takes(command.id, crate::platform::close_tab_in_native_panel)
        }) {
            // ⌘W with the About panel in front closed that panel: no tab closes (QA F-D).
            return;
        }
        crate::ui::windows::before_command(&runner, cx);
        let ran = with_browser(&runner, cx, |b, cx| {
            run_unless_silent(command.id, b.state().settings.flags.spaces, || {
                b.ui(command.id, command.params(), cx)
            })
            .is_some()
        });
        if !ran {
            // A key the flag-off app does not take: it goes on to the page (the global handler
            // would stop it otherwise: GPUI answers `performKeyEquivalent:` YES for a handled
            // action).
            cx.propagate();
        }
    });
    let runner = browser.clone();
    cx.on_action(move |command: &RunCommandWith, cx: &mut App| {
        crate::ui::windows::before_command(&runner, cx);
        let ran = with_browser(&runner, cx, |b, cx| {
            run_unless_silent(command.id, b.state().settings.flags.spaces, || {
                b.ui(command.id, command.value(), cx)
            })
            .is_some()
        });
        if !ran {
            cx.propagate();
        }
    });
    let finder = browser.clone();
    cx.on_action(move |_: &FindOpen, cx: &mut App| {
        crate::ui::windows::before_command(&finder, cx);
        with_browser(&finder, cx, |b, cx| b.find_open(cx));
    });
    let finder = browser.clone();
    cx.on_action(move |_: &FindNext, cx: &mut App| {
        crate::ui::windows::before_command(&finder, cx);
        with_browser(&finder, cx, |b, cx| b.find_step(FindStep::Next, cx));
    });
    let finder = browser.clone();
    cx.on_action(move |_: &FindPrev, cx: &mut App| {
        crate::ui::windows::before_command(&finder, cx);
        with_browser(&finder, cx, |b, cx| b.find_step(FindStep::Prev, cx));
    });
    // The chord yields to a page that is being typed in; the menu item does not (a person who
    // clicks a menu item is not typing into a page).
    let paster = browser.clone();
    cx.on_action(move |_: &PasteAndGo, cx: &mut App| {
        paste_and_go_from_clipboard(&paster, true, cx);
    });
    let paster = browser.clone();
    cx.on_action(move |_: &PasteAndGoMenu, cx: &mut App| {
        paste_and_go_from_clipboard(&paster, false, cx);
    });
    // P3e's window actions: the main window does each (the field's tabs mode, the switcher, the
    // History page's Clear menu). Each only starts something the person then finishes.
    cx.on_action(|_: &SearchTabs, cx: &mut App| {
        on_window_view(cx, |root, window, cx| root.search_tabs(window, cx));
    });
    cx.on_action(|_: &RecentTab, cx: &mut App| {
        on_window_view(cx, |root, window, cx| root.recent_tab(false, window, cx));
    });
    cx.on_action(|_: &RecentTabBack, cx: &mut App| {
        on_window_view(cx, |root, window, cx| root.recent_tab(true, window, cx));
    });
    cx.on_action(|_: &ClearHistory, cx: &mut App| {
        on_window_view(cx, |root, window, cx| root.ask_clear_history(window, cx));
    });
    let quitter = browser.clone();
    cx.on_action(move |_: &Quit, cx: &mut App| {
        trampoline::guard(|| Browser::quit(&quitter, cx));
    });
    // With a page focused, undo and redo go to it (nothing in GPUI handles them there).
    cx.on_action(|_: &EditUndo, _: &mut App| {
        trampoline::guard(|| crate::platform::sys::send_edit(Edit::Undo));
    });
    cx.on_action(|_: &EditRedo, _: &mut App| {
        trampoline::guard(|| crate::platform::sys::send_edit(Edit::Redo));
    });
    crate::menu::install_handlers(browser, cx);
}

/// Runs `f` on the main window's view at the end of the turn (an action runs while GPUI is
/// updating the window the key or the menu reached, and a window cannot be updated again inside
/// its own update), under the guard (R5). Nothing when there is no main window.
fn on_window_view(
    cx: &mut App,
    f: impl FnOnce(&mut WindowView, &mut gpui::Window, &mut Context<WindowView>) + 'static,
) {
    let Some(main) = crate::ui::windows::front(cx) else {
        return;
    };
    cx.defer(move |cx| {
        trampoline::guard(|| {
            let _gone = main.update(cx, |root, window, cx| f(root, window, cx));
        });
    });
}

/// Builds the menu bar for `model`, names its Help menu to AppKit and attaches the lazy lists
/// (`menu_lists::attach_all`: a rebuilt bar has new, empty submenus).
fn set_menu_bar(model: &MenuModel, browser: &Entity<Browser>, cx: &mut App) {
    cx.set_menus(crate::menu::menus_for(model));
    cx.set_dock_menu(crate::menu::dock_menu_for(model));
    crate::menu_lists::attach_all(browser, cx);
    // After the bar is set (a rebuilt bar is new menus): AppKit puts its search field in the Help
    // menu.
    if !trampoline::guard(|| crate::platform::sys::set_help_menu(crate::menu::HELP_MENU)) {
        log("the Help menu could not be named to AppKit");
    }
}

/// Paste and Go from the person's key press or menu click: the clipboard is read here, and nowhere
/// else (R7).
fn paste_and_go_from_clipboard(browser: &Entity<Browser>, ask_page: bool, cx: &mut App) {
    crate::ui::windows::before_command(browser, cx);
    let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
    with_browser(browser, cx, |b, cx| {
        b.paste_and_go(clipboard.as_deref(), ask_page, cx);
    });
}

fn push_binding(
    into: &mut Vec<KeyBinding>,
    accelerator: &str,
    action: Box<dyn gpui::Action>,
    context: Option<Rc<KeyBindingContextPredicate>>,
    cx: &App,
) {
    match KeyBinding::load(accelerator, action, context, false, None, cx) {
        Ok(binding) => into.push(binding),
        Err(e) => log(&format!("key `{accelerator}`: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_engine::{Registry, cmds};
    use gpui::MenuItem;

    /// The flags with only `spaces` as given (the P3e flags off).
    fn spaces(on: bool) -> Flags {
        Flags {
            spaces: on,
            ..Flags::default()
        }
    }

    /// P3e F1 (PT-10): the answers of the saves are taken after every call and event (`settle`),
    /// and a save that is out is watched, so "Saved <name>" is said. The taking itself is
    /// `page_tools::reap_saves`'s (tested there).
    /// P4 V-M1: every quit (the menu, the last window, the system: `on_app_quit` and `quit` both
    /// run `shutdown`) clears a copied password still waiting (`Keeper::on_quit`, tested in
    /// `vault::tests`).
    #[test]
    fn the_quit_path_clears_a_copied_password_still_waiting() {
        let app = include_str!("app.rs");
        let shutdown = &app[app.find("    pub fn shutdown(&mut self) {").unwrap()..];
        let shutdown = &shutdown[..shutdown.find("\n    }\n").unwrap()];
        assert!(
            shutdown.contains("vault.with(crate::vault::effects::Keeper::on_quit);"),
            "{shutdown}"
        );
        let new = &app[app.find("        cx.on_app_quit(").unwrap()..];
        assert!(new[..200].contains("browser.shutdown()"));
    }

    /// #29: a key or a menu item is about the window that is active, so each handler that runs
    /// something on the browser asks which that is first.
    #[test]
    fn a_key_or_a_menu_item_is_about_the_active_window() {
        let app = include_str!("app.rs");
        let handlers = &app[app.find("fn install_command_handlers(").unwrap()..];
        let handlers = &handlers[..handlers.find("\n}\n").unwrap()];
        let paste = &app[app.find("fn paste_and_go_from_clipboard(").unwrap()..];
        let paste = &paste[..paste.find("\n}\n").unwrap()];
        let mut run = 0;
        for handler in handlers.split("cx.on_action(").skip(1).chain([paste]) {
            let Some(runs) = handler.find("with_browser(") else {
                continue;
            };
            run += 1;
            assert!(
                handler[..runs].contains("windows::before_command("),
                "{handler}"
            );
        }
        assert_eq!(
            run, 6,
            "both kinds of command, the three of the find bar, Paste and Go"
        );
    }

    /// #29: what there is one of is the front window's, and what a call left is dealt with as the
    /// front window's also when a view of a window behind made the call.
    #[test]
    fn what_there_is_one_of_belongs_to_the_window_in_front() {
        let app = include_str!("app.rs");
        let body = |head: &str| {
            let from = &app[app.find(head).unwrap()..];
            &from[..from.find("\n    }\n").unwrap()]
        };
        assert!(body("    pub fn notice(&self)").contains("filter(|_| !self.behind())"));
        assert!(body("    pub fn find(&self)").contains("if self.behind() {"));
        let settle = body("    fn settle(");
        let steps = [
            "windows.front()",
            "let before = self.engine.look_from(front);",
            "self.settle_front(what, cx);",
            "self.engine.look_back(before);",
        ]
        .map(|step| {
            settle
                .find(step)
                .unwrap_or_else(|| panic!("{step}: {settle}"))
        });
        assert!(steps.is_sorted(), "{settle}");
    }

    /// A session's call that waits for the person is freed by a timer. The person's click starts it
    /// only while an agent is about, so the script's side starts it too, whatever the news.
    #[test]
    fn a_call_that_waits_for_the_person_always_has_a_timer() {
        let app = include_str!("app.rs");
        let news = &app[app.find("    fn agent_news(").unwrap()..];
        let news = &news[..news.find("\n    }\n").unwrap()];
        let watch = news.find("self.watch_person(cx);").unwrap();
        assert!(watch < news.find("if news.is_empty()").unwrap(), "{news}");
    }

    #[test]
    fn the_saves_are_watched_and_reaped_after_every_call() {
        let app = include_str!("app.rs");
        let every_call = &app[app.find("    fn settle(").unwrap()..];
        let every_call = &every_call[..every_call.find("\n    }\n").unwrap()];
        assert!(every_call.contains("self.settle_front(what, cx);"));
        let settle = &app[app.find("    fn settle_front(").unwrap()..];
        let settle = &settle[..settle.find("\n    }\n").unwrap()];
        assert!(settle.contains("self.reap_saves(cx);"), "{settle}");
        let watch = &app[app.find("    pub(crate) fn watch_save(").unwrap()..];
        let watch = &watch[..watch.find("\n    }\n").unwrap()];
        assert!(
            watch.contains("self.save_waits.push((reply, kind, name));"),
            "{watch}"
        );
        let tools = include_str!("page_tools.rs");
        let save = &tools[tools.find("\nfn save(").unwrap()..];
        let save = &save[..save.find("\n}\n").unwrap()];
        assert!(
            save.contains(
                "Ok(Outcome::Pending(reply)) => browser.watch_save(reply, kind, name, cx)"
            ),
            "{save}"
        );
    }

    #[test]
    fn keymap_installs_all_commands_known() {
        let registry = Registry::build(cmds::all()).unwrap();
        let commands = keymap_commands(&Keymap::default());
        assert_eq!(commands.len(), Keymap::default().bindings().len());
        // The space commands are merged (S1): the nine ⌃N keys are checked like every other key. A
        // registry without `space.enterIndex` fails here instead of skipping them (S5 review M3).
        assert!(
            registry.get("space.enterIndex").is_some(),
            "no space.enterIndex: the ⌃1 to ⌃9 keys would go unchecked"
        );
        for (accelerator, command) in &commands {
            let spec = registry
                .get(command.id)
                .unwrap_or_else(|| panic!("{accelerator}: no command `{}`", command.id));
            assert!(
                spec.surfaces().contains(emblem_engine::Surface::Ui),
                "{accelerator}: `{}` is not on the window's surface",
                command.id
            );
            // Every binding's params pass that command's own check.
            assert!(
                spec.check_params(&command.params()).is_ok(),
                "{accelerator}: {} {}",
                command.id,
                command.params()
            );
            // GPUI can read the accelerator.
            assert!(
                gpui::Keystroke::parse(accelerator).is_ok(),
                "{accelerator} is not a GPUI keystroke"
            );
        }
        // The params are the keymap's, passed on as they are written.
        let params = |accelerator: &str| {
            commands
                .iter()
                .find(|(a, _)| *a == accelerator)
                .map(|(_, c)| (c.id, c.params()))
                .unwrap()
        };
        for n in 1..=9_u8 {
            assert_eq!(
                params(&format!("cmd-{n}")),
                ("tab.selectIndex", json!({ "index": n }))
            );
        }
        for n in 1..=9_u8 {
            assert_eq!(
                params(&format!("ctrl-{n}")),
                ("space.enterIndex", json!({ "index": n }))
            );
        }
        assert_eq!(params("cmd-y"), ("page.open", json!({ "page": "history" })));
        assert_eq!(
            params("cmd-shift-j"),
            ("page.open", json!({ "page": "downloads" }))
        );
        assert_eq!(
            params("cmd-,"),
            ("page.open", json!({ "page": "settings" }))
        );
        assert_eq!(
            params("cmd-alt-b"),
            ("page.open", json!({ "page": "bookmarks" }))
        );
        assert_eq!(params("cmd-shift-b"), ("bookmark.add", json!({})));
        assert_eq!(params("cmd-t"), ("tab.new", json!({})));
    }

    #[test]
    fn a_space_or_profile_command_is_silent_while_the_flag_is_off() {
        // ctrl-1 with the flag off does nothing and says nothing (R6); with it on the engine
        // answers. Nothing else is silenced.
        for id in [
            "space.enterIndex",
            "space.next",
            "space.new",
            "profile.switch",
            "profile.new",
            "tab.moveToSpace",
        ] {
            assert!(silent_without_spaces(id, false), "{id}");
            assert!(!silent_without_spaces(id, true), "{id}");
        }
        for id in [
            "tab.selectIndex",
            "tab.new",
            "tab.move",
            "page.open",
            "spaces",
        ] {
            assert!(!silent_without_spaces(id, false), "{id}");
        }
    }

    /// S5 review H1 (R6): with the flag off the nine ⌃N keys are not bound at all, so GPUI does not
    /// take them from a page (GPUI answers `performKeyEquivalent:` YES for a key whose action it
    /// handled, and the page never sees it). With it on they are bound. Everything else is bound
    /// either way: the app's keys with the flag off are exactly the keys before P5.
    #[test]
    fn with_the_flag_off_ctrl_1_to_9_are_not_bound_and_with_it_on_they_are() {
        let keymap = Keymap::default();
        let off: Vec<&str> = global_bindings_for(&keymap, &spaces(false))
            .iter()
            .map(|(a, _)| *a)
            .collect();
        let on: Vec<&str> = global_bindings_for(&keymap, &spaces(true))
            .iter()
            .map(|(a, _)| *a)
            .collect();
        for n in 1..=9 {
            let chord = format!("ctrl-{n}");
            assert!(
                !off.contains(&chord.as_str()),
                "{chord} is bound with the flag off"
            );
            assert!(
                on.contains(&chord.as_str()),
                "{chord} is not bound with the flag on"
            );
        }
        // The rest is the same: nothing but the nine differs, and `global_bindings` is "on".
        let rest: Vec<&str> = on
            .iter()
            .copied()
            .filter(|a| {
                !(a.starts_with("ctrl-") && a.len() == 6 && a.as_bytes()[5].is_ascii_digit())
            })
            .collect();
        assert_eq!(rest, off);
        assert_eq!(on.len(), off.len() + 9);
        // No key of the flag-off app runs a space or profile command.
        for (accelerator, action) in global_bindings_for(&keymap, &spaces(false)) {
            if let Some(command) = action.as_any().downcast_ref::<RunCommand>() {
                assert!(
                    !silent_without_spaces(command.id, false),
                    "{accelerator} runs {}",
                    command.id
                );
            }
        }
        // ctrl-Tab is a tab key with a ctrl in it: it stays.
        assert!(off.contains(&"ctrl-tab"));
    }

    #[test]
    fn pc_keymap_space_shortcuts_follow_spaces_flag_and_parse_in_gpui() {
        let registry = Registry::build(cmds::all()).unwrap();
        let pc = Keymap::default().for_pc();
        for (accel, cmd) in keymap_commands(&pc) {
            let spec = registry
                .get(cmd.id)
                .unwrap_or_else(|| panic!("{accel}: missing command `{}`", cmd.id));
            assert!(
                spec.check_params(&cmd.params()).is_ok(),
                "{accel}: {} {}",
                cmd.id,
                cmd.params()
            );
            assert!(
                gpui::Keystroke::parse(accel).is_ok(),
                "{accel} is not a valid GPUI keystroke"
            );
        }
        let off: Vec<&str> = global_bindings_for(&pc, &spaces(false))
            .iter()
            .map(|(a, _)| *a)
            .collect();
        let on: Vec<&str> = global_bindings_for(&pc, &spaces(true))
            .iter()
            .map(|(a, _)| *a)
            .collect();
        for n in 1..=9 {
            let chord = format!("alt-{n}");
            assert!(
                !off.contains(&chord.as_str()),
                "{chord} bound with flag off"
            );
            assert!(on.contains(&chord.as_str()), "{chord} missing with flag on");
        }
        for chord in ["ctrl-alt-left", "ctrl-alt-right"] {
            assert!(!off.contains(&chord), "{chord} bound with flag off");
            assert!(on.contains(&chord), "{chord} missing with flag on");
        }
        assert_eq!(on.len(), off.len() + 11);
    }

    /// QA F-D: only Close Tab asks whether a native panel (the About panel) has the keyboard, and
    /// when one took it the tab is not closed; when the browser has it the tab closes.
    #[test]
    fn close_tab_goes_to_a_native_panel_that_has_the_keyboard() {
        assert!(native_panel_takes("tab.close", || true));
        assert!(!native_panel_takes("tab.close", || false));
        // Every other command runs as before, without a look at the key window.
        for id in [
            "tab.new",
            "tab.reopen",
            "tab.reload",
            "window.toggleSidebar",
        ] {
            assert!(
                !native_panel_takes(id, unreachable_ask),
                "{id} asked the key window"
            );
        }
        // The RunCommand handler asks before it runs anything.
        let source = include_str!("app.rs");
        let handlers = &source[source.find("fn install_command_handlers(").unwrap()..];
        let ask = handlers.find("native_panel_takes(command.id").unwrap();
        let run = handlers.find("run_unless_silent(command.id").unwrap();
        assert!(ask < run);
    }

    fn unreachable_ask() -> bool {
        // Answering `true` here would wrongly swallow the command: the assertion above catches it.
        true
    }

    /// The handlers let a key the flag-off app does not take go on, and the install follows the
    /// flag with the bar (source-level: GPUI has no window in a unit test).
    #[test]
    fn a_silent_key_goes_on_to_the_page_and_the_keys_follow_the_flag() {
        let source = include_str!("app.rs");
        let handlers = &source[source.find("fn install_command_handlers(").unwrap()..];
        let handlers = &handlers[..handlers.find("let finder = browser.clone();").unwrap()];
        assert_eq!(handlers.matches("cx.propagate()").count(), 2, "{handlers}");
        assert_eq!(handlers.matches("run_unless_silent(").count(), 2);
        let install = &source[source.find("pub fn install_keys_and_menus(").unwrap()..];
        let install = &install[..install.find("/// One key to bind").unwrap()];
        // The observer's body is under the guard, binds again when the flag changed, and sets the
        // bar.
        assert!(install.contains("trampoline::guard(|| {"), "{install}");
        assert!(install.contains("flag_changed"), "{install}");
        assert!(
            install.contains("now.key_flags() != shown.key_flags()"),
            "{install}"
        );
        assert!(
            install.contains("bind_keys(&shown.key_flags(), cx)"),
            "{install}"
        );
        let guard_at = install.find("trampoline::guard(|| {").unwrap();
        let bind_at = install.rfind("bind_keys(&shown.key_flags(), cx)").unwrap();
        let bar_at = install.rfind("set_menu_bar(&shown, &browser, cx)").unwrap();
        assert!(
            guard_at < bind_at && bind_at < bar_at,
            "keys, then the bar, in the guard"
        );
    }

    /// #76: every key is bound under its name in the current layout, and the layout is looked at
    /// before each key is matched (source-level: a test has no GPUI app; the names are tested in
    /// `win_accel` and, with the real Thai layout, in `emblem-sys-win`'s `keyboard_layout`).
    #[test]
    fn the_keys_follow_the_keyboard_layout() {
        let source = include_str!("app.rs");
        let table = &source[source.find("impl KeyTable for App {").unwrap()..];
        let table = &table[..table.find("\n}\n").unwrap()];
        let named = table.find("platform::keys::bound(accelerator)").unwrap();
        assert!(named < table.find("push_binding(").unwrap(), "{table}");
        let install = &source[source.find("pub fn install_keys_and_menus(").unwrap()..];
        let install = &install[..install.find("\n}\n").unwrap()];
        let before = &install[install.find("cx.intercept_keystrokes(").unwrap()..];
        assert!(before.contains("trampoline::guard(|| {"), "{before}");
        assert!(before.contains("if now != bound_in {"), "{before}");
        assert!(before.contains("bind_keys(&flags, cx)"), "{before}");
    }

    /// A key table that remembers what was bound: what a test sees of GPUI's keymap.
    #[derive(Default)]
    struct Bound(Vec<(String, Option<&'static str>)>);

    impl KeyTable for Bound {
        fn clear(&mut self) {
            self.0.clear();
        }

        fn bind(&mut self, keys: Vec<KeySpec>) {
            self.0.extend(
                keys.into_iter()
                    .map(|k| (k.accelerator.to_owned(), k.context)),
            );
        }
    }

    /// How many of ⌃1 to ⌃9 are bound everywhere in `table`.
    fn ctrl_digits(table: &Bound) -> usize {
        table
            .0
            .iter()
            .filter(|(accelerator, context)| {
                context.is_none()
                    && accelerator.len() == 6
                    && accelerator.starts_with("ctrl-")
                    && accelerator.as_bytes()[5].is_ascii_digit()
            })
            .count()
    }

    /// P5 review L8 (R6): turning the flag on and then off leaves ⌃1 to ⌃9 unbound. GPUI only adds
    /// bindings, so what takes them away is the clear in `rebind`; without it the nine chords
    /// would stay bound and a page that wants them would lose them after a flag flip.
    #[test]
    fn the_flag_going_on_and_then_off_leaves_ctrl_1_to_9_unbound() {
        // The Mac keymap rule (`Keymap::default()`) holds on every OS.
        let mut mac_table = Bound::default();
        mac_table.clear();
        mac_table.bind(key_specs_for(
            &Keymap::default(),
            "cmd-shift-v",
            &spaces(false),
        ));
        assert_eq!(ctrl_digits(&mac_table), 0, "flag off at launch");
        mac_table.clear();
        mac_table.bind(key_specs_for(
            &Keymap::default(),
            "cmd-shift-v",
            &spaces(true),
        ));
        assert_eq!(ctrl_digits(&mac_table), 9, "flag on");
        mac_table.clear();
        mac_table.bind(key_specs_for(
            &Keymap::default(),
            "cmd-shift-v",
            &spaces(false),
        ));
        assert_eq!(ctrl_digits(&mac_table), 0, "flag off again: nothing stale");

        // On the active platform, `rebind` is idempotent and leaves nothing stale across toggles.
        let mut table = Bound::default();
        rebind(&mut table, &spaces(false));
        let mut fresh = Bound::default();
        rebind(&mut fresh, &spaces(false));
        assert_eq!(table.0, fresh.0);
        rebind(&mut table, &spaces(true));
        rebind(&mut table, &spaces(false));
        assert_eq!(table.0, fresh.0);
        // Binding for the same flag twice does not bind a key twice.
        rebind(&mut table, &spaces(true));
        rebind(&mut table, &spaces(true));
        let mut once = Bound::default();
        rebind(&mut once, &spaces(true));
        assert_eq!(table.0, once.0);
    }

    /// P3e (R6): ⌘K (Ctrl+K on Windows) and the inspector's keys are bound only with their flags,
    /// ⌃Tab is next tab with `tab_switching` off and the switcher with it on, and a flag going on
    /// then off leaves the table as a fresh flag-off one.
    #[test]
    fn the_p3e_keys_follow_their_flags_and_go_away_when_they_go_off() {
        let (k, i, j, c, clear) = if cfg!(windows) {
            (
                "ctrl-k",
                "ctrl-alt-i",
                "ctrl-alt-j",
                "ctrl-alt-c",
                "ctrl-shift-backspace",
            )
        } else {
            (
                "cmd-k",
                "cmd-alt-i",
                "cmd-alt-j",
                "cmd-alt-c",
                "cmd-shift-backspace",
            )
        };
        let global = |table: &Bound| -> Vec<String> {
            table
                .0
                .iter()
                .filter(|(_, context)| context.is_none())
                .map(|(accelerator, _)| accelerator.clone())
                .collect()
        };
        let mut table = Bound::default();
        rebind(&mut table, &Flags::default());
        let off = global(&table);
        for chord in [k, i, j, c] {
            assert!(
                !off.iter().any(|a| a == chord),
                "{chord} bound with its flag off"
            );
        }
        assert!(
            off.iter().any(|a| a == clear),
            "Clear Browsing Data… is always bound"
        );
        let on = Flags {
            web_inspector: true,
            tab_switching: true,
            ..Flags::default()
        };
        rebind(&mut table, &on);
        let all = global(&table);
        for chord in [k, i, j, c, "ctrl-tab"] {
            assert_eq!(all.iter().filter(|a| *a == chord).count(), 1, "{chord}");
        }
        rebind(&mut table, &Flags::default());
        let mut fresh = Bound::default();
        rebind(&mut fresh, &Flags::default());
        assert_eq!(table.0, fresh.0, "nothing stale after the flags go off");
        // What ⌃Tab runs on each side of `tab_switching`.
        let ctrl_tab = |flags: &Flags| -> String {
            global_bindings_for(&Keymap::default(), flags)
                .into_iter()
                .find(|(accelerator, _)| *accelerator == "ctrl-tab")
                .map(
                    |(_, action)| match action.as_any().downcast_ref::<RunCommand>() {
                        Some(command) => command.id.to_owned(),
                        None => action.name().to_owned(),
                    },
                )
                .unwrap()
        };
        assert_eq!(ctrl_tab(&Flags::default()), "tab.selectNext");
        assert_eq!(ctrl_tab(&on), "emblem::RecentTab");
    }

    /// Source: the table GPUI really has is cleared by `clear_key_bindings` (the line the test above
    /// cannot see, as it runs on a list), `bind_keys` goes through `rebind`, and `rebind` clears
    /// first.
    #[test]
    fn the_apps_key_table_clears_gpuis_keymap_and_rebind_clears_first() {
        let source = include_str!("app.rs");
        let table = &source[source.find("impl KeyTable for App {").unwrap()..];
        let clear = &table[..table.find("    fn bind(").unwrap()];
        assert!(clear.contains("self.clear_key_bindings();"), "{clear}");
        let rebind = &source[source.find("fn rebind(").unwrap()..];
        let rebind = &rebind[..rebind.find("\n}\n").unwrap()];
        let clear_at = rebind.find("table.clear()").unwrap();
        let bind_at = rebind.find("table.bind(").unwrap();
        assert!(clear_at < bind_at, "{rebind}");
        let bind_keys = &source[source.find("fn bind_keys(").unwrap()..];
        let bind_keys = &bind_keys[..bind_keys.find("\n}\n").unwrap()];
        assert!(bind_keys.contains("rebind(cx, flags)"), "{bind_keys}");
        // The flag-dependent keys come only through `key_specs`.
        assert!(rebind.contains("key_specs(flags)"), "{rebind}");
    }

    /// The decision both handlers share: a space or profile command with the flag off is not run
    /// and says nothing; anything else runs.
    #[test]
    fn a_silent_command_is_not_run() {
        let mut ran = Vec::new();
        assert_eq!(
            run_unless_silent("space.enterIndex", false, || ran.push("space")),
            None
        );
        assert_eq!(
            run_unless_silent("profile.switch", false, || ran.push("profile")),
            None
        );
        assert!(ran.is_empty(), "nothing ran");
        assert_eq!(run_unless_silent("space.enterIndex", true, || 7), Some(7));
        assert_eq!(run_unless_silent("tab.selectIndex", false, || 8), Some(8));
    }

    #[test]
    fn a_menu_command_with_run_time_params_passes_them_as_json() {
        let item = RunCommandWith {
            id: "space.enter",
            params: json!({ "space": 10 }).to_string(),
        };
        assert_eq!(item.value(), json!({ "space": 10 }));
        let broken = RunCommandWith {
            id: "space.enter",
            params: "not json".to_owned(),
        };
        // Like `RunCommand`: text that is not JSON is `null`, which every command refuses.
        assert_eq!(broken.value(), Value::Null);
    }

    #[test]
    fn find_keys_are_window_actions_gpui_can_bind() {
        let keymap = Keymap::default();
        let actions = window_actions(&keymap);
        assert_eq!(actions.len(), keymap.window_keys().len());
        let names: Vec<(&str, &str)> = actions
            .iter()
            .map(|(accelerator, action)| (*accelerator, action.name()))
            .collect();
        assert_eq!(
            names,
            [
                ("cmd-f", "emblem::FindOpen"),
                ("cmd-g", "emblem::FindNext"),
                ("cmd-shift-g", "emblem::FindPrev"),
                ("cmd-shift-v", "emblem::PasteAndGo"),
                ("cmd-k", "emblem::SearchTabs"),
                ("ctrl-tab", "emblem::RecentTab"),
                ("ctrl-shift-tab", "emblem::RecentTabBack"),
                ("cmd-shift-backspace", "emblem::ClearHistory"),
            ]
        );
        for (accelerator, _) in &actions {
            assert!(
                gpui::Keystroke::parse(accelerator).is_ok(),
                "{accelerator} is not a GPUI keystroke"
            );
        }
        // ⇧Enter, bound in the find bar's context, is one too.
        assert!(gpui::Keystroke::parse("shift-enter").is_ok());
        assert!(KeyBindingContextPredicate::parse(crate::ui::find_bar::FIND_CONTEXT).is_ok());
    }

    #[test]
    fn the_edit_menu_has_find() {
        let mut found = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, name, .. } = item
                    && (action.as_any().is::<FindOpen>()
                        || action.as_any().is::<FindNext>()
                        || action.as_any().is::<FindPrev>())
                {
                    found.push(name.to_string());
                }
            }
        }
        assert_eq!(found, ["Find\u{2026}", "Find Next", "Find Previous"]);
    }

    #[test]
    fn the_view_menu_has_the_reader_with_its_shortcut() {
        let mut found = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, name, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                    && command.id == "reader.toggle"
                {
                    found.push((name.to_string(), command.params()));
                }
            }
        }
        assert_eq!(found, [("Show Reader".to_owned(), json!({}))]);
        // ⇧⌘R is the one key for it, and it is the toggle with no params (the selected tab).
        let keys: Vec<_> = keymap_commands(&Keymap::default())
            .into_iter()
            .filter(|(_, c)| c.id == "reader.toggle")
            .map(|(a, _)| a)
            .collect();
        assert_eq!(keys, ["cmd-shift-r"]);
    }

    #[test]
    fn the_view_menu_has_the_sidebar_toggle_with_its_shortcut() {
        let mut found = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, name, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                    && command.id == "window.toggleSidebar"
                {
                    found.push((menu.name.to_string(), name.to_string(), command.params()));
                }
            }
        }
        assert_eq!(
            found,
            [("View".to_owned(), "Hide Sidebar".to_owned(), json!({}))]
        );
        // ⌘S is the one key for it, and it takes no params.
        let keys: Vec<_> = keymap_commands(&Keymap::default())
            .into_iter()
            .filter(|(_, c)| c.id == "window.toggleSidebar")
            .map(|(a, _)| a)
            .collect();
        assert_eq!(keys, ["cmd-s"]);
    }

    #[test]
    fn the_view_menu_has_picture_in_picture_with_its_shortcut() {
        let mut found = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, name, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                    && command.id == PIP_TOGGLE
                {
                    found.push((menu.name.to_string(), name.to_string(), command.params()));
                }
            }
        }
        assert_eq!(
            found,
            [(
                "View".to_owned(),
                "Picture in Picture".to_owned(),
                json!({})
            )]
        );
        // ⇧⌘P is the one key for it, and it is the toggle with no params (the selected tab).
        let keys: Vec<_> = keymap_commands(&Keymap::default())
            .into_iter()
            .filter(|(_, c)| c.id == PIP_TOGGLE)
            .map(|(a, _)| a)
            .collect();
        assert_eq!(keys, ["cmd-shift-p"]);
    }

    #[test]
    fn paste_and_go_sends_one_trimmed_line_to_the_field_and_refuses_nothing_to_send() {
        assert_eq!(
            paste_and_go_params(Some("  example.com/a?b=1 \n")),
            PasteGo::Run(json!({ "text": "example.com/a?b=1" }))
        );
        // Words are a search, as typed in the field.
        assert_eq!(
            paste_and_go_params(Some("rust lifetimes")),
            PasteGo::Run(json!({ "text": "rust lifetimes" }))
        );
        // More than one line is not an address or a search: it would be one `http(s)` address with
        // blanks in it (the first line's host and a junk path). A single trailing line break is
        // only trimmed.
        for lines in [
            "https://a.example/\r\nhttps://b.example/",
            "https://a.example/\nsecond",
            "one\u{2028}two",
            "one\u{2029}two",
            "one\u{85}two",
            "  a\n\n b  ",
        ] {
            assert_eq!(
                paste_and_go_params(Some(lines)),
                PasteGo::ManyLines,
                "{lines:?}"
            );
        }
        assert_eq!(
            paste_and_go_params(Some("https://a.example/\r\n")),
            PasteGo::Run(json!({ "text": "https://a.example/" }))
        );
        for nothing in [None, Some(""), Some("  \n\t "), Some("\r\n")] {
            assert_eq!(paste_and_go_params(nothing), PasteGo::Empty, "{nothing:?}");
        }
        // The bound comes first: text over it is too long whatever it holds, blanks included.
        let long = "a".repeat(emblem_primitives::MAX_URL_BYTES + 1);
        assert_eq!(paste_and_go_params(Some(&long)), PasteGo::TooLong);
        let blanks = " ".repeat(emblem_primitives::MAX_URL_BYTES + 1);
        assert_eq!(paste_and_go_params(Some(&blanks)), PasteGo::TooLong);
        // The params pass `field.submit`'s own check.
        let registry = Registry::build(cmds::all()).unwrap();
        let spec = registry.get("field.submit").unwrap();
        assert!(spec.check_params(&json!({ "text": "example.com" })).is_ok());
    }

    #[test]
    fn paste_and_go_yields_to_a_page_that_is_being_typed_in() {
        use PageSaid::*;
        use PasteStep::*;
        // With a web page that may own the key: ask first; only "not a field" opens the clipboard.
        assert_eq!(paste_and_go_step(true, NotYet), Ask);
        assert_eq!(paste_and_go_step(true, NotEditable), Go);
        assert_eq!(paste_and_go_step(true, Editable), Nothing);
        // A page that cannot say (slow, crashed, refused) is not navigated.
        assert_eq!(paste_and_go_step(true, Failed), Nothing);
        // No web page (a blank tab, an Emblem page, a reading view): nothing to ask.
        for said in [NotYet, Editable, NotEditable, Failed] {
            assert_eq!(paste_and_go_step(false, said), Go, "{said:?}");
        }
    }

    #[test]
    fn a_late_answer_is_for_the_tab_that_was_asked_and_for_no_other() {
        use emblem_primitives::TabId;
        // The page of tab 4 was asked; the person moved to tab 5 while it thought.
        assert!(answer_still_applies(TabId(4), Some(TabId(4))));
        assert!(!answer_still_applies(TabId(4), Some(TabId(5))));
        // Tab 4 closed, or nothing is selected: nothing to navigate.
        assert!(!answer_still_applies(TabId(4), None));
    }

    #[test]
    fn paste_and_go_that_does_nothing_says_why() {
        use PageSaid::*;
        assert_eq!(paste_refusal(Editable), Some(notice::PASTE_TYPING));
        assert_eq!(paste_refusal(Failed), Some(notice::PASTE_UNASKED));
        assert_eq!(paste_refusal(NotEditable), None);
        assert_eq!(paste_refusal(NotYet), None);
        for line in [
            notice::PASTE_TYPING,
            notice::PASTE_UNASKED,
            notice::PASTE_MANY_LINES,
        ] {
            assert!(
                line.starts_with("Paste and Go") || line.starts_with("The clipboard"),
                "{line}"
            );
        }
    }

    #[test]
    fn the_menu_item_shows_the_chord_but_never_fires_on_it() {
        // GPUI writes the first binding of an item's action beside it, matching its context or not;
        // the binding of `PasteAndGoMenu` is in a context no window has, so the chord itself is the
        // guarded `PasteAndGo` in every real stack and the menu item still shows ⇧⌘V.
        use gpui::{KeyBinding, KeyContext, Keymap, Keystroke};
        let keymap = Keymap::new(vec![
            KeyBinding::new("cmd-shift-v", PasteAndGo, None),
            KeyBinding::new("cmd-shift-v", PasteAndGoMenu, Some(MENU_ONLY_CONTEXT)),
        ]);
        let shown = keymap
            .bindings_for_action(&PasteAndGoMenu)
            .next()
            .map(|b| b.keystrokes().to_vec())
            .unwrap_or_default();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].key(), "v");
        assert!(shown[0].modifiers().platform && shown[0].modifiers().shift);
        let key = [Keystroke::parse("cmd-shift-v").unwrap()];
        for stack in [
            vec![],
            vec!["Workspace"],
            vec!["EmblemField"],
            vec!["EmblemInput"],
            vec!["EmblemFind", "EmblemInput"],
        ] {
            let contexts: Vec<KeyContext> = stack
                .iter()
                .map(|c| KeyContext::parse(c).unwrap())
                .collect();
            let (found, _) = keymap.bindings_for_input(&key, &contexts);
            assert_eq!(
                found
                    .first()
                    .map(|b| b.action().name().to_owned())
                    .as_deref(),
                Some("emblem::PasteAndGo"),
                "{stack:?}"
            );
        }
    }

    #[test]
    fn what_the_page_answers_is_read_strictly() {
        let said = |v: Value| page_said(&Ok(v));
        assert_eq!(said(json!("editable")), PageSaid::Editable);
        assert_eq!(said(json!("no")), PageSaid::NotEditable);
        // Anything else is no leave to navigate: another word, a number, a truncated answer.
        for odd in [
            json!("yes"),
            json!(""),
            json!(1),
            json!({ "text": "no", "truncated": true }),
        ] {
            assert_eq!(said(odd.clone()), PageSaid::Failed, "{odd}");
        }
        let failed = Err(EngineError::new(
            emblem_primitives::ErrorCode::Timeout,
            "slow",
        ));
        assert_eq!(page_said(&failed), PageSaid::Failed);
    }

    #[test]
    fn only_a_selected_web_view_is_a_page_to_ask() {
        use emblem_domain::{Life, Tab};
        use emblem_primitives::{Millis, SurfaceId, TabId};
        assert!(!has_web_page(None));
        let mut tab = Tab::new(TabId(1), Millis(0));
        assert!(!has_web_page(Some(&tab)), "a record has no view");
        tab.life = Life::Active;
        tab.surface = Some(SurfaceId(1));
        assert!(has_web_page(Some(&tab)));
        tab.life = Life::Internal;
        tab.surface = None;
        assert!(!has_web_page(Some(&tab)), "an Emblem page is the window's");
        let mut reader = Tab::new(TabId(2), Millis(0));
        reader.url = emblem_primitives::SiteUrl::parse("emblem://reader?tab=1").ok();
        reader.life = Life::Active;
        reader.surface = Some(SurfaceId(2));
        assert!(reader.is_reader());
        assert!(!has_web_page(Some(&reader)), "a reading view is not asked");
    }

    #[test]
    fn a_text_input_that_has_the_keyboard_pastes_plain_text_on_shift_cmd_v() {
        // The real GPUI keymap: the global Paste and Go, and in each text input's context a plain
        // paste. The deepest context wins, so a field, a dialog's input and the find bar never
        // navigate; anywhere else the key is Paste and Go.
        use gpui::{KeyBinding, KeyContext, Keymap, Keystroke};
        let mut bindings = vec![KeyBinding::new("cmd-shift-v", PasteAndGo, None)];
        for context in PLAIN_PASTE_CONTEXTS {
            bindings.push(KeyBinding::new("cmd-shift-v", EditPaste, Some(context)));
        }
        let keymap = Keymap::new(bindings);
        let key = [Keystroke::parse("cmd-shift-v").unwrap()];
        let action_in = |contexts: &[&str]| -> String {
            let stack: Vec<KeyContext> = contexts
                .iter()
                .map(|c| KeyContext::parse(c).unwrap())
                .collect();
            let (found, _) = keymap.bindings_for_input(&key, &stack);
            found
                .first()
                .map(|b| b.action().name().to_owned())
                .unwrap_or_default()
        };
        for context in PLAIN_PASTE_CONTEXTS {
            assert_eq!(
                action_in(&["Workspace", context]),
                "emblem::EditPaste",
                "{context}"
            );
        }
        // The find bar's field is an input inside the bar: either way it is a plain paste.
        assert_eq!(
            action_in(&["EmblemFind", "EmblemInput"]),
            "emblem::EditPaste"
        );
        // The page, the sidebar, the strip: Paste and Go.
        assert_eq!(action_in(&[]), "emblem::PasteAndGo");
        assert_eq!(action_in(&["Workspace"]), "emblem::PasteAndGo");
        // Every one of Emblem's text-input contexts is covered.
        for owned in [
            FIELD_CONTEXT,
            crate::ui::text_input::INPUT_CONTEXT,
            crate::ui::find_bar::FIND_CONTEXT,
        ] {
            assert!(PLAIN_PASTE_CONTEXTS.contains(&owned), "{owned}");
        }
    }

    #[test]
    fn pin_or_unpin_needs_a_selected_tab() {
        let mut state = BrowserState::default();
        assert!(!can_pin(&state));
        state.strip.tabs.push(emblem_domain::Tab::new(
            emblem_primitives::TabId(1),
            emblem_primitives::Millis(0),
        ));
        // A tab that is not selected is not the one Pin or Unpin acts on.
        assert!(!can_pin(&state));
        state.strip.selected = Some(emblem_primitives::TabId(1));
        assert!(can_pin(&state));
    }

    #[test]
    fn a_test_world_never_replaces_the_persons_clipboard() {
        assert!(writes_clipboard(false));
        assert!(!writes_clipboard(true));
    }

    #[test]
    fn the_copies_of_a_call_reach_the_clipboard_only_from_the_real_world_and_the_last_one_stays() {
        use emblem_engine::ClipText;
        let copies = [
            ClipText::from("https://first.example/"),
            ClipText::from("https://private.example/secret?token=abc"),
        ];
        // The real world: one write, the last copy.
        let (mut written, mut said) = (Vec::new(), Vec::new());
        apply_copies(
            &copies,
            false,
            &mut |t| written.push(t.to_owned()),
            &mut |l| said.push(l),
        );
        assert_eq!(written, ["https://private.example/secret?token=abc"]);
        assert!(said.is_empty());
        // A test world: no write at all, and what it says is a count, never the text.
        let (mut written, mut said) = (Vec::new(), Vec::new());
        apply_copies(
            &copies,
            true,
            &mut |t| written.push(t.to_owned()),
            &mut |l| said.push(l),
        );
        assert!(written.is_empty());
        assert_eq!(
            said,
            ["copy (test world, clipboard untouched): 40 bytes".to_owned()]
        );
        assert!(!said[0].contains("private.example"));
        // No copy, nothing.
        let (mut written, mut said) = (Vec::new(), Vec::new());
        apply_copies(&[], false, &mut |t| written.push(t.to_owned()), &mut |l| {
            said.push(l)
        });
        assert!(written.is_empty() && said.is_empty());
    }

    #[test]
    fn params_that_are_not_json_are_null_so_the_command_refuses_them() {
        let broken = RunCommand {
            id: "tab.selectIndex",
            params: Some("{index"),
        };
        assert_eq!(broken.params(), Value::Null);
        assert_eq!(RunCommand::new("tab.new").params(), json!({}));
    }

    #[test]
    fn the_app_menu_checks_for_updates_with_no_shortcut() {
        let mut found = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, name, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                    && command.id.starts_with("update.")
                {
                    found.push((name.to_string(), command.id.to_owned()));
                }
            }
        }
        assert_eq!(
            found,
            [(
                "Check for Updates\u{2026}".to_owned(),
                "update.checkNow".to_owned()
            )]
        );
        // No key is bound to it, and the Install button has no menu item (it is Settings'): an
        // update is installed the next time Emblem opens, never by a key press mid-session.
        assert!(
            keymap_commands(&Keymap::default())
                .iter()
                .all(|(_, c)| !c.id.starts_with("update."))
        );
    }

    /// Every item of `menus`, submenus' too, as the actions they run.
    fn menu_actions(menus: &[gpui::Menu]) -> Vec<Box<dyn gpui::Action>> {
        fn walk(items: &[MenuItem], into: &mut Vec<Box<dyn gpui::Action>>) {
            for item in items {
                match item {
                    MenuItem::Action { action, .. } => into.push(action.boxed_clone()),
                    MenuItem::Submenu(sub) => walk(&sub.items, into),
                    MenuItem::Separator | MenuItem::SystemMenu(_) => {}
                }
            }
        }
        let mut found = Vec::new();
        for menu in menus {
            walk(&menu.items, &mut found);
        }
        found
    }

    /// The bar with the flag on and every dynamic item there is: spaces and profiles named so that
    /// the menu has a `space.enterIndex` item, a `space.enter` one (the tenth space has no key),
    /// `profile.switch` items and `tab.moveToSpace` items.
    fn flag_on_bar() -> Vec<gpui::Menu> {
        use emblem_domain::{Profile, Profiles, Space, Spaces};
        use emblem_primitives::{ProfileId, SpaceId};
        let mut state = emblem_domain::BrowserState::default();
        state.settings.flags.spaces = true;
        let spaces: Vec<Space> = (1..=10)
            .map(|n| Space {
                id: SpaceId::from_raw(n),
                name: format!("Space {n}"),
                icon: "\u{1f3e0}".to_owned(),
                shares_sign_ins: true,
                agent: false,
                accent: 0,
                new_tab: None,
            })
            .collect();
        state.spaces = Spaces::from_parts(spaces, SpaceId::from_raw(2));
        state.profiles = Profiles::from_parts(
            vec![
                Profile {
                    id: ProfileId::personal(),
                    name: "Personal".to_owned(),
                },
                Profile {
                    id: ProfileId::parse("p2").unwrap(),
                    name: "Work".to_owned(),
                },
            ],
            ProfileId::parse("p2").unwrap(),
        );
        crate::menu::menus_for(&MenuModel::of(&state))
    }

    /// Every command the bar can run, flag off and flag on, submenus included, with the params of
    /// `RunCommandWith` items parsed: each is a REGISTERED command on the window's surface and its
    /// params pass that command's own check (S5 review M3).
    #[test]
    fn every_menu_command_is_registered_and_its_params_pass_its_schema() {
        let registry = Registry::build(cmds::all()).unwrap();
        let keymap = keymap_commands(&Keymap::default());
        let mut seen = std::collections::BTreeSet::new();
        for menus in [crate::menu::menus(), flag_on_bar()] {
            for action in menu_actions(&menus) {
                let (id, params, is_run) =
                    if let Some(c) = action.as_any().downcast_ref::<RunCommand>() {
                        (c.id, c.params(), true)
                    } else if let Some(c) = action.as_any().downcast_ref::<RunCommandWith>() {
                        // The params text is JSON that parses (an unparsable one is `null`).
                        assert_ne!(c.value(), Value::Null, "{}: {}", c.id, c.params);
                        (c.id, c.value(), false)
                    } else {
                        continue;
                    };
                let spec = registry
                    .get(id)
                    .unwrap_or_else(|| panic!("a menu item runs `{id}`, which is not registered"));
                assert!(
                    spec.surfaces().contains(emblem_engine::Surface::Ui),
                    "`{id}` is not on the window's surface"
                );
                assert!(
                    spec.check_params(&params).is_ok(),
                    "{id} {params}: {:?}",
                    spec.check_params(&params)
                );
                seen.insert(id);
                if is_run {
                    // Every menu command has its shortcut, so the menu shows it, except the ones
                    // that have none by convention or by design (Next and Previous Space).
                    let command = action.as_any().downcast_ref::<RunCommand>().unwrap();
                    // Emblem > Welcome… (issue #4) opens a page no key opens: Search has none.
                    let welcome = command.id == "page.open"
                        && command.params == Some(crate::menu::WELCOME_PARAMS);
                    // Focus Other Page (#28): Left and Right have the keys.
                    let other = command.id == "split.focus"
                        && command.params == Some(crate::menu::FOCUS_OTHER_PARAMS);
                    assert!(
                        keymap.iter().any(|(_, c)| c == command)
                            || NO_SHORTCUT_BY_CONVENTION.contains(&command.id)
                            || welcome
                            || other,
                        "{command:?} has no shortcut"
                    );
                }
            }
        }
        // The dynamic items are all in it: the ones with params only known at run time too.
        for id in [
            "space.enterIndex",
            "space.enter",
            "space.next",
            "space.prev",
            "profile.switch",
            "tab.moveToSpace",
        ] {
            assert!(seen.contains(id), "the bar never ran `{id}`: {seen:?}");
        }
    }

    /// The menu commands the keymap has no key for are listed: the first is the macOS convention
    /// (no key for Check for Updates…), the others have none in Search either.
    const NO_SHORTCUT_BY_CONVENTION: &[&str] = &[
        UPDATE_CHECK_NOW,
        "tab.closeOthers",
        "space.next",
        "space.prev",
        // P3e: Search has no key for these either.
        "page.share",
        "page.savePage",
        "page.exportPdf",
        "tab.copyMarkdownLink",
        // #6: nor for Mute Tab.
        "tab.mute",
        // #28: nor for these four of split view.
        "split.swap",
        "split.rotate",
        "split.separate",
        "split.closeBoth",
    ];

    #[test]
    fn the_view_menu_hides_and_shows_what_was_hidden_with_their_shortcuts() {
        let mut found: Vec<(String, String)> = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, name, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                    && command.id.starts_with("curtain.")
                {
                    found.push((name.to_string(), command.id.to_owned()));
                }
            }
        }
        assert_eq!(
            found,
            [
                (
                    "Hide Part of the Page\u{2026}".to_owned(),
                    "curtain.pick".to_owned()
                ),
                ("Show What I Hid".to_owned(), "curtain.list".to_owned())
            ]
        );
        // The keys are the keymap's: ⇧⌘H and ⇧⌘U.
        let keys: Vec<&str> = keymap_commands(&Keymap::default())
            .iter()
            .filter(|(_, c)| c.id.starts_with("curtain."))
            .map(|(a, _)| *a)
            .collect();
        assert_eq!(keys, ["cmd-shift-h", "cmd-shift-u"]);
    }

    #[test]
    fn every_page_has_a_menu_item() {
        let mut pages = Vec::new();
        for menu in crate::menu::menus() {
            for item in menu.items {
                if let MenuItem::Action { action, .. } = item
                    && let Some(command) = action.as_any().downcast_ref::<RunCommand>()
                    && command.id == "page.open"
                {
                    pages.push(command.params()["page"].clone());
                }
            }
        }
        pages.sort_by_key(ToString::to_string);
        assert_eq!(
            pages,
            [
                json!("bookmarks"),
                json!("downloads"),
                json!("history"),
                json!("passwords"),
                json!("settings"),
                json!("welcome")
            ]
        );
    }

    #[test]
    fn only_a_file_in_the_downloads_folder_is_revealed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Downloads");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.bin");
        std::fs::write(&file, b"x").unwrap();
        let outside = tmp.path().join("secret.txt");
        std::fs::write(&outside, b"x").unwrap();
        assert!(may_reveal(&dir, &file));
        let mut bad_paths = vec![
            outside.clone(),
            dir.join("../secret.txt"),
            dir.clone(),
            dir.join("gone"),
        ];
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            bad_paths.push(link);
        }
        #[cfg(windows)]
        {
            let link = dir.join("link");
            if std::os::windows::fs::symlink_file(&outside, &link).is_ok() {
                bad_paths.push(link);
            }
        }
        for bad in bad_paths {
            assert!(!may_reveal(&dir, &bad), "{}", bad.display());
        }
    }

    /// B3 pass: **×** on "Click what you want to hide. Esc cancels." took the words down and left the
    /// picker on in the page, so the next click hid a whole `<main>` with no word of how to leave.
    /// × on that notice, and only that one, ends the pick like Esc (a second ⇧⌘H).
    #[test]
    fn the_cross_on_the_picking_notice_ends_the_pick() {
        assert!(dismiss_cancels_pick(true, Some(notice::PICKING)));
        assert!(
            !dismiss_cancels_pick(false, Some(notice::PICKING)),
            "no pick out"
        );
        assert!(
            !dismiss_cancels_pick(true, Some("Hidden")),
            "another notice"
        );
        assert!(!dismiss_cancels_pick(true, None), "no notice");
        // The wiring: the cross runs the same command the key does, and a pick that is still out
        // afterwards (it could not be cancelled) leaves the old way: the words go down.
        let app = include_str!("app.rs");
        let body = &app[app.find("    pub fn dismiss_notice(").unwrap()..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        assert!(
            body.contains("dismiss_cancels_pick(self.pick_wait.is_some(), showing)"),
            "{body}"
        );
        assert!(
            body.contains("self.ui(CURTAIN_PICK, json!({}), cx)"),
            "{body}"
        );
        assert!(body.contains("self.board.take_down(None)"), "{body}");
    }

    #[test]
    fn pressure_levels_have_their_wire_names() {
        assert_eq!(level_name(Pressure::Normal), "normal");
        assert_eq!(level_name(Pressure::Warning), "warning");
        assert_eq!(level_name(Pressure::Critical), "critical");
    }
}
