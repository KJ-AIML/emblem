//! Native page containers inside a GPUI window on Windows (P7 W1, audit `c1`, decisions 3–5).
//!
//! GPUI draws via DirectComposition (`CreateTargetForHwnd(hwnd, topmost = false)`), so a child
//! `HWND` parented to GPUI's window sits **above** GPUI drawing, mirroring macOS's `NSView`
//! hierarchy. `emblem-web-wv2` owns each view's container `HWND` (and resizes the WebView2
//! controller on `WM_SIZE`); `HostView` reparents it under the GPUI window, positions it in
//! physical pixels (`bounds * dpi_scale`), hides/prunes it, moves Win32 keyboard focus between
//! GPUI and the page, and keeps owned [`crate::Overlay`] windows moving with the main window on
//! `WM_MOVE` / `WM_WINDOWPOSCHANGED`.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use emblem_primitives::SurfaceId;
use gpui::{Bounds, Pixels, Point, point, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, GetMonitorInfoW,
    HRGN, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, RGN_OR, ScreenToClient,
    SetWindowRgn, ValidateRect,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClientRect, GetPropW, GetWindowLongPtrW, GetWindowPlacement, HWND_TOP, IsChild,
    IsWindow, IsWindowVisible, IsZoomed, PostMessageW, RemovePropW, SIZE_MAXIMIZED, SIZE_RESTORED,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SetParent, SetPropW, SetWindowLongPtrW, SetWindowPlacement,
    SetWindowPos, ShowWindow, WINDOWPLACEMENT, WM_DESTROY, WM_DISPLAYCHANGE, WM_GETOBJECT,
    WM_MOUSEMOVE, WM_MOVE, WM_NCDESTROY, WM_PAINT, WM_PARENTNOTIFY, WM_SIZE, WM_WINDOWPOSCHANGED,
    WS_CAPTION, WS_CHILD, WS_CLIPSIBLINGS, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::w;

use crate::{SysError, trampoline};

/// Unique subclass id for `HostView`'s hook on the main GPUI window.
const HOST_SUBCLASS_ID: usize = 0x454D_4248;

/// Duration after any user input, window event, browser notify, or GPUI draw during which every
/// VSync `WM_PAINT` passes straight through to GPUI at full native refresh rate (Issue #53).
const PAINT_ACTIVE_WINDOW: Duration = Duration::from_millis(500);

/// Periodic fallback interval while completely idle (4 Hz) so any GPUI-internal timer or deferred
/// animation still paints promptly while skipping >97% of redundant 180 Hz VSync `WM_PAINT` wakeups.
const PAINT_IDLE_FALLBACK: Duration = Duration::from_millis(250);

/// Coalesces redundant idle `WM_PAINT` invalidations fired on every monitor VSync by upstream
/// `gpui_windows::VSyncProvider` (Issue #53). Active windows stay at full native refresh rate.
struct PaintGate {
    active_until: Cell<Instant>,
    last_paint: Cell<Instant>,
}

thread_local! {
    /// Active UI-thread `PaintGate` handles so non-Win32 app notifications (e.g. `Browser` state
    /// updates from WebView2 events or accelerator shortcuts) wake the window to full native
    /// refresh rate immediately with 0 ms latency (Issue #53).
    static PAINT_GATES: RefCell<Vec<Weak<PaintGate>>> = const { RefCell::new(Vec::new()) };
}

/// Wakes every attached `HostView` on the UI thread to full native refresh rate for
/// `PAINT_ACTIVE_WINDOW` (called on `Browser` state updates so async WebView2 events and
/// accelerators paint on the very next VSync).
pub fn note_paint_activity() {
    let now = Instant::now();
    PAINT_GATES.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| {
            if let Some(gate) = w.upgrade() {
                gate.note_activity(now);
                true
            } else {
                false
            }
        });
    });
}

impl PaintGate {
    fn new(now: Instant) -> Self {
        Self {
            active_until: Cell::new(now + PAINT_ACTIVE_WINDOW),
            last_paint: Cell::new(now),
        }
    }

    fn note_activity(&self, now: Instant) {
        let next = now + PAINT_ACTIVE_WINDOW;
        if next > self.active_until.get() {
            self.active_until.set(next);
        }
    }

    /// Returns `true` if `WM_PAINT` should be forwarded to GPUI, or `false` if the window is
    /// completely idle and `ValidateRect` can satisfy the redundant VSync invalidation cheaply.
    fn allow_paint(&self, now: Instant) -> bool {
        if now <= self.active_until.get() {
            self.last_paint.set(now);
            return true;
        }
        if now.saturating_duration_since(self.last_paint.get()) >= PAINT_IDLE_FALLBACK {
            self.last_paint.set(now);
            return true;
        }
        false
    }
}

/// Returns `true` when `msg` represents real input, window/focus/DPI/theme activity, or a GPUI
/// internal message rather than a passive VSync `WM_PAINT` or teardown/accessibility probe.
fn is_activity_message(msg: u32) -> bool {
    !matches!(msg, WM_PAINT | WM_GETOBJECT | WM_DESTROY | WM_NCDESTROY)
}

/// Tracked state of one owned overlay so the main window's `WM_MOVE` / `WM_WINDOWPOSCHANGED`
/// keeps it locked to its logical rect inside the main window.
pub(crate) struct OverlayTrack {
    pub(crate) hwnd: HWND,
    pub(crate) rect: RefCell<Option<Bounds<Pixels>>>,
}

impl OverlayTrack {
    /// Repositions the overlay to match its last logical `rect` in `parent_hwnd`'s current
    /// screen position and DPI.
    pub(crate) fn sync_to_parent(&self, parent_hwnd: HWND) {
        let Some(bounds) = *self.rect.borrow() else {
            return;
        };
        // SAFETY: `IsWindow` and `IsWindowVisible` accept any `HWND` value safely on the UI thread.
        let visible =
            unsafe { IsWindow(Some(self.hwnd)).as_bool() && IsWindowVisible(self.hwnd).as_bool() };
        if !visible {
            return;
        }
        let (sx, sy, w, h) = screen_physical_rect(parent_hwnd, bounds);
        // SAFETY: `self.hwnd` is a live owned popup window on the UI thread.
        let _ignored =
            unsafe { SetWindowPos(self.hwnd, None, sx, sy, w, h, SWP_NOACTIVATE | SWP_NOZORDER) };
    }
}

type ClickSlot = Rc<RefCell<Option<Box<dyn Fn(SurfaceId)>>>>;
type MoveSlot = Rc<RefCell<Option<Box<dyn Fn(crate::Pointer)>>>>;
type FullscreenExitSlot = Rc<RefCell<Option<Box<dyn Fn(SurfaceId)>>>>;

/// Style bits stripped when entering Win32 borderless HTML5 fullscreen (matches `gpui_windows`
/// plus `WS_MAXIMIZE` so maximized windows cleanly expand over the Windows Taskbar).
const FULLSCREEN_STRIP_BITS: u32 = WS_CAPTION.0
    | WS_THICKFRAME.0
    | WS_MINIMIZEBOX.0
    | WS_MAXIMIZEBOX.0
    | WS_SYSMENU.0
    | WS_MAXIMIZE.0;

