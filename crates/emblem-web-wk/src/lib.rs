//! `emblem-web-wk` (L5): `WebEngine` for macOS: `WKWebView`, content rule lists, user scripts,
//! extensions. `unsafe` is allowed here and in `emblem-sys-mac` only (ADR-002, R8): each `unsafe`
//! block has a `// SAFETY:` line directly above it, and every FFI callback goes through
//! `wk::guard` (R5).
//!
//! [`WkEngine`] turns the engine's `Effect`s into WKWebView calls (`apply`), and WebKit's
//! delegate callbacks into `WebEvent`s, which go out through the sink given to
//! [`WkEngine::new`] only, never by calling into the engine. The sink runs on the main thread,
//! sometimes inside `WebEngine::apply` (WebKit calls some delegates synchronously while a view is
//! made), so it must only queue the event: the app hands each queued event to
//! `Engine::on_web_event` once the current `Engine::execute` has returned.
//!
//! | `Effect`               | WebKit                                                          |
//! |------------------------|-----------------------------------------------------------------|
//! | `CreateView`           | a new `WKWebView` (its own configuration, `config`); `loadRequest` with a URL. A view already there for the tab is destroyed first (a tab that moves space is made again with its new `store`). Answers `Some(SurfaceId)`. A tab that is not private uses the one data store the engine keeps for its `store` key (`stores`: never two objects for a key); a private tab ignores the key. `Err` when a store cannot be had (no `dataStoreForIdentifier:`), never the world's in its place |
//! | `CreateReaderView`     | the reading view of a reader tab (`reader_view`): a `WKWebView` with JavaScript off, a data store of its own that keeps nothing, the content rules applied, `loadHTMLString(html, baseURL: source)`, then every other navigation, download and window refused. It reports no address, title or icon of its page. Answers `Some(SurfaceId)` |
//! | `DestroyView`          | the view goes, and everything kept for the tab; with `snapshot`, `interactionState`, `takeSnapshot` and the data store the view used are kept (memory only) first. Never fails |
//! | `RestoreView`          | a new view on the data store the sleeping one used, `setInteractionState` (or the URL) from what was kept, the snapshot shown until it has loaded. A restored history with no current page (a blank tab, a failed first load) or no kept URL loads nothing: `LoadFinished` at once, cover removed. `Err` when nothing was kept |
//! | `Navigate`, `Reload`, `Back`, `Forward` | the dialogs the page waits on are answered with a cancel, then `loadRequest`, `reload`, `goBack`, `goForward`; one that starts nothing (`nil`) is a `LoadFinished` at once |
//! | `InstallRules`, `RemoveRules` | `WKContentRuleListStore` look-up, compile on a miss, add to every view (`rules`) |
//! | `Eval`                 | `evaluateJavaScript:inFrame:inContentWorld:` in the `"Emblem"` world (`eval`) |
//! | `Screenshot`           | `takeSnapshotWithConfiguration:`, PNG, a new temp file renamed onto `<profile>/screenshots/<name>` (`snapshot`) |
//! | `Find`, `FindEnd`      | find on page: `callAsyncJavaScript:arguments:inFrame:inContentWorld:` in the `"Emblem"` world, the query as an argument, never in the script; `FindResult`. The colours are a user style sheet (SPI, `spi`) (`find`) |
//! | `KillContentForTest`   | `SIGKILL` to the content process (`_webProcessIdentifier`, SPI, `spi`), test worlds only |
//! | `AdoptView`, `RejectView` | the pending view (a window a page opened, `popup`) becomes the tab's, its held events go out; or it is destroyed (also fine when it is gone). `AdoptView` of one its page closed is `Err(WebError::closed_by_page)` |
//! | `GestureForTest`       | a gesture on the tab's page now (`gesture::Ledger`), test worlds only |
//! | `AnswerDialog`         | the completion handler kept for that dialog (`dialog::Desk`) is called, once; an id no longer held does nothing. **Visit anyway** lets the site's certificate through for the run |
//! | `WatchDownloads`       | the progress timer may run (only while a download runs too, `download`) |
//! | `StartDownload`        | `startDownloadUsingRequest` on the tab's view, test worlds only |
//! | `PauseDownload`, `ResumeDownload`, `CancelDownload` | `cancel:` with a resume-data handler (memory only); `resumeDownloadFromResumeData:` on the tab's view or a hidden one on its store; `cancel:` (`download`) |
//! | `SetHidden`            | what the Curtain hides on a host (`curtain`): the sheet table is updated, and every view on that host (every view of that tab, for a tab's own) gets its sheet again at once, with no reload. A sheet is a per-host user style sheet (`spi::host_sheet`); a view carries one only while its page is on a host that has rules |
//! | `StartPick`, `EndPick` | the element picker is run in, or taken out of, the isolated world of the tab's page (`curtain`); its answer is `WebEvent::Picked` or `PickEnded` through a script message handler of that world |
//! | `SetPageZoom`          | `WKWebView.pageZoom` of the tab's view, in thousandths (page zoom; a tab with no view does nothing): the whole page scales and its layout width follows |
//! | `PictureInPicture`     | the request script of `pip` run once in the isolated world (`callAsyncJavaScript`, `onlyStart` as an argument): float the largest playing video of the main frame, or put the floating one back; the answer is one of five words, `WebEvent::PipResult`; a one-shot listener reports the video leaving picture in picture as `WebEvent::PipChanged`. Every normal view's preferences allow picture in picture (SPI `_setAllowsPictureInPictureMediaPlayback:` on `WKPreferences`, `spi`) |
//! | `AskLiveWork`          | every frame of the page is asked, once, in the isolated world, whether it has text typed and not sent (`live_work`); `WebEvent::LiveWork`, with the view's own word on a floating video |
//! | (`pip_active`, not an effect) | `WebEngine::pip_active(tab)`: does the view's page float a video now? `-[WKWebView _allMediaPresentationsClosed]`, `_isInFullscreen`, `_isPictureInPictureActive` (`spi`), asked only when the engine's sleeper is about to run |
//! | `FocusField`, `Timer`, `FetchIcon`, `OpenExternal`, `RevealInFinder`, `CopyText`, `UpdateFetchFeed`, `UpdateStage` | nothing: the app's, not the page's (`Ok(None)`) |
//! | `EraseStore`            | the engine's store of the key is emptied at once (`removeDataOfTypes:`) and 2 s later; the key is written to `pending-erase.txt`, and WebKit is asked to remove the store itself (`removeDataStoreForIdentifier:`) at 0, 3 and 15 s (it refuses while a view uses it, and for the rest of the run once one has); the outcome is a log line; what is still listed at the next launch is tried once more, before any view (`erase`). `Err` for `StoreKey::World`, never erased this way |
//! | `ClearData`            | `removeDataOfTypes:modifiedSince:` on every store named, with or without a view; one `WebEvent::DataCleared` when the last is done (`clear_data`) |
//! | `SwitchProfile`, `DeleteProfile` | nothing: the app's (it owns the profile files), not the page's (`Ok(None)`) |
//! | `Print`                | the print operation of the tab's view as a sheet on the window (`page_tools`); `Err` for a view in no window |
//! | `SavePage`             | `createPDFWithConfiguration:` or `createWebArchiveData`, written atomically (`O_NOFOLLOW`, a temporary file then a rename); `WebEvent::PageSaved` (`page_tools`); a link, a folder or a missing folder at the path is a `PageSaved` error |
//! | `Inspect`              | the private `_inspector` (`spi`), developer extras on that one view just before; detached before it shows (its own window, never docked in the page's slot); never a private tab or a reading view (`page_tools`) |
//! | `StopLoading`          | `stopLoading`, and WebKit's cancel of the load in flight is its one `LoadFinished` (`page_tools`) |
//! | `ReloadFromOrigin`     | `reloadFromOrigin`, a load like `Reload` (`page_tools`) |
//! | `PauseMedia`           | `pauseAllMediaPlaybackWithCompletionHandler:` (`page_tools`) |
//! | `SetMuted`             | `_setPageMuted:`, the sound bit only (`spi`, #6); a tab with no view does nothing |
//! | `StopCapture`          | the view's camera, microphone and screen capture states are set to none (`live_work`) |
//! | `ChooseSavePath`, `Share` | nothing: the app's (a save panel, the share picker), not the page's (`Ok(None)`) |
//! | `SetFormsEnabled`      | the vault's forms script, its page-world passkey shim and its `emblemVault` handler (world `EmblemVault`) on every live view that is not private, or off every view with every hold dropped (`forms`, P4) |
//! | `VaultCheckSignIn`     | `hasPassword()` in the `EmblemVault` world (`callAsyncJavaScript`); `WebEvent::SignInChecked`, an error or no view counting as a password box still there (`forms`) |
//! | the other `Vault*`     | nothing: the app's (`Ok(None)`); it calls `vault_fill`, `vault_with_hold` and `vault_drop_hold` |
//!
//! A page's request for a file is the one window shown here: the system's own, as a sheet (`files`).
//! No page dialog, sign-in or certificate question is, and none blocks: each becomes
//! `WebEvent::Dialog` and waits for `AnswerDialog` (`dialog`).
//!
//! Every page view is a `context_menu::PageView` (a `WKWebView` that adjusts WebKit's context
//! menu before it shows: "Open … in New Tab" and "Download …" work as the person's own, see
//! `context_menu`). `set_popup_sites` (not an effect) tells the delegates which sites may open
//! windows without a gesture.
//!
//! Every view's user content controller has the pop-up gesture ledger (`gesture`: an
//! isolated-world script and its message handler). The events are listed in `delegates`; after each load of a view that is not private, the
//! isolated-world collector (`collect`) reports the page's icon links (`WebEvent::IconLinks`). Every `WKWebView` call happens on the main thread:
//! `WkEngine::new` refuses any other, and `WkEngine` is not `Send`.
//!
//! Layer rules: ADR-001 "Crate tree"; checked by `cargo xtask verify` (layers, unsafe).
//! L5 crates never depend on each other.

