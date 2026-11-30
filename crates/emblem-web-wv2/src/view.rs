//! One WebView2 page view: its Win32 container `HWND` (initially parked under `HWND_MESSAGE`
//! until `HostView::place` reparents it into GPUI's window), its `ICoreWebView2Controller` and
//! `ICoreWebView2`, queued operations while async creation completes, background memory-target
//! throttling, `NavigationStarting` / `NavigationCompleted` (`LoadFailed`), `ProcessFailed`
//! (`ContentCrashed` + browser-process recovery), and `KillContentForTest` (`Page.crash`), all
//! wrapped in `wv::guard` (R5, ADR-007).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;

use emblem_domain::IconLink;
use emblem_engine::{WebError, WebEvent};
use emblem_primitives::{ReplyId, SiteUrl, StoreKey, SurfaceId, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, COREWEBVIEW2_KEY_EVENT_KIND,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_WEB_ERROR_STATUS, ICoreWebView2, ICoreWebView2_15, ICoreWebView2_19,
    ICoreWebView2Controller, ICoreWebView2Environment,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
    CapturePreviewCompletedHandler, CreateCoreWebView2ControllerCompletedHandler,
    DocumentTitleChangedEventHandler, ExecuteScriptCompletedHandler, FaviconChangedEventHandler,
    FocusChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, SourceChangedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, HWND_MESSAGE, IsWindow, IsWindowVisible, RegisterClassW, SetWindowLongPtrW,
    WM_NCDESTROY, WM_SETFOCUS, WM_SHOWWINDOW, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_POPUP,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::nav::{self, CrashAction, NavTracker, Scheme};
use crate::{AcceleratorKey, AcceleratorSlot, Events, FocusSlot, env, erase, snapshot, wv};

/// Maximum bytes read from a `CapturePreview` PNG stream (64 MiB safety cap).
const MAX_SCREENSHOT_BYTES: usize = 64 << 20;

/// Callback invoked when WebView2 reports `BROWSER_PROCESS_EXITED` for an environment generation.
pub(crate) type BrowserExitCallback = Rc<dyn Fn(u64)>;

/// Operations queued on a view while its `ICoreWebView2Controller` is still initializing.
pub(crate) enum PendingOp {
    Navigate(SiteUrl),
    Reload,
    Back,
    Forward,
    Stop,
    Eval {
        script: String,
        reply: ReplyId,
        max_units: usize,
    },
    Screenshot {
        name: String,
        reply: ReplyId,
    },
    SetZoom(u16),
    KillContent,
}

/// Shared interior of one view, accessed on the UI thread by `WvEngine`, Win32 `wnd_proc`, and
/// WebView2 COM handlers.
pub(crate) struct ViewInner {
    pub(crate) tab: TabId,
    pub(crate) surface: SurfaceId,
    pub(crate) private: bool,
    pub(crate) store: StoreKey,
    pub(crate) env_generation: u64,
    pub(crate) hwnd: HWND,
    pub(crate) profile_dir: PathBuf,
    pub(crate) events: Events,
    pub(crate) on_accel: AcceleratorSlot,
    pub(crate) on_focus: FocusSlot,
    pub(crate) on_browser_exit: BrowserExitCallback,
    pub(crate) controller: Option<ICoreWebView2Controller>,
    pub(crate) webview: Option<ICoreWebView2>,
    pub(crate) pending: Vec<PendingOp>,
    pub(crate) last_url: Option<SiteUrl>,
    pub(crate) last_title: Option<String>,
    pub(crate) nav: NavTracker,
    pub(crate) destroyed: bool,
}

/// One live page view owned by `WvEngine`.
pub(crate) struct View {
    pub(crate) inner: Rc<RefCell<ViewInner>>,
}

static CLASS_REGISTERED: OnceLock<bool> = OnceLock::new();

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
                if let Some(rc) = upgraded
                    && let Ok(inner) = rc.try_borrow()
                    && let Some(ctrl) = inner.controller.as_ref()
                {
                    match msg {
                        WM_SIZE => sync_controller_bounds(hwnd, ctrl),
                        WM_SHOWWINDOW => {
                            let visible = wparam.0 != 0;
                            apply_visibility_and_memory_level(
                                ctrl,
                                inner.webview.as_ref(),
                                visible,
                            );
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
        // SAFETY: forwards unhandled messages to Win32 default window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    })
}

fn sync_controller_bounds(hwnd: HWND, ctrl: &ICoreWebView2Controller) {
    let mut rect = RECT::default();
    // SAFETY: queries client rect of our live container `HWND`.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        // SAFETY: resizes the WebView2 controller to fill its container.
        let _ok = unsafe { ctrl.SetBounds(rect) };
    }
}

/// Arguments to create one WebView2 [`View`].
pub(crate) struct ViewParams {
    pub(crate) tab: TabId,
    pub(crate) surface: SurfaceId,
    pub(crate) private: bool,
    pub(crate) store: StoreKey,
    pub(crate) env_generation: u64,
    pub(crate) initial_url: Option<SiteUrl>,
    pub(crate) profile_dir: PathBuf,
    pub(crate) events: Events,
    pub(crate) on_accel: AcceleratorSlot,
    pub(crate) on_focus: FocusSlot,
    pub(crate) on_browser_exit: BrowserExitCallback,
}

impl View {
    /// Creates the container `HWND` immediately (parked under `HWND_MESSAGE`) so `native_view`
    /// can return it at once while the WebView2 controller initializes asynchronously.
    pub(crate) fn new(params: ViewParams) -> Result<View, WebError> {
        let ViewParams {
            tab,
            surface,
            private,
            store,
            env_generation,
            initial_url,
            profile_dir,
            events,
            on_accel,
            on_focus,
            on_browser_exit,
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

        let inner = Rc::new(RefCell::new(ViewInner {
            tab,
            surface,
            private,
            store,
            env_generation,
            hwnd,
            profile_dir,
            events,
            on_accel,
            on_focus,
            on_browser_exit,
            controller: None,
            webview: None,
            pending,
            last_url: seeded_url,
            last_title: None,
            nav: NavTracker::default(),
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
    }

    /// Resets a dead WebView2 controller/webview (after `BROWSER_PROCESS_EXITED`) on the existing
    /// container `HWND` so the tab can reload cleanly on a freshly started environment.
    pub(crate) fn reset_for_new_environment(&self, new_generation: u64) {
        let target_url = self.last_url();
        let old_controller = {
            let mut inner = self.inner.borrow_mut();
            inner.env_generation = new_generation;
            inner.webview = None;
            inner.nav = NavTracker::default();
            inner.pending.clear();
            if let Some(url) = target_url {
                inner.pending.push(PendingOp::Navigate(url));
            }
            inner.controller.take()
        };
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

    /// Marks this view crashed (e.g. after `BROWSER_PROCESS_EXITED`) and returns whether a fresh
    /// `ContentCrashed` event should be emitted for it.
    pub(crate) fn mark_crashed(&self) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner.destroyed {
            return false;
        }
        inner.nav.on_crashed()
    }

    /// Starts async WebView2 controller creation inside `environment`.
    pub(crate) fn attach_environment(&self, environment: &ICoreWebView2Environment) {
        attach_controller(&self.inner, environment);
    }

    /// Runs `op` immediately if WebView2 is ready, or queues it until controller creation completes.
    pub(crate) fn run_or_queue(&self, op: PendingOp) {
        let ready = self.inner.borrow().webview.is_some();
        if ready {
            execute_op(&self.inner, op);
        } else {
            self.inner.borrow_mut().pending.push(op);
        }
    }

    /// Closes the WebView2 controller and destroys the container `HWND`.
    pub(crate) fn destroy(&self) {
        let (ctrl, hwnd) = {
            let mut inner = self.inner.borrow_mut();
            inner.destroyed = true;
            inner.pending.clear();
            inner.webview = None;
            (inner.controller.take(), inner.hwnd)
        };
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

/// Launches `CreateCoreWebView2ControllerWithOptions` (with profile + InPrivate flags) or falls
/// back to `CreateCoreWebView2Controller` on older runtimes.
pub(crate) fn attach_controller(inner: &Rc<RefCell<ViewInner>>, env: &ICoreWebView2Environment) {
    let (hwnd, private, store, destroyed) = {
        let guard = inner.borrow();
        (
            guard.hwnd,
            guard.private,
            guard.store.clone(),
            guard.destroyed,
        )
    };
    if destroyed {
        return;
    }

    let weak = Rc::downgrade(inner);
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else {
                    if let Some(ctrl) = controller {
                        // SAFETY: view dropped before controller completed; close immediately.
                        let _ok = unsafe { ctrl.Close() };
                    }
                    return;
                };
                match (result, controller) {
                    (Ok(()), Some(ctrl)) => on_controller_ready(&rc, ctrl),
                    (Err(e), _) => {
                        wv::report(&format!("CreateCoreWebView2Controller failed: {e}"));
                    }
                    (Ok(()), None) => {
                        wv::report("CreateCoreWebView2Controller returned null");
                    }
                }
            });
            Ok(())
        },
    ));

    if let Some(env10) = env::as_env10(env)
        // SAFETY: creates controller options on a live `ICoreWebView2Environment10`.
        && let Ok(options) = unsafe { env10.CreateCoreWebView2ControllerOptions() }
    {
        let profile_name = HSTRING::from(env::profile_name_for(&store));
        // SAFETY: configures profile name and InPrivate mode on fresh controller options.
        let _p = unsafe { options.SetProfileName(PCWSTR::from_raw(profile_name.as_ptr())) };
        // SAFETY: configures InPrivate mode for private tabs (R4, Plan Decision 10).
        let _priv = unsafe { options.SetIsInPrivateModeEnabled(private) };
        // SAFETY: `hwnd` is a live container window and `handler` is wrapped in `wv::guard`.
        let res =
            unsafe { env10.CreateCoreWebView2ControllerWithOptions(hwnd, &options, &handler) };
        if let Err(e) = res {
            wv::report(&format!(
                "CreateCoreWebView2ControllerWithOptions call failed: {e}"
            ));
        }
        return;
    }

    // SAFETY: fallback on runtimes without Environment10; `hwnd` is live and `handler` guarded.
    if let Err(e) = unsafe { env.CreateCoreWebView2Controller(hwnd, &handler) } {
        wv::report(&format!("CreateCoreWebView2Controller call failed: {e}"));
    }
}

/// Finishes configuring a newly created `ICoreWebView2Controller` and flushes queued operations.
fn on_controller_ready(rc: &Rc<RefCell<ViewInner>>, controller: ICoreWebView2Controller) {
    let (destroyed, hwnd) = {
        let inner = rc.borrow();
        (inner.destroyed, inner.hwnd)
    };
    if destroyed {
        // SAFETY: view was destroyed while controller was initializing; close immediately.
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
        // SAFETY: updates boolean settings on a live `ICoreWebView2Settings`.
        let _a = unsafe { settings.SetAreDefaultScriptDialogsEnabled(false) };
        // SAFETY: hides the Chromium hover status bar.
        let _b = unsafe { settings.SetIsStatusBarEnabled(false) };
        // SAFETY: disables built-in Ctrl+wheel zoom popup; Emblem owns zoom.
        let _c = unsafe { settings.SetIsZoomControlEnabled(false) };
        // SAFETY: DevTools stay off until W4 / `web_inspector` flag (R6).
        let _d = unsafe { settings.SetAreDevToolsEnabled(false) };
    }

    register_event_handlers(rc, &controller, &webview);

    // Sync initial bounds, visibility, and memory target level with the container `HWND`.
    sync_controller_bounds(hwnd, &controller);
    // SAFETY: checks whether `HostView` has already shown the container window.
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
    apply_visibility_and_memory_level(&controller, Some(&webview), visible);

    let queued = {
        let mut inner = rc.borrow_mut();
        inner.controller = Some(controller);
        inner.webview = Some(webview);
        std::mem::take(&mut inner.pending)
    };

    for op in queued {
        execute_op(rc, op);
    }
}

/// Hooks `NavigationStarting`, `SourceChanged`, `DocumentTitleChanged`, `NavigationCompleted`,
/// `ProcessFailed`, `FaviconChanged`, `GotFocus`, and `AcceleratorKeyPressed`, every handler
/// wrapped in `wv::guard` (R5).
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
                let target_url = nav::safe_url(&uri);
                let mut inner = rc.borrow_mut();
                if inner.destroyed {
                    return;
                }
                if has_id {
                    inner.nav.on_starting(nav_id, target_url);
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `NavigationStarting` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_NavigationStarting(&handler, &mut token) };
    }

    // 2. SourceChanged -> WebEvent::Committed
    {
        let weak = Rc::downgrade(rc);
        let handler = SourceChangedEventHandler::create(Box::new(move |sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let Some(wv) = sender else { return };
                if let Some(url) = read_source_url(&wv) {
                    let mut inner = rc.borrow_mut();
                    if inner.destroyed || inner.nav.is_crashed() {
                        return;
                    }
                    let changed = inner.last_url.as_ref() != Some(&url);
                    if changed {
                        inner.last_url = Some(url.clone());
                        let tab = inner.tab;
                        let events = Rc::clone(&inner.events);
                        drop(inner);
                        events(WebEvent::Committed { tab, url });
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `SourceChanged` COM event handler on live `ICoreWebView2`.
        let _ok = unsafe { webview.add_SourceChanged(&handler, &mut token) };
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
                    let title = take_pwstr(raw);
                    let mut inner = rc.borrow_mut();
                    if inner.destroyed || inner.nav.is_crashed() {
                        return;
                    }
                    if inner.last_title.as_deref() == Some(title.as_str()) {
                        return;
                    }
                    inner.last_title = Some(title.clone());
                    let tab = inner.tab;
                    let events = Rc::clone(&inner.events);
                    drop(inner);
                    events(WebEvent::Title { tab, title });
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
                let mut nav_id_raw = 0_u64;
                let mut has_id = false;
                if let Some(a) = args.as_ref() {
                    // SAFETY: reads `IsSuccess`, `WebErrorStatus`, and `NavigationId` from live args.
                    let _s = unsafe { a.IsSuccess(&mut is_success) };
                    // SAFETY: reads `WebErrorStatus` from live args.
                    let _w = unsafe { a.WebErrorStatus(&mut status) };
                    // SAFETY: reads `NavigationId` from live args.
                    has_id = unsafe { a.NavigationId(&mut nav_id_raw) }.is_ok();
                }
                let ok = is_success.as_bool();
                let source_url = sender.as_ref().and_then(read_source_url);
                let (tab, events, committed, completion) = {
                    let mut inner = rc.borrow_mut();
                    if inner.destroyed {
                        return;
                    }
                    let completion = inner.nav.on_completed(
                        has_id.then_some(nav_id_raw),
                        ok,
                        status,
                        source_url.clone(),
                    );
                    let committed = if ok && completion.finished {
                        source_url.and_then(|url| {
                            if inner.last_url.as_ref() != Some(&url) {
                                inner.last_url = Some(url.clone());
                                Some(url)
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    (inner.tab, Rc::clone(&inner.events), committed, completion)
                };
                if let Some(url) = committed {
                    events(WebEvent::Committed { tab, url });
                }
                if let Some((url, why)) = completion.failed {
                    events(WebEvent::LoadFailed { tab, url, why });
                }
                if completion.finished {
                    events(WebEvent::LoadFinished { tab });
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
                            if inner.destroyed {
                                return;
                            }
                            (inner.env_generation, Rc::clone(&inner.on_browser_exit))
                        };
                        wv::report("WebView2 browser process exited; recreating environment");
                        on_exit(gen_id);
                    }
                    CrashAction::RendererCrashed => {
                        let maybe_emit = {
                            let mut inner = rc.borrow_mut();
                            if inner.destroyed || !inner.nav.on_crashed() {
                                None
                            } else {
                                Some((inner.tab, Rc::clone(&inner.events)))
                            }
                        };
                        if let Some((tab, events)) = maybe_emit {
                            events(WebEvent::ContentCrashed { tab });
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

    // 6. FaviconChanged (ICoreWebView2_15) -> WebEvent::IconLinks (non-private tabs only, R4)
    if let Ok(wv15) = webview.cast::<ICoreWebView2_15>() {
        let weak = Rc::downgrade(rc);
        let handler = FaviconChangedEventHandler::create(Box::new(move |sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let (tab, private, page, events) = {
                    let inner = rc.borrow();
                    if inner.destroyed || inner.private || inner.nav.is_crashed() {
                        return;
                    }
                    (
                        inner.tab,
                        inner.private,
                        inner.last_url.clone(),
                        Rc::clone(&inner.events),
                    )
                };
                if private {
                    return;
                }
                let Some(page) = page else { return };
                let Some(wv_base) = sender else { return };
                let Ok(wv15) = wv_base.cast::<ICoreWebView2_15>() else {
                    return;
                };
                let mut raw = PWSTR::null();
                // SAFETY: `FaviconUri` writes a `CoTaskMemAlloc` string freed by `take_pwstr`.
                if unsafe { wv15.FaviconUri(&mut raw) }.is_ok() && !raw.is_null() {
                    let uri = take_pwstr(raw);
                    if let Ok(href) = SiteUrl::parse(&uri) {
                        events(WebEvent::IconLinks {
                            tab,
                            page,
                            links: vec![IconLink {
                                href,
                                rel: "icon".to_owned(),
                                sizes: String::new(),
                                mime: String::new(),
                            }],
                        });
                    }
                }
            });
            Ok(())
        }));
        let mut token = 0_i64;
        // SAFETY: registers guarded `FaviconChanged` COM event handler on live `ICoreWebView2_15`.
        let _ok = unsafe { wv15.add_FaviconChanged(&handler, &mut token) };
    }

    // 7. GotFocus -> report page click / focus to HostView (Plan Decision 8)
    {
        let weak = Rc::downgrade(rc);
        let handler = FocusChangedEventHandler::create(Box::new(move |_sender, _args| {
            wv::guard(|| {
                let Some(rc) = weak.upgrade() else { return };
                let (surface, on_focus) = {
                    let inner = rc.borrow();
                    if inner.destroyed {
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

    // 8. AcceleratorKeyPressed -> forward app bindings (Ctrl+L, Ctrl+T, etc.) to GPUI (Decision 8)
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
                    if inner.destroyed {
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
}

fn read_source_url(webview: &ICoreWebView2) -> Option<SiteUrl> {
    let mut raw = PWSTR::null();
    // SAFETY: `Source` writes a `CoTaskMemAlloc` string freed immediately by `take_pwstr`.
    if unsafe { webview.Source(&mut raw) }.is_err() || raw.is_null() {
        return None;
    }
    let text = take_pwstr(raw);
    nav::safe_url(&text)
}

/// Runs an operation against a live WebView2 controller/webview.
fn execute_op(rc: &Rc<RefCell<ViewInner>>, op: PendingOp) {
    let (tab, webview, controller, events, profile_dir) = {
        let inner = rc.borrow();
        if inner.destroyed {
            return;
        }
        (
            inner.tab,
            inner.webview.clone(),
            inner.controller.clone(),
            Rc::clone(&inner.events),
            inner.profile_dir.clone(),
        )
    };
    let Some(webview) = webview else { return };

    match op {
        PendingOp::Navigate(url) => {
            let wide = HSTRING::from(url.as_str());
            // SAFETY: navigates live `ICoreWebView2` to a NUL-terminated `HSTRING` URL.
            if let Err(e) = unsafe { webview.Navigate(PCWSTR::from_raw(wide.as_ptr())) } {
                wv::report(&format!("Navigate failed: {e}"));
                events(WebEvent::LoadFinished { tab });
            }
        }
        PendingOp::Reload => {
            // SAFETY: reloads live `ICoreWebView2`.
            if let Err(e) = unsafe { webview.Reload() } {
                wv::report(&format!("Reload failed: {e}"));
                events(WebEvent::LoadFinished { tab });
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
                    events(WebEvent::LoadFinished { tab });
                }
            } else {
                // Match macOS contract: a history move at the end never leaves the tab loading.
                events(WebEvent::LoadFinished { tab });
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
                    events(WebEvent::LoadFinished { tab });
                }
            } else {
                events(WebEvent::LoadFinished { tab });
            }
        }
        PendingOp::Stop => {
            // SAFETY: stops current load in live `ICoreWebView2`.
            let _ok = unsafe { webview.Stop() };
            events(WebEvent::LoadFinished { tab });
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
        PendingOp::SetZoom(permille) => {
            if let Some(ctrl) = controller {
                let factor = (f64::from(permille) / 1000.0).clamp(0.25, 5.0);
                // SAFETY: sets zoom factor on live `ICoreWebView2Controller`.
                let _ok = unsafe { ctrl.SetZoomFactor(factor) };
            }
        }
        PendingOp::KillContent => {
            let handler =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|res, _json| {
                    wv::guard(|| {
                        if let Err(e) = res {
                            wv::report(&format!("CDP Page.crash failed: {e}"));
                        }
                    });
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

fn capture_screenshot(
    webview: &ICoreWebView2,
    profile_dir: PathBuf,
    name: String,
    reply: ReplyId,
    events: Events,
) {
    // SAFETY: allocates an in-memory COM `IStream` freed automatically when released.
    let stream: IStream = match unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) } {
        Ok(s) => s,
        Err(e) => {
            wv::report(&format!("CreateStreamOnHGlobal failed: {e}"));
            events(WebEvent::ScreenshotDone { reply, ok: false });
            return;
        }
    };
    let stream_read = stream.clone();
    let ev = Rc::clone(&events);
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |res| {
        wv::guard(|| {
            let ok = res.is_ok()
                && read_stream_bytes(&stream_read)
                    .and_then(|bytes| snapshot::write_screenshot(&profile_dir, &name, &bytes).ok())
                    .is_some();
            ev(WebEvent::ScreenshotDone { reply, ok });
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
        events(WebEvent::ScreenshotDone { reply, ok: false });
    }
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
    fn decode_eval_json_unwraps_strings_and_enforces_limit() {
        assert_eq!(decode_eval_json(r#""hello""#, 16), Ok("hello".to_owned()));
        assert_eq!(decode_eval_json("null", 16), Ok(String::new()));
        assert_eq!(decode_eval_json("42", 16), Ok("42".to_owned()));
        assert!(decode_eval_json(r#""too long""#, 4).is_err());
    }
}
