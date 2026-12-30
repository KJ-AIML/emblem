//! `Effect`: what a command asks the world to do. A command never does it itself: it returns
//! effects, and the engine runs them through the ports (`WebEngine::apply`) after the events
//! are applied to the state and persisted.

use emblem_domain::update::Offer;
use emblem_domain::vault::Site;
use emblem_domain::{DialogAnswer, ExternalUrl, FindQuery, FindStep, IconKey};
use emblem_primitives::{
    DialogId, DownloadId, HoldId, LoginId, Millis, PadId, ProfileId, ReplyId, SecretRef, SiteUrl,
    StoreKey, SurfaceId, TabId, Username,
};

/// Text for the clipboard (`Effect::CopyText`). Its `Debug` shows only how long it is: it is an
/// address the person copied, a private tab's included (R4), and an effect may be printed when a
/// port refuses it.
#[derive(Clone, PartialEq, Eq)]
pub struct ClipText(String);

impl ClipText {
    /// The text itself, for the app to put on the clipboard.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for ClipText {
    fn from(text: String) -> ClipText {
        ClipText(text)
    }
}

impl From<&str> for ClipText {
    fn from(text: &str) -> ClipText {
        ClipText(text.to_owned())
    }
}

impl std::fmt::Debug for ClipText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClipText(<{} bytes>)", self.0.len())
    }
}

/// What `page.exportPdf` and `page.savePage` write (`Effect::ChooseSavePath`, `Effect::SavePage`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum SaveKind {
    /// A PDF of the page (Export as PDF…).
    Pdf,
    /// A web archive of the page (Save Page As…).
    WebArchive,
}

impl SaveKind {
    /// The file name extension of the kind, without the dot: `pdf`, `webarchive`.
    pub fn extension(self) -> &'static str {
        match self {
            SaveKind::Pdf => "pdf",
            SaveKind::WebArchive => "webarchive",
        }
    }
}

/// Which part of the Web Inspector `page.inspect` opens (`Effect::Inspect`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum InspectPanel {
    /// The Web Inspector (⌥⌘I).
    Inspector,
    /// The JavaScript Console (⌥⌘J).
    Console,
    /// Inspect Element (⌥⌘C): the inspector, then its element picker.
    Element,
}

/// Where `vault.import` reads from (`Effect::VaultImport`; also the command's `source` param).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub enum ImportSource {
    /// A CSV file the person picks (a file panel).
    #[serde(rename = "csv")]
    Csv,
    /// The items Search left in the login keychain (label `Search`), each read with the system's
    /// own prompt.
    #[serde(rename = "search")]
    SearchKeychain,
}

