//! The ports: traits the engine calls and an outer crate implements. `WebEngine` is the page
//! side (`emblem-web-wk` on macOS, `FakeWeb` in the testkit); `Host` is the app side (the
//! profile writer, the script socket). `WebEvent` is what the web engine sends back. The vault's
//! ports (`VaultStore`, `Authenticator`, `SecretBoard`, P4) are the app's: the engine never calls
//! them.
//!
//! Traits only: nothing here does I/O.

use emblem_domain::update::UpdateFailure;
use emblem_domain::vault::{FieldKind, PageRect, Site};
use emblem_domain::{
    DialogKind, ExternalUrl, FindStatus, IconKey, IconLink, InUse, LoadFailure, Png,
};
use emblem_primitives::{
    DialogId, DownloadId, ErrorCode, HoldId, ReplyId, Secret, SiteUrl, SurfaceId, TabId, Username,
};
use emblem_store::{Persisted, Record};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::effects::Effect;
use crate::error::EngineError;

/// Which web engine backs this browser instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    /// Apple WebKit (`WKWebView`, macOS).
    WebKit,
    /// Microsoft Edge WebView2 (Windows).
    WebView2,
    /// WPE WebKit (Linux, future).
    Wpe,
    /// In-memory fake engine (`emblem-testkit`).
    Fake,
    /// Engine did not declare its kind (default).
    #[default]
    Unknown,
}

/// What the web engine on this machine can do. A command whose `available` needs one checks the
/// flag; the app fills it in at start. All `false` by default, so an engine that says nothing
/// promises nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// Which web engine implements this port.
    pub engine: EngineKind,
    /// Content-blocker rule lists (Shield).
    pub content_rules: bool,
    /// User scripts that run at document start.
    pub user_scripts_at_start: bool,
    /// A separate script world, so a page cannot see what the engine runs.
    pub isolated_world: bool,
    /// The page's own back-forward and scroll state can be saved and restored.
    pub session_state: bool,
    /// The content process can be killed on request (`tab.crashForTest`).
    pub kill_for_test: bool,
    /// A page can be given a user style sheet for its host (the Curtain's way of hiding: WebKit's
    /// SPI, `curtain.pick`). Without it nothing can be hidden.
    pub host_style_sheets: bool,
    /// A page's video can be floated (picture in picture: WebKit's SPI that lets a view's pages
    /// use it, found with `respondsToSelector`). Without it `pip.toggle` is `Unavailable` and
    /// `float_on_leave` starts nothing.
    pub pip: bool,
    /// The Web Inspector can be opened (P3e: WebKit's private `_inspector`, found with
    /// `respondsToSelector`). Without it `page.inspect` is `Unavailable`. Off by default.
    pub inspector: bool,
    /// The forms script can run in a content world of its own with its own message handler (P4:
    /// passwords). Without it `vault.fill` is `Unavailable`.
    pub sign_in_forms: bool,
    /// Passkeys (P4b). Always `false` in P4.
    pub passkeys: bool,
    /// Isolated-world structured ARIA/DOM snapshot with stable refs (`agent.snapshot`, ADR-009).
    pub agent_snapshot: bool,
    /// Multi-frame snapshot traversal (`WKFrameInfo` on macOS, OOPIF CDP sessions on Windows).
    pub agent_frames: bool,
    /// Trusted input events (`isTrusted:true`) for `agent.act` (CDP `Input.*` on Windows; macOS
    /// pending the Slice 1d native-input spike).
    pub agent_trusted_input: bool,
    /// Isolated-world synthetic JS input fallback (`isTrusted:false`) for `agent.act`.
    pub agent_js_input: bool,
    /// Host-drawn set-of-marks overlays rendered in Rust on screenshot PNGs, never in the DOM.
    pub agent_screenshot_marks: bool,
    /// Native subresource network headers and bodies (Phase 2: WebView2 CDP; unavailable via
    /// public WKWebView API on macOS).
    pub agent_network_bodies: bool,
    /// Native console message capture without a page-world shim (Phase 2: WebView2 CDP;
    /// unavailable via public WKWebView API on macOS).
    pub agent_console_native: bool,
    /// The web engine says what a page is in the middle of (#114): it sends `WebEvent::Sound` and
    /// `WebEvent::Capturing`, and answers `Effect::AskLiveWork`. Without it no page is asked and
    /// the sleeper goes by time alone, as before.
    pub live_work: bool,
    /// A page can be silenced while it plays (`Effect::SetMuted`, #6: WebKit's SPI, found with
    /// `respondsToSelector`). Without it `tab.mute` is `Unavailable`.
    pub mute: bool,
    /// Cookies, site data and the cache of a store can be cleared (`Effect::ClearData`, #8). Without
    /// it `data.clear` is `Unavailable` and the window offers to clear the history only.
    pub clear_data: bool,
}

/// Why a vault port refused (P4). Its `Debug` shows no user data: an `OSStatus` at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultError {
    NotFound,
    /// The person said no (Touch ID, a keychain prompt).
    Denied,
    /// A quiet read would have shown a prompt.
    WouldPrompt,
    /// No keychain, no authenticator, or not built yet.
    Unavailable,
    /// An add-only save found a sign-in saved already for that site and username: nothing was
    /// written (V-M4).
    Duplicate,
    /// Another `OSStatus`.
    Os(i32),
}

/// One saved sign-in as the store lists it: never its password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptItem {
    pub site: Site,
    pub user: Username,
    pub last_used_s: Option<u64>,
}

