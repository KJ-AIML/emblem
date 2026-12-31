//! Native page views inside a GPUI window (ported from the P0 spike, `Native::attach`/`place`).
//!
//! GPUI draws the window into one AppKit view, GPUIView. A page (the `NSView` the web engine
//! hands out, a `WKWebView` on macOS) is a subview of GPUIView, so it sits above everything GPUI
//! paints there: overlays must be child windows ([`crate::overlay`]).
//!
//! Each page view sits inside its own **container**, an `EmblemPageContainer` (`NSView`
//! subclass). The container swallows `keyDown:`, `keyUp:` and `flagsChanged:`: a key the page
//! does not handle goes up the responder chain to its superview, and without the container that is
//! GPUIView, which hands it to whatever GPUI has focused (P0 finding 5: an ignored `z` landed in
//! the GPUI field). `performKeyEquivalent:` is untouched, so GPUI's ⌘ shortcuts still work (AppKit
//! offers key equivalents to GPUIView first, P0 finding 1).
//!
//! **Lifetime (I1).** A page view belongs to the web engine; the host holds it weakly and owns
//! only its container. When the web engine destroys a view (it takes it out of its container and
//! drops it) nothing here keeps it alive, and `HostView::prune` drops the empty container. The
//! app prunes outside paint as well as in it, because GPUI does not paint a hidden window.
//!
//! **Focus.** GPUI focus and the AppKit first responder are separate, and GPUI does not sync them
//! (P0 finding 2). The app moves both: [`HostView::focus_gpui`] when GPUI content takes the
//! keyboard (a click on the field, ⌘L), [`HostView::focus_page`] when a page does (Tab out of the
//! field). A click on a page makes it first responder through AppKit itself; GPUI has no notice of
//! that (P0 finding 4), so [`HostView::on_page_click`] reports it.
//!
//! [decided-by-agent] The spike learned of the click by subclassing `WKWebView` and overriding
//! `becomeFirstResponder`. This crate does not create the page views (the web engine does, and L5
//! crates never depend on each other), so it cannot subclass them. Instead a local `NSEvent`
//! monitor sees every mouse-down in the window before AppKit dispatches it, and reports the page
//! whose container is under the pointer. It does not see a page taking the keyboard without a
//! click; the only such path is the app's own `focus_page`, and the app knows about that one.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use emblem_primitives::SurfaceId;
use gpui::{Bounds, Pixels};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSEvent, NSEventMask, NSResponder, NSView, NSWindow,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{SysError, trampoline};

define_class!(
    // SAFETY: the superclass chain is NSView -> NSResponder -> NSObject; the class adds no ivars
    // and overrides three NSResponder methods with their exact signatures.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemPageContainer"]
    pub struct PageContainer;

    impl PageContainer {
        // SAFETY: matches NSResponder's `- (void)keyDown:(NSEvent *)event`.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _event: &NSEvent) {
            // Swallowed: a key the page left unhandled stops here instead of reaching GPUIView.
            trampoline::guard(|| ());
        }

        // SAFETY: matches NSResponder's `- (void)keyUp:(NSEvent *)event`.
        #[unsafe(method(keyUp:))]
        fn key_up(&self, _event: &NSEvent) {
            trampoline::guard(|| ());
        }

        // SAFETY: matches NSResponder's `- (void)flagsChanged:(NSEvent *)event`.
        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, _event: &NSEvent) {
            trampoline::guard(|| ());
        }
    }
);

