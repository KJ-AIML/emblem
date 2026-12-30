//! One WebView2 page view: its Win32 container `HWND` (initially parked under `HWND_MESSAGE`
//! until `HostView::place` reparents it into GPUI's window), its `ICoreWebView2Controller` and
//! `ICoreWebView2`, queued operations while async creation completes, background memory-target
//! throttling, `NavigationStarting` / `NavigationCompleted` (`LoadFailed`), `ProcessFailed`
//! (`ContentCrashed` + browser-process recovery), `KillContentForTest` (`Page.crash`),
//! `NewWindowRequested` / `WindowCloseRequested` (pending views), `ScriptDialogOpening` /
//! `BasicAuthenticationRequested` / `ServerCertificateErrorDetected` / `PermissionRequested`
//! (held dialogs), and `LaunchingExternalUriScheme`, all wrapped in `wv::guard` (R5, ADR-007).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use emblem_domain::dialogs::cert_excused;
use emblem_domain::popups::{self, ExternalUrl};
use emblem_domain::{Capture, DialogKind, FindQuery, FindStep, LoadFailure};
use emblem_engine::{PipAnswer, WebError, WebEvent};
use emblem_primitives::{ReplyId, SiteUrl, StoreKey, SurfaceId, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
    COREWEBVIEW2_DEFAULT_DOWNLOAD_DIALOG_CORNER_ALIGNMENT_TOP_RIGHT, COREWEBVIEW2_KEY_EVENT_KIND,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PERMISSION_KIND,
    COREWEBVIEW2_PERMISSION_KIND_CAMERA, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS, COREWEBVIEW2_PERMISSION_STATE_ALLOW,
    COREWEBVIEW2_PERMISSION_STATE_DENY, COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER,
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_SCRIPT_DIALOG_KIND,
    COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT, COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD,
    COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM, COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT,
    COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW,
    COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL, COREWEBVIEW2_WEB_ERROR_STATUS,
    ICoreWebView2, ICoreWebView2_4, ICoreWebView2_8, ICoreWebView2_9, ICoreWebView2_10,
    ICoreWebView2_14, ICoreWebView2_16, ICoreWebView2_18, ICoreWebView2_19,
    ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2NavigationCompletedEventArgs2,
    ICoreWebView2PermissionRequestedEventArgs,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, BasicAuthenticationRequestedEventHandler,
    CallDevToolsProtocolMethodCompletedHandler, CapturePreviewCompletedHandler,
    ContainsFullScreenElementChangedEventHandler, ContentLoadingEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, DocumentTitleChangedEventHandler,
    DownloadStartingEventHandler, ExecuteScriptCompletedHandler, FocusChangedEventHandler,
    IsDefaultDownloadDialogOpenChangedEventHandler, IsDocumentPlayingAudioChangedEventHandler,
    LaunchingExternalUriSchemeEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, ScriptDialogOpeningEventHandler,
    ServerCertificateErrorDetectedEventHandler, SourceChangedEventHandler,
    WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VK_CONTROL, VK_MBUTTON, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GA_ROOT, GWLP_USERDATA,
    GetAncestor, GetClientRect, GetWindowLongPtrW, HWND_MESSAGE, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
    PostMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassW, SW_HIDE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOZORDER, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, WM_APP, WM_NCDESTROY, WM_QUIT, WM_SETFOCUS, WM_SHOWWINDOW, WM_SIZE, WM_TIMER,
    WM_WINDOWPOSCHANGED, WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_POPUP,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::dialog::{self, Desk, Handler, Once, ScriptKind};
use crate::download::{Downloads, Source as DownloadSource, TrustTracker};
use crate::find::{self, FindRequest, FindState};
use crate::gesture::{self, Ledger, WindowPlan};
use crate::live_work;
use crate::nav::{self, CrashAction, NavTracker, Scheme};
use crate::popup::{PopupHandoff, Popups};
use crate::scroll::{self, ScrollPos};
use crate::{
    AcceleratorKey, AcceleratorSlot, ContextMenuSlot, Events, FocusSlot, FullscreenSlot, collect,
    context_menu, env, erase, later, pip, snapshot, wv,
};

/// Maximum bytes read from a `CapturePreview` PNG stream (64 MiB safety cap).
const MAX_SCREENSHOT_BYTES: usize = 64 << 20;

/// Private UI-thread message posted to complete a retiring view's controller teardown outside
/// WebView2's `CallDevToolsProtocolMethodCompletedHandler` stack frame (G-08).
const WM_APP_RETIRE_DONE: u32 = WM_APP + 0x45;

/// Timer id on a view's container `HWND`: the fallback `LoadFinished` of a woken tab whose scroll
/// restore never called back (G-08).
const RESTORE_FINISH_TIMER: usize = 0x0E5C;

/// How long a woken tab's `LoadFinished` waits for the scroll restore before it is sent anyway.
/// The restore is three CDP calls (tens of ms); this only matters when its completion never comes
/// (the controller closed first), so a tab can never stay "loading".
const RESTORE_FINISH_FALLBACK_MS: u32 = 1_500;

/// Claims the one `LoadFinished` of a woken tab's scroll restore for `seq`: `true` for the first
/// of the restore callback and the fallback timer, `false` for the second or a stale `seq`.
fn claim_restore_finish(pending: &mut Option<u64>, seq: u64) -> bool {
    if *pending == Some(seq) {
        *pending = None;
        true
    } else {
        false
    }
}

/// Maximum page title length kept, in characters (matches `emblem_web_wk::text::MAX_TITLE_CHARS`).
pub(crate) const MAX_TITLE_CHARS: usize = 1_000;

/// Clips a page title to at most [`MAX_TITLE_CHARS`] characters, appending `"…"` when truncated
/// (matching `emblem_web_wk::text::text_clip`, B-07).
pub(crate) fn clip_title(raw: &str) -> String {
    match raw.char_indices().nth(MAX_TITLE_CHARS) {
        Some((at, _)) => format!("{}\u{2026}", &raw[..at]),
        None => raw.to_owned(),
    }
}

/// Maximum events buffered on a pending view before `Effect::AdoptView` claims it.
const HELD_CAP: usize = 64;

/// Placeholder tab id used inside buffered events while a popup view is still pending.
const PENDING_TAB: TabId = TabId(0);

/// Callback invoked when WebView2 reports `BROWSER_PROCESS_EXITED` for an environment generation.
pub(crate) type BrowserExitCallback = Rc<dyn Fn(u64)>;

/// Callback invoked when `CreateCoreWebView2Controller` fails for a live view (e.g. after all
/// prior controllers closed and the shared browser process exited), requesting a one-shot
/// environment restart and re-attach.
pub(crate) type ControllerFailedCallback = Rc<dyn Fn(u64, Weak<RefCell<ViewInner>>)>;

/// Callback invoked by `NewWindowRequested` to allocate and attach a pending popup view.
pub(crate) type OpenPendingCallback =
    Rc<dyn Fn(TabId, bool, StoreKey, PopupHandoff) -> Option<SurfaceId>>;

/// Operations queued on a view while its `ICoreWebView2Controller` is still initializing.
pub(crate) enum PendingOp {
    Navigate(SiteUrl),
    Reload,
    ReloadFromOrigin,
    Back,
    Forward,
    Stop,
    Eval {
        script: String,
        reply: ReplyId,
        max_units: usize,
    },
    AgentSnapshot(crate::agent::SnapshotRequest),
    AgentAct(crate::agent::ActRequest),
    AgentFillForm(crate::agent::FillFormRequest),
    AgentFacts(crate::agent::FactsRequest),
    AgentCancel(ReplyId),
    AgentWaitFor(crate::agent::WaitForRequest),
    AgentFindRefs(crate::agent::FindRefsRequest),
    AgentScreenshot(crate::agent::AgentScreenshotRequest),
    AgentNetworkBody {
        request_id: String,
        body: emblem_engine::cmds::AgentNetworkBodyKind,
        max_bytes: usize,
        reply: ReplyId,
    },
    AgentStorage {
        kind: emblem_engine::cmds::AgentStorageKind,
        key: Option<String>,
        script: String,
        reply: ReplyId,
    },
    Screenshot {
        name: String,
        reply: ReplyId,
    },
    SetZoom(u16),
    /// The page is heard or not (`Effect::SetMuted`, #6).
    SetMuted(bool),
    Find {
        query: FindQuery,
        case: bool,
        word: bool,
        step: FindStep,
        reply: ReplyId,
    },
    FindEnd,
    /// Ask the page what it is in the middle of (`Effect::AskLiveWork`).
    AskLiveWork {
        ask: ReplyId,
    },
    PictureInPicture {
        only_start: bool,
        reply: ReplyId,
    },
    Print,
    StartDownload(SiteUrl),
    KillContent,
}

/// Shared interior of one view, accessed on the UI thread by `WvEngine`, Win32 `wnd_proc`, and
/// WebView2 COM handlers.
pub(crate) struct ViewInner {
    /// `None` while this view is a pending popup awaiting `Effect::AdoptView`.
    pub(crate) tab: Option<TabId>,
    pub(crate) surface: SurfaceId,
    pub(crate) private: bool,
    pub(crate) agent_diag: bool,
    pub(crate) store: StoreKey,
    pub(crate) env_generation: u64,
    pub(crate) hwnd: HWND,
    pub(crate) profile_dir: PathBuf,
    pub(crate) events: Events,
    pub(crate) on_accel: AcceleratorSlot,
    pub(crate) on_focus: FocusSlot,
    pub(crate) on_fullscreen: FullscreenSlot,
    pub(crate) on_context_menu: ContextMenuSlot,
    pub(crate) on_browser_exit: BrowserExitCallback,
    pub(crate) on_controller_failed: ControllerFailedCallback,
    pub(crate) open_pending: OpenPendingCallback,
    pub(crate) desk: Weak<Desk>,
    pub(crate) popups: Weak<Popups>,
    pub(crate) downloads: Weak<Downloads>,
    pub(crate) ledger: Ledger,
    pub(crate) download_trust: TrustTracker,
    pub(crate) popup_handoff: Option<PopupHandoff>,
    pub(crate) held_events: Vec<WebEvent>,
    pub(crate) environment: Option<ICoreWebView2Environment>,
    pub(crate) controller: Option<ICoreWebView2Controller>,
    pub(crate) webview: Option<ICoreWebView2>,
    pub(crate) find_state: FindState,
    pub(crate) agent_frames: crate::agent::AgentFrames,
    pub(crate) pending: Vec<PendingOp>,
    /// Initial URL requested at view creation (used as sleep fallback before first commit, kept
    /// distinct from `last_url` so the first commit and post-failure retries always emit
    /// `WebEvent::Committed`).
    pub(crate) seeded_url: Option<SiteUrl>,
    /// Last URL actually committed by WebView2 in this view.
    pub(crate) last_url: Option<SiteUrl>,
    pub(crate) last_title: Option<String>,
    pub(crate) last_visible: Option<bool>,
    pub(crate) contains_fullscreen: bool,
    pub(crate) pip_active: bool,
    /// The page floats the video of `pip_active` itself, so no listener of ours tells when it goes
    /// back: the page is asked when the sleeper would take the tab (`View::pip_active`).
    pub(crate) page_floats: bool,
    /// The person asked for Edge's download panel (`View::ask_to_keep`); any other time it closes.
    pub(crate) panel_wanted: bool,
    pub(crate) env_restart_attempted: bool,
    pub(crate) nav: NavTracker,
    /// Pending one-shot scroll offset to restore after initial wake navigation completes (G-08).
    pub(crate) restore_scroll: Option<ScrollPos>,
    /// Bumped whenever a fresh navigation starts after commit, cancelling stale async scroll work.
    pub(crate) scroll_nav_seq: u64,
    /// `scroll_nav_seq` of a woken load whose `LoadFinished` waits for the scroll restore or for
    /// [`RESTORE_FINISH_TIMER`], whichever comes first.
    pub(crate) restore_finish_seq: Option<u64>,
    /// A context menu waiting for `WM_APP_CONTEXT_MENU` (G-09); dropping it completes
    /// WebView2's deferral with nothing picked.
    pub(crate) pending_menu: Option<context_menu::PendingMenu>,
    /// True while a sleeping view is briefly capturing its scroll offset before `destroy()` (G-08).
    pub(crate) retiring: bool,
    /// Deferred retirement completion callback invoked via `PostMessageW` outside COM callbacks.
    pub(crate) on_retire_done: Option<Box<dyn FnOnce()>>,
    pub(crate) destroyed: bool,
}

impl ViewInner {
    /// Returns `true` once the view has been closed or detached for sleep retirement.
    pub(crate) fn inactive(&self) -> bool {
        self.destroyed || self.retiring
    }
}

/// One live page view owned by `WvEngine` (or held pending in `Popups`).
pub(crate) struct View {
    pub(crate) inner: Rc<RefCell<ViewInner>>,
}

static CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

thread_local! {
    /// Dedicated hidden `HWND_MESSAGE` parking window for `CreateCoreWebView2ControllerWithOptions`.
    /// Never reparented or restyled mid-flight while WebView2 initializes; once the controller is
    /// ready, `on_controller_ready` moves it cleanly into the view's real container via
    /// `ICoreWebView2Controller::SetParentWindow` (Issue #53).
    static PARKING_HWND: RefCell<Option<HWND>> = const { RefCell::new(None) };
}

fn parking_hwnd() -> Option<HWND> {
    PARKING_HWND.with(|slot| {
        if let Some(existing) = *slot.borrow() {
            // SAFETY: checks whether our cached parking window is still live on the UI thread.
            if unsafe { IsWindow(Some(existing)).as_bool() } {
                return Some(existing);
            }
        }
        ensure_container_class().ok()?;
        // SAFETY: `GetModuleHandleW(None)` returns the current executable's `HMODULE`.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        // SAFETY: creates a private message-only (`HWND_MESSAGE`) parking window that is never
        // shown, visible to the taskbar/Alt+Tab, or reparented while WebView2 creates its
        // controller.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EmblemWebView2Container"),
                w!(""),
                WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .ok()?;
        *slot.borrow_mut() = Some(hwnd);
        Some(hwnd)
    })
}

pub(crate) fn destroy_parking_hwnd() {
    PARKING_HWND.with(|slot| {
        if let Some(hwnd) = slot.borrow_mut().take() {
            // SAFETY: destroys our UI-thread parking window on engine shutdown if still live.
            if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                // SAFETY: `hwnd` was created by `parking_hwnd`.
                let _ok = unsafe { DestroyWindow(hwnd) };
            }
        }
    });
}

/// Closes a WebView2 controller on the UI thread (used when discarding an unused pre-warmed spare).
pub(crate) fn close_controller(controller: ICoreWebView2Controller) {
    // SAFETY: closes a live `ICoreWebView2Controller` on the STA UI thread.
    let _ok = unsafe { controller.Close() };
}