#![allow(unsafe_code)]

mod agent_frames;
mod agent_input;
mod agent_network;
mod clear_data;
mod collect;
pub mod config;
mod context_menu;
pub mod curtain;
mod delegates;
mod dialog;
pub mod download;
pub mod erase;
pub mod eval;
mod files;
pub mod find;
pub mod forms;
pub mod gesture;
mod live_work;
mod page_tools;
pub mod pip;
pub mod popup;
mod reader_view;
mod rules;
pub mod snapshot;
pub mod spi;
mod stores;
mod text;
mod view;
pub mod wk;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use block2::RcBlock;
use emblem_engine::{Capabilities, Effect, WebEngine, WebError, WebEvent};
use emblem_primitives::{ReplyId, SiteUrl, StoreKey, SurfaceId, TabId, World};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_app_kit::{NSImage, NSView};
use objc2_foundation::{NSError, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{WKContentRuleListStore, WKContentWorld, WKWebView, WKWebsiteDataStore};

pub use crate::agent_input::is_agent_key;
use crate::curtain::{Curtain, CurtainHandler};
use crate::dialog::Desk;
pub use crate::download::DownloadSetup;
use crate::download::Downloads;
use crate::erase::Erasures;
use crate::gesture::GestureHandler;
use crate::pip::PipHandler;
use crate::popup::Popups;
use crate::rules::{Rules, SharedRules};
use crate::snapshot::Sleep;
use crate::stores::Stores;
use crate::view::View;

/// Where the compiled rule lists of a profile live, under the profile folder.
pub const RULE_STORE: &str = "WebKit/ContentRuleLists";

type Naps = Rc<RefCell<HashMap<TabId, Sleep>>>;

/// Where the web engine sends its events: called on the main thread, possibly while
/// `WebEngine::apply` runs, so it must queue the event and never call into the engine.
pub type EventSink = Box<dyn Fn(WebEvent)>;

/// The sink, shared by every view and completion block of the engine.
pub(crate) type Events = Rc<dyn Fn(WebEvent)>;

/// The macOS web engine (see the crate docs).
pub struct WkEngine {
    mtm: MainThreadMarker,
    world: World,
    events: Events,
    profile_dir: PathBuf,
    app_name: Retained<NSString>,
    /// The persistent data stores, one per `StoreKey` (`stores`).
    stores: Stores,
    /// The stores being erased, and the list of those to try at the next launch (`erase`).
    erasures: Rc<Erasures>,
    content_world: Retained<WKContentWorld>,
    rule_store: Retained<WKContentRuleListStore>,
    rules: SharedRules,
    views: BTreeMap<TabId, View>,
    naps: Naps,
    caps: Capabilities,
    /// The surfaces, and the pending views of pages that opened a window (`popup`).
    popups: Rc<Popups>,
    /// The gesture ledger's message handler, in every view's controller (`gesture`).
    gestures: Retained<GestureHandler>,
    agent_frames: Retained<agent_frames::AgentFrameHandler>,
    /// The picker's message handler, in every view's controller (`curtain`).
    curtain_handler: Retained<CurtainHandler>,
    /// The picture-in-picture message handler, in every normal view's controller (`pip`).
    pip_handler: Retained<PipHandler>,
    /// What to hide, and where (`curtain`), shared with the views' delegates.
    curtain: Rc<Curtain>,
    /// The vault's forms script, its handler and the passwords pages sent (`forms`, P4).
    forms: Rc<forms::Forms>,
    /// The dialog handlers of every view, until they are answered (`dialog`). Declared last, so
    /// it outlives the views when the engine goes (they answer theirs as they go).
    desk: Rc<Desk>,
    /// Every download, its resume data and the progress timer (`download`).
    downloads: Rc<Downloads>,
    last_nap: u64,
    /// Does this WebKit have the user style sheet SPI (`spi::has_user_style_sheets`)? A view gets
    /// find's colours only if so. A test can say it does not (`set_style_sheet_spi`).
    style_sheet_spi: bool,
    /// Agent access was on at launch (`set_agent_access`, `tracks_agent_frames`).
    agent_access: bool,
}

/// What this engine can do in `world`: what the app gives `Engine::execute`.
pub(crate) fn capabilities_for(world: &World) -> Capabilities {
    Capabilities {
        engine: emblem_engine::EngineKind::WebKit,
        content_rules: true,
        user_scripts_at_start: true,
        isolated_world: true,
        session_state: spi::has_interaction_state(),
        kill_for_test: world.is_test() && spi::can_kill_content(),
        host_style_sheets: spi::has_host_sheets(),
        pip: spi::has_picture_in_picture(),
        inspector: page_tools::has_inspector(),
        // P4: the forms script (`forms`): sign-in fields, holds and fills.
        sign_in_forms: true,
        passkeys: false,
        // Mapping a page and acting in it: in every world (#175). A flag says what this engine can
        // do; who may use it on the real profile is `Engine::gates` (ADR-010: Agent access on, a
        // session the person approved, its mode, the site's grant) and `engine::confirm` (submits,
        // passwords, high-risk sites). `real_profile_tests` holds the two together.
        agent_snapshot: true,
        agent_frames: true,
        agent_trusted_input: true,
        agent_js_input: true,
        // Test worlds only until the owner decides (ADR-009).
        agent_screenshot_marks: world.is_test(),
        // Public WKWebView API cannot inspect subresource bodies or native console.
        agent_network_bodies: false,
        agent_console_native: false,
        // #114: sound, capture and floating videos from WebKit itself, text by asking the page.
        live_work: spi::has_live_work(),
        mute: spi::can_mute(),
        clear_data: true,
    }
}

/// Do the pages of a new view get the script that tells of their frames (`agent_frames::install`)?
/// In a test world always. On the real profile only when Agent access was on at launch, which is
/// when its socket opens, and never in a private tab, which no agent reaches: with Agent access
/// off, nothing of it is in any page.
fn tracks_agent_frames(world: &World, agent_access: bool, private: bool) -> bool {
    world.is_test() || (agent_access && !private)
}

impl WkEngine {
    /// The engine for `world`, whose profile folder is `profile_dir`
    /// (`~/Library/Application Support/<World::folder_name()>`; the app computes it as the store
    /// does). `safari_version` is the installed Safari's (`emblem_sys_mac::safari::version()`),
    /// for the user agent. Events go to `events` (see [`EventSink`]). Downloads go to
    /// `downloads.dir`, numbered from `downloads.first_id` (`download`).
    ///
    /// Fails off the main thread, for a test world on a WebKit that cannot give it a data store
    /// of its own, and when the rule list store cannot be opened.
    pub fn new(
        world: &World,
        profile_dir: PathBuf,
        safari_version: Option<String>,
        events: EventSink,
        downloads: DownloadSetup,
    ) -> Result<WkEngine, WebError> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| WebError::new("WkEngine must be made on the main thread"))?;
        let stores = Stores::new(world, mtm)?;
        let rule_store = open_rule_store(&profile_dir, mtm)?;
        let caps = capabilities_for(world);
        let events: Events = Rc::from(events);
        let desk = Rc::new(Desk::default());
        let downloads = Downloads::new(mtm, downloads, Rc::clone(&events), Rc::downgrade(&desk));
        let curtain = Rc::new(Curtain::default());
        let popups = Popups::new(
            mtm,
            Rc::clone(&events),
            Rc::downgrade(&desk),
            Rc::downgrade(&downloads),
            Rc::downgrade(&curtain),
        );
        let erasures = Erasures::new(mtm, world, &profile_dir, stores.world());
        let engine = WkEngine {
            downloads,
            mtm,
            world: world.clone(),
            popups,
            desk,
            gestures: GestureHandler::new(mtm),
            agent_frames: agent_frames::AgentFrameHandler::new(mtm),
            curtain_handler: CurtainHandler::new(mtm),
            pip_handler: PipHandler::new(mtm),
            curtain,
            forms: forms::Forms::new(mtm),
            events,
            profile_dir,
            app_name: config::application_name(safari_version.as_deref()),
            stores,
            erasures,
            content_world: eval::isolated_world(mtm),
            rule_store,
            rules: Rc::new(RefCell::new(Rules::default())),
            views: BTreeMap::new(),
            naps: Rc::new(RefCell::new(HashMap::new())),
            caps,
            last_nap: 0,
            style_sheet_spi: spi::has_user_style_sheets(),
            agent_access: false,
        };
        // What the last run could not erase: one more try, before any view is made.
        engine.erasures.retry_at_launch();
        Ok(engine)
    }

    /// Settings › Agent access as it was at launch, told before any view is made. A change needs a
    /// restart, as the socket itself does (`tracks_agent_frames`).
    pub fn set_agent_access(&mut self, on: bool) {
        self.agent_access = on;
    }

    /// Says whether views get find's colours (the user style sheet SPI). `new` found out whether
    /// this WebKit has it; `false` makes every view made from now on as on a WebKit without it:
    /// the search still counts, steps, scrolls and answers, and nothing is coloured. For tests
    /// and diagnostics (`true` cannot give what the WebKit does not have).
    #[doc(hidden)]
    pub fn set_style_sheet_spi(&mut self, present: bool) {
        self.style_sheet_spi = present && spi::has_user_style_sheets();
    }

    /// The view of `surface`, for the app to place (`HostView::place`). `None` once it is gone.
    pub fn native_view(&self, surface: SurfaceId) -> Option<Retained<NSView>> {
        self.views
            .values()
            .find(|v| v.surface == surface)
            .map(View::ns_view)
    }

    /// The sites (registrable domains, `Settings::popup_sites`) whose pages may open windows
    /// without a gesture. A page there gets a live window for its `window.open` (a pending view,
    /// which the engine adopts), not nil. The app calls it after every engine call with the
    /// settings it has (`Browser::settle`); only a change is kept. Not an effect: it is a mirror of
    /// a setting, not something a command does.
    pub fn set_popup_sites(&self, sites: &std::collections::BTreeSet<String>) {
        self.popups.set_allowed(sites);
    }

    /// The surfaces of the pending views (pages that opened a window, not yet adopted or
    /// rejected), in order. For tests and diagnostics: the app never places one.
    pub fn pending_surfaces(&self) -> Vec<SurfaceId> {
        self.popups.surfaces()
    }

    /// The dialogs whose completion handler is still held (not answered yet), in id order. For
    /// tests and diagnostics.
    pub fn pending_dialogs(&self) -> Vec<emblem_primitives::DialogId> {
        self.desk.ids()
    }

    /// How many dialog completion handlers were called so far (each exactly once). For tests and
    /// diagnostics.
    pub fn dialogs_answered(&self) -> u64 {
        self.desk.answered()
    }

    /// Is the download progress timer running? Only while the downloads page watches and a
    /// download runs (`download`). For tests and diagnostics.
    pub fn download_polling(&self) -> bool {
        self.downloads.polling()
    }

    /// How many times the progress timer fired so far. For tests and diagnostics.
    pub fn download_polls(&self) -> u64 {
        self.downloads.polls()
    }

    /// How many downloads web-wk still holds (running, paused, failed with resume data, or
    /// waiting on a question): one that is over is dropped. For tests and diagnostics.
    pub fn downloads_held(&self) -> usize {
        self.downloads.held()
    }

    /// How many downloads were cancelled at once because their view already had
    /// `download::MAX_HELD_PER_VIEW` (16) in flight. For tests and diagnostics.
    pub fn downloads_refused(&self) -> u64 {
        self.downloads.refused()
    }

    /// How many addresses over 2 MiB were refused so far (a navigation or a `window.open` that asked
    /// for one, a page that committed one, a redirect to one; `text::MAX_COMMITTED_URL_UNITS`). For
    /// tests and diagnostics.
    pub fn urls_refused(&self) -> u64 {
        text::urls_refused()
    }

    /// How many finished files got `com.apple.quarantine` from us (WebKit had not set it). For
    /// tests and diagnostics.
    pub fn downloads_quarantined(&self) -> u64 {
        self.downloads.quarantined()
    }

    /// The downloads folder.
    pub fn downloads_dir(&self) -> &Path {
        self.downloads.dir()
    }

    /// `ResumeDownload`: in the tab's view, or a hidden one on the download's data store.
    fn resume_download(&self, id: emblem_primitives::DownloadId) {
        let Some((data, tab, store)) = self.downloads.resume_data(id) else {
            return;
        };
        if let Some(view) = tab.and_then(|tab| self.views.get(&tab)) {
            self.downloads.resume_in(id, &view.web, &data, None);
            return;
        }
        let store = store.unwrap_or_else(|| self.stores.world());
        let config = config::configuration(self.mtm, &self.app_name, &store);
        // SAFETY: WKWebView's designated initializer on a fresh allocation, with a live
        // configuration, on the main thread. It is never shown; the download item keeps it.
        let helper = unsafe {
            WKWebView::initWithFrame_configuration(
                WKWebView::alloc(self.mtm),
                objc2_foundation::NSRect::ZERO,
                &config,
            )
        };
        self.downloads
            .resume_in(id, &helper.clone(), &data, Some(helper));
    }

    /// `StartDownload`: `tab`'s view downloads `url` (test worlds).
    fn start_download(&self, tab: TabId, url: &SiteUrl) -> Result<(), WebError> {
        if !self.world.is_test() {
            return Err(WebError::new("a test download is for test worlds only"));
        }
        let view = self.view(tab)?;
        if view.reader {
            return Err(WebError::new("a reading view downloads nothing"));
        }
        let ns_url = NSURL::URLWithString(&NSString::from_str(url.as_str()))
            .ok_or_else(|| WebError::new("WebKit cannot read this URL"))?;
        let request = NSURLRequest::requestWithURL(&ns_url);
        let downloads = Rc::downgrade(&self.downloads);
        // The engine's own (a script in a test world): no question.
        let source = download::Source {
            tab: Some(tab),
            surface: view.surface,
            trusted: true,
            private: view.private_store.is_some(),
            page: None,
        };
        let done = RcBlock::new(
            move |download: std::ptr::NonNull<objc2_web_kit::WKDownload>| {
                wk::guard(|| {
                    // SAFETY: WebKit passes a live download, alive for the call.
                    let download = unsafe { download.as_ref() };
                    if let Some(downloads) = downloads.upgrade() {
                        downloads.adopt(download, source.clone());
                    }
                })
            },
        );
        // SAFETY: a live view and request on the main thread; WebKit copies the handler and
        // calls it once.
        unsafe {
            view.web
                .startDownloadUsingRequest_completionHandler(&request, &done)
        };
        Ok(())
    }

    /// The surface of `tab`'s view, if it has one.
    pub fn surface_of(&self, tab: TabId) -> Option<SurfaceId> {
        self.views.get(&tab).map(|v| v.surface)
    }

    /// The picture a sleeping `tab` keeps (for its tab row). It arrives a moment after the
    /// `DestroyView {snapshot: true}`.
    pub fn sleep_snapshot(&self, tab: TabId) -> Option<Retained<NSImage>> {
        self.naps.try_borrow().ok()?.get(&tab)?.snapshot.clone()
    }

    /// The identifier of the Shield list on the pages now (`emblem-shield-v1-…`), if any.
    pub fn rules_installed(&self) -> Option<String> {
        self.rules.try_borrow().ok()?.installed_id()
    }

    /// How many rule lists this engine compiled (store misses), for tests and diagnostics.
    pub fn rule_compiles(&self) -> u64 {
        self.rules.try_borrow().map_or(0, |r| r.compiles())
    }

    /// Why the last rule list failed to compile, if it did (the compile is asynchronous, so this
    /// is where its failure is reported; see `rules`).
    pub fn rules_error(&self) -> Option<String> {
        self.rules.try_borrow().ok()?.last_error()
    }

    /// The profile folder (screenshots go to its `screenshots` folder).
    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    /// `SetHidden`: the table is updated, and every view the sheet concerns is armed again (a live
    /// page takes it at once). A pending window is not one: it has no tab, and is armed when a
    /// tab adopts it.
    fn set_hidden(&self, tab: Option<TabId>, host: &str, css: &str) {
        if let Ok(mut sheets) = self.curtain.sheets.try_borrow_mut() {
            sheets.set(tab, host, css);
        }
        for (id, view) in &self.views {
            if view.reader || tab.is_some_and(|t| t != *id) {
                continue;
            }
            if view.delegate.curtain_host().as_deref() == Some(host) {
                view.delegate.curtain_refresh(&view.web);
            }
        }
    }

    /// Do the preferences of `tab`'s view allow picture in picture now (the SPI's getter)? `None`
    /// when the tab has no view or this WebKit has no such getter. For tests and diagnostics.
    pub fn picture_in_picture_allowed(&self, tab: TabId) -> Option<bool> {
        let view = self.views.get(&tab)?;
        // SAFETY: property reads of a live view on the main thread.
        let prefs = unsafe { view.web.configuration().preferences() };
        spi::picture_in_picture_allowed(&prefs)
    }

    /// Can this WebKit hide by sheet at all (`spi::has_host_sheets`)? For tests and diagnostics.
    pub fn curtain_sheets_supported(&self) -> bool {
        spi::has_host_sheets()
    }

    /// The host `tab`'s page is on (or going to be) as the Curtain sees it, and whether the view
    /// carries a sheet of its own for it now. `None` when the tab has no view. For tests and
    /// diagnostics.
    pub fn curtain_state(&self, tab: TabId) -> Option<(Option<String>, bool)> {
        let view = self.views.get(&tab)?;
        Some((
            view.delegate.curtain_host(),
            view.delegate.curtain_has_sheet(),
        ))
    }

    /// How many hosts have a sheet of the person's, and how many tabs have sheets of their own.
    /// For tests and diagnostics.
    pub fn curtain_counts(&self) -> (usize, usize) {
        self.curtain
            .sheets
            .try_borrow()
            .map_or((0, 0), |sheets| sheets.counts())
    }

    /// The data store `tab`'s view uses now (a private tab's own, or the engine's store of its
    /// key), if it has a view. For tests and diagnostics.
    pub fn store_of(&self, tab: TabId) -> Option<Retained<WKWebsiteDataStore>> {
        self.views.get(&tab).map(|v| v.store.clone())
    }

    /// The data store the engine keeps for `key`, if one was made. For tests and diagnostics.
    pub fn store_for(&self, key: &StoreKey) -> Option<Retained<WKWebsiteDataStore>> {
        self.stores.peek(key).cloned()
    }

    /// How many persistent data stores the engine holds (the world's included). For tests and
    /// diagnostics.
    pub fn stores_held(&self) -> usize {
        self.stores.len()
    }

    /// How many views the engine holds for tabs. For tests and diagnostics.
    pub fn views_held(&self) -> usize {
        self.views.len()
    }

    /// The data store a sleeping `tab` will wake on. For tests and diagnostics.
    pub fn nap_store_of(&self, tab: TabId) -> Option<Retained<WKWebsiteDataStore>> {
        self.naps
            .try_borrow()
            .ok()?
            .get(&tab)
            .map(|n| n.store.clone())
    }

    /// The keys still to erase (`erase`), in order. For tests and diagnostics.
    pub fn erase_pending(&self) -> Vec<StoreKey> {
        self.erasures.pending()
    }

    /// What the erases did so far: removals asked and done, stores emptied (`erase`). For tests
    /// and diagnostics.
    pub fn erase_counts(&self) -> erase::EraseCounts {
        self.erasures.counts()
    }

    fn view(&self, tab: TabId) -> Result<&View, WebError> {
        self.views
            .get(&tab)
            .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))
    }

    /// `tab`'s view for an agent operation. A tab never put in a window has no size yet, and so
    /// nothing in its page has a place: it gets one before any script reads or aims at the page
    /// (#153). The window gives it its own size when it is shown.
    fn agent_view(&self, tab: TabId) -> Result<&View, WebError> {
        let view = self.view(tab)?;
        agent_input::ensure_layout_frame(&view.web);
        Ok(view)
    }

    /// `tab`'s view for a load the engine asks for. What its page waits on is answered with a
    /// cancel first: a page held by an `alert` cannot go anywhere, so the load would never commit.
    fn view_for_load(&self, tab: TabId) -> Result<&View, WebError> {
        let view = self.view(tab)?;
        if view.reader {
            // A reading view loads its one page and refuses every load after it; the engine's
            // commands never ask (`reload`, `back` and `forward` are no-ops for a reader tab).
            return Err(WebError::new(format!(
                "tab {} is a reading view: it loads nothing after its page",
                tab.0
            )));
        }
        self.desk.answer_all_of(view.surface);
        Ok(view)
    }

    /// Makes and registers a view for `tab` on `store`: a private tab's own (`private`), or the
    /// engine's store of the tab's key. A view already there for `tab` is destroyed first.
    fn make_view(
        &mut self,
        tab: TabId,
        store: Retained<WKWebsiteDataStore>,
        private: bool,
    ) -> &View {
        self.forget(tab);
        let surface = self.popups.new_surface();
        let private_store = private.then(|| store.clone());
        let config = config::configuration(self.mtm, &self.app_name, &store);
        // SAFETY: a property read of a live configuration on the main thread.
        let controller = unsafe { config.userContentController() };
        gesture::install(self.mtm, &controller, &self.gestures, &self.content_world);
        if tracks_agent_frames(&self.world, self.agent_access, private) {
            agent_frames::install(
                self.mtm,
                &controller,
                &self.agent_frames,
                &self.content_world,
            );
        }
        // The picker's answers come through this handler (no script: the picker is run only when
        // a pick starts).
        curtain::install(&controller, &self.curtain_handler, &self.content_world);
        // Picture in picture: the view's pages may use it (SPI, only if this WebKit has it), and
        // the one-shot listener of a request that floated a video reports through this handler.
        // Normal views only: a reading view has no video and a page with JavaScript off.
        // SAFETY: a property read of a live configuration on the main thread.
        let prefs = unsafe { config.preferences() };
        spi::allow_picture_in_picture(&prefs);

        // Safe Browsing (NET-6) is not touched on `prefs`: WebKit's check
        // (`WKPreferences.fraudulentWebsiteWarningEnabled`) stays at WebKit's default, as Search
        // leaves it (a decision recorded in the devlog). With it on, loading a page may send a
        // prefix of a hash of the page's address to the system's Safe Browsing service: a request
        // that is neither Emblem's (R2's allow-list is `emblem-net`'s) nor the page's own, made by
        // WebKit. Setting it to `false` (`setFraudulentWebsiteWarningEnabled:`) is the way to stop
        // any lookup of a page's address by that service, at the price of the warning page; it is
        // the owner's call, not made here.

        pip::install(&controller, &self.pip_handler, &self.content_world);
        // The vault's forms script and handler (P4): never a private view, never with the flag off.
        if forms::scripts_for(private, self.forms.on()) {
            self.forms.install(&controller);
        }
        // The colours of find's highlights (a user style sheet: nothing is added to the page).
        if self.style_sheet_spi {
            spi::add_user_style_sheet(&controller, find::HIGHLIGHT_CSS);
        }
        let view = View::new(
            self.mtm,
            Some(tab),
            surface,
            &config,
            private_store,
            false,
            view::Links {
                events: Rc::clone(&self.events),
                popups: self.popups.weak(),
                desk: Rc::downgrade(&self.desk),
                downloads: Rc::downgrade(&self.downloads),
                curtain: Rc::downgrade(&self.curtain),
                agent_diag: self.caps.agent_snapshot && !private,
            },
        );
        if let Ok(mut rules) = self.rules.try_borrow_mut() {
            rules.add_view(tab, view.controller());
        }
        self.views.entry(tab).or_insert(view)
    }

    /// Drops `tab`'s view (if any) and everything kept for it. Returns the view, still attached
    /// to nothing, when the caller wants to keep it a moment (the sleep snapshot).
    fn take_view(&mut self, tab: TabId) -> Option<View> {
        if let Ok(mut rules) = self.rules.try_borrow_mut() {
            rules.remove_view(tab);
        }
        // The passwords its pages sent go with the view (P4).
        self.forms.forget_tab(tab);
        self.views.remove(&tab)
    }

    /// `DestroyView {snapshot: false}`: nothing is left of `tab` here, not even the windows its
    /// page opened that no tab has yet.
    fn forget(&mut self, tab: TabId) {
        self.popups.drop_of(tab);
        drop(self.take_view(tab));
        if let Ok(mut naps) = self.naps.try_borrow_mut() {
            naps.remove(&tab);
        }
    }

    /// The private data store `tab` uses (its view's, or its nap's), if it has one.
    fn private_store_of(&self, tab: TabId) -> Option<Retained<WKWebsiteDataStore>> {
        if let Some(view) = self.views.get(&tab) {
            return view.private_store.clone();
        }
        let naps = self.naps.try_borrow().ok()?;
        let nap = naps.get(&tab)?;
        nap.private.then(|| nap.store.clone())
    }

    fn create(
        &mut self,
        tab: TabId,
        url: Option<&SiteUrl>,
        private: bool,
        share_store_with: Option<TabId>,
        key: &StoreKey,
    ) -> Result<SurfaceId, WebError> {
        let store = if private {
            // A private tab opened from a private tab uses its opener's store; any other private
            // tab (or one whose opener is gone) a fresh one, never the world's (R4). It ignores
            // `key`.
            share_store_with
                .and_then(|opener| self.private_store_of(opener))
                .unwrap_or_else(|| config::private_store(self.mtm))
        } else {
            match self.stores.get(key) {
                Ok(store) => store,
                Err(refused) => {
                    // The engine records no view for a refused CreateView, so none is left here
                    // either (also not the one the tab had).
                    self.forget(tab);
                    return Err(refused);
                }
            }
        };
        if !private {
            // The key is wanted: it is no longer to be erased (`erase`).
            self.erasures.cancel(key);
        }
        let view = self.make_view(tab, store, private);
        let surface = view.surface;
        // The page about to load is on this host: its sheet is on before the request goes out.
        view.delegate.curtain_arm(
            &view.web,
            url.and_then(|u| curtain::host_of_text(u.as_str()))
                .as_deref(),
        );
        if let Some(url) = url
            && let Err(refused) = view.load(url)
        {
            // The engine records no view for a refused CreateView, so none is left here either.
            self.forget(tab);
            return Err(refused);
        }
        Ok(surface)
    }

    /// `DestroyView {snapshot: true}`: keep the interaction state and a picture, then drop the
    /// view.
    fn sleep(&mut self, tab: TabId) {
        // A reading view keeps no nap: its interaction state would load the source's address from
        // the network when restored. The engine wakes the tab with `CreateReaderView`.
        if self.views.get(&tab).is_some_and(|v| v.reader) {
            self.forget(tab);
            return;
        }
        let Some(view) = self.take_view(tab) else {
            return; // nothing to keep; what was kept (an earlier nap) stays
        };
        self.last_nap += 1;
        let nap = self.last_nap;
        let sleep = Sleep {
            state: view.interaction_state(),
            url: view.url(),
            snapshot: None,
            store: view.store.clone(),
            private: view.private_store.is_some(),
            nap,
        };
        if let Ok(mut naps) = self.naps.try_borrow_mut() {
            naps.insert(tab, sleep);
        }
        // The picture is asynchronous: its block keeps the web view alive until it arrives.
        // Dropping `view` right after detaches it (no more events from it) and takes it out of
        // the window.
        take_picture(&view.web, &Rc::downgrade(&self.naps), tab, nap);
        drop(view);
    }

    /// `AdoptView`: the pending view `surface` becomes `tab`'s, and what it held goes out.
    fn adopt(&mut self, tab: TabId, surface: SurfaceId) -> Result<SurfaceId, WebError> {
        if self.popups.take_closed(surface) {
            return Err(WebError::closed_by_page(format!(
                "pending view {} was closed by its page",
                surface.0
            )));
        }
        let view = self
            .popups
            .take(surface)
            .ok_or_else(|| WebError::new(format!("no pending view {}", surface.0)))?;
        self.forget(tab);
        if let Ok(mut rules) = self.rules.try_borrow_mut() {
            rules.add_view(tab, view.controller());
        }
        let view = self.views.entry(tab).or_insert(view);
        // Its downloads' held events first, then its own (a close after a download).
        self.downloads.adopted(surface, tab);
        view.delegate.adopt(tab);
        // It is a tab's now: a private or bench tab's own rules apply to it.
        view.delegate.curtain_refresh(&view.web);
        Ok(surface)
    }

    fn restore(&mut self, tab: TabId) -> Result<SurfaceId, WebError> {
        let kept = self
            .naps
            .try_borrow_mut()
            .ok()
            .and_then(|mut naps| naps.remove(&tab))
            .ok_or_else(|| WebError::new(format!("nothing kept for tab {}", tab.0)))?;
        let Sleep {
            state,
            url,
            snapshot,
            store,
            private,
            ..
        } = kept;
        let mtm = self.mtm;
        let view = self.make_view(tab, store, private);
        // The page it comes back to: its sheet is on before the history item loads.
        view.delegate.curtain_arm(
            &view.web,
            url.as_ref()
                .and_then(|u| u.absoluteString())
                .and_then(|u| curtain::host_of_nsstring(&u))
                .as_deref(),
        );
        if let Some(image) = &snapshot {
            view.cover(mtm, image);
        }
        match (state, url) {
            // A restored history with a current page loads it; without one (or with no page URL
            // kept: a blank tab), nothing loads, so the load ends now (and the cover goes).
            (Some(state), url) => {
                if !view.restore(&state) || url.is_none() {
                    view.started(None);
                }
            }
            (None, Some(url)) => {
                // SAFETY: loading a request in a live view on the main thread.
                let nav = unsafe { view.web.loadRequest(&NSURLRequest::requestWithURL(&url)) };
                view.started(nav);
            }
            (None, None) => view.started(None),
        }
        Ok(view.surface)
    }

    fn screenshot(&self, tab: TabId, name: &str, reply: ReplyId) -> Result<(), WebError> {
        let view = self.view(tab)?;
        if !snapshot::is_screenshot_name(name) {
            return Err(WebError::new(format!(
                "{name:?} is not a screenshot file name"
            )));
        }
        let events = Rc::clone(&self.events);
        let dir = self.profile_dir.clone();
        let name = name.to_owned();
        let done = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes a valid image or nil, alive for the call.
                let ok = unsafe { image.as_ref() }
                    .and_then(snapshot::png_bytes)
                    .is_some_and(|png| snapshot::write_screenshot(&dir, &name, &png).is_ok());
                events(WebEvent::ScreenshotDone { reply, ok });
            })
        });
        // SAFETY: a live view and handler on the main thread; a nil configuration is the visible
        // bounds; WebKit copies the handler and calls it once.
        unsafe {
            view.web
                .takeSnapshotWithConfiguration_completionHandler(None, &done)
        };
        Ok(())
    }

    fn history_move(&self, tab: TabId, back: bool) -> Result<(), WebError> {
        let view = self.view_for_load(tab)?;
        // SAFETY: history moves on a live view on the main thread; `nil` when there is nowhere
        // to go, which `started` turns into an immediate `LoadFinished`.
        let nav = unsafe {
            if back {
                view.web.goBack()
            } else {
                view.web.goForward()
            }
        };
        view.started(nav);
        Ok(())
    }
}

