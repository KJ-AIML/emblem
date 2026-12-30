//! Overlay windows above the page: a second GPUI window, attached as an AppKit child window.
//!
//! A page view is a subview of GPUIView, so anything GPUI paints in the main window is *under*
//! the page (P0 finding 6). Popovers that must cover a page (suggestions under the field, menus)
//! live in their own window instead. The P0 spike proved a plain borderless `NSPanel` child
//! window; this module draws GPUI into it by opening a GPUI `WindowKind::PopUp` window (GPUI makes
//! that a `GPUIPanel`, an NSPanel subclass, non-activating) and attaching its NSWindow to the main
//! window with `addChildWindow:ordered:NSWindowAbove`. AppKit then keeps it above the main window
//! and moves it with it.
//!
//! After GPUI opens the panel, `open` adjusts it:
//! - the style mask becomes `Borderless | NonactivatingPanel` (GPUI gives a PopUp a hidden,
//!   transparent titlebar, which still has a title-bar strip and traffic lights);
//! - `becomesKeyOnlyIfNeeded`: a click in the overlay does not take key status from the main
//!   window (GPUIView never asks for it), so the main window keeps the keyboard. An overlay that
//!   needs typing asks for it with [`Overlay::make_key`] and gives it back with
//!   [`Overlay::give_key_back`];
//! - `hidesOnDeactivate = NO` (NSPanel's default hides it when the app deactivates), and the
//!   window level of the main window instead of GPUI's `NSPopUpWindowLevel`, so the overlay does
//!   not float over other apps' windows.
//!
//! **Redraw on show.** GPUI draws a window only while AppKit reports it visible (occlusion state),
//! and paces a window that is not key at its inactive frame rate. The overlay is opened hidden
//! and is not key unless it asked for the keyboard, so a `show_at` that resized it often left the old (1×1 pt) frame on screen:
//! in a pixel probe, 5 of 20 runs showed an empty overlay although AppKit reported it visible.
//! Two settings fix that, measured together (0 empty in 54 visible runs): the overlay window has
//! no inactive frame limit (`inactive_frame_interval: None`), and it redraws (`refresh`) each time
//! it becomes visible. A shown overlay that is covered by another window is drawn once it is
//! uncovered.
//!
//! **Drawn again after a resize.** The first frame after a size change can be drawn and never reach
//! the screen, when it follows the frame before it at once (a card that measures itself, then grows).
//! GPUI has nothing more to draw then, so the old picture stays, stretched to the new size: 9 of 9
//! photographs of the camera question in a narrow window. So a new size asks for a second frame
//! (`Redraw`).
//!
//! Placement is the P0 conversion: GPUI bounds in the main window, flipped into GPUIView, then
//! `convertRect:toView:nil` and `convertRectToScreen:`. AppKit moves a child window with its parent
//! but keeps its offset from the parent's *bottom-left* corner on a resize, so call
//! [`Overlay::show_at`] on every frame while the overlay is shown (from a `canvas` prepaint in the
//! main window); it does nothing when the frame is unchanged.

#![allow(unsafe_code)]

use gpui::{
    App, AppContext, Bounds, Context, Entity, Pixels, Render, Size, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px,
    size,
};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSPanel, NSPopUpMenuWindowLevel, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::NSRect;

use crate::host_view::{HostView, flipped_rect, native_of};
use crate::{SysError, trampoline};

/// Watches an overlay's size: see "Drawn again after a resize" above. An entity of its own, not the
/// root view: `Window::bounds_changed` may be called while the root view is being updated.
struct Redraw {
    size: Size<Pixels>,
}

impl Redraw {
    fn new(window: &mut Window, cx: &mut Context<Redraw>) -> Redraw {
        cx.observe_window_bounds(window, |this, window, _| {
            trampoline::guard(|| {
                let size = window.viewport_size();
                if this.size != size {
                    this.size = size;
                    // A callback runs before its frame is drawn, so the second frame is asked for
                    // from the first.
                    window.on_next_frame(|window, _| {
                        window.on_next_frame(|window, _| trampoline::guard(|| window.refresh()));
                    });
                }
            });
        })
        .detach();
        Redraw {
            size: window.viewport_size(),
        }
    }
}