impl PageContainer {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `initWithFrame:` is NSView's designated initializer and `this` is a freshly
        // allocated PageContainer (an NSView subclass with no ivars of its own).
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

/// One placed page: its container (a subview of GPUIView) and the page view inside it.
///
/// The page view is held **weakly**: it belongs to the web engine, which takes it out of its
/// container and drops it when it destroys the view (a tab put to sleep, closed or crashed). With
/// a strong reference here the view (a `WKWebView`, and its WebContent process) would live on
/// until the next GPUI paint called `remove` or `prune`, and GPUI does not paint a hidden or
/// minimized window (I1). The container is ours and is dropped by `remove` or `prune`.
struct Page {
    container: Retained<PageContainer>,
    view: Weak<NSView>,
}

type Pages = Rc<RefCell<BTreeMap<SurfaceId, Page>>>;

/// GPUI's AppKit view and window, and the page views placed in it.
pub struct HostView {
    mtm: MainThreadMarker,
    gpui_view: Retained<NSView>,
    window: Retained<NSWindow>,
    pages: Pages,
    /// The corner radius every page container gets (`set_corner_radius`), also the ones placed
    /// later.
    corner_radius: f64,
    /// Whether the top corners are rounded too (`set_round_top`); the bottom ones always are.
    round_top: bool,
    /// The local event monitor of `on_page_click`, removed on drop.
    click_monitor: Option<Retained<AnyObject>>,
    /// The local event monitor of `on_pointer_move`, removed on drop.
    move_monitor: Option<Retained<AnyObject>>,
    /// The local event monitor of `on_key_down`, removed on drop.
    key_monitor: Option<Retained<AnyObject>>,
}

/// A key going down in the app, before AppKit hands it on ([`HostView::on_key_down`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyDown {
    pub at: KeyAt,
    /// The event's own time, in seconds since the system started. An event that is sent again has
    /// the time it had.
    pub time: f64,
}

/// Which view a key is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAt {
    /// This page has the keyboard.
    Page(SurfaceId),
    /// Something else in this window has it: the address field, a page GPUI draws.
    Chrome,
    /// The key is another window's, or no window's.
    Elsewhere,
}

/// GPUI's AppKit view (GPUIView) and its NSWindow, from a GPUI window.
pub(crate) fn native_of(
    window: &gpui::Window,
) -> Result<(Retained<NSView>, Retained<NSWindow>), SysError> {
    // Fully qualified: gpui::Window also has an inherent `window_handle()` (its AnyWindowHandle).
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| SysError::NoNativeWindow(e.to_string()))?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Err(SysError::NoNativeWindow("not an AppKit window".to_owned()));
    };
    // SAFETY: on macOS GPUI hands out its GPUIView (an NSView subclass, a subview of the window's
    // contentView) as `ns_view`, non-null and alive as long as the window; we retain it.
    let gpui_view = unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }
        .ok_or_else(|| SysError::NoNativeWindow("null ns_view".to_owned()))?;
    let ns_window = gpui_view
        .window()
        .ok_or_else(|| SysError::NoNativeWindow("GPUIView is in no NSWindow".to_owned()))?;
    Ok((gpui_view, ns_window))
}

/// `bounds` (GPUI: points, top-left origin) as a rect in `view`, which is not flipped.
pub(crate) fn flipped_rect(view: &NSView, bounds: Bounds<Pixels>) -> NSRect {
    let view_height = view.bounds().size.height;
    let x = f64::from(f32::from(bounds.origin.x));
    let top = f64::from(f32::from(bounds.origin.y));
    let width = f64::from(f32::from(bounds.size.width));
    let height = f64::from(f32::from(bounds.size.height));
    NSRect::new(
        NSPoint::new(x, view_height - (top + height)),
        NSSize::new(width, height),
    )
}

/// Whether `view`, a page view the web engine placed, is held by WebKit and must be left where it
/// is: in a window other than `ours` (the full-screen window that WebKit's element fullscreen makes,
/// a Space of its own), or in the middle of going there or coming back
/// (`-[WKWebView _isInFullscreen]`, asked only when the view answers it; true from the request until
/// the exit is done). `HostView::place` runs on every GPUI frame, and without this it put the view
/// back in its container each time: the page kept playing in the window while the full-screen window
/// stayed black (the owner's report, 2026-12-02).
fn held_by_webkit(view: &NSView, ours: &NSWindow) -> bool {
    if view.window().is_some_and(|w| !std::ptr::eq(&*w, ours)) {
        return true;
    }
    if !view.respondsToSelector(sel!(_isInFullscreen)) {
        return false;
    }
    // SAFETY: `-[WKWebView _isInFullscreen]` takes no argument and answers a BOOL; the view
    // answered `respondsToSelector:` for it just above, on the main thread.
    let on: Bool = unsafe { msg_send![view, _isInFullscreen] };
    on.as_bool()
}

impl HostView {
    /// Finds GPUI's AppKit view and window. Call it inside the `open_window` build closure or
    /// later: the view is already in its window then.
    pub fn attach(window: &gpui::Window) -> Result<HostView, SysError> {
        let mtm = MainThreadMarker::new().ok_or(SysError::NotMainThread)?;
        let (gpui_view, window) = native_of(window)?;
        // A page that has the keyboard must not have its arrow keys run through GPUIView's text
        // input first (they came out as boxes in its text fields): see `key_guard`.
        crate::key_guard::install(&gpui_view);
        Ok(HostView {
            mtm,
            gpui_view,
            window,
            pages: Rc::default(),
            corner_radius: 0.0,
            round_top: true,
            click_monitor: None,
            move_monitor: None,
            key_monitor: None,
        })
    }