/// How a save writes (V-M4). A save never overwrites by accident: only an explicit replace of a
/// login the person knows (the "Update password?" prompt, an edit of that login) may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    /// A new sign-in only: one saved already for (site, username) is `VaultError::Duplicate`, and
    /// is left exactly as it was (Add, a prompt with no login to update, every import row).
    AddOnly,
    /// The explicit update of a known login: its password is replaced (added if it went meanwhile).
    Replace,
}

/// Where passwords are kept (P4): the login keychain, a test world's file keychain, or memory. The
/// app and the testkit implement it; the engine never calls it.
pub trait VaultStore: Send + Sync {
    fn list(&self) -> Result<Vec<KeptItem>, VaultError>;
    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError>;
    /// Never shows a prompt: `WouldPrompt` instead.
    fn read_quiet(&self, site: &Site, user: &Username) -> Result<Secret, VaultError>;
    /// Writes the password for (`site`, `user`) as `mode` says: `AddOnly` never touches a saved
    /// one (`Duplicate`); `Replace` updates it (or adds it). `last_used_s: None` keeps a saved
    /// one's last-used time.
    fn save(
        &self,
        site: &Site,
        user: &Username,
        secret: &Secret,
        last_used_s: Option<u64>,
        mode: SaveMode,
    ) -> Result<(), VaultError>;
    fn touch(&self, site: &Site, user: &Username, at_s: u64) -> Result<(), VaultError>;
    fn delete(&self, site: &Site, user: &Username) -> Result<(), VaultError>;
}

/// What the authenticator answered (P4, MCP 3e-ii): the person proved it is them, did not
/// (cancelled, or failed), or the Mac can't ask (no Touch ID and no login password,
/// LocalAuthentication missing, Windows until Windows Hello).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Proof {
    Allowed,
    Denied,
    NotPossible,
}

/// Touch ID or the Mac's password (P4). `authenticate`'s `done` gets the answer; `prove`'s gets
/// whether the person proved it is them (the vault's question: anything but `Allowed` is no).
pub trait Authenticator: Send + Sync {
    fn authenticate(&self, reason: &str, done: Box<dyn FnOnce(Proof) + Send>);

    fn prove(&self, reason: &str, done: Box<dyn FnOnce(bool) + Send>) {
        self.authenticate(reason, Box::new(move |p| done(p == Proof::Allowed)));
    }
}

/// The clipboard a copied password goes to (P4).
pub trait SecretBoard: Send {
    /// Puts `s` (concealed, transient, this Mac only) and answers the new change count.
    fn put(&mut self, s: &Secret) -> Result<i64, VaultError>;
    fn change_count(&self) -> i64;
    /// Clears the board if its change count is still `count`; answers whether it did.
    fn clear_if_unchanged(&mut self, count: i64) -> bool;
}

/// What a page answered a picture-in-picture request: one of five fixed words, never anything
/// else (a page never gets to put its own text here; `from_word` turns every other string, the
/// answer of a script that went wrong, into `Error`). The script answers with the word itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum PipAnswer {
    /// The largest playing video of the page floats now.
    #[serde(rename = "started")]
    Started,
    /// The video that floated went back into the page.
    #[serde(rename = "stopped")]
    Stopped,
    /// There was no playing video to float (and nothing floated).
    #[serde(rename = "none")]
    NoVideo,
    /// The page or WebKit refused the request (no user activation, a video that may not float).
    #[serde(rename = "denied")]
    Denied,
    /// The script threw, could not run, or said something that is not one of the five words.
    #[serde(rename = "error")]
    Error,
}

impl PipAnswer {
    /// The answer `word` is: one of `started`, `stopped`, `none`, `denied`, `error`; any other
    /// string (another case, a trailing space, text from a page) is `Error`.
    pub fn from_word(word: &str) -> PipAnswer {
        match word {
            "started" => PipAnswer::Started,
            "stopped" => PipAnswer::Stopped,
            "none" => PipAnswer::NoVideo,
            "denied" => PipAnswer::Denied,
            _ => PipAnswer::Error,
        }
    }

    /// The word of this answer, as the script says it and the wire spells it.
    pub fn word(self) -> &'static str {
        match self {
            PipAnswer::Started => "started",
            PipAnswer::Stopped => "stopped",
            PipAnswer::NoVideo => "none",
            PipAnswer::Denied => "denied",
            PipAnswer::Error => "error",
        }
    }
}

/// Why an element pick ended without a choice (`WebEvent::PickEnded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PickEnd {
    /// The person pressed Esc.
    Cancelled,
    /// The person clicked an element that has no selector Emblem can use that matches that element
    /// and nothing else (the picker never answers with a broad one).
    NoSelector,
    /// The picker could not start in the page, or its answer was not one the web engine could
    /// take (too long, not the right shape).
    Failed,
}

/// The web engine refused or failed an effect. Its code is always `ErrorCode::WebEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebError {
    /// For developers and logs.
    pub message: String,
    /// An `AdoptView` of a pending view whose own page closed it (`window.close()`) before the
    /// engine adopted it. Not a failure: the engine closes the tab it opened for it instead of
    /// giving that tab a fresh view.
    pub closed_by_page: bool,
}

impl WebError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            closed_by_page: false,
        }
    }

    /// The refusal of an `AdoptView` whose pending view its page closed (see `closed_by_page`).
    pub fn closed_by_page(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            closed_by_page: true,
        }
    }

    pub fn code(&self) -> ErrorCode {
        ErrorCode::WebEngine
    }
}

impl std::fmt::Display for WebError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "web engine: {}", self.message)
    }
}

impl std::error::Error for WebError {}

/// The page side of the browser.
pub trait WebEngine {
    fn capabilities(&self) -> Capabilities;

    /// Runs one effect. `CreateView`, `RestoreView` and `AdoptView` answer with the surface of
    /// the view they made (or adopted) (the engine puts it in the tab with `Event::TabLife`); every other effect answers
    /// `None`. An effect the engine cannot run is a `WebError`, never a panic.
    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError>;