/// Computes the borderless fullscreen `GWL_STYLE` bits from `saved_style`.
fn fullscreen_style(saved_style: u32) -> u32 {
    saved_style & !FULLSCREEN_STRIP_BITS
}

/// Computes the `GWL_STYLE` bits to apply before `SetWindowPlacement` on fullscreen exit: keeps
/// frame/caption styles while clearing `WS_MAXIMIZE` so `SetWindowPlacement` cleanly recalculates
/// the maximized work area above the Windows Taskbar.
fn restore_style_before_placement(saved_style: u32) -> u32 {
    saved_style & !WS_MAXIMIZE.0
}

/// Returns `true` when the main window is already in borderless window fullscreen (e.g. GPUI
/// fullscreen) so HTML5 element fullscreen only expands the child `HWND` and never un-fullscreens
/// the outer window on exit.
fn is_already_borderless_fullscreen(style: u32, has_non_rude: bool) -> bool {
    let has_frame = (style & (WS_CAPTION.0 | WS_THICKFRAME.0)) != 0;
    !has_frame && !has_non_rude
}

/// Saved Win32 window frame/placement captured before entering HTML5 element fullscreen.
struct SavedWindowFrame {
    style: isize,
    placement: WINDOWPLACEMENT,
    had_non_rude: bool,
}

/// A page's place in its parent's client area, in physical pixels: x, y, width, height.
type PageRect = (i32, i32, i32, i32);

/// The page under the point (`x`, `y`) of the parent's client area: the first of `pages`, given
/// front to back, that holds it. `None` between two pages and beside them.
fn page_at(pages: &[(SurfaceId, PageRect)], x: i32, y: i32) -> Option<SurfaceId> {
    let holds = |&(px, py, w, h): &PageRect| {
        x >= px && y >= py && x < px.saturating_add(w) && y < py.saturating_add(h)
    };
    pages.iter().find(|(_, rect)| holds(rect)).map(|(s, _)| *s)
}

/// The point in the `lparam` of a mouse message: two signed 16-bit numbers, x in the low one.
fn point_of(lparam: LPARAM) -> (i32, i32) {
    let bytes = lparam.0.to_le_bytes();
    (
        i32::from(i16::from_le_bytes([bytes[0], bytes[1]])),
        i32::from(i16::from_le_bytes([bytes[2], bytes[3]])),
    )
}

/// What happens to the placed pages.
#[derive(Debug, Clone, Copy)]
enum PageChange<'a> {
    /// A page was placed, this one or the one beside it.
    Placed,
    /// Hidden or removed.
    Gone(SurfaceId),
    /// Only these stay.
    Pruned(&'a BTreeSet<SurfaceId>),
}

/// Does `change` end the element full screen of the page `full`? Only when that page itself goes
/// from the screen: with two pages side by side, the other one is placed on every frame. A tab
/// switch hides the old page, so it still ends it.
fn ends_fullscreen(full: Option<SurfaceId>, change: PageChange<'_>) -> bool {
    full.is_some_and(|full| match change {
        PageChange::Placed => false,
        PageChange::Gone(surface) => surface == full,
        PageChange::Pruned(live) => !live.contains(&full),
    })
}

/// Active HTML5 element fullscreen state owned by [`HostView`].
struct ElementFullscreen {
    surface: SurfaceId,
    saved_window: Option<SavedWindowFrame>,
}

type FullscreenSlot = Rc<RefCell<Option<ElementFullscreen>>>;

/// Shared state read by `host_subclass_proc` on the UI thread.
struct SubclassState {
    hwnd: HWND,
    overlays: Rc<RefCell<Vec<Weak<OverlayTrack>>>>,
    pages: Pages,
    on_click: ClickSlot,
    on_move: MoveSlot,
    paint_gate: Rc<PaintGate>,
    element_fullscreen: FullscreenSlot,
}

/// One placed page: the container `HWND` owned by `emblem-web-wv2` and its last physical placement.
struct Page {
    hwnd: HWND,
    last_rect: Option<PageRect>,
    last_rgn: Option<(i32, i32, i32, bool)>,
}

type Pages = Rc<RefCell<BTreeMap<SurfaceId, Page>>>;

/// A key going down in the app (mirrors `emblem-sys-mac::KeyDown`; see `HostView::on_key_down`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyDown {
    pub at: KeyAt,
    /// The event's own time, in seconds since the system started.
    pub time: f64,
}

/// Which view a key is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAt {
    /// This page has the keyboard.
    Page(SurfaceId),
    /// Something else in this window has it.
    Chrome,
    /// The key is another window's, or no window's.
    Elsewhere,
}

/// GPUI's Win32 main window and the WebView2 container child windows placed inside it.
pub struct HostView {
    hwnd: HWND,
    pages: Pages,
    overlays: Rc<RefCell<Vec<Weak<OverlayTrack>>>>,
    on_click: ClickSlot,
    on_move: MoveSlot,
    on_fullscreen_exit: FullscreenExitSlot,
    paint_gate: Rc<PaintGate>,
    element_fullscreen: FullscreenSlot,
    subclass_installed: bool,
    subclass_ptr: usize,
    corner_radius: f64,
    round_top: bool,
}

/// Extracts the Win32 `HWND` from a GPUI window.
pub(crate) fn native_of(window: &gpui::Window) -> Result<HWND, SysError> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| SysError::NoNativeWindow(e.to_string()))?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return Err(SysError::NoNativeWindow("not a Win32 window".to_owned()));
    };
    let raw = std::ptr::with_exposed_provenance_mut(win32.hwnd.get().cast_unsigned());
    Ok(HWND(raw))
}

/// Current DPI scale factor of `hwnd` (`1.0` at 96 DPI, `1.5` at 144 DPI, etc.).
pub(crate) fn dpi_scale(hwnd: HWND) -> f32 {
    // SAFETY: `GetDpiForWindow` accepts any `HWND` and returns 0 when invalid.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        return 1.0;
    }
    let dpi_f = u16::try_from(dpi).map_or(96.0_f32, f32::from);
    dpi_f / 96.0
}

/// Converts a finite float coordinate into an `i32` without `as` (clamped to ±30,000 px).
fn px_i32(v: f64) -> i32 {
    let clamped = if v.is_finite() {
        v.round().clamp(-30_000.0, 30_000.0)
    } else {
        0.0
    };
    // SAFETY: `clamped` is finite, rounded, and within -30,000..=30,000 which fits in `i32`.
    unsafe { clamped.to_int_unchecked() }
}

/// Converts logical GPUI `bounds` (in DIPs, top-left origin) to physical pixel `(x, y, w, h)` for
/// `scale`. Width and height are clamped to at least 1 px.
pub(crate) fn physical_rect(bounds: Bounds<Pixels>, scale: f32) -> (i32, i32, i32, i32) {
    let s = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let left = f64::from(f32::from(bounds.origin.x)) * s;
    let top = f64::from(f32::from(bounds.origin.y)) * s;
    let right = f64::from(f32::from(bounds.origin.x) + f32::from(bounds.size.width)) * s;
    let bottom = f64::from(f32::from(bounds.origin.y) + f32::from(bounds.size.height)) * s;
    let x = px_i32(left);
    let y = px_i32(top);
    let w = (px_i32(right) - x).max(1);
    let h = (px_i32(bottom) - y).max(1);
    (x, y, w, h)
}