/// Pumps STA Win32/COM messages on the UI thread until `done()` returns `true` or `timeout`
/// elapses, sleeping at 0% CPU between messages via `MsgWaitForMultipleObjects`.
pub(crate) fn pump_messages_until(timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    let mut msg = MSG::default();
    loop {
        if done() {
            return;
        }
        // SAFETY: drains queued Win32/COM messages on this STA UI thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
            if msg.message == WM_QUIT {
                let code = i32::try_from(msg.wParam.0).unwrap_or(0);
                // SAFETY: re-posts `WM_QUIT` so the main application loop handles shutdown cleanly.
                unsafe { PostQuitMessage(code) };
                return;
            }
            // SAFETY: standard STA message dispatch.
            unsafe {
                let _t = TranslateMessage(&msg);
                let _d = DispatchMessageW(&msg);
            }
            if done() {
                return;
            }
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        let wait_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
        if wait_ms == 0 {
            return;
        }
        // SAFETY: blocks efficiently until a message arrives for this thread or `wait_ms` expires.
        let _wake = unsafe { MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT) };
    }
}

fn ensure_container_class() -> Result<(), WebError> {
    let ok = *CLASS_REGISTERED.get_or_init(|| {
        // SAFETY: `GetModuleHandleW(None)` returns the current executable's `HMODULE`.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(container_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: w!("EmblemWebView2Container"),
            ..WNDCLASSW::default()
        };
        // SAFETY: registers our private Win32 window class with a `wv::guard`-wrapped `wnd_proc`.
        let atom = unsafe { RegisterClassW(&class) };
        atom != 0
    });
    if ok {
        Ok(())
    } else {
        Err(WebError::new(
            "RegisterClassW failed for WebView2 container",
        ))
    }
}

/// Applies visibility and `ICoreWebView2_19` memory usage target level (Plan Decision 13: hidden
/// background tabs drop to `LOW` memory target; visible active tabs return to `NORMAL`).
fn apply_visibility_and_memory_level(
    ctrl: &ICoreWebView2Controller,
    webview: Option<&ICoreWebView2>,
    visible: bool,
) {
    // SAFETY: updates controller visibility on the UI thread.
    let _ok = unsafe { ctrl.SetIsVisible(visible) };
    if let Some(wv) = webview
        && let Ok(wv19) = wv.cast::<ICoreWebView2_19>()
    {
        let level = if visible {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        };
        // SAFETY: updates WebView2 memory target level on a live `ICoreWebView2_19`.
        let _ok = unsafe { wv19.SetMemoryUsageTargetLevel(level) };
    }
}

/// How often, and how many times, `show_panel` looks: the page may still be on its way to the
/// screen, and Edge opens the panel a moment after it is told to.
const PANEL_LOOK_MS: u32 = 500;
const PANEL_TRIES: u32 = 16;

/// Between the panel and the page's top right corner, in pixels.
const PANEL_MARGIN: i32 = 12;

fn is_panel_open(wv9: &ICoreWebView2_9) -> bool {
    let mut open = BOOL(0);
    // SAFETY: reads a flag of a live `ICoreWebView2_9` on the UI thread.
    unsafe { wv9.IsDefaultDownloadDialogOpen(&mut open) }.is_ok() && open.as_bool()
}

/// One step of `View::ask_to_keep`; it calls itself until the panel is open or `tries` is used up.
fn show_panel(view: Weak<RefCell<ViewInner>>, tries: u32, failed: Box<dyn FnOnce()>) {
    let ready = view.upgrade().and_then(|rc| {
        let inner = rc.try_borrow().ok()?;
        // SAFETY: asks whether this view's own container window is on screen.
        let shown = !inner.inactive() && unsafe { IsWindowVisible(inner.hwnd) }.as_bool();
        inner.webview.clone().filter(|_| shown)
    });
    if let Some(wv9) = ready.and_then(|wv| wv.cast::<ICoreWebView2_9>().ok()) {
        if is_panel_open(&wv9) {
            return;
        }
        let margin = POINT {
            x: PANEL_MARGIN,
            y: PANEL_MARGIN,
        };
        // SAFETY: places Edge's panel in a corner of this live page, on the UI thread.
        let _corner = unsafe {
            wv9.SetDefaultDownloadDialogCornerAlignment(
                COREWEBVIEW2_DEFAULT_DOWNLOAD_DIALOG_CORNER_ALIGNMENT_TOP_RIGHT,
            )
        };
        // SAFETY: as above.
        let _margin = unsafe { wv9.SetDefaultDownloadDialogMargin(margin) };
        // SAFETY: opens Edge's panel over this live page, on the UI thread.
        let _open = unsafe { wv9.OpenDefaultDownloadDialog() };
    }
    if tries == 0 {
        if let Some(rc) = view.upgrade()
            && let Ok(mut inner) = rc.try_borrow_mut()
        {
            inner.panel_wanted = false;
        }
        return failed();
    }
    later::run_in(PANEL_LOOK_MS, move || {
        show_panel(view, tries.saturating_sub(1), failed);
    });
}

/// Rebinds the `tab` field of a view-scoped `WebEvent` when replaying held events on `AdoptView`.
pub(crate) fn rebind_tab(event: WebEvent, tab: TabId) -> WebEvent {
    match event {
        WebEvent::Committed { url, .. } => WebEvent::Committed { tab, url },
        WebEvent::Title { title, .. } => WebEvent::Title { tab, title },
        WebEvent::LoadFinished { .. } => WebEvent::LoadFinished { tab },
        WebEvent::LoadFailed { url, why, .. } => WebEvent::LoadFailed { tab, url, why },
        WebEvent::ContentCrashed { .. } => WebEvent::ContentCrashed { tab },
        WebEvent::Dialog {
            id, kind, origin, ..
        } => WebEvent::Dialog {
            tab,
            id,
            kind,
            origin,
        },
        WebEvent::CloseRequested { .. } => WebEvent::CloseRequested { tab },
        WebEvent::DownloadHeld { id, tab: at } => WebEvent::DownloadHeld {
            id,
            tab: at.map(|_| tab),
        },
        WebEvent::ExternalScheme { url, gesture, .. } => {
            WebEvent::ExternalScheme { tab, url, gesture }
        }
        WebEvent::IconLinks { page, links, .. } => WebEvent::IconLinks { tab, page, links },
        WebEvent::DownloadStarted {
            id,
            url,
            name,
            path,
            no_pause,
            ..
        } => WebEvent::DownloadStarted {
            tab,
            id,
            url,
            name,
            path,
            no_pause,
        },
        WebEvent::PipChanged { active, .. } => WebEvent::PipChanged { tab, active },
        WebEvent::Sound { playing, .. } => WebEvent::Sound { tab, playing },
        WebEvent::Capturing { on, .. } => WebEvent::Capturing { tab, on },
        WebEvent::LiveWork {
            ask, text, floats, ..
        } => WebEvent::LiveWork {
            tab,
            ask,
            text,
            floats,
        },
        other => other,
    }
}

/// Sends `event` immediately if the view has a `TabId`, or buffers it in `held_events` (coalescing
/// consecutive `Title`s, capped at `HELD_CAP`) if the view is still pending. Returns `false` if
/// the view was destroyed or the held buffer is full.
fn emit_or_hold(rc: &Rc<RefCell<ViewInner>>, event: WebEvent) -> bool {
    let send_now = {
        let mut inner = rc.borrow_mut();
        if inner.inactive() {
            return false;
        }
        if let Some(tab) = inner.tab {
            Some((Rc::clone(&inner.events), rebind_tab(event, tab)))
        } else {
            if let WebEvent::Title { .. } = event
                && matches!(inner.held_events.last(), Some(WebEvent::Title { .. }))
            {
                inner.held_events.pop();
            }
            if inner.held_events.len() < HELD_CAP {
                inner.held_events.push(event);
                None
            } else {
                return false;
            }
        }
    };
    if let Some((events, ev)) = send_now {
        events(ev);
    }
    true
}

/// Holds a woken load's `LoadFinished` for the scroll restore, with [`RESTORE_FINISH_TIMER`] as
/// the fallback in case the restore's CDP completion never fires.
fn arm_restore_finish(rc: &Rc<RefCell<ViewInner>>, seq: u64) {
    let hwnd = {
        let Ok(mut inner) = rc.try_borrow_mut() else {
            return;
        };
        inner.restore_finish_seq = Some(seq);
        inner.hwnd
    };
    // SAFETY: (re)starts a one-off timer on our own container `HWND` on the UI thread; its
    // `WM_TIMER` is handled (and the timer killed) in `container_wnd_proc`.
    let _id = unsafe {
        SetTimer(
            Some(hwnd),
            RESTORE_FINISH_TIMER,
            RESTORE_FINISH_FALLBACK_MS,
            None,
        )
    };
}

/// Sends the `LoadFinished` held by [`arm_restore_finish`] once, from whichever of the restore
/// callback and the fallback timer comes first, and only if the same load is still current.
fn finish_restored_load(rc: &Rc<RefCell<ViewInner>>, seq: u64) {
    let (still_same_load, hwnd) = {
        let Ok(mut inner) = rc.try_borrow_mut() else {
            // Busy: leave the claim to the fallback timer.
            return;
        };
        if !claim_restore_finish(&mut inner.restore_finish_seq, seq) {
            return;
        }
        let same = !inner.inactive() && !inner.nav.is_crashed() && inner.scroll_nav_seq == seq;
        (same, inner.hwnd)
    };
    // SAFETY: stops our own one-off timer on the container `HWND` (no-op if already gone).
    let _ok = unsafe { KillTimer(Some(hwnd), RESTORE_FINISH_TIMER) };
    if still_same_load {
        let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
    }
}