    /// Does the web engine itself say that the page of `tab` floats a video right now (picture in
    /// picture)? The native view's own state, read without a script and without a page event: a page
    /// can swallow or forge the events that tell the engine (`WebEvent::PipChanged`), and can float a
    /// video with its own controls, so the engine asks this before the sleeper runs
    /// (`lifecycle::due_if_nothing_floated`, only then: no timer, no polling) and trusts it over
    /// `Tab::pip`. `None` when it cannot say (the tab has no view, a reading view, a web engine
    /// without the SPI): the flag as the state has it stands. The default is `None`.
    fn pip_active(&self, _tab: TabId) -> Option<bool> {
        None
    }

    /// The next download id to hand out; called after a profile's state is installed. Default: ignored.
    fn seed_download_ids(&mut self, _next: u64) {}
}

/// The time a command may spend on work that the page, not the person, decides the size of: reading
/// mode's extraction of a hostile page. The layers below the app read no clock, so the app supplies
/// one backed by a monotonic `Instant`: `start(limit_ms)` gives a `Budget` that is spent `limit_ms`
/// after it was made. An engine with none (`Engine::with_stopwatch` not called) gives such work no
/// time limit, only its size caps.
pub trait Stopwatch: std::fmt::Debug + Send + Sync {
    fn start(&self, limit_ms: u64) -> Box<dyn emblem_domain::reader::Budget>;
}

/// The app side of the browser.
pub trait Host {
    /// Hands a record to the profile writer. `Persisted` can only be built from an event that
    /// may reach the disk (R4), so nothing private gets here.
    fn persist(&mut self, p: Persisted<Record>);

    /// Resolves a `Pending` reply: the script socket answers its caller, a wait ends.
    fn reply(&mut self, id: ReplyId, v: Result<serde_json::Value, EngineError>);

    /// Hands a line of the agent activity log to the app, which appends it to the profile's
    /// `agent-activity.jsonl` (ADR-010 decision 8). Only the engine's `audit` makes one: a record of
    /// a session the person approved, with nothing private in it. A host that keeps no log drops
    /// it.
    fn activity(&mut self, _record: emblem_domain::agent_activity::ActivityRecord) {}
}