    /// GPUI's AppKit view (GPUIView): the superview of every page container.
    pub fn gpui_view(&self) -> &NSView {
        &self.gpui_view
    }

    /// The NSWindow GPUI draws into.
    pub fn ns_window(&self) -> &NSWindow {
        &self.window
    }

    /// Shows `view` for `surface` at `bounds` (GPUI coordinates of this window). Call it on every
    /// GPUI frame from the page slot's `canvas` prepaint; it changes nothing when nothing moved.
    ///
    /// The first call adds a container for `surface`; a different `view` for the same surface
    /// replaces the old one (which is taken out of the container). The view fills the container
    /// and follows its size.
    pub fn place(&mut self, surface: SurfaceId, view: Retained<NSView>, bounds: Bounds<Pixels>) {
        let frame = flipped_rect(&self.gpui_view, bounds);
        let mut pages = self.pages.borrow_mut();
        let page = pages.entry(surface).or_insert_with(|| {
            let container = PageContainer::new(self.mtm);
            round_corners(&container, self.corner_radius, self.round_top);
            self.gpui_view.addSubview(&container);
            Page {
                container,
                view: Weak::from_retained(&view),
            }
        });
        let old = page.view.load();
        if !old.as_ref().is_some_and(|old| std::ptr::eq(&**old, &*view)) {
            if let Some(old) = old {
                old.removeFromSuperview();
            }
            page.view = Weak::from_retained(&view);
        }
        if page.container.frame() != frame {
            page.container.setFrame(frame);
        }
        // Element fullscreen: WebKit has taken the view into a window of its own (or is about to).
        // It is not ours to put back until WebKit gives it back.
        if held_by_webkit(&view, &self.window) {
            return;
        }
        let inside = page.container.bounds();
        let in_container = view.isDescendantOf(&page.container);
        if !in_container {
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            page.container.addSubview(&view);
        }
        if view.frame() != inside {
            view.setFrame(inside);
        }
        if page.container.isHidden() {
            page.container.setHidden(false);
        }
    }

    /// Rounds the corners of every page (its container clips the web view to a rounded rectangle)
    /// and of the pages placed later. `0` is square, and costs no mask. A radius that is not a
    /// finite number, or is negative, is taken as `0` (R5: AppKit is never handed one). Call it
    /// from the page slot's prepaint with the radius the layout wants: it changes nothing when the
    /// radius is the one already set.
    pub fn set_corner_radius(&mut self, radius: f64) {
        let radius = sane_radius(radius);
        // Equal on purpose: the stored value is always an exact copy of the last argument.
        if radius.to_bits() == self.corner_radius.to_bits() {
            return;
        }
        self.corner_radius = radius;
        for page in self.pages.borrow().values() {
            round_corners(&page.container, radius, self.round_top);
        }
    }

    /// Whether the pages' top corners are rounded as well as their bottom ones (they are, until
    /// this says otherwise). A page under a toolbar that is the card's own top has square top
    /// corners (P6). Applies to the pages placed and to those placed later; it changes nothing
    /// when it is what is already set.
    pub fn set_round_top(&mut self, top: bool) {
        if top == self.round_top {
            return;
        }
        self.round_top = top;
        for page in self.pages.borrow().values() {
            round_corners(&page.container, self.corner_radius, top);
        }
    }

    /// The corner radius pages get now.
    pub fn corner_radius(&self) -> f64 {
        self.corner_radius
    }

    /// Hides `surface`'s page (it stays placed, and `place` shows it again).
    pub fn hide(&mut self, surface: SurfaceId) {
        if let Some(page) = self.pages.borrow().get(&surface) {
            page.container.setHidden(true);
        }
    }

    /// Takes `surface`'s page out of the window and drops its container. The page view itself
    /// belongs to the web engine; it is only taken out of the container.
    pub fn remove(&mut self, surface: SurfaceId) {
        let removed = self.pages.borrow_mut().remove(&surface);
        if let Some(page) = removed {
            take_out(&page);
        }
    }