/// Win32 window procedure for each view's container `HWND`.
// SAFETY: matches Win32 `WNDPROC` (`extern "system"`) ABI; body starts with `wv::guard`.
unsafe extern "system" fn container_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    wv::guard(|| {
        // SAFETY: reads our `Weak<RefCell<ViewInner>>` pointer stored in `GWLP_USERDATA`.
        let raw_bits = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) }.cast_unsigned();
        if raw_bits != 0 {
            let ptr = std::ptr::with_exposed_provenance::<RefCell<ViewInner>>(raw_bits);
            if msg == WM_NCDESTROY {
                // SAFETY: clears `GWLP_USERDATA` and reclaims the `Weak` allocation once.
                let _prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                // SAFETY: `ptr` was created by `Weak::into_raw` when creating this `HWND`.
                drop(unsafe { Weak::from_raw(ptr) });
            } else {
                // SAFETY: `ptr` stays valid until `WM_NCDESTROY` reclaims it; increment+drop via
                // `Weak::clone` without taking ownership.
                let weak = unsafe { Weak::from_raw(ptr) };
                let upgraded = weak.upgrade();
                let _kept = Weak::into_raw(weak);
                if let Some(rc) = upgraded {
                    if msg == WM_APP_RETIRE_DONE {
                        let cb = rc
                            .try_borrow_mut()
                            .ok()
                            .and_then(|mut inner| inner.on_retire_done.take());
                        if let Some(cb) = cb {
                            cb();
                        }
                    } else if msg == context_menu::WM_APP_CONTEXT_MENU {
                        context_menu::run_pending(&rc);
                    } else if msg == WM_TIMER && wparam.0 == RESTORE_FINISH_TIMER {
                        let pending = rc
                            .try_borrow()
                            .ok()
                            .and_then(|inner| inner.restore_finish_seq);
                        match pending {
                            Some(seq) => finish_restored_load(&rc, seq),
                            None => {
                                // SAFETY: stops our own timer on our live container `HWND`.
                                let _ok = unsafe { KillTimer(Some(hwnd), RESTORE_FINISH_TIMER) };
                            }
                        }
                    } else if let Ok(mut inner) = rc.try_borrow_mut()
                        && !inner.inactive()
                        && let Some(ctrl) = inner.controller.clone()
                    {
                        match msg {
                            WM_SIZE => sync_controller_bounds(hwnd, &ctrl),
                            WM_SHOWWINDOW => {
                                let visible = wparam.0 != 0;
                                sync_visibility(&mut inner, &ctrl, visible);
                            }
                            WM_WINDOWPOSCHANGED => {
                                // `SetWindowPos(..., SWP_SHOWWINDOW | SWP_HIDEWINDOW)` does not emit
                                // `WM_SHOWWINDOW`, so also mirror visibility changes here.
                                // SAFETY: `IsWindowVisible` safely inspects our live container `HWND`.
                                let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
                                sync_visibility(&mut inner, &ctrl, visible);
                            }
                            WM_SETFOCUS => {
                                // SAFETY: moves focus into the live WebView2 controller.
                                let _ok = unsafe {
                                    ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
                                };
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // SAFETY: forwards unhandled messages to Win32 default window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    })
}

/// Updates WebView2 visibility and memory target level only when `visible` changed from the last
/// value applied to `ctrl`.
fn sync_visibility(inner: &mut ViewInner, ctrl: &ICoreWebView2Controller, visible: bool) {
    if inner.last_visible == Some(visible) {
        return;
    }
    inner.last_visible = Some(visible);
    apply_visibility_and_memory_level(ctrl, inner.webview.as_ref(), visible);
}

fn sync_controller_bounds(hwnd: HWND, ctrl: &ICoreWebView2Controller) {
    let mut rect = RECT::default();
    // SAFETY: queries client rect of our live container `HWND`.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        // SAFETY: resizes the WebView2 controller to fill its container.
        let _ok = unsafe { ctrl.SetBounds(rect) };
    }
}

/// The size an agent's page gets when nothing has given it one (the Mac's, `agent_input.rs`).
const UNSIZED_PAGE: (i32, i32) = (1280, 800);

/// Has nobody given this container a size? A tab opened behind another is made 1 x 1 and gets its
/// place only when it is first shown, and a minimised window shrinks its pages to the same.
fn is_unsized(width: i32, height: i32) -> bool {
    width <= 1 || height <= 1
}

/// Gives an unsized page a real size before an agent uses it. In a 1 x 1 page every element is
/// outside the view: a click can't be aimed, so it was sent as a script's click, which skips the
/// check that nothing covers the target. The host's own `place` sets the true size later.
fn ensure_layout_size(hwnd: HWND) {
    let mut rect = RECT::default();
    // SAFETY: queries the client rect of our live container `HWND`.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() || !is_unsized(rect.right, rect.bottom) {
        return;
    }
    let (w, h) = UNSIZED_PAGE;
    // SAFETY: resizes our live container without moving, showing or activating it; its `WM_SIZE`
    // resizes the WebView2 controller.
    let _ok = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// Can the person see this container: shown, in a window that is not minimised?
fn is_on_screen(hwnd: HWND) -> bool {
    // SAFETY: these only read the state of our live container `HWND` and of its top window.
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(GetAncestor(hwnd, GA_ROOT)).as_bool() }
}

/// Arguments to create one WebView2 [`View`].
pub(crate) struct ViewParams {
    pub(crate) tab: Option<TabId>,
    pub(crate) surface: SurfaceId,
    pub(crate) private: bool,
    pub(crate) agent_diag: bool,
    pub(crate) store: StoreKey,
    pub(crate) env_generation: u64,
    pub(crate) initial_url: Option<SiteUrl>,
    pub(crate) is_restore: bool,
    pub(crate) restore_scroll: Option<ScrollPos>,
    pub(crate) popup_handoff: Option<PopupHandoff>,
    pub(crate) profile_dir: PathBuf,
    pub(crate) events: Events,
    pub(crate) on_accel: AcceleratorSlot,
    pub(crate) on_focus: FocusSlot,
    pub(crate) on_fullscreen: FullscreenSlot,
    pub(crate) on_context_menu: ContextMenuSlot,
    pub(crate) on_browser_exit: BrowserExitCallback,
    pub(crate) on_controller_failed: ControllerFailedCallback,
    pub(crate) open_pending: OpenPendingCallback,
    pub(crate) desk: Weak<Desk>,
    pub(crate) popups: Weak<Popups>,
    pub(crate) downloads: Weak<Downloads>,
}

impl View {
    /// Creates the container `HWND` immediately (parked under `HWND_MESSAGE`) so `native_view`
    /// can return it at once while the WebView2 controller initializes asynchronously.
    pub(crate) fn new(params: ViewParams) -> Result<View, WebError> {
        let ViewParams {
            tab,
            surface,
            private,
            agent_diag,
            store,
            env_generation,
            initial_url,
            is_restore,
            restore_scroll,
            popup_handoff,
            profile_dir,
            events,
            on_accel,
            on_focus,
            on_fullscreen,
            on_context_menu,
            on_browser_exit,
            on_controller_failed,
            open_pending,
            desk,
            popups,
            downloads,
        } = params;
        ensure_container_class()?;
        // SAFETY: `GetModuleHandleW(None)` returns the current module handle.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        // SAFETY: creates a hidden container `HWND` parented to `HWND_MESSAGE` until `HostView`
        // reparents it into GPUI's main window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EmblemWebView2Container"),
                w!(""),
                WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| WebError::new(format!("CreateWindowExW failed: {e}")))?;

        let mut pending = Vec::new();
        let seeded_url = initial_url.clone();
        if let Some(url) = initial_url {
            pending.push(PendingOp::Navigate(url));
        }

        let mut nav = NavTracker::default();
        if is_restore && seeded_url.is_some() {
            nav.arm_restore_retry();
        }

        let is_popup = tab.is_none();
        let inner = Rc::new(RefCell::new(ViewInner {
            tab,
            surface,
            private,
            agent_diag,
            store,
            env_generation,
            hwnd,
            profile_dir,
            events,
            on_accel,
            on_focus,
            on_fullscreen,
            on_context_menu,
            on_browser_exit,
            on_controller_failed,
            open_pending,
            desk,
            popups,
            downloads,
            ledger: Ledger::default(),
            download_trust: TrustTracker::new(is_popup),
            popup_handoff,
            held_events: Vec::new(),
            environment: None,
            controller: None,
            webview: None,
            find_state: FindState::default(),
            agent_frames: crate::agent::AgentFrames::default(),
            pending,
            seeded_url,
            last_url: None,
            last_title: None,
            last_visible: None,
            contains_fullscreen: false,
            pip_active: false,
            page_floats: false,
            panel_wanted: false,
            env_restart_attempted: false,
            nav,
            restore_scroll,
            scroll_nav_seq: 0,
            restore_finish_seq: None,
            pending_menu: None,
            retiring: false,
            on_retire_done: None,
            destroyed: false,
        }));

        let weak_raw = Weak::into_raw(Rc::downgrade(&inner));
        let bits = weak_raw.expose_provenance().cast_signed();
        // SAFETY: stores the `Weak` pointer in `GWLP_USERDATA`; reclaimed in `WM_NCDESTROY`.
        let _prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, bits) };

        Ok(View { inner })
    }

    pub(crate) fn surface(&self) -> SurfaceId {
        self.inner.borrow().surface
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.inner.borrow().hwnd
    }

    pub(crate) fn last_url(&self) -> Option<SiteUrl> {
        let inner = self.inner.borrow();
        inner
            .last_url
            .clone()
            .or_else(|| inner.nav.pending_url())
            .or_else(|| {
                inner.pending.iter().rev().find_map(|op| match op {
                    PendingOp::Navigate(url) => Some(url.clone()),
                    _ => None,
                })
            })
            .or_else(|| inner.seeded_url.clone())
    }

    /// Assigns `tab` to a pending popup view and replays any buffered events under `tab`.
    pub(crate) fn adopt(&self, tab: TabId) {
        let (events, held, collect_icons) = {
            let mut inner = self.inner.borrow_mut();
            inner.tab = Some(tab);
            let collect_icons = (!inner.private
                && !inner.inactive()
                && !inner.nav.is_crashed()
                && inner.last_url.is_some())
            .then(|| inner.webview.clone().map(|wv| (wv, inner.last_url.clone())))
            .flatten();
            (
                Rc::clone(&inner.events),
                std::mem::take(&mut inner.held_events),
                collect_icons,
            )
        };
        for ev in held {
            events(rebind_tab(ev, tab));
        }
        if let Some((wv, page)) = collect_icons {
            collect::icon_links(&wv, tab, page, events);
        }
    }

    /// Marks a user gesture on this view's pop-up ledger (`Effect::GestureForTest`).
    pub(crate) fn mark_gesture(&self, now: Instant) {
        self.inner.borrow().ledger.mark(now);
    }

    /// Marks that Basic Auth credentials were submitted for this view so the intermediate 401
    /// `NavigationCompleted` does not prematurely emit `LoadFinished` before Chromium retries.
    pub(crate) fn mark_auth_retrying(&self) {
        self.inner.borrow_mut().nav.on_auth_retrying();
    }

    /// Does the page float a video, as far as is known? Read just before the sleeper runs, for the
    /// tabs it would take. For a video the page floated itself the page is asked again then, and the
    /// next run of the sleeper has the answer.
    pub(crate) fn pip_active(&self) -> bool {
        let (active, ask) = {
            let inner = self.inner.borrow();
            let ask = inner.webview.clone().filter(|_| inner.page_floats);
            (inner.pip_active, ask)
        };
        if let Some(webview) = ask {
            let weak = Rc::downgrade(&self.inner);
            live_work::ask(&webview, move |answer| {
                if let (Some(rc), Some(false)) = (weak.upgrade(), answer.map(|a| a.floats)) {
                    page_video_is_back(&rc);
                }
            });
        }
        active
    }

    /// Asks the page to exit HTML5 DOM fullscreen (`document.exitFullscreen()`), used when the
    /// user switches/closes tabs or focuses chrome while a video is fullscreen.
    pub(crate) fn exit_fullscreen(&self) {
        let webview = self.inner.borrow().webview.clone();
        if let Some(wv) = webview {
            let script = w!(
                "if (document.fullscreenElement) { document.exitFullscreen().catch(() => {}); }"
            );
            // SAFETY: best-effort fire-and-forget `ExecuteScript` on live `ICoreWebView2`.
            let _ok = unsafe { wv.ExecuteScript(script, None) };
        }
    }

    /// `Effect::AskToKeep`: shows Edge's own download panel over this page, once the page is on
    /// screen. `failed` runs when it can't be shown.
    pub(crate) fn ask_to_keep(&self, failed: Box<dyn FnOnce()>) {
        self.inner.borrow_mut().panel_wanted = true;
        show_panel(Rc::downgrade(&self.inner), PANEL_TRIES, failed);
    }

    /// Is Edge's download panel open over this page?
    pub(crate) fn panel_open(&self) -> bool {
        let webview = self.inner.borrow().webview.clone();
        webview
            .and_then(|wv| wv.cast::<ICoreWebView2_9>().ok())
            .is_some_and(|wv9| is_panel_open(&wv9))
    }

    /// Does WebView2 say this page is muted? `None`: no page yet, or no answer.
    pub(crate) fn is_muted(&self) -> Option<bool> {
        let webview = self.inner.borrow().webview.clone()?;
        let wv8 = webview.cast::<ICoreWebView2_8>().ok()?;
        let mut muted = BOOL(0);
        // SAFETY: reads a flag of a live `ICoreWebView2_8` on the UI thread.
        unsafe { wv8.IsMuted(&mut muted) }.ok()?;
        Some(muted.as_bool())
    }

    /// Runs `script` via CDP `Runtime.evaluate` with `userGesture: true` (test worlds only, R9).
    pub(crate) fn eval_with_gesture_for_test(&self, script: &str) {
        let webview = self.inner.borrow().webview.clone();
        if let Some(wv) = webview {
            pip::eval_with_gesture_fire_and_forget(&wv, script);
        }
    }

    /// Resets a dead WebView2 controller/webview (after `BROWSER_PROCESS_EXITED`) on the existing
    /// container `HWND` so the tab can reload cleanly on a freshly started environment.
    pub(crate) fn reset_for_new_environment(&self, new_generation: u64) {
        let target_url = self.last_url();
        let (old_controller, desk, surface, was_fs, on_fullscreen) = {
            let mut inner = self.inner.borrow_mut();
            inner.env_generation = new_generation;
            inner.environment = None;
            inner.webview = None;
            inner.last_visible = None;
            let was_fs = std::mem::replace(&mut inner.contains_fullscreen, false);
            inner.pip_active = false;
            inner.page_floats = false;
            inner.find_state.clear();
            inner.agent_frames.clear();
            inner.nav = NavTracker::default();
            inner.pending.clear();
            if let Some(url) = target_url {
                inner.pending.push(PendingOp::Navigate(url));
            }
            (
                inner.controller.take(),
                inner.desk.upgrade(),
                inner.surface,
                was_fs,
                Rc::clone(&inner.on_fullscreen),
            )
        };
        if was_fs
            && let Ok(cb) = on_fullscreen.try_borrow()
            && let Some(handler) = cb.as_ref()
        {
            handler(surface, false);
        }
        if let Some(desk) = desk {
            desk.answer_all_of(surface);
        }
        if let Some(ctrl) = old_controller {
            // SAFETY: best-effort close of a controller whose browser process already exited.
            let _ok = unsafe { ctrl.Close() };
        }
    }

    pub(crate) fn private(&self) -> bool {
        self.inner.borrow().private
    }

    pub(crate) fn store(&self) -> StoreKey {
        self.inner.borrow().store.clone()
    }

    pub(crate) fn env_generation(&self) -> u64 {
        self.inner.borrow().env_generation
    }

    /// Requests profile erasure on this view's `ICoreWebView2` if its controller is already ready.
    pub(crate) fn request_profile_erase(&self) {
        let webview = self.inner.borrow().webview.clone();
        if let Some(wv) = webview {
            erase::request_live_profile_erase(&wv);
        }
    }

    /// Returns `Some(webview)` only if the view is live and non-crashed and can run an
    /// isolated scroll-position read before sleeping (G-08).
    pub(crate) fn webview_for_scroll(&self) -> Option<ICoreWebView2> {
        let inner = self.inner.borrow();
        if inner.inactive() || inner.nav.is_crashed() {
            return None;
        }
        inner.webview.clone()
    }

    /// Immediately detaches a sleeping view from GPUI/user interaction and stops all events while
    /// an async isolated-world scroll capture finishes (G-08), before [`View::destroy`] closes the
    /// controller and destroys the container `HWND`.
    pub(crate) fn begin_retiring(&self) {
        let (ctrl, wv, hwnd, handoff, desk, surface, was_fs, on_fullscreen) = {
            let mut inner = self.inner.borrow_mut();
            if inner.inactive() {
                return;
            }
            inner.retiring = true;
            inner.pending.clear();
            inner.held_events.clear();
            inner.restore_scroll = None;
            inner.scroll_nav_seq = inner.scroll_nav_seq.saturating_add(1);
            inner.last_visible = Some(false);
            let was_fs = std::mem::replace(&mut inner.contains_fullscreen, false);
            inner.pip_active = false;
            inner.page_floats = false;
            inner.find_state.clear();
            inner.agent_frames.clear();
            (
                inner.controller.clone(),
                inner.webview.clone(),
                inner.hwnd,
                inner.popup_handoff.take(),
                inner.desk.upgrade(),
                inner.surface,
                was_fs,
                Rc::clone(&inner.on_fullscreen),
            )
        };
        if was_fs
            && let Ok(cb) = on_fullscreen.try_borrow()
            && let Some(handler) = cb.as_ref()
        {
            handler(surface, false);
        }
        if let Some(desk) = desk {
            desk.answer_all_of(surface);
        }
        drop(handoff);
        // SAFETY: checks `IsWindow` on the UI thread before hiding the retiring container `HWND`.
        if unsafe { IsWindow(Some(hwnd)).as_bool() } {
            // SAFETY: hides the retiring view's container `HWND` immediately without reparenting
            // a live WebView2 child tree under `HWND_MESSAGE`.
            let _h = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
        if let Some(ctrl) = ctrl {
            apply_visibility_and_memory_level(&ctrl, wv.as_ref(), false);
        }
    }

    /// Defers `done` onto the UI thread's Win32 message loop (`PostMessageW`) so WebView2
    /// controller closure never runs re-entrantly inside a CDP completion COM callback.
    pub(crate) fn schedule_retire_done(&self, done: impl FnOnce() + 'static) {
        let hwnd = {
            let mut inner = self.inner.borrow_mut();
            if inner.destroyed {
                return;
            }
            inner.on_retire_done = Some(Box::new(done));
            inner.hwnd
        };
        // SAFETY: `IsWindow` verifies our container `HWND` on the UI thread; `PostMessageW` queues
        // `WM_APP_RETIRE_DONE` asynchronously without re-entering COM.
        let posted = unsafe {
            IsWindow(Some(hwnd)).as_bool()
                && PostMessageW(Some(hwnd), WM_APP_RETIRE_DONE, WPARAM(0), LPARAM(0)).is_ok()
        };
        if !posted {
            let cb = self
                .inner
                .try_borrow_mut()
                .ok()
                .and_then(|mut inner| inner.on_retire_done.take());
            if let Some(cb) = cb {
                cb();
            }
        }
    }

    /// Marks this view crashed (e.g. after `BROWSER_PROCESS_EXITED`) and returns whether a fresh
    /// `ContentCrashed` event should be emitted for it.
    pub(crate) fn mark_crashed(&self) -> bool {
        let (emitted, desk, surface, was_fs, on_fullscreen) = {
            let mut inner = self.inner.borrow_mut();
            if inner.inactive() {
                return false;
            }
            inner.restore_scroll = None;
            inner.scroll_nav_seq = inner.scroll_nav_seq.saturating_add(1);
            let was_fs = std::mem::replace(&mut inner.contains_fullscreen, false);
            inner.pip_active = false;
            inner.page_floats = false;
            inner.find_state.clear();
            inner.agent_frames.clear();
            (
                inner.nav.on_crashed(),
                inner.desk.upgrade(),
                inner.surface,
                was_fs,
                Rc::clone(&inner.on_fullscreen),
            )
        };
        if was_fs
            && let Ok(cb) = on_fullscreen.try_borrow()
            && let Some(handler) = cb.as_ref()
        {
            handler(surface, false);
        }
        if emitted && let Some(desk) = desk {
            desk.answer_all_of(surface);
        }
        emitted
    }

    /// Records `environment` on this view (used when adopting a pre-warmed controller).
    pub(crate) fn set_environment(&self, environment: &ICoreWebView2Environment) {
        let mut inner = self.inner.borrow_mut();
        if !inner.inactive() {
            inner.environment = Some(environment.clone());
        }
    }

    /// Starts async WebView2 controller creation inside `environment`.
    pub(crate) fn attach_environment(&self, environment: &ICoreWebView2Environment) {
        attach_controller(&self.inner, environment);
    }

    /// Runs `op` immediately if WebView2 is ready, or queues it until controller creation completes.
    pub(crate) fn run_or_queue(&self, op: PendingOp) {
        let (inactive, ready) = {
            let inner = self.inner.borrow();
            (inner.inactive(), inner.webview.is_some())
        };
        if inactive {
            return;
        }
        if ready {
            execute_op(&self.inner, op);
        } else {
            self.inner.borrow_mut().pending.push(op);
        }
    }

    /// Opens WebView2's non-blocking browser print preview UI (`ICoreWebView2_16::ShowPrintUI`),
    /// queueing until the controller is ready when still initializing.
    pub(crate) fn print_page(&self) -> Result<(), WebError> {
        let webview = {
            let inner = self.inner.borrow();
            if inner.inactive() {
                return Err(WebError::new("view was destroyed"));
            }
            inner.webview.clone()
        };
        if let Some(wv) = webview {
            show_print_ui(&wv)
        } else {
            self.inner.borrow_mut().pending.push(PendingOp::Print);
            Ok(())
        }
    }

    /// Closes the WebView2 controller, cancels held dialogs/deferrals, and destroys the container
    /// `HWND`.
    pub(crate) fn destroy(self) {
        let (ctrl, hwnd, handoff, desk, surface, was_fs, on_fullscreen) = {
            let mut inner = self.inner.borrow_mut();
            inner.destroyed = true;
            inner.on_retire_done = None;
            inner.pending.clear();
            inner.held_events.clear();
            inner.environment = None;
            inner.webview = None;
            inner.last_visible = None;
            let was_fs = std::mem::replace(&mut inner.contains_fullscreen, false);
            inner.pip_active = false;
            inner.page_floats = false;
            inner.find_state.clear();
            inner.agent_frames.clear();
            (
                inner.controller.take(),
                inner.hwnd,
                inner.popup_handoff.take(),
                inner.desk.upgrade(),
                inner.surface,
                was_fs,
                Rc::clone(&inner.on_fullscreen),
            )
        };
        if was_fs
            && let Ok(cb) = on_fullscreen.try_borrow()
            && let Some(handler) = cb.as_ref()
        {
            handler(surface, false);
        }
        if let Some(desk) = desk {
            desk.answer_all_of(surface);
        }
        // Dropping `handoff` completes any pending `NewWindowRequested` deferral cleanly.
        drop(handoff);
        if let Some(ctrl) = ctrl {
            // SAFETY: closes the live WebView2 controller on the UI thread.
            let _ok = unsafe { ctrl.Close() };
        }
        // SAFETY: destroys the container `HWND` if still valid.
        if unsafe { IsWindow(Some(hwnd)).as_bool() } {
            // SAFETY: `hwnd` is a live window created by `View::new`.
            let _ok = unsafe { DestroyWindow(hwnd) };
        }
    }
}

/// Launches `CreateCoreWebView2ControllerWithOptions` (with profile + InPrivate flags) on the
/// stable `HWND_MESSAGE` parking window, falling back to `CreateCoreWebView2Controller` on older
/// runtimes. `on_done` runs once on the UI thread inside `wv::guard`. Returns `true` when the
/// async request was accepted.
pub(crate) fn create_controller_on_parking(
    env: &ICoreWebView2Environment,
    store: &StoreKey,
    private: bool,
    fallback_hwnd: Option<HWND>,
    on_done: impl FnOnce(windows::core::Result<()>, Option<ICoreWebView2Controller>) + 'static,
) -> bool {
    let Some(create_hwnd) = parking_hwnd().or(fallback_hwnd) else {
        return false;
    };
    let mut done = Some(on_done);
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            wv::guard(|| {
                if let Some(cb) = done.take() {
                    cb(result, controller);
                } else if let Some(ctrl) = controller {
                    // SAFETY: duplicate completion callback; close immediately.
                    let _ok = unsafe { ctrl.Close() };
                }
            });
            Ok(())
        },
    ));

    if let Some(env10) = env::as_env10(env) {
        // SAFETY: allocates controller options on the live `ICoreWebView2Environment10`.
        if let Ok(options) = unsafe { env10.CreateCoreWebView2ControllerOptions() } {
            let profile_name = HSTRING::from(env::profile_name_for(store));
            // SAFETY: sets profile name on live `ICoreWebView2ControllerOptions`.
            let _p = unsafe { options.SetProfileName(PCWSTR::from_raw(profile_name.as_ptr())) };
            // SAFETY: sets InPrivate mode flag (R4) on live `ICoreWebView2ControllerOptions`.
            let _i = unsafe { options.SetIsInPrivateModeEnabled(private) };
            // SAFETY: creates the WebView2 controller on our stable `create_hwnd` with guarded handler.
            let res = unsafe {
                env10.CreateCoreWebView2ControllerWithOptions(create_hwnd, &options, &handler)
            };
            if res.is_ok() {
                return true;
            }
        }
    }

    // SAFETY: fallback on runtimes without Environment10; `create_hwnd` is live and `handler` guarded.
    match unsafe { env.CreateCoreWebView2Controller(create_hwnd, &handler) } {
        Ok(()) => true,
        Err(e) => {
            wv::report(&format!("CreateCoreWebView2Controller call failed: {e}"));
            false
        }
    }
}