impl WebEngine for WkEngine {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    /// What WebKit says about the view of `tab`: does its page float a video (`spi`)? `None` for a
    /// tab with no view, a reading view (it has no video), or a WebKit without the SPI.
    fn pip_active(&self, tab: TabId) -> Option<bool> {
        let view = self.views.get(&tab).filter(|view| !view.reader)?;
        spi::picture_in_picture_active(&view.web)
    }

    /// The next download number is at least `next`: new downloads number from
    /// `max(the counter, next)` (`download`).
    fn seed_download_ids(&mut self, next: u64) {
        self.downloads.seed(next);
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        // The backstop for a pending view nobody answered (`popup::PENDING_TTL`).
        self.popups.prune(std::time::Instant::now());
        // Every effect is a tick: held passwords past their life go (P4 review L3).
        self.forms.expire_holds();
        match e {
            Effect::CreateView {
                tab,
                url,
                private,
                share_store_with,
                store,
            } => self
                .create(*tab, url.as_ref(), *private, *share_store_with, store)
                .map(Some),
            Effect::CreateReaderView { tab, source, html } => {
                reader_view::create(self, *tab, source, html).map(Some)
            }
            Effect::DestroyView { tab, snapshot } => {
                if *snapshot {
                    self.sleep(*tab);
                } else {
                    self.forget(*tab);
                }
                Ok(None)
            }
            Effect::RestoreView { tab } => self.restore(*tab).map(Some),
            Effect::Navigate { tab, url } => self.view_for_load(*tab)?.load(url).map(|()| None),
            Effect::Reload { tab } => {
                let view = self.view_for_load(*tab)?;
                // SAFETY: reloading a live view on the main thread (`nil`: nothing to reload).
                let nav = unsafe { view.web.reload() };
                view.started(nav);
                Ok(None)
            }
            Effect::Back { tab } => self.history_move(*tab, true).map(|()| None),
            Effect::Forward { tab } => self.history_move(*tab, false).map(|()| None),
            Effect::InstallRules { json, hash } => {
                rules::install(&self.rules, &self.rule_store, json, hash).map(|()| None)
            }
            Effect::RemoveRules => {
                self.rules
                    .try_borrow_mut()
                    .map_err(|_| WebError::new("the rule state is busy"))?
                    .remove();
                Ok(None)
            }
            Effect::Eval {
                tab,
                script,
                reply,
                max_units,
            } => {
                let view = self.view(*tab)?;
                eval::eval(
                    &view.web,
                    &self.content_world,
                    script,
                    *reply,
                    *max_units,
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AgentSnapshot {
                tab,
                mode,
                ref_id,
                frame,
                max_chars,
                reply,
                max_units,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::snapshot_tab(
                    &view.web,
                    &view.delegate,
                    &self.content_world,
                    agent_frames::SnapshotRequest {
                        mode: *mode,
                        ref_id: ref_id.as_deref(),
                        frame: frame.as_deref(),
                        max_chars: *max_chars,
                        reply: *reply,
                        max_units: *max_units,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AgentAct {
                tab,
                ref_id,
                action,
                value,
                keys,
                checked,
                max_chars,
                reply,
                max_units,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::act_on_tab(
                    &view.web,
                    &view.delegate,
                    &self.content_world,
                    agent_frames::ActRequest {
                        ref_id,
                        action: *action,
                        value: value.as_deref(),
                        keys: keys.as_deref(),
                        checked: *checked,
                        max_chars: *max_chars,
                        reply: *reply,
                        max_units: *max_units,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            // Its scripts run to their end in one turn: nothing is left to stop.
            Effect::AgentCancel { .. } => Ok(None),
            Effect::AgentElementFacts {
                tab,
                refs,
                reply,
                max_units,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::facts_on_tab(
                    &view.web,
                    &view.delegate,
                    &self.content_world,
                    agent_frames::FactsRequest {
                        refs,
                        reply: *reply,
                        max_units: *max_units,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AgentFillForm {
                tab,
                fields,
                max_chars,
                reply,
                max_units,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::fill_form_on_tab(
                    &view.web,
                    &view.delegate,
                    &self.content_world,
                    agent_frames::FillFormRequest {
                        fields,
                        max_chars: *max_chars,
                        reply: *reply,
                        max_units: *max_units,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AgentWaitFor {
                tab,
                condition,
                value,
                timeout_ms,
                reply,
                max_units,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::wait_for_on_tab(
                    &view.web,
                    &view.delegate,
                    &self.content_world,
                    agent_frames::WaitForRequest {
                        condition: *condition,
                        value: value.as_deref(),
                        timeout_ms: *timeout_ms,
                        reply: *reply,
                        max_units: *max_units,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AgentFindRefs {
                tab,
                query,
                max_results,
                reply,
                max_units,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::find_refs_on_tab(
                    &view.web,
                    &view.delegate,
                    &self.content_world,
                    agent_frames::FindRefsRequest {
                        query,
                        max_results: *max_results,
                        reply: *reply,
                        max_units: *max_units,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::Screenshot { tab, name, reply } => {
                self.screenshot(*tab, name, *reply).map(|()| None)
            }
            Effect::AgentNetworkBody { reply, .. } => {
                (self.events)(WebEvent::EvalResult {
                    reply: *reply,
                    value: Err("network bodies are not available on macOS WebKit".to_owned()),
                });
                Ok(None)
            }
            Effect::AgentPageShim {
                tab,
                script,
                reply,
                max_units,
                ..
            } => {
                if !self.caps.agent_snapshot {
                    (self.events)(WebEvent::EvalResult {
                        reply: *reply,
                        value: Err("page shim is allowed only in test worlds".to_owned()),
                    });
                    return Ok(None);
                }
                let view = self.view(*tab)?;
                // SAFETY: `WKContentWorld::pageWorld()` is a public WebKit class property on the
                // main thread; only invoked when the user explicitly opted into `agent.enableShim`
                // on a test-world tab.
                let page_world = unsafe { objc2_web_kit::WKContentWorld::pageWorld(self.mtm) };
                eval::eval(
                    &view.web,
                    &page_world,
                    script,
                    *reply,
                    *max_units,
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AgentStorage {
                tab,
                kind,
                key,
                script,
                reply,
                max_units,
            } => {
                if !self.caps.agent_snapshot {
                    (self.events)(WebEvent::EvalResult {
                        reply: *reply,
                        value: Err("agent.storage is allowed only in test worlds".to_owned()),
                    });
                    return Ok(None);
                }
                let view = self.view(*tab)?;
                if *kind == emblem_engine::cmds::AgentStorageKind::Cookies {
                    let host = view
                        .delegate
                        .committed_page()
                        .and_then(|u| u.host_str().map(str::to_owned));
                    agent_network::collect_cookies(
                        &view.store,
                        host,
                        key.clone(),
                        *reply,
                        Rc::clone(&self.events),
                    );
                } else {
                    agent_network::collect_web_storage(
                        &view.web,
                        &self.content_world,
                        script,
                        *reply,
                        *max_units,
                        Rc::clone(&self.events),
                    );
                }
                Ok(None)
            }
            Effect::AgentScreenshot {
                tab,
                name,
                marks,
                ref_id,
                reply,
            } => {
                let view = self.agent_view(*tab)?;
                agent_frames::screenshot_with_marks(
                    &view.web,
                    &self.content_world,
                    self.profile_dir.clone(),
                    agent_frames::AgentScreenshotRequest {
                        name,
                        marks: *marks,
                        ref_id: ref_id.as_deref(),
                        reply: *reply,
                    },
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::KillContentForTest { tab } => {
                if !self.world.is_test() {
                    return Err(WebError::new("killing a page is for test worlds only"));
                }
                if !spi::kill_content(&self.view(*tab)?.web) {
                    return Err(WebError::new(
                        "cannot kill this page's content process (no _webProcessIdentifier, or kill refused)",
                    ));
                }
                Ok(None)
            }
            Effect::AdoptView { tab, surface } => self.adopt(*tab, *surface).map(Some),
            Effect::RejectView { surface } => {
                self.downloads.view_rejected(*surface);
                self.popups.take_closed(*surface);
                if let Some(view) = self.popups.take(*surface) {
                    view.stop();
                }
                Ok(None)
            }
            Effect::AnswerDialog { id, answer } => {
                self.desk.answer(*id, answer);
                Ok(None)
            }
            Effect::GestureForTest { tab } => {
                if !self.world.is_test() {
                    return Err(WebError::new("a test gesture is for test worlds only"));
                }
                self.view(*tab)?.delegate.mark_gesture();
                Ok(None)
            }
            Effect::WatchDownloads { on } => {
                self.downloads.watch(*on);
                Ok(None)
            }
            Effect::StartDownload { tab, url } => self.start_download(*tab, url).map(|()| None),
            Effect::PauseDownload { id } => {
                self.downloads.pause(*id);
                Ok(None)
            }
            Effect::ResumeDownload { id } => {
                self.resume_download(*id);
                Ok(None)
            }
            Effect::CancelDownload { id } => {
                self.downloads.cancel(*id);
                Ok(None)
            }
            // WebKit never holds a finished file: `DownloadHeld` is WebView2's.
            Effect::AskToKeep { .. } => Ok(None),
            Effect::Find {
                tab,
                query,
                case,
                word,
                step,
                reply,
            } => {
                let view = self.view(*tab)?;
                let search = find::Search {
                    query,
                    case: *case,
                    word: *word,
                    step: *step,
                };
                find::find(
                    &view.web,
                    &self.content_world,
                    &search,
                    *reply,
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::FindEnd { tab } => {
                find::end(&self.view(*tab)?.web, &self.content_world);
                Ok(None)
            }
            Effect::SetHidden { tab, host, css } => {
                self.set_hidden(*tab, host, css);
                Ok(None)
            }
            Effect::StartPick { tab, token } => {
                let view = self.view(*tab)?;
                if view.reader {
                    return Err(WebError::new("a reading view has no page to pick in"));
                }
                curtain::start(
                    &view.web,
                    &self.content_world,
                    *tab,
                    *token,
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::PictureInPicture {
                tab,
                only_start,
                reply,
            } => {
                let view = self.view(*tab)?;
                if view.reader {
                    return Err(WebError::new("a reading view has no video to float"));
                }
                pip::request(
                    &view.web,
                    &self.content_world,
                    *only_start,
                    *reply,
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::AskLiveWork { tab, ask } => {
                let view = self.view(*tab)?;
                if view.reader {
                    return Err(WebError::new("a reading view has nothing to lose"));
                }
                live_work::ask(
                    &view.web,
                    &self.content_world,
                    *tab,
                    *ask,
                    Rc::clone(&self.events),
                );
                Ok(None)
            }
            Effect::SetPageZoom { tab, permille } => {
                // A tab with no view has nothing to zoom: its next commit gives the level again.
                if let Some(view) = self.views.get(tab) {
                    set_page_zoom(&view.web, *permille);
                }
                Ok(None)
            }
            Effect::EndPick { tab } => {
                // A tab with no view has no picker to take out.
                if let Some(view) = self.views.get(tab) {
                    curtain::end(&view.web, &self.content_world);
                }
                Ok(None)
            }
            Effect::FocusField
            | Effect::Timer { .. }
            | Effect::ResizeWindowForTest { .. }
            | Effect::FetchIcon { .. }
            | Effect::UpdateFetchFeed { .. }
            | Effect::UpdateStage { .. }
            | Effect::OpenExternal { .. }
            | Effect::RevealInFinder { .. }
            | Effect::CopyText { .. } => Ok(None),
            Effect::EraseStore { key } => {
                // The engine must not be what keeps the store: its object is let go (and emptied).
                let store = self.stores.release(key);
                // A download holds its store and would finish into a deleted space: the downloads
                // of the views that used it are cancelled first.
                if let Some(store) = &store {
                    self.downloads.cancel_for_store(store);
                }
                self.erasures.start(key, store).map(|()| None)
            }
            Effect::ClearData {
                stores,
                cookies,
                cache,
                since,
                reply,
            } => {
                self.clear_data(
                    stores,
                    clear_data::What {
                        cookies: *cookies,
                        cache: *cache,
                    },
                    *since,
                    *reply,
                );
                Ok(None)
            }
            // The app swaps the profile; the web engine has nothing to do (S3 implements).
            Effect::SwitchProfile { .. } | Effect::DeleteProfile { .. } => Ok(None),
            // P3e's page tools (`page_tools`).
            Effect::Print { tab } => self.print_page(*tab).map(|()| None),
            Effect::SavePage {
                tab,
                kind,
                path,
                reply,
            } => self.save_page(*tab, *kind, path, *reply).map(|()| None),
            Effect::Inspect { tab, panel } => self.inspect(*tab, *panel).map(|()| None),
            Effect::StopLoading { tab } => self.stop_loading(*tab).map(|()| None),
            Effect::ReloadFromOrigin { tab } => self.reload_from_origin(*tab).map(|()| None),
            Effect::PauseMedia { tab } => self.pause_media(*tab).map(|()| None),
            Effect::SetMuted { tab, muted } => {
                // A tab with no view: its next one is muted when it is made.
                if let Some(view) = self.views.get(tab)
                    && !spi::set_muted(&view.web, *muted)
                {
                    return Err(WebError::new("this WebKit cannot mute a page"));
                }
                Ok(None)
            }
            Effect::StopCapture { tab } => {
                live_work::stop_capture(&self.view(*tab)?.web);
                Ok(None)
            }
            Effect::InspectorOff => {
                self.inspectors_off();
                Ok(None)
            }
            // The app's: a save panel, the share picker, the agent approval sheet.
            Effect::ChooseSavePath { .. }
            | Effect::Share { .. }
            | Effect::OpenWindow { .. }
            | Effect::CloseWindow { .. }
            | Effect::FocusWindow { .. }
            | Effect::AskAgentSession { .. }
            | Effect::AskAgentOrigin { .. }
            | Effect::AskAgentConfirm { .. }
            | Effect::ProveAgentConfirm { .. } => Ok(None),
            // P4: the vault's effects are the app's (it calls `vault_fill`, `vault_with_hold` and
            // `vault_drop_hold` itself); the forms switch and the check after a sign-in are the web
            // engine's (`forms`).
            Effect::VaultCheckSignIn { tab, hold } => {
                self.check_sign_in(*tab, *hold);
                Ok(None)
            }
            Effect::VaultLoadIndex
            | Effect::VaultFill { .. }
            | Effect::VaultCompare { .. }
            | Effect::VaultSave { .. }
            | Effect::VaultDropHold { .. }
            | Effect::VaultDropPad { .. }
            | Effect::VaultReveal { .. }
            | Effect::VaultCopyPassword { .. }
            | Effect::VaultEdit { .. }
            | Effect::VaultDelete { .. }
            | Effect::VaultImport { .. }
            | Effect::VaultTrashFile => Ok(None),
            Effect::SetFormsEnabled { on } => {
                self.set_forms_enabled(*on);
                Ok(None)
            }
        }
    }
}

/// The `pageZoom` factor for `permille` thousandths: kept within the domain's range (30 % to 500 %)
/// here too, so an effect that asks for 0 or 65,535 never reaches WebKit as it is, and 1.0 for
/// anything that is not a finite number.
fn page_zoom_factor(permille: u16) -> f64 {
    let level = permille.clamp(emblem_domain::zoom::MIN, emblem_domain::zoom::MAX);
    let factor = f64::from(level) / 1000.0;
    if factor.is_finite() { factor } else { 1.0 }
}

/// Shows the page of `web` at `permille` thousandths of its size (`WKWebView.pageZoom`, macOS 11
/// and up: the whole page scales, as a browser's zoom does, and the layout width follows).
fn set_page_zoom(web: &WKWebView, permille: u16) {
    // SAFETY: `setPageZoom:` takes a `CGFloat` (a `f64`) and has no other precondition; `web` is a
    // live view and effects are applied on the main thread.
    unsafe { web.setPageZoom(page_zoom_factor(permille)) };
}

/// Opens (creating its folder) the profile's rule list store.
fn open_rule_store(
    profile_dir: &Path,
    mtm: MainThreadMarker,
) -> Result<Retained<WKContentRuleListStore>, WebError> {
    let dir = profile_dir.join(RULE_STORE);
    std::fs::create_dir_all(&dir)
        .map_err(|e| WebError::new(format!("cannot make {}: {e}", dir.display())))?;
    let path = dir
        .to_str()
        .ok_or_else(|| WebError::new("the profile folder is not UTF-8"))?;
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), true);
    // SAFETY: a class method with a live file URL, on the main thread.
    unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm) }.ok_or_else(|| {
        WebError::new(format!(
            "WebKit cannot open a rule store in {}",
            dir.display()
        ))
    })
}

/// Takes the sleep picture of `web` and puts it in nap `nap` of `tab`, if that nap is still the
/// tab's when it arrives. The block holds `web` until then.
fn take_picture(
    web: &Retained<WKWebView>,
    naps: &Weak<RefCell<HashMap<TabId, Sleep>>>,
    tab: TabId,
    nap: u64,
) {
    let naps = naps.clone();
    let keep = RefCell::new(Some(web.clone()));
    let done = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid image or nil, retained for the call.
            let image = unsafe { Retained::retain(image) };
            if let (Some(image), Some(naps)) = (image, naps.upgrade())
                && let Ok(mut naps) = naps.try_borrow_mut()
                && let Some(sleep) = naps.get_mut(&tab)
                && sleep.nap == nap
            {
                sleep.snapshot = Some(image);
            }
            // The view may go now.
            if let Ok(mut keep) = keep.try_borrow_mut() {
                keep.take();
            }
        })
    });
    // SAFETY: a live view and handler on the main thread; WebKit copies the handler and calls
    // it once.
    unsafe { web.takeSnapshotWithConfiguration_completionHandler(None, &done) };
}

/// The same tests as on Windows, with this engine's flags: `crate::capabilities_for` and
/// `crate::World` are each crate's own.
#[cfg(test)]
#[path = "../../emblem-web-wv2/src/real_profile_tests.rs"]
mod real_profile_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_script_is_in_no_page_while_agent_access_is_off() {
        for private in [false, true] {
            assert!(!tracks_agent_frames(&World::Real, false, private));
        }
        assert!(tracks_agent_frames(&World::Real, true, false));
        assert!(!tracks_agent_frames(&World::Real, true, true), "private");
        let test = World::parse("t175").unwrap_or(World::Real);
        assert!(test.is_test());
        for (access, private) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(tracks_agent_frames(&test, access, private));
        }
    }

    #[test]
    fn the_page_zoom_asked_of_webkit_stays_between_thirty_and_five_hundred_percent() {
        // A level the domain would never send is pulled in at the port too.
        assert!((page_zoom_factor(0) - 0.3).abs() < f64::EPSILON);
        assert!((page_zoom_factor(u16::MAX) - 5.0).abs() < f64::EPSILON);
        assert!((page_zoom_factor(299) - 0.3).abs() < f64::EPSILON);
        assert!((page_zoom_factor(5001) - 5.0).abs() < f64::EPSILON);
        // And an ordinary one is the thousandths as they are.
        assert!((page_zoom_factor(1000) - 1.0).abs() < f64::EPSILON);
        assert!((page_zoom_factor(1210) - 1.21).abs() < 1e-9);
        for permille in [0, 1, 300, 1000, 5000, u16::MAX] {
            let factor = page_zoom_factor(permille);
            assert!(
                factor.is_finite() && (0.3..=5.0).contains(&factor),
                "{permille}"
            );
        }
    }
}