/// Physical client pixels as logical ones, at `scale`.
fn logical_point(at: (i32, i32), scale: f32) -> Point<Pixels> {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let logical = |v: i32| {
        let v = i16::try_from(v.clamp(-30_000, 30_000)).unwrap_or(0);
        px(f32::from(v) / s)
    };
    point(logical(at.0), logical(at.1))
}

/// Converts logical GPUI `bounds` relative to `parent_hwnd`'s client area into screen physical
/// `(x, y, w, h)` for an owned popup window.
pub(crate) fn screen_physical_rect(
    parent_hwnd: HWND,
    bounds: Bounds<Pixels>,
) -> (i32, i32, i32, i32) {
    let (cx, cy, w, h) = physical_rect(bounds, dpi_scale(parent_hwnd));
    let mut pt = POINT { x: cx, y: cy };
    // SAFETY: `ClientToScreen` converts a point from `parent_hwnd`'s client coords to screen coords.
    let _ok = unsafe { ClientToScreen(parent_hwnd, &mut pt) };
    (pt.x, pt.y, w, h)
}

/// Subclass procedure installed on GPUI's main `HWND`: moves owned overlays when the main window
/// moves or resizes, and reports mouse-move / child-click notifications.
// SAFETY: matches Win32 `SUBCLASSPROC` (`extern "system"`) ABI; body starts with `trampoline::guard`.
unsafe extern "system" fn host_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid: usize,
    ref_data: usize,
) -> LRESULT {
    trampoline::guard(|| {
        if ref_data != 0 {
            let state_ptr = std::ptr::with_exposed_provenance::<SubclassState>(ref_data);
            // SAFETY: `ref_data` points to the heap-allocated `SubclassState` owned by `HostView`
            // until `Drop` or `WM_NCDESTROY` removes the subclass.
            let state = unsafe { &*state_ptr };
            if msg == WM_PAINT {
                if !state.paint_gate.allow_paint(Instant::now()) {
                    // SAFETY: validates the redundant idle VSync invalidation so Win32 does not
                    // immediately re-post `WM_PAINT` in a tight loop.
                    let _ok = unsafe { ValidateRect(Some(hwnd), None) };
                    return LRESULT(0);
                }
            } else if is_activity_message(msg) {
                state.paint_gate.note_activity(Instant::now());
            }
            match msg {
                WM_MOVE | WM_WINDOWPOSCHANGED => {
                    let tracks: Vec<Rc<OverlayTrack>> = {
                        let mut list = state.overlays.borrow_mut();
                        list.retain(|w| w.strong_count() > 0);
                        list.iter().filter_map(Weak::upgrade).collect()
                    };
                    for track in tracks {
                        track.sync_to_parent(state.hwnd);
                    }
                }
                WM_MOUSEMOVE => {
                    let in_fs = state
                        .element_fullscreen
                        .try_borrow()
                        .is_ok_and(|fs| fs.is_some());
                    if !in_fs
                        && let Ok(cb) = state.on_move.try_borrow()
                        && let Some(on_move) = cb.as_ref()
                    {
                        on_move(crate::window::pointer_in(state.hwnd));
                    }
                }
                WM_SIZE | WM_DISPLAYCHANGE => {
                    let fs_surface = state
                        .element_fullscreen
                        .try_borrow()
                        .ok()
                        .and_then(|fs| fs.as_ref().map(|e| e.surface));
                    if let Some(surface) = fs_surface {
                        sync_fullscreen_child(state.hwnd, &state.pages, surface);
                    }
                }
                WM_PARENTNOTIFY => {
                    // Low word of wparam is the child message; WM_LBUTTONDOWN=0x0201,
                    // WM_RBUTTONDOWN=0x0204, WM_MBUTTONDOWN=0x0207.
                    let event_msg = wparam.0 & 0xFFFF;
                    if matches!(event_msg, 0x0201 | 0x0204 | 0x0207)
                        && let Ok(cb) = state.on_click.try_borrow()
                        && let Some(on_click) = cb.as_ref()
                    {
                        let full = state
                            .element_fullscreen
                            .try_borrow()
                            .ok()
                            .and_then(|fs| fs.as_ref().map(|e| e.surface));
                        let clicked = state.pages.try_borrow().ok().and_then(|pages| {
                            let mut shown: Vec<(SurfaceId, PageRect)> = pages
                                .iter()
                                .filter(|(_, page)| {
                                    // SAFETY: `IsWindowVisible` accepts any `HWND`.
                                    unsafe { IsWindowVisible(page.hwnd).as_bool() }
                                })
                                .filter_map(|(surface, page)| Some((*surface, page.last_rect?)))
                                .collect();
                            // A full-screen page covers the others.
                            shown.sort_by_key(|(surface, _)| Some(*surface) != full);
                            let (x, y) = point_of(lparam);
                            page_at(&shown, x, y)
                        });
                        if let Some(surface) = clicked {
                            on_click(surface);
                        }
                    }
                }
                WM_NCDESTROY => {
                    // SAFETY: remove our subclass before the HWND is torn down.
                    let _removed =
                        unsafe { RemoveWindowSubclass(hwnd, Some(host_subclass_proc), uid) };
                }
                _ => {}
            }
        }
        // SAFETY: forwards every message unmodified to the next subclass / GPUI window procedure.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    })
}

impl HostView {
    /// Attaches to GPUI's Win32 window. Call inside `open_window`'s build closure or later.
    pub fn attach(window: &gpui::Window) -> Result<HostView, SysError> {
        let hwnd = native_of(window)?;
        let _applied = crate::icon::apply_to_hwnd(hwnd);
        let pages: Pages = Rc::default();
        let overlays: Rc<RefCell<Vec<Weak<OverlayTrack>>>> = Rc::default();
        let on_click: ClickSlot = Rc::default();
        let on_move: MoveSlot = Rc::default();
        let on_fullscreen_exit: FullscreenExitSlot = Rc::default();
        let element_fullscreen: FullscreenSlot = Rc::default();
        let paint_gate = Rc::new(PaintGate::new(Instant::now()));
        PAINT_GATES.with(|slot| {
            let mut list = slot.borrow_mut();
            list.retain(|w| w.strong_count() > 0);
            list.push(Rc::downgrade(&paint_gate));
        });

        let state = Box::new(SubclassState {
            hwnd,
            overlays: Rc::clone(&overlays),
            pages: Rc::clone(&pages),
            on_click: Rc::clone(&on_click),
            on_move: Rc::clone(&on_move),
            paint_gate: Rc::clone(&paint_gate),
            element_fullscreen: Rc::clone(&element_fullscreen),
        });
        let raw = Box::into_raw(state);
        let subclass_ptr = raw.expose_provenance();
        // SAFETY: `hwnd` is a live GPUI window on the UI thread; `raw` stays valid until `Drop`
        // removes the subclass and frees the `Box`.
        let installed = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(host_subclass_proc),
                HOST_SUBCLASS_ID,
                subclass_ptr,
            )
            .as_bool()
        };
        if !installed {
            // SAFETY: subclass was not installed, so reclaim the Box immediately.
            drop(unsafe { Box::from_raw(raw) });
        }
        crate::dock::register_main_window(hwnd);

        Ok(HostView {
            hwnd,
            pages,
            overlays,
            on_click,
            on_move,
            on_fullscreen_exit,
            paint_gate,
            element_fullscreen,
            subclass_installed: installed,
            subclass_ptr: if installed { subclass_ptr } else { 0 },
            corner_radius: 0.0,
            round_top: true,
        })
    }

    /// The Win32 `HWND` GPUI draws into (named `ns_window` to match `emblem-sys-mac`'s facade
    /// surface used by `apps/emblem/src/ui/window.rs`).
    pub fn ns_window(&self) -> HWND {
        self.hwnd
    }

    /// The Win32 `HWND` GPUI draws into.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// A point of the screen, in physical pixels, as a point of the window in logical ones.
    pub fn from_screen(&self, at: (i32, i32)) -> Point<Pixels> {
        let mut pt = POINT { x: at.0, y: at.1 };
        // SAFETY: `ScreenToClient` converts a point for our live window.
        let _ok = unsafe { ScreenToClient(self.hwnd, &mut pt) };
        logical_point((pt.x, pt.y), dpi_scale(self.hwnd))
    }

    /// Registers an owned overlay to move automatically with the main window.
    pub(crate) fn register_overlay(&self, track: &Rc<OverlayTrack>) {
        let mut list = self.overlays.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        list.push(Rc::downgrade(track));
    }

    /// Keeps GPUI's `WM_PAINT` gate at full native refresh rate after a browser/UI update.
    fn note_activity(&self) {
        self.paint_gate.note_activity(Instant::now());
    }

    /// The page in element full screen.
    fn fullscreen_surface(&self) -> Option<SurfaceId> {
        self.element_fullscreen
            .borrow()
            .as_ref()
            .map(|fs| fs.surface)
    }

    /// Leaves element full screen when `change` ends it (`ends_fullscreen`).
    fn leave_fullscreen_on(&self, change: PageChange<'_>) {
        if ends_fullscreen(self.fullscreen_surface(), change) {
            self.exit_element_fullscreen(true);
        }
    }

    /// Reparents and positions `view` (owned by `emblem-web-wv2`) for `surface` at `bounds`.
    pub fn place(&mut self, surface: SurfaceId, view: HWND, bounds: Bounds<Pixels>) {
        self.note_activity();
        // SAFETY: `IsWindow` safely validates `view` on the UI thread.
        if !unsafe { IsWindow(Some(view)).as_bool() } {
            return;
        }
        self.leave_fullscreen_on(PageChange::Placed);

        let scale = dpi_scale(self.hwnd);
        let rect = physical_rect(bounds, scale);
        let (x, y, w, h) = rect;

        let full = self.fullscreen_surface();
        let mut pages = self.pages.borrow_mut();
        // The page beside a full-screen one goes under it, never over the video.
        let behind = full
            .filter(|full| *full != surface)
            .and_then(|full| pages.get(&full))
            .map_or(HWND_TOP, |page| page.hwnd);
        let needs_reparent = match pages.get(&surface) {
            Some(existing) if existing.hwnd == view => false,
            Some(existing) => {
                hide_if_valid(existing.hwnd);
                true
            }
            None => true,
        };

        if needs_reparent {
            attach_child_hwnd(view, self.hwnd);
            pages.insert(
                surface,
                Page {
                    hwnd: view,
                    last_rect: None,
                    last_rgn: None,
                },
            );
        }

        // While this surface is in HTML5 element fullscreen, keep it covering 100% of the
        // window's client area (over sidebar, toolbar, and borders) with square corners.
        if full == Some(surface) {
            drop(pages);
            sync_fullscreen_child(self.hwnd, &self.pages, surface);
            return;
        }

        if let Some(page) = pages.get_mut(&surface) {
            if page.last_rect != Some(rect) {
                // Position/resize without `SWP_SHOWWINDOW` so `ShowWindow` below always delivers
                // `WM_SHOWWINDOW` to `emblem-web-wv2` when a hidden container first becomes visible.
                // SAFETY: `view` is a live child window of `self.hwnd` on the UI thread.
                let _ok = unsafe { SetWindowPos(view, Some(behind), x, y, w, h, SWP_NOACTIVATE) };
                page.last_rect = Some(rect);
            }
            let radius_px = px_i32(self.corner_radius * f64::from(scale)).max(0);
            let rgn_key = (w, h, radius_px, self.round_top);
            if page.last_rgn != Some(rgn_key) {
                apply_corner_rgn(view, w, h, radius_px, self.round_top);
                page.last_rgn = Some(rgn_key);
            }
            // SAFETY: `IsWindowVisible` and `ShowWindow` accept a live child `HWND`.
            if !unsafe { IsWindowVisible(view).as_bool() } {
                // SAFETY: `view` is live on the UI thread.
                let _was = unsafe { ShowWindow(view, SW_SHOWNOACTIVATE) };
            }
        }
    }

    /// Rounds the corners of every placed page (and those placed later). `0` is square.
    pub fn set_corner_radius(&mut self, radius: f64) {
        let radius = sane_radius(radius);
        if radius.to_bits() == self.corner_radius.to_bits() {
            return;
        }
        self.corner_radius = radius;
        let fs_surface = self
            .element_fullscreen
            .borrow()
            .as_ref()
            .map(|fs| fs.surface);
        let scale = dpi_scale(self.hwnd);
        let radius_px = px_i32(radius * f64::from(scale)).max(0);
        for (&surface, page) in self.pages.borrow_mut().iter_mut() {
            if Some(surface) == fs_surface {
                continue;
            }
            if let Some((_, _, w, h)) = page.last_rect {
                apply_corner_rgn(page.hwnd, w, h, radius_px, self.round_top);
                page.last_rgn = Some((w, h, radius_px, self.round_top));
            }
        }
    }

    /// Whether the pages' top corners are rounded as well as their bottom ones.
    pub fn set_round_top(&mut self, top: bool) {
        if top == self.round_top {
            return;
        }
        self.round_top = top;
        let fs_surface = self
            .element_fullscreen
            .borrow()
            .as_ref()
            .map(|fs| fs.surface);
        let scale = dpi_scale(self.hwnd);
        let radius_px = px_i32(self.corner_radius * f64::from(scale)).max(0);
        for (&surface, page) in self.pages.borrow_mut().iter_mut() {
            if Some(surface) == fs_surface {
                continue;
            }
            if let Some((_, _, w, h)) = page.last_rect {
                apply_corner_rgn(page.hwnd, w, h, radius_px, top);
                page.last_rgn = Some((w, h, radius_px, top));
            }
        }
    }

    /// The corner radius pages get now.
    pub fn corner_radius(&self) -> f64 {
        self.corner_radius
    }

    /// Hides `surface`'s container child window (stays placed until removed or pruned).
    pub fn hide(&mut self, surface: SurfaceId) {
        self.note_activity();
        self.leave_fullscreen_on(PageChange::Gone(surface));
        if let Some(page) = self.pages.borrow().get(&surface) {
            hide_if_valid(page.hwnd);
        }
    }

    /// Removes `surface` from the host and hides its container `HWND`.
    pub fn remove(&mut self, surface: SurfaceId) {
        self.note_activity();
        self.leave_fullscreen_on(PageChange::Gone(surface));
        if let Some(page) = self.pages.borrow_mut().remove(&surface) {
            hide_if_valid(page.hwnd);
        }
    }

    /// Removes every placed page whose surface is not in `live`.
    pub fn prune(&mut self, live: &BTreeSet<SurfaceId>) {
        self.note_activity();
        self.leave_fullscreen_on(PageChange::Pruned(live));
        let gone: Vec<HWND> = {
            let mut pages = self.pages.borrow_mut();
            let dead: Vec<SurfaceId> = pages
                .keys()
                .filter(|s| !live.contains(s))
                .copied()
                .collect();
            dead.iter()
                .filter_map(|s| pages.remove(s))
                .map(|p| p.hwnd)
                .collect()
        };
        for hwnd in gone {
            hide_if_valid(hwnd);
        }
    }

    /// The surfaces placed now, in id order.
    pub fn surfaces(&self) -> Vec<SurfaceId> {
        self.pages.borrow().keys().copied().collect()
    }

    /// Moves Win32 keyboard focus back to GPUI's main window (for Ctrl+L, field click, etc.).
    pub fn focus_gpui(&self) -> bool {
        self.note_activity();
        // Focusing GPUI chrome (e.g. Ctrl+L address bar) exits HTML5 video fullscreen so chrome
        // is immediately visible.
        if self.element_fullscreen.borrow().is_some() {
            self.exit_element_fullscreen(true);
        }
        // SAFETY: `SetFocus` on a live top-level GPUI window on the UI thread.
        unsafe { SetFocus(Some(self.hwnd)).is_ok() }
    }

    /// Moves Win32 keyboard focus into `surface`'s WebView2 container.
    pub fn focus_page(&self, surface: SurfaceId) -> bool {
        self.note_activity();
        let hwnd = self.pages.borrow().get(&surface).map(|p| p.hwnd);
        let Some(hwnd) = hwnd else {
            return false;
        };
        // SAFETY: `IsWindow` and `SetFocus` on a live child `HWND` on the UI thread.
        unsafe { IsWindow(Some(hwnd)).as_bool() && SetFocus(Some(hwnd)).is_ok() }
    }

    /// Does the main window itself hold the keyboard: no page in it, and no overlay above it?
    pub fn gpui_has_focus(&self) -> bool {
        // SAFETY: `GetFocus` returns the calling thread's focused window (or null).
        unsafe { GetFocus() == self.hwnd }
    }

    /// The page surface that currently holds Win32 keyboard focus (its container or any WebView2
    /// descendant window inside it).
    pub fn page_has_focus(&self) -> Option<SurfaceId> {
        // SAFETY: `GetFocus` returns the calling thread's focused window (or null).
        let focused = unsafe { GetFocus() };
        if focused.is_invalid() {
            return None;
        }
        self.pages
            .borrow()
            .iter()
            .find(|(_, page)| {
                page.hwnd == focused
                    // SAFETY: `IsChild` safely checks parent/descendant window relationship.
                    || unsafe { IsChild(page.hwnd, focused).as_bool() }
            })
            .map(|(surface, _)| *surface)
    }

    /// Registers a callback invoked when the user clicks/focuses a placed page.
    pub fn on_page_click(&mut self, on: impl Fn(SurfaceId) + 'static) {
        *self.on_click.borrow_mut() = Some(Box::new(on));
    }

    /// The Mac calls `on` for every key that goes down in the app. A key typed in a page goes to
    /// WebView2's own process here and the app never hears of it, so nothing is called: the parity
    /// registry has the gap (`docs/emblem/parity-mac-windows.md`, G-20).
    pub fn on_key_down(&mut self, on: impl Fn(KeyDown) -> bool + 'static) {
        drop(on);
    }

    /// Called by the app when WebView2 reports `GotFocus` for `surface` (Plan Decision 8).
    pub fn notify_page_focus(&self, surface: SurfaceId) {
        self.note_activity();
        if let Ok(cb) = self.on_click.try_borrow()
            && let Some(on_click) = cb.as_ref()
        {
            on_click(surface);
        }
    }

    /// Registers a callback invoked on mouse move over the main window.
    pub fn on_pointer_move(&mut self, on: impl Fn(crate::Pointer) + 'static) {
        *self.on_move.borrow_mut() = Some(Box::new(on));
    }

    /// Registers a callback invoked when `HostView` exits HTML5 element fullscreen due to host
    /// actions (tab switch, tab close, or `focus_gpui`) so `emblem-web-wv2` can call
    /// `document.exitFullscreen()` and keep page controls in sync.
    pub fn on_fullscreen_exit(&mut self, on: impl Fn(SurfaceId) + 'static) {
        *self.on_fullscreen_exit.borrow_mut() = Some(Box::new(on));
    }

    /// Enters (`active = true`) or exits (`active = false`) borderless monitor-wide HTML5 element
    /// fullscreen for `surface` (hiding the Windows Taskbar, Emblem sidebar, and top toolbar so
    /// fullscreen video fills 100% of the monitor). Returns `true` when fullscreen state changed.
    pub fn set_element_fullscreen(&self, surface: SurfaceId, active: bool) -> bool {
        self.note_activity();
        if !active {
            let matches = self
                .element_fullscreen
                .borrow()
                .as_ref()
                .is_some_and(|fs| fs.surface == surface);
            if matches {
                return self.exit_element_fullscreen(false);
            }
            return false;
        }

        // Only allow a currently placed, visible surface to enter fullscreen.
        let child_hwnd = self.pages.borrow().get(&surface).map(|p| p.hwnd);
        let Some(child_hwnd) = child_hwnd else {
            return false;
        };
        // SAFETY: checks whether `child_hwnd` is live and visible on the UI thread.
        let visible = unsafe {
            IsWindow(Some(child_hwnd)).as_bool() && IsWindowVisible(child_hwnd).as_bool()
        };
        if !visible {
            return false;
        }

        // Hide any owned overlays (peek sidebar, autocomplete dropdown, menus) over the video.
        let tracks: Vec<Rc<OverlayTrack>> = {
            let mut list = self.overlays.borrow_mut();
            list.retain(|w| w.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        };
        for track in tracks {
            hide_if_valid(track.hwnd);
        }

        let already_same = self
            .element_fullscreen
            .borrow()
            .as_ref()
            .is_some_and(|fs| fs.surface == surface);
        if already_same {
            sync_fullscreen_child(self.hwnd, &self.pages, surface);
            return false;
        }

        let saved_window = if let Some(prev) = self.element_fullscreen.borrow_mut().take() {
            prev.saved_window
        } else {
            // SAFETY: reads current window style and `NonRudeHWND` property on live `self.hwnd`.
            let saved_style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) };
            let style_u32 = u32::try_from(saved_style.cast_unsigned()).unwrap_or(0);
            // SAFETY: checks whether `gpui_windows` installed `NonRudeHWND` on `self.hwnd`.
            let had_non_rude = !unsafe { GetPropW(self.hwnd, w!("NonRudeHWND")) }.is_invalid();
            if is_already_borderless_fullscreen(style_u32, had_non_rude) {
                None
            } else {
                let mut placement = WINDOWPLACEMENT {
                    length: u32::try_from(std::mem::size_of::<WINDOWPLACEMENT>()).unwrap_or(44),
                    ..WINDOWPLACEMENT::default()
                };
                // SAFETY: reads current window placement (including maximized state & normal rect).
                let _ok = unsafe { GetWindowPlacement(self.hwnd, &mut placement) };
                if had_non_rude {
                    // SAFETY: temporarily removes `gpui_windows`'s `NonRudeHWND` so Windows Shell
                    // lets our borderless fullscreen window cover the Taskbar.
                    let _rm = unsafe { RemovePropW(self.hwnd, w!("NonRudeHWND")) };
                }
                let fs_bits = fullscreen_style(style_u32);
                let fs_style = usize::try_from(fs_bits).unwrap_or(0).cast_signed();
                // SAFETY: switches `self.hwnd` to borderless fullscreen style.
                let _prev = unsafe { SetWindowLongPtrW(self.hwnd, GWL_STYLE, fs_style) };

                // SAFETY: queries the full monitor bounds (including taskbar area) for `self.hwnd`.
                let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
                let mut mi = MONITORINFO {
                    cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(40),
                    ..MONITORINFO::default()
                };
                // SAFETY: fills `mi.rcMonitor` for the monitor hosting `self.hwnd`.
                if unsafe { GetMonitorInfoW(monitor, &mut mi).as_bool() } {
                    let x = mi.rcMonitor.left;
                    let y = mi.rcMonitor.top;
                    let w = mi.rcMonitor.right.saturating_sub(mi.rcMonitor.left).max(1);
                    let h = mi.rcMonitor.bottom.saturating_sub(mi.rcMonitor.top).max(1);
                    // SAFETY: sizes `self.hwnd` edge-to-edge over the full monitor rect.
                    let _pos = unsafe {
                        SetWindowPos(
                            self.hwnd,
                            Some(HWND_TOP),
                            x,
                            y,
                            w,
                            h,
                            SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                        )
                    };
                }
                crate::dock::mark_fullscreen(self.hwnd, true);
                Some(SavedWindowFrame {
                    style: saved_style,
                    placement,
                    had_non_rude,
                })
            }
        };

        *self.element_fullscreen.borrow_mut() = Some(ElementFullscreen {
            surface,
            saved_window,
        });
        sync_fullscreen_child(self.hwnd, &self.pages, surface);
        true
    }

    /// Exits active HTML5 element fullscreen, restoring the main window frame, placement, taskbar
    /// state, and resetting page rects so GPUI's next frame snaps the page back into `page_slot`.
    fn exit_element_fullscreen(&self, notify_page: bool) -> bool {
        let Some(fs) = self.element_fullscreen.borrow_mut().take() else {
            return false;
        };
        let had_frame = fs.saved_window.is_some();
        if let Some(saved) = fs.saved_window {
            crate::dock::mark_fullscreen(self.hwnd, false);
            if saved.had_non_rude {
                let one = HANDLE(std::ptr::with_exposed_provenance_mut(1));
                // SAFETY: restores `gpui_windows`'s `NonRudeHWND` property on `self.hwnd`.
                let _ok = unsafe { SetPropW(self.hwnd, w!("NonRudeHWND"), Some(one)) };
            }
            let saved_u32 = u32::try_from(saved.style.cast_unsigned()).unwrap_or(0);
            let pre_bits = restore_style_before_placement(saved_u32);
            let pre_style = usize::try_from(pre_bits).unwrap_or(0).cast_signed();
            // SAFETY: restores window frame/caption style before `SetWindowPlacement`.
            let _prev = unsafe { SetWindowLongPtrW(self.hwnd, GWL_STYLE, pre_style) };
            // SAFETY: refreshes frame metrics after style restore.
            let _f1 = unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOOWNERZORDER
                        | SWP_FRAMECHANGED
                        | SWP_NOACTIVATE,
                )
            };
            // SAFETY: restores normal or maximized placement cleanly inside the monitor work area.
            let _pl = unsafe { SetWindowPlacement(self.hwnd, &saved.placement) };
            // SAFETY: applies final frame change after placement restore.
            let _f2 = unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOOWNERZORDER
                        | SWP_FRAMECHANGED
                        | SWP_NOACTIVATE,
                )
            };
        }
        if had_frame {
            tell_size_again(self.hwnd);
        }
        for page in self.pages.borrow_mut().values_mut() {
            page.last_rect = None;
            page.last_rgn = None;
        }
        self.note_activity();
        if notify_page
            && let Ok(cb) = self.on_fullscreen_exit.try_borrow()
            && let Some(on_exit) = cb.as_ref()
        {
            on_exit(fs.surface);
        }
        true
    }
}