/// One request to the web engine (or the app). Run in the order the command returned them.
///
/// **Loads.** `Navigate`, `Reload`, `ReloadFromOrigin`, `Back`, `Forward`, `CreateView` with a URL and `RestoreView`
/// start a page load (so does `CreateReaderView`). When the web engine accepts one, the engine marks the tab loading
/// (`Event::TabLoading`, `Tab::loading`), and the web engine must end it: `WebEvent::LoadFinished`
/// when the page has loaded (also for a load that fails, or a history move that goes nowhere), or
/// `ContentCrashed`. Until then `tab.wait` waits for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Make the web view of `tab`, loading `url` when there is one. R1: only the engine does
    /// this, and only for a tab that is `Active` or `Background`.
    ///
    /// `share_store_with`: a tab opened from another one (a ⌘-click, an unblocked pop-up). On
    /// macOS (WebKit), a private tab opened from a private tab uses its opener's data store
    /// (Search inv #9: "a link opened from it shares that store"), so a sign-in carries over, and
    /// when the opener has closed a private tab gets a fresh one of its own, never the world's
    /// (R4). On Windows (WebView2, `G-10`), private tabs share the environment's single InPrivate
    /// profile (never written to disk, R4) and `share_store_with` is ignored. A tab that is not
    /// private uses `store` whatever this says.
    ///
    /// `store`: the data store a tab that is not private uses (P5, spaces and profiles): the
    /// current profile's and space's cookies and sign-ins. `StoreKey::World` is today's store, and
    /// every view is made with it until the spaces work (S1) hands out others. A private tab ignores
    /// it (its own store, R4), and so does one that shares its opener's.
    CreateView {
        tab: TabId,
        url: Option<SiteUrl>,
        private: bool,
        share_store_with: Option<TabId>,
        store: StoreKey,
    },
    /// Make the reading view of the reader tab `tab` (reading mode): a web view that shows `html`
    /// (the page `domain::reader::render` wrote) as the page at `source` (its base URL), locked
    /// down: JavaScript off, a data store of its own that keeps nothing (never the world's, a
    /// private source's included), the content rules applied, and after that first load every
    /// navigation, download and window refused. Its page's reports (address, title, icons) are not
    /// sent: they are the source page's, not the tab's. A view already there for the tab is
    /// destroyed first. R1: only the engine does this, for a reader tab that is `Active` or
    /// `Background`. Answers `Some(SurfaceId)` like `CreateView`, and starts a load that
    /// `WebEvent::LoadFinished` ends. A reader tab sleeps with `DestroyView` and wakes with this
    /// again, from the page the state keeps (`BrowserState::readers`): never `RestoreView`.
    CreateReaderView {
        tab: TabId,
        source: SiteUrl,
        html: String,
    },
    /// Give the pending view `surface` (one the web engine made for a page that opened a window,
    /// `WebEvent::Opened`) to `tab`: from now on it is that tab's view, and the web engine sends
    /// what it reported while it was pending, under `tab`. Answers `Some(surface)` like
    /// `CreateView`. Not a load the engine starts: the page loads on its own, and its
    /// `Committed` marks the tab loading. `Err` when there is no such pending view (it was
    /// rejected, or its opener closed or crashed first).
    AdoptView {
        tab: TabId,
        surface: SurfaceId,
    },
    /// Destroy the pending view `surface` (a blocked pop-up, or one whose opener is gone). One
    /// that is not there any more is fine: the web engine drops the pending views of an opener
    /// that closes or crashes by itself.
    RejectView {
        surface: SurfaceId,
    },
    /// Open `url` in the app macOS chooses for its scheme (`mailto:` in Mail). The app does it
    /// (`emblem-sys-mac`, `NSWorkspace`); the web engine has nothing to do. `confirmed`: the
    /// person said **Open** to "Open <app> to handle this link?" (`DialogKind::External`); only
    /// then may a scheme other than `mailto:` and `tel:` open.
    OpenExternal {
        url: ExternalUrl,
        confirmed: bool,
    },
    /// Answer the page's dialog `id` (`WebEvent::Dialog`): the web engine calls the completion
    /// handler it kept, once. An id it no longer holds (answered already: the tab closed,
    /// crashed or navigated, or its view went) is fine and does nothing. **Visit anyway** on a
    /// certificate error (`Accept`) also lets that site's certificate through for the rest of
    /// the run, in the web engine too. The `Debug` of a password in `answer` is redacted.
    AnswerDialog {
        id: DialogId,
        answer: DialogAnswer,
    },
    /// Test worlds only (`tab.gestureForTest`): the web engine records a click on `tab`'s page
    /// now, in the pop-up ledger, as if the person had clicked.
    GestureForTest {
        tab: TabId,
    },
    /// Erase the WebKit data store `key`: its cookies, sign-ins and site data (a deleted space that
    /// was signed out of everything, a deleted profile's stores). The web engine does it once no
    /// view uses the store (WebKit refuses while one does) and tries again later when it cannot
    /// (S2 implements it). A key with no store does nothing; `StoreKey::World` is never erased.
    EraseStore {
        key: StoreKey,
    },
    /// Clear what sites keep in each of `stores` since `since` (0: ever), with or without a view on
    /// it (`data.clear`, #8): `cookies` is cookies and every kind of site data, `cache` the files
    /// kept to load pages faster. The stores stay, and so do their views. Answered once by
    /// `WebEvent::DataCleared` with `reply`, when all of it is gone.
    ClearData {
        stores: Vec<StoreKey>,
        cookies: bool,
        cache: bool,
        since: Millis,
        reply: ReplyId,
    },
    /// Make `profile` the current profile (`profile.switch`, `profile.new`): the app, which owns the
    /// stores, flushes the writer, opens that profile's file and hands the engine a state built from
    /// it (S3 implements it). The web engine has nothing to do.
    SwitchProfile {
        profile: ProfileId,
    },
    /// Delete `profile`: the app removes its folder (`Profiles/<id>`) and the engine's `EraseStore`
    /// takes its WebKit stores (S3 implements it). The web engine has nothing to do.
    DeleteProfile {
        profile: ProfileId,
    },
    /// Drop the web view of `tab`; with `snapshot`, keep a picture of the page for the tab row.
    DestroyView {
        tab: TabId,
        snapshot: bool,
    },
    /// Make the view of a sleeping `tab` again, from the state the web engine kept for it.
    RestoreView {
        tab: TabId,
    },
    Navigate {
        tab: TabId,
        url: SiteUrl,
    },
    Reload {
        tab: TabId,
    },
    Back {
        tab: TabId,
    },
    Forward {
        tab: TabId,
    },
    /// Compile and install the Shield rules: `json` is the WebKit content-blocker list and `hash`
    /// (the SHA-256 of that JSON, `shield::content_rules_hash`) names it, so a list with the same
    /// hash is not compiled twice. The rule list's identifier is `shield::rule_list_id(&hash)`
    /// (`emblem-shield-v1-<first 16 hex digits of the hash>`). The JSON is never `[]`: WebKit
    /// refuses a list with no rules, so the commands send `RemoveRules` instead.
    InstallRules {
        json: String,
        hash: [u8; 32],
    },
    /// Take the Shield rules off every page: the Shield is off, or there is nothing to block.
    /// Whatever list was installed before is removed; with none installed it does nothing.
    RemoveRules,
    /// Put the keyboard focus in the address field.
    FocusField,
    /// Run `script` in the page's isolated world; the answer is `WebEvent::EvalResult` with
    /// `reply`. `max_units` bounds the answer at its first copy out of the web engine: a string
    /// result longer than that many UTF-16 units (or any other result whose text is) is not copied
    /// and answers an error. The scripts cut their own answers below it (`page.text`, reading mode),
    /// so it is a backstop, never a page's ordinary answer.
    Eval {
        tab: TabId,
        script: String,
        reply: ReplyId,
        max_units: usize,
    },
    /// Run the isolated-world ARIA snapshot (`agent.snapshot`, ADR-009 Slice 1b) on `tab`'s main
    /// frame and tracked child frames (or a single named `frame`); the answer is
    /// `WebEvent::EvalResult` with `reply` carrying either a single-frame `AgentSnapshotOutput`
    /// JSON string or a multi-frame `{ main, frames }` JSON string.
    AgentSnapshot {
        tab: TabId,
        mode: crate::cmds::SnapshotMode,
        ref_id: Option<String>,
        frame: Option<String>,
        max_chars: usize,
        reply: ReplyId,
        max_units: usize,
    },
    /// Dispatch a ref-targeted action (`agent.act`, ADR-009 Slice 1c) in the isolated world on
    /// `tab`, followed by a post-action snapshot so the engine can return a one-line result +
    /// short diff via `WebEvent::EvalResult`.
    AgentAct {
        tab: TabId,
        ref_id: String,
        action: crate::cmds::AgentAction,
        value: Option<String>,
        keys: Option<String>,
        checked: Option<bool>,
        max_chars: usize,
        reply: ReplyId,
        max_units: usize,
    },
    /// Fill multiple form fields by ref (`agent.fillForm`, ADR-009 Slice 1e) in the isolated world
    /// on `tab`, followed by a post-action snapshot so the engine can return per-field results +
    /// short diff via `WebEvent::EvalResult`.
    AgentFillForm {
        tab: TabId,
        fields: Vec<(String, String)>,
        max_chars: usize,
        reply: ReplyId,
        max_units: usize,
    },
    /// Wait for a page condition (`agent.waitFor`, ADR-009 Slice 1e) in the isolated world on
    /// `tab` (`load|text|ref_visible|ref_gone|network_idle`), answering via `WebEvent::EvalResult`.
    AgentWaitFor {
        tab: TabId,
        condition: crate::cmds::AgentWaitCondition,
        value: Option<String>,
        timeout_ms: u64,
        reply: ReplyId,
        max_units: usize,
    },
    /// Search snapshot refs (`agent.findRefs`, ADR-009 Slice 1e) in the isolated world across main
    /// and child frames on `tab`, answering via `WebEvent::EvalResult`.
    AgentFindRefs {
        tab: TabId,
        query: String,
        max_results: usize,
        reply: ReplyId,
        max_units: usize,
    },
    /// Take a PNG screenshot of `tab` with host-drawn set-of-marks (`marks: true`) and/or cropped
    /// to a snapshot element ref (`ref_id`, ADR-009 Slice 1f), rendered in Rust on the PNG bytes
    /// (never injected into the DOM). Answers via `WebEvent::ScreenshotDone`.
    AgentScreenshot {
        tab: TabId,
        name: String,
        marks: bool,
        ref_id: Option<String>,
        reply: ReplyId,
    },
    /// Fetch request and/or response body for a captured network request (`agent.networkRequest`,
    /// Phase 2b; test worlds only via CDP `Network.getResponseBody` / `Network.getRequestPostData`
    /// on WebView2). Answers via `WebEvent::EvalResult` with JSON
    /// `{ request_body?, response_body?, truncated }`.
    AgentNetworkBody {
        tab: TabId,
        request_id: String,
        body: crate::cmds::AgentNetworkBodyKind,
        max_bytes: usize,
        reply: ReplyId,
    },
    /// Install, drain, or remove the opt-in page-world diagnostic shim (`agent.enableShim`, Phase
    /// 2d, macOS WebKit test worlds only; off by default per tab). Evaluates `script` in the page
    /// world and answers via `WebEvent::EvalResult`.
    AgentPageShim {
        tab: TabId,
        enabled: bool,
        script: String,
        reply: ReplyId,
        max_units: usize,
    },
    /// Inspect cookies (`WKHTTPCookieStore` / CDP `Network.getCookies`), `localStorage`,
    /// `sessionStorage`, or IndexedDB database names (`agent.storage`, Phase 2e, test worlds
    /// only). Answers via `WebEvent::EvalResult` with JSON `AgentStorageOutput` (redacted in the
    /// engine before delivery).
    AgentStorage {
        tab: TabId,
        kind: crate::cmds::AgentStorageKind,
        key: Option<String>,
        script: String,
        reply: ReplyId,
        max_units: usize,
    },
    /// Search the page of `tab` for `query` in the isolated world (find on page, `page.find`)
    /// and answer `WebEvent::FindResult` with `reply`: which match is current, how many there
    /// are, and whether the script stopped at a limit. The query is matched as plain text, never
    /// as a pattern; `case` makes the case count and `word` wants whole words. `step` says where
    /// the current match is: `Start` the first at or after the viewport, `Next` and `Prev` the one
    /// after or before the one the page kept (round the ends). The matches are highlighted and
    /// the current one is scrolled into view. The page keeps the search for `Next` and `Prev`
    /// until it navigates or `FindEnd`.
    ///
    /// R4: `query` is a `FindQuery`, whose `Debug` shows nothing, and the effect is never stored.
    Find {
        tab: TabId,
        query: FindQuery,
        case: bool,
        word: bool,
        step: FindStep,
        reply: ReplyId,
    },
    /// Take the highlights of a search off the page of `tab` and forget the search
    /// (`page.findEnd`). A page with none does nothing; no answer.
    FindEnd {
        tab: TabId,
    },
    /// Write a picture of the page to the file `name` and answer `WebEvent::ScreenshotDone` with
    /// `reply`. `name` is a file name only (`page.screenshot` checks it: 1 to 64 of
    /// `[A-Za-z0-9._-]`, ending in `.png`, not starting with a dot), never a path. The web engine
    /// writes it to `<world folder>/screenshots/<name>`: it creates the folder if it is not
    /// there, refuses symlinks/reparse points (`O_NOFOLLOW` on macOS, `symlink_metadata` + unique
    /// temp file + atomic rename on Windows), and writes only a regular file (it replaces one
    /// that is there, and refuses anything else). So a script can
    /// never make the browser write outside that folder, whatever it sends. The script socket's
    /// client (`emblem-bench`) copies the file where the person asked.
    Screenshot {
        tab: TabId,
        name: String,
        reply: ReplyId,
    },
    /// Test worlds only: kill the page's content process (`tab.crashForTest`).
    KillContentForTest {
        tab: TabId,
    },
    /// Test worlds only: resize the browser window's content to `width` × `height` points
    /// (`window.resizeForTest`). The app does it; the web engine has nothing to do.
    ResizeWindowForTest {
        width: u32,
        height: u32,
    },
    /// After `after_ms` milliseconds the app delivers `WebEvent::TimerFired { reply }` to the
    /// engine, which resolves the pending `Wait::Timer` reply.
    Timer {
        after_ms: u64,
        reply: ReplyId,
    },
    /// Fetch the icon of the site `key` from `url` (R2: through `emblem-net`, purpose `Favicon`,
    /// which refuses any URL that is not in `declared`: the links the page declared, and its own
    /// `/favicon.ico`). The app does it, off the main thread, and answers
    /// `WebEvent::IconFetched { key, png }` (`png: None` when nothing usable came). Only for a tab
    /// that is not private, and only for a site the state has no icon for (`tab.webEvent`).
    FetchIcon {
        key: IconKey,
        url: SiteUrl,
        declared: Vec<SiteUrl>,
    },
    /// The downloads page came on screen (`on`) or left it. While on, and while a download
    /// runs, the web engine reads the progress of each running download twice a second and sends
    /// `WebEvent::DownloadProgress` when it changed; off, it sends only started, finished and
    /// failed, and no timer runs (idle CPU stays at 0). The engine sends it itself, after a call
    /// that changed whether the selected tab is the downloads page.
    WatchDownloads {
        on: bool,
    },
    /// Test worlds only (`download.startForTest`): `tab`'s view downloads `url`
    /// (`startDownloadUsingRequest`), as if a page had asked.
    StartDownload {
        tab: TabId,
        url: SiteUrl,
    },
    /// Pause the running download `id`: the web engine cancels it and keeps its resume data in
    /// memory. No resume data: `WebEvent::DownloadFailed {resumable: false}`.
    PauseDownload {
        id: DownloadId,
    },
    /// Go on with the download `id` from its resume data, in its tab's view, or in a hidden view
    /// on the same data store when the tab is gone. No resume data:
    /// `WebEvent::DownloadFailed {resumable: false}`.
    ResumeDownload {
        id: DownloadId,
    },
    /// Stop the download `id` for good and drop its resume data. One that is over does nothing.
    CancelDownload {
        id: DownloadId,
    },
    /// Show the web engine's own question about the held download `id` in `tab`, which is on screen
    /// (WebView2: Edge's download panel, with SmartScreen's warning and its Keep). The answer is
    /// given there, never by Emblem. When it can't be shown, `WebEvent::DownloadHeld {tab: None}`
    /// follows. The Mac never holds a file: nothing.
    AskToKeep {
        id: DownloadId,
        tab: TabId,
    },
    /// Show the file at `path` in the Finder (the app does it, `emblem-sys-mac`).
    RevealInFinder {
        path: String,
    },
    /// Show the page of `tab` at `permille` thousandths of its size (1000 is actual size): page
    /// zoom (`WKWebView.pageZoom`). A tab with no view does nothing (the level is given again when its
    /// next page commits).
    SetPageZoom {
        tab: TabId,
        permille: u16,
    },
    /// Put `text` on the clipboard, replacing what was there (Copy Address, Copy Clean Link). The
    /// app does it (GPUI's clipboard); the web engine has nothing to do, and a test world does not
    /// touch the person's clipboard (R9), as it does not open Mail.
    CopyText {
        text: ClipText,
    },
    /// What to hide on the pages of `host` (the Curtain): `css` is the whole sheet for it
    /// (`curtain::css_of`, one `SEL{display:none!important}` per rule), or empty for nothing. It
    /// replaces what the web engine had for that scope.
    ///
    /// `tab: None` is the person's own rules for the host: they apply to every tab, private ones
    /// included, now (a live page takes the new sheet without a reload) and on every later page on
    /// that host. `tab: Some(t)` is what a private or bench tab hid for itself (never written):
    /// it applies to that tab's pages on `host` only, and an empty `css` forgets it (the tab
    /// closed). A tab's sheet is the person's sheet and the tab's own together.
    ///
    /// The web engine puts the sheet of the host a tab is on (or is going to: its main-frame
    /// navigation decides) on that tab's page before the page paints, and takes it off when the tab
    /// goes to a host with no rules. A tab on a host with no rules carries nothing. The engine
    /// sends one for each host with rules (`curtain.sync`) before the first page of a run loads.
    SetHidden {
        tab: Option<TabId>,
        host: String,
        css: String,
    },
    /// Start the element picker in `tab`'s page (`curtain.pick`): a script in the isolated world
    /// outlines the element under the pointer and reports a click as `WebEvent::Picked` (or an Esc,
    /// or an element it cannot name, as `WebEvent::PickEnded`), carrying `token`, which is the
    /// pick's reply. It installs nothing else in the page and takes itself away when it ends. A
    /// picker already there is replaced. `Err` when the tab has no view or the script cannot run.
    StartPick {
        tab: TabId,
        token: ReplyId,
    },
    /// Take the picker out of `tab`'s page (the pick ended by a timeout or a second ⇧⌘H): its
    /// overlay and listeners go. A page with none does nothing; no answer.
    EndPick {
        tab: TabId,
    },
    /// Float, or put back, a video of `tab`'s page (picture in picture: `pip.toggle`, ⇧⌘P, and the
    /// engine's own `float_on_leave`). A script of the isolated world, run once for this request
    /// (nothing is installed at document start) and answered with `WebEvent::PipResult` carrying
    /// `reply`: one of five words, `PipAnswer`. It looks at the first 200 `<video>`s of the main
    /// frame, picks the largest one that is playing, and asks WebKit to float it. If a video floats
    /// already it puts that one back (`stopped`), unless `only_start`: then it never stops
    /// anything. After a `started` it leaves one listener on the video, which reports
    /// `WebEvent::PipChanged {active: false}` when the video leaves picture in picture (not for an
    /// event a page dispatched while the document still says the video floats). A video with no box
    /// (`display: none`, zero size) is never chosen.
    /// `Err` when the tab has no view (or only a reading view).
    PictureInPicture {
        tab: TabId,
        only_start: bool,
        reply: ReplyId,
    },
    /// Ask `tab`'s page, every frame of it, whether it has text typed and not sent and whether it
    /// floats a video, now that it left the screen (#114). One script in a world the page cannot
    /// see, run once; answered with `WebEvent::LiveWork` carrying `ask`. A page that does not answer
    /// stays held. Only sent to a web engine with `Capabilities::live_work`.
    AskLiveWork {
        tab: TabId,
        ask: ReplyId,
    },
    /// Fetch the update feed `url` and its signature `sig_url` (R2: the app does it through
    /// `emblem-net` under `Purpose::Update`, which allows only `https` on the feed host the
    /// blueprint names, and nothing else), off the main thread, and answer
    /// `WebEvent::UpdateFeed { reply, feed, sig }` (the two files as text, at most 64 KiB and 1 KiB)
    /// or `WebEvent::UpdateFailed { reply, why }`. Both are always answered, and the engine's own
    /// timer on the same `reply` ends a wait the app never answers.
    UpdateFetchFeed {
        reply: ReplyId,
        url: SiteUrl,
        sig_url: SiteUrl,
    },
    /// Download the archive `offer` names, verify it (SHA-256 against the signed feed, then its own
    /// signature), unpack it once as a dry run and stage it for the next launch
    /// (`emblem_sys_mac::staged`), and answer `WebEvent::UpdateStaged { reply, build }` or
    /// `WebEvent::UpdateFailed { reply, why }`. The archive goes to a file as it arrives, never held
    /// whole in memory, and is deleted on any failure. `auto`: no click asked for it
    /// (`auto_update`), so a build that was tried before is not fetched again.
    UpdateStage {
        reply: ReplyId,
        offer: Box<Offer>,
        auto: bool,
    },
    /// Print the page of `tab` (`page.print`, ⌘P): the web engine runs WebKit's print operation as
    /// a sheet on the window (never a blocking modal). No answer: the sheet is the person's.
    /// `Err` when the tab has no view.
    Print {
        tab: TabId,
    },
    /// Ask the person where to save the page of `tab` as `kind` (`page.exportPdf`,
    /// `page.savePage` without a path). The app does it: a save panel as a sheet, in the Downloads
    /// folder, with `name` (`page_tools::suggested_file_name`) and only the kind's extension; on
    /// OK it runs the same command with the chosen `path`. A test world shows no panel and saves to
    /// `<world folder>/saved/<name>` (R9). The web engine has nothing to do.
    ChooseSavePath {
        tab: TabId,
        kind: SaveKind,
        name: String,
    },
    /// Write the page of `tab` as `kind` to `path` (absolute, the kind's extension, checked by the
    /// command) and answer `WebEvent::PageSaved` with `reply`: the bytes written, or why not (never
    /// the path in the reason). The web engine writes atomically (a temporary file in the same
    /// folder, then a rename; `O_NOFOLLOW`).
    SavePage {
        tab: TabId,
        kind: SaveKind,
        path: String,
        reply: ReplyId,
    },
    /// An agent asks to use this profile (`agent.requestSession` on the real profile, ADR-010
    /// decision 3): the app asks the person in Emblem's own window and answers
    /// `WebEvent::AgentSessionDecided { reply, approved }`. A `Timer` on the same reply denies it
    /// if nobody answers. `client`, `version` and `mode` are what the agent said; `peer` is who the
    /// app's script router saw on the socket (`{pid, path, signing}`, never the client's word), or
    /// `None` where the platform cannot tell. The web engine has nothing to do.
    AskAgentSession {
        reply: ReplyId,
        client: String,
        version: String,
        mode: crate::agent_access::AgentMode,
        peer: Option<serde_json::Value>,
    },
    /// An agent session asks for `level` on `origin` (`agent.requestOrigin`, ADR-010 decision 4):
    /// the app shows the grant prompt in Emblem's own window ("<client> wants to act on <origin>",
    /// with the title of tab `tab`) and answers `WebEvent::AgentOriginDecided { reply, allowed }`.
    /// A `Timer` on the same reply denies it if nobody answers; the session's end denies it too
    /// (`Engine::end_agent_session`). The web engine has nothing to do.
    AskAgentOrigin {
        reply: ReplyId,
        session: u64,
        tab: TabId,
        origin: emblem_primitives::WebOrigin,
        level: crate::agent_access::OriginLevel,
        title: String,
    },
    /// Read what the elements `refs` are in `tab`'s page (ADR-010 decision 5, MCP 3e-i): the
    /// engine's own step before a held agent call. The web engine runs `cmds::agent_facts_script`
    /// in the isolated world of the frame that holds the refs (the main frame, or child frame
    /// `f<M>` when every ref is `f<M>:…`; an unknown frame answers `FRAME_NOT_FOUND_MESSAGE`) and
    /// answers `WebEvent::EvalResult` with `reply`. It reads, never changes, the page, and never a
    /// field's value. `max_units` bounds the answer as for `Eval`.
    AgentElementFacts {
        tab: TabId,
        refs: Vec<String>,
        reply: ReplyId,
        max_units: usize,
    },
    /// The person pressed Stop (or the session ended another way) while the `AgentAct` or
    /// `AgentFillForm` of `reply` was still working in `tab`: do nothing more for it. Nothing is
    /// answered; the engine tells the caller itself.
    AgentCancel {
        tab: TabId,
        reply: ReplyId,
    },
    /// An agent session's call is consequential (ADR-010 decision 5, MCP 3e-i) and held: the app
    /// shows the confirmation bar in Emblem's own window ("“<client>” wants to submit a form on
    /// https://shop.example", the element and the tab of `tab`, titled `title`) and answers
    /// `WebEvent::AgentConfirmDecided { reply, allowed }`. A `Timer` on the same reply declines
    /// it if nobody answers; the session's end declines it too (`Engine::end_agent_session`). One
    /// answer covers this one call. `ask` holds no typed value and no raw address. The web engine
    /// has nothing to do.
    AskAgentConfirm {
        reply: ReplyId,
        session: u64,
        tab: Option<TabId>,
        title: String,
        ask: emblem_domain::consequence::ConfirmAsk,
    },
    /// The person allowed a held call on a high-risk site (ADR-010 decision 5, MCP 3e-ii): the
    /// app asks its authenticator (the vault's: Touch ID or the Mac's password; a test world's
    /// `EMBLEM_TEST_AUTH`) with the reason `ask.auth_reason(<client of session>)`, and its own
    /// callback answers `WebEvent::AgentConfirmProved { reply, proof }`. A `Timer` on the same
    /// reply declines it if no answer comes; the session's end answers it too. The web engine has
    /// nothing to do.
    ProveAgentConfirm {
        reply: ReplyId,
        session: u64,
        ask: emblem_domain::consequence::ConfirmAsk,
    },
    /// Open the browser window `id` (#29; the state has it already), at `frame`, or beside the window
    /// it came from. The app's: the web engine has nothing to do.
    OpenWindow {
        id: emblem_primitives::WindowId,
        frame: Option<emblem_domain::WindowFrame>,
    },
    /// The browser window `id` is gone from the state: close it. The app's.
    CloseWindow {
        id: emblem_primitives::WindowId,
    },
    /// Bring the browser window `id` to the front of the others. The app's.
    FocusWindow {
        id: emblem_primitives::WindowId,
    },
    /// Show the share picker for `url` (`page.share`): the app does it (`emblem_sys_mac::share`),
    /// anchored near the page's top-right corner; a test world shows nothing and logs (R9). The web
    /// engine has nothing to do.
    Share {
        url: SiteUrl,
    },
    /// Open `panel` of the Web Inspector for `tab`'s page (`page.inspect`, flag `web_inspector`).
    /// The web engine uses WebKit's private inspector (each selector asked first) and turns on
    /// developer extras for that one view only, just before; never for a private tab. `Err` when
    /// the tab has no view or the inspector is not there.
    Inspect {
        tab: TabId,
        panel: InspectPanel,
    },
    /// Stop the load of `tab` (`tab.stop`). The web engine makes sure the load ends with
    /// `WebEvent::LoadFinished` (the engine must never be left loading). A tab with no view does
    /// nothing.
    StopLoading {
        tab: TabId,
    },
    /// Reload the page of `tab` from its origin, past the caches (`tab.reload {fromOrigin}`). A load
    /// like `Reload`: the engine marks the tab loading and `WebEvent::LoadFinished` ends it.
    ReloadFromOrigin {
        tab: TabId,
    },
    /// Pause every audio and video of `tab`'s page (`tab.stopSound`, ⇧⌘M; a pause, not a mute). No
    /// answer. A tab with no view does nothing.
    PauseMedia {
        tab: TabId,
    },
    /// Whether `tab`'s page is heard (`tab.mute`, #6): muted, it plays on in silence. Only the
    /// page's sound: its microphone is not touched. The engine sends it again for every new view of
    /// a muted tab. No answer. A tab with no view does nothing. Only sent to a web engine with
    /// `Capabilities::mute`.
    SetMuted {
        tab: TabId,
        muted: bool,
    },
    /// End what `tab`'s page captures now: the camera, the microphone and a shared screen
    /// (`tab.stopCapture`, #80). The page sees its tracks end; `WebEvent::InUse` follows. A tab with
    /// no view does nothing.
    StopCapture {
        tab: TabId,
    },
    /// The flag `web_inspector` went off (P3e F1, PT-4): the web engine closes every inspector it
    /// opened and turns developer extras off for every view, so no page's menu keeps "Inspect
    /// Element" (R6). Sent by the engine itself, after the call that turned the flag off.
    InspectorOff,
    // ---- Passwords (P4). No field holds a secret: only ids, sites and usernames. Every `Vault*`
    // effect is the app's (`apps/emblem` `vault::effects::run`), the web engine answers `Ok(None)`;
    // `SetFormsEnabled` is the web engine's.
    /// Load the saved sign-ins' metadata; answered by the internal `vault.indexLoaded`.
    VaultLoadIndex,
    /// Fill the sign-in `login` into `tab`'s page on `site` (`name_only`: the username alone, a
    /// first step).
    VaultFill {
        tab: TabId,
        site: Site,
        login: LoginId,
        name_only: bool,
    },
    /// Ask `tab`'s page whether a password box is still there (`WebEvent::SignInChecked`).
    VaultCheckSignIn {
        tab: TabId,
        hold: HoldId,
    },
    /// Compare the held password with the saved one, off-screen; answered by `vault.compared`.
    VaultCompare {
        hold: HoldId,
        login: LoginId,
    },
    /// Save the secret `secret` for `user` on `site` (`replace`: the saved sign-in it updates).
    VaultSave {
        secret: SecretRef,
        site: Site,
        user: Username,
        replace: Option<LoginId>,
    },
    /// Forget a page-sent password.
    VaultDropHold {
        hold: HoldId,
    },
    /// Forget a password typed in the Passwords page.
    VaultDropPad {
        pad: PadId,
    },
    /// Show `login`'s password on the Passwords page, after Touch ID, for `REVEAL_MS`.
    VaultReveal {
        login: LoginId,
    },
    /// Copy `login`'s password, after Touch ID, and clear it after `clear_after_ms`.
    VaultCopyPassword {
        login: LoginId,
        clear_after_ms: u64,
    },
    /// Change `login`'s site and username, and its password when `secret` is `Some`.
    VaultEdit {
        login: LoginId,
        site: Site,
        user: Username,
        secret: Option<SecretRef>,
    },
    /// Delete these saved sign-ins.
    VaultDelete {
        logins: Vec<LoginId>,
    },
    /// Import from `source`; answered by `vault.imported`.
    VaultImport {
        source: ImportSource,
    },
    /// Offer to move the imported CSV file to the Trash.
    VaultTrashFile,
    /// The `passwords` flag changed: the web engine installs the forms script (and its handler) in
    /// new views when `on`, and removes the handler from every live view when not.
    SetFormsEnabled {
        on: bool,
    },
}