/// Adopts an already-created `ICoreWebView2Controller` (from the launch pre-warm spare) onto
/// `inner`, attaching `env` first so native find and other environment APIs work identically to a
/// view created normally.
pub(crate) fn adopt_ready_controller(
    inner: &Rc<RefCell<ViewInner>>,
    env: &ICoreWebView2Environment,
    controller: ICoreWebView2Controller,
) {
    {
        let mut guard = inner.borrow_mut();
        if !guard.inactive() {
            guard.environment = Some(env.clone());
        }
    }
    on_controller_ready(inner, controller);
}

/// Launches `CreateCoreWebView2ControllerWithOptions` (with profile + InPrivate flags) or falls
/// back to `CreateCoreWebView2Controller` on older runtimes.
pub(crate) fn attach_controller(inner: &Rc<RefCell<ViewInner>>, env: &ICoreWebView2Environment) {
    let (inactive, hwnd, private, store) = {
        let mut guard = inner.borrow_mut();
        if !guard.inactive() {
            guard.environment = Some(env.clone());
        }
        (
            guard.inactive(),
            guard.hwnd,
            guard.private,
            guard.store.clone(),
        )
    };
    if inactive {
        return;
    }

    let weak = Rc::downgrade(inner);
    let _started = create_controller_on_parking(
        env,
        &store,
        private,
        Some(hwnd),
        move |result, controller| {
            let Some(rc) = weak.upgrade() else {
                if let Some(ctrl) = controller {
                    close_controller(ctrl);
                }
                return;
            };
            match (result, controller) {
                (Ok(()), Some(ctrl)) => on_controller_ready(&rc, ctrl),
                (Err(e), _) => {
                    wv::report(&format!("CreateCoreWebView2Controller failed: {e}"));
                    handle_controller_create_failure(&rc);
                }
                (Ok(()), None) => {
                    wv::report("CreateCoreWebView2Controller returned null");
                    handle_controller_create_failure(&rc);
                }
            }
        },
    );
}

/// Recovers a live view whose `CreateCoreWebView2Controller` failed (e.g. after all prior
/// controllers closed and `msedgewebview2.exe` exited): requests a one-shot environment restart
/// and re-attach; if the second attempt also fails, ends the load cleanly instead of hanging.
fn handle_controller_create_failure(rc: &Rc<RefCell<ViewInner>>) {
    enum Action {
        Retry(u64, ControllerFailedCallback),
        Fail(Option<SiteUrl>),
        None,
    }
    let action = {
        let mut inner = rc.borrow_mut();
        if inner.inactive() {
            Action::None
        } else if !inner.env_restart_attempted {
            inner.env_restart_attempted = true;
            Action::Retry(inner.env_generation, Rc::clone(&inner.on_controller_failed))
        } else {
            let url = inner
                .last_url
                .clone()
                .or_else(|| inner.nav.pending_url())
                .or_else(|| {
                    inner.pending.iter().rev().find_map(|op| match op {
                        PendingOp::Navigate(u) => Some(u.clone()),
                        _ => None,
                    })
                })
                .or_else(|| inner.seeded_url.clone());
            Action::Fail(url)
        }
    };
    match action {
        Action::Retry(gen_id, cb) => cb(gen_id, Rc::downgrade(rc)),
        Action::Fail(url) => {
            if url.is_some() {
                let _sent = emit_or_hold(
                    rc,
                    WebEvent::LoadFailed {
                        tab: PENDING_TAB,
                        url,
                        why: LoadFailure::Other,
                    },
                );
            }
            let _fin = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
        }
        Action::None => {}
    }
}

/// Finishes configuring a newly created `ICoreWebView2Controller`, completes any popup handoff,
/// and flushes queued operations.
fn on_controller_ready(rc: &Rc<RefCell<ViewInner>>, controller: ICoreWebView2Controller) {
    let (inactive, hwnd) = {
        let inner = rc.borrow();
        (inner.inactive(), inner.hwnd)
    };
    if inactive {
        // SAFETY: view was destroyed or retired while controller was initializing; close immediately.
        let _ok = unsafe { controller.Close() };
        return;
    }

    // SAFETY: queries `ICoreWebView2` from the live controller.
    let webview = match unsafe { controller.CoreWebView2() } {
        Ok(wv) => wv,
        Err(e) => {
            wv::report(&format!("CoreWebView2() failed: {e}"));
            return;
        }
    };

    // Configure browser settings (Plan Effect table: dialogs off, status bar off, zoom control
    // off, devtools off until W4).
    // SAFETY: reads `ICoreWebView2Settings` from the live `ICoreWebView2`.
    if let Ok(settings) = unsafe { webview.Settings() } {
        // SAFETY: disables default modal JS dialogs so Emblem owns them via `ScriptDialogOpening`.
        let _a = unsafe { settings.SetAreDefaultScriptDialogsEnabled(false) };
        // SAFETY: hides the Chromium hover status bar.
        let _b = unsafe { settings.SetIsStatusBarEnabled(false) };
        // SAFETY: disables built-in Ctrl+wheel zoom popup; Emblem owns zoom.
        let _c = unsafe { settings.SetIsZoomControlEnabled(false) };
        // SAFETY: DevTools stay off until W4 / `web_inspector` flag (R6).
        let _d = unsafe { settings.SetAreDevToolsEnabled(false) };
        // SAFETY: disables Edge's built-in error page so a failed load keeps the previous page
        // intact and lets Emblem's `WebEvent::LoadFailed` notice report the error (ADR-001).
        let _e = unsafe { settings.SetIsBuiltInErrorPageEnabled(false) };
    }

    register_event_handlers(rc, &controller, &webview);
    crate::permissions::forget_refusals(&webview);

    // Move the controller from the stable parking window into this view's real container `HWND`,
    // then sync initial bounds, visibility, and memory target level.
    // SAFETY: `hwnd` is this view's live container window on the UI thread.
    let _reparent = unsafe { controller.SetParentWindow(hwnd) };
    sync_controller_bounds(hwnd, &controller);
    // SAFETY: checks whether `HostView` has already shown the container window.
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
    apply_visibility_and_memory_level(&controller, Some(&webview), visible);

    let (queued, handoff, wv_for_handoff) = {
        let mut inner = rc.borrow_mut();
        inner.last_visible = Some(visible);
        inner.controller = Some(controller);
        inner.webview = Some(webview.clone());
        let queued = std::mem::take(&mut inner.pending);
        let handoff = inner.popup_handoff.take();
        (queued, handoff, webview)
    };

    // Complete popup handoff after event handlers are installed so immediate navigations are caught.
    if let Some(handoff) = handoff {
        handoff.complete_with_webview(&wv_for_handoff);
    }

    for op in queued {
        execute_op(rc, op);
    }
}