/// A GPUI window shown above the main window as its AppKit child window.
pub struct Overlay<V: 'static> {
    handle: WindowHandle<V>,
    window: Retained<NSWindow>,
    /// The overlay's own GPUIView, which [`Overlay::make_key`] makes the first responder.
    view: Retained<NSView>,
    /// Lives as long as the overlay does.
    _redraw: Option<Entity<Redraw>>,
    parent_view: Retained<NSView>,
    parent_window: Retained<NSWindow>,
}

impl<V: 'static + Render> Overlay<V> {
    /// Opens the overlay window, hidden, with the root view `build` makes. Show it with
    /// [`Overlay::show_at`].
    pub fn open(
        cx: &mut App,
        parent: &HostView,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> Result<Overlay<V>, SysError> {
        let options = WindowOptions {
            // The size is set by `show_at`; GPUI needs a non-empty one to start with.
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(1.0), px(1.0)),
            ))),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            // The overlay is never the key window, so GPUI would always pace it at its inactive
            // rate; see "Redraw on show" above.
            inactive_frame_interval: None,
            ..WindowOptions::default()
        };
        let mut native = None;
        let mut redraw = None;
        let handle = cx
            .open_window(options, |window, cx| {
                native = Some(native_of(window));
                // Redraw whenever the panel becomes visible: see "Redraw on show" above.
                window
                    .observe_window_visibility(|visibility, window, _| {
                        trampoline::guard(|| {
                            if visibility.is_visible() {
                                window.refresh();
                            }
                        });
                    })
                    .detach();
                redraw = Some(cx.new(|cx| Redraw::new(window, cx)));
                build(window, cx)
            })
            .map_err(|e| SysError::Window(e.to_string()))?;
        let (view, window) = match native {
            Some(Ok((view, window))) => (view, window),
            Some(Err(err)) => {
                close_gpui_window(cx, handle);
                return Err(err);
            }
            None => {
                close_gpui_window(cx, handle);
                return Err(SysError::NoNativeWindow(
                    "GPUI did not build the overlay".to_owned(),
                ));
            }
        };

        window.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
        window.setHidesOnDeactivate(false);
        window.setLevel(parent.ns_window().level());
        if let Some(panel) = window.downcast_ref::<NSPanel>() {
            panel.setBecomesKeyOnlyIfNeeded(true);
        }

        Ok(Overlay {
            handle,
            window,
            view,
            _redraw: redraw,
            parent_view: Retained::from(parent.gpui_view()),
            parent_window: Retained::from(parent.ns_window()),
        })
    }

    /// The GPUI window, to update the overlay's root view.
    pub fn handle(&self) -> WindowHandle<V> {
        self.handle
    }

    /// The overlay's NSWindow.
    pub fn ns_window(&self) -> &NSWindow {
        &self.window
    }

    /// Turns AppKit's window shadow off, for an overlay that draws its own. AppKit cuts that shadow
    /// from what the window showed earlier, so round a pill that changes size it leaves a dark line
    /// beside the edge. Every other overlay keeps it: it is the only shadow they have.
    pub fn draws_own_shadow(&self) {
        self.window.setHasShadow(false);
    }

    /// The mouse goes through the overlay to what is under it, also when the app asks which window
    /// that is (`window::under_pointer`): for a picture that follows the mouse.
    pub fn lets_the_mouse_through(&self) {
        self.window.setIgnoresMouseEvents(true);
    }

    /// The screen rect `rect` (GPUI coordinates of the main window) covers now.
    pub fn screen_rect(&self, rect: Bounds<Pixels>) -> NSRect {
        let in_view = flipped_rect(&self.parent_view, rect);
        let in_window = self.parent_view.convertRect_toView(in_view, None);
        self.parent_window.convertRectToScreen(in_window)
    }

    /// Whether the overlay is attached to the main window and on screen.
    pub fn is_shown(&self) -> bool {
        self.is_attached() && self.window.isVisible()
    }

    fn is_attached(&self) -> bool {
        self.window
            .parentWindow()
            .is_some_and(|parent| std::ptr::eq(&*parent, &*self.parent_window))
    }

    /// Shows the overlay over `rect`, given in GPUI coordinates of the main window (top-left
    /// origin, points). Attaches it as a child window the first time after `open` or `hide`.
    pub fn show_at(&self, rect: Bounds<Pixels>) {
        let frame = self.screen_rect(rect);
        if self.window.frame() != frame {
            self.window.setFrame_display(frame, true);
        }
        if !self.is_attached() {
            // SAFETY: both windows are live NSWindows on the main thread (they are
            // `MainThreadOnly`); the parent retains the child until `removeChildWindow:`.
            unsafe {
                self.parent_window
                    .addChildWindow_ordered(&self.window, NSWindowOrderingMode::Above);
            }
        }
        if !self.window.isVisible() {
            self.window.orderFront(None);
        }
    }

    /// Shows the overlay over `rect` (as `show_at`), in front of every window of every app and with no
    /// tie to the main one: for a picture that follows the mouse out of the window. As a child window
    /// it would be behind a window of ours that is in front of its parent. [`Overlay::hide`] ends it;
    /// [`Overlay::is_shown`] is about `show_at`.
    pub fn show_over_all(&self, rect: Bounds<Pixels>) {
        let frame = self.screen_rect(rect);
        if self.window.frame() != frame {
            self.window.setFrame_display(frame, true);
        }
        if !self.window.isVisible() {
            self.window.setLevel(NSPopUpMenuWindowLevel);
            self.window.orderFrontRegardless();
        }
    }

    /// The overlay takes the keyboard: it becomes the key window (the main window stays its
    /// parent). For an overlay with a text field in it (the folded sidebar's peek). Does nothing
    /// while the overlay is not on screen.
    ///
    /// A GPUI window's keys reach GPUI only when its GPUIView is the first responder (the same as
    /// the main window, `HostView::focus_gpui`: AppKit does not make it one on a click), so it is
    /// made one here.
    pub fn make_key(&self) {
        if self.is_shown() {
            self.window.makeKeyWindow();
            self.window.makeFirstResponder(Some(&self.view));
        }
    }

    /// The keyboard goes back to the main window, if the overlay has it.
    pub fn give_key_back(&self) {
        if self.window.isKeyWindow() {
            self.parent_window.makeKeyWindow();
        }
    }

    /// Whether the overlay is the key window.
    pub fn is_key(&self) -> bool {
        self.window.isKeyWindow()
    }

    /// Puts the overlay above its sibling overlays (the later one covers the earlier where they
    /// overlap): the suggestions panel must stay over the folded sidebar's peek.
    pub fn raise(&self) {
        if self.is_shown() {
            self.window.orderFront(None);
        }
    }

    /// Hides the overlay and detaches it from the main window. `show_at` shows it again.
    pub fn hide(&self) {
        if self.is_attached() {
            self.parent_window.removeChildWindow(&self.window);
        }
        self.window.orderOut(None);
    }

    /// Hides the overlay and closes its GPUI window. Dropping an `Overlay` only hides it: GPUI
    /// closes windows through `App`, which a destructor does not have.
    pub fn close(self, cx: &mut App) {
        self.hide();
        close_gpui_window(cx, self.handle);
    }
}

fn close_gpui_window<V: 'static>(cx: &mut App, handle: WindowHandle<V>) {
    // An error means the window is already gone, which is what we want.
    let _gone = handle.update(cx, |_, window, _| window.remove_window());
}

impl<V: 'static> Drop for Overlay<V> {
    fn drop(&mut self) {
        let attached = self
            .window
            .parentWindow()
            .is_some_and(|parent| std::ptr::eq(&*parent, &*self.parent_window));
        if attached {
            self.parent_window.removeChildWindow(&self.window);
        }
        self.window.orderOut(None);
    }
}