    /// Removes (as `remove`) every placed page whose surface is not in `live`: the surfaces a tab
    /// still holds and the web engine still has a view for. The app calls it each time the
    /// browser changes, outside paint, so a destroyed page leaves the window even while GPUI
    /// paints nothing (a hidden or minimized window, I1); the page slot's prepaint calls it too.
    pub fn prune(&mut self, live: &BTreeSet<SurfaceId>) {
        let gone: Vec<Page> = {
            let mut pages = self.pages.borrow_mut();
            let dead: Vec<SurfaceId> = pages
                .keys()
                .filter(|s| !live.contains(s))
                .copied()
                .collect();
            dead.iter().filter_map(|s| pages.remove(s)).collect()
        };
        for page in &gone {
            take_out(page);
        }
    }

    /// The surfaces placed now, in id order.
    pub fn surfaces(&self) -> Vec<SurfaceId> {
        self.pages.borrow().keys().copied().collect()
    }

    /// The container `surface`'s view sits in (for checks and tests).
    pub fn container(&self, surface: SurfaceId) -> Option<Retained<NSView>> {
        self.pages
            .borrow()
            .get(&surface)
            .map(|page| Retained::into_super(page.container.clone()))
    }

    /// Makes GPUIView the first responder, so keys go to GPUI. Call it with every GPUI focus
    /// change to GPUI content (a click on the field, ⌘L): AppKit does not do it on a click,
    /// because GPUIView answers NO to `acceptsFirstResponder` (P0 finding 2).
    pub fn focus_gpui(&self) -> bool {
        self.window.makeFirstResponder(Some(&self.gpui_view))
    }

    /// Makes `surface`'s page view the first responder. `false` if it is not placed or refused.
    pub fn focus_page(&self, surface: SurfaceId) -> bool {
        let view = self
            .pages
            .borrow()
            .get(&surface)
            .and_then(|page| page.view.load());
        match view {
            Some(view) => {
                let responder: &NSResponder = &view;
                self.window.makeFirstResponder(Some(responder))
            }
            None => false,
        }
    }

    /// The page that has the keyboard: the first responder is its view or inside it.
    pub fn page_has_focus(&self) -> Option<SurfaceId> {
        focused_page(&self.pages, &self.window)
    }