/// Hooks all WebView2 navigation, crash, focus, accelerator, popup, dialog, permission, and
/// external-scheme COM events, every handler wrapped in `wv::guard` (R5).
fn register_event_handlers(
    rc: &Rc<RefCell<ViewInner>>,
    controller: &ICoreWebView2Controller,
    webview: &ICoreWebView2,
) {
    // 1. NavigationStarting -> block `emblem:` internal URLs, record active navigation id & url
    {
        let weak = Rc::downgrade(rc);
        let handler = NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(args) = args else { return };
                let mut raw_uri = PWSTR::null();
                // SAFETY: `Uri` writes a `CoTaskMemAlloc` string freed by `take_pwstr`.
                let ok = unsafe { args.Uri(&mut raw_uri) }.is_ok();
                let uri = if ok && !raw_uri.is_null() {
                    take_pwstr(raw_uri)
                } else {
                    String::new()
                };
                if nav::scheme_of(&uri)
                    .as_deref()
                    .is_some_and(|s| nav::classify_scheme(s) == Scheme::Ours)
                {
                    // SAFETY: cancels an `emblem:` navigation inside WebView2 (GPUI owns internal pages).
                    let _ok = unsafe { args.SetCancel(true) };
                    return;
                }
                let mut nav_id = 0_u64;
                // SAFETY: reads `NavigationId` from live event args.
                let has_id = unsafe { args.NavigationId(&mut nav_id) }.is_ok();
                let mut redirected = BOOL(0);
                // SAFETY: reads redirect flag on live navigation args.
                let _r = unsafe { args.IsRedirected(&mut redirected) };
                let target_url = nav::safe_url(&uri);
                let mut inner = rc.borrow_mut();
                if inner.inactive() {
                    return;
                }
                if inner.last_url.is_some() {
                    inner.restore_scroll = None;
                    inner.scroll_nav_seq = inner.scroll_nav_seq.saturating_add(1);
                }
                inner
                    .download_trust
                    .on_nav_starting(&uri, redirected.as_bool());
                if has_id {
                    inner.nav.on_starting(nav_id, target_url);
                    // Another program's link (`mailto:`) leaves the page where it is.
                    if nav::classify_scheme(&nav::scheme_of(&uri).unwrap_or_default())
                        == Scheme::Web
                    {
                        inner.agent_frames.leaves();
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `NavigationStarting` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_NavigationStarting(&handler, &mut token) };
    }

    // 2. SourceChanged -> WebEvent::Committed (+ cancels dialogs of the previous document)
    {
        let weak = Rc::downgrade(rc);
        let handler = SourceChangedEventHandler::create(Box::new(move |sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(wv) = sender else { return };
                let mut new_document = BOOL(1);
                if let Some(args) = args {
                    // SAFETY: reads a flag of the live event args; it stays 1 if that fails.
                    let _r = unsafe { args.IsNewDocument(&mut new_document) };
                }
                if let Some(url) = read_source_url(&wv) {
                    let (changed, used_fallback, loads, desk, surface) = {
                        let mut inner = rc.borrow_mut();
                        if inner.inactive() || inner.nav.is_crashed() {
                            return;
                        }
                        // Ignore a fresh WebView2 controller's initial synthetic `about:blank`
                        // before its queued real URL has committed.
                        if url.as_str() == "about:blank"
                            && inner.last_url.is_none()
                            && inner
                                .seeded_url
                                .as_ref()
                                .is_some_and(|u| u.as_str() != "about:blank")
                        {
                            return;
                        }
                        inner.agent_frames.arrived();
                        let changed = inner.last_url.as_ref() != Some(&url);
                        let used_fallback = if changed {
                            inner.last_url = Some(url.clone());
                            inner.pip_active = false;
                            inner.page_floats = false;
                            inner.find_state.take_end()
                        } else {
                            false
                        };
                        let loads = new_document.as_bool() || inner.nav.in_flight();
                        (
                            changed,
                            used_fallback,
                            loads,
                            inner.desk.upgrade(),
                            inner.surface,
                        )
                    };
                    if changed {
                        find::end(&wv, used_fallback);
                        if let Some(desk) = desk {
                            desk.answer_all_of(surface);
                        }
                        let _sent = emit_or_hold(
                            &rc,
                            WebEvent::Committed {
                                tab: PENDING_TAB,
                                url,
                            },
                        );
                        // `pushState`: a new address on the same page. Nothing loads, so no
                        // `NavigationCompleted` ends the load that `Committed` begins.
                        if !loads {
                            let _sent =
                                emit_or_hold(&rc, WebEvent::LoadFinished { tab: PENDING_TAB });
                        }
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `SourceChanged` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_SourceChanged(&handler, &mut token) };
    }

    // 2b. ContentLoading -> an agent's action hears of a new document, at the same address too
    {
        let weak = Rc::downgrade(rc);
        let handler = ContentLoadingEventHandler::create(Box::new(move |_sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let inner = rc.borrow();
                if !inner.inactive() {
                    inner.agent_frames.shows_a_document();
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `ContentLoading` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_ContentLoading(&handler, &mut token) };
    }

    // 3. DocumentTitleChanged -> WebEvent::Title (deduplicated, suppressed when crashed)
    {
        let weak = Rc::downgrade(rc);
        let handler = DocumentTitleChangedEventHandler::create(Box::new(move |sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(wv) = sender else { return };
                let mut raw = PWSTR::null();
                // SAFETY: `DocumentTitle` writes a `CoTaskMemAlloc` string freed by `take_pwstr`.
                if unsafe { wv.DocumentTitle(&mut raw) }.is_ok() && !raw.is_null() {
                    let title = clip_title(&take_pwstr(raw));
                    let emit = {
                        let mut inner = rc.borrow_mut();
                        if inner.inactive()
                            || inner.nav.is_crashed()
                            || inner.last_title.as_deref() == Some(title.as_str())
                        {
                            false
                        } else {
                            inner.last_title = Some(title.clone());
                            true
                        }
                    };
                    if emit {
                        let _sent = emit_or_hold(
                            &rc,
                            WebEvent::Title {
                                tab: PENDING_TAB,
                                title,
                            },
                        );
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `DocumentTitleChanged` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_DocumentTitleChanged(&handler, &mut token) };
    }

    // 4. NavigationCompleted -> WebEvent::Committed / WebEvent::LoadFailed + WebEvent::LoadFinished
    {
        let weak = Rc::downgrade(rc);
        let handler = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let mut is_success = BOOL(1);
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                let mut http_status = 0_i32;
                let mut nav_id_raw = 0_u64;
                let mut has_id = false;
                if let Some(a) = args.as_ref() {
                    // SAFETY: reads `IsSuccess`, `WebErrorStatus`, and `NavigationId` from live args.
                    let _s = unsafe { a.IsSuccess(&mut is_success) };
                    // SAFETY: reads `WebErrorStatus` from live args.
                    let _w = unsafe { a.WebErrorStatus(&mut status) };
                    // SAFETY: reads `NavigationId` from live args.
                    has_id = unsafe { a.NavigationId(&mut nav_id_raw) }.is_ok();
                    if let Ok(a2) = a.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                        // SAFETY: reads `HttpStatusCode` from live `NavigationCompletedEventArgs2`.
                        let _h = unsafe { a2.HttpStatusCode(&mut http_status) };
                    }
                }
                let ok = is_success.as_bool();
                let source_url = sender.as_ref().and_then(read_source_url);
                let (committed, completion, icon_collect, restore_scroll, scroll_seq) = {
                    let mut inner = rc.borrow_mut();
                    if inner.inactive() {
                        return;
                    }
                    let completion = inner.nav.on_completed(
                        has_id.then_some(nav_id_raw),
                        ok,
                        status,
                        http_status,
                        source_url.clone(),
                    );
                    if completion.finished {
                        inner.agent_frames.arrived();
                    }
                    let succeeded = (ok || http_status >= 100) && completion.finished;
                    let committed = if succeeded {
                        inner.download_trust.on_page_committed();
                        source_url.clone().and_then(|url| {
                            if inner.last_url.as_ref() != Some(&url) {
                                inner.last_url = Some(url.clone());
                                Some(url)
                            } else {
                                None
                            }
                        })
                    } else {
                        if completion.retry_url.is_none() {
                            inner.restore_scroll = None;
                        }
                        None
                    };
                    let restore_scroll = if succeeded {
                        inner.restore_scroll.take()
                    } else {
                        None
                    };
                    let icon_collect = if succeeded
                        && !inner.private
                        && !inner.nav.is_crashed()
                        && let Some(tab) = inner.tab
                    {
                        Some((
                            tab,
                            inner.last_url.clone().or(source_url),
                            Rc::clone(&inner.events),
                        ))
                    } else {
                        None
                    };
                    (
                        committed,
                        completion,
                        icon_collect,
                        restore_scroll,
                        inner.scroll_nav_seq,
                    )
                };
                if let Some(retry_url) = completion.retry_url {
                    execute_op(&rc, PendingOp::Navigate(retry_url));
                    return;
                }
                if let Some(url) = committed {
                    let _sent = emit_or_hold(
                        &rc,
                        WebEvent::Committed {
                            tab: PENDING_TAB,
                            url,
                        },
                    );
                }
                if let Some((url, why)) = completion.failed {
                    let _sent = emit_or_hold(
                        &rc,
                        WebEvent::LoadFailed {
                            tab: PENDING_TAB,
                            url,
                            why,
                        },
                    );
                }
                if let (Some(wv), Some((tab, fallback_page, events))) =
                    (sender.clone(), icon_collect)
                {
                    collect::icon_links(&wv, tab, fallback_page, events);
                }
                if completion.finished {
                    if let (Some(wv), Some(pos)) = (sender, restore_scroll) {
                        arm_restore_finish(&rc, scroll_seq);
                        let rc_scroll = Rc::clone(&rc);
                        scroll::restore_isolated(&wv, pos, move || {
                            finish_restored_load(&rc_scroll, scroll_seq);
                        });
                    } else {
                        let _sent = emit_or_hold(&rc, WebEvent::LoadFinished { tab: PENDING_TAB });
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `NavigationCompleted` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_NavigationCompleted(&handler, &mut token) };
    }

    // 5. ProcessFailed -> WebEvent::ContentCrashed (renderer) or environment restart (browser)
    {
        let weak = Rc::downgrade(rc);
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let Some(a) = args.as_ref() {
                    // SAFETY: reads `ProcessFailedKind` from live event args.
                    let _k = unsafe { a.ProcessFailedKind(&mut kind) };
                }
                match nav::classify_crash(kind) {
                    CrashAction::BrowserProcessExited => {
                        let (gen_id, on_exit) = {
                            let inner = rc.borrow();
                            if inner.inactive() {
                                return;
                            }
                            (inner.env_generation, Rc::clone(&inner.on_browser_exit))
                        };
                        wv::report("WebView2 browser process exited; recreating environment");
                        on_exit(gen_id);
                    }
                    CrashAction::RendererCrashed => {
                        let (crashed, desk, popups, tab, surface) = {
                            let mut inner = rc.borrow_mut();
                            if inner.inactive() || !inner.nav.on_crashed() {
                                (false, None, None, None, inner.surface)
                            } else {
                                inner.restore_scroll = None;
                                inner.scroll_nav_seq = inner.scroll_nav_seq.saturating_add(1);
                                inner.find_state.clear();
                                inner.agent_frames.clear();
                                (
                                    true,
                                    inner.desk.upgrade(),
                                    inner.popups.upgrade(),
                                    inner.tab,
                                    inner.surface,
                                )
                            }
                        };
                        if crashed {
                            if let Some(desk) = desk {
                                desk.answer_all_of(surface);
                            }
                            if let Some((popups, tab)) = popups.zip(tab) {
                                // Handed to the engine on its next `apply` (`Popups::prune`),
                                // which moves their downloads to this tab and keeps a view
                                // that still owns one (#115).
                                popups.bury_of(tab);
                            }
                            let _sent =
                                emit_or_hold(&rc, WebEvent::ContentCrashed { tab: PENDING_TAB });
                        }
                    }
                    CrashAction::AuxiliaryProcess => {
                        wv::report(&format!(
                            "WebView2 auxiliary process exited (kind={}); continuing",
                            kind.0
                        ));
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `ProcessFailed` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_ProcessFailed(&handler, &mut token) };
    }

    // 6. Icons (F1, G-11) are collected in an isolated CDP world after `NavigationCompleted`
    //    (and once on `AdoptView`) via `collect::icon_links` so all `<link rel=icon>` and
    //    `apple-touch-icon` declarations reach `emblem_domain::icons::pick` without a low-res
    //    `FaviconChanged` racing ahead of them.

    // 6b. ContextMenuRequested (ICoreWebView2_11, G-09) -> drop Edge-only / broken items and add
    //     Emblem's "Open Link / Image / Video / Audio in New Tab" background-tab openers.
    context_menu::register(webview, rc);

    // 7. NewWindowRequested -> pending view (AdoptView/RejectView), Ctrl/middle-click background
    //    tab (G-09), or blocked popup / external scheme
    {
        let weak = Rc::downgrade(rc);
        let handler = NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(args) = args else { return };
                // Always mark handled so WebView2 never opens an unmanaged Edge popup window.
                // SAFETY: tells WebView2 that Emblem owns this new-window request.
                let _h = unsafe { args.SetHandled(true) };

                let mut raw_uri = PWSTR::null();
                // SAFETY: `Uri` writes a `CoTaskMemAlloc` string freed by `take_pwstr`.
                let uri_ok = unsafe { args.Uri(&mut raw_uri) }.is_ok();
                let uri = if uri_ok && !raw_uri.is_null() {
                    take_pwstr(raw_uri)
                } else {
                    String::new()
                };
                let mut user_init = BOOL(0);
                // SAFETY: reads Chromium's trusted user-activation flag from live event args.
                let _u = unsafe { args.IsUserInitiated(&mut user_init) };

                let has_window_features = {
                    // SAFETY: reads optional `ICoreWebView2WindowFeatures` from live event args.
                    unsafe { args.WindowFeatures() }.is_ok_and(|f| {
                        let mut has_pos = BOOL(0);
                        let mut has_size = BOOL(0);
                        // SAFETY: reads geometry flags from live `ICoreWebView2WindowFeatures`.
                        let _p = unsafe { f.HasPosition(&mut has_pos) };
                        // SAFETY: reads size flags from live `ICoreWebView2WindowFeatures`.
                        let _s = unsafe { f.HasSize(&mut has_size) };
                        has_pos.as_bool() || has_size.as_bool()
                    })
                };

                let (opener, private, store, gesture, allowed_site, room, events, open_pending) = {
                    let inner = rc.borrow();
                    if inner.inactive() {
                        return;
                    }
                    // Pending views cannot open windows of their own.
                    let Some(opener) = inner.tab else { return };
                    let now = Instant::now();
                    let gesture = inner.ledger.take_with_native(user_init.as_bool(), now);
                    let popups = inner.popups.upgrade();
                    let allowed_site = popups.as_ref().is_some_and(|p| {
                        inner
                            .last_url
                            .as_ref()
                            .and_then(popups::site_of)
                            .is_some_and(|site| p.site_allowed(&site))
                    });
                    let room = popups.as_ref().is_some_and(|p| p.has_room(opener));
                    (
                        opener,
                        inner.private,
                        inner.store.clone(),
                        gesture,
                        allowed_site,
                        room,
                        Rc::clone(&inner.events),
                        Rc::clone(&inner.open_pending),
                    )
                };

                if let Some(scheme) = nav::scheme_of(&uri) {
                    match nav::classify_scheme(&scheme) {
                        Scheme::Ours => return,
                        Scheme::Other => {
                            if let Ok(url) = ExternalUrl::parse(&uri) {
                                events(WebEvent::ExternalScheme {
                                    tab: opener,
                                    url,
                                    gesture,
                                });
                            }
                            return;
                        }
                        Scheme::Web => {}
                    }
                }

                let target_url = if uri.is_empty() {
                    None
                } else {
                    nav::safe_url(&uri)
                };

                // SAFETY: reads current Ctrl/Shift/Middle-button hardware state for Ctrl-click and
                // middle-click background tab detection (G-09).
                let (ctrl_down, shift_down, middle_down) = unsafe {
                    let ctrl = GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0
                        || GetKeyState(i32::from(VK_CONTROL.0)) < 0;
                    let shift = GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0
                        || GetKeyState(i32::from(VK_SHIFT.0)) < 0;
                    let middle = GetAsyncKeyState(i32::from(VK_MBUTTON.0)) < 0
                        || GetKeyState(i32::from(VK_MBUTTON.0)) < 0;
                    (ctrl, shift, middle)
                };
                let background = gesture::is_background_open(
                    user_init.as_bool(),
                    ctrl_down,
                    shift_down,
                    middle_down,
                    has_window_features,
                    target_url.is_some(),
                );

                let surface = if background {
                    // Background link clicks open via `Effect::CreateView` on the opener's store
                    // without holding a pending deferral or `window.opener` (matches Mac ⌘-click).
                    None
                } else {
                    match gesture::window_plan(gesture, allowed_site, room) {
                        WindowPlan::Pending => {
                            // SAFETY: takes a deferral on live `NewWindowRequested` args so the new
                            // controller can be created asynchronously and passed to `SetNewWindow`.
                            match unsafe { args.GetDeferral() } {
                                Ok(deferral) => open_pending(
                                    opener,
                                    private,
                                    store,
                                    PopupHandoff::new(args, deferral),
                                ),
                                Err(_) => None,
                            }
                        }
                        WindowPlan::NoView => None,
                    }
                };

                events(WebEvent::Opened {
                    opener,
                    surface,
                    url: target_url,
                    gesture,
                    background,
                });
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `NewWindowRequested` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_NewWindowRequested(&handler, &mut token) };
    }

    // 8. WindowCloseRequested -> WebEvent::CloseRequested or pending closed_by_page
    {
        let weak = Rc::downgrade(rc);
        let handler = WindowCloseRequestedEventHandler::create(Box::new(move |_sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let (tab, surface, events, popups) = {
                    let inner = rc.borrow();
                    if inner.inactive() {
                        return;
                    }
                    (
                        inner.tab,
                        inner.surface,
                        Rc::clone(&inner.events),
                        inner.popups.upgrade(),
                    )
                };
                if let Some(tab) = tab {
                    events(WebEvent::CloseRequested { tab });
                } else if let Some(popups) = popups {
                    let _closed = popups.close_by_page(surface);
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `WindowCloseRequested` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_WindowCloseRequested(&handler, &mut token) };
    }

    // 9. ScriptDialogOpening -> held non-blocking Dialog (Alert, Confirm, Prompt)
    {
        let weak = Rc::downgrade(rc);
        let handler = ScriptDialogOpeningEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(args) = args else { return };
                let mut kind_raw = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
                // SAFETY: reads `Kind` from live `ScriptDialogOpening` args.
                if unsafe { args.Kind(&mut kind_raw) }.is_err() {
                    return;
                }
                let script_kind = match kind_raw {
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT => ScriptKind::Alert,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => ScriptKind::Confirm,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => ScriptKind::Prompt,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD => {
                        // Never trap navigation/close behind `beforeunload`.
                        // SAFETY: accepts leave immediately on live `beforeunload` args.
                        let _ok = unsafe { args.Accept() };
                        return;
                    }
                    _ => return,
                };

                let mut raw_uri = PWSTR::null();
                // SAFETY: reads requesting frame URI freed by `take_pwstr`.
                let uri_ok = unsafe { args.Uri(&mut raw_uri) }.is_ok();
                let uri = if uri_ok && !raw_uri.is_null() {
                    take_pwstr(raw_uri)
                } else {
                    String::new()
                };
                // Refuse opaque/sandboxed frames (e.g. `about:srcdoc`) with no site to name.
                let Some(origin) = dialog::dialog_origin(&uri) else {
                    return;
                };

                let mut raw_msg = PWSTR::null();
                // SAFETY: reads dialog message string freed by `take_pwstr`.
                let msg_ok = unsafe { args.Message(&mut raw_msg) }.is_ok();
                let message = if msg_ok && !raw_msg.is_null() {
                    take_pwstr(raw_msg)
                } else {
                    String::new()
                };

                let default_text = if script_kind == ScriptKind::Prompt {
                    let mut raw_def = PWSTR::null();
                    // SAFETY: reads prompt default text freed by `take_pwstr`.
                    let def_ok = unsafe { args.DefaultText(&mut raw_def) }.is_ok();
                    if def_ok && !raw_def.is_null() {
                        take_pwstr(raw_def)
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };

                let (destroyed, surface, desk) = {
                    let inner = rc.borrow();
                    (inner.inactive(), inner.surface, inner.desk.upgrade())
                };
                if destroyed {
                    return;
                }
                let Some(desk) = desk else { return };
                // SAFETY: takes a deferral on live `ScriptDialogOpening` args so UI stays unblocked.
                let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
                    return;
                };

                let dialog_kind = match script_kind {
                    ScriptKind::Alert => DialogKind::Alert { message },
                    ScriptKind::Confirm => DialogKind::Confirm { message },
                    ScriptKind::Prompt => DialogKind::Prompt {
                        message,
                        default: default_text.clone(),
                    },
                }
                .clipped();

                let once = Once::new(Handler::Script {
                    kind: script_kind,
                    default: default_text,
                    args,
                    deferral,
                });
                let Some(id) = desk.hold(surface, once, None) else {
                    return;
                };
                if !emit_or_hold(
                    &rc,
                    WebEvent::Dialog {
                        tab: PENDING_TAB,
                        id,
                        kind: dialog_kind,
                        origin,
                    },
                ) {
                    desk.answer(id, &emblem_domain::DialogAnswer::Cancel);
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `ScriptDialogOpening` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_ScriptDialogOpening(&handler, &mut token) };
    }

    // 10. PermissionRequested -> camera and microphone: `DialogKind::Permission`, held on a
    //     deferral until the engine answers (#80: it refuses at once while
    //     `flags.site_permissions` is off, R6, and lets an allowed site through); never saved in
    //     WebView2's profile, so Emblem's settings stay the only record. MULTIPLE_AUTOMATIC_DOWNLOADS
    //     is allowed (Emblem gates it itself via `DialogKind::Download` and per-view caps inside
    //     `DownloadStarting`). Everything else is denied (R6).
    {
        let weak = Rc::downgrade(rc);
        let handler = PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(args) = args else { return };
                crate::permissions::keep_nothing(&args);
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                // SAFETY: reads `PermissionKind` from live `PermissionRequested` args.
                let _k = unsafe { args.PermissionKind(&mut kind) };
                let what = match kind {
                    k if k == COREWEBVIEW2_PERMISSION_KIND_CAMERA => Capture::Camera,
                    k if k == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Capture::Microphone,
                    k => {
                        let state =
                            if k == COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS {
                                COREWEBVIEW2_PERMISSION_STATE_ALLOW
                            } else {
                                COREWEBVIEW2_PERMISSION_STATE_DENY
                            };
                        // SAFETY: sets permission decision on live args (R6).
                        let _ok = unsafe { args.SetState(state) };
                        return;
                    }
                };
                ask_permission(&weak, args, what);
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `PermissionRequested` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_PermissionRequested(&handler, &mut token) };
    }

    // 11. BasicAuthenticationRequested (ICoreWebView2_10) -> DialogKind::BasicAuth
    if let Ok(wv10) = webview.cast::<ICoreWebView2_10>() {
        let weak = Rc::downgrade(rc);
        let handler =
            BasicAuthenticationRequestedEventHandler::create(Box::new(move |_sender, args| {
                wv::guard(|| {
                    let Some(rc) = weak.upgrade() else { return };
                    let Some(args) = args else { return };
                    let mut raw_uri = PWSTR::null();
                    // SAFETY: reads challenged URI freed by `take_pwstr`.
                    let uri_ok = unsafe { args.Uri(&mut raw_uri) }.is_ok();
                    let uri = if uri_ok && !raw_uri.is_null() {
                        take_pwstr(raw_uri)
                    } else {
                        String::new()
                    };
                    let Some(origin) = dialog::dialog_origin(&uri) else {
                        // SAFETY: cancels BasicAuth for opaque/unparseable origin.
                        let _c = unsafe { args.SetCancel(true) };
                        return;
                    };
                    let mut raw_challenge = PWSTR::null();
                    // SAFETY: reads HTTP `WWW-Authenticate` challenge string freed by `take_pwstr`.
                    let ch_ok = unsafe { args.Challenge(&mut raw_challenge) }.is_ok();
                    let challenge = if ch_ok && !raw_challenge.is_null() {
                        take_pwstr(raw_challenge)
                    } else {
                        String::new()
                    };
                    let realm = dialog::extract_realm(&challenge);
                    let host = origin.host_str().unwrap_or("").to_owned();

                    let (destroyed, surface, desk) = {
                        let inner = rc.borrow();
                        (inner.inactive(), inner.surface, inner.desk.upgrade())
                    };
                    if destroyed {
                        // SAFETY: view already destroyed; cancel auth.
                        let _c = unsafe { args.SetCancel(true) };
                        return;
                    }
                    let Some(desk) = desk else {
                        // SAFETY: desk unavailable; cancel auth.
                        let _c = unsafe { args.SetCancel(true) };
                        return;
                    };
                    // SAFETY: takes a deferral on live BasicAuth args so UI stays unblocked.
                    let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
                        // SAFETY: cancel auth when deferral cannot be acquired.
                        let _c = unsafe { args.SetCancel(true) };
                        return;
                    };
                    let once = Once::new(Handler::BasicAuth { args, deferral });
                    let Some(id) = desk.hold(surface, once, None) else {
                        return;
                    };
                    if !emit_or_hold(
                        &rc,
                        WebEvent::Dialog {
                            tab: PENDING_TAB,
                            id,
                            kind: DialogKind::BasicAuth { realm, host }.clipped(),
                            origin,
                        },
                    ) {
                        desk.answer(id, &emblem_domain::DialogAnswer::Cancel);
                    }
                });
                Ok(())
            }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `BasicAuthenticationRequested` COM handler on `ICoreWebView2_10`.
        let _ok = unsafe { wv10.add_BasicAuthenticationRequested(&handler, &mut token) };
    }

    // 12. ServerCertificateErrorDetected (ICoreWebView2_14) -> cert_excused / bypass / DialogKind::CertError
    if let Ok(wv14) = webview.cast::<ICoreWebView2_14>() {
        let weak = Rc::downgrade(rc);
        let handler =
            ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_sender, args| {
                wv::guard(|| {
                    let Some(rc) = weak.upgrade() else { return };
                    let Some(args) = args else { return };
                    let mut raw_uri = PWSTR::null();
                    // SAFETY: reads failing request URI freed by `take_pwstr`.
                    let uri_ok = unsafe { args.RequestUri(&mut raw_uri) }.is_ok();
                    let uri = if uri_ok && !raw_uri.is_null() {
                        take_pwstr(raw_uri)
                    } else {
                        String::new()
                    };
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    // SAFETY: reads `ErrorStatus` from live certificate error args.
                    let _st = unsafe { args.ErrorStatus(&mut status) };

                    let Some(req_url) = nav::safe_url(&uri) else {
                        // SAFETY: refuses unparseable certificate request URI.
                        let _a = unsafe {
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)
                        };
                        return;
                    };
                    let host = req_url.host_str().unwrap_or("");
                    if cert_excused(host) {
                        // SAFETY: excuses loopback (`localhost`, `127.0.0.0/8`, `::1`) per inv §5.
                        let _a = unsafe {
                            args.SetAction(
                                COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW,
                            )
                        };
                        return;
                    }

                    let (destroyed, private, surface, desk, active_url) = {
                        let inner = rc.borrow();
                        let active_url = inner.nav.pending_url().or_else(|| inner.last_url.clone());
                        (
                            inner.inactive(),
                            inner.private,
                            inner.surface,
                            inner.desk.upgrade(),
                            active_url,
                        )
                    };
                    if destroyed {
                        // SAFETY: view already gone; cancel certificate load.
                        let _a = unsafe {
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)
                        };
                        return;
                    }
                    let Some(desk) = desk else {
                        // SAFETY: desk gone; cancel certificate load.
                        let _a = unsafe {
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)
                        };
                        return;
                    };

                    let site = dialog::site_of_host(host);
                    if site.as_deref().is_some_and(|s| desk.bypassed(private, s)) {
                        // SAFETY: site was allowed ("Visit anyway") this run for this privacy level.
                        let _a = unsafe {
                            args.SetAction(
                                COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW,
                            )
                        };
                        return;
                    }

                    // Only ask for the active main-frame host; silently cancel subresources.
                    if !dialog::matches_main_frame_host(&req_url, active_url.as_ref()) {
                        // SAFETY: silently refuses subresource certificate errors (inv §5).
                        let _a = unsafe {
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)
                        };
                        return;
                    }
                    let (Some(origin), Some(cert_key)) = (
                        dialog::dialog_origin(req_url.as_str()),
                        dialog::host_port_key(&req_url),
                    ) else {
                        // SAFETY: refuses certificate error without valid origin/host key.
                        let _a = unsafe {
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)
                        };
                        return;
                    };

                    // SAFETY: takes a deferral on live certificate error args.
                    let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
                        // SAFETY: cancel on deferral failure.
                        let _a = unsafe {
                            args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)
                        };
                        return;
                    };
                    let once = Once::new(Handler::Cert { args, deferral });
                    let bypass_entry = site.map(|s| (private, s));
                    let Some(id) = desk.hold(surface, once, Some((cert_key, bypass_entry))) else {
                        return;
                    };
                    if !emit_or_hold(
                        &rc,
                        WebEvent::Dialog {
                            tab: PENDING_TAB,
                            id,
                            kind: DialogKind::CertError {
                                summary: dialog::cert_summary(status),
                            },
                            origin,
                        },
                    ) {
                        desk.answer(id, &emblem_domain::DialogAnswer::Cancel);
                    }
                });
                Ok(())
            }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `ServerCertificateErrorDetected` COM handler on `ICoreWebView2_14`.
        let _ok = unsafe { wv14.add_ServerCertificateErrorDetected(&handler, &mut token) };
    }

    // 13. LaunchingExternalUriScheme (ICoreWebView2_18) -> cancel + WebEvent::ExternalScheme
    if let Ok(wv18) = webview.cast::<ICoreWebView2_18>() {
        let weak = Rc::downgrade(rc);
        let handler =
            LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_sender, args| {
                wv::guard(|| {
                    let Some(rc) = weak.upgrade() else { return };
                    let Some(args) = args else { return };
                    // Always cancel: Emblem handles external apps via `Effect::OpenExternal`.
                    // SAFETY: cancels WebView2's direct shell launch so Emblem confirms first.
                    let _c = unsafe { args.SetCancel(true) };

                    let mut raw_uri = PWSTR::null();
                    // SAFETY: reads external URI string freed by `take_pwstr`.
                    let uri_ok = unsafe { args.Uri(&mut raw_uri) }.is_ok();
                    let uri = if uri_ok && !raw_uri.is_null() {
                        take_pwstr(raw_uri)
                    } else {
                        String::new()
                    };
                    let Ok(url) = ExternalUrl::parse(&uri) else {
                        return;
                    };
                    let mut user_init = BOOL(0);
                    // SAFETY: reads Chromium's trusted user-activation flag.
                    let _u = unsafe { args.IsUserInitiated(&mut user_init) };

                    let gesture = {
                        let inner = rc.borrow();
                        if inner.inactive() {
                            return;
                        }
                        inner
                            .ledger
                            .take_with_native(user_init.as_bool(), Instant::now())
                    };
                    let _sent = emit_or_hold(
                        &rc,
                        WebEvent::ExternalScheme {
                            tab: PENDING_TAB,
                            url,
                            gesture,
                        },
                    );
                });
                Ok(())
            }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `LaunchingExternalUriScheme` COM handler on `ICoreWebView2_18`.
        let _ok = unsafe { wv18.add_LaunchingExternalUriScheme(&handler, &mut token) };
    }

    // 14. GotFocus -> report page click / focus to HostView (Plan Decision 8)
    {
        let weak = Rc::downgrade(rc);
        let handler = FocusChangedEventHandler::create(Box::new(move |_sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let (surface, on_focus) = {
                    let inner = rc.borrow();
                    if inner.inactive() {
                        return;
                    }
                    (inner.surface, Rc::clone(&inner.on_focus))
                };
                if let Ok(slot) = on_focus.try_borrow()
                    && let Some(cb) = slot.as_ref()
                {
                    cb(surface);
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `GotFocus` COM event handler on live controller.
        let _ok = unsafe { controller.add_GotFocus(&handler, &mut token) };
    }

    // 15. AcceleratorKeyPressed -> forward app bindings (Ctrl+L, Ctrl+T, etc.) to GPUI (Decision 8)
    {
        let weak = Rc::downgrade(rc);
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(args) = args else { return };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                // SAFETY: reads `KeyEventKind` from live event args.
                if unsafe { args.KeyEventKind(&mut kind) }.is_err() {
                    return;
                }
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                {
                    return;
                }
                let mut vk = 0_u32;
                // SAFETY: reads `VirtualKey` from live event args.
                if unsafe { args.VirtualKey(&mut vk) }.is_err() {
                    return;
                }
                // SAFETY: `GetKeyState` reads synchronous keyboard modifier state on the UI thread.
                let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
                // SAFETY: reads Alt (`VK_MENU`) key state.
                let alt = unsafe { GetKeyState(i32::from(VK_MENU.0)) } < 0;
                // SAFETY: reads Shift (`VK_SHIFT`) key state.
                let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;

                let on_accel = {
                    let inner = rc.borrow();
                    if inner.inactive() {
                        return;
                    }
                    Rc::clone(&inner.on_accel)
                };
                let handled = on_accel
                    .try_borrow()
                    .ok()
                    .and_then(|slot| {
                        slot.as_ref().map(|cb| {
                            cb(AcceleratorKey {
                                vk,
                                ctrl,
                                alt,
                                shift,
                            })
                        })
                    })
                    .unwrap_or(false);
                if handled {
                    // SAFETY: tells WebView2 not to pass this shortcut to the web page.
                    let _ok = unsafe { args.SetHandled(true) };
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `AcceleratorKeyPressed` COM event handler on live controller.
        let _ok = unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) };
    }

    // 16. DownloadStarting (ICoreWebView2_4) -> suppress Edge bubble + route to Downloads manager
    if let Ok(wv4) = webview.cast::<ICoreWebView2_4>() {
        let weak = Rc::downgrade(rc);
        let handler = DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(args) = args else { return };
                let uri = {
                    // SAFETY: queries download operation URI before taking the view borrow.
                    unsafe { args.DownloadOperation() }
                        .ok()
                        .and_then(|op| {
                            let mut raw = PWSTR::null();
                            // SAFETY: `Uri` writes a `CoTaskMemAlloc` string freed by `take_pwstr`.
                            if unsafe { op.Uri(&mut raw) }.is_ok() && !raw.is_null() {
                                Some(take_pwstr(raw))
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default()
                };
                let (downloads, source) = {
                    let mut inner = rc.borrow_mut();
                    if inner.inactive() {
                        // SAFETY: suppresses and cancels download on an already-destroyed or retiring view.
                        let _h = unsafe { args.SetHandled(true) };
                        // SAFETY: cancels download on an already-destroyed or retiring view.
                        let _c = unsafe { args.SetCancel(true) };
                        return;
                    }
                    let now = Instant::now();
                    let gesture_taken = inner.ledger.take(now);
                    let trusted =
                        inner
                            .download_trust
                            .consume_download_trust(&uri, gesture_taken, now);
                    let page = inner.last_url.clone().filter(|u| u.host_str().is_some());
                    let source = DownloadSource {
                        tab: inner.tab,
                        surface: inner.surface,
                        trusted,
                        private: inner.private,
                        store: inner.store.clone(),
                        page,
                    };
                    (inner.downloads.upgrade(), source)
                };
                if let Some(downloads) = downloads {
                    downloads.on_starting(source, args);
                } else {
                    // SAFETY: engine dropped; suppress and cancel cleanly.
                    let _h = unsafe { args.SetHandled(true) };
                    // SAFETY: cancels download when downloads manager is gone.
                    let _c = unsafe { args.SetCancel(true) };
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `DownloadStarting` COM handler on live `ICoreWebView2_4`.
        let _ok = unsafe { wv4.add_DownloadStarting(&handler, &mut token) };
    }

    // 17. IsDefaultDownloadDialogOpenChanged (ICoreWebView2_9): Edge opens its panel by itself for a
    //     download that is not `Handled` (a program, #84). It closes unless the person asked for it.
    if let Ok(wv9) = webview.cast::<ICoreWebView2_9>() {
        let weak = Rc::downgrade(rc);
        let handler =
            IsDefaultDownloadDialogOpenChangedEventHandler::create(Box::new(move |sender, _| {
                wv::guard(|| {
                    let Some(rc) = weak.upgrade() else { return };
                    let Some(wv9) = sender.and_then(|s| s.cast::<ICoreWebView2_9>().ok()) else {
                        return;
                    };
                    let open = is_panel_open(&wv9);
                    let wanted = {
                        let Ok(mut inner) = rc.try_borrow_mut() else {
                            return;
                        };
                        let wanted = inner.panel_wanted;
                        inner.panel_wanted = wanted && open;
                        wanted
                    };
                    if open && !wanted {
                        // SAFETY: closes Edge's panel over this live page, on the UI thread.
                        let _ok = unsafe { wv9.CloseDefaultDownloadDialog() };
                    }
                });
                Ok(())
            }));
        let mut token = 0_i64;
        // SAFETY: registers a guarded COM event handler on a live `ICoreWebView2_9`.
        let _ok = unsafe { wv9.add_IsDefaultDownloadDialogOpenChanged(&handler, &mut token) };
    }

    // 14. ContainsFullScreenElementChanged -> host borderless fullscreen & chrome hiding
    {
        let weak = Rc::downgrade(rc);
        let handler =
            ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _args| {
                wv::guard(|| {
                    let Some(rc) = weak.upgrade() else { return };
                    let Some(wv) = sender else { return };
                    let mut raw = BOOL(0);
                    // SAFETY: queries `ContainsFullScreenElement` on live `ICoreWebView2`.
                    if unsafe { wv.ContainsFullScreenElement(&mut raw) }.is_err() {
                        return;
                    }
                    let active = raw.as_bool();
                    let (changed, surface, on_fullscreen) = {
                        let mut inner = rc.borrow_mut();
                        if inner.inactive() {
                            return;
                        }
                        let changed = inner.contains_fullscreen != active;
                        inner.contains_fullscreen = active;
                        (changed, inner.surface, Rc::clone(&inner.on_fullscreen))
                    };
                    if changed
                        && let Ok(cb) = on_fullscreen.try_borrow()
                        && let Some(handler) = cb.as_ref()
                    {
                        handler(surface, active);
                    }
                });
                Ok(())
            }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `ContainsFullScreenElementChanged` COM handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_ContainsFullScreenElementChanged(&handler, &mut token) };
    }

    // 15. Picture-in-Picture leave notification from isolated CDP world (`Runtime.bindingCalled`)
    {
        let weak = Rc::downgrade(rc);
        pip::register_leave_receiver(webview, move || {
            let Some(rc) = weak.upgrade() else { return };
            let should_emit = {
                let mut inner = rc.borrow_mut();
                if inner.inactive() {
                    return;
                }
                inner.pip_active = false;
                inner.page_floats = false;
                true
            };
            if should_emit {
                let _sent = emit_or_hold(
                    &rc,
                    WebEvent::PipChanged {
                        tab: PENDING_TAB,
                        active: false,
                    },
                );
            }
        });
    }

    // 15b. IsDocumentPlayingAudioChanged (ICoreWebView2_8) -> Sound (#114).
    if let Ok(wv8) = webview.cast::<ICoreWebView2_8>() {
        let weak = Rc::downgrade(rc);
        let handler = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |wv, _| {
            wv::guard(|| {
                let (Some(rc), Some(webview)) = (weak.upgrade(), wv) else {
                    return;
                };
                let _sent = emit_or_hold(
                    &rc,
                    WebEvent::Sound {
                        tab: PENDING_TAB,
                        playing: plays_sound(&webview),
                    },
                );
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers a guarded COM event handler on a live `ICoreWebView2_8`.
        let _ok = unsafe { wv8.add_IsDocumentPlayingAudioChanged(&handler, &mut token) };
    }

    // 16. Phase 2b CDP console + network capture (test worlds only).
    if rc.borrow().agent_diag {
        let events = Rc::clone(&rc.borrow().events);
        let weak = Rc::downgrade(rc);
        crate::agent_diag::install_cdp_diag(webview, &events, move || {
            weak.upgrade().and_then(|r| {
                let inner = r.borrow();
                if inner.inactive() { None } else { inner.tab }
            })
        });
    }
}

pub(crate) fn read_source_url(webview: &ICoreWebView2) -> Option<SiteUrl> {
    let mut raw = PWSTR::null();
    // SAFETY: `Source` writes a `CoTaskMemAlloc` string freed immediately by `take_pwstr`.
    if unsafe { webview.Source(&mut raw) }.is_err() || raw.is_null() {
        return None;
    }
    let text = take_pwstr(raw);
    nav::safe_url(&text)
}

/// The page was let use the camera or the microphone. WebView2 says neither whether it does nor when
/// it stops, so it counts as capturing until it loads another document (#114).
pub(crate) fn may_capture(rc: &Rc<RefCell<ViewInner>>) {
    let _sent = emit_or_hold(
        rc,
        WebEvent::Capturing {
            tab: PENDING_TAB,
            on: true,
        },
    );
}

/// The video the page floated itself is back in it.
fn page_video_is_back(rc: &Rc<RefCell<ViewInner>>) {
    {
        let mut inner = rc.borrow_mut();
        if !inner.page_floats {
            return;
        }
        inner.page_floats = false;
        inner.pip_active = false;
    }
    let _sent = emit_or_hold(
        rc,
        WebEvent::PipChanged {
            tab: PENDING_TAB,
            active: false,
        },
    );
}

/// `IsDocumentPlayingAudio`: true while the page is audible, muted or not.
fn plays_sound(webview: &ICoreWebView2) -> bool {
    let mut playing = windows::core::BOOL(0);
    webview.cast::<ICoreWebView2_8>().is_ok_and(|wv8| {
        // SAFETY: reads a property of a live `ICoreWebView2_8` on the UI thread.
        unsafe { wv8.IsDocumentPlayingAudio(&mut playing) }.is_ok()
    }) && playing.as_bool()
}

/// A page's camera or microphone request (#80, step 10 of `register_event_handlers`): kept on a
/// deferral in the `Desk` and sent to the engine as `DialogKind::Permission`, which answers it
/// (`Effect::AnswerDialog`: refused at once while the flag is off or for a site with no host,
/// allowed at once for a site already allowed, else after the person's answer). Denied at once
/// when the request names no origin a person could judge, or the view is going. WebView2 is told
/// not to save the answer in its profile, so the next request asks Emblem again.
fn ask_permission(
    weak: &std::rc::Weak<RefCell<ViewInner>>,
    args: ICoreWebView2PermissionRequestedEventArgs,
    what: Capture,
) {
    let deny = |args: &ICoreWebView2PermissionRequestedEventArgs| {
        // SAFETY: denies the request on live `PermissionRequested` args.
        let _ok = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
    };
    let Some(rc) = weak.upgrade() else {
        return deny(&args);
    };
    let mut raw_uri = PWSTR::null();
    // SAFETY: reads the requesting frame's URI, freed by `take_pwstr`.
    let uri_ok = unsafe { args.Uri(&mut raw_uri) }.is_ok();
    let uri = if uri_ok && !raw_uri.is_null() {
        take_pwstr(raw_uri)
    } else {
        String::new()
    };
    let Some(origin) = dialog::dialog_origin(&uri) else {
        return deny(&args);
    };
    let (inactive, surface, desk) = {
        let inner = rc.borrow();
        (inner.inactive(), inner.surface, inner.desk.upgrade())
    };
    let Some(desk) = desk.filter(|_| !inactive) else {
        return deny(&args);
    };
    // SAFETY: takes a deferral on live args so the UI thread is not blocked while the person
    // decides.
    let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
        return deny(&args);
    };
    let once = Once::new(Handler::Permission { args, deferral });
    let Some(id) = desk.hold(surface, once, None) else {
        return; // past the cap: `hold` answered it with a cancel (a denial)
    };
    if !emit_or_hold(
        &rc,
        WebEvent::Dialog {
            tab: PENDING_TAB,
            id,
            kind: DialogKind::Permission { what },
            origin,
        },
    ) {
        desk.answer(id, &emblem_domain::DialogAnswer::Cancel);
    }
}

/// Runs an operation against a live WebView2 controller/webview.
fn execute_op(rc: &Rc<RefCell<ViewInner>>, op: PendingOp) {
    let (inactive, webview, controller, environment, events, profile_dir, desk, surface) = {
        let mut inner = rc.borrow_mut();
        if inner.inactive() {
            return;
        }
        if matches!(
            op,
            PendingOp::Navigate(_)
                | PendingOp::Reload
                | PendingOp::ReloadFromOrigin
                | PendingOp::Back
                | PendingOp::Forward
                | PendingOp::Stop
        ) {
            if inner.last_url.is_some() {
                inner.restore_scroll = None;
            }
            inner.scroll_nav_seq = inner.scroll_nav_seq.saturating_add(1);
        }
        (
            inner.inactive(),
            inner.webview.clone(),
            inner.controller.clone(),
            inner.environment.clone(),
            Rc::clone(&inner.events),
            inner.profile_dir.clone(),
            inner.desk.upgrade(),
            inner.surface,
        )
    };
    if inactive {
        return;
    }
    let Some(webview) = webview else { return };

    // Outside the borrow above: the resize sends `WM_SIZE` to our own window procedure.
    if matches!(
        op,
        PendingOp::AgentSnapshot(_)
            | PendingOp::AgentAct(_)
            | PendingOp::AgentFillForm(_)
            | PendingOp::AgentWaitFor(_)
            | PendingOp::AgentFindRefs(_)
    ) {
        let hwnd = rc.borrow().hwnd;
        ensure_layout_size(hwnd);
    }

    // Cancel held dialogs before starting a navigation so an `alert` never blocks leaving the page.
    if matches!(
        op,
        PendingOp::Navigate(_)
            | PendingOp::Reload
            | PendingOp::ReloadFromOrigin
            | PendingOp::Back
            | PendingOp::Forward
    ) && let Some(desk) = desk
    {
        desk.answer_all_of(surface);
    }

    match op {
        PendingOp::Navigate(url) => {
            rc.borrow_mut().download_trust.on_engine_navigate(&url);
            let wide = HSTRING::from(url.as_str());
            // SAFETY: navigates live `ICoreWebView2` to a NUL-terminated `HSTRING` URL.
            if let Err(e) = unsafe { webview.Navigate(PCWSTR::from_raw(wide.as_ptr())) } {
                wv::report(&format!("Navigate failed: {e}"));
                let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
            }
        }
        PendingOp::Reload => {
            rc.borrow_mut().download_trust.on_engine_reload();
            // SAFETY: reloads live `ICoreWebView2`.
            if let Err(e) = unsafe { webview.Reload() } {
                wv::report(&format!("Reload failed: {e}"));
                let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
            }
        }
        PendingOp::ReloadFromOrigin => {
            rc.borrow_mut().download_trust.on_engine_reload();
            let wv_fallback = webview.clone();
            let weak = Rc::downgrade(rc);
            let handler =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, _json| {
                    wv::guard(|| {
                        if res.is_err() {
                            // SAFETY: fallback to plain reload if CDP `Page.reload` fails.
                            if let Err(e) = unsafe { wv_fallback.Reload() } {
                                wv::report(&format!("ReloadFromOrigin fallback failed: {e}"));
                                if let Some(rc) = weak.upgrade() {
                                    let _sent = emit_or_hold(
                                        &rc,
                                        WebEvent::LoadFinished { tab: PENDING_TAB },
                                    );
                                }
                            }
                        }
                    });
                    Ok(())
                }));
            // SAFETY: calls Chromium DevTools `Page.reload({"ignoreCache":true})` on a live
            // `ICoreWebView2` with a `wv::guard`-wrapped handler.
            let res = unsafe {
                webview.CallDevToolsProtocolMethod(
                    w!("Page.reload"),
                    w!(r#"{"ignoreCache":true}"#),
                    &handler,
                )
            };
            if let Err(e) = res {
                wv::report(&format!(
                    "CallDevToolsProtocolMethod(Page.reload) failed: {e}; falling back to Reload"
                ));
                // SAFETY: fallback reload on live `ICoreWebView2`.
                if let Err(e2) = unsafe { webview.Reload() } {
                    wv::report(&format!("ReloadFromOrigin fallback failed: {e2}"));
                    let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
                }
            }
        }
        PendingOp::Back => {
            let mut can = BOOL(0);
            // SAFETY: queries `CanGoBack` on live `ICoreWebView2`.
            let allowed = unsafe { webview.CanGoBack(&mut can) }.is_ok() && can.as_bool();
            if allowed {
                // SAFETY: navigates back in live `ICoreWebView2`.
                if let Err(e) = unsafe { webview.GoBack() } {
                    wv::report(&format!("GoBack failed: {e}"));
                    let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
                }
            } else {
                let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
            }
        }
        PendingOp::Forward => {
            let mut can = BOOL(0);
            // SAFETY: queries `CanGoForward` on live `ICoreWebView2`.
            let allowed = unsafe { webview.CanGoForward(&mut can) }.is_ok() && can.as_bool();
            if allowed {
                // SAFETY: navigates forward in live `ICoreWebView2`.
                if let Err(e) = unsafe { webview.GoForward() } {
                    wv::report(&format!("GoForward failed: {e}"));
                    let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
                }
            } else {
                let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
            }
        }
        PendingOp::Stop => {
            // SAFETY: stops current load in live `ICoreWebView2`.
            let _ok = unsafe { webview.Stop() };
            let _sent = emit_or_hold(rc, WebEvent::LoadFinished { tab: PENDING_TAB });
        }
        PendingOp::Eval {
            script,
            reply,
            max_units,
        } => {
            let wide = HSTRING::from(script);
            let ev = Rc::clone(&events);
            let handler = ExecuteScriptCompletedHandler::create(Box::new(move |res, json_text| {
                wv::guard(|| {
                    let value = match res {
                        Ok(()) => decode_eval_json(&json_text, max_units),
                        Err(e) => Err(format!("ExecuteScript failed: {e}")),
                    };
                    ev(WebEvent::EvalResult { reply, value });
                });
                Ok(())
            }));
            // SAFETY: executes script on live `ICoreWebView2` with a `wv::guard`-wrapped handler.
            let res = unsafe { webview.ExecuteScript(PCWSTR::from_raw(wide.as_ptr()), &handler) };
            if let Err(e) = res {
                events(WebEvent::EvalResult {
                    reply,
                    value: Err(format!("ExecuteScript call failed: {e}")),
                });
            }
        }
        PendingOp::Screenshot { name, reply } => {
            capture_screenshot(&webview, profile_dir, name, reply, events);
        }
        PendingOp::AgentSnapshot(req) => {
            let frames = rc.borrow().agent_frames.clone();
            crate::agent::snapshot_tab(&webview, &frames, req, events);
        }
        PendingOp::AgentAct(req) => {
            let frames = rc.borrow().agent_frames.clone();
            let hwnd = rc.borrow().hwnd;
            crate::agent::act_on_tab(&webview, &frames, is_on_screen(hwnd), req, events);
        }
        PendingOp::AgentFillForm(req) => {
            let frames = rc.borrow().agent_frames.clone();
            crate::agent::fill_form_on_tab(&webview, &frames, req, events);
        }
        PendingOp::AgentFacts(req) => {
            let frames = rc.borrow().agent_frames.clone();
            crate::agent::facts_on_tab(&webview, &frames, req, events);
        }
        PendingOp::AgentCancel(reply) => {
            let frames = rc.borrow().agent_frames.clone();
            crate::agent::cancel_on_tab(&webview, &frames, reply);
        }
        PendingOp::AgentWaitFor(req) => {
            let frames = rc.borrow().agent_frames.clone();
            crate::agent::wait_for_on_tab(&webview, &frames, req, events);
        }
        PendingOp::AgentFindRefs(req) => {
            let frames = rc.borrow().agent_frames.clone();
            crate::agent::find_refs_on_tab(&webview, &frames, req, events);
        }
        PendingOp::AgentScreenshot(req) => {
            crate::agent::screenshot_with_marks(&webview, profile_dir, req, events);
        }
        PendingOp::AgentNetworkBody {
            request_id,
            body,
            max_bytes,
            reply,
        } => {
            let events_cb = Rc::clone(&events);
            crate::agent_diag::fetch_network_body(
                &webview,
                &request_id,
                body,
                max_bytes,
                move |value| {
                    events_cb(WebEvent::EvalResult { reply, value });
                },
            );
        }
        PendingOp::AgentStorage {
            kind,
            key,
            script,
            reply,
        } => {
            let current_url = rc.borrow().last_url.as_ref().map(|u| u.as_str().to_owned());
            let events_cb = Rc::clone(&events);
            crate::agent_diag::collect_storage(
                &webview,
                kind,
                key,
                script,
                current_url,
                move |value| {
                    events_cb(WebEvent::EvalResult { reply, value });
                },
            );
        }
        PendingOp::SetZoom(permille) => {
            if let Some(ctrl) = controller {
                let factor = (f64::from(permille) / 1000.0).clamp(0.25, 5.0);
                // SAFETY: sets zoom factor on live `ICoreWebView2Controller`.
                let _ok = unsafe { ctrl.SetZoomFactor(factor) };
            }
        }
        PendingOp::SetMuted(muted) => {
            if let Ok(wv8) = webview.cast::<ICoreWebView2_8>() {
                // SAFETY: sets a property of a live `ICoreWebView2_8` on the UI thread.
                let _ok = unsafe { wv8.SetIsMuted(muted) };
            }
        }
        PendingOp::Find {
            query,
            case,
            word,
            step,
            reply,
        } => {
            let (can_step_native, fallback_cursor) = {
                let inner = rc.borrow();
                (
                    inner.find_state.can_step_native(query.as_str(), case, word),
                    inner
                        .find_state
                        .prepare_fallback(query.as_str(), case, word, step),
                )
            };
            let mode = find::run(
                &webview,
                environment.as_ref(),
                can_step_native,
                fallback_cursor,
                FindRequest {
                    query: &query,
                    case,
                    word,
                    step,
                    reply,
                },
                events,
            );
            rc.borrow_mut()
                .find_state
                .apply_mode(query.as_str(), case, word, mode);
        }
        PendingOp::FindEnd => {
            let used_fallback = rc.borrow_mut().find_state.take_end();
            find::end(&webview, used_fallback);
        }
        PendingOp::PictureInPicture { only_start, reply } => {
            let weak = Rc::downgrade(rc);
            pip::request(&webview, only_start, move |answer| {
                if let Some(rc) = weak.upgrade() {
                    let mut inner = rc.borrow_mut();
                    if !inner.inactive() {
                        match answer {
                            PipAnswer::Started => inner.pip_active = true,
                            PipAnswer::Stopped | PipAnswer::NoVideo | PipAnswer::Denied => {
                                inner.pip_active = false;
                                inner.page_floats = false;
                            }
                            PipAnswer::Error => {}
                        }
                    }
                }
                events(WebEvent::PipResult { reply, answer });
            });
        }
        PendingOp::AskLiveWork { ask } => {
            let weak = Rc::downgrade(rc);
            live_work::ask(&webview, move |answer| {
                let Some(rc) = weak.upgrade() else { return };
                // Could not find out: treated as text that would be lost.
                let (text, floats) = answer.map_or((true, false), |a| (a.text, a.floats));
                {
                    let mut inner = rc.borrow_mut();
                    if floats && !inner.inactive() && !inner.pip_active {
                        inner.pip_active = true;
                        inner.page_floats = true;
                    }
                }
                let _sent = emit_or_hold(
                    &rc,
                    WebEvent::LiveWork {
                        tab: PENDING_TAB,
                        ask,
                        text,
                        floats,
                    },
                );
            });
        }
        PendingOp::Print => {
            if let Err(e) = show_print_ui(&webview) {
                wv::report(&format!("queued print failed: {e}"));
            }
        }
        PendingOp::StartDownload(url) => {
            rc.borrow_mut()
                .download_trust
                .expect_start_download(&url, Instant::now());
            let wide = HSTRING::from(url.as_str());
            // SAFETY: triggers WebView2 download by navigating live `ICoreWebView2` to the
            // expected download URL (Plan Effect table: `StartDownload`).
            if let Err(e) = unsafe { webview.Navigate(PCWSTR::from_raw(wide.as_ptr())) } {
                wv::report(&format!("StartDownload Navigate failed: {e}"));
            }
        }
        PendingOp::KillContent => {
            // `Page.crash` terminates the renderer before CDP can reply, so its completion handler
            // routinely receives an error when the crash succeeds; keep it guarded and quiet.
            let handler =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_res, _json| {
                    wv::guard(|| {});
                    Ok(())
                }));
            // SAFETY: calls Chromium DevTools `Page.crash` on a live `ICoreWebView2` in a test
            // world with a `wv::guard`-wrapped handler.
            let res =
                unsafe { webview.CallDevToolsProtocolMethod(w!("Page.crash"), w!("{}"), &handler) };
            if let Err(e) = res {
                wv::report(&format!(
                    "CallDevToolsProtocolMethod(Page.crash) failed: {e}"
                ));
            }
        }
    }
}

/// Opens WebView2's non-blocking browser print preview UI on `webview` (`Ctrl+P` / `page.print`).
fn show_print_ui(webview: &ICoreWebView2) -> Result<(), WebError> {
    let wv16 = webview
        .cast::<ICoreWebView2_16>()
        .map_err(|e| WebError::new(format!("ICoreWebView2_16 unavailable for print: {e}")))?;
    // SAFETY: invokes non-blocking browser print preview UI on a live `ICoreWebView2_16`.
    unsafe { wv16.ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER) }
        .map_err(|e| WebError::new(format!("ShowPrintUI failed: {e}")))
}

/// Decodes WebView2's JSON-encoded `ExecuteScript` result and enforces `max_units`.
pub(crate) fn decode_eval_json(raw: &str, max_units: usize) -> Result<String, String> {
    let text = match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::String(s)) => s,
        Ok(serde_json::Value::Null) => String::new(),
        Ok(other) => other.to_string(),
        Err(_) => raw.to_owned(),
    };
    if text.encode_utf16().count() > max_units {
        return Err(format!("eval result exceeds {max_units} UTF-16 units"));
    }
    Ok(text)
}

/// Captures a PNG preview of `webview` into memory and delivers the raw PNG bytes (or `None` on
/// COM/stream failure) once to `done` on the UI thread inside `wv::guard`.
pub(crate) fn capture_png_bytes(
    webview: &ICoreWebView2,
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) {
    type DoneSlot = Rc<RefCell<Option<Box<dyn FnOnce(Option<Vec<u8>>)>>>>;
    let slot: DoneSlot = Rc::new(RefCell::new(Some(Box::new(done))));
    // SAFETY: allocates an in-memory COM `IStream` freed automatically when released.
    let stream: IStream = match unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) } {
        Ok(s) => s,
        Err(e) => {
            wv::report(&format!("CreateStreamOnHGlobal failed: {e}"));
            if let Some(f) = slot.borrow_mut().take() {
                f(None);
            }
            return;
        }
    };
    let stream_read = stream.clone();
    let slot_cb = Rc::clone(&slot);
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |res| {
        wv::guard(|| {
            let Some(f) = slot_cb.borrow_mut().take() else {
                return;
            };
            let bytes = if res.is_ok() {
                read_stream_bytes(&stream_read)
            } else {
                None
            };
            f(bytes);
        });
        Ok(())
    }));
    // SAFETY: captures a PNG preview into our live `IStream` with a `wv::guard`-wrapped handler.
    let call_res = unsafe {
        webview.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        )
    };
    if let Err(e) = call_res {
        wv::report(&format!("CapturePreview call failed: {e}"));
        if let Some(f) = slot.borrow_mut().take() {
            f(None);
        }
    }
}