impl Drop for HostView {
    fn drop(&mut self) {
        let _exited = self.exit_element_fullscreen(false);
        crate::dock::unregister_main_window(self.hwnd);
        if self.subclass_installed {
            // SAFETY: removes the subclass installed in `attach`; safe even if `WM_NCDESTROY`
            // already removed it.
            let _removed = unsafe {
                RemoveWindowSubclass(self.hwnd, Some(host_subclass_proc), HOST_SUBCLASS_ID)
            };
            if self.subclass_ptr != 0 {
                let raw = std::ptr::with_exposed_provenance_mut::<SubclassState>(self.subclass_ptr);
                // SAFETY: subclass is removed above, so no callback can dereference `raw` again.
                drop(unsafe { Box::from_raw(raw) });
                self.subclass_ptr = 0;
            }
            self.subclass_installed = false;
        }
        let pages = std::mem::take(&mut *self.pages.borrow_mut());
        for page in pages.values() {
            hide_if_valid(page.hwnd);
        }
    }
}

/// Expands `surface`'s container child window to fill 100% of `parent_hwnd`'s client area with
/// square corners (covering GPUI sidebar, toolbar, and borders during HTML5 element fullscreen).
fn sync_fullscreen_child(parent_hwnd: HWND, pages: &Pages, surface: SurfaceId) {
    let mut rc = RECT::default();
    // SAFETY: reads the current physical client rect of `parent_hwnd`.
    if unsafe { GetClientRect(parent_hwnd, &mut rc) }.is_err() {
        return;
    }
    let w = rc.right.saturating_sub(rc.left).max(1);
    let h = rc.bottom.saturating_sub(rc.top).max(1);
    let mut guard = pages.borrow_mut();
    let Some(page) = guard.get_mut(&surface) else {
        return;
    };
    // SAFETY: validates `page.hwnd` on the UI thread.
    if !unsafe { IsWindow(Some(page.hwnd)).as_bool() } {
        return;
    }
    if page.last_rgn.is_some() {
        apply_corner_rgn(page.hwnd, w, h, 0, true);
        page.last_rgn = None;
    }
    let full_rect = (0, 0, w, h);
    if page.last_rect != Some(full_rect) {
        // SAFETY: expands `page.hwnd` edge-to-edge on top of GPUI chrome.
        let _ok = unsafe { SetWindowPos(page.hwnd, Some(HWND_TOP), 0, 0, w, h, SWP_NOACTIVATE) };
        page.last_rect = Some(full_rect);
    }
    // SAFETY: ensures the fullscreen child window is visible.
    if !unsafe { IsWindowVisible(page.hwnd).as_bool() } {
        // SAFETY: `page.hwnd` is live on the UI thread.
        let _was = unsafe { ShowWindow(page.hwnd, SW_SHOWNOACTIVATE) };
    }
}