    /// Calls `on(surface)` when a mouse button goes down over a visible page in this window,
    /// before AppKit hands the click to the page (which then becomes first responder). The app
    /// moves GPUI focus to that page's slot in answer; it should do so in a deferred task
    /// (`cx.spawn`), as the spike did, because a synthesized event can arrive inside a GPUI update.
    /// A second call replaces the first callback.
    pub fn on_page_click(&mut self, on: impl Fn(SurfaceId) + 'static) {
        self.remove_click_monitor();
        let pages = self.pages.clone();
        let window = self.window.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            trampoline::guard(|| {
                // SAFETY: AppKit passes a valid NSEvent that lives for the whole call.
                let event = unsafe { event.as_ref() };
                if let Some(surface) = clicked_page(&pages, &window, event) {
                    on(surface);
                }
            });
            // The event goes on to AppKit unchanged.
            event.as_ptr()
        });
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        // SAFETY: the handler returns the event it was given (a valid pointer), as the method
        // requires. AppKit runs local monitors on the main thread only, inside `sendEvent:`, so the
        // non-`Send` captures never leave this thread; the block is `'static` and its body guarded.
        self.click_monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
    }

    /// Calls `on(pointer)` for every mouse move over this window or a child window of it (an
    /// overlay), before AppKit hands it on, wherever the pointer is: over GPUI's own drawing, or
    /// over a page, which a GPUI listener would never hear. The pointer is where the mouse is now,
    /// relative to this window ([`crate::Pointer`]). The handler runs inside `sendEvent:`, not in a
    /// GPUI update: it should only note the position and defer anything else. A second call
    /// replaces the first callback; dropping the host removes it. A pointer at rest or outside the
    /// window sends nothing: ask [`crate::window::pointer`] on a timer for those.
    pub fn on_pointer_move(&mut self, on: impl Fn(crate::Pointer) + 'static) {
        self.remove_move_monitor();
        let window = self.window.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            trampoline::guard(|| {
                // SAFETY: AppKit passes a valid NSEvent that lives for the whole call.
                let event = unsafe { event.as_ref() };
                if event_in_window_or_child(event, &window) {
                    on(crate::window::pointer_in(&window));
                }
            });
            // The event goes on to AppKit unchanged.
            event.as_ptr()
        });
        // SAFETY: as for `on_page_click`: the handler returns the event it was given, AppKit runs
        // local monitors on the main thread only, and the block is `'static` with a guarded body.
        self.move_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &handler)
        };
    }

    /// Calls `on` for every key that goes down in the app, before AppKit hands it on. `false` stops
    /// the key there: neither a page, nor GPUI, nor the menu bar gets it. The callback runs inside
    /// `sendEvent:`, maybe inside a GPUI update: it should defer anything but its answer. A second
    /// call replaces the first callback; dropping the host removes it.
    ///
    /// WebKit sends a key its page did not use to the app once more (`-[NSApp sendEvent:]`), so such
    /// a key comes here twice, and one that was given to a page's view directly comes here once.
    pub fn on_key_down(&mut self, on: impl Fn(KeyDown) -> bool + 'static) {
        self.remove_key_monitor();
        let pages = self.pages.clone();
        let window = self.window.clone();
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let stop = trampoline::guard(|| {
                // SAFETY: AppKit passes a valid NSEvent that lives for the whole call.
                let event = unsafe { event.as_ref() };
                !on(KeyDown {
                    at: key_at(&pages, &window, event),
                    time: event.timestamp(),
                })
            });
            // Stopped: nil swallows the event. Else (a panic too) it goes on unchanged.
            if stop {
                std::ptr::null_mut()
            } else {
                event.as_ptr()
            }
        });
        // SAFETY: the handler returns the event it was given or nil, which the method allows (nil
        // swallows the event). As for `on_page_click`, AppKit runs local monitors on the main
        // thread only, and the block is `'static` with a guarded body.
        self.key_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
        };
    }

    fn remove_key_monitor(&mut self) {
        if let Some(monitor) = self.key_monitor.take() {
            // SAFETY: `monitor` is the object `addLocalMonitorForEventsMatchingMask:handler:`
            // returned, removed once (it was taken out of the field).
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }

    fn remove_move_monitor(&mut self) {
        if let Some(monitor) = self.move_monitor.take() {
            // SAFETY: `monitor` is the object `addLocalMonitorForEventsMatchingMask:handler:`
            // returned, removed once (it was taken out of the field).
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }

    fn remove_click_monitor(&mut self) {
        if let Some(monitor) = self.click_monitor.take() {
            // SAFETY: `monitor` is the object `addLocalMonitorForEventsMatchingMask:handler:`
            // returned, removed once (it was taken out of the field).
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

/// Whether `event` was delivered to `window` or to one of its child windows (an overlay).
fn event_in_window_or_child(event: &NSEvent, window: &NSWindow) -> bool {
    let Some(target) = event.window(window.mtm()) else {
        return false;
    };
    std::ptr::eq(&*target, window)
        || target
            .parentWindow()
            .is_some_and(|parent| std::ptr::eq(&*parent, window))
}

/// The page of `window` that has the keyboard, if one does.
fn focused_page(pages: &Pages, window: &NSWindow) -> Option<SurfaceId> {
    let responder = window.firstResponder()?;
    let view = responder.downcast::<NSView>().ok()?;
    let pages = pages.try_borrow().ok()?;
    pages
        .iter()
        .find(|(_, page)| view.isDescendantOf(&page.container))
        .map(|(surface, _)| *surface)
}

/// What the key `event` is for, as `window` sees it.
fn key_at(pages: &Pages, window: &NSWindow, event: &NSEvent) -> KeyAt {
    let ours = event
        .window(window.mtm())
        .is_some_and(|of| std::ptr::eq(&*of, window));
    if !ours {
        return KeyAt::Elsewhere;
    }
    focused_page(pages, window).map_or(KeyAt::Chrome, KeyAt::Page)
}

/// The visible page under a mouse-down in `window`, if any.
fn clicked_page(pages: &Pages, window: &NSWindow, event: &NSEvent) -> Option<SurfaceId> {
    let in_window = event.window(window.mtm())?;
    if !std::ptr::eq(&*in_window, window) {
        return None;
    }
    let location = event.locationInWindow();
    let pages = pages.try_borrow().ok()?;
    pages
        .iter()
        .filter(|(_, page)| !page.container.isHiddenOrHasHiddenAncestor())
        .find(|(_, page)| {
            let point = page.container.convertPoint_fromView(location, None);
            let bounds = page.container.bounds();
            point.x >= bounds.origin.x
                && point.y >= bounds.origin.y
                && point.x < bounds.origin.x + bounds.size.width
                && point.y < bounds.origin.y + bounds.size.height
        })
        .map(|(surface, _)| *surface)
}

/// `radius` as a corner radius AppKit may be handed: finite and not negative, else `0`.
fn sane_radius(radius: f64) -> f64 {
    if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        0.0
    }
}

/// Rounds `container`'s layer: `radius` points, the continuous (squircle) curve Apple uses for
/// its own windows, and a mask so the web view inside is cut at the corners. At `0` the mask is
/// off (a square page needs none).
///
/// The container is layer-backed from here on. The layer's colours are not touched, so nothing
/// here needs redoing when the appearance changes.
fn round_corners(container: &NSView, radius: f64, top: bool) {
    container.setWantsLayer(true);
    // SAFETY: `layer` is NSView's property getter (`- (CALayer *)layer`), called on a live NSView;
    // it returns the backing layer (autoreleased, retained here) or nil.
    let layer: Option<Retained<AnyObject>> = unsafe { msg_send![container, layer] };
    let Some(layer) = layer else {
        return;
    };
    // The AppKit string `kCACornerCurveContinuous` is "continuous" (macOS 10.15 and later).
    let continuous = NSString::from_str("continuous");
    let mask = radius > 0.0;
    // SAFETY: the layer is a CALayer, whose setters have these prototypes:
    // `- (void)setCornerRadius:(CGFloat)`, `- (void)setCornerCurve:(CACornerCurve)` (an NSString),
    // `- (void)setMasksToBounds:(BOOL)`, `- (void)setMaskedCorners:(CACornerMask)` (an NSUInteger
    // bit set). `radius` is finite and not negative (`sane_radius`), the curve is a live NSString,
    // the mask is one of two valid bit sets (`corner_mask`), and the calls are on the main thread,
    // where GPUI drives AppKit.
    unsafe {
        let () = msg_send![&*layer, setCornerRadius: radius];
        let () = msg_send![&*layer, setCornerCurve: &*continuous];
        let () = msg_send![&*layer, setMaskedCorners: corner_mask(top)];
        let () = msg_send![&*layer, setMasksToBounds: mask];
    }
}

/// The corners a layer rounds, as AppKit's `CACornerMask`: the four (`kCALayerMinXMinYCorner` 1,
/// `MaxXMinY` 2, `MinXMaxY` 4, `MaxXMaxY` 8), or only the two at the bottom. The container is not
/// flipped, so its layer's minimum Y is the bottom edge.
const fn corner_mask(top: bool) -> usize {
    if top { 1 | 2 | 4 | 8 } else { 1 | 2 }
}

/// `page`'s view (if it is still alive) out of its container, and the container out of the window. A
/// view that another window's container has taken meanwhile (the tab moved there) stays there.
fn take_out(page: &Page) {
    if let Some(view) = page.view.load() {
        // SAFETY: the main thread's; `superview` is read and dropped here.
        let holder = unsafe { view.superview() };
        let moved = holder.is_some_and(|holder| {
            holder.downcast_ref::<PageContainer>().is_some()
                && !view.isDescendantOf(&page.container)
        });
        if !moved {
            view.removeFromSuperview();
        }
    }
    page.container.removeFromSuperview();
}

impl Drop for HostView {
    fn drop(&mut self) {
        self.remove_click_monitor();
        self.remove_move_monitor();
        self.remove_key_monitor();
        let pages = std::mem::take(&mut *self.pages.borrow_mut());
        for page in pages.values() {
            take_out(page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P6: the page under the toolbar rounds only its bottom corners (the layer's min-Y corners, as
    /// the container is not flipped); until said otherwise it rounds all four.
    #[test]
    fn the_corner_mask_is_the_bottom_pair_or_all_four() {
        assert_eq!(corner_mask(true), 0b1111);
        assert_eq!(corner_mask(false), 0b0011);
    }

    /// R5: a radius AppKit would be handed is finite and not negative.
    #[test]
    fn a_corner_radius_is_finite_and_not_negative() {
        assert_eq!(sane_radius(10.0), 10.0);
        assert_eq!(sane_radius(0.0), 0.0);
        for odd in [-1.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(sane_radius(odd).to_bits(), 0.0_f64.to_bits(), "{odd}");
        }
    }
}