/// Something that happened outside the engine, sent to it by the web engine (and, for
/// `TimerFired`, by the app). The engine routes each one to the internal command `tab.webEvent`,
/// so it is also that command's params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum WebEvent {
    /// The tab committed a page at `url`.
    Committed { tab: TabId, url: SiteUrl },
    /// The page's title changed.
    Title { tab: TabId, title: String },
    /// The page finished loading.
    LoadFinished { tab: TabId },
    /// The content process of the tab died.
    ContentCrashed { tab: TabId },
    /// The main frame's load in the tab failed before it became a page (a name that does not
    /// resolve, a server that refuses or does not answer, no network): the view still shows the
    /// page it had. `why` is one of a fixed set, never the web engine's or the page's text; `url`
    /// is the address that failed, when the web engine could read it. Not sent for a load that
    /// was cancelled (a newer navigation, Stop), one a download took over, a certificate the
    /// system does not trust (that is a `Dialog`), or a reading view's. `LoadFinished` follows, as
    /// for every load that ends.
    LoadFailed {
        tab: TabId,
        url: Option<SiteUrl>,
        why: LoadFailure,
    },
    /// The answer to an `Effect::Eval`: the result as text, or the page's error text.
    EvalResult {
        reply: ReplyId,
        value: Result<String, String>,
    },
    /// A console or browser log entry captured on `tab` (Phase 2b/2d, test worlds only).
    AgentConsole {
        tab: TabId,
        entry: crate::cmds::ConsoleEntry,
    },
    /// A network request/response lifecycle update captured on `tab` (Phase 2b/2c/2d, test worlds
    /// only).
    AgentNetwork {
        tab: TabId,
        entry: Box<crate::cmds::NetworkEntry>,
    },
    /// The answer to an `Effect::Screenshot`.
    ScreenshotDone { reply: ReplyId, ok: bool },
    /// The answer to an `Effect::SavePage`: the bytes written, or why not (never the path).
    PageSaved {
        reply: ReplyId,
        value: Result<u64, String>,
    },
    /// The answer to an `Effect::ClearData`: everything asked is gone from every store, or why not
    /// (what could be cleared is).
    DataCleared {
        reply: ReplyId,
        value: Result<(), String>,
    },
    /// The answer to an `Effect::Find`: the page's `FindStatus`, or the page's error text (the
    /// text never has the query in it). R4: nothing of a search is in any other event.
    FindResult {
        reply: ReplyId,
        value: Result<FindStatus, String>,
    },
    /// The person's answer to an `Effect::AskAgentSession` (ADR-010 decision 3), from the app:
    /// `Some(mode)` approved it, in that mode (it may be weaker than the agent asked; never
    /// stronger: the engine keeps the weaker of the two), `None` denied it. An answer for a reply
    /// that is not waiting (unknown, answered, timed out) does nothing. `once`: the person chose
    /// **Allow once** (the answer says so; the app's script router ends the session after its first
    /// completed tool call).
    ///
    /// `spaces` (MCP 3d-ii): the person's own spaces the person turned on in the sheet's
    /// "Spaces:" row, which the session may use besides the profile's Agent Space (always in its
    /// scope; the engine makes it at the first approval). None by default. An id that is no space
    /// of the profile, or is the Agent Space, adds nothing.
    AgentSessionDecided {
        reply: ReplyId,
        approved: Option<crate::agent_access::AgentMode>,
        #[serde(default)]
        once: bool,
        /// The person chose **Full access** (ADR-015). The engine gives it only while Settings
        /// allows it, to a session that lasts and may act.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        full: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        spaces: Vec<emblem_primitives::SpaceId>,
    },
    /// The person's answer to an `Effect::AskAgentOrigin` (ADR-010 decision 4), from the app's
    /// grant prompt: `allowed` grants the origin and level asked to the session that asked, for as
    /// long as it lives. An answer for a reply that is not waiting does nothing.
    AgentOriginDecided { reply: ReplyId, allowed: bool },
    /// The person's answer to an `Effect::AskAgentConfirm` (ADR-010 decision 5, MCP 3e-i), from
    /// the app's confirmation bar: `allowed` lets that one held call go on (after the engine
    /// checked the page still shows what the person saw); otherwise it is declined. An answer for a
    /// reply that is not waiting does nothing.
    AgentConfirmDecided { reply: ReplyId, allowed: bool },
    /// The authenticator's answer to an `Effect::ProveAgentConfirm` (ADR-010 decision 5, MCP
    /// 3e-ii), from the app's own callback of `Authenticator::authenticate`: only `Allowed` lets
    /// the held call of a high-risk site go on (after the same check as **Allow once**); `Denied`
    /// declines it and `NotPossible` declines it as "this computer can't ask". An answer for a reply
    /// that is not waiting for one does nothing.
    AgentConfirmProved { reply: ReplyId, proof: Proof },
    /// The delay of an `Effect::Timer` has passed. The app delivers it; it is not a page event,
    /// but it comes the same way so the engine has one entry point for what happens outside.
    TimerFired { reply: ReplyId },
    /// The tab's page `page` (the URL of the document the script read, `document.URL`) finished
    /// loading and declares these icons (`<link rel="…icon…">`, read by a script in the isolated
    /// world; at most `icons::MAX_LINKS`). Not sent for a private tab. A report whose `page` is
    /// not on the site the tab is on now is a late one, and is dropped.
    IconLinks {
        tab: TabId,
        page: SiteUrl,
        links: Vec<IconLink>,
    },
    /// The answer to an `Effect::FetchIcon`, from the app's network bridge: the icon as a PNG
    /// (`icons::accept`), or `None` when the fetch was refused or failed or what came was not an
    /// icon.
    IconFetched { key: IconKey, png: Option<Png> },
    /// A page of `opener` opened a window (inv #9):
    /// - `surface: Some`: `target=_blank` or `window.open`. WebKit needs the new view at once, so
    ///   the web engine made it (with the opener's configuration, so its data store) and holds it
    ///   *pending*, in no tab, until the engine adopts it (`Effect::AdoptView`) or rejects it
    ///   (`Effect::RejectView`). Every one is answered exactly once.
    /// - `surface: None`: a ⌘-click or a middle click on a link (the navigation was cancelled):
    ///   the engine makes the tab and its view itself (`CreateView`). `background` is true unless
    ///   ⇧ was held too.
    ///
    /// `url`: what it loads (`None`: a blank page, or a scheme a tab cannot have). `gesture`: the
    /// person clicked or pressed a key on the opener within `popups::GESTURE_WINDOW_MS` (the
    /// web engine's ledger); always true for a ⌘-click.
    Opened {
        opener: TabId,
        surface: Option<SurfaceId>,
        url: Option<SiteUrl>,
        gesture: bool,
        #[serde(default)]
        background: bool,
    },
    /// The page of `tab` closed its own window (`window.close()`; WebKit allows it only for a
    /// window a script opened). The engine closes the tab only if a page opened it
    /// (`Tab::opener`); a tab the person opened stays.
    CloseRequested { tab: TabId },
    /// A page of `tab` went to a link for another app (`mailto:`, `tel:`, `zoommtg:`): the web
    /// engine cancelled the navigation. `gesture` as for `Opened`.
    ExternalScheme {
        tab: TabId,
        url: ExternalUrl,
        gesture: bool,
    },
    /// A page of `tab` asks something (`alert`, `confirm`, `prompt`), or a site it loads asks for
    /// a sign-in or has a certificate the system does not trust. The web engine returned from
    /// WebKit's delegate at once and keeps the completion handler under `id` (an id it made, below
    /// `DialogId::ENGINE_FIRST`) until `Effect::AnswerDialog`; it answers with a cancel itself
    /// when the tab closes, crashes or navigates, or the view goes. `origin` is the site that
    /// asks. Never `DialogKind::External` (that is the engine's own).
    Dialog {
        tab: TabId,
        id: DialogId,
        kind: DialogKind,
        origin: SiteUrl,
    },
    /// A page of `tab` started the download `id` (a response the page cannot show, an
    /// `attachment`, an `<a download>`, or `Effect::StartDownload`). The web engine picked its
    /// file at once (`downloads::destination`: never one that exists, never outside the downloads
    /// folder): `name` is the file's name, `path` where it goes. `url` is where it comes from
    /// (`None` for an address that is not a `SiteUrl`, a `blob:`). Its ids are the web engine's,
    /// from the first one the app gave it. Not for a pending view's page (`tab` 0 then).
    /// `no_pause`: the server's response did not say it can send the rest later
    /// (`Accept-Ranges: bytes` and an `ETag` or a `Last-Modified`), so a pause would keep no resume
    /// data: the engine offers no Pause for it and the web engine never stops it for one.
    DownloadStarted {
        tab: TabId,
        id: DownloadId,
        url: Option<SiteUrl>,
        name: String,
        path: String,
        #[serde(default)]
        no_pause: bool,
    },
    /// Bytes received by the download `id` (`total`: the size, when known). Only while
    /// `Effect::WatchDownloads {on: true}` holds, and only when they changed.
    DownloadProgress {
        id: DownloadId,
        done: u64,
        total: Option<u64>,
    },
    /// Every byte of the download `id` arrived, but the web engine does not let it end: it waits
    /// for the person to keep or delete it (WebView2: SmartScreen does not know the program, #84).
    /// `tab` is where it can show its own question (`Effect::AskToKeep`); `None` when it can't, also
    /// sent later, when it tried and nothing showed. `DownloadFinished` may still follow by itself.
    /// Never sent on the Mac.
    DownloadHeld { id: DownloadId, tab: Option<TabId> },
    /// The download `id` is complete on disk.
    DownloadFinished { id: DownloadId },
    /// The download `id` stopped on an error (also: a file that appeared at its path before it
    /// was written, which is never overwritten), or a pause that left no resume data.
    /// `resumable`: the web engine kept resume data (memory only), so `download.resume` can go on.
    DownloadFailed { id: DownloadId, resumable: bool },
    /// The person clicked an element while the picker of the pick `token` ran in `tab`'s page
    /// (`Effect::StartPick`): the selector that names it (the page checked it names that element
    /// alone) and a label, both text from the page. The web engine has length-checked both before
    /// copying them; the engine checks the selector against the grammar again
    /// (`curtain::validate_selector`) and the pick against the page it began on. The picker is
    /// gone from the page by then.
    Picked {
        tab: TabId,
        token: ReplyId,
        selector: String,
        label: String,
    },
    /// The pick `token` ended in `tab`'s page with no choice (`PickEnd`). The picker is gone from
    /// the page by then.
    PickEnded {
        tab: TabId,
        token: ReplyId,
        why: PickEnd,
    },
    /// The answer to an `Effect::PictureInPicture`: one of the five words (`PipAnswer`), the
    /// page's own text never.
    PipResult { reply: ReplyId, answer: PipAnswer },
    /// The video that `tab`'s page floats left picture in picture (`active: false`: the person
    /// closed the floating window, the page took the video out, or it was removed). Sent by the
    /// one-shot listener a successful request leaves in the page, and only then; a report for a
    /// tab with no view, or one that is gone, changes nothing.
    PipChanged { tab: TabId, active: bool },
    /// `tab`'s page started or stopped being audible, as the web engine itself says (muted or not).
    Sound { tab: TabId, playing: bool },
    /// `tab`'s page uses the camera or the microphone (`on`), or stopped. A web engine that cannot
    /// see a capture sends `on` when it lets the page use either one, and nothing after it: the
    /// page's next document ends it.
    Capturing { tab: TabId, on: bool },
    /// The same from a web engine that sees every capture start and stop: what `tab`'s page uses
    /// now, nothing when the last one ended (#80). It is held as `Capturing` says, and the window
    /// shows it.
    InUse { tab: TabId, what: InUse },
    /// The answer to the `Effect::AskLiveWork` that carried `ask`: has the page text typed and not
    /// sent, does it float a video. Yes or no only; nothing of the text. `text` is also true when
    /// the web engine could not find out.
    LiveWork {
        tab: TabId,
        ask: ReplyId,
        text: bool,
        floats: bool,
    },
    /// The answer to an `Effect::UpdateFetchFeed`: the feed (`appcast.json`) and its signature
    /// (`appcast.json.minisig`) exactly as they came, as text. The app has capped them (64 KiB and
    /// 1 KiB) and the engine checks the bounds again before anything is parsed.
    UpdateFeed {
        reply: ReplyId,
        feed: String,
        sig: String,
    },
    /// The answer to an `Effect::UpdateStage`: build `build` is verified and staged; the next
    /// launch swaps it in.
    UpdateStaged { reply: ReplyId, build: u32 },
    /// An `Effect::UpdateFetchFeed` or `UpdateStage` ended without its answer: why, as one of the
    /// fixed reasons (never a word from the network).
    UpdateFailed { reply: ReplyId, why: UpdateFailure },
    // ---- Passwords (P4), from the forms script in the `EmblemVault` world, validated by the web
    // engine. Never sent for a private view. No secret: a page-sent password stays in the web
    // engine as a hold.
    /// A sign-in field of `tab`'s page `page` has the caret: its kind, whether the field clearly
    /// is a sign-in's (`wide`), and its box.
    SignInField {
        tab: TabId,
        page: SiteUrl,
        kind: FieldKind,
        wide: bool,
        rect: PageRect,
    },
    /// The caret left the sign-in field.
    SignInFieldLeft { tab: TabId },
    /// A sign-in was sent from `page` as `user`; the password is held as `hold`.
    SignInSent {
        tab: TabId,
        page: SiteUrl,
        user: Username,
        hold: HoldId,
    },
    /// A first step's name was sent from `page`.
    SignInName {
        tab: TabId,
        page: SiteUrl,
        user: Username,
    },
    /// The sign-in form went away in place.
    SignInFormsGone { tab: TabId },
    /// The person moved on from a sign-in this page sent, its password box still there: the page
    /// did not take the password.
    SignInRefused { tab: TabId },
    /// The answer to an `Effect::VaultCheckSignIn`: is a password box still on the page?
    SignInChecked {
        tab: TabId,
        hold: HoldId,
        password_box: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{BrowserState, Event};
    use emblem_primitives::StoreKey;
    use serde_json::json;

    fn url() -> SiteUrl {
        SiteUrl::parse("https://example.com/a").unwrap()
    }

    fn every_event() -> Vec<WebEvent> {
        vec![
            WebEvent::Committed {
                tab: TabId(1),
                url: url(),
            },
            WebEvent::Title {
                tab: TabId(1),
                title: "Example".to_owned(),
            },
            WebEvent::LoadFinished { tab: TabId(1) },
            WebEvent::ContentCrashed { tab: TabId(2) },
            WebEvent::LoadFailed {
                tab: TabId(1),
                url: Some(url()),
                why: LoadFailure::NotFound,
            },
            WebEvent::LoadFailed {
                tab: TabId(1),
                url: None,
                why: LoadFailure::Other,
            },
            WebEvent::EvalResult {
                reply: ReplyId(3),
                value: Ok("hello".to_owned()),
            },
            WebEvent::EvalResult {
                reply: ReplyId(4),
                value: Err("ReferenceError".to_owned()),
            },
            WebEvent::ScreenshotDone {
                reply: ReplyId(5),
                ok: true,
            },
            WebEvent::PageSaved {
                reply: ReplyId(5),
                value: Ok(12_345),
            },
            WebEvent::PageSaved {
                reply: ReplyId(5),
                value: Err("disk full".to_owned()),
            },
            WebEvent::DataCleared {
                reply: ReplyId(5),
                value: Ok(()),
            },
            WebEvent::DataCleared {
                reply: ReplyId(5),
                value: Err("no store".to_owned()),
            },
            WebEvent::TimerFired { reply: ReplyId(6) },
            WebEvent::AgentSessionDecided {
                reply: ReplyId(6),
                approved: Some(crate::agent_access::AgentMode::Observe),
                once: true,
                full: false,
                spaces: vec![emblem_primitives::SpaceId::FIRST],
            },
            WebEvent::AgentSessionDecided {
                reply: ReplyId(6),
                approved: None,
                once: false,
                full: false,
                spaces: Vec::new(),
            },
            WebEvent::AgentOriginDecided {
                reply: ReplyId(6),
                allowed: true,
            },
            WebEvent::AgentConfirmDecided {
                reply: ReplyId(6),
                allowed: false,
            },
            WebEvent::AgentConfirmProved {
                reply: ReplyId(6),
                proof: Proof::NotPossible,
            },
            WebEvent::FindResult {
                reply: ReplyId(7),
                value: Ok(FindStatus {
                    index: 3,
                    total: 17,
                    capped: false,
                }),
            },
            WebEvent::FindResult {
                reply: ReplyId(8),
                value: Err("TypeError".to_owned()),
            },
            WebEvent::IconLinks {
                tab: TabId(1),
                page: url(),
                links: vec![IconLink::new(url(), "icon")],
            },
            WebEvent::IconFetched {
                key: IconKey::of(&url()).unwrap(),
                png: None,
            },
            WebEvent::Opened {
                opener: TabId(1),
                surface: Some(SurfaceId(7)),
                url: Some(url()),
                gesture: true,
                background: false,
            },
            WebEvent::Opened {
                opener: TabId(1),
                surface: None,
                url: None,
                gesture: false,
                background: true,
            },
            WebEvent::ExternalScheme {
                tab: TabId(1),
                url: ExternalUrl::parse("mailto:a@b.c").unwrap(),
                gesture: true,
            },
            WebEvent::CloseRequested { tab: TabId(3) },
            WebEvent::Dialog {
                tab: TabId(1),
                id: DialogId(4),
                kind: DialogKind::Prompt {
                    message: "name?".to_owned(),
                    default: "abc".to_owned(),
                },
                origin: url(),
            },
            WebEvent::DownloadStarted {
                tab: TabId(1),
                id: DownloadId(3),
                url: Some(url()),
                name: "a.bin".to_owned(),
                path: "/d/a.bin".to_owned(),
                no_pause: true,
            },
            WebEvent::DownloadProgress {
                id: DownloadId(3),
                done: 5,
                total: None,
            },
            WebEvent::DownloadHeld {
                id: DownloadId(3),
                tab: Some(TabId(1)),
            },
            WebEvent::DownloadFinished { id: DownloadId(3) },
            WebEvent::DownloadFailed {
                id: DownloadId(3),
                resumable: true,
            },
            WebEvent::Picked {
                tab: TabId(1),
                token: ReplyId(9),
                selector: "#ad".to_owned(),
                label: "div Ad".to_owned(),
            },
            WebEvent::PickEnded {
                tab: TabId(1),
                token: ReplyId(9),
                why: PickEnd::NoSelector,
            },
            WebEvent::PipResult {
                reply: ReplyId(10),
                answer: PipAnswer::NoVideo,
            },
            WebEvent::PipChanged {
                tab: TabId(1),
                active: false,
            },
            WebEvent::UpdateFeed {
                reply: ReplyId(11),
                feed: "{}".to_owned(),
                sig: "untrusted comment: x".to_owned(),
            },
            WebEvent::UpdateStaged {
                reply: ReplyId(12),
                build: 1_001,
            },
            WebEvent::UpdateFailed {
                reply: ReplyId(13),
                why: UpdateFailure::BadSignature,
            },
            WebEvent::SignInField {
                tab: TabId(1),
                page: url(),
                kind: FieldKind::Password,
                wide: true,
                rect: PageRect {
                    x: 1.0,
                    y: 2.5,
                    w: 200.0,
                    h: 24.0,
                },
            },
            WebEvent::SignInFieldLeft { tab: TabId(1) },
            WebEvent::SignInSent {
                tab: TabId(1),
                page: url(),
                user: Username::new("t4-user").unwrap(),
                hold: HoldId(3),
            },
            WebEvent::SignInName {
                tab: TabId(1),
                page: url(),
                user: Username::new("t4-user").unwrap(),
            },
            WebEvent::SignInFormsGone { tab: TabId(1) },
            WebEvent::SignInRefused { tab: TabId(1) },
            WebEvent::SignInChecked {
                tab: TabId(1),
                hold: HoldId(3),
                password_box: false,
            },
        ]
    }

    #[test]
    fn a_vault_error_and_a_kept_item_show_no_user_data() {
        let item = KeptItem {
            site: Site::parse("https://example.com").unwrap(),
            user: Username::new("t4-user-zz").unwrap(),
            last_used_s: Some(1),
        };
        assert!(!format!("{item:?}").contains("t4-user-zz"));
        assert_eq!(format!("{:?}", VaultError::Os(-25300)), "Os(-25300)");
        let sent = WebEvent::SignInSent {
            tab: TabId(1),
            page: url(),
            user: Username::new("t4-user-zz").unwrap(),
            hold: HoldId(3),
        };
        assert!(!format!("{sent:?}").contains("t4-user-zz"));
    }

    #[test]
    fn web_events_round_trip_through_json() {
        for e in every_event() {
            let json = serde_json::to_value(&e).unwrap();
            let back: WebEvent = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(back, e, "{json}");
        }
    }

    #[test]
    fn web_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::Committed {
            tab: TabId(1),
            url: url(),
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "committed", "tab": 1, "url": "https://example.com/a" })
        );
        let crashed: WebEvent =
            serde_json::from_value(json!({ "type": "contentCrashed", "tab": 9 })).unwrap();
        assert_eq!(crashed, WebEvent::ContentCrashed { tab: TabId(9) });
        assert_eq!(
            serde_json::to_value(WebEvent::TimerFired { reply: ReplyId(8) }).unwrap(),
            json!({ "type": "timerFired", "reply": 8 })
        );
        assert_eq!(
            serde_json::to_value(WebEvent::FindResult {
                reply: ReplyId(9),
                value: Ok(FindStatus {
                    index: 1,
                    total: 2,
                    capped: true
                })
            })
            .unwrap(),
            json!({ "type": "findResult", "reply": 9,
                    "value": { "Ok": { "index": 1, "total": 2, "capped": true } } })
        );
        let eval: WebEvent = serde_json::from_value(
            json!({ "type": "evalResult", "reply": 2, "value": { "Ok": "x" } }),
        )
        .unwrap();
        assert_eq!(
            eval,
            WebEvent::EvalResult {
                reply: ReplyId(2),
                value: Ok("x".to_owned())
            }
        );
    }

    #[test]
    fn web_events_refuse_what_they_do_not_know() {
        for bad in [
            json!({ "type": "nope", "tab": 1 }),
            json!({ "type": "loadFinished", "tab": 1, "extra": true }),
            json!({ "type": "loadFinished" }),
            json!({ "type": "timerFired" }),
            json!({ "type": "timerFired", "reply": 1, "after": 5 }),
            // An answer to a search that is not three sound numbers is not a result.
            json!({ "type": "findResult", "reply": 1, "value": { "Ok": { "index": 1 } } }),
            json!({ "tab": 1 }),
            // A scheme off the allow-list is not a SiteUrl, so it is not a Committed.
            json!({ "type": "committed", "tab": 1, "url": "javascript:alert(1)" }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn icon_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::IconFetched {
            key: IconKey::of(&url()).unwrap(),
            png: None,
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "iconFetched", "key": "https://example.com:443", "png": null })
        );
        let links: WebEvent = serde_json::from_value(json!({
            "type": "iconLinks", "tab": 2, "page": "https://example.com/a",
            "links": [{ "href": "https://example.com/i.png", "rel": "icon" }]
        }))
        .unwrap();
        assert_eq!(
            links,
            WebEvent::IconLinks {
                tab: TabId(2),
                page: url(),
                links: vec![IconLink::new(
                    SiteUrl::parse("https://example.com/i.png").unwrap(),
                    "icon"
                )],
            }
        );
        // A key without its port, or bytes that are not a PNG, are not an `IconFetched`.
        for bad in [
            json!({ "type": "iconFetched", "key": "https://example.com", "png": null }),
            json!({ "type": "iconFetched", "key": "https://example.com:443", "png": "R0lGODlh" }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn pick_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::PickEnded {
            tab: TabId(2),
            token: ReplyId(5),
            why: PickEnd::Cancelled,
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "pickEnded", "tab": 2, "token": 5, "why": "cancelled" })
        );
        let picked: WebEvent = serde_json::from_value(json!({
            "type": "picked", "tab": 2, "token": 5, "selector": "#a", "label": "div A"
        }))
        .unwrap();
        assert_eq!(
            picked,
            WebEvent::Picked {
                tab: TabId(2),
                token: ReplyId(5),
                selector: "#a".to_owned(),
                label: "div A".to_owned()
            }
        );
        for bad in [
            json!({ "type": "picked", "tab": 2, "token": 5, "selector": "#a" }),
            json!({ "type": "pickEnded", "tab": 2, "token": 5, "why": "bored" }),
            json!({ "type": "pickEnded", "tab": 2, "token": 5, "why": "cancelled", "x": 1 }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_pip_answer_is_one_of_five_words_and_anything_else_is_an_error() {
        // The five words, each both ways.
        for (word, answer) in [
            ("started", PipAnswer::Started),
            ("stopped", PipAnswer::Stopped),
            ("none", PipAnswer::NoVideo),
            ("denied", PipAnswer::Denied),
            ("error", PipAnswer::Error),
        ] {
            assert_eq!(PipAnswer::from_word(word), answer, "{word}");
            assert_eq!(answer.word(), word);
            assert_eq!(serde_json::to_value(answer).unwrap(), json!(word));
            assert_eq!(
                serde_json::from_value::<PipAnswer>(json!(word)).unwrap(),
                answer
            );
        }
        // Everything else is `error`: another case, white space, a sentence, markup, an empty
        // string, the markers other scripts use, a very long string, text with a lone half of a
        // pair (as U+FFFD) and every one of the five words with one more character.
        let long = "started".repeat(10_000);
        let mut odd: Vec<String> = [
            "",
            " ",
            "Started",
            "STARTED",
            "started ",
            " started",
            "started\n",
            "yes",
            "ok",
            "true",
            "null",
            "undefined",
            "!too-large",
            "!empty",
            "<b>started</b>",
            "start",
            "none\0",
            "\u{fffd}",
            "\u{1f600}",
            "started:denied",
            "{\"outcome\":\"started\"}",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        odd.push(long);
        for word in ["started", "stopped", "none", "denied", "error"] {
            odd.push(format!("{word}x"));
            odd.push(format!("x{word}"));
        }
        for text in &odd {
            assert_eq!(
                PipAnswer::from_word(text),
                PipAnswer::Error,
                "{:?}",
                text.chars().take(20).collect::<String>()
            );
        }
        // The wire refuses what is not a word, too.
        for bad in [json!("Started"), json!(1), json!(null), json!({"x": 1})] {
            assert!(
                serde_json::from_value::<PipAnswer>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn pip_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::PipResult {
            reply: ReplyId(4),
            answer: PipAnswer::Started,
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "pipResult", "reply": 4, "answer": "started" })
        );
        assert_eq!(
            serde_json::to_value(WebEvent::UpdateFailed {
                reply: ReplyId(4),
                why: UpdateFailure::Offline
            })
            .unwrap(),
            json!({ "type": "updateFailed", "reply": 4, "why": "Offline" })
        );
        let changed: WebEvent =
            serde_json::from_value(json!({ "type": "pipChanged", "tab": 2, "active": false }))
                .unwrap();
        assert_eq!(
            changed,
            WebEvent::PipChanged {
                tab: TabId(2),
                active: false
            }
        );
        for bad in [
            json!({ "type": "pipResult", "reply": 4, "answer": "maybe" }),
            json!({ "type": "pipResult", "reply": 4 }),
            json!({ "type": "pipChanged", "tab": 2 }),
            json!({ "type": "pipChanged", "tab": 2, "active": "yes" }),
            json!({ "type": "pipChanged", "tab": 2, "active": true, "x": 1 }),
            // An update failure is one of the fixed reasons, never free text.
            json!({ "type": "updateFailed", "reply": 4, "why": "the server said so" }),
            json!({ "type": "updateFailed", "reply": 4 }),
            json!({ "type": "updateStaged", "reply": 4, "build": -1 }),
            json!({ "type": "updateStaged", "reply": 4, "build": 4294967296_u64 }),
            json!({ "type": "updateFeed", "reply": 4, "feed": "{}" }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn web_event_has_a_json_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(WebEvent)).unwrap();
        assert!(schema.to_string().contains("contentCrashed"), "{schema}");
    }

    #[test]
    fn capabilities_default_to_nothing() {
        let c = Capabilities::default();
        assert!(
            !c.content_rules
                && !c.user_scripts_at_start
                && !c.isolated_world
                && !c.session_state
                && !c.kill_for_test
                && !c.host_style_sheets
                && !c.pip
        );
    }

    #[test]
    fn a_web_error_is_a_web_engine_error_with_its_message() {
        let e = WebError::new("no such view");
        assert_eq!(e.code(), ErrorCode::WebEngine);
        assert_eq!(e.to_string(), "web engine: no such view");
    }

    struct Web {
        applied: Vec<Effect>,
    }
    impl WebEngine for Web {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                content_rules: true,
                ..Capabilities::default()
            }
        }
        fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
            self.applied.push(e.clone());
            match e {
                Effect::CreateView { tab, .. } => Ok(Some(SurfaceId(tab.0))),
                Effect::KillContentForTest { .. } => Err(WebError::new("not supported")),
                _ => Ok(None),
            }
        }
    }

    #[derive(Default)]
    struct Hostess {
        persisted: Vec<Persisted<Record>>,
        replies: Vec<(ReplyId, Result<serde_json::Value, EngineError>)>,
    }
    impl Host for Hostess {
        fn persist(&mut self, p: Persisted<Record>) {
            self.persisted.push(p);
        }
        fn reply(&mut self, id: ReplyId, v: Result<serde_json::Value, EngineError>) {
            self.replies.push((id, v));
        }
    }

    #[test]
    fn the_ports_work_as_trait_objects() {
        let mut web = Web { applied: vec![] };
        let w: &mut dyn WebEngine = &mut web;
        assert!(w.capabilities().content_rules);
        let create = Effect::CreateView {
            tab: TabId(4),
            url: None,
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        };
        assert_eq!(w.apply(&create), Ok(Some(SurfaceId(4))));
        assert_eq!(w.apply(&Effect::FocusField), Ok(None));
        assert_eq!(
            w.apply(&Effect::KillContentForTest { tab: TabId(4) }),
            Err(WebError::new("not supported"))
        );
        assert_eq!(web.applied.len(), 3);

        let mut host = Hostess::default();
        let h: &mut dyn Host = &mut host;
        // `Persisted` only comes from `from_event`, as the engine builds it.
        let state = BrowserState::default();
        let event = Event::SettingsChanged(state.settings.clone());
        let p = Persisted::from_event(&event, &state).unwrap();
        h.persist(p);
        h.reply(ReplyId(1), Ok(json!("done")));
        h.reply(
            ReplyId(2),
            Err(EngineError::new(ErrorCode::NotFound, "no tab")),
        );
        assert_eq!(host.persisted.len(), 1);
        assert_eq!(host.replies[0], (ReplyId(1), Ok(json!("done"))));
        assert_eq!(host.replies[1].0, ReplyId(2));
    }
}