/// Posts `hwnd` its own size. A tab switch ends full screen from inside a GPUI frame, and GPUI drops
/// the resize that comes then: it would go on drawing, and placing pages, at the full-screen size.
fn tell_size_again(hwnd: HWND) {
    let mut rc = RECT::default();
    // SAFETY: reads the client rect of a window handle; a dead one gives an error.
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_err() {
        return;
    }
    // SAFETY: `IsZoomed` accepts any `HWND`.
    let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
    let kind = if zoomed {
        SIZE_MAXIMIZED
    } else {
        SIZE_RESTORED
    };
    let wparam = WPARAM(usize::try_from(kind).unwrap_or(0));
    // SAFETY: posts a plain message with no pointers; it is handled after the current one.
    let _ok = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_SIZE,
            wparam,
            size_lparam(rc.right, rc.bottom),
        )
    };
}

/// A client size as `WM_SIZE` carries it: the width in the low 16 bits, the height above.
fn size_lparam(w: i32, h: i32) -> LPARAM {
    let word = |v: i32| u16::try_from(v.max(0)).unwrap_or(u16::MAX);
    let both = (u32::from(word(h)) << 16) | u32::from(word(w));
    LPARAM(isize::try_from(both).unwrap_or(0))
}

/// Ensures `child` has `WS_CHILD | WS_CLIPSIBLINGS` (not `WS_POPUP`) and is parented to `parent`.
fn attach_child_hwnd(child: HWND, parent: HWND) {
    // SAFETY: `GetWindowLongPtrW` reads the style bits of a live window.
    let style = unsafe { GetWindowLongPtrW(child, GWL_STYLE) }.cast_unsigned();
    let popup_bits = usize::try_from(WS_POPUP.0).unwrap_or(0);
    let child_bits = usize::try_from((WS_CHILD | WS_CLIPSIBLINGS).0).unwrap_or(0);
    let new_style = (style & !popup_bits) | child_bits;
    if new_style != style {
        // SAFETY: updates style bits of a live container `HWND` before reparenting.
        let _prev = unsafe { SetWindowLongPtrW(child, GWL_STYLE, new_style.cast_signed()) };
    }
    // SAFETY: reparents `child` under the live GPUI `parent` window on the UI thread.
    let _prev_parent = unsafe { SetParent(child, Some(parent)) };
    // SAFETY: applies style/parent frame change without activating or moving.
    let _ok = unsafe {
        SetWindowPos(
            child,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
    };
}

/// Hides `hwnd` if it is still a live window.
fn hide_if_valid(hwnd: HWND) {
    // SAFETY: `IsWindow` and `ShowWindow` safely operate on the UI thread.
    if unsafe { IsWindow(Some(hwnd)).as_bool() } {
        // SAFETY: `hwnd` is live.
        let _was = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

/// Clips `hwnd` to rounded corners (`radius_px > 0`) or resets to square (`radius_px == 0`).
/// When `round_top` is false (toolbar sits above the page), unions the rounded rect with a solid
/// top rectangle so only the bottom two corners are rounded.
fn apply_corner_rgn(hwnd: HWND, w: i32, h: i32, radius_px: i32, round_top: bool) {
    if radius_px <= 0 || w <= 0 || h <= 0 {
        // SAFETY: `SetWindowRgn(..., None, true)` clears any window region on a live window.
        let _rc = unsafe { SetWindowRgn(hwnd, None, true) };
        return;
    }
    let diam = radius_px.saturating_mul(2).min(w).min(h);
    // SAFETY: `CreateRoundRectRgn` allocates a GDI region with valid coordinates.
    let rgn: HRGN =
        unsafe { CreateRoundRectRgn(0, 0, w.saturating_add(1), h.saturating_add(1), diam, diam) };
    if rgn.is_invalid() {
        return;
    }
    if !round_top {
        let top_h = radius_px.min(h);
        // SAFETY: creates a temporary rect region covering the top corners, unions it into `rgn`,
        // then deletes the temporary region.
        let top_rgn = unsafe { CreateRectRgn(0, 0, w.saturating_add(1), top_h.saturating_add(1)) };
        if !top_rgn.is_invalid() {
            // SAFETY: `rgn` and `top_rgn` are valid GDI regions.
            let _res = unsafe { CombineRgn(Some(rgn), Some(rgn), Some(top_rgn), RGN_OR) };
            // SAFETY: `top_rgn` is no longer needed; `rgn` owns the combined geometry.
            let _del = unsafe { DeleteObject(top_rgn.into()) };
        }
    }
    // SAFETY: on non-zero return, Win32 takes ownership of `rgn`; on zero, we must delete it.
    let applied = unsafe { SetWindowRgn(hwnd, Some(rgn), true) };
    if applied == 0 {
        // SAFETY: `SetWindowRgn` failed so `rgn` is still owned by us.
        let _del = unsafe { DeleteObject(rgn.into()) };
    }
}

/// `radius` as a finite, non-negative corner radius, else `0.0`.
fn sane_radius(radius: f64) -> f64 {
    if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn physical_rect_scales_across_100_125_150_and_200_percent_dpi() {
        let b = Bounds::new(point(px(200.0), px(36.0)), size(px(800.0), px(600.0)));
        assert_eq!(physical_rect(b, 1.0), (200, 36, 800, 600));
        assert_eq!(physical_rect(b, 1.25), (250, 45, 1000, 750));
        assert_eq!(physical_rect(b, 1.5), (300, 54, 1200, 900));
        assert_eq!(physical_rect(b, 2.0), (400, 72, 1600, 1200));
    }

    #[test]
    fn a_physical_point_is_logical_at_the_windows_scale() {
        assert_eq!(logical_point((300, 54), 1.0), point(px(300.0), px(54.0)));
        assert_eq!(logical_point((300, 54), 1.5), point(px(200.0), px(36.0)));
        assert_eq!(logical_point((300, -54), 0.0), point(px(300.0), px(-54.0)));
    }

    #[test]
    fn physical_rect_clamps_non_finite_and_empty_sizes() {
        let zero = Bounds::new(point(px(10.0), px(10.0)), size(px(0.0), px(-5.0)));
        assert_eq!(physical_rect(zero, 1.5), (15, 15, 1, 1));
        assert_eq!(physical_rect(zero, f32::NAN), (10, 10, 1, 1));
        assert_eq!(physical_rect(zero, 0.0), (10, 10, 1, 1));
    }

    /// Two pages side by side with the 8 pt gap, at `scale`.
    fn side_by_side(scale: f32) -> [(SurfaceId, PageRect); 2] {
        let page = |x: f32| Bounds::new(point(px(x), px(36.0)), size(px(400.0), px(600.0)));
        [
            (SurfaceId(1), physical_rect(page(200.0), scale)),
            (SurfaceId(2), physical_rect(page(608.0), scale)),
        ]
    }

    #[test]
    fn a_click_is_of_the_page_under_it() {
        let pages = side_by_side(1.0);
        assert_eq!(page_at(&pages, 200, 36), Some(SurfaceId(1)));
        assert_eq!(page_at(&pages, 599, 635), Some(SurfaceId(1)));
        assert_eq!(page_at(&pages, 608, 300), Some(SurfaceId(2)));
        // The gap, the toolbar above, the sidebar and the edge past the right page.
        for (x, y) in [(600, 300), (607, 300), (300, 35), (199, 300), (1008, 300)] {
            assert_eq!(page_at(&pages, x, y), None, "{x},{y}");
        }
        assert_eq!(page_at(&[], 300, 300), None);
    }

    #[test]
    fn a_click_is_found_at_every_dpi() {
        for scale in [1.25_f32, 1.5, 2.0] {
            let pages = side_by_side(scale);
            let at = |x: f32| page_at(&pages, px_i32(f64::from(x * scale)), 200);
            assert_eq!(at(300.0), Some(SurfaceId(1)), "{scale}");
            assert_eq!(at(604.0), None, "{scale}");
            assert_eq!(at(700.0), Some(SurfaceId(2)), "{scale}");
        }
    }

    #[test]
    fn a_full_screen_page_in_front_takes_the_click() {
        let [left, right] = side_by_side(1.0);
        let full = (right.0, (0, 0, 1920, 1080));
        assert_eq!(page_at(&[full, left], 300, 300), Some(SurfaceId(2)));
    }

    #[test]
    fn a_mouse_point_is_signed() {
        assert_eq!(point_of(LPARAM(0x0024_00C8)), (200, 36));
        assert_eq!(point_of(LPARAM(0xFFFE_FFFF)), (-1, -2));
    }

    #[test]
    fn a_size_message_carries_width_then_height() {
        assert_eq!(size_lparam(1184, 792), LPARAM(0x0318_04A0));
        assert_eq!(size_lparam(40_000, 1), LPARAM(0x0001_9C40));
        assert_eq!(size_lparam(-5, 70_000), LPARAM(0xFFFF_0000));
    }

    #[test]
    fn only_its_own_page_going_ends_full_screen() {
        let (left, right) = (SurfaceId(1), SurfaceId(2));
        let full = Some(right);
        assert!(!ends_fullscreen(full, PageChange::Placed));
        assert!(!ends_fullscreen(full, PageChange::Gone(left)));
        assert!(ends_fullscreen(full, PageChange::Gone(right)));
        assert!(!ends_fullscreen(
            full,
            PageChange::Pruned(&BTreeSet::from([right]))
        ));
        assert!(ends_fullscreen(
            full,
            PageChange::Pruned(&BTreeSet::from([left]))
        ));
        assert!(!ends_fullscreen(None, PageChange::Gone(left)));
    }

    #[test]
    fn corner_radius_is_finite_and_non_negative() {
        assert_eq!(sane_radius(10.0), 10.0);
        assert_eq!(sane_radius(0.0), 0.0);
        for odd in [-1.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(sane_radius(odd).to_bits(), 0.0_f64.to_bits(), "{odd}");
        }
    }

    #[test]
    fn paint_gate_passes_all_active_frames_and_coalesces_idle_vsync() {
        let t0 = Instant::now();
        let gate = PaintGate::new(t0);

        // During the active window (<= 500 ms), every 180 Hz frame passes through.
        for frame in 0..90 {
            let t = t0 + Duration::from_millis(frame * 5);
            assert!(gate.allow_paint(t), "active frame {frame} must pass");
        }

        // Once past the active window, redundant 180 Hz VSyncs are suppressed until the 250 ms
        // fallback interval elapses.
        let idle_start = t0 + PAINT_ACTIVE_WINDOW + Duration::from_millis(10);
        assert!(
            !gate.allow_paint(idle_start),
            "immediate idle VSync should be coalesced"
        );
        let fallback_t = t0 + Duration::from_millis(445) + PAINT_IDLE_FALLBACK;
        assert!(
            gate.allow_paint(fallback_t),
            "250 ms fallback heartbeat should pass"
        );
        assert!(
            !gate.allow_paint(fallback_t + Duration::from_millis(5)),
            "next 180 Hz tick after fallback should coalesce"
        );

        // Any activity immediately re-arms full native refresh rate.
        let wake = fallback_t + Duration::from_millis(20);
        gate.note_activity(wake);
        assert!(gate.allow_paint(wake + Duration::from_millis(5)));
        assert!(gate.allow_paint(wake + Duration::from_millis(10)));
    }

    #[test]
    fn activity_message_filter_keeps_inputs_active_and_ignores_passive_paint() {
        assert!(!is_activity_message(WM_PAINT));
        assert!(!is_activity_message(WM_GETOBJECT));
        assert!(!is_activity_message(WM_DESTROY));
        assert!(!is_activity_message(WM_NCDESTROY));

        assert!(is_activity_message(WM_MOUSEMOVE));
        assert!(is_activity_message(WM_MOVE));
        assert!(is_activity_message(WM_WINDOWPOSCHANGED));
        assert!(is_activity_message(WM_PARENTNOTIFY));
        // DirectManipulation (`DM_POINTERHITTEST = 0x0250`) and GPUI internal `WM_USER + N`.
        assert!(is_activity_message(0x0250));
        assert!(is_activity_message(0x0405));
    }

    #[test]
    fn element_fullscreen_style_helpers_preserve_window_and_maximize_state() {
        let normal = WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0
            | WS_SYSMENU.0
            | WS_CLIPSIBLINGS.0;
        let maximized = normal | WS_MAXIMIZE.0;

        let fs = fullscreen_style(maximized);
        assert_eq!(fs & FULLSCREEN_STRIP_BITS, 0);
        assert_ne!(fs & WS_CLIPSIBLINGS.0, 0);

        let restore = restore_style_before_placement(maximized);
        assert_eq!(restore & WS_MAXIMIZE.0, 0);
        assert_ne!(restore & WS_CAPTION.0, 0);
        assert_ne!(restore & WS_THICKFRAME.0, 0);

        assert!(!is_already_borderless_fullscreen(normal, true));
        assert!(!is_already_borderless_fullscreen(fs, true));
        assert!(is_already_borderless_fullscreen(fs, false));
    }
}