fn capture_screenshot(
    webview: &ICoreWebView2,
    profile_dir: PathBuf,
    name: String,
    reply: ReplyId,
    events: Events,
) {
    capture_png_bytes(webview, move |bytes| {
        let ok = bytes
            .and_then(|b| snapshot::write_screenshot(&profile_dir, &name, &b).ok())
            .is_some();
        events(WebEvent::ScreenshotDone { reply, ok });
    });
}

fn read_stream_bytes(stream: &IStream) -> Option<Vec<u8>> {
    // SAFETY: rewinds our private in-memory `IStream` to byte 0 before reading.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }.ok()?;
    let mut out = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        let mut read = 0_u32;
        // SAFETY: reads up to `chunk.len()` bytes into `chunk` from our live `IStream`.
        let hr = unsafe {
            stream.Read(
                chunk.as_mut_ptr().cast(),
                u32::try_from(chunk.len()).ok()?,
                Some(&mut read),
            )
        };
        if hr.is_err() {
            return None;
        }
        let n = usize::try_from(read).ok()?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_SCREENSHOT_BYTES {
            return None;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_page_nobody_sized_is_given_a_size() {
        assert!(super::is_unsized(1, 1));
        assert!(super::is_unsized(0, 600));
        assert!(!super::is_unsized(2, 2));
        assert!(!super::is_unsized(484, 746));
    }

    #[test]
    fn restore_finish_is_claimed_once_by_whichever_comes_first() {
        // The scroll restore's callback comes first: the fallback timer then finds nothing.
        let mut pending = Some(3);
        assert!(claim_restore_finish(&mut pending, 3));
        assert!(!claim_restore_finish(&mut pending, 3));
        assert_eq!(pending, None);
        // A stale callback (an older load) neither sends nor eats the current load's claim.
        let mut pending = Some(5);
        assert!(!claim_restore_finish(&mut pending, 4));
        assert_eq!(pending, Some(5));
        assert!(claim_restore_finish(&mut pending, 5));
        // Nothing armed: nothing to send.
        let mut pending = None;
        assert!(!claim_restore_finish(&mut pending, 0));
    }

    #[test]
    fn decode_eval_json_unwraps_strings_and_enforces_limit() {
        assert_eq!(decode_eval_json(r#""hello""#, 16), Ok("hello".to_owned()));
        assert_eq!(decode_eval_json("null", 16), Ok(String::new()));
        assert_eq!(decode_eval_json("42", 16), Ok("42".to_owned()));
        assert!(decode_eval_json(r#""too long""#, 4).is_err());
    }

    #[test]
    fn clip_title_caps_at_1000_chars_matching_mac() {
        assert_eq!(clip_title(""), "");
        assert_eq!(clip_title("Emblem"), "Emblem");
        let exact = "a".repeat(MAX_TITLE_CHARS);
        assert_eq!(clip_title(&exact), exact);

        let over = "a".repeat(MAX_TITLE_CHARS + 50);
        let clipped = clip_title(&over);
        assert_eq!(clipped.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(clipped.ends_with("a\u{2026}"));

        // Multi-byte UTF-8 (Thai and emoji) clips cleanly by char count.
        let thai = "\u{0e01}".repeat(MAX_TITLE_CHARS + 5);
        let clipped_thai = clip_title(&thai);
        assert_eq!(clipped_thai.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(clipped_thai.ends_with('\u{2026}'));

        let emoji = "\u{1f600}".repeat(MAX_TITLE_CHARS + 2);
        let clipped_emoji = clip_title(&emoji);
        assert_eq!(clipped_emoji.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(clipped_emoji.ends_with('\u{2026}'));
    }

    #[test]
    fn rebind_tab_updates_buffered_view_events() {
        let url = SiteUrl::parse("https://popup.example/").unwrap();
        assert_eq!(
            rebind_tab(
                WebEvent::Committed {
                    tab: PENDING_TAB,
                    url: url.clone(),
                },
                TabId(7)
            ),
            WebEvent::Committed { tab: TabId(7), url }
        );
        assert_eq!(
            rebind_tab(
                WebEvent::Title {
                    tab: PENDING_TAB,
                    title: "Hi".to_owned(),
                },
                TabId(7)
            ),
            WebEvent::Title {
                tab: TabId(7),
                title: "Hi".to_owned(),
            }
        );
        assert_eq!(
            rebind_tab(WebEvent::LoadFinished { tab: PENDING_TAB }, TabId(7)),
            WebEvent::LoadFinished { tab: TabId(7) }
        );
    }
}
